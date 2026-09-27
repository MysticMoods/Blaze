// src/lang.rs
//! `lang`: Blaze's own front end, callable from Blaze.
//!
//! What Python offers as `ast` and `compile`, for the same reason: tools about
//! the language — a language server, a linter — are best written in it, and
//! they need the *real* lexer, parser, and checker rather than a second copy
//! that would drift. `lang.check(source)` runs exactly what `blaze run` runs
//! before executing anything, and reports what it finds instead of printing it.
//!
//! Positions are in the shape the Language Server Protocol wants, so a server
//! can pass them straight through: lines and characters are **0-based**, and a
//! character is a **UTF-16 code unit** — the protocol's default, and what VS
//! Code counts — not a byte or a `char`.

use crate::instructions::{dict_from_strings, Value};
use chumsky::Parser;
use logos::Logos;
use std::collections::HashMap;

pub fn load() -> Value {
    let mut dict = HashMap::new();
    dict.insert(
        "check".to_string(),
        Value::NativeFunction(|args| match args.first() {
            Some(Value::Str(source)) => Ok(Value::new_list(
                check(source).iter().map(|d| d.to_value(source)).collect(),
            )),
            Some(other) => Err(format!(
                "lang.check expects source text, got {}",
                crate::vm::type_name(other)
            )),
            None => Err("lang.check expects source text".to_string()),
        }),
    );
    dict_from_strings(dict)
}

struct Diagnostic {
    span: std::ops::Range<usize>,
    severity: &'static str,
    message: String,
}

impl Diagnostic {
    fn to_value(&self, source: &str) -> Value {
        let (line, character) = position(source, self.span.start);
        let (end_line, end_character) = position(source, self.span.end.max(self.span.start));
        let mut fields = HashMap::new();
        fields.insert("line".to_string(), Value::Int(line as i64));
        fields.insert("character".to_string(), Value::Int(character as i64));
        fields.insert("end_line".to_string(), Value::Int(end_line as i64));
        fields.insert("end_character".to_string(), Value::Int(end_character as i64));
        fields.insert("severity".to_string(), Value::Str(self.severity.to_string()));
        fields.insert("message".to_string(), Value::Str(self.message.clone()));
        dict_from_strings(fields)
    }
}

/// Everything `blaze run` would object to, in the order it would object.
///
/// Stops early where `blaze run` does: invalid input is reported alone, since
/// parsing a stream with characters missing produces errors about text the
/// author never wrote; a parse failure leaves nothing to type-check.
fn check(source: &str) -> Vec<Diagnostic> {
    let invalid = crate::lexer::invalid_spans(source);
    if !invalid.is_empty() {
        return invalid
            .into_iter()
            .map(|span| Diagnostic {
                message: format!("unrecognized input {:?}", &source[span.clone()]),
                span,
                severity: "error",
            })
            .collect();
    }

    let tokens = crate::lexer::Token::lexer(source)
        .spanned()
        .filter_map(|(t, s)| t.ok().map(|t| (t, s)));
    let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
    let program = match crate::parser::program_parser().parse(stream) {
        Ok(program) => program,
        Err(errors) => {
            let mut out: Vec<Diagnostic> = Vec::new();
            for error in errors {
                let span = error.span();
                let message = match error.reason() {
                    chumsky::error::SimpleReason::Custom(reason) => reason.clone(),
                    _ if span.start >= source.len() => "unexpected end of input".to_string(),
                    _ => format!("unexpected {:?}", &source[span.clone()]),
                };
                // chumsky can report the same place more than once as it
                // backtracks; one squiggle per problem.
                if !out.iter().any(|d| d.span == span && d.message == message) {
                    out.push(Diagnostic { span, severity: "error", message });
                }
            }
            return out;
        }
    };

    let mut out = Vec::new();
    // The hard checks carry no location yet, so they are pinned to the start of
    // the file rather than dropped.
    if let Err(message) = crate::typechecker::check_program(&program) {
        out.push(Diagnostic { span: 0..0, severity: "error", message });
    }
    for warning in crate::typechecker::collect_warnings(&program) {
        out.push(Diagnostic {
            span: warning.span.unwrap_or(0..0),
            severity: "warning",
            message: warning.message,
        });
    }
    out
}

/// A byte offset as a 0-based (line, UTF-16 character) pair.
fn position(source: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(source.len());
    while !source.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &source[..offset];
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line = before.matches('\n').count();
    let character = source[line_start..offset].encode_utf16().count();
    (line, character)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(source: &str) -> Vec<(usize, usize, &'static str, String)> {
        check(source)
            .into_iter()
            .map(|d| {
                let (line, character) = position(source, d.span.start);
                (line, character, d.severity, d.message)
            })
            .collect()
    }

    #[test]
    fn positions_are_zero_based_utf16() {
        assert_eq!(position("abc", 1), (0, 1));
        assert_eq!(position("a\nbc", 3), (1, 1));
        // An emoji is two UTF-16 units: the protocol's unit, not a char.
        // `x = "😀" +` is nine chars, the emoji counting twice.
        assert_eq!(position("x = \"😀\" + y", 12), (0, 10));
        assert_eq!(position("é\nx", 3), (1, 0));
    }

    #[test]
    fn a_clean_program_has_nothing_to_report() {
        assert!(summary("x = 1\nprint(x + 2)\n").is_empty());
    }

    #[test]
    fn invalid_input_is_reported_alone() {
        assert_eq!(
            summary("x = 1\ny = 10 $ 3\n"),
            vec![(1, 7, "error", "unrecognized input \"$\"".to_string())]
        );
    }

    #[test]
    fn a_parse_error_is_placed() {
        let found = summary("x = 1\nprint(1 2)\n");
        assert_eq!(found.len(), 1, "{:?}", found);
        assert_eq!((found[0].0, found[0].1, found[0].2), (1, 8, "error"));
        let found = summary("def f() {\n    return 1\n");
        assert_eq!(found[0].3, "unexpected end of input");
    }

    #[test]
    fn a_warning_is_placed_on_its_statement() {
        let found = summary("x = 1\nif true {\n    y = \"s\" // 2\n}\n");
        assert_eq!(found.len(), 1, "{:?}", found);
        assert_eq!((found[0].0, found[0].1, found[0].2), (2, 4, "warning"));
    }
}
