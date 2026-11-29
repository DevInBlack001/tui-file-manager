// mouse.rs - Mouse helpers: double-click detection and the pure parts of
// drag and drop (state, threshold, labels, payload validation).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::ui::hit::Target;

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
}

impl DragState {
    /// True while something is being carried (the ghost is drawn).
    pub fn is_active(&self) -> bool {
        matches!(self, DragState::Dragging { .. } | DragState::Bookmark { .. })
    }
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
        if std::fs::symlink_metadata(p).is_err() {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Err(format!("{} no longer exists", clip_label(&sanitize_label(&name), GHOST_MAX)));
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
        assert!(validate_payload(&[f.clone()], &a).is_ok());
        assert!(validate_payload(&[a.clone()], &a.join("sub")).is_err());
        // A symlink to a payload dir is a descendant once canonicalized.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&a, &link).unwrap();
        assert!(validate_payload(&[a.clone()], &link).is_err());
        std::fs::remove_file(&f).unwrap();
        let e = validate_payload(&[f], &a).unwrap_err();
        assert!(e.contains("no longer exists"), "{e}");
    }
}
