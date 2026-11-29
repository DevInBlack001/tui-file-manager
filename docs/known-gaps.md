# Known Gaps

Limitations confirmed by reading the code or from testing against a real
system. Items carried over from the historical [status.md](status.md) are
marked.

## Unbracketed Paste Runs as Keys

Terminals that do not wrap pastes in bracketed-paste markers deliver every
pasted character as a key press, and each one runs its normal command (`h`,
`l`, `Enter` and `a` all do real work). Pasting a long text that way keeps fim
busy for as long as the commands take, though the screen now stays live (see
[performance.md](performance.md)). fim enables bracketed paste at startup, and
real terminal emulators honour it. Pasted file paths are only recognised as a
drop when the terminal brackets the paste.

## Bookmark Reorder Is Not Persisted

Dragging a custom bookmark in the sidebar reorders it in memory only; custom bookmarks come from `config.toml` and fim never writes that file, so the order resets on restart.

## Item Size Is Session-Only

`+`, `-`, `Ctrl`+wheel and the toolbar size buttons change the item size in memory only. fim never writes `config.toml`, so the level resets to `ui.item_size` on restart. List-like views ignore negative levels, and `Ctrl+0` (reset) only works in terminals that report it.

## Pane Resizing Is Session-Only

Dragging a pane divider changes `sidebar_width_pct` or `preview_width_pct` in memory only (clamped to 10-60 and 15-70). fim never writes `config.toml`, so the sizes reset on restart. In Top layout the sidebar divider is the horizontal seam and sets the sidebar height share. The rubber band selects by screen rows, so scrolling the list during a band does not re-anchor it.

## No Byte Progress for rsync Copies

fim's job panel shows no percentage for copies the daemon runs with rsync. The
daemon reports `bytesDone` as 0 and `bytesTotal` as -1 for those jobs, and
`JobRecord::pct` in `src/core/transfer.rs` returns `None` whenever `bytesTotal`
is not positive. The job state is still shown, only the percentage is absent.
The fix belongs in the transfer daemon.

## ftctl Isolation From /tmp

The transfer daemon appears to run with systemd `PrivateTmp` or similar
isolation. `ftctl enqueue` against a source under `/tmp` fails with "source does
not exist" even though the file is there, while jobs under `$HOME` and
`/run/media/...` succeed. Test paste, copy and move against real home
directory paths. Carried over from status.md; the cause was inferred from
behaviour and not confirmed in the daemon's unit file.

## Custom Theme Path Is Lightly Tested

`[theme] source = "path"` is implemented (`ThemeSource::Path` in
`src/theme/mod.rs`, with a fall back to the builtin palette when the file
fails to load or is a symlink) but has no unit test and was checked only by
reading the code. It needs a live test with a real custom theme file. Carried
over from status.md.

## Terminal Graphics Need a Real Screen

The graphics path is verified at the byte level (Kitty and Sixel output, tmux
passthrough wrapping), but on screen sizing, clearing and stacking behaviour
can only be confirmed in a real terminal on the user's own machine. Carried
over from status.md; see [terminal-graphics.md](terminal-graphics.md).

## Test Coverage

There are no unit tests for `core/transfer.rs`, `config` parsing, the theme
loaders, key handling beyond the `Input` editor, or the image, video, PDF and
directory preview renderers. See [testing.md](testing.md).

## Smaller Items

- `src/config/loader.rs` is a one line stub ("implemented in a later phase");
  config loading lives in `src/config/mod.rs`.
- "Open with" command lines and `.desktop` `Exec=` lines split on whitespace
  only, so quoted arguments are not supported (`resolve_command_line` in
  `src/app.rs`, `resolve_desktop_exec` in `src/fs/desktop_apps.rs`).
- Symlink checks on previews use `is_symlink()` followed by an open, not
  `O_NOFOLLOW`, leaving a narrow race window (see [security.md](security.md)).
- A pasted `file://host/path` URI with a non-local authority (anything other
  than empty or `localhost`) is dropped by `mouse::parse_paste`, since the path
  is not on this machine. A paste holding only such URIs does nothing.
- Key events are dropped for 50 ms after a paste (a defence against a paste
  that embeds the bracketed-paste end marker), so keys typed in that window
  are lost.
- The FileManager1 helper's `ShowItems` on a folder opens the folder itself,
  because `fim <dir>` always opens a directory as the current folder; it cannot
  yet focus a folder inside its parent. Files open their parent with the file
  focused.
- The helper does not limit how many terminals one caller can spawn across
  separate calls (each call is capped at 16 URIs). Any process of the same user
  on the session bus can call it.
