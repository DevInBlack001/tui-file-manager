// ui/chrome.rs - GUI-style chrome: toolbar, breadcrumbs, scrollbar.
// Renderers only draw and record hit regions; click behaviour lives in the
// mouse handler.

use std::path::{Component, Path, PathBuf};

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};
use ratatui::Frame;

use crate::app::App;
use crate::theme::Theme;
use crate::ui::hit::{HitMap, Target, ToolbarBtn};

/// Toolbar buttons in display order: (button, Nerd Font glyph, text label).
/// Glyph codepoints were read from JetBrainsMonoNerdFont's cmap with fontTools
/// (fa-arrow_left, fa-arrow_right, fa-arrow_up, fa-folder_plus, fa-list,
/// fa-window_maximize, fa-moon_o, fa-search_minus, fa-search_plus).
const BUTTONS: [(ToolbarBtn, &str, &str); 9] = [
    (ToolbarBtn::Back, "\u{f060}", "Back"),
    (ToolbarBtn::Forward, "\u{f061}", "Fwd"),
    (ToolbarBtn::Up, "\u{f062}", "Up"),
    (ToolbarBtn::NewFolder, "\u{eec7}", "New"),
    (ToolbarBtn::View, "\u{f03a}", "View"),
    (ToolbarBtn::Layout, "\u{f2d0}", "Layout"),
    (ToolbarBtn::Theme, "\u{f186}", "Theme"),
    (ToolbarBtn::ZoomOut, "\u{f010}", "Size-"),
    (ToolbarBtn::ZoomIn, "\u{f00e}", "Size+"),
];

fn text_width(s: &str) -> usize {
    Span::raw(s).width()
}

/// Path split into breadcrumb segments; index 0 is the root `/`.
pub fn crumb_segments(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::RootDir => Some("/".to_string()),
            Component::Normal(n) => Some(crate::sanitize::sanitize_display(&n.to_string_lossy())),
            _ => None,
        })
        .collect()
}

/// Absolute path of breadcrumb segment `i` (as numbered by `crumb_segments`).
pub fn crumb_path(path: &Path, i: usize) -> PathBuf {
    path.components()
        .filter(|c| matches!(c, Component::RootDir | Component::Normal(_)))
        .take(i + 1)
        .collect()
}

pub fn render_toolbar(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = &app.theme;
    let base = Style::default().bg(theme.bg_darker).fg(theme.fg);
    let mut spans: Vec<Span> = Vec::with_capacity(BUTTONS.len() * 2);
    let mut x = area.x;
    let end = area.x.saturating_add(area.width);
    for (btn, glyph, label) in BUTTONS {
        let text = if app.config.ui.show_icons { format!(" {glyph} ") } else { format!(" {label} ") };
        let w = text_width(text.as_str()) as u16;
        if x.saturating_add(w) > end {
            break;
        }
        let hovered = app.hover == Some(Target::Toolbar(btn));
        let style = if hovered {
            Style::default().bg(theme.hover_bg).fg(theme.fg_bright)
        } else {
            Style::default().bg(theme.pill_bg).fg(theme.accent)
        };
        spans.push(Span::styled(text, style));
        spans.push(Span::styled(" ", base));
        hits.push(Rect::new(x, area.y, w, 1), Target::Toolbar(btn));
        x += w + 1;
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
    // Trash drop zone on the right edge, only while files are being dragged.
    if matches!(app.drag, crate::mouse::DragState::Dragging { .. }) {
        let label = " Trash ";
        let w = text_width(label) as u16;
        if x.saturating_add(w) <= end {
            let rect = Rect::new(end - w, area.y, w, 1);
            let style = if app.hover == Some(Target::TrashZone) {
                Style::default().bg(theme.hover_bg).fg(theme.fg_bright)
            } else {
                Style::default().bg(theme.pill_bg).fg(theme.accent)
            };
            frame.render_widget(Paragraph::new(Line::from(Span::styled(label, style))), rect);
            hits.push(rect, Target::TrashZone);
        }
    }
}

pub fn render_crumbs(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = &app.theme;
    let base = Style::default().bg(theme.bg).fg(theme.fg);
    let segs = crumb_segments(&app.cwd);
    let sep = " \u{203a} ";
    let sep_w = text_width(sep) as u16;
    let widths: Vec<u16> = segs.iter().map(|s| text_width(s.as_str()) as u16 + 2).collect();
    // Drop leading segments until the trail fits; the last one always shows.
    let mut first = 0usize;
    let total = |from: usize| -> u16 {
        widths[from..].iter().sum::<u16>() + sep_w * (segs.len() - from).saturating_sub(1) as u16
    };
    while first + 1 < segs.len() && total(first) + if first > 0 { 2 } else { 0 } > area.width {
        first += 1;
    }
    let mut spans: Vec<Span> = Vec::new();
    let mut x = area.x;
    let end = area.x.saturating_add(area.width);
    if first > 0 {
        spans.push(Span::styled("\u{2026} ", Style::default().fg(theme.muted)));
        x += 2;
    }
    for i in first..segs.len() {
        if i > first {
            spans.push(Span::styled(sep, Style::default().fg(theme.muted)));
            x += sep_w;
        }
        let w = widths[i].min(end.saturating_sub(x));
        if w == 0 {
            break;
        }
        let last = i + 1 == segs.len();
        let hovered = app.hover == Some(Target::Crumb(i));
        let style = if hovered {
            Style::default().bg(theme.hover_bg).fg(theme.fg_bright)
        } else if last {
            Style::default().fg(theme.fg_bright).add_modifier(ratatui::style::Modifier::BOLD)
        } else {
            Style::default().fg(theme.accent)
        };
        spans.push(Span::styled(format!(" {} ", segs[i]), style));
        hits.push(Rect::new(x, area.y, w, 1), Target::Crumb(i));
        x += widths[i];
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
}

/// Vertical scrollbar along the right edge of `area`. Draws nothing when
/// everything is visible.
pub fn scrollbar(frame: &mut Frame, area: Rect, total: usize, offset: usize, visible: usize, theme: &Theme) {
    if total <= visible || area.height == 0 {
        return;
    }
    let mut state = ScrollbarState::new(total.saturating_sub(visible)).position(offset);
    let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_style(Style::default().fg(theme.border_muted))
        .thumb_style(Style::default().fg(theme.accent));
    frame.render_stateful_widget(sb, area, &mut state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crumbs_split_path() {
        let segs = crumb_segments(std::path::Path::new("/home/a/b"));
        assert_eq!(segs, vec!["/", "home", "a", "b"]);
        assert_eq!(crumb_segments(std::path::Path::new("/")), vec!["/"]);
    }

    #[test]
    fn crumb_path_prefixes() {
        let p = std::path::Path::new("/home/a/b");
        assert_eq!(crumb_path(p, 0), PathBuf::from("/"));
        assert_eq!(crumb_path(p, 2), PathBuf::from("/home/a"));
        assert_eq!(crumb_path(p, 3), PathBuf::from("/home/a/b"));
    }
}
