// sanitize.rs - Keeps untrusted text from reaching the terminal as control
// sequences.
//
// ratatui 0.28 does not filter control characters when it renders a Span, so
// an ESC, OSC or CSI byte in a file name, a preview line or a tool's stderr
// would be written to the terminal verbatim (OSC 52 would write the
// clipboard, OSC 0 would retitle the window). Two layers defend against it:
// every untrusted string is passed through `sanitize_display` where it is
// created, and `sanitize_buffer` scrubs the final frame as a safety net.

use ratatui::buffer::Buffer;

/// Replacement for every character that is dropped from display text.
pub const REPLACEMENT: char = '\u{FFFD}';

/// True for characters that must never reach the terminal: C0, DEL and C1
/// controls, plus the bidirectional override and isolate characters that can
/// reorder a name on screen.
pub fn is_unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// Copy of `s` with every unsafe character replaced by U+FFFD.
pub fn sanitize_display(s: &str) -> String {
    if !s.chars().any(is_unsafe_char) {
        return s.to_owned();
    }
    s.chars().map(|c| if is_unsafe_char(c) { REPLACEMENT } else { c }).collect()
}

/// Like `sanitize_display`, with each tab expanded to four spaces first. For
/// lines of file content.
pub fn sanitize_line(s: &str) -> String {
    if !s.chars().any(|c| is_unsafe_char(c) || c == '\t') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if c == '\t' {
            out.push_str("    ");
        } else if is_unsafe_char(c) {
            out.push(REPLACEMENT);
        } else {
            out.push(c);
        }
    }
    out
}

/// True when `c` ends a CSI sequence. One predicate for every ANSI parser in
/// the program (the colour parser and the line clipper) so they never
/// disagree on where a sequence stops.
pub fn is_csi_final(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '@' || c == '~'
}

/// Final safety net: replace any buffer cell whose symbol holds an unsafe
/// character with U+FFFD. Returns how many cells were changed.
pub fn sanitize_buffer(buf: &mut Buffer) -> usize {
    let mut fixed = 0;
    for cell in buf.content.iter_mut() {
        if cell.symbol().chars().any(is_unsafe_char) {
            cell.set_symbol("\u{FFFD}");
            fixed += 1;
        }
    }
    fixed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_c0_c1_and_del() {
        let s = sanitize_display("a\u{1b}]0;X\u{7}b\u{9b}31m\u{7f}c");
        assert!(!s.chars().any(is_unsafe_char), "{s:?}");
        assert!(s.contains('a') && s.contains('b') && s.contains('c'));
    }

    #[test]
    fn plain_text_is_unchanged() {
        assert_eq!(sanitize_display("caf\u{e9} \u{1f600} ok"), "caf\u{e9} \u{1f600} ok");
    }

    #[test]
    fn line_expands_tabs() {
        assert_eq!(sanitize_line("a\tb"), "a    b");
        assert_eq!(sanitize_line("a\u{1b}b"), "a\u{FFFD}b");
    }

    #[test]
    fn bidi_overrides_are_replaced() {
        assert!(!sanitize_display("a\u{202e}txt.exe").contains('\u{202e}'));
    }

    #[test]
    fn csi_final_predicate() {
        assert!(is_csi_final('m') && is_csi_final('@') && is_csi_final('~'));
        assert!(!is_csi_final('\\') && !is_csi_final('[') && !is_csi_final('1'));
    }

    #[test]
    fn buffer_scrub_replaces_control_cells() {
        let mut buf = Buffer::empty(ratatui::layout::Rect::new(0, 0, 4, 1));
        buf.cell_mut((1, 0)).unwrap().set_symbol("\u{1b}");
        buf.cell_mut((2, 0)).unwrap().set_symbol("x\u{7}");
        assert_eq!(sanitize_buffer(&mut buf), 2);
        assert!(buf.content.iter().all(|c| !c.symbol().chars().any(is_unsafe_char)));
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use crate::app::App;
    use crate::config::Config;
    use crate::preview::PreviewContent;

    const HOSTILE: [&str; 5] = [
        "a\u{1b}]0;PWNED\u{7}.txt",
        "b\u{1b}]52;c;ZXZpbA==\u{1b}\\.js",
        "c\u{1b}[2J\u{1b}[31mred.txt",
        "d\u{9b}2J\u{9d}0;x\u{9c}.map",
        "e\u{1b}Pq#0;2;0;0;0\u{1b}\\f.ts",
    ];

    fn assert_clean(term: &ratatui::Terminal<ratatui::backend::TestBackend>, what: &str) {
        for cell in term.backend().buffer().content.iter() {
            assert!(
                !cell.symbol().chars().any(is_unsafe_char),
                "{what}: control char in cell {:?}",
                cell.symbol()
            );
        }
    }

    #[test]
    fn hostile_names_and_previews_never_reach_the_buffer() {
        let dir = tempfile::tempdir().unwrap();
        for n in HOSTILE {
            std::fs::write(dir.path().join(n), b"x").unwrap();
        }
        let evil = dir.path().join("evil\u{1b}]52;c;AAAA\u{7}");
        std::fs::create_dir(&evil).unwrap();
        let map = dir.path().join("h.js.map");
        std::fs::write(
            &map,
            "{\"version\":3,\"file\":\"o\\u001b]52;c;QQ==\\u0007.js\",\"sources\":[\"s\\u001b]0;T\\u0007.ts\",\"\\u009b2J\"]}",
        )
        .unwrap();
        let bad_map = dir.path().join("bad.map");
        std::fs::write(&bad_map, "not json \u{1b}]52;c;QQ==\u{7} \u{1b}[2J tail").unwrap();
        let text = dir.path().join("t.txt");
        std::fs::write(&text, "line\u{1b}]0;X\u{7}\twith\u{1b}[31m esc\n").unwrap();

        let mut app = App::new(Config::default(), crate::fs::xdg::resolve());
        app.recents = crate::core::recents::Recents::at(5, dir.path().join("state").join("r.json"));
        app.cwd = evil.clone();
        app.reload_listing();
        app.cwd = dir.path().to_path_buf();
        app.reload_listing();
        app.config.ui.layout_mode = crate::config::LayoutMode::default();

        let previews = [
            crate::preview::text::render_sourcemap(&map, 80),
            crate::preview::text::render_sourcemap(&bad_map, 80),
            crate::preview::text::render(&text, 20),
            PreviewContent::Text(vec!["raw\u{1b}]52;c;QQ==\u{7}".to_owned()]),
            PreviewContent::Unavailable("cannot open 'x\u{1b}]0;T\u{7}'".to_owned()),
        ];
        for p in previews {
            app.preview_content = p;
            for i in 0..app.visible_entries().len() {
                app.cursor = i;
                let mut term =
                    ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 40)).unwrap();
                term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
                assert_clean(&term, "entry");
            }
        }
        app.set_status_for_test("ftctl: \u{1b}]52;c;QQ==\u{7} failed", true);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 40)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        assert_clean(&term, "status");
    }

    #[test]
    fn hostile_cwd_in_breadcrumbs_is_clean() {
        let dir = tempfile::tempdir().unwrap();
        let evil = dir.path().join("x\u{1b}]0;T\u{7}y");
        std::fs::create_dir(&evil).unwrap();
        let mut app = App::new(Config::default(), crate::fs::xdg::resolve());
        app.recents = crate::core::recents::Recents::at(5, dir.path().join("state").join("r.json"));
        app.cwd = evil;
        app.reload_listing();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 40)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        assert_clean(&term, "breadcrumbs");
    }
}
