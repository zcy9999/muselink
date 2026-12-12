//! macOS 写受限执行沙箱：基于系统内置 `/usr/bin/sandbox-exec` (Seatbelt) 动态生成配置。
//! - 参考 Codex / Anthropic `sandbox-runtime` / `ai-jail` 的成熟基线；
//! - 启动时通过一次性轻探针核实 `/usr/bin/sandbox-exec` 真实可用，不可用时严格 fail-closed；
//! - 默认拒绝全盘写入，仅放行当前工作区（写模式）、单任务临时目录与标准设备节点；
//! - 显式锁死工作区内 `.git/hooks` 不可写、禁止重命名/删除 `.git` 目录本身，
//!   拦截 `LaunchAgents`/`LaunchDaemons` 持久化写入，并遮蔽 `~/.muse-bridge`、`~/Library/Keychains` 等敏感目录读/写；
//! - 当单任务临时目录位于敏感目录（如 `~/.muse-bridge/exec-tmp/job_xxx`）下时，仅对中间祖先目录逐级放行
//!   `file-read-metadata`（使 `realpath`/`lstat` 正常遍历），同时保持敏感目录列举与同级凭证文件完全不可读、不可写。

#![cfg(target_os = "macos")]

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::unix_process::{
    UnixProcess, is_executable_file, probe_command_with_timeout, resolve_unix_command,
    spawn_unix_command, spawn_unsandboxed_unix,
};
use super::{ExecSpec, SandboxBackend};

const SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";

fn probe_sandbox_exec() -> bool {
    if !is_executable_file(Path::new(SANDBOX_EXEC_PATH)) {
        return false;
    }
    let Some(probe_bin) = ["/usr/bin/true", "/bin/true"]
        .into_iter()
        .find(|p| is_executable_file(Path::new(p)))
    else {
        return false;
    };
    let mut cmd = Command::new(SANDBOX_EXEC_PATH);
    cmd.args(["-p", "(version 1)(allow default)", "--", probe_bin]);
    probe_command_with_timeout(cmd, Duration::from_secs(5))
}

pub(super) fn detect_backend() -> SandboxBackend {
    if probe_sandbox_exec() {
        SandboxBackend::MacosSeatbelt
    } else {
        SandboxBackend::Unsupported
    }
}

pub(super) fn spawn_exec(
    spec: &ExecSpec,
    cancel: Option<&AtomicBool>,
) -> io::Result<(UnixProcess, String)> {
    if !spec.sandboxed {
        return spawn_unsandboxed_unix(spec, cancel);
    }
    std::fs::create_dir_all(&spec.temp_dir)?;
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }

    let (program, prog_args, display_cmd) = resolve_unix_command(&spec.command)?;
    let canonical_cwd = std::fs::canonicalize(&spec.cwd)?;
    let canonical_tmp = std::fs::canonicalize(&spec.temp_dir)?;
    validate_sbpl_path(&canonical_cwd)?;
    validate_sbpl_path(&canonical_tmp)?;
    let sensitive_dirs = collect_macos_sensitive_dirs(spec.muse_home.as_deref(), &canonical_cwd);
    let profile = build_seatbelt_profile(
        &canonical_cwd,
        &canonical_tmp,
        spec.write_workspace,
        &sensitive_dirs,
    );

    let mut args = Vec::with_capacity(prog_args.len() + 4);
    args.push(OsString::from("-p"));
    args.push(OsString::from(profile));
    args.push(OsString::from("--"));
    args.push(program.as_os_str().to_os_string());
    args.extend(prog_args);

    let proc = spawn_unix_command::<fn() -> io::Result<()>>(
        Path::new(SANDBOX_EXEC_PATH),
        &args,
        spec,
        cancel,
        None,
    )
    .map_err(|error| super::wrapper_error(error, Path::new(SANDBOX_EXEC_PATH)))?;
    Ok((proc, display_cmd))
}

fn has_sbpl_control_chars(path: &Path) -> bool {
    path.to_string_lossy()
        .chars()
        .any(|ch| matches!(ch, '\0' | '\n' | '\r'))
}

fn validate_sbpl_path(path: &Path) -> io::Result<()> {
    if has_sbpl_control_chars(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains control characters unsupported by Seatbelt profile",
        ));
    }
    Ok(())
}

/// 收集 macOS Seatbelt 需禁止读写的敏感目录。
/// 与通用 `collect_unix_sensitive_dirs` 的区别在于：
/// - 额外纳入 macOS 专属 `~/Library/Keychains`；
/// - 仅当 `canonical_cwd` 位于某敏感目录内部（即敏感目录是工作区本身或工作区祖先）时才跳过，
///   即使工作区直接设为 `~`，`~/.muse-bridge`、`~/.ssh`、`~/Library/Keychains` 等子目录仍被强制遮蔽。
fn collect_macos_sensitive_dirs(muse_home: Option<&Path>, canonical_cwd: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(home) = muse_home {
        candidates.push(home.to_path_buf());
    }
    if let Some(user_home) = dirs::home_dir() {
        for rel in [
            ".muse-bridge",
            ".ssh",
            ".gnupg",
            ".aws",
            ".kube",
            ".docker",
            ".azure",
            ".config/gcloud",
            ".config/gh",
            "Library/Keychains",
        ] {
            candidates.push(user_home.join(rel));
        }
    }
    let mut unique = Vec::new();
    for path in candidates {
        let Ok(real) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !real.is_dir() || has_sbpl_control_chars(&real) {
            continue;
        }
        // 仅在工作区本身就是或位于敏感目录内部时跳过，防止把当前工作区自身锁死
        if canonical_cwd.starts_with(&real) {
            continue;
        }
        if !unique.contains(&real) {
            unique.push(real);
        }
    }
    unique
}

fn escape_sbpl(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

/// 收集位于任意被遮蔽敏感目录内、且为 `canonical_tmp` 严格祖先的中间目录路径（自顶向下，去重）。
/// 这些路径仅放行 `file-read-metadata`（`lstat`/`stat`），不放行 `file-read-data`，
/// 以保证 Node/Python 等工具对 `$TMPDIR` 调用 `realpath` 成功，同时阻止 `ls`/`cat` 读取敏感目录内容。
fn collect_tmp_metadata_ancestors(
    canonical_tmp: &Path,
    sensitive_dirs: &[PathBuf],
) -> Vec<PathBuf> {
    let mut ancestors = Vec::new();
    for dir in sensitive_dirs {
        if canonical_tmp == dir || !canonical_tmp.starts_with(dir) {
            continue;
        }
        let Ok(rel) = canonical_tmp.strip_prefix(dir) else {
            continue;
        };
        let mut current = dir.clone();
        if !ancestors.contains(&current) {
            ancestors.push(current.clone());
        }
        let components: Vec<_> = rel.components().collect();
        if components.len() > 1 {
            for comp in &components[..components.len() - 1] {
                current.push(comp);
                if !ancestors.contains(&current) {
                    ancestors.push(current.clone());
                }
            }
        }
    }
    ancestors
}

/// 生成 macOS Seatbelt (SBPL) 写受限配置。
/// Seatbelt 同类规则遵循「后写规则优先」，因此先放行全局读取与允许写入范围，再收紧敏感目录与 `.git/hooks`。
pub(crate) fn build_seatbelt_profile(
    canonical_cwd: &Path,
    canonical_tmp: &Path,
    write_workspace: bool,
    sensitive_dirs: &[PathBuf],
) -> String {
    let mut lines = vec![
        "(version 1)".to_owned(),
        "(allow default)".to_owned(),
        "(deny file-write*)".to_owned(),
        // 允许常规标准设备写入
        "(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/dtracehelper\") (literal \"/dev/tty\"))".to_owned(),
        // 允许写入单任务隔离临时目录
        format!("(allow file-write* (subpath \"{}\"))", escape_sbpl(canonical_tmp)),
    ];

    if write_workspace {
        lines.push(format!(
            "(allow file-write* (subpath \"{}\"))",
            escape_sbpl(canonical_cwd)
        ));
        // 锁定工作区内 .git/hooks，并禁止重命名/删除 .git 目录本身绕过该规则
        let git_dir = canonical_cwd.join(".git");
        let git_hooks = git_dir.join("hooks");
        lines.push(format!(
            "(deny file-write* (subpath \"{}\"))",
            escape_sbpl(&git_dir.join("config"))
        ));
        lines.push(format!(
            "(deny file-write* (subpath \"{}\"))",
            escape_sbpl(&git_hooks)
        ));
        lines.push(format!(
            "(deny file-write-unlink (literal \"{}\"))",
            escape_sbpl(&git_dir)
        ));
    }

    // 显式拦截常见持久化与启动项目录写入
    for launch_dir in ["/Library/LaunchAgents", "/Library/LaunchDaemons"] {
        lines.push(format!("(deny file-write* (subpath \"{launch_dir}\"))"));
    }
    if let Some(home) = dirs::home_dir() {
        let canonical_home = std::fs::canonicalize(&home).unwrap_or(home);
        let user_launch = canonical_home.join("Library").join("LaunchAgents");
        if !has_sbpl_control_chars(&user_launch) {
            lines.push(format!(
                "(deny file-write* (subpath \"{}\"))",
                escape_sbpl(&user_launch)
            ));
        }
    }

    // 对 MuseLink 自身数据目录与常见凭证目录禁止读写（若 job_temp 位于其内，则在最后逐级放行祖先元数据与 job_temp）
    for dir in sensitive_dirs {
        lines.push(format!(
            "(deny file-read* file-write* (subpath \"{}\"))",
            escape_sbpl(dir)
        ));
    }
    let meta_ancestors = collect_tmp_metadata_ancestors(canonical_tmp, sensitive_dirs);
    if !meta_ancestors.is_empty() {
        let literals: Vec<String> = meta_ancestors
            .iter()
            .map(|p| format!("(literal \"{}\")", escape_sbpl(p)))
            .collect();
        lines.push(format!("(allow file-read-metadata {})", literals.join(" ")));
    }
    lines.push(format!(
        "(allow file-read* file-write* (subpath \"{}\"))",
        escape_sbpl(canonical_tmp)
    ));

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::exec_policy::ExecMode;
    use crate::core::sandbox::{ExecCommand, JobLimits};
    use std::io::Read;

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run_shell(
        mode: ExecMode,
        script: &str,
        cwd: &Path,
        temp_dir: &Path,
        muse_home: Option<&Path>,
        write_workspace: bool,
    ) -> (i32, String, String) {
        let spec = ExecSpec {
            command: ExecCommand::Shell {
                mode,
                script: script.to_owned(),
            },
            cwd: cwd.to_path_buf(),
            temp_dir: temp_dir.to_path_buf(),
            sandboxed: true,
            write_workspace,
            limits: JobLimits::default(),
            muse_home: muse_home.map(Path::to_path_buf),
        };
        let (mut proc, _) = spawn_exec(&spec, None).unwrap();
        let (mut out_pipe, mut err_pipe) = proc.take_pipes().unwrap();
        let out_t = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out_pipe.read_to_string(&mut s);
            s
        });
        let err_t = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err_pipe.read_to_string(&mut s);
            s
        });
        let code = proc
            .wait_timeout(15_000)
            .unwrap()
            .expect("sandboxed macOS command timed out");
        proc.terminate();
        drop(proc);
        (code, out_t.join().unwrap(), err_t.join().unwrap())
    }

    #[test]
    fn seatbelt_profile_locks_git_hooks_and_sensitive_dirs() {
        let cwd = Path::new("/Users/tester/work/demo");
        let tmp = Path::new("/Users/tester/.muse-bridge/exec-tmp/job_1");
        let muse_home = PathBuf::from("/Users/tester/.muse-bridge");
        let profile = build_seatbelt_profile(cwd, tmp, true, &[muse_home]);
        assert!(profile.contains("(deny file-write*)"));
        assert!(profile.contains("(allow file-write* (subpath \"/Users/tester/work/demo\"))"));
        assert!(
            profile.contains("(deny file-write* (subpath \"/Users/tester/work/demo/.git/hooks\"))")
        );
        assert!(
            profile.contains("(deny file-write-unlink (literal \"/Users/tester/work/demo/.git\"))")
        );
        assert!(
            profile
                .contains("(deny file-read* file-write* (subpath \"/Users/tester/.muse-bridge\"))")
        );
        assert!(profile.contains(
            "(allow file-read-metadata (literal \"/Users/tester/.muse-bridge\") (literal \"/Users/tester/.muse-bridge/exec-tmp\"))"
        ));
        assert!(profile.ends_with(
            "(allow file-read* file-write* (subpath \"/Users/tester/.muse-bridge/exec-tmp/job_1\"))"
        ));
    }

    #[test]
    fn macos_detect_backend_reports_seatbelt() {
        assert_eq!(detect_backend(), SandboxBackend::MacosSeatbelt);
    }

    #[test]
    fn macos_seatbelt_enforces_workspace_git_hooks_and_muse_home_isolation() {
        let base = std::env::temp_dir().join(format!(
            "muse-macos-sandbox-{}",
            crate::core::token::generate()
        ));
        let _cleanup = Cleanup(base.clone());
        let workspace = base.join("workspace 工作区");
        let hooks = workspace.join(".git").join("hooks");
        let outside = base.join("outside");
        let muse_home = base.join("muse-home");
        let temp_dir = muse_home.join("exec-tmp").join("job_1");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&temp_dir).unwrap();
        std::fs::write(workspace.join("existing.txt"), "before\n").unwrap();
        std::fs::write(muse_home.join("token"), "SUPER_SECRET_TOKEN\n").unwrap();

        // 1) 只读快路径（write_workspace = false）：工作区不可写，但 job_temp 可读写
        let ro_target = workspace.join("ro-fail.txt");
        let ro_tmp = temp_dir.join("ro-scratch.txt");
        let (code, _, _) = run_shell(
            ExecMode::Sh,
            &format!("echo no > '{}'", ro_target.display()),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            false,
        );
        assert_ne!(code, 0, "read-only Seatbelt must reject workspace writes");
        assert!(!ro_target.exists());

        let (code, _, err) = run_shell(
            ExecMode::Sh,
            &format!(
                "echo ok-tmp > '{}' && cat '{}'",
                ro_tmp.display(),
                ro_tmp.display()
            ),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            false,
        );
        assert_eq!(
            code, 0,
            "read-only Seatbelt must allow job_temp read/write, stderr={err}"
        );
        assert!(std::fs::read_to_string(&ro_tmp).unwrap().contains("ok-tmp"));

        // 2) 写模式（write_workspace = true）：工作区与 job_temp 均可写，且 zsh/bash 正常
        let inside_file = workspace.join("ok.txt");
        let tmp_file = temp_dir.join("scratch.txt");
        let (code, _, err) = run_shell(
            ExecMode::Zsh,
            &format!(
                "echo hello > '{}' && echo scratch > '{}'",
                inside_file.display(),
                tmp_file.display()
            ),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_eq!(code, 0, "workspace/temp write should succeed, stderr={err}");
        assert!(
            std::fs::read_to_string(&inside_file)
                .unwrap()
                .contains("hello")
        );
        assert!(
            std::fs::read_to_string(&tmp_file)
                .unwrap()
                .contains("scratch")
        );

        // 3) 写工作区外部（含通过工作区内符号链接逃逸）必须被内核拒绝
        let outside_file = outside.join("escape.txt");
        let (code, _, _) = run_shell(
            ExecMode::Zsh,
            &format!("echo pwn > '{}'", outside_file.display()),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_ne!(code, 0, "outside write must fail under Seatbelt");
        assert!(!outside_file.exists());

        let escape_link = workspace.join("escape-link");
        std::os::unix::fs::symlink(&outside, &escape_link).unwrap();
        let via_link = escape_link.join("via-link.txt");
        let (code, _, _) = run_shell(
            ExecMode::Sh,
            &format!("echo pwn > '{}'", via_link.display()),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_ne!(code, 0, "symlink escape write must fail under Seatbelt");
        assert!(!outside.join("via-link.txt").exists());

        // 4) 工作区内 .git/hooks 不可写，且禁止通过重命名 .git 目录绕过
        let hook_file = hooks.join("pre-commit");
        let (code, _, _) = run_shell(
            ExecMode::Sh,
            &format!("echo '#!/bin/sh' > '{}'", hook_file.display()),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_ne!(code, 0, "Seatbelt must block writes to .git/hooks");
        assert!(!hook_file.exists());

        let git_dir = workspace.join(".git");
        let config = git_dir.join("config");
        std::fs::write(&config, "original").unwrap();
        for command in [
            "echo altered > .git/config",
            "mv .git/config .git/other",
            "echo altered > replacement && mv -f replacement .git/config",
        ] {
            let (code, _, _) = run_shell(
                ExecMode::Sh,
                command,
                &workspace,
                &temp_dir,
                Some(&muse_home),
                true,
            );
            assert_ne!(code, 0, "{command}");
            assert_eq!(std::fs::read_to_string(&config).unwrap(), "original");
        }
        let git_bak = workspace.join(".git.bak");
        let (code, _, _) = run_shell(
            ExecMode::Sh,
            &format!("mv '{}' '{}'", git_dir.display(), git_bak.display()),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_ne!(
            code, 0,
            "Seatbelt must block renaming .git to bypass hooks lock"
        );
        assert!(git_dir.is_dir());
        assert!(!git_bak.exists());

        // 5) muse_home/token 既不可读也不可写，且 ls muse_home 被拒绝，但 TMPDIR realpath 遍历仍可用
        let token_file = muse_home.join("token");
        let (code, out, _) = run_shell(
            ExecMode::Sh,
            &format!("cat '{}'", token_file.display()),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_ne!(code, 0, "Seatbelt must block reading muse_home/token");
        assert!(!out.contains("SUPER_SECRET_TOKEN"));

        let (code, _, _) = run_shell(
            ExecMode::Sh,
            &format!("echo tamper > '{}'", token_file.display()),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_ne!(code, 0, "Seatbelt must block writing muse_home/token");
        assert_eq!(
            std::fs::read_to_string(&token_file).unwrap(),
            "SUPER_SECRET_TOKEN\n"
        );

        let (code, out, _) = run_shell(
            ExecMode::Sh,
            &format!("ls '{}'", muse_home.display()),
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_ne!(code, 0, "Seatbelt must block listing muse_home");
        assert!(!out.contains("token"));

        // 通过祖先目录 file-read-metadata 放行验证对 TMPDIR 的路径遍历正常
        let (code, out, err) = run_shell(
            ExecMode::Sh,
            "cd \"$TMPDIR\" && pwd -P",
            &workspace,
            &temp_dir,
            Some(&muse_home),
            true,
        );
        assert_eq!(
            code, 0,
            "traversing TMPDIR under muse_home must succeed, stderr={err}"
        );
        let expected_tmp = std::fs::canonicalize(&temp_dir).unwrap();
        assert_eq!(out.trim(), expected_tmp.to_string_lossy());
    }

    #[test]
    fn macos_sensitive_dirs_protect_children_of_home_and_reject_control_chars() {
        let base = std::env::temp_dir().join(format!(
            "muse-macos-sens-{}",
            crate::core::token::generate()
        ));
        let _cleanup = Cleanup(base.clone());
        let fake_home = base.join("fake-home");
        let muse_home = fake_home.join(".muse-bridge");
        let nested_cwd = muse_home.join("files").join("demo");
        std::fs::create_dir_all(&nested_cwd).unwrap();

        let canonical_fake_home = std::fs::canonicalize(&fake_home).unwrap();
        let canonical_muse_home = std::fs::canonicalize(&muse_home).unwrap();
        let canonical_nested_cwd = std::fs::canonicalize(&nested_cwd).unwrap();

        // 当工作区本身是外层父目录（模拟 cwd == ~）时，其子目录 muse_home 仍须保留在遮蔽集合中
        let when_parent = collect_macos_sensitive_dirs(Some(&muse_home), &canonical_fake_home);
        assert!(
            when_parent.contains(&canonical_muse_home),
            "muse_home must remain masked when workspace is its parent directory"
        );

        // 当工作区明确位于 muse_home 内部（如测试夹具）时，跳过该祖先以防把工作区自身锁死
        let when_inside = collect_macos_sensitive_dirs(Some(&muse_home), &canonical_nested_cwd);
        assert!(
            !when_inside.contains(&canonical_muse_home),
            "ancestor muse_home must be skipped when workspace is inside it"
        );

        // 含换行/回车/NUL 控制字符的路径必须被 SBPL 校验拒绝
        assert!(validate_sbpl_path(Path::new("/tmp/ok-path")).is_ok());
        assert!(validate_sbpl_path(Path::new("/tmp/bad\npath")).is_err());
        assert!(validate_sbpl_path(Path::new("/tmp/bad\rpath")).is_err());
        assert!(validate_sbpl_path(Path::new("/tmp/bad\0path")).is_err());
    }
}
