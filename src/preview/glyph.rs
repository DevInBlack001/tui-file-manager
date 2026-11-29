// preview/glyph.rs - Hand-drawn ASCII glyphs for well-known binary container
// formats (disc images, archives, torrents, office documents, executables,
// databases, fonts and more), shown in place of any raw byte preview.
//
// Style matches this machine's Omarchy screensaver branding
// (~/.config/omarchy/branding/screensaver.txt): thin-line block letters
// built from `/ \ _ |`, not solid Unicode block characters. Each glyph mixes
// multiple colour roles across its letters rather than one flat style, so it
// reads as a small picture instead of a monochrome wall of text.
// `ui::preview` resolves `GlyphColor` to the live theme's actual colours at
// render time.

use super::{GlyphColor, GlyphLine};

fn line(segments: &[(&str, GlyphColor)]) -> GlyphLine {
    segments.iter().map(|(s, c)| (s.to_string(), *c)).collect()
}

/// Block-letter "ISO", for disc image files (`.iso`, `.img`, `.bin`, `.nrg`).
pub fn disc() -> Vec<GlyphLine> {
    use GlyphColor::*;
    vec![
        line(&[("_____ ", Cyan), ("____   ", Accent), ("___  ", Yellow)]),
        line(&[("|_ _|", Cyan), ("/ ___| ", Accent), ("/ _ \\ ", Yellow)]),
        line(&[(" | | ", Cyan), ("\\___ \\", Accent), ("| | | |", Yellow)]),
        line(&[(" | |  ", Cyan), ("___) |", Accent), ("| |_| |", Yellow)]),
        line(&[("|___|", Cyan), ("|____/ ", Accent), ("\\___/ ", Yellow)]),
        line(&[("", Fg)]),
        line(&[("        DISC IMAGE", Muted)]),
    ]
}

/// Block-letter "ZIP", for archive files.
pub fn archive() -> Vec<GlyphLine> {
    use GlyphColor::*;
    vec![
        line(&[(" _____ ", Yellow), ("___ ", Accent), ("____  ", Cyan)]),
        line(&[("|__  / ", Yellow), ("|_ _|", Accent), ("|  _ \\ ", Cyan)]),
        line(&[("  / /  ", Yellow), (" | | ", Accent), ("| |_) |", Cyan)]),
        line(&[(" / /_  ", Yellow), (" | | ", Accent), ("|  __/ ", Cyan)]),
        line(&[("/____| ", Yellow), ("|___|", Accent), ("|_|    ", Cyan)]),
        line(&[("", Fg)]),
        line(&[("         ARCHIVE", Muted)]),
    ]
}

/// Block-letter "DOC", for OpenDocument/Microsoft Office document formats
/// (`.ods`/`.odt`/`.odp` and their `.xlsx`/`.docx`/`.pptx` equivalents).
pub fn document() -> Vec<GlyphLine> {
    use GlyphColor::*;
    vec![
        line(&[(" ____   ", Accent), ("___  ", Fg), ("____ ", Cyan)]),
        line(&[("|  _ \\ ", Accent), ("/ _ \\ ", Fg), ("/ ___|", Cyan)]),
        line(&[("| | | |", Accent), ("| | | | ", Fg), ("|    ", Cyan)]),
        line(&[("| |_| | ", Accent), ("|_| | ", Fg), ("|___ ", Cyan)]),
        line(&[("|____/  ", Accent), ("\\___/  ", Fg), ("\\____|", Cyan)]),
        line(&[("", Fg)]),
        line(&[("        DOCUMENT", Muted)]),
    ]
}

/// Block-letter "VPN", for `.ovpn` files. OpenVPN configs commonly embed
/// certificates, private keys, or credentials inline, so their content is
/// never shown in the preview - this glyph replaces it unconditionally.
pub fn vpn() -> Vec<GlyphLine> {
    use GlyphColor::*;
    vec![
        line(&[("__     __ ", Yellow), (" ____  ", Accent), (" _   _ ", Cyan)]),
        line(&[("\\ \\   / / ", Yellow), ("|  _ \\ ", Accent), ("| \\ | |", Cyan)]),
        line(&[(" \\ \\ / /  ", Yellow), ("| |_) |", Accent), ("|  \\| |", Cyan)]),
        line(&[("  \\ V /   ", Yellow), ("|  __/ ", Accent), ("| |\\  |", Cyan)]),
        line(&[("   \\_/    ", Yellow), ("|_|    ", Accent), ("|_| \\_|", Cyan)]),
        line(&[("", Fg)]),
        line(&[("        VPN", Muted)]),
    ]
}

/// Block-letter "KEY", for SSH/TLS private and public key files. A public
/// key's comment field commonly carries a username and hostname, so its
/// content is never shown either, same as a private key.
pub fn ssh_key() -> Vec<GlyphLine> {
    use GlyphColor::*;
    vec![
        line(&[(" _  __ ", Yellow), (" _____ ", Accent), ("__   __", Cyan)]),
        line(&[("| |/ / ", Yellow), ("| ____|", Accent), ("\\ \\ / /", Cyan)]),
        line(&[("| ' /  ", Yellow), ("|  _|  ", Accent), (" \\ V / ", Cyan)]),
        line(&[("| . \\  ", Yellow), ("| |___ ", Accent), ("  | |  ", Cyan)]),
        line(&[("|_|\\_\\ ", Yellow), ("|_____|", Accent), ("  |_|  ", Cyan)]),
        line(&[("", Fg)]),
        line(&[("        SSH KEY", Muted)]),
    ]
}

/// Block-letter "P2P", for `.torrent` files.
pub fn torrent() -> Vec<GlyphLine> {
    use GlyphColor::*;
    vec![
        line(&[(" ____    ", Accent), ("____    ", FgDim), ("____  ", Accent)]),
        line(&[("|  _ \\  ", Accent), ("|___ \\  ", FgDim), ("|  _ \\ ", Accent)]),
        line(&[("| |_) |   ", Accent), ("__) | ", FgDim), ("| |_) |", Accent)]),
        line(&[("|  __/   ", Accent), ("/ __/  ", FgDim), ("|  __/ ", Accent)]),
        line(&[("|_|     ", Accent), ("|_____| ", FgDim), ("|_|    ", Accent)]),
        line(&[("", Fg)]),
        line(&[("        TORRENT", Muted)]),
    ]
}


/// Five-row block letters in the same thin-line style as the hand-drawn
/// glyphs above. Every row of a letter has the same width. Letters that are
/// not in the table are skipped by `word`.
fn letter(c: char) -> Option<[&'static str; 5]> {
    Some(match c.to_ascii_uppercase() {
        'A' => ["    _    ", "   / \\   ", "  / _ \\  ", " / ___ \\ ", "/_/   \\_\\"],
        'B' => [" ____  ", "| __ ) ", "|  _ \\ ", "| |_) |", "|____/ "],
        'C' => ["  ____ ", " / ___|", "| |    ", "| |___ ", " \\____|"],
        'D' => [" ____  ", "|  _ \\ ", "| | | |", "| |_| |", "|____/ "],
        'E' => [" _____ ", "| ____|", "|  _|  ", "| |___ ", "|_____|"],
        'F' => [" _____ ", "|  ___|", "| |_   ", "|  _|  ", "|_|    "],
        'G' => ["  ____  ", " / ___| ", "| |  _  ", "| |_| | ", " \\____| "],
        'I' => [" ___ ", "|_ _|", " | | ", " | | ", "|___|"],
        'L' => [" _     ", "| |    ", "| |    ", "| |___ ", "|_____|"],
        'M' => [" __  __ ", "|  \\/  |", "| |\\/| |", "| |  | |", "|_|  |_|"],
        'N' => [" _   _ ", "| \\ | |", "|  \\| |", "| |\\  |", "|_| \\_|"],
        'O' => ["  ___  ", " / _ \\ ", "| | | |", "| |_| |", " \\___/ "],
        'R' => [" ____  ", "|  _ \\ ", "| |_) |", "|  _ < ", "|_| \\_\\"],
        'S' => [" ____  ", "/ ___| ", "\\___ \\ ", " ___) |", "|____/ "],
        'T' => [" _____ ", "|_   _|", "  | |  ", "  | |  ", "  |_|  "],
        'V' => ["__     __", "\\ \\   / /", " \\ \\ / / ", "  \\ V /  ", "   \\_/   "],
        'W' => [
            "__        __",
            "\\ \\      / /",
            " \\ \\ /\\ / / ",
            "  \\ V  V /  ",
            "   \\_/\\_/   ",
        ],
        'X' => ["__  __", "\\ \\/ /", " \\  / ", " /  \\ ", "/_/\\_\\"],
        _ => return None,
    })
}

/// Parameterized block-letter glyph: `text` drawn in the five-row font with
/// the colour roles cycling per letter, a blank separator, then `caption`.
/// Every file-type glyph below is built from this, so adding a family is one
/// line of data.
pub fn word(text: &str, caption: &str) -> Vec<GlyphLine> {
    use GlyphColor::*;
    const ROLES: [GlyphColor; 3] = [Cyan, Accent, Yellow];
    let letters: Vec<[&str; 5]> = text.chars().filter_map(letter).collect();
    let mut out: Vec<GlyphLine> = (0..5)
        .map(|row| {
            letters
                .iter()
                .enumerate()
                .map(|(i, rows)| (rows[row].to_string(), ROLES[i % ROLES.len()]))
                .collect()
        })
        .collect();
    out.push(line(&[("", Fg)]));
    out.push(line(&[(caption, Muted)]));
    out
}

/// Native executables (`.bin`, `.exe`, `.elf`, `.o`, ...).
pub fn executable() -> Vec<GlyphLine> {
    word("BIN", "BIN")
}

/// Shared and static libraries (`.dll`, `.so`, `.a`, ...).
pub fn dll() -> Vec<GlyphLine> {
    word("DLL", "DLL")
}

/// Bytecode and VM images (`.pyc`, `.class`, `.jar`, `.wasm`, `.beam`);
/// `caption` is the specific type, e.g. "PYC".
pub fn bytecode(caption: &str) -> Vec<GlyphLine> {
    word("VM", caption)
}

/// Adobe Flash movies.
pub fn flash(caption: &str) -> Vec<GlyphLine> {
    word("SWF", caption)
}

/// Binary certificates and key stores. Their content is never shown.
pub fn certificate(caption: &str) -> Vec<GlyphLine> {
    word("CERT", caption)
}

/// Database files.
pub fn database(caption: &str) -> Vec<GlyphLine> {
    word("DB", caption)
}

/// Font files.
pub fn font(caption: &str) -> Vec<GlyphLine> {
    word("FONT", caption)
}

/// Game and application data blobs (`.pak`, `.bnk`, `.dat`, ...).
pub fn game_data(caption: &str) -> Vec<GlyphLine> {
    word("DATA", caption)
}

/// Pictures the image path cannot decode (`.tga`, `.psd`, ...).
pub fn picture(caption: &str) -> Vec<GlyphLine> {
    word("IMG", caption)
}

/// Neutral file icon for an extension with no dedicated glyph. An empty
/// `caption` leaves only the size line under the icon.
pub fn file_icon(caption: &str) -> Vec<GlyphLine> {
    use GlyphColor::*;
    let mut out = vec![
        line(&[(" _______ ", FgDim)]),
        line(&[("|  ", FgDim), ("___", Accent), ("  |", FgDim)]),
        line(&[("| ", FgDim), ("|___|", Cyan), (" |", FgDim)]),
        line(&[("|  ", FgDim), ("___", Accent), ("  |", FgDim)]),
        line(&[("|_______|", FgDim)]),
        line(&[("", Fg)]),
    ];
    if !caption.is_empty() {
        let c: String = caption.chars().take(30).collect();
        out.push(line(&[(&c, Muted)]));
    }
    out
}

/// Append a muted human-readable size line under a glyph's caption.
pub fn with_size(mut glyph: Vec<GlyphLine>, size: u64) -> Vec<GlyphLine> {
    glyph.push(line(&[(&human_size(size), GlyphColor::Muted)]));
    glyph
}

fn human_size(size: u64) -> String {
    const K: f64 = 1024.0;
    let s = size as f64;
    if size < 1024 {
        format!("{size}B")
    } else if s < K * K {
        format!("{:.1}K", s / K)
    } else if s < K * K * K {
        format!("{:.1}M", s / (K * K))
    } else {
        format!("{:.1}G", s / (K * K * K))
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn caption(g: &[GlyphLine]) -> String {
        g.last().unwrap().iter().map(|(s, _)| s.as_str()).collect::<String>().trim().to_owned()
    }

    #[test]
    fn font_letters_have_uniform_rows() {
        for c in "ABCDEFIMNORSTVWXLG".chars() {
            if let Some(rows) = letter(c) {
                let w = rows[0].chars().count();
                assert!(rows.iter().all(|r| r.chars().count() == w), "letter {c}");
            }
        }
        for word_text in ["BIN", "DLL", "VM", "SWF", "CERT", "DB", "FONT", "DATA", "IMG"] {
            assert_eq!(word_text.chars().filter_map(letter).count(), word_text.len(), "{word_text}");
        }
    }

    #[test]
    fn word_builds_five_art_rows_blank_and_caption() {
        let g = word("BIN", "BIN");
        assert_eq!(g.len(), 7);
        assert_eq!(caption(&g), "BIN");
    }

    #[test]
    fn captions_are_passed_through() {
        assert_eq!(caption(&bytecode("PYC")), "PYC");
        assert_eq!(caption(&database("SQLITE")), "SQLITE");
        assert_eq!(caption(&font("TTF")), "TTF");
        assert_eq!(caption(&dll()), "DLL");
        assert_eq!(caption(&executable()), "BIN");
    }

    #[test]
    fn file_icon_caption_is_bounded_and_optional() {
        assert_eq!(caption(&file_icon("NFO")), "NFO");
        assert_eq!(caption(&file_icon(&"x".repeat(100))).chars().count(), 30);
        assert_eq!(file_icon("").len(), 6);
    }

    #[test]
    fn with_size_appends_a_muted_line() {
        let g = with_size(dll(), 2048);
        assert_eq!(caption(&g), "2.0K");
        assert_eq!(g.last().unwrap()[0].1, GlyphColor::Muted);
    }
}
