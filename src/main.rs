pub mod app;
pub mod config;
pub mod core;
pub mod fs;
pub mod mouse;
pub mod preview;
pub mod sanitize;
pub mod startup;
pub mod theme;
pub mod ui;

use std::io::{self, Stdout, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::cursor::MoveTo;
use crossterm::event::{self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, MouseEventKind};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, queue, ExecutableCommand};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use app::{Action, App};

/// Kitty graphics protocol: delete all image placements. Safe to send
/// unconditionally - terminals that don't implement the protocol treat an
/// unrecognized APC sequence as a no-op.
const KITTY_CLEAR_ALL: &[u8] = b"\x1b_Ga=d\x1b\\";

/// Longest the loop keeps handling queued events before it draws.
const DRAIN_BUDGET: Duration = Duration::from_millis(8);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return;
    }

    let launch_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let plan = match startup::parse_args(&args, &launch_dir) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[fim] {e}; see 'fim --help'");
            std::process::exit(2);
        }
    };

    install_panic_hook();

    let cfg = config::load_or_default();
    let xdg = fs::xdg::resolve();

    let mut app = App::new(cfg, xdg);
    app.apply_start(plan);

    let mut terminal = match setup_terminal() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[fim] failed to initialize terminal: {e}");
            std::process::exit(1);
        }
    };

    let result = run(&mut terminal, &mut app);

    let _ = restore_terminal(&mut terminal);

    if let Some(file) = app.choose_dir.clone() {
        let code = match app.chosen_dir.as_ref() {
            Some(dir) => match write_chosen_dir(&file, dir) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("[fim] cannot write the chosen folder: {e}");
                    1
                }
            },
            None => 1,
        };
        std::process::exit(code);
    }

    if let Err(e) = result {
        eprintln!("[fim] error: {e}");
        std::process::exit(1);
    }
}

/// Write the chosen folder to `file` (0600, symlinks refused, truncated).
fn write_chosen_dir(file: &std::path::Path, dir: &std::path::Path) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(file)?;
    f.write_all(dir.as_os_str().as_bytes())
}

fn run(terminal: &mut Terminal<CrosstermBackend<Stdout>>, app: &mut App) -> io::Result<()> {
    // The last (path, screen area) a terminal-graphics image was blitted
    // for, tracked outside App since it's terminal-IO state, not app state.
    // ratatui redraws the bordered "Preview" box every frame but never
    // touches its interior for a RawGraphics (see ui/preview.rs), so the
    // blitted image persists on screen without needing to be re-sent every
    // frame - only when the focused entry or the pane's on-screen position
    // actually changes.
    let mut graphics_shown: Option<(PathBuf, Rect)> = None;
    // When the last bracketed paste was handled; key events right after it
    // are dropped (see `key_blocked_after_paste`).
    let mut last_paste: Option<Instant> = None;

    loop {
        let mut dirty = app.poll_preview();
        dirty |= app.poll_background();
        dirty |= app.expire_status();
        dirty |= app.tick_drag();
        app.maybe_poll_job_status();
        app.maybe_poll_mounts();
        if dirty {
            app.mark_dirty();
        }

        if app.needs_redraw {
            app.needs_redraw = false;
            draw_frame(terminal, app, &mut graphics_shown)?;
        }

        if !event::poll(app.next_deadline(Instant::now()))? {
            continue;
        }

        // Handle the first event, then drain whatever else is already
        // queued. Only the newest pointer move/drag is kept so a burst of
        // motion costs one redraw.
        let turn_start = Instant::now();
        let mut pending = Some(event::read()?);
        let mut last_motion: Option<Event> = None;
        while let Some(ev) = pending.take() {
            let is_motion = matches!(&ev, Event::Mouse(m) if matches!(m.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)));
            if matches!(ev, Event::Paste(_)) {
                last_paste = Some(Instant::now());
            } else if matches!(ev, Event::Key(_)) && key_blocked_after_paste(last_paste, Instant::now()) {
                // A paste that embeds ESC[201~ ends early and the rest of
                // the text arrives as key events; they are never run.
                if turn_start.elapsed() < DRAIN_BUDGET && event::poll(Duration::ZERO)? {
                    pending = Some(event::read()?);
                }
                continue;
            }
            if is_motion {
                last_motion = Some(ev);
            } else {
                if let Some(m) = last_motion.take() {
                    if handle_event(terminal, app, m, &mut graphics_shown)? {
                        return finish(graphics_shown);
                    }
                }
                if handle_event(terminal, app, ev, &mut graphics_shown)? {
                    return finish(graphics_shown);
                }
            }
            // Bound the work per turn: a flood (an unbracketed paste, a
            // stuck key) must not starve drawing. Leftover events stay
            // queued for the next turn, which draws first.
            if turn_start.elapsed() < DRAIN_BUDGET && event::poll(Duration::ZERO)? {
                pending = Some(event::read()?);
            }
        }
        if let Some(m) = last_motion {
            if handle_event(terminal, app, m, &mut graphics_shown)? {
                return finish(graphics_shown);
            }
        }

        if app.should_quit {
            break;
        }
    }
    finish(graphics_shown)
}

/// Key events are ignored for this long after a bracketed paste.
const PASTE_KEY_QUIET: Duration = Duration::from_millis(50);

/// True when a key event at `now` falls inside the quiet window after the
/// last paste. crossterm ends a paste at the first ESC[201~ it sees, so text
/// after an embedded terminator would otherwise be parsed as typed keys.
fn key_blocked_after_paste(last_paste: Option<Instant>, now: Instant) -> bool {
    last_paste.is_some_and(|t| now.saturating_duration_since(t) < PASTE_KEY_QUIET)
}

/// One frame: an image that is going away is cleared BEFORE ratatui draws,
/// so a popup drawn over the old image area lands on blanked cells and is
/// not erased afterwards. New images are blitted after the draw.
fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    graphics_shown: &mut Option<(PathBuf, Rect)>,
) -> io::Result<()> {
    let wanted = desired_graphics(app).map(|(p, _)| (p, app.preview_area));
    if pre_clear_needed(wanted, graphics_shown.as_ref().map(|(p, a)| (p.as_path(), *a))) {
        if let Some((_, old_area)) = graphics_shown.take() {
            clear_graphics_area(terminal.backend_mut(), old_area)?;
        }
    }
    terminal.draw(|frame| ui::draw(frame, app))?;
    // The layout (Tab, the toolbar Layout button, a resize) may have moved
    // the preview pane out from under the image on screen. ui::draw has just
    // painted fresh cells over the old image's footprint, so a targeted clear
    // would erase them: repaint everything instead.
    if full_repaint_needed(graphics_shown.as_ref().map(|(_, a)| *a), app.preview_area) {
        *graphics_shown = None;
        terminal.backend_mut().write_all(KITTY_CLEAR_ALL)?;
        terminal.clear()?;
        terminal.draw(|frame| ui::draw(frame, app))?;
    }
    sync_preview_graphics(terminal, app, graphics_shown)
}

/// True when an image is on screen in `shown` but the preview pane is now at
/// a different `new_area`.
fn full_repaint_needed(shown: Option<Rect>, new_area: Rect) -> bool {
    shown.is_some_and(|a| a != new_area)
}

/// True when the image currently on screen must be cleared before this
/// frame is drawn (it is going away, or changing path or position).
fn pre_clear_needed(wanted: Option<(&std::path::Path, Rect)>, shown: Option<(&std::path::Path, Rect)>) -> bool {
    match (shown, wanted) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(s), Some(w)) => s != w,
    }
}

/// The image that should be on screen right now, if any. Hidden in the
/// Disks layout and while an overlay covers the preview pane.
fn desired_graphics(app: &App) -> Option<(&std::path::Path, &[u8])> {
    if app.config.ui.layout_mode == crate::config::LayoutMode::Disks || app.overlay_over_preview() {
        None
    } else {
        app.preview_graphics()
    }
}

fn finish(graphics_shown: Option<(PathBuf, Rect)>) -> io::Result<()> {
    if graphics_shown.is_some() {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(KITTY_CLEAR_ALL);
        let _ = stdout.flush();
    }
    Ok(())
}

/// Apply one terminal event to the app. Returns true when the program
/// should quit. Key and paste events mark the screen dirty; mouse events
/// leave that to `App::on_mouse`, which knows whether anything changed.
fn handle_event(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    ev: Event,
    graphics_shown: &mut Option<(PathBuf, Rect)>,
) -> io::Result<bool> {
    if !matches!(ev, Event::Mouse(_)) {
        app.mark_dirty();
    }
    let action = match ev {
        Event::Key(key) => app.on_key(key),
        Event::Mouse(m) => app.on_mouse(m),
        Event::Paste(text) => {
            app.on_paste(text);
            Action::None
        }
        // A changed preview_area is itself enough to trigger a reblit via
        // sync_preview_graphics's own comparison.
        _ => Action::None,
    };
    match action {
        Action::None => {}
        Action::Quit => return Ok(true),
        Action::RunForeground(bin, args) => {
            run_foreground(terminal, &bin, &args)?;
            *graphics_shown = None; // the foreground program owned the screen
            app.mark_dirty();
        }
    }
    Ok(app.should_quit)
}

/// Blit or clear the real terminal-graphics image for the focused entry,
/// bypassing ratatui's cell buffer entirely (see ui/preview.rs and
/// App::preview_graphics for why this is safe to do outside its normal
/// diffing). Only writes anything when the image or its on-screen position
/// actually changed since the last call.
///
/// Every transition away from a previously-shown image - to a different
/// image, or to non-graphics content - clears that old image first. Sixel
/// graphics aren't a separate compositing layer: they paint pixels directly
/// into the cells they cover, so a new image (which may be a different size)
/// only overwrites the cells it actually draws into, leaving any of the old
/// image's cells outside that footprint behind unless explicitly cleared.
fn sync_preview_graphics(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &App,
    graphics_shown: &mut Option<(PathBuf, Rect)>,
) -> io::Result<()> {
    // The preview pane's spot shows the disks panel instead while
    // LayoutMode::Disks is active; a graphic cached from before switching
    // into it must never get blitted on top, so this is treated the same
    // as "no graphics to show" (clearing anything already drawn there).
    // An overlay over the preview pane would be overdrawn by the image, so
    // the image is cleared while it is open and re-blitted when it closes.
    match desired_graphics(app) {
        Some((path, bytes)) => {
            let area = app.preview_area;
            let already_shown = graphics_shown
                .as_ref()
                .is_some_and(|(p, a)| p == path && *a == area);
            if already_shown {
                return Ok(());
            }
            let backend = terminal.backend_mut();
            if let Some((_, old_area)) = graphics_shown.take() {
                clear_graphics_area(backend, old_area)?;
            }
            // Inside the "Preview" block's border.
            queue!(backend, MoveTo(area.x + 1, area.y + 1))?;
            backend.write_all(bytes)?;
            backend.flush()?;
            *graphics_shown = Some((path.to_path_buf(), area));
        }
        None => {
            if let Some((_, old_area)) = graphics_shown.take() {
                let backend = terminal.backend_mut();
                clear_graphics_area(backend, old_area)?;
            }
        }
    }
    Ok(())
}

/// Clear a previously-blitted graphics image occupying `area`: delete any
/// Kitty-protocol placements (a harmless no-op on a Sixel-only terminal),
/// then blank every cell inside the border so leftover Sixel pixel data
/// can't remain visible around the edges of whatever gets drawn next.
fn clear_graphics_area(backend: &mut CrosstermBackend<Stdout>, area: Rect) -> io::Result<()> {
    backend.write_all(KITTY_CLEAR_ALL)?;

    let inner_width = area.width.saturating_sub(2);
    let inner_height = area.height.saturating_sub(2);
    if inner_width > 0 && inner_height > 0 {
        let blank = " ".repeat(inner_width as usize);
        for row in 0..inner_height {
            queue!(backend, MoveTo(area.x + 1, area.y + 1 + row))?;
            backend.write_all(blank.as_bytes())?;
        }
    }
    backend.flush()
}

/// Suspend the TUI, run `bin args` in the foreground (e.g. `$EDITOR`), wait
/// for it to exit, then restore the TUI and force a full repaint.
fn run_foreground(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    bin: &std::path::Path,
    args: &[String],
) -> io::Result<()> {
    restore_terminal(terminal)?;

    let status = std::process::Command::new(bin).args(args).status();
    if let Err(e) = status {
        eprintln!("[fim] failed to run {}: {e}", bin.display());
    }

    *terminal = setup_terminal()?;
    terminal.clear()?;
    Ok(())
}

fn setup_terminal() -> io::Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    stdout.execute(EnterAlternateScreen)?;
    stdout.execute(EnableMouseCapture)?;
    stdout.execute(EnableBracketedPaste)?;
    let backend = CrosstermBackend::new(stdout);
    Terminal::new(backend)
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> io::Result<()> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen, DisableMouseCapture, DisableBracketedPaste)?;
    terminal.show_cursor()
}

/// Ensure the terminal is restored even if we panic, so a bug never leaves
/// the user's shell in raw/alternate-screen mode.
fn print_help() {
    println!(
        "{} {} - keyboard-driven TUI file manager for Arch/Omarchy",
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION")
    );
    println!();
    println!("Usage: fim [OPTIONS] [PATH|URI]...");
    println!();
    println!("Arguments:");
    println!("  PATH|URI        A folder to open, or a file whose parent folder opens with the");
    println!("                  file focused. Plain paths and local file:// URIs (percent-decoded)");
    println!("                  work. The first usable one wins (up to {} are considered); an", startup::MAX_ARGS);
    println!("                  unusable one is reported in the status bar and fim starts in the");
    println!("                  current directory.");
    println!();
    println!("Options:");
    println!("  -V, --version   Print version and exit");
    println!("  -h, --help      Print this help and exit");
    println!("  --choose-dir FILE  Pick mode: press C to write the current folder's path to FILE");
    println!("                  and exit 0; quitting any other way exits 1 and leaves FILE alone");
    println!("  --              Treat the remaining arguments as paths");
    println!();
    println!("Run with no arguments to browse the current directory. Press ? inside fim for the full keybinding reference.");
}

fn install_panic_hook() {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture, DisableBracketedPaste);
        original(panic_info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn moved_preview_under_a_shown_image_forces_a_full_repaint() {
        let a = Rect::new(40, 3, 50, 20);
        assert!(full_repaint_needed(Some(a), Rect::new(0, 3, 50, 20)));
        assert!(full_repaint_needed(Some(a), Rect::new(40, 3, 30, 20)));
        assert!(!full_repaint_needed(Some(a), a));
        assert!(!full_repaint_needed(None, a));
    }

    #[test]
    fn keys_are_dropped_for_50ms_after_a_paste() {
        let t0 = Instant::now();
        assert!(!key_blocked_after_paste(None, t0));
        assert!(key_blocked_after_paste(Some(t0), t0));
        assert!(key_blocked_after_paste(Some(t0), t0 + Duration::from_millis(49)));
        assert!(!key_blocked_after_paste(Some(t0), t0 + Duration::from_millis(50)));
    }

    #[test]
    fn image_going_away_is_cleared_before_draw() {
        let r = Rect::new(1, 1, 30, 10);
        let p = Path::new("/a.png");
        // An overlay opened: nothing wanted while an image is shown.
        assert!(pre_clear_needed(None, Some((p, r))));
        // Different image or moved pane.
        assert!(pre_clear_needed(Some((Path::new("/b.png"), r)), Some((p, r))));
        assert!(pre_clear_needed(Some((p, Rect::new(2, 1, 30, 10))), Some((p, r))));
        // Unchanged or nothing shown: no early clear.
        assert!(!pre_clear_needed(Some((p, r)), Some((p, r))));
        assert!(!pre_clear_needed(Some((p, r)), None));
        assert!(!pre_clear_needed(None, None));
    }
}
