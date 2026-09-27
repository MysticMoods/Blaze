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
        "references".to_string(),
        Value::NativeFunction(|args| match (args.first(), args.get(1), args.get(2)) {
            (Some(Value::Str(source)), Some(Value::Int(line)), Some(Value::Int(character))) => {
                let offset = offset_of(source, (*line).max(0) as usize, (*character).max(0) as usize);
                Ok(match references(source, offset) {
                    Some(found) => {
                        let mut fields = HashMap::new();
                        fields.insert("at".to_string(), range_value(source, &found.at));
                        fields.insert("definition".to_string(), range_value(source, &found.definition));
                        fields.insert(
                            "uses".to_string(),
                            Value::new_list(found.uses.iter().map(|r| range_value(source, r)).collect()),
                        );
                        dict_from_strings(fields)
                    }
                    None => Value::Nil,
                })
            }
            _ => Err("lang.references expects (source, line, character)".to_string()),
        }),
    );
    dict.insert(
        "rename".to_string(),
        Value::NativeFunction(|args| match (args.first(), args.get(1), args.get(2), args.get(3)) {
            (
                Some(Value::Str(source)),
                Some(Value::Int(line)),
                Some(Value::Int(character)),
                Some(Value::Str(new_name)),
            ) => {
                let offset = offset_of(source, (*line).max(0) as usize, (*character).max(0) as usize);
                // A refusal is an answer, not a failure: `{"error": why}`.
                let mut fields = HashMap::new();
                match rename(source, offset, new_name) {
                    Ok(ranges) => fields.insert(
                        "ranges".to_string(),
                        Value::new_list(ranges.iter().map(|r| range_value(source, r)).collect()),
                    ),
                    Err(why) => fields.insert("error".to_string(), Value::Str(why)),
                };
                Ok(dict_from_strings(fields))
            }
            _ => Err("lang.rename expects (source, line, character, new_name)".to_string()),
        }),
    );
    // `(source, line, character, path)`: `path` is where the source lives, so an
    // import can be followed into the module's file; `nil` for an unsaved one.
    // The answer is `{"path": nil | file, "range": ..}`, `path` nil meaning this
    // same source.
    dict.insert(
        "definition".to_string(),
        Value::NativeFunction(|args| match (args.first(), args.get(1), args.get(2)) {
            (Some(Value::Str(source)), Some(Value::Int(line)), Some(Value::Int(character))) => {
                let path = match args.get(3) {
                    Some(Value::Str(p)) => Some(std::path::PathBuf::from(p.as_str())),
                    _ => None,
                };
                let offset = offset_of(source, (*line).max(0) as usize, (*character).max(0) as usize);
                Ok(match definition_anywhere(source, offset, path.as_deref()) {
                    Some(found) => {
                        let mut fields = HashMap::new();
                        fields.insert(
                            "path".to_string(),
                            match &found.file {
                                Some(file) => Value::Str(file.display().to_string()),
                                None => Value::Nil,
                            },
                        );
                        fields.insert("range".to_string(), range_value(&found.text, &found.span));
                        dict_from_strings(fields)
                    }
                    None => Value::Nil,
                })
            }
            _ => Err("lang.definition expects (source, line, character, [path])".to_string()),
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

/// One identifier as written, with what it is in context. Found by lexing, so
/// it includes names inside f-string holes, which the token stream otherwise
/// hides inside a string token.
struct NameToken {
    name: String,
    span: std::ops::Range<usize>,
    /// After a `.`: an attribute, which needs types to resolve.
    attribute: bool,
    /// For `m.name`, the plain name `m` before the dot and where it is: what
    /// go-to-definition needs to follow `name` into an imported module.
    object: Option<(String, usize)>,
    /// `f(key=..)` or `case P(key=..)`: a keyword, not a use of a variable —
    /// renaming a variable called `key` must not touch it. A `def`'s own
    /// parameter list is the exception: there `n=1` *binds* `n`.
    keyword_arg: bool,
}

impl NameToken {
    fn is_variable(&self) -> bool {
        !self.attribute && !self.keyword_arg
    }
}

fn name_tokens(source: &str) -> Vec<NameToken> {
    let mut out = Vec::new();
    scan_names(source, 0, &mut out);
    out
}

fn scan_names(text: &str, base: usize, out: &mut Vec<NameToken>) {
    use crate::lexer::Token;
    enum Open {
        Paren { params: bool },
        Other,
    }
    let tokens: Vec<(Result<Token, ()>, std::ops::Range<usize>)> =
        Token::lexer(text).spanned().map(|(t, s)| (t.map_err(|_| ()), s)).collect();
    let mut open: Vec<Open> = Vec::new();
    for (i, (token, span)) in tokens.iter().enumerate() {
        match token {
            Ok(Token::LeftParen) => {
                let params = i >= 2
                    && matches!(tokens[i - 1].0, Ok(Token::Identifier(_)))
                    && matches!(tokens[i - 2].0, Ok(Token::KwDef));
                open.push(Open::Paren { params });
            }
            Ok(Token::LeftBracket | Token::LeftBrace) => open.push(Open::Other),
            Ok(Token::RightParen | Token::RightBracket | Token::RightBrace) => {
                open.pop();
            }
            Ok(Token::Identifier(name)) => {
                let followed_by_assign = matches!(tokens.get(i + 1), Some((Ok(Token::Assign), _)));
                let attribute = i > 0 && matches!(tokens[i - 1].0, Ok(Token::Dot));
                let object = match (attribute, i.checked_sub(2).map(|j| &tokens[j])) {
                    (true, Some((Ok(Token::Identifier(obj)), obj_span)))
                        if i < 3 || !matches!(tokens[i - 3].0, Ok(Token::Dot)) =>
                    {
                        Some((obj.clone(), base + obj_span.start))
                    }
                    _ => None,
                };
                out.push(NameToken {
                    name: name.clone(),
                    span: base + span.start..base + span.end,
                    attribute,
                    object,
                    keyword_arg: followed_by_assign
                        && matches!(open.last(), Some(Open::Paren { params: false })),
                });
            }
            Ok(Token::FStringVal(_)) => {
                for hole in fstring_holes(&text[span.clone()]) {
                    let at = span.start + hole.start;
                    scan_names(&text[at..span.start + hole.end], base + at, out);
                }
            }
            _ => {}
        }
    }
}

/// The byte ranges of the `{..}` holes in an f-string's source text, as the
/// parser finds them: `{{` is a literal brace, and braces nest within a hole.
fn fstring_holes(literal: &str) -> Vec<std::ops::Range<usize>> {
    let mut holes = Vec::new();
    let mut chars = literal.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '{' if chars.peek().map(|(_, n)| *n) == Some('{') => {
                chars.next();
            }
            '{' => {
                let mut depth = 1usize;
                for (j, inner) in chars.by_ref() {
                    match inner {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                holes.push(i + 1..j);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    holes
}

/// The name under `offset`, if it is a variable rather than an attribute or a
/// keyword argument.
fn variable_at(tokens: &[NameToken], offset: usize) -> Option<&NameToken> {
    tokens
        .iter()
        .find(|t| t.span.start <= offset && offset <= t.span.end)
        .filter(|t| t.is_variable())
}

/// Where `name`, used at `offset`, is defined, as the range of its name there.
///
/// Resolution follows the language's scoping: the innermost function holding
/// `offset` first — its parameters, then its first binding of the name — and
/// outward through enclosing functions to the module's own definitions. A name
/// a function declares `global` skips that function. `None` for a builtin, or a
/// name bound nowhere this can see.
fn resolve(
    source: &str,
    program: &crate::ast::Program,
    name: &str,
    offset: usize,
) -> Option<std::ops::Range<usize>> {
    // The functions enclosing the use, outermost first.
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
        let is_param = func.params.iter().any(|p| p.name == name)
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

    if let Some(f) = program.functions.iter().find(|f| f.name == name) {
        return Some(name_in(source, &f.span, &f.name));
    }
    if let Some(c) = program.classes.iter().find(|c| c.name == name) {
        return Some(name_in(source, &c.span, &c.name));
    }
    first_binding(source, &program.statements, name)
}

/// The import that bound whatever was defined at `at`, if it was an import.
enum ImportBinding {
    /// `import m`: the name *is* the module.
    Module(String),
    /// `from m import name`.
    From(String, String),
}

/// `at` is where the bound name is written (a definition span from
/// `resolve`), which for `from m import a, b` says which of the names it is.
fn import_binding(source: &str, body: &[crate::ast::Statement], at: usize) -> Option<ImportBinding> {
    use crate::ast::StatementNode as S;
    for stmt in body {
        if !stmt.span.contains(&at) {
            continue;
        }
        match &stmt.node {
            S::Import(module) => return Some(ImportBinding::Module(module.clone())),
            S::ImportFrom { module, names } => {
                let written: String = source[at..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let name = names.iter().find(|n| **n == written)?;
                return Some(ImportBinding::From(module.clone(), name.clone()));
            }
            S::NestedFunction(def) => return import_binding(source, &def.body, at),
            _ => {
                for inner in blocks_of(stmt) {
                    if let Some(found) = import_binding(source, inner, at) {
                        return Some(found);
                    }
                }
            }
        }
    }
    None
}

/// The `.bl` file an `import` of `module` reads, from a file at `path` — or
/// none for a built-in or embedded standard-library module.
fn module_file(module: &str, path: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    if crate::stdlib::NATIVE_MODULES.contains(&module) || crate::stdlib::embedded_source(module).is_some() {
        return None;
    }
    crate::vm::find_module_file(module, path)
}

/// A definition, in this file (`file` is `None`) or another.
struct Found {
    file: Option<std::path::PathBuf>,
    span: std::ops::Range<usize>,
    /// The text `span` indexes into, to turn it into a position.
    text: String,
}

/// `name`, defined at the top level of the module file `file`.
fn in_module(file: std::path::PathBuf, name: Option<&str>) -> Option<Found> {
    let text = std::fs::read_to_string(&file).ok()?;
    let span = match name {
        // The module itself: its first line.
        None => 0..0,
        Some(name) => {
            let program = parse(&text)?;
            resolve(&text, &program, name, 0)?
        }
    };
    Some(Found { file: Some(file), span, text })
}

/// Go-to-definition, following imports into other files. `path` is where
/// `source` lives on disk; without one, only this file is searched.
fn definition_anywhere(source: &str, offset: usize, path: Option<&std::path::Path>) -> Option<Found> {
    let program = parse(source)?;
    let tokens = name_tokens(source);
    let at = tokens.iter().find(|t| t.span.start <= offset && offset <= t.span.end)?;

    // `m.name`, where `m` is a module this file imported.
    if at.attribute {
        let (object, object_at) = at.object.as_ref()?;
        let bound = resolve(source, &program, object, *object_at)?;
        return match import_binding(source, &program.statements, bound.start)
            .or_else(|| {
                program
                    .functions
                    .iter()
                    .chain(program.classes.iter().flat_map(|c| c.methods.iter()))
                    .find_map(|f| import_binding(source, &f.body, bound.start))
            })? {
            ImportBinding::Module(module) => in_module(module_file(&module, path)?, Some(&at.name)),
            ImportBinding::From(..) => None,
        };
    }
    if at.keyword_arg {
        return None;
    }
    let span = resolve(source, &program, &at.name, at.span.start)?;
    let binding = import_binding(source, &program.statements, span.start).or_else(|| {
        program
            .functions
            .iter()
            .chain(program.classes.iter().flat_map(|c| c.methods.iter()))
            .find_map(|f| import_binding(source, &f.body, span.start))
    });
    match binding {
        Some(ImportBinding::Module(module)) => {
            module_file(&module, path).and_then(|file| in_module(file, None))
        }
        Some(ImportBinding::From(module, name)) => {
            module_file(&module, path).and_then(|file| in_module(file, Some(&name)))
        }
        None => None,
    }
    .or(Some(Found { file: None, span, text: source.to_string() }))
}

/// The name under the cursor, its definition, and every use of that same
/// variable — each name token that resolves to the same definition, which is
/// what keeps a same-named variable in another function out of it.
struct References {
    at: std::ops::Range<usize>,
    definition: std::ops::Range<usize>,
    uses: Vec<std::ops::Range<usize>>,
}

fn references(source: &str, offset: usize) -> Option<References> {
    let program = parse(source)?;
    let tokens = name_tokens(source);
    let at = variable_at(&tokens, offset)?;
    let definition = resolve(source, &program, &at.name, at.span.start)?;
    let uses = tokens
        .iter()
        .filter(|t| t.is_variable() && t.name == at.name)
        .filter(|t| resolve(source, &program, &t.name, t.span.start).as_ref() == Some(&definition))
        .map(|t| t.span.clone())
        .collect();
    Some(References { at: at.span.clone(), definition, uses })
}

/// The edits that rename the variable under `offset` to `new_name`, or why not.
///
/// Refuses rather than risking a changed meaning: the new name must be a plain
/// identifier, not a builtin (a use of `len` inside the scope would start
/// meaning the renamed variable), and not a name the file already uses in any
/// scope — conservative, but a rename cannot then capture another variable.
fn rename(source: &str, offset: usize, new_name: &str) -> Result<Vec<std::ops::Range<usize>>, String> {
    use crate::lexer::Token;
    let mut lexed = Token::lexer(new_name).spanned();
    let is_identifier = matches!(lexed.next(), Some((Ok(Token::Identifier(ref n)), _)) if n == new_name)
        && lexed.next().is_none();
    if !is_identifier {
        return Err(format!("'{}' is not a valid name", new_name));
    }
    let found = references(source, offset).ok_or("only a variable, function, or class defined in this file can be renamed")?;
    let tokens = name_tokens(source);
    // Checked before the builtins, so a name the file itself defines — which
    // may also be a builtin it shadows — is refused for the nearer reason.
    if tokens.iter().any(|t| t.is_variable() && t.name == new_name) {
        return Err(format!("'{}' is already used in this file", new_name));
    }
    if crate::names::is_builtin(new_name) {
        return Err(format!("'{}' is a builtin; renaming to it would hide the builtin", new_name));
    }
    // A call passing this name by keyword may mean a parameter being renamed;
    // which function a keyword belongs to is not known here, so do not guess.
    let old = &source[found.at.clone()];
    if tokens.iter().any(|t| t.keyword_arg && t.name == old) {
        return Err(format!(
            "'{}' is passed by keyword somewhere in this file; rename it by hand",
            old
        ));
    }
    Ok(found.uses)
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
        definition_anywhere(source, offset + 1, None).map(|found| position(source, found.span.start))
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

    /// Apply a rename at the `nth` occurrence of `word`, or return why not.
    fn renamed(source: &str, word: &str, nth: usize, to: &str) -> Result<String, String> {
        let offset = source.match_indices(word).nth(nth).unwrap().0;
        let mut ranges = rename(source, offset, to)?;
        ranges.sort_by_key(|r| std::cmp::Reverse(r.start));
        let mut out = source.to_string();
        for r in ranges {
            out.replace_range(r, to);
        }
        Ok(out)
    }

    #[test]
    fn rename_changes_one_variable_everywhere_and_nothing_else() {
        let source = "\
count = 0
def bump(obj) {
    global count
    count += 1
    obj.count = count
    return f\"now {count}, then {count + 1}\"
}
def other() {
    count = 99
    return count
}
print(bump(nil), count)
";
        assert_eq!(
            renamed(source, "count", 0, "total").unwrap(),
            "\
total = 0
def bump(obj) {
    global total
    total += 1
    obj.count = total
    return f\"now {total}, then {total + 1}\"
}
def other() {
    count = 99
    return count
}
print(bump(nil), total)
"
        );
        // From a use inside a function (occurrence 4; 3 is the attribute
        // `obj.count`, which is refused), the same result.
        assert_eq!(renamed(source, "count", 4, "total"), renamed(source, "count", 0, "total"));
        assert!(renamed(source, "count", 3, "total").is_err());
        // `other`'s own local is a different variable.
        let local = renamed(source, "count", 7, "n").unwrap();
        assert!(local.contains("    n = 99\n    return n\n"), "{}", local);
        assert!(local.starts_with("count = 0\n"), "{}", local);
    }

    #[test]
    fn rename_refuses_what_it_cannot_do_safely() {
        let source = "\
def area(width, height=1) {
    return width * height
}
size = area(2, height=3)
limit = 5
";
        // A keyword argument names the parameter at a call site.
        assert!(renamed(source, "height", 0, "tall").unwrap_err().contains("by keyword"));
        // Without one, a parameter renames — its default included.
        assert_eq!(
            renamed(source, "width", 0, "w").unwrap(),
            source.replace("(width,", "(w,").replace("width *", "w *")
        );
        assert!(renamed(source, "size", 0, "limit").unwrap_err().contains("already used"));
        assert!(renamed(source, "size", 0, "len").unwrap_err().contains("builtin"));
        assert!(renamed(source, "size", 0, "2x").unwrap_err().contains("not a valid name"));
        assert!(renamed(source, "size", 0, "if").unwrap_err().contains("not a valid name"));
        // A builtin itself has no definition here to rename.
        assert!(renamed("print(1)\n", "print", 0, "p").unwrap_err().contains("defined in this file"));
    }

    #[test]
    fn references_include_the_definition_and_every_use() {
        let source = "x = 1\ndef f() {\n    return x + len([x])\n}\nprint(f\"{x}\", x)\n";
        let found = references(source, 0).unwrap();
        let at: Vec<(usize, usize)> = found.uses.iter().map(|r| position(source, r.start)).collect();
        assert_eq!(at, vec![(0, 0), (2, 11), (2, 20), (4, 9), (4, 14)]);
        assert_eq!(found.definition, 0..1);
    }

    #[test]
    fn go_to_definition_follows_imports_into_other_files() {
        let dir = std::env::temp_dir().join("blaze_lang_cross_file");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("shapes.bl"),
            "UNIT = 1\nclass Square {\n    size = 1\n}\ndef area(s) {\n    return s * s\n}\n",
        )
        .unwrap();
        let main = dir.join("main.bl");
        let source = "import shapes\nfrom shapes import area, Square\nimport collections\n\
print(shapes.area(2), area(3), Square(), shapes.UNIT, shapes.missing, collections.Counter)\n";
        std::fs::write(&main, source).unwrap();

        let at = |word: &str, nth: usize| {
            let offset = source.match_indices(word).nth(nth).unwrap().0 + 1;
            definition_anywhere(source, offset, Some(&main)).map(|found| {
                let file = found.file.map(|f| f.file_name().unwrap().to_string_lossy().into_owned());
                (file, position(&found.text, found.span.start))
            })
        };
        let shapes = Some("shapes.bl".to_string());
        // `module.name`: into the module, to the name's own definition.
        assert_eq!(at("area", 1), Some((shapes.clone(), (4, 4))));
        assert_eq!(at("UNIT", 0), Some((shapes.clone(), (0, 0))));
        // A `from` import: through the import, to the definition.
        assert_eq!(at("area", 2), Some((shapes.clone(), (4, 4))));
        assert_eq!(at("Square", 1), Some((shapes.clone(), (1, 6))));
        // The module's own name: the top of its file.
        assert_eq!(at("shapes", 3), Some((shapes.clone(), (0, 0))));
        // No such member, and a standard-library module, have nowhere to go.
        assert_eq!(at("missing", 0), None);
        assert_eq!(at("Counter", 0), None);
        // Without a path, only this file is searched: the import itself.
        assert_eq!(
            definition_anywhere(source, source.find("area(3)").unwrap(), None)
                .map(|f| (f.file.is_none(), position(&f.text, f.span.start))),
            Some((true, (1, 19)))
        );
        let _ = std::fs::remove_dir_all(&dir);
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
