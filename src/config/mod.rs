pub mod loader;

use serde::{Deserialize, Deserializer};
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

/// Named layout combinations: which panes are shown and where the sidebar
/// sits, cycled at runtime with `Tab`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum LayoutMode {
    /// sidebar | filelist | preview (the original layout).
    #[default]
    Left,
    /// filelist | preview | sidebar.
    Right,
    /// sidebar spans the top, filelist | preview below.
    Top,
    /// sidebar hidden; filelist gets the extra width.
    NoSidebar,
    /// preview hidden; filelist gets the extra width.
    NoPreview,
    /// The preview pane's spot is replaced by a disk usage panel:
    /// total/used/free with a visual bar, for every internal and external
    /// disk currently detected.
    Disks,
}

impl LayoutMode {
    /// The order `Tab` cycles through.
    pub fn next(self) -> Self {
        match self {
            LayoutMode::Left => LayoutMode::Right,
            LayoutMode::Right => LayoutMode::Top,
            LayoutMode::Top => LayoutMode::NoSidebar,
            LayoutMode::NoSidebar => LayoutMode::NoPreview,
            LayoutMode::NoPreview => LayoutMode::Disks,
            LayoutMode::Disks => LayoutMode::Left,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LayoutMode::Left => "sidebar left",
            LayoutMode::Right => "sidebar right",
            LayoutMode::Top => "sidebar top",
            LayoutMode::NoSidebar => "sidebar hidden",
            LayoutMode::NoPreview => "preview hidden",
            LayoutMode::Disks => "disks panel",
        }
    }
}

/// How the file list renders its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum ViewMode {
    /// Name, size, mtime columns (the original view).
    #[default]
    List,
    /// Name only, one line per entry - fits more files on screen.
    Compact,
    /// List columns plus permissions, owner, and link count.
    Detailed,
    /// Icon grid, no metadata columns.
    Grid,
    /// The current directory's list, with one directory's immediate children
    /// peekable inline (toggle with `z`) without navigating into it.
    Tree,
    /// Parent directory alongside the current one; the preview pane lists a
    /// focused subdirectory's contents instead of just a summary.
    Columns,
}

impl ViewMode {
    /// The order `v` cycles through.
    pub fn next(self) -> Self {
        match self {
            ViewMode::List => ViewMode::Compact,
            ViewMode::Compact => ViewMode::Detailed,
            ViewMode::Detailed => ViewMode::Grid,
            ViewMode::Grid => ViewMode::Tree,
            ViewMode::Tree => ViewMode::Columns,
            ViewMode::Columns => ViewMode::List,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::List => "list",
            ViewMode::Compact => "compact",
            ViewMode::Detailed => "detailed",
            ViewMode::Grid => "grid",
            ViewMode::Tree => "tree",
            ViewMode::Columns => "columns",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Mtime,
    Type,
}


#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum ImageRenderer {
    #[default]
    Auto,
    Chafa,
    None,
}


/// Where to load the colour theme from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[derive(Default)]
pub enum ThemeSource {
    /// Detect automatically: try Omarchy shell.toml, then built-in.
    #[default]
    Auto,
    /// Always use the built-in fallback palette.
    Builtin,
    /// Load from an explicit file path.
    Path(PathBuf),
}


// Custom deserializer for ThemeSource so TOML can express it as a string or
// as a table with a "path" key.
impl<'de> Deserialize<'de> for ThemeSource {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Accept either a plain string or a map { path = "..." }.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Str(String),
            Map { path: String },
        }

        match Raw::deserialize(d)? {
            Raw::Str(s) => match s.to_lowercase().as_str() {
                "auto"    => Ok(ThemeSource::Auto),
                "builtin" => Ok(ThemeSource::Builtin),
                other     => Ok(ThemeSource::Path(PathBuf::from(other))),
            },
            Raw::Map { path } => Ok(ThemeSource::Path(PathBuf::from(path))),
        }
    }
}

// ---------------------------------------------------------------------------
// Sub-structs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub show_hidden: bool,
    pub sort_key: SortKey,
    pub sort_reverse: bool,
    /// Sidebar panel width as a percentage of terminal width (1-99).
    pub sidebar_width_pct: u8,
    /// Preview panel width as a percentage of terminal width (1-99).
    pub preview_width_pct: u8,
    /// Named layout combination (sidebar side/visibility, preview visibility).
    pub layout_mode: LayoutMode,
    /// Blank rows inserted between sidebar entries.
    pub sidebar_row_spacing: u8,
    /// Show Nerd Font type icons next to directory/file names.
    pub show_icons: bool,
    /// File list rendering: a row-per-entry table, or an icon grid.
    pub view_mode: ViewMode,
    /// Show the toolbar and breadcrumb rows (hidden automatically on small terminals).
    pub toolbar: bool,
    /// Item view size level, `ITEM_SIZE_MIN..=ITEM_SIZE_MAX` (0 is the
    /// default size). Clamped on load.
    pub item_size: i64,
}

/// Smallest and largest item size level.
pub const ITEM_SIZE_MIN: i8 = -2;
pub const ITEM_SIZE_MAX: i8 = 3;

/// Clamp any integer to the valid item size range.
pub fn clamp_item_size(level: i64) -> i8 {
    level.clamp(ITEM_SIZE_MIN as i64, ITEM_SIZE_MAX as i64) as i8
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            show_hidden:         false,
            sort_key:            SortKey::Name,
            sort_reverse:        false,
            sidebar_width_pct:   18,
            preview_width_pct:   36,
            layout_mode:         LayoutMode::Left,
            sidebar_row_spacing: 1,
            show_icons:          true,
            view_mode:           ViewMode::Columns,
            toolbar:             true,
            item_size:           1,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PreviewConfig {
    pub enabled: bool,
    /// Maximum lines to read for text preview.
    pub max_text_lines: usize,
    /// Deprecated and ignored: hex dump previews were replaced by glyphs.
    /// Still parsed so existing config files keep loading.
    #[allow(dead_code)]
    pub max_binary_bytes: usize,
    pub image_renderer: ImageRenderer,
    pub video_thumbs: bool,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            enabled:          true,
            max_text_lines:   200,
            max_binary_bytes: 512,
            image_renderer:   ImageRenderer::Auto,
            video_thumbs:     true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub source: ThemeSource,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            source: ThemeSource::Auto,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustomBookmark {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct BookmarksConfig {
    /// If None, `$HOME/Work` is checked at runtime.
    pub work_dir: Option<PathBuf>,
    pub custom: Vec<CustomBookmark>,
}


#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct TransferConfig {
    /// Path to `ftctl` binary. If None, it is resolved from PATH at runtime.
    pub ftctl_path: Option<PathBuf>,
}


#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RecentsConfig {
    pub max_entries: usize,
}

impl Default for RecentsConfig {
    fn default() -> Self {
        Self { max_entries: 50 }
    }
}

// ---------------------------------------------------------------------------
// Top-level Config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub ui: UiConfig,
    pub preview: PreviewConfig,
    pub theme: ThemeConfig,
    pub bookmarks: BookmarksConfig,
    pub transfer: TransferConfig,
    pub recents: RecentsConfig,
}

// ---------------------------------------------------------------------------
// Path expansion helpers
// ---------------------------------------------------------------------------

/// Expand a leading `~/` or `$HOME/` in a path string to the real home dir.
fn expand_path(p: PathBuf, home: &std::path::Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix("~/") {
        home.join(rest)
    } else if let Some(rest) = s.strip_prefix("$HOME/") {
        home.join(rest)
    } else if s.as_ref() == "~" || s.as_ref() == "$HOME" {
        home.to_path_buf()
    } else {
        p
    }
}

/// Apply `expand_path` to every `PathBuf` inside Config that the user might
/// have written with a `~/` prefix.
fn expand_all_paths(cfg: &mut Config, home: &std::path::Path) {
    if let Some(ref p) = cfg.bookmarks.work_dir.clone() {
        cfg.bookmarks.work_dir = Some(expand_path(p.clone(), home));
    }
    for bm in &mut cfg.bookmarks.custom {
        bm.path = expand_path(bm.path.clone(), home);
    }
    if let ThemeSource::Path(ref p) = cfg.theme.source.clone() {
        cfg.theme.source = ThemeSource::Path(expand_path(p.clone(), home));
    }
    if let Some(ref p) = cfg.transfer.ftctl_path.clone() {
        cfg.transfer.ftctl_path = Some(expand_path(p.clone(), home));
    }
}

// ---------------------------------------------------------------------------
// Config serialization (for writing defaults)
// ---------------------------------------------------------------------------

/// Produce a minimal default TOML document so we can write a starter file.
fn default_toml_content() -> &'static str {
    r#"# fim configuration
# https://github.com/DevInBlack001/tui-file-manager

[ui]
show_hidden         = false
sort_key            = "name"
sort_reverse        = false
sidebar_width_pct   = 18
preview_width_pct   = 36
layout_mode         = "left"    # left | right | top | no_sidebar | no_preview | disks
sidebar_row_spacing = 1         # blank rows between sidebar entries
show_icons          = true
view_mode           = "list"    # list | compact | detailed | grid | tree | columns
toolbar             = true      # toolbar + breadcrumb rows (auto-hidden on small terminals)
item_size           = 1         # item view size, -2 to 3 (+/- and Ctrl+wheel adjust it live)

[preview]
enabled          = true
max_text_lines   = 200
image_renderer   = "auto"
video_thumbs     = true

[theme]
source = "auto"

[bookmarks]
# work_dir = "~/Work"
custom = []

[transfer]
# ftctl_path = "~/.local/bin/ftctl"

[recents]
max_entries = 50
"#
}

// ---------------------------------------------------------------------------
// load_or_default
// ---------------------------------------------------------------------------

/// Resolve the config file path using XDG_CONFIG_HOME / home fallback.
fn config_file_path() -> Option<PathBuf> {
    dirs::config_dir().map(|p| p.join("tui-fm").join("config.toml"))
}

/// Load configuration from disk, creating the file if absent, falling back to
/// defaults on any parse error.
pub fn load_or_default() -> Config {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));

    let cfg_path = match config_file_path() {
        Some(p) => p,
        None => {
            eprintln!("[fim/config] could not determine config directory; using defaults");
            return Config::default();
        }
    };

    // File does not exist: write defaults and return default config.
    if !cfg_path.exists() {
        if let Some(parent) = cfg_path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!(
                    "[fim/config] could not create config dir '{}': {e}",
                    parent.display()
                );
            }
        }
        if let Err(e) = std::fs::write(&cfg_path, default_toml_content()) {
            eprintln!(
                "[fim/config] could not write default config to '{}': {e}",
                cfg_path.display()
            );
        }
        return Config::default();
    }

    // Read file, capped at 256 KiB to avoid unbounded memory growth.
    let content = match read_capped(&cfg_path, 256 * 1024) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "[fim/config] could not read '{}': {e}; using defaults",
                cfg_path.display()
            );
            return Config::default();
        }
    };

    // Parse TOML.
    let mut cfg: Config = match toml::from_str(&content) {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "[fim/config] parse error in '{}': {e}; using defaults",
                cfg_path.display()
            );
            return Config::default();
        }
    };

    // Expand ~/... and $HOME/... in path fields.
    expand_all_paths(&mut cfg, &home);
    cfg.ui.item_size = clamp_item_size(cfg.ui.item_size) as i64;

    cfg
}

/// Read a file, consuming at most `max_bytes` bytes.
fn read_capped(path: &std::path::Path, max_bytes: u64) -> Result<String, std::io::Error> {
    use std::io::Read;
    let f = std::fs::File::open(path)?;
    let mut buf = String::new();
    f.take(max_bytes).read_to_string(&mut buf)?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_size_clamps_to_range() {
        assert_eq!(clamp_item_size(0), 0);
        assert_eq!(clamp_item_size(-99), ITEM_SIZE_MIN);
        assert_eq!(clamp_item_size(99), ITEM_SIZE_MAX);
        assert_eq!(clamp_item_size(i64::MIN), ITEM_SIZE_MIN);
        assert_eq!(clamp_item_size(i64::MAX), ITEM_SIZE_MAX);
    }

    #[test]
    fn item_size_parses_and_defaults() {
        let cfg: Config = toml::from_str("[ui]\nitem_size = 2\n").unwrap();
        assert_eq!(cfg.ui.item_size, 2);
        let cfg: Config = toml::from_str("[ui]\nitem_size = 400\n").unwrap();
        assert_eq!(clamp_item_size(cfg.ui.item_size), ITEM_SIZE_MAX);
        assert_eq!(Config::default().ui.item_size, 1);
    }
}
