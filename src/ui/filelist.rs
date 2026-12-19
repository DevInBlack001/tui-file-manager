// ui/filelist.rs - Main file list widget: parent entry, cursor, selection,
// rendered as one of several view modes (list/compact/detailed/grid/tree/
// columns). Disk usage is a separate pane (see ui/disks.rs), not a view
// mode here.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Row, Table, BorderType};
use ratatui::Frame;

use crate::app::App;
use crate::ui::hit::{HitMap, Target};
use crate::config::ViewMode;
use crate::core::Entry;
use crate::theme::Theme;

/// Directory reads for read-only side panels (tree peek, columns) are capped
/// so a directory with an enormous number of entries can't blow up memory or
/// the render loop.
const SIDE_LISTING_CAP: usize = 300;

pub fn render(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    let theme = &app.theme;

    let title = if app.viewing_recents {
        " Recents ".to_string()
    } else {
        format!(" {} ", crate::sanitize::sanitize_display(&app.cwd.display().to_string()))
    };

    let mut title_spans = vec![Span::styled(title, Style::default().fg(theme.fg_bright))];
    if !app.filter.is_empty() {
        title_spans.push(Span::styled(
            format!("[filter: {}] ", crate::sanitize::sanitize_display(&app.filter)),
            Style::default().fg(theme.yellow),
        ));
    }
    if !app.selected.is_empty() {
        title_spans.push(Span::styled(
            format!("[{} selected] ", app.selected.len()),
            Style::default().fg(theme.accent),
        ));
    }
    title_spans.push(Span::styled(
        format!("[{}] ", app.config.ui.view_mode.label()),
        Style::default().fg(theme.muted),
    ));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if !(app.sidebar_focused && app.sidebar_visible) { theme.accent } else { theme.border_muted }))
        .title(Line::from(title_spans))
        .style(Style::default().bg(theme.bg).fg(theme.fg));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if let Some(err) = &app.listing.error {
        let msg = describe_list_error(err);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(theme.red)))),
            inner,
        );
        return;
    }

    // Whole list area is a blank target; row/cell regions pushed later win.
    hits.push(inner, Target::ListBlank);

    let entries = app.visible_entries();
    if entries.is_empty() {
        let msg = if app.filter.is_empty() { "(empty directory)" } else { "(no matches)" };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(theme.muted)))),
            inner,
        );
        return;
    }

    match app.config.ui.view_mode {
        ViewMode::List => render_table(frame, inner, app, theme, &entries, TableStyle::List, hits),
        ViewMode::Compact => render_table(frame, inner, app, theme, &entries, TableStyle::Compact, hits),
        ViewMode::Detailed => render_table(frame, inner, app, theme, &entries, TableStyle::Detailed, hits),
        ViewMode::Grid => render_grid(frame, inner, app, theme, &entries, hits),
        ViewMode::Tree => render_tree(frame, inner, app, theme, &entries, hits),
        ViewMode::Columns => render_columns(frame, inner, app, theme, &entries, hits),
    }
}

/// The inactive pane of a split window: a plain list of its folder. Clicking
/// a row focuses the pane.
pub fn render_split(frame: &mut Frame, area: Rect, app: &App, hits: &mut HitMap) {
    let theme = &app.theme;
    let Some(other) = app.split.as_ref() else { return };
    let title = format!(" {} ", crate::sanitize::sanitize_display(&other.cwd.display().to_string()));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.border_muted))
        .title(Line::from(Span::styled(title, Style::default().fg(theme.muted))))
        .style(Style::default().bg(theme.bg).fg(theme.fg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let entries = &other.listing.entries;
    if entries.is_empty() {
        frame.render_widget(Paragraph::new(Line::from(Span::styled("(empty directory)", Style::default().fg(theme.muted)))), inner);
        return;
    }
    let row_h = list_row_height(app.item_size);
    let visible = (inner.height / row_h).max(1) as usize;
    let (start, end) = scroll_window(other.cursor, entries.len(), visible);
    for (i, entry) in entries[start..end].iter().enumerate() {
        let y = i as u16 * row_h;
        if y >= inner.height {
            break;
        }
        let rect = Rect::new(inner.x, inner.y + y, inner.width, 1);
        let idx = start + i;
        hits.push(Rect::new(inner.x, inner.y + y, inner.width, row_h.min(inner.height - y)), Target::SplitRow(idx));
        let mut style = Style::default().fg(entry_color(entry, theme));
        if idx == other.cursor {
            style = style.bg(theme.hover_bg);
        }
        let text = format!("   {}", display_with_icon(entry, app.config.ui.show_icons));
        frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))).style(style), rect);
    }
}

// ---------------------------------------------------------------------------
// Shared: icon + color
// ---------------------------------------------------------------------------

/// Nerd Font glyph for an entry, chosen by type/extension. Codepoints are
/// verified against JetBrainsMonoNerdFont's real cmap (not guessed from
/// memory - several plausible-looking PUA codepoints turned out to map to
/// unrelated glyphs, e.g. fa-steam instead of a music icon).
fn icon_for(entry: &Entry) -> &'static str {
    if entry.is_broken_symlink || entry.is_symlink {
        return "\u{f0c1}"; // fa-link
    }
    if entry.is_dir {
        return "\u{f07b}"; // fa-folder
    }
    if entry.is_executable() {
        return "\u{f489}"; // oct-terminal
    }
    let ext = entry
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "c" | "cpp" | "h" | "hpp" | "java"
        | "sh" | "toml" | "json" | "yaml" | "yml" | "lua" | "html" | "css" => "\u{f1c9}", // fa-file_code_o
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" => "\u{f1c5}", // fa-file_picture_o
        "pdf" => "\u{f1c1}",                                                  // fa-file_pdf_o
        "xls" | "xlsx" | "csv" => "\u{f1c3}",                                 // fa-file_excel_o
        "doc" | "docx" | "odt" => "\u{f1c2}",                                 // fa-file_word_o
        "ppt" | "pptx" | "odp" => "\u{f1c4}",                                 // fa-file_powerpoint_o
        "zip" | "tar" | "gz" | "xz" | "bz2" | "7z" | "rar" | "zst" => "\u{f1c6}", // fa-file_zipper
        "mp3" | "flac" | "wav" | "ogg" | "m4a" => "\u{f1c7}",                 // fa-file_sound_o
        "mp4" | "mkv" | "webm" | "avi" | "mov" => "\u{f03d}",                 // fa-video_camera
        _ => "\u{f15b}",                                                      // fa-file
    }
}

fn entry_color(entry: &Entry, theme: &Theme) -> ratatui::style::Color {
    if entry.is_broken_symlink {
        theme.red
    } else if entry.is_symlink {
        theme.cyan
    } else if entry.is_dir {
        theme.green
    } else if entry.is_executable() {
        theme.yellow
    } else {
        theme.fg
    }
}

fn display_with_icon(entry: &Entry, show_icons: bool) -> String {
    if show_icons {
        format!("{} {}", icon_for(entry), entry.display_name())
    } else {
        entry.display_name()
    }
}

/// Compute the `start..end` window of `entries` to display, keeping the
/// cursor centered once the list is taller than the viewport.
fn scroll_window(cursor: usize, total: usize, visible: usize) -> (usize, usize) {
    let start = if total <= visible {
        0
    } else {
        let max_start = total - visible;
        cursor.saturating_sub(visible / 2).min(max_start)
    };
    let end = (start + visible).min(total);
    (start, end)
}

// ---------------------------------------------------------------------------
// List / Compact / Detailed (Table-based)
// ---------------------------------------------------------------------------

enum TableStyle {
    List,
    Compact,
    Detailed,
}

/// Height in screen rows of one entry in the list-like views: the glyph row
/// plus one blank spacer row per size step above 0. Levels below 0 behave as
/// 0 here.
pub fn list_row_height(level: i8) -> u16 {
    1 + level.max(0) as u16
}

/// Grid cell (width, height) in columns and rows for a size level. Width
/// grows by 4 columns per step from 20; height grows by one row per step
/// above 0 (the icon block gets the extra rows).
pub fn grid_cell_size(level: i8) -> (u16, u16) {
    let level = crate::config::clamp_item_size(level as i64);
    let w = (GRID_CELL_WIDTH as i16 + 4 * level as i16).max(12) as u16;
    let h = (GRID_CELL_HEIGHT as i16 + 2 * level as i16).max(2) as u16;
    (w, h)
}

/// Number of grid columns that fit `width` at a size level.
pub fn grid_cols(width: u16, level: i8) -> usize {
    (width / grid_cell_size(level).0).max(1) as usize
}

fn render_table(frame: &mut Frame, inner: Rect, app: &App, theme: &Theme, entries: &[&Entry], style: TableStyle, hits: &mut HitMap) {
    let row_h = list_row_height(app.item_size);
    let visible_height = (inner.height / row_h).max(1) as usize;
    let (start, end) = scroll_window(app.cursor, entries.len(), visible_height);
    for i in 0..(end - start) {
        let y = i as u16 * row_h;
        if y >= inner.height {
            break;
        }
        let h = row_h.min(inner.height - y);
        hits.push(Rect::new(inner.x, inner.y + y, inner.width, h), Target::Row(start + i));
    }
    // The scrollbar rides on the right border of the list pane.
    let bar = Rect::new(inner.x + inner.width, inner.y, 1, inner.height);
    if entries.len() > visible_height && bar.height > 0 {
        hits.push(bar, Target::Scrollbar(crate::ui::hit::ScrollTarget::List));
    }
    crate::ui::chrome::scrollbar(frame, bar, entries.len(), start, visible_height, theme);

    let rows: Vec<Row> = entries[start..end]
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let real_idx = start + i;
            row_for_entry(
                entry,
                RowState {
                    is_cursor: real_idx == app.cursor,
                    is_selected: app.selected.contains(&entry.path),
                    is_hovered: app.hover == Some(Target::Row(real_idx)),
                },
                theme,
                app.config.ui.show_icons,
                &style,
            )
            .bottom_margin(row_h - 1)
        })
        .collect();

    let widths: &[Constraint] = match style {
        TableStyle::List => &[Constraint::Min(10), Constraint::Length(8), Constraint::Length(17)],
        TableStyle::Compact => &[Constraint::Min(10)],
        TableStyle::Detailed => &[
            Constraint::Min(10),
            Constraint::Length(8),
            Constraint::Length(17),
            Constraint::Length(11),
            Constraint::Length(16),
        ],
    };
    let table = Table::new(rows, widths.to_vec());
    frame.render_widget(table, inner);
}

/// Per-row highlight state.
#[derive(Clone, Copy)]
struct RowState {
    is_cursor: bool,
    is_selected: bool,
    is_hovered: bool,
}

fn row_for_entry<'a>(
    entry: &Entry,
    state: RowState,
    theme: &Theme,
    show_icons: bool,
    style: &TableStyle,
) -> Row<'a> {
    let RowState { is_cursor, is_selected, is_hovered } = state;
    let name_color = entry_color(entry, theme);
    let marker = if is_selected { " \u{2713} " } else { "   " };
    let name_span = format!("{marker}{}", display_with_icon(entry, show_icons));

    let mut row_style = Style::default().fg(name_color);
    if is_cursor {
        row_style = row_style.bg(theme.selection_bg).add_modifier(Modifier::BOLD);
    } else if is_hovered {
        row_style = row_style.bg(theme.hover_bg);
    }
    if is_selected {
        row_style = row_style.add_modifier(Modifier::ITALIC);
    }

    let mut cells = vec![Line::from(Span::raw(name_span))];
    if !matches!(style, TableStyle::Compact) {
        let size = if entry.is_dir { "-".to_string() } else { entry.size_human() };
        cells.push(Line::from(Span::styled(size, Style::default().fg(theme.muted))));
        cells.push(Line::from(Span::styled(entry.mtime_human(), Style::default().fg(theme.muted))));
    }
    if matches!(style, TableStyle::Detailed) {
        cells.push(Line::from(Span::styled(entry.mode_str(), Style::default().fg(theme.muted))));
        cells.push(Line::from(Span::styled(entry.owner(), Style::default().fg(theme.muted))));
    }

    Row::new(cells).style(row_style)
}

// ---------------------------------------------------------------------------
// Grid
// ---------------------------------------------------------------------------

const GRID_CELL_WIDTH: u16 = 24;
const GRID_CELL_HEIGHT: u16 = 6;

fn render_grid(frame: &mut Frame, inner: Rect, app: &App, theme: &Theme, entries: &[&Entry], hits: &mut HitMap) {
    let (cell_w, cell_h) = grid_cell_size(app.item_size);
    let cols = grid_cols(inner.width, app.item_size);
    let visible_rows = (inner.height / cell_h).max(1) as usize;
    let total_rows = entries.len().div_ceil(cols);
    let cursor_row = app.cursor / cols;
    let (start_row, end_row) = scroll_window(cursor_row, total_rows, visible_rows);
    let start_idx = start_row * cols;
    let end_idx = (end_row * cols).min(entries.len());

    let row_areas = Layout::default()
        .direction(Direction::Vertical)
        .constraints(vec![Constraint::Length(cell_h); end_row - start_row])
        .split(inner);

    for (r, row_area) in row_areas.iter().enumerate() {
        let col_areas = Layout::default()
            .direction(Direction::Horizontal)
            .constraints(vec![Constraint::Length(cell_w); cols])
            .split(*row_area);

        for (c, cell_area) in col_areas.iter().enumerate() {
            let idx = start_idx + r * cols + c;
            if idx >= end_idx {
                continue;
            }
            let entry = entries[idx];
            hits.push(*cell_area, Target::Row(idx));
            render_grid_cell(
                frame,
                *cell_area,
                entry,
                RowState {
                    is_cursor: idx == app.cursor,
                    is_selected: app.selected.contains(&entry.path),
                    is_hovered: app.hover == Some(Target::Row(idx)),
                },
                theme,
                app.config.ui.show_icons,
            );
        }
    }
}

fn render_grid_cell(
    frame: &mut Frame,
    area: Rect,
    entry: &Entry,
    state: RowState,
    theme: &Theme,
    show_icons: bool,
) {
    let RowState { is_cursor, is_selected, is_hovered } = state;
    let color = entry_color(entry, theme);
    let mut style = Style::default().fg(color);
    if is_cursor {
        style = style.bg(theme.selection_bg).add_modifier(Modifier::BOLD);
    } else if is_hovered {
        style = style.bg(theme.hover_bg);
    }
    if is_selected {
        style = style.add_modifier(Modifier::ITALIC);
    }

    let name = truncate_chars(&entry.display_name(), (area.width as usize).saturating_sub(1));

    // Everything above the name is the icon block. With room for it, the
    // icon is drawn from box and block characters so it scales with the
    // size level; in a tiny cell it falls back to the single glyph.
    let block = area.height.saturating_sub(1) as usize;
    let mut lines: Vec<Line> = Vec::with_capacity(area.height as usize);
    let center = ratatui::layout::Alignment::Center;
    if show_icons && block >= 3 {
        for text in big_icon(entry, block, area.width as usize) {
            lines.push(Line::from(Span::styled(text, style)).alignment(center));
        }
    } else {
        let icon = if show_icons { icon_for(entry) } else { "" };
        for r in 0..block {
            let text = if r == block.saturating_sub(1) / 2 { icon } else { "" };
            lines.push(Line::from(Span::styled(text, style)).alignment(center));
        }
    }
    lines.push(Line::from(Span::styled(name, style)).alignment(center));
    frame.render_widget(Paragraph::new(lines).style(style), area);
}

/// `rows` lines of a scalable icon: a solid folder, or a page outline that
/// carries the file's extension. Width follows height (cells are about twice
/// as tall as wide) and never exceeds `max_w - 2`.
fn big_icon(entry: &Entry, rows: usize, max_w: usize) -> Vec<String> {
    let w = (rows * 3 + 2).clamp(8, max_w.saturating_sub(2).max(8));
    let mut out = Vec::with_capacity(rows);
    if entry.is_dir {
        let tab = (w / 3).max(3);
        out.push(format!("{}{}", "\u{2584}".repeat(tab), " ".repeat(w - tab)));
        for _ in 1..rows {
            out.push("\u{2588}".repeat(w));
        }
        return out;
    }
    let pw = (rows * 2 + 2).clamp(8, w);
    let ext: String = entry
        .path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.chars().take(pw - 4).collect::<String>().to_uppercase())
        .unwrap_or_default();
    let ext = crate::sanitize::sanitize_display(&ext);
    let mid = rows / 2;
    for r in 0..rows {
        let line = if r == 0 {
            format!("\u{256d}{}\u{256e}", "\u{2500}".repeat(pw - 2))
        } else if r == rows - 1 {
            format!("\u{2570}{}\u{256f}", "\u{2500}".repeat(pw - 2))
        } else if r == mid && !ext.is_empty() {
            let n = ext.chars().count();
            let left = (pw - 2 - n) / 2;
            format!("\u{2502}{}{}{}\u{2502}", " ".repeat(left), ext, " ".repeat(pw - 2 - n - left))
        } else {
            format!("\u{2502}{}\u{2502}", " ".repeat(pw - 2))
        };
        out.push(line);
    }
    out
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else if max <= 1 {
        s.chars().take(max).collect()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('\u{2026}'); // ellipsis
        out
    }
}

// ---------------------------------------------------------------------------
// Tree (inline peek of one expanded directory)
// ---------------------------------------------------------------------------

fn render_tree(frame: &mut Frame, inner: Rect, app: &App, theme: &Theme, entries: &[&Entry], hits: &mut HitMap) {
    let row_h = list_row_height(app.item_size);
    let visible_height = (inner.height / row_h).max(1) as usize;
    let (start, end) = scroll_window(app.cursor, entries.len(), visible_height);

    let mut rows: Vec<Row> = Vec::new();
    // Screen lines used so far: entries take `row_h` lines, peeked children
    // one each and push later entries down.
    let mut y: u16 = 0;
    for (i, entry) in entries[start..end].iter().enumerate() {
        let real_idx = start + i;
        if y < inner.height {
            let h = row_h.min(inner.height - y);
            hits.push(Rect::new(inner.x, inner.y + y, inner.width, h), Target::Row(real_idx));
        }
        y = y.saturating_add(row_h);
        rows.push(row_for_entry(
            entry,
            RowState {
                is_cursor: real_idx == app.cursor,
                is_selected: app.selected.contains(&entry.path),
                is_hovered: app.hover == Some(Target::Row(real_idx)),
            },
            theme,
            app.config.ui.show_icons,
            &TableStyle::List,
        )
        .bottom_margin(row_h - 1));

        if entry.is_dir && app.tree_expanded.as_deref() == Some(entry.path.as_path()) {
            // A distinct theme color for peeked children: `theme.blue` is the
            // same RGB as `theme.accent` (already used for borders) in both
            // shipped themes, so it read as low-contrast/blended with the
            // border; `theme.cyan` is a genuinely different hue. DIM was also
            // dropped - it's a terminal rendering attribute that can render
            // as nearly invisible depending on the terminal/theme.
            for child_name in read_child_names(&entry.path) {
                y = y.saturating_add(1);
                rows.push(Row::new(vec![Line::from(Span::styled(
                    format!("    \u{2514}\u{2500} {child_name}"),
                    Style::default().fg(theme.cyan),
                ))]));
            }
        }
    }

    let widths = [Constraint::Min(10), Constraint::Length(8), Constraint::Length(17)];
    let table = Table::new(rows, widths);
    frame.render_widget(table, inner);
}

/// Bounded, read-only child listing for the Tree view's inline peek. Errors
/// (permission denied, race with a delete) collapse to an empty peek rather
/// than a panic or a stale display.
fn read_child_names(path: &std::path::Path) -> Vec<String> {
    let Ok(read_dir) = std::fs::read_dir(path) else { return Vec::new() };
    let mut names: Vec<String> = read_dir
        .take(SIDE_LISTING_CAP)
        .filter_map(|e| e.ok())
        .map(|e| crate::sanitize::sanitize_display(&e.file_name().to_string_lossy()))
        .collect();
    names.sort();
    names
}

// ---------------------------------------------------------------------------
// Columns (parent | current)
// ---------------------------------------------------------------------------

fn render_columns(frame: &mut Frame, inner: Rect, app: &App, theme: &Theme, entries: &[&Entry], hits: &mut HitMap) {
    let [parent_area, current_area] = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(30), Constraint::Percentage(70)])
        .areas(inner);

    render_parent_column(frame, parent_area, app, theme);

    let divider = Block::default().borders(Borders::LEFT).border_style(Style::default().fg(theme.muted));
    let current_inner = divider.inner(current_area);
    frame.render_widget(divider, current_area);

    render_table(frame, current_inner, app, theme, entries, TableStyle::List, hits);
}

fn render_parent_column(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let Some(parent) = app.cwd.parent() else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("(no parent)", Style::default().fg(theme.muted)))),
            area,
        );
        return;
    };

    let current_name = app.cwd.file_name().map(|n| n.to_string_lossy().into_owned());
    let Ok(read_dir) = std::fs::read_dir(parent) else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "permission denied",
                Style::default().fg(theme.red),
            ))),
            area,
        );
        return;
    };

    let mut names: Vec<String> = read_dir
        .take(SIDE_LISTING_CAP)
        .filter_map(|e| e.ok())
        .map(|e| crate::sanitize::sanitize_display(&e.file_name().to_string_lossy()))
        .collect();
    names.sort();

    let lines: Vec<Line> = names
        .into_iter()
        .map(|name| {
            let is_current = current_name.as_deref() == Some(name.as_str());
            let style = if is_current {
                Style::default().fg(theme.fg_bright).bg(theme.selection_bg).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted)
            };
            Line::from(Span::styled(name, style))
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), area);
}

fn describe_list_error(err: &crate::core::ListError) -> String {
    use crate::core::ListError::*;
    match err {
        PermissionDenied => "permission denied reading this directory".to_string(),
        NotFound => "directory not found".to_string(),
        NotADirectory => "not a directory".to_string(),
        Other(s) => s.clone(),
    }
}
