// mouse.rs - Mouse helpers: double-click detection.

use std::time::{Duration, Instant};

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
}
