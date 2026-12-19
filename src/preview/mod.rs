pub mod archive;
pub mod directory;
pub mod glyph;
pub mod image;
pub mod markdown;
pub mod pdf;
pub mod proc;
pub mod text;
pub mod video;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

/// A theme role for a glyph segment. Kept independent of any UI framework
/// type (this module never depends on ratatui) - `ui::preview` maps these to
/// the live `Theme`'s actual colours at render time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlyphColor {
    Fg,
    FgDim,
    Accent,
    Muted,
    Yellow,
    Cyan,
}

/// One line of a hand-drawn ASCII glyph: a sequence of (text, colour role)
/// segments, so a single line can carry multiple colours.
pub type GlyphLine = Vec<(String, GlyphColor)>;

/// The result of a preview render operation, consumed by the UI layer.
#[derive(Debug, Clone)]
pub enum PreviewContent {
    /// Plain UTF-8 text lines (no ANSI escapes).
    Text(Vec<String>),
    /// ANSI-coloured text lines, e.g. from bat(1).
    AnsiText(Vec<String>),
    /// Pre-rendered chafa ANSI lines.
    ChafaLines(Vec<String>),
    /// Raw terminal graphics protocol payload (chafa's `--format kitty` or
    /// `--format sixels` output, optionally wrapped for a multiplexer via
    /// `--passthrough`) for a real raster image, to be written directly to
    /// the terminal, bypassing ratatui's cell buffer entirely. Only
    /// produced when the terminal was detected (see
    /// `image::detect_graphics_format` - env vars or the local `omarchy`
    /// CLI helper, never a live terminal query) to support it.
    RawGraphics(Vec<u8>),
    /// A hand-drawn, theme-coloured ASCII glyph (e.g. disc icon for .iso,
    /// archive icon for .zip) shown for binary files. Raw bytes are never
    /// previewed.
    Glyph(Vec<GlyphLine>),
    /// Directory summary lines.
    DirSummary {
        item_count: usize,
        dirs: usize,
        files: usize,
        symlinks: usize,
        total_size: u64,
        newest_mtime: Option<std::time::SystemTime>,
    },
    /// Preview cannot be generated; the string explains why.
    Unavailable(String),
    /// Preview is currently loading in background.
    Loading,
}

#[derive(Debug, Clone)]
pub struct PreviewRequest {
    pub path: PathBuf,
    pub is_dir: bool,
    pub width: u16,
    pub height: u16,
    pub max_text_lines: usize,
    pub video_thumbs: bool,
}

/// A one-item mailbox where a newer value replaces an unconsumed older one,
/// so the worker always sees the most recent request. The worker sleeps on a
/// condvar (no polling).
pub struct LatestSlot<T> {
    state: Mutex<(Option<T>, bool)>,
    cv: Condvar,
}

impl<T> LatestSlot<T> {
    pub fn new() -> Self {
        Self { state: Mutex::new((None, false)), cv: Condvar::new() }
    }

    /// Store `value`, replacing any request not yet taken.
    pub fn put(&self, value: T) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.0 = Some(value);
        self.cv.notify_one();
    }

    /// Mark the slot closed; a blocked `take` returns None.
    pub fn close(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.1 = true;
        self.cv.notify_all();
    }

    /// Block until a value is available (returns it) or the slot closes.
    pub fn take(&self) -> Option<T> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(v) = s.0.take() {
                return Some(v);
            }
            if s.1 {
                return None;
            }
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl<T> Default for LatestSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// What the worker sends back: the path it rendered, the content, and the
/// MIME type it detected (None for directories). MIME detection can run the
/// `file` subprocess, so it happens here and never on the UI thread.
pub type PreviewResult = (PathBuf, PreviewContent, Option<String>);

pub struct Previewer {
    slot: Arc<LatestSlot<PreviewRequest>>,
    pub receiver: Receiver<PreviewResult>,
}

impl Drop for Previewer {
    fn drop(&mut self) {
        self.slot.close();
    }
}

impl Default for Previewer {
    fn default() -> Self {
        Self::new()
    }
}

impl Previewer {
    pub fn new() -> Self {
        let slot = Arc::new(LatestSlot::<PreviewRequest>::new());
        let worker_slot = Arc::clone(&slot);
        let (res_tx, res_rx) = mpsc::channel::<PreviewResult>();

        thread::spawn(move || {
            let truecolor = image::detect_truecolor();
            let graphics = image::detect_graphics_format();
            let passthrough = image::detect_passthrough();
            while let Some(req) = worker_slot.take() {
                let mime = (!req.is_dir).then(|| crate::fs::mime::detect(&req.path));
                let content = render_with_mime(&req, mime.as_deref(), truecolor, graphics, passthrough);
                let _ = res_tx.send((req.path, content, mime));
            }
        });

        Self {
            slot,
            receiver: res_rx,
        }
    }

    pub fn request(
        &self,
        path: PathBuf,
        is_dir: bool,
        width: u16,
        height: u16,
        max_text_lines: usize,
        video_thumbs: bool,
    ) {
        let req = PreviewRequest {
            path,
            is_dir,
            width,
            height,
            max_text_lines,
            video_thumbs,
        };
        // Latest wins: a request the worker has not started yet is replaced.
        self.slot.put(req);
    }
}

/// Which glyph an extension gets. Adding support for a new extension is one
/// entry in `EXTENSION_GLYPHS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bin,
    Dll,
    Bytecode,
    Flash,
    Certificate,
    Database,
    Font,
    GameData,
    Document,
    Disc,
    Archive,
    Torrent,
    Vpn,
}

/// The one extension to glyph table. Each row is a glyph kind and the
/// lowercase extensions that use it. To support a new extension, add it to
/// the matching row (or add a row for a new kind and a builder in
/// `glyph.rs`). Extensions not listed here get the neutral file glyph
/// captioned with the extension itself.
const EXTENSION_GLYPHS: &[(Kind, &[&str])] = &[
    (Kind::Bin, &["bin", "exe", "elf", "out", "o", "run", "appimage", "msi", "com"]),
    (Kind::Dll, &["dll", "so", "dylib", "lib", "a", "ocx", "sys", "drv"]),
    (Kind::Bytecode, &["pyc", "pyo", "class", "jar", "war", "wasm", "beam"]),
    (Kind::Flash, &["swf"]),
    // Binary certificates and key stores. Content is never shown.
    (Kind::Certificate, &["crt", "cer", "der", "p12", "pfx", "gpg", "kbx"]),
    (Kind::Database, &["db", "sqlite", "sqlite3", "ldb", "mdb", "kdbx"]),
    (Kind::Font, &["ttf", "otf", "woff", "woff2"]),
    (
        Kind::GameData,
        &[
            "bnk", "pak", "dat", "res", "ress", "assets", "resource", "tablet", "symbols",
            "flat", "nls", "pkg",
        ],
    ),
    // OpenDocument and Microsoft Office formats: zip containers, but
    // documents to the user.
    (
        Kind::Document,
        &[
            "ods", "ots", "odt", "ott", "odp", "otp", "odg", "otg", "odf", "odc", "xlsx",
            "xlsm", "xls", "docx", "docm", "doc", "pptx", "pptm", "ppt",
        ],
    ),
    (Kind::Disc, &["iso", "img", "nrg", "mdf", "toast", "dmg"]),
    (
        Kind::Archive,
        &[
            "zip", "7z", "rar", "cab", "ar", "cpio", "arj", "lha", "lzh", "tar", "tgz", "tbz",
            "tbz2", "txz", "tzst", "taz", "tlz", "gz", "bz2", "xz", "zst", "lz", "lz4", "lzma",
            "lzo", "z", "ear", "apk", "xpi", "whl", "deb", "rpm", "crx",
        ],
    ),
    (Kind::Torrent, &["torrent"]),
    // OpenVPN configs are plain text but commonly embed certificates, keys or
    // credentials inline, so a glyph replaces their content unconditionally.
    (Kind::Vpn, &["ovpn"]),
];

/// Detects an SSH/TLS key file by content rather than extension or filename,
/// since SSH keys conventionally have no extension at all (`id_rsa`,
/// `id_ed25519`). Covers both private keys (PEM `-----BEGIN ... PRIVATE
/// KEY-----`) and public keys (`ssh-ed25519 AAAA...`, `ecdsa-sha2-...`): a
/// public key's comment field commonly carries a username and hostname, so
/// its content is treated the same way. A bounded read of the first line
/// only.
fn is_ssh_key_file(path: &std::path::Path) -> bool {
    let Some(buf) = crate::fs::safe::read_head(path, 64) else { return false };
    let head = String::from_utf8_lossy(&buf);
    (head.starts_with("-----BEGIN ") && head.contains("PRIVATE KEY"))
        || head.starts_with("ssh-")
        || head.starts_with("ecdsa-sha2-")
}

/// True when the first four bytes are the ELF magic.
fn is_elf_file(path: &std::path::Path) -> bool {
    crate::fs::safe::read_head(path, 4).is_some_and(|b| b == *b"\x7fELF")
}

/// True for numbered shared library names such as `libfoo.so.1.2.3`: what
/// follows `.so.` must be dot-separated digits only.
fn is_versioned_shared_lib(name: &str) -> bool {
    let lower = name.to_lowercase();
    let Some(at) = lower.find(".so.") else { return false };
    let version = &lower[at + 4..];
    !version.is_empty()
        && version.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Extensions in the glyph table that are commonly plain text as well
/// (`nohup.out`, CSV saved as `.dat`). The first 4 KiB decide: text when
/// they hold no NUL byte and look like UTF-8, the glyph otherwise.
const AMBIGUOUS_EXTENSIONS: &[&str] =
    &["out", "dat", "run", "res", "lib", "sys", "pkg", "symbols", "flat", "nls"];

/// Extensions chafa commonly cannot decode; a decoder failure on one of
/// them shows the picture glyph instead of an error.
const UNDECODABLE_IMAGE_EXTENSIONS: &[&str] = &["tga", "bmp", "ico", "psd", "dds", "exr"];

/// Glyph for a lowercase extension from `EXTENSION_GLYPHS`, or `None` when
/// the table does not list it.
fn extension_glyph(ext: &str) -> Option<Vec<GlyphLine>> {
    let kind = EXTENSION_GLYPHS
        .iter()
        .find(|(_, exts)| exts.contains(&ext))
        .map(|(k, _)| *k)?;
    let cap = ext.to_uppercase();
    Some(match kind {
        Kind::Bin => glyph::executable(),
        Kind::Dll => glyph::dll(),
        Kind::Bytecode => glyph::bytecode(&cap),
        Kind::Flash => glyph::flash(&cap),
        Kind::Certificate => glyph::certificate(&cap),
        Kind::Database => glyph::database(&cap),
        Kind::Font => glyph::font(&cap),
        Kind::GameData => glyph::game_data(&cap),
        Kind::Document => glyph::document(),
        Kind::Disc => glyph::disc(),
        Kind::Archive => glyph::archive(),
        Kind::Torrent => glyph::torrent(),
        Kind::Vpn => glyph::vpn(),
    })
}

fn with_size(g: Vec<GlyphLine>, path: &std::path::Path) -> PreviewContent {
    let size = std::fs::symlink_metadata(path).map(|m| m.len()).unwrap_or(0);
    PreviewContent::Glyph(glyph::with_size(g, size))
}

/// Neutral file glyph for an extension with no dedicated glyph: captioned
/// with the upper-cased extension, or (no extension) a short `file --brief`
/// description, or nothing but the size.
fn unknown_glyph(path: &std::path::Path, ext: &str) -> PreviewContent {
    let caption = if !ext.is_empty() {
        ext.to_uppercase()
    } else {
        crate::fs::mime::brief_description(path).unwrap_or_default()
    };
    // The caption comes from a file name or from `file` output: both are
    // untrusted, so control characters never reach the glyph.
    with_size(glyph::file_icon(&crate::sanitize::sanitize_display(&caption)), path)
}

/// Render a preview, detecting the MIME type itself.
#[cfg(test)]
fn render_preview(
    req: &PreviewRequest,
    truecolor: bool,
    graphics: Option<&str>,
    passthrough: Option<&str>,
) -> PreviewContent {
    let mime = (!req.is_dir).then(|| crate::fs::mime::detect(&req.path));
    render_with_mime(req, mime.as_deref(), truecolor, graphics, passthrough)
}

fn render_with_mime(
    req: &PreviewRequest,
    mime: Option<&str>,
    truecolor: bool,
    graphics: Option<&str>,
    passthrough: Option<&str>,
) -> PreviewContent {
    let path = &req.path;
    if req.is_dir {
        return directory::render(path);
    }
    // FIFOs, sockets and devices are never opened: a probe could block or
    // read live input. Symlinks are allowed through to the name-based
    // checks; every opener refuses to follow them.
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() || m.file_type().is_symlink() => {}
        Ok(m) => {
            return PreviewContent::Unavailable(format!(
                "not a regular file ({})",
                crate::fs::safe::kind_name(m.file_type())
            ));
        }
        Err(e) => return PreviewContent::Unavailable(format!("cannot stat file: {e}")),
    }
    let mime = mime.unwrap_or("application/octet-stream");

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();
    // Ambiguous extensions are decided by content, not by name.
    let ambiguous_text = AMBIGUOUS_EXTENSIONS.contains(&ext.as_str()) && text::sniff_is_text(path);
    if archive::is_listable_ext(&ext) {
        if let Some(listing) = archive::render(path) {
            return listing;
        }
    }
    if markdown::is_markdown_ext(&ext) && !text::looks_binary(path) {
        return markdown::render(path, req.max_text_lines);
    }
    if !ambiguous_text {
        if let Some(g) = extension_glyph(&ext) {
            return with_size(g, path);
        }
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if is_versioned_shared_lib(name) {
        return with_size(glyph::dll(), path);
    }
    if is_ssh_key_file(path) {
        return with_size(glyph::ssh_key(), path);
    }
    if ext == "map" {
        // A map with NUL bytes is not JSON text.
        if text::looks_binary(path) {
            return unknown_glyph(path, &ext);
        }
        return text::render_sourcemap(path, req.width);
    }
    if ambiguous_text {
        return text::render(path, req.max_text_lines);
    }

    if crate::fs::mime::is_text(mime) {
        if text::looks_binary(path) {
            return unknown_glyph(path, &ext);
        }
        text::render(path, req.max_text_lines)
    } else if crate::fs::mime::is_image(mime) {
        match image::render(path, req.width, req.height, truecolor, graphics, passthrough) {
            // chafa could not decode a format it is known to struggle with
            // (tga, bmp, psd, ...): show a picture glyph. Timeouts, read
            // errors and permission failures keep their own message.
            PreviewContent::Unavailable(_)
                if UNDECODABLE_IMAGE_EXTENSIONS.contains(&ext.as_str())
                    && !path.is_symlink()
                    && std::path::Path::new(image::CHAFA_PATH).exists() =>
            {
                with_size(glyph::picture(&crate::sanitize::sanitize_display(&ext.to_uppercase())), path)
            }
            other => other,
        }
    } else if crate::fs::mime::is_video(mime) && req.video_thumbs {
        video::render(path, req.width, req.height, truecolor, graphics, passthrough)
    } else if crate::fs::mime::is_pdf(mime) {
        pdf::render_page(path, req.width, req.height, truecolor, graphics, passthrough)
            .unwrap_or_else(|| pdf::render(path, req.max_text_lines))
    } else if ext.is_empty() && is_elf_file(path) {
        with_size(glyph::executable(), path)
    } else {
        unknown_glyph(path, &ext)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_slot_keeps_only_the_newest_request() {
        let slot = LatestSlot::new();
        slot.put(1);
        slot.put(2);
        slot.put(3);
        assert_eq!(slot.take(), Some(3));
        slot.put(4);
        assert_eq!(slot.take(), Some(4));
        slot.close();
        assert_eq!(slot.take(), None);
    }

    #[test]
    fn latest_slot_wakes_blocked_taker_and_close_releases_it() {
        let slot = Arc::new(LatestSlot::new());
        let s2 = Arc::clone(&slot);
        let h = thread::spawn(move || (s2.take(), s2.take()));
        slot.put("a");
        // The worker may take "a" before or after a second put; either way
        // the final close ends it and the newest value is never lost.
        std::thread::sleep(std::time::Duration::from_millis(50));
        slot.close();
        let (first, second) = h.join().unwrap();
        assert_eq!(first, Some("a"));
        assert_eq!(second, None);
    }

    fn caption(g: &[GlyphLine]) -> String {
        g.iter()
            .map(|l| l.iter().map(|(s, _)| s.as_str()).collect::<String>().trim().to_owned())
            .rfind(|s| !s.is_empty())
            .unwrap_or_default()
    }

    fn kind(ext: &str) -> String {
        caption(&extension_glyph(ext).unwrap_or_else(|| panic!("no glyph for {ext}")))
    }

    #[test]
    fn bin_and_dll_families() {
        for e in ["bin", "exe", "elf", "out", "o", "run", "appimage", "msi", "com"] {
            assert_eq!(kind(e), "BIN", "{e}");
        }
        for e in ["dll", "so", "dylib", "lib", "a", "ocx", "sys", "drv"] {
            assert_eq!(kind(e), "DLL", "{e}");
        }
        assert!(is_versioned_shared_lib("libfoo.so.1.2"));
        assert!(!is_versioned_shared_lib("notes.txt"));
    }

    #[test]
    fn specific_captions_per_extension() {
        for e in ["pyc", "pyo", "class", "jar", "war", "wasm", "beam", "swf", "crt", "cer",
            "der", "p12", "pfx", "gpg", "kbx", "db", "sqlite", "sqlite3", "ldb", "mdb",
            "kdbx", "ttf", "otf", "woff", "woff2", "bnk", "pak", "dat", "res", "ress",
            "assets", "resource", "tablet", "symbols", "flat", "nls", "pkg"]
        {
            assert_eq!(kind(e), e.to_uppercase(), "{e}");
        }
    }

    #[test]
    fn existing_families_unchanged() {
        assert_eq!(kind("iso"), "DISC IMAGE");
        assert_eq!(kind("zip"), "ARCHIVE");
        assert_eq!(kind("docx"), "DOCUMENT");
        assert_eq!(kind("torrent"), "TORRENT");
        assert_eq!(kind("ovpn"), "VPN");
    }

    #[test]
    fn no_generic_binary_caption_anywhere() {
        for (_, exts) in EXTENSION_GLYPHS {
            for e in *exts {
                let c = kind(e);
                assert!(!c.to_lowercase().contains("binary"), "{e}: {c}");
            }
        }
    }

    #[test]
    fn extension_table_has_no_duplicates() {
        let mut all: Vec<&str> = EXTENSION_GLYPHS.iter().flat_map(|(_, e)| e.iter().copied()).collect();
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
    }

    #[test]
    fn unknown_extension_has_no_table_entry() {
        assert!(extension_glyph("zzzz").is_none());
    }

    fn req(path: &std::path::Path) -> PreviewRequest {
        PreviewRequest {
            path: path.to_path_buf(),
            is_dir: false,
            width: 80,
            height: 24,
            max_text_lines: 50,
            video_thumbs: true,
        }
    }

    /// A temp dir removed on drop, even when the test panics.
    fn scratch(_tag: &str) -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn glyph_of(p: &std::path::Path) -> Vec<GlyphLine> {
        match render_preview(&req(p), false, None, None) {
            PreviewContent::Glyph(g) => g,
            other => panic!("expected glyph, got {other:?}"),
        }
    }

    fn lines_text(g: &[GlyphLine]) -> Vec<String> {
        g.iter().map(|l| l.iter().map(|(s, _)| s.as_str()).collect::<String>().trim().to_owned()).collect()
    }

    #[test]
    fn unknown_extension_gets_neutral_glyph_captioned_with_extension() {
        let d = scratch("unk");
        let p = d.path().join("blob.nfo");
        std::fs::write(&p, [0u8, 1, 2, 3, 0xff, 0xfe, 0, 0, 9, 9]).unwrap();
        let t = lines_text(&glyph_of(&p));
        assert!(t.contains(&"NFO".to_owned()), "{t:?}");
        assert_eq!(t.last().unwrap(), "10B");
        assert!(!t.iter().any(|l| l.to_lowercase().contains("binary")));
    }

    #[test]
    fn extensionless_unknown_file_has_size_and_no_binary_caption() {
        let d = scratch("noext");
        let p = d.path().join("mystery");
        std::fs::write(&p, [0u8, 1, 2, 3, 0x80, 0x81, 0, 0, 7, 7, 0xfe, 0xfd]).unwrap();
        let t = lines_text(&glyph_of(&p));
        assert!(t.last().unwrap().ends_with('B'));
        assert!(!t.iter().any(|l| l.to_lowercase().contains("binary")));
    }

    #[test]
    fn extensionless_elf_is_bin() {
        let d = scratch("elf");
        let p = d.path().join("prog");
        let mut data = b"\x7fELF".to_vec();
        data.extend_from_slice(&[2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 62, 0]);
        std::fs::write(&p, data).unwrap();
        let t = lines_text(&glyph_of(&p));
        assert!(t.contains(&"BIN".to_owned()), "{t:?}");
    }

    #[test]
    fn versioned_shared_lib_is_dll() {
        let d = scratch("so");
        let p = d.path().join("libfoo.so.1");
        std::fs::write(&p, b"\x7fELF").unwrap();
        assert!(lines_text(&glyph_of(&p)).contains(&"DLL".to_owned()));
    }

    #[test]
    fn versioned_shared_lib_needs_numeric_suffix() {
        assert!(is_versioned_shared_lib("libfoo.so.1.2.3"));
        assert!(is_versioned_shared_lib("libfoo.so.6"));
        assert!(!is_versioned_shared_lib("why.so.serious.txt"));
        assert!(!is_versioned_shared_lib("libfoo.so."));
        assert!(!is_versioned_shared_lib("libfoo.so.1..2"));
        assert!(!is_versioned_shared_lib("libfoo.so"));
        let d = scratch("so2");
        let p = d.path().join("why.so.serious.txt");
        std::fs::write(&p, "just words\n").unwrap();
        assert!(!matches!(render_preview(&req(&p), false, None, None), PreviewContent::Glyph(_)));
    }

    #[test]
    fn typescript_file_is_text_not_video() {
        let d = scratch("ts");
        let p = d.path().join("app.ts");
        std::fs::write(&p, "export const x: number = 1;\n").unwrap();
        assert!(matches!(
            render_preview(&req(&p), false, None, None),
            PreviewContent::Text(_) | PreviewContent::AnsiText(_)
        ));
    }

    #[test]
    fn text_in_ambiguous_extensions_is_shown_as_text() {
        let d = scratch("amb");
        for name in ["nohup.out", "data.dat", "x.run", "a.res", "b.lib", "c.sys", "d.pkg", "e.symbols", "f.flat", "g.nls"] {
            let p = d.path().join(name);
            std::fs::write(&p, "a,b,c\n1,2,3\n").unwrap();
            assert!(
                matches!(render_preview(&req(&p), false, None, None), PreviewContent::Text(_) | PreviewContent::AnsiText(_)),
                "{name}"
            );
        }
    }

    #[test]
    fn binary_in_ambiguous_extensions_keeps_its_glyph() {
        let d = scratch("ambbin");
        let p = d.path().join("nohup.out");
        std::fs::write(&p, [0u8, 1, 2, 0, 0xff, 0xfe]).unwrap();
        assert!(lines_text(&glyph_of(&p)).contains(&"BIN".to_owned()));
        let q = d.path().join("blob.dat");
        std::fs::write(&q, [b'a', 0, b'b']).unwrap();
        assert!(lines_text(&glyph_of(&q)).contains(&"DAT".to_owned()));
        let e = d.path().join("empty.dat");
        std::fs::write(&e, b"").unwrap();
        assert!(lines_text(&glyph_of(&e)).contains(&"DAT".to_owned()));
    }

    #[test]
    fn fifo_previews_do_not_hang() {
        use crate::fs::safe::tests::{mkfifo, within_timeout};
        let d = scratch("fifo");
        for name in ["aaa.txt", "zzz.ts", "x.map", "k", "p.pdf", "i.png", "v.mp4", "n.dat"] {
            let p = d.path().join(name);
            mkfifo(&p);
            let r = within_timeout(5, move || render_preview(&req(&p), false, None, None));
            match r {
                PreviewContent::Unavailable(m) => assert!(m.contains("not a regular file"), "{name}: {m}"),
                other => panic!("{name}: {other:?}"),
            }
        }
    }

    #[test]
    fn hostile_extension_caption_is_sanitized() {
        let d = scratch("cap");
        let p = d.path().join("f.a\u{1b}]0;x\u{7}b");
        std::fs::write(&p, [0u8, 1, 2]).unwrap();
        let g = glyph_of(&p);
        let all: String = g.iter().flat_map(|l| l.iter().map(|(s, _)| s.as_str())).collect();
        assert!(!all.chars().any(crate::sanitize::is_unsafe_char), "{all:?}");
    }

    #[test]
    fn binary_map_gets_a_glyph() {
        let d = scratch("mapbin");
        let p = d.path().join("x.map");
        std::fs::write(&p, [b'{', 0, 0, 1, 2]).unwrap();
        assert!(lines_text(&glyph_of(&p)).contains(&"MAP".to_owned()));
    }

    #[test]
    fn large_map_gets_a_partial_summary() {
        let d = scratch("mapbig");
        let p = d.path().join("big.js.map");
        let mut body = String::from(r#"{"version":3,"sources":["a.ts","b.ts","c.ts"],"sourcesContent":[""#);
        body.push_str(&"q".repeat(400_000));
        body.push_str("\"]}");
        std::fs::write(&p, body).unwrap();
        match render_preview(&req(&p), false, None, None) {
            PreviewContent::Text(l) => {
                assert!(l[0].starts_with("Source map"), "{l:?}");
                assert!(l.iter().any(|s| s.contains("version: 3")));
                assert!(l.iter().any(|s| s.contains("sources: 3")));
                assert!(l.iter().any(|s| s.contains("a.ts")));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn pdf_without_pdftotext_is_message_not_hex() {
        assert!(pdf::missing_tool_message().contains("pdftotext"));
    }

    #[test]
    fn sourcemap_file_gets_summary_text() {
        let d = scratch("map");
        let p = d.path().join("app.js.map");
        std::fs::write(&p, r#"{"version":3,"sources":["a.ts","b.ts"],"mappings":"AAAA"}"#).unwrap();
        match render_preview(&req(&p), false, None, None) {
            PreviewContent::Text(l) => assert_eq!(l[0], "Source map"),
            other => panic!("{other:?}"),
        }
    }
}
