// app.rs - Top-level application state machine.
//
// Owns all runtime state (current directory, selection, clipboard, preview
// cache, active input mode) and translates key events into calls against the
// core/fs/preview/theme layers. Never touches the terminal directly - that
// stays in main.rs, which also handles the one action (`RunForeground`) that
// needs to suspend the TUI.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::config::{Config, SortKey};
use crate::core::bookmarks::{self, Bookmark, Bookmarks};
use crate::core::{ClipMode, Clipboard, Entry, Job, Listing, Recents, TransferClient, TransferError};
use crate::fs::desktop_apps::{self, DesktopApp};
use crate::fs::ops::{self, OpResult};
use crate::fs::trash::{self, TrashError, TrashItem};
use crate::fs::xdg::XdgDirs;
use crate::preview::{PreviewContent, Previewer};
use crate::theme::Theme;
use crate::mouse::{self, ClickTracker, DragState, DropDest};
use crate::ui::hit::{Divider, HitMap, PopupBtn, ScrollTarget, Target, ToolbarBtn};

// ---------------------------------------------------------------------------
// Action - things app.rs cannot do itself because it does not own the
// terminal.
// ---------------------------------------------------------------------------

pub enum Action {
    None,
    Quit,
    /// Leave the alternate screen, run `program` with `args` in the
    /// foreground, wait for it to exit, then restore the TUI. Used for
    /// `$EDITOR`.
    RunForeground(PathBuf, Vec<String>),
}

// ---------------------------------------------------------------------------
// Mode - what the status bar / key handler currently does with input.
// ---------------------------------------------------------------------------

pub enum PromptKind {
    Rename,
    Mkdir,
    Touch,
    SymlinkTarget,
    SymlinkName,
    OpenWith,
    SendRemote,
    Compress,
}

impl PromptKind {
    pub fn label(&self) -> &'static str {
        match self {
            PromptKind::Rename => "rename",
            PromptKind::Mkdir => "new directory",
            PromptKind::Touch => "new file",
            PromptKind::SymlinkTarget => "symlink target",
            PromptKind::SymlinkName => "symlink name",
            PromptKind::OpenWith => "open with",
            PromptKind::SendRemote => "send to (user@host:/path)",
            PromptKind::Compress => "archive name",
        }
    }
}

/// A single-line text buffer with an editing cursor (char index), used by
/// the name/path prompts so Left/Right/Home/End/Delete work mid-text.
#[derive(Default, Clone)]
pub struct Input {
    pub text: String,
    /// Cursor position in chars (0..=char count).
    pub cursor: usize,
}

impl From<String> for Input {
    fn from(text: String) -> Self {
        let cursor = text.chars().count();
        Self { text, cursor }
    }
}

impl Input {
    fn byte_at(&self, char_idx: usize) -> usize {
        self.text.char_indices().nth(char_idx).map(|(i, _)| i).unwrap_or(self.text.len())
    }

    /// Apply an editing key. Returns true when the key was an editing key.
    pub fn handle(&mut self, key: &KeyEvent) -> bool {
        let len = self.text.chars().count();
        match key.code {
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte_at(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Delete if self.cursor < len => {
                let at = self.byte_at(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let at = self.byte_at(self.cursor);
                self.text.insert(at, c);
                self.cursor += 1;
            }
            _ => return false,
        }
        true
    }
}

/// Most paths whose filesystem checks run on the UI thread; a drop or paste
/// of more is validated on a worker (a path on a stalled mount can block).
const INLINE_CHECK_MAX: usize = 16;

/// Keep the pasted paths that exist and are regular files, directories or
/// symlinks, then run the normal payload checks. FIFOs, sockets and devices
/// are dropped so they can never be handed to the transfer daemon.
fn check_pasted(paths: Vec<PathBuf>, dest: &Path) -> (Vec<PathBuf>, Result<(), String>) {
    let kept: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| {
            std::fs::symlink_metadata(p).is_ok_and(|m| {
                let t = m.file_type();
                t.is_file() || t.is_dir() || t.is_symlink()
            })
        })
        .collect();
    if kept.is_empty() {
        return (kept, Err("pasted paths do not exist".to_string()));
    }
    let r = mouse::validate_payload(&kept, dest);
    (kept, r)
}

pub enum Mode {
    Normal,
    Search,
    GotoPath(Input),
    Prompt(PromptKind, Input),
    ConfirmDelete(String),
    /// `nvim` (fim's preferred default editor) is missing; ask before
    /// installing it via `sudo pacman -S neovim`.
    ConfirmInstallEditor,
    /// Paged help overlay: current page and scroll offset within it.
    Help { page: usize, scroll: usize },
    /// "Open with" app picker: applications discovered via `.desktop`
    /// `MimeType=` associations that claim to handle the focused file. `/`
    /// switches to the free-text `Prompt(OpenWith, _)` for a custom command.
    OpenWithPicker { apps: Vec<DesktopApp>, selected: usize },
    /// Trash browser (`T`): lists freedesktop trash items, newest first.
    /// `marked` holds indices into `items` toggled with Space.
    Trash { items: Vec<TrashItem>, selected: usize, marked: HashSet<usize> },
    /// y/N confirmation before permanently deleting `picks` (indices into
    /// `items`) from the trash. Anything but `y` returns to the browser.
    ConfirmTrashPurge { items: Vec<TrashItem>, selected: usize, picks: Vec<usize> },
    /// Right-click menu anchored at screen cell `at`.
    ContextMenu { items: Vec<MenuAction>, selected: usize, at: (u16, u16) },
    /// Copy/Move/Cancel choice after dropping `paths` onto folder `dest`.
    DropChoice { paths: Vec<PathBuf>, dest: PathBuf },
    /// Confirm `zpool export <pool>` (unmounts every dataset in the pool).
    ConfirmZfsExport { pool: String },
    /// Importable ZFS pools to choose from.
    ZfsImportPicker { pools: Vec<String>, selected: usize },
    /// Confirm `zpool import -R <altroot> -o mntopts=nosuid,nodev <pool>`.
    ConfirmZfsImport { pool: String, altroot: PathBuf },
}

/// Where Eject on a sidebar device goes.
#[derive(Debug, PartialEq, Eq)]
enum EjectRoute {
    /// ZFS device: export this pool.
    Zfs(String),
    /// Everything else: `gio mount -u`.
    Gio,
    /// The pool backs the running system; never exported.
    Refused(String),
}

fn eject_route(bm: &Bookmark, system_pools: &HashSet<String>) -> EjectRoute {
    match bm.zfs_dataset.as_deref().and_then(crate::core::zfs::pool_from_dataset) {
        Some(pool) if system_pools.contains(pool) => EjectRoute::Refused(pool.to_string()),
        Some(pool) => EjectRoute::Zfs(pool.to_string()),
        None => EjectRoute::Gio,
    }
}

fn system_pool_message(pool: &str) -> String {
    format!("pool {pool} backs the running system and cannot be exported")
}

/// One entry of the right-click context menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuAction {
    Open,
    OpenWith,
    Copy,
    Cut,
    Paste,
    Rename,
    Trash,
    Properties,
    NewFolder,
    /// Sidebar device: eject/unmount (ZFS: export the pool).
    Eject,
}

impl MenuAction {
    pub fn label(&self) -> &'static str {
        match self {
            MenuAction::Open => "Open",
            MenuAction::OpenWith => "Open with...",
            MenuAction::Copy => "Copy",
            MenuAction::Cut => "Cut",
            MenuAction::Paste => "Paste",
            MenuAction::Rename => "Rename",
            MenuAction::Trash => "Move to Trash",
            MenuAction::Properties => "Properties",
            MenuAction::NewFolder => "New Folder",
            MenuAction::Eject => "Eject",
        }
    }
}

/// Results of work done off the UI thread. Anything that can block (a
/// subprocess, `statvfs` on a stalled mount, archiving a large folder) runs
/// on a short-lived thread and reports back through this channel, so the
/// draw/input loop never waits on it.
enum BgMsg {
    /// One poll of the transfer daemon: the cursor path it was taken for and
    /// the full job list (None when the daemon is unreachable).
    Jobs { path: Option<PathBuf>, jobs: Option<Vec<Job>> },
    Mounts { devices: Vec<Bookmark>, disks: Vec<Bookmark> },
    Mtp(HashSet<String>),
    Enqueued { ok_msg: String, is_move: bool, result: Result<String, TransferError> },
    Compressed { n: usize, name: String, result: OpResult },
    /// Payload validation of a large drop finished.
    DropChecked { paths: Vec<PathBuf>, dest: PathBuf, result: Result<(), String> },
    ZfsExported { pool: String, result: Result<(), String> },
    ZfsListed(Result<Vec<String>, String>),
    ZfsImported { pool: String, result: Result<(), String> },
}

/// How long a finished-action message stays in the status bar.
const STATUS_TTL: Duration = Duration::from_secs(4);
/// Poll cadences, shared by the pollers and `next_deadline` so the idle
/// wake-up time can never drift from when a poll actually becomes due.
const MOUNTS_EVERY: Duration = Duration::from_secs(3);
const MTP_EVERY: Duration = Duration::from_secs(5);
const JOB_EVERY_IDLE: Duration = Duration::from_secs(2);
const JOB_EVERY_ACTIVE: Duration = Duration::from_millis(700);
/// Longest the loop sleeps with nothing due.
const IDLE_CEILING: Duration = Duration::from_secs(5);

pub struct StatusMsg {
    pub text: String,
    pub is_error: bool,
    /// When the message was set; finished messages expire `STATUS_TTL` later.
    pub at: Instant,
    /// An in-progress message ("compressing..."): stays until replaced by
    /// the action's result, then that result starts its own countdown.
    pub live: bool,
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

/// The inactive half of a split window. `w` swaps it with the live pane
/// fields, so every existing action works on whichever pane has focus.
pub struct PaneState {
    pub cwd: PathBuf,
    pub listing: Listing,
    pub cursor: usize,
    pub selected: HashSet<PathBuf>,
    pub filter: String,
    pub history: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    pub viewing_recents: bool,
}

pub struct App {
    /// Second pane of a split window (`\`); `None` when not split.
    pub split: Option<PaneState>,
    /// True when the live (focused) pane sits on the right side of the split.
    pub split_live_right: bool,
    pub config: Config,
    pub theme: Theme,
    pub xdg: XdgDirs,

    pub cwd: PathBuf,
    pub listing: Listing,
    pub cursor: usize,
    pub selected: HashSet<PathBuf>,
    /// Tree view only: the one directory (if any) whose immediate children
    /// are peeked inline, toggled with `z`. Reset whenever the listing
    /// reloads so it never points at a directory no longer on screen.
    pub tree_expanded: Option<PathBuf>,
    /// Item view size level (`config::ITEM_SIZE_MIN..=ITEM_SIZE_MAX`); starts
    /// from `ui.item_size` and changes for this session only.
    pub item_size: i8,

    pub show_hidden: bool,
    pub sort_key: SortKey,
    pub sort_reverse: bool,
    pub filter: String,
    filter_snapshot: String,

    pub clipboard: Clipboard,
    pub recents: Recents,
    pub bookmarks: Bookmarks,
    pub transfer: TransferClient,
    mtp_mount_attempts: HashSet<String>,
    /// Runs privileged `zpool` commands; replaced by a fake in tests.
    pub(crate) zfs_runner: Arc<dyn crate::core::zfs::ZfsRunner>,
    bg_tx: Sender<BgMsg>,
    bg_rx: Receiver<BgMsg>,
    job_busy: bool,
    /// Running transfer jobs seen on the last poll (id -> (mode, title)), so
    /// a job that disappears from the running set can be reported as finished.
    tracked_jobs: HashMap<String, (String, String)>,
    /// Live one-line summary of running jobs for the status bar, e.g.
    /// "compressing docs.tar.gz 43%". Shown when no other message is up.
    pub job_summary: Option<String>,
    mounts_busy: bool,
    mtp_busy: bool,
    /// Number of compress/enqueue tasks currently running.
    tasks_running: usize,

    /// Whether the sidebar (rather than the file list) currently has
    /// keyboard focus - `b` toggles this. `1`-`9` jump directly to a
    /// bookmark/device regardless of focus, but with more than nine
    /// sidebar entries (easy once several devices are plugged in) the rest
    /// are only reachable by focusing the sidebar and using `j`/`k`/`Enter`.
    pub sidebar_focused: bool,
    pub sidebar_cursor: usize,
    /// Mount path of the device a sidebar context menu was opened on, so a
    /// device-list refresh while the menu is open cannot retarget Eject.
    menu_device: Option<PathBuf>,

    previewer: Previewer,
    pub preview_content: PreviewContent,
    preview_path: Option<PathBuf>,
    pub preview_area: Rect,
    /// Space: the preview fills the whole body (no sidebar, list or stats).
    pub preview_zoom: bool,
    /// Whole-terminal rect of the last drawn frame (overlay placement).
    pub screen: Rect,
    pub focused_mime: Option<String>,

    pub focused_job: Option<Job>,
    job_poll_at: Instant,
    mounts_poll_at: Instant,
    mtp_poll_at: Instant,

    pub viewing_recents: bool,
    pub mode: Mode,
    pending_symlink_target: Option<String>,
    pending_delete: Vec<PathBuf>,
    pending_open_path: Option<PathBuf>,

    pub status: Option<StatusMsg>,
    pub should_quit: bool,
    /// Pick mode (`--choose-dir FILE`): where the chosen folder is written.
    pub choose_dir: Option<PathBuf>,
    /// The folder confirmed with `C` in pick mode.
    pub chosen_dir: Option<PathBuf>,

    /// Screen hit regions recorded by the last draw.
    pub hits: HitMap,
    /// Set when state changed and the next loop turn must redraw.
    pub needs_redraw: bool,
    /// Target under the mouse pointer, if any.
    pub hover: Option<Target>,
    pub mouse_pos: (u16, u16),
    /// True while a drag or animation needs frame-rate redraws.
    pub animating: bool,
    pub clicks: ClickTracker,
    pub drag: DragState,
    /// Custom bookmark pressed (origin, index into `bookmarks.custom`).
    bm_press: Option<((u16, u16), usize)>,
    /// Left press on blank list space: (origin, ctrl held). Becomes a band
    /// once the pointer moves past the drag threshold.
    band_press: Option<((u16, u16), bool)>,
    /// Selection before the band started (restored on cancel).
    band_restore: HashSet<PathBuf>,
    /// Selection the band adds to (the old one with Ctrl, empty otherwise).
    band_base: HashSet<PathBuf>,
    /// Percent of the divider being dragged when the drag began.
    resize_start: u8,
    last_drag_draw: Instant,
    drag_deferred: bool,
    /// Entry path of the pending first click; a double click must land on
    /// the same entry.
    click_path: Option<PathBuf>,

    /// Directories left via `navigate_to`, newest last (capped).
    pub history: Vec<PathBuf>,
    /// Directories left via `go_back`, newest last (capped).
    pub forward: Vec<PathBuf>,

    /// Manual sidebar scroll offset set by the wheel; None follows the
    /// current/cursor entry. Position and maximum come from the last draw.
    pub sidebar_scroll: Option<usize>,
    pub sidebar_scroll_pos: usize,
    pub sidebar_scroll_max: usize,
    /// False while the layout mode hides the sidebar (set by the last draw).
    pub sidebar_visible: bool,
}

/// Longest back/forward stack.
const HISTORY_CAP: usize = 100;
/// Rows the wheel moves per notch.
const WHEEL_STEP: isize = 3;

impl App {
    // -----------------------------------------------------------------------
    // Construction
    // -----------------------------------------------------------------------

    pub fn new(config: Config, mut xdg: XdgDirs) -> Self {
        let theme = crate::theme::load(&config.theme.source);

        // `[bookmarks] work_dir` in config.toml overrides the auto-detected
        // $HOME/Work; if it doesn't exist, Work is hidden from the sidebar
        // (never silently falls back to a hardcoded path).
        if let Some(ref wd) = config.bookmarks.work_dir {
            xdg.work = if wd.is_dir() { Some(wd.clone()) } else { None };
        }

        let custom: Vec<bookmarks::CustomBookmark> = config
            .bookmarks
            .custom
            .iter()
            .map(|c| bookmarks::CustomBookmark {
                name: c.name.clone(),
                path: c.path.clone(),
            })
            .collect();
        let mut bookmarks = bookmarks::build(&xdg, &custom);
        bookmarks.devices = crate::core::mounts::detect();
        bookmarks.disks = crate::core::diskspace::detect_all_as_bookmarks();

        let cwd = std::env::current_dir().unwrap_or_else(|_| xdg.home.clone());
        let show_hidden = config.ui.show_hidden;
        let sort_key = config.ui.sort_key;
        let sort_reverse = config.ui.sort_reverse;
        let item_size = crate::config::clamp_item_size(config.ui.item_size);
        let listing = crate::core::read_dir(&cwd, show_hidden, sort_key, sort_reverse);

        let mut recents = Recents::load(config.recents.max_entries);
        recents.push(cwd.clone());
        recents.save();

        let transfer = TransferClient::new(config.transfer.ftctl_path.as_deref());

        let (bg_tx, bg_rx) = mpsc::channel();
        let mut app = Self {
            config,
            theme,
            xdg,
            cwd,
            listing,
            cursor: 0,
            selected: HashSet::new(),
            tree_expanded: None,
            item_size,
            show_hidden,
            sort_key,
            sort_reverse,
            filter: String::new(),
            filter_snapshot: String::new(),
            clipboard: Clipboard::default(),
            recents,
            bookmarks,
            transfer,
            mtp_mount_attempts: HashSet::new(),
            zfs_runner: Arc::new(crate::core::zfs::PkexecRunner),
            bg_tx,
            bg_rx,
            job_busy: false,
            tracked_jobs: HashMap::new(),
            job_summary: None,
            mounts_busy: false,
            mtp_busy: false,
            tasks_running: 0,
            sidebar_focused: false,
            sidebar_cursor: 0,
            previewer: Previewer::new(),
            preview_content: PreviewContent::Loading,
            preview_path: None,
            preview_area: Rect::new(0, 0, 40, 20),
            preview_zoom: false,
            split: None,
            split_live_right: false,
            screen: Rect::new(0, 0, 80, 24),
            focused_mime: None,
            focused_job: None,
            job_poll_at: Instant::now() - Duration::from_secs(3),
            mounts_poll_at: Instant::now(),
            mtp_poll_at: Instant::now() - Duration::from_secs(5),
            viewing_recents: false,
            mode: Mode::Normal,
            pending_symlink_target: None,
            pending_delete: Vec::new(),
            pending_open_path: None,
            status: None,
            should_quit: false,
            choose_dir: None,
            chosen_dir: None,
            hits: HitMap::default(),
            needs_redraw: true,
            hover: None,
            mouse_pos: (0, 0),
            animating: false,
            clicks: ClickTracker::default(),
            drag: DragState::Idle,
            bm_press: None,
            band_press: None,
            band_restore: HashSet::new(),
            band_base: HashSet::new(),
            resize_start: 0,
            last_drag_draw: Instant::now(),
            drag_deferred: false,
            click_path: None,
            menu_device: None,
            history: Vec::new(),
            forward: Vec::new(),
            sidebar_scroll: None,
            sidebar_scroll_pos: 0,
            sidebar_scroll_max: 0,
            sidebar_visible: true,
        };
        app.request_preview();
        app
    }

    // -----------------------------------------------------------------------
    // Read-only helpers used by the UI layer
    // -----------------------------------------------------------------------

    pub fn visible_entries(&self) -> Vec<&Entry> {
        crate::core::listing::filter_entries(&self.listing.entries, &self.filter)
    }

    pub fn focused_entry(&self) -> Option<&Entry> {
        self.visible_entries().into_iter().nth(self.cursor)
    }

    /// The raw terminal-graphics payload to blit directly to the terminal
    /// for the currently focused entry, and the path it belongs to (so the
    /// caller can tell a genuinely new image apart from the same one still
    /// showing). `None` when the current preview isn't a graphics image.
    pub fn preview_graphics(&self) -> Option<(&std::path::Path, &[u8])> {
        if self.split.is_some() {
            return None;
        }
        match (&self.preview_content, &self.preview_path) {
            (PreviewContent::RawGraphics(bytes), Some(path)) => Some((path.as_path(), bytes.as_slice())),
            _ => None,
        }
    }

    pub fn flattened_bookmarks(&self) -> Vec<&Bookmark> {
        self.bookmarks
            .sections
            .iter()
            .chain(self.bookmarks.custom.iter())
            .chain(self.bookmarks.devices.iter())
            .chain(self.bookmarks.disks.iter())
            .collect()
    }

    // -----------------------------------------------------------------------
    // Background work: preview + transfer job polling
    // -----------------------------------------------------------------------

    /// Drain any pending preview results from the background worker. Cheap;
    /// safe to call every loop iteration.
    pub fn poll_preview(&mut self) -> bool {
        let mut changed = false;
        while let Ok((path, content, mime)) = self.previewer.receiver.try_recv() {
            if Some(&path) == self.preview_path.as_ref() {
                if mime.is_some() {
                    self.focused_mime = mime;
                }
                self.preview_content = content;
                changed = true;
            }
        }
        changed
    }

    /// Refresh the sidebar's device/disk lists and kick off MTP auto-mount,
    /// each on a background thread: `statvfs` can hang on a stalled network
    /// or phone mount and `gio mount -li` is a real subprocess, so neither
    /// may run on the UI thread. At most one of each is in flight.
    pub fn maybe_poll_mounts(&mut self) {
        if !self.mtp_busy && self.mtp_poll_at.elapsed() >= MTP_EVERY {
            self.mtp_poll_at = Instant::now();
            self.mtp_busy = true;
            let tx = self.bg_tx.clone();
            let mut attempts = std::mem::take(&mut self.mtp_mount_attempts);
            std::thread::spawn(move || {
                crate::core::mounts::mount_pending_mtp_devices(&mut attempts);
                let _ = tx.send(BgMsg::Mtp(attempts));
            });
        }

        if self.mounts_busy || self.mounts_poll_at.elapsed() < MOUNTS_EVERY {
            return;
        }
        self.mounts_poll_at = Instant::now();
        self.mounts_busy = true;
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let devices = crate::core::mounts::detect();
            let disks = crate::core::diskspace::detect_all_as_bookmarks();
            let _ = tx.send(BgMsg::Mounts { devices, disks });
        });
    }

    /// Poll the transfer daemon for a job touching the focused entry, at
    /// most once every 2 s when idle (700 ms while a job is active), on a background thread (`ftctl list` is a
    /// real subprocess and gets slow while a transfer is saturating the disk).
    pub fn maybe_poll_job_status(&mut self) {
        if self.job_busy || !self.transfer.is_available() {
            return;
        }
        // Poll faster while something is running so progress feels live.
        let every = self.job_every();
        if self.job_poll_at.elapsed() < every {
            return;
        }
        self.job_poll_at = Instant::now();
        let path = self.focused_entry().map(|e| e.path.clone());
        let client = self.transfer.clone();
        let tx = self.bg_tx.clone();
        self.job_busy = true;
        std::thread::spawn(move || {
            let jobs = client.list_jobs();
            let _ = tx.send(BgMsg::Jobs { path, jobs });
        });
    }

    /// Fold one daemon poll into the focused-entry job, the live status-bar
    /// summary, and "finished" notices for jobs that just stopped running.
    fn apply_jobs(&mut self, path: Option<PathBuf>, jobs: Option<Vec<Job>>) {
        let Some(jobs) = jobs else {
            self.focused_job = None;
            self.job_summary = None;
            self.tracked_jobs.clear();
            return;
        };

        // Drop a stale answer if the cursor has moved on.
        if self.focused_entry().map(|e| &e.path) == path.as_ref() {
            self.focused_job = path.as_ref().and_then(|p| {
                let p = p.to_string_lossy();
                jobs.iter().find(|j| j.dest == p || j.sources.iter().any(|s| s == p.as_ref())).cloned()
            });
        }

        let running: Vec<&Job> = jobs.iter().filter(|j| j.state == "running").collect();
        self.job_summary = running.first().map(|j| {
            let mut s = format!("{} {}", job_verb(&j.mode, false), job_title(j));
            if let Some(p) = j.pct {
                s.push_str(&format!(" {p}%"));
            }
            if running.len() > 1 {
                s.push_str(&format!(" (+{} more)", running.len() - 1));
            }
            s
        });

        // Anything tracked last time that is no longer running has finished.
        let still: HashSet<&str> = running.iter().map(|j| j.id.as_str()).collect();
        let finished: Vec<(String, (String, String))> = self
            .tracked_jobs
            .iter()
            .filter(|(id, _)| !still.contains(id.as_str()))
            .map(|(id, v)| (id.clone(), v.clone()))
            .collect();
        let mut reload = false;
        for (id, (mode, title)) in finished {
            self.tracked_jobs.remove(&id);
            match jobs.iter().find(|j| j.id == id).map(|j| j.state.as_str()) {
                Some("done") => {
                    self.set_status(format!("{} {title}", job_verb(&mode, true)));
                    reload = true;
                }
                Some("error") => {
                    let err = jobs.iter().find(|j| j.id == id).map(|j| j.error.clone()).unwrap_or_default();
                    self.set_error(format!("{} {title} failed{}", job_verb(&mode, false), if err.is_empty() { String::new() } else { format!(": {}", err.lines().next().unwrap_or("")) }));
                    reload = true;
                }
                Some("cancelled") => self.set_status(format!("cancelled {} {title}", job_verb(&mode, false))),
                // Paused or back in the queue: keep watching it.
                Some("paused") | Some("queued") => {
                    self.tracked_jobs.insert(id, (mode, title));
                }
                _ => {}
            }
        }
        if reload {
            self.reload_listing();
        }
        for j in running {
            self.tracked_jobs.entry(j.id.clone()).or_insert_with(|| (j.mode.clone(), job_title(j)));
        }
    }

    /// Apply results delivered by background threads. Called every frame;
    /// never blocks.
    pub fn poll_background(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.bg_rx.try_recv() {
            changed = true;
            match msg {
                BgMsg::Jobs { path, jobs } => {
                    self.job_busy = false;
                    self.apply_jobs(path, jobs);
                }
                BgMsg::Mounts { devices, disks } => {
                    self.mounts_busy = false;
                    self.bookmarks.devices = devices;
                    self.bookmarks.disks = disks;
                    // A device disappearing (unplugged) while the sidebar
                    // cursor was on or past it would otherwise leave the
                    // cursor beyond the now-shorter list.
                    let len = self.flattened_bookmarks().len();
                    if len == 0 {
                        self.sidebar_cursor = 0;
                    } else if self.sidebar_cursor >= len {
                        self.sidebar_cursor = len - 1;
                    }
                }
                BgMsg::Mtp(attempts) => {
                    self.mtp_busy = false;
                    self.mtp_mount_attempts = attempts;
                }
                BgMsg::Enqueued { ok_msg, is_move, result } => {
                    self.tasks_running = self.tasks_running.saturating_sub(1);
                    match result {
                        Ok(id) => {
                            self.set_status(format!("{ok_msg} (job {id})"));
                            if is_move {
                                self.clipboard.clear();
                            }
                        }
                        Err(e) => self.set_error(describe_transfer_error(&e)),
                    }
                }
                BgMsg::DropChecked { paths, dest, result } => {
                    self.tasks_running = self.tasks_running.saturating_sub(1);
                    match result {
                        Ok(()) if matches!(self.mode, Mode::Normal) && !self.drag.is_active() => {
                            self.mode = Mode::DropChoice { paths, dest };
                            self.status = None;
                        }
                        Ok(()) => self.set_status("drop cancelled".to_string()),
                        Err(e) => self.set_error(e),
                    }
                }
                BgMsg::ZfsExported { pool, result } => {
                    self.tasks_running = self.tasks_running.saturating_sub(1);
                    match result {
                        Ok(()) => {
                            self.set_status(format!("exported pool {pool}, safe to unplug"));
                            // Let the next poll drop the unmounted datasets.
                            self.mounts_poll_at = Instant::now() - MOUNTS_EVERY;
                        }
                        Err(e) => self.set_error(e),
                    }
                }
                BgMsg::ZfsListed(result) => {
                    self.tasks_running = self.tasks_running.saturating_sub(1);
                    match result {
                        Ok(pools) if pools.is_empty() => self.set_status("no importable ZFS pools".to_string()),
                        Ok(pools) if matches!(self.mode, Mode::Normal) && !self.drag.is_active() => {
                            self.mode = Mode::ZfsImportPicker { pools, selected: 0 };
                            self.status = None;
                        }
                        Ok(_) => self.set_status("pool list cancelled".to_string()),
                        Err(e) => self.set_error(e),
                    }
                }
                BgMsg::ZfsImported { pool, result } => {
                    self.tasks_running = self.tasks_running.saturating_sub(1);
                    match result {
                        Ok(()) => {
                            self.set_status(format!("imported pool {pool}"));
                            self.mounts_poll_at = Instant::now() - MOUNTS_EVERY;
                        }
                        Err(e) => self.set_error(e),
                    }
                }
                BgMsg::Compressed { n, name, result } => {
                    self.tasks_running = self.tasks_running.saturating_sub(1);
                    self.report_op(result, format!("compressed {n} item(s) into '{name}'"));
                    self.reload_listing();
                }
            }
        }
        changed
    }

    fn request_preview(&mut self) {
        let target = self.focused_entry().map(|e| (e.path.clone(), e.is_dir));
        match target {
            Some((path, is_dir)) => {
                self.focused_mime = if is_dir {
                    None
                } else {
                    // Name-only guess now; the preview worker replaces it
                    // with the real detection (which may open the file or
                    // run `file`) and never on this thread.
                    Some(crate::fs::mime::detect_cheap(&path))
                };
                self.preview_path = Some(path.clone());
                if self.config.preview.enabled {
                    self.preview_content = PreviewContent::Loading;
                    // preview_area is the *outer* rect handed to the "Preview"
                    // Block, border included; content (and, critically, any
                    // graphics image - see main.rs's sync_preview_graphics,
                    // which blits at preview_area.{x,y} + 1, i.e. just inside
                    // the border) is drawn into the 1-cell-smaller-on-each-
                    // side inner area. Requesting the outer dimensions here
                    // sized every image 2 columns/rows larger than the space
                    // it's actually drawn into, so it overflowed past the
                    // pane's own border.
                    let inner_width = self.preview_area.width.saturating_sub(2);
                    let inner_height = self.preview_area.height.saturating_sub(2);
                    self.previewer.request(
                        path,
                        is_dir,
                        inner_width,
                        inner_height,
                        self.config.preview.max_text_lines,
                        self.config.preview.video_thumbs,
                    );
                } else {
                    self.preview_content =
                        PreviewContent::Unavailable("preview disabled in config".to_string());
                }
            }
            None => {
                self.focused_mime = None;
                self.preview_path = None;
                self.preview_content = PreviewContent::Unavailable("no entry selected".to_string());
            }
        }
    }

    fn refresh_cursor_and_preview(&mut self) {
        self.clamp_cursor();
        self.request_preview();
    }

    fn clamp_cursor(&mut self) {
        let len = self.visible_entries().len();
        self.cursor = if len == 0 { 0 } else { self.cursor.min(len - 1) };
    }

    // -----------------------------------------------------------------------
    // Status helpers
    // -----------------------------------------------------------------------

    fn set_status(&mut self, text: String) {
        self.status = Some(StatusMsg { text, is_error: false, at: Instant::now(), live: false });
    }

    #[cfg(test)]
    pub fn set_status_for_test(&mut self, text: &str, is_error: bool) {
        self.status = Some(StatusMsg { text: text.to_owned(), is_error, at: Instant::now(), live: false });
    }

    fn set_error(&mut self, text: String) {
        self.status = Some(StatusMsg { text, is_error: true, at: Instant::now(), live: false });
    }

    /// Show an in-progress message that is replaced when the action reports back.
    fn set_live(&mut self, text: String) {
        self.status = Some(StatusMsg { text, is_error: false, at: Instant::now(), live: true });
    }

    /// Drop a finished status message once it has been visible for `STATUS_TTL`.
    /// Called every frame.
    pub fn expire_status(&mut self) -> bool {
        if matches!(&self.status, Some(s) if !s.live && s.at.elapsed() >= STATUS_TTL) {
            self.status = None;
            return true;
        }
        false
    }

    /// Job poll cadence: faster while something is running.
    fn job_every(&self) -> Duration {
        if self.tracked_jobs.is_empty() { JOB_EVERY_IDLE } else { JOB_EVERY_ACTIVE }
    }

    pub fn mark_dirty(&mut self) {
        self.needs_redraw = true;
    }

    /// Mouse handling: hover bookkeeping, left-click actions, wheel. Marks
    /// the screen dirty only when something visible changed.
    pub fn on_mouse(&mut self, ev: MouseEvent) -> Action {
        if self.preview_zoom {
            return Action::None;
        }
        let prev_pos = self.mouse_pos;
        self.mouse_pos = (ev.column, ev.row);
        // Any release ends the gesture before anything else happens.
        let released = if matches!(ev.kind, MouseEventKind::Up(_)) { std::mem::take(&mut self.drag) } else { DragState::Idle };
        self.bm_press = if matches!(ev.kind, MouseEventKind::Up(_)) { None } else { self.bm_press };
        if matches!(ev.kind, MouseEventKind::Up(_)) {
            self.band_press = None;
        }
        if released.is_active() {
            self.finish_drag(released, ev);
            return Action::None;
        }
        if let Mode::Help { page, scroll } = self.mode {
            self.help_mouse(ev, page, scroll);
            return Action::None;
        }
        if matches!(self.mode, Mode::ContextMenu { .. }) {
            self.menu_mouse(ev);
            return Action::None;
        }
        if matches!(self.mode, Mode::DropChoice { .. }) {
            self.drop_mouse(ev);
            return Action::None;
        }
        if matches!(self.mode, Mode::ConfirmZfsExport { .. } | Mode::ZfsImportPicker { .. } | Mode::ConfirmZfsImport { .. }) {
            self.zfs_mouse(ev);
            return Action::None;
        }
        if !matches!(self.mode, Mode::Normal) {
            // Hit regions belong to the screen under the overlay; ignore
            // them. The Trash and Open-with pickers let the wheel move their
            // selection.
            if self.hover.take().is_some() {
                self.mark_dirty();
            }
            let step = match ev.kind {
                MouseEventKind::ScrollDown => 1,
                MouseEventKind::ScrollUp => -1,
                _ => return Action::None,
            };
            match &mut self.mode {
                Mode::Trash { items, selected, .. } if !items.is_empty() => {
                    *selected = (*selected as isize + step).clamp(0, items.len() as isize - 1) as usize;
                    self.mark_dirty();
                }
                Mode::OpenWithPicker { apps, selected } if !apps.is_empty() => {
                    *selected = (*selected as isize + step).clamp(0, apps.len() as isize - 1) as usize;
                    self.mark_dirty();
                }
                _ => {}
            }
            return Action::None;
        }

        let target = self.hits.at(ev.column, ev.row);
        if self.drag.is_active() {
            match ev.kind {
                // SGR Moved means no button is held: the release was lost.
                MouseEventKind::Moved => {
                    self.cancel_gesture();
                    return Action::None;
                }
                MouseEventKind::Down(_) => self.cancel_gesture(),
                MouseEventKind::Drag(_) => {
                    self.drag_update(target, prev_pos);
                    return Action::None;
                }
                _ => return Action::None,
            }
        }
        if target != self.hover {
            self.hover = target;
            self.mark_dirty();
        }
        match ev.kind {
            MouseEventKind::Moved => {
                // No button is down, so a pending band press lost its release.
                self.band_press = None;
                self.maybe_start_drag();
            }
            MouseEventKind::Drag(MouseButton::Left) => self.maybe_start_drag(),
            MouseEventKind::Down(MouseButton::Left) => {
                let before = (self.cwd.clone(), self.viewing_recents);
                self.click(target, ev);
                // A click that navigated (double click into a folder) leaves
                // the pressed row gone; only sidebar presses may still arm.
                let moved = before != (self.cwd.clone(), self.viewing_recents) || !matches!(self.mode, Mode::Normal);
                if matches!(target, Some(Target::SidebarItem(_))) || !moved {
                    self.arm_drag(target, ev);
                } else {
                    self.drag = DragState::Idle;
                    self.bm_press = None;
                }
            }
            MouseEventKind::Down(MouseButton::Right) => self.right_click(target, ev),
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp
                if ev.modifiers.contains(KeyModifiers::CONTROL)
                    && !matches!(target, Some(Target::SidebarItem(_))) =>
            {
                let d = if ev.kind == MouseEventKind::ScrollUp { 1 } else { -1 };
                self.adjust_item_size(Some(d));
            }
            MouseEventKind::ScrollDown => self.wheel(target, WHEEL_STEP),
            MouseEventKind::ScrollUp => self.wheel(target, -WHEEL_STEP),
            _ => {}
        }
        Action::None
    }

    /// Items offered for a right-click on `target`: a row gets every action
    /// except NewFolder, blank space gets NewFolder and Paste.
    pub fn menu_items_for(&self, target: Option<Target>) -> Vec<MenuAction> {
        match target {
            Some(Target::Row(_)) => vec![
                MenuAction::Open,
                MenuAction::OpenWith,
                MenuAction::Copy,
                MenuAction::Cut,
                MenuAction::Paste,
                MenuAction::Rename,
                MenuAction::Trash,
                MenuAction::Properties,
            ],
            Some(Target::SidebarItem(i)) if self.is_device_index(i) => vec![MenuAction::Eject],
            _ => vec![MenuAction::NewFolder, MenuAction::Paste],
        }
    }

    /// Rect of the open overlay that can cover the preview pane, if any.
    /// Later overlays (drop choice, active drag) extend this match.
    fn overlay_rect(&self) -> Option<Rect> {
        match &self.mode {
            Mode::ContextMenu { items, at, .. } => Some(crate::ui::menu::popup_rect(items, *at, self.screen)),
            Mode::DropChoice { .. } => Some(crate::ui::menu::drop_popup_rect(self.screen)),
            Mode::ConfirmZfsExport { .. } => Some(crate::ui::menu::zfs_confirm_rect(self.screen)),
            Mode::ConfirmZfsImport { .. } => Some(crate::ui::menu::zfs_import_confirm_rect(self.screen)),
            Mode::ZfsImportPicker { pools, .. } => Some(crate::ui::menu::zfs_picker_rect(pools.len(), self.screen)),
            Mode::Help { .. } => Some(crate::ui::help_rect(self.screen)),
            Mode::OpenWithPicker { .. } => Some(crate::ui::open_with_rect(self.screen)),
            Mode::Trash { .. } | Mode::ConfirmTrashPurge { .. } => Some(crate::ui::trash_rect(self.screen)),
            Mode::Normal if matches!(self.drag, DragState::Resize { .. }) => Some(self.screen),
            Mode::Normal if matches!(self.drag, DragState::Band { .. }) => self.band_rect(),
            Mode::Normal => self.ghost_label().map(|l| crate::ui::menu::ghost_rect(&l, self.mouse_pos, self.screen)),
            _ => None,
        }
    }

    /// Screen rectangle of the active rubber band, clipped to the screen.
    pub fn band_rect(&self) -> Option<Rect> {
        let DragState::Band { anchor } = self.drag else { return None };
        let now = self.mouse_pos;
        let (x0, x1) = (anchor.0.min(now.0), anchor.0.max(now.0));
        let (y0, y1) = (anchor.1.min(now.1), anchor.1.max(now.1));
        let r = Rect::new(x0, y0, x1 - x0 + 1, y1 - y0 + 1);
        Some(r.intersection(self.screen)).filter(|r| r.width > 0 && r.height > 0)
    }

    /// True while an overlay covers part of the preview pane. Terminal
    /// graphics bypass ratatui's buffer, so the image must be hidden then.
    pub fn overlay_over_preview(&self) -> bool {
        self.overlay_rect().is_some_and(|r| r.intersects(self.preview_area))
    }

    fn right_click(&mut self, target: Option<Target>, ev: MouseEvent) {
        self.click_path = None;
        match target {
            Some(Target::Row(i)) => {
                let Some(path) = self.visible_entries().get(i).map(|e| e.path.clone()) else { return };
                self.sidebar_focused = false;
                if !self.selected.contains(&path) {
                    self.selected.clear();
                }
                self.set_cursor(i);
            }
            Some(Target::ListBlank) => {}
            Some(Target::SidebarItem(i)) if self.is_device_index(i) => {
                self.sidebar_cursor = i;
                self.menu_device = self.flattened_bookmarks().get(i).map(|b| b.path.clone());
            }
            _ => return,
        }
        let items = self.menu_items_for(target);
        self.mode = Mode::ContextMenu { items, selected: 0, at: (ev.column, ev.row) };
        self.hover = None;
        self.mark_dirty();
    }

    // -----------------------------------------------------------------------
    // Drag and drop
    // -----------------------------------------------------------------------

    /// Remember a plain left press that could turn into a drag.
    fn arm_drag(&mut self, target: Option<Target>, ev: MouseEvent) {
        self.drag = DragState::Idle;
        self.bm_press = None;
        self.band_press = None;
        let origin = (ev.column, ev.row);
        match target {
            Some(Target::Divider(which)) => {
                let cfg = &self.config.ui;
                self.resize_start = if which == Divider::Sidebar { cfg.sidebar_width_pct } else { cfg.preview_width_pct };
                self.drag = DragState::Resize { which };
                self.hover = None;
                self.mark_dirty();
                return;
            }
            Some(Target::Scrollbar(ScrollTarget::List)) => {
                self.drag = DragState::Scrollbar;
                self.hover = None;
                return;
            }
            Some(Target::ListBlank) if !ev.modifiers.contains(KeyModifiers::SHIFT) => {
                self.band_press = Some((origin, ev.modifiers.contains(KeyModifiers::CONTROL)));
                return;
            }
            _ => {}
        }
        if ev.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SHIFT) {
            return;
        }
        match target {
            Some(Target::Row(row)) if row < self.visible_entries().len() => self.drag = DragState::Pressed { origin, row },
            Some(Target::SidebarItem(i)) => {
                let start = self.bookmarks.sections.len();
                if i >= start && i < start + self.bookmarks.custom.len() {
                    self.bm_press = Some((origin, i - start));
                }
            }
            _ => {}
        }
    }

    /// Turn a press into a drag once the pointer has moved far enough.
    fn maybe_start_drag(&mut self) {
        let now = self.mouse_pos;
        if let Some((origin, ctrl)) = self.band_press {
            if mouse::drag_threshold_passed(origin, now) {
                self.band_press = None;
                self.band_restore = self.selected.clone();
                self.band_base = if ctrl { self.selected.clone() } else { HashSet::new() };
                self.drag = DragState::Band { anchor: origin };
                self.hover = None;
                self.apply_band();
                self.mark_dirty();
            }
            return;
        }
        if let Some((origin, from)) = self.bm_press {
            if mouse::drag_threshold_passed(origin, now) && from < self.bookmarks.custom.len() {
                self.bm_press = None;
                self.drag = DragState::Bookmark { from, hover: None };
                self.hover = None;
                self.mark_dirty();
            }
            return;
        }
        let DragState::Pressed { origin, row } = self.drag else { return };
        if !mouse::drag_threshold_passed(origin, now) {
            return;
        }
        let Some(path) = self.visible_entries().get(row).map(|e| e.path.clone()) else {
            self.drag = DragState::Idle;
            return;
        };
        let paths = if self.selected.contains(&path) {
            let mut v: Vec<PathBuf> = self.selected.iter().cloned().collect();
            v.sort();
            v
        } else {
            self.selected.clear();
            self.selected.insert(path.clone());
            vec![path]
        };
        self.drag = DragState::Dragging { paths, hover: None };
        self.hover = None;
        self.mark_dirty();
    }

    /// Resolve what dropping `paths` on `target` would do: `Ok(Some)` is a
    /// valid destination, `Ok(None)` is no target at all, `Err` explains why
    /// the target refuses the drop. Cheap and lexical (runs on hover).
    pub fn drop_dest(&self, target: Option<Target>, paths: &[PathBuf]) -> Result<Option<DropDest>, String> {
        let dir = |p: PathBuf| -> Result<Option<DropDest>, String> {
            if mouse::dest_inside_payload(paths, &p) {
                Err("cannot drop a folder into itself".to_string())
            } else {
                Ok(Some(DropDest::Dir(p)))
            }
        };
        match target {
            Some(Target::Row(i)) => {
                let Some(e) = self.visible_entries().get(i).map(|e| (e.is_dir, e.path.clone(), e.name.clone())) else { return Ok(None) };
                if !e.0 {
                    return Err(format!("not a folder: {}", mouse::clip_label(&mouse::sanitize_label(&e.2), mouse::GHOST_MAX)));
                }
                if paths.contains(&e.1) {
                    return Err("cannot drop an item onto itself".to_string());
                }
                dir(e.1)
            }
            Some(Target::SidebarItem(i)) => {
                let Some(bm) = self.flattened_bookmarks().get(i).map(|b| (b.is_recents, b.exists, b.path.clone())) else { return Ok(None) };
                if bm.0 {
                    return Err("Recents is not a folder".to_string());
                }
                if !bm.1 {
                    return Err("that location does not exist".to_string());
                }
                dir(bm.2)
            }
            Some(Target::Crumb(i)) => {
                if i < crate::ui::chrome::crumb_segments(&self.cwd).len() {
                    dir(crate::ui::chrome::crumb_path(&self.cwd, i))
                } else {
                    Ok(None)
                }
            }
            Some(Target::TrashZone) => Ok(Some(DropDest::Trash)),
            _ => Ok(None),
        }
    }

    /// Ghost text for the active drag, if any.
    pub fn ghost_label(&self) -> Option<String> {
        match &self.drag {
            DragState::Dragging { paths, .. } => Some(mouse::ghost_label(paths)),
            DragState::Bookmark { from, .. } => self
                .bookmarks
                .custom
                .get(*from)
                .map(|b| mouse::clip_label(&mouse::sanitize_label(&b.name), mouse::GHOST_MAX)),
            _ => None,
        }
    }

    /// Pointer moved during a drag: refresh the hovered drop target and
    /// redraw only when it, the ghost cell, or the state changed.
    fn drag_update(&mut self, target: Option<Target>, prev_pos: (u16, u16)) {
        let mut new_hover = None;
        let mut bm_hover = None;
        match &self.drag {
            DragState::Dragging { paths, .. } => {
                if matches!(self.drop_dest(target, paths), Ok(Some(_))) {
                    new_hover = target;
                }
            }
            DragState::Bookmark { .. } => {
                if let Some(Target::SidebarItem(i)) = target {
                    let start = self.bookmarks.sections.len();
                    if i >= start && i < start + self.bookmarks.custom.len() {
                        new_hover = target;
                        bm_hover = Some(i - start);
                    }
                }
            }
            DragState::Band { .. } => {
                if prev_pos != self.mouse_pos {
                    self.apply_band();
                    self.request_drag_redraw();
                }
                return;
            }
            DragState::Scrollbar => {
                if prev_pos != self.mouse_pos {
                    self.scrollbar_to(self.mouse_pos.1);
                }
                return;
            }
            DragState::Resize { which } => {
                let which = *which;
                let ui = &self.config.ui;
                let pct = crate::ui::layout::divider_pct(self.screen, ui.sidebar_width_pct, ui.preview_width_pct, ui.layout_mode, ui.toolbar, which, self.mouse_pos.0, self.mouse_pos.1);
                if let Some(p) = pct {
                    let slot = if which == Divider::Sidebar { &mut self.config.ui.sidebar_width_pct } else { &mut self.config.ui.preview_width_pct };
                    if *slot != p {
                        *slot = p;
                        self.request_drag_redraw();
                    }
                }
                return;
            }
            _ => return,
        }
        match &mut self.drag {
            DragState::Dragging { hover, .. } => *hover = new_hover,
            DragState::Bookmark { hover, .. } => *hover = bm_hover,
            _ => {}
        }
        let changed = new_hover != self.hover || prev_pos != self.mouse_pos;
        self.hover = new_hover;
        if changed {
            self.request_drag_redraw();
        }
    }

    /// Selection for the current band: the base plus the visible rows the
    /// band spans. Works from the drawn row regions only.
    fn apply_band(&mut self) {
        let DragState::Band { anchor } = self.drag else { return };
        let now = self.mouse_pos;
        let (x0, x1) = (anchor.0.min(now.0), anchor.0.max(now.0));
        let rows: Vec<(Rect, usize)> = self.hits.rows().into_iter().filter(|(r, _)| r.x <= x1 && r.x.saturating_add(r.width) > x0).collect();
        let idx = mouse::band_rows(anchor.1, now.1, &rows);
        let mut sel = self.band_base.clone();
        {
            let entries = self.visible_entries();
            sel.extend(idx.into_iter().filter_map(|i| entries.get(i).map(|e| e.path.clone())));
        }
        if sel != self.selected {
            self.selected = sel;
            self.mark_dirty();
        }
    }

    /// Abort a band or resize (Esc, lost release, a second press), putting
    /// back the selection or percentage it started from. Other drags just
    /// end.
    fn cancel_gesture(&mut self) {
        match std::mem::take(&mut self.drag) {
            DragState::Band { .. } => self.selected = std::mem::take(&mut self.band_restore),
            DragState::Resize { which } => {
                if which == Divider::Sidebar {
                    self.config.ui.sidebar_width_pct = self.resize_start;
                } else {
                    self.config.ui.preview_width_pct = self.resize_start;
                }
            }
            _ => {}
        }
        self.hover = None;
        self.drag_deferred = false;
        self.mark_dirty();
    }

    /// Drag redraws run at most about 60 times a second; a skipped one is
    /// flushed by `tick_drag`.
    fn request_drag_redraw(&mut self) {
        if self.last_drag_draw.elapsed() >= Duration::from_millis(16) {
            self.last_drag_draw = Instant::now();
            self.drag_deferred = false;
            self.mark_dirty();
        } else {
            self.drag_deferred = true;
        }
    }

    /// Flush a throttled drag redraw once its interval has passed.
    pub fn tick_drag(&mut self) -> bool {
        if self.drag_deferred && self.last_drag_draw.elapsed() >= Duration::from_millis(16) {
            self.drag_deferred = false;
            self.last_drag_draw = Instant::now();
            return true;
        }
        false
    }

    /// The button came up (state is already Idle): act on a left release.
    fn finish_drag(&mut self, released: DragState, ev: MouseEvent) {
        self.hover = None;
        self.drag_deferred = false;
        self.mark_dirty();
        if !matches!(ev.kind, MouseEventKind::Up(MouseButton::Left)) {
            return;
        }
        let target = self.hits.at(ev.column, ev.row);
        match released {
            DragState::Dragging { paths, .. } => self.drop_payload(paths, target),
            DragState::Bookmark { from, .. } => {
                let start = self.bookmarks.sections.len();
                if let Some(Target::SidebarItem(i)) = target {
                    if i >= start && self.bookmarks.move_custom(from, i - start) {
                        self.sidebar_cursor = i;
                        self.set_status("moved bookmark".to_string());
                    }
                }
            }
            _ => {}
        }
    }

    fn drop_payload(&mut self, paths: Vec<PathBuf>, target: Option<Target>) {
        match self.drop_dest(target, &paths) {
            Err(msg) => self.set_error(msg),
            Ok(None) => {}
            Ok(Some(DropDest::Trash)) => self.trash_paths(&paths),
            Ok(Some(DropDest::Dir(dest))) => {
                if paths.len() > INLINE_CHECK_MAX {
                    let tx = self.bg_tx.clone();
                    self.tasks_running += 1;
                    self.set_live(format!("checking {} items...", paths.len()));
                    std::thread::spawn(move || {
                        let result = mouse::validate_payload(&paths, &dest);
                        let _ = tx.send(BgMsg::DropChecked { paths, dest, result });
                    });
                } else {
                    match mouse::validate_payload(&paths, &dest) {
                        Ok(()) => self.mode = Mode::DropChoice { paths, dest },
                        Err(e) => self.set_error(e),
                    }
                }
            }
        }
    }

    /// Run the popup choice. The payload is re-checked first because the
    /// popup may have been open while files changed.
    fn run_drop_choice(&mut self, choice: PopupBtn) {
        let Mode::DropChoice { paths, dest } = std::mem::replace(&mut self.mode, Mode::Normal) else { return };
        self.hover = None;
        self.mark_dirty();
        let (mode, is_move) = match choice {
            PopupBtn::Cancel | PopupBtn::Confirm => return,
            PopupBtn::Copy => ("copy", false),
            PopupBtn::Move => ("move", true),
        };
        if is_move && paths.iter().all(|p| p.parent() == Some(dest.as_path())) {
            self.set_error("already in that folder".to_string());
            return;
        }
        // Larger payloads were checked on a worker when the popup opened and
        // are checked again by the enqueue worker (validate_sources).
        if paths.len() <= INLINE_CHECK_MAX {
            if let Err(e) = mouse::validate_payload(&paths, &dest) {
                self.set_error(e);
                return;
            }
        }
        let client = self.transfer.clone();
        let n = paths.len();
        self.spawn_enqueue(client, mode, paths, dest, format!("queued {mode} of {n} item(s)"), is_move);
    }

    fn handle_drop_key(&mut self, key: KeyEvent, paths: Vec<PathBuf>, dest: PathBuf) {
        let choice = match key.code {
            KeyCode::Esc => Some(PopupBtn::Cancel),
            KeyCode::Char('c') => Some(PopupBtn::Copy),
            KeyCode::Char('m') => Some(PopupBtn::Move),
            _ => None,
        };
        self.mode = Mode::DropChoice { paths, dest };
        if let Some(c) = choice {
            self.run_drop_choice(c);
        }
    }

    fn drop_mouse(&mut self, ev: MouseEvent) {
        let target = self.hits.at(ev.column, ev.row);
        let hover = target.filter(|t| matches!(t, Target::PopupButton(_)));
        if hover != self.hover {
            self.hover = hover;
            self.mark_dirty();
        }
        if let MouseEventKind::Down(MouseButton::Left) = ev.kind {
            match target {
                Some(Target::PopupButton(b)) => self.run_drop_choice(b),
                _ => {
                    let inside = self.overlay_rect().is_some_and(|r| {
                        ev.column >= r.x && ev.column < r.right() && ev.row >= r.y && ev.row < r.bottom()
                    });
                    if !inside {
                        self.run_drop_choice(PopupBtn::Cancel);
                    }
                }
            }
        }
    }

    fn menu_mouse(&mut self, ev: MouseEvent) {
        let target = self.hits.at(ev.column, ev.row);
        let hover = target.filter(|t| matches!(t, Target::MenuItem(_)));
        if hover != self.hover {
            self.hover = hover;
            self.mark_dirty();
        }
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => match target {
                Some(Target::MenuItem(i)) => self.run_menu_item(Some(i)),
                _ => {
                    let inside = self.overlay_rect().is_some_and(|r| {
                        ev.column >= r.x && ev.column < r.right() && ev.row >= r.y && ev.row < r.bottom()
                    });
                    if !inside {
                        self.close_menu();
                    }
                }
            },
            MouseEventKind::Down(MouseButton::Right) => match target {
                Some(Target::MenuItem(_)) | None => self.close_menu(),
                Some(_) => {
                    self.close_menu();
                    self.right_click(target, ev);
                }
            },
            _ => {}
        }
    }

    fn close_menu(&mut self) {
        self.mode = Mode::Normal;
        self.hover = None;
        self.mark_dirty();
    }

    /// Close the menu and run item `idx` (or the highlighted one) through the
    /// same handlers the keyboard uses.
    fn run_menu_item(&mut self, idx: Option<usize>) {
        let Mode::ContextMenu { items, selected, .. } = std::mem::replace(&mut self.mode, Mode::Normal) else { return };
        self.hover = None;
        self.mark_dirty();
        let Some(action) = items.get(idx.unwrap_or(selected)).copied() else { return };
        match action {
            MenuAction::Open => self.enter_selected(),
            MenuAction::OpenWith => self.open_with_menu(),
            MenuAction::Copy => self.copy_selection(),
            MenuAction::Cut => self.cut_selection(),
            MenuAction::Paste => self.paste_clipboard(),
            MenuAction::Rename => self.begin_rename(),
            MenuAction::Trash => self.trash_selection(),
            MenuAction::NewFolder => self.mode = Mode::Prompt(PromptKind::Mkdir, Input::default()),
            MenuAction::Eject => {
                let captured = self.menu_device.take();
                let found = captured
                    .and_then(|p| self.bookmarks.devices.iter().find(|d| d.path == p).cloned());
                match found {
                    Some(bm) => self.eject_bookmark(bm),
                    None => self.set_status("device is no longer present".to_string()),
                }
            }
            // There is no focusable stats pane or properties dialog; the
            // stats panel under the preview already shows the focused entry.
            MenuAction::Properties => self.set_status("properties: see the stats panel under the preview".to_string()),
        }
    }

    fn handle_menu_key(&mut self, key: KeyEvent, items: Vec<MenuAction>, selected: usize, at: (u16, u16)) {
        // Items past the popup's height are not drawn, so not selectable.
        let visible = (crate::ui::menu::popup_rect(&items, at, self.screen).height.saturating_sub(2) as usize).min(items.len());
        let last = visible.saturating_sub(1);
        let selected = selected.min(last);
        let next = match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return self.close_menu(),
            KeyCode::Enter if visible == 0 => return self.close_menu(),
            KeyCode::Enter => {
                self.mode = Mode::ContextMenu { items, selected, at };
                return self.run_menu_item(None);
            }
            KeyCode::Down | KeyCode::Char('j') => (selected + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => selected.saturating_sub(1),
            _ => selected,
        };
        self.mode = Mode::ContextMenu { items, selected: next, at };
        self.mark_dirty();
    }

    fn begin_rename(&mut self) {
        let name = self.focused_entry().map(|e| e.name.clone());
        if let Some(name) = name {
            self.mode = Mode::Prompt(PromptKind::Rename, name.into());
        }
    }

    fn click(&mut self, target: Option<Target>, ev: MouseEvent) {
        let timed_double = self.clicks.click(ev.column, ev.row, Instant::now());
        let pending = self.click_path.take();
        let row_path = match target {
            Some(Target::Row(i)) => self.visible_entries().get(i).map(|e| e.path.clone()),
            _ => None,
        };
        let double = timed_double && row_path.is_some() && pending == row_path;
        if !double {
            self.click_path = row_path;
        }
        let Some(target) = target else { return };
        match target {
            Target::Row(i) => self.click_row(i, ev.modifiers, double),
            Target::SplitRow(i) => {
                self.swap_split_pane();
                if i < self.visible_entries().len() {
                    self.cursor = i;
                }
            }
            Target::SidebarItem(i) => {
                self.sidebar_cursor = i;
                self.jump_to_bookmark(i);
                self.sidebar_focused = false;
                self.mark_dirty();
            }
            Target::Crumb(i) => {
                let segs = crate::ui::chrome::crumb_segments(&self.cwd).len();
                if i + 1 < segs {
                    let path = crate::ui::chrome::crumb_path(&self.cwd, i);
                    self.navigate_to(path);
                } else {
                    self.mode = Mode::GotoPath(Input::default());
                }
                self.mark_dirty();
            }
            Target::Toolbar(btn) => {
                match btn {
                    ToolbarBtn::Back => self.go_back(),
                    ToolbarBtn::Forward => self.go_forward(),
                    ToolbarBtn::Up => self.go_parent(),
                    ToolbarBtn::NewFolder => self.mode = Mode::Prompt(PromptKind::Mkdir, Input::default()),
                    ToolbarBtn::View => self.cycle_view_mode(),
                    ToolbarBtn::Layout => self.cycle_layout_mode(),
                    ToolbarBtn::Theme => self.refresh(),
                    ToolbarBtn::ZoomOut => self.adjust_item_size(Some(-1)),
                    ToolbarBtn::ZoomIn => self.adjust_item_size(Some(1)),
                }
                self.mark_dirty();
            }
            Target::Scrollbar(ScrollTarget::List) => self.scrollbar_to(ev.row),
            // Blank list space and the rest: a plain click changes nothing.
            _ => {}
        }
    }

    /// Move the cursor to the position the pointer row `y` marks on the list
    /// scrollbar; the window follows the cursor.
    fn scrollbar_to(&mut self, y: u16) {
        let Some(bar) = self.hits.rect_of(Target::Scrollbar(ScrollTarget::List)) else { return };
        // No filter: every entry is visible, so skip building the list on
        // each drag event.
        let total = if self.filter.is_empty() { self.listing.entries.len() } else { self.visible_entries().len() };
        if total == 0 {
            return;
        }
        let idx = mouse::scrollbar_index(y, bar, total);
        if idx != self.cursor {
            self.set_cursor(idx);
            self.mark_dirty();
        }
    }

    fn click_row(&mut self, i: usize, mods: KeyModifiers, double: bool) {
        let len = self.visible_entries().len();
        if i >= len {
            return;
        }
        self.sidebar_focused = false;
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        let shift = mods.contains(KeyModifiers::SHIFT);
        if ctrl || shift {
            let prev = self.cursor.min(len - 1);
            if shift {
                let (lo, hi) = (prev.min(i), prev.max(i));
                let paths: Vec<PathBuf> = self.visible_entries()[lo..=hi].iter().map(|e| e.path.clone()).collect();
                self.selected.extend(paths);
            } else {
                let path = self.visible_entries()[i].path.clone();
                if !self.selected.remove(&path) {
                    self.selected.insert(path);
                }
            }
            self.set_cursor(i);
        } else {
            self.set_cursor(i);
            if double {
                self.enter_selected();
            }
        }
        self.mark_dirty();
    }

    fn set_cursor(&mut self, i: usize) {
        if i != self.cursor {
            self.cursor = i;
            self.request_preview();
        }
    }

    fn wheel(&mut self, target: Option<Target>, delta: isize) {
        self.click_path = None;
        match target {
            Some(Target::SidebarItem(_)) => {
                let base = self.sidebar_scroll.unwrap_or(self.sidebar_scroll_pos);
                let next = (base as isize + delta).clamp(0, self.sidebar_scroll_max as isize) as usize;
                self.sidebar_scroll = Some(next);
                self.mark_dirty();
            }
            Some(Target::Row(_)) | Some(Target::ListBlank) | Some(Target::Scrollbar(_)) => {
                let before = self.cursor;
                self.move_cursor(delta);
                if self.cursor != before {
                    self.mark_dirty();
                }
            }
            _ => {}
        }
    }

    /// Bracketed paste. In Normal mode the text is parsed as paths and
    /// treated as an external drop into the current folder; text-entry modes
    /// get it as one sanitized line; other modes ignore it.
    pub fn on_paste(&mut self, text: String) {
        const PASTE_LINE_MAX: usize = 4096;
        let line = |t: &str| -> String { t.chars().filter(|c| !c.is_control()).take(PASTE_LINE_MAX).collect() };
        match &mut self.mode {
            Mode::Normal if self.drag.is_active() => return,
            Mode::Normal => {}
            Mode::Search => {
                let room = PASTE_LINE_MAX.saturating_sub(self.filter.chars().count());
                self.filter.extend(line(&text).chars().take(room));
                self.refresh_cursor_and_preview();
                return;
            }
            Mode::GotoPath(buf) | Mode::Prompt(_, buf) => {
                let room = PASTE_LINE_MAX.saturating_sub(buf.text.chars().count());
                let ins: String = line(&text).chars().take(room).collect();
                let at = buf.byte_at(buf.cursor);
                buf.text.insert_str(at, &ins);
                buf.cursor += ins.chars().count();
                return;
            }
            _ => return,
        }
        let paths = mouse::parse_paste(&text);
        if paths.is_empty() {
            self.set_error("paste contained no absolute paths".to_string());
            return;
        }
        let dest = self.cwd.clone();
        if paths.len() > INLINE_CHECK_MAX {
            let tx = self.bg_tx.clone();
            self.tasks_running += 1;
            self.set_live(format!("checking {} items...", paths.len()));
            std::thread::spawn(move || {
                let (paths, result) = check_pasted(paths, &dest);
                let _ = tx.send(BgMsg::DropChecked { paths, dest, result });
            });
        } else {
            let (paths, result) = check_pasted(paths, &dest);
            match result {
                Ok(()) => self.mode = Mode::DropChoice { paths, dest },
                Err(e) => self.set_error(e),
            }
        }
    }

    /// Time until the loop must wake up even without input.
    pub fn next_deadline(&self, now: Instant) -> Duration {
        if self.animating || self.drag_deferred {
            return Duration::from_millis(16);
        }
        // Results from worker threads arrive on channels that cannot wake
        // the event poll, so check them quickly while any is outstanding.
        let waiting = self.job_busy
            || self.mounts_busy
            || self.mtp_busy
            || self.tasks_running > 0
            || matches!(self.preview_content, PreviewContent::Loading);
        if waiting {
            return Duration::from_millis(50);
        }
        let until = |at: Instant, every: Duration| (at + every).saturating_duration_since(now);
        let job_every = self.job_every();
        let mut d = IDLE_CEILING
            .min(until(self.mounts_poll_at, MOUNTS_EVERY))
            .min(until(self.mtp_poll_at, MTP_EVERY));
        if self.transfer.is_available() {
            d = d.min(until(self.job_poll_at, job_every));
        }
        if let Some(s) = &self.status {
            if !s.live {
                d = d.min(until(s.at, STATUS_TTL));
            }
        }
        d.max(Duration::from_millis(16))
    }

    fn report_op(&mut self, result: OpResult, ok_msg: String) {
        match result {
            OpResult::Ok(_) => self.set_status(ok_msg),
            OpResult::PermissionDenied => self.set_error("permission denied".to_string()),
            OpResult::NotFound => self.set_error("not found".to_string()),
            OpResult::Err(e) => self.set_error(e),
        }
    }

    // -----------------------------------------------------------------------
    // Navigation
    // -----------------------------------------------------------------------

    pub(crate) fn reload_listing(&mut self) {
        self.click_path = None;
        self.close_stale_overlays();
        self.listing = crate::core::read_dir(&self.cwd, self.show_hidden, self.sort_key, self.sort_reverse);
        self.cursor = 0;
        self.selected.clear();
        self.tree_expanded = None;
        self.clamp_cursor();
        self.request_preview();
    }

    /// The entry list is about to change under an open context menu or a
    /// pending press; both index into it, so drop them.
    fn close_stale_overlays(&mut self) {
        if matches!(self.mode, Mode::ContextMenu { .. }) {
            self.mode = Mode::Normal;
            self.hover = None;
        }
        if matches!(self.drag, DragState::Pressed { .. }) {
            self.drag = DragState::Idle;
        }
    }

    fn navigate_to(&mut self, path: PathBuf) {
        if !path.is_dir() {
            self.set_error(format!("not a directory: {}", path.display()));
            return;
        }
        if path != self.cwd {
            push_capped(&mut self.history, self.cwd.clone());
            self.forward.clear();
        }
        self.enter_dir(path);
    }

    /// Switch to `path` (already checked to be a directory) without touching
    /// the back/forward stacks.
    fn enter_dir(&mut self, path: PathBuf) {
        self.sidebar_scroll = None;
        self.cwd = path;
        self.viewing_recents = false;
        self.recents.push(self.cwd.clone());
        self.recents.save();
        self.reload_listing();
    }

    /// Return to the previous directory (toolbar Back).
    pub fn go_back(&mut self) {
        let Some(prev) = self.history.pop() else { return };
        if !prev.is_dir() {
            self.set_error(format!("not a directory: {}", prev.display()));
            return;
        }
        push_capped(&mut self.forward, self.cwd.clone());
        self.enter_dir(prev);
    }

    /// Redo a `go_back` (toolbar Forward).
    pub fn go_forward(&mut self) {
        let Some(next) = self.forward.pop() else { return };
        if !next.is_dir() {
            self.set_error(format!("not a directory: {}", next.display()));
            return;
        }
        push_capped(&mut self.history, self.cwd.clone());
        self.enter_dir(next);
    }

    fn enter_selected(&mut self) {
        let Some(entry) = self.focused_entry() else { return };
        let path = entry.path.clone();
        let is_dir = entry.is_dir;
        if self.viewing_recents || is_dir {
            self.navigate_to(path);
        } else {
            let name = entry.name.clone();
            self.set_status(format!("'{name}' is not a directory"));
        }
    }

    fn go_parent(&mut self) {
        if self.viewing_recents {
            self.viewing_recents = false;
            self.reload_listing();
            return;
        }
        if let Some(parent) = self.cwd.parent() {
            let p = parent.to_path_buf();
            self.navigate_to(p);
        }
    }

    fn enter_recents_view(&mut self) {
        let entries: Vec<Entry> = self
            .recents
            .paths()
            .iter()
            .map(|p| Entry::from_path(p.clone()))
            .collect();
        self.listing = Listing {
            path: self.cwd.clone(),
            entries,
            error: None,
        };
        self.close_stale_overlays();
        self.viewing_recents = true;
        self.cursor = 0;
        self.selected.clear();
        self.request_preview();
    }

    fn jump_to_bookmark(&mut self, index: usize) {
        let target = {
            let flat = self.flattened_bookmarks();
            flat.get(index)
                .map(|bm| (bm.is_recents, bm.exists, bm.name.clone(), bm.path.clone()))
        };
        let Some((is_recents, exists, name, path)) = target else { return };
        self.sidebar_scroll = None;
        if is_recents {
            self.enter_recents_view();
        } else if !exists {
            self.set_error(format!("{name} does not exist"));
        } else {
            self.navigate_to(path);
        }
    }

    /// Move the sidebar's own cursor (used while `sidebar_focused`), clamped
    /// to the flattened list of every section/custom bookmark/device -
    /// this is the only way to reach an entry past the ninth, since `1`-`9`
    /// can only ever address nine slots.
    fn move_sidebar_cursor(&mut self, delta: isize) {
        let len = self.flattened_bookmarks().len();
        if len == 0 {
            return;
        }
        self.sidebar_scroll = None;
        let next = self.sidebar_cursor as isize + delta;
        self.sidebar_cursor = next.clamp(0, len as isize - 1) as usize;
    }

    /// `Enter`/`l` while the sidebar is focused: navigate to the entry under
    /// the sidebar cursor, then return focus to the file list, matching the
    /// "select and go" feel of `1`-`9`.
    fn activate_sidebar_cursor(&mut self) {
        self.jump_to_bookmark(self.sidebar_cursor);
        self.sidebar_focused = false;
    }

    /// Index range within `flattened_bookmarks()` that belongs to
    /// `bookmarks.devices`, since only those are ejectable.
    fn sidebar_cursor_is_device(&self) -> bool {
        let devices_start = self.bookmarks.sections.len() + self.bookmarks.custom.len();
        let devices_end = devices_start + self.bookmarks.devices.len();
        (devices_start..devices_end).contains(&self.sidebar_cursor)
    }

    /// Whether flattened-bookmark index `i` is an ejectable device.
    fn is_device_index(&self, i: usize) -> bool {
        let start = self.bookmarks.sections.len() + self.bookmarks.custom.len();
        (start..start + self.bookmarks.devices.len()).contains(&i)
    }

    /// `E` while the sidebar is focused on a device: eject/unmount it. ZFS
    /// devices ask for confirmation, then export their pool; everything
    /// else goes through `gio mount -u`.
    fn eject_sidebar_cursor(&mut self) {
        if !self.sidebar_cursor_is_device() {
            self.set_status("only devices can be ejected".to_string());
            return;
        }
        let Some(bm) = self.flattened_bookmarks().get(self.sidebar_cursor).map(|bm| (*bm).clone()) else { return };
        self.eject_bookmark(bm);
    }

    fn eject_bookmark(&mut self, bm: Bookmark) {
        match eject_route(&bm, &crate::core::mounts::system_zfs_pools()) {
            EjectRoute::Zfs(pool) => self.mode = Mode::ConfirmZfsExport { pool },
            EjectRoute::Refused(pool) => self.set_error(system_pool_message(&pool)),
            EjectRoute::Gio => match crate::core::mounts::eject(&bm.path) {
                Ok(()) => self.set_status(format!("ejecting {}...", bm.name)),
                Err(e) => self.set_error(e),
            },
        }
    }

    fn handle_zfs_confirm_key(&mut self, key: KeyEvent, pool: String) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => self.run_zfs_confirm(PopupBtn::Confirm, pool),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => self.run_zfs_confirm(PopupBtn::Cancel, pool),
            _ => self.mode = Mode::ConfirmZfsExport { pool },
        }
    }

    fn run_zfs_confirm(&mut self, choice: PopupBtn, pool: String) {
        self.mode = Mode::Normal;
        self.hover = None;
        self.mark_dirty();
        if choice != PopupBtn::Confirm {
            return;
        }
        if crate::core::mounts::system_zfs_pools().contains(&pool) {
            self.set_error(system_pool_message(&pool));
            return;
        }
        let runner = Arc::clone(&self.zfs_runner);
        let tx = self.bg_tx.clone();
        self.tasks_running += 1;
        self.set_live(format!("exporting pool {pool} (authenticate if asked)..."));
        std::thread::spawn(move || {
            let result = crate::core::zfs::export_pool(runner.as_ref(), &pool);
            let _ = tx.send(BgMsg::ZfsExported { pool, result });
        });
    }

    /// `I` with the sidebar focused: list importable pools in the background.
    fn begin_zfs_import(&mut self) {
        let runner = Arc::clone(&self.zfs_runner);
        let tx = self.bg_tx.clone();
        self.tasks_running += 1;
        self.set_live("looking for importable ZFS pools (authenticate if asked)...".to_string());
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ZfsListed(crate::core::zfs::list_importable(runner.as_ref())));
        });
    }

    fn handle_zfs_picker_key(&mut self, key: KeyEvent, pools: Vec<String>, selected: usize) {
        let last = pools.len().saturating_sub(1);
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.mode = Mode::ZfsImportPicker { selected: (selected + 1).min(last), pools },
            KeyCode::Char('k') | KeyCode::Up => self.mode = Mode::ZfsImportPicker { selected: selected.saturating_sub(1), pools },
            KeyCode::Enter => match pools.get(selected).cloned() {
                Some(pool) => self.ask_zfs_import(pool),
                None => self.mode = Mode::Normal,
            },
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            _ => self.mode = Mode::ZfsImportPicker { pools, selected },
        }
        self.mark_dirty();
    }

    /// Importing a foreign pool mounts its datasets, so it always needs a
    /// confirmation that names the pool and where it will mount.
    fn ask_zfs_import(&mut self, pool: String) {
        self.hover = None;
        self.mark_dirty();
        match crate::core::zfs::default_altroot() {
            Ok(altroot) => self.mode = Mode::ConfirmZfsImport { pool, altroot },
            Err(e) => {
                self.mode = Mode::Normal;
                self.set_error(e);
            }
        }
    }

    fn handle_zfs_import_confirm_key(&mut self, key: KeyEvent, pool: String, altroot: PathBuf) {
        match key.code {
            // Only an explicit y confirms: the picker's Enter just opened this
            // popup, so a double Enter must not import without a real pause.
            KeyCode::Char('y') | KeyCode::Char('Y') => self.run_zfs_import(pool, altroot),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.hover = None;
            }
            _ => self.mode = Mode::ConfirmZfsImport { pool, altroot },
        }
        self.mark_dirty();
    }

    fn run_zfs_import(&mut self, pool: String, altroot: PathBuf) {
        self.mode = Mode::Normal;
        self.hover = None;
        self.mark_dirty();
        let runner = Arc::clone(&self.zfs_runner);
        let tx = self.bg_tx.clone();
        self.tasks_running += 1;
        self.set_live(format!("importing pool {pool} (authenticate if asked)..."));
        std::thread::spawn(move || {
            let result = crate::core::zfs::import_pool(runner.as_ref(), &pool, &altroot);
            let _ = tx.send(BgMsg::ZfsImported { pool, result });
        });
    }

    /// Mouse for the export confirmation and the import picker.
    fn zfs_mouse(&mut self, ev: MouseEvent) {
        let target = self.hits.at(ev.column, ev.row);
        let hover = target.filter(|t| matches!(t, Target::PopupButton(_) | Target::PickerItem(_)));
        if hover != self.hover {
            self.hover = hover;
            self.mark_dirty();
        }
        match ev.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let step: isize = if ev.kind == MouseEventKind::ScrollDown { 1 } else { -1 };
                if let Mode::ZfsImportPicker { pools, selected } = &mut self.mode {
                    if !pools.is_empty() {
                        *selected = (*selected as isize + step).clamp(0, pools.len() as isize - 1) as usize;
                        self.mark_dirty();
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => match (&self.mode, target) {
                (Mode::ConfirmZfsExport { pool }, Some(Target::PopupButton(b))) => {
                    let pool = pool.clone();
                    self.run_zfs_confirm(b, pool);
                }
                (Mode::ConfirmZfsImport { pool, altroot }, Some(Target::PopupButton(b))) => {
                    let (pool, altroot) = (pool.clone(), altroot.clone());
                    if b == PopupBtn::Confirm {
                        self.run_zfs_import(pool, altroot);
                    } else {
                        self.mode = Mode::Normal;
                        self.hover = None;
                        self.mark_dirty();
                    }
                }
                (Mode::ZfsImportPicker { pools, .. }, Some(Target::PickerItem(i))) => {
                    if let Some(pool) = pools.get(i).cloned() {
                        self.ask_zfs_import(pool);
                    }
                }
                _ => {
                    let inside = self.overlay_rect().is_some_and(|r| {
                        ev.column >= r.x && ev.column < r.right() && ev.row >= r.y && ev.row < r.bottom()
                    });
                    if !inside {
                        self.mode = Mode::Normal;
                        self.hover = None;
                        self.mark_dirty();
                    }
                }
            },
            _ => {}
        }
    }

    fn refresh(&mut self) {
        self.theme = crate::theme::load(&self.config.theme.source);
        if self.viewing_recents {
            self.enter_recents_view();
        } else {
            self.reload_listing();
        }
        if self.split.is_some() {
            self.refresh_split_listings();
        }
        self.set_status("refreshed".to_string());
    }

    // -----------------------------------------------------------------------
    // Sort / filter / hidden
    // -----------------------------------------------------------------------

    fn cycle_sort(&mut self) {
        self.sort_key = match self.sort_key {
            SortKey::Name => SortKey::Size,
            SortKey::Size => SortKey::Mtime,
            SortKey::Mtime => SortKey::Type,
            SortKey::Type => SortKey::Name,
        };
        let label = format!("{:?}", self.sort_key);
        self.reload_listing();
        self.set_status(format!("sort: {label}"));
    }

    fn toggle_sort_reverse(&mut self) {
        self.sort_reverse = !self.sort_reverse;
        self.reload_listing();
    }

    fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.reload_listing();
    }

    fn cycle_layout_mode(&mut self) {
        self.config.ui.layout_mode = self.config.ui.layout_mode.next();
        self.set_status(format!("layout: {}", self.config.ui.layout_mode.label()));
    }

    /// Apply the command-line start plan: open the chosen folder, or the
    /// parent of the chosen file with that file focused, and report any
    /// arguments that could not be used.
    pub fn apply_start(&mut self, plan: crate::startup::StartPlan) {
        use crate::startup::StartTarget;
        self.choose_dir = plan.choose_dir.clone();
        match plan.target {
            Some(StartTarget::Dir(dir)) => self.enter_dir(dir),
            Some(StartTarget::File { dir, name }) => {
                let path = dir.join(&name);
                self.enter_dir(dir);
                let find = |app: &App| app.visible_entries().iter().position(|e| e.path == path);
                let mut idx = find(self);
                if idx.is_none() && !self.show_hidden {
                    // A hidden file was asked for by name: show hidden files.
                    self.show_hidden = true;
                    self.reload_listing();
                    idx = find(self);
                }
                if let Some(i) = idx {
                    self.cursor = i;
                    self.request_preview();
                }
            }
            None => {}
        }
        if let Some(first) = plan.notices.first() {
            self.set_error(first.clone());
        }
    }

    /// Change the item view size by `delta` steps (clamped), or reset it to
    /// the default when `delta` is `None`. Session-only.
    pub fn adjust_item_size(&mut self, delta: Option<i8>) {
        let next = match delta {
            Some(d) => crate::config::clamp_item_size(self.item_size as i64 + d as i64),
            None => 0,
        };
        self.item_size = next;
        let bound = if next >= 0 { crate::config::ITEM_SIZE_MAX } else { crate::config::ITEM_SIZE_MIN };
        self.set_status(format!("size {next}/{bound}"));
        self.mark_dirty();
    }

    fn cycle_view_mode(&mut self) {
        self.config.ui.view_mode = self.config.ui.view_mode.next();
        self.tree_expanded = None;
        self.set_status(format!("view: {}", self.config.ui.view_mode.label()));
    }

    /// Tree view only: peek/collapse the focused directory's immediate
    /// children inline, without navigating into it.
    fn toggle_tree_expand(&mut self) {
        let Some(entry) = self.focused_entry() else { return };
        if !entry.is_dir {
            return;
        }
        let path = entry.path.clone();
        self.tree_expanded = if self.tree_expanded.as_ref() == Some(&path) { None } else { Some(path) };
    }

    // -----------------------------------------------------------------------
    // Selection / clipboard
    // -----------------------------------------------------------------------

    fn toggle_selection(&mut self) {
        if let Some(entry) = self.focused_entry() {
            let path = entry.path.clone();
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
        }
    }

    fn select_all_visible(&mut self) {
        let paths: Vec<PathBuf> = self.visible_entries().into_iter().map(|e| e.path.clone()).collect();
        self.selected.extend(paths);
    }

    fn clear_selection(&mut self) {
        self.selected.clear();
    }

    fn selection_or_cursor(&self) -> Vec<PathBuf> {
        if !self.selected.is_empty() {
            self.selected.iter().cloned().collect()
        } else {
            self.focused_entry().map(|e| vec![e.path.clone()]).unwrap_or_default()
        }
    }

    fn copy_selection(&mut self) {
        let paths = self.selection_or_cursor();
        if paths.is_empty() {
            return;
        }
        let n = paths.len();
        self.clipboard.set(paths, ClipMode::Copy);
        self.set_status(format!("copied {n} item(s) to clipboard"));
    }

    fn cut_selection(&mut self) {
        let paths = self.selection_or_cursor();
        if paths.is_empty() {
            return;
        }
        let n = paths.len();
        self.clipboard.set(paths, ClipMode::Move);
        self.set_status(format!("cut {n} item(s) to clipboard"));
    }

    fn paste_clipboard(&mut self) {
        if self.clipboard.is_empty() {
            self.set_error("clipboard is empty".to_string());
            return;
        }
        let is_move = matches!(self.clipboard.mode, Some(ClipMode::Move));
        let mode_str = if is_move { "move" } else { "copy" };
        let client = self.transfer.clone();
        let paths = self.clipboard.paths.clone();
        let dest = self.cwd.clone();
        self.spawn_enqueue(client, mode_str, paths, dest, format!("queued {mode_str}"), is_move);
    }

    /// Run `ftctl enqueue` off the UI thread; the outcome arrives as
    /// `BgMsg::Enqueued`.
    fn spawn_enqueue(&mut self, client: TransferClient, mode: &'static str, paths: Vec<PathBuf>, dest: PathBuf, ok_msg: String, is_move: bool) {
        let tx = self.bg_tx.clone();
        self.tasks_running += 1;
        self.set_live(format!("queuing {mode}..."));
        std::thread::spawn(move || {
            let result = client.enqueue(mode, &paths, &dest);
            let _ = tx.send(BgMsg::Enqueued { ok_msg, is_move, result });
        });
    }

    /// `u`: send the selected entries (or the focused one) directly to a
    /// remote host over SSH, via `ftctl`'s `[user@]host:/path` rsync-style
    /// destination spec. fim never validates the spec itself; the daemon
    /// resolves it exactly as its own README documents, and auth/host trust
    /// stay entirely the system's own SSH.
    fn send_to_remote(&mut self, spec: &str) {
        let spec = spec.trim();
        if spec.is_empty() {
            return;
        }
        let paths = self.selection_or_cursor();
        if paths.is_empty() {
            self.set_error("nothing selected to send".to_string());
            return;
        }
        let n = paths.len();
        let client = self.transfer.clone();
        self.spawn_enqueue(client, "copy", paths, PathBuf::from(spec), format!("queued send of {n} item(s) to {spec}"), false);
    }

    fn show_clipboard(&mut self) {
        if self.clipboard.is_empty() {
            self.set_status("clipboard is empty".to_string());
        } else {
            let desc = self.clipboard.describe();
            self.set_status(desc);
        }
    }

    // -----------------------------------------------------------------------
    // File operations
    // -----------------------------------------------------------------------

    fn trash_selection(&mut self) {
        let paths = self.selection_or_cursor();
        self.trash_paths(&paths);
    }

    fn trash_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let mut errors = Vec::new();
        for p in paths {
            match ops::trash(p) {
                OpResult::Ok(_) => {}
                OpResult::PermissionDenied => errors.push(format!("permission denied: {}", p.display())),
                OpResult::NotFound => errors.push(format!("not found: {}", p.display())),
                OpResult::Err(e) => errors.push(e),
            }
        }
        let n = paths.len();
        self.reload_listing();
        if errors.is_empty() {
            self.set_status(format!("trashed {n} item(s)"));
        } else {
            self.set_error(errors.join("; "));
        }
    }

    fn begin_delete_confirm(&mut self) {
        let paths = self.selection_or_cursor();
        if paths.is_empty() {
            return;
        }
        self.pending_delete = paths;
        self.mode = Mode::ConfirmDelete(String::new());
    }

    fn confirm_delete(&mut self) {
        let paths = std::mem::take(&mut self.pending_delete);
        let mut errors = Vec::new();
        for p in &paths {
            match ops::delete(p) {
                OpResult::Ok(_) => {}
                OpResult::PermissionDenied => errors.push(format!("permission denied: {}", p.display())),
                OpResult::NotFound => errors.push(format!("not found: {}", p.display())),
                OpResult::Err(e) => errors.push(e),
            }
        }
        let n = paths.len();
        self.reload_listing();
        if errors.is_empty() {
            self.set_status(format!("deleted {n} item(s)"));
        } else {
            self.set_error(errors.join("; "));
        }
    }

    fn submit_prompt(&mut self, kind: PromptKind, input: String) {
        match kind {
            PromptKind::Rename => {
                if let Some(entry) = self.focused_entry() {
                    let path = entry.path.clone();
                    let result = ops::rename(&path, &input);
                    self.report_op(result, format!("renamed to '{input}'"));
                    self.reload_listing();
                }
            }
            PromptKind::Mkdir => {
                let result = ops::mkdir(&self.cwd, &input);
                self.report_op(result, format!("created directory '{input}'"));
                self.reload_listing();
            }
            PromptKind::Touch => {
                let result = ops::touch(&self.cwd, &input);
                self.report_op(result, format!("created '{input}'"));
                self.reload_listing();
            }
            PromptKind::SymlinkTarget => {
                self.pending_symlink_target = Some(input);
                self.mode = Mode::Prompt(PromptKind::SymlinkName, Input::default());
                return;
            }
            PromptKind::SymlinkName => {
                let target = self.pending_symlink_target.take().unwrap_or_default();
                let link_path = self.cwd.join(&input);
                match std::os::unix::fs::symlink(&target, &link_path) {
                    Ok(()) => self.set_status(format!("linked '{input}' -> '{target}'")),
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                        self.set_error("permission denied".to_string())
                    }
                    Err(e) => self.set_error(format!("symlink failed: {e}")),
                }
                self.reload_listing();
            }
            PromptKind::OpenWith => self.open_with(&input),
            PromptKind::SendRemote => self.send_to_remote(&input),
            PromptKind::Compress => {
                let paths = self.selection_or_cursor();
                let n = paths.len();
                let name = input.trim().to_string();
                let cwd = self.cwd.clone();
                if self.transfer.is_available() {
                    // Run it in the transfer daemon so progress shows in the
                    // transfer manager and in fim's own status bar.
                    let client = self.transfer.clone();
                    self.spawn_enqueue(client, "compress", paths, cwd.join(&name), format!("queued compress of {n} item(s) into '{name}'"), false);
                } else {
                    let tx = self.bg_tx.clone();
                    self.tasks_running += 1;
                    self.set_live(format!("compressing {n} item(s) into '{name}'..."));
                    std::thread::spawn(move || {
                        let result = ops::compress(&cwd, &paths, &name);
                        let _ = tx.send(BgMsg::Compressed { n, name, result });
                    });
                }
            }
        }
        self.mode = Mode::Normal;
    }

    fn submit_goto(&mut self, input: String) {
        let expanded = expand_goto_path(&input, &self.xdg.home, &self.cwd);
        self.navigate_to(expanded);
        self.mode = Mode::Normal;
    }

    // -----------------------------------------------------------------------
    // External programs
    // -----------------------------------------------------------------------

    /// fim's preferred default editor is `nvim`, regardless of `$EDITOR`. If
    /// it isn't installed, `ConfirmInstallEditor` offers to install it before
    /// falling back to `$EDITOR`.
    fn open_editor(&mut self) -> Action {
        let Some(entry) = self.focused_entry() else { return Action::None };
        if entry.is_dir {
            self.set_error("cannot open a directory in an editor".to_string());
            return Action::None;
        }
        let path = entry.path.clone();

        if let Some(bin) = ops::resolve_bin("nvim") {
            return Action::RunForeground(bin, vec![path.to_string_lossy().into_owned()]);
        }

        self.pending_open_path = Some(path);
        self.mode = Mode::ConfirmInstallEditor;
        Action::None
    }

    fn install_nvim_then_retry(&mut self, install: bool) -> Action {
        if !install {
            return self.open_fallback_editor();
        }
        match ops::resolve_bin("sudo") {
            Some(sudo) => Action::RunForeground(
                sudo,
                vec![
                    "pacman".to_string(),
                    "-S".to_string(),
                    "--noconfirm".to_string(),
                    "neovim".to_string(),
                ],
            ),
            None => {
                self.pending_open_path = None;
                self.set_error("sudo not found; install neovim manually: pacman -S neovim".to_string());
                Action::None
            }
        }
    }

    /// Fall back to `$EDITOR` after the user declined to install nvim.
    /// `$EDITOR` commonly carries flags (e.g. Omarchy's
    /// `omarchy-launch-editor --inline`), so it's parsed as a command line,
    /// not a single binary name.
    fn open_fallback_editor(&mut self) -> Action {
        let Some(path) = self.pending_open_path.take() else { return Action::None };
        let editor = match std::env::var("EDITOR") {
            Ok(e) if !e.trim().is_empty() => e,
            _ => {
                self.set_error("$EDITOR is not set and nvim is not installed".to_string());
                return Action::None;
            }
        };
        match resolve_command_line(&editor, &path) {
            Some((bin, args)) => Action::RunForeground(bin, args),
            None => {
                self.set_error(format!("editor '{editor}' not found"));
                Action::None
            }
        }
    }

    fn open_xdg(&mut self) {
        let Some(entry) = self.focused_entry() else { return };
        let path = entry.path.clone();
        match ops::resolve_bin("xdg-open") {
            Some(bin) => {
                let spawned = ops::spawn_detached(&bin, &[path.to_string_lossy().into_owned()]);
                match spawned {
                    Ok(_) => self.set_status(format!("opened '{}' via xdg-open", path.display())),
                    Err(e) => self.set_error(format!("xdg-open failed: {e}")),
                }
            }
            None => self.set_error("xdg-open not found".to_string()),
        }
    }

    /// "Open with": run a user-typed command line against the focused
    /// entry, backgrounded (like xdg-open) rather than suspending the TUI,
    /// since this is commonly a GUI application.
    fn open_with(&mut self, cmdline: &str) {
        let Some(entry) = self.focused_entry() else { return };
        let path = entry.path.clone();
        match resolve_command_line(cmdline, &path) {
            Some((bin, args)) => {
                let spawned = ops::spawn_detached(&bin, &args);
                match spawned {
                    Ok(_) => self.set_status(format!("opened with '{cmdline}'")),
                    Err(e) => self.set_error(format!("failed to launch '{cmdline}': {e}")),
                }
            }
            None => self.set_error(format!("'{cmdline}' not found")),
        }
    }

    /// `O`: offer a picker of installed applications that declare (via
    /// `.desktop` `MimeType=`) they can open the focused file - this also
    /// surfaces Wine/Proton-wrapped apps automatically, since their
    /// installers (Lutris, Bottles, Heroic, plain Wine) register ordinary
    /// `.desktop` entries in the same places. Falls back straight to the
    /// free-text prompt when the focused entry is a directory (no MIME type)
    /// or nothing matched, so typing a custom command always still works.
    fn open_with_menu(&mut self) {
        let Some(mime) = self.focused_mime.clone() else {
            self.mode = Mode::Prompt(PromptKind::OpenWith, Input::default());
            return;
        };
        let apps = desktop_apps::candidates_for_mime(&mime);
        self.mode = if apps.is_empty() {
            Mode::Prompt(PromptKind::OpenWith, Input::default())
        } else {
            Mode::OpenWithPicker { apps, selected: 0 }
        };
    }

    fn handle_open_with_picker_key(&mut self, key: KeyEvent, apps: Vec<DesktopApp>, selected: usize) {
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                let next = (selected + 1).min(apps.len().saturating_sub(1));
                self.mode = Mode::OpenWithPicker { apps, selected: next };
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let prev = selected.saturating_sub(1);
                self.mode = Mode::OpenWithPicker { apps, selected: prev };
            }
            KeyCode::Enter => {
                if let Some(app) = apps.into_iter().nth(selected) {
                    self.open_with_desktop_app(&app);
                }
                self.mode = Mode::Normal;
            }
            KeyCode::Char('/') | KeyCode::Char('c') => {
                self.mode = Mode::Prompt(PromptKind::OpenWith, Input::default());
            }
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            _ => self.mode = Mode::OpenWithPicker { apps, selected },
        }
    }

    /// `Z`: compress the selection (or the focused entry). The prompt is
    /// prefilled with a `.tar.gz` name; change the extension to pick another
    /// format (`.zip`, `.tar`, `.tar.xz`, `.tar.zst`).
    fn begin_compress(&mut self) {
        let paths = self.selection_or_cursor();
        if paths.is_empty() {
            return;
        }
        let base = if paths.len() == 1 {
            paths[0].file_name().map(|n| n.to_string_lossy().into_owned())
        } else {
            self.cwd.file_name().map(|n| n.to_string_lossy().into_owned())
        }
        .unwrap_or_else(|| "archive".to_string());
        self.mode = Mode::Prompt(PromptKind::Compress, format!("{base}.tar.gz").into());
    }

    /// `X`: extract the focused archive into a folder named after it, via the
    /// transfer daemon. Existing files are never overwritten.
    fn begin_extract(&mut self) {
        let Some(entry) = self.focused_entry() else { return };
        if entry.is_dir || !is_archive_name(&entry.name) {
            self.set_error("not a supported archive (.zip .tar .tar.gz .tgz .tar.xz .tar.zst .tar.bz2)".to_string());
            return;
        }
        if !self.transfer.is_available() {
            self.set_error("extract needs the transfer daemon (ftctl not found)".to_string());
            return;
        }
        let archive = entry.path.clone();
        let dest = self.cwd.join(extract_folder_name(&entry.name));
        let name = entry.name.clone();
        let client = self.transfer.clone();
        self.spawn_enqueue(client, "extract", vec![archive], dest, format!("queued extract of '{name}'"), false);
    }

    /// `T`: browse the trash and restore items.
    fn open_trash(&mut self) {
        match trash::list() {
            Ok(items) if items.is_empty() => self.set_status("trash is empty".to_string()),
            Ok(items) => self.mode = Mode::Trash { items, selected: 0, marked: HashSet::new() },
            Err(TrashError::NotPresent) => self.set_status("trash is empty (no trash folder yet)".to_string()),
            Err(TrashError::PermissionDenied) => self.set_error("permission denied reading the trash folder".to_string()),
            Err(TrashError::Other(e)) => self.set_error(format!("could not read trash: {e}")),
        }
    }

    fn handle_trash_key(&mut self, key: KeyEvent, items: Vec<TrashItem>, selected: usize, mut marked: HashSet<usize>) {
        let last = items.len().saturating_sub(1);
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.mode = Mode::Trash { selected: (selected + 1).min(last), items, marked };
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.mode = Mode::Trash { selected: selected.saturating_sub(1), items, marked };
            }
            KeyCode::Char(' ') => {
                if !marked.remove(&selected) {
                    marked.insert(selected);
                }
                self.mode = Mode::Trash { selected: (selected + 1).min(last), items, marked };
            }
            KeyCode::Char('a') => {
                let marked = (0..items.len()).collect();
                self.mode = Mode::Trash { items, selected, marked };
            }
            KeyCode::Enter | KeyCode::Char('r') => {
                let picks: Vec<usize> = if marked.is_empty() { vec![selected] } else { let mut v: Vec<_> = marked.into_iter().collect(); v.sort_unstable(); v };
                let mut ok = 0usize;
                let mut errors = Vec::new();
                for i in picks {
                    let Some(item) = items.get(i) else { continue };
                    match trash::restore(item) {
                        OpResult::Ok(_) => ok += 1,
                        OpResult::PermissionDenied => errors.push(format!("permission denied: {}", item.original.display())),
                        OpResult::NotFound => errors.push(format!("no longer in trash: {}", item.name)),
                        OpResult::Err(e) => errors.push(e),
                    }
                }
                self.reload_listing();
                if errors.is_empty() {
                    self.set_status(format!("restored {ok} item(s)"));
                } else {
                    self.set_error(format!("restored {ok}; {}", errors.join("; ")));
                }
                // Reopen with the refreshed list while anything is left.
                match trash::list() {
                    Ok(rest) if !rest.is_empty() => {
                        let selected = selected.min(rest.len() - 1);
                        self.mode = Mode::Trash { items: rest, selected, marked: HashSet::new() };
                    }
                    _ => self.mode = Mode::Normal,
                }
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                let picks: Vec<usize> = if marked.is_empty() { vec![selected] } else { let mut v: Vec<_> = marked.into_iter().collect(); v.sort_unstable(); v };
                self.mode = Mode::ConfirmTrashPurge { items, selected, picks };
            }
            KeyCode::Char('E') => {
                let picks: Vec<usize> = (0..items.len()).collect();
                self.mode = Mode::ConfirmTrashPurge { items, selected, picks };
            }
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('T') => self.mode = Mode::Normal,
            _ => self.mode = Mode::Trash { items, selected, marked },
        }
    }

    fn handle_trash_purge_key(&mut self, key: KeyEvent, items: Vec<TrashItem>, selected: usize, picks: Vec<usize>) {
        if !matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
            self.mode = Mode::Trash { items, selected, marked: HashSet::new() };
            return;
        }
        let mut ok = 0usize;
        let mut errors = Vec::new();
        for i in picks {
            let Some(item) = items.get(i) else { continue };
            match trash::purge(item) {
                OpResult::Ok(_) => ok += 1,
                OpResult::PermissionDenied => errors.push(format!("permission denied: {}", item.name)),
                OpResult::NotFound => errors.push(format!("no longer in trash: {}", item.name)),
                OpResult::Err(e) => errors.push(e),
            }
        }
        if errors.is_empty() {
            self.set_status(format!("permanently deleted {ok} item(s) from the trash"));
        } else {
            self.set_error(format!("deleted {ok}; {}", errors.join("; ")));
        }
        match trash::list() {
            Ok(rest) if !rest.is_empty() => {
                let selected = selected.min(rest.len() - 1);
                self.mode = Mode::Trash { items: rest, selected, marked: HashSet::new() };
            }
            _ => self.mode = Mode::Normal,
        }
    }

    fn open_with_desktop_app(&mut self, app: &DesktopApp) {
        let Some(entry) = self.focused_entry() else { return };
        let path = entry.path.clone();
        match desktop_apps::resolve_desktop_exec(&app.exec, &path) {
            Some((bin, args)) => {
                let spawned = ops::spawn_detached(&bin, &args);
                match spawned {
                    Ok(_) => self.set_status(format!("opened with {}", app.name)),
                    Err(e) => self.set_error(format!("failed to launch '{}': {e}", app.name)),
                }
            }
            None => self.set_error(format!("'{}' binary not found", app.name)),
        }
    }

    // -----------------------------------------------------------------------
    // Key handling
    // -----------------------------------------------------------------------

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }

        let ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c');
        if ctrl_c && matches!(self.mode, Mode::ContextMenu { .. }) {
            self.close_menu();
            return Action::None;
        }
        if self.drag.is_active() {
            if key.code == KeyCode::Esc || ctrl_c {
                self.cancel_gesture();
            }
            return Action::None;
        }
        if matches!(self.drag, DragState::Pressed { .. }) {
            self.drag = DragState::Idle;
        }
        self.bm_press = None;
        self.band_press = None;

        if self.preview_zoom && matches!(self.mode, Mode::Normal) {
            return self.handle_zoom_key(key);
        }

        let mode = std::mem::replace(&mut self.mode, Mode::Normal);
        match mode {
            Mode::Normal => return self.handle_normal_key(key),
            Mode::Help { page, scroll } => self.handle_help_key(key, page, scroll),
            Mode::Search => self.handle_search_key(key),
            Mode::GotoPath(buf) => self.handle_goto_key(key, buf),
            Mode::Prompt(kind, buf) => self.handle_prompt_key(key, kind, buf),
            Mode::ConfirmDelete(buf) => self.handle_confirm_delete_key(key, buf),
            Mode::ConfirmInstallEditor => return self.handle_confirm_install_editor_key(key),
            Mode::ConfirmTrashPurge { items, selected, picks } => self.handle_trash_purge_key(key, items, selected, picks),
            Mode::OpenWithPicker { apps, selected } => self.handle_open_with_picker_key(key, apps, selected),
            Mode::Trash { items, selected, marked } => self.handle_trash_key(key, items, selected, marked),
            Mode::ContextMenu { items, selected, at } => self.handle_menu_key(key, items, selected, at),
            Mode::DropChoice { paths, dest } => self.handle_drop_key(key, paths, dest),
            Mode::ConfirmZfsExport { pool } => self.handle_zfs_confirm_key(key, pool),
            Mode::ZfsImportPicker { pools, selected } => self.handle_zfs_picker_key(key, pools, selected),
            Mode::ConfirmZfsImport { pool, altroot } => self.handle_zfs_import_confirm_key(key, pool, altroot),
        }
        Action::None
    }

    /// Panes as laid out for the current screen and config.
    fn current_panes(&self) -> crate::ui::layout::Panes {
        let ui = &self.config.ui;
        crate::ui::layout::compute(self.screen, ui.sidebar_width_pct, ui.preview_width_pct, ui.layout_mode, ui.toolbar)
    }

    /// Space: show the focused entry's preview across the whole body, or
    /// return to the normal layout.
    fn toggle_preview_zoom(&mut self) {
        if self.preview_zoom {
            self.preview_zoom = false;
            self.preview_area = self.current_panes().preview;
        } else {
            if self.focused_entry().is_none() {
                return;
            }
            self.preview_zoom = true;
            self.preview_area = crate::ui::layout::zoom_rect(&self.current_panes(), self.screen);
        }
        self.request_preview();
    }

    /// `\`: split the window into two panes, or close the second one.
    fn toggle_split(&mut self) {
        self.split_live_right = false;
        if self.split.take().is_some() {
            self.set_status("split closed".to_string());
        } else {
            let listing = crate::core::read_dir(&self.cwd, self.show_hidden, self.sort_key, self.sort_reverse);
            self.split = Some(PaneState {
                cwd: self.cwd.clone(),
                listing,
                cursor: self.cursor,
                selected: HashSet::new(),
                filter: String::new(),
                history: Vec::new(),
                forward: Vec::new(),
                viewing_recents: false,
            });
            self.set_status("split: w switches pane, c/x then p moves files across".to_string());
        }
        self.request_preview();
    }

    /// `w`: focus the other pane. The pane losing focus keeps its place; the
    /// one gaining it is re-read so changes made meanwhile show up.
    fn swap_split_pane(&mut self) {
        let Some(other) = self.split.as_mut() else { return };
        std::mem::swap(&mut self.cwd, &mut other.cwd);
        std::mem::swap(&mut self.listing, &mut other.listing);
        std::mem::swap(&mut self.cursor, &mut other.cursor);
        std::mem::swap(&mut self.selected, &mut other.selected);
        std::mem::swap(&mut self.filter, &mut other.filter);
        std::mem::swap(&mut self.history, &mut other.history);
        std::mem::swap(&mut self.forward, &mut other.forward);
        std::mem::swap(&mut self.viewing_recents, &mut other.viewing_recents);
        self.split_live_right = !self.split_live_right;
        self.refresh_split_listings();
        self.request_preview();
    }

    /// Re-read both panes, keeping each cursor.
    fn refresh_split_listings(&mut self) {
        let cursor = self.cursor;
        if !self.viewing_recents {
            self.reload_listing();
            self.cursor = cursor;
            self.clamp_cursor();
        }
        let (hidden, key, rev) = (self.show_hidden, self.sort_key, self.sort_reverse);
        if let Some(o) = self.split.as_mut() {
            if !o.viewing_recents {
                o.listing = crate::core::read_dir(&o.cwd, hidden, key, rev);
                o.cursor = o.cursor.min(o.listing.entries.len().saturating_sub(1));
            }
        }
    }

    fn handle_zoom_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Char(' ') | KeyCode::Esc | KeyCode::Char('q') => self.toggle_preview_zoom(),
            KeyCode::Char('j') | KeyCode::Down | KeyCode::Right | KeyCode::Char('l') => self.move_cursor(1),
            KeyCode::Char('k') | KeyCode::Up | KeyCode::Left | KeyCode::Char('h') => self.move_cursor(-1),
            KeyCode::Enter => {
                self.toggle_preview_zoom();
                return self.handle_normal_key(key);
            }
            _ => {}
        }
        Action::None
    }

    fn handle_normal_key(&mut self, key: KeyEvent) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return Action::Quit;
        }
        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                return Action::Quit;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.sidebar_focused { self.move_sidebar_cursor(1) } else { self.move_cursor(1) }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if self.sidebar_focused { self.move_sidebar_cursor(-1) } else { self.move_cursor(-1) }
            }
            KeyCode::Char('l') | KeyCode::Enter => {
                if self.sidebar_focused { self.activate_sidebar_cursor() } else { self.enter_selected() }
            }
            KeyCode::Char('h') | KeyCode::Backspace => {
                if self.sidebar_focused { self.sidebar_focused = false } else { self.go_parent() }
            }
            KeyCode::Char('b') => {
                self.sidebar_scroll = None;
                self.sidebar_focused = !self.sidebar_focused;
                self.sidebar_cursor = 0;
            }
            KeyCode::Char('E') if self.sidebar_focused => self.eject_sidebar_cursor(),
            KeyCode::Char('I') if self.sidebar_focused => self.begin_zfs_import(),
            KeyCode::Char('~') => {
                let home = self.xdg.home.clone();
                self.navigate_to(home);
            }
            KeyCode::Char('.') => self.toggle_hidden(),
            KeyCode::Tab => self.cycle_layout_mode(),
            KeyCode::Char('v') => self.cycle_view_mode(),
            KeyCode::Char('z') => self.toggle_tree_expand(),
            KeyCode::Char('0') if key.modifiers.contains(KeyModifiers::CONTROL) => self.adjust_item_size(None),
            KeyCode::Char('+') | KeyCode::Char('=') if !self.sidebar_focused => self.adjust_item_size(Some(1)),
            KeyCode::Char('-') if !self.sidebar_focused => self.adjust_item_size(Some(-1)),
            KeyCode::Char('s') => self.cycle_sort(),
            KeyCode::Char('S') => self.toggle_sort_reverse(),
            KeyCode::Char('/') => {
                self.filter_snapshot = self.filter.clone();
                self.mode = Mode::Search;
            }
            KeyCode::Char('g') => self.mode = Mode::GotoPath(Input::default()),
            KeyCode::Char('e') => return self.open_editor(),
            KeyCode::Char('o') => self.open_xdg(),
            KeyCode::Char('R') | KeyCode::F(5) => self.refresh(),
            KeyCode::Char(' ') => self.toggle_preview_zoom(),
            KeyCode::Char('m') => self.toggle_selection(),
            KeyCode::Char('\\') => self.toggle_split(),
            KeyCode::Char('w') if self.split.is_some() => self.swap_split_pane(),
            KeyCode::Char('a') => self.select_all_visible(),
            KeyCode::Esc => {
                if self.sidebar_focused { self.sidebar_focused = false } else { self.clear_selection() }
            }
            KeyCode::Char('C') if self.choose_dir.is_some() && !self.viewing_recents => {
                self.chosen_dir = Some(self.cwd.clone());
                self.should_quit = true;
                return Action::Quit;
            }
            KeyCode::Char('c') => self.copy_selection(),
            KeyCode::Char('x') => self.cut_selection(),
            KeyCode::Char('p') => self.paste_clipboard(),
            KeyCode::Char('u') => self.mode = Mode::Prompt(PromptKind::SendRemote, Input::default()),
            KeyCode::Char('P') => self.show_clipboard(),
            KeyCode::Char('d') => self.trash_selection(),
            KeyCode::Char('D') => self.begin_delete_confirm(),
            KeyCode::Char('r') => self.begin_rename(),
            KeyCode::Char('n') => self.mode = Mode::Prompt(PromptKind::Mkdir, Input::default()),
            KeyCode::Char('t') => self.mode = Mode::Prompt(PromptKind::Touch, Input::default()),
            KeyCode::Char('L') => self.mode = Mode::Prompt(PromptKind::SymlinkTarget, Input::default()),
            KeyCode::Char('O') => self.open_with_menu(),
            KeyCode::Char('T') => self.open_trash(),
            KeyCode::Char('Z') => self.begin_compress(),
            KeyCode::Char('X') => self.begin_extract(),
            KeyCode::Char('?') => self.mode = Mode::Help { page: 0, scroll: 0 },
            KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                let idx = c.to_digit(10).unwrap() as usize - 1;
                self.jump_to_bookmark(idx);
            }
            _ => {}
        }
        Action::None
    }

    fn move_cursor(&mut self, delta: isize) {
        let len = self.visible_entries().len();
        if len == 0 {
            return;
        }
        let new = (self.cursor as isize + delta).clamp(0, len as isize - 1) as usize;
        if new != self.cursor {
            self.cursor = new;
            self.request_preview();
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        self.mode = Mode::Search;
        match key.code {
            KeyCode::Esc => {
                self.filter = std::mem::take(&mut self.filter_snapshot);
                self.mode = Mode::Normal;
            }
            KeyCode::Enter => self.mode = Mode::Normal,
            KeyCode::Backspace => {
                self.filter.pop();
            }
            KeyCode::Char(c) => self.filter.push(c),
            _ => {}
        }
        self.refresh_cursor_and_preview();
    }

    fn handle_goto_key(&mut self, key: KeyEvent, mut buf: Input) {
        match key.code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Enter => self.submit_goto(buf.text),
            _ => {
                buf.handle(&key);
                self.mode = Mode::GotoPath(buf);
            }
        }
    }

    fn handle_prompt_key(&mut self, key: KeyEvent, kind: PromptKind, mut buf: Input) {
        match key.code {
            KeyCode::Esc => {
                self.pending_symlink_target = None;
                self.mode = Mode::Normal;
            }
            KeyCode::Enter => {
                if buf.text.trim().is_empty() {
                    self.set_error("input cannot be empty".to_string());
                    self.mode = Mode::Normal;
                } else {
                    self.submit_prompt(kind, buf.text);
                }
            }
            _ => {
                buf.handle(&key);
                self.mode = Mode::Prompt(kind, buf);
            }
        }
    }

    fn handle_confirm_delete_key(&mut self, key: KeyEvent, mut buf: String) {
        match key.code {
            KeyCode::Esc => {
                self.pending_delete.clear();
                self.mode = Mode::Normal;
            }
            KeyCode::Enter => {
                if buf == "yes" {
                    self.confirm_delete();
                } else {
                    self.pending_delete.clear();
                    self.set_error("delete cancelled: type 'yes' exactly to confirm".to_string());
                }
                self.mode = Mode::Normal;
            }
            KeyCode::Backspace => {
                buf.pop();
                self.mode = Mode::ConfirmDelete(buf);
            }
            KeyCode::Char(c) => {
                buf.push(c);
                self.mode = Mode::ConfirmDelete(buf);
            }
            _ => self.mode = Mode::ConfirmDelete(buf),
        }
    }

    fn handle_help_key(&mut self, key: KeyEvent, page: usize, scroll: usize) {
        let pages = crate::ui::help::PAGE_COUNT;
        let max = crate::ui::help::max_scroll(page, self.screen);
        let view = (crate::ui::help::viewport(self.screen).height as usize).saturating_sub(1).max(1);
        let (mut page, mut scroll) = (page, scroll.min(max));
        let ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c');
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => {
                self.hover = None;
                self.mark_dirty();
                return;
            }
            _ if ctrl_c => {
                self.hover = None;
                self.mark_dirty();
                return;
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
                page = (page + 1) % pages;
                scroll = 0;
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => {
                page = (page + pages - 1) % pages;
                scroll = 0;
            }
            KeyCode::Char(c) if c.to_digit(10).is_some_and(|n| (1..=pages as u32).contains(&n)) => {
                page = c.to_digit(10).unwrap() as usize - 1;
                scroll = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => scroll = (scroll + 1).min(max),
            KeyCode::Up | KeyCode::Char('k') => scroll = scroll.saturating_sub(1),
            KeyCode::PageDown => scroll = (scroll + view).min(max),
            KeyCode::PageUp => scroll = scroll.saturating_sub(view),
            KeyCode::Home => scroll = 0,
            KeyCode::End => scroll = max,
            _ => {}
        }
        self.mode = Mode::Help { page, scroll };
        self.mark_dirty();
    }

    /// Mouse inside the help overlay: tab clicks switch pages, the wheel
    /// scrolls; everything else is ignored (the popup is modal).
    fn help_mouse(&mut self, ev: MouseEvent, page: usize, scroll: usize) {
        let target = self.hits.at(ev.column, ev.row);
        let hover = target.filter(|t| matches!(t, Target::HelpTab(_)));
        if hover != self.hover {
            self.hover = hover;
            self.mark_dirty();
        }
        let max = crate::ui::help::max_scroll(page, self.screen);
        match (ev.kind, target) {
            (MouseEventKind::Down(MouseButton::Left), Some(Target::HelpTab(i))) => {
                self.mode = Mode::Help { page: i.min(crate::ui::help::PAGE_COUNT - 1), scroll: 0 };
                self.mark_dirty();
            }
            (MouseEventKind::ScrollDown, _) => {
                self.mode = Mode::Help { page, scroll: (scroll.min(max) + WHEEL_STEP as usize).min(max) };
                self.mark_dirty();
            }
            (MouseEventKind::ScrollUp, _) => {
                self.mode = Mode::Help { page, scroll: scroll.min(max).saturating_sub(WHEEL_STEP as usize) };
                self.mark_dirty();
            }
            _ => {}
        }
    }

    fn handle_confirm_install_editor_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => self.install_nvim_then_retry(true),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter => {
                self.install_nvim_then_retry(false)
            }
            _ => {
                self.mode = Mode::ConfirmInstallEditor;
                Action::None
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

fn push_capped(stack: &mut Vec<PathBuf>, path: PathBuf) {
    stack.push(path);
    if stack.len() > HISTORY_CAP {
        stack.remove(0);
    }
}

/// Split a shell-style command line (e.g. `$EDITOR`'s value, or an
/// "open with" prompt entry) into a resolved absolute binary path plus its
/// leading arguments, with `path` appended as the final argument.
///
/// Splits on whitespace only (no quoting support) - sufficient for the
/// common case of a binary name plus flags, e.g. `omarchy-launch-editor
/// --inline` or `mpv --fullscreen`. Never passes a bare, `$PATH`-searched
/// name to `Command::new`.
fn resolve_command_line(cmdline: &str, path: &Path) -> Option<(PathBuf, Vec<String>)> {
    let mut parts = cmdline.split_whitespace();
    let cmd = parts.next()?;
    let bin = ops::resolve_bin(cmd)?;
    let mut args: Vec<String> = parts.map(|s| s.to_string()).collect();
    args.push(path.to_string_lossy().into_owned());
    Some((bin, args))
}

fn describe_transfer_error(e: &TransferError) -> String {
    match e {
        TransferError::NotFound { install_hint } => install_hint.clone(),
        TransferError::DaemonUnreachable => "transfer daemon unreachable".to_string(),
        TransferError::EnqueueFailed(s) => format!("enqueue failed: {s}"),
        TransferError::Timeout => "transfer request timed out".to_string(),
        TransferError::Other(s) => s.clone(),
    }
}

/// Expand a "goto path" prompt input into an absolute path.
///
/// Supports `/` (root), `~` and `~/...` (home), absolute paths as-is, and
/// relative paths resolved against `cwd`.
fn expand_goto_path(input: &str, home: &Path, cwd: &Path) -> PathBuf {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return PathBuf::from("/");
    }
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return home.join(rest);
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        p
    } else {
        cwd.join(p)
    }
}

/// "compressing"/"compressed" style verb for a daemon job mode.
fn job_verb(mode: &str, past: bool) -> &'static str {
    match (mode, past) {
        ("compress", false) => "compressing",
        ("compress", true) => "compressed",
        ("extract", false) => "extracting",
        ("extract", true) => "extracted",
        ("move", false) => "moving",
        ("move", true) => "moved",
        (_, false) => "copying",
        (_, true) => "copied",
    }
}

/// Short human name for a job: the archive for compress/extract, otherwise
/// the first source (plus a count of the rest).
fn job_title(job: &Job) -> String {
    let base = |p: &str| {
        Path::new(p.trim_end_matches('/')).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string())
    };
    match job.mode.as_str() {
        "compress" => base(&job.dest),
        "extract" => job.sources.first().map(|s| base(s)).unwrap_or_default(),
        _ => {
            let first = job.sources.first().map(|s| base(s)).unwrap_or_default();
            match job.sources.len() {
                0 | 1 => first,
                n => format!("{first} +{} more", n - 1),
            }
        }
    }
}

/// True for file names fim can extract through the daemon.
fn is_archive_name(name: &str) -> bool {
    let l = name.to_lowercase();
    [".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst", ".tar.bz2", ".tbz2"].iter().any(|s| l.ends_with(s))
}

/// Folder name to extract `archive` into: its name minus the archive extension.
fn extract_folder_name(archive: &str) -> String {
    let l = archive.to_lowercase();
    for s in [".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2", ".tgz", ".txz", ".tbz2", ".zip", ".tar"] {
        if l.ends_with(s) && archive.len() > s.len() {
            return archive[..archive.len() - s.len()].to_string();
        }
    }
    format!("{archive}.extracted")
}

#[cfg(test)]
mod input_tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn edits_in_the_middle_with_arrows() {
        let mut i = Input::from("abd".to_string());
        i.handle(&key(KeyCode::Left));
        i.handle(&key(KeyCode::Char('c')));
        assert_eq!((i.text.as_str(), i.cursor), ("abcd", 3));
        i.handle(&key(KeyCode::Home));
        i.handle(&key(KeyCode::Delete));
        assert_eq!(i.text, "bcd");
        i.handle(&key(KeyCode::End));
        i.handle(&key(KeyCode::Backspace));
        assert_eq!((i.text.as_str(), i.cursor), ("bc", 2));
    }

    #[test]
    fn multibyte_and_bounds() {
        let mut i = Input::from("héé".to_string());
        i.handle(&key(KeyCode::Left));
        i.handle(&key(KeyCode::Backspace));
        assert_eq!(i.text, "hé");
        for _ in 0..5 { i.handle(&key(KeyCode::Left)); }
        assert_eq!(i.cursor, 0);
        i.handle(&key(KeyCode::Backspace));
        for _ in 0..5 { i.handle(&key(KeyCode::Right)); }
        assert_eq!(i.cursor, 2);
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    fn idle_app() -> App {
        let mut app = App::new(Config::default(), crate::fs::xdg::resolve());
        let now = Instant::now();
        app.job_poll_at = now;
        app.mounts_poll_at = now;
        app.mtp_poll_at = now;
        app.job_busy = false;
        app.mounts_busy = false;
        app.mtp_busy = false;
        app.tasks_running = 0;
        app.status = None;
        app.preview_content = PreviewContent::Unavailable("test".to_string());
        app
    }

    #[test]
    fn idle_deadline_is_not_the_floor() {
        let app = idle_app();
        assert!(app.next_deadline(Instant::now()) >= Duration::from_millis(500));
    }

    #[test]
    fn detailed_first_row_hit_at_inner_top() {
        use crate::ui::hit::Target;
        let dir = tempfile::tempdir().unwrap();
        for n in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(n), b"x").unwrap();
        }
        let mut app = idle_app();
        app.cwd = dir.path().to_path_buf();
        app.reload_listing();
        assert!(!app.visible_entries().is_empty());
        app.config.ui.view_mode = crate::config::ViewMode::Detailed;
        app.config.ui.layout_mode = crate::config::LayoutMode::default();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let panes = crate::ui::layout::compute(
            Rect::new(0, 0, 120, 40),
            app.config.ui.sidebar_width_pct,
            app.config.ui.preview_width_pct,
            app.config.ui.layout_mode,
            app.config.ui.toolbar,
        );
        let inner = ratatui::widgets::Block::default()
            .borders(ratatui::widgets::Borders::ALL)
            .inner(panes.filelist);
        assert_eq!(app.hits.at(inner.x, inner.y), Some(Target::Row(0)));
    }

    #[test]
    fn preview_area_is_post_chrome_rect() {
        let mut app = idle_app();
        app.config.ui.layout_mode = crate::config::LayoutMode::default();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let panes = crate::ui::layout::compute(
            Rect::new(0, 0, 100, 30),
            app.config.ui.sidebar_width_pct,
            app.config.ui.preview_width_pct,
            app.config.ui.layout_mode,
            app.config.ui.toolbar,
        );
        assert_eq!(app.preview_area, panes.preview);
        assert!(app.preview_area.y >= panes.crumbs.y + panes.crumbs.height, "preview sits below the chrome rows");
        assert_eq!(panes.toolbar.height, 1);
    }
}

#[cfg(test)]
mod mouse_tests {
    use super::*;
    use crate::ui::hit::{Divider, ScrollTarget, ToolbarBtn};
    use crossterm::event::{MouseButton, MouseEventKind};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ev(kind: MouseEventKind, col: u16, row: u16, mods: KeyModifiers) -> MouseEvent {
        MouseEvent { kind, column: col, row, modifiers: mods }
    }

    fn press(col: u16, row: u16) -> MouseEvent {
        ev(MouseEventKind::Down(MouseButton::Left), col, row, KeyModifiers::NONE)
    }

    /// An app rooted in a temp dir with `adir/`, `a.txt`, `b.txt`, `c.txt`,
    /// recents redirected into the temp dir so tests never touch real state.
    fn trash_item(name: &str) -> TrashItem {
        TrashItem { name: name.into(), original: format!("/x/{name}").into(), deleted_at: String::new(), is_dir: false, size: 0 }
    }

    #[test]
    fn trash_purge_keys_ask_before_deleting_and_cancel_returns() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let items = vec![trash_item("a"), trash_item("b"), trash_item("c")];
        app.mode = Mode::Trash { items: items.clone(), selected: 1, marked: HashSet::new() };
        app.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(matches!(&app.mode, Mode::ConfirmTrashPurge { picks, .. } if *picks == vec![1]));
        app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Trash { .. }));
        app.on_key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::NONE));
        assert!(matches!(&app.mode, Mode::ConfirmTrashPurge { picks, .. } if *picks == vec![0, 1, 2]));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Trash { .. }));
    }

    fn test_app(dir: &tempfile::TempDir) -> App {
        std::fs::create_dir(dir.path().join("adir")).unwrap();
        for n in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(n), b"x").unwrap();
        }
        let mut cfg = Config::default();
        cfg.ui.view_mode = crate::config::ViewMode::List;
        cfg.ui.item_size = 0;
        let mut app = App::new(cfg, crate::fs::xdg::resolve());
        app.recents = Recents::at(50, dir.path().join("state").join("recents.json"));
        app.cwd = dir.path().to_path_buf();
        app.reload_listing();
        app.mode = Mode::Normal;
        app.history.clear();
        app.forward.clear();
        // One row per entry at x 0..20, y = index.
        for i in 0..app.visible_entries().len() {
            app.hits.push(Rect::new(0, i as u16, 20, 1), Target::Row(i));
        }
        app
    }

    fn index_of(app: &App, name: &str) -> usize {
        app.visible_entries().iter().position(|e| e.name == name).unwrap()
    }

    #[test]
    fn pasted_fifos_are_dropped_and_payload_rejects_them() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("pipe");
        crate::fs::safe::tests::mkfifo(&f);
        let real = dir.path().join("real.txt");
        std::fs::write(&real, b"x").unwrap();
        let (kept, r) = check_pasted(vec![f.clone(), real.clone()], dir.path());
        assert_eq!(kept, vec![real]);
        assert!(r.is_ok());
        let (kept, r) = check_pasted(vec![f.clone()], dir.path());
        assert!(kept.is_empty() && r.is_err());
        assert!(crate::mouse::validate_payload(&[f], dir.path()).unwrap_err().contains("not a regular"));
    }

    #[test]
    fn scrollbar_drag_uses_entry_count_without_a_filter() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.hits.push(Rect::new(30, 0, 1, 10), Target::Scrollbar(ScrollTarget::List));
        app.scrollbar_to(9);
        assert_eq!(app.cursor, app.listing.entries.len() - 1);
        app.filter = "a".to_string();
        app.scrollbar_to(9);
        assert_eq!(app.cursor, app.visible_entries().len() - 1);
    }

    #[test]
    fn click_row_moves_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.sidebar_focused = true;
        app.on_mouse(press(3, 2));
        assert_eq!(app.cursor, 2);
        assert!(!app.sidebar_focused);
        assert!(app.needs_redraw);
    }

    #[test]
    fn click_below_last_entry_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.hits.push(Rect::new(0, 0, 20, 20), Target::ListBlank);
        // Re-push the rows so they win over the blank area.
        for i in 0..app.visible_entries().len() {
            app.hits.push(Rect::new(0, i as u16, 20, 1), Target::Row(i));
        }
        app.cursor = 1;
        let p = app.focused_entry().unwrap().path.clone();
        app.selected.insert(p.clone());
        app.on_mouse(press(3, 15));
        app.on_mouse(ev(MouseEventKind::Up(MouseButton::Left), 3, 15, KeyModifiers::NONE));
        assert_eq!(app.cursor, 1);
        assert_eq!(app.selected.len(), 1);
        assert!(app.selected.contains(&p));
    }

    #[test]
    fn double_click_enters_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let i = index_of(&app, "adir");
        app.on_mouse(press(3, i as u16));
        assert_eq!(app.cwd, dir.path());
        app.on_mouse(press(3, i as u16));
        assert_eq!(app.cwd, dir.path().join("adir"));
    }

    #[test]
    fn double_click_on_file_matches_enter() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let i = index_of(&app, "a.txt");
        app.on_mouse(press(3, i as u16));
        app.on_mouse(press(3, i as u16));
        assert_eq!(app.cwd, dir.path());
        assert_eq!(app.status.as_ref().map(|s| s.text.as_str()), Some("'a.txt' is not a directory"));
    }

    #[test]
    fn ctrl_click_toggles_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let ctrl = |row| ev(MouseEventKind::Down(MouseButton::Left), 3, row, KeyModifiers::CONTROL);
        app.on_mouse(ctrl(2));
        assert_eq!(app.selected.len(), 1);
        assert_eq!(app.cursor, 2);
        app.on_mouse(ctrl(2));
        assert!(app.selected.is_empty());
    }

    #[test]
    fn shift_click_selects_range_from_previous_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.cursor = 1;
        app.on_mouse(ev(MouseEventKind::Down(MouseButton::Left), 3, 3, KeyModifiers::SHIFT));
        assert_eq!(app.selected.len(), 3);
        assert_eq!(app.cursor, 3);
    }

    #[test]
    fn wheel_moves_cursor_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let down = ev(MouseEventKind::ScrollDown, 3, 1, KeyModifiers::NONE);
        let up = ev(MouseEventKind::ScrollUp, 3, 1, KeyModifiers::NONE);
        app.on_mouse(down);
        assert_eq!(app.cursor, 3);
        app.on_mouse(down);
        assert_eq!(app.cursor, 3, "clamped at the last entry");
        app.on_mouse(up);
        assert_eq!(app.cursor, 0);
        app.on_mouse(up);
        assert_eq!(app.cursor, 0, "clamped at the first entry");
    }

    #[test]
    fn wheel_over_sidebar_scrolls_sidebar_not_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.hits.push(Rect::new(30, 0, 10, 5), Target::SidebarItem(0));
        app.sidebar_scroll_max = 20;
        app.on_mouse(ev(MouseEventKind::ScrollDown, 31, 1, KeyModifiers::NONE));
        assert_eq!(app.cursor, 0);
        assert_eq!(app.sidebar_scroll, Some(3));
        app.on_mouse(ev(MouseEventKind::ScrollUp, 31, 1, KeyModifiers::NONE));
        app.on_mouse(ev(MouseEventKind::ScrollUp, 31, 1, KeyModifiers::NONE));
        assert_eq!(app.sidebar_scroll, Some(0));
    }

    #[test]
    fn shift_click_with_stale_cursor_does_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.cursor = 99;
        app.on_mouse(ev(MouseEventKind::Down(MouseButton::Left), 3, 1, KeyModifiers::SHIFT));
        assert_eq!(app.cursor, 1);
        assert_eq!(app.selected.len(), 3, "stale cursor clamps to the last entry");
    }

    #[test]
    fn reload_or_wheel_between_presses_prevents_double_click() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let i = index_of(&app, "adir") as u16;
        app.on_mouse(press(3, i));
        app.reload_listing();
        app.on_mouse(press(3, i));
        assert_eq!(app.cwd, dir.path(), "reload cancels the pending click");
        app.on_mouse(press(3, i));
        app.on_mouse(ev(MouseEventKind::ScrollDown, 3, i, KeyModifiers::NONE));
        app.on_mouse(ev(MouseEventKind::ScrollUp, 3, i, KeyModifiers::NONE));
        app.on_mouse(press(3, i));
        assert_eq!(app.cwd, dir.path(), "wheel cancels the pending click");
    }

    #[test]
    fn double_click_requires_same_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let i = index_of(&app, "adir") as u16;
        app.on_mouse(press(3, i));
        // Same cell, but the listing under it changed to a different entry.
        std::fs::remove_dir(dir.path().join("adir")).unwrap();
        std::fs::create_dir(dir.path().join("0dir")).unwrap();
        app.listing = crate::core::read_dir(&app.cwd, app.show_hidden, app.sort_key, app.sort_reverse);
        app.on_mouse(press(3, i));
        assert_eq!(app.cwd, dir.path());
    }

    #[test]
    fn navigation_and_bookmark_jump_clear_manual_sidebar_scroll() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let sub = dir.path().join("adir");
        app.sidebar_scroll = Some(4);
        app.navigate_to(sub);
        assert_eq!(app.sidebar_scroll, None);
        app.sidebar_scroll = Some(4);
        app.go_back();
        assert_eq!(app.sidebar_scroll, None);
        app.sidebar_scroll = Some(4);
        app.go_forward();
        assert_eq!(app.sidebar_scroll, None);
        app.sidebar_scroll = Some(4);
        app.go_parent();
        assert_eq!(app.sidebar_scroll, None);
        app.sidebar_scroll = Some(4);
        app.jump_to_bookmark(0);
        assert_eq!(app.sidebar_scroll, None);
    }

    #[test]
    fn crumb_click_navigates_to_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let inner = dir.path().join("adir");
        app.cwd = inner.clone();
        app.reload_listing();
        let n = crate::ui::chrome::crumb_segments(&inner).len();
        app.hits.push(Rect::new(0, 30, 5, 1), Target::Crumb(n - 2));
        app.on_mouse(press(1, 30));
        assert_eq!(app.cwd, dir.path());
        // Clicking the current (last) segment opens the goto prompt.
        app.hits.push(Rect::new(6, 30, 5, 1), Target::Crumb(n - 2));
        app.on_mouse(press(7, 30));
        assert_eq!(app.cwd, dir.path());
        assert!(matches!(app.mode, Mode::GotoPath(_)));
    }

    #[test]
    fn back_returns_to_previous_dir_and_forward_redoes() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let sub = dir.path().join("adir");
        app.navigate_to(sub.clone());
        assert_eq!(app.history, vec![dir.path().to_path_buf()]);
        app.go_back();
        assert_eq!(app.cwd, dir.path());
        assert!(app.history.is_empty(), "going back does not push history");
        assert_eq!(app.forward, vec![sub.clone()]);
        app.go_forward();
        assert_eq!(app.cwd, sub);
        assert_eq!(app.history, vec![dir.path().to_path_buf()]);
        assert!(app.forward.is_empty());
        // A fresh navigation drops the forward stack.
        app.go_back();
        assert_eq!(app.forward.len(), 1);
        app.navigate_to(sub);
        assert!(app.forward.is_empty());
    }

    #[test]
    fn back_and_forward_with_empty_stacks_are_noops() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.go_back();
        app.go_forward();
        assert_eq!(app.cwd, dir.path());
    }

    #[test]
    fn history_is_capped_at_100() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let sub = dir.path().join("adir");
        for i in 0..250 {
            app.navigate_to(if i % 2 == 0 { sub.clone() } else { dir.path().to_path_buf() });
        }
        assert_eq!(app.history.len(), 100);
        for _ in 0..250 {
            app.go_back();
        }
        assert_eq!(app.forward.len(), 100);
    }

    #[test]
    fn hover_change_sets_dirty_but_same_target_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.needs_redraw = false;
        let mv = |col, row| ev(MouseEventKind::Moved, col, row, KeyModifiers::NONE);
        app.on_mouse(mv(3, 1));
        assert_eq!(app.hover, Some(Target::Row(1)));
        assert!(app.needs_redraw);
        app.needs_redraw = false;
        app.on_mouse(mv(5, 1));
        assert!(!app.needs_redraw, "same target must not redraw");
        app.on_mouse(mv(5, 2));
        assert!(app.needs_redraw);
    }

    #[test]
    fn modal_overlay_ignores_click_and_hover() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.mode = Mode::Help { page: 0, scroll: 0 };
        app.needs_redraw = false;
        app.on_mouse(ev(MouseEventKind::Moved, 3, 2, KeyModifiers::NONE));
        assert_eq!(app.hover, None);
        assert!(!app.needs_redraw);
        app.on_mouse(press(3, 2));
        assert_eq!(app.cursor, 0);
        app.on_mouse(ev(MouseEventKind::ScrollDown, 3, 2, KeyModifiers::NONE));
        assert_eq!(app.cursor, 0);
        assert!(matches!(app.mode, Mode::Help { .. }));
    }

    #[test]
    fn toolbar_buttons_run_their_actions() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let sub = dir.path().join("adir");
        app.navigate_to(sub.clone());
        let btn = |app: &mut App, b, x| {
            app.hits.push(Rect::new(x, 40, 1, 1), Target::Toolbar(b));
            app.on_mouse(press(x, 40));
        };
        btn(&mut app, ToolbarBtn::Up, 0);
        assert_eq!(app.cwd, dir.path());
        btn(&mut app, ToolbarBtn::Back, 1);
        assert_eq!(app.cwd, sub);
        btn(&mut app, ToolbarBtn::Forward, 2);
        assert_eq!(app.cwd, dir.path());
        let before = app.config.ui.view_mode;
        btn(&mut app, ToolbarBtn::View, 3);
        assert_ne!(app.config.ui.view_mode, before);
        let before = app.config.ui.layout_mode;
        btn(&mut app, ToolbarBtn::Layout, 4);
        assert_ne!(app.config.ui.layout_mode, before);
        btn(&mut app, ToolbarBtn::Theme, 5);
        assert_eq!(app.status.as_ref().map(|s| s.text.as_str()), Some("refreshed"));
        btn(&mut app, ToolbarBtn::NewFolder, 6);
        assert!(matches!(app.mode, Mode::Prompt(PromptKind::Mkdir, _)));
    }

    #[test]
    fn sidebar_click_navigates_and_unfocuses() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.hits.push(Rect::new(30, 0, 10, 1), Target::SidebarItem(0));
        app.sidebar_focused = true;
        app.on_mouse(press(31, 0));
        assert!(!app.sidebar_focused);
        assert_eq!(app.sidebar_cursor, 0);
    }

    #[test]
    fn scrollbar_and_other_targets_do_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.hits.push(Rect::new(50, 0, 1, 10), Target::Scrollbar(ScrollTarget::List));
        app.on_mouse(press(50, 3));
        assert_eq!(app.cursor, 1, "3 of 9 track rows over 4 entries");
    }

    #[test]
    fn scrollbar_click_jumps_and_drag_scrolls() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        for n in 0..96 {
            std::fs::write(dir.path().join(format!("f{n:03}")), b"x").unwrap();
        }
        app.reload_listing();
        let total = app.visible_entries().len();
        assert_eq!(total, 100);
        app.hits.push(Rect::new(50, 0, 1, 11), Target::Scrollbar(ScrollTarget::List));
        app.on_mouse(press(50, 5));
        assert_eq!(app.cursor, 5 * 99 / 10);
        assert!(matches!(app.drag, DragState::Scrollbar));
        app.on_mouse(ev(MouseEventKind::Drag(MouseButton::Left), 50, 10, KeyModifiers::NONE));
        assert_eq!(app.cursor, 99);
        app.on_mouse(ev(MouseEventKind::Drag(MouseButton::Left), 50, 0, KeyModifiers::NONE));
        assert_eq!(app.cursor, 0);
        app.on_mouse(ev(MouseEventKind::Up(MouseButton::Left), 50, 0, KeyModifiers::NONE));
        assert!(matches!(app.drag, DragState::Idle));
        app.on_mouse(ev(MouseEventKind::ScrollDown, 50, 3, KeyModifiers::NONE));
        assert_eq!(app.cursor, 3);
    }

    #[test]
    fn scrollbar_is_hit_registered_only_when_list_overflows() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        draw_app(&mut app, 100, 30);
        assert!(!app.hits.regions_have_scrollbar());
        for n in 0..60 {
            std::fs::write(dir.path().join(format!("f{n:03}")), b"x").unwrap();
        }
        app.reload_listing();
        draw_app(&mut app, 100, 30);
        assert!(app.hits.regions_have_scrollbar());
    }

    fn draw_app(app: &mut App, w: u16, h: u16) -> (ratatui::Terminal<ratatui::backend::TestBackend>, Rect) {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|f| crate::ui::draw(f, app)).unwrap();
        let panes = crate::ui::layout::compute(
            Rect::new(0, 0, w, h),
            app.config.ui.sidebar_width_pct,
            app.config.ui.preview_width_pct,
            app.config.ui.layout_mode,
            app.config.ui.toolbar,
        );
        let inner = ratatui::widgets::Block::default().borders(ratatui::widgets::Borders::ALL).inner(panes.filelist);
        (term, inner)
    }

    fn fresh_hits_app(dir: &tempfile::TempDir) -> App {
        let mut app = test_app(dir);
        app.hits.clear();
        app.config.ui.layout_mode = crate::config::LayoutMode::default();
        app.preview_content = PreviewContent::Unavailable("test".to_string());
        app
    }

    #[test]
    fn grid_view_records_row_hits_per_cell() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        app.config.ui.view_mode = crate::config::ViewMode::Grid;
        let (_t, inner) = draw_app(&mut app, 160, 40);
        let (cw, ch) = crate::ui::filelist::grid_cell_size(0);
        let cols = (inner.width / cw).max(1);
        for k in 0..app.visible_entries().len() as u16 {
            let x = inner.x + (k % cols) * cw;
            let y = inner.y + (k / cols) * ch;
            assert_eq!(app.hits.at(x + 1, y), Some(Target::Row(k as usize)), "cell {k} top");
            assert_eq!(app.hits.at(x + 1, y + ch - 1), Some(Target::Row(k as usize)), "cell {k} name row");
        }
    }

    #[test]
    fn tree_view_records_row_hits_skipping_peeked_children() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        std::fs::write(dir.path().join("adir").join("f1"), b"x").unwrap();
        std::fs::write(dir.path().join("adir").join("f2"), b"x").unwrap();
        app.config.ui.view_mode = crate::config::ViewMode::Tree;
        app.tree_expanded = Some(dir.path().join("adir"));
        let i = index_of(&app, "adir");
        assert_eq!(i, 0);
        let (_t, inner) = draw_app(&mut app, 160, 40);
        assert_eq!(app.hits.at(inner.x + 2, inner.y), Some(Target::Row(0)));
        assert_ne!(app.hits.at(inner.x + 2, inner.y + 1), Some(Target::Row(1)));
        assert_ne!(app.hits.at(inner.x + 2, inner.y + 2), Some(Target::Row(1)));
        assert_eq!(app.hits.at(inner.x + 2, inner.y + 3), Some(Target::Row(1)));
        assert_eq!(app.hits.at(inner.x + 2, inner.y + 4), Some(Target::Row(2)));
    }

    #[test]
    fn start_plan_focuses_the_file_and_reports_notices() {
        use crate::startup::{StartPlan, StartTarget};
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        std::fs::write(dir.path().join(".hidden"), b"x").unwrap();
        let other = tempfile::tempdir().unwrap();
        app.apply_start(StartPlan {
            target: Some(StartTarget::Dir(other.path().to_path_buf())),
            notices: vec![],
            choose_dir: None,
        });
        assert_eq!(app.cwd, other.path());
        app.apply_start(StartPlan {
            target: Some(StartTarget::File { dir: dir.path().to_path_buf(), name: "b.txt".into() }),
            notices: vec!["cannot open x: no such file or folder".to_string()],
            choose_dir: None,
        });
        assert_eq!(app.cwd, dir.path());
        assert_eq!(app.visible_entries()[app.cursor].name, "b.txt");
        assert!(app.status.as_ref().unwrap().is_error);
        app.apply_start(StartPlan {
            target: Some(StartTarget::File { dir: dir.path().to_path_buf(), name: ".hidden".into() }),
            notices: vec![],
            choose_dir: None,
        });
        assert_eq!(app.visible_entries()[app.cursor].name, ".hidden", "hidden files are revealed when asked for");
    }

    #[test]
    fn grid_columns_per_level() {
        use crate::ui::filelist::{grid_cell_size, grid_cols};
        assert_eq!(grid_cell_size(0), (24, 6));
        assert_eq!(grid_cell_size(-2), (16, 2));
        assert_eq!(grid_cell_size(3), (36, 12));
        assert_eq!(grid_cols(120, 0), 5);
        assert_eq!(grid_cols(120, -2), 7);
        assert_eq!(grid_cols(120, 3), 3);
        assert_eq!(grid_cols(5, 3), 1, "never zero columns");
    }

    #[test]
    fn grid_hits_follow_the_item_size() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        app.config.ui.view_mode = crate::config::ViewMode::Grid;
        app.item_size = 2;
        let (_t, inner) = draw_app(&mut app, 160, 40);
        let (w, h) = crate::ui::filelist::grid_cell_size(2);
        let cols = crate::ui::filelist::grid_cols(inner.width, 2) as u16;
        for k in 0..app.visible_entries().len() as u16 {
            let x = inner.x + (k % cols) * w;
            let y = inner.y + (k / cols) * h;
            assert_eq!(app.hits.at(x + 1, y), Some(Target::Row(k as usize)), "cell {k} top");
            assert_eq!(app.hits.at(x + w - 1, y + h - 1), Some(Target::Row(k as usize)), "cell {k} corner");
        }
    }

    #[test]
    fn list_hits_cover_spacer_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        app.item_size = 2;
        let (_t, inner) = draw_app(&mut app, 160, 40);
        for k in 0..app.visible_entries().len() as u16 {
            for dy in 0..3 {
                assert_eq!(app.hits.at(inner.x + 2, inner.y + k * 3 + dy), Some(Target::Row(k as usize)), "entry {k} line {dy}");
            }
        }
    }

    #[test]
    fn negative_level_is_normal_height_for_list_views() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        app.item_size = -2;
        let (_t, inner) = draw_app(&mut app, 160, 40);
        assert_eq!(app.hits.at(inner.x + 2, inner.y + 1), Some(Target::Row(1)));
    }

    #[test]
    fn tree_hits_with_spacers_and_peek() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        std::fs::write(dir.path().join("adir").join("f1"), b"x").unwrap();
        app.config.ui.view_mode = crate::config::ViewMode::Tree;
        app.tree_expanded = Some(dir.path().join("adir"));
        app.item_size = 1;
        let (_t, inner) = draw_app(&mut app, 160, 40);
        // adir: lines 0-1, one peeked child on line 2, next entry from line 3.
        assert_eq!(app.hits.at(inner.x + 2, inner.y + 1), Some(Target::Row(0)));
        assert_ne!(app.hits.at(inner.x + 2, inner.y + 2), Some(Target::Row(1)));
        assert_eq!(app.hits.at(inner.x + 2, inner.y + 3), Some(Target::Row(1)));
        assert_eq!(app.hits.at(inner.x + 2, inner.y + 4), Some(Target::Row(1)));
        assert_eq!(app.hits.at(inner.x + 2, inner.y + 5), Some(Target::Row(2)));
    }

    #[test]
    fn size_keys_clamp_and_report() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let k = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        for _ in 0..10 {
            app.on_key(k('+'));
        }
        assert_eq!(app.item_size, 3);
        assert_eq!(app.status.as_ref().unwrap().text, "size 3/3");
        app.on_key(k('-'));
        assert_eq!(app.item_size, 2);
        app.on_key(k('='));
        assert_eq!(app.item_size, 3);
        for _ in 0..10 {
            app.on_key(k('-'));
        }
        assert_eq!(app.item_size, -2);
        assert_eq!(app.status.as_ref().unwrap().text, "size -2/-2");
        app.on_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::CONTROL));
        assert_eq!(app.item_size, 0);
    }

    #[test]
    fn size_keys_ignored_in_sidebar_and_text_modes() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.sidebar_focused = true;
        app.on_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
        assert_eq!(app.item_size, 0);
        app.sidebar_focused = false;
        app.mode = Mode::Search;
        app.on_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
        assert_eq!(app.item_size, 0);
        assert_eq!(app.filter, "+");
    }

    #[test]
    fn ctrl_wheel_zooms_and_plain_wheel_moves_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(ev(MouseEventKind::ScrollUp, 3, 1, KeyModifiers::CONTROL));
        assert_eq!(app.item_size, 1);
        assert_eq!(app.cursor, 0);
        app.on_mouse(ev(MouseEventKind::ScrollDown, 3, 1, KeyModifiers::CONTROL));
        app.on_mouse(ev(MouseEventKind::ScrollDown, 3, 1, KeyModifiers::CONTROL));
        assert_eq!(app.item_size, -1);
        app.on_mouse(ev(MouseEventKind::ScrollDown, 3, 1, KeyModifiers::NONE));
        assert_eq!(app.item_size, -1);
        assert_eq!(app.cursor, 3);
    }

    #[test]
    fn zoom_toolbar_buttons_adjust_size() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.hits.push(Rect::new(40, 0, 3, 1), Target::Toolbar(ToolbarBtn::ZoomIn));
        app.hits.push(Rect::new(44, 0, 3, 1), Target::Toolbar(ToolbarBtn::ZoomOut));
        app.on_mouse(ev(MouseEventKind::Down(MouseButton::Left), 41, 0, KeyModifiers::NONE));
        assert_eq!(app.item_size, 1);
        app.on_mouse(ev(MouseEventKind::Up(MouseButton::Left), 41, 0, KeyModifiers::NONE));
        app.on_mouse(ev(MouseEventKind::Down(MouseButton::Left), 45, 0, KeyModifiers::NONE));
        assert_eq!(app.item_size, 0);
    }

    #[test]
    fn list_view_records_blank_target_below_entries() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        let (_t, inner) = draw_app(&mut app, 160, 40);
        assert_eq!(app.hits.at(inner.x + 2, inner.y + 20), Some(Target::ListBlank));
    }

    #[test]
    fn filelist_keeps_accent_border_when_sidebar_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        app.config.ui.layout_mode = crate::config::LayoutMode::NoSidebar;
        app.sidebar_focused = true;
        let (term, inner) = draw_app(&mut app, 160, 40);
        let cell = &term.backend().buffer()[(inner.x - 1, inner.y - 1)];
        assert_eq!(cell.fg, app.theme.accent);
    }

    #[test]
    fn hovered_row_uses_hover_bg_but_cursor_row_keeps_selection_bg() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        let (_t, inner) = draw_app(&mut app, 160, 40);
        app.hover = Some(Target::Row(2));
        let (term, _) = draw_app(&mut app, 160, 40);
        let buf = term.backend().buffer();
        assert_eq!(buf[(inner.x + 1, inner.y + 2)].bg, app.theme.hover_bg);
        assert_eq!(buf[(inner.x + 1, inner.y)].bg, app.theme.selection_bg);
    }
    // ----- context menu -----

    fn rclick(col: u16, row: u16) -> MouseEvent {
        ev(MouseEventKind::Down(MouseButton::Right), col, row, KeyModifiers::NONE)
    }

    fn menu_state(app: &App) -> (Vec<MenuAction>, usize, (u16, u16)) {
        match &app.mode {
            Mode::ContextMenu { items, selected, at } => (items.clone(), *selected, *at),
            _ => panic!("menu not open"),
        }
    }

    #[test]
    fn right_click_row_opens_menu_and_focuses_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.selected.insert(dir.path().join("a.txt"));
        app.on_mouse(rclick(3, 2));
        let (items, sel, at) = menu_state(&app);
        assert_eq!(app.cursor, 2);
        assert!(app.selected.is_empty(), "row outside the selection clears it");
        assert_eq!(at, (3, 2));
        assert_eq!(sel, 0);
        assert_eq!(items, app.menu_items_for(Some(Target::Row(2))));
    }

    #[test]
    fn right_click_inside_selection_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        let p = app.visible_entries()[2].path.clone();
        app.selected.insert(p.clone());
        app.on_mouse(rclick(3, 2));
        assert!(app.selected.contains(&p));
    }

    #[test]
    fn right_click_blank_menu_has_paste_and_new_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.hits.push(Rect::new(0, 10, 20, 5), Target::ListBlank);
        app.on_mouse(rclick(3, 11));
        let (items, _, _) = menu_state(&app);
        assert_eq!(items, vec![MenuAction::NewFolder, MenuAction::Paste]);
    }

    #[test]
    fn menu_items_for_lists() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(&dir);
        let row = app.menu_items_for(Some(Target::Row(0)));
        assert_eq!(row.len(), 8);
        assert!(!row.contains(&MenuAction::NewFolder));
        assert!(row.contains(&MenuAction::Trash) && row.contains(&MenuAction::Properties));
        assert_eq!(app.menu_items_for(None), vec![MenuAction::NewFolder, MenuAction::Paste]);
    }

    #[test]
    fn menu_enter_runs_copy_sets_clipboard() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(rclick(3, 1));
        let copy = menu_state(&app).0.iter().position(|a| *a == MenuAction::Copy).unwrap();
        for _ in 0..copy {
            app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(!app.clipboard.is_empty());
    }

    #[test]
    fn menu_keys_j_k_move_and_clamp() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(rclick(3, 1));
        app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        assert_eq!(menu_state(&app).1, 0);
        app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(menu_state(&app).1, 1);
    }

    #[test]
    fn menu_esc_closes() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(rclick(3, 1));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn menu_position_clamped_to_screen() {
        let area = Rect::new(0, 0, 80, 24);
        let items = [MenuAction::Open, MenuAction::OpenWith, MenuAction::Copy];
        let r = crate::ui::menu::popup_rect(&items, (79, 23), area);
        assert!(r.x + r.width <= 80 && r.y + r.height <= 24, "{r:?}");
        assert!(r.width > 0 && r.height == 5);
    }

    #[test]
    fn click_outside_menu_closes_without_acting() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(rclick(3, 1));
        app.on_mouse(press(60, 20));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.clipboard.is_empty());
        assert_eq!(app.cursor, 1, "click did not reach the panes");
    }

    #[test]
    fn mouse_click_on_menu_item_runs_action() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(rclick(3, 1));
        let copy = menu_state(&app).0.iter().position(|a| *a == MenuAction::Copy).unwrap();
        app.hits.push(Rect::new(30, 5, 10, 1), Target::MenuItem(copy));
        app.on_mouse(press(31, 5));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(!app.clipboard.is_empty());
    }

    #[test]
    fn right_click_on_panes_while_open_reopens_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(rclick(3, 1));
        app.on_mouse(rclick(4, 3));
        let (_, _, at) = menu_state(&app);
        assert_eq!(at, (4, 3));
        assert_eq!(app.cursor, 3);
    }

    #[test]
    fn overlay_over_preview_only_when_rect_intersects_preview() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.screen = Rect::new(0, 0, 80, 24);
        app.preview_area = Rect::new(40, 0, 40, 20);
        assert!(!app.overlay_over_preview());
        let items = app.menu_items_for(Some(Target::Row(0)));
        app.mode = Mode::ContextMenu { items: items.clone(), selected: 0, at: (2, 2) };
        assert!(!app.overlay_over_preview());
        app.mode = Mode::ContextMenu { items, selected: 0, at: (45, 2) };
        assert!(app.overlay_over_preview());
    }

    #[test]
    fn large_centered_popups_count_as_overlays_over_preview() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.screen = Rect::new(0, 0, 100, 30);
        app.preview_area = Rect::new(50, 0, 50, 28);
        app.mode = Mode::Help { page: 0, scroll: 0 };
        assert!(app.overlay_over_preview());
        app.mode = Mode::OpenWithPicker { apps: vec![], selected: 0 };
        assert!(app.overlay_over_preview());
        app.mode = Mode::Trash { items: vec![], selected: 0, marked: HashSet::new() };
        assert!(app.overlay_over_preview());
    }

    // ----- drag and drop -----

    fn drag_ev(col: u16, row: u16) -> MouseEvent {
        ev(MouseEventKind::Drag(MouseButton::Left), col, row, KeyModifiers::NONE)
    }

    fn up(col: u16, row: u16) -> MouseEvent {
        ev(MouseEventKind::Up(MouseButton::Left), col, row, KeyModifiers::NONE)
    }

    fn dnd_app(dir: &tempfile::TempDir) -> App {
        let mut app = test_app(dir);
        app.transfer = TransferClient::unavailable();
        app.screen = Rect::new(0, 0, 80, 24);
        app
    }

    /// Press a.txt (row 1) and drag far enough to start a drag.
    fn start_drag_a(app: &mut App) {
        app.on_mouse(press(3, 1));
        app.on_mouse(drag_ev(4, 1));
        assert!(matches!(app.drag, DragState::Pressed { .. }));
        app.on_mouse(drag_ev(6, 1));
        assert!(matches!(app.drag, DragState::Dragging { .. }));
    }

    #[test]
    fn app_drag_starts_after_two_cells_with_row_payload() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.on_mouse(press(3, 1));
        assert!(matches!(app.drag, DragState::Pressed { row: 1, .. }));
        start_drag_a(&mut app);
        let DragState::Dragging { paths, .. } = &app.drag else { panic!() };
        assert_eq!(paths, &vec![dir.path().join("a.txt")]);
        assert!(app.selected.contains(&dir.path().join("a.txt")));
    }

    #[test]
    fn drag_payload_is_whole_selection_when_row_is_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.selected.insert(dir.path().join("a.txt"));
        app.selected.insert(dir.path().join("b.txt"));
        start_drag_a(&mut app);
        let DragState::Dragging { paths, .. } = &app.drag else { panic!() };
        assert_eq!(paths.len(), 2);
    }

    #[test]
    fn release_without_move_is_click() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.on_mouse(press(3, 2));
        app.on_mouse(up(3, 2));
        assert!(matches!(app.drag, DragState::Idle));
        assert_eq!(app.cursor, 2);
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.is_none());
    }

    #[test]
    fn non_left_buttons_never_start_drags() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.on_mouse(ev(MouseEventKind::Down(MouseButton::Middle), 3, 1, KeyModifiers::NONE));
        app.on_mouse(ev(MouseEventKind::Drag(MouseButton::Middle), 12, 1, KeyModifiers::NONE));
        assert!(matches!(app.drag, DragState::Idle));
        app.on_mouse(rclick(3, 1));
        app.close_menu();
        app.on_mouse(ev(MouseEventKind::Drag(MouseButton::Right), 12, 1, KeyModifiers::NONE));
        assert!(matches!(app.drag, DragState::Idle));
    }

    #[test]
    fn drop_on_dir_row_opens_choice_with_that_dest() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        app.on_mouse(drag_ev(3, 0));
        assert_eq!(app.hover, Some(Target::Row(0)));
        app.on_mouse(up(3, 0));
        assert!(matches!(app.drag, DragState::Idle));
        match &app.mode {
            Mode::DropChoice { paths, dest } => {
                assert_eq!(paths, &vec![dir.path().join("a.txt")]);
                assert_eq!(dest, &dir.path().join("adir"));
            }
            _ => panic!("expected DropChoice"),
        }
    }

    #[test]
    fn cannot_drop_dir_onto_itself() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.on_mouse(press(3, 0));
        app.on_mouse(drag_ev(9, 0));
        assert!(matches!(app.drag, DragState::Dragging { .. }));
        assert_eq!(app.hover, None, "invalid target must not highlight");
        app.on_mouse(up(9, 0));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.as_ref().is_some_and(|s| s.is_error));
    }

    #[test]
    fn drop_on_non_dir_row_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        app.on_mouse(drag_ev(3, 2));
        assert_eq!(app.hover, None);
        app.on_mouse(up(3, 2));
        assert!(matches!(app.mode, Mode::Normal));
        let st = app.status.as_ref().unwrap();
        assert!(st.is_error && st.text.contains("not a folder"), "{}", st.text);
    }

    #[test]
    fn esc_cancels_drag() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        app.on_key(key(KeyCode::Char('q')));
        assert!(!app.should_quit, "other keys are ignored mid-drag");
        assert!(matches!(app.drag, DragState::Dragging { .. }));
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.drag, DragState::Idle));
        app.on_mouse(up(3, 0));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn release_outside_screen_returns_idle() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        app.on_mouse(up(500, 500));
        assert!(matches!(app.drag, DragState::Idle));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.hover, None);
    }

    #[test]
    fn any_button_release_returns_idle_without_acting() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        app.on_mouse(ev(MouseEventKind::Up(MouseButton::Right), 3, 0, KeyModifiers::NONE));
        assert!(matches!(app.drag, DragState::Idle));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn stale_payload_refused_if_path_missing() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        std::fs::remove_file(dir.path().join("a.txt")).unwrap();
        app.on_mouse(drag_ev(3, 0));
        app.on_mouse(up(3, 0));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.tasks_running, 0);
        let st = app.status.as_ref().unwrap();
        assert!(st.is_error && st.text.contains("no longer exists"), "{}", st.text);
    }

    #[test]
    fn payload_removed_while_popup_open_is_refused_on_confirm() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.mode = Mode::DropChoice { paths: vec![dir.path().join("a.txt")], dest: dir.path().join("adir") };
        std::fs::remove_file(dir.path().join("a.txt")).unwrap();
        app.on_key(key(KeyCode::Char('c')));
        assert_eq!(app.tasks_running, 0);
        assert!(app.status.as_ref().is_some_and(|s| s.is_error));
    }

    fn sidebar_app(dir: &tempfile::TempDir) -> App {
        let mut app = dnd_app(dir);
        let mk = |n: &str, p: PathBuf| Bookmark { name: n.into(), path: p, exists: true, is_recents: false, icon: None, disk_percent: None, zfs_dataset: None };
        app.bookmarks.custom = vec![
            mk("one", dir.path().join("adir")),
            mk("two", dir.path().join("adir").join("sub")),
            mk("three", dir.path().to_path_buf()),
        ];
        let base = app.bookmarks.sections.len();
        for k in 0..3 {
            app.hits.push(Rect::new(30, 10 + k as u16, 15, 1), Target::SidebarItem(base + k));
        }
        let recents = app.bookmarks.sections.iter().position(|b| b.is_recents).unwrap();
        app.hits.push(Rect::new(30, 20, 15, 1), Target::SidebarItem(recents));
        app
    }

    #[test]
    fn drop_on_sidebar_bookmark_opens_choice_and_recents_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = sidebar_app(&dir);
        start_drag_a(&mut app);
        app.on_mouse(drag_ev(31, 20));
        assert_eq!(app.hover, None);
        app.on_mouse(up(31, 20));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.as_ref().is_some_and(|s| s.is_error));

        start_drag_a(&mut app);
        app.on_mouse(drag_ev(31, 10));
        assert!(app.hover.is_some());
        app.on_mouse(up(31, 10));
        assert!(matches!(&app.mode, Mode::DropChoice { dest, .. } if dest == &dir.path().join("adir")));
    }

    #[test]
    fn drop_dir_into_its_descendant_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = sidebar_app(&dir);
        std::fs::create_dir(dir.path().join("adir").join("sub")).unwrap();
        app.on_mouse(press(3, 0));
        app.on_mouse(drag_ev(8, 0));
        assert!(matches!(app.drag, DragState::Dragging { .. }));
        app.on_mouse(drag_ev(31, 11));
        assert_eq!(app.hover, None);
        app.on_mouse(up(31, 11));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.as_ref().is_some_and(|s| s.is_error));
    }

    #[test]
    fn trash_zone_is_a_valid_target_only_while_dragging() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.hits.push(Rect::new(60, 0, 8, 1), Target::TrashZone);
        let paths = vec![dir.path().join("a.txt")];
        assert_eq!(app.drop_dest(Some(Target::TrashZone), &paths), Ok(Some(DropDest::Trash)));
        start_drag_a(&mut app);
        app.on_mouse(drag_ev(61, 0));
        assert_eq!(app.hover, Some(Target::TrashZone));
    }

    #[test]
    fn crumb_target_resolves_to_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let app = dnd_app(&dir);
        let paths = vec![dir.path().join("a.txt")];
        let n = crate::ui::chrome::crumb_segments(&app.cwd).len();
        assert_eq!(
            app.drop_dest(Some(Target::Crumb(n - 2)), &paths),
            Ok(Some(DropDest::Dir(dir.path().parent().unwrap().to_path_buf())))
        );
        assert_eq!(app.drop_dest(Some(Target::Crumb(n + 5)), &paths), Ok(None));
    }

    #[test]
    fn move_to_same_directory_is_refused_but_copy_is_queued() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.mode = Mode::DropChoice { paths: vec![dir.path().join("a.txt")], dest: dir.path().to_path_buf() };
        app.on_key(key(KeyCode::Char('m')));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.tasks_running, 0);
        assert!(app.status.as_ref().is_some_and(|s| s.is_error));

        app.mode = Mode::DropChoice { paths: vec![dir.path().join("a.txt")], dest: dir.path().join("adir") };
        app.on_key(key(KeyCode::Char('m')));
        assert_eq!(app.tasks_running, 1);
    }

    #[test]
    fn drop_choice_keys_copy_move_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        let open = |app: &mut App| {
            app.mode = Mode::DropChoice { paths: vec![dir.path().join("a.txt")], dest: dir.path().join("adir") };
        };
        open(&mut app);
        app.on_key(key(KeyCode::Char('c')));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.tasks_running, 1);
        open(&mut app);
        app.on_key(key(KeyCode::Char('m')));
        assert_eq!(app.tasks_running, 2);
        open(&mut app);
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.tasks_running, 2);
        open(&mut app);
        app.on_key(key(KeyCode::Char('z')));
        assert!(matches!(app.mode, Mode::DropChoice { .. }), "unknown keys leave the popup open");
    }

    #[test]
    fn drop_choice_popup_buttons_by_mouse() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.mode = Mode::DropChoice { paths: vec![dir.path().join("a.txt")], dest: dir.path().join("adir") };
        let (_t, _) = draw_app(&mut app, 80, 24);
        let rect = crate::ui::menu::drop_popup_rect(app.screen);
        let find = |app: &App, b: PopupBtn| {
            (rect.x..rect.right())
                .flat_map(|x| (rect.y..rect.bottom()).map(move |y| (x, y)))
                .find(|&(x, y)| app.hits.at(x, y) == Some(Target::PopupButton(b)))
                .unwrap()
        };
        let cancel = find(&app, PopupBtn::Cancel);
        app.on_mouse(press(cancel.0, cancel.1));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.tasks_running, 0);
        app.mode = Mode::DropChoice { paths: vec![dir.path().join("a.txt")], dest: dir.path().join("adir") };
        let (_t, _) = draw_app(&mut app, 80, 24);
        let copy = find(&app, PopupBtn::Copy);
        app.on_mouse(press(copy.0, copy.1));
        assert_eq!(app.tasks_running, 1);
        // A click outside the popup cancels.
        app.mode = Mode::DropChoice { paths: vec![dir.path().join("a.txt")], dest: dir.path().join("adir") };
        let (_t, _) = draw_app(&mut app, 80, 24);
        app.on_mouse(press(0, 23));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.tasks_running, 1);
    }

    #[test]
    fn drop_choice_and_ghost_overlay_intersect_preview() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.preview_area = Rect::new(40, 0, 40, 20);
        app.mode = Mode::DropChoice { paths: vec![dir.path().join("a.txt")], dest: dir.path().join("adir") };
        assert!(app.overlay_over_preview());
        app.preview_area = Rect::new(65, 0, 15, 20);
        assert!(!app.overlay_over_preview());
        app.mode = Mode::Normal;
        app.preview_area = Rect::new(40, 0, 40, 20);
        app.drag = DragState::Dragging { paths: vec![dir.path().join("a.txt")], hover: None };
        app.mouse_pos = (2, 2);
        assert!(!app.overlay_over_preview());
        app.mouse_pos = (45, 2);
        assert!(app.overlay_over_preview());
    }

    #[test]
    fn popup_and_ghost_render_names_as_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        let bad = dir.path().join("a\x1b[31mb\nc.txt");
        app.mode = Mode::DropChoice { paths: vec![bad.clone()], dest: dir.path().join("adir") };
        let (term, _) = draw_app(&mut app, 80, 24);
        for c in term.backend().buffer().content() {
            assert!(!c.symbol().chars().any(|ch| ch.is_control()), "{:?}", c.symbol());
        }
        app.mode = Mode::Normal;
        app.drag = DragState::Dragging { paths: vec![bad], hover: None };
        app.mouse_pos = (10, 5);
        let (term, _) = draw_app(&mut app, 80, 24);
        for c in term.backend().buffer().content() {
            assert!(!c.symbol().chars().any(|ch| ch.is_control()), "{:?}", c.symbol());
        }
    }

    #[test]
    fn trash_zone_appears_while_dragging_and_folder_hover_uses_hover_bg() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fresh_hits_app(&dir);
        app.transfer = TransferClient::unavailable();
        let (_t, _) = draw_app(&mut app, 100, 30);
        assert!(!(0..100).any(|x| app.hits.at(x, 0) == Some(Target::TrashZone)));
        let inner_row = (0..30).find(|&y| app.hits.at(40, y).is_some_and(|t| t == Target::Row(1))).unwrap();
        app.on_mouse(press(40, inner_row));
        app.on_mouse(drag_ev(46, inner_row));
        let (_term, _) = draw_app(&mut app, 100, 30);
        let tz = (0..100).find(|&x| app.hits.at(x, 0) == Some(Target::TrashZone));
        assert!(tz.is_some(), "trash zone appears while dragging");
        // Hover the folder row: highlighted with hover_bg.
        let dir_row = (0..30).find(|&y| app.hits.at(40, y).is_some_and(|t| t == Target::Row(0))).unwrap();
        app.on_mouse(drag_ev(40, dir_row));
        let (term, _) = draw_app(&mut app, 100, 30);
        assert_eq!(term.backend().buffer()[(40, dir_row)].bg, app.theme.hover_bg);
    }

    #[test]
    fn reorder_custom_bookmark_moves_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = sidebar_app(&dir);
        let base = app.bookmarks.sections.len();
        app.on_mouse(press(31, 10));
        app.on_mouse(drag_ev(31, 11));
        assert!(matches!(app.drag, DragState::Idle), "one cell is below the threshold");
        app.on_mouse(drag_ev(33, 11));
        assert!(matches!(app.drag, DragState::Bookmark { from: 0, .. }));
        app.on_mouse(drag_ev(33, 12));
        assert_eq!(app.hover, Some(Target::SidebarItem(base + 2)));
        app.on_mouse(up(33, 12));
        let names: Vec<_> = app.bookmarks.custom.iter().map(|b| b.name.clone()).collect();
        assert_eq!(names, ["two", "three", "one"]);
        assert!(matches!(app.drag, DragState::Idle));
    }

    #[test]
    fn dragging_a_section_bookmark_does_not_reorder() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = sidebar_app(&dir);
        app.hits.push(Rect::new(30, 5, 15, 1), Target::SidebarItem(0));
        app.on_mouse(press(31, 5));
        app.on_mouse(drag_ev(35, 5));
        assert!(matches!(app.drag, DragState::Idle));
    }

    #[test]
    fn drag_motion_redraws_are_throttled() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        let mut dirty = 0;
        for i in 0..2000u16 {
            app.needs_redraw = false;
            app.on_mouse(drag_ev(7 + (i % 40), 1 + (i % 3)));
            if app.needs_redraw {
                dirty += 1;
            }
        }
        assert!(dirty < 100, "{dirty} redraws for 2000 motions");
    }

    #[test]
    fn reload_listing_closes_context_menu() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(rclick(3, 2));
        assert!(matches!(app.mode, Mode::ContextMenu { .. }));
        app.reload_listing();
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn menu_selection_is_clamped_to_visible_items_on_short_screens() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_mouse(rclick(3, 1));
        app.screen = Rect::new(0, 0, 80, 5);
        let n = menu_state(&app).0.len();
        assert!(n > 3);
        for _ in 0..20 {
            app.on_key(key(KeyCode::Char('j')));
        }
        // 5 rows: popup height 5, inner 3 rows, last selectable index 2.
        assert_eq!(menu_state(&app).1, 2);
    }

    #[test]
    fn moved_during_drag_cancels_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        app.on_mouse(ev(MouseEventKind::Moved, 3, 0, KeyModifiers::NONE));
        assert!(matches!(app.drag, DragState::Idle));
        assert_eq!(app.hover, None);
        app.on_mouse(up(3, 0));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn down_during_drag_resets_it_and_is_handled_as_a_click() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        app.on_mouse(press(3, 2));
        assert_eq!(app.cursor, 2, "the click was processed");
        assert!(matches!(app.drag, DragState::Pressed { row: 2, .. }));
        app.on_mouse(up(3, 2));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.is_none(), "no stray drop");
    }

    #[test]
    fn double_click_into_folder_does_not_arm_a_drag() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        std::fs::write(dir.path().join("adir").join("inner.txt"), b"x").unwrap();
        app.on_mouse(press(3, 0));
        app.on_mouse(up(3, 0));
        app.on_mouse(press(3, 0));
        assert_eq!(app.cwd, dir.path().join("adir"));
        assert!(matches!(app.drag, DragState::Idle));
        app.on_mouse(drag_ev(9, 0));
        assert!(matches!(app.drag, DragState::Idle));
    }

    #[test]
    fn drop_checked_opens_popup_or_reports_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        let paths = vec![dir.path().join("a.txt")];
        let dest = dir.path().join("adir");
        app.tasks_running = 2;
        app.bg_tx.send(BgMsg::DropChecked { paths: paths.clone(), dest: dest.clone(), result: Ok(()) }).unwrap();
        app.poll_background();
        assert!(matches!(&app.mode, Mode::DropChoice { dest: d, .. } if d == &dest));
        assert_eq!(app.tasks_running, 1);
        app.mode = Mode::Normal;
        app.bg_tx.send(BgMsg::DropChecked { paths, dest, result: Err("gone".into()) }).unwrap();
        app.poll_background();
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.as_ref().is_some_and(|s| s.is_error && s.text == "gone"));
        assert_eq!(app.tasks_running, 0);
    }

    #[test]
    fn stale_drop_and_zfs_results_cancel_with_status() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        let paths = vec![dir.path().join("a.txt")];
        let dest = dir.path().join("adir");
        // Not in Normal mode: live status clears, "drop cancelled" shown.
        app.set_live("checking 2000 items...".to_string());
        app.mode = Mode::Help { page: 0, scroll: 0 };
        app.bg_tx.send(BgMsg::DropChecked { paths: paths.clone(), dest: dest.clone(), result: Ok(()) }).unwrap();
        app.poll_background();
        assert!(app.status.as_ref().is_some_and(|s| s.text == "drop cancelled" && !s.live));
        assert!(matches!(app.mode, Mode::Help { .. }));
        // During a drag: no popup under the drag.
        app.mode = Mode::Normal;
        app.drag = DragState::Dragging { paths: paths.clone(), hover: None };
        app.bg_tx.send(BgMsg::DropChecked { paths, dest, result: Ok(()) }).unwrap();
        app.poll_background();
        assert!(matches!(app.mode, Mode::Normal));
        app.bg_tx.send(BgMsg::ZfsListed(Ok(vec!["tank".to_string()]))).unwrap();
        app.poll_background();
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.as_ref().is_some_and(|s| s.text == "pool list cancelled"));
    }

    #[test]
    fn ghost_rect_uses_cell_width() {
        let area = Rect::new(0, 0, 80, 24);
        let r = crate::ui::menu::ghost_rect("\u{4e2d}\u{6587}", (5, 5), area);
        assert_eq!(r.width, 6);
    }

    #[test]
    fn paste_in_normal_opens_drop_choice_into_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        let src = tempfile::tempdir().unwrap();
        let f = src.path().join("my file.txt");
        std::fs::write(&f, b"x").unwrap();
        let uri = format!("file://{}", f.to_string_lossy().replace(' ', "%20"));
        app.on_paste(format!("{uri}\n/definitely/not/here\n"));
        match &app.mode {
            Mode::DropChoice { paths, dest } => {
                assert_eq!(paths, &vec![f]);
                assert_eq!(dest, &dir.path().to_path_buf());
            }
            _ => panic!("expected DropChoice"),
        }
    }

    #[test]
    fn paste_of_nonexistent_paths_shows_status_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.on_paste("/definitely/not/here\n/nor/here".to_string());
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.status.is_some());
    }

    #[test]
    fn paste_in_prompt_inserts_single_line() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        app.mode = Mode::Prompt(PromptKind::Mkdir, Input::from("ab".to_string()));
        app.on_paste("x\ny\r\nz\u{7}\0w".to_string());
        match &app.mode {
            Mode::Prompt(_, i) => {
                assert_eq!(i.text, "abxyzw");
                assert_eq!(i.cursor, 6);
            }
            _ => panic!("expected Prompt"),
        }
        app.mode = Mode::GotoPath(Input::default());
        app.on_paste("/a\n/b".to_string());
        assert!(matches!(&app.mode, Mode::GotoPath(i) if i.text == "/a/b"));
        app.mode = Mode::Search;
        app.on_paste("foo\nbar".to_string());
        assert_eq!(app.filter, "foobar");
    }

    #[test]
    fn paste_of_10000_lines_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        let text: String = (0..10_000).map(|i| format!("/nope/{i}\n")).collect();
        app.on_paste(text.clone());
        assert!(matches!(app.mode, Mode::Normal));
        app.mode = Mode::Prompt(PromptKind::Mkdir, Input::default());
        app.on_paste(text);
        match &app.mode {
            Mode::Prompt(_, i) => assert!(i.text.chars().count() <= 4096),
            _ => panic!(),
        }
        app.mode = Mode::Help { page: 0, scroll: 0 };
        app.on_paste("/x".to_string());
        assert!(matches!(app.mode, Mode::Help { .. }));
    }

    #[test]
    fn paste_during_drag_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = dnd_app(&dir);
        start_drag_a(&mut app);
        app.on_paste(dir.path().join("b.txt").to_string_lossy().into_owned());
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.drag.is_active());
    }

    // ----- rubber band and dividers -----

    fn band_app(dir: &tempfile::TempDir) -> App {
        let mut app = dnd_app(dir);
        // Blank space below the four rows (y 0..3), pushed under them.
        let mut hits = HitMap::default();
        hits.push(Rect::new(0, 0, 20, 20), Target::ListBlank);
        for i in 0..app.visible_entries().len() {
            hits.push(Rect::new(0, i as u16, 20, 1), Target::Row(i));
        }
        app.hits = hits;
        app
    }

    fn sel_names(app: &App) -> Vec<String> {
        let mut v: Vec<String> = app.selected.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    fn ctrl_press(col: u16, row: u16) -> MouseEvent {
        ev(MouseEventKind::Down(MouseButton::Left), col, row, KeyModifiers::CONTROL)
    }

    #[test]
    fn blank_press_release_without_movement_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = band_app(&dir);
        app.selected.insert(dir.path().join("a.txt"));
        let cursor = app.cursor;
        app.on_mouse(press(5, 10));
        assert!(matches!(app.drag, DragState::Idle));
        app.on_mouse(drag_ev(5, 9));
        assert!(matches!(app.drag, DragState::Idle), "one cell is below the threshold");
        app.on_mouse(up(5, 9));
        assert_eq!(sel_names(&app), vec!["a.txt"]);
        assert_eq!(app.cursor, cursor);
    }

    #[test]
    fn plain_band_replaces_selection_with_intersecting_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = band_app(&dir);
        app.selected.insert(dir.path().join("a.txt"));
        app.on_mouse(press(5, 10));
        app.on_mouse(drag_ev(5, 2));
        assert!(matches!(app.drag, DragState::Band { .. }));
        assert_eq!(sel_names(&app), vec!["b.txt", "c.txt"]);
        app.on_mouse(up(5, 2));
        assert!(matches!(app.drag, DragState::Idle));
        assert_eq!(sel_names(&app), vec!["b.txt", "c.txt"]);
    }

    #[test]
    fn ctrl_band_adds_to_existing_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = band_app(&dir);
        app.selected.insert(dir.path().join("a.txt"));
        app.on_mouse(ctrl_press(5, 10));
        app.on_mouse(drag_ev(5, 3));
        assert_eq!(sel_names(&app), vec!["a.txt", "c.txt"]);
    }

    #[test]
    fn band_in_empty_dir_selects_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = band_app(&dir);
        app.hits.clear();
        app.hits.push(Rect::new(0, 0, 20, 20), Target::ListBlank);
        app.on_mouse(press(5, 10));
        app.on_mouse(drag_ev(5, 2));
        assert!(matches!(app.drag, DragState::Band { .. }));
        assert!(app.selected.is_empty());
    }

    #[test]
    fn esc_cancels_band_and_restores_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = band_app(&dir);
        app.selected.insert(dir.path().join("a.txt"));
        app.on_mouse(press(5, 10));
        app.on_mouse(drag_ev(5, 2));
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.drag, DragState::Idle));
        assert_eq!(sel_names(&app), vec!["a.txt"]);
    }

    #[test]
    fn ctrl_c_cancels_gestures_and_menu_without_quitting() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = band_app(&dir);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        app.selected.insert(dir.path().join("a.txt"));
        app.on_mouse(press(5, 10));
        app.on_mouse(drag_ev(5, 2));
        assert!(matches!(app.drag, DragState::Band { .. }));
        assert!(matches!(app.on_key(ctrl_c), Action::None));
        assert!(matches!(app.drag, DragState::Idle));
        assert_eq!(sel_names(&app), vec!["a.txt"]);
        assert!(!app.should_quit);
        let items = app.menu_items_for(Some(Target::Row(0)));
        app.mode = Mode::ContextMenu { items, selected: 0, at: (2, 2) };
        assert!(matches!(app.on_key(ctrl_c), Action::None));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(!app.should_quit);
        assert!(matches!(app.on_key(ctrl_c), Action::Quit));
    }

    #[test]
    fn lost_release_cancels_band() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = band_app(&dir);
        app.on_mouse(press(5, 10));
        app.on_mouse(drag_ev(5, 2));
        assert!(!app.selected.is_empty());
        app.on_mouse(ev(MouseEventKind::Moved, 5, 3, KeyModifiers::NONE));
        assert!(matches!(app.drag, DragState::Idle));
        assert!(app.selected.is_empty());
    }

    fn resize_app(dir: &tempfile::TempDir) -> App {
        let mut app = dnd_app(dir);
        app.hits.push(Rect::new(18, 0, 1, 24), Target::Divider(Divider::Sidebar));
        app.config.ui.layout_mode = crate::config::LayoutMode::Left;
        app
    }

    #[test]
    fn divider_drag_updates_percent_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = resize_app(&dir);
        app.on_mouse(press(18, 5));
        assert!(matches!(app.drag, DragState::Resize { which: Divider::Sidebar }));
        app.on_mouse(drag_ev(30, 5));
        assert_eq!(app.config.ui.sidebar_width_pct, 38);
        app.on_mouse(drag_ev(0, 5));
        assert_eq!(app.config.ui.sidebar_width_pct, 10);
        app.on_mouse(drag_ev(79, 5));
        assert_eq!(app.config.ui.sidebar_width_pct, 60);
        app.on_mouse(up(79, 5));
        assert!(matches!(app.drag, DragState::Idle));
        assert_eq!(app.config.ui.sidebar_width_pct, 60);
    }

    #[test]
    fn esc_and_lost_release_restore_resize_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = resize_app(&dir);
        app.on_mouse(press(18, 5));
        app.on_mouse(drag_ev(40, 5));
        assert_ne!(app.config.ui.sidebar_width_pct, 18);
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.config.ui.sidebar_width_pct, 18);
        assert!(matches!(app.drag, DragState::Idle));
        app.on_mouse(press(18, 5));
        app.on_mouse(drag_ev(40, 5));
        app.on_mouse(ev(MouseEventKind::Moved, 41, 5, KeyModifiers::NONE));
        assert_eq!(app.config.ui.sidebar_width_pct, 18);
        assert!(matches!(app.drag, DragState::Idle));
    }

    #[test]
    fn paste_is_ignored_during_band_and_resize() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = resize_app(&dir);
        app.drag = DragState::Resize { which: Divider::Sidebar };
        app.on_paste(dir.path().join("a.txt").display().to_string());
        assert!(matches!(app.mode, Mode::Normal));
        app.drag = DragState::Band { anchor: (1, 1) };
        app.on_paste(dir.path().join("a.txt").display().to_string());
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn resizing_hides_the_image_preview() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = resize_app(&dir);
        app.preview_area = Rect::new(40, 0, 40, 20);
        assert!(!app.overlay_over_preview());
        app.drag = DragState::Resize { which: Divider::Sidebar };
        assert!(app.overlay_over_preview());
    }

    // ---- ZFS eject and import ----

    use crate::core::zfs::tests::FakeRunner;
    use std::sync::Arc;

    fn zfs_bm(dataset: Option<&str>, name: &str, dir: &tempfile::TempDir) -> Bookmark {
        Bookmark {
            name: name.into(),
            path: dir.path().to_path_buf(),
            exists: true,
            is_recents: false,
            icon: None,
            disk_percent: None,
            zfs_dataset: dataset.map(str::to_string),
        }
    }

    /// App with one ZFS device (and one plain device) in the sidebar, the
    /// sidebar focused on the first, and a fake runner.
    fn zfs_app(dir: &tempfile::TempDir, runner: Arc<FakeRunner>) -> App {
        let mut app = dnd_app(dir);
        app.zfs_runner = runner;
        app.bookmarks.devices = vec![zfs_bm(Some("tank/media"), "tank media", dir), zfs_bm(None, "usb", dir)];
        app.sidebar_focused = true;
        app.sidebar_cursor = app.bookmarks.sections.len() + app.bookmarks.custom.len();
        app
    }

    fn wait_bg(app: &mut App) {
        for _ in 0..200 {
            app.poll_background();
            if app.status.as_ref().is_some_and(|s| !s.live) || matches!(app.mode, Mode::ZfsImportPicker { .. }) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("background result never arrived");
    }

    #[test]
    fn eject_route_by_fstype() {
        let dir = tempfile::tempdir().unwrap();
        let none = HashSet::new();
        assert_eq!(eject_route(&zfs_bm(Some("tank/media"), "a", &dir), &none), EjectRoute::Zfs("tank".to_string()));
        assert_eq!(eject_route(&zfs_bm(None, "a", &dir), &none), EjectRoute::Gio);
        assert_eq!(eject_route(&zfs_bm(Some("-bad/x"), "a", &dir), &none), EjectRoute::Gio);
    }

    #[test]
    fn mixed_system_pool_is_hidden_and_eject_refused() {
        let dir = tempfile::tempdir().unwrap();
        let content = "rpool/ROOT / zfs rw 0 0\nrpool/data /data zfs rw 0 0\n";
        assert!(crate::core::mounts::system_zfs_pools_from(content).contains("rpool"));
        let sys = crate::core::mounts::system_zfs_pools_from(content);
        let bm = zfs_bm(Some("rpool/data"), "data", &dir);
        assert_eq!(eject_route(&bm, &sys), EjectRoute::Refused("rpool".to_string()));
        assert!(system_pool_message("rpool").contains("backs the running system"));
    }

    #[test]
    fn e_on_zfs_device_opens_confirm_without_running_anything() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok(""));
        let mut app = zfs_app(&dir, r.clone());
        app.on_key(key(KeyCode::Char('E')));
        assert!(matches!(&app.mode, Mode::ConfirmZfsExport { pool } if pool == "tank"));
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn confirm_exports_in_background_and_reports() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok(""));
        let mut app = zfs_app(&dir, r.clone());
        app.on_key(key(KeyCode::Char('E')));
        app.on_key(key(KeyCode::Char('y')));
        assert!(matches!(app.mode, Mode::Normal));
        wait_bg(&mut app);
        assert_eq!(*r.calls.lock().unwrap(), vec![vec!["export".to_string(), "tank".to_string()]]);
        let st = app.status.as_ref().unwrap();
        assert!(!st.is_error);
        assert_eq!(st.text, "exported pool tank, safe to unplug");
    }

    #[test]
    fn enter_also_confirms() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok(""));
        let mut app = zfs_app(&dir, r.clone());
        app.on_key(key(KeyCode::Char('E')));
        app.on_key(key(KeyCode::Enter));
        wait_bg(&mut app);
        assert_eq!(r.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn cancel_keys_never_run_anything() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok(""));
        let mut app = zfs_app(&dir, r.clone());
        for k in [KeyCode::Char('n'), KeyCode::Esc] {
            app.on_key(key(KeyCode::Char('E')));
            app.on_key(key(k));
            assert!(matches!(app.mode, Mode::Normal));
        }
        app.on_key(key(KeyCode::Char('E')));
        app.on_key(key(KeyCode::Char('x')));
        assert!(matches!(app.mode, Mode::ConfirmZfsExport { .. }), "unknown keys leave it open");
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn export_failure_shows_first_stderr_line() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::failed(1, "cannot export 'tank': pool is busy\nsecond\n"));
        let mut app = zfs_app(&dir, r);
        app.on_key(key(KeyCode::Char('E')));
        app.on_key(key(KeyCode::Char('y')));
        wait_bg(&mut app);
        let st = app.status.as_ref().unwrap();
        assert!(st.is_error);
        assert_eq!(st.text, "cannot export 'tank': pool is busy");
    }

    #[test]
    fn missing_zfs_reports_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::new(Err("zfs not installed".into())));
        let mut app = zfs_app(&dir, r);
        app.on_key(key(KeyCode::Char('E')));
        app.on_key(key(KeyCode::Char('y')));
        wait_bg(&mut app);
        assert_eq!(app.status.as_ref().unwrap().text, "zfs not installed");
    }

    #[test]
    fn confirm_popup_buttons_by_mouse() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok(""));
        let mut app = zfs_app(&dir, r.clone());
        let find = |app: &App, b: PopupBtn| {
            let rect = crate::ui::menu::zfs_confirm_rect(app.screen);
            (rect.x..rect.right())
                .flat_map(|x| (rect.y..rect.bottom()).map(move |y| (x, y)))
                .find(|&(x, y)| app.hits.at(x, y) == Some(Target::PopupButton(b)))
                .unwrap()
        };
        app.mode = Mode::ConfirmZfsExport { pool: "tank".into() };
        let _ = draw_app(&mut app, 80, 24);
        let cancel = find(&app, PopupBtn::Cancel);
        app.on_mouse(press(cancel.0, cancel.1));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(r.calls.lock().unwrap().is_empty());
        app.mode = Mode::ConfirmZfsExport { pool: "tank".into() };
        let _ = draw_app(&mut app, 80, 24);
        let ok = find(&app, PopupBtn::Confirm);
        app.on_mouse(press(ok.0, ok.1));
        wait_bg(&mut app);
        assert_eq!(r.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn context_menu_on_sidebar_device_offers_eject() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = zfs_app(&dir, Arc::new(FakeRunner::ok("")));
        let idx = app.bookmarks.sections.len() + app.bookmarks.custom.len();
        app.hits.push(Rect::new(30, 10, 15, 1), Target::SidebarItem(idx));
        app.sidebar_focused = false;
        app.on_mouse(rclick(31, 10));
        let (items, _, _) = menu_state(&app);
        assert_eq!(items, vec![MenuAction::Eject]);
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(&app.mode, Mode::ConfirmZfsExport { pool } if pool == "tank"));
    }

    #[test]
    fn eject_from_menu_targets_the_device_captured_at_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = zfs_app(&dir, Arc::new(FakeRunner::ok("")));
        app.bookmarks.devices[0].path = dir.path().join("d0");
        app.bookmarks.devices[1].path = dir.path().join("d1");
        let idx = app.bookmarks.sections.len() + app.bookmarks.custom.len();
        app.hits.push(Rect::new(30, 10, 15, 1), Target::SidebarItem(idx));
        app.sidebar_focused = false;
        app.on_mouse(rclick(31, 10));
        // A mounts poll removes the first device: index idx now names "usb".
        app.bookmarks.devices.remove(0);
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.mode, Mode::Normal), "the removed ZFS device must not be confirmed, nor usb ejected");
        assert_eq!(app.status.as_ref().unwrap().text, "device is no longer present");
    }

    #[test]
    fn import_lists_then_picker_navigates_and_imports() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok("   pool: tank\n     id: 1\n   pool: backup\n"));
        let mut app = zfs_app(&dir, r.clone());
        app.on_key(key(KeyCode::Char('I')));
        wait_bg(&mut app);
        assert!(matches!(&app.mode, Mode::ZfsImportPicker { pools, selected: 0 } if pools == &vec!["tank".to_string(), "backup".to_string()]));
        app.on_key(key(KeyCode::Char('j')));
        app.on_key(key(KeyCode::Char('j')));
        assert!(matches!(&app.mode, Mode::ZfsImportPicker { selected: 1, .. }));
        app.on_key(key(KeyCode::Char('k')));
        app.on_key(key(KeyCode::Down));
        app.status = None;
        app.on_key(key(KeyCode::Enter));
        // Enter opens a confirmation; nothing runs until it is accepted.
        let altroot = crate::core::zfs::default_altroot().unwrap();
        assert!(matches!(&app.mode, Mode::ConfirmZfsImport { pool, altroot: a } if pool == "backup" && *a == altroot));
        assert_eq!(r.calls.lock().unwrap().len(), 1, "only the listing ran");
        app.on_key(key(KeyCode::Char('y')));
        assert!(matches!(app.mode, Mode::Normal));
        wait_bg(&mut app);
        let calls = r.calls.lock().unwrap().clone();
        assert_eq!(calls[0], vec!["import".to_string()]);
        assert_eq!(
            calls[1],
            vec![
                "import".to_string(),
                "-R".to_string(),
                altroot.to_str().unwrap().to_string(),
                "-o".to_string(),
                "mntopts=nosuid,nodev".to_string(),
                "backup".to_string()
            ]
        );
        assert_eq!(app.status.as_ref().unwrap().text, "imported pool backup");
    }

    #[test]
    fn import_confirmation_cancel_runs_nothing_and_names_pool_and_altroot() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok(""));
        let mut app = zfs_app(&dir, r.clone());
        app.mode = Mode::ZfsImportPicker { pools: vec!["tank".into()], selected: 0 };
        app.on_key(key(KeyCode::Enter));
        let (term, _) = draw_app(&mut app, 100, 30);
        let screen: String = term.backend().buffer().content.iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("Import pool 'tank'?"));
        assert!(screen.contains("nosuid and nodev"));
        assert!(screen.contains("/run/media/"));
        for k in [KeyCode::Esc, KeyCode::Char('n')] {
            app.mode = Mode::ConfirmZfsImport { pool: "tank".into(), altroot: crate::core::zfs::default_altroot().unwrap() };
            app.on_key(key(k));
            assert!(matches!(app.mode, Mode::Normal));
        }
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn enter_does_not_confirm_zfs_import() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok(""));
        let mut app = zfs_app(&dir, r.clone());
        app.mode = Mode::ConfirmZfsImport { pool: "tank".into(), altroot: crate::core::zfs::default_altroot().unwrap() };
        app.on_key(key(KeyCode::Enter));
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.mode, Mode::ConfirmZfsImport { .. }));
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn import_with_nothing_importable_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = zfs_app(&dir, Arc::new(FakeRunner::ok("")));
        app.on_key(key(KeyCode::Char('I')));
        wait_bg(&mut app);
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.status.as_ref().unwrap().text, "no importable ZFS pools");
    }

    #[test]
    fn import_failure_is_an_error_and_picker_escape_closes() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = zfs_app(&dir, Arc::new(FakeRunner::failed(127, "")));
        app.on_key(key(KeyCode::Char('I')));
        wait_bg(&mut app);
        assert!(app.status.as_ref().is_some_and(|s| s.is_error && s.text == "not authorized"));
        app.mode = Mode::ZfsImportPicker { pools: vec!["tank".into()], selected: 0 };
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn import_key_needs_sidebar_focus() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok("pool: tank\n"));
        let mut app = zfs_app(&dir, r.clone());
        app.sidebar_focused = false;
        app.on_key(key(KeyCode::Char('I')));
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn picker_rows_are_clickable() {
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::new(FakeRunner::ok(""));
        let mut app = zfs_app(&dir, r.clone());
        app.mode = Mode::ZfsImportPicker { pools: vec!["tank".into(), "backup".into()], selected: 0 };
        let _ = draw_app(&mut app, 80, 24);
        let pos = (0..80u16)
            .flat_map(|x| (0..24u16).map(move |y| (x, y)))
            .find(|&(x, y)| app.hits.at(x, y) == Some(Target::PickerItem(1)))
            .unwrap();
        app.on_mouse(press(pos.0, pos.1));
        assert!(matches!(&app.mode, Mode::ConfirmZfsImport { pool, .. } if pool == "backup"));
        assert!(r.calls.lock().unwrap().is_empty());
        let _ = draw_app(&mut app, 80, 24);
        let ok = (0..80u16)
            .flat_map(|x| (0..24u16).map(move |y| (x, y)))
            .find(|&(x, y)| app.hits.at(x, y) == Some(Target::PopupButton(PopupBtn::Confirm)))
            .unwrap();
        app.on_mouse(press(ok.0, ok.1));
        wait_bg(&mut app);
        let call = r.calls.lock().unwrap()[0].clone();
        assert_eq!(call[0], "import");
        assert_eq!(call[1], "-R");
        assert_eq!(call.last().unwrap(), "backup");
    }

    // ----- paged help -----
    fn help_app(dir: &tempfile::TempDir) -> App {
        let mut app = test_app(dir);
        app.screen = Rect::new(0, 0, 100, 30);
        app.mode = Mode::Help { page: 0, scroll: 0 };
        app
    }

    fn help_state(app: &App) -> (usize, usize) {
        match app.mode {
            Mode::Help { page, scroll } => (page, scroll),
            _ => panic!("help is not open"),
        }
    }

    #[test]
    fn help_closes_on_esc_q_and_question_mark_only() {
        for close in [KeyCode::Esc, KeyCode::Char('q'), KeyCode::Char('?')] {
            let dir = tempfile::tempdir().unwrap();
            let mut app = help_app(&dir);
            app.on_key(key(close));
            assert!(matches!(app.mode, Mode::Normal), "{close:?} must close help");
            assert!(!app.should_quit, "q closes help, it does not quit");
        }
        let dir = tempfile::tempdir().unwrap();
        let mut app = help_app(&dir);
        for k in [KeyCode::Char('x'), KeyCode::Char('d'), KeyCode::Enter, KeyCode::Char(' '), KeyCode::F(5), KeyCode::Char('9')] {
            app.on_key(key(k));
            assert!(matches!(app.mode, Mode::Help { .. }), "{k:?} must not close help");
        }
    }

    #[test]
    fn help_page_switching_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = help_app(&dir);
        app.on_key(key(KeyCode::Right));
        assert_eq!(help_state(&app).0, 1);
        app.on_key(key(KeyCode::Char('l')));
        assert_eq!(help_state(&app).0, 2);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(help_state(&app).0, 3);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(help_state(&app).0, 0, "Tab wraps");
        app.on_key(key(KeyCode::BackTab));
        assert_eq!(help_state(&app).0, 3);
        app.on_key(key(KeyCode::Left));
        app.on_key(key(KeyCode::Char('h')));
        assert_eq!(help_state(&app).0, 1);
        for (c, want) in [('1', 0), ('2', 1), ('3', 2), ('4', 3)] {
            app.on_key(key(KeyCode::Char(c)));
            assert_eq!(help_state(&app).0, want);
        }
        app.on_key(key(KeyCode::Char('5')));
        assert_eq!(help_state(&app).0, 3, "5 is not a page");
    }

    #[test]
    fn help_scroll_clamps_and_resets_on_page_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = help_app(&dir);
        app.screen = Rect::new(0, 0, 40, 14);
        let max = crate::ui::help::max_scroll(0, app.screen);
        assert!(max > 0, "page 1 is taller than a 40x14 popup");
        app.on_key(key(KeyCode::Up));
        assert_eq!(help_state(&app).1, 0);
        for _ in 0..500 {
            app.on_key(key(KeyCode::Char('j')));
        }
        assert_eq!(help_state(&app).1, max);
        app.on_key(key(KeyCode::PageUp));
        assert!(help_state(&app).1 < max);
        for _ in 0..50 {
            app.on_key(key(KeyCode::PageDown));
        }
        assert_eq!(help_state(&app).1, max);
        for _ in 0..500 {
            app.on_key(key(KeyCode::Char('k')));
        }
        assert_eq!(help_state(&app).1, 0);
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Right));
        assert_eq!(help_state(&app), (1, 0));
    }

    #[test]
    fn help_survives_tiny_terminals_on_every_page() {
        for (w, h) in [(80u16, 24u16), (40, 14), (20, 6), (10, 3), (3, 2), (1, 1)] {
            for page in 0..crate::ui::help::PAGE_COUNT {
                for scroll in [0usize, 5, 10_000] {
                    let dir = tempfile::tempdir().unwrap();
                    let mut app = help_app(&dir);
                    app.mode = Mode::Help { page, scroll };
                    let _ = draw_app(&mut app, w, h);
                    let area = Rect::new(0, 0, w, h);
                    assert!(crate::ui::help::max_scroll(page, area) < 10_000);
                }
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut app = help_app(&dir);
        app.screen = Rect::new(0, 0, 20, 6);
        for _ in 0..400 {
            app.on_key(key(KeyCode::Char('j')));
        }
        assert_eq!(help_state(&app).1, crate::ui::help::max_scroll(0, app.screen));
    }

    #[test]
    fn clicking_a_help_tab_switches_page_and_outside_click_keeps_help() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = help_app(&dir);
        let _ = draw_app(&mut app, 100, 30);
        for want in 0..crate::ui::help::PAGE_COUNT {
            let r = app.hits.rect_of(Target::HelpTab(want)).expect("tab recorded");
            app.on_mouse(press(r.x, r.y));
            assert_eq!(help_state(&app).0, want);
            let _ = draw_app(&mut app, 100, 30);
        }
        app.on_mouse(press(0, 0));
        assert!(matches!(app.mode, Mode::Help { .. }), "modal: outside click keeps help open");
    }

    #[test]
    fn help_wheel_scrolls() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = help_app(&dir);
        app.screen = Rect::new(0, 0, 40, 14);
        app.on_mouse(ev(MouseEventKind::ScrollDown, 20, 7, KeyModifiers::NONE));
        assert!(help_state(&app).1 > 0);
        app.on_mouse(ev(MouseEventKind::ScrollUp, 20, 7, KeyModifiers::NONE));
        assert_eq!(help_state(&app).1, 0);
        app.on_mouse(ev(MouseEventKind::ScrollUp, 20, 7, KeyModifiers::NONE));
        assert_eq!(help_state(&app).1, 0);
    }

    #[test]
    fn question_mark_opens_help_on_page_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.on_key(key(KeyCode::Char('?')));
        assert_eq!(help_state(&app), (0, 0));
    }
}
