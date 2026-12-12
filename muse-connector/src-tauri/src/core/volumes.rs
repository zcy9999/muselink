//! Host-only macOS grant evidence. Mount enumeration never opens a share.
//! Persist hashes, never the server/user strings from f_mntfromname.
use super::{access::AccessPolicy, handle};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Binding {
    volume: String,
    object: String,
    born: Option<std::time::SystemTime>,
    pub(crate) network: bool,
    mount_stamp: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Online,
    Offline,
    Missing,
    Account,
    Privacy,
    Changed,
    Unavailable,
}

fn failure(e: io::Error) -> Status {
    match e.raw_os_error() {
        Some(libc::EPERM) => Status::Privacy,
        Some(libc::EACCES) => Status::Account,
        Some(libc::ENODEV | libc::ENXIO | libc::ENOTCONN | libc::ENETDOWN | libc::EHOSTDOWN) => {
            Status::Offline
        }
        Some(libc::ENOENT | libc::ENOTDIR) => Status::Missing,
        _ => Status::Unavailable,
    }
}

fn field(chars: &[libc::c_char]) -> Vec<u8> {
    chars
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect()
}

fn mount_path(fs: &libc::statfs) -> Option<PathBuf> {
    String::from_utf8(field(&fs.f_mntonname))
        .ok()
        .map(PathBuf::from)
}

fn table() -> Vec<libc::statfs> {
    // MNT_NOWAIT returns cached mount information, even for disconnected servers.
    unsafe {
        let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT);
        if !(1..=16384).contains(&count) {
            return vec![];
        }
        let mut entries = vec![std::mem::zeroed(); count as usize + 8];
        let n = libc::getfsstat(
            entries.as_mut_ptr(),
            std::mem::size_of_val(entries.as_slice()) as i32,
            libc::MNT_NOWAIT,
        );
        entries.truncate(n.max(0) as usize);
        entries
    }
}

pub(crate) fn alias(path: &Path) -> String {
    format!(
        "vol-{}",
        &format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()))[..32]
    )
}

pub(crate) fn disks() -> BTreeMap<String, PathBuf> {
    table()
        .iter()
        .filter(|fs| fs.f_flags & libc::MNT_DONTBROWSE as u32 == 0)
        .filter_map(mount_path)
        .filter(|p| p.parent() == Some(Path::new("/Volumes")))
        .map(|p| (alias(&p), p))
        .collect()
}

pub(crate) fn external(path: &Path) -> bool {
    path.starts_with("/Volumes") || path.starts_with("/System/Volumes/Data/Volumes")
}

pub(crate) fn mounted(path: &Path) -> Option<PathBuf> {
    path.strip_prefix("/Volumes")
        .ok()?
        .components()
        .next()
        .map(|name| Path::new("/Volumes").join(name))
}

pub(crate) fn network(path: &Path) -> bool {
    external(path)
        && table().iter().any(|fs| {
            fs.f_flags & libc::MNT_LOCAL as u32 == 0
                && mount_path(fs).is_some_and(|p| path.starts_with(p))
        })
}

fn stat(file: &File) -> Result<libc::statfs, Status> {
    let mut fs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut fs) } != 0 {
        return Err(failure(io::Error::last_os_error()));
    }
    Ok(fs)
}

fn uuid(file: &File) -> Option<[u8; 16]> {
    let mut attrs: libc::attrlist = unsafe { std::mem::zeroed() };
    attrs.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    attrs.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID;
    let mut data = [0u8; 20];
    // Darwin returns a four-byte length followed by the requested UUID.
    let result = unsafe {
        libc::fgetattrlist(
            file.as_raw_fd(),
            std::ptr::addr_of_mut!(attrs).cast(),
            data.as_mut_ptr().cast(),
            data.len(),
            0,
        )
    };
    (result == 0
        && u32::from_ne_bytes(data[..4].try_into().unwrap()) == 20
        && data[4..].iter().any(|v| *v != 0))
    .then(|| data[4..].try_into().unwrap())
}

fn system(path: &Path) -> bool {
    path == Path::new("/") || path == Path::new("/System/Volumes/Data")
}

pub(crate) fn same_volume(root: &File, child: &File) -> bool {
    let (Ok(a), Ok(b)) = (root.metadata(), child.metadata()) else {
        return false;
    };
    if a.dev() == b.dev() {
        return true;
    }
    // APFS firmlinks join the read-only system and writable Data volume.
    [root, child].iter().all(|f| {
        stat(f)
            .ok()
            .and_then(|fs| mount_path(&fs))
            .is_some_and(|p| system(&p))
    })
}

fn stamp(fs: &libc::statfs) -> Result<String, Status> {
    let source = field(&fs.f_mntfromname);
    if source.is_empty() || source.len() >= fs.f_mntfromname.len() - 1 {
        return Err(Status::Unavailable);
    }
    // Darwin fsid_t is a pair of 32-bit integers with private fields.
    let fsid = unsafe { std::mem::transmute::<libc::fsid_t, [u8; 8]>(fs.f_fsid) };
    let mut hash = Sha256::new();
    hash.update(fsid);
    hash.update(source);
    Ok(format!("{:x}", hash.finalize()))
}

impl Binding {
    pub(crate) fn unverified() -> Self {
        Self {
            volume: String::new(),
            object: String::new(),
            born: None,
            network: false,
            mount_stamp: None,
        }
    }
    pub(crate) fn still_mounted(&self, path: &Path) -> bool {
        table().iter().any(|fs| {
            mount_path(fs).as_ref() == mounted(path).as_ref()
                && self
                    .mount_stamp
                    .as_ref()
                    .is_some_and(|expected| stamp(fs).as_ref() == Ok(expected))
        })
    }

    pub(crate) fn from_file(file: &File, path: &Path) -> Result<Self, Status> {
        let meta = file.metadata().map_err(failure)?;
        let fs = stat(file)?;
        let mount = mount_path(&fs).ok_or(Status::Unavailable)?;
        let network = fs.f_flags & libc::MNT_LOCAL as u32 == 0;
        let mut hash = Sha256::new();
        if external(path) {
            if mounted(path).as_ref() != Some(&mount) {
                return Err(Status::Offline);
            }
            hash.update(field(&fs.f_fstypename));
            if !network && let Some(id) = uuid(file) {
                hash.update(id);
            } else {
                // No persistent volume ID: bind to this mount instance, including
                // the share source. Never infer identity from the name alone.
                hash.update(stamp(&fs)?);
                hash.update(meta.dev().to_ne_bytes());
                let mut boot = [0u8; 64];
                let mut size = boot.len();
                if unsafe {
                    libc::sysctlbyname(
                        c"kern.bootsessionuuid".as_ptr(),
                        boot.as_mut_ptr().cast(),
                        &mut size,
                        std::ptr::null_mut(),
                        0,
                    )
                } != 0
                {
                    return Err(Status::Unavailable);
                }
                hash.update(boot);
            }
        } else if system(&mount) && !network {
            hash.update(mount.as_os_str().as_encoded_bytes());
            if let Some(id) = uuid(file) {
                hash.update(id);
            }
        } else {
            return Err(Status::Unavailable);
        }
        Ok(Self {
            volume: format!("{:x}", hash.finalize()),
            object: meta.ino().to_string(),
            born: meta.created().ok(),
            network,
            mount_stamp: if network { Some(stamp(&fs)?) } else { None },
        })
    }

    pub(crate) fn read(path: &Path) -> Result<Self, Status> {
        if external(path)
            && !table()
                .iter()
                .any(|fs| mount_path(fs).is_some_and(|m| Some(m) == mounted(path)))
        {
            return Err(Status::Offline);
        }
        let file = handle::open_directory(path).map_err(|e| match e {
            handle::Error::Io(e) => failure(e),
            handle::Error::Missing | handle::Error::NotDirectory => Status::Missing,
            handle::Error::Changed | handle::Error::Escape => Status::Changed,
            _ => Status::Unavailable,
        })?;
        Self::from_file(&file, path)
    }
}

/// Share an outstanding read between the UI and search. Each caller compares
/// its own saved identity. A dead server must not add one timeout per folder.
type ProbeReply = (PathBuf, Result<Binding, Status>);
type Listeners = Vec<std::sync::mpsc::Sender<ProbeReply>>;

fn bounded_probes(
    paths: Vec<PathBuf>,
    timeout: std::time::Duration,
    read: impl Fn(&Path) -> Result<Binding, Status> + Copy + Send + 'static,
) -> BTreeMap<PathBuf, Result<Binding, Status>> {
    use std::sync::{LazyLock, Mutex, mpsc};
    use std::time::Instant;
    static PENDING: LazyLock<Mutex<BTreeMap<PathBuf, Listeners>>> = LazyLock::new(Default::default);
    const LIMIT: usize = 4;
    let (send, recv) = mpsc::channel::<ProbeReply>();
    let deadline = Instant::now() + timeout;
    let mut replies = BTreeMap::new();
    let mut todo = paths.into_iter();
    let mut waiting = 0;
    loop {
        while waiting < LIMIT && Instant::now() < deadline {
            let Some(path) = todo.next() else { break };
            let mut pending = PENDING.lock().unwrap();
            if let Some(listeners) = pending.get_mut(&path) {
                if listeners.len() < 16 {
                    listeners.push(send.clone());
                    waiting += 1;
                }
                continue;
            }
            if pending.len() >= LIMIT {
                continue;
            }
            pending.insert(path.clone(), vec![send.clone()]);
            drop(pending);
            waiting += 1;
            tauri::async_runtime::spawn_blocking(move || {
                let answer = read(&path);
                let listeners = PENDING.lock().unwrap().remove(&path).unwrap_or_default();
                for listener in listeners {
                    let _ = listener.send((path.clone(), answer.clone()));
                }
            });
        }
        if waiting == 0 {
            break;
        }
        let Ok((path, answer)) =
            recv.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        else {
            break;
        };
        replies.insert(path, answer);
        waiting -= 1;
    }
    replies
}

pub(crate) fn probe_paths<'a>(
    policy: &AccessPolicy,
    paths: impl Iterator<Item = &'a PathBuf>,
) -> BTreeMap<PathBuf, Status> {
    let mut states = BTreeMap::new();
    let mut shares = Vec::new();
    for path in paths {
        if states.contains_key(path) {
            continue;
        }
        let state = if network(path) {
            shares.push(path.clone());
            Status::Unavailable
        } else {
            status(policy, path)
        };
        states.insert(path.clone(), state);
    }
    if !shares.is_empty() {
        for (path, answer) in bounded_probes(
            shares,
            std::time::Duration::from_millis(1200),
            Binding::read,
        ) {
            let state = compare(policy, &path, answer);
            states.insert(path, state);
        }
    }
    states
}

pub(crate) fn status(policy: &AccessPolicy, path: &Path) -> Status {
    compare(policy, path, Binding::read(path))
}

fn compare(policy: &AccessPolicy, path: &Path, actual: Result<Binding, Status>) -> Status {
    match actual {
        Err(s) => s,
        Ok(actual) => match policy.bindings.get(path) {
            Some(expected) if expected == &actual => Status::Online,
            None if !external(path) => Status::Online,
            _ => Status::Changed,
        },
    }
}

pub(crate) fn message(path: &Path, status: Status) -> String {
    use crate::profile::msg;
    let reason = match status {
        Status::Missing => msg(
            "找不到文件夹",
            "Folder not found",
            "フォルダーが見つかりません",
            "폴더를 찾을 수 없습니다",
        ),
        Status::Offline => msg(
            "卷未连接",
            "Volume offline",
            "ボリュームが未接続です",
            "볼륨이 연결되지 않았습니다",
        ),
        Status::Account => msg(
            "请检查账户权限",
            "Check account permissions",
            "アカウントの権限を確認してください",
            "계정 권한을 확인하세요",
        ),
        Status::Privacy => msg(
            "系统拒绝访问，请检查隐私设置",
            "Access denied. Check privacy settings",
            "アクセスが拒否されました。プライバシー設定を確認してください",
            "접근이 거부되었습니다. 개인정보 보호 설정을 확인하세요",
        ),
        Status::Changed => msg(
            "请重新选择并确认",
            "Select again to confirm",
            "再選択して確認してください",
            "다시 선택하여 확인하세요",
        ),
        _ => msg(
            "无法核实目录身份",
            "Cannot verify folder identity",
            "フォルダーを確認できません",
            "폴더를 확인할 수 없습니다",
        ),
    };
    crate::profile::msgf(
        "无法打开 {}：{}",
        "Cannot open {} — {}",
        "{} を開けません。{}",
        "{} 열기 실패 · {}",
        &[&path.to_string_lossy(), &reason],
    )
}

/// Reconfirming a replacement directory restores file access, not a previous
/// decision to allow commands without asking.
pub(crate) fn rebound_aliases(saved: Option<&AccessPolicy>, next: &AccessPolicy) -> Vec<String> {
    let Some(saved) = saved else {
        return vec![];
    };
    saved
        .roots
        .iter()
        .filter(|(id, path)| {
            !external(path)
                && next.roots.get(*id) == Some(*path)
                && saved.bindings.get(*path) != next.bindings.get(*path)
        })
        .map(|(id, _)| id.clone())
        .collect()
}

// The UI cannot supply trusted bindings. Preserve existing evidence even if
// the device is absent, unless this exact path was picked again explicitly.
pub(crate) fn prepare(
    policy: &mut AccessPolicy,
    saved: Option<&AccessPolicy>,
    require_selection: bool,
) -> Result<(), String> {
    let selections = std::mem::take(&mut policy.bindings);
    let mut paths: Vec<_> = policy.roots.values().cloned().collect();
    for id in policy
        .disks
        .iter()
        .flatten()
        .filter(|id| id.starts_with("vol-"))
    {
        let old = saved
            .and_then(|p| p.bindings.keys().find(|path| alias(path) == *id))
            .cloned();
        let path = old
            .or_else(|| disks().remove(id))
            .ok_or_else(|| message(Path::new("/Volumes"), Status::Offline))?;
        paths.push(path);
    }
    for path in paths {
        if let Some(prev) = saved
            && !selections.contains_key(&path)
        {
            if let Some(binding) = prev.bindings.get(&path) {
                policy.bindings.insert(path, binding.clone());
                continue;
            }
            if prev.roots.values().any(|p| p == &path) {
                continue;
            }
        }
        let binding = Binding::read(&path).map_err(|s| message(&path, s))?;
        if require_selection && selections.get(&path) != Some(&binding) {
            return Err(message(&path, Status::Changed));
        }
        policy.bindings.insert(path, binding);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        access::{GrantScope, Operation, ScopeMode},
        search::{SearchIndex, SearchRequest},
    };
    use std::{fs, io::Read, sync::atomic::AtomicBool};

    #[test]
    fn slow_probes_share_one_deadline_and_do_not_block_healthy_peers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        static STARTS: AtomicUsize = AtomicUsize::new(0);
        let paths: Vec<_> = (0..12)
            .map(|i| PathBuf::from(format!("synthetic-{i}")))
            .collect();
        let start = Instant::now();
        let replies = bounded_probes(paths.clone(), Duration::from_millis(200), |path| {
            STARTS.fetch_add(1, Ordering::SeqCst);
            if path == Path::new("synthetic-1") {
                return Err(Status::Account);
            }
            std::thread::sleep(Duration::from_millis(850));
            Err(Status::Offline)
        });
        assert_eq!(replies.get(&paths[1]), Some(&Err(Status::Account)));
        assert_eq!(replies.len(), 1);
        assert!(start.elapsed() < Duration::from_millis(700));
        assert_eq!(STARTS.load(Ordering::SeqCst), 5);
        let retried = bounded_probes(vec![paths[0].clone()], Duration::from_secs(2), |_| {
            STARTS.fetch_add(1, Ordering::SeqCst);
            Err(Status::Unavailable)
        });
        assert_eq!(retried.get(&paths[0]), Some(&Err(Status::Offline)));
        assert_eq!(STARTS.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn same_mount_id_with_another_share_is_not_the_saved_server() {
        let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
        assert_eq!(stamp(&fs), Err(Status::Unavailable));
        for (dst, src) in fs.f_mntfromname.iter_mut().zip(b"//qa.invalid/a") {
            *dst = *src as i8;
        }
        let original = stamp(&fs).unwrap();
        assert!(!original.contains("qa.invalid"));
        fs.f_mntfromname[13] = b'b' as i8;
        assert_ne!(stamp(&fs).unwrap(), original);
    }

    #[test]
    fn distinguishes_os_errors_without_guessing_full_disk_access() {
        for (code, expected) in [
            (libc::ENOENT, Status::Missing),
            (libc::EACCES, Status::Account),
            (libc::EPERM, Status::Privacy),
            (libc::ENOTCONN, Status::Offline),
            (libc::EIO, Status::Unavailable),
        ] {
            assert_eq!(failure(io::Error::from_raw_os_error(code)), expected);
        }
    }

    #[test]
    fn folder_replacement_after_selection_and_after_resolution_requires_fresh_consent() {
        let home = std::env::temp_dir().join(super::super::token::generate());
        let path = home.join("work");
        fs::create_dir_all(&path).unwrap();
        let mut policy = AccessPolicy {
            roots: BTreeMap::from([("qa".into(), path.clone())]),
            read: GrantScope::Folders,
            write: GrantScope::Folders,
            search: GrantScope::Folders,
            ..Default::default()
        };
        policy
            .bindings
            .insert(path.clone(), Binding::read(&path).unwrap());
        prepare(&mut policy, None, true).unwrap();
        let target = policy
            .resolve_file(Operation::Write, &BTreeMap::new(), &[], "qa", "note")
            .unwrap();
        fs::rename(&path, home.join("old")).unwrap();
        assert_eq!(status(&policy, &path), Status::Missing);
        assert!(policy.sanitize_loaded(&[], None).unwrap().is_empty());
        fs::create_dir(&path).unwrap();
        assert_eq!(status(&policy, &path), Status::Changed);
        assert!(matches!(
            handle::write(&target, b"test"),
            Err(handle::Error::Changed)
        ));
        assert!(!path.join("note").exists());
        assert!(prepare(&mut policy.clone(), None, true).is_err());
        for op in [Operation::Read, Operation::Write, Operation::Search] {
            assert!(policy.roots_for(op, &BTreeMap::new()).unwrap().is_empty());
            assert!(
                policy
                    .resolve_file(op, &BTreeMap::new(), &[], "qa", "note")
                    .is_err()
            );
        }
        let mut next = policy.clone();
        next.bindings.clear();
        prepare(&mut next, Some(&policy), true).unwrap();
        assert_eq!(next, policy);
        next.bindings
            .insert(path.clone(), Binding::read(&path).unwrap());
        prepare(&mut next, Some(&policy), true).unwrap();
        assert_eq!(status(&next, &path), Status::Online);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn implicit_system_disk_never_includes_future_mounts() {
        let path = PathBuf::from("/Volumes/MuseLink-fixture");
        let roots = BTreeMap::from([
            ("root".to_string(), PathBuf::from("/")),
            (alias(&path), path.clone()),
        ]);
        let policy = AccessPolicy {
            mode: ScopeMode::Full,
            read: GrantScope::AllLocal,
            ..Default::default()
        };
        assert_eq!(policy.roots_for(Operation::Read, &roots).unwrap().len(), 1);
        assert!(
            policy
                .resolve_file(
                    Operation::Read,
                    &roots,
                    &[],
                    "root",
                    "Volumes/MuseLink-fixture/test"
                )
                .is_err()
        );
        assert!(super::super::access::file_only(&path));
        assert_eq!(alias(&path).len(), 36);
    }

    #[test]
    #[ignore = "run through tests/mac-volumes.sh with disposable APFS images"]
    fn disposable_volume_cycle() {
        let home = PathBuf::from(std::env::var_os("MUSE_QA_HOME").unwrap());
        let path = PathBuf::from("/Volumes").join(home.file_name().unwrap());
        let stage = std::env::var("MUSE_QA_STAGE").unwrap();
        let alias = alias(&path);
        let local = home.join("local");
        let saved = home.join("policy.json");
        let mut roots = disks();
        roots.retain(|_, p| p == &path);
        roots.insert("root".into(), local.clone());
        let policy: AccessPolicy = if stage == "new" {
            fs::create_dir(&local).unwrap();
            let mut p = AccessPolicy {
                mode: ScopeMode::Full,
                disks: Some(["root".into(), alias.clone()].into()),
                read: GrantScope::AllLocal,
                search: GrantScope::AllLocal,
                write: GrantScope::AllLocal,
                ..Default::default()
            };
            assert_eq!(roots.get(&alias), Some(&path));
            p.bindings
                .insert(path.clone(), Binding::read(&path).unwrap());
            prepare(&mut p, None, true).unwrap();
            fs::write(&saved, serde_json::to_vec(&p).unwrap()).unwrap();
            p
        } else {
            serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap()
        };
        let local_file = policy
            .resolve_file(Operation::Write, &roots, &[], "root", "ok")
            .unwrap();
        handle::write(&local_file, b"local").unwrap();
        if stage == "offline" || stage == "replacement" {
            assert_eq!(
                status(&policy, &path),
                if stage == "offline" {
                    Status::Offline
                } else {
                    Status::Changed
                }
            );
            let mut edited = policy.clone();
            edited.bindings.clear();
            prepare(&mut edited, Some(&policy), true).unwrap();
            assert_eq!(edited, policy);
            for op in [Operation::Read, Operation::Write, Operation::Search] {
                assert_eq!(policy.roots_for(op, &roots).unwrap().len(), 1);
                assert!(
                    policy
                        .resolve_file(op, &roots, &[], &alias, "note.txt")
                        .is_err()
                );
            }
            return;
        }
        assert_eq!(status(&policy, &path), Status::Online);
        let target = policy
            .resolve_file(Operation::Write, &roots, &[], &alias, "note.txt")
            .unwrap();
        if stage == "new" {
            for bytes in [b"first".as_slice(), b"", b"volume"] {
                handle::write(&target, bytes).unwrap();
                let mut contents = Vec::new();
                handle::read(&target)
                    .unwrap()
                    .read_to_end(&mut contents)
                    .unwrap();
                assert_eq!(contents, bytes);
            }
            assert!(
                !fs::read_dir(&path)
                    .unwrap()
                    .flatten()
                    .any(|e| e.file_name().to_string_lossy().starts_with(".muse-"))
            );
        }
        let mut data = String::new();
        handle::read(
            &policy
                .resolve_file(Operation::Read, &roots, &[], &alias, "note.txt")
                .unwrap(),
        )
        .unwrap()
        .read_to_string(&mut data)
        .unwrap();
        assert_eq!(data, "volume");
        let index = SearchIndex::new(home.join("qa-index"));
        let result = index
            .search(
                &policy.roots_for(Operation::Search, &roots).unwrap(),
                &[],
                &SearchRequest {
                    name: "note".into(),
                    refresh: true,
                    ..Default::default()
                },
                &AtomicBool::new(false),
                |id, name| {
                    policy
                        .resolve(Operation::Search, &roots, &[], id, name)
                        .is_ok()
                },
            )
            .unwrap();
        assert!(
            result
                .hits
                .iter()
                .any(|hit| hit.root == alias && hit.path == "note.txt")
        );
    }
}
