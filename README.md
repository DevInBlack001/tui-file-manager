# fim

A keyboard-driven, terminal-native file manager written in Rust, built for arch flavors and tested on Omarchy.

## Portability

fim targets **Arch Linux and its derivatives**: Omarchy, EndeavourOS, Manjaro, CachyOS, vanilla Arch, and similar. Almost every integration point works generically across that whole family, with Omarchy support layered on top:

- **Theme**: tries, in order, Omarchy's live theme file, then [pywal](https://github.com/dylanaraps/pywal)'s cache (`~/.cache/wal/colors.json`, a ricing convention used across Arch generally), then a built-in dark palette.
- **Image/video previews**: uses the Kitty graphics protocol or Sixel purely based on terminal capability (detected from environment variables, with `omarchy default terminal` as an optional hint when those are inconclusive), falling back to `chafa` character art on any other terminal.
- **`install.sh`**: auto-installs `chafa` via `pacman`, present on every Arch-based system by definition.
- **Auto-installing `nvim`** (`e` when it's missing) runs `pacman -S neovim` directly, falling back to `$EDITOR` on decline.
- **Quickshell** is an optional piece of the Omarchy desktop that can show live transfer-job status from `ftctl` in its own panel, alongside the status fim already shows in its own stats panel. fim's own functionality never depends on it.
- **Copy/move/paste** goes through [`ftctl`/`filetransferd`](https://github.com/DevInBlack001/arch-transfer-manager), a standalone daemon (needing only `python3`, `rsync`, and `systemd --user`) that fim delegates to as a plain subprocess.
- **XDG desktop entry / "Open With" app picker**: standard XDG mechanisms (`.desktop` files, `$XDG_DATA_DIRS`), generic across any Arch-based desktop.

![fim 0.6.0: clickable toolbar and breadcrumb bar, rounded panels, sidebar with places and disks, file list with a selection bar, an image preview and the stats panel, in the live Omarchy theme](assets/screenshot.png)

## Features

- Three-pane layout: sidebar (Home, Documents, Downloads, Pictures, Videos, Work, Recents, plus user bookmarks), file list, and a combined preview + stats panel. `Tab` cycles six layout combinations: sidebar left/right/top, sidebar hidden, preview hidden, or the preview pane's spot replaced by a **detailed disks panel** (total/used/free byte counts with a visual bar per disk - a quicker-glance summary already lives in the sidebar's DISKS section, described below). Sidebar row spacing is configurable, and Nerd Font type icons for directories and files can be toggled on or off.
- Six file list view modes, cycled with `v`: **list** (name/size/mtime), **compact** (name only), **detailed** (adds permissions/owner), **grid** (icon grid, no metadata), **tree** (peek a directory's children inline with `z` without leaving the current one), and **columns** (parent directory alongside the current one, ranger/Finder-style; the preview pane lists a focused subdirectory's contents).
- Live theme integration, re-applied on demand with `R`: reads the currently active Omarchy theme (`$XDG_STATE_HOME/omarchy/current/theme/colors.toml`), falling back through [pywal](https://github.com/dylanaraps/pywal)'s cache (`~/.cache/wal/colors.json`, a generic Arch ricing convention) and finally a built-in dark palette.
- Mounted removable and network devices appear automatically in their own sidebar section (checked every few seconds): USB drives, phones over MTP, and anything mounted over the network (NFS, CIFS/SMB, sshfs), detected by reading `/proc/self/mounts` directly and covering any automount daemon, `gvfs`, or manual `mount`/`/etc/fstab` entry. A phone connected over MTP gets mounted automatically: fim calls `gio mount` and starts `gvfsd-fuse` itself on a minimal window-manager session with no GNOME Files running to do it for you. `b` focuses the sidebar for `j`/`k`/`Enter` navigation past the ninth entry (`1`-`9` reach only the first nine); `E` ejects/unmounts the focused device.
- A sidebar DISKS section lists every detected disk (internal and external) with its used-space percentage, refreshed on the same cadence as DEVICES, no key needed to see it. Jump to a disk with its number or via the sidebar cursor, same as any other bookmark.
- Rich previews: syntax-highlighted text (via `bat`, with a plain-text fallback), real image/video previews via the Kitty graphics protocol or Sixel graphics (falling back to colorized character art via `chafa` on other terminals), the first page of a PDF rendered as a picture (via `pdftoppm`, with `pdftotext` text as the fallback), names inside archives (zip, tar, 7z, rar, deb and more, via `bsdtar`), Markdown rendered with bold, headings, lists and quotes, a short summary for `.map` source maps, and hand-drawn ASCII glyphs (never a hex dump) for binaries (`BIN`, `DLL`), bytecode, Flash, certificates, databases, fonts, game data, disc images, archives, `.torrent` files, and OpenDocument/Microsoft Office documents. Any other extension gets a neutral file glyph captioned with the extension and the size. `max_binary_bytes` is deprecated and ignored; old configs that still set it keep loading. OpenVPN configs commonly embed credentials inline, so `.ovpn` files always show the VPN glyph in place of their content.
- Split window: `\` shows a second folder beside the first, `w` (or a click) switches focus, and copy or cut in one pane then paste in the other moves files across.
- Full file stats panel: size, MIME type, permissions, owner, timestamps, inode, link count, symlink target, and live transfer-job status when a file is queued in `ftctl`.
- Selection, clipboard (copy/cut/paste, always via `ftctl`), trash (via `trash-cli`), permanent delete with a typed confirmation, rename, mkdir, touch, and symlink creation.
- Send selected entries directly to a remote host over SSH (`u`), using `ftctl`'s rsync-style `user@host:/path` destination spec. Authentication and host trust stay entirely with the system's own SSH.
- Search/filter, sort by name/size/mtime/type, hidden-file toggle, and a "goto path" prompt.
- Open the focused file in `nvim` by default (offers to install it if missing, falling back to `$EDITOR` otherwise), via `xdg-open`, or via "open with" (`O`), which offers a picker of installed applications discovered from `.desktop` MIME associations (this naturally includes Wine/Proton-wrapped apps too, since Lutris/Bottles/Heroic/Wine installers register ordinary `.desktop` entries) before falling back to a free-text command.
- GUI-style chrome drawn entirely from the live theme: rounded panels, a clickable toolbar (back, forward, up, new folder, view, layout, theme) and breadcrumb bar, hover highlights, a file list scrollbar, and a pill-style status bar. Directories are marked by color and icon, with no trailing `/`.
- Full mouse support on top of the keyboard UI: click, double-click, wheel, right-click context menu, rubber-band selection, and draggable pane dividers. Terminals without mouse reporting keep working by keyboard alone.
- Drag and drop inside fim: drag files onto a folder, a breadcrumb segment, a sidebar bookmark or device, or the trash zone. Folder drops ask Copy, Move or Cancel first. Custom bookmarks can be dragged to reorder.
- Paths pasted from a GUI file manager (plain paths or `file://` URIs, through bracketed paste) are treated as an external drop into the current folder, with the same Copy, Move or Cancel choice.
- ZFS: mounted datasets show up as sidebar devices. `E` exports the pool after a confirmation, and `I` in the sidebar imports a pool from a list of importable ones. Both go through `pkexec`, never with `-f`.
- Low idle cost: the screen is redrawn only when something changed (about 0.2 % CPU and 5.6 MB resident when idle, see [docs/performance.md](docs/performance.md)).
- Every external tool is invoked with an explicit argument list and a resolved absolute path; nothing is ever run through a shell.

## Requirements

- Rust (stable, 1.80+) to build.
- [`ftctl` / `filetransferd`](https://github.com/DevInBlack001/arch-transfer-manager) for copy/move/paste. `install.sh` offers to install it for you.

Optional, for richer previews (checked and reported by `install.sh`):

- `chafa` for image previews (installed automatically via `pacman` if missing).
- `ffmpegthumbnailer` for video thumbnails.
- `bat` for syntax-highlighted text previews.
- `trash-cli` for the trash (`d`) action.
- A [Nerd Font](https://www.nerdfonts.com/) in your terminal for the type icons (`show_icons = false` in config disables them on any other font).
- `gvfs` and `gvfs-mtp` for phones connected over MTP to appear in the sidebar's DEVICES section. USB drives and network mounts (NFS/CIFS/sshfs) need nothing extra - they're read straight from `/proc/self/mounts`.

## Installation

```sh
git clone https://github.com/DevInBlack001/tui-file-manager.git
cd tui-file-manager
./install.sh
```

This builds a release binary, installs it to `$HOME/.local/bin/fim` (override with `INSTALL_DIR`), writes a default config at `$XDG_CONFIG_HOME/tui-fm/config.toml` if one doesn't already exist, and offers to install `ftctl` if it isn't found. Pass `--yes` (or `-y`) to skip all confirmation prompts.

The installer also writes a desktop entry that handles folders, sets fim as the default `inode/directory` handler with `xdg-mime` (it prints what it changed), and installs the FileManager1 helper described in [Opening from other apps](#opening-from-other-apps). Re-running it rewrites a changed desktop entry and leaves identical files alone.

To update later:

```sh
./update.sh
```

To remove fim (and optionally its config, state, and the `ftctl` plugin it installed):

```sh
./uninstall.sh
```

## Usage

Run `fim` from any directory. Press `?` at any time for the in-app help, a paged overlay with four pages: **Keys**, **Mouse**, **Popups & prompts** (keys inside search, prompts, confirmations and pickers) and **What's new**. `Left`/`Right`, `h`/`l`, `Tab`/`Shift+Tab` or `1`-`4` switch pages (the page tabs are clickable), `j`/`k`, the arrows, `PageUp`/`PageDown` or the wheel scroll, and `Esc`, `q` or `?` close it. Other keys are ignored while it is open. `fim --version` prints the version; `fim --help` prints the flag summary.

`fim <path>...` opens a folder, or a file's parent folder with that file focused. Plain paths and local `file://` URIs (percent-decoded) work; the first usable argument wins, and an unusable one is reported in the status bar while fim starts in the current directory.

| Key | Action |
|---|---|
| `j`/`k`, arrows | Move cursor |
| `l`, `Enter` | Open directory |
| `h`, `Backspace` | Parent directory |
| `~` | Go home |
| `g` | Goto path (supports `/` for root, `~` for home) |
| `1`-`9` | Jump to a sidebar bookmark |
| `b` | Focus the sidebar (`j`/`k` move, `Enter`/`l` select, `Esc`/`h` cancel) - needed past the ninth entry, which `1`-`9` can't address |
| `E` | Eject/unmount (sidebar focused on a device). A ZFS device asks for confirmation, then exports its pool |
| `I` | Import a ZFS pool (sidebar focused): lists importable pools, then imports the one you pick |
| `.` | Toggle hidden files |
| `s` / `S` | Cycle sort key / reverse sort |
| `Tab` | Cycle layout (sidebar left/right/top, hidden sidebar, hidden preview) |
| `v` | Cycle view (list, compact, detailed, grid, tree, columns) |
| `z` | Tree view: peek/collapse the focused directory's children inline |
| `+` / `=`, `-` | Bigger / smaller items (levels -2 to 3; grid cells grow in both directions, list-like views add one spacer row per level above 0). `Ctrl+0` resets where the terminal reports it. Session only |
| `/` | Search / filter |
| `e` | Open in `nvim` (or `$EDITOR`) |
| `o` | Open with `xdg-open` |
| `O` | Open with: pick from installed apps that handle the file's type, or `/` for a custom command |
| `R`, `F5` | Refresh listing and theme |
| `?` | Open the paged help (`Esc`, `q` or `?` closes it) |
| `Space` | Full-size preview of the focused item (`Space`/`Esc`/`q` closes, arrows browse) |
| `m` | Toggle selection |
| `\` | Split the window in two panes (again to close) |
| `w` | Focus the other pane while split |
| `a` | Select all visible |
| `Esc` | Clear selection |
| `c` / `x` / `p` | Copy / cut / paste (via `ftctl`) |
| `u` | Send to a remote host over SSH (`user@host:/path`, via `ftctl`) |
| `P` | Show clipboard contents |
| `d` | Trash |
| `D` | Permanent delete (typed confirmation) |
| `T` | Browse trash (`Space` mark, `Enter`/`r` restore, `x`/`Delete` permanently delete, `E` empty the trash; deletes ask `y/N`) |
| `Z` | Compress selection (`.tar.gz` default; `.zip`, `.tar`, `.tar.xz`, `.tar.zst` by extension), with live progress via `ftctl` |
| `X` | Extract the focused archive into a folder named after it (never overwrites), with live progress |
| `r` | Rename (`Left`/`Right`/`Home`/`End`/`Delete` edit in place) |
| `n` / `t` | New directory / new file |
| `L` | New symlink |
| `q`, `Ctrl+C` | Quit |

### Mouse

| Gesture | Action |
|---|---|
| Click a row | Move the cursor there; double-click opens it |
| Click a sidebar item or breadcrumb segment | Go there (the last breadcrumb segment opens the goto prompt) |
| Click a toolbar button | Back, forward, up, new folder, cycle view, cycle layout, refresh listing and theme, smaller items, bigger items |
| `Ctrl` + wheel | Bigger (up) or smaller (down) items |
| Wheel | Scroll the file list or sidebar under the pointer (also the Trash and Open with pickers). The preview pane does not scroll |
| Click or drag the file list scrollbar | Jump to that position and scroll proportionally (only the file list has a scrollbar) |
| Right-click a row, blank space or a device | Context menu (Open, Open with, Copy, Cut, Paste, Rename, Move to Trash, Properties, New Folder, Eject) |
| Drag a row onto a folder, breadcrumb, sidebar bookmark or device | Drop popup: Copy (`c`), Move (`m`) or Cancel (`Esc`) |
| Drag a row onto the trash zone | Move to trash |
| Drag a custom bookmark | Reorder it (this session only) |
| Drag on blank list space | Rubber-band selection (`Ctrl` adds to the selection) |
| Drag a pane border | Resize the sidebar or preview (this session only) |
| `Esc` during a drag | Cancel it |
| Paste file paths (bracketed paste) | Drop popup for the current folder |

## Opening from other apps

- **Default folder handler.** `install.sh` and the PKGBUILD's desktop entry register `fim.desktop` with `MimeType=inode/directory;` and `Exec=fim %U`. Only `install.sh` also runs `xdg-mime default fim.desktop inode/directory` (a package cannot set a per-user default; run that command yourself after a package install). `xdg-open some/folder` and "open folder" buttons that use the MIME default then start fim in your terminal (the entry has `Terminal=true`).
- **`org.freedesktop.FileManager1`.** Browsers and chat clients call this D-Bus interface for "Show in folder". `packaging/fim-filemanager1` (installed next to `fim`, or to `/usr/bin` by the package) owns the name on the session bus, implements `ShowFolders`, `ShowItems` and `ShowItemProperties`, and runs `xdg-terminal-exec fim <path>` for each folder or item. It is started on demand through a D-Bus activation file and exits after 30 seconds idle. It needs `python-gobject` and `xdg-terminal-exec`. `install.sh` never overwrites another file manager's `org.freedesktop.FileManager1.service`; it prints a notice and skips. The package installs the helper to `/usr/bin` but ships the D-Bus activation file only as an example under `/usr/share/doc/fim/examples/`, because other file managers own that system path; `install.sh` (user level) enables it and will take over "Show in folder" from an installed Nautilus or Dolphin for your user. Environment overrides: `FIM_TERMINAL_EXEC` and `FIM_BIN` (absolute, executable paths) and `FIM_FM1_IDLE_SECONDS` (1 to 300, default 30).

### Pick mode

`fim --choose-dir FILE [PATH]` turns fim into a folder picker for other programs. Browse as usual and press `C` to write the current folder's absolute path to `FILE` and exit with status 0. Any other way of quitting exits with status 1 and leaves `FILE` untouched. `FILE` is created with mode 0600 and symlinks are refused.

```sh
fim --choose-dir "$XDG_RUNTIME_DIR/pick" ~/Downloads && dest=$(cat "$XDG_RUNTIME_DIR/pick")
```

## Configuration

fim reads `$XDG_CONFIG_HOME/tui-fm/config.toml`, created with sensible defaults on first run:

```toml
[ui]
show_hidden         = false
sort_key            = "name"    # name | size | mtime | type
sort_reverse        = false
sidebar_width_pct   = 18
preview_width_pct   = 36
layout_mode         = "left"    # left | right | top | no_sidebar | no_preview | disks
sidebar_row_spacing = 1         # blank rows between sidebar entries
show_icons          = true      # Nerd Font type icons; needs a Nerd Font in the terminal
view_mode           = "list"    # list | compact | detailed | grid | tree | columns
item_size           = 0         # item view size, -2 to 3 (clamped); + / - and Ctrl+wheel change it live

[preview]
enabled          = true
max_text_lines   = 200
image_renderer   = "auto"
video_thumbs     = true

[theme]
source = "auto"   # auto (live Omarchy theme) | builtin | an explicit path

[bookmarks]
# work_dir = "~/Work"
custom = []

[transfer]
# ftctl_path = "~/.local/bin/ftctl"

[recents]
max_entries = 50
```

All paths accept `~/` or `$HOME/` prefixes; nothing is ever hardcoded to a specific user.

## Documentation

See [docs/README.md](docs/README.md) for architecture, security, testing and known gaps.

## Security

- No copy/move ever happens in-process; every transfer goes through `ftctl` with an explicit argument list.
- Sensitive stat operations use `symlink_metadata`, which reports on the symlink itself, and symlink sources are validated against `$HOME` before being handed to `ftctl`.
- All preview and config reads are size-capped, and no external tool is ever invoked through a shell or a bare, `$PATH`-searched name.
- No subprocess fim spawns is ever allowed to query the terminal directly; see [terminal-graphics.md](docs/terminal-graphics.md) for why that specific class of bug matters here.

## License

MIT, see [LICENSE](LICENSE).
