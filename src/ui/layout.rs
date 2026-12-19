// ui/layout.rs - Panel sizing: sidebar / file list / preview+stats splits.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

use crate::config::LayoutMode;
use crate::ui::hit::Divider;

pub struct Panes {
    pub toolbar: Rect,
    pub crumbs: Rect,
    pub sidebar: Rect,
    pub filelist: Rect,
    pub preview: Rect,
    pub stats: Rect,
    pub status: Rect,
}

/// Toolbar and breadcrumbs need at least this much terminal.
const MIN_CHROME_ROWS: u16 = 14;
const MIN_CHROME_COLS: u16 = 40;
const MIN_SIDEBAR_COLS: u16 = 16;
const MIN_SIDEBAR_ROWS: u16 = 6;
/// Stats always shows a fixed, small set of fields (see ui/preview.rs's
/// render_stats): up to ~11 content rows plus 2 border rows. Giving it a
/// fixed height rather than a percentage of the pane means Preview gets
/// every remaining row instead of being capped at an arbitrary split - the
/// preview pane (especially for images) benefits far more from extra height
/// than the fixed-size stats block ever would.
const STATS_HEIGHT: u16 = 13;

fn pct(total: u16, p: u8) -> u16 {
    ((total as u32 * p.min(90) as u32) / 100) as u16
}

fn split_preview(preview: Rect) -> (Rect, Rect) {
    let [preview_top, stats] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(5), Constraint::Length(STATS_HEIGHT)])
        .areas(preview);
    (preview_top, stats)
}

/// Split the terminal area into sidebar / file list / preview+stats / status
/// bar, honoring the selected `LayoutMode`.
///
/// `sidebar_pct` and `preview_pct` come from config; panels never go below a
/// minimum size, as long as the terminal affords it (on a pathologically
/// small terminal this degrades gracefully down to whatever space is
/// available rather than panicking).
pub fn compute(
    area: Rect,
    sidebar_pct: u8,
    preview_pct: u8,
    layout_mode: LayoutMode,
    show_toolbar: bool,
) -> Panes {
    let chrome_h: u16 = if show_toolbar && area.height >= MIN_CHROME_ROWS && area.width >= MIN_CHROME_COLS { 1 } else { 0 };
    let [toolbar, crumbs, body, status] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(chrome_h),
            Constraint::Length(chrome_h),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .areas(area);

    if layout_mode == LayoutMode::Top {
        let sidebar_h = pct(body.height, sidebar_pct)
            .max(MIN_SIDEBAR_ROWS.min(body.height))
            .min(body.height);
        let [sidebar, rest] = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(sidebar_h), Constraint::Min(3)])
            .areas(body);

        let preview_w = pct(rest.width, preview_pct);
        let filelist_w = rest.width.saturating_sub(preview_w);
        let [filelist, preview] = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(filelist_w), Constraint::Length(preview_w)])
            .areas(rest);

        let (preview_top, stats) = split_preview(preview);
        return Panes { toolbar, crumbs, sidebar, filelist, preview: preview_top, stats, status };
    }

    let total = body.width;
    let sidebar_w = if layout_mode == LayoutMode::NoSidebar {
        0
    } else {
        pct(total, sidebar_pct).max(MIN_SIDEBAR_COLS.min(total))
    };
    let preview_w = if layout_mode == LayoutMode::NoPreview { 0 } else { pct(total, preview_pct) };
    let filelist_w = total.saturating_sub(sidebar_w).saturating_sub(preview_w);

    let (sidebar, filelist, preview) = if layout_mode == LayoutMode::Right {
        let [filelist, preview, sidebar] = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(filelist_w),
                Constraint::Length(preview_w),
                Constraint::Length(sidebar_w),
            ])
            .areas(body);
        (sidebar, filelist, preview)
    } else {
        let [sidebar, filelist, preview] = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(sidebar_w),
                Constraint::Length(filelist_w),
                Constraint::Length(preview_w),
            ])
            .areas(body);
        (sidebar, filelist, preview)
    };

    // Disks mode has nothing to put in the stats slot (it isn't about a
    // focused file), so the whole preview-sized area goes to the disks
    // panel instead of being split.
    if layout_mode == LayoutMode::Disks {
        return Panes { toolbar, crumbs, sidebar, filelist, preview, stats: Rect::default(), status };
    }

    let (preview_top, stats) = split_preview(preview);
    Panes { toolbar, crumbs, sidebar, filelist, preview: preview_top, stats, status }
}

/// The preview's rect while zoomed: the full width of the screen across the
/// whole body (the rows the file list uses).
pub fn zoom_rect(panes: &Panes, screen: Rect) -> Rect {
    let y = panes.filelist.y.min(panes.sidebar.y);
    Rect::new(screen.x, y, screen.width, panes.status.y.saturating_sub(y))
}

/// Sidebar share limits for a drag, in percent.
pub const SIDEBAR_PCT_RANGE: (u8, u8) = (10, 60);
/// Preview share limits for a drag, in percent.
pub const PREVIEW_PCT_RANGE: (u8, u8) = (15, 70);

/// Grab strips on the shared pane borders: the left (or top, for the
/// horizontal sidebar of `Top`) border of the pane that starts at the seam.
/// Scrollbars ride on the right border of a pane, so no strip covers one.
pub fn divider_strips(area: Rect, panes: &Panes, mode: LayoutMode) -> Vec<(Divider, Rect)> {
    let mut out = Vec::new();
    let fl = panes.filelist;
    if mode != LayoutMode::NoSidebar && panes.sidebar.width > 0 && panes.sidebar.height > 0 && fl.width > 0 && fl.height > 0 {
        let strip = match mode {
            LayoutMode::Right => Rect::new(panes.sidebar.x, panes.sidebar.y, 1, panes.sidebar.height),
            LayoutMode::Top => Rect::new(area.x, fl.y, area.width, 1),
            _ => Rect::new(fl.x, fl.y, 1, fl.height),
        };
        out.push((Divider::Sidebar, strip.intersection(area)));
    }
    if mode != LayoutMode::NoPreview && panes.preview.width > 0 && panes.preview.height > 0 && fl.height > 0 {
        let strip = Rect::new(panes.preview.x, panes.preview.y, 1, fl.height);
        out.push((Divider::Preview, strip.intersection(area)));
    }
    out.retain(|(_, r)| r.width > 0 && r.height > 0);
    out
}

fn pct_of(part: u16, total: u16) -> u32 {
    (part as u32 * 100).div_ceil(total.max(1) as u32)
}

/// Percent for `which` when the pointer is at (`col`, `row`), clamped to the
/// divider's range. `None` when the layout mode has no such divider.
#[allow(clippy::too_many_arguments)]
pub fn divider_pct(area: Rect, sidebar_pct: u8, preview_pct: u8, mode: LayoutMode, toolbar: bool, which: Divider, col: u16, row: u16) -> Option<u8> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let p = compute(area, sidebar_pct, preview_pct, mode, toolbar);
    let total = area.width;
    let from_left = col.saturating_sub(area.x).min(total);
    let (raw, (lo, hi)) = match which {
        Divider::Sidebar => {
            let raw = match mode {
                LayoutMode::NoSidebar => return None,
                LayoutMode::Right => pct_of(total - from_left, total),
                LayoutMode::Top => {
                    let body_h = p.sidebar.height + p.filelist.height;
                    if body_h == 0 {
                        return None;
                    }
                    pct_of(row.saturating_sub(p.sidebar.y).min(body_h), body_h)
                }
                _ => pct_of(from_left, total),
            };
            (raw, SIDEBAR_PCT_RANGE)
        }
        Divider::Preview => {
            let raw = match mode {
                LayoutMode::NoPreview => return None,
                LayoutMode::Right => pct_of(total.saturating_sub(p.sidebar.width).saturating_sub(from_left), total),
                _ => pct_of(total - from_left, total),
            };
            (raw, PREVIEW_PCT_RANGE)
        }
    };
    Some(raw.clamp(lo as u32, hi as u32) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [LayoutMode; 6] = [LayoutMode::Left, LayoutMode::Right, LayoutMode::Top, LayoutMode::NoSidebar, LayoutMode::NoPreview, LayoutMode::Disks];

    #[test]
    fn divider_drag_clamps_percentages() {
        let area = Rect::new(0, 0, 100, 30);
        let m = LayoutMode::Left;
        assert_eq!(divider_pct(area, 18, 36, m, true, Divider::Sidebar, 0, 5), Some(10));
        assert_eq!(divider_pct(area, 18, 36, m, true, Divider::Sidebar, 99, 5), Some(60));
        assert_eq!(divider_pct(area, 18, 36, m, true, Divider::Sidebar, 30, 5), Some(30));
        assert_eq!(divider_pct(area, 18, 36, m, true, Divider::Preview, 0, 5), Some(70));
        assert_eq!(divider_pct(area, 18, 36, m, true, Divider::Preview, 99, 5), Some(15));
        assert_eq!(divider_pct(area, 18, 36, m, true, Divider::Preview, 60, 5), Some(40));
        // Right mode mirrors the sidebar.
        assert_eq!(divider_pct(area, 18, 36, LayoutMode::Right, true, Divider::Sidebar, 75, 5), Some(25));
        // No divider where there is no pane.
        assert_eq!(divider_pct(area, 18, 36, LayoutMode::NoSidebar, true, Divider::Sidebar, 30, 5), None);
        assert_eq!(divider_pct(area, 18, 36, LayoutMode::NoPreview, true, Divider::Preview, 30, 5), None);
        // Top: the sidebar is a band of rows.
        let p = divider_pct(area, 18, 36, LayoutMode::Top, true, Divider::Sidebar, 5, 12).unwrap();
        assert!((10..=60).contains(&p));
    }

    #[test]
    fn divider_drag_to_zero_width_never_panics() {
        for mode in MODES {
            for pct in [0u8, 10, 90, 255] {
                for (w, h) in [(40u16, 30u16), (0, 0), (1, 1), (40, 5)] {
                    let area = Rect::new(0, 0, w, h);
                    let p = compute(area, pct, pct, mode, true);
                    for r in [p.sidebar, p.filelist, p.preview, p.stats] {
                        assert!(r.right() <= w && r.bottom() <= h, "{mode:?} {pct} {r:?}");
                    }
                    for (_, r) in divider_strips(area, &p, mode) {
                        assert!(r.right() <= w && r.bottom() <= h, "strip {mode:?} {r:?}");
                    }
                    for which in [Divider::Sidebar, Divider::Preview] {
                        for (c, r) in [(0, 0), (w, h), (u16::MAX, u16::MAX)] {
                            if let Some(v) = divider_pct(area, pct, pct, mode, true, which, c, r) {
                                let (lo, hi) = if which == Divider::Sidebar { SIDEBAR_PCT_RANGE } else { PREVIEW_PCT_RANGE };
                                assert!((lo..=hi).contains(&v));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dividers_exist_in_every_mode_with_both_panes() {
        let area = Rect::new(0, 0, 100, 30);
        for mode in MODES {
            let p = compute(area, 18, 36, mode, true);
            let strips = divider_strips(area, &p, mode);
            let has = |d| strips.iter().any(|(k, _)| *k == d);
            assert_eq!(has(Divider::Sidebar), mode != LayoutMode::NoSidebar, "{mode:?}");
            assert_eq!(has(Divider::Preview), mode != LayoutMode::NoPreview, "{mode:?}");
        }
    }

    fn overlap(a: Rect, b: Rect) -> bool {
        a.width > 0 && b.width > 0 && a.height > 0 && b.height > 0 && a.intersects(b)
    }

    #[test]
    fn toolbar_hidden_when_small() {
        let area = Rect::new(0, 0, 80, 12);
        let p = compute(area, 18, 36, LayoutMode::Left, true);
        assert_eq!(p.toolbar.height, 0);
        assert_eq!(p.crumbs.height, 0);
        assert_eq!(p.filelist.y, 0);
        assert_eq!(p.filelist.height + p.status.height, 12);
        let narrow = compute(Rect::new(0, 0, 39, 30), 18, 36, LayoutMode::Left, true);
        assert_eq!(narrow.toolbar.height, 0);
        let off = compute(Rect::new(0, 0, 100, 30), 18, 36, LayoutMode::Left, false);
        assert_eq!(off.toolbar.height, 0);
        assert_eq!(off.crumbs.height, 0);
    }

    #[test]
    fn toolbar_shown_when_large() {
        let p = compute(Rect::new(0, 0, 100, 30), 18, 36, LayoutMode::Left, true);
        assert_eq!(p.toolbar.height, 1);
        assert_eq!(p.crumbs.height, 1);
        assert_eq!(p.toolbar.y, 0);
        assert_eq!(p.crumbs.y, 1);
        assert_eq!(p.filelist.y, 2);
        assert_eq!(p.filelist.height, 30 - 2 - 1);
        assert_eq!(p.preview.y, 2, "preview sits below the chrome");
        assert!(!overlap(p.filelist, p.preview));
        assert!(!overlap(p.preview, p.stats));
        assert!(!overlap(p.toolbar, p.filelist));
        assert!(!overlap(p.crumbs, p.preview));
    }
}
