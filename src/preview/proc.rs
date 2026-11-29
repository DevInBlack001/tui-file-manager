// preview/proc.rs - Run a helper process with bounded output and a deadline.
//
// `Command::output()` reads everything before returning, so a cap applied
// afterwards bounds nothing and a stuck tool blocks forever. `run_capped`
// reads at most `cap` bytes of stdout on a helper thread, kills the child as
// soon as the cap is reached or the deadline passes, and always reaps it.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// What a capped run produced.
#[derive(Debug)]
pub struct Capped {
    pub bytes: Vec<u8>,
    /// The child was stopped because it produced more than the cap.
    pub truncated: bool,
    /// The child exited successfully (always true when truncated).
    pub success: bool,
}

/// Run `cmd` with null stdin and stderr, reading at most `cap` bytes of
/// stdout within `timeout`. The caller pins `cmd`'s program path.
pub fn run_capped(mut cmd: Command, cap: u64, timeout: Duration) -> Result<Capped, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to start helper: {e}"))?;
    let mut stdout = child.stdout.take().ok_or_else(|| "helper has no stdout".to_owned())?;

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let res = (&mut stdout).take(cap + 1).read_to_end(&mut buf);
        let _ = tx.send((buf, res));
    });

    match rx.recv_timeout(timeout) {
        Ok((mut bytes, res)) => {
            let truncated = bytes.len() as u64 > cap;
            if truncated {
                bytes.truncate(cap as usize);
                let _ = child.kill();
            }
            let status = child.wait();
            if let Err(e) = res {
                return Err(format!("read error: {e}"));
            }
            let success = truncated || status.is_ok_and(|s| s.success());
            Ok(Capped { bytes, truncated, success })
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("timed out after {} s", timeout.as_secs().max(1)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn endless_output_is_cut_at_the_cap_quickly() {
        let t = Instant::now();
        let r = run_capped(Command::new("/usr/bin/yes"), 10_000, Duration::from_secs(3)).unwrap();
        assert!(r.truncated && r.success);
        assert_eq!(r.bytes.len(), 10_000);
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn silent_hang_is_killed_at_the_deadline() {
        let mut c = Command::new("/usr/bin/sleep");
        c.arg("30");
        let t = Instant::now();
        let r = run_capped(c, 1000, Duration::from_millis(300));
        assert!(r.is_err());
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn small_output_is_complete_and_reports_status() {
        let mut c = Command::new("/usr/bin/printf");
        c.arg("hi");
        let r = run_capped(c, 1000, Duration::from_secs(3)).unwrap();
        assert_eq!(r.bytes, b"hi");
        assert!(!r.truncated && r.success);
    }
}
