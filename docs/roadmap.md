# Roadmap

Planned work, newest decisions first. Nothing here is implemented yet.

## Next: GUI-style look, mouse, and drag and drop

- Mouse support on top of the existing keyboard UI: click, double-click, wheel
  scroll, right-click context menu, rubber-band selection, draggable pane
  dividers.
- Drag and drop inside fim: drag selected entries onto a folder, a sidebar
  bookmark, a device, or a trash target, then choose Copy, Move, or Cancel.
  Drag to reorder sidebar bookmarks. Paths pasted from a GUI file manager copy
  into the current folder after the same confirmation.
- GUI-style chrome: rounded panels, a clickable toolbar and breadcrumb bar,
  hover highlights, scrollbars, and a pill-style status bar, all derived from
  the live theme.
- Dragging out of fim into other applications is not possible in a terminal
  and is not planned.

## Later

- Byte-level progress for rsync copies in fim's job panel (needs the transfer
  daemon to report bytes for rsync jobs; today it reports 0 done and unknown
  total).
