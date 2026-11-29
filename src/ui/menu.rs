// ui/menu.rs - Right-click context menu popup. Records one MenuItem hit
// region per row, pushed last so the items win over the panes below.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use super::hit::{HitMap, PopupBtn, Target};
use crate::app::{App, MenuAction, Mode};
use crate::mouse::{clip_label, ghost_label, sanitize_label, GHOST_MAX};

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

const DROP_W: u16 = 40;
const DROP_H: u16 = 4;

/// Copy/Move/Cancel popup, centered on `area` and clamped to it.
pub fn drop_popup_rect(area: Rect) -> Rect {
    let w = DROP_W.min(area.width);
    let h = DROP_H.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// Ghost label box near the pointer, kept inside `area`.
pub fn ghost_rect(label: &str, at: (u16, u16), area: Rect) -> Rect {
    let w = (Span::raw(label).width() as u16 + 2).min(area.width);
    let x = at.0.saturating_add(2).min(area.right().saturating_sub(w)).max(area.x);
    let y = at.1.saturating_add(1).min(area.bottom().saturating_sub(1)).max(area.y);
    Rect::new(x, y, w, 1.min(area.height))
}

pub fn render_drop_choice(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    let Mode::DropChoice { paths, dest } = &app.mode else { return };
    let theme = &app.theme;
    let popup = drop_popup_rect(area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Drop ")
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.bg_darker).fg(theme.fg));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let dest_name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dest.display().to_string());
    let text = format!(" {} -> {}", ghost_label(paths), clip_label(&sanitize_label(&dest_name), GHOST_MAX));
    frame.render_widget(Paragraph::new(Line::from(Span::styled(text, Style::default().fg(theme.fg_bright)))), Rect::new(inner.x, inner.y, inner.width, 1));
    if inner.height < 2 {
        return;
    }
    let row = inner.y + 1;
    let mut x = inner.x;
    let mut spans: Vec<Span> = Vec::new();
    for (btn, label) in [(PopupBtn::Copy, " Copy (c) "), (PopupBtn::Move, " Move (m) "), (PopupBtn::Cancel, " Cancel (Esc) ")] {
        let w = label.chars().count() as u16;
        if x + w > inner.right() {
            break;
        }
        let style = if app.hover == Some(Target::PopupButton(btn)) {
            Style::default().fg(theme.fg_bright).bg(theme.hover_bg)
        } else {
            Style::default().fg(theme.accent).bg(theme.pill_bg)
        };
        spans.push(Span::styled(label, style));
        spans.push(Span::raw(" "));
        hits.push(Rect::new(x, row, w, 1), Target::PopupButton(btn));
        x += w + 1;
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, row, inner.width, 1));
}

/// The label that follows the pointer during a drag; plain text only.
pub fn render_ghost(frame: &mut Frame, area: Rect, app: &App) {
    let Some(label) = app.ghost_label() else { return };
    let r = ghost_rect(&label, app.mouse_pos, area);
    if r.width == 0 || r.height == 0 {
        return;
    }
    let theme = &app.theme;
    frame.render_widget(Clear, r);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(format!(" {label} "), Style::default().fg(theme.fg_bright).bg(theme.selection_bg)))),
        r,
    );
}

const CONFIRM_W: u16 = 56;
const CONFIRM_H: u16 = 5;

/// Export confirmation popup, centered on `area` and clamped to it.
pub fn zfs_confirm_rect(area: Rect) -> Rect {
    let w = CONFIRM_W.min(area.width);
    let h = CONFIRM_H.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// Export confirmation: names the pool and the consequence, with clickable
/// buttons. The pool name is validated and drawn as plain text.
pub fn render_zfs_confirm(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    let Mode::ConfirmZfsExport { pool } = &app.mode else { return };
    let theme = &app.theme;
    let popup = zfs_confirm_rect(area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Export ZFS pool ")
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.bg_darker).fg(theme.fg));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let head = format!(" Export pool '{}'?", clip_label(&sanitize_label(pool), GHOST_MAX));
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(head, Style::default().fg(theme.fg_bright)))),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if inner.height >= 2 {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(" Every dataset in it will be unmounted.", Style::default().fg(theme.muted)))),
            Rect::new(inner.x, inner.y + 1, inner.width, 1),
        );
    }
    if inner.height < 3 {
        return;
    }
    let row = inner.y + 2;
    let mut x = inner.x;
    let mut spans: Vec<Span> = Vec::new();
    for (btn, label) in [(PopupBtn::Confirm, " Export (y) "), (PopupBtn::Cancel, " Cancel (n) ")] {
        let w = label.chars().count() as u16;
        if x + w > inner.right() {
            break;
        }
        let style = if app.hover == Some(Target::PopupButton(btn)) {
            Style::default().fg(theme.fg_bright).bg(theme.hover_bg)
        } else {
            Style::default().fg(theme.accent).bg(theme.pill_bg)
        };
        spans.push(Span::styled(label, style));
        spans.push(Span::raw(" "));
        hits.push(Rect::new(x, row, w, 1), Target::PopupButton(btn));
        x += w + 1;
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, row, inner.width, 1));
}

const IMPORT_CONFIRM_W: u16 = 62;
const IMPORT_CONFIRM_H: u16 = 7;

/// Import confirmation popup, centered on `area` and clamped to it.
pub fn zfs_import_confirm_rect(area: Rect) -> Rect {
    let w = IMPORT_CONFIRM_W.min(area.width);
    let h = IMPORT_CONFIRM_H.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// Import confirmation: names the pool and says where its datasets mount and
/// that they mount with nosuid,nodev.
pub fn render_zfs_import_confirm(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    let Mode::ConfirmZfsImport { pool, altroot } = &app.mode else { return };
    let theme = &app.theme;
    let popup = zfs_import_confirm_rect(area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Import ZFS pool ")
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.bg_darker).fg(theme.fg));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let root = clip_label(&sanitize_label(&altroot.display().to_string()), GHOST_MAX);
    let lines = [
        (format!(" Import pool '{}'?", clip_label(&sanitize_label(pool), GHOST_MAX)), theme.fg_bright),
        (format!(" Its datasets mount under {root}"), theme.muted),
        (" with nosuid and nodev (no setuid files or devices).".to_string(), theme.muted),
        (" Only import pools you trust.".to_string(), theme.muted),
    ];
    for (i, (text, color)) in lines.into_iter().enumerate() {
        if (i as u16) >= inner.height {
            return;
        }
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(text, Style::default().fg(color)))),
            Rect::new(inner.x, inner.y + i as u16, inner.width, 1),
        );
    }
    if inner.height < 5 {
        return;
    }
    let row = inner.y + 4;
    let mut x = inner.x;
    let mut spans: Vec<Span> = Vec::new();
    for (btn, label) in [(PopupBtn::Confirm, " Import (y) "), (PopupBtn::Cancel, " Cancel (n) ")] {
        let w = label.chars().count() as u16;
        if x + w > inner.right() {
            break;
        }
        let style = if app.hover == Some(Target::PopupButton(btn)) {
            Style::default().fg(theme.fg_bright).bg(theme.hover_bg)
        } else {
            Style::default().fg(theme.accent).bg(theme.pill_bg)
        };
        spans.push(Span::styled(label, style));
        spans.push(Span::raw(" "));
        hits.push(Rect::new(x, row, w, 1), Target::PopupButton(btn));
        x += w + 1;
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, row, inner.width, 1));
}

const PICKER_W: u16 = 44;
const PICKER_MAX_ROWS: u16 = 12;

/// Import picker popup for `n` pools: one row each (up to a cap), a footer
/// line, and the border.
pub fn zfs_picker_rect(n: usize, area: Rect) -> Rect {
    let rows = (n as u16).clamp(1, PICKER_MAX_ROWS);
    let w = PICKER_W.min(area.width);
    let h = (rows + 3).min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// First visible pool index so the selected row stays on screen.
pub fn picker_start(selected: usize, visible: usize) -> usize {
    selected.saturating_sub(visible.saturating_sub(1))
}

/// Pool picker for import; names are drawn as plain text.
pub fn render_zfs_picker(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    let Mode::ZfsImportPicker { pools, selected } = &app.mode else { return };
    let theme = &app.theme;
    let popup = zfs_picker_rect(pools.len(), area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Import ZFS pool ")
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.bg_darker).fg(theme.fg));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height < 2 || inner.width == 0 {
        return;
    }
    let visible = (inner.height - 1) as usize;
    let start = picker_start(*selected, visible);
    for (row_i, (i, pool)) in pools.iter().enumerate().skip(start).take(visible).enumerate() {
        let row = Rect::new(inner.x, inner.y + row_i as u16, inner.width, 1);
        let style = if app.hover == Some(Target::PickerItem(i)) {
            Style::default().fg(theme.fg_bright).bg(theme.hover_bg)
        } else if i == *selected {
            Style::default().fg(theme.fg_bright).bg(theme.selection_bg).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg)
        };
        let text = format!(" {:<w$}", clip_label(&sanitize_label(pool), GHOST_MAX), w = (inner.width as usize).saturating_sub(1));
        frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), row);
        hits.push(row, Target::PickerItem(i));
    }
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled("j/k move, Enter select, Esc cancel", Style::default().fg(theme.muted))))
            .alignment(ratatui::layout::Alignment::Center),
        Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
    );
}
