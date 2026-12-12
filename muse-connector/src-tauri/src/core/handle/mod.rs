#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::*;

/// Transient in-memory directory identity used to deduplicate folder grants
/// according to the host filesystem's actual object identity rather than path casing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DirectoryId {
    volume: u64,
    object: u64,
}

pub(crate) fn directory_id(path: &std::path::Path) -> Result<DirectoryId, Error> {
    identify(&open_directory(path)?)
}

pub(crate) fn open_directory(path: &std::path::Path) -> Result<std::fs::File, Error> {
    let target = super::path_guard::Resolved {
        root: std::fs::canonicalize(path)?,
        path: path.into(),
        requested_root: path.into(),
        requested_relative: Default::default(),
        #[cfg(target_os = "macos")]
        binding: None,
        reject_reparse: true,
    };
    #[cfg(unix)]
    let file = unix::open_root(&target)?;
    #[cfg(windows)]
    let file = windows::open_root(&target, 0)?;
    Ok(file)
}

pub(crate) fn identify(file: &std::fs::File) -> Result<DirectoryId, Error> {
    #[cfg(unix)]
    let (volume, object) = {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        (meta.dev(), meta.ino())
    };
    #[cfg(windows)]
    let (volume, object) = windows::file_id(file)?;
    Ok(DirectoryId { volume, object })
}

#[test]
fn streamed_write_rejects_a_replaced_destination() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(super::token::generate());
    std::fs::create_dir(&dir).unwrap();
    let root = std::fs::canonicalize(&dir).unwrap();
    let target = super::path_guard::Resolved {
        path: root.join("export.csv"),
        root: root.clone(),
        requested_root: dir.clone(),
        requested_relative: "export.csv".into(),
        #[cfg(target_os = "macos")]
        binding: None,
        reject_reparse: true,
    };
    std::fs::write(&target.path, "initial").unwrap();
    let result = write_with(&target, |temp| {
        temp.write_all(b"data")?;
        std::fs::rename(&target.path, root.join("old"))?;
        std::fs::write(&target.path, "replacement")
    });
    assert!(matches!(result, Err(Error::Changed)));
    assert_eq!(
        std::fs::read_to_string(&target.path).unwrap(),
        "replacement"
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}
