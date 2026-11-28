// ui/layout.rs - Panel sizing: sidebar / file list / preview+stats splits.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

use crate::config::LayoutMode;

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

#[cfg(test)]
mod tests {
    use super::*;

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
