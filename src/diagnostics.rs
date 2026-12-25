//! Human-first diagnostic rendering for Blaze.
//!
//! Formats compiler, parser, typechecker, and target errors with ANSI color
//! (when writing to a TTY unless `NO_COLOR` is set), aligned line-number
//! gutters, source snippets, `^^^` underline carets, and actionable `help:` hints.

use std::io::IsTerminal;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone)]
pub struct Diagnostic<'a> {
    pub severity: Severity,
    pub code: Option<&'a str>,
    pub title: &'a str,
    pub file: &'a str,
    pub source: &'a str,
    pub span: Option<Range<usize>>,
    pub message: String,
    pub help: Option<String>,
}

/// Whether ANSI color escapes should be emitted to stderr.
pub fn use_color() -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if let Ok(force) = std::env::var("BLAZE_COLOR") {
        match force.as_str() {
            "always" => return true,
            "never" => return false,
            _ => {}
        }
    }
    if std::env::var_os("CLICOLOR_FORCE").is_some_and(|v| !v.is_empty() && v != "0") {
        return true;
    }
    std::io::stderr().is_terminal()
}

struct Palette {
    color: bool,
}

impl Palette {
    fn red(&self, s: &str) -> String {
        if self.color { format!("\x1b[1;31m{s}\x1b[0m") } else { s.to_string() }
    }
    fn yellow(&self, s: &str) -> String {
        if self.color { format!("\x1b[1;33m{s}\x1b[0m") } else { s.to_string() }
    }
    fn blue(&self, s: &str) -> String {
        if self.color { format!("\x1b[1;34m{s}\x1b[0m") } else { s.to_string() }
    }
    fn cyan(&self, s: &str) -> String {
        if self.color { format!("\x1b[1;36m{s}\x1b[0m") } else { s.to_string() }
    }
    fn bold(&self, s: &str) -> String {
        if self.color { format!("\x1b[1m{s}\x1b[0m") } else { s.to_string() }
    }
}

/// Render a diagnostic as a multi-line human-readable block with optional color.
pub fn render(diag: &Diagnostic<'_>, color: bool) -> String {
    let pal = Palette { color };
    let mut out = String::new();

    let (badge, prefix_icon) = match diag.severity {
        Severity::Error => {
            let label = match diag.code {
                Some(c) => format!("error[{c}]"),
                None => "error".to_string(),
            };
            (pal.red(&label), "❌")
        }
        Severity::Warning => {
            let label = match diag.code {
                Some(c) => format!("warning[{c}]"),
                None => "warning".to_string(),
            };
            (pal.yellow(&label), "⚠️ ")
        }
    };

    if let Some(span) = &diag.span {
        let clamped_start = clamp_char_boundary(diag.source, span.start);
        let clamped_end = clamp_char_boundary(diag.source, span.end.max(clamped_start));
        let (line, col, line_text) = crate::line_col(diag.source, clamped_start);
        let line_clean = line_text.trim_end_matches('\r');
        let line_str = line.to_string();
        let gutter_w = line_str.len().max(2);

        let header_loc = if diag.title == "invalid token" {
            format!("Invalid input at {}:{}:{}", diag.file, line, col)
        } else if diag.title == "syntax error here" {
            format!("Parse error at {}:{}:{}", diag.file, line, col)
        } else {
            format!("{}:{}:{}", diag.file, line, col)
        };
        out.push_str(&format!(
            "{prefix_icon} {badge} {header_loc}: {}\n",
            pal.bold(&diag.message),
        ));
        out.push_str(&format!(
            "{:>w$} {} {}:{}:{}\n",
            "",
            pal.blue("-->"),
            diag.file,
            line,
            col,
            w = gutter_w
        ));

        // Optional single line of preceding context for clarity.
        let line_byte_start = diag.source[..clamped_start]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        if line > 1 && line_byte_start > 1 {
            let prev_end = line_byte_start - 1;
            let prev_start = diag.source[..prev_end]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            let prev_text = diag.source[prev_start..prev_end].trim_end_matches('\r');
            if !prev_text.trim().is_empty() {
                out.push_str(&format!(
                    "{} {} {prev_text}\n",
                    pal.blue(&format!("{:>w$}", line - 1, w = gutter_w)),
                    pal.blue("|"),
                ));
            }
        }

        out.push_str(&format!("{:>w$} {}\n", "", pal.blue("|"), w = gutter_w));
        out.push_str(&format!(
            "{} {} {}\n",
            pal.blue(&format!("{:>w$}", line, w = gutter_w)),
            pal.blue("|"),
            line_clean
        ));

        let char_col = diag.source[line_byte_start..clamped_start].chars().count();
        let line_end = line_byte_start + line_clean.len();
        let span_on_line_end = clamped_end.min(line_end);
        let caret_len = if span_on_line_end > clamped_start {
            diag.source[clamped_start..span_on_line_end].chars().count().max(1)
        } else {
            1
        };
        let pad: String = line_clean
            .chars()
            .take(char_col)
            .map(|c| if c == '\t' { '\t' } else { ' ' })
            .collect();
        let carets = "^".repeat(caret_len);
        let colored_carets = match diag.severity {
            Severity::Error => pal.red(&carets),
            Severity::Warning => pal.yellow(&carets),
        };
        out.push_str(&format!(
            "{:>w$} {} {}{} {}\n",
            "",
            pal.blue("|"),
            pad,
            colored_carets,
            diag.title,
            w = gutter_w
        ));
    } else {
        out.push_str(&format!(
            "{prefix_icon} {badge} ({}): {}\n",
            diag.file,
            pal.bold(&diag.message)
        ));
    }

    if let Some(help) = &diag.help {
        out.push_str(&format!("   {} {help}\n", pal.cyan("help:")));
    }
    out
}

pub fn emit(diag: &Diagnostic<'_>) {
    eprint!("{}", render(diag, use_color()));
}

/// Produce an actionable hint for common Blaze parser/lexer mistakes.
pub fn parse_hint(source: &str, span: &Range<usize>, found: Option<&str>) -> Option<String> {
    let start = clamp_char_boundary(source, span.start);
    let (_, _, line_text) = crate::line_col(source, start);
    let trimmed = line_text.trim();
    if trimmed.ends_with(':') && (trimmed.starts_with("def ") || trimmed.starts_with("if ") || trimmed.starts_with("for ") || trimmed.starts_with("while ") || trimmed.starts_with("class ")) {
        return Some("Blaze uses `{ ... }` braces for blocks instead of Python-style `:`".to_string());
    }
    if matches!(found, Some("=" | "'='")) {
        return Some("Use `==` for comparison, or check assignment syntax".to_string());
    }
    if trimmed.contains("->") && !trimmed.contains('{') && trimmed.starts_with("def ") {
        return Some("Add `{` after the return type to start the function body".to_string());
    }
    None
}

/// Case-insensitive/exact Damerau-Levenshtein suggestion for CLI commands, targets, or identifiers.
pub fn suggest_closest<'a>(
    needle: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let max_dist = if needle.len() <= 3 { 1 } else { 2 };
    let mut prefix_best: Option<&'a str> = None;
    let mut dist_best: Option<(&'a str, usize)> = None;
    for cand in candidates {
        if cand != needle && cand.starts_with(needle) {
            if prefix_best.is_none_or(|b| cand.len() < b.len()) {
                prefix_best = Some(cand);
            }
            continue;
        }
        let dist = damerau_levenshtein(needle, cand);
        if dist <= max_dist && dist > 0 && dist_best.is_none_or(|(_, bd)| dist < bd) {
            dist_best = Some((cand, dist));
        }
    }
    prefix_best.or_else(|| dist_best.map(|(c, _)| c))
}

fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate().take(n + 1) {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate().take(m + 1) {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[n][m]
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut idx = idx.min(s.len());
    while !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_snippet_with_line_numbers_and_carets() {
        let src = "x = 10\ny = x + \"bad\"\n";
        let start = src.find("\"bad\"").unwrap();
        let end = start + 5;
        let out = render(
            &Diagnostic {
                severity: Severity::Error,
                code: Some("E0003"),
                title: "type mismatch",
                file: "app.bl",
                source: src,
                span: Some(start..end),
                message: "Cannot add int and str".to_string(),
                help: Some("Convert with `str(x)` before concatenating".to_string()),
            },
            false,
        );
        assert!(out.contains("error[E0003] app.bl:2:9: Cannot add int and str"), "{out}");
        assert!(out.contains("--> app.bl:2:9"), "{out}");
        assert!(out.contains(" 2 | y = x + \"bad\""), "{out}");
        assert!(out.contains("^^^^^ type mismatch"), "{out}");
        assert!(out.contains("help: Convert with `str(x)`"), "{out}");
    }

    #[test]
    fn suggests_closest_command_and_target() {
        assert_eq!(suggest_closest("buidl", ["new", "run", "build", "test"]), Some("build"));
        assert_eq!(suggest_closest("wasm", ["asm", "wasm32", "host", "rp2040"]), Some("wasm32"));
        assert_eq!(suggest_closest("xyzzy", ["run", "build"]), None);
    }

    #[test]
    fn detects_python_colon_syntax_hint() {
        let src = "def greet(name: str):\n    print(name)\n";
        let pos = src.find(':').unwrap();
        let hint = parse_hint(src, &(pos..pos + 1), Some(":"));
        assert!(hint.unwrap().contains("braces"));
    }
}
