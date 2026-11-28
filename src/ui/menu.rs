// ui/menu.rs - Right-click context menu popup. Records one MenuItem hit
// region per row, pushed last so the items win over the panes below.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use super::hit::{HitMap, Target};
use crate::app::{App, MenuAction, Mode};

/// Popup rect for `items` anchored at `at`, shifted so it stays inside `area`.
pub fn popup_rect(items: &[MenuAction], at: (u16, u16), area: Rect) -> Rect {
    let widest = items.iter().map(|a| a.label().chars().count()).max().unwrap_or(0) as u16;
    let width = (widest + 4).min(area.width);
    let height = (items.len() as u16 + 2).min(area.height);
    let x = at.0.min(area.right().saturating_sub(width)).max(area.x);
    let y = at.1.min(area.bottom().saturating_sub(height)).max(area.y);
    Rect::new(x, y, width, height)
}

pub fn render_context_menu(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    let Mode::ContextMenu { items, selected, at } = &app.mode else { return };
    let theme = &app.theme;
    let popup = popup_rect(items, *at, area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_muted))
        .style(Style::default().bg(theme.bg_darker).fg(theme.fg));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let inner_w = inner.width as usize;
    for (i, action) in items.iter().enumerate().take(inner.height as usize) {
        let row = Rect::new(inner.x, inner.y + i as u16, inner.width, 1);
        let style = if app.hover == Some(Target::MenuItem(i)) {
            Style::default().fg(theme.fg_bright).bg(theme.hover_bg)
        } else if i == *selected {
            Style::default().fg(theme.fg_bright).bg(theme.selection_bg).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg)
        };
        let text = format!(" {:<w$}", action.label(), w = inner_w.saturating_sub(1));
        frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), row);
        hits.push(row, Target::MenuItem(i));
    }
}
