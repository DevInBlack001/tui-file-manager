use std::path::Path;
use std::process::Command;

/// Extensions that are always source or config text. Consulted before
/// `mime_guess` and `file`, so common files never need a subprocess and
/// extensions mime_guess maps to something odd (`.m` to objc, `.ml`) stay text.
const TEXT_EXTENSIONS: &[&str] = &[
    "vue", "cjs", "cts", "tsx", "jsx", "mjs", "mts", "ts", "jsonl", "pyi", "java", "kt", "kts",
    "dart", "scm", "properties", "lock", "pom", "desktop", "ini", "cfg", "conf", "env",
    "gradle", "sql", "graphql", "gql", "proto", "svelte", "astro", "tf", "nix", "zig", "ex",
    "exs", "erl", "hs", "ml", "mli", "clj", "cljs", "r", "jl", "swift", "m", "mm", "cmake",
    "mk", "toml", "yaml", "yml", "lua", "sh", "bash", "zsh", "fish", "rs", "go", "py", "rb",
    "php", "pl", "c", "h", "cpp", "hpp", "cc", "cs", "scala", "sass", "scss", "less",
];

/// File names (lowercase) that are text regardless of extension.
const TEXT_NAMES: &[&str] = &[
    "makefile", "gnumakefile", "dockerfile", "containerfile", "cmakelists.txt", "license",
    "licence", "readme", "copying", "authors", "changelog", "notice", "justfile", "rakefile",
    "gemfile", "procfile", ".gitignore", ".gitattributes", ".gitmodules", ".bashrc",
    ".zshrc", ".profile", ".editorconfig", ".env", ".dockerignore",
];

/// Extensions that mime_guess reports as MPEG transport stream video but are
/// overwhelmingly TypeScript source.
const TS_EXTENSIONS: &[&str] = &["ts", "mts", "cts", "tsx"];

/// True when `path` is a known source or config text file by extension or
/// well-known file name.
pub fn is_text_name(path: &Path) -> bool {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if TEXT_NAMES.contains(&name.to_lowercase().as_str()) {
            return true;
        }
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| TEXT_EXTENSIONS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// Cheap MPEG transport stream check on a head sample: 0x47 at every 188 byte
/// boundary, with at least three boundaries inside the sample.
pub fn looks_like_mpegts(head: &[u8]) -> bool {
    if head.len() < 188 * 2 + 1 {
        return false;
    }
    head.iter().step_by(188).all(|&b| b == 0x47)
}

fn head_looks_like_mpegts(path: &Path) -> bool {
    crate::fs::safe::read_head(path, 1024).is_some_and(|buf| looks_like_mpegts(&buf))
}

/// MIME guess from names alone: no file is opened and no process runs, so
/// it is safe on the UI thread. TypeScript names are assumed to be text.
pub fn detect_cheap(path: &Path) -> String {
    if is_text_name(path) {
        return "text/plain".to_owned();
    }
    mime_guess::from_path(path).first_or_octet_stream().to_string()
}

/// Detect the MIME type of `path`.
///
/// Stage 0: built-in text tables and the TypeScript versus MPEG-TS check.
/// Stage 1 (fast): extension lookup via `mime_guess`.
/// Stage 2 (slow, only if stage 1 yields `application/octet-stream`):
///   invoke `/usr/bin/file` or `/bin/file` directly (no shell).
pub fn detect(path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();
    if TS_EXTENSIONS.contains(&ext.as_str()) {
        return if head_looks_like_mpegts(path) {
            "video/mp2t".to_owned()
        } else {
            "text/plain".to_owned()
        };
    }
    if is_text_name(path) {
        return "text/plain".to_owned();
    }

    let fast = mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string();

    if fast != "application/octet-stream" {
        return fast;
    }

    // Stage 2: try the system `file` binary, only on a regular file (it
    // would open a FIFO or device).
    if !crate::fs::safe::is_regular(path) {
        return fast;
    }
    let file_bin = if Path::new("/usr/bin/file").exists() {
        "/usr/bin/file"
    } else if Path::new("/bin/file").exists() {
        "/bin/file"
    } else {
        return fast; // binary not available, keep octet-stream
    };

    // Obtain a lossless string representation of the path for argv.
    // We use the raw OsStr to avoid invalid-UTF-8 truncation.
    let output = Command::new(file_bin)
        .args(["--mime-type", "--brief", "--"])
        .arg(path) // Path implements AsRef<OsStr>; no shell expansion
        // Never let a subprocess inherit our real controlling terminal on
        // stdin (see preview/image.rs's chafa --probe fix for why).
        .stdin(std::process::Stdio::null())
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let mime = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if mime.is_empty() { fast } else { mime }
        }
        _ => fast,
    }
}

/// Short `file --brief` description of `path` (first line, at most 30
/// characters), or `None` when `file` is missing or prints nothing.
pub fn brief_description(path: &Path) -> Option<String> {
    if !crate::fs::safe::is_regular(path) {
        return None;
    }
    let file_bin = ["/usr/bin/file", "/bin/file"].into_iter().find(|p| Path::new(p).exists())?;
    let out = Command::new(file_bin)
        .args(["--brief", "--"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?.trim();
    if first.is_empty() {
        return None;
    }
    Some(first.chars().take(30).collect())
}

/// Returns true for text/* types and well-known plain-text subtypes.
pub fn is_text(mime: &str) -> bool {
    mime.starts_with("text/")
        || mime == "application/json"
        || mime == "application/xml"
        || mime == "application/javascript"
        || mime == "application/x-sh"
        || mime == "application/x-shellscript"
        || mime == "application/toml"
        || mime == "application/x-yaml"
        || mime == "application/yaml"
        || mime == "application/vnd.dart"
        || mime == "application/x-typescript"
        || mime == "application/sql"
        || mime == "application/graphql"
        || mime == "application/x-httpd-php"
        || mime == "application/x-perl"
        || mime == "application/x-ruby"
        || mime == "application/x-python"
        || mime == "inode/x-empty"
        || (mime.starts_with("application/") && (mime.ends_with("+json") || mime.ends_with("+xml")))
}

/// Returns true for image/* MIME types.
pub fn is_image(mime: &str) -> bool {
    mime.starts_with("image/")
}

/// Returns true for video/* MIME types.
pub fn is_video(mime: &str) -> bool {
    mime.starts_with("video/")
}

/// Returns true for application/pdf.
pub fn is_pdf(mime: &str) -> bool {
    mime == "application/pdf"
}

/// Returns true for MIME types that are not text, image, video, or PDF.
pub fn is_binary(mime: &str) -> bool {
    !is_text(mime) && !is_image(mime) && !is_video(mime) && !is_pdf(mime)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::safe::tests::{mkfifo, within_timeout};

    #[test]
    fn fifo_named_ts_does_not_hang_detect() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("zzz.ts");
        mkfifo(&p);
        let m = within_timeout(3, move || detect(&p));
        assert_eq!(m, "text/plain");
    }

    #[test]
    fn fifo_with_unknown_extension_skips_file_subprocess() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("weird.zzqq");
        mkfifo(&p);
        let p2 = p.clone();
        let m = within_timeout(3, move || detect(&p2));
        assert_eq!(m, "application/octet-stream");
        assert!(within_timeout(3, move || brief_description(&p)).is_none());
    }

    fn mpegts_sample() -> Vec<u8> {
        let mut v = vec![0u8; 188 * 6];
        for i in 0..6 {
            v[i * 188] = 0x47;
        }
        v
    }

    #[test]
    fn mpegts_sync_pattern_detected() {
        assert!(looks_like_mpegts(&mpegts_sample()));
    }

    #[test]
    fn typescript_source_is_not_mpegts() {
        assert!(!looks_like_mpegts(b"import { x } from './x';\nexport const y: number = 1;\n"));
        // Starts with 'G' (0x47) but has no repeating sync byte.
        assert!(!looks_like_mpegts(b"Greeting is a class\n".repeat(40).as_slice()));
    }

    #[test]
    fn short_buffers_are_not_mpegts() {
        assert!(!looks_like_mpegts(&[0x47]));
        assert!(!looks_like_mpegts(&[]));
    }

    #[test]
    fn ts_file_with_source_is_text() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        for name in ["a.ts", "b.mts", "c.cts", "d.tsx"] {
            let p = dir.join(name);
            std::fs::write(&p, "export const x: number = 1;\n").unwrap();
            assert!(is_text(&detect(&p)), "{name} should be text");
        }
        let video = dir.join("clip.ts");
        std::fs::write(&video, mpegts_sample()).unwrap();
        assert!(is_video(&detect(&video)));
    }

    #[test]
    fn text_table_covers_common_sources() {
        for name in [
            "a.vue", "a.cjs", "a.mjs", "a.jsx", "a.jsonl", "a.pyi", "A.java", "a.kt", "a.kts",
            "a.dart", "a.scm", "a.properties", "Cargo.lock", "a.pom", "a.desktop", "a.ini",
            "a.cfg", "a.conf", "a.env", "a.gradle", "a.sql", "a.graphql", "a.proto",
            "a.svelte", "a.astro", "a.tf", "a.nix", "a.zig", "a.ex", "a.exs", "a.erl",
            "a.hs", "a.ml", "a.clj", "a.cljs", "a.R", "a.jl", "a.swift", "a.m", "a.mm",
            "a.cmake", "a.mk", "Makefile", "Dockerfile", "CMakeLists.txt", "LICENSE",
            "README", "makefile",
        ] {
            assert!(is_text_name(Path::new(name)), "{name}");
            assert!(is_text(&detect(Path::new(name))), "{name} detect");
        }
        assert!(!is_text_name(Path::new("a.exe")));
        assert!(!is_text_name(Path::new("photo.png")));
    }

    #[test]
    fn dart_mime_is_text() {
        assert!(is_text("application/vnd.dart"));
        assert!(is_text("application/x-typescript"));
        assert!(is_text("application/ld+json"));
    }
}
