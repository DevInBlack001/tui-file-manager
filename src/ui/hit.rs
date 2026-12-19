// ui/hit.rs - Screen hit map: every frame the renderers record which
// rectangle belongs to which interactive target, and mouse handling looks
// positions up here instead of re-deriving layout.

use ratatui::layout::Rect;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolbarBtn {
    Back,
    Forward,
    Up,
    NewFolder,
    View,
    Layout,
    Theme,
    ZoomOut,
    ZoomIn,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Divider {
    Sidebar,
    Preview,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PopupBtn {
    Copy,
    Move,
    Cancel,
    Confirm,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrollTarget {
    List,
    Preview,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Toolbar(ToolbarBtn),
    Crumb(usize),
    Row(usize),
    /// A row of the inactive pane while the window is split.
    SplitRow(usize),
    SidebarItem(usize),
    Divider(Divider),
    MenuItem(usize),
    PopupButton(PopupBtn),
    /// A row of the ZFS import picker.
    PickerItem(usize),
    Scrollbar(ScrollTarget),
    TrashZone,
    /// A page tab in the help overlay header.
    HelpTab(usize),
    ListBlank,
}

#[derive(Default, Debug)]
pub struct HitMap {
    regions: Vec<(Rect, Target)>,
}

impl HitMap {
    pub fn clear(&mut self) {
        self.regions.clear();
    }

    pub fn push(&mut self, rect: Rect, target: Target) {
        self.regions.push((rect, target));
    }

    /// Every recorded row region with its entry index (only rows that were
    /// drawn, so the count follows the window and not the directory size).
    pub fn rows(&self) -> Vec<(Rect, usize)> {
        self.regions.iter().filter_map(|(r, t)| if let Target::Row(i) = t { Some((*r, *i)) } else { None }).collect()
    }

    /// The last recorded rectangle for `target`, if it was drawn.
    pub fn rect_of(&self, target: Target) -> Option<Rect> {
        self.regions.iter().rev().find(|(_, t)| *t == target).map(|(r, _)| *r)
    }

    #[cfg(test)]
    pub fn regions_have_scrollbar(&self) -> bool {
        self.rect_of(Target::Scrollbar(ScrollTarget::List)).is_some()
    }

    /// The target under cell (x, y); the last pushed matching region wins.
    pub fn at(&self, x: u16, y: u16) -> Option<Target> {
        self.regions
            .iter()
            .rev()
            .find(|(r, _)| x >= r.x && x < r.x.saturating_add(r.width) && y >= r.y && y < r.y.saturating_add(r.height))
            .map(|(_, t)| *t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_region_wins_on_overlap() {
        let mut h = HitMap::default();
        h.push(Rect::new(0, 0, 10, 10), Target::ListBlank);
        h.push(Rect::new(2, 2, 2, 2), Target::MenuItem(0));
        assert_eq!(h.at(3, 3), Some(Target::MenuItem(0)));
        assert_eq!(h.at(8, 8), Some(Target::ListBlank));
    }

    #[test]
    fn miss_returns_none() {
        let mut h = HitMap::default();
        h.push(Rect::new(0, 0, 10, 10), Target::ListBlank);
        assert_eq!(h.at(10, 0), None);
        assert_eq!(h.at(0, 10), None);
    }

    #[test]
    fn clear_empties() {
        let mut h = HitMap::default();
        h.push(Rect::new(0, 0, 10, 10), Target::ListBlank);
        h.clear();
        assert_eq!(h.at(1, 1), None);
    }
}
