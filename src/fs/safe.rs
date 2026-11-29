// fs/safe.rs - The one way preview and MIME probes open untrusted paths.
//
// Opening a FIFO blocks until a writer appears, and a device node (or
// /dev/tty) can block or read live input, so a file named `zzz.ts` that is
// really a FIFO would hang whichever thread probed it. Every probe goes
// through `open_regular`: it requires a regular file (checked with
// `symlink_metadata`, so symlinks are rejected too), opens with
// O_NONBLOCK | O_NOFOLLOW so even a race that swaps the file for a FIFO
// cannot block, and re-checks the type on the open descriptor.

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::Path;

/// Why a path was not opened.
#[derive(Debug)]
pub enum OpenError {
    /// Not a regular file; the string names what it is ("fifo", ...).
    NotRegular(&'static str),
    Io(io::Error),
}

impl OpenError {
    /// Short message for a preview pane. Never embeds the path.
    pub fn message(&self) -> String {
        match self {
            OpenError::NotRegular(kind) => format!("not a regular file ({kind})"),
            OpenError::Io(e) if e.kind() == io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
            OpenError::Io(e) => format!("cannot open file: {e}"),
        }
    }
}

/// Name of a non-regular file type.
pub fn kind_name(ft: std::fs::FileType) -> &'static str {
    if ft.is_symlink() {
        "symbolic link"
    } else if ft.is_dir() {
        "directory"
    } else if ft.is_fifo() {
        "fifo"
    } else if ft.is_socket() {
        "socket"
    } else if ft.is_char_device() {
        "character device"
    } else if ft.is_block_device() {
        "block device"
    } else {
        "special file"
    }
}

/// Open `path` for reading when it is a regular file, never blocking.
pub fn open_regular(path: &Path) -> Result<File, OpenError> {
    let meta = std::fs::symlink_metadata(path).map_err(OpenError::Io)?;
    if !meta.file_type().is_file() {
        return Err(OpenError::NotRegular(kind_name(meta.file_type())));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(path)
        .map_err(OpenError::Io)?;
    let opened = file.metadata().map_err(OpenError::Io)?;
    if !opened.file_type().is_file() {
        return Err(OpenError::NotRegular(kind_name(opened.file_type())));
    }
    Ok(file)
}

/// The first `max` bytes of a regular file, or `None` when it cannot be
/// opened safely or read.
pub fn read_head(path: &Path, max: u64) -> Option<Vec<u8>> {
    let file = open_regular(path).ok()?;
    let mut buf = Vec::new();
    file.take(max).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// True when `path` is a regular file (symlinks are not followed).
pub fn is_regular(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Create a FIFO at `path` with mkfifo(3).
    pub fn mkfifo(path: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }

    /// Run `f` on a thread and fail the test when it does not finish.
    pub fn within_timeout<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(Duration::from_secs(secs)).expect("operation hung")
    }

    #[test]
    fn fifo_is_rejected_without_blocking() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("zzz.ts");
        mkfifo(&p);
        let p2 = p.clone();
        let r = within_timeout(3, move || open_regular(&p2));
        assert!(matches!(r, Err(OpenError::NotRegular("fifo"))), "{r:?}");
        assert!(read_head(&p, 10).is_none());
    }

    #[test]
    fn symlink_and_dir_are_rejected_regular_is_read() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("f");
        std::fs::write(&f, b"hello").unwrap();
        let l = d.path().join("l");
        std::os::unix::fs::symlink(&f, &l).unwrap();
        assert!(matches!(open_regular(&l), Err(OpenError::NotRegular("symbolic link"))));
        assert!(matches!(open_regular(d.path()), Err(OpenError::NotRegular("directory"))));
        assert_eq!(read_head(&f, 3).unwrap(), b"hel");
        assert!(is_regular(&f) && !is_regular(&l));
    }

    #[test]
    fn dev_null_is_not_regular() {
        assert!(matches!(open_regular(Path::new("/dev/null")), Err(OpenError::NotRegular(_))));
    }
}
