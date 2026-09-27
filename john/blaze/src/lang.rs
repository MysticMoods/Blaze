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
    dict.insert(
        "definition".to_string(),
        Value::NativeFunction(|args| match (args.first(), args.get(1), args.get(2)) {
            (Some(Value::Str(source)), Some(Value::Int(line)), Some(Value::Int(character))) => {
                let offset = offset_of(source, (*line).max(0) as usize, (*character).max(0) as usize);
                Ok(match definition(source, offset) {
                    Some(span) => range_value(source, &span),
                    None => Value::Nil,
                })
            }
            _ => Err("lang.definition expects (source, line, character)".to_string()),
        }),
    );
    dict_from_strings(dict)
}

/// A 0-based (line, UTF-16 character) position as a byte offset: the inverse
/// of `position`, clamped to the text.
fn offset_of(source: &str, line: usize, character: usize) -> usize {
    let mut start = 0;
    for _ in 0..line {
        match source[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return source.len(),
        }
    }
    let end = source[start..].find('\n').map(|i| start + i).unwrap_or(source.len());
    let mut units = 0;
    for (i, c) in source[start..end].char_indices() {
        if units >= character {
            return start + i;
        }
        units += c.len_utf16();
    }
    end
}

/// Where the name under `offset` is defined, as the range of its name there;
/// `None` for a builtin, an attribute, or anything not a name.
///
/// Resolution follows the language's scoping: the innermost function holding
/// the cursor first — its parameters, then its first binding of the name — and
/// outward through enclosing functions to the module's own definitions. A name
/// a function declares `global` skips that function. An attribute
/// (`obj.name`) is not a name and is not resolved: that needs types.
fn definition(source: &str, offset: usize) -> Option<std::ops::Range<usize>> {
    use crate::lexer::Token;
    let program = parse(source)?;

    let tokens: Vec<(Result<Token, ()>, std::ops::Range<usize>)> =
        Token::lexer(source).spanned().map(|(t, s)| (t.map_err(|_| ()), s)).collect();
    let at = tokens
        .iter()
        .position(|(t, s)| matches!(t, Ok(Token::Identifier(_))) && s.start <= offset && offset <= s.end)?;
    let Ok(Token::Identifier(name)) = &tokens[at].0 else {
        return None;
    };
    if at > 0 && matches!(tokens[at - 1].0, Ok(Token::Dot)) {
        return None;
    }

    // The functions enclosing the cursor, outermost first.
    let mut chain: Vec<&crate::ast::FunctionDef> = Vec::new();
    let mut candidates: Vec<&crate::ast::FunctionDef> = program.functions.iter().collect();
    candidates.extend(program.classes.iter().flat_map(|c| c.methods.iter()));
    while let Some(inside) = candidates.iter().copied().find(|f| f.span.contains(&offset)) {
        chain.push(inside);
        candidates = nested_functions(&inside.body);
    }

    for func in chain.iter().rev() {
        if declares_global(&func.body, name) {
            break;
        }
        let header_end = func.body.first().map(|s| s.span.start).unwrap_or(func.span.end);
        let is_param = func.params.iter().any(|p| p.name == *name)
            || func.vararg.as_ref().is_some_and(|(v, _)| v == name);
        if is_param {
            // The parameter list sits between the function's name and its body.
            let after_name = name_in(source, &func.span, &func.name).end;
            return Some(name_in(source, &(after_name..header_end), name));
        }
        if let Some(found) = first_binding(source, &func.body, name) {
            return Some(found);
        }
    }

    if let Some(f) = program.functions.iter().find(|f| f.name == *name) {
        return Some(name_in(source, &f.span, &f.name));
    }
    if let Some(c) = program.classes.iter().find(|c| c.name == *name) {
        return Some(name_in(source, &c.span, &c.name));
    }
    first_binding(source, &program.statements, name)
}

/// The `def`s directly inside a body, including inside its blocks.
fn nested_functions(body: &[crate::ast::Statement]) -> Vec<&crate::ast::FunctionDef> {
    let mut out = Vec::new();
    for stmt in body {
        match &stmt.node {
            crate::ast::StatementNode::NestedFunction(def) => out.push(&**def),
            _ => {
                for inner in blocks_of(stmt) {
                    out.extend(nested_functions(inner));
                }
            }
        }
    }
    out
}

/// The statement lists nested directly inside a statement.
fn blocks_of(stmt: &crate::ast::Statement) -> Vec<&[crate::ast::Statement]> {
    use crate::ast::StatementNode as S;
    match &stmt.node {
        S::IfBlock { body, else_body, .. } => {
            let mut out = vec![body.as_slice()];
            out.extend(else_body.iter().map(|b| b.as_slice()));
            out
        }
        S::WhileBlock { body, .. } | S::ForBlock { body, .. } | S::WithBlock { body, .. } => {
            vec![body.as_slice()]
        }
        S::TryCatch { try_body, catches, finally_body } => {
            let mut out = vec![try_body.as_slice()];
            out.extend(catches.iter().map(|c| c.body.as_slice()));
            out.extend(finally_body.iter().map(|b| b.as_slice()));
            out
        }
        S::Match { arms, .. } => arms.iter().map(|a| a.body.as_slice()).collect(),
        _ => Vec::new(),
    }
}

fn declares_global(body: &[crate::ast::Statement], name: &str) -> bool {
    body.iter().any(|stmt| match &stmt.node {
        crate::ast::StatementNode::Global(names) => names.iter().any(|n| n == name),
        _ => blocks_of(stmt).into_iter().any(|inner| declares_global(inner, name)),
    })
}

/// The first statement in a body (in source order, not entering nested
/// functions) that binds `name`, as the range of the name there.
fn first_binding(
    source: &str,
    body: &[crate::ast::Statement],
    name: &str,
) -> Option<std::ops::Range<usize>> {
    use crate::ast::StatementNode as S;
    for stmt in body {
        let binds = match &stmt.node {
            S::Assignment { names, .. } | S::ImportFrom { names, .. } => names.iter().any(|n| n == name),
            S::ForBlock { loop_variable, .. } => loop_variable == name,
            S::Import(module) => module == name,
            S::WithBlock { name: Some(bound), .. } => bound == name,
            S::NestedFunction(def) => def.name == name,
            S::TryCatch { catches, .. } => catches.iter().any(|c| c.name == name),
            _ => false,
        };
        if binds {
            // A `for` or `with` names its variable before its body; a `catch`
            // after its `try` body, so look from the `catch` keyword on.
            let from = match &stmt.node {
                S::TryCatch { try_body, .. } => try_body.last().map(|s| s.span.end).unwrap_or(stmt.span.start),
                S::NestedFunction(def) => return Some(name_in(source, &def.span, &def.name)),
                _ => stmt.span.start,
            };
            return Some(name_in(source, &(from..stmt.span.end), name));
        }
        for inner in blocks_of(stmt) {
            if let Some(found) = first_binding(source, inner, name) {
                return Some(found);
            }
        }
    }
    None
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

    /// Where go-to-definition lands from the `nth` occurrence of `word`, as
    /// (line, character), or `None`.
    fn goto(source: &str, word: &str, nth: usize) -> Option<(usize, usize)> {
        let offset = source.match_indices(word).nth(nth)?.0;
        definition(source, offset + 1).map(|span| position(source, span.start))
    }

    #[test]
    fn go_to_definition_follows_scopes() {
        let source = "\
LIMIT = 3
def helper(count) {
    total = 0
    for item in range(count) {
        total += item + LIMIT
    }
    def inner() {
        return total
    }
    return inner()
}
class Box {
    def area(self, side) {
        return helper(side)
    }
}
def uses_global() {
    global LIMIT
    LIMIT = 5
}
print(helper(LIMIT), Box().area(2))
";
        // A parameter, from its use.
        assert_eq!(goto(source, "count", 1), Some((1, 11)));
        // A local, from inside a nested function (a closure).
        assert_eq!(goto(source, "total", 2), Some((2, 4)));
        // A loop variable.
        assert_eq!(goto(source, "item", 1), Some((3, 8)));
        // A module variable, from inside a function.
        assert_eq!(goto(source, "LIMIT", 1), Some((0, 0)));
        // A nested def, from its call.
        assert_eq!(goto(source, "inner", 1), Some((6, 8)));
        // A top-level function, from inside a method, and a method parameter.
        assert_eq!(goto(source, "helper", 1), Some((1, 4)));
        assert_eq!(goto(source, "side", 1), Some((12, 19)));
        // `global` sends the name to the module.
        assert_eq!(goto(source, "LIMIT", 3), Some((0, 0)));
        // A class, from its use.
        assert_eq!(goto(source, "Box", 1), Some((11, 6)));
        // Builtins and attributes have nowhere to go.
        assert_eq!(goto(source, "range", 0), None);
        assert_eq!(goto(source, "area", 1), None);
    }

    #[test]
    fn positions_round_trip() {
        let source = "a = \"😀\"\nbé = 1\n";
        // Character boundaries only: `😀` is bytes 5..9 and `é` 12..14.
        for offset in [0, 4, 5, 9, 10, 11, 12, 14] {
            let (line, character) = position(source, offset);
            assert_eq!(offset_of(source, line, character), offset);
        }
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
