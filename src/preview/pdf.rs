// src/preview/pdf.rs
// PDF text preview via pdftotext(1). Shows a short message if pdftotext
// is not available.

use crate::preview::text::{clip_line, MAX_LINE_CHARS};
use crate::sanitize::sanitize_line;

const PDFTOTEXT_PATH: &str = "/usr/bin/pdftotext";
/// Maximum bytes read from pdftotext's stdout.
const MAX_OUTPUT_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
/// pdftotext is killed when it runs longer than this.
const PDF_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Message shown when pdftotext is not installed.
pub fn missing_tool_message() -> String {
    "pdftotext not installed (package poppler) - cannot show PDF text".to_owned()
}

const PDFTOPPM_PATH: &str = "/usr/bin/pdftoppm";
const PAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Render page 1 as a picture through pdftoppm and the image renderer.
/// `None` when pdftoppm is missing or fails, so the caller falls back to text.
pub fn render_page(
    path: &std::path::Path,
    width: u16,
    height: u16,
    truecolor: bool,
    graphics: Option<&str>,
    passthrough: Option<&str>,
) -> Option<crate::preview::PreviewContent> {
    use crate::preview::video::{create_thumb_file, TempFileGuard};
    if path.is_symlink() || !std::path::Path::new(PDFTOPPM_PATH).exists() {
        return None;
    }
    let path_str = path.to_str()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok().filter(|d| !d.is_empty())?;
    let out = create_thumb_file(std::path::Path::new(&runtime)).ok()?;
    let _guard = TempFileGuard::new(out.clone());
    let root = out.with_extension("");
    let px = (width as u32 * 10).clamp(600, 2000).to_string();
    let mut cmd = std::process::Command::new(PDFTOPPM_PATH);
    cmd.args(["-f", "1", "-l", "1", "-png", "-singlefile", "-scale-to", &px, path_str]).arg(&root);
    let run = crate::preview::proc::run_capped(cmd, 1024, PAGE_TIMEOUT).ok()?;
    if !run.success || std::fs::metadata(&out).map(|m| m.len() == 0).unwrap_or(true) {
        return None;
    }
    match crate::preview::image::render(&out, width, height, truecolor, graphics, passthrough) {
        crate::preview::PreviewContent::Unavailable(_) => None,
        other => Some(other),
    }
}

/// Render the first page of a PDF as plain text.
///
/// If `/usr/bin/pdftotext` is absent, returns `Unavailable` with an install
/// hint. On success returns `Text`.
pub fn render(path: &std::path::Path, max_lines: usize) -> crate::preview::PreviewContent {
    if !crate::fs::safe::is_regular(path) {
        return crate::preview::PreviewContent::Unavailable(
            "preview not available for this file type".to_owned(),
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

    if !std::path::Path::new(PDFTOTEXT_PATH).exists() {
        return crate::preview::PreviewContent::Unavailable(missing_tool_message());
    }

    match run_pdftotext(path_str, max_lines) {
        Ok(lines) => crate::preview::PreviewContent::Text(lines),
        Err(msg) => crate::preview::PreviewContent::Unavailable(msg),
    }
}

/// Split pdftotext output into at most `max_lines` clipped, sanitized lines.
fn to_lines(bytes: &[u8], max_lines: usize) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .split('\n')
        .take(max_lines)
        .map(|l| sanitize_line(&clip_line(l.trim_end_matches('\r'), MAX_LINE_CHARS)))
        .collect()
}

/// Invoke pdftotext and collect its stdout lines. Output is read through a
/// 2 MiB cap and the process is killed at the cap or after PDF_TIMEOUT.
fn run_pdftotext(path_str: &str, max_lines: usize) -> Result<Vec<String>, String> {
    let mut cmd = std::process::Command::new(PDFTOTEXT_PATH);
    // "-" as the output file argument tells pdftotext to write to stdout.
    cmd.args([
        "-l", "1",       // first page only
        "-enc", "UTF-8", // force UTF-8 output
        "--",            // end of options
        path_str,
        "-",             // output to stdout
    ]);
    // run_capped uses a null stdin (see preview/image.rs's chafa --probe fix).
    let out = crate::preview::proc::run_capped(cmd, MAX_OUTPUT_BYTES, PDF_TIMEOUT)
        .map_err(|e| format!("pdftotext: {e}"))?;
    if !out.success {
        return Err("pdftotext could not read this file".to_owned());
    }
    Ok(to_lines(&out.bytes, max_lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_clipped_and_sanitized() {
        let text = format!("ok\u{1b}]52;c;QQ==\u{7}\r\n{}\n", "z".repeat(5000));
        let l = to_lines(text.as_bytes(), 10);
        assert!(!l[0].contains('\u{1b}') && !l[0].contains('\u{7}'));
        assert!(l[1].chars().count() <= MAX_LINE_CHARS + 1);
    }
}
