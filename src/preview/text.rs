// src/preview/text.rs
// Text preview renderer. Uses bat(1) for syntax-highlighted ANSI output
// when available; falls back to plain BufReader line reading. Every line is
// clipped, so a minified single-line file never hands the UI a huge string.

use std::io::{BufRead, ErrorKind, Read};

const BAT_PATH: &str = "/usr/bin/bat";
/// Maximum bytes read from bat's stdout to prevent memory exhaustion.
const MAX_BAT_OUTPUT_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
/// Maximum visible characters kept per rendered line.
pub const MAX_LINE_CHARS: usize = 1000;
/// Maximum bytes the plain reader takes from a file.
const MAX_PLAIN_BYTES: u64 = 1024 * 1024; // 1 MiB
/// A line longer than this in the head sample skips bat (minified file).
const BAT_LINE_LIMIT: usize = 10_000;
/// Head sample size used to look for overlong lines.
const HEAD_SAMPLE_BYTES: u64 = 64 * 1024;
/// Largest source map parsed as JSON.
const MAX_SOURCEMAP_BYTES: u64 = 256 * 1024;
/// Head bytes shown when a source map cannot be summarized.
const SOURCEMAP_FALLBACK_BYTES: u64 = 2048;
/// Source names listed in a source map summary.
const SOURCEMAP_NAMES: usize = 5;

/// Clip `s` to `max` characters, appending an ellipsis when cut.
pub fn clip_line(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// Clip an ANSI-colored line to `max` visible characters. Escape sequences
/// are copied whole and never counted; a reset is appended after a cut.
pub fn clip_ansi(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 2 + 16));
    let mut visible = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            out.push(c);
            if chars.peek() == Some(&'[') {
                // CSI: copy through the final byte (0x40..=0x7e).
                for n in chars.by_ref() {
                    out.push(n);
                    if ('\u{40}'..='\u{7e}').contains(&n) && n != '[' {
                        break;
                    }
                }
            }
            continue;
        }
        if visible >= max {
            out.push_str("\x1b[0m");
            return out;
        }
        out.push(c);
        visible += 1;
    }
    out
}

/// True when the first 4 KiB contain a NUL byte, i.e. the file is binary
/// even though its extension says text.
pub fn looks_binary(path: &std::path::Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut buf = Vec::new();
    if file.take(4096).read_to_end(&mut buf).is_err() {
        return false;
    }
    buf.contains(&0)
}

/// True when the first 64 KiB of the file holds a line over the bat limit.
fn has_overlong_line(path: &std::path::Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut buf = Vec::new();
    if file.take(HEAD_SAMPLE_BYTES).read_to_end(&mut buf).is_err() {
        return false;
    }
    buf.split(|&b| b == b'\n').any(|l| l.len() > BAT_LINE_LIMIT)
}

/// Render a text file preview.
///
/// * If `/usr/bin/bat` is present (and the file has no minified-size line),
///   call it with ANSI color and return `AnsiText`. Output is capped at 2 MiB.
/// * Otherwise, read at most 1 MiB with `BufReader` and return `Text`.
/// * On any error, distinguish PermissionDenied from other causes.
pub fn render(path: &std::path::Path, max_lines: usize) -> crate::preview::PreviewContent {
    // TOCTOU guard.
    if path.is_symlink() {
        return crate::preview::PreviewContent::Unavailable(
            "preview not available for symbolic links".to_owned(),
        );
    }

    let path_str = match path.to_str() {
        Some(s) => s,
        None => {
            return crate::preview::PreviewContent::Unavailable(
                "path contains non-UTF-8 characters".to_owned(),
            );
        }
    };

    // Try bat first.
    if std::path::Path::new(BAT_PATH).exists() && !has_overlong_line(path) {
        match run_bat(path_str, max_lines) {
            Ok(lines) => return crate::preview::PreviewContent::AnsiText(lines),
            Err(_) => {
                // bat failed; fall through to plain reader.
            }
        }
    }

    // Plain fallback.
    plain_read(path, max_lines)
}

/// Render a `.map` source map as a short summary. Reads at most 256 KiB; when
/// the JSON cannot be parsed (malformed or larger than the cap) shows the
/// first 2 KiB of text, each line clipped to `width`.
pub fn render_sourcemap(path: &std::path::Path, width: u16) -> crate::preview::PreviewContent {
    if path.is_symlink() {
        return crate::preview::PreviewContent::Unavailable(
            "preview not available for symbolic links".to_owned(),
        );
    }
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            let msg = if e.kind() == ErrorKind::PermissionDenied {
                format!("permission denied reading '{}'", path.display())
            } else {
                format!("cannot open '{}': {}", path.display(), e)
            };
            return crate::preview::PreviewContent::Unavailable(msg);
        }
    };
    let mut buf = Vec::new();
    if let Err(e) = file.take(MAX_SOURCEMAP_BYTES).read_to_end(&mut buf) {
        return crate::preview::PreviewContent::Unavailable(format!("read error: {e}"));
    }
    if let Some(lines) = summarize_sourcemap(&buf) {
        return crate::preview::PreviewContent::Text(lines);
    }
    let cut = buf.len().min(SOURCEMAP_FALLBACK_BYTES as usize);
    let cols = if width == 0 { 80 } else { width as usize };
    let lines = String::from_utf8_lossy(&buf[..cut])
        .split('\n')
        .map(|l| clip_line(l.trim_end_matches('\r'), cols.saturating_sub(1).max(1)))
        .collect();
    crate::preview::PreviewContent::Text(lines)
}

/// Summarize a source map JSON document, or `None` when it does not parse as
/// a JSON object.
pub fn summarize_sourcemap(bytes: &[u8]) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let obj = value.as_object()?;
    let mut out = vec!["Source map".to_owned()];
    if let Some(v) = obj.get("version") {
        out.push(format!("version: {v}"));
    }
    if let Some(f) = obj.get("file").and_then(|f| f.as_str()) {
        out.push(format!("file: {}", clip_line(f, 200)));
    }
    if let Some(sources) = obj.get("sources").and_then(|s| s.as_array()) {
        out.push(format!("sources: {}", sources.len()));
        for s in sources.iter().take(SOURCEMAP_NAMES) {
            let name = s.as_str().unwrap_or("?");
            out.push(format!("  {}", clip_line(name, 200)));
        }
        if sources.len() > SOURCEMAP_NAMES {
            out.push(format!("  ... and {} more", sources.len() - SOURCEMAP_NAMES));
        }
    }
    if let Some(n) = obj.get("names").and_then(|s| s.as_array()) {
        out.push(format!("names: {}", n.len()));
    }
    Some(out)
}

/// Call bat and return its stdout lines (capped at 2 MiB, then max_lines).
fn run_bat(path_str: &str, max_lines: usize) -> Result<Vec<String>, ()> {
    let output = std::process::Command::new(BAT_PATH)
        .args([
            "--color=always",
            "--paging=never",
            "--style=plain",
            "--line-range",
            &format!("1:{}", max_lines),
            "--",
            path_str,
        ])
        // Never let bat inherit our real controlling terminal: with a bare
        // .output(), stdin defaults to inherited, and any subprocess that
        // probes/queries the terminal on stdin races our own key-event
        // reader (see the chafa --probe fix in preview/image.rs).
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|_| ())?;

    if !output.status.success() {
        return Err(());
    }

    // Cap stdout at MAX_BAT_OUTPUT_BYTES before decoding.
    let cap = MAX_BAT_OUTPUT_BYTES as usize;
    let raw: &[u8] = if output.stdout.len() > cap {
        &output.stdout[..cap]
    } else {
        &output.stdout
    };

    // Lossy UTF-8 conversion to avoid panic on exotic byte sequences.
    let text = String::from_utf8_lossy(raw);
    let lines: Vec<String> = text
        .split('\n')
        .take(max_lines)
        .map(|l| clip_ansi(l, MAX_LINE_CHARS))
        .collect();
    Ok(lines)
}

/// Plain BufReader fallback: read at most max_lines lines.
fn plain_read(path: &std::path::Path, max_lines: usize) -> crate::preview::PreviewContent {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            let msg = if e.kind() == ErrorKind::PermissionDenied {
                format!("permission denied reading '{}'", path.display())
            } else {
                format!("cannot open '{}': {}", path.display(), e)
            };
            return crate::preview::PreviewContent::Unavailable(msg);
        }
    };

    // At most 1 MiB is ever read; lines are decoded lossily (a cut at the
    // cap can split a character) and clipped.
    let mut reader = std::io::BufReader::new(file.take(MAX_PLAIN_BYTES));
    let mut lines = Vec::with_capacity(max_lines.min(256));
    let mut raw = Vec::new();
    while lines.len() < max_lines {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) => break,
            Ok(_) => {
                while matches!(raw.last(), Some(b'\n' | b'\r')) {
                    raw.pop();
                }
                lines.push(clip_line(&String::from_utf8_lossy(&raw), MAX_LINE_CHARS));
            }
            Err(e) => {
                let msg = if e.kind() == ErrorKind::PermissionDenied {
                    format!("permission denied while reading '{}': {}", path.display(), e)
                } else {
                    format!("read error on '{}': {}", path.display(), e)
                };
                return crate::preview::PreviewContent::Unavailable(msg);
            }
        }
    }

    crate::preview::PreviewContent::Text(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sourcemap_summary_lists_version_and_sources() {
        let json = br#"{"version":3,"file":"out.js","sources":["a.ts","b.ts","c.ts","d.ts","e.ts","f.ts","g.ts"],"mappings":"AAAA"}"#;
        let l = summarize_sourcemap(json).unwrap();
        assert_eq!(l[0], "Source map");
        assert!(l.iter().any(|s| s.contains("version") && s.contains('3')));
        assert!(l.iter().any(|s| s.contains("sources") && s.contains('7')));
        assert!(l.iter().any(|s| s.contains("a.ts")));
        assert!(!l.iter().any(|s| s.contains("g.ts")), "only the first few names");
        assert!(l.iter().any(|s| s.contains("more")));
    }

    #[test]
    fn malformed_sourcemap_is_none() {
        assert!(summarize_sourcemap(b"{not json").is_none());
        assert!(summarize_sourcemap(b"[1,2]").is_none());
    }

    #[test]
    fn malformed_sourcemap_falls_back_to_clipped_head() {
        let d = std::env::temp_dir().join(format!("fim-map-bad-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("bad.map");
        std::fs::write(&p, "x".repeat(100_000)).unwrap();
        match render_sourcemap(&p, 40) {
            crate::preview::PreviewContent::Text(l) => {
                assert!(!l.is_empty());
                assert!(l.iter().all(|s| s.chars().count() <= 40));
                assert!(l.iter().map(|s| s.len()).sum::<usize>() <= 2048 + 64);
            }
            other => panic!("{other:?}"),
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn oversize_sourcemap_falls_back_instead_of_reading_it_all() {
        let d = std::env::temp_dir().join(format!("fim-map-big-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("big.map");
        let body = format!(r#"{{"version":3,"sources":["a"],"pad":"{}"}}"#, "y".repeat(400_000));
        std::fs::write(&p, body).unwrap();
        assert!(matches!(render_sourcemap(&p, 60), crate::preview::PreviewContent::Text(_)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn clip_line_bounds_plain_text() {
        let s = "a".repeat(5000);
        let c = clip_line(&s, 100);
        assert_eq!(c.chars().count(), 101);
        assert!(c.ends_with('…'));
        assert_eq!(clip_line("short", 100), "short");
    }

    #[test]
    fn clip_ansi_keeps_escapes_intact_and_resets() {
        let s = format!("\x1b[31m{}\x1b[0m", "b".repeat(5000));
        let c = clip_ansi(&s, 50);
        assert!(c.starts_with("\x1b[31m"));
        assert!(c.ends_with("\x1b[0m"));
        assert_eq!(c.chars().filter(|&ch| ch == 'b').count(), 50);
    }

    #[test]
    fn plain_read_bounds_a_megabyte_line() {
        let d = std::env::temp_dir().join(format!("fim-min-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("min.js");
        std::fs::write(&p, "z".repeat(3 * 1024 * 1024)).unwrap();
        match plain_read(&p, 50) {
            crate::preview::PreviewContent::Text(l) => {
                assert_eq!(l.len(), 1);
                assert!(l[0].chars().count() <= MAX_LINE_CHARS + 1);
            }
            other => panic!("{other:?}"),
        }
        // Full render path (bat or plain) is bounded as well.
        let out = match render(&p, 50) {
            crate::preview::PreviewContent::Text(l) | crate::preview::PreviewContent::AnsiText(l) => l,
            other => panic!("{other:?}"),
        };
        assert!(out.iter().all(|s| s.len() < 20 * 1024), "line not bounded");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
