// core/bookmarks.rs - Sidebar bookmark sections built from XDG dirs and user config.

use crate::fs::xdg::XdgDirs;
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// A single bookmark entry rendered in the sidebar.
#[derive(Clone, Debug)]
pub struct Bookmark {
    /// Label shown in the sidebar.
    pub name: String,
    /// Target path for navigation.
    pub path: PathBuf,
    /// False when the path does not exist or is not a directory.
    pub exists: bool,
    /// True for the special "Recents" pseudo-entry (opens the recents list).
    pub is_recents: bool,
    /// Nerd Font glyph override for mounted devices (USB/network/phone);
    /// `None` uses the usual folder icon.
    pub icon: Option<&'static str>,
    /// Used-space percentage, shown as a suffix for the sidebar's DISKS
    /// section entries; `None` for every other kind of bookmark.
    pub disk_percent: Option<u8>,
    /// Source dataset (`pool/dataset`) when this device is a mounted ZFS
    /// filesystem; its pool is what eject exports.
    pub zfs_dataset: Option<String>,
}

/// A user-defined bookmark read from config.toml.
#[derive(Clone, Debug)]
pub struct CustomBookmark {
    pub name: String,
    pub path: PathBuf,
}

/// The full set of sidebar bookmarks, split into standard sections and user
/// custom bookmarks.
#[derive(Clone, Debug)]
pub struct Bookmarks {
    /// Standard sections (Home, Documents, Pictures, Videos, Work, Recents).
    pub sections: Vec<Bookmark>,
    /// User-defined entries from config.toml [[bookmarks.custom]].
    pub custom: Vec<Bookmark>,
    /// Currently mounted removable/network devices, refreshed periodically
    /// by `App::maybe_poll_mounts` (see core::mounts::detect). Empty until
    /// the first poll and whenever nothing is mounted.
    pub devices: Vec<Bookmark>,
    /// Every detected disk (internal and external) with its used-space
    /// percentage, refreshed on the same cadence as `devices` (see
    /// core::diskspace::detect_all). Always-visible summary; `Tab` still
    /// cycles to a separate, more detailed panel with bars and byte counts.
    pub disks: Vec<Bookmark>,
}

impl Bookmarks {
    /// Move custom bookmark `from` so it ends up at index `to`. False (and
    /// no change) for stale or equal indices.
    pub fn move_custom(&mut self, from: usize, to: usize) -> bool {
        let n = self.custom.len();
        if from >= n || to >= n || from == to {
            return false;
        }
        let item = self.custom.remove(from);
        self.custom.insert(to, item);
        true
    }
}

// ---------------------------------------------------------------------------
// build
// ---------------------------------------------------------------------------

/// Build sidebar bookmarks from XDG directories and user-supplied custom entries.
///
/// Standard sections (in sidebar order):
///   Home       - always present; uses `xdg.home`.
///   Documents  - present if `xdg.documents` is `Some` and is a directory.
///   Downloads  - present if `xdg.downloads` is `Some` and is a directory.
///   Pictures   - present if `xdg.pictures` is `Some` and is a directory.
///   Videos     - present if `xdg.videos` is `Some` and is a directory.
///   Work       - present if `xdg.work` is `Some` and is a directory.
///   Recents    - always present as a special pseudo-entry (is_recents=true).
pub fn build(xdg: &XdgDirs, custom: &[CustomBookmark]) -> Bookmarks {
    let mut sections: Vec<Bookmark> = Vec::new();

    // Home is always included. By definition it exists (dirs::home_dir is non-empty
    // on any POSIX system, and we resolved it to "/" as a fallback).
    sections.push(Bookmark {
        name: "Home".to_string(),
        path: xdg.home.clone(),
        exists: xdg.home.is_dir(),
        is_recents: false,
        icon: None,
        disk_percent: None,
        zfs_dataset: None,
    });

    // Optional standard XDG directories.
    let optional: &[(&str, &Option<PathBuf>)] = &[
        ("Documents", &xdg.documents),
        ("Downloads", &xdg.downloads),
        ("Pictures",  &xdg.pictures),
        ("Videos",    &xdg.videos),
        ("Work",      &xdg.work),
    ];

    for (label, opt_path) in optional {
        if let Some(path) = opt_path {
            let exists = path.is_dir();
            sections.push(Bookmark {
                name: label.to_string(),
                path: path.clone(),
                exists,
                is_recents: false,
                icon: None,
                disk_percent: None,
                zfs_dataset: None,
            });
        }
    }

    // Recents is always the last standard section and is a special pseudo-entry:
    // navigating to it opens the recents list rather than a real directory.
    sections.push(Bookmark {
        name: "Recents".to_string(),
        path: PathBuf::new(), // placeholder; app.rs handles is_recents specially
        exists: true,
        is_recents: true,
        icon: None,
        disk_percent: None,
        zfs_dataset: None,
    });

    // User custom bookmarks.
    let custom_bookmarks: Vec<Bookmark> = custom
        .iter()
        .map(|cb| {
            let exists = cb.path.is_dir();
            Bookmark {
                name: cb.name.clone(),
                path: cb.path.clone(),
                exists,
                is_recents: false,
                icon: None,
                disk_percent: None,
                zfs_dataset: None,
            }
        })
        .collect();

    Bookmarks {
        sections,
        custom: custom_bookmarks,
        devices: Vec::new(),
        disks: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bm(name: &str) -> Bookmark {
        Bookmark { name: name.into(), path: PathBuf::from("/x"), exists: true, is_recents: false, icon: None, disk_percent: None, zfs_dataset: None }
    }

    fn with_custom(names: &[&str]) -> Bookmarks {
        Bookmarks { sections: vec![], custom: names.iter().map(|n| bm(n)).collect(), devices: vec![], disks: vec![] }
    }

    fn names(b: &Bookmarks) -> Vec<&str> {
        b.custom.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn move_custom_reorders_forward_and_back() {
        let mut b = with_custom(&["a", "b", "c"]);
        assert!(b.move_custom(0, 2));
        assert_eq!(names(&b), ["b", "c", "a"]);
        assert!(b.move_custom(2, 0));
        assert_eq!(names(&b), ["a", "b", "c"]);
    }

    #[test]
    fn move_custom_ignores_stale_indices() {
        let mut b = with_custom(&["a", "b"]);
        assert!(!b.move_custom(0, 0));
        assert!(!b.move_custom(5, 0));
        assert!(!b.move_custom(0, 9));
        assert_eq!(names(&b), ["a", "b"]);
    }
}
