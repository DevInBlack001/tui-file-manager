# Testing

## Commands

```
cargo build --release
cargo clippy -- -D warnings
cargo test
```

Run all three before a release. `cargo test` currently runs 187 unit tests, all
passing, in about a second. Resource budgets are measured separately, see
[performance.md](performance.md).

## What the Unit Tests Cover

| File | Tests |
|------|-------|
| `src/app.rs` (`input_tests`) | The single line `Input` editor: mid-line edits with arrow keys, multibyte characters and bounds. |
| `src/app.rs` (`mouse_tests` and others) | Mouse routing through the hit-map: clicks, double-clicks, wheel, toolbar, context menu, drag and drop (threshold, hover targets, drop popup, trash zone), bookmark reorder, rubber band, divider resize, cancel and lost-release handling, paste drops, the dirty flag and the redraw deadline. |
| `src/mouse.rs`, `src/ui/hit.rs`, `src/ui/layout.rs`, `src/ui/chrome.rs` | Double-click timing, drag threshold, payload validation, paste parsing (paths, `file://`, percent decoding, caps), hit-map lookup order, divider percentages, breadcrumb segments. |
| `src/core/mounts.rs` | `/proc/self/mounts` filtering (system mounts excluded, USB under `/run/media` included, CIFS and network filesystems included, duplicates removed, octal escaped spaces decoded), the gvfs directory scan, and parsing `gio mount -li` output to find unmounted MTP volumes. |
| `src/core/zfs.rs` | Pool name validation (leading dash, spaces, shell characters, length), pool from dataset, `zpool import` output parsing (format from zpool-import(8)), bounded error lines, and that export never passes `-f` and invalid names never reach the runner. The app tests in `src/app.rs` drive routing, the confirm and picker flows and background results through a fake runner. Real `zpool` and `pkexec` are never run in tests. |
| `src/core/diskspace.rs` | `statvfs` on `/`, byte formatting tiers, used fraction at zero total. |
| `src/fs/ops.rs` | Compression to every supported format, refusal to overwrite, unknown extensions and foreign paths, and that `spawn_detached` starts a child in its own session. |
| `src/fs/trash.rs` | Newest first listing with decoded paths, relative path and missing trash rejection, restore, restore refusing to overwrite, permanent purge of files, folders and info records, purge unlinking a symlink without following it, and purge name validation. |
| `src/preview/mod.rs`, `glyph.rs` | Glyph kind and caption per extension (`BIN`, `DLL`, bytecode, databases, fonts, game data), the neutral file glyph for unknown extensions, extensionless ELF, `libfoo.so.1`, no duplicate table entries, no "binary" caption, `.ts` as text, the `.map` summary, the missing `pdftotext` message. |
| `src/preview/text.rs` | Source map summary and fallback (malformed and oversize), line clipping for plain and ANSI text, a 3 MiB single line staying bounded. |
| `src/fs/mime.rs` | MPEG-TS detection against TypeScript samples, the built-in text table, extended text MIME types. |
| `src/ui/ansi.rs` | SGR colours (basic, 256, truecolor), bold and reset, dropping non SGR CSI, OSC and Sixel DCS payloads, and malformed or unterminated sequences not panicking or hanging. |

Nothing in `core/transfer.rs`, the image, video, PDF and directory preview renderers, the theme
loaders, config parsing or key handling has a unit test. Those need the manual
checks below.

## Testing the UI in a Real Terminal

Type checks and unit tests do not show whether the screen is right. Run the
release binary in a real terminal:

```
cargo build --release
./target/release/fim
```

Exercise, against a scratch directory:

- Navigation, hidden file toggle, sort, search, goto path and every layout and
  view mode (`Tab` cycles layouts).
- Rename, mkdir, touch, symlink, trash, trash browser restore and permanent
  delete. Never point these at real data.
- Previews: a text file, a large text file, an image, a video, a PDF, an
  `.iso`, `.zip`, `.torrent`, `.ods`, an `.ovpn`, an SSH key and an arbitrary
  binary. Move across several images quickly and confirm nothing stacks or
  lingers. Image output differs by terminal: Kitty or Sixel graphics where
  detected, character art otherwise. Check inside and outside tmux.
- `R` repeatedly, and after `omarchy theme set <name>`, to confirm the screen
  stays intact and picks up the new colours.
- `e` with `nvim` present and, in a disposable environment, absent. `O` with
  an arbitrary command.
- `?` for the help overlay at your terminal's real size.
- Resize the window while an image preview is showing.

Mouse events can be injected into a tmux pane with `tmux send-keys -l` and raw
SGR sequences (`\e[<0;X;YM` press, `\e[<32;X;YM` drag, `\e[<0;X;Ym` release;
`paste-buffer` strips the escape byte and cannot be used). Real drags from a
GUI file manager, the context menu look and the drag ghost need a real
terminal.

When driving the terminal with synthetic keystrokes, confirm the target window
is focused first (for example with `hyprctl activewindow`) before sending keys.

## Testing Against a Real ftctl

Install the `ftctl` plugin and confirm the daemon socket exists at
`$XDG_RUNTIME_DIR/filetransferd/ctl.sock`. Without it, fim reports `ftctl not
found` on paste and the job panel stays empty.

- Use a scratch directory under `$HOME` as source and destination. The daemon
  can run with an isolated `/tmp` (see [known-gaps.md](known-gaps.md)), so a
  source under `/tmp` can fail with "source does not exist".
- Copy, cut and paste a file and a folder. Watch the status bar and the
  transfer manager. For an rsync copy the byte counters stay at their initial
  values, so no percentage is expected (see known-gaps.md).
- Move: confirm the source is gone only after the job finishes.
- Compress and extract a small archive.
- Symlink check: create a symlink in the scratch directory pointing outside
  `$HOME` (for example to `/etc/hostname`), select it and paste. fim must
  reject it before spawning `ftctl`.
- To exercise a different binary, set `$TFM_FTCTL_PATH` or `[transfer]
  ftctl_path` in `config.toml`.

## Testing Against a Real MTP Mount

MTP is the riskiest mount type because a phone can hold real data and may need
a tap on the device.

1. Unlock the phone and set USB mode to file transfer.
2. fim runs `gio mount -li` and mounts a pending MTP volume itself
   (`mount_pending_mtp_devices`). The device appears under DEVICES in the
   sidebar, with its path under `$XDG_RUNTIME_DIR/gvfs`.
3. Browse and preview only. Copy files from the phone to a scratch directory
   under `$HOME`. Do not trash, delete, rename or paste into the phone while
   testing, because deletion over MTP is not recoverable through the freedesktop
   trash.
4. Eject with `E` in the sidebar (`gio mount -u`) and confirm the entry
   disappears on the next poll.

The mount parsing tests in `core/mounts.rs` cover the logic with fixtures, so a
real device is needed only to confirm the end to end behaviour.
