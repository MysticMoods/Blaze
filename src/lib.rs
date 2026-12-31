//! Blaze as a library.
//!
//! The `blaze` command-line program is a thin layer over this crate. Every
//! module is public so the CLI can reach it, but only what [`embed`] exposes
//! is the supported interface for programs that embed Blaze; everything marked
//! `#[doc(hidden)]` is internal and may change without notice.

#[doc(hidden)]
pub mod lexer;
#[doc(hidden)]
pub mod ast;
#[doc(hidden)]
pub mod parser;
#[doc(hidden)]
pub mod typechecker;
#[doc(hidden)]
pub mod compiler;
#[doc(hidden)]
pub mod fmt;
#[doc(hidden)]
pub mod targets;
#[doc(hidden)]
pub mod inspect;
#[doc(hidden)]
pub mod inspect_wasm;
#[doc(hidden)]
pub mod rp2040;
#[doc(hidden)]
pub mod wasm;
#[doc(hidden)]
pub mod wasm_glue;
#[doc(hidden)]
pub mod dev;
#[doc(hidden)]
pub mod diagnostics;
#[doc(hidden)]
pub mod c_shims;
#[doc(hidden)]
pub mod bundle;
#[doc(hidden)]
pub mod builtins;
#[doc(hidden)]
pub mod callbacks;
#[doc(hidden)]
pub mod aio;
#[doc(hidden)]
pub mod lang;
#[doc(hidden)]
pub mod names;
#[doc(hidden)]
pub mod resolver;
#[doc(hidden)]
pub mod fxhash;
#[doc(hidden)]
pub mod fieldmap;
#[doc(hidden)]
pub mod files;
#[doc(hidden)]
pub mod dataclass;
#[doc(hidden)]
pub mod clock;
#[doc(hidden)]
pub mod sandbox;
#[doc(hidden)]
pub mod text;
/// The supported interface for programs that embed Blaze.
pub mod embed;
#[doc(hidden)]
pub mod format_spec;
#[doc(hidden)]
mod kernel_rules;
pub mod lambda;
#[doc(hidden)]
pub mod instructions;
#[doc(hidden)]
pub mod vm;
#[doc(hidden)]
pub mod stdlib;
#[doc(hidden)]
pub mod struct_mod;
#[doc(hidden)]
#[cfg(not(target_family = "wasm"))]
pub mod ffi;
#[doc(hidden)]
pub mod bpm;
#[doc(hidden)]
pub mod pkg_toml;
#[doc(hidden)]
pub mod pkg_manager;
#[doc(hidden)]
pub mod toolchain;
#[doc(hidden)]
pub mod codegen;
// The IDLE editor is a Win32 application; there is no portable equivalent.
#[cfg(windows)]
#[doc(hidden)]
pub mod idle;

use lexer::Token;
use chumsky::{Parser, Stream}; 
use logos::Logos;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Resolve a byte offset into (line, column, line text) for diagnostics.
#[doc(hidden)]
pub fn line_col(code: &str, offset: usize) -> (usize, usize, &str) {
    let clamped = offset.min(code.len());
    let line_start = code[..clamped].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_num = code[..line_start].matches('\n').count() + 1;
    let line_end = code[line_start..]
        .find('\n')
        .map(|i| line_start + i)
        .unwrap_or(code.len());
    (line_num, clamped - line_start + 1, &code[line_start..line_end])
}

/// Format a chumsky parse error with human token names and expected items.
#[doc(hidden)]
pub fn format_parse_error(e: &chumsky::error::Simple<Token>) -> String {
    match e.reason() {
        chumsky::error::SimpleReason::Custom(reason) => reason.clone(),
        _ => {
            let mut msg = match e.found() {
                Some(tok) => format!("unexpected {}", tok.display_name()),
                None => "unexpected end of input".to_string(),
            };
            let mut expected: Vec<String> = Vec::new();
            for item in e.expected() {
                let name = match item {
                    Some(tok) => tok.display_name(),
                    None => "end of input".to_string(),
                };
                if !expected.contains(&name) {
                    expected.push(name);
                }
            }
            if !expected.is_empty() && expected.len() <= 5 {
                let list = match expected.len() {
                    1 => expected[0].clone(),
                    2 => format!("{} or {}", expected[0], expected[1]),
                    _ => {
                        let last = expected.pop().unwrap();
                        format!("{}, or {}", expected.join(", "), last)
                    }
                };
                msg.push_str(&format!(", expected {list}"));
            }
            msg
        }
    }
}

/// The message for a keyword used as a name: `from: int = 3`, `def f(match: int)`.
fn reserved_word_message(code: &str, e: &chumsky::error::Simple<Token>) -> Option<String> {
    let say = |word: &str| format!("'{word}' is a reserved word in Blaze, so it cannot be used as a name");
    let at = e.span().start.min(code.len());
    let line_start = code.get(..at)?.rfind('\n').map_or(0, |i| i + 1);
    let before = code.get(line_start..at)?.trim();
    let after = code.get(e.span().end.min(code.len())..)?.trim_start();
    // The keyword opens the line and what follows can only follow a name.
    let keyword = {
        use logos::Logos;
        let name = ["static mut ", "static ", "const "].iter().find_map(|p| before.strip_prefix(p));
        let mut tokens = Token::lexer(name.unwrap_or(before));
        match (tokens.next(), tokens.next()) {
            (Some(Ok(word)), None) => word.keyword_name(),
            _ => None,
        }
    };
    let opens_block = code.get(at..)?.lines().next().is_some_and(|l| l.trim() == ":");
    match e.found() {
        Some(Token::Assign) => keyword.map(say),
        Some(Token::Colon) if !opens_block && !matches!(keyword, Some("else" | "try" | "finally" | "lambda")) => {
            keyword.map(say)
        }
        Some(found) => {
            let word = found.keyword_name()?;
            let introduces_name = matches!(before, "def" | "for" | "class" | "const" | "static" | "static mut")
                || (before.starts_with("def ")
                    && (before.ends_with('(') || before.ends_with(','))
                    && after.starts_with([':', ',', ')', '=']));
            introduces_name.then(|| say(word))
        }
        None => None,
    }
}

/// Print parser errors with a line, column, source snippet, and human token names.
#[doc(hidden)]
pub fn report_parse_errors(code: &str, file: &str, errors: &[chumsky::error::Simple<Token>]) {
    for e in errors {
        let span = e.span();
        let message = reserved_word_message(code, e).unwrap_or_else(|| format_parse_error(e));
        let found_str = e.found().map(Token::display_name);
        let help = diagnostics::parse_hint(code, &span, found_str.as_deref());
        diagnostics::emit(&diagnostics::Diagnostic {
            severity: diagnostics::Severity::Error,
            code: Some("E0002"),
            title: "syntax error here",
            file,
            source: code,
            span: Some(span),
            message,
            help,
        });
    }
}

/// Report input the lexer could not tokenize, returning whether there was any.
///
/// Checked before every parse: the token stream handed to the parser has these
/// filtered out, so without this an invalid character is silently dropped and
/// the program that runs is not the one on the page.
#[doc(hidden)]
pub fn report_invalid_input(code: &str, file: &str) -> bool {
    let bad = lexer::invalid_spans(code);
    for span in &bad {
        let desc = lexer::describe_invalid(&code[span.clone()]);
        diagnostics::emit(&diagnostics::Diagnostic {
            severity: diagnostics::Severity::Error,
            code: Some("E0001"),
            title: "invalid token",
            file,
            source: code,
            span: Some(span.clone()),
            message: desc.to_string(),
            help: None,
        });
    }
    if !bad.is_empty() {
        return true;
    }
    if let Err((span, msg)) = lexer::check_syntax_limits(code) {
        diagnostics::emit(&diagnostics::Diagnostic {
            severity: diagnostics::Severity::Error,
            code: Some("E0002"),
            title: "syntax limit exceeded",
            file,
            source: code,
            span: Some(span),
            message: msg,
            help: None,
        });
        return true;
    }
    false
}

/// Parse-check a program and return the first error's line, column, and byte
/// offset, or `None` if it parses.
///
/// Separate from `parse_program` because IDLE has to *place* the error — it puts
/// the caret on it — rather than print it, and printing is all a CLI needs.
#[cfg(windows)]
#[doc(hidden)]
pub fn parse_errors(code: &str) -> Option<(usize, usize, usize)> {
    if let Some(bad) = lexer::invalid_spans(code).first() {
        let (line, column, _) = line_col(code, bad.start);
        return Some((line, column, bad.start));
    }
    let iter = Token::lexer(code).spanned().filter_map(|(t, s)| match t {
        Ok(token) => Some((token, s)),
        Err(_) => None,
    });
    let stream = Stream::from_iter(code.len()..code.len(), iter);
    match parser::program_parser().parse(stream) {
        Ok(_) => None,
        Err(errors) => errors.first().map(|e| {
            let offset = e.span().start;
            let (line, column, _) = line_col(code, offset);
            (line, column, offset)
        }),
    }
}

/// Lex and parse a whole program, reporting errors against `file`.
///
/// The lex-then-`Stream`-then-parse dance was written out at five call sites and
/// is now written once. `None` means it has already been reported.
#[doc(hidden)]
pub fn parse_program(code: &str, file: &str) -> Option<ast::Program> {
    if report_invalid_input(code, file) {
        return None;
    }
    let iter = Token::lexer(code).spanned().filter_map(|(t, s)| match t {
        Ok(token) => Some((token, s)),
        Err(_) => None,
    });
    let stream = Stream::from_iter(code.len()..code.len(), iter);
    match parser::program_parser().parse(stream) {
        Ok(tree) => Some(tree),
        Err(errs) => {
            report_parse_errors(code, file, &errs);
            None
        }
    }
}

/// How many unsupported constructs to list before summarising the rest. A file
/// written for the interpreter can trip hundreds; the first few are enough to
/// show what is missing.
const MAX_REPORTED_UNSUPPORTED: usize = 10;

/// Report constructs the C backend cannot lower, in the same shape as a parse
/// error so the two read alike.
#[doc(hidden)]
pub fn report_unsupported(code: &str, file: &str, items: &[codegen::Unsupported]) {
    eprintln!(
        "❌ {} construct{} in {} cannot be compiled to C:",
        items.len(),
        if items.len() == 1 { "" } else { "s" },
        file
    );
    for item in items.iter().take(MAX_REPORTED_UNSUPPORTED) {
        diagnostics::emit(&diagnostics::Diagnostic {
            severity: diagnostics::Severity::Error,
            code: Some("E0004"),
            title: "unsupported by this target",
            file,
            source: code,
            span: item.span.clone(),
            message: item.what.clone(),
            help: Some("The C/freestanding backend covers a subset of Blaze; use `blaze run` for full dynamic semantics.".to_string()),
        });
    }
    if items.len() > MAX_REPORTED_UNSUPPORTED {
        eprintln!("   ... and {} more", items.len() - MAX_REPORTED_UNSUPPORTED);
    }
}
