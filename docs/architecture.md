# Architecture

fim is a single Rust binary (`src/main.rs`) built on ratatui and crossterm.
The UI thread only draws and handles keys. Anything that can block (a
subprocess, `statvfs` on a stalled mount, a daemon query) runs on a short
lived thread and reports back over a channel.

## Module Map

```
src/
  main.rs       terminal setup, event loop, graphics sync, foreground programs
  app.rs        App state, Mode enum, Action enum, key and mouse handling
  mouse.rs      double-click tracker, drag state and threshold, drop payload checks, paste parsing
  startup.rs    command-line path and file:// URI resolution
  ui/           ratatui drawing and the hit-map (hit.rs), no other state
  core/         domain logic: entries, listings, mounts, transfers, bookmarks
  fs/           filesystem and OS helpers: ops, trash, MIME, XDG, .desktop apps
  preview/      background preview renderer, one module per content kind
  theme/        Theme palette and its loaders
  config/       Config structs and config.toml loading
```

### main.rs

Parses `--version` and `--help`, resolves command-line paths with
`startup::parse_args` (an unknown option exits with status 2), installs a
panic hook that leaves raw mode and the alternate screen, loads the config and
XDG dirs, builds `App`, applies the start plan with `App::apply_start`, then
runs the loop in `run()`.

`startup.rs` turns each argument (plain path or `file://` URI) into a
`StartTarget`: a canonicalized directory, or a regular file's parent plus the
file name to focus. The first usable argument wins, at most 16 are looked at,
and unusable ones become status-bar notices.

### Opening from other apps

`packaging/fim-filemanager1` is a separate Python process, not part of the
Rust binary. D-Bus activation (`org.freedesktop.FileManager1.service`) starts
it when an app calls `ShowFolders`, `ShowItems` or `ShowItemProperties` on the
session bus. For each validated URI it runs `xdg-terminal-exec fim <path>`
and exits after 30 s without calls. The desktop entry (`MimeType=inode/directory;`,
`Exec=fim %U`) covers `xdg-open` on folders.

Setup enables the alternate screen, mouse capture and bracketed paste;
restore and the panic hook undo all three.

The loop is dirty-flag driven. Each turn calls `poll_preview`,
`poll_background`, `expire_status`, `tick_drag`, `maybe_poll_job_status` and
`maybe_poll_mounts` on `App`; anything that changed sets `App::needs_redraw`
(through `mark_dirty`). A frame is drawn and `sync_preview_graphics` runs only
when that flag is set. The turn then waits in `event::poll` for
`App::next_deadline`: the time to the next due timer (mount, MTP and job polls,
status expiry), 50 ms while a background result is outstanding, 16 ms during a
drag animation, never longer than 5 s. An idle fim therefore wakes a few times
a minute (see [performance.md](performance.md)).

After the first event of a turn the loop drains what is already queued. Only
the newest pointer move or drag is kept, so a burst of motion costs one
handler call and one redraw. The drain stops after `DRAIN_BUDGET` (8 ms) and
leaves the rest queued, so a flood of key presses (an unbracketed paste) cannot
starve drawing. `Event::Key` and `Event::Paste` always mark the screen dirty;
`Event::Mouse` is handled by `App::on_mouse`, which marks dirty only when the
hovered target, a highlight or the drag ghost changed.

`sync_preview_graphics` writes real Kitty or Sixel image bytes straight to the
terminal at `app.preview_area` plus one cell (inside the border), bypassing
ratatui's buffer. It only writes when the focused path or the pane rectangle
changed, and it clears the previous image first. In disks layout it treats the
preview as absent. The reasoning is in [terminal-graphics.md](terminal-graphics.md).

`run_foreground` handles `Action::RunForeground`: it restores the terminal,
runs the program with `Command::status()`, rebuilds the terminal, clears it
and forgets the shown graphic.

### app.rs

Owns all state: current directory and listing, cursor, selection, clipboard,
sidebar, config, `Theme`, the `Previewer`, the `TransferClient`, tracked
transfer jobs and the status message.

`Action` is what `App` hands back to `main.rs` for things it cannot do because
it does not own the terminal: `None`, `Quit`, and `RunForeground(PathBuf,
Vec<String>)`.

`Mode` selects how `on_key` interprets input:

| Mode | Purpose |
|------|---------|
| `Normal` | Browsing |
| `Search` | Incremental filter |
| `GotoPath(Input)` | Jump to a typed path |
| `Prompt(PromptKind, Input)` | Rename, mkdir, touch, symlink target and name, open with, send remote, compress |
| `ConfirmDelete(String)` | Permanent delete confirmation |
| `ConfirmInstallEditor` | Offer `sudo pacman -S neovim` when `nvim` is missing |
| `Help { page, scroll }` | Paged help overlay (Keys, Mouse, Popups & prompts, What's new); `Esc`, `q` or `?` closes it |
| `OpenWithPicker { apps, selected }` | App list from `.desktop` files |
| `Trash { items, selected, marked }` | Trash browser |
| `ContextMenu { items, selected, at }` | Right-click menu anchored at a cell |
| `DropChoice { paths, dest }` | Copy, Move or Cancel after a drop or a pasted path list |
| `ConfirmZfsExport { pool }` | Confirm `zpool export` |
| `ZfsImportPicker { pools, selected }` | Choose a pool to import |

`on_key` ignores non press events, takes the current mode out with
`std::mem::replace` (leaving `Normal`), and dispatches to a per mode handler.
A handler that stays in its mode puts the mode back. `Input` is the shared
single line editor used by every text mode.

Background results arrive as `BgMsg` values (`Jobs`, `Mounts`, `Mtp`,
`Enqueued`, `Compressed`, `DropChecked`, ZFS results) through an mpsc channel
that `poll_background` drains each turn.

### Mouse, hit-map and drag state machine

`draw` records every interactive rectangle into `App::hits` (`ui/hit.rs`), a
`Vec<(Rect, Target)>` that is cleared and refilled each frame, with only the
visible rows recorded. `Target` names what a region is: toolbar button,
breadcrumb segment, file row, sidebar item, divider, scrollbar, context menu
item, popup button, ZFS picker item, trash zone or blank list space. Mouse
handling resolves a position with `HitMap::at` and never recomputes layout.
When a region overlaps another the later entry wins, so overlays are pushed
last.

`App::on_mouse` ends any gesture on a button release first, hands events to the
open overlay (context menu, drop choice, ZFS popups) when there is one, and
otherwise routes by `Target`: click, double-click (`ClickTracker` in `mouse.rs`,
same cell within 350 ms), wheel (file list and sidebar; the preview pane has no
scroll), right-click menu, toolbar clicks and the file list scrollbar
(`DragState::Scrollbar`: click or drag maps the pointer row on the track to an
entry index in O(1) and moves the cursor, the window follows).

Drag and drop is the `DragState` enum in `mouse.rs`:

```
Idle -> Pressed { origin, row }          left press on a file row
Pressed -> Dragging { paths, hover }     pointer moved 2 or more cells
Idle -> Band { anchor }                  left press on blank list space, then movement
Idle -> Bookmark { from, hover }         press on a custom bookmark, then movement
Idle -> Resize { which }                 left press on a divider
any active state -> Idle                 release, Esc, a lost release (SGR Moved), or a new press
```

While `Dragging`, `hover` holds only a valid drop target (folder row, sidebar
bookmark or device, breadcrumb segment, trash zone), and
`mouse::validate_payload` rejects missing paths and a folder dropped into
itself or a descendant (compared on canonical paths). Release over a valid
folder target opens `Mode::DropChoice` (Copy, Move, Cancel); nothing is
copied or moved without that choice. Release on the trash zone moves the
payload to the freedesktop trash, which is recoverable. `Band` selects by screen rows and restores the
earlier selection on cancel. `Resize` rewrites `sidebar_width_pct` or
`preview_width_pct` in memory only (see [known-gaps.md](known-gaps.md)). A drag
asks for redraws at about 60 frames per second and only when the hover target,
ghost position or highlighted row changed.

Terminals deliver an external drop (from a GUI file manager) as typed or
pasted text. `Event::Paste` goes to `App::on_paste`, which in `Normal` mode
runs `mouse::parse_paste` (absolute paths and `file://` URIs, percent decoded,
capped in bytes and count), checks existence, and opens the same `DropChoice`
into the current folder. More than 16 paths are checked on a background thread
(`BgMsg::DropChecked`). In text prompts and search a paste is inserted as one
line. Pastes during a drag are ignored. A `file://host/path` URI whose
authority is not empty or `localhost` is dropped (the path is not local), so a
paste containing only such URIs does nothing.

### ui/

Pure rendering from `&App`. `mod.rs` is the `draw` entry point (toolbar,
breadcrumb bar, three panes, scrollbars, pill status bar, help overlay, context
menu, drop popups and the drag ghost, all coloured from `Theme`). `chrome.rs`
holds the toolbar and breadcrumb pieces, `menu.rs` the context menu and popups,
`hit.rs` the hit-map. `help.rs` holds the static help pages, lays them out in
one or two balanced columns for the popup width and draws the tabs (recorded as
`Target::HelpTab` hit regions), footer and scrollbar; a unit test scans
`handle_normal_key` so a new key without a help entry fails. `layout.rs` splits the area per `LayoutMode`.
`sidebar.rs`, `filelist.rs` (list, compact, detailed, grid, tree and columns
views), `preview.rs` (content plus stats pane), `disks.rs` (usage bars),
`statusbar.rs` and `prompt.rs` (inline input line inside the status bar row)
draw the pieces. `ansi.rs` parses SGR colour from `bat` and `chafa` output
into ratatui spans and drops every other escape sequence whole.

### core/

- `entry.rs`: `Entry` built from `symlink_metadata`, with owner and group
  names looked up in `/etc/passwd` and `/etc/group` under a size cap.
- `listing.rs`: directory read, sort and filter.
- `clipboard.rs`: cut or copy intent plus the paths. It does not paste; `app.rs`
  does that through `TransferClient`.
- `transfer.rs`: the `ftctl` client (below).
- `mounts.rs`: removable, network and phone mounts from `/proc/self/mounts`
  and the gvfs directory, plus `gio mount -li` driven MTP auto mount and
  eject.
- `zfs.rs`: ZFS pool export and import through `pkexec <zpool>`, behind the
  `ZfsRunner` trait so tests use a fake. Validates pool names and parses
  `zpool import` output.
- `diskspace.rs`: `statvfs` totals for the sidebar and the disks panel.
- `bookmarks.rs`: sidebar sections from XDG dirs and config.
- `recents.rs`: recent paths persisted as JSON under the XDG state dir
  (`tui-fm/recents.json`).

### fs/

- `ops.rs`: rename, mkdir, touch, symlink, trash (`trash-put`), compress
  (`zip` or `tar`), `spawn_detached` and `resolve_bin`.
- `trash.rs`: reads and restores freedesktop trash items, no subprocess.
- `mime.rs`: extension lookup via `mime_guess`, then `/usr/bin/file` or
  `/bin/file` only when the extension is inconclusive.
- `desktop_apps.rs`: `.desktop` discovery for the Open With picker and
  `Exec=` field expansion.
- `xdg.rs`: user directory resolution.

### preview/

See [Preview Pipeline](#preview-pipeline).

### theme/ and config/

See [Theme Loading](#theme-loading). `config/mod.rs` defines `Config` and its
sections (`UiConfig`, `PreviewConfig`, `ThemeConfig`, `BookmarksConfig`,
`TransferConfig`, `RecentsConfig`) and `load_or_default`. `config/loader.rs` is
a one line stub.

## Data Flow: Key to Action to Subprocess

```
crossterm Event::Key
   -> main.rs run(): app.on_key(key)
      -> per mode handler in app.rs (handle_normal_key, handle_prompt_key, ...)
         -> in process work (cursor, selection, sort, mode change)
         -> or one of:
              std::thread::spawn -> BgMsg over mpsc -> poll_background
              ops::spawn_detached(resolved bin, args)    (xdg-open, open with)
              return Action::RunForeground(bin, args)    (editor, sudo pacman)
   -> main.rs matches the returned Action
```

Every external program is resolved to an absolute path first (`resolve_bin`
in `fs/ops.rs`, `resolve_command_line` in `app.rs`) and started with an
argument list. See [security.md](security.md).

## Transfers Through ftctl

fim never copies, moves or extracts in process. Paste, move, send to remote
(`u`) and extract go to the `ftctl` plugin's daemon via `core/transfer.rs`.
Compress does too when `ftctl` is available; otherwise `ops::compress` runs
`zip` or `tar` on a background thread.

1. `TransferClient::new` resolves `ftctl` once: the `[transfer] ftctl_path`
   config value, then `$TFM_FTCTL_PATH`, then `~/.local/bin/ftctl`, then a
   manual walk of `$PATH`.
2. `app.rs` `spawn_enqueue` runs `TransferClient::enqueue` on a thread and
   later receives `BgMsg::Enqueued`.
3. `enqueue` maps the mode to `--copy`, `--move`, `--compress` or `--extract`,
   calls `validate_sources` (symlink escape check), builds
   `ftctl enqueue <flag> <dest> -- <sources...>` as an argument list, and runs
   it through `run_with_timeout` (10 s, stdin null, stdout and stderr piped).
   The reply is JSON with the job `id`.
4. Job status does not spawn `ftctl`. `list_jobs` connects to
   `$XDG_RUNTIME_DIR/filetransferd/ctl.sock`, sends
   `{"cmd":"list","args":{}}`, and reads one line capped at 2 MiB with 5 s
   timeouts. Polling never starts the daemon.
5. `maybe_poll_job_status` in `app.rs` polls every 2 s, or every 700 ms while
   fim is tracking jobs, one in flight at a time. `apply_jobs` folds the result
   into the focused entry job, the status bar summary and finished notices.
   `JobRecord::pct` derives a percentage from `bytesDone` and `bytesTotal` and
   returns `None` until the total is positive.

## Preview Pipeline

`App::request_preview` sends a `PreviewRequest` (path, pane size, line and byte
caps, video thumbnail flag) to `Previewer`. The channel holds one request, and
`try_send` drops a request when the worker is busy, so fast scrolling never
queues work. One worker thread detects truecolor, graphics format and
multiplexer passthrough once, then loops over requests and sends back
`(PathBuf, PreviewContent)`. `poll_preview` keeps a result only if its path
still matches the focused entry.

`render_preview` in `preview/mod.rs` picks a renderer in this order:

1. Directory: `directory.rs` (counts and size from `symlink_metadata`).
2. By extension: `EXTENSION_GLYPHS` in `preview/mod.rs` is the single table
   mapping a lowercase extension to a glyph kind (`BIN`, `DLL`, bytecode,
   Flash, certificate, database, font, game data, document, disc, archive,
   torrent, VPN). To support a new extension, add it to the row of its kind
   (one line); to add a family, add a `Kind`, a row and a builder in
   `glyph.rs`. Captions are the specific type (`PYC`, `SQLITE`, `TTF`).
   `libfoo.so.1` style names get the `DLL` glyph.
3. `is_ssh_key_file`: a bounded first 64 byte read, glyph on a key header.
4. `.map` files: `text::render_sourcemap` (at most 256 KiB, JSON summary, or
   the first 2 KiB clipped to the pane width when it does not parse).
5. `fs::mime::detect` (built-in text table and `.ts` versus MPEG-TS check
   first, then `mime_guess`, then `file`), then text (`text.rs`, `bat`; a NUL
   in the first 4 KiB means binary and gets a glyph; lines are clipped to
   1000 characters and a file with a minified line skips `bat`), image
   (`image.rs`, `chafa`; formats chafa cannot decode get a picture glyph),
   video (`video.rs`, only when `video_thumbs` is set), PDF (`pdf.rs`,
   `pdftotext`, a message when it is missing).
6. Everything else: an extensionless ELF gets the `BIN` glyph; any other file
   gets the neutral file glyph captioned with its upper-cased extension (or a
   short `file --brief` description when it has none) and its size. There is
   no hex dump and no generic binary glyph.

`PreviewContent` variants are `Text`, `AnsiText`, `ChafaLines`,
`RawGraphics`, `Glyph`, `DirSummary`, `Unavailable` and `Loading`. Only
`RawGraphics` reaches the terminal outside ratatui (see main.rs above).

## Theme Loading

`theme::load(&ThemeSource)` runs at startup and on `R` or `F5` (`App::refresh`).
`ThemeSource::Builtin` returns `fallback_theme()`. `Path(p)` loads that file
and falls back to the builtin palette on failure. `Auto` tries, in order:

1. `$XDG_STATE_HOME/omarchy/current/theme/colors.toml`
2. `$XDG_CONFIG_HOME/omarchy/shell.toml`
3. pywal's `~/.cache/wal/colors.json` (`pywal.rs`)
4. the builtin palette

Files that are symlinks or not regular files are skipped. Loading never writes
to stderr because it can run while the TUI owns the screen. `Theme` is a plain
struct of `ratatui::style::Color` fields; UI code reads colours from it and
never uses colour literals.
