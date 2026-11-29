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
  `chafa` has a 10 s limit and `ffmpegthumbnailer` a 15 s limit.
- **Privileged ZFS commands.** `core/zfs.rs` runs `pkexec <abs zpool> export
  <pool>`, `... import` and `... import <pool>` from a background thread.
  Both binaries come from `resolve_bin`; a missing one produces a status
  message. The only user-influenced argument is a pool name, validated against
  `^[A-Za-z0-9][A-Za-z0-9_.:-]*$` (255 chars max, so it cannot start with a
  dash) before any spawn. `-f` is never passed. stdin is null, stdout and
  stderr are each capped at 64 KiB (the rest is drained), at most 64 importable
  pools are listed, and error text is reduced to one clipped line without
  control characters. Authentication stays with the polkit agent; fim never
  sees a password. Every export needs a confirmation popup. The command runs
  as `setsid -w pkexec ...` so pkexec has no controlling terminal and cannot
  prompt on the TUI's `/dev/tty`; `setsid` is resolved like the other binaries
  and a missing one is reported. Pools that hold a dataset at a system path
  (`/`, `/usr`, `/var`, `/home` and similar, matched per path component) are
  hidden from the device list entirely and refused for export.
- **Importing untrusted pools.** `zpool import <pool>` mounts the pool's
  datasets at the mountpoints the pool itself carries, as root, and fim passes
  neither `-R` nor `-N` so that datasets mount normally. A pool from an
  untrusted drive can therefore mount over paths it chooses. Only import pools
  you trust.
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
- **Bounded tool output.** `bat` and `pdftotext` output is capped at 2 MiB, and
  `chafa` output at 16 MiB (`preview/text.rs`, `pdf.rs`, `image.rs`).
- **Symlinks.** Entries are stat'ed with `symlink_metadata` (`core/entry.rs`) and
  trash items are never followed (`fs/trash.rs`). The text, PDF, image and
  video previews refuse a symlink with `is_symlink()`. Theme files and the
  recents state file are skipped when they are symlinks. The trash `.trashinfo`
  read opens with `O_NOFOLLOW`. The other checks are `is_symlink()` followed by
  an open, so a swap between the two calls is possible. This is a narrow
  window on files under the user's own control.
- **Atomic state writes.** `recents.rs` writes a temp file and renames it.
- **Sensitive content is not previewed.** `.ovpn` files and files that start
  like an SSH or TLS key get a glyph instead of their text
  (`preview/mod.rs`).
- **Terminal escapes.** `ui/ansi.rs` keeps only SGR colour and drops every other
  escape sequence including its payload, so output from `bat` or `chafa` or a
  hostile file cannot move the cursor or inject Sixel text into the display.
  Tests cover OSC, DCS and unterminated sequences.

## Transfers

`core/transfer.rs` `validate_sources` runs before any `ftctl` spawn. For each
source that is a symlink it calls `canonicalize()` and rejects the whole
enqueue when the target is outside `$HOME` or cannot be resolved. Regular
files outside `$HOME` are accepted, and the destination (including a
`user@host:/path` spec from `u`) is passed to `ftctl` unvalidated. Host trust
and authentication are left to the system SSH configuration and the daemon.

The enqueue reply is parsed with `serde_json`. A failure surfaces as a
`TransferError` and a status line, never a panic.

## Supply Chain

`install.sh` offers to install the companion `ftctl` plugin by cloning and
running its installer without pinning a commit or tag. The prompt is explicit,
and this is noted in [status.md](status.md) from the original security review.
