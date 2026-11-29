// core/zfs.rs - Export and import ZFS pools (the "eject" of a ZFS drive).
//
// Privileged work goes through `pkexec <abs zpool> <args>`, so the desktop
// authentication prompt appears and fim never handles a password. Every
// command is an argument list with absolute binaries, a null stdin and
// bounded output. Execution sits behind `ZfsRunner` so tests use a fake.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Longest accepted pool name (ZFS itself limits dataset names to 255).
const MAX_POOL_NAME: usize = 255;
/// Output cap per stream; anything beyond it is drained and dropped.
const MAX_OUTPUT_BYTES: u64 = 64 * 1024;
/// Most importable pools offered in the picker.
pub const MAX_POOLS: usize = 64;
/// Longest status-bar error text.
const MAX_ERR_CHARS: usize = 200;

/// Captured result of one command.
#[derive(Debug, Clone, Default)]
pub struct CmdOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `zpool <args>` with privileges. The real implementation uses
/// pkexec; tests substitute a fake.
pub trait ZfsRunner: Send + Sync {
    fn run(&self, zpool_args: &[&str]) -> Result<CmdOutput, String>;
}

/// Real runner: `setsid -w pkexec <abs zpool> <args>`.
pub struct PkexecRunner;

/// pkexec and setsid are pinned: a `$PATH` search could pick a planted
/// binary that then runs the privileged request.
pub const PKEXEC_PATH: &str = "/usr/bin/pkexec";
pub const SETSID_PATH: &str = "/usr/bin/setsid";
/// Directories searched for `zpool`, in order, when `FIM_ZPOOL` is unset.
pub const ZPOOL_DIRS: &[&str] = &["/usr/bin", "/usr/sbin", "/sbin", "/usr/local/sbin"];

/// A binary that may be run with privileges is a regular file owned by
/// `owner_uid` (root in production) that is not writable by group or others.
pub fn check_trusted(path: &Path, owner_uid: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.uid() != owner_uid {
        return Err(format!("{} is not owned by root, refusing to run it with privileges", path.display()));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(format!("{} is writable by group or others, refusing to run it with privileges", path.display()));
    }
    Ok(())
}

/// Find `zpool`: the `FIM_ZPOOL` override (must be absolute) first, then each
/// of `dirs` in order. The first file found is the one used and must pass
/// `check_trusted`; an untrusted file is an error, never skipped for a later
/// candidate.
pub fn resolve_zpool_in(env_override: Option<&str>, dirs: &[&str], owner_uid: u32) -> Result<PathBuf, String> {
    let candidate = match env_override.filter(|v| !v.is_empty()) {
        Some(v) => {
            let p = PathBuf::from(v);
            if !p.is_absolute() {
                return Err("FIM_ZPOOL must be an absolute path".to_string());
            }
            if !p.is_file() {
                return Err(format!("FIM_ZPOOL points to a missing file: {}", p.display()));
            }
            p
        }
        None => dirs
            .iter()
            .map(|d| Path::new(d).join("zpool"))
            .find(|p| p.is_file())
            .ok_or_else(|| "zfs not installed (zpool not found)".to_string())?,
    };
    check_trusted(&candidate, owner_uid)?;
    Ok(candidate)
}

fn resolve_zpool() -> Result<PathBuf, String> {
    resolve_zpool_in(std::env::var("FIM_ZPOOL").ok().as_deref(), ZPOOL_DIRS, 0)
}

/// A pinned helper must exist and be trusted.
fn pinned(path: &str, what: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    if !p.is_file() {
        return Err(format!("{what} not found at {path}"));
    }
    check_trusted(&p, 0)?;
    Ok(p)
}

/// Login name of the real user (getpwuid_r on the real uid, never an
/// environment variable).
pub fn current_username() -> Option<String> {
    let uid = unsafe { libc::getuid() };
    let mut buf = vec![0u8; 1024];
    loop {
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let rc = unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr().cast(), buf.len(), &mut result) };
        if rc == libc::ERANGE && buf.len() < 64 * 1024 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() {
            return None;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) };
        return name.to_str().ok().map(str::to_owned);
    }
}

/// Where imported pools mount: `/run/media/<user>`.
pub fn altroot_for(user: &str) -> Result<PathBuf, String> {
    let ok = !user.is_empty()
        && user.len() <= 32
        && user.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && user.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if !ok {
        return Err("cannot determine a safe mount location for this user".to_string());
    }
    Ok(Path::new("/run/media").join(user))
}

/// The altroot for the real user.
pub fn default_altroot() -> Result<PathBuf, String> {
    let user = current_username().ok_or_else(|| "cannot determine the current user".to_string())?;
    altroot_for(&user)
}

/// An altroot must be absolute and made of plain components only (no `..`,
/// no `.`), and must not be `/` itself.
pub fn valid_altroot(path: &Path) -> bool {
    use std::path::Component;
    let mut comps = path.components();
    comps.next() == Some(Component::RootDir)
        && path.components().count() > 1
        && path.components().skip(1).all(|c| matches!(c, Component::Normal(n) if !n.to_string_lossy().contains(['\0', '\n'])))
}

impl ZfsRunner for PkexecRunner {
    fn run(&self, zpool_args: &[&str]) -> Result<CmdOutput, String> {
        let zpool = resolve_zpool()?;
        let pkexec = pinned(PKEXEC_PATH, "pkexec")?;
        let setsid = pinned(SETSID_PATH, "setsid (needed to keep pkexec off the terminal)")?;
        let argv = build_argv(&pkexec, &zpool, zpool_args);
        let mut child = Command::new(setsid)
            .args(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to run pkexec: {e}"))?;
        let out = child.stdout.take().map(drain_capped);
        let err = child.stderr.take().map(drain_capped);
        let status = child.wait().map_err(|e| format!("failed to wait for zpool: {e}"))?;
        Ok(CmdOutput {
            code: status.code(),
            stdout: out.map(|h| h.join().unwrap_or_default()).unwrap_or_default(),
            stderr: err.map(|h| h.join().unwrap_or_default()).unwrap_or_default(),
        })
    }
}

/// Arguments after `setsid`: `-w <pkexec> <zpool> <args...>`. setsid gives
/// pkexec its own session, so it cannot fall back to the TUI's /dev/tty for a
/// password prompt and uses the desktop authentication agent.
pub fn build_argv(pkexec: &std::path::Path, zpool: &std::path::Path, zpool_args: &[&str]) -> Vec<std::ffi::OsString> {
    let mut v: Vec<std::ffi::OsString> = vec!["-w".into(), pkexec.into(), zpool.into()];
    v.extend(zpool_args.iter().map(std::ffi::OsString::from));
    v
}

/// Read up to the cap on a thread, then discard the rest so the child never
/// blocks on a full pipe.
fn drain_capped<R: Read + Send + 'static>(mut r: R) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut r).take(MAX_OUTPUT_BYTES).read_to_end(&mut buf);
        let _ = std::io::copy(&mut r, &mut std::io::sink());
        String::from_utf8_lossy(&buf).into_owned()
    })
}

/// `^[A-Za-z0-9][A-Za-z0-9_.:-]*$`, at most 255 chars. Rejects a leading dash
/// so a name can never become an option.
pub fn valid_pool_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_POOL_NAME {
        return false;
    }
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    first_ok && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

/// The pool behind a mounted dataset (`tank/media/photos` -> `tank`); `None`
/// when the result is not a valid pool name.
pub fn pool_from_dataset(dataset: &str) -> Option<&str> {
    let pool = dataset.split('/').next()?;
    valid_pool_name(pool).then_some(pool)
}

/// Pool names from `zpool import` output (the `pool: NAME` lines; see the
/// example in `man zpool-import`). Invalid names are skipped, duplicates
/// dropped, and the list is capped at `MAX_POOLS`.
pub fn parse_importable(output: &str) -> Vec<String> {
    let mut pools: Vec<String> = Vec::new();
    for line in output.lines() {
        let Some(rest) = line.trim_start().strip_prefix("pool:") else { continue };
        let name = rest.trim();
        if valid_pool_name(name) && !pools.iter().any(|p| p == name) {
            pools.push(name.to_string());
            if pools.len() >= MAX_POOLS {
                break;
            }
        }
    }
    pools
}

/// First non-empty line, control characters stripped, clipped.
pub fn clean_error_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let cleaned: String = line.chars().filter(|c| !c.is_control()).take(MAX_ERR_CHARS).collect();
    cleaned.trim().to_string()
}

fn failure(out: &CmdOutput) -> String {
    match out.code {
        Some(126) => return "authentication dismissed".to_string(),
        Some(127) => return "not authorized".to_string(),
        _ => {}
    }
    let line = clean_error_line(&out.stderr);
    if !line.is_empty() {
        return line;
    }
    match out.code {
        Some(c) => format!("zpool exited with code {c}"),
        None => "zpool was terminated".to_string(),
    }
}

/// `zpool export <pool>` (never `-f`).
pub fn export_pool(runner: &dyn ZfsRunner, pool: &str) -> Result<(), String> {
    if !valid_pool_name(pool) {
        return Err("invalid pool name".to_string());
    }
    let out = runner.run(&["export", pool])?;
    if out.code == Some(0) { Ok(()) } else { Err(failure(&out)) }
}

/// `zpool import` with no arguments: the pools that can be imported.
pub fn list_importable(runner: &dyn ZfsRunner) -> Result<Vec<String>, String> {
    let out = runner.run(&["import"])?;
    if out.code == Some(0) { Ok(parse_importable(&out.stdout)) } else { Err(failure(&out)) }
}

/// `zpool import -R <altroot> -o mntopts=nosuid,nodev <pool>`: datasets mount
/// under the altroot with setuid and device nodes disabled, so a foreign pool
/// cannot place a setuid binary or device node on the running system.
pub fn import_pool(runner: &dyn ZfsRunner, pool: &str, altroot: &Path) -> Result<(), String> {
    if !valid_pool_name(pool) {
        return Err("invalid pool name".to_string());
    }
    if !valid_altroot(altroot) {
        return Err("invalid mount location".to_string());
    }
    let altroot = altroot.to_str().ok_or_else(|| "invalid mount location".to_string())?;
    let out = runner.run(&["import", "-R", altroot, "-o", "mntopts=nosuid,nodev", pool])?;
    if out.code == Some(0) { Ok(()) } else { Err(failure(&out)) }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Fake runner: records argument lists, returns a canned result.
    pub struct FakeRunner {
        pub calls: Mutex<Vec<Vec<String>>>,
        pub result: Mutex<Result<CmdOutput, String>>,
    }

    impl FakeRunner {
        pub fn new(result: Result<CmdOutput, String>) -> Self {
            Self { calls: Mutex::new(Vec::new()), result: Mutex::new(result) }
        }
        pub fn ok(stdout: &str) -> Self {
            Self::new(Ok(CmdOutput { code: Some(0), stdout: stdout.into(), stderr: String::new() }))
        }
        pub fn failed(code: i32, stderr: &str) -> Self {
            Self::new(Ok(CmdOutput { code: Some(code), stdout: String::new(), stderr: stderr.into() }))
        }
    }

    impl ZfsRunner for FakeRunner {
        fn run(&self, zpool_args: &[&str]) -> Result<CmdOutput, String> {
            self.calls.lock().unwrap().push(zpool_args.iter().map(|s| s.to_string()).collect());
            self.result.lock().unwrap().clone()
        }
    }

    // Format taken from the `zpool import` example in zpool-import(8)
    // (/usr/share/man/man8/zpool-import.8.gz on this machine): lines are
    // indented `pool:`, `id:`, `state:`, `action:`, `config:`.
    const IMPORT_SAMPLE: &str = "\
   pool: tank
     id: 15451357997522795478
  state: ONLINE
 action: The pool can be imported using its name or numeric identifier.
 config:

        tank        ONLINE
          mirror-0  ONLINE
            sda     ONLINE
            sdb     ONLINE

   pool: backup-2
     id: 1234
  state: DEGRADED
 config:

        backup-2    DEGRADED
          sdc       ONLINE
";

    #[test]
    fn argv_runs_pkexec_in_its_own_session() {
        let argv = build_argv(std::path::Path::new("/usr/bin/pkexec"), std::path::Path::new("/usr/bin/zpool"), &["export", "tank"]);
        let s: Vec<&str> = argv.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(s, ["-w", "/usr/bin/pkexec", "/usr/bin/zpool", "export", "tank"]);
    }

    #[test]
    fn pool_comes_from_text_before_first_slash() {
        assert_eq!(pool_from_dataset("tank/media/photos"), Some("tank"));
        assert_eq!(pool_from_dataset("tank"), Some("tank"));
        assert_eq!(pool_from_dataset("/tank"), None);
        assert_eq!(pool_from_dataset("-tank/x"), None);
        assert_eq!(pool_from_dataset(""), None);
    }

    #[test]
    fn name_validation() {
        for ok in ["tank", "Tank_1", "a.b:c-d", "9pool"] {
            assert!(valid_pool_name(ok), "{ok}");
        }
        for bad in ["", "-f", "-tank", "my pool", "a;b", "a$b", "a`b`", "a|b", "a/b", "a&b", "a\nb", "_x", ".x", "p\u{e9}"] {
            assert!(!valid_pool_name(bad), "{bad:?}");
        }
        assert!(valid_pool_name(&"a".repeat(255)));
        assert!(!valid_pool_name(&"a".repeat(256)));
    }

    #[test]
    fn import_output_is_parsed() {
        assert_eq!(parse_importable(IMPORT_SAMPLE), vec!["tank".to_string(), "backup-2".to_string()]);
    }

    #[test]
    fn import_parse_skips_invalid_and_duplicates_and_caps() {
        let text = "pool: -f\n pool: ok\npool: ok\npool: a b\n";
        assert_eq!(parse_importable(text), vec!["ok".to_string()]);
        let many: String = (0..200).map(|i| format!("   pool: p{i}\n")).collect();
        assert_eq!(parse_importable(&many).len(), MAX_POOLS);
        assert!(parse_importable("no pools available to import\n").is_empty());
    }

    #[test]
    fn error_line_is_first_line_clean_and_clipped() {
        assert_eq!(clean_error_line("\n\ncannot export 'tank': pool is busy\nmore"), "cannot export 'tank': pool is busy");
        assert_eq!(clean_error_line("bad\u{1b}[31m\u{7}x"), "bad[31mx");
        assert_eq!(clean_error_line(&"x".repeat(500)).chars().count(), MAX_ERR_CHARS);
        assert_eq!(clean_error_line(""), "");
    }

    #[test]
    fn export_runs_plain_export_without_force() {
        let r = FakeRunner::ok("");
        export_pool(&r, "tank").unwrap();
        assert_eq!(*r.calls.lock().unwrap(), vec![vec!["export".to_string(), "tank".to_string()]]);
    }

    #[test]
    fn invalid_names_never_reach_the_runner() {
        let r = FakeRunner::ok("");
        assert!(export_pool(&r, "-f").is_err());
        assert!(import_pool(&r, "a b", Path::new("/run/media/u")).is_err());
        assert!(import_pool(&r, "tank", Path::new("relative")).is_err());
        assert!(import_pool(&r, "tank", Path::new("/run/media/../etc")).is_err());
        assert!(import_pool(&r, "tank", Path::new("/")).is_err());
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn altroot_is_under_run_media_for_safe_user_names() {
        assert_eq!(altroot_for("alice").unwrap(), PathBuf::from("/run/media/alice"));
        assert_eq!(altroot_for("le_4rchitect").unwrap(), PathBuf::from("/run/media/le_4rchitect"));
        for bad in ["", "..", "a/b", "-x", "a b", "a\nb", &"u".repeat(33)] {
            assert!(altroot_for(bad).is_err(), "{bad:?}");
        }
        assert!(valid_altroot(Path::new("/run/media/alice")));
    }

    #[test]
    fn real_uid_lookup_returns_a_name() {
        let name = current_username().expect("passwd entry for the current uid");
        assert!(!name.is_empty());
    }

    #[test]
    fn trust_check_enforces_owner_and_mode() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("zpool");
        std::fs::write(&f, b"#!/bin/sh\n").unwrap();
        let me = std::fs::metadata(&f).unwrap().uid();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(check_trusted(&f, me).is_ok());
        // Wrong owner.
        assert!(check_trusted(&f, me + 1).unwrap_err().contains("not owned by root"));
        // Group or world writable.
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(check_trusted(&f, me).unwrap_err().contains("writable"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o757)).unwrap();
        assert!(check_trusted(&f, me).is_err());
        // Directories are not binaries.
        assert!(check_trusted(d.path(), me).is_err());
    }

    #[test]
    fn zpool_resolution_order_env_then_dirs_first_match_wins() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let t = tempfile::tempdir().unwrap();
        let mk = |sub: &str, mode: u32| {
            let d = t.path().join(sub);
            std::fs::create_dir_all(&d).unwrap();
            let f = d.join("zpool");
            std::fs::write(&f, b"x").unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(mode)).unwrap();
            d
        };
        let (a, b) = (mk("a", 0o755), mk("b", 0o755));
        let me = std::fs::metadata(a.join("zpool")).unwrap().uid();
        let dirs = [a.to_str().unwrap(), b.to_str().unwrap()];
        assert_eq!(resolve_zpool_in(None, &dirs, me).unwrap(), a.join("zpool"));
        // The env override beats the directory list.
        let over = b.join("zpool");
        assert_eq!(resolve_zpool_in(over.to_str(), &dirs, me).unwrap(), over);
        // Empty override is ignored; relative override is refused.
        assert_eq!(resolve_zpool_in(Some(""), &dirs, me).unwrap(), a.join("zpool"));
        assert!(resolve_zpool_in(Some("zpool"), &dirs, me).unwrap_err().contains("absolute"));
        // An untrusted first match is an error, not skipped for a later one.
        std::fs::set_permissions(a.join("zpool"), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(resolve_zpool_in(None, &dirs, me).is_err());
        // Nothing found.
        assert!(resolve_zpool_in(None, &["/nonexistent-dir-for-fim"], me).unwrap_err().contains("not installed"));
    }

    #[test]
    fn pinned_binaries_are_absolute_usr_bin_paths() {
        assert_eq!(PKEXEC_PATH, "/usr/bin/pkexec");
        assert_eq!(SETSID_PATH, "/usr/bin/setsid");
        assert_eq!(ZPOOL_DIRS, ["/usr/bin", "/usr/sbin", "/sbin", "/usr/local/sbin"]);
    }

    #[test]
    fn failures_use_stderr_or_pkexec_codes() {
        let e = export_pool(&FakeRunner::failed(1, "cannot export 'tank': pool is busy\n"), "tank").unwrap_err();
        assert_eq!(e, "cannot export 'tank': pool is busy");
        assert_eq!(export_pool(&FakeRunner::failed(126, ""), "tank").unwrap_err(), "authentication dismissed");
        assert_eq!(export_pool(&FakeRunner::failed(127, ""), "tank").unwrap_err(), "not authorized");
        assert_eq!(export_pool(&FakeRunner::failed(2, ""), "tank").unwrap_err(), "zpool exited with code 2");
        let missing = FakeRunner::new(Err("zfs not installed".into()));
        assert_eq!(export_pool(&missing, "tank").unwrap_err(), "zfs not installed");
    }

    #[test]
    fn list_and_import_use_expected_arguments() {
        let r = FakeRunner::ok(IMPORT_SAMPLE);
        assert_eq!(list_importable(&r).unwrap().len(), 2);
        import_pool(&r, "tank", Path::new("/run/media/alice")).unwrap();
        let calls = r.calls.lock().unwrap();
        assert_eq!(calls[0], vec!["import".to_string()]);
        assert_eq!(
            calls[1],
            ["import", "-R", "/run/media/alice", "-o", "mntopts=nosuid,nodev", "tank"].map(String::from).to_vec()
        );
    }
}
