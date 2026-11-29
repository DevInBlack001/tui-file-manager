// mouse.rs - Mouse helpers: double-click detection and the pure parts of
// drag and drop (state, threshold, labels, payload validation).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ratatui::layout::Rect;

use crate::ui::hit::{Divider, Target};

const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(350);

#[derive(Default)]
pub struct ClickTracker {
    last: Option<(u16, u16, Instant)>,
}

impl ClickTracker {
    /// Record a click; true when it completes a double click (same cell
    /// within 350 ms of the previous click). A triple click starts over.
    pub fn click(&mut self, x: u16, y: u16, now: Instant) -> bool {
        let double = matches!(self.last, Some((lx, ly, t)) if lx == x && ly == y && now.saturating_duration_since(t) <= DOUBLE_CLICK_WINDOW);
        self.last = if double { None } else { Some((x, y, now)) };
        double
    }
}

/// Where a pointer drag stands.
#[derive(Default, Debug)]
pub enum DragState {
    #[default]
    Idle,
    /// Left button down on file-list row `row`; not yet moved far enough.
    Pressed { origin: (u16, u16), row: usize },
    /// Dragging `paths`; `hover` is the valid drop target under the pointer.
    Dragging { paths: Vec<PathBuf>, hover: Option<Target> },
    /// Dragging custom bookmark `from` (index into `bookmarks.custom`);
    /// `hover` is the custom index under the pointer.
    Bookmark { from: usize, hover: Option<usize> },
    /// Rubber-band selection started on blank list space at `anchor`.
    Band { anchor: (u16, u16) },
    /// Dragging a pane divider.
    Resize { which: Divider },
    /// Dragging the file list scrollbar.
    Scrollbar,
}

impl DragState {
    /// True while something is being carried (the ghost is drawn).
    pub fn is_active(&self) -> bool {
        matches!(self, DragState::Dragging { .. } | DragState::Bookmark { .. } | DragState::Band { .. } | DragState::Resize { .. } | DragState::Scrollbar)
    }
}

/// Entry index a pointer at screen row `y` maps to on a scrollbar track
/// `bar` for a list of `total` entries. O(1), whatever the list size.
pub fn scrollbar_index(y: u16, bar: Rect, total: usize) -> usize {
    if total == 0 || bar.height == 0 {
        return 0;
    }
    let span = (bar.height - 1) as u64;
    let pos = y.saturating_sub(bar.y).min(bar.height - 1) as u64;
    if span == 0 {
        return 0;
    }
    ((pos * (total as u64 - 1)) / span) as usize
}

/// Where a drop would land.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DropDest {
    Dir(PathBuf),
    Trash,
}

/// Chebyshev distance of 2 or more cells from the press point.
pub fn drag_threshold_passed(origin: (u16, u16), now: (u16, u16)) -> bool {
    origin.0.abs_diff(now.0).max(origin.1.abs_diff(now.1)) >= 2
}

/// Indices of the rows whose rectangle touches the band spanning screen rows
/// `anchor_row` and `now_row` (either order). `rows` holds only the rows on
/// screen, so the cost follows the window and never the directory size.
pub fn band_rows(anchor_row: u16, now_row: u16, rows: &[(Rect, usize)]) -> Vec<usize> {
    let (lo, hi) = (anchor_row.min(now_row), anchor_row.max(now_row));
    rows.iter()
        .filter(|(r, _)| r.height > 0 && r.y <= hi && r.y.saturating_add(r.height) > lo)
        .map(|(_, i)| *i)
        .collect()
}

/// Longest ghost label, in characters.
pub const GHOST_MAX: usize = 24;

/// Replace control characters (escape sequences, newlines) so a file name
/// can be drawn as plain text; ESC-introduced sequences lose their ESC and
/// show as harmless literal characters.
pub fn sanitize_label(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// Clip to `max` characters, ending in an ellipsis when cut.
pub fn clip_label(s: &str, max: usize) -> String {
    let cell = |c: char| ratatui::text::Span::raw(c.to_string()).width();
    if s.chars().map(cell).sum::<usize>() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        if used + cell(c) > max.saturating_sub(1) {
            break;
        }
        used += cell(c);
        out.push(c);
    }
    out.push('\u{2026}');
    out
}

/// Ghost text: the file name for one item, "N items" otherwise.
pub fn ghost_label(paths: &[PathBuf]) -> String {
    match paths {
        [one] => {
            let name = one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| one.display().to_string());
            clip_label(&sanitize_label(&name), GHOST_MAX)
        }
        _ => format!("{} items", paths.len()),
    }
}

/// Cheap lexical check: `dest` is one of `paths` or lies below one.
pub fn dest_inside_payload(paths: &[PathBuf], dest: &Path) -> bool {
    paths.iter().any(|p| dest.starts_with(p))
}

/// Filesystem validation before a drop popup opens: every path still
/// exists, and no directory is dropped into itself or a descendant (checked
/// on canonical paths so symlinks cannot hide a loop). Used inline for small
/// payloads and on a worker thread for large ones.
pub fn validate_payload(paths: &[PathBuf], dest: &Path) -> Result<(), String> {
    for p in paths {
        let name = || {
            let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            clip_label(&sanitize_label(&n), GHOST_MAX)
        };
        match std::fs::symlink_metadata(p) {
            Err(_) => return Err(format!("{} no longer exists", name())),
            Ok(m) => {
                let t = m.file_type();
                if !(t.is_file() || t.is_dir() || t.is_symlink()) {
                    return Err(format!("{} is not a regular file or folder", name()));
                }
            }
        }
    }
    let cd = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    for p in paths {
        let is_dir = std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
        if is_dir {
            let cp = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            if cd.starts_with(&cp) {
                return Err("cannot drop a folder into itself".to_string());
            }
        }
    }
    Ok(())
}

const PASTE_MAX_BYTES: usize = 64 * 1024;
const PASTE_MAX_PATHS: usize = 512;

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse bracketed-paste text into absolute paths. Input is capped at 64 KiB
/// and output at 512 paths. Lines split on \n, \r\n or NUL; `file://` URIs
/// are percent-decoded (invalid sequences stay literal); relative paths are
/// dropped. Existence is checked by the caller.
pub fn parse_paste(text: &str) -> Vec<PathBuf> {
    let mut end = text.len().min(PASTE_MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = Vec::new();
    for line in text[..end].split(['\n', '\r', '\0']) {
        let line = line.trim();
        let decoded;
        let line = if let Some(rest) = line.strip_prefix("file://") {
            let rest = rest.strip_prefix("localhost").unwrap_or(rest);
            decoded = percent_decode(rest);
            decoded.as_str()
        } else {
            line
        };
        if line.starts_with('/') && !line.contains('\0') {
            out.push(PathBuf::from(line));
            if out.len() >= PASTE_MAX_PATHS {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_within_window() {
        let mut c = ClickTracker::default();
        let t = Instant::now();
        assert!(!c.click(5, 5, t));
        assert!(c.click(5, 5, t + Duration::from_millis(200)));
    }

    #[test]
    fn slow_second_click_is_single() {
        let mut c = ClickTracker::default();
        let t = Instant::now();
        assert!(!c.click(5, 5, t));
        assert!(!c.click(5, 5, t + Duration::from_millis(500)));
    }

    #[test]
    fn moving_cell_is_single() {
        let mut c = ClickTracker::default();
        let t = Instant::now();
        assert!(!c.click(5, 5, t));
        assert!(!c.click(6, 5, t + Duration::from_millis(100)));
    }

    #[test]
    fn triple_click_resets() {
        let mut c = ClickTracker::default();
        let t = Instant::now();
        assert!(!c.click(5, 5, t));
        assert!(c.click(5, 5, t + Duration::from_millis(100)));
        assert!(!c.click(5, 5, t + Duration::from_millis(200)));
    }

    fn rows10() -> Vec<(Rect, usize)> {
        (0..10).map(|i| (Rect::new(0, 2 + i as u16, 20, 1), 100 + i)).collect()
    }

    #[test]
    fn band_selects_intersecting_rows() {
        let rows = rows10();
        assert_eq!(band_rows(3, 5, &rows), vec![101, 102, 103]);
        // Either direction gives the same rows.
        assert_eq!(band_rows(5, 3, &rows), vec![101, 102, 103]);
        // A band reaching past the window selects only what is visible.
        assert_eq!(band_rows(0, 200, &rows).len(), 10);
        assert_eq!(band_rows(11, 11, &rows), vec![109]);
    }

    #[test]
    fn band_in_empty_dir_selects_nothing() {
        assert!(band_rows(0, 30, &[]).is_empty());
        assert!(band_rows(0, 1, &rows10()).is_empty());
    }

    #[test]
    fn drag_starts_after_two_cells() {
        assert!(!drag_threshold_passed((5, 5), (5, 5)));
        assert!(!drag_threshold_passed((5, 5), (6, 6)));
        assert!(drag_threshold_passed((5, 5), (7, 5)));
        assert!(drag_threshold_passed((5, 5), (5, 3)));
        assert!(drag_threshold_passed((5, 5), (3, 7)));
        assert!(drag_threshold_passed((0, 0), (65535, 65535)));
    }

    #[test]
    fn ghost_label_clips_long_names() {
        let long = PathBuf::from(format!("/x/{}", "n".repeat(80)));
        let l = ghost_label(&[long]);
        assert!(l.chars().count() <= 24, "{l}");
        assert!(l.ends_with('\u{2026}'));
        assert_eq!(ghost_label(&[PathBuf::from("/x/a.txt")]), "a.txt");
        let many: Vec<PathBuf> = (0..12).map(|i| PathBuf::from(format!("/x/{i}"))).collect();
        assert_eq!(ghost_label(&many), "12 items");
        assert_eq!(ghost_label(&[]), "0 items");
    }

    #[test]
    fn labels_strip_control_characters_and_escapes() {
        let bad = PathBuf::from("/x/a\x1b[31mb\nc\u{7}d");
        let l = ghost_label(&[bad]);
        assert!(!l.chars().any(|c| c.is_control()), "{l:?}");
        assert!(l.contains('a') && l.contains('d'));
        let s = sanitize_label("\x1b]0;evil\x07name\r\n");
        assert!(!s.chars().any(|c| c.is_control()), "{s:?}");
    }

    #[test]
    fn nested_destination_is_detected() {
        let src = vec![PathBuf::from("/h/a")];
        assert!(dest_inside_payload(&src, Path::new("/h/a")));
        assert!(dest_inside_payload(&src, Path::new("/h/a/b/c")));
        assert!(!dest_inside_payload(&src, Path::new("/h/ab")));
        assert!(!dest_inside_payload(&src, Path::new("/h")));
    }

    #[test]
    fn validate_payload_refuses_missing_and_canonical_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        std::fs::create_dir_all(a.join("sub")).unwrap();
        let f = dir.path().join("f");
        std::fs::write(&f, b"x").unwrap();
        assert!(validate_payload(std::slice::from_ref(&f), &a).is_ok());
        assert!(validate_payload(std::slice::from_ref(&a), &a.join("sub")).is_err());
        // A symlink to a payload dir is a descendant once canonicalized.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&a, &link).unwrap();
        assert!(validate_payload(std::slice::from_ref(&a), &link).is_err());
        std::fs::remove_file(&f).unwrap();
        let e = validate_payload(&[f], &a).unwrap_err();
        assert!(e.contains("no longer exists"), "{e}");
    }

    #[test]
    fn uri_and_percent_decoding() {
        assert_eq!(parse_paste("file:///home/u/my%20file.txt"), vec![PathBuf::from("/home/u/my file.txt")]);
        assert_eq!(parse_paste("file:///a/100%/b%zz%4"), vec![PathBuf::from("/a/100%/b%zz%4")]);
        assert_eq!(parse_paste("  /plain/path  "), vec![PathBuf::from("/plain/path")]);
    }

    #[test]
    fn relative_paths_dropped() {
        assert_eq!(parse_paste("rel/a\n./b\n~/c\n/abs"), vec![PathBuf::from("/abs")]);
    }

    #[test]
    fn caps_at_512_paths() {
        let text: String = (0..2000).map(|i| format!("/p/{i}\n")).collect();
        assert_eq!(parse_paste(&text).len(), 512);
    }

    #[test]
    fn caps_input_at_64kib() {
        let line = format!("/{}\n", "x".repeat(199));
        let text = line.repeat(1000);
        let n = parse_paste(&text).len();
        assert!(n == 65536 / 201 + 1, "{n}");
        // Multibyte char straddling the cap must not panic.
        let wide = format!("{}{}", "a".repeat(65535), "\u{4e2d}".repeat(10));
        let _ = parse_paste(&wide);
    }

    #[test]
    fn handles_crlf_and_nul_separators() {
        let got = parse_paste("/a\r\n/b\0/c\0\0/d\n");
        assert_eq!(got, ["/a", "/b", "/c", "/d"].map(PathBuf::from));
    }

    #[test]
    fn junk_binary_yields_empty() {
        let junk: String = (1u8..=255).map(|b| b as char).filter(|c| *c != '/').collect();
        assert!(parse_paste(&junk).is_empty());
        assert!(parse_paste("").is_empty());
    }
}

#[cfg(test)]
mod scrollbar_tests {
    use super::*;

    #[test]
    fn scrollbar_index_maps_track_to_entries() {
        let bar = Rect::new(9, 4, 1, 20);
        assert_eq!(scrollbar_index(4, bar, 10_000), 0);
        assert_eq!(scrollbar_index(23, bar, 10_000), 9_999);
        assert_eq!(scrollbar_index(0, bar, 10_000), 0, "above the track clamps");
        assert_eq!(scrollbar_index(99, bar, 10_000), 9_999, "below the track clamps");
        let mid = scrollbar_index(14, bar, 10_000);
        assert!(mid > 4_000 && mid < 6_000, "{mid}");
        assert_eq!(scrollbar_index(5, Rect::new(0, 0, 1, 1), 50), 0);
        assert_eq!(scrollbar_index(5, bar, 0), 0);
    }
}
