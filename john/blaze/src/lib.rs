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
pub mod sandbox;
#[doc(hidden)]
pub mod text;
/// The supported interface for programs that embed Blaze.
pub mod embed;
#[doc(hidden)]
pub mod format_spec;
#[doc(hidden)]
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
pub mod ffi;
#[doc(hidden)]
pub mod bpm;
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

/// Print parser errors with a line, column, and source snippet rather than a
/// raw Debug dump. Full diagnostics (carets, error codes) come later.
#[doc(hidden)]
pub fn report_parse_errors(code: &str, file: &str, errors: &[chumsky::error::Simple<Token>]) {
    for e in errors {
        let (line, col, text) = line_col(code, e.span().start);
        eprintln!("❌ Parse error at {}:{}:{}", file, line, col);
        // A custom reason says what is wrong in words; the found token is only
        // where the parser gave up.
        if let chumsky::error::SimpleReason::Custom(reason) = e.reason() {
            eprintln!("   {}", reason);
        } else {
            match e.found() {
                Some(tok) => eprintln!("   unexpected {:?}", tok),
                None => eprintln!("   unexpected end of input"),
            }
        }
        if !text.trim().is_empty() {
            eprintln!("   {}", text.trim_end());
        }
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
        let (line, col, text) = line_col(code, span.start);
        eprintln!("❌ Invalid input at {}:{}:{}", file, line, col);
        eprintln!("   {}", lexer::describe_invalid(&code[span.clone()]));
        if !text.trim().is_empty() {
            eprintln!("   {}", text.trim_end());
        }
    }
    !bad.is_empty()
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
        match &item.span {
            Some(span) => {
                let (line, col, text) = line_col(code, span.start);
                eprintln!("   {}:{}:{}: {}", file, line, col, item.what);
                if !text.trim().is_empty() {
                    eprintln!("      {}", text.trim());
                }
            }
            None => eprintln!("   {}", item.what),
        }
    }
    if items.len() > MAX_REPORTED_UNSUPPORTED {
        eprintln!("   ... and {} more", items.len() - MAX_REPORTED_UNSUPPORTED);
    }
    eprintln!("   The C backend covers a subset of Blaze. Use `blaze run` instead.");
}
