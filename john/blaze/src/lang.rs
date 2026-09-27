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
    dict.insert(
        "symbols".to_string(),
        Value::NativeFunction(|args| match args.first() {
            Some(Value::Str(source)) => Ok(Value::new_list(
                symbols(source).iter().map(|s| s.to_value(source)).collect(),
            )),
            Some(other) => Err(format!(
                "lang.symbols expects source text, got {}",
                crate::vm::type_name(other)
            )),
            None => Err("lang.symbols expects source text".to_string()),
        }),
    );
    dict_from_strings(dict)
}

/// The program, or `None` if it does not lex and parse — the same conditions
/// under which `blaze run` would refuse it.
fn parse(source: &str) -> Option<crate::ast::Program> {
    if !crate::lexer::invalid_spans(source).is_empty() {
        return None;
    }
    let tokens = crate::lexer::Token::lexer(source)
        .spanned()
        .filter_map(|(t, s)| t.ok().map(|t| (t, s)));
    let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
    crate::parser::program_parser().parse(stream).ok()
}

/// One entry in a document's outline: what VS Code shows in its outline view
/// and breadcrumbs. `span` covers the whole definition, `name` just its name.
struct Symbol {
    name: String,
    kind: &'static str,
    span: std::ops::Range<usize>,
    name_span: std::ops::Range<usize>,
    children: Vec<Symbol>,
}

impl Symbol {
    fn to_value(&self, source: &str) -> Value {
        let mut fields = HashMap::new();
        fields.insert("name".to_string(), Value::Str(self.name.clone()));
        fields.insert("kind".to_string(), Value::Str(self.kind.to_string()));
        fields.insert("range".to_string(), range_value(source, &self.span));
        fields.insert("selectionRange".to_string(), range_value(source, &self.name_span));
        fields.insert(
            "children".to_string(),
            Value::new_list(self.children.iter().map(|c| c.to_value(source)).collect()),
        );
        dict_from_strings(fields)
    }
}

/// `{"start": {"line", "character"}, "end": {..}}`, the protocol's `Range`.
fn range_value(source: &str, span: &std::ops::Range<usize>) -> Value {
    let point = |offset: usize| {
        let (line, character) = position(source, offset);
        let mut p = HashMap::new();
        p.insert("line".to_string(), Value::Int(line as i64));
        p.insert("character".to_string(), Value::Int(character as i64));
        dict_from_strings(p)
    };
    let mut r = HashMap::new();
    r.insert("start".to_string(), point(span.start));
    r.insert("end".to_string(), point(span.end.max(span.start)));
    dict_from_strings(r)
}

/// Where `name` is written inside `span`: the first identifier token spelled
/// that way. Falls back to the whole span, which can only happen for a
/// definition the parser built from something other than its source.
fn name_in(source: &str, span: &std::ops::Range<usize>, name: &str) -> std::ops::Range<usize> {
    let end = span.end.min(source.len());
    let Some(text) = source.get(span.start..end) else {
        return span.clone();
    };
    for (token, found) in crate::lexer::Token::lexer(text).spanned() {
        if let Ok(crate::lexer::Token::Identifier(ident)) = token {
            if ident == name {
                return span.start + found.start..span.start + found.end;
            }
        }
    }
    span.clone()
}

/// Top-level functions, classes (with their methods and fields), and
/// module-level variables, in source order. Empty for a program that does not
/// parse: an editor keeps showing the last good outline.
fn symbols(source: &str) -> Vec<Symbol> {
    let Some(program) = parse(source) else {
        return Vec::new();
    };
    let function = |f: &crate::ast::FunctionDef, kind| Symbol {
        name: f.name.clone(),
        kind,
        name_span: name_in(source, &f.span, &f.name),
        span: f.span.clone(),
        children: Vec::new(),
    };
    // Each name once, at its first assignment: the outline lists what the
    // module defines, not every write to it.
    let variables = |statements: &[crate::ast::Statement], kind| {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for stmt in statements {
            if let crate::ast::StatementNode::Assignment { names, .. } = &stmt.node {
                for name in names {
                    if seen.insert(name.clone()) {
                        out.push(Symbol {
                            name: name.clone(),
                            kind,
                            name_span: name_in(source, &stmt.span, name),
                            span: stmt.span.clone(),
                            children: Vec::new(),
                        });
                    }
                }
            }
        }
        out
    };

    let mut out: Vec<Symbol> = program.functions.iter().map(|f| function(f, "function")).collect();
    for class in &program.classes {
        let mut children: Vec<Symbol> = variables(&class.fields, "field");
        children.extend(class.methods.iter().map(|m| function(m, "method")));
        children.sort_by_key(|c| c.span.start);
        out.push(Symbol {
            name: class.name.clone(),
            kind: "class",
            name_span: name_in(source, &class.span, &class.name),
            span: class.span.clone(),
            children,
        });
    }
    // The parser desugars `@deco def f` into an `f = deco(f)` statement placed
    // on the `def`; that is not a variable of the module.
    let functions: std::collections::HashSet<&str> =
        program.functions.iter().map(|f| f.name.as_str()).collect();
    out.extend(
        variables(&program.statements, "variable")
            .into_iter()
            .filter(|v| !functions.contains(v.name.as_str())),
    );
    out.sort_by_key(|s| s.span.start);
    out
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
    if let Err(error) = crate::typechecker::check_program(&program) {
        out.push(Diagnostic {
            span: error.span.unwrap_or(0..0),
            severity: "error",
            message: error.message,
        });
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

    fn outline(source: &str) -> Vec<String> {
        fn walk(source: &str, symbols: &[Symbol], depth: usize, out: &mut Vec<String>) {
            for s in symbols {
                let (line, character) = position(source, s.name_span.start);
                let (end_line, _) = position(source, s.span.end);
                out.push(format!(
                    "{}{} {} @{}:{}..{}",
                    "  ".repeat(depth),
                    s.kind,
                    s.name,
                    line,
                    character,
                    end_line
                ));
                walk(source, &s.children, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        walk(source, &symbols(source), 0, &mut out);
        out
    }

    #[test]
    fn the_outline_follows_the_source() {
        let source = "LIMIT = 3\n\
def helper(x) {\n    return x\n}\n\
class Box extends Base {\n    size = 1\n    def init(self) { self.v = 1 }\n    @property\n    def area(self) { return 2 }\n}\n\
def deco(f) { return f }\n\
@deco\n\
def wrapped() { return 1 }\n\
LIMIT = 4\n\
count = 0\n";
        assert_eq!(
            outline(source),
            vec![
                "variable LIMIT @0:0..0",
                "function helper @1:4..3",
                "class Box @4:6..9",
                "  field size @5:4..5",
                "  method init @6:8..6",
                "  method area @8:8..8",
                "function deco @10:4..10",
                "function wrapped @12:4..12",
                "variable count @14:0..14",
            ]
        );
    }

    #[test]
    fn a_program_that_does_not_parse_has_no_outline() {
        assert!(symbols("def broken( {\n").is_empty());
        assert!(symbols("x = 1 $ 2\n").is_empty());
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
    fn a_hard_error_is_placed_where_it_is() {
        // Each used to be pinned to the top of the file.
        let first = |source: &str| {
            let found = summary(source);
            (found[0].0, found[0].1, found[0].2)
        };
        // An `await` outside `async def`: its innermost statement.
        assert_eq!(first("def g() { return 1 }\ndef f() {\n    if true {\n        z = await g()\n    }\n}\n"), (3, 8, "error"));
        // A non-constant field: the field.
        assert_eq!(first("x = 1\nclass C {\n    a = 1\n    b = x\n}\n"), (3, 4, "error"));
        // A wrapping decorator on a method: the method, decorators included.
        assert_eq!(first("class D {\n    @memo\n    def q(self) { return 2 }\n}\n"), (1, 4, "error"));
        // A bad pattern: its `match`.
        assert_eq!(first("y = 0\nmatch 1 {\n    case {k: 1} { y = 1 }\n}\n"), (1, 0, "error"));
    }

    #[test]
    fn a_warning_is_placed_on_its_statement() {
        let found = summary("x = 1\nif true {\n    y = \"s\" // 2\n}\n");
        assert_eq!(found.len(), 1, "{:?}", found);
        assert_eq!((found[0].0, found[0].1, found[0].2), (2, 4, "warning"));
    }
}
