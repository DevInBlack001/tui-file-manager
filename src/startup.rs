// startup.rs - Command-line paths: `fim <path>...` opens a folder, or the
// parent folder of a file with that file focused. Arguments may be plain
// paths or `file://` URIs (what other apps and the FileManager1 helper pass).
//
// Every argument is untrusted: it is bounded, rejected when it holds control
// characters, resolved with `canonicalize` (no symlinks remain afterwards),
// and must be a directory or a regular file (probed with the non-blocking
// safe-open helper, so a FIFO named on the command line cannot hang startup).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// At most this many arguments are looked at; the first usable one wins.
pub const MAX_ARGS: usize = 16;
/// Longest accepted argument, in bytes.
pub const MAX_ARG_LEN: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub enum StartTarget {
    /// Open this directory as the current folder.
    Dir(PathBuf),
    /// Open `dir` and focus the file `name` in it.
    File { dir: PathBuf, name: OsString },
}

/// What startup should do: the chosen target (None keeps the default start
/// directory) and messages for arguments that could not be used.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct StartPlan {
    pub target: Option<StartTarget>,
    pub notices: Vec<String>,
    /// `--choose-dir FILE`: pick mode. `C` writes the current folder here.
    pub choose_dir: Option<PathBuf>,
}

/// Parse the arguments after the program name (options such as `--help` are
/// handled by the caller before this). `cwd` anchors relative paths.
pub fn parse_args(args: &[String], cwd: &Path) -> Result<StartPlan, String> {
    let mut plan = StartPlan::default();
    let mut options_done = false;
    let mut seen = 0usize;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if !options_done && arg == "--choose-dir" {
            let Some(file) = it.next() else {
                return Err("--choose-dir needs a file argument".to_string());
            };
            if file.is_empty() || file.len() > MAX_ARG_LEN || file.chars().any(|c| c.is_control()) {
                return Err("invalid --choose-dir file".to_string());
            }
            let p = PathBuf::from(file);
            plan.choose_dir = Some(if p.is_absolute() { p } else { cwd.join(p) });
            continue;
        }
        if !options_done && arg == "--" {
            options_done = true;
            continue;
        }
        if !options_done && arg.starts_with('-') && arg != "-" {
            return Err(format!("unknown option '{}'", crate::sanitize::sanitize_display(&clip(arg, 40))));
        }
        seen += 1;
        if seen > MAX_ARGS {
            plan.notices.push(format!("only the first {MAX_ARGS} paths are considered"));
            break;
        }
        if plan.target.is_some() {
            continue;
        }
        match resolve_arg(arg, cwd) {
            Ok(t) => plan.target = Some(t),
            Err(why) => plan
                .notices
                .push(format!("cannot open {}: {why}", crate::sanitize::sanitize_display(&clip(arg, 80)))),
        }
    }
    Ok(plan)
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('\u{2026}');
        out
    }
}

/// Turn one argument into a start target.
pub fn resolve_arg(arg: &str, cwd: &Path) -> Result<StartTarget, &'static str> {
    if arg.is_empty() || arg.len() > MAX_ARG_LEN {
        return Err("invalid path length");
    }
    if arg.chars().any(|c| c.is_control()) {
        return Err("control characters in path");
    }
    let path = if arg.starts_with("file:") {
        if !arg.starts_with("file://") {
            return Err("unsupported URI");
        }
        // parse_paste percent-decodes and drops URIs with a non-local
        // authority (anything but empty or "localhost").
        let decoded = crate::mouse::parse_paste(arg).into_iter().next().ok_or("not a local file URI")?;
        if decoded.to_string_lossy().chars().any(|c| c.is_control()) {
            return Err("control characters in path");
        }
        decoded
    } else if arg.contains("://") {
        return Err("unsupported URI scheme");
    } else {
        let p = PathBuf::from(arg);
        if p.is_absolute() { p } else { cwd.join(p) }
    };

    let canon = std::fs::canonicalize(&path).map_err(|_| "no such file or folder")?;
    let meta = std::fs::symlink_metadata(&canon).map_err(|_| "no such file or folder")?;
    let ft = meta.file_type();
    if ft.is_dir() {
        return Ok(StartTarget::Dir(canon));
    }
    if ft.is_file() && crate::fs::safe::open_regular(&canon).is_ok() {
        let (Some(dir), Some(name)) = (canon.parent(), canon.file_name()) else {
            return Err("no parent folder");
        };
        return Ok(StartTarget::File { dir: dir.to_path_buf(), name: name.to_os_string() });
    }
    Err("not a folder or regular file")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn directory_arg_opens_that_directory() {
        let d = tempfile::tempdir().unwrap();
        let plan = parse_args(&args(&[d.path().to_str().unwrap()]), Path::new("/")).unwrap();
        assert_eq!(plan.target, Some(StartTarget::Dir(std::fs::canonicalize(d.path()).unwrap())));
        assert!(plan.notices.is_empty());
    }

    #[test]
    fn file_arg_opens_parent_with_file_focused() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.txt");
        std::fs::write(&f, b"x").unwrap();
        let plan = parse_args(&args(&[f.to_str().unwrap()]), Path::new("/")).unwrap();
        assert_eq!(
            plan.target,
            Some(StartTarget::File { dir: std::fs::canonicalize(d.path()).unwrap(), name: "a.txt".into() })
        );
    }

    #[test]
    fn first_usable_path_wins_and_earlier_failures_are_reported() {
        let d = tempfile::tempdir().unwrap();
        let good = d.path().to_str().unwrap();
        let plan = parse_args(&args(&["/nonexistent/zzz", good, "/tmp"]), Path::new("/")).unwrap();
        assert_eq!(plan.target, Some(StartTarget::Dir(std::fs::canonicalize(d.path()).unwrap())));
        assert_eq!(plan.notices.len(), 1);
        assert!(plan.notices[0].contains("/nonexistent/zzz"));
    }

    #[test]
    fn nonexistent_path_falls_back_with_a_notice() {
        let plan = parse_args(&args(&["/nonexistent/zzz"]), Path::new("/")).unwrap();
        assert_eq!(plan.target, None);
        assert_eq!(plan.notices.len(), 1);
    }

    #[test]
    fn no_args_is_the_default_start() {
        assert_eq!(parse_args(&[], Path::new("/")).unwrap(), StartPlan::default());
    }

    #[test]
    fn relative_paths_resolve_against_cwd() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        let t = resolve_arg("sub", d.path()).unwrap();
        assert_eq!(t, StartTarget::Dir(std::fs::canonicalize(d.path().join("sub")).unwrap()));
    }

    #[test]
    fn file_uris_are_percent_decoded() {
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("a b");
        std::fs::create_dir(&sub).unwrap();
        let uri = format!("file://{}/a%20b", d.path().display());
        assert_eq!(resolve_arg(&uri, Path::new("/")).unwrap(), StartTarget::Dir(std::fs::canonicalize(&sub).unwrap()));
        let uri = format!("file://localhost{}", sub.display());
        assert!(resolve_arg(&uri, Path::new("/")).is_ok());
    }

    #[test]
    fn remote_authority_and_other_schemes_are_rejected() {
        assert!(resolve_arg("file://evil.example/tmp", Path::new("/")).is_err());
        assert!(resolve_arg("file:/tmp", Path::new("/")).is_err());
        assert!(resolve_arg("http://example.com/tmp", Path::new("/")).is_err());
        assert!(resolve_arg("sftp://host/tmp", Path::new("/")).is_err());
    }

    #[test]
    fn control_characters_and_oversize_are_rejected() {
        assert!(resolve_arg("/tmp/a\nb", Path::new("/")).is_err());
        assert!(resolve_arg("file:///tmp/a%0Ab", Path::new("/")).is_err());
        assert!(resolve_arg("file:///tmp/a%00b", Path::new("/")).is_err());
        assert!(resolve_arg("/tmp/\u{1b}[31m", Path::new("/")).is_err());
        assert!(resolve_arg("", Path::new("/")).is_err());
        let long = format!("/{}", "a".repeat(MAX_ARG_LEN));
        assert!(resolve_arg(&long, Path::new("/")).is_err());
    }

    #[test]
    fn fifo_is_not_a_usable_target() {
        let d = tempfile::tempdir().unwrap();
        let fifo = d.path().join("pipe");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(resolve_arg(fifo.to_str().unwrap(), Path::new("/")).is_err());
    }

    #[test]
    fn symlinks_are_resolved_to_their_target() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("real")).unwrap();
        std::os::unix::fs::symlink(d.path().join("real"), d.path().join("link")).unwrap();
        let t = resolve_arg(d.path().join("link").to_str().unwrap(), Path::new("/")).unwrap();
        assert_eq!(t, StartTarget::Dir(std::fs::canonicalize(d.path().join("real")).unwrap()));
    }

    #[test]
    fn unknown_options_error_and_double_dash_allows_dash_names() {
        assert!(parse_args(&args(&["--bogus"]), Path::new("/")).is_err());
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("-odd")).unwrap();
        let plan = parse_args(&args(&["--", "-odd"]), d.path()).unwrap();
        assert!(plan.target.is_some());
    }

    #[test]
    fn only_sixteen_args_are_considered() {
        let mut v: Vec<String> = (0..16).map(|i| format!("/nonexistent/{i}")).collect();
        v.push("/tmp".to_string());
        let plan = parse_args(&v, Path::new("/")).unwrap();
        assert_eq!(plan.target, None);
        assert!(plan.notices.iter().any(|n| n.contains("only the first")));
    }

    #[test]
    fn notices_are_sanitized_and_clipped() {
        let plan = parse_args(&args(&["/nonexistent/\u{202e}x"]), Path::new("/")).unwrap();
        assert!(!plan.notices[0].contains('\u{202e}'));
    }

    #[test]
    fn parse_args_reads_choose_dir_file() {
        let plan = parse_args(&args(&["--choose-dir", "/tmp/pick"]), Path::new("/")).unwrap();
        assert_eq!(plan.choose_dir, Some(PathBuf::from("/tmp/pick")));
        assert_eq!(plan.target, None);
    }

    #[test]
    fn parse_args_choose_dir_without_value_errors() {
        assert!(parse_args(&args(&["--choose-dir"]), Path::new("/")).is_err());
    }

    #[test]
    fn choose_dir_target_is_not_treated_as_a_path_arg() {
        let plan = parse_args(&args(&["--choose-dir", "/tmp/pick", "/"]), Path::new("/")).unwrap();
        assert_eq!(plan.target, Some(StartTarget::Dir(PathBuf::from("/"))));
        assert!(plan.notices.is_empty());
    }

    #[test]
    fn choose_dir_relative_file_anchors_to_cwd() {
        let plan = parse_args(&args(&["--choose-dir", "out"]), Path::new("/srv")).unwrap();
        assert_eq!(plan.choose_dir, Some(PathBuf::from("/srv/out")));
    }
}
