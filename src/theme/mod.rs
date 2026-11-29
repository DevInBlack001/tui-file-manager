use std::path::PathBuf;

use ratatui::style::Color;

use crate::config::ThemeSource;

/// Full colour palette used throughout the TUI.
pub struct Theme {
    pub fg: Color,
    pub fg_dim: Color,
    pub fg_bright: Color,
    pub bg: Color,
    pub bg_dark: Color,
    pub bg_darker: Color,
    pub bg_lighter: Color,
    pub selection_bg: Color,
    pub accent: Color,
    pub muted: Color,
    pub red: Color,
    pub green: Color,
    pub yellow: Color,
    pub cyan: Color,
    pub blue: Color,
    pub magenta: Color,
    /// Chrome colours, derived from the fields above by `derive_chrome`.
    pub hover_bg: Color,
    pub selection_soft: Color,
    pub border_muted: Color,
    pub pill_bg: Color,
}

impl Theme {
    /// Fill the chrome fields from the base palette. Every loader calls this
    /// last so Omarchy, pywal and builtin palettes all get them.
    pub fn derive_chrome(&mut self) {
        // Hover is a faint lift from bg toward bg_lighter, the soft selection
        // a stronger one toward selection_bg; the cursor row keeps the full
        // selection_bg, so all three read as different steps.
        //
        // Very dark palettes (a near-black background with a lighter shade a
        // few levels above it) make these steps vanish, so each derived colour
        // is lifted toward the foreground until it clears a minimum luma step
        // from the colour it sits on. Palettes that already have enough
        // contrast are left untouched.
        self.selection_bg = lift(self.bg, self.selection_bg, self.fg, MIN_SELECTION_STEP);
        self.hover_bg = blend(self.bg, self.bg_lighter, 40).unwrap_or(self.bg_lighter);
        self.hover_bg = lift(self.bg, self.hover_bg, self.fg, MIN_HOVER_STEP);
        self.selection_soft = blend(self.bg, self.selection_bg, 75).unwrap_or(self.selection_bg);
        self.selection_soft = lift(self.bg, self.selection_soft, self.fg, MIN_SOFT_STEP);
        self.border_muted = lift(self.bg, self.muted, self.fg, MIN_BORDER_STEP);
        // Pills sit on the status bar (bg_darker); keep them distinguishable.
        self.pill_bg = if self.bg_dark == self.bg_darker { self.bg_lighter } else { self.bg_dark };
        self.pill_bg = lift(self.bg_darker, self.pill_bg, self.fg, MIN_PILL_STEP);
        // Hover rows sit on bg; keep the highlight visible.
        if self.hover_bg == self.bg {
            self.hover_bg = self.selection_bg;
        }
    }
}

/// Minimum luma steps (0..=255 scale) between a derived colour and the colour
/// it sits on. Hover < soft selection < cursor selection keeps the three
/// highlight levels readable as different steps.
const MIN_HOVER_STEP: i32 = 14;
const MIN_SOFT_STEP: i32 = 24;
const MIN_SELECTION_STEP: i32 = 34;
const MIN_PILL_STEP: i32 = 22;
const MIN_BORDER_STEP: i32 = 90;

fn luma(c: Color) -> Option<i32> {
    let Color::Rgb(r, g, b) = c else { return None };
    Some((r as i32 * 299 + g as i32 * 587 + b as i32 * 114) / 1000)
}

/// `cur` when it already differs from `base` by `min_step` luma; otherwise the
/// first blend of `base` toward `toward` that does. Non-RGB colours are
/// returned unchanged since their luma is unknown.
fn lift(base: Color, cur: Color, toward: Color, min_step: i32) -> Color {
    let (Some(lb), Some(lc)) = (luma(base), luma(cur)) else { return cur };
    if (lc - lb).abs() >= min_step {
        return cur;
    }
    for pct in (2..=100).step_by(2) {
        if let Some(cand) = blend(cur, toward, pct) {
            if luma(cand).is_some_and(|l| (l - lb).abs() >= min_step) {
                return cand;
            }
        }
    }
    toward
}

/// Linear blend of two RGB colours: `pct` percent of the way from `a` to `b`.
/// None when either is not an RGB colour.
fn blend(a: Color, b: Color, pct: u32) -> Option<Color> {
    let (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) = (a, b) else { return None };
    let mix = |x: u8, y: u8| ((x as u32 * (100 - pct) + y as u32 * pct + 50) / 100) as u8;
    Some(Color::Rgb(mix(ar, br), mix(ag, bg), mix(ab, bb)))
}

pub mod aether;
pub mod fallback;
pub mod pywal;

pub use fallback::fallback_theme;

/// Load a theme according to `[theme] source` from config.toml.
///
/// Auto-detection tries, in order: Omarchy's live theme, pywal's cache (a
/// ricing convention used across Arch Linux generally, not tied to Omarchy
/// or any particular desktop environment), then the static builtin palette.
/// This way a non-Omarchy Arch system still gets a real live-theme
/// integration when one is available, rather than only ever seeing the
/// builtin default.
///
/// This is called both at startup and live (on a manual refresh), so it must
/// never write to stderr: the TUI owns the alternate screen by the time a
/// live reload happens, and an unmanaged stderr write corrupts the display.
pub fn load(source: &ThemeSource) -> Theme {
    match source {
        ThemeSource::Builtin => fallback_theme(),
        ThemeSource::Path(p) => load_path(p).unwrap_or_else(fallback_theme),
        ThemeSource::Auto => {
            for candidate in omarchy_candidates() {
                if let Some(theme) = load_path(&candidate) {
                    return theme;
                }
            }
            if let Some(theme) = load_pywal_path(&pywal_candidate()) {
                return theme;
            }
            fallback_theme()
        }
    }
}

fn load_path(path: &std::path::Path) -> Option<Theme> {
    // Reject symlinks to avoid following attacker-controlled links.
    if !path.is_file() || path.is_symlink() {
        return None;
    }
    aether::load_from_file(path).ok()
}

fn load_pywal_path(path: &std::path::Path) -> Option<Theme> {
    if !path.is_file() || path.is_symlink() {
        return None;
    }
    pywal::load_from_file(path).ok()
}

/// pywal always writes its cache to the same well-known path; no env var
/// overrides this location in pywal itself, so there is nothing to read
/// before it.
fn pywal_candidate() -> PathBuf {
    let cache_dir = dirs::cache_dir().unwrap_or_else(|| {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")).join(".cache")
    });
    cache_dir.join("wal").join("colors.json")
}

/// Candidate live-theme colour files to try, in priority order.
///
/// Omarchy tracks the *currently active* theme's colours at
/// `$XDG_STATE_HOME/omarchy/current/theme/colors.toml` - this is what
/// `omarchy theme set <name>` actually rewrites, so it's the only location
/// that reflects a live theme change. `$XDG_CONFIG_HOME/omarchy/shell.toml`
/// is kept as a secondary candidate for setups/versions that expose colour
/// fields there instead (on this project's own dev machine it only holds
/// font settings, so it never matches, but it costs nothing to try).
fn omarchy_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();

    let state_dir = dirs::state_dir().unwrap_or_else(|| {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/"))
            .join(".local")
            .join("state")
    });
    v.push(
        state_dir
            .join("omarchy")
            .join("current")
            .join("theme")
            .join("colors.toml"),
    );

    if let Some(config_dir) = dirs::config_dir() {
        v.push(config_dir.join("omarchy").join("shell.toml"));
    }

    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_fields_derived_for_fallback() {
        let t = fallback_theme();
        assert_ne!(t.hover_bg, t.bg);
        assert_ne!(t.selection_soft, t.bg);
        assert_ne!(t.border_muted, t.bg);
        assert_ne!(t.pill_bg, t.bg_darker, "pill must differ from the status bar bg");
        assert_ne!(t.pill_bg, Color::Reset);
    }

    fn theme_from(colors: &str) -> Theme {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("colors.toml");
        std::fs::write(&p, colors).unwrap();
        aether::load_from_file(&p).unwrap()
    }

    const DEEP: &str = "background = \"#030318\"\ndark_background = \"#020212\"\ndarker_background = \"#02020c\"\nlighter_background = \"#1c1c2f\"\nselection = \"#1c1c2f\"\nmuted = \"#67686e\"\nforeground = \"#EEDFCA\"\naccent = \"#6b82b8\"\n";

    fn step(a: Color, b: Color) -> i32 {
        (luma(a).unwrap() - luma(b).unwrap()).abs()
    }

    #[test]
    fn near_black_palette_gets_visible_highlight_steps() {
        let t = theme_from(DEEP);
        assert!(step(t.hover_bg, t.bg) >= MIN_HOVER_STEP, "hover");
        assert!(step(t.selection_soft, t.bg) >= MIN_SOFT_STEP, "soft");
        assert!(step(t.selection_bg, t.bg) >= MIN_SELECTION_STEP, "selection");
        assert!(step(t.pill_bg, t.bg_darker) >= MIN_PILL_STEP, "pill");
        assert!(step(t.border_muted, t.bg) >= MIN_BORDER_STEP, "border");
        assert!(step(t.hover_bg, t.bg) < step(t.selection_soft, t.bg), "hover below soft");
        assert!(step(t.selection_soft, t.bg) <= step(t.selection_bg, t.bg), "soft not above cursor");
    }

    #[test]
    fn already_contrasty_colours_are_left_alone() {
        let t = theme_from("background = \"#161a2b\"\ndark_background = \"#121524\"\ndarker_background = \"#0e101c\"\nlighter_background = \"#4a5078\"\nselection = \"#4a5078\"\nmuted = \"#c0c4d8\"\nforeground = \"#EEDFCA\"\naccent = \"#7f9ad6\"\n");
        assert_eq!(t.border_muted, t.muted);
        assert_eq!(t.selection_bg, Color::Rgb(0x4a, 0x50, 0x78));
    }

    #[test]
    fn hover_selection_and_soft_are_pairwise_distinct() {
        let t = fallback_theme();
        assert_ne!(t.hover_bg, t.selection_bg);
        assert_ne!(t.hover_bg, t.selection_soft);
        assert_ne!(t.selection_bg, t.selection_soft);
        assert_ne!(t.hover_bg, t.bg);
        assert_ne!(t.selection_soft, t.bg);
        assert_ne!(t.selection_bg, t.bg);
    }
}
