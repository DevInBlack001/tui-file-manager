# Security

This covers what fim does with subprocesses, files and the transfer daemon.
Each claim names the source file that implements it. fim makes no network
calls of its own; remote sends are handed to `ftctl` (see
[Transfers](#transfers)).

## Threat Model

fim runs as the invoking user with no elevated privileges. The inputs it does
not control are file names and contents in the directories being browsed,
mounted devices and phones, `.desktop` files, the config file, and the output
of external tools it runs for previews. Root on the machine is outside the
model. One path elevates by user action: `ConfirmInstallEditor` in `app.rs`
runs `sudo pacman -S neovim` in the foreground, only after a confirmation key,
with `sudo` resolved through `resolve_bin`.

## Subprocesses

- **No shell anywhere.** Every spawn is `Command::new(path).args(...)`.
  `core/transfer.rs`, `fs/ops.rs`, `fs/mime.rs`, `core/mounts.rs`, and every
  `preview/*.rs` renderer build argument lists and never concatenate a command
  string.
- **Resolved absolute binaries.** The preview tools use fixed paths:
  `/usr/bin/chafa` (`preview/image.rs`), `/usr/bin/bat` (`preview/text.rs`),
  `/usr/bin/pdftotext` (`preview/pdf.rs`), `/usr/bin/ffmpegthumbnailer`
  (`preview/video.rs`), and `/usr/bin/file` or `/bin/file` (`fs/mime.rs`).
  Other tools go through `resolve_bin` (`fs/ops.rs`), which walks `$PATH`
  manually and returns an absolute path or `None`. `trash-put` has its own
  `find_trash_put` (`~/.local/bin`, `/usr/bin`, then `$PATH`). `ftctl` uses
  `resolve_ftctl` (`core/transfer.rs`). User typed "open with" command lines go
  through `resolve_command_line` (`app.rs`) and `.desktop` `Exec=` lines through
  `resolve_desktop_exec` (`fs/desktop_apps.rs`), which expands only the field
  codes `%f %F %u %U` (the path as one argv entry) and drops `%i %c %k`.
  Neither supports quoting; they split on whitespace.
- **Path arguments cannot become options.** `fs/mime.rs` passes `--` before the
  path, `ops::trash` passes `--` before the path, `ftctl enqueue` passes `--`
  before the sources, and `ops::compress` prefixes the archive name with `./`
  and passes `--` before the names.
- **stdin is nulled.** Every captured subprocess sets `Stdio::null()` on stdin
  (`mime.rs`, `ops.rs`, `transfer.rs`, `mounts.rs`, and all preview renderers),
  so no child can read or probe the real terminal. The `chafa` case that made
  this a rule is in [terminal-graphics.md](terminal-graphics.md). The one
  exception is `main.rs` `run_foreground`, which deliberately hands the
  terminal to the editor or `sudo` after leaving raw mode.
- **Detached launches.** `ops::spawn_detached` starts GUI programs in their own
  session (`setsid` in `pre_exec`) with null stdio and reaps the child on a
  thread.
- **Timeouts.** `ftctl enqueue` is killed after 10 s (`run_with_timeout`).
  `chafa` has a 10 s limit, `ffmpegthumbnailer` a 15 s limit, and `bat` and
  `pdftotext` 3 s each (`preview/proc.rs`).
- **Privileged ZFS commands.** `core/zfs.rs` runs `setsid -w pkexec <abs zpool>
  <args>` from a background thread. `pkexec` and `setsid` are pinned to
  `/usr/bin/pkexec` and `/usr/bin/setsid` (no `$PATH` search); a missing one
  produces a status message. `zpool` comes from the `FIM_ZPOOL` environment
  variable (must be an absolute path), otherwise the first `zpool` found in
  `/usr/bin`, `/usr/sbin`, `/sbin`, `/usr/local/sbin`, in that order. Each of
  the three binaries must be a regular file owned by root and not writable by
  group or others, checked with `stat` before every run; a file that fails the
  check is an error, never skipped for a later candidate. The only
  user-influenced argument is a pool name, validated against
  `^[A-Za-z0-9][A-Za-z0-9_.:-]*$` (255 chars max, so it cannot start with a
  dash) before any spawn. `-f` is never passed. stdin is null, stdout and
  stderr are each capped at 64 KiB (the rest is drained), at most 64 importable
  pools are listed, and error text is reduced to one clipped line without
  control characters. Authentication stays with the polkit agent; fim never
  sees a password. Every export and every import needs a confirmation popup.
  The command runs under `setsid` so pkexec has no controlling terminal and
  cannot prompt on the TUI's `/dev/tty`. Pools that hold a dataset at a system
  path (`/`, `/usr`, `/var`, `/home` and similar, matched per path component)
  are hidden from the device list entirely and refused for export.
- **Importing untrusted pools.** The import is
  `zpool import -R /run/media/<user> -o mntopts=nosuid,nodev <pool>`. The user
  name comes from `getpwuid_r` on the real uid (never an environment
  variable) and is validated; the altroot must be absolute with plain path
  components only. Datasets of the pool mount under the altroot, whatever
  mountpoints the pool carries, and with `nosuid` and `nodev`, so a foreign
  pool cannot place a setuid file or a device node on the running system. The
  confirmation popup names the pool and states the mount location and the
  `nosuid,nodev` options before anything runs. Pool properties and datasets
  are still data from the drive: only import pools you trust.
- **Resource contention.** Job polling reads the daemon socket directly rather
  than spawning `ftctl list`, so polling never starts the daemon or contends
  with it.

## Files

- **Bounded reads.** Config is capped at 256 KiB (`config/mod.rs`),
  `user-dirs.dirs` at 64 KiB (`fs/xdg.rs`), `.desktop` files at 64 KiB with at
  most 200 apps (`fs/desktop_apps.rs`), trash `.trashinfo` at 8 KiB with at
  most 5000 items and 1024 characters per field (`fs/trash.rs`),
  `/proc/self/mounts` through `read_capped` (`core/mounts.rs`), the recents
  state file at 512 KiB (`core/recents.rs`), `/etc/passwd` and `/etc/group`
  lookups at 2 MiB (`core/entry.rs`),
  the plain text preview at 1 MiB with lines clipped to 1000 characters, source
  maps at 256 KiB, the MPEG-TS sniff at 1 KiB, the binary sniff at 4 KiB
  (`preview/text.rs`, `fs/mime.rs`), and the SSH key sniff at 64 bytes
  (`preview/mod.rs`). The transfer socket reply is capped at 2 MiB.
- **Bounded tool output.** `bat` and `pdftotext` run through `run_capped`
  (`preview/proc.rs`): stdout is read through a 2 MiB cap on a helper thread,
  and the child is killed at the cap or after 3 s. `chafa` output is capped at
  16 MiB (`preview/image.rs`). `pdftotext` lines are clipped to 1000
  characters like every other text line.
- **Safe open for probes.** Every preview and MIME probe opens files through
  `fs/safe.rs` `open_regular`: `symlink_metadata` must report a regular file
  (FIFOs, sockets, devices, directories and symlinks are refused), the open
  uses `O_NONBLOCK | O_NOFOLLOW | O_NOCTTY`, and the type is checked again on
  the open descriptor. A FIFO named `zzz.ts` therefore cannot hang a probe and
  nothing can read `/dev/tty`. The preview worker reports a non-regular file
  as "not a regular file"; the `file` subprocess only runs on regular files.
  MIME detection (including that subprocess) runs on the preview worker; the
  UI thread uses a name-only guess until the worker answers.
- **Symlinks.** Entries are stat'ed with `symlink_metadata` (`core/entry.rs`) and
  trash items are never followed (`fs/trash.rs`). Every preview opener uses
  `open_regular` (so a symlink is refused at open time with `O_NOFOLLOW`); the
  `bat`, `pdftotext`, `chafa` and `ffmpegthumbnailer` paths still check
  `symlink_metadata` before the tool opens the path itself, so a swap between
  that check and the tool's own open is possible. This is a narrow window on
  files under the user's own control. Theme files and the recents state file
  are skipped when they are symlinks. The trash `.trashinfo` read opens with
  `O_NOFOLLOW`. Video thumbnails are created with `O_EXCL | O_NOFOLLOW`, mode
  0600, under a name from `getrandom`, retried on collision
  (`preview/video.rs`).
- **Atomic state writes.** `recents.rs` writes a temp file and renames it.
- **Sensitive content is not previewed.** `.ovpn` files and files that start
  like an SSH or TLS key get a glyph instead of their text
  (`preview/mod.rs`).
- **Terminal escapes.** ratatui 0.28 writes the text of a span to the terminal
  without filtering control characters, so an ESC, OSC or CSI in a file name,
  a preview line or a tool's error text would reach the terminal (an OSC 52
  sequence writes the clipboard, OSC 0 retitles the window). Two layers
  prevent that (`sanitize.rs`). First, every untrusted string is passed
  through `sanitize_display` (or `sanitize_line` for file content, which also
  expands tabs) where it becomes display text: file names (`Entry::display_name`,
  child listings, breadcrumbs, the title path, the filter), the stats panel,
  glyph captions, text previews (`plain_read`, the `.map` summaries, the
  `pdftotext` lines), `Unavailable` messages and the status bar. Every
  C0, DEL and C1 control character and the bidirectional override characters
  become U+FFFD. Second, `ui::draw` ends with `sanitize_buffer`, which replaces
  any frame cell whose symbol still holds such a character; it runs once per
  drawn frame. `ui/ansi.rs` keeps only SGR colour from `bat` and `chafa`
  output and drops every other escape sequence including its payload; it and
  the line clipper in `preview/text.rs` share one CSI-final-byte predicate
  (`sanitize::is_csi_final`). Render tests draw a directory of hostile names
  with hostile previews and assert no control character reaches any cell.
- **Bracketed paste.** crossterm ends a paste at the first `ESC[201~` it sees
  and parses the rest as key events, so a paste that embeds that terminator
  would run its tail as keystrokes. After a paste, `main.rs` drops key events
  in the same drain turn and for the next 50 ms. The limit remains: it stops
  the tail of an early-terminated paste, it does not make fim immune to a
  terminal that delivers the tail later.

## Command-Line Paths

`startup.rs` treats every argument as untrusted. Arguments are capped at 16
(first usable wins) and 4096 bytes, and rejected when they contain control
characters, also after percent-decoding. `file://` URIs go through
`mouse::parse_paste`, which decodes them and drops any URI whose authority is
not empty or `localhost`; other schemes are rejected. The path is
canonicalized (so no symlink remains) and must be a directory or a regular
file; a file is probed with `fs::safe::open_regular`, so a FIFO or device
named on the command line cannot block startup. Anything an argument
contributes to the screen goes through `sanitize_display`.

## D-Bus Surface (org.freedesktop.FileManager1)

`packaging/fim-filemanager1` is the only D-Bus service fim ships. It owns
`org.freedesktop.FileManager1` on the session bus (`DO_NOT_QUEUE`, so it never
displaces another file manager) and implements `ShowFolders`, `ShowItems` and
`ShowItemProperties`. Any process of the same user can call it, so each call is
validated before anything runs (`validate_uri`, unit-tested in
`packaging/test_fim_filemanager1.py`):

- at most 16 URIs per call and 4096 characters per URI;
- scheme `file` only, authority empty or `localhost` only, no query or
  fragment;
- control characters (C0, DEL, C1) rejected before and after percent-decoding;
  the decoded path must be valid UTF-8 and absolute;
- the path is resolved with `realpath` and must exist as a directory or a
  regular file;
- one bad URI rejects the whole call with `InvalidArgs` and nothing is
  launched.

Launching uses an argument list (`[xdg-terminal-exec, fim, path]`) through
`subprocess.Popen` with no shell, null stdio and a new session. Both binaries
are absolute paths: fixed locations first, then a `PATH` lookup that is
resolved with `realpath` and checked executable. `FIM_TERMINAL_EXEC` and
`FIM_BIN` override them and are accepted only when absolute and executable.
The helper exits after 30 s idle. `install.sh` writes the activation file
only when none exists or the existing one already names the helper.

## Transfers

`core/transfer.rs` `validate_sources` runs before any `ftctl` spawn. It
canonicalizes every source, which resolves a symlink in any path component
and any `..`. A source whose real path differs from the path given must
resolve inside `$HOME` (itself canonicalized); one that does not, or cannot
be resolved, rejects the whole enqueue. A source that is already its own
canonical path, such as a file on a mounted drive, is accepted outside
`$HOME`. Sources that are not regular files or directories (FIFOs, sockets,
devices) are rejected, and pasted or dropped paths of those kinds are removed
earlier (`check_pasted`, `mouse::validate_payload`). The checks for more than
16 dropped or pasted paths run on a worker thread, so a stalled mount cannot
block the UI. These checks are not a substitute for the daemon's own
validation: `ftctl`/`filetransferd` must validate sources again on its side,
since a path can change between this check and the daemon's open. The
destination (including a `user@host:/path` spec from `u`) is passed to `ftctl`
unvalidated. Host trust and authentication are left to the system SSH
configuration and the daemon.

The enqueue reply is parsed with `serde_json`. A failure surfaces as a
`TransferError` and a status line, never a panic.

## Supply Chain

`install.sh` offers to install the companion `ftctl` plugin by cloning and
running its installer without pinning a commit or tag. The prompt is explicit,
and this is noted in [status.md](status.md) from the original security review.
