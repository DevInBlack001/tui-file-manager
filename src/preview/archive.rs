// preview/archive.rs - Names inside an archive, listed with bsdtar(1)
// (libarchive). Read-only: nothing is extracted. Output and time are capped.

use crate::preview::text::{clip_line, MAX_LINE_CHARS};
use crate::preview::PreviewContent;
use crate::sanitize::sanitize_line;

const BSDTAR_PATH: &str = "/usr/bin/bsdtar";
const MAX_OUTPUT_BYTES: u64 = 512 * 1024;
const MAX_ENTRIES: usize = 500;
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// Container formats that hold several files. Single-file compressors
/// (gz, xz, ...) keep their glyph.
pub fn is_listable_ext(ext: &str) -> bool {
    matches!(
        ext,
        "zip" | "7z" | "rar" | "tar" | "tgz" | "tbz" | "tbz2" | "txz" | "tzst" | "cpio" | "ar" | "deb" | "rpm" | "whl" | "apk" | "xpi" | "crx" | "ear" | "cab"
    )
}

/// `None` when bsdtar is missing or cannot read the file (the glyph is shown).
pub fn render(path: &std::path::Path) -> Option<PreviewContent> {
    if path.is_symlink() || !crate::fs::safe::is_regular(path) || !std::path::Path::new(BSDTAR_PATH).exists() {
        return None;
    }
    let mut cmd = std::process::Command::new(BSDTAR_PATH);
    cmd.arg("-tf").arg(path);
    let out = crate::preview::proc::run_capped(cmd, MAX_OUTPUT_BYTES, TIMEOUT).ok()?;
    if !out.success && out.bytes.is_empty() {
        return None;
    }
    Some(PreviewContent::Text(to_lines(&out.bytes, out.truncated)))
}

fn to_lines(bytes: &[u8], truncated: bool) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let names: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    let total = names.len();
    let mut lines = vec![format!("{}{} entries", total, if truncated || total > MAX_ENTRIES { "+" } else { "" }), String::new()];
    for n in names.iter().take(MAX_ENTRIES) {
        lines.push(sanitize_line(&clip_line(n, MAX_LINE_CHARS)));
    }
    if total > MAX_ENTRIES {
        lines.push(format!("... and more ({} not shown)", total - MAX_ENTRIES));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_caps_names() {
        let src: String = (0..600).map(|i| format!("dir/f{i}\n")).collect();
        let l = to_lines(src.as_bytes(), false);
        assert_eq!(l[0], "600+ entries");
        assert_eq!(l.len(), 2 + MAX_ENTRIES + 1);
    }

    #[test]
    fn control_characters_are_stripped() {
        let l = to_lines(b"a\x1b[31mb\n", false);
        assert!(!l[2].contains('\x1b'));
    }

    #[test]
    fn only_multi_file_containers_are_listed() {
        assert!(is_listable_ext("zip") && !is_listable_ext("gz"));
    }
}
