# Performance

Measurements for fim 0.6.0 and how to repeat them. The budgets come from
`docs/superpowers/specs/2026-11-28-gui-mouse-dnd-design.md`.

## Machine

- Intel Core i7-8650U (4 cores, 8 threads), 15 GB RAM
- Linux 7.2.15 (Omarchy), tmux as the pseudo terminal, 200x50 cells
- `cargo build --release` (default release profile)

## Results

| Measurement | Budget | Result |
|---|---|---|
| Idle CPU over 60 s, small directory | under 0.3 % | 11 ticks = 0.18 % |
| Idle CPU over 60 s, 10,000 file directory | under 0.3 % | 12 ticks = 0.20 % |
| Resident memory, idle, small directory | 6 MB baseline + 2 MB | 5.6 MB (2 threads) |
| Resident memory, 10,000 file directory | n/a | 10.0 MB (entries held in memory) |
| `j` key to changed screen, 10,000 files | 33 ms worst case | 8 to 12 ms measured end to end, of which about 10 ms is the `tmux capture-pane` call itself |
| CPU per `j` in a 10,000 file directory (200 keys, 50 ms apart) | n/a | about 2.5 ms including the redraw |
| 6,000 SGR mouse-move events | n/a | 5 ticks (small dir), 7 ticks (10,000 files), 50 to 70 ms of CPU |
| 6,000 left-button drag events, rubber band | n/a | 8 ticks (small dir), 9 ticks (10,000 files) |
| 6,000 left-button drag events, pane divider | n/a | 11 ticks |
| 62 KB bracketed paste of plain text | n/a | under 1 tick (about 10 ms) |
| 3,000 pasted paths, bracketed | n/a | 1 tick, existence check runs on a background thread |
| 62 KB unbracketed paste of prose | n/a | 94 % of one core for about a minute (see below) |

A tick is 10 ms (`/proc/<pid>/stat` fields 14 + 15, utime + stime).

## Why idle is cheap

The loop draws only when `App::needs_redraw` is set (input, background
results, status expiry, resize, drag ticks). Between events it sleeps in
`event::poll` until `App::next_deadline`, the time to the next due timer
(mount poll every 3 s, MTP poll every 5 s, job poll, status expiry), capped at
`IDLE_CEILING` (5 s). The fixed 150 ms wake of v0.5.0 is gone. While a worker thread result is outstanding the wait is
50 ms, and 16 ms during a drag animation.

## Unbracketed paste

Pasting about 62 KB of prose with bracketed paste off (tmux `paste-buffer`
without `-p`) held fim near 94 % CPU for about a minute. This is expected:
without the bracket markers the terminal delivers every character as a key
press, and each press runs its normal command. In a 10,000 file directory `h`,
`l` and `Enter` re-read the directory (several milliseconds each), `a` selects
all 10,000 entries (about 4 ms each), and so on. 62 KB of text contains
thousands of those. Event handling was not the cost: a separate counter showed
drawing at about 1.2 ms per frame.

Bracketed paste (`Event::Paste`) does no per-character work. fim enables it at
startup, and real terminal emulators wrap pastes in the markers on their own.
Only `tmux paste-buffer` without `-p` and similar raw injection bypass it.

The real defect was in the loop: the drain that coalesces queued events had no
bound, so a flood kept it inside one turn and nothing was drawn until the whole
flood had been handled (the screen froze). The drain now stops after
`DRAIN_BUDGET` (8 ms of handling), draws, and carries on, so the screen stays
live during a flood. Total work is unchanged because each key still runs its
command.

## How to repeat

Build and start fim in a scratch directory inside tmux. `exec` makes the pane
pid fim's own pid, which `/proc/<pid>/stat` needs:

```
cargo build --release
mkdir -p /tmp/fimperf/big && cd /tmp/fimperf/big && seq 1 10000 | sed 's/^/f/' | xargs touch
tmux new-session -d -s fimperf -x 200 -y 50 "cd /tmp/fimperf/big && exec /abs/path/to/target/release/fim"
pid=$(tmux list-panes -t fimperf -F '#{pane_pid}')
```

Never match fim by name with `pgrep`
(that can pick up a fim you are using for real work).

CPU over a window:

```
a=$(awk '{print $14+$15}' /proc/$pid/stat); sleep 60; b=$(awk '{print $14+$15}' /proc/$pid/stat)
echo "ticks: $((b-a))"          # percent CPU = ticks / 60
grep -E 'VmRSS|VmHWM|Threads' /proc/$pid/status
```

Key latency: capture the screen, send a key, and poll `capture-pane` until the
hash changes, timing with `date +%s%N`. Time an empty `capture-pane` call the
same way and subtract it (about 10 ms here).

Mouse floods: send SGR sequences with `tmux send-keys -t fimperf -l`, 100
events per call (a larger argument fails with "command too long"):

```
printf '\e[<35;%d;%dM' X Y     # motion, no button
printf '\e[<0;%d;%dM' X Y      # left press
printf '\e[<32;%d;%dM' X Y     # left drag
printf '\e[<0;%d;%dm' X Y      # left release
```

`tmux paste-buffer` strips the escape byte, so it cannot carry mouse events;
the sequence arrives as plain keys. The sidebar divider sits on the first
column of the file pane, so read its column from the screen (the left border
of the file list) and add one for the 1-based SGR coordinate.

Pastes: `tmux load-buffer file; tmux paste-buffer -t fimperf` (unbracketed) and
`paste-buffer -p` (bracketed, honoured because fim enabled the mode).
