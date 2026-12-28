// ui/statusbar.rs - Bottom bar: active prompt, transient status/error
// message, or the default keybind hint line.

use ratatui::layout::Rect;
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::{App, Mode};
use crate::ui::hit::HitMap;
use crate::ui::prompt;

const HINTS: &str = "[c]opy [x]cut [p]aste [d]trash [T]rash bin [Z]ip e[X]tract [D]elete [r]ename [n]ewdir [t]ouch [/]search [g]oto [?]help [q]uit";

fn mode_label(app: &App) -> &'static str {
    match &app.mode {
        Mode::Normal if app.sidebar_focused => "SIDEBAR",
        Mode::Normal => "NORMAL",
        Mode::Search => "SEARCH",
        Mode::GotoPath(_) => "GOTO",
        Mode::Prompt(..) => "INPUT",
        Mode::ConfirmDelete(_) | Mode::ConfirmInstallEditor | Mode::ConfirmTrashPurge { .. } => "CONFIRM",
        Mode::Help { .. } => "HELP",
        Mode::OpenWithPicker { .. } => "OPEN WITH",
        Mode::Trash { .. } => "TRASH",
        Mode::ContextMenu { .. } => "MENU",
        Mode::DropChoice { .. } => "DROP",
        Mode::ConfirmZfsExport { .. } => "CONFIRM",
        Mode::ZfsImportPicker { .. } => "ZFS IMPORT",
        Mode::ConfirmZfsImport { .. } => "CONFIRM",
    }
}

/// Segmented status bar: mode, selection count and job pills, then the
/// prompt, transient message or keybind hints. Free space is omitted: it
/// needs statvfs, which must not run on the UI thread.
pub fn render(frame: &mut Frame, area: Rect, app: &App, _hits: &mut HitMap) {
    let theme = &app.theme;
    let base = Style::default().bg(theme.bg_darker).fg(theme.fg);
    let pill = |text: String, fg| Span::styled(format!(" {text} "), Style::default().bg(theme.pill_bg).fg(fg));
    let gap = || Span::styled(" ", base);

    let mut spans: Vec<Span> = vec![pill(mode_label(app).to_string(), theme.accent).bold(), gap()];
    if !app.selected.is_empty() {
        spans.push(pill(format!("{} selected", app.selected.len()), theme.yellow));
        spans.push(gap());
    }
    if let Some(summary) = &app.job_summary {
        spans.push(pill(summary.clone(), theme.cyan));
        spans.push(gap());
    }

    if let Some(l) = prompt::line(app, theme) {
        spans.extend(l.spans);
    } else if let Some(status) = &app.status {
        let color = if status.is_error { theme.red } else { theme.green };
        spans.push(Span::styled(crate::sanitize::sanitize_display(&status.text), Style::default().fg(color)));
    } else {
        spans.push(Span::styled(HINTS, Style::default().fg(theme.muted)));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
}
