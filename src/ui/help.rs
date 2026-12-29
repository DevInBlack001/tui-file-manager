// ui/help.rs - Paged help overlay: Keys, Mouse, Popups & prompts and What's
// new. All text is static; all colors come from Theme fields. Page text is
// laid out for the available width (one or two balanced columns) and clipped
// or scrolled, so any terminal size renders without panicking.

use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::App;
use crate::theme::Theme;
use crate::ui::hit::{HitMap, Target};

pub const PAGE_COUNT: usize = 4;
const PAGE_TITLES: [&str; PAGE_COUNT] = ["Keys", "Mouse", "Popups & prompts", "What's new"];
/// Inner width from which a page is laid out in two columns.
const TWO_COL_MIN: u16 = 96;
const COL_GAP: u16 = 3;
const MAX_POPUP_W: u16 = 110;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Key caps in the label column.
    Keys,
    /// Plain gesture names in the label column.
    Labels,
    /// Bullet, bold title, muted description below.
    News,
}

struct Section {
    title: &'static str,
    kind: Kind,
    rows: &'static [(&'static str, &'static str)],
}

const KEYS: &[Section] = &[
    Section {
        title: "Navigation",
        kind: Kind::Keys,
        rows: &[
            ("j / k", "move the cursor down / up"),
            ("Down / Up", "arrow keys, same as j / k"),
            ("l, Enter", "open the focused folder (a file only shows a note; a Recents row opens its folder)"),
            ("h, Backspace", "go to the parent folder (leaves Recents)"),
            ("~", "go home"),
            ("g", "goto path: / is root, ~ is home, relative paths start here"),
            ("1-9", "jump to the sidebar bookmark with that number"),
            ("b", "focus the sidebar: j/k move, Enter or l go, Esc or h leave"),
            ("E", "eject the device under the sidebar cursor (ZFS: export its pool after a confirmation)"),
            ("I", "import a ZFS pool (sidebar focused): pick one, then confirm"),
            ("/", "search and filter: Enter keeps the filter, Esc restores the old one"),
        ],
    },
    Section {
        title: "View",
        kind: Kind::Keys,
        rows: &[
            (".", "show or hide hidden files"),
            ("s / S", "cycle the sort key / reverse the order"),
            ("Tab", "cycle the layout: sidebar left, right, top, hidden, preview hidden, disks panel"),
            ("v", "cycle the view: list, compact, detailed, grid, tree, columns"),
            ("z", "tree view: peek or collapse the focused folder"),
            ("+, =", "bigger items (not while the sidebar is focused)"),
            ("-", "smaller items (not while the sidebar is focused)"),
            ("Ctrl+0", "reset the item size (sizes last for this session)"),
            ("R, F5", "refresh the listing and the theme"),
            ("?", "open this help"),
        ],
    },
    Section {
        title: "Open",
        kind: Kind::Keys,
        rows: &[
            ("e", "edit in nvim (offers to install it), or $EDITOR"),
            ("o", "open with xdg-open"),
            ("O", "open with: pick an installed app, or press / for a custom command"),
        ],
    },
    Section {
        title: "Selection and clipboard",
        kind: Kind::Keys,
        rows: &[
            ("Space", "full-size preview of the focused item (arrows browse, Space or Esc closes)"),
            ("m", "toggle the focused item in the selection"),
            ("\\", "split the window in two (again to close); w switches pane"),
            ("w", "focus the other pane while split"),
            ("a", "select everything visible"),
            ("Esc", "clear the selection (or leave the sidebar)"),
            ("c / x / p", "copy / cut / paste into this folder (via ftctl)"),
            ("u", "send to a remote host over SSH: user@host:/path"),
            ("P", "show the clipboard"),
            ("C", "pick mode only (--choose-dir): choose this folder and exit"),
        ],
    },
    Section {
        title: "File operations",
        kind: Kind::Keys,
        rows: &[
            ("r", "rename (Left, Right, Home, End and Delete edit in place)"),
            ("n / t", "new folder / new file"),
            ("L", "new symlink: asks for the target, then the name"),
            ("d", "move to the trash"),
            ("D", "delete permanently: type yes to confirm"),
            ("T", "browse the trash"),
            ("Z", "compress the selection or focused item; the name starts as .tar.gz, end it with .zip .tar .tar.xz or .tar.zst to change format"),
            ("X", "extract the focused archive into a folder named after it, never overwriting (.zip .tar .tar.gz .tgz .tar.xz .txz .tar.zst .tar.bz2 .tbz2)"),
        ],
    },
    Section { title: "General", kind: Kind::Keys, rows: &[("q, Ctrl+C", "quit")] },
];

const MOUSE: &[Section] = &[
    Section {
        title: "Pointer",
        kind: Kind::Labels,
        rows: &[
            ("Click", "move the cursor to a row; Ctrl+click toggles a row, Shift+click selects a range"),
            ("Double-click", "open a folder (a file behaves like Enter)"),
            ("Wheel", "scroll the list or sidebar under the pointer; Trash and Open with move their selection"),
            ("Ctrl+wheel", "bigger (up) or smaller (down) items"),
            ("Right-click", "context menu: Open, Open with, Copy, Cut, Paste, Rename, Move to Trash, Properties, New Folder, Eject"),
        ],
    },
    Section {
        title: "Getting around",
        kind: Kind::Labels,
        rows: &[
            ("Breadcrumbs", "click a segment to go there; the last one opens the goto prompt"),
            ("Sidebar", "click an item to go there"),
            ("Scrollbar", "click or drag the file list scrollbar to jump through the list"),
        ],
    },
    Section {
        title: "Toolbar",
        kind: Kind::Labels,
        rows: &[
            ("Back, Forward, Up", "history and the parent folder"),
            ("New", "new folder"),
            ("View, Layout", "cycle the view mode / the layout"),
            ("Theme", "refresh the listing and the theme (same as R)"),
            ("Size-, Size+", "smaller / bigger items"),
        ],
    },
    Section {
        title: "Drag and drop",
        kind: Kind::Labels,
        rows: &[
            ("Drag a row", "onto a folder, breadcrumb, sidebar bookmark or device: Copy (c), Move (m) or Cancel (Esc) popup"),
            ("Drag to trash", "drop on the trash zone to move to the trash"),
            ("Drag a bookmark", "reorder custom bookmarks (this session only)"),
            ("Drag on blank space", "rubber-band select; hold Ctrl to add to the selection"),
            ("Drag a divider", "resize the sidebar or preview (this session only)"),
            ("Paste paths", "paths or file:// URIs pasted from a file manager open a Copy / Move popup for this folder"),
            ("Esc, Ctrl+C", "cancel a drag, band selection or resize in progress"),
        ],
    },
];

const POPUPS: &[Section] = &[
    Section {
        title: "Search (/)",
        kind: Kind::Keys,
        rows: &[
            ("type", "filter by name as you type"),
            ("Backspace", "delete a character"),
            ("Enter", "keep the filter and return to the list"),
            ("Esc", "restore the previous filter"),
        ],
    },
    Section {
        title: "Text prompts",
        kind: Kind::Keys,
        rows: &[
            ("Left / Right", "move the cursor"),
            ("Home / End", "jump to the start / the end"),
            ("Backspace", "delete before the cursor"),
            ("Delete", "delete at the cursor"),
            ("Enter", "accept (an empty entry is rejected)"),
            ("Esc", "cancel"),
        ],
    },
    Section {
        title: "Permanent delete",
        kind: Kind::Keys,
        rows: &[("yes, Enter", "type yes exactly, then Enter to delete for good"), ("Esc", "cancel")],
    },
    Section {
        title: "Install nvim",
        kind: Kind::Keys,
        rows: &[("y", "install neovim with pacman"), ("n, Enter, Esc", "decline and use $EDITOR")],
    },
    Section {
        title: "Open with picker",
        kind: Kind::Keys,
        rows: &[
            ("j / k", "move (arrow keys too)"),
            ("Enter", "open with the chosen app"),
            ("/, c", "type a custom command instead"),
            ("Esc, q", "cancel"),
        ],
    },
    Section {
        title: "Trash browser",
        kind: Kind::Keys,
        rows: &[
            ("j / k", "move (arrow keys too)"),
            ("Space", "mark the item and move down"),
            ("a", "mark all"),
            ("Enter, r", "restore the marked items, or the current one"),
            ("x, Delete", "permanently delete the marked items, or the current one (asks y/N)"),
            ("E", "empty the trash: permanently delete everything (asks y/N)"),
            ("Esc, q, T", "close"),
        ],
    },
    Section {
        title: "Context menu",
        kind: Kind::Keys,
        rows: &[("j / k", "move (arrow keys too)"),("Enter", "run the item"), ("Esc, q", "close"), ("Ctrl+C", "close")],
    },
    Section {
        title: "Drop popup",
        kind: Kind::Keys,
        rows: &[("c", "copy"), ("m", "move"), ("Esc", "cancel")],
    },
    Section {
        title: "ZFS export and import",
        kind: Kind::Keys,
        rows: &[
            ("y, Enter", "export confirmation: export the pool"),
            ("n, Esc", "cancel the export"),
            ("j / k", "pool picker: move (arrow keys too)"),
            ("Enter", "pool picker: choose the pool"),
            ("Esc, q", "pool picker: cancel"),
            ("y", "import confirmation: import (only y confirms)"),
            ("n, Esc", "cancel the import"),
        ],
    },
];

const NEWS: &[Section] = &[
    Section {
        title: "Look and feel",
        kind: Kind::News,
        rows: &[
            ("GUI chrome and toolbar", "rounded panels, a clickable toolbar and breadcrumb bar, a scrollbar, pill status bar"),
            ("Item zoom", "+ and - or Ctrl+wheel resize items, Ctrl+0 resets"),
            ("Glyph previews", "binaries, bytecode, fonts and more show a glyph instead of a hex dump"),
            ("Paged help", "this screen: Esc, q or ? close it, other keys no longer do"),
        ],
    },
    Section {
        title: "Mouse",
        kind: Kind::News,
        rows: &[
            ("Mouse support", "click, double-click, wheel, rubber-band select, draggable dividers"),
            ("Context menu", "right-click for Open, Copy, Rename, Trash, Properties and more"),
            ("Drag and drop", "drop on folders, crumbs, bookmarks, devices or trash, with a Copy / Move / Cancel popup"),
            ("Paste drops", "paste paths from a file manager to copy or move them here"),
        ],
    },
    Section {
        title: "Files and system",
        kind: Kind::News,
        rows: &[
            ("ZFS eject and import", "E exports a pool, I imports one; both confirm first and use pkexec"),
            ("Delete from the trash", "in the trash browser x or Delete removes items for good, E empties the trash; both ask y/N"),
            ("Open from other apps", "fim <path> opens a folder or a file's parent; desktop entry and FileManager1 helper"),
        ],
    },
];

fn pages(page: usize) -> &'static [Section] {
    match page {
        0 => KEYS,
        1 => MOUSE,
        2 => POPUPS,
        _ => NEWS,
    }
}

/// Colors a page is drawn with. `plain` is used only to measure.
#[derive(Clone, Copy)]
struct Palette {
    accent: Color,
    fg: Color,
    bright: Color,
    muted: Color,
    pill: Color,
}

impl Palette {
    fn of(t: &Theme) -> Self {
        Self { accent: t.accent, fg: t.fg, bright: t.fg_bright, muted: t.muted, pill: t.bg_lighter }
    }
    fn plain() -> Self {
        Self { accent: Color::Reset, fg: Color::Reset, bright: Color::Reset, muted: Color::Reset, pill: Color::Reset }
    }
}

fn width_of(s: &str) -> usize {
    Span::raw(s).width()
}

fn clip(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = width_of(c.encode_utf8(&mut [0; 4]));
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        while width_of(&word) > width {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            let head = clip(&word, width);
            if head.is_empty() {
                word.clear();
                break;
            }
            word = word[head.len()..].to_string();
            lines.push(head);
        }
        if word.is_empty() {
            continue;
        }
        if cur.is_empty() {
            cur = word;
        } else if width_of(&cur) + 1 + width_of(&word) <= width {
            cur.push(' ');
            cur.push_str(&word);
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = word;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Key tokens of a label such as "j / k, Down / Up".
#[cfg(test)]
fn tokens(keys: &str) -> Vec<&str> {
    keys.split(", ").flat_map(|g| g.split(" / ")).map(str::trim).filter(|t| !t.is_empty()).collect()
}

fn caps(keys: &str, p: &Palette, max_w: usize) -> (Vec<Span<'static>>, usize) {
    let mut spans = Vec::new();
    let mut used = 0;
    for (i, group) in keys.split(", ").enumerate() {
        for (j, tok) in group.split(" / ").enumerate() {
            let sep = if i > 0 || j > 0 { 1 } else { 0 };
            let w = width_of(tok) + 2;
            if used + sep + w > max_w {
                return (spans, used);
            }
            if sep == 1 {
                spans.push(Span::styled("/", Style::default().fg(p.muted)));
            }
            spans.push(Span::styled(format!(" {tok} "), Style::default().fg(p.bright).bg(p.pill)));
            used += sep + w;
        }
    }
    (spans, used)
}

/// Natural width of the widest label column entry of `sec`.
fn key_width(sec: &Section, p: &Palette) -> usize {
    sec.rows
        .iter()
        .map(|(k, _)| if sec.kind == Kind::Keys { caps(k, p, usize::MAX).1 } else { width_of(k) })
        .max()
        .unwrap_or(0)
}

/// `kw_hint` is the label width shared by every section of the page so the
/// description columns line up from one section to the next.
fn section_lines(sec: &Section, col_w: usize, kw_hint: usize, p: &Palette) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(Span::styled(
        format!("\u{258d} {}", clip(sec.title, col_w.saturating_sub(2))),
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
    ))];
    let indent = 2usize;
    match sec.kind {
        Kind::News => {
            for (title, desc) in sec.rows {
                out.push(Line::from(vec![
                    Span::styled("  \u{25cf} ", Style::default().fg(p.accent)),
                    Span::styled(clip(title, col_w.saturating_sub(4)), Style::default().fg(p.bright).add_modifier(Modifier::BOLD)),
                ]));
                for l in wrap(desc, col_w.saturating_sub(4)) {
                    out.push(Line::from(Span::styled(format!("    {l}"), Style::default().fg(p.muted))));
                }
            }
        }
        Kind::Keys | Kind::Labels => {
            let stacked = col_w < 34;
            let cap = if sec.kind == Kind::Keys { 18 } else { 22 };
            let kw = if stacked { col_w.saturating_sub(indent) } else { kw_hint.min(cap).min(col_w * 2 / 5) };
            for (keys, desc) in sec.rows {
                let (mut spans, used) = if sec.kind == Kind::Keys {
                    caps(keys, p, kw)
                } else {
                    let t = clip(keys, kw);
                    let w = width_of(&t);
                    (vec![Span::styled(t, Style::default().fg(p.bright).add_modifier(Modifier::BOLD))], w)
                };
                spans.insert(0, Span::raw(" ".repeat(indent)));
                if stacked {
                    out.push(Line::from(spans));
                    for l in wrap(desc, col_w.saturating_sub(indent + 2)) {
                        out.push(Line::from(Span::styled(format!("{}{l}", " ".repeat(indent + 2)), Style::default().fg(p.fg))));
                    }
                } else {
                    spans.push(Span::raw(" ".repeat(kw.saturating_sub(used) + 2)));
                    let dw = col_w.saturating_sub(indent + kw + 2);
                    let wrapped = wrap(desc, dw);
                    spans.push(Span::styled(wrapped[0].clone(), Style::default().fg(p.fg)));
                    out.push(Line::from(spans));
                    for l in &wrapped[1..] {
                        out.push(Line::from(Span::styled(
                            format!("{}{l}", " ".repeat(indent + kw + 2)),
                            Style::default().fg(p.fg),
                        )));
                    }
                }
            }
        }
    }
    out
}

fn pad_to(mut line: Line<'static>, w: usize) -> Line<'static> {
    let have = line.width();
    if have < w {
        line.spans.push(Span::raw(" ".repeat(w - have)));
    }
    line
}

/// Every line of `page` laid out for `width` columns.
fn page_lines(page: usize, width: u16, p: &Palette) -> Vec<Line<'static>> {
    let secs = pages(page);
    let mut out: Vec<Line<'static>> = Vec::new();
    if page == PAGE_COUNT - 1 {
        out.push(Line::from(Span::styled(
            format!("What changed in {}", env!("CARGO_PKG_VERSION")),
            Style::default().fg(p.bright).add_modifier(Modifier::BOLD),
        )));
        out.push(Line::from(""));
    }
    let hint = secs.iter().map(|s| key_width(s, p)).max().unwrap_or(0);
    if width >= TWO_COL_MIN {
        let col_w = ((width - COL_GAP) / 2) as usize;
        let blocks: Vec<Vec<Line<'static>>> = secs.iter().map(|s| section_lines(s, col_w, hint, p)).collect();
        let join = |bs: &[Vec<Line<'static>>]| -> Vec<Line<'static>> {
            let mut v = Vec::new();
            for (i, b) in bs.iter().enumerate() {
                if i > 0 {
                    v.push(Line::from(""));
                }
                v.extend(b.iter().cloned());
            }
            v
        };
        let split = (1..blocks.len())
            .min_by_key(|&k| join(&blocks[..k]).len().max(join(&blocks[k..]).len()))
            .unwrap_or(blocks.len());
        let (left, right) = (join(&blocks[..split]), join(&blocks[split..]));
        for i in 0..left.len().max(right.len()) {
            let mut l = pad_to(left.get(i).cloned().unwrap_or_default(), col_w + COL_GAP as usize);
            if let Some(r) = right.get(i) {
                l.spans.extend(r.spans.iter().cloned());
            }
            out.push(l);
        }
    } else {
        for (i, s) in secs.iter().enumerate() {
            if i > 0 {
                out.push(Line::from(""));
            }
            out.extend(section_lines(s, width as usize, hint, p));
        }
    }
    out
}

/// Popup rect: about 80 percent of the screen (96 on small ones), capped.
pub fn help_rect(area: Rect) -> Rect {
    let pct_w = if area.width < 100 { 96 } else { 80 };
    let pct_h = if area.height < 24 { 92 } else { 85 };
    let w = (area.width as u32 * pct_w / 100).min(MAX_POPUP_W as u32) as u16;
    let h = (area.height as u32 * pct_h / 100) as u16;
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

struct Frames {
    header: Rect,
    rule: Option<Rect>,
    body: Rect,
    footer: Option<Rect>,
    /// Column right of the body that carries the scrollbar.
    track: Rect,
}

fn frames(popup: Rect) -> Frames {
    let inner = Block::default().borders(Borders::ALL).inner(popup);
    let pad = if inner.width >= 8 { 1 } else { 0 };
    let x = inner.x + pad;
    let w = inner.width.saturating_sub(pad * 2);
    let h = inner.height;
    let row = |dy: u16| Rect::new(x, inner.y + dy, w, 1);
    let (rule, body_y, footer) = if h >= 7 {
        (Some(row(1)), 3, Some(row(h - 1)))
    } else if h >= 4 {
        (None, 1, Some(row(h - 1)))
    } else {
        (None, 1, None)
    };
    let end = if footer.is_some() { h - 1 } else { h };
    let body_h = end.saturating_sub(body_y);
    let body = Rect::new(x, inner.y + body_y.min(h), w, body_h);
    let track = Rect::new(inner.x, body.y, inner.width, body_h);
    let header = Rect::new(x, inner.y, w, if h > 0 { 1 } else { 0 });
    Frames { header, rule, body, footer, track }
}

/// The scrolling text area for a screen of `area`.
pub fn viewport(area: Rect) -> Rect {
    frames(help_rect(area)).body
}

/// Largest valid scroll offset of `page` on a screen of `area`.
pub fn max_scroll(page: usize, area: Rect) -> usize {
    let body = viewport(area);
    page_lines(page.min(PAGE_COUNT - 1), body.width, &Palette::plain()).len().saturating_sub(body.height as usize)
}

/// Draw the overlay and record the tab hit regions.
pub fn render(frame: &mut Frame, area: Rect, app: &App, page: usize, scroll: usize, hits: &mut HitMap) {
    let theme = &app.theme;
    let popup = help_rect(area);
    if popup.width == 0 || popup.height == 0 {
        return;
    }
    let page = page.min(PAGE_COUNT - 1);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(" Help ")
        .title_style(Style::default().fg(theme.accent).add_modifier(Modifier::BOLD))
        .title_alignment(Alignment::Center)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.border_muted))
        .style(Style::default().bg(theme.bg_darker).fg(theme.fg));
    frame.render_widget(block, popup);
    let f = frames(popup);

    render_header(frame, &f, app, page, hits);
    if let Some(rule) = f.rule {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("\u{2500}".repeat(rule.width as usize), Style::default().fg(theme.border_muted)))),
            rule,
        );
    }

    let lines = page_lines(page, f.body.width, &Palette::of(theme));
    let max = lines.len().saturating_sub(f.body.height as usize);
    let scroll = scroll.min(max);
    if f.body.height > 0 && f.body.width > 0 {
        let shown: Vec<Line<'static>> = lines.iter().skip(scroll).take(f.body.height as usize).cloned().collect();
        frame.render_widget(Paragraph::new(shown), f.body);
        crate::ui::chrome::scrollbar(frame, f.track, lines.len(), scroll, f.body.height as usize, theme);
    }
    if let Some(footer) = f.footer {
        render_footer(frame, footer, theme, page);
    }
}

fn render_header(frame: &mut Frame, f: &Frames, app: &App, page: usize, hits: &mut HitMap) {
    let theme = &app.theme;
    let area = f.header;
    if area.width == 0 || area.height == 0 {
        return;
    }
    let name = format!("fim {}", env!("CARGO_PKG_VERSION"));
    let full: Vec<String> = PAGE_TITLES.iter().enumerate().map(|(i, t)| format!(" {} {} ", i + 1, t)).collect();
    let short: Vec<String> = (1..=PAGE_COUNT).map(|i| format!(" {i} ")).collect();
    let total = |v: &[String]| v.iter().map(|s| width_of(s)).sum::<usize>() + v.len() - 1;
    let w = area.width as usize;
    let (labels, show_name) = if width_of(&name) + 2 + total(&full) <= w {
        (full, true)
    } else if total(&full) <= w {
        (full, false)
    } else {
        (short, false)
    };
    let tabs_w = total(&labels);
    let start = area.x + area.width.saturating_sub(tabs_w as u16);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut x = area.x;
    if show_name {
        spans.push(Span::styled(name.clone(), Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)));
        x += width_of(&name) as u16;
    }
    if start > x {
        spans.push(Span::raw(" ".repeat((start - x) as usize)));
        x = start;
    }
    for (i, label) in labels.iter().enumerate() {
        let lw = width_of(label) as u16;
        if x + lw > area.right() {
            break;
        }
        let style = if i == page {
            Style::default().fg(theme.bg_darker).bg(theme.accent).add_modifier(Modifier::BOLD)
        } else if app.hover == Some(Target::HelpTab(i)) {
            Style::default().fg(theme.fg_bright).bg(theme.hover_bg)
        } else {
            Style::default().fg(theme.muted).bg(theme.bg_lighter)
        };
        spans.push(Span::styled(label.clone(), style));
        hits.push(Rect::new(x, area.y, lw, 1), Target::HelpTab(i));
        x += lw;
        if i + 1 < labels.len() && x < area.right() {
            spans.push(Span::raw(" "));
            x += 1;
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_footer(frame: &mut Frame, area: Rect, theme: &Theme, page: usize) {
    let right = format!("page {}/{}", page + 1, PAGE_COUNT);
    let room = (area.width as usize).saturating_sub(width_of(&right) + 2);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for (key, label) in [("h/l", "pages"), ("j/k", "scroll"), ("Esc/q/?", "close")] {
        let w = width_of(key) + 2 + 1 + width_of(label) + 2;
        if used + w > room {
            break;
        }
        spans.push(Span::styled(format!(" {key} "), Style::default().fg(theme.fg_bright).bg(theme.bg_lighter)));
        spans.push(Span::styled(format!(" {label}  "), Style::default().fg(theme.muted)));
        used += w;
    }
    let pad = (area.width as usize).saturating_sub(used + width_of(&right));
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(right, Style::default().fg(theme.accent)));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Every key token documented on the Keys page.
#[cfg(test)]
fn documented_keys() -> Vec<String> {
    KEYS.iter().flat_map(|s| s.rows.iter()).flat_map(|(k, _)| tokens(k)).map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_normal_key_is_documented() {
        let docs = documented_keys();
        for k in [
            "X", "Z", "E", "I", "+", "-", "F5", "Ctrl+0", "b", "T", "P", "C", "L", "u", "O", ".", "s", "S", "v", "z", "R", "?", "1-9", "=",
            "j", "k", "l", "h", "Enter", "Backspace", "~", "g", "/", "e", "o", "Tab", "Space", "m", "\\", "w", "a", "Esc", "c", "x", "p", "d", "D", "r",
            "n", "t", "q", "Ctrl+C", "Down", "Up",
        ] {
            assert!(docs.iter().any(|d| d == k), "key {k} missing from help page 1");
        }
    }

    /// Scans handle_normal_key in app.rs so a new binding without help fails.
    #[test]
    fn every_key_in_handle_normal_key_is_documented() {
        let src = include_str!("../app.rs");
        let start = src.find("fn handle_normal_key").expect("handler exists");
        let end = start + src[start..].find("fn move_cursor").expect("next fn");
        let body = &src[start..end];
        let docs = documented_keys();
        let mut found = 0;
        for (i, _) in body.match_indices("KeyCode::") {
            let rest = &body[i + "KeyCode::".len()..];
            let token = if let Some(r) = rest.strip_prefix("Char('") {
                let c = r.chars().next().unwrap();
                match c {
                    ' ' => "Space".to_string(),
                    '0' => "Ctrl+0".to_string(),
                    c => c.to_string(),
                }
            } else if rest.starts_with("Char(") {
                continue; // guarded arm such as Char(c) if is_ascii_digit
            } else if let Some(r) = rest.strip_prefix("F(") {
                format!("F{}", &r[..r.find(')').unwrap()])
            } else {
                rest.chars().take_while(|c| c.is_alphanumeric()).collect()
            };
            if token.is_empty() {
                continue;
            }
            found += 1;
            assert!(docs.contains(&token), "key {token} bound in handle_normal_key but missing from help");
        }
        assert!(found > 40, "scan found only {found} keys");
    }

    #[test]
    fn digits_are_documented_as_a_range() {
        assert!(documented_keys().iter().any(|d| d == "1-9"));
    }

    #[test]
    fn help_text_has_no_em_dash_and_pages_are_not_empty() {
        for p in 0..PAGE_COUNT {
            assert!(!pages(p).is_empty());
            for s in pages(p) {
                assert!(!s.rows.is_empty(), "{}", s.title);
                assert!(!s.title.contains('\u{2014}'));
                for (k, d) in s.rows {
                    assert!(!k.contains('\u{2014}') && !d.contains('\u{2014}'));
                }
            }
        }
    }

    #[test]
    fn whats_new_names_the_version() {
        let lines = page_lines(3, 80, &Palette::plain());
        let text: String = lines.iter().flat_map(|l| l.spans.iter().map(|s| s.content.to_string())).collect();
        assert!(text.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn wide_pages_use_two_balanced_columns() {
        let one = page_lines(0, 80, &Palette::plain()).len();
        let two = page_lines(0, 120, &Palette::plain()).len();
        assert!(two < one * 3 / 4, "two columns ({two}) must be much shorter than one ({one})");
    }

    #[test]
    fn wrap_never_exceeds_width_or_loops() {
        for w in [1usize, 2, 5, 20] {
            for l in wrap("a verylongwordthatmustbesplit and more words here", w) {
                assert!(width_of(&l) <= w, "{l:?} wider than {w}");
            }
        }
    }

    #[test]
    fn tiny_popup_rects_do_not_underflow() {
        for (w, h) in [(0u16, 0u16), (1, 1), (3, 2), (20, 6), (40, 14)] {
            let r = help_rect(Rect::new(0, 0, w, h));
            assert!(r.right() <= w && r.bottom() <= h);
            let _ = viewport(Rect::new(0, 0, w, h));
        }
    }
}
