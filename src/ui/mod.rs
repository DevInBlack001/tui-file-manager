// ui/mod.rs - Top-level draw entry point: lays out the three panes + status
// bar, and overlays the help screen when active.

pub mod ansi;
pub mod chrome;
pub mod disks;
pub mod filelist;
pub mod help;
pub mod hit;
pub mod layout;
pub mod menu;
pub mod preview;
pub mod prompt;
pub mod sidebar;
pub mod statusbar;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::{App, Mode};

pub use help::help_rect;

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let mut panes = layout::compute(
        area,
        app.config.ui.sidebar_width_pct,
        app.config.ui.preview_width_pct,
        app.config.ui.layout_mode,
        app.config.ui.toolbar,
    );

    if app.preview_zoom {
        panes.preview = layout::zoom_rect(&panes, area);
        panes.sidebar = Rect::default();
        panes.filelist = Rect::default();
        panes.stats = Rect::default();
    }
    app.preview_area = panes.preview;
    app.screen = area;
    app.sidebar_visible = panes.sidebar.width > 0 && panes.sidebar.height > 0;
    let mut hits = std::mem::take(&mut app.hits);
    hits.clear();

    chrome::render_toolbar(frame, panes.toolbar, app, &mut hits);
    chrome::render_crumbs(frame, panes.crumbs, app, &mut hits);
    if panes.sidebar.width > 0 && panes.sidebar.height > 0 {
        sidebar::render(frame, panes.sidebar, app, &mut hits);
    }
    let split_active = app.split.is_some() && !app.preview_zoom && panes.preview.width > 0;
    if !app.preview_zoom && !(split_active && app.split_live_right) {
        filelist::render(frame, panes.filelist, app, &mut hits);
    }
    if split_active {
        let area = Rect::new(
            panes.preview.x,
            panes.preview.y,
            panes.preview.width,
            (panes.stats.y + panes.stats.height).max(panes.preview.y + panes.preview.height) - panes.preview.y,
        );
        if app.split_live_right {
            filelist::render(frame, area, app, &mut hits);
            filelist::render_split(frame, panes.filelist, app, &mut hits);
        } else {
            filelist::render_split(frame, area, app, &mut hits);
        }
    } else if panes.preview.width > 0 && panes.preview.height > 0 {
        if app.config.ui.layout_mode == crate::config::LayoutMode::Disks {
            disks::render(frame, panes.preview, &app.theme);
        } else {
            preview::render_preview(frame, panes.preview, app);
            if !app.preview_zoom {
                preview::render_stats(frame, panes.stats, app);
            }
        }
    }
    statusbar::render(frame, panes.status, app, &mut hits);
    for (which, strip) in layout::divider_strips(area, &panes, app.config.ui.layout_mode) {
        hits.push(strip, hit::Target::Divider(which));
    }
    if let Some(band) = app.band_rect() {
        frame.render_widget(
            Block::default().borders(Borders::ALL).border_style(Style::default().fg(app.theme.accent)),
            band,
        );
    }

    if let Mode::Help { page, scroll } = app.mode {
        help::render(frame, area, app, page, scroll, &mut hits);
    }
    if let Mode::OpenWithPicker { apps, selected } = &app.mode {
        render_open_with_picker(frame, area, app, apps, *selected);
    }
    if let Mode::Trash { items, selected, marked } = &app.mode {
        render_trash(frame, area, app, items, *selected, marked);
    }
    if let Mode::ConfirmTrashPurge { items, selected, picks } = &app.mode {
        let marked: std::collections::HashSet<usize> = picks.iter().copied().collect();
        render_trash(frame, area, app, items, *selected, &marked);
    }
    if matches!(app.mode, Mode::ContextMenu { .. }) {
        menu::render_context_menu(frame, area, app, &mut hits);
    }
    if matches!(app.mode, Mode::DropChoice { .. }) {
        menu::render_drop_choice(frame, area, app, &mut hits);
    }
    if matches!(app.mode, Mode::ConfirmZfsExport { .. }) {
        menu::render_zfs_confirm(frame, area, app, &mut hits);
    }
    if matches!(app.mode, Mode::ConfirmZfsImport { .. }) {
        menu::render_zfs_import_confirm(frame, area, app, &mut hits);
    }
    if matches!(app.mode, Mode::ZfsImportPicker { .. }) {
        menu::render_zfs_picker(frame, area, app, &mut hits);
    }
    menu::render_ghost(frame, area, app);
    app.hits = hits;
    // Final safety net for any string that slipped past the source-level
    // sanitizing: no control character may reach the terminal.
    crate::sanitize::sanitize_buffer(frame.buffer_mut());
}

fn render_open_with_picker(frame: &mut Frame, area: Rect, app: &App, apps: &[crate::fs::desktop_apps::DesktopApp], selected: usize) {
    let theme = &app.theme;
    let popup = open_with_rect(area);

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(" Open With ")
        .title_alignment(ratatui::layout::Alignment::Center)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.bg_darker).fg(theme.fg));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let [list_area, footer] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .areas(inner);

    let lines: Vec<Line> = apps
        .iter()
        .enumerate()
        .map(|(i, app)| {
            let style = if i == selected {
                Style::default().fg(theme.fg_bright).bg(theme.selection_bg).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg)
            };
            Line::from(Span::styled(format!(" {} ", app.name), style))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), list_area);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "j/k move, Enter open, / custom command, Esc cancel",
            Style::default().fg(theme.muted),
        )))
        .alignment(ratatui::layout::Alignment::Center),
        footer,
    );
}

fn render_trash(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    items: &[crate::fs::trash::TrashItem],
    selected: usize,
    marked: &std::collections::HashSet<usize>,
) {
    let theme = &app.theme;
    let popup = trash_rect(area);

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(format!(" Trash ({}) ", items.len()))
        .title_alignment(ratatui::layout::Alignment::Center)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.bg_darker).fg(theme.fg));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let [list_area, detail, footer] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)])
        .areas(inner);

    // Scroll so the cursor row stays visible.
    let rows = list_area.height.max(1) as usize;
    let start = selected.saturating_sub(rows - 1);
    let lines: Vec<Line> = items
        .iter()
        .enumerate()
        .skip(start)
        .take(rows)
        .map(|(i, it)| {
            let style = if i == selected {
                Style::default().fg(theme.fg_bright).bg(theme.selection_bg).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg)
            };
            let mark = if marked.contains(&i) { "*" } else { " " };
            let date = it.deleted_at.replace('T', " ");
            let name = it.original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| it.name.clone());
            Line::from(Span::styled(format!("{mark} {date:<20} {name}"), style))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), list_area);

    if let Some(it) = items.get(selected) {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" from {}", it.original.display()),
                Style::default().fg(theme.muted),
            ))),
            detail,
        );
    }
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "j/k move, Space mark, a mark all, Enter/r restore, Esc close",
            Style::default().fg(theme.muted),
        )))
        .alignment(ratatui::layout::Alignment::Center),
        footer,
    );
}

/// Popup rects shared by the renderers and App::overlay_rect.
pub fn open_with_rect(area: Rect) -> Rect {
    centered_rect(60, 60, area)
}

pub fn trash_rect(area: Rect) -> Rect {
    centered_rect(85, 75, area)
}

fn centered_rect(pct_x: u16, pct_y: u16, area: Rect) -> Rect {
    let [_, mid_v, _] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .areas(area);
    let [_, mid_h, _] = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .areas(mid_v);
    mid_h
}
