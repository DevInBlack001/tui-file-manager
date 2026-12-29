# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.9.1] - 2026-12-29

### Fixed

- Split window: `w` (and clicking the other pane) now moves focus between two panes that stay where they are. Before, the two folders traded sides on screen and the focus highlight stayed put. The preview also refreshes after switching.

## [0.9.0] - 2026-12-29

### Added

- Pick mode: `fim --choose-dir FILE [PATH]` lets other tools use fim as a folder picker. Press `C` to write the current folder's absolute path to FILE (mode 0600, symlinks refused) and exit 0. Quitting any other way exits 1 and leaves FILE untouched.

## [0.8.0] - 2026-12-28

### Added

- Trash browser can permanently delete: `x` or `Delete` removes the marked items (or the highlighted one), `E` empties the whole trash. Both ask `[y/N]` first. A trashed symlink is unlinked and its target is never touched.

## [0.7.0] - 2026-12-19

### Added

- `Space` opens the focused item's preview across the whole window (images, video thumbnails, text, PDF text, archives). Arrow keys browse neighbours; `Space`, `Esc` or `q` closes it.
- Grid view draws scalable icons: a solid folder and a page outline labelled with the file extension. They grow with the size level.
- Split window (`\`): a second folder in the preview's place. `w` or a click switches pane; copy or cut, then paste, moves files between them.
- PDF previews render page 1 as a picture with `pdftoppm`; text via `pdftotext` remains the fallback.
- Archive previews list the names inside zip, tar, 7z, rar, deb, rpm and similar files through `bsdtar`, without extracting.
- Markdown previews render headings, lists, quotes, code and links using only terminal attributes, so the theme supplies the colours.

### Changed

- New default look, inspired by Omarchy's Files: columns view with a preview, roomier rows (size level 1) and larger grid cells. Existing `config.toml` values still win.
- Selection toggle moved from `Space` to `m`.

## [0.6.1] - 2026-11-29

### Added

- Help pages for the mouse, for the popups and prompts (search, text prompts, delete confirmation, Open with, Trash, context menu, drop popup, ZFS export and import) and a What's new page for the current version.
- `X` (extract) and the other keys that were missing or described wrongly (`Ctrl+0`, `=`, `F5`, `Backspace`, `1`-`9`, `b`, `E`, `I`) are in the help, and a unit test reads `handle_normal_key` so a new key without a help entry fails the build.
- Clickable help page tabs, a scrollbar, key cap styling and two balanced columns on wide terminals.

### Changed

- The help overlay is paged and no longer closes on any key. `Esc`, `q`, `?` or `Ctrl+C` close it; `Left`/`Right`, `h`/`l`, `Tab`/`Shift+Tab` and `1`-`4` switch pages; `j`/`k`, the arrows, `PageUp`/`PageDown`, `Home`/`End` and the wheel scroll. Other keys are ignored.
- Corrected help text: `l`/`Enter` on a file only shows a note, `Z` and `X` list the formats they handle.
- Highlight colours keep a visible step from very dark themes. The derived hover, soft selection, cursor selection, pill and muted border colours are lifted toward the foreground until they clear a minimum luma step from the colour they sit on, so a near-black background (for example `#030318`) no longer makes the selection bar and panel edges vanish. Palettes that already have enough contrast are unchanged.

## [0.6.0] - 2026-11-29

### Added

- GUI-style chrome drawn from the live theme: rounded panels, a clickable toolbar (back, forward, up, new folder, view, layout, theme), a breadcrumb bar, hover highlights, a file list scrollbar and a pill-style status bar.
- Mouse support: click, double-click, wheel scrolling, a right-click context menu (Open, Open with, Copy, Cut, Paste, Rename, Move to Trash, Properties, New Folder, Eject), and clickable breadcrumbs and sidebar items plus a clickable, draggable file list scrollbar. Wheel scrolling applies to the file list and sidebar; the preview pane does not scroll.
- Drag and drop inside fim: drag entries onto a folder, breadcrumb segment, sidebar bookmark or device, or the trash zone. Folder drops ask Copy, Move or Cancel first. Custom bookmarks can be dragged to reorder (this session only).
- Paste drops: file paths pasted from a GUI file manager (plain paths or `file://` URIs, through bracketed paste) offer Copy or Move into the current folder. Large pastes are checked on a background thread.
- Rubber-band selection by dragging on blank list space (`Ctrl` adds to the selection).
- Draggable pane dividers for the sidebar and preview (this session only).
- ZFS support in the sidebar. Mounted ZFS datasets appear as devices. `E` (or the right-click Eject item) on one asks for confirmation, then runs `zpool export` on its pool in the background and reports when it is safe to unplug. `I` with the sidebar focused lists importable pools and imports the chosen one. Both go through `pkexec` so the desktop authentication prompt appears; `-f` is never used.
- Item view size: `+`/`=` and `-` (not in the sidebar or text prompts), `Ctrl`+wheel and two toolbar buttons make items bigger or smaller (`ui.item_size`, -2 to 3, default 0, clamped on load; `Ctrl+0` resets). Grid cells scale in width (4 columns per step) and height; list, compact, detailed, tree and columns views add one spacer row per step above 0 and ignore negative levels. The level shows briefly in the status bar. Changes last for the session.
- Open from other apps: `fim <path>...` opens a folder, or a file's parent with the file focused (plain paths and local `file://` URIs; first usable wins; `fim --help` documents it). `install.sh` and the PKGBUILD write `MimeType=inode/directory;` and `Exec=fim %U` in the desktop entry (an existing entry that differs is rewritten) and only `install.sh` sets fim as the default `inode/directory` handler with `xdg-mime`.
- `packaging/fim-filemanager1`: an `org.freedesktop.FileManager1` D-Bus helper (`ShowFolders`, `ShowItems`, `ShowItemProperties`) that opens fim through `xdg-terminal-exec`, with a D-Bus activation file, validation of every URI, and a 30 second idle exit. `install.sh` installs it (never over another file manager's service file) and `uninstall.sh` removes only what it installed. The package adds `python-gobject` and `xdg-terminal-exec` as optional dependencies and ships the activation file only as an example under `/usr/share/doc/fim/examples/` (system-wide it would conflict with other file managers); `install.sh` enables it per user.
- `docs/performance.md` with the measurements and the method to repeat them.

### Changed

- The main loop redraws only when something changed and sleeps until the next due timer, instead of drawing every 150 ms. Measured on release: 0.18 % CPU idle over 60 seconds (11 ticks) and 5.6 MB resident, against 1 to 2 percent CPU and 6 MB in v0.5.0.
- Queued input is drained for at most 8 ms per loop turn, so a burst of key presses (an unbracketed paste) no longer freezes the screen until it has all been handled. Pointer motion bursts collapse into one update.
- Glyph previews with sizes: `BIN` (bin, exe, elf, out, o, run, appimage, msi, com, extensionless ELF) and `DLL` (dll, so, dylib, lib, a, ocx, sys, drv, `libfoo.so.1`), plus bytecode, Flash, certificate, database, font and game data glyphs captioned with the specific type (`PYC`, `SQLITE`, `TTF`). Unlisted extensions get a neutral file glyph captioned with the extension. One table (`EXTENSION_GLYPHS`) maps extensions to glyphs. Pictures chafa cannot decode (`.tga`, `.psd`, ...) get a picture glyph. A missing `pdftotext` shows a message.
- `.ts`, `.mts`, `.cts` and `.tsx` are text unless the content is an MPEG transport stream. A built-in text table (vue, java, kt, dart, sql, proto, nix, zig, Makefile, Dockerfile, LICENSE and many more) skips the `file` subprocess. Text-extension files with binary content get a glyph instead of a `bat` warning.
- `.map` source maps show a short summary (version, source count, first names); a map that does not parse as JSON within 256 KiB shows its first 2 KiB.
- Minified single-line text no longer reaches the UI as a huge line: plain reads stop at 1 MiB, lines are clipped to 1000 characters, and such files skip `bat`.
- Directories no longer show a trailing `/` in the file list and the trash browser; color and icon mark them. Symlink (`@`) and broken symlink (`!`) suffixes stay.

### Fixed

- Popups opened over an image preview were partly erased; the image is now cleared before the frame is drawn, and Help, Open with and Trash also hide the image.
- Fast `j`/`k` could leave the preview stuck on "loading..."; the preview worker now always takes the newest request.
- Ctrl-C cancels a drag, band, resize or open context menu instead of being ignored.
- Eject from the context menu acts on the device the menu was opened on, even if the device list changes meanwhile.
- A finished background drop or pool check no longer opens a popup under an active drag, and a stale one clears its "checking" status.
- Clicking the last breadcrumb segment opens the goto prompt.

### Removed

- The hex dump preview. Every file that used to fall to a hex dump now gets a glyph. The `max_binary_bytes` config key is deprecated and ignored; configs that still set it keep loading.

## [0.5.0] - 2026-11-15

### Added

- Extract with `X`: unpacks the focused archive (`.zip`, `.tar`, `.tar.gz`, `.tgz`, `.tar.xz`, `.tar.zst`, `.tar.bz2`) into a folder named after it. Existing files are never overwritten.
- Compress (`Z`) and extract now run in the transfer daemon, so their progress shows in the Transfer Manager and live in fim's status bar (for example `compressing docs.tar.gz 43%`). `Z` falls back to the old in-process compress when `ftctl` is missing.
- Left, Right, Home, End and Delete move the cursor inside the rename, new name, goto and other text prompts.

### Changed

- Status messages disappear after 4 seconds. In-progress messages stay until the result replaces them.

### Fixed

- The preview's `transfer:` line always showed 0%. It now shows the real percentage.

## [0.4.2] - 2026-11-15

### Fixed

- Files opened from fim (`xdg-open`, "Open with", `O` app picker) no longer close when fim or its terminal closes. They now launch in their own session.
- Opened apps no longer leave zombie processes behind.

### Changed

- The per-focus job lookup talks to the `filetransferd` socket directly instead of spawning `ftctl list` every 2 seconds, which cuts idle CPU use. Polling no longer starts the daemon.

## [0.4.1] - 2026-11-05

### Fixed

- UI freezes and lag, worst during transfers. Everything that could block now runs on a background thread and reports back without stalling the draw/input loop: compression (`Z`), queuing copy/move/send jobs (`p`, `u`), the per-focus `ftctl list` job lookup (which slows down while a transfer saturates the disk), the sidebar's device and disk refresh (`statvfs` can hang on a stalled network or phone mount), and MTP auto-mount. A slow or hung mount no longer freezes the interface, and at most one of each poll runs at a time.

## [0.4.0] - 2026-11-05

### Added

- Compress with `Z`: archives the selected items (or the focused one, folders included) into the current directory. The name prompt is prefilled with `<name>.tar.gz`; the extension picks the format (`.zip`, `.tar`, `.tar.gz`, `.tgz`, `.tar.xz`, `.tar.zst`). Uses the system `tar`/`zip`, never overwrites an existing archive, and cleans up a partial one on failure.
- A trash browser, opened with `T`: lists items in the freedesktop trash (`$XDG_DATA_HOME/Trash`) newest first with their original location. `Space` marks items, `a` marks all, `Enter` or `r` restores the marked items (or the highlighted one) to where they came from. Restoring never overwrites an existing file.

## [0.3.8] - 2026-09-29

### Added

- A sidebar DISKS section, always visible with no key needed: every detected disk (internal and external) with its used-space percentage, refreshed on the same cadence as DEVICES. Jump to a disk with its number or the sidebar cursor (`b`), same as any other bookmark.
- A more detailed disks panel, cycled into the preview pane's spot with `Tab` (`ui.layout_mode = "disks"`), showing total/used/free byte counts for every internal and external disk, each with a visual used/free bar (green/yellow/red by how full it is). Multiple internal disks (root, `/boot`, or any other separate partition) each get their own entry. Several btrfs subvolumes of the same underlying disk are collapsed into a single entry, since they'd otherwise repeat identical space stats under different mountpoint names. Currently-connected external drives and network mounts get the same treatment, reusing the sidebar's existing device detection. The file list keeps working normally alongside it, since this replaces only the preview pane, not the whole layout.
- Real filesystem space comes from `statvfs(2)` via the `libc` crate (no safe `std` wrapper exists for it).

## [0.3.7] - 2026-09-26

### Fixed

- MTP phone auto-mount never actually started `gvfsd-fuse`. That daemon is installed under `/usr/lib` on Arch, not on a normal user's `$PATH`, so `resolve_bin`'s bare-name `$PATH` search silently returned nothing every time. Added a dedicated resolver: `$FIM_GVFSD_FUSE` override, then `$PATH`, then the real-world `/usr/lib/gvfsd-fuse` / `/usr/libexec/gvfsd-fuse` candidate locations. Verified live against a real phone: `gvfsd-fuse` now starts and the phone appears in the sidebar within one poll cycle.

## [0.3.6] - 2026-09-26

### Fixed

- SSH private key content (`id_rsa`, `id_ed25519`, and similar files with no extension) was shown in plain text preview. Now detected by content and replaced with an "SSH KEY" glyph. Public keys (`.pub`) get the same glyph, since their comment field commonly carries a username and hostname.
- README screenshot was visibly soft. `grim -g`'s geometry crop interacted badly with this display's 1.25x fractional scaling; capturing the full native output and cropping by physical pixel coordinates afterward fixed it.

## [0.3.5] - 2026-09-26

### Added

- Send the selected entries (or the focused one) directly to a remote host over SSH (`u`), using `ftctl`'s new rsync-style `[user@]host:/path` destination spec. fim forwards the typed spec verbatim; authentication and host trust are handled entirely by the system's own SSH.

### Fixed

- The `ftctl`/`filetransferd` project was renamed from `omarchy-transfer-manager` to `arch-transfer-manager`. Updated every reference in README.md and install.sh, plus a stale, already-dead `filetransferd` URL in `transfer.rs`'s "ftctl not found" error message that predated this rename.

## [0.3.4] - 2026-09-26

### Added

- Mounted removable and network devices now appear automatically in a "DEVICES" sidebar section, checked every 3 seconds: USB drives, phones over MTP, and anything mounted over the network (NFS, CIFS/SMB, sshfs). Detected by reading `/proc/self/mounts` directly, plus listing `$XDG_RUNTIME_DIR/gvfs` for anything gvfs is bridging, covering an automount daemon, `gvfs`, or a manual `mount`/`fstab` entry equally. Pseudo-filesystems (`proc`, `tmpfs`, container overlays, etc.) and the root/system mounts are excluded; gvfs mount names (`mtp:host=...`, `smb-share:server=...`) are decoded into readable labels with a distinct icon per kind (phone/network/USB).
- A phone connected over MTP is mounted automatically. On a minimal window-manager session with no Nautilus/GNOME Files running, fim calls `gio mount` for any MTP volume gvfs has detected but left unmounted, and starts `gvfsd-fuse` itself if it isn't already running (the daemon that actually bridges a gvfs mount to a real filesystem path).
- The sidebar can now be focused (`b`) and navigated with `j`/`k`/`Enter` independently of the file list. `1`-`9` addresses only the first nine entries; this covers the rest once several devices are plugged in. `E` ejects/unmounts the device under the sidebar cursor.

### Fixed

- gvfs mounts (MTP phones, `gio mount`-connected network shares) were being matched against the bridge's own kernel mountpoint (`$XDG_RUNTIME_DIR/gvfs`, filesystem type `fuse.gvfsd-fuse`), the only part of a gvfs mount that gets its own `/proc/self/mounts` entry. `gvfsd-fuse` exposes every device it manages as a plain subdirectory inside that one mountpoint. A real phone showed up in the sidebar as a device literally named "gvfs". Fixed by listing `$XDG_RUNTIME_DIR/gvfs`'s contents directly for anything gvfs-backed.

## [0.3.2] - 2026-09-26

### Added

- Theme auto-detection now tries [pywal](https://github.com/dylanaraps/pywal)'s cache (`~/.cache/wal/colors.json`) between Omarchy's live theme and the built-in fallback palette. pywal is a common Arch Linux ricing convention, independent of Omarchy or any particular desktop environment, so a non-Omarchy Arch system with it set up now gets a real live theme.
- Project scope is now explicitly Arch Linux and its derivatives. `pacman` is guaranteed on every supported system, so the nvim auto-install (`pacman -S neovim`) and chafa auto-install (`install.sh`) are both fine as unconditional `pacman` calls.

### Fixed

- `aether::load_from_file` (the Omarchy/pywal TOML theme parser) returned `Ok` full of hardcoded default colors for a file with none of the recognized color keys at all, e.g. an Omarchy `shell.toml` that only holds font settings on some installs. Theme auto-detection's candidate chain treated that as a real theme found and stopped there, silently swallowing the new pywal tier. It now requires at least one recognized key before accepting a file as a theme source.

## [0.3.1] - 2026-09-26

### Fixed

- `Cargo.lock` is now committed (it was gitignored). It's required in the release tarball for the AUR PKGBUILD's `cargo fetch --locked` / `cargo build --frozen`, which is what makes the packaged build reproducible.

## [0.3.0] - 2026-09-26

### Added

- `Tab` now cycles five layout combinations: sidebar left, sidebar right, sidebar top (spanning the width, filelist/preview below it), sidebar hidden, and preview hidden. Config key renamed `ui.sidebar_position` -> `ui.layout_mode` (`left | right | top | no_sidebar | no_preview`).
- Five more file list view modes alongside the original table, cycled with `v` (`ui.view_mode`): **compact** (name only), **detailed** (adds permissions/owner columns), **grid** (icon grid, no metadata), **tree** (`z` peeks a directory's immediate children inline), and **columns** (parent directory alongside the current one; the preview pane lists a focused subdirectory's contents, ranger/Finder-style).
- "Open with" (`O`) now offers a picker of installed applications discovered from `.desktop` `MimeType=` associations that claim to handle the focused file's type, with `/` as a free-text command fallback. This surfaces Wine/Proton-wrapped apps for free, since Lutris/Bottles/Heroic/Wine installers already register ordinary `.desktop` entries.

### Fixed

- The sidebar now auto-scrolls its highlighted entry into view. `LayoutMode::Top`'s shorter sidebar could otherwise leave later bookmarks permanently off-screen with no way to reach them.
- Tree view's peeked children now use `theme.cyan` in place of `theme.blue` + the `DIM` modifier. `blue` resolves to the same RGB as `accent` (already used for borders) in both shipped themes, so the previous choice read as low-contrast, blending into the border.

## [0.2.0] - 2026-09-26

### Added

- `install.sh` writes a standard XDG desktop entry (`~/.local/share/applications/fim.desktop`) so fim shows up in app launchers and menus, including Omarchy's own app search; `uninstall.sh` removes it.
- Nerd Font type icons for directories and files in the file list and sidebar, toggled with `ui.show_icons`. Codepoints were verified against a real installed font's cmap.
- Configurable sidebar row spacing (`ui.sidebar_row_spacing`) and sidebar position (`ui.sidebar_position`, `left` or `right`).
- PKGBUILD and `.SRCINFO` for AUR packaging as `tui-file-manager`.

## [0.1.0] - 2026-09-24

Initial release.

### Added

- Full TUI: app state machine, sidebar, file list, preview + stats panel, status bar, inline prompts, help overlay.
- Navigation: directory entry/parent, home, goto-path prompt, sidebar bookmark jump (`1`-`9`), search/filter, sort cycling, hidden-file toggle.
- Selection, clipboard (copy/cut/paste via `ftctl`), trash, permanent delete with typed confirmation, rename, mkdir, touch, symlink creation.
- Opening files: `e` tries `nvim` first, offering to install it via `sudo pacman -S neovim` if missing and falling back to `$EDITOR`; `o` opens via `xdg-open`; `O` prompts for an arbitrary "open with" command.
- Recents view backed by a persisted recent-paths list.
- Live transfer-job status in the stats panel, polled from `ftctl list` at most once every 2 seconds.
- Real terminal graphics for image/video previews: the Kitty graphics protocol on Kitty/Ghostty/WezTerm, and Sixel graphics on Omarchy's default terminal, `foot`. Both are detected purely from environment variables the terminal sets at startup, or by asking the local `omarchy default terminal` CLI helper what's configured - never by querying the terminal itself. Graphics are wrapped for tmux passthrough when `$TMUX` is set. Every other terminal falls back to character art (chafa `--format symbols --stretch`, filling the full preview pane). See [terminal-graphics.md](docs/terminal-graphics.md) for the debugging trail behind this detection chain.
- An ANSI-to-ratatui-span parser (`src/ui/ansi.rs`) so `chafa`/`bat` output renders with its real colors.
- Hand-drawn, theme-colored, block-letter ASCII glyphs (matching this project's Omarchy screensaver branding style) for disc images, a wide range of archive/package formats, `.torrent` files, OpenDocument/Microsoft Office documents, and OpenVPN configs. These are centered and scaled up to fill the preview pane.
- `.ovpn` files never show their actual content in preview: OpenVPN configs commonly embed certificates, private keys, or credentials inline, so a VPN glyph replaces the text preview unconditionally.
- A Downloads sidebar section.
- `install.sh`/`uninstall.sh` detect, install, and remove the `ftctl`/`filetransferd` file-transfer plugin, since fim cannot copy or move anything without it.
- README (with a real screenshot), CHANGELOG, and MIT LICENSE.
- `meta.json` as the single source of truth for the project's name and version, with a `build.rs` check that keeps Cargo.toml's own name/version fields from drifting out of sync with it, and a `--version`/`-V` flag that prints both.

### Fixed

Bugs found through live pty-driven testing against a real Omarchy install and a real `ftctl` daemon:

- Theme loading read `$XDG_CONFIG_HOME/omarchy/shell.toml`, which only ever held font settings on a real Omarchy install. It now reads the live theme at `$XDG_STATE_HOME/omarchy/current/theme/colors.toml`, the file `omarchy theme set` actually rewrites, with `shell.toml` kept as a secondary fallback candidate. `[theme] source` in config.toml is now honored.
- Several internal diagnostic `eprintln!` calls wrote directly to stderr while the TUI held the alternate screen, corrupting the display on every use (most visibly on `R`/refresh). These are now silent.
- `ftctl list` was called with a `--json` flag the real `ftctl` binary rejects outright; `ftctl list` already emits JSON on its own, so the flag was simply dropped.
- `$EDITOR` and "open with" commands are now parsed as a command line and split on whitespace before resolving the binary. A value like Omarchy's `omarchy-launch-editor --inline` previously failed to resolve at all, because the whole string was treated as one bare binary name.
- `chafa` was invoked with no `--format`, so its own format auto-detection could pick sixel or kitty graphics protocol output; captured as a plain string, that raw escape data rendered as garbled text. `chafa` is now pinned to an explicit format (`symbols`, `kitty`, or `sixels`) on every call. The ANSI parser (`src/ui/ansi.rs`) was hardened to fully consume any OSC/DCS/APC/PM/SOS escape sequence it encounters end to end (it previously only stripped the opening bytes), so a payload like this can never leak onto the screen as literal text again.
- `chafa` also defaults to probing the terminal (`--probe=auto`): writing a query and waiting up to 5 seconds for a response, over a controlling-terminal file descriptor it inherited from fim because that subprocess's stdin was left unredirected. That query's response raced fim's own key-event reader and could leak raw `rgb:RRRR/GGGG/BBBB` bytes into whatever text prompt (e.g. rename) happened to be focused at the time. Fixed with `--probe=off`, and by setting `.stdin(Stdio::null())` on every subprocess fim spawns that doesn't need real terminal interaction (`chafa`, `bat`, `pdftotext`, `ffmpegthumbnailer`, `file`, `trash-put`, `ftctl`), as defense in depth against the same class of bug recurring.
- The preview pane was capped at a fixed 60% of the right column's height, with the remaining 40% always reserved for the stats panel even though stats only ever renders a fixed, small number of fields. The stats panel now gets a fixed compact height and the preview pane gets all remaining vertical space.
- Terminal-graphics images stacked on top of each other and stayed on screen after navigating to the next file. Sixel graphics have no separate compositing layer the way the Kitty protocol does; they paint pixels directly into the cells they cover, so drawing a new, possibly differently-sized image only overwrote the cells it actually touched, leaving the previous image's pixels sitting in the cells around it. Every transition away from a shown image (to a different image, or to non-graphics content) now clears that image's full area first.
- Images were requested from `chafa` sized for the preview pane's outer rect, border included, but blitted starting just inside that border. Every image was rendered 2 columns and 2 rows larger than the space it was drawn into and overflowed past the pane's edges; because that overflow sat outside the area the fix above clears, the overflowing strip stayed on screen even after navigating away. Preview requests now use the pane's inner content dimensions, matching exactly where the image gets drawn.

### Changed

- Applied a round of clippy-suggested cleanup: `#[derive(Default)]` with `#[default]` variants replacing several manual `impl Default` blocks, `div_ceil` replacing a hand-written ceiling-division calculation, `strip_prefix` replacing `starts_with` plus manual slicing, a `&mut [Entry]` slice parameter replacing `&mut Vec<Entry>`, `io::Error::other`, and a redundant reference removal. A security review of the diff found no findings and no behavioral changes.
