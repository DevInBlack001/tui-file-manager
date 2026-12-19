// preview/markdown.rs - Markdown rendered with terminal attributes only
// (bold, italic, underline, dim), so the live theme supplies every colour.
// Output is `AnsiText`; each source line is sanitized before any escape of
// ours is added, so file content can never inject a sequence.

use crate::preview::text::{clip_line, MAX_LINE_CHARS};
use crate::preview::PreviewContent;
use crate::sanitize::sanitize_line;

/// Bytes read from the head of a document.
const MAX_BYTES: u64 = 512 * 1024;

const BOLD: &str = "\x1b[1m";
const ITALIC: &str = "\x1b[3m";
const UNDER: &str = "\x1b[4m";
const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";

pub fn is_markdown_ext(ext: &str) -> bool {
    matches!(ext, "md" | "markdown" | "mdown" | "mkd")
}

pub fn render(path: &std::path::Path, max_lines: usize) -> PreviewContent {
    if path.is_symlink() {
        return PreviewContent::Unavailable("preview not available for symbolic links".to_owned());
    }
    let Some(bytes) = crate::fs::safe::read_head(path, MAX_BYTES) else {
        return PreviewContent::Unavailable("cannot read this file".to_owned());
    };
    PreviewContent::AnsiText(render_str(&String::from_utf8_lossy(&bytes), max_lines))
}

pub fn render_str(src: &str, max_lines: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_code = false;
    for raw in src.lines() {
        if out.len() >= max_lines {
            break;
        }
        let line = sanitize_line(&clip_line(raw.trim_end_matches('\r'), MAX_LINE_CHARS));
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code = !in_code;
            out.push(format!("{DIM}{}{RESET}", "\u{2500}".repeat(24)));
            continue;
        }
        if in_code {
            out.push(format!("{DIM}  {line}{RESET}"));
            continue;
        }
        out.push(render_line(&line));
    }
    out
}

fn render_line(line: &str) -> String {
    let t = line.trim_start();
    let indent = &line[..line.len() - t.len()];
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
        let text = inline(t[hashes..].trim());
        return if hashes <= 2 {
            format!("{BOLD}{UNDER}{text}{RESET}")
        } else {
            format!("{BOLD}{text}{RESET}")
        };
    }
    if t.len() >= 3 && t.chars().all(|c| matches!(c, '-' | '*' | '_' | ' ')) && t.chars().filter(|c| *c != ' ').count() >= 3 {
        return format!("{DIM}{}{RESET}", "\u{2500}".repeat(40));
    }
    if let Some(rest) = t.strip_prefix("> ") {
        return format!("{DIM}\u{2502}{RESET} {ITALIC}{}{RESET}", inline(rest));
    }
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(marker) {
            let rest = rest
                .strip_prefix("[ ] ").map(|r| format!("\u{2610} {r}"))
                .or_else(|| rest.strip_prefix("[x] ").map(|r| format!("\u{2611} {r}")))
                .unwrap_or_else(|| rest.to_string());
            return format!("{indent}\u{2022} {}", inline(&rest));
        }
    }
    format!("{indent}{}", inline(t))
}

/// `**bold**`, `*italic*`, `_italic_`, `` `code` `` and `[text](url)`.
fn inline(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest = |n: usize| chars[i + n..].iter().collect::<String>();
        if c == '*' && chars.get(i + 1) == Some(&'*') {
            if let Some(end) = find(&chars, i + 2, "**") {
                out.push_str(&format!("{BOLD}{}{RESET}", chars[i + 2..end].iter().collect::<String>()));
                i = end + 2;
                continue;
            }
        }
        if (c == '*' || c == '_') && chars.get(i + 1).is_some_and(|n| !n.is_whitespace() && *n != c) {
            let pat: String = c.to_string();
            if let Some(end) = find(&chars, i + 1, &pat) {
                out.push_str(&format!("{ITALIC}{}{RESET}", chars[i + 1..end].iter().collect::<String>()));
                i = end + 1;
                continue;
            }
        }
        if c == '`' {
            if let Some(end) = find(&chars, i + 1, "`") {
                out.push_str(&format!("{DIM}{}{RESET}", chars[i + 1..end].iter().collect::<String>()));
                i = end + 1;
                continue;
            }
        }
        if c == '[' {
            if let Some(close) = find(&chars, i + 1, "](") {
                if let Some(end) = find(&chars, close + 2, ")") {
                    out.push_str(&format!("{UNDER}{}{RESET}", chars[i + 1..close].iter().collect::<String>()));
                    i = end + 1;
                    continue;
                }
            }
        }
        let _ = rest;
        out.push(c);
        i += 1;
    }
    out
}

fn find(chars: &[char], from: usize, pat: &str) -> Option<usize> {
    let p: Vec<char> = pat.chars().collect();
    (from..chars.len().saturating_sub(p.len() - 1)).find(|&j| chars[j..j + p.len()] == p[..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_bold_and_bullet() {
        let v = render_str("# Title\n- item **b**\n", 10);
        assert!(v[0].contains(BOLD) && v[0].contains("Title") && !v[0].contains('#'));
        assert!(v[1].starts_with('\u{2022}') && v[1].contains("b"));
    }

    #[test]
    fn code_fence_is_dimmed_and_injection_is_stripped() {
        let v = render_str("```\nx \x1b[31mred\n```\n", 10);
        assert!(v[1].starts_with(DIM));
        assert!(!v[1].contains("\x1b[31m"));
    }

    #[test]
    fn link_keeps_text_only() {
        let v = render_str("see [docs](http://x)", 5);
        assert!(v[0].contains("docs") && !v[0].contains("http"));
    }

    #[test]
    fn respects_max_lines() {
        assert_eq!(render_str("a\nb\nc\nd", 2).len(), 2);
    }
}
