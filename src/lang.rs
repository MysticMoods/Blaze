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
use std::collections::{HashMap, HashSet};

pub fn load() -> Value {
    let mut dict = HashMap::new();
    dict.insert(
        "check".to_string(),
        Value::NativeFunction(|args| match args.first() {
            Some(Value::Str(source)) => {
                let target = match args.get(1) {
                    Some(Value::Str(t)) if !t.is_empty() => Some(t.as_str()),
                    _ => None,
                };
                Ok(Value::new_list(
                    check_for_target(source, target)
                        .iter()
                        .map(|d| d.to_value(source))
                        .collect(),
                ))
            }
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
                    Err(why) => fields.insert("error".to_string(), Value::Str(crate::text::Text::from(why))),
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
                                Some(file) => Value::Str(crate::text::Text::from(file.display().to_string())),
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
    dict.insert(
        "completions".to_string(),
        Value::NativeFunction(|args| match (args.first(), args.get(1), args.get(2)) {
            (Some(Value::Str(source)), Some(Value::Int(line)), Some(Value::Int(character))) => {
                let path = match args.get(3) {
                    Some(Value::Str(p)) => Some(std::path::PathBuf::from(p.as_str())),
                    _ => None,
                };
                let target = match args.get(4) {
                    Some(Value::Str(t)) if !t.is_empty() => Some(t.as_str()),
                    _ => None,
                };
                let offset = offset_of(source, (*line).max(0) as usize, (*character).max(0) as usize);
                let items = completions_for_target(source, offset, path.as_deref(), target);
                let list: Vec<Value> = items.into_iter().map(|item| item.to_value()).collect();
                Ok(Value::new_list(list))
            }
            _ => Err("lang.completions expects (source, line, character, [path, [target]])".to_string()),
        }),
    );
    dict.insert(
        "hover".to_string(),
        Value::NativeFunction(|args| match (args.first(), args.get(1), args.get(2)) {
            (Some(Value::Str(source)), Some(Value::Int(line)), Some(Value::Int(character))) => {
                let path = match args.get(3) {
                    Some(Value::Str(p)) => Some(std::path::PathBuf::from(p.as_str())),
                    _ => None,
                };
                let offset = offset_of(source, (*line).max(0) as usize, (*character).max(0) as usize);
                Ok(match hover(source, offset, path.as_deref()) {
                    Some((span, markdown)) => {
                        let mut contents = HashMap::new();
                        contents.insert(
                            "kind".to_string(),
                            Value::Str(crate::text::Text::from("markdown")),
                        );
                        contents.insert(
                            "value".to_string(),
                            Value::Str(crate::text::Text::from(markdown)),
                        );
                        let mut fields = HashMap::new();
                        fields.insert("contents".to_string(), dict_from_strings(contents));
                        fields.insert("range".to_string(), range_value(source, &span));
                        dict_from_strings(fields)
                    }
                    None => Value::Nil,
                })
            }
            _ => Err("lang.hover expects (source, line, character, [path])".to_string()),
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
                let attribute = i > 0 && matches!(tokens[i - 1].0, Ok(Token::Dot | Token::QuestionDot));
                let object = match (attribute, i.checked_sub(2).map(|j| &tokens[j])) {
                    (true, Some((Ok(Token::Identifier(obj)), obj_span)))
                        if i < 3 || !matches!(tokens[i - 3].0, Ok(Token::Dot | Token::QuestionDot)) =>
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
            || func.vararg.as_ref().is_some_and(|(v, _)| v == name)
            || func.kwarg.as_deref() == Some(name);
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
    if let Some(s) = program.structs.iter().find(|s| s.name == name) {
        return Some(name_in(source, &s.span, &s.name));
    }
    if let Some(e) = program.enums.iter().find(|e| e.name == name) {
        return Some(name_in(source, &e.span, &e.name));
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

/// The identifier starting at byte `at`.
fn word_at(source: &str, at: usize) -> String {
    source[at..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect()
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
            // `import a, b` is several imports sharing one span, so the word
            // written at `at` says which; an alias leads back to its module.
            S::Import { module, name } if *name == word_at(source, at) => {
                return Some(ImportBinding::Module(module.clone()))
            }
            S::Import { .. } => {}
            S::ImportFrom { module, names, members } => {
                let written = word_at(source, at);
                let i = names.iter().position(|n| *n == written)?;
                return Some(ImportBinding::From(module.clone(), members[i].clone()));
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
            S::Import { name: bound, .. } => bound == name,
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
    if !crate::lexer::invalid_spans(source).is_empty()
        || crate::lexer::check_syntax_limits(source).is_err()
    {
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
        fields.insert("name".to_string(), Value::Str(crate::text::Text::from(self.name.clone())));
        fields.insert("kind".to_string(), Value::Str(crate::text::Text::from(self.kind.to_string())));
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
    for s in &program.structs {
        let mut children: Vec<Symbol> = s.methods.iter().map(|m| function(m, "method")).collect();
        children.sort_by_key(|c| c.span.start);
        out.push(Symbol {
            name: s.name.clone(),
            kind: "class",
            name_span: name_in(source, &s.span, &s.name),
            span: s.span.clone(),
            children,
        });
    }
    for e in &program.enums {
        out.push(Symbol {
            name: e.name.clone(),
            kind: "class",
            name_span: name_in(source, &e.span, &e.name),
            span: e.span.clone(),
            children: Vec::new(),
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
        fields.insert("severity".to_string(), Value::Str(crate::text::Text::from(self.severity.to_string())));
        fields.insert("message".to_string(), Value::Str(crate::text::Text::from(self.message.clone())));
        dict_from_strings(fields)
    }
}

/// Everything `blaze run` would object to, in the order it would object.
///
/// Stops early where `blaze run` does: invalid input is reported alone, since
/// parsing a stream with characters missing produces errors about text the
/// author never wrote; a parse failure leaves nothing to type-check.
#[cfg(test)]
fn check(source: &str) -> Vec<Diagnostic> {
    check_for_target(source, None)
}

fn check_for_target(source: &str, target: Option<&str>) -> Vec<Diagnostic> {
    let invalid = crate::lexer::invalid_spans(source);
    if !invalid.is_empty() {
        return invalid
            .into_iter()
            .map(|span| Diagnostic {
                message: match crate::lexer::describe_invalid(&source[span.clone()]) {
                    d if d.starts_with("unrecognized ") => format!("unrecognized input {}", &d["unrecognized ".len()..]),
                    d => d,
                },
                span,
                severity: "error",
            })
            .collect();
    }

    if let Err((span, message)) = crate::lexer::check_syntax_limits(source) {
        return vec![Diagnostic {
            message,
            span,
            severity: "error",
        }];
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

    let normalized = target.map(|t| t.trim().to_ascii_lowercase());
    let file_mode = detect_check_mode(source, &program);
    let mode = match normalized.as_deref() {
        Some("rp2040" | "pico" | "rp2350" | "avr-arduino" | "x86_64-kernel" | "riscv64-kernel") => {
            crate::typechecker::CheckMode::Freestanding
        }
        Some("wasm32") => {
            if file_mode == crate::typechecker::CheckMode::Freestanding {
                crate::typechecker::CheckMode::Freestanding
            } else {
                crate::typechecker::CheckMode::Strict
            }
        }
        _ => file_mode,
    };

    let mut out = Vec::new();
    match mode {
        crate::typechecker::CheckMode::Advisory => {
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
        }
        strict_or_freestanding => {
            if let Err(errors) =
                crate::typechecker::check_program_with_mode(&program, strict_or_freestanding)
            {
                for error in errors {
                    out.push(Diagnostic {
                        span: error.span.unwrap_or(0..0),
                        severity: "error",
                        message: error.message,
                    });
                }
            }
        }
    }

    match normalized.as_deref() {
        Some("native" | "host") => {
            let cg_mode = if mode == crate::typechecker::CheckMode::Freestanding {
                crate::codegen::CodegenMode::Freestanding
            } else {
                crate::codegen::CodegenMode::Hosted
            };
            for bad in crate::codegen::unsupported_constructs_for_mode(&program, cg_mode) {
                out.push(Diagnostic {
                    span: bad.span.unwrap_or(0..0),
                    severity: "error",
                    message: format!("native AOT target does not support: {}", bad.what),
                });
            }
        }
        Some("wasm32") => {
            const HOST_ONLY: &[&str] = &["os", "sys", "sqlite", "aio", "http", "subprocess", "ffi", "tkinter"];
            check_target_imports(&program, "wasm32", HOST_ONLY, &mut out);
        }
        Some("rp2040" | "pico" | "rp2350") => {
            const HOST_AND_WEB: &[&str] = &["os", "sys", "sqlite", "aio", "http", "web", "subprocess", "ffi", "tkinter"];
            check_target_imports(&program, "rp2040", HOST_AND_WEB, &mut out);
        }
        _ => {}
    }

    out
}

fn check_target_imports(
    program: &crate::ast::Program,
    target_name: &str,
    disallowed: &[&str],
    out: &mut Vec<Diagnostic>,
) {
    for stmt in &program.statements {
        let mod_name = match &stmt.node {
            crate::ast::StatementNode::Import { module: m, .. } => Some(m.as_str()),
            crate::ast::StatementNode::ImportFrom { module, .. } => Some(module.as_str()),
            _ => None,
        };
        if let Some(m) = mod_name {
            if disallowed.contains(&m) {
                out.push(Diagnostic {
                    span: stmt.span.clone(),
                    severity: "warning",
                    message: format!("module '{m}' is not available on target '{target_name}'"),
                });
            }
        }
    }
}

fn detect_check_mode(source: &str, program: &crate::ast::Program) -> crate::typechecker::CheckMode {
    let has_dec = |name: &str| {
        program.functions.iter().any(|f| {
            f.decorators.iter().any(|d| match d {
                crate::ast::Expr::Variable(v) => v == name,
                crate::ast::Expr::Call { callee, .. } => {
                    matches!(&**callee, crate::ast::Expr::Variable(v) if v == name)
                }
                _ => false,
            })
        })
    };
    if source.lines().any(|l| l.trim() == "# @freestanding")
        || has_dec("section")
        || has_dec("interrupt")
        || !program.externs.is_empty()
        || program.functions.iter().any(|f| {
            f.decorators.iter().any(|d| matches!(d, crate::ast::Expr::Call { callee, .. } if matches!(&**callee, crate::ast::Expr::Variable(v) if v == "section" || v == "interrupt")))
        })
    {
        return crate::typechecker::CheckMode::Freestanding;
    }
    if source.lines().any(|l| l.trim() == "# @strict") || has_dec("wasm_export") || has_dec("strict") {
        return crate::typechecker::CheckMode::Strict;
    }
    crate::typechecker::CheckMode::Advisory
}

pub fn hover(
    source: &str,
    offset: usize,
    path: Option<&std::path::Path>,
) -> Option<(std::ops::Range<usize>, String)> {
    let program = parse(source)?;
    let tokens = name_tokens(source);
    let at = tokens
        .iter()
        .find(|t| t.span.start <= offset && offset <= t.span.end)?;

    if at.attribute {
        if let Some((obj, obj_at)) = at.object.as_ref() {
            if obj == "web" {
                if let Some(wb) = crate::wasm::lookup_web_binding(&at.name) {
                    let ps: Vec<String> = wb
                        .param_types
                        .iter()
                        .enumerate()
                        .map(|(i, t)| {
                            let ts = match t {
                                crate::wasm::BlazeTypeTag::Str => "str",
                                crate::wasm::BlazeTypeTag::I32 => "i32",
                            };
                            format!("arg{}: {}", i, ts)
                        })
                        .collect();
                    let ret = match wb.return_tag {
                        Some(crate::wasm::BlazeTypeTag::Str) => "str",
                        Some(crate::wasm::BlazeTypeTag::I32) => "i32",
                        None => "nil",
                    };
                    return Some((
                        at.span.clone(),
                        format!("```blaze\ndef web.{}({}) -> {}\n```", wb.name, ps.join(", "), ret),
                    ));
                }
            }
            if let Some(bound) = resolve(source, &program, obj, *obj_at) {
                let binding = import_binding(source, &program.statements, bound.start).or_else(|| {
                    program
                        .functions
                        .iter()
                        .chain(program.classes.iter().flat_map(|c| c.methods.iter()))
                        .find_map(|f| import_binding(source, &f.body, bound.start))
                });
                if let Some(ImportBinding::Module(module)) = binding {
                    if let Some(mfile) = module_file(&module, path) {
                        if let Ok(mtext) = std::fs::read_to_string(&mfile) {
                            if let Some(mprog) = parse(&mtext) {
                                if let Some(md) = describe_symbol_in_program(&mprog, &at.name, offset) {
                                    return Some((at.span.clone(), md));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(md) = describe_symbol_in_program(&program, &at.name, offset) {
        return Some((at.span.clone(), md));
    }

    // Check cross-file `from module import name` definitions.
    if let Some(found) = definition_anywhere(source, offset, path) {
        if found.file.is_some() {
            if let Some(mprog) = parse(&found.text) {
                if let Some(md) = describe_symbol_in_program(&mprog, &at.name, found.span.start) {
                    return Some((at.span.clone(), md));
                }
            }
        }
    }
    None
}

fn describe_symbol_in_program(
    program: &crate::ast::Program,
    name: &str,
    offset: usize,
) -> Option<String> {
    if let Some(f) = program.functions.iter().find(|f| f.name == name) {
        return Some(format_func_hover(f));
    }
    if let Some(s) = program.structs.iter().find(|s| s.name == name) {
        let fields: Vec<String> = s
            .fields
            .iter()
            .map(|(fnm, fty)| format!("    {}: {}", fnm, fty.render()))
            .collect();
        let body = if fields.is_empty() {
            String::new()
        } else {
            format!("\n{}\n", fields.join("\n"))
        };
        return Some(format!("```blaze\nstruct {} {{{}}}\n```", s.name, body));
    }
    if let Some(e) = program.enums.iter().find(|e| e.name == name) {
        let vars: Vec<String> = e
            .variants
            .iter()
            .map(|(v, ts)| {
                if ts.is_empty() {
                    format!("    {v}")
                } else {
                    let pt: Vec<String> = ts.iter().map(|t| t.render()).collect();
                    format!("    {v}({})", pt.join(", "))
                }
            })
            .collect();
        return Some(format!("```blaze\nenum {} {{\n{}\n}}\n```", e.name, vars.join("\n")));
    }
    if let Some(c) = program.classes.iter().find(|c| c.name == name) {
        let bases = if c.extends.is_empty() {
            String::new()
        } else {
            format!(" extends {}", c.extends.join(", "))
        };
        return Some(format!("```blaze\nclass {}{}\n```", c.name, bases));
    }
    if let Some(g) = program.globals.iter().find(|g| g.name == name) {
        let kw = if g.is_const {
            "const"
        } else if g.is_mut {
            "static mut"
        } else {
            "static"
        };
        return Some(format!("```blaze\n{kw} {}: {}\n```", g.name, g.ty.render()));
    }
    if let Some(ext) = program.externs.iter().find(|e| e.name == name) {
        let ps: Vec<String> = ext
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.ty.render()))
            .collect();
        let ret = ext
            .return_type
            .as_ref()
            .map(|t| format!(" -> {}", t.render()))
            .unwrap_or_default();
        return Some(format!("```blaze\nextern def {}({}){}\n```", ext.name, ps.join(", "), ret));
    }

    // Parameters / annotated locals inside enclosing function.
    let mut candidates: Vec<&crate::ast::FunctionDef> = program.functions.iter().collect();
    candidates.extend(program.classes.iter().flat_map(|c| c.methods.iter()));
    candidates.extend(program.structs.iter().flat_map(|s| s.methods.iter()));
    while let Some(inside) = candidates.iter().copied().find(|f| f.span.contains(&offset)) {
        if let Some(p) = inside.params.iter().find(|p| p.name == name) {
            return Some(format!("```blaze\n(parameter) {}: {}\n```", p.name, p.ty.render()));
        }
        if let Some(ty) = find_assigned_type(&inside.body, name) {
            return Some(format!("```blaze\n(local) {}: {}\n```", name, ty));
        }
        candidates = nested_functions(&inside.body);
    }
    if let Some(ty) = find_assigned_type(&program.statements, name) {
        return Some(format!("```blaze\n(variable) {}: {}\n```", name, ty));
    }
    None
}

fn format_func_hover(f: &crate::ast::FunctionDef) -> String {
    let prefix = if f.is_async { "async def" } else { "def" };
    let ps: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            if matches!(p.ty, crate::ast::BlazeType::Any) {
                p.name.clone()
            } else {
                format!("{}: {}", p.name, p.ty.render())
            }
        })
        .collect();
    let ret = f
        .return_type
        .as_ref()
        .map(|t| format!(" -> {}", t.render()))
        .unwrap_or_default();
    let doc = match f.body.first().map(|s| &s.node) {
        Some(crate::ast::StatementNode::ExprStatement(crate::ast::Expr::String(d))) => {
            format!("\n\n{}", d.trim())
        }
        _ => String::new(),
    };
    format!("```blaze\n{} {}({}){}\n```{}", prefix, f.name, ps.join(", "), ret, doc)
}

fn find_assigned_type(body: &[crate::ast::Statement], name: &str) -> Option<String> {
    for stmt in body {
        if let crate::ast::StatementNode::Assignment { names, types, values, .. } = &stmt.node {
            for (idx, n) in names.iter().enumerate() {
                if n == name {
                    if let Some(Some(t)) = types.get(idx) {
                        return Some(t.render());
                    }
                    if let Some(v) = values.get(idx) {
                        return Some(match v {
                            crate::ast::Expr::Int(_) | crate::ast::Expr::BigInt(_) => "int".to_string(),
                            crate::ast::Expr::Float(_) => "float".to_string(),
                            crate::ast::Expr::String(_) => "str".to_string(),
                            crate::ast::Expr::Bytes(_) => "bytes".to_string(),
                            crate::ast::Expr::Bool(_) => "bool".to_string(),
                            crate::ast::Expr::Nil => "nil".to_string(),
                            crate::ast::Expr::List(_) => "list".to_string(),
                            crate::ast::Expr::Dict(_, ) => "dict".to_string(),
                            crate::ast::Expr::Call { callee, .. } => {
                                if let crate::ast::Expr::Variable(cn) = &**callee {
                                    cn.clone()
                                } else {
                                    "any".to_string()
                                }
                            }
                            crate::ast::Expr::Instantiate { class_name, .. } => class_name.clone(),
                            _ => "any".to_string(),
                        });
                    }
                }
            }
        }
        for inner in blocks_of(stmt) {
            if let Some(t) = find_assigned_type(inner, name) {
                return Some(t);
            }
        }
    }
    None
}

/// A byte offset as a 0-based (line, UTF-16 character) pair.
pub fn position(source: &str, offset: usize) -> (usize, usize) {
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

// LSP CompletionItemKind numbers
const KIND_METHOD: usize = 2;
const KIND_FUNCTION: usize = 3;
const KIND_FIELD: usize = 5;
const KIND_VARIABLE: usize = 6;
const KIND_CLASS: usize = 7;
const KIND_MODULE: usize = 9;
const KIND_KEYWORD: usize = 14;
const KIND_CONSTANT: usize = 21;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: usize,
    pub detail: Option<String>,
}

impl CompletionItem {
    fn to_value(&self) -> Value {
        let mut fields = HashMap::new();
        fields.insert("label".to_string(), Value::Str(crate::text::Text::from(self.label.clone())));
        fields.insert("kind".to_string(), Value::Int(self.kind as i64));
        if let Some(detail) = &self.detail {
            fields.insert("detail".to_string(), Value::Str(crate::text::Text::from(detail.clone())));
            if detail == "auto-import module" {
                let mut pos = HashMap::new();
                pos.insert("line".to_string(), Value::Int(0));
                pos.insert("character".to_string(), Value::Int(0));
                let mut range = HashMap::new();
                range.insert("start".to_string(), dict_from_strings(pos.clone()));
                range.insert("end".to_string(), dict_from_strings(pos));
                let mut edit = HashMap::new();
                edit.insert("range".to_string(), dict_from_strings(range));
                edit.insert(
                    "newText".to_string(),
                    Value::Str(crate::text::Text::from(format!("import {}\n", self.label))),
                );
                fields.insert(
                    "additionalTextEdits".to_string(),
                    Value::new_list(vec![dict_from_strings(edit)]),
                );
            }
        }
        dict_from_strings(fields)
    }
}

fn is_inside_comment_or_string(source: &str, offset: usize) -> bool {
    // A complete literal is found by the lexer, so a cursor on the second
    // line of a triple-quoted string counts. Inside an f-string, a hole left
    // open before the cursor is code, and completes.
    use logos::Logos;
    for (token, span) in crate::lexer::Token::lexer(source).spanned() {
        if span.start >= offset {
            break;
        }
        if offset < span.end {
            return match token {
                Ok(crate::lexer::Token::StringVal(_)) | Ok(crate::lexer::Token::BytesVal(_)) => true,
                Ok(crate::lexer::Token::FStringVal(_)) => {
                    let before = &source[span.start..offset];
                    before.matches('{').count() <= before.matches('}').count()
                }
                _ => false,
            };
        }
    }
    // A literal still being typed is not a token yet; judge by its line.
    let line_start = source[..offset].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_before = &source[line_start..offset];

    let mut in_single = false;
    let mut in_double = false;
    let mut prev = '\0';
    for c in line_before.chars() {
        if c == '#' && !in_single && !in_double {
            return true;
        }
        if c == '\'' && prev != '\\' && !in_double {
            in_single = !in_single;
        } else if c == '"' && prev != '\\' && !in_single {
            in_double = !in_double;
        }
        prev = c;
    }
    (in_single || in_double) && !line_before.contains('{')
}

fn program_at(source: &str, offset: usize) -> Option<crate::ast::Program> {
    if let Some(p) = parse(source) {
        return Some(p);
    }
    if offset <= source.len() {
        let mut dummy = String::with_capacity(source.len() + 8);
        dummy.push_str(&source[..offset]);
        dummy.push_str("_dummy_");
        dummy.push_str(&source[offset..]);
        if let Some(p) = parse(&dummy) {
            return Some(p);
        }
    }
    let line_start = source[..offset].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = source[offset..].find('\n').map(|i| offset + i).unwrap_or(source.len());
    let mut replaced = String::with_capacity(source.len() + 10);
    replaced.push_str(&source[..line_start]);
    replaced.push_str("# dummy\n");
    if line_end < source.len() {
        replaced.push_str(&source[line_end + 1..]);
    }
    parse(&replaced)
}

fn find_instantiated_class(
    program: &crate::ast::Program,
    var_name: &str,
    offset: usize,
) -> Option<String> {
    let mut candidates: Vec<&crate::ast::FunctionDef> = program.functions.iter().collect();
    candidates.extend(program.classes.iter().flat_map(|c| c.methods.iter()));
    while let Some(inside) = candidates.iter().copied().find(|f| f.span.contains(&offset)) {
        if let Some(c) = scan_instantiated_class(&inside.body, var_name) {
            return Some(c);
        }
        candidates = nested_functions(&inside.body);
    }
    scan_instantiated_class(&program.statements, var_name)
}

fn scan_instantiated_class(body: &[crate::ast::Statement], var_name: &str) -> Option<String> {
    for stmt in body {
        if let crate::ast::StatementNode::Assignment { names, values, .. } = &stmt.node {
            if names.contains(&var_name.to_string()) && values.len() == 1 {
                if let crate::ast::Expr::Call { callee, .. } = &values[0] {
                    if let crate::ast::Expr::Variable(c) = &**callee {
                        return Some(c.clone());
                    }
                }
            }
        }
        for inner in blocks_of(stmt) {
            if let Some(c) = scan_instantiated_class(inner, var_name) {
                return Some(c);
            }
        }
    }
    None
}

fn add_class_members(
    class: &crate::ast::ClassDef,
    program: &crate::ast::Program,
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<String>,
) {
    for method in &class.methods {
        if seen.insert(method.name.clone()) {
            items.push(CompletionItem {
                label: method.name.clone(),
                kind: KIND_METHOD,
                detail: Some(format!("method {}(...)", method.name)),
            });
        }
    }
    for stmt in &class.fields {
        if let crate::ast::StatementNode::Assignment { names, .. } = &stmt.node {
            for name in names {
                if seen.insert(name.clone()) {
                    items.push(CompletionItem {
                        label: name.clone(),
                        kind: KIND_FIELD,
                        detail: Some(format!("field {}", name)),
                    });
                }
            }
        }
    }
    for method in &class.methods {
        scan_self_fields(&method.body, items, seen);
    }
    for base_name in &class.extends {
        let head = base_name.split('.').next().unwrap_or(base_name);
        if let Some(base) = program.classes.iter().find(|c| c.name == head) {
            add_class_members(base, program, items, seen);
        }
    }
}

fn struct_members(s: &crate::ast::StructDef) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    for (fname, fty) in &s.fields {
        items.push(CompletionItem {
            label: fname.clone(),
            kind: KIND_FIELD,
            detail: Some(format!("field {}: {}", fname, fty.render())),
        });
    }
    for m in &s.methods {
        items.push(CompletionItem {
            label: m.name.clone(),
            kind: KIND_METHOD,
            detail: Some(format!("method {}(...)", m.name)),
        });
    }
    items.sort_by(|a, b| a.label.cmp(&b.label));
    items
}

fn scan_self_fields(
    body: &[crate::ast::Statement],
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<String>,
) {
    for stmt in body {
        if let crate::ast::StatementNode::SetProperty { obj, property, .. } = &stmt.node {
            if matches!(obj, crate::ast::Expr::Variable(n) if n == "self")
                && seen.insert(property.clone())
            {
                items.push(CompletionItem {
                    label: property.clone(),
                    kind: KIND_FIELD,
                    detail: Some(format!("field {}", property)),
                });
            }
        }
        for inner in blocks_of(stmt) {
            scan_self_fields(inner, items, seen);
        }
    }
}

fn module_exports(module: &str, path: Option<&std::path::Path>) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if crate::stdlib::NATIVE_MODULES.contains(&module) {
        if let Some(Value::Dict(dict)) = crate::stdlib::load_module(module) {
            for (k, v) in dict.borrow().iter() {
                if let crate::instructions::Key::Str(name) = k {
                    if seen.insert(name.to_string()) {
                        let (kind, detail) = match v {
                            Value::NativeFunction(_) | Value::Function(_) | Value::NativeVm(..) => {
                                (KIND_FUNCTION, Some(format!("{}.{}(...)", module, name)))
                            }
                            Value::Class(..) => {
                                (KIND_CLASS, Some(format!("class {}.{}", module, name)))
                            }
                            _ => (KIND_VARIABLE, Some(format!("{}.{}", module, name))),
                        };
                        items.push(CompletionItem { label: name.to_string(), kind, detail });
                    }
                }
            }
        }
    }
    if let Some(src) = crate::stdlib::embedded_source(module) {
        if let Some(prog) = parse(src) {
            add_program_exports(&prog, module, &mut items, &mut seen);
        }
    }
    if let Some(file) = module_file(module, path) {
        if let Ok(src) = std::fs::read_to_string(&file) {
            if let Some(prog) = parse(&src) {
                add_program_exports(&prog, module, &mut items, &mut seen);
            }
        }
    }

    items.sort_by(|a, b| a.label.cmp(&b.label));
    items
}

fn add_program_exports(
    program: &crate::ast::Program,
    module: &str,
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<String>,
) {
    for func in &program.functions {
        if seen.insert(func.name.clone()) {
            items.push(CompletionItem {
                label: func.name.clone(),
                kind: KIND_FUNCTION,
                detail: Some(format!("def {}.{}(...)", module, func.name)),
            });
        }
    }
    for class in &program.classes {
        if seen.insert(class.name.clone()) {
            items.push(CompletionItem {
                label: class.name.clone(),
                kind: KIND_CLASS,
                detail: Some(format!("class {}.{}", module, class.name)),
            });
        }
    }
    let mut vars = HashSet::new();
    crate::names::bind_all(&program.statements, &mut vars);
    for v in vars {
        if seen.insert(v.clone()) {
            items.push(CompletionItem {
                label: v.clone(),
                kind: KIND_VARIABLE,
                detail: Some(format!("{}.{}", module, v)),
            });
        }
    }
}

pub fn completions(
    source: &str,
    offset: usize,
    path: Option<&std::path::Path>,
) -> Vec<CompletionItem> {
    completions_for_target(source, offset, path, None)
}

pub fn completions_for_target(
    source: &str,
    offset: usize,
    path: Option<&std::path::Path>,
    target: Option<&str>,
) -> Vec<CompletionItem> {
    // A name holding `#` is one the implementation made up -- a hoisted
    // `lambda#0`, a `for#12` loop temporary -- and no program can type it.
    let mut items = completions_including_hidden(source, offset, path, target);
    items.retain(|item| !item.label.contains('#'));
    items
}

fn completions_including_hidden(
    source: &str,
    offset: usize,
    path: Option<&std::path::Path>,
    target: Option<&str>,
) -> Vec<CompletionItem> {
    let offset = offset.min(source.len());
    let before = &source[..offset];

    if is_inside_comment_or_string(source, offset) {
        return Vec::new();
    }

    let prefix_len = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .count();
    let prefix_start = offset - prefix_len;
    let before_prefix = &source[..prefix_start];
    let trimmed_before = before_prefix.trim_end_matches([' ', '\t']);

    // Check if after a dot: `receiver.` or `receiver.prefix`
    if trimmed_before.ends_with('.') && !trimmed_before.ends_with("..") {
        // `user?.` completes like `user.`.
        let before_dot = trimmed_before[..trimmed_before.len() - 1]
            .strip_suffix('?')
            .unwrap_or(&trimmed_before[..trimmed_before.len() - 1])
            .trim_end_matches([' ', '\t']);
        let receiver_chars = before_dot
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
            .collect::<String>();
        let receiver: String = receiver_chars.chars().rev().collect();
        if !receiver.is_empty() {
            let program = program_at(source, offset);
            if receiver == "self" {
                if let Some(ref program) = program {
                    if let Some(class) = program.classes.iter().find(|c| c.span.start <= offset && offset <= c.span.end) {
                        let mut items = Vec::new();
                        let mut seen = HashSet::new();
                        add_class_members(class, program, &mut items, &mut seen);
                        items.sort_by(|a, b| a.label.cmp(&b.label));
                        return items;
                    }
                }
            }
            if let Some(ref program) = program {
                if let Some(e) = program.enums.iter().find(|e| e.name == receiver) {
                    return e
                        .variants
                        .iter()
                        .map(|(v, _)| CompletionItem {
                            label: v.clone(),
                            kind: KIND_CONSTANT,
                            detail: Some(format!("variant {}.{}", e.name, v)),
                        })
                        .collect();
                }
                if let Some(s) = program.structs.iter().find(|s| s.name == receiver) {
                    return struct_members(s);
                }
                if let Some(class) = program.classes.iter().find(|c| c.name == receiver) {
                    let mut items = Vec::new();
                    let mut seen = HashSet::new();
                    add_class_members(class, program, &mut items, &mut seen);
                    items.sort_by(|a, b| a.label.cmp(&b.label));
                    return items;
                }
                if let Some(class_name) = find_instantiated_class(program, &receiver, offset) {
                    if let Some(s) = program.structs.iter().find(|s| s.name == class_name) {
                        return struct_members(s);
                    }
                    if let Some(class) = program.classes.iter().find(|c| c.name == class_name) {
                        let mut items = Vec::new();
                        let mut seen = HashSet::new();
                        add_class_members(class, program, &mut items, &mut seen);
                        items.sort_by(|a, b| a.label.cmp(&b.label));
                        return items;
                    }
                }
            }
            // Check if receiver is a module
            let is_module = program.as_ref().is_some_and(|p| {
                p.statements.iter().any(|s| match &s.node {
                    crate::ast::StatementNode::Import { name, .. } => name == &receiver,
                    crate::ast::StatementNode::ImportFrom { names, .. } => names.contains(&receiver),
                    _ => false,
                })
            }) || crate::stdlib::NATIVE_MODULES.contains(&receiver.as_str())
               || crate::stdlib::EMBEDDED_MODULES.contains(&receiver.as_str());

            if is_module {
                return module_exports(&receiver, path);
            }
            return Vec::new();
        }
    }

    // Check if on an import line: `import ` or `from <mod> import `
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_before_prefix = source[line_start..prefix_start].trim();
    if line_before_prefix.starts_with("from ") && line_before_prefix.contains(" import") {
        let parts: Vec<&str> = line_before_prefix.split_whitespace().collect();
        if parts.len() >= 3 && parts[0] == "from" && parts[2] == "import" {
            let mod_name = parts[1];
            return module_exports(mod_name, path);
        }
    }
    if line_before_prefix.starts_with("import") {
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for m in crate::stdlib::NATIVE_MODULES {
            if seen.insert(m.to_string()) {
                items.push(CompletionItem {
                    label: m.to_string(),
                    kind: KIND_MODULE,
                    detail: Some("standard library module".to_string()),
                });
            }
        }
        for m in crate::stdlib::EMBEDDED_MODULES {
            if seen.insert(m.to_string()) {
                items.push(CompletionItem {
                    label: m.to_string(),
                    kind: KIND_MODULE,
                    detail: Some("standard library module".to_string()),
                });
            }
        }
        if let Some(path) = path {
            if let Some(dir) = path.parent() {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        if let Some(name) = entry.file_name().to_str() {
                            if name.ends_with(".bl") && name != path.file_name().and_then(|f| f.to_str()).unwrap_or("") {
                                let mod_name = &name[..name.len() - 3];
                                if seen.insert(mod_name.to_string()) {
                                    items.push(CompletionItem {
                                        label: mod_name.to_string(),
                                        kind: KIND_MODULE,
                                        detail: Some(format!("file {}.bl", mod_name)),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        items.sort_by(|a, b| a.label.cmp(&b.label));
        return items;
    }

    // General scope completion
    let mut map: HashMap<String, CompletionItem> = HashMap::new();
    let program = program_at(source, offset);
    if let Some(ref program) = program {
        let mut chain: Vec<&crate::ast::FunctionDef> = Vec::new();
        let mut candidates: Vec<&crate::ast::FunctionDef> = program.functions.iter().collect();
        candidates.extend(program.classes.iter().flat_map(|c| c.methods.iter()));
        while let Some(inside) = candidates.iter().copied().find(|f| f.span.contains(&offset)) {
            chain.push(inside);
            candidates = nested_functions(&inside.body);
        }

        for func in chain.iter().rev() {
            for p in &func.params {
                map.entry(p.name.clone()).or_insert_with(|| CompletionItem {
                    label: p.name.clone(),
                    kind: KIND_VARIABLE,
                    detail: Some("parameter".to_string()),
                });
            }
            if let Some((vararg, _)) = &func.vararg {
                map.entry(vararg.clone()).or_insert_with(|| CompletionItem {
                    label: vararg.clone(),
                    kind: KIND_VARIABLE,
                    detail: Some("parameter".to_string()),
                });
            }
            let mut locals = HashSet::new();
            crate::names::bind_all(&func.body, &mut locals);
            for name in locals {
                map.entry(name.clone()).or_insert_with(|| CompletionItem {
                    label: name,
                    kind: KIND_VARIABLE,
                    detail: Some("local variable".to_string()),
                });
            }
            for nested in nested_functions(&func.body) {
                map.entry(nested.name.clone()).or_insert_with(|| CompletionItem {
                    label: nested.name.clone(),
                    kind: KIND_FUNCTION,
                    detail: Some(format!("def {}(...)", nested.name)),
                });
            }
        }

        for f in &program.functions {
            map.entry(f.name.clone()).or_insert_with(|| CompletionItem {
                label: f.name.clone(),
                kind: KIND_FUNCTION,
                detail: Some(format!("def {}(...)", f.name)),
            });
        }
        for c in &program.classes {
            map.entry(c.name.clone()).or_insert_with(|| CompletionItem {
                label: c.name.clone(),
                kind: KIND_CLASS,
                detail: Some(format!("class {}", c.name)),
            });
        }
        for s in &program.structs {
            map.entry(s.name.clone()).or_insert_with(|| CompletionItem {
                label: s.name.clone(),
                kind: KIND_CLASS,
                detail: Some(format!("struct {}", s.name)),
            });
        }
        for e in &program.enums {
            map.entry(e.name.clone()).or_insert_with(|| CompletionItem {
                label: e.name.clone(),
                kind: KIND_CLASS,
                detail: Some(format!("enum {}", e.name)),
            });
        }
        for g in &program.globals {
            map.entry(g.name.clone()).or_insert_with(|| CompletionItem {
                label: g.name.clone(),
                kind: KIND_CONSTANT,
                detail: Some(format!("global {}", g.ty.render())),
            });
        }
        let mut globals = HashSet::new();
        crate::names::bind_all(&program.statements, &mut globals);
        for name in globals {
            map.entry(name.clone()).or_insert_with(|| CompletionItem {
                label: name,
                kind: KIND_VARIABLE,
                detail: Some("module variable".to_string()),
            });
        }
        for stmt in &program.statements {
            match &stmt.node {
                crate::ast::StatementNode::Import { module, name } => {
                    map.entry(name.clone()).or_insert_with(|| CompletionItem {
                        label: name.clone(),
                        kind: KIND_MODULE,
                        detail: Some(format!("module {}", module)),
                    });
                }
                crate::ast::StatementNode::ImportFrom { module, names, .. } => {
                    for n in names {
                        map.entry(n.clone()).or_insert_with(|| CompletionItem {
                            label: n.clone(),
                            kind: KIND_VARIABLE,
                            detail: Some(format!("from {} import {}", module, n)),
                        });
                    }
                }
                _ => {}
            }
        }
    } else {
        use crate::lexer::Token;
        let tokens: Vec<Token> = Token::lexer(source).filter_map(|t| t.ok()).collect();
        for (i, t) in tokens.iter().enumerate() {
            match t {
                Token::KwDef => {
                    if let Some(Token::Identifier(name)) = tokens.get(i + 1) {
                        map.entry(name.clone()).or_insert_with(|| CompletionItem {
                            label: name.clone(),
                            kind: KIND_FUNCTION,
                            detail: Some(format!("def {}(...)", name)),
                        });
                    }
                }
                Token::KwClass => {
                    if let Some(Token::Identifier(name)) = tokens.get(i + 1) {
                        map.entry(name.clone()).or_insert_with(|| CompletionItem {
                            label: name.clone(),
                            kind: KIND_CLASS,
                            detail: Some(format!("class {}", name)),
                        });
                    }
                }
                Token::KwImport => {
                    if let Some(Token::Identifier(name)) = tokens.get(i + 1) {
                        map.entry(name.clone()).or_insert_with(|| CompletionItem {
                            label: name.clone(),
                            kind: KIND_MODULE,
                            detail: Some(format!("module {}", name)),
                        });
                    }
                }
                Token::Identifier(name) => {
                    map.entry(name.clone()).or_insert_with(|| CompletionItem {
                        label: name.clone(),
                        kind: KIND_VARIABLE,
                        detail: None,
                    });
                }
                _ => {}
            }
        }
    }

    const TYPE_NAMES: &[&str] = &["int", "str", "float", "bool", "list", "dict", "set", "tuple", "bytes"];
    crate::names::for_each_builtin(|b| {
        if !map.contains_key(b) {
            let (kind, detail) = if TYPE_NAMES.contains(&b) {
                (KIND_CLASS, "builtin type")
            } else {
                (KIND_FUNCTION, "builtin function")
            };
            map.insert(
                b.to_string(),
                CompletionItem {
                    label: b.to_string(),
                    kind,
                    detail: Some(detail.to_string()),
                },
            );
        }
    });

    for (c, detail) in &[("true", "bool"), ("false", "bool"), ("nil", "nil")] {
        map.entry(c.to_string()).or_insert_with(|| CompletionItem {
            label: c.to_string(),
            kind: KIND_CONSTANT,
            detail: Some(detail.to_string()),
        });
    }

    const KEYWORDS: &[&str] = &[
        "def", "class", "if", "else", "elif", "while", "return", "yield", "import", "from",
        "for", "in", "try", "catch", "finally", "throw", "match", "case", "async", "await",
        "global", "nonlocal", "break", "continue", "assert", "with", "as", "del", "is",
        "not", "and", "or", "super",
    ];
    for &kw in KEYWORDS {
        map.entry(kw.to_string()).or_insert_with(|| CompletionItem {
            label: kw.to_string(),
            kind: KIND_KEYWORD,
            detail: Some("keyword".to_string()),
        });
    }

    // Auto-import completions for stdlib modules not yet imported in this file.
    for m in crate::stdlib::NATIVE_MODULES
        .iter()
        .chain(crate::stdlib::EMBEDDED_MODULES.iter())
    {
        map.entry((*m).to_string()).or_insert_with(|| CompletionItem {
            label: (*m).to_string(),
            kind: KIND_MODULE,
            detail: Some("auto-import module".to_string()),
        });
    }

    match target.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("rp2040" | "pico" | "rp2350") => {
            for (label, kind, detail) in [
                ("volatile_read", KIND_FUNCTION, "rp2040 MMIO register read"),
                ("volatile_write", KIND_FUNCTION, "rp2040 MMIO register write"),
                ("u8", KIND_CLASS, "unsigned 8-bit integer"),
                ("u16", KIND_CLASS, "unsigned 16-bit integer"),
                ("u32", KIND_CLASS, "unsigned 32-bit integer"),
                ("i32", KIND_CLASS, "signed 32-bit integer"),
            ] {
                map.entry(label.to_string()).or_insert_with(|| CompletionItem {
                    label: label.to_string(),
                    kind,
                    detail: Some(detail.to_string()),
                });
            }
        }
        Some("wasm32") => {
            for (label, kind, detail) in [
                ("web", KIND_MODULE, "WASM32 browser Canvas/DOM/WebSocket API"),
                ("i32", KIND_CLASS, "32-bit WASM integer"),
                ("i64", KIND_CLASS, "64-bit WASM integer"),
                ("f32", KIND_CLASS, "32-bit WASM float"),
                ("f64", KIND_CLASS, "64-bit WASM float"),
            ] {
                map.entry(label.to_string()).or_insert_with(|| CompletionItem {
                    label: label.to_string(),
                    kind,
                    detail: Some(detail.to_string()),
                });
            }
        }
        Some("native" | "host") => {
            for (label, kind, detail) in [
                ("aio", KIND_MODULE, "Native async I/O & poll(2) channels"),
                ("sqlite", KIND_MODULE, "Native SQLite database bindings"),
                ("ffi", KIND_MODULE, "C shared-library FFI bindings"),
            ] {
                map.entry(label.to_string()).or_insert_with(|| CompletionItem {
                    label: label.to_string(),
                    kind,
                    detail: Some(detail.to_string()),
                });
            }
        }
        _ => {}
    }

    let mut items: Vec<CompletionItem> = map.into_values().collect();
    items.sort_by(|a, b| a.label.cmp(&b.label));
    items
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
    fn go_to_definition_follows_an_import_alias() {
        let dir = std::env::temp_dir().join("blaze_lang_import_alias");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("geo.bl"), "def area(s) {\n    return s * s\n}\nPI = 3\n").unwrap();
        let main = dir.join("main.bl");
        // Two modules in one `import`, so the right one must be told apart.
        let source = "import json, geo as g\nfrom geo import area as size, PI\nprint(g.area(2), size(3), PI)\n";
        std::fs::write(&main, source).unwrap();
        let at = |word: &str, nth: usize| {
            let offset = source.match_indices(word).nth(nth).unwrap().0 + 1;
            definition_anywhere(source, offset, Some(&main)).map(|found| {
                let file = found.file.map(|f| f.file_name().unwrap().to_string_lossy().into_owned());
                (file, position(&found.text, found.span.start))
            })
        };
        let geo = Some("geo.bl".to_string());
        // `g.area`: the alias leads to the module.
        assert_eq!(at("area", 1), Some((geo.clone(), (0, 4))));
        // `size(3)`: the alias leads to the member it renames.
        assert_eq!(at("size", 1), Some((geo.clone(), (0, 4))));
        assert_eq!(at("PI", 1), Some((geo.clone(), (3, 0))));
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

    #[test]
    fn no_completions_inside_any_string_literal() {
        let source = "total = 1\nnote = \"\"\"first line\nsecond to\"\"\"\nmsg = f'{to'\n";
        let inside_triple = source.find("second to").unwrap() + "second to".len();
        assert!(completions(source, inside_triple, None).is_empty());
        // An open hole in an f-string is code, so it completes.
        let in_hole = source.find("{to").unwrap() + "{to".len();
        assert!(completions(source, in_hole, None).iter().any(|c| c.label == "total"));
    }

    #[test]
    fn completions_in_scope_and_after_dot() {
        let source = "\
import math

class Point {
    def init(self, x, y) {
        self.x = x
        self.y = y
    }
    def distance(self) {
        return math.sqrt(self.x * self.x + self.y * self.y)
    }
}

p = Point(1, 2)
";
        let offset = source.find("return math.").unwrap();
        let items = completions(source, offset, None);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"self"));
        assert!(labels.contains(&"Point"));
        assert!(labels.contains(&"p"));
        assert!(labels.contains(&"math"));
        assert!(labels.contains(&"print"));
        assert!(labels.contains(&"return"));

        let offset = source.find("sqrt(").unwrap();
        let items = completions(source, offset, None);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"sqrt"));
        assert!(labels.contains(&"sin"));
        assert!(labels.contains(&"pi"));
        assert!(!labels.contains(&"self"));

        let offset = source.find("self.x *").unwrap() + 5;
        let items = completions(source, offset, None);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"x"));
        assert!(labels.contains(&"y"));
        assert!(labels.contains(&"distance"));
        assert!(labels.contains(&"init"));

        let items = completions("import ", 7, None);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"math"));
        assert!(labels.contains(&"sys"));
        assert!(labels.contains(&"collections"));

        let items = completions("x = 1 # some comment", 15, None);
        assert!(items.is_empty());
    }

    #[test]
    fn target_aware_check_and_completions() {
        let script = "import os\ndef f(x) { return [x] }\n";
        assert!(check_for_target(script, Some("vm")).is_empty());
        let rp = check_for_target(script, Some("rp2040"));
        assert!(!rp.is_empty());
        assert!(rp.iter().any(|d| d.message.contains("rp2040") || d.message.contains("list") || d.message.contains("type")));

        let items = completions_for_target("", 0, None, Some("rp2040"));
        assert!(items.iter().any(|i| i.label == "volatile_read"));
    }
}
