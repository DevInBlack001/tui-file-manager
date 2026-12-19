// src/preview/video.rs
// Video thumbnail preview via ffmpegthumbnailer(1) + chafa(1).
//
// Workflow:
//   1. Write a thumbnail PNG to a temp path under $XDG_RUNTIME_DIR.
//   2. Use a Drop guard to clean it up on any exit path.
//   3. Call image::render() on the thumbnail.

const FFTHUMB_PATH: &str = "/usr/bin/ffmpegthumbnailer";
/// Subprocess timeout in seconds.
const FFTHUMB_TIMEOUT_SECS: u64 = 15;

/// Render a video file by extracting a thumbnail frame and passing it through
/// the image renderer. Returns `Unavailable` if ffmpegthumbnailer is absent,
/// XDG_RUNTIME_DIR is unset, or the subprocess fails.
pub fn render(
    path: &std::path::Path,
    width: u16,
    height: u16,
    truecolor: bool,
    graphics: Option<&str>,
    passthrough: Option<&str>,
) -> crate::preview::PreviewContent {
    // TOCTOU guard.
    if path.is_symlink() {
        return crate::preview::PreviewContent::Unavailable(
            "preview not available for symbolic links".to_owned(),
        );
    }

    if !std::path::Path::new(FFTHUMB_PATH).exists() {
        return crate::preview::PreviewContent::Unavailable(
            "ffmpegthumbnailer not installed (pacman -S ffmpegthumbnailer)".to_owned(),
        );
    }

    let path_str = match path.to_str() {
        Some(s) => s,
        None => {
            return crate::preview::PreviewContent::Unavailable(
                "video path contains non-UTF-8 characters".to_owned(),
            );
        }
    };

    // Require XDG_RUNTIME_DIR for the temp file; do not fall back to /tmp
    // because that directory may be world-readable on some systems.
    let runtime_dir = match std::env::var("XDG_RUNTIME_DIR") {
        Ok(d) if !d.is_empty() => d,
        _ => {
            return crate::preview::PreviewContent::Unavailable(
                "XDG_RUNTIME_DIR is not set; cannot create video thumbnail".to_owned(),
            );
        }
    };

    // The name is created exclusively (O_EXCL, mode 0600): a predictable or
    // pre-planted name can never be reused or followed.
    let thumb_path = match create_thumb_file(std::path::Path::new(&runtime_dir)) {
        Ok(p) => p,
        Err(e) => {
            return crate::preview::PreviewContent::Unavailable(format!(
                "cannot create video thumbnail file: {e}"
            ));
        }
    };

    // The guard removes the temp file when it is dropped, regardless of how
    // we exit this function.
    let _cleanup = TempFileGuard::new(thumb_path.clone());

    let thumb_str = match thumb_path.to_str() {
        Some(s) => s,
        None => {
            return crate::preview::PreviewContent::Unavailable(
                "thumb path contains non-UTF-8 characters".to_owned(),
            );
        }
    };

    // Scale: ffmpegthumbnailer wants pixel size; width * 8 is a reasonable
    // heuristic (each terminal cell ~8px wide).
    let size_arg = format!("{}", (width as u32) * 8);

    match run_ffthumb(path_str, thumb_str, &size_arg) {
        Ok(()) => {}
        Err(msg) => return crate::preview::PreviewContent::Unavailable(msg),
    }

    // Verify the output file was created (ffmpegthumbnailer returns 0 on some
    // errors without writing anything).
    if std::fs::metadata(&thumb_path).map(|m| m.len() == 0).unwrap_or(true) {
        return crate::preview::PreviewContent::Unavailable(
            "ffmpegthumbnailer did not produce a thumbnail (unsupported format?)".to_owned(),
        );
    }

    // The thumb file is a real file, not a symlink we created; safe to pass
    // to image::render which does its own symlink check.
    crate::preview::image::render(&thumb_path, width, height, truecolor, graphics, passthrough)
}

/// Spawn ffmpegthumbnailer and wait up to FFTHUMB_TIMEOUT_SECS.
fn run_ffthumb(path_str: &str, thumb_str: &str, size_arg: &str) -> Result<(), String> {
    let mut child = std::process::Command::new(FFTHUMB_PATH)
        .args([
            "-i", path_str,
            "-o", thumb_str,
            "-s", size_arg,
            "-t", "10%",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to start ffmpegthumbnailer: {}", e))?;

    let timeout = std::time::Duration::from_secs(FFTHUMB_TIMEOUT_SECS);
    let exited = wait_with_timeout(&mut child, timeout);
    if !exited {
        let _ = child.kill();
        return Err("ffmpegthumbnailer timed out (>15 s)".to_owned());
    }

    match child.wait() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!(
            "ffmpegthumbnailer exited with status {}",
            status
        )),
        Err(e) => Err(format!("ffmpegthumbnailer wait error: {}", e)),
    }
}

/// Poll a child process for up to `timeout`, returning true if it exited.
fn wait_with_timeout(child: &mut std::process::Child, timeout: std::time::Duration) -> bool {
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => {}
            Err(_) => return false,
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// 16 hex characters from the kernel's random source.
fn random_hex16() -> String {
    let mut buf = [0u8; 8];
    // getrandom(2) with flags 0 never blocks once the kernel is seeded.
    let n = unsafe { libc::getrandom(buf.as_mut_ptr().cast(), buf.len(), 0) };
    if n != buf.len() as isize {
        // Fall back to clock and pid; O_EXCL below still guards collisions.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        buf = (t ^ ((std::process::id() as u64) << 32)).to_le_bytes();
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// Create a fresh `fim-thumb-<random>.png` in `dir` with O_EXCL and mode
/// 0600, retrying on a name collision.
pub(crate) fn create_thumb_file(dir: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut last = None;
    for _ in 0..16 {
        let path = dir.join(format!("fim-thumb-{}.png", random_hex16()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
        {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free thumbnail name")))
}

/// RAII guard that removes a temp file when dropped.
pub(crate) struct TempFileGuard {
    path: std::path::PathBuf,
}

impl TempFileGuard {
    pub(crate) fn new(path: std::path::PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        // Best-effort removal; ignore errors (the file might never have been
        // created if ffmpegthumbnailer failed before writing).
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn thumb_names_are_exclusive_private_and_unpredictable() {
        let d = tempfile::tempdir().unwrap();
        let a = create_thumb_file(d.path()).unwrap();
        let b = create_thumb_file(d.path()).unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o600);
        assert_ne!(random_hex16(), random_hex16());
    }

    #[test]
    fn planted_symlink_name_is_never_followed() {
        let d = tempfile::tempdir().unwrap();
        let victim = d.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        // Whatever name is chosen, O_EXCL refuses an existing symlink.
        let p = d.path().join("fim-thumb-planted.png");
        std::os::unix::fs::symlink(&victim, &p).unwrap();
        let r = std::fs::OpenOptions::new().write(true).create_new(true).open(&p);
        assert!(r.is_err());
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    }
}

