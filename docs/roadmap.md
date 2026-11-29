# Roadmap

Planned work, newest decisions first.

## Done in 0.6.0: GUI-style look, mouse, and drag and drop

- Mouse support on top of the keyboard UI: click, double-click, wheel scroll,
  right-click context menu, rubber-band selection, draggable pane dividers.
- Drag and drop inside fim onto a folder, a breadcrumb, a sidebar bookmark, a
  device, or the trash zone, with a Copy, Move, or Cancel choice. Bookmark
  reordering. Pasted paths from a GUI file manager copy or move into the
  current folder after the same choice.
- GUI-style chrome: rounded panels, a clickable toolbar and breadcrumb bar,
  hover highlights, scrollbars, and a pill-style status bar, all derived from
  the live theme.
- Dirty-flag render loop for near-zero idle CPU.
- ZFS pool eject (`E`) and import (`I`) from the sidebar.
- Dragging out of fim into other applications is not possible in a terminal
  and is not planned.

## Later

- Byte-level progress for rsync copies in fim's job panel (needs the transfer
  daemon to report bytes for rsync jobs; today it reports 0 done and unknown
  total).
- Persist bookmark order and pane sizes (fim never writes `config.toml`
  today, so both reset on restart).
