// ui/sidebar.rs - Sidebar widget: bookmark sections + custom bookmarks.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, BorderType};
use ratatui::Frame;

use crate::core::bookmarks::Bookmark;
use crate::theme::Theme;
use crate::app::App;
use crate::ui::hit::{HitMap, Target};

/// Render settings shared by every bookmark line in one frame, bundled to
/// keep `bookmark_line`'s argument count sane.
struct SidebarStyle<'a> {
    width: u16,
    theme: &'a Theme,
    show_icons: bool,
}

pub fn render(frame: &mut Frame, area: Rect, app: &mut App, hits: &mut HitMap) {
    let theme = &app.theme;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if app.sidebar_focused { theme.accent } else { theme.border_muted }))
        .style(Style::default().bg(theme.bg).fg(theme.fg));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    let hover = match app.hover {
        Some(Target::SidebarItem(i)) => Some(i),
        _ => None,
    };
    let style = SidebarStyle { width: inner.width, theme, show_icons: app.config.ui.show_icons };
    let mut lines: Vec<Line> = Vec::new();
    let mut idx = 1u8;
    let mut flat_pos = 0usize;
    let mut current_line: usize = 0;
    // (line index, flat index) of each bookmark line, for hit regions.
    let mut item_lines: Vec<(usize, usize)> = Vec::new();

    let row_gap = app.config.ui.sidebar_row_spacing;

    lines.push(section_header("PLACES", inner.width, theme));
    for bm in &app.bookmarks.sections {
        let is_current = if bm.is_recents {
            app.viewing_recents
        } else {
            !app.viewing_recents && app.cwd == bm.path
        };
        let has_cursor = app.sidebar_focused && app.sidebar_cursor == flat_pos;
        if is_current || has_cursor {
            current_line = lines.len();
        }
        item_lines.push((lines.len(), flat_pos));
        lines.push(bookmark_line(bm, is_current, has_cursor, hover == Some(flat_pos), idx, &style));
        for _ in 0..row_gap {
            lines.push(Line::from(""));
        }
        idx += 1;
        flat_pos += 1;
    }

    if !app.bookmarks.custom.is_empty() {
        lines.push(Line::from(""));
        lines.push(section_header("BOOKMARKS", inner.width, theme));
        for bm in &app.bookmarks.custom {
            let is_current = !app.viewing_recents && app.cwd == bm.path;
            let has_cursor = app.sidebar_focused && app.sidebar_cursor == flat_pos;
            if is_current || has_cursor {
                current_line = lines.len();
            }
            item_lines.push((lines.len(), flat_pos));
            lines.push(bookmark_line(bm, is_current, has_cursor, hover == Some(flat_pos), idx, &style));
            for _ in 0..row_gap {
                lines.push(Line::from(""));
            }
            idx += 1;
            flat_pos += 1;
        }
    }

    if !app.bookmarks.devices.is_empty() {
        lines.push(Line::from(""));
        lines.push(section_header("DEVICES", inner.width, theme));
        for bm in &app.bookmarks.devices {
            let is_current = !app.viewing_recents && app.cwd == bm.path;
            let has_cursor = app.sidebar_focused && app.sidebar_cursor == flat_pos;
            if is_current || has_cursor {
                current_line = lines.len();
            }
            item_lines.push((lines.len(), flat_pos));
            lines.push(bookmark_line(bm, is_current, has_cursor, hover == Some(flat_pos), idx, &style));
            for _ in 0..row_gap {
                lines.push(Line::from(""));
            }
            idx += 1;
            flat_pos += 1;
        }
    }

    if !app.bookmarks.disks.is_empty() {
        lines.push(Line::from(""));
        lines.push(section_header("DISKS", inner.width, theme));
        for bm in &app.bookmarks.disks {
            let is_current = !app.viewing_recents && app.cwd == bm.path;
            let has_cursor = app.sidebar_focused && app.sidebar_cursor == flat_pos;
            if is_current || has_cursor {
                current_line = lines.len();
            }
            item_lines.push((lines.len(), flat_pos));
            lines.push(bookmark_line(bm, is_current, has_cursor, hover == Some(flat_pos), idx, &style));
            for _ in 0..row_gap {
                lines.push(Line::from(""));
            }
            idx += 1;
            flat_pos += 1;
        }
    }

    // Auto-scroll: with a short sidebar (e.g. LayoutMode::Top capping it to a
    // few rows), keep the highlighted entry in view rather than silently
    // clipping the bottom of the list with no way to reach it.
    let visible = inner.height as usize;
    let max_start = lines.len().saturating_sub(visible);
    let scroll_y = match app.sidebar_scroll {
        Some(s) => s.min(max_start),
        None => current_line.saturating_sub(visible / 2).min(max_start),
    };

    for (line, flat) in item_lines {
        if line >= scroll_y && line - scroll_y < visible {
            hits.push(Rect::new(inner.x, inner.y + (line - scroll_y) as u16, inner.width, 1), Target::SidebarItem(flat));
        }
    }

    frame.render_widget(Paragraph::new(lines).scroll((scroll_y as u16, 0)), inner);
    app.sidebar_scroll_pos = scroll_y;
    app.sidebar_scroll_max = max_start;
}

fn section_header(title: &str, width: u16, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!(" {title} "),
            Style::default().fg(theme.bg).bg(theme.muted).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "\u{2500}".repeat((width as usize).saturating_sub(title.len() + 2)),
            Style::default().fg(theme.muted),
        ),
    ])
}

fn bookmark_line<'a>(bm: &'a Bookmark, is_current: bool, has_cursor: bool, hovered: bool, idx: u8, style: &SidebarStyle) -> Line<'a> {
    let (name, exists, width, theme) = (bm.name.as_str(), bm.exists, style.width, style.theme);
    let number = if idx <= 9 { idx.to_string() } else { " ".to_string() };
    let marker = if is_current { "\u{25b8}" } else { " " };
    let icon: String = if !style.show_icons {
        String::new()
    } else if let Some(glyph) = bm.icon {
        format!("{glyph} ")
    } else if is_current {
        "\u{f07c} ".to_string() // fa-folder_open
    } else {
        "\u{f07b} ".to_string() // fa-folder
    };

    // `has_cursor` (sidebar keyboard focus, from `b`+`j`/`k`) takes priority
    // over `is_current` (cwd/mount already matches this entry) so moving the
    // sidebar cursor is always visible even when it lands on the entry
    // that's already open.
    let row_bg = if has_cursor {
        Some(theme.accent)
    } else if is_current {
        Some(theme.selection_bg)
    } else if hovered {
        Some(theme.hover_bg)
    } else {
        None
    };
    let with_bg = |mut s: Style| {
        if let Some(bg) = row_bg {
            s = s.bg(bg);
        }
        s
    };

    let (name_style, number_style) = if has_cursor {
        (
            with_bg(Style::default().fg(theme.bg).add_modifier(Modifier::BOLD)),
            with_bg(Style::default().fg(theme.bg)),
        )
    } else if !exists {
        (
            with_bg(Style::default().fg(theme.muted).add_modifier(Modifier::DIM)),
            with_bg(Style::default().fg(theme.muted).add_modifier(Modifier::DIM)),
        )
    } else if is_current {
        (
            with_bg(Style::default().fg(theme.fg_bright).add_modifier(Modifier::BOLD)),
            with_bg(Style::default().fg(theme.accent)),
        )
    } else {
        (with_bg(Style::default().fg(theme.fg)), with_bg(Style::default().fg(theme.muted)))
    };
    let marker_style = with_bg(Style::default().fg(if is_current { theme.accent } else { theme.bg }));

    // DISKS section entries carry a used-space percentage; every other
    // bookmark kind has none, so this is a no-op for them.
    let percent = bm.disk_percent.map(|p| format!(" {p}%"));
    let percent_len = percent.as_ref().map_or(0, |s| s.chars().count());

    let content_len = 4 + icon.chars().count() + name.chars().count() + percent_len; // "M N " + icon + name + percent
    let pad = " ".repeat((width as usize).saturating_sub(content_len));

    let mut spans = vec![
        Span::styled(format!("{marker} "), marker_style),
        Span::styled(format!("{number} "), number_style),
        Span::styled(icon, name_style),
        Span::styled(name, name_style),
    ];
    if let (Some(percent), Some(p)) = (percent, bm.disk_percent) {
        // Same green/yellow/red warning-level convention as the detailed
        // disks panel, from Theme fields so it follows the active palette.
        let percent_color = if p >= 90 {
            theme.red
        } else if p >= 75 {
            theme.yellow
        } else {
            theme.green
        };
        spans.push(Span::styled(percent, with_bg(Style::default().fg(percent_color))));
    }
    if (is_current || hovered) && !pad.is_empty() {
        spans.push(Span::styled(pad, with_bg(Style::default())));
    }
    Line::from(spans)
}
