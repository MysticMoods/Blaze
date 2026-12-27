// Every combinator closure here returns chumsky's `Simple<Token>` as its
// error, which clippy measures as large. That is the library's error type, not
// a choice made here, and boxing it would mean wrapping every closure in the
// grammar -- so the lint is off for this file alone, where it only ever
// repeated itself once per grammar rule and buried any warning that mattered.
#![allow(clippy::result_large_err)]

use chumsky::prelude::*;
use crate::lexer::Token;
use crate::ast::{
    BlazeType, ClassDef, EnumDef, Expr, ExternFn, FunctionDef, GlobalDecl, Param, Pattern,
    Program, Statement, StatementNode, StructDef,
};

/// Turn an integer literal's text into an expression, at whatever precision it
/// needs.
///
/// A literal that fits in an `i64` becomes `Expr::Int`; anything larger becomes
/// `Expr::BigInt`, carrying the value in decimal so the compiler need not know
/// about radix prefixes. The lexer deliberately does not do this: it would have
/// to reject an over-large literal, which is what it used to do.
fn int_literal(text: &str) -> Expr {
    let (digits, radix) = match text.get(..2).map(str::to_ascii_lowercase).as_deref() {
        Some("0x") => (&text[2..], 32),
        Some("0b") => (&text[2..], 2),
        Some("0o") => (&text[2..], 8),
        _ => (text, 10),
    };
    let radix = if radix == 32 { 16 } else { radix };
    if let Ok(n) = i64::from_str_radix(digits, radix) {
        return Expr::Int(n);
    }
    match num_bigint::BigInt::parse_bytes(digits.as_bytes(), radix) {
        Some(n) => Expr::BigInt(n.to_string()),
        // Unreachable for text the lexer produced, which is always valid digits
        // in its radix; `0` keeps the parser total rather than panicking.
        None => Expr::Int(0),
    }
}

/// Split an f-string body into literal runs and `{...}` holes, then build the
/// concatenation it stands for: `f"a{x}b"` becomes `"a" + str(x) + "b"`.
///
/// `{{` and `}}` are literal braces. Each hole is lexed and parsed as a full
/// expression, which is why this runs at parse time rather than during parser
/// construction.
/// Split an f-string hole into its expression, `!` conversion, and `:` spec.
///
/// Only a `!` or `:` outside every bracket and string counts, so `{d[1:2]}`,
/// `{f(a, {1: 2})}`, and `{a != b}` are expressions whole; `!=` is never a
/// conversion.
fn split_hole(source: &str) -> (&str, Option<&str>, Option<&str>) {
    let bytes = source.as_bytes();
    let mut depth = 0i32;
    // The quote that opened the string being skipped, if any.
    let mut in_string: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(quote) = in_string {
            match b {
                b'\\' => i += 1,
                _ if b == quote => in_string = None,
                _ => {}
            }
        } else {
            match b {
                b'"' | b'\'' => in_string = Some(b),
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'!' if depth == 0 && bytes.get(i + 1) != Some(&b'=') => {
                    let rest = &source[i + 1..];
                    return match rest.split_once(':') {
                        Some((conversion, spec)) => (&source[..i], Some(conversion), Some(spec)),
                        None => (&source[..i], Some(rest), None),
                    };
                }
                b':' if depth == 0 => return (&source[..i], None, Some(&source[i + 1..])),
                _ => {}
            }
        }
        i += 1;
    }
    (source, None, None)
}

fn build_interpolation(raw: &str, span: std::ops::Range<usize>) -> Result<Expr, Simple<Token>> {
    use chumsky::Stream;
    use logos::Logos;

    let mut parts: Vec<Expr> = Vec::new();
    let mut literal = String::new();
    let mut chars = raw.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                literal.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                literal.push('}');
            }
            '}' => {
                return Err(Simple::custom(
                    span,
                    "unmatched '}' in interpolated string (write '}}' for a literal brace)",
                ))
            }
            '{' => {
                // Collect the hole, tracking nesting so `{d["k"]}` and dict
                // literals inside a hole survive.
                let mut depth = 1usize;
                let mut source = String::new();
                for inner in chars.by_ref() {
                    match inner {
                        '{' => {
                            depth += 1;
                            source.push(inner);
                        }
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            source.push(inner);
                        }
                        _ => source.push(inner),
                    }
                }
                if depth != 0 {
                    return Err(Simple::custom(span, "unterminated '{' in interpolated string"));
                }
                if source.trim().is_empty() {
                    return Err(Simple::custom(span, "empty '{}' in interpolated string"));
                }

                if !literal.is_empty() {
                    parts.push(Expr::String(std::mem::take(&mut literal)));
                }

                // `{value!r:>10}`: the expression, then an optional
                // conversion, then an optional format spec, as in Python.
                // Only the expression is lexed: `!` and a spec are not tokens.
                let (expression, conversion, spec) = split_hole(&source);
                // `{x=}`: Python's debugging form -- the expression's own text,
                // then its value, by `repr` unless a conversion or spec is given.
                let trimmed = expression.trim_end();
                let self_documenting = trimmed.ends_with('=')
                    && !["==", "!=", "<=", ">="].iter().any(|op| trimmed.ends_with(op));
                let (expression, conversion) = if self_documenting {
                    parts.push(Expr::String(expression.to_string()));
                    let expression = &trimmed[..trimmed.len() - 1];
                    (expression, conversion.or(if spec.is_none() { Some("r") } else { None }))
                } else {
                    (expression, conversion)
                };
                if expression.trim().is_empty() {
                    return Err(Simple::custom(span, "empty expression in interpolated string"));
                }
                if !crate::lexer::invalid_spans(expression).is_empty() {
                    return Err(Simple::custom(
                        span,
                        format!("invalid input in interpolated string: {{{}}}", source.trim()),
                    ));
                }
                if let Err((_, msg)) = crate::lexer::check_syntax_limits(expression) {
                    return Err(Simple::custom(span, msg));
                }
                let tokens = Token::lexer(expression)
                    .spanned()
                    .filter_map(|(t, s)| t.ok().map(|tok| (tok, s)));
                let stream = Stream::from_iter(expression.len()..expression.len(), tokens);
                let parsed = expression_parser()
                    .then_ignore(end())
                    .parse(stream)
                    .map_err(|_| {
                        Simple::custom(
                            span.clone(),
                            format!("invalid expression in interpolated string: {{{}}}", source.trim()),
                        )
                    })?;
                let call = |name: &str, arguments: Vec<Expr>| Expr::Call {
                    callee: Box::new(Expr::Variable(name.to_string())),
                    arguments,
                    keywords: Vec::new(),
                };
                let converted = match conversion.map(str::trim) {
                    None => parsed,
                    Some("r") | Some("a") => call("repr", vec![parsed]),
                    Some("s") => call("str", vec![parsed]),
                    Some(other) => {
                        return Err(Simple::custom(
                            span,
                            format!("unknown conversion '!{}' in interpolated string (use !r or !s)", other),
                        ))
                    }
                };
                parts.push(match spec {
                    // The spec is itself interpolated, so `{x:{width}}` works.
                    Some(spec) => call(
                        crate::callbacks::FSTRING_FORMAT,
                        vec![converted, build_interpolation(spec, span.clone())?],
                    ),
                    // Interpolation always stringifies, so `f"{1}"` is "1".
                    None if conversion.is_some() => converted,
                    None => call("str", vec![converted]),
                });
            }
            _ => literal.push(c),
        }
    }

    if !literal.is_empty() {
        parts.push(Expr::String(literal));
    }

    // Fold into left-associative `+`. An empty f-string is just "".
    Ok(parts
        .into_iter()
        .reduce(|acc, next| Expr::BinaryOp {
            left: Box::new(acc),
            operator: crate::ast::Operator::Add,
            right: Box::new(next),
        })
        .unwrap_or_else(|| Expr::String(String::new())))
}

/// The target of a `for`: one name, or several to destructure each element
/// into -- `for k, v in d.items()`, optionally parenthesised as
/// `for (k, v) in ...`, as Python allows.
fn loop_targets() -> impl Parser<Token, Vec<crate::ast::Target>, Error = Simple<Token>> + Clone {
    use crate::ast::Target;
    let list = recursive(|list| {
        let one = select! { Token::Identifier(s) => s }.map(Target::Name).or(list
            .delimited_by(just(Token::LeftParen), just(Token::RightParen))
            .map(Target::Tuple));
        one.separated_by(just(Token::Comma)).at_least(1)
    });
    // `for (a, b) in ..` is `for a, b in ..`: a group around the whole list
    // adds nothing.
    list.map(|mut targets: Vec<Target>| match targets.as_slice() {
        [Target::Tuple(_)] => match targets.pop() {
            Some(Target::Tuple(inner)) => inner,
            _ => unreachable!("matched above"),
        },
        _ => targets,
    })
}

/// The statements that destructure `source` into `targets`, for a desugared
/// `for` loop: one assignment per level, a nested group going through a
/// hidden name of its own (`for#<offset>#<n>`) and then its own assignment.
/// `name = value`, built by a desugaring.
fn assign(name: &str, value: Expr, span: &std::ops::Range<usize>) -> Statement {
    Statement {
        node: StatementNode::Assignment {
            names: vec![name.to_string()],
            types: vec![None],
            values: vec![value],
            star: None,
        },
        span: span.clone(),
    }
}

/// Several statements where the grammar has room for one. Blaze scopes by
/// function, not by block, so the `if true` wrapper changes nothing.
fn group(body: Vec<Statement>) -> StatementNode {
    StatementNode::IfBlock { condition: Expr::Bool(true), body, else_body: None }
}

/// Make every `break` that belongs to the loop being built clear `flag` first.
/// A nested loop's breaks are its own, and a nested `def` or class cannot
/// break out of anything, so neither is entered.
fn flag_breaks(body: &mut [Statement], flag: &str) {
    for stmt in body {
        match &mut stmt.node {
            StatementNode::Break => {
                let span = stmt.span.clone();
                stmt.node = group(vec![
                    assign(flag, Expr::Bool(false), &span),
                    Statement { node: StatementNode::Break, span },
                ]);
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                flag_breaks(body, flag);
                if let Some(other) = else_body {
                    flag_breaks(other, flag);
                }
            }
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                flag_breaks(try_body, flag);
                for clause in catches {
                    flag_breaks(&mut clause.body, flag);
                }
                if let Some(body) = finally_body {
                    flag_breaks(body, flag);
                }
            }
            StatementNode::WithBlock { body, .. } => flag_breaks(body, flag),
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    flag_breaks(&mut arm.body, flag);
                }
            }
            _ => {}
        }
    }
}

/// A loop with an `else`, which runs only when the loop was not left by
/// `break`: a hidden flag, cleared by each of the loop's breaks, then tested.
/// Desugared here so that no later pass has a new kind of block to walk.
fn loop_with_else(
    kind: &str,
    mut make_loop: impl FnMut(Vec<Statement>) -> StatementNode,
    mut body: Vec<Statement>,
    else_body: Vec<Statement>,
    span: &std::ops::Range<usize>,
) -> StatementNode {
    let flag = format!("{}#else#{}", kind, span.start);
    flag_breaks(&mut body, &flag);
    group(vec![
        assign(&flag, Expr::Bool(true), span),
        Statement { node: make_loop(body), span: span.clone() },
        Statement {
            node: StatementNode::IfBlock {
                condition: Expr::Variable(flag),
                body: else_body,
                else_body: None,
            },
            span: span.clone(),
        },
    ])
}

pub(crate) fn destructure(
    targets: Vec<crate::ast::Target>,
    source: String,
    span: &std::ops::Range<usize>,
    next: &mut usize,
) -> Vec<Statement> {
    use crate::ast::Target;
    let mut names = Vec::with_capacity(targets.len());
    let mut nested = Vec::new();
    for target in targets {
        match target {
            Target::Name(name) => names.push(name),
            Target::Tuple(inner) => {
                let hidden = format!("for#{}#{}", span.start, next);
                *next += 1;
                names.push(hidden.clone());
                nested.push((inner, hidden));
            }
        }
    }
    let mut out = vec![Statement {
        node: StatementNode::Assignment {
            types: vec![None; names.len()],
            names,
            values: vec![Expr::Variable(source)],
            star: None,
        },
        span: span.clone(),
    }];
    for (inner, hidden) in nested {
        out.extend(destructure(inner, hidden, span, next));
    }
    out
}

/// A comprehension's `variable` and `unpack` from its target list.
fn comprehension_targets(targets: Vec<crate::ast::Target>) -> (String, Vec<crate::ast::Target>) {
    use crate::ast::Target;
    let first = Target::names(&targets).into_iter().next().unwrap_or_default();
    match targets.as_slice() {
        [Target::Name(_)] => (first, Vec::new()),
        _ => (first, targets),
    }
}

/// An assignment's targets as parsed: each name, and whether it was starred.
type StarTargets = Vec<(bool, String)>;

/// The name `a..b` calls `range` by. It holds a `#`, which starts a comment,
/// so no program can rebind it; `VM::new` registers it beside `range`.
pub const RANGE_BUILTIN: &str = "range#builtin";
/// What `(*a, b)` and `{*a, b}` call on the list their items build, and what
/// `{**a, "k": v}` calls on its parts -- under names no program can rebind.
pub const TUPLE_BUILTIN: &str = "tuple#builtin";
pub const SET_BUILTIN: &str = "set#builtin";
pub const LIST_BUILTIN: &str = "list#builtin";
pub const DICT_BUILTIN: &str = "dict#builtin";
/// Lazily flattens an iterable of iterables; see `comprehension`.
pub const CHAIN_BUILTIN: &str = "chain#builtin";
pub const DICT_MERGE: &str = "dict#merge";

/// What follows `for` in a comprehension: the targets, the iterable, and
/// the optional `if`.
type CompClause = ((Vec<crate::ast::Target>, Expr), Option<Expr>);

/// A comprehension from its clauses. One `for` is one `Expr::Comprehension`.
/// Several -- `[x for row in m for x in row]` -- become generators flattened by
/// `chain#builtin`, each inner one built inside the outer's loop, so a later
/// clause sees the earlier clauses' variables and is evaluated per element, as
/// in Python: `list(chain((x for x in row) for row in m))`. A dict's entries
/// travel as `(key, value)` pairs.
fn comprehension(kind: crate::ast::CompKind, element: Expr, value: Option<Expr>, mut clauses: Vec<CompClause>) -> Expr {
    use crate::ast::CompKind;
    let last = clauses.pop().expect("a comprehension has at least one clause");
    if clauses.is_empty() {
        return single_comprehension(kind, element, value, last);
    }
    let hidden_call = |name: &str, argument: Expr| Expr::Call {
        callee: Box::new(Expr::Variable(name.to_string())),
        arguments: vec![argument],
        keywords: vec![],
    };
    let element = match value {
        Some(value) => Expr::Tuple(vec![element, value]),
        None => element,
    };
    let mut flat = single_comprehension(CompKind::Generator, element, None, last);
    while let Some(clause) = clauses.pop() {
        flat = hidden_call(CHAIN_BUILTIN, single_comprehension(CompKind::Generator, flat, None, clause));
    }
    match kind {
        CompKind::Generator => flat,
        CompKind::List => hidden_call(LIST_BUILTIN, flat),
        CompKind::Set => hidden_call(SET_BUILTIN, flat),
        CompKind::Dict => hidden_call(DICT_BUILTIN, flat),
    }
}

fn single_comprehension(kind: crate::ast::CompKind, element: Expr, value: Option<Expr>, clause: CompClause) -> Expr {
    let ((targets, iterable), condition) = clause;
    let (variable, unpack) = comprehension_targets(targets);
    Expr::Comprehension {
        kind,
        element: Box::new(element),
        value: value.map(Box::new),
        variable,
        unpack,
        iterable: Box::new(iterable),
        condition: condition.map(Box::new),
    }
}

fn has_spread(items: &[Expr]) -> bool {
    items.iter().any(|e| matches!(e, Expr::Spread { .. }))
}

/// `builtin([items])`: a literal holding `*xs`, built as a list and converted.
fn spread_literal(builtin: &str, items: Vec<Expr>) -> Expr {
    Expr::Call {
        callee: Box::new(Expr::Variable(builtin.to_string())),
        arguments: vec![Expr::List(items)],
        keywords: vec![],
    }
}

/// A dict literal's entries, where a `**d` arrives as `(Spread, Nil)`. With
/// none it is an ordinary literal; otherwise each run of pairs becomes a dict
/// literal and the parts are merged left to right, so a later key wins as it
/// does in Python.
fn dict_literal_of(entries: Vec<(Expr, Expr)>) -> Expr {
    if !entries.iter().any(|(k, _)| matches!(k, Expr::Spread { .. })) {
        return Expr::Dict(entries);
    }
    let mut parts = Vec::new();
    let mut run = Vec::new();
    for (key, value) in entries {
        match key {
            Expr::Spread { value: mapping, .. } => {
                if !run.is_empty() {
                    parts.push(Expr::Dict(std::mem::take(&mut run)));
                }
                parts.push(*mapping);
            }
            key => run.push((key, value)),
        }
    }
    if !run.is_empty() {
        parts.push(Expr::Dict(run));
    }
    Expr::Call {
        callee: Box::new(Expr::Variable(DICT_MERGE.to_string())),
        arguments: parts,
        keywords: vec![],
    }
}

/// The expression grammar, standalone so that string interpolation can re-parse
/// the contents of `{...}` holes without going through `statement_parser`.
pub fn expression_parser() -> impl Parser<Token, Expr, Error = Simple<Token>> + Clone {
    recursive(|expr| {
        let trailing_dot_float = filter_map(|span, tok: Token| match tok {
            Token::IntVal(text)
                if !text.starts_with("0x")
                    && !text.starts_with("0X")
                    && !text.starts_with("0b")
                    && !text.starts_with("0B")
                    && !text.starts_with("0o")
                    && !text.starts_with("0O") =>
            {
                Ok(text)
            }
            other => Err(Simple::expected_input_found(span, Vec::new(), Some(other))),
        })
            .then_ignore(just(Token::Dot))
            .then_ignore(
                filter(|t: &Token| matches!(t, Token::Identifier(_)) || t.keyword_name().is_some())
                    .not()
                    .rewind()
                    .ignored()
                    .or(end()),
            )
            .try_map(|text, span| {
                format!("{text}.")
                    .parse::<f64>()
                    .map(Expr::Float)
                    .map_err(|_| Simple::custom(span, format!("invalid float literal '{text}.'")))
            });
        let value = trailing_dot_float.or(select! {
            Token::IntVal(text) => int_literal(&text),
            Token::FloatVal(s) => Expr::Float(s.parse::<f64>().unwrap()),
            Token::StringVal(s) => Expr::String(s),
            Token::BytesVal(b) => Expr::Bytes(b),
            Token::Identifier(s) => Expr::Variable(s),
            Token::KwNil => Expr::Nil,
            Token::KwTrue => Expr::Bool(true),
            Token::KwFalse => Expr::Bool(false),
        });
        
        // The `for x in it [if cond]...` tail shared by every comprehension
        // form, one or more times, each `for` with any number of `if`s (joined
        // with `and`, which is what Python's several `if`s mean). Parsed as a
        // unit so each literal only has to try it once.
        let comp_clause = just(Token::KwFor)
            .ignore_then(loop_targets())
            .then_ignore(just(Token::KwIn))
            .then(expr.clone())
            .then(just(Token::KwIf).ignore_then(expr.clone()).repeated())
            .map(|(head, conditions)| {
                let condition = conditions.into_iter().reduce(|a, b| Expr::BinaryOp {
                    left: Box::new(a),
                    operator: crate::ast::Operator::And,
                    right: Box::new(b),
                });
                (head, condition)
            })
            .repeated()
            .at_least(1)
            .boxed();

        // An element of a list, tuple, or set literal: an expression, or `*xs`
        // spreading one in.
        let item = just(Token::Multiply)
            .ignore_then(expr.clone())
            .map(|e| Expr::Spread { value: Box::new(e), map: false })
            .or(expr.clone())
            .boxed();

        // Every bracketed form parses its first element exactly once and then
        // decides what it is from what follows: `for` makes a comprehension, a
        // comma or the closing bracket a literal, `:` a dict entry. Trying
        // "comprehension, else literal" as two alternatives parsed the element
        // twice, at every level of nesting -- so the time to parse doubled with
        // each bracket, and 25 nested parentheses took minutes.
        #[derive(Clone)]
        enum Tail<T> {
            Comp(Vec<CompClause>),
            // The remaining elements, and whether a trailing comma followed.
            More(Vec<T>, bool),
        }
        let more = |element: chumsky::BoxedParser<'static, Token, Expr, Simple<Token>>| {
            just(Token::Comma)
                .ignore_then(element)
                .repeated()
                .then(just(Token::Comma).or_not())
                .map(|(rest, trailing)| (rest, trailing.is_some()))
        };
        let seq_tail = comp_clause
            .clone()
            .map(Tail::Comp)
            .or(more(item.clone()).map(|(rest, trailing)| Tail::More(rest, trailing)))
            .boxed();
        let no_spread_in_comprehension = |head: &Expr, span: std::ops::Range<usize>| {
            if matches!(head, Expr::Spread { .. }) {
                Err(Simple::custom(span, "iterable unpacking cannot be used in a comprehension"))
            } else {
                Ok(())
            }
        };

        // `[value; count]`, the same as `[value] * count`.
        let repeat = just(Token::Semicolon).ignore_then(expr.clone()).map(Err);
        let list_expr = item
            .clone()
            .then(repeat.or(seq_tail.clone().map(Ok)))
            .or_not()
            .delimited_by(just(Token::LeftBracket), just(Token::RightBracket))
            .try_map(move |contents, span| match contents {
                None => Ok(Expr::List(Vec::new())),
                Some((head, Err(count))) => Ok(Expr::BinaryOp {
                    left: Box::new(Expr::List(vec![head])),
                    operator: crate::ast::Operator::Mul,
                    right: Box::new(count),
                }),
                Some((head, Ok(Tail::Comp(clause)))) => {
                    no_spread_in_comprehension(&head, span)?;
                    Ok(comprehension(crate::ast::CompKind::List, head, None, clause))
                }
                Some((head, Ok(Tail::More(rest, _)))) => {
                    Ok(Expr::List(std::iter::once(head).chain(rest).collect()))
                }
            });

        // `{}` is the empty dict, as in Python -- there is no empty set
        // literal. A `**d` can only start a dict; anything else is parsed once
        // and is a dict key if a `:` follows it, a set element otherwise.
        let dict_entry = just(Token::Power)
            .ignore_then(expr.clone())
            .map(|e| (Expr::Spread { value: Box::new(e), map: true }, Expr::Nil))
            .or(expr.clone().then_ignore(just(Token::Colon)).then(expr.clone()));
        let dict_rest = just(Token::Comma)
            .ignore_then(dict_entry)
            .repeated()
            .then_ignore(just(Token::Comma).or_not());
        #[derive(Clone)]
        enum Brace {
            Pair(Expr, Tail<(Expr, Expr)>),
            Item(Tail<Expr>),
        }
        let pair_tail = comp_clause
            .clone()
            .map(Tail::Comp)
            .or(dict_rest.clone().map(|rest| Tail::More(rest, false)));
        let dict_spread_first = just(Token::Power)
            .ignore_then(expr.clone())
            .then(dict_rest)
            .map(|(first, rest)| {
                let first = (Expr::Spread { value: Box::new(first), map: true }, Expr::Nil);
                dict_literal_of(std::iter::once(first).chain(rest).collect())
            });
        let brace_body = item
            .clone()
            .then(
                just(Token::Colon)
                    .ignore_then(expr.clone())
                    .then(pair_tail)
                    .map(|(value, tail)| Brace::Pair(value, tail))
                    .or(seq_tail.clone().map(Brace::Item)),
            )
            .try_map(move |(head, body), span| match body {
                Brace::Pair(..) if matches!(head, Expr::Spread { .. }) => {
                    Err(Simple::custom(span, "a dict key cannot be unpacked with `*`"))
                }
                Brace::Pair(value, Tail::Comp(clause)) => {
                    Ok(comprehension(crate::ast::CompKind::Dict, head, Some(value), clause))
                }
                Brace::Pair(value, Tail::More(rest, _)) => {
                    Ok(dict_literal_of(std::iter::once((head, value)).chain(rest).collect()))
                }
                Brace::Item(Tail::Comp(clause)) => {
                    no_spread_in_comprehension(&head, span)?;
                    Ok(comprehension(crate::ast::CompKind::Set, head, None, clause))
                }
                Brace::Item(Tail::More(rest, _)) => {
                    let items: Vec<Expr> = std::iter::once(head).chain(rest).collect();
                    Ok(if has_spread(&items) { spread_literal(SET_BUILTIN, items) } else { Expr::Set(items) })
                }
            });
        let dict_expr = dict_spread_first
            .or(brace_body)
            .or(empty().to(Expr::Dict(Vec::new())))
            .delimited_by(just(Token::LeftBrace), just(Token::RightBrace));

        // A parenthesised argument list, shared by calls and `new`. Each entry is
        // either `expr` or `name = expr`; the keyword form is tried first, so a
        // bare `f(x)` backtracks off the missing `=` and parses as positional.
        enum Arg {
            Pos(Expr),
            Kw(String, Expr),
        }

        // A generator expression -- `x * x for x in xs if x` -- is written in
        // parentheses (see `paren_expr`) or bare as a call's argument, where it
        // is the argument's expression followed by a `for` clause.
        let positional = expr
            .clone()
            .then(comp_clause.clone().or_not())
            .map(|(element, clause)| match clause {
                Some(clause) => comprehension(crate::ast::CompKind::Generator, element, None, clause),
                None => element,
            });

        let kwarg_name = filter_map(|span, token: Token| match token {
            Token::Identifier(s) => Ok(s),
            other => match other.keyword_name() {
                Some(name) => Ok(name.to_string()),
                None => Err(Simple::expected_input_found(span, None, Some(other))),
            },
        });

        let arg_list = kwarg_name
            .then_ignore(just(Token::Assign))
            .then(expr.clone())
            .map(|(name, value)| Arg::Kw(name, value))
            // `f(*xs)` and `f(**d)`. Tried before a plain expression, since
            // neither can start one and both would otherwise fail as an
            // unexpected token. `**` is one token and must be tried first, or
            // `Multiply` claims its first half.
            .or(just(Token::Power).ignore_then(expr.clone()).map(|e| {
                Arg::Pos(Expr::Spread { value: Box::new(e), map: true })
            }))
            .or(just(Token::Multiply).ignore_then(expr.clone()).map(|e| {
                Arg::Pos(Expr::Spread { value: Box::new(e), map: false })
            }))
            .or(positional.map(Arg::Pos))
            .separated_by(just(Token::Comma))
            .allow_trailing()
            .delimited_by(just(Token::LeftParen), just(Token::RightParen))
            .try_map(|args, span: std::ops::Range<usize>| {
                let mut positional = Vec::new();
                let mut keywords: Vec<(String, Expr)> = Vec::new();
                let mut seen_map_spread = false;
                for arg in args {
                    // `**d` contributes to the keyword set whatever follows it,
                    // so allowing anything after would make the call read in one
                    // order and bind in another. Python refuses it too.
                    if seen_map_spread {
                        return Err(Simple::custom(
                            span,
                            "Argument follows '**' unpacking, which must come last",
                        ));
                    }
                    match arg {
                        Arg::Pos(e) => {
                            let is_map = matches!(e, Expr::Spread { map: true, .. });
                            let is_spread = matches!(e, Expr::Spread { .. });
                            // Otherwise the operand order on the stack would no
                            // longer match the names attached to the call. A
                            // spread is exempt: `f(k=1, **d)` is legitimate, and
                            // `**d` binds by name like the keywords beside it.
                            if !keywords.is_empty() && !is_spread {
                                return Err(Simple::custom(
                                    span,
                                    "Positional argument follows keyword argument",
                                ));
                            }
                            if is_map {
                                seen_map_spread = true;
                            } else if !keywords.is_empty() {
                                return Err(Simple::custom(
                                    span,
                                    "Positional argument follows keyword argument",
                                ));
                            }
                            positional.push(e);
                        }
                        Arg::Kw(name, value) => {
                            if keywords.iter().any(|(seen, _)| *seen == name) {
                                return Err(Simple::custom(
                                    span,
                                    format!("Duplicate keyword argument '{}'", name),
                                ));
                            }
                            keywords.push((name, value));
                        }
                    }
                }
                Ok((positional, keywords))
            })
            .boxed();

        let instantiate_expr = just(Token::KwNew)
            .ignore_then(select! { Token::Identifier(s) => s })
            .then(arg_list.clone())
            .map(|(class_name, (arguments, keywords))| Expr::Instantiate {
                class_name,
                arguments,
                keywords,
            });

        // `(a)` is grouping; `(a,)` and `(a, b)` are tuples, and `()` is the
        // empty tuple. The trailing comma is what disambiguates the 1-element
        // case, so it has to be tracked rather than merely allowed.
        let paren_expr = item
            .clone()
            .then(seq_tail)
            .or_not()
            .delimited_by(just(Token::LeftParen), just(Token::RightParen))
            .try_map(move |contents, span| match contents {
                None => Ok(Expr::Tuple(Vec::new())),
                Some((head, Tail::Comp(clause))) => {
                    no_spread_in_comprehension(&head, span)?;
                    Ok(comprehension(crate::ast::CompKind::Generator, head, None, clause))
                }
                Some((first, Tail::More(rest, trailing))) => {
                    // `(*xs)` alone is still a tuple: a spread is not a value
                    // that grouping could return.
                    if rest.is_empty() && !trailing && !matches!(first, Expr::Spread { .. }) {
                        Ok(first)
                    } else {
                        let mut items = vec![first];
                        items.extend(rest);
                        Ok(if has_spread(&items) { spread_literal(TUPLE_BUILTIN, items) } else { Expr::Tuple(items) })
                    }
                }
            });

        // `super`, or Python's `super()` -- the same thing.
        let super_expr = just(Token::KwSuper)
            .then_ignore(just(Token::LeftParen).then(just(Token::RightParen)).or_not())
            .to(Expr::Super);

        let fstring = select! { Token::FStringVal(raw) => raw }
            .try_map(|raw, span| build_interpolation(&raw, span));

        let atom = instantiate_expr
            .or(super_expr)
            .or(dict_expr)
            .or(list_expr)
            .or(fstring)
            .or(value)
            .or(paren_expr);

        enum Postfix {
            Index(Expr),
            Slice(Option<Expr>, Option<Expr>, Option<Expr>),
            Call(Vec<Expr>, Vec<(String, Expr)>),
            Property(String),
            /// `?.name`: nil if the receiver is, for the rest of the chain.
            OptionalProperty(String),
        }

        // `[i]`, `[a:b]`, and `[a:b:c]`, every slice bound optional. The first
        // expression is parsed once and a `:` after it makes a slice; trying
        // "slice, else index" parsed it twice, doubling at every nested index.
        let bound = expr.clone().or_not();
        let subscript = bound
            .clone()
            .then(
                just(Token::Colon)
                    .ignore_then(bound.clone())
                    .then(just(Token::Colon).ignore_then(bound.clone()).or_not())
                    .or_not(),
            )
            .try_map(|(start, slice), span| match (start, slice) {
                (start, Some((end, step))) => Ok(Postfix::Slice(start, end, step.flatten())),
                (Some(index), None) => Ok(Postfix::Index(index)),
                (None, None) => Err(Simple::custom(span, "expected an index or a slice")),
            });

        // Any keyword is accepted as a property name. After a `.` a name is
        // the only thing that can follow, so there is no ambiguity to resolve
        // -- and without this `gen.throw(e)` cannot be written at all, since
        // `throw` is a statement keyword. It also makes a dict entry or field
        // named `from`, `match`, or `nil` reachable with `.`. Keywords stay
        // reserved everywhere else.
        let property_name = filter_map(|span, token: Token| match token {
            // `super().__init__(x)` and `Base.__init__(self, x)`: Python's
            // constructor name is Blaze's `init`.
            Token::Identifier(s) if s == "__init__" => Ok("init".to_string()),
            Token::Identifier(s) => Ok(s),
            other => match other.keyword_name() {
                Some(name) => Ok(name.to_string()),
                None => Err(Simple::expected_input_found(span, None, Some(other))),
            },
        });

        let postfix = atom.clone().then(
            choice((
                subscript.delimited_by(just(Token::LeftBracket), just(Token::RightBracket)),
                arg_list.clone().map(|(args, kw)| Postfix::Call(args, kw)),
                just(Token::Dot)
                    .ignore_then(property_name)
                    .map(Postfix::Property),
                just(Token::QuestionDot)
                    .ignore_then(property_name)
                    .map(Postfix::OptionalProperty),
            )).repeated()
        ).map_with_span(|(atom, postfixes), span: std::ops::Range<usize>| {
            // A chain with a `?.` in it is wrapped, so the compiler knows how
            // far a nil receiver short-circuits: to the end of the chain.
            let optional = postfixes.iter().any(|p| matches!(p, Postfix::OptionalProperty(_)));
            let mut nth = 0usize;
            let chain = postfixes.into_iter().fold(atom, |expr, postfix| match postfix {
                Postfix::OptionalProperty(prop) => {
                    nth += 1;
                    Expr::PropertyAccess {
                        obj: Box::new(Expr::NilCheck {
                            value: Box::new(expr),
                            // Hidden: a `#` starts a comment, so no program
                            // can name it.
                            temp: format!("nil#{}#{}", span.start, nth),
                        }),
                        property: prop,
                    }
                }
                other => apply_postfix(expr, other),
            });
            if optional { Expr::OptionalChain(Box::new(chain)) } else { chain }
        });
        fn apply_postfix(expr: Expr, postfix: Postfix) -> Expr {
            match postfix {
            Postfix::Index(idx) => Expr::Index { array: Box::new(expr), index: Box::new(idx) },
            Postfix::Slice(start, end, step) => Expr::Slice {
                array: Box::new(expr),
                start: start.map(Box::new),
                end: end.map(Box::new),
                step: step.map(Box::new),
            },
            Postfix::Call(args, keywords) => Expr::Call {
                callee: Box::new(expr),
                arguments: args,
                keywords,
            },
            Postfix::Property(prop) => Expr::PropertyAccess { obj: Box::new(expr), property: prop },
            Postfix::OptionalProperty(_) => unreachable!("handled by the fold"),
            }
        }

        let postfix = postfix.boxed();
        // `**` binds tighter than unary minus and is right-associative, so
        // `-x ** y` is `-(x ** y)` and `2 ** 3 ** 2` is `2 ** (3 ** 2)`. Both
        // need the two levels to be mutually recursive: `**`'s right operand is
        // a full unary expression, which is what also lets `2 ** -1` parse.
        //
        // `not` is deliberately *not* here — it sits below comparison, so
        // `not x in y` means `not (x in y)`.
        // `await` sits just above the arithmetic ladder: `await f() + 1` is
        // `(await f()) + 1`, matching Python, where `await` binds tighter than
        // every binary operator and looser than a call or an index.
        let postfix = just(Token::KwAwait)
            .repeated()
            .then(postfix)
            .foldr(|_, e| Expr::Await(Box::new(e)))
            .boxed();

        #[derive(Clone)]
        enum UnaryPrefix {
            Neg,
            BitNot,
            AddrOf(bool),
        }

        let prefix_op = choice((
            just(Token::Minus).to(UnaryPrefix::Neg),
            just(Token::Tilde).to(UnaryPrefix::BitNot),
            just(Token::Ampersand)
                .ignore_then(select! { Token::Identifier(s) if s == "mut" => () }.or_not())
                .map(|m| UnaryPrefix::AddrOf(m.is_some())),
        ));
        let apply_prefix = |op: UnaryPrefix, rhs: Expr| match op {
            UnaryPrefix::Neg => Expr::UnaryOp {
                operator: crate::ast::Operator::Neg,
                operand: Box::new(rhs),
            },
            UnaryPrefix::BitNot => Expr::UnaryOp {
                operator: crate::ast::Operator::BitNot,
                operand: Box::new(rhs),
            },
            UnaryPrefix::AddrOf(mutable) => Expr::AddressOf {
                mutable,
                target: Box::new(rhs),
            },
        };

        // Only the exponent recurses. Keeping the *prefix run* iterative below
        // matters: a `recursive` wrapped around it overflows the stack at ~100
        // chained `-`, where a plain `.repeated()` handles thousands.
        let power = recursive(|power| {
            postfix
                .clone()
                .then(
                    just(Token::Power)
                        .ignore_then(
                            prefix_op
                                .clone()
                                .repeated()
                                .then(power.clone())
                                .foldr(apply_prefix),
                        )
                        .or_not(),
                )
                .map(|(base, exponent)| match exponent {
                    Some(e) => Expr::BinaryOp {
                        left: Box::new(base),
                        operator: crate::ast::Operator::Pow,
                        right: Box::new(e),
                    },
                    None => base,
                })
                .boxed()
        });

        let power = prefix_op
            .repeated()
            .then(power)
            .foldr(apply_prefix)
            .boxed();
        let cast = power
            .clone()
            .then(just(Token::KwAs).ignore_then(type_parser()).repeated())
            .foldl(|value, ty| Expr::Cast {
                value: Box::new(value),
                ty,
            })
            .boxed();
        let mul_div = cast.clone().then(choice((just(Token::Multiply), just(Token::Divide), just(Token::FloorDivide), just(Token::Modulo))).then(cast.clone()).repeated())
            .foldl(|l, (op, r)| Expr::BinaryOp { left: Box::new(l), operator: match op { 
                Token::Multiply => crate::ast::Operator::Mul, 
                Token::Modulo => crate::ast::Operator::Mod, 
                Token::FloorDivide => crate::ast::Operator::FloorDiv,
                _ => crate::ast::Operator::Div 
            }, right: Box::new(r) });
        
        let mul_div = mul_div.boxed();
        let add_sub = mul_div.clone().then(just(Token::Plus).or(just(Token::Minus)).then(mul_div.clone()).repeated())
            .foldl(|l, (op, r)| Expr::BinaryOp { left: Box::new(l), operator: match op { Token::Plus => crate::ast::Operator::Add, _ => crate::ast::Operator::Sub }, right: Box::new(r) });

        // `not in` is two tokens, so it has to be tried before bare `in`.
        let comparison_op = choice((
            just(Token::Equals).to(crate::ast::Operator::Eq),
            just(Token::NotEquals).to(crate::ast::Operator::NotEq),
            just(Token::GreaterThanEq).to(crate::ast::Operator::GreaterEq),
            just(Token::LessThanEq).to(crate::ast::Operator::LessEq),
            just(Token::GreaterThan).to(crate::ast::Operator::Gt),
            just(Token::LessThan).to(crate::ast::Operator::Lt),
            just(Token::KwNot)
                .ignore_then(just(Token::KwIn))
                .to(crate::ast::Operator::NotIn),
            just(Token::KwIn).to(crate::ast::Operator::In),
            // Two-token forms come first so the bare keyword does not win.
            just(Token::KwIs)
                .ignore_then(just(Token::KwNot))
                .to(crate::ast::Operator::IsNot),
            just(Token::KwIs).to(crate::ast::Operator::Is),
        ));

        let add_sub = add_sub.boxed();
        let shift = add_sub
            .clone()
            .then(choice((just(Token::Shl), just(Token::Shr))).then(add_sub.clone()).repeated())
            .foldl(|l, (op, r)| Expr::BinaryOp {
                left: Box::new(l),
                operator: if op == Token::Shl {
                    crate::ast::Operator::Shl
                } else {
                    crate::ast::Operator::Shr
                },
                right: Box::new(r),
            })
            .boxed();

        let bit_and = shift
            .clone()
            .then(just(Token::Ampersand).ignore_then(shift.clone()).repeated())
            .foldl(|l, r| Expr::BinaryOp {
                left: Box::new(l),
                operator: crate::ast::Operator::BitAnd,
                right: Box::new(r),
            })
            .boxed();

        let bit_xor = bit_and
            .clone()
            .then(just(Token::Caret).ignore_then(bit_and.clone()).repeated())
            .foldl(|l, r| Expr::BinaryOp {
                left: Box::new(l),
                operator: crate::ast::Operator::BitXor,
                right: Box::new(r),
            })
            .boxed();

        let bit_or = bit_xor
            .clone()
            .then(just(Token::Pipe).ignore_then(bit_xor.clone()).repeated())
            .foldl(|l, r| Expr::BinaryOp {
                left: Box::new(l),
                operator: crate::ast::Operator::BitOr,
                right: Box::new(r),
            })
            .boxed();

        // `a..b` is `range(a, b)` and `a..=b` is `range(a, b + 1)`: Rust's and
        // Kotlin's spelling, lazy because `range` is. Below arithmetic, so
        // `0..n + 1` is `0..(n + 1)`; above comparison, so `i in 0..n` reads
        // as it looks. It calls `range` by a hidden name, so a program that
        // binds its own `range` cannot change what `..` means.
        let range_expr = bit_or
            .clone()
            .then(
                just(Token::DotDot)
                    .to(false)
                    .or(just(Token::DotDotEq).to(true))
                    .then(bit_or.clone())
                    .or_not(),
            )
            .map(|(start, end)| match end {
                None => start,
                Some((inclusive, end)) => {
                    let end = if inclusive {
                        Expr::BinaryOp {
                            left: Box::new(end),
                            operator: crate::ast::Operator::Add,
                            right: Box::new(Expr::Int(1)),
                        }
                    } else {
                        end
                    };
                    Expr::Call {
                        callee: Box::new(Expr::Variable(RANGE_BUILTIN.to_string())),
                        arguments: vec![start, end],
                        keywords: Vec::new(),
                    }
                }
            })
            .boxed();

        // Kept as a flat chain rather than folded left, so `a < b < c` can compile
        // to `a < b and b < c` with `b` evaluated once.
        let comparison = range_expr
            .clone()
            .then(comparison_op.then(range_expr.clone()).repeated())
            .map(|(first, rest)| {
                if rest.is_empty() {
                    first
                } else {
                    Expr::Compare { first: Box::new(first), rest }
                }
            });

        let comparison = comparison.boxed();
        // `not` binds looser than comparison but tighter than `and`, as in
        // Python — so `not x in y` is `not (x in y)`, not `(not x) in y`.
        let logical_not = just(Token::KwNot)
            .repeated()
            .then(comparison.clone())
            .foldr(|_, rhs| Expr::UnaryOp {
                operator: crate::ast::Operator::Not,
                operand: Box::new(rhs),
            })
            .boxed();

        let comparison = logical_not;
        let logical_and = comparison.clone().then(just(Token::KwAnd).then(comparison.clone()).repeated())
            .foldl(|l, (_, r)| Expr::BinaryOp { left: Box::new(l), operator: crate::ast::Operator::And, right: Box::new(r) });
        
        

        let logical_and = logical_and.boxed();
        let logical_or = logical_and.clone().then(just(Token::KwOr).then(logical_and.clone()).repeated())
            .foldl(|l, (_, r)| Expr::BinaryOp { left: Box::new(l), operator: crate::ast::Operator::Or, right: Box::new(r) });

        let logical_or = logical_or.boxed();
        // `a ?? b`, just below `or` -- C#'s placement: `a or b ?? c` is
        // `(a or b) ?? c`.
        let coalesce = logical_or
            .clone()
            .then(just(Token::Coalesce).ignore_then(logical_or.clone()).repeated())
            .foldl(|l, r| Expr::BinaryOp {
                left: Box::new(l),
                operator: crate::ast::Operator::Coalesce,
                right: Box::new(r),
            })
            .boxed();
        let lambda_param = select! { Token::Identifier(s) => s }
            .then(just(Token::Assign).ignore_then(const_expr_parser()).or_not())
            .map(|(name, default)| Param {
                name,
                ty: BlazeType::Any,
                default,
            });
        let lambda = just(Token::KwLambda)
            .ignore_then(
                lambda_param
                    .separated_by(just(Token::Comma))
                    .allow_trailing()
                    .try_map(|params: Vec<Param>, span| {
                        let mut seen = std::collections::HashSet::new();
                        let mut saw_default = false;
                        for p in &params {
                            if !seen.insert(p.name.as_str()) {
                                return Err(Simple::custom(
                                    span.clone(),
                                    format!("duplicate parameter '{}' in lambda", p.name),
                                ));
                            }
                            if p.default.is_some() {
                                saw_default = true;
                            } else if saw_default {
                                return Err(Simple::custom(
                                    span,
                                    "non-default parameter follows default parameter",
                                ));
                            }
                        }
                        Ok(params)
                    }),
            )
            .then_ignore(just(Token::Colon))
            .then(expr.clone())
            .map(|(params, body)| Expr::Lambda { params, body: Box::new(body) })
            .boxed();
        // `x |> f(y)` is `f(x, y)`, and `x |> f` is `f(x)`: the left side
        // becomes the first argument, as in Elixir. Below `??` and above the
        // conditional, so a pipeline reads left to right whole. Desugared
        // here, so nothing downstream has to know the operator exists.
        let pipeline = coalesce
            .clone()
            // A stage may be a lambda, whose body then runs to the end:
            // `text |> lambda s: s.split() |> len` is `len(s.split())`.
            .then(just(Token::PipeArrow).ignore_then(lambda.clone().or(coalesce.clone())).repeated())
            .foldl(|value, stage| match stage {
                Expr::Call { callee, mut arguments, keywords } => {
                    arguments.insert(0, value);
                    Expr::Call { callee, arguments, keywords }
                }
                callee => Expr::Call {
                    callee: Box::new(callee),
                    arguments: vec![value],
                    keywords: Vec::new(),
                },
            })
            .boxed();
        // Conditional expression, lowest precedence: `a if cond else b`.
        // Statements beginning with `if` are matched by `if_block` earlier in
        // the statement chain, so there is no ambiguity with if-statements.
        let conditional = pipeline
            .clone()
            .then(
                just(Token::KwIf)
                    .ignore_then(pipeline.clone())
                    .then_ignore(just(Token::KwElse))
                    .then(expr.clone())
                    .or_not(),
            )
            .map(|(then_val, tail)| match tail {
                Some((condition, else_val)) => Expr::Conditional {
                    condition: Box::new(condition),
                    then_val: Box::new(then_val),
                    else_val: Box::new(else_val),
                },
                None => then_val,
            })
            .boxed();

        // `yield` is lower still, so `yield a if c else b` yields the conditional's
        // value rather than parsing as `(yield a) if c else b` — matching Python,
        // where `yield` binds loosest of all.
        // `yield from x` must be tried before plain `yield`, or the latter matches
        // and leaves `from x` behind as a syntax error.
        just(Token::KwYield)
            .ignore_then(just(Token::KwFrom))
            .ignore_then(conditional.clone())
            .map(|v| Expr::YieldFrom(Box::new(v)))
            .or(just(Token::KwYield)
                .ignore_then(conditional.clone())
                .map(|v| Expr::Yield(Box::new(v))))
            // `lambda x, y: body`, at the same lowest level as Python's. The
            // body is a whole expression, so `lambda: a if c else b` reads as
            // the conditional.
            .or(lambda.clone())
            // `name := value`, Python's assignment expression, at the same
            // lowest level: `(n := len(xs)) > 2` needs its parentheses, as there.
            .or(select! { Token::Identifier(s) => s }
                .then_ignore(just(Token::Walrus))
                .then(expr.clone())
                .map(|(name, value)| Expr::Walrus { name, value: Box::new(value) }))
            .or(conditional)
    })
}

pub fn statement_parser() -> impl Parser<Token, Statement, Error = Simple<Token>> + Clone {
    recursive(|statement| {
        // 1. EXPRESSIONS
        let expr = expression_parser().boxed();

        // 2. TYPES
        let blaze_type = type_parser();

        // 3. STATEMENTS
        // `name` or `name as alias`, the unit of both import forms.
        let import_name = select! { Token::Identifier(s) => s }
            .then(just(Token::KwAs).ignore_then(select! { Token::Identifier(s) => s }).or_not());

        // `import a`, `import a as b`, `import a, b as c`. Several modules
        // become one `Import` each, grouped; `program_parser` flattens a
        // top-level group so tools scanning the top level see every import.
        let import_stmt = just(Token::KwImport)
            .ignore_then(import_name.clone().separated_by(just(Token::Comma)).at_least(1))
            .map_with_span(|modules: Vec<(String, Option<String>)>, span: std::ops::Range<usize>| {
                let mut imports: Vec<Statement> = modules
                    .into_iter()
                    .map(|(module, alias)| Statement {
                        node: StatementNode::Import { name: alias.unwrap_or_else(|| module.clone()), module },
                        span: span.clone(),
                    })
                    .collect();
                match imports.len() {
                    1 => imports.remove(0).node,
                    _ => group(imports),
                }
            });

        // `from m import a, b as c`, optionally parenthesised -- the form a
        // long import list is written in -- with a trailing comma allowed
        // inside the parentheses, as in Python.
        let from_names = import_name.clone().separated_by(just(Token::Comma)).at_least(1);
        let from_import_stmt = just(Token::KwFrom)
            .ignore_then(select! { Token::Identifier(s) => s })
            .then_ignore(just(Token::KwImport))
            .then(
                from_names
                    .clone()
                    .then_ignore(just(Token::Comma).or_not())
                    .delimited_by(just(Token::LeftParen), just(Token::RightParen))
                    .or(from_names),
            )
            .map(|(module, pairs): (String, Vec<(String, Option<String>)>)| {
                let members: Vec<String> = pairs.iter().map(|(m, _)| m.clone()).collect();
                let names = pairs.into_iter().map(|(m, alias)| alias.unwrap_or(m)).collect();
                StatementNode::ImportFrom { module, names, members }
            });

        // x (int) = 10
        // A target is a name, or -- once -- `*name`, which collects the rest.
        let target = just(Token::Multiply)
            .or_not()
            .then(select! { Token::Identifier(s) => s })
            .map(|(star, name)| (star.is_some(), name));
        let assignment = target.separated_by(just(Token::Comma)).at_least(1)
            // Two annotation forms: the original `x (int)` and the Python-style
            // `x: int`. Both produce the same list of types.
            .then(
                blaze_type
                    .clone()
                    .separated_by(just(Token::Comma))
                    .at_least(1)
                    .delimited_by(just(Token::LeftParen), just(Token::RightParen))
                    .or(just(Token::Colon)
                        .ignore_then(blaze_type.clone().separated_by(just(Token::Comma)).at_least(1)))
                    .or_not(),
            )
            .then_ignore(just(Token::Assign))
            .then(expr.clone().separated_by(just(Token::Comma)).at_least(1))
            .try_map(|((targets, types_opt), mut values): ((StarTargets, _), Vec<Expr>), span| {
                let stars: Vec<usize> =
                    targets.iter().enumerate().filter(|(_, (s, _))| *s).map(|(i, _)| i).collect();
                let names: Vec<String> = targets.into_iter().map(|(_, n)| n).collect();
                let star = match stars.as_slice() {
                    [] => None,
                    [at] if names.len() >= 2 => Some(*at),
                    [_] => {
                        return Err(Simple::custom(
                            span,
                            "a starred target must be beside other targets: `first, *rest = xs`",
                        ))
                    }
                    _ => {
                        return Err(Simple::custom(span, "only one target may be starred"))
                    }
                };
                // `a, *b = 1, 2, 3` packs the right side first, as Python does.
                if star.is_some() && values.len() > 1 {
                    values = vec![Expr::Tuple(values)];
                }
                // One value for several targets is destructuring (`a, b = xs`);
                // the sequence's length is only knowable at runtime. Any other
                // mismatch is a real arity error.
                if names.len() != values.len() && values.len() != 1 {
                    return Err(Simple::custom(span, format!(
                        "Assignment has {} target(s) but {} value(s)",
                        names.len(), values.len()
                    )));
                }
                let types = match types_opt {
                    Some(t) => {
                        if t.len() != names.len() {
                            return Err(Simple::custom(span, format!(
                                "Assignment has {} target(s) but {} type annotation(s)",
                                names.len(), t.len()
                            )));
                        }
                        t.into_iter().map(Some).collect()
                    }
                    None => vec![None; names.len()],
                };
                Ok(StatementNode::Assignment { names, types, values, star })
            });

        // x += 1, obj.prop *= 2, d["k"] -= 3.
        // Desugared here into the plain assignment forms. Note this evaluates the
        // target expression twice, so `f()[i] += 1` would call `f` twice.
        let compound_op = choice((
            just(Token::PlusAssign).to(crate::ast::Operator::Add),
            just(Token::MinusAssign).to(crate::ast::Operator::Sub),
            just(Token::MulAssign).to(crate::ast::Operator::Mul),
            just(Token::FloorDivAssign).to(crate::ast::Operator::FloorDiv),
            just(Token::DivAssign).to(crate::ast::Operator::Div),
            just(Token::ModAssign).to(crate::ast::Operator::Mod),
            just(Token::PowAssign).to(crate::ast::Operator::Pow),
        ));

        let compound_assignment = expr.clone()
            .then(compound_op)
            .then(expr.clone())
            .try_map(|((target, operator), value), span| {
                if !matches!(
                    target,
                    Expr::Variable(_) | Expr::PropertyAccess { .. } | Expr::Index { .. }
                ) {
                    return Err(Simple::custom(span, "Invalid compound assignment target"));
                }
                Ok(StatementNode::CompoundAssign { target, operator, value })
            });

        let break_stmt = just(Token::KwBreak).to(StatementNode::Break);
        let continue_stmt = just(Token::KwContinue).to(StatementNode::Continue);

        // A nested `def` reuses this same recursive statement parser for its body.
        let nested_function = function_def_parser(statement.clone())
            .map(|f| StatementNode::NestedFunction(Box::new(f)));

        let nonlocal_stmt = just(Token::KwNonlocal)
            .ignore_then(
                select! { Token::Identifier(s) => s }
                    .separated_by(just(Token::Comma))
                    .at_least(1),
            )
            .map(StatementNode::Nonlocal);

        // `pass` does nothing: an empty group of statements. Blaze blocks may
        // be empty already (`{ }`), but code pasted from Python says `pass`,
        // and as a name it failed at run time as undefined.
        let pass_stmt = just(Token::KwPass).to(group(Vec::new()));

        let global_stmt = just(Token::KwGlobal)
            .ignore_then(
                select! { Token::Identifier(s) => s }
                    .separated_by(just(Token::Comma))
                    .at_least(1),
            )
            .map(StatementNode::Global);

        // obj.prop = 5 or dict["key"] = 5
        // `self.items: list[int] = []`: the annotation is Python's way of
        // declaring the attribute, and is read past.
        let set_assignment = expr.clone()
            .then_ignore(just(Token::Colon).ignore_then(type_parser()).or_not())
            .then_ignore(just(Token::Assign))
            .then(expr.clone())
            .try_map(|(lhs, rhs), span| {
                match lhs {
                    Expr::PropertyAccess { obj, property } => Ok(StatementNode::SetProperty { obj: *obj, property, value: rhs }),
                    Expr::Index { array, index } => Ok(StatementNode::SetIndex { target: *array, index: *index, value: rhs }),
                    Expr::Slice { array, start, end, step } => Ok(StatementNode::SetSlice {
                        target: *array,
                        start,
                        end,
                        step,
                        value: rhs,
                    }),
                    _ => Err(Simple::custom(span, "Invalid assignment target")),
                }
            });

        let block_body = statement.clone().repeated().delimited_by(just(Token::LeftBrace), just(Token::RightBrace))
            .or(statement.clone().map(|s| vec![s]));

        // What follows an `if` body: `else <body>`, or `elif <cond> <body>`
        // (and whatever follows *that*), which is an `else` whose body is one
        // `if` statement — so `elif` needs nothing past the parser.
        let else_tail = recursive(|else_tail| {
            let plain_else = just(Token::KwElse)
                .ignore_then(just(Token::Colon).or_not())
                .ignore_then(block_body.clone());
            let elif = just(Token::KwElif)
                .ignore_then(expr.clone())
                .then_ignore(just(Token::Colon).or_not())
                .then(block_body.clone())
                .then(else_tail.or_not())
                .map_with_span(|((condition, body), else_body), span| {
                    vec![Statement {
                        node: StatementNode::IfBlock { condition, body, else_body },
                        span,
                    }]
                });
            plain_else.or(elif)
        })
        .boxed();

        let if_block = just(Token::KwIf).ignore_then(expr.clone())
            .then_ignore(just(Token::Colon).or_not())
            .then(block_body.clone())
            .then(else_tail.or_not())
            .map(|((condition, body), else_body)| StatementNode::IfBlock { condition, body, else_body });

        // `else` after a loop or a `try`: Python's, and desugared -- see
        // `loop_with_else`.
        let else_block = just(Token::KwElse)
            .ignore_then(just(Token::Colon).or_not())
            .ignore_then(block_body.clone())
            .or_not();

        let while_block = just(Token::KwWhile).ignore_then(expr.clone())
            .then_ignore(just(Token::Colon).or_not())
            .then(block_body.clone())
            .then(else_block.clone())
            .map_with_span(|((condition, body), else_body), span: std::ops::Range<usize>| match else_body {
                None => StatementNode::WhileBlock { condition, body },
                Some(else_body) => loop_with_else(
                    "while",
                    |body| StatementNode::WhileBlock { condition: condition.clone(), body },
                    body,
                    else_body,
                    &span,
                ),
            });

        // `for a, b in xs { .. }` is desugared here, into a loop over one
        // hidden variable whose body starts `a, b = hidden` -- so every later
        // pass sees only constructs it already handles, and the destructuring
        // has the assignment's semantics exactly (a wrong length raises). The
        // hidden name holds a `#`, which no source can spell, and the loop's
        // offset, so nested loops cannot collide.
        let for_block = just(Token::KwFor)
            .ignore_then(loop_targets())
            .then_ignore(just(Token::KwIn))
            .then(expr.clone())
            .then_ignore(just(Token::Colon).or_not())
            .then(block_body.clone())
            .then(else_block.clone())
            .map_with_span(|(((mut targets, iterable), body), else_body), span: std::ops::Range<usize>| {
                let (loop_variable, body) = if let [crate::ast::Target::Name(_)] = targets.as_slice() {
                    let Some(crate::ast::Target::Name(loop_variable)) = targets.pop() else {
                        unreachable!("matched above");
                    };
                    (loop_variable, body)
                } else {
                    let hidden = format!("for#{}", span.start);
                    let mut unpacked = destructure(targets, hidden.clone(), &span, &mut 0);
                    unpacked.extend(body);
                    (hidden, unpacked)
                };
                match else_body {
                    None => StatementNode::ForBlock { loop_variable, iterable, body },
                    Some(else_body) => loop_with_else(
                        "for",
                        |body| StatementNode::ForBlock {
                            loop_variable: loop_variable.clone(),
                            iterable: iterable.clone(),
                            body,
                        },
                        body,
                        else_body,
                        &span,
                    ),
                }
            });

        // `with a as x, b as y { }` is the nested form, as in Python: `a` is
        // entered first and exited last.
        let with_block = just(Token::KwWith)
            .ignore_then(
                expr.clone()
                    .then(
                        just(Token::KwAs)
                            .ignore_then(select! { Token::Identifier(s) => s })
                            .or_not(),
                    )
                    .separated_by(just(Token::Comma))
                    .at_least(1),
            )
            .then_ignore(just(Token::Colon).or_not())
            .then(block_body.clone())
            .map_with_span(|(mut items, body), span: std::ops::Range<usize>| {
                let normalize = |(val, name): (Expr, Option<String>)| -> (Expr, Option<String>) {
                    if name.is_none() {
                        if let Expr::Cast {
                            value,
                            ty: BlazeType::Custom(ident),
                        } = val
                        {
                            return (*value, Some(ident));
                        }
                    }
                    (val, name)
                };
                let (value, name) = normalize(items.pop().expect("at least one"));
                let mut node = StatementNode::WithBlock { value, name, body };
                while let Some(pair) = items.pop() {
                    let (value, name) = normalize(pair);
                    let inner = Statement { node, span: span.clone() };
                    node = StatementNode::WithBlock { value, name, body: vec![inner] };
                }
                node
            });

        // `catch` is optional when a `finally` is present, so `try { } finally { }`
        // parses -- the error then propagates after cleanup runs.
        let try_catch_block = just(Token::KwTry)
            .ignore_then(just(Token::Colon).or_not())
            .ignore_then(block_body.clone())
            .then(
                // `catch e { }` or `catch e (TypeError, ValueError) { }`. The
                // types are read as plain names rather than expressions: every
                // useful one is a name, and it keeps the clause resolvable
                // without evaluating anything on the error path.
                just(Token::KwCatch)
                    .ignore_then(select! { Token::Identifier(s) => s })
                    .then(
                        select! { Token::Identifier(s) => s }
                            .separated_by(just(Token::Comma))
                            .at_least(1)
                            .delimited_by(just(Token::LeftParen), just(Token::RightParen))
                            .or_not(),
                    )
                    .then_ignore(just(Token::Colon).or_not())
                    .then(block_body.clone())
                    .map(|((name, types), body)| crate::ast::CatchClause {
                        types: types.unwrap_or_default(),
                        name,
                        body,
                    })
                    // Python's spelling: `except`, `except T`, `except (A, B)`,
                    // each with an optional `as name`. With no name the error
                    // is bound to a hidden one, as a clause always binds.
                    .or(just(Token::KwExcept)
                        .ignore_then(
                            select! { Token::Identifier(s) => s }
                                .map(|t| vec![t])
                                .or(select! { Token::Identifier(s) => s }
                                    .separated_by(just(Token::Comma))
                                    .at_least(1)
                                    .delimited_by(just(Token::LeftParen), just(Token::RightParen)))
                                .or_not(),
                        )
                        .then(just(Token::KwAs).ignore_then(select! { Token::Identifier(s) => s }).or_not())
                        .then_ignore(just(Token::Colon).or_not())
                        .then(block_body.clone())
                        .map_with_span(|((types, name), body), span: std::ops::Range<usize>| {
                            crate::ast::CatchClause {
                                types: types.unwrap_or_default(),
                                name: name.unwrap_or_else(|| format!("except#{}", span.start)),
                                body,
                            }
                        }))
                    .repeated(),
            )
            .then(else_block.clone())
            .then(
                just(Token::KwFinally)
                    .ignore_then(just(Token::Colon).or_not())
                    .ignore_then(block_body.clone())
                    .or_not(),
            )
            .try_map(|(((try_body, catches), else_body), finally_body), span: std::ops::Range<usize>| {
                if catches.is_empty() && finally_body.is_none() {
                    return Err(Simple::custom(span, "try requires a catch or a finally"));
                }
                // A catch-all swallows everything, so a clause after one could
                // never run. Saying so beats leaving dead code that reads as
                // though it handles something.
                if let Some(at) = catches.iter().position(|c| c.types.is_empty()) {
                    if at + 1 < catches.len() {
                        return Err(Simple::custom(
                            span,
                            "a catch with no type catches everything, so the clauses after it are unreachable",
                        ));
                    }
                }
                // `try { A } except { H } else { E } finally { F }`: E runs only
                // when A finished without raising, outside H's reach, and before
                // F. So: a flag A's last statement sets, an inner `try` for the
                // handlers, the test, and F around all of it.
                if let Some(else_body) = else_body {
                    if catches.is_empty() {
                        return Err(Simple::custom(span, "a try with an else needs a catch"));
                    }
                    let flag = format!("try#ok#{}", span.start);
                    let mut try_body = try_body;
                    try_body.push(assign(&flag, Expr::Bool(true), &span));
                    let sequence = vec![
                        assign(&flag, Expr::Bool(false), &span),
                        Statement {
                            node: StatementNode::TryCatch { try_body, catches, finally_body: None },
                            span: span.clone(),
                        },
                        Statement {
                            node: StatementNode::IfBlock {
                                condition: Expr::Variable(flag),
                                body: else_body,
                                else_body: None,
                            },
                            span: span.clone(),
                        },
                    ];
                    return Ok(match finally_body {
                        None => group(sequence),
                        Some(finally_body) => StatementNode::TryCatch {
                            try_body: sequence,
                            catches: Vec::new(),
                            finally_body: Some(finally_body),
                        },
                    });
                }
                Ok(StatementNode::TryCatch { try_body, catches, finally_body })
            });

        let assert_stmt = just(Token::KwAssert)
            .ignore_then(expr.clone())
            .then(just(Token::Comma).ignore_then(expr.clone()).or_not())
            .map(|(cond, message)| StatementNode::Assert(cond, message));

        let del_stmt = just(Token::KwDel)
            .ignore_then(expr.clone())
            .try_map(|target, span| match target {
                Expr::Index { .. } | Expr::Slice { .. } => Ok(StatementNode::Delete(target)),
                _ => Err(Simple::custom(span, "del expects an indexed target, e.g. del d[\"k\"]")),
            });

        // The operand is optional, as `return`'s is: a bare `raise` inside an
        // `except` re-throws what it caught.
        let throw_stmt = just(Token::KwThrow)
            .ignore_then(expr.clone().or_not())
            .map(StatementNode::Throw);

        // `return a, b` returns a tuple, as in Python.
        let return_stmt = just(Token::KwReturn)
            .ignore_then(
                expr.clone()
                    .separated_by(just(Token::Comma))
                    .at_least(1)
                    .map(|mut values| {
                        if values.len() == 1 {
                            values.pop().expect("at least one")
                        } else {
                            Expr::Tuple(values)
                        }
                    })
                    .or_not(),
            )
            .map(StatementNode::Return);

        // A bare expression statement may never be followed by an assignment
        // operator or comma; refusing to succeed there keeps a malformed
        // assignment's error at the RHS mistake instead of backtracking to `=`.
        let not_assign_or_comma = choice((
            just(Token::Assign),
            just(Token::PlusAssign),
            just(Token::MinusAssign),
            just(Token::MulAssign),
            just(Token::DivAssign),
            just(Token::FloorDivAssign),
            just(Token::ModAssign),
            just(Token::PowAssign),
            just(Token::Comma),
        ))
        .not()
        .rewind()
        .ignored()
        .or(end());
        let expr_stmt = expr
            .clone()
            .then_ignore(not_assign_or_comma)
            .map(StatementNode::ExprStatement);

        // --- patterns ---------------------------------------------------------
        //
        // A closed grammar rather than a reuse of `expr`. A pattern is *tested and
        // destructured*, not evaluated, so `case x` must bind rather than compare
        // against a variable called `x` — the two readings cannot both be right,
        // and sharing the expression parser would make the distinction invisible.
        let pattern = recursive(|pattern| {
            // Literals only, and negative numbers written out: a pattern is
            // compared with `==`, and there is nothing else here to evaluate.
            let literal = select! {
                Token::IntVal(text) => int_literal(&text),
                Token::FloatVal(s) => Expr::Float(s.parse::<f64>().unwrap()),
                Token::StringVal(s) => Expr::String(s),
            Token::BytesVal(b) => Expr::Bytes(b),
                Token::KwNil => Expr::Nil,
                Token::KwTrue => Expr::Bool(true),
                Token::KwFalse => Expr::Bool(false),
            }
            .or(just(Token::Minus).ignore_then(select! {
                // Negated here rather than in `int_literal`, so `-9223372036854775808`
                // is an `Int` even though its magnitude is not.
                Token::IntVal(text) => match int_literal(&text) {
                    Expr::Int(n) => Expr::Int(-n),
                    Expr::BigInt(s) => match s.parse::<i64>() {
                        Ok(_) => unreachable!("int_literal already demoted this"),
                        Err(_) => match format!("-{}", s).parse::<i64>() {
                            Ok(n) => Expr::Int(n),
                            Err(_) => Expr::BigInt(format!("-{}", s)),
                        },
                    },
                    other => other,
                },
                Token::FloatVal(s) => Expr::Float(-s.parse::<f64>().unwrap()),
            }))
            .map(Pattern::Literal);

            // `...name` or a bare `...`, at most one per sequence pattern.
            let rest = just(Token::Ellipsis)
                .ignore_then(select! { Token::Identifier(s) => s }.or_not());

            enum SeqItem {
                Pat(Pattern),
                Rest(Option<String>),
            }
            let seq_items = rest
                .clone()
                .map(SeqItem::Rest)
                .or(pattern.clone().map(SeqItem::Pat))
                .separated_by(just(Token::Comma))
                .allow_trailing();

            let sequence = seq_items
                .delimited_by(just(Token::LeftBracket), just(Token::RightBracket))
                .try_map(|items, span| {
                    let mut before = Vec::new();
                    let mut rest = None;
                    let mut after = Vec::new();
                    for item in items {
                        match item {
                            SeqItem::Rest(name) => {
                                if rest.is_some() {
                                    return Err(Simple::custom(
                                        span,
                                        "a sequence pattern may have only one '...'",
                                    ));
                                }
                                rest = Some(name);
                            }
                            SeqItem::Pat(p) if rest.is_none() => before.push(p),
                            SeqItem::Pat(p) => after.push(p),
                        }
                    }
                    Ok(Pattern::Sequence { before, rest, after })
                });

            // `{"k": p}`. Keys are expressions so a computed constant reads
            // naturally, but they are *values* to look up, not patterns.
            let mapping = expr
                .clone()
                .then_ignore(just(Token::Colon))
                .then(pattern.clone())
                .separated_by(just(Token::Comma))
                .allow_trailing()
                .delimited_by(just(Token::LeftBrace), just(Token::RightBrace))
                .map(Pattern::Mapping);

            // `Point(x=p, y=q)`, keyword-only — see `Pattern::Class`.
            let class = select! { Token::Identifier(s) => s }
                .then(
                    select! { Token::Identifier(s) => s }
                        .then_ignore(just(Token::Assign))
                        .then(pattern.clone())
                        .separated_by(just(Token::Comma))
                        .allow_trailing()
                        .delimited_by(just(Token::LeftParen), just(Token::RightParen)),
                )
                .map(|(name, fields)| Pattern::Class { name, fields });

            // Parentheses are both grouping and the tuple-pattern spelling, and
            // the **trailing comma** is what separates them — exactly as it does
            // for tuple *expressions*. `(p)` is a group, `(p,)` is a one-element
            // sequence. Collapsing the two turned `(a,)` into a bare capture,
            // which matched everything.
            //
            // `separated_by` without `allow_trailing` stops before a trailing
            // comma, so the `or_not` after it is how the comma is detected.
            let group = pattern
                .clone()
                .separated_by(just(Token::Comma))
                .at_least(1)
                .then(just(Token::Comma).or_not())
                .delimited_by(just(Token::LeftParen), just(Token::RightParen))
                .map(|(items, trailing)| {
                    if items.len() == 1 && trailing.is_none() {
                        items.into_iter().next().unwrap()
                    } else {
                        Pattern::Sequence {
                            before: items,
                            rest: None,
                            after: Vec::new(),
                        }
                    }
                })
                // `()` — the empty sequence pattern.
                .or(just(Token::LeftParen)
                    .ignore_then(just(Token::RightParen))
                    .map(|_| Pattern::Sequence {
                        before: Vec::new(),
                        rest: None,
                        after: Vec::new(),
                    }));

            let name = select! { Token::Identifier(s) => s }.map(|s| {
                if s == "_" {
                    Pattern::Wildcard
                } else {
                    Pattern::Capture(s)
                }
            });

            // `Enum.Variant` or `Enum.Variant(p0, p1)`
            let enum_pat = select! { Token::Identifier(s) => s }
                .then_ignore(just(Token::Dot))
                .then(select! { Token::Identifier(s) => s })
                .then(
                    pattern
                        .clone()
                        .separated_by(just(Token::Comma))
                        .allow_trailing()
                        .delimited_by(just(Token::LeftParen), just(Token::RightParen))
                        .or_not()
                        .map(Option::unwrap_or_default),
                )
                .map(|((enum_name, variant), args)| Pattern::Enum {
                    enum_name,
                    variant,
                    args,
                });

            // `enum_pat` and `class` before `name`, or `Point(...)` / `Enum.Var`
            // would bind the head identifier and then choke on `(` or `.`.
            let atom = literal
                .or(sequence)
                .or(mapping)
                .or(enum_pat)
                .or(class)
                .or(group)
                .or(name)
                .boxed();

            // `as` binds *looser* than `|`, so `a | b as x` is `(a | b) as x`
            // and `x` is bound whichever alternative matched -- Python's
            // grammar (`as_pattern: or_pattern 'as' NAME`). It used to bind
            // tighter, which made that pattern a hard error for binding `x`
            // on one side only. Parentheses still scope it: `(a as x) | b`.
            atom.separated_by(just(Token::Pipe))
                .at_least(1)
                .map(|mut alts| {
                    if alts.len() == 1 {
                        alts.pop().unwrap()
                    } else {
                        Pattern::Or(alts)
                    }
                })
                .then(
                    just(Token::KwAs)
                        .ignore_then(select! { Token::Identifier(s) => s })
                        .or_not(),
                )
                .map(|(p, name)| match name {
                    Some(n) => Pattern::As(Box::new(p), n),
                    None => p,
                })
        })
        .boxed();

        let match_block = just(Token::KwMatch)
            .ignore_then(expr.clone())
            .then_ignore(just(Token::Colon).or_not())
            .then(
                just(Token::KwCase)
                    .ignore_then(pattern)
                    .then(just(Token::KwIf).ignore_then(expr.clone()).or_not())
                    .then_ignore(just(Token::Colon).or_not())
                    .then(block_body.clone())
                    .map(|((pattern, guard), body)| crate::ast::MatchArm {
                        pattern,
                        guard,
                        body,
                    })
                    .repeated()
                    .delimited_by(just(Token::LeftBrace), just(Token::RightBrace)),
            )
            .map(|(subject, arms)| StatementNode::Match { subject, arms });

        let unsafe_block = just(Token::Identifier("unsafe".into()))
            .ignore_then(block_body.clone())
            .map(|body| StatementNode::Unsafe { body });

        // FINAL LINK: Order matters!
        // `compound_assignment` must precede `assignment` (which would otherwise
        // consume the bare identifier) and both must precede `expr_stmt`.
        from_import_stmt
            .or(import_stmt)
            .or(with_block)
            .or(try_catch_block)
            .or(unsafe_block)
            .or(break_stmt)
            .or(continue_stmt)
            .or(global_stmt)
            .or(pass_stmt)
            .or(nonlocal_stmt)
            .or(throw_stmt)
            .or(assert_stmt)
            .or(del_stmt)
            .or(nested_function)
            .or(compound_assignment)
            .or(assignment)
            .or(set_assignment)
            .or(match_block)
            .or(if_block)
            .or(while_block)
            .or(for_block)
            .or(return_stmt)
            .or(expr_stmt)
            .map_with_span(|node, span: std::ops::Range<usize>| Statement { node, span })
            // `a = 1; b = 2`, as Python allows. Purely optional.
            .then_ignore(just(Token::Semicolon).repeated())
    })
}

/// Constant expressions permitted as parameter defaults. Deliberately narrower
/// than the full expression grammar: defaults are evaluated once, at compile
/// time, so they cannot depend on runtime state.
fn const_expr_parser() -> impl Parser<Token, Expr, Error = Simple<Token>> + Clone {
    recursive(|c| {
        let literal = select! {
            Token::IntVal(text) => int_literal(&text),
            Token::FloatVal(s) => Expr::Float(s.parse::<f64>().unwrap()),
            Token::StringVal(s) => Expr::String(s),
            Token::BytesVal(b) => Expr::Bytes(b),
            Token::KwNil => Expr::Nil,
            Token::KwTrue => Expr::Bool(true),
            Token::KwFalse => Expr::Bool(false),
        };

        let negated = just(Token::Minus).ignore_then(literal).map(|e| Expr::UnaryOp {
            operator: crate::ast::Operator::Neg,
            operand: Box::new(e),
        });

        let list = c
            .clone()
            .separated_by(just(Token::Comma))
            .delimited_by(just(Token::LeftBracket), just(Token::RightBracket))
            .map(Expr::List);

        negated.or(literal).or(list)
    })
}

/// Parse a `def`, taking the statement parser to use for its body.
///
/// One entry of a parameter list, before its order is checked.
#[derive(Clone)]
enum ParamItem {
    Param(Param),
    /// `*args`, or a bare `*` that only marks the rest keyword-only.
    Star(Option<(String, BlazeType)>),
    Kwargs(String),
}

/// A parameter list's items in Python's order -- positional, then `*args` or
/// `*`, then keyword-only, then `**kwargs` -- as the parameters, the number of
/// them that are keyword-only, the vararg, and the kwarg.
#[allow(clippy::type_complexity)]
fn order_params(
    items: Vec<ParamItem>,
) -> Result<(Vec<Param>, usize, Option<(String, BlazeType)>, Option<String>), String> {
    let mut params = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut star: Option<Option<(String, BlazeType)>> = None;
    let mut kwonly = 0;
    let mut kwarg = None;
    for item in items {
        if kwarg.is_some() {
            return Err("**kwargs must be the last parameter".into());
        }
        match item {
            ParamItem::Param(p) => {
                if !seen.insert(p.name.clone()) {
                    return Err(format!("duplicate argument '{}' in function definition", p.name));
                }
                if star.is_some() {
                    kwonly += 1;
                }
                params.push(p);
            }
            ParamItem::Star(v) => {
                if star.is_some() {
                    return Err("only one * is allowed in a parameter list".into());
                }
                if let Some((ref name, _)) = v {
                    if !seen.insert(name.clone()) {
                        return Err(format!("duplicate argument '{}' in function definition", name));
                    }
                }
                star = Some(v);
            }
            ParamItem::Kwargs(k) => {
                if !seen.insert(k.clone()) {
                    return Err(format!("duplicate argument '{}' in function definition", k));
                }
                kwarg = Some(k);
            }
        }
    }
    if let Some(None) = star {
        if kwonly == 0 {
            return Err("a bare * must be followed by a keyword-only parameter".into());
        }
    }
    Ok((params, kwonly, star.flatten(), kwarg))
}

/// Parameterised so that a nested `def` can reuse the *enclosing* recursive
/// statement parser. Calling `statement_parser()` here instead would recurse
/// forever while the parser is being constructed.
pub fn function_def_parser<P>(body_parser: P) -> impl Parser<Token, FunctionDef, Error = Simple<Token>>
where
    P: Parser<Token, Statement, Error = Simple<Token>> + Clone + 'static,
{
    // `@dec` lines above the `def`. The decorator is a full expression, so
    // `@a.b` and `@make(x)` both work.
    let decorators = just(Token::At)
        .ignore_then(expression_parser())
        .repeated();

    // Both parameter annotation forms: `x (int)` and `x: int`.
    let type_annotation = type_parser()
        .delimited_by(just(Token::LeftParen), just(Token::RightParen))
        .or(just(Token::Colon).ignore_then(type_parser()))
        .or_not()
        .map(|t| t.unwrap_or(BlazeType::Any));

    let param = select! { Token::Identifier(s) => s }
        .then(type_annotation)
        .then(just(Token::Assign).ignore_then(const_expr_parser()).or_not())
        .map(|((name, ty), default)| Param { name, ty, default });

    let vararg = just(Token::Multiply)
        .ignore_then(select! { Token::Identifier(s) => s })
        .then(
            type_parser()
                .delimited_by(just(Token::LeftParen), just(Token::RightParen))
                .or(just(Token::Colon).ignore_then(type_parser()))
                .or_not()
                .map(|t| t.unwrap_or(BlazeType::Any)),
        );

    // `**options`, which must come last, as in Python.
    let kwarg = just(Token::Power).ignore_then(select! { Token::Identifier(s) => s });

    // The list is read as a flat run of items and its order checked after,
    // which is what lets the errors say what is wrong rather than "unexpected
    // comma".
    let item = kwarg
        .map(ParamItem::Kwargs)
        .or(vararg.map(|v| ParamItem::Star(Some(v))))
        .or(just(Token::Multiply).to(ParamItem::Star(None)))
        .or(param.map(ParamItem::Param));

    let args_list_delimited = item
        .separated_by(just(Token::Comma))
        .allow_trailing()
        .delimited_by(just(Token::LeftParen), just(Token::RightParen))
        .try_map(|items, span| order_params(items).map_err(|m| Simple::custom(span, m)));

    let def = just(Token::KwAsync)
        .or_not()
        .then_ignore(just(Token::KwDef))
        .then(select! { Token::Identifier(s) => s }) // Get name
        .then(args_list_delimited) // Params
        .then(just(Token::Arrow).ignore_then(type_parser()).or_not()) // -> T
        .then_ignore(just(Token::Colon).or_not())
        .then_ignore(just(Token::LeftBrace))
        .then(body_parser.repeated()) // Get the body
        .then_ignore(just(Token::RightBrace))
        .try_map(|((((is_async, name), (params, kwonly, vararg, kwarg)), return_type), body), span| {
            // A required positional parameter after a defaulted one could never
            // be supplied. Keyword-only ones can, so they are exempt.
            let positional = &params[..params.len() - kwonly];
            let first_default = positional.iter().position(|p| p.default.is_some());
            if let Some(idx) = first_default {
                if let Some(bad) = positional.iter().skip(idx).find(|p| p.default.is_none()) {
                    return Err(Simple::custom(
                        span,
                        format!(
                            "parameter '{}' has no default but follows one that does",
                            bad.name
                        ),
                    ));
                }
            }
            Ok(FunctionDef {
                name,
                decorators: Vec::new(),
                params,
                kwonly,
                vararg,
                kwarg,
                return_type,
                body,
                is_async: is_async.is_some(),
                span: span.clone(),
            })
        })
        .boxed();

    decorators.then(def).map_with_span(|(decorators, mut f), span| {
        f.decorators = decorators;
        // Widened to take in the decorators above the `def`.
        f.span = span;
        f
    })
}

/// Top-level `def`, using a freshly built statement parser for the body.
pub fn function_parser() -> impl Parser<Token, FunctionDef, Error = Simple<Token>> {
    function_def_parser(statement_parser())
}

pub fn class_parser() -> impl Parser<Token, ClassDef, Error = Simple<Token>> {
    enum ClassMember {
        Field(Statement),
        Method(FunctionDef),
        /// `x: int` with no value.
        Annotation(String, BlazeType),
    }

    // `x: int`, tried before a statement -- which would read the `x` alone
    // and leave `: int` behind. With an `=` after it, this fails, and the
    // statement parser takes it as an annotated assignment.
    let annotation = select! { Token::Identifier(s) => s }
        .then_ignore(just(Token::Colon))
        .then(type_parser())
        .then(just(Token::Assign).or_not())
        .try_map(|((name, ty), assign), span| match assign {
            None => Ok(ClassMember::Annotation(name, ty)),
            Some(_) => Err(Simple::custom(span, "an assignment, not an annotation")),
        });

    let class_member = function_parser()
        .map(ClassMember::Method)
        .or(annotation)
        .or(
            statement_parser()
                .try_map(|stmt, span| match stmt.node {
                    StatementNode::NestedFunction(_) => {
                        Err(Simple::custom(span, "invalid method definition"))
                    }
                    _ => Ok(ClassMember::Field(stmt)),
                }),
        );

    // `Base`, or `module.Base` for a class an `import` brought in — the VM
    // resolves either to the class it names.
    // A subscript is read past: `class Stack(Generic[T])` names `Generic`,
    // since a type's parameters are the checker's business, not the class's.
    let bases = select! { Token::Identifier(s) => s }
        .separated_by(just(Token::Dot))
        .at_least(1)
        .map(|parts| parts.join("."))
        .then_ignore(
            type_parser()
                .separated_by(just(Token::Comma))
                .delimited_by(just(Token::LeftBracket), just(Token::RightBracket))
                .or_not(),
        )
        .separated_by(just(Token::Comma))
        .at_least(1);
    let decorators = just(Token::At).ignore_then(expression_parser()).repeated();
    decorators
        .then_ignore(just(Token::KwClass))
        .then(select! { Token::Identifier(s) => s })
        .then(
            just(Token::KwExtends)
                .ignore_then(bases.clone())
                // Python's spelling, `class C(Base)`, means the same. `object`
                // is every class's root already, so `class A(object)` names none.
                .or(bases
                    .or_not()
                    .map(Option::unwrap_or_default)
                    .delimited_by(just(Token::LeftParen), just(Token::RightParen)))
                .or_not()
                .map(|bases| {
                    bases
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|b: &String| b != "object")
                        .collect()
                }),
        )
        .then_ignore(just(Token::Colon).or_not())
        .then_ignore(just(Token::LeftBrace))
        .then(class_member.repeated())
        .then_ignore(just(Token::RightBrace))
        .map_with_span(|(((decorators, name), extends), members), span| {
            let mut fields = Vec::new();
            let mut methods = Vec::new();
            let mut annotated = Vec::new();
            for m in members {
                match m {
                    ClassMember::Annotation(name, ty) => annotated.push((name, ty, None)),
                    // `class E: pass` -- an empty class, the usual way to
                    // declare an error type -- has nothing to keep.
                    ClassMember::Field(Statement {
                        node: StatementNode::IfBlock { condition: Expr::Bool(true), body, else_body: None },
                        ..
                    }) if body.is_empty() => {}
                    ClassMember::Field(f) => {
                        if let StatementNode::Assignment { names, types, values, .. } = &f.node {
                            if let ([name], [Some(ty)], [value]) =
                                (names.as_slice(), types.as_slice(), values.as_slice())
                            {
                                annotated.push((name.clone(), ty.clone(), Some(value.clone())));
                            }
                        }
                        fields.push(f)
                    }
                    // Python's constructor name is Blaze's `init`.
                    ClassMember::Method(mut m) => {
                        if m.name == "__init__" {
                            m.name = "init".to_string();
                        }
                        methods.push(m)
                    }
                }
            }
            ClassDef {
                name,
                extends,
                fields,
                methods,
                decorators,
                annotated,
                span,
            }
        })
}

/// Parse a value-type `struct Name { field: Type, ... }` definition,
/// optionally preceded by `@packed` and/or `@align(N)`.
pub fn struct_parser() -> impl Parser<Token, StructDef, Error = Simple<Token>> {
    enum StructMember {
        Field(String, BlazeType),
        Method(FunctionDef),
    }

    #[derive(Clone)]
    enum StructAttr {
        Packed,
        Align(usize),
    }

    let struct_attr = just(Token::At).ignore_then(
        just(Token::Identifier("packed".into()))
            .to(StructAttr::Packed)
            .or(just(Token::Identifier("align".into()))
                .ignore_then(
                    select! { Token::IntVal(s) => s }
                        .delimited_by(just(Token::LeftParen), just(Token::RightParen)),
                )
                .try_map(|s: String, span: std::ops::Range<usize>| {
                    let n = s.parse::<usize>().map_err(|_| {
                        Simple::custom(span.clone(), "@align expects a positive integer")
                    })?;
                    if n == 0 || !n.is_power_of_two() {
                        return Err(Simple::custom(
                            span,
                            "@align requires a non-zero power of two",
                        ));
                    }
                    Ok(StructAttr::Align(n))
                })),
    );

    let field = select! { Token::Identifier(s) => s }
        .then_ignore(just(Token::Colon))
        .then(type_parser())
        .then_ignore(just(Token::Comma).or(just(Token::Semicolon)).or_not())
        .map(|(name, ty)| StructMember::Field(name, ty));

    let member = function_parser().map(StructMember::Method).or(field);

    struct_attr
        .repeated()
        .then_ignore(just(Token::Identifier("struct".into())))
        .then(select! { Token::Identifier(s) => s })
        .then_ignore(just(Token::Colon).or_not())
        .then(
            member
                .repeated()
                .delimited_by(just(Token::LeftBrace), just(Token::RightBrace)),
        )
        .map_with_span(|((attrs, name), members), span| {
            let mut is_packed = false;
            let mut align = None;
            for attr in attrs {
                match attr {
                    StructAttr::Packed => is_packed = true,
                    StructAttr::Align(n) => align = Some(n),
                }
            }
            let mut fields = Vec::new();
            let mut methods = Vec::new();
            for m in members {
                match m {
                    StructMember::Field(fname, ty) => fields.push((fname, ty)),
                    StructMember::Method(func) => methods.push(func),
                }
            }
            StructDef {
                name,
                fields,
                methods,
                is_packed,
                align,
                span,
            }
        })
}

/// Parse an algebraic `enum Name { Variant, Variant(Type, ...) }` definition.
pub fn enum_parser() -> impl Parser<Token, EnumDef, Error = Simple<Token>> {
    let payload = type_parser()
        .separated_by(just(Token::Comma))
        .allow_trailing()
        .delimited_by(just(Token::LeftParen), just(Token::RightParen))
        .or_not()
        .map(Option::unwrap_or_default);

    let variant = select! { Token::Identifier(s) => s }
        .then(payload)
        .then_ignore(just(Token::Comma).or(just(Token::Semicolon)).or_not());

    just(Token::Identifier("enum".into()))
        .ignore_then(select! { Token::Identifier(s) => s })
        .then_ignore(just(Token::Colon).or_not())
        .then(
            variant
                .repeated()
                .delimited_by(just(Token::LeftBrace), just(Token::RightBrace)),
        )
        .map_with_span(|(name, variants), span| EnumDef {
            name,
            variants,
            span,
        })
}

pub fn global_decl_parser() -> impl Parser<Token, GlobalDecl, Error = Simple<Token>> {
    let kind = choice((
        select! { Token::Identifier(s) if s == "const" => () }.to((true, false)),
        select! { Token::Identifier(s) if s == "static" => () }
            .ignore_then(select! { Token::Identifier(s) if s == "mut" => () }.or_not())
            .map(|m| (false, m.is_some())),
    ));
    kind.then(select! { Token::Identifier(s) => s })
        .then_ignore(just(Token::Colon))
        .then(type_parser())
        .then_ignore(just(Token::Assign))
        .then(expression_parser())
        .map_with_span(|((((is_const, is_mut), name), ty), value), span| GlobalDecl {
            name,
            ty,
            value,
            is_const,
            is_mut,
            span,
        })
}

pub fn extern_fn_parser() -> impl Parser<Token, ExternFn, Error = Simple<Token>> {
    let param = select! { Token::Identifier(s) => s }
        .then_ignore(just(Token::Colon))
        .then(type_parser())
        .map(|(name, ty)| Param {
            name,
            ty,
            default: None,
        });

    select! { Token::Identifier(s) if s == "extern" => () }
        .ignore_then(just(Token::KwDef))
        .ignore_then(select! { Token::Identifier(s) => s })
        .then(
            param
                .separated_by(just(Token::Comma))
                .allow_trailing()
                .delimited_by(just(Token::LeftParen), just(Token::RightParen)),
        )
        .then(just(Token::Arrow).ignore_then(type_parser()).or_not())
        .map_with_span(|((name, params), return_type), span| ExternFn {
            name,
            params,
            return_type,
            span,
        })
}

pub enum TopLevel {
    Class(ClassDef),
    Struct(StructDef),
    Enum(EnumDef),
    Global(GlobalDecl),
    Extern(ExternFn),
    Func(FunctionDef),
    Stmt(Statement),
}

pub fn program_parser() -> impl Parser<Token, Program, Error = Simple<Token>> {
    let top_level = class_parser().map(TopLevel::Class)
        .or(struct_parser().map(TopLevel::Struct))
        .or(enum_parser().map(TopLevel::Enum))
        .or(global_decl_parser().map(TopLevel::Global))
        .or(extern_fn_parser().map(TopLevel::Extern))
        .or(function_parser().map(TopLevel::Func))
        .or(statement_parser().map(TopLevel::Stmt));

    top_level.repeated().then_ignore(end()).try_map(|items, span| {
        let mut program = Program {
            classes: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            globals: Vec::new(),
            externs: Vec::new(),
            functions: Vec::new(),
            statements: Vec::new(),
        };
        for item in items {
            match item {
                TopLevel::Class(c) => program.classes.push(c),
                TopLevel::Struct(s) => program.structs.push(s),
                TopLevel::Enum(e) => program.enums.push(e),
                TopLevel::Global(g) => program.globals.push(g),
                TopLevel::Extern(ex) => program.externs.push(ex),
                TopLevel::Func(f) => {
                    // Top-level functions are hoisted, so a decorator cannot run
                    // at the definition site. It becomes `f = dec(f)` emitted as
                    // a statement in the position the `def` appeared, which keeps
                    // it ordered against the surrounding code.
                    if let Some(rebind) = decorator_rebind(&f) {
                        program.statements.push(rebind);
                    }
                    program.functions.push(f);
                }
                // `import a, b` is a group of imports; at the top level it is
                // spread out, so the outline, go-to-definition, and the C
                // backend's module scan each see every import.
                TopLevel::Stmt(Statement {
                    node: StatementNode::IfBlock { condition: Expr::Bool(true), body, else_body: None },
                    ..
                }) if !body.is_empty()
                    && body.iter().all(|s| matches!(s.node, StatementNode::Import { .. })) =>
                {
                    program.statements.extend(body)
                }
                TopLevel::Stmt(s) => program.statements.push(s),
            }
        }
        // `@dataclass` writes its methods before anything else sees the class.
        crate::dataclass::apply(&mut program).map_err(|(message, at)| Simple::custom(at, message))?;
        // Every `lambda` becomes a nested `def`, so nothing downstream has to
        // know the syntax exists.
        crate::lambda::hoist(&mut program)
            .map_err(|(message, at)| Simple::custom(at.unwrap_or(span), message))?;
        Ok(program)
    })
}


fn is_declarative_decorator(d: &Expr) -> bool {
    let name = match d {
        Expr::Variable(n) => n.as_str(),
        Expr::Call { callee, .. } => match &**callee {
            Expr::Variable(n) => n.as_str(),
            _ => return false,
        },
        _ => return false,
    };
    matches!(
        name,
        "strict"
            | "freestanding"
            | "interrupt"
            | "naked"
            | "export"
            | "section"
            | "wasm_export"
            | "wasm_import"
            | "packed"
            | "align"
    )
}

/// `f = a(b(f))` for `@a @b def f`, or `None` when the function only has declarative/empty decorators.
/// Applied innermost-first, as in Python.
pub fn decorator_rebind(f: &FunctionDef) -> Option<Statement> {
    let runtime_decs: Vec<&Expr> = f.decorators.iter().filter(|d| !is_declarative_decorator(d)).collect();
    if runtime_decs.is_empty() {
        return None;
    }
    let mut value = Expr::Variable(f.name.clone());
    for decorator in runtime_decs.into_iter().rev() {
        value = Expr::Call {
            callee: Box::new(decorator.clone()),
            arguments: vec![value],
            keywords: Vec::new(),
        };
    }
    Some(Statement {
        node: StatementNode::Assignment {
            names: vec![f.name.clone()],
            types: vec![None],
            values: vec![value],
            star: None,
        },
        // The decorated definition, so a problem in a decorator is placed there.
        span: f.span.clone(),
    })
}

/// Type annotations. Recursive so container types nest: `list[dict[str, int]]`.
pub fn type_parser() -> impl Parser<Token, BlazeType, Error = Simple<Token>> + Clone {
    recursive(|ty| {
        // A type's name, possibly through its module: `typing.List`. Only the
        // last part decides what it means.
        let name = select! { Token::Identifier(s) => s }
            .separated_by(just(Token::Dot))
            .at_least(1)
            .map(|mut parts: Vec<String>| parts.pop().expect("at least one"));

        // What may sit between a generic's brackets: a type, `...`, the
        // argument list of a `Callable[[A, B], R]`, or a `Literal[..]` value.
        // Everything but a type reads as `Any` -- an annotation the checker
        // cannot use must never make it report a correct program.
        let type_arg = ty
            .clone()
            .map(Some)
            .or(just(Token::Ellipsis).to(None))
            .or(ty
                .clone()
                .separated_by(just(Token::Comma))
                .delimited_by(just(Token::LeftBracket), just(Token::RightBracket))
                .map(|args| Some(BlazeType::Tuple(args))))
            .or(select! {
                Token::StringVal(_) => None,
                Token::IntVal(_) => None,
                Token::KwTrue => None,
                Token::KwFalse => None,
            });

        // `list[T]`, `dict[K, V]`, and `typing`'s spellings of the same:
        // `List[int]`, `Optional[T]`, `Union[A, B]`, `Callable[[A], R]`.
        let parameterized = name
            .clone()
            .then(
                type_arg
                    .separated_by(just(Token::Comma))
                    .allow_trailing()
                    .at_least(1)
                    .delimited_by(just(Token::LeftBracket), just(Token::RightBracket)),
            )
            .map(|(head, args)| {
                let has_ellipsis = args.iter().any(Option::is_none);
                let mut args: Vec<BlazeType> =
                    args.into_iter().map(|a| a.unwrap_or(BlazeType::Any)).collect();
                let first = |args: &mut Vec<BlazeType>| {
                    if args.is_empty() { BlazeType::Any } else { args.remove(0) }
                };
                match head.as_str() {
                    "list" | "List" => BlazeType::List(Box::new(first(&mut args))),
                    "slice" | "Slice" => BlazeType::Slice(Box::new(first(&mut args))),
                    "ptr" | "Ptr" => BlazeType::Ptr {
                        mutable: false,
                        inner: Box::new(first(&mut args)),
                    },
                    "set" | "Set" | "frozenset" | "FrozenSet" => {
                        BlazeType::Set(Box::new(first(&mut args)))
                    }
                    "dict" | "Dict" | "DefaultDict" | "OrderedDict" if args.len() >= 2 => {
                        let v = args.remove(1);
                        let k = args.remove(0);
                        BlazeType::Dict(Box::new(k), Box::new(v))
                    }
                    // `Tuple[int, ...]` has no fixed arity, which `Tuple` would
                    // claim, so it is left unchecked.
                    "tuple" | "Tuple" if !has_ellipsis => BlazeType::Tuple(args),
                    "Optional" => BlazeType::optional(first(&mut args)),
                    "Union" if args.len() >= 2 => BlazeType::union(args),
                    "Union" => first(&mut args),
                    // A wrapper whose first argument is the type that matters.
                    "ClassVar" | "Final" | "Annotated" => first(&mut args),
                    "Callable" if !has_ellipsis && args.len() == 2 => {
                        let ret = args.remove(1);
                        match args.remove(0) {
                            BlazeType::Tuple(params) => BlazeType::Func(params, Box::new(ret)),
                            _ => BlazeType::Any,
                        }
                    }
                    // `Iterable`, `Sequence`, `Mapping`, `Type`, `Literal`, ...:
                    // protocols a value of many types satisfies. Anything but
                    // `Any` would report correct programs.
                    "dict" | "Dict" | "DefaultDict" | "OrderedDict" | "tuple" | "Tuple"
                    | "Callable" | "Iterable" | "Iterator" | "Sequence" | "MutableSequence"
                    | "Mapping" | "MutableMapping" | "Collection" | "Generator" | "Type"
                    | "Literal" | "AsyncIterator" | "AsyncIterable" | "Awaitable"
                    | "Coroutine" | "Container" | "Reversible" => BlazeType::Any,
                    other => BlazeType::Custom(other.to_string()),
                }
            });

        let simple = name.map(|s: String| match s.as_str() {
            "int" => BlazeType::Int,
            "i8" => BlazeType::I8,
            "i16" => BlazeType::I16,
            "i32" => BlazeType::I32,
            "i64" => BlazeType::I64,
            "u8" => BlazeType::U8,
            "u16" => BlazeType::U16,
            "u32" => BlazeType::U32,
            "u64" => BlazeType::U64,
            "usize" => BlazeType::Usize,
            "isize" => BlazeType::Isize,
            "float" => BlazeType::Float,
            "f32" => BlazeType::F32,
            "f64" => BlazeType::F64,
            "str" | "string" => BlazeType::Str,
            "bytes" => BlazeType::Bytes,
            "bool" => BlazeType::Bool,
            "nil" | "NoneType" => BlazeType::Nil,
            "any" | "Any" | "object" => BlazeType::Any,
            // Bare `list` and friends mean "of anything".
            "list" | "List" => BlazeType::List(Box::new(BlazeType::Any)),
            "slice" | "Slice" => BlazeType::Slice(Box::new(BlazeType::Any)),
            "set" | "Set" | "frozenset" | "FrozenSet" => BlazeType::Set(Box::new(BlazeType::Any)),
            "dict" | "Dict" => BlazeType::Dict(Box::new(BlazeType::Str), Box::new(BlazeType::Any)),
            // The protocols, bare: see above.
            "tuple" | "Tuple" | "Callable" | "Iterable" | "Iterator" | "Sequence"
            | "Mapping" | "Collection" | "Generator" | "Type" | "Hashable" | "Sized" => {
                BlazeType::Any
            }
            _ => BlazeType::Custom(s),
        })
        // `None`, which lexes as the keyword.
        .or(just(Token::KwNil).to(BlazeType::Nil))
        // A forward reference, `"Node"`: the class it names, when it is a
        // plain name; anything more involved is not checked.
        .or(select! { Token::StringVal(s) => s }.map(|s| {
            if !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_') {
                BlazeType::Custom(s)
            } else {
                BlazeType::Any
            }
        }));

        // Fat-pointer slice `[]T`.
        let slice_bracket = just(Token::LeftBracket)
            .ignore_then(just(Token::RightBracket))
            .ignore_then(ty.clone())
            .map(|inner| BlazeType::Slice(Box::new(inner)));

        // Fixed-size array `[T; N]`.
        let fixed_array = ty
            .clone()
            .then_ignore(just(Token::Semicolon))
            .then(select! { Token::IntVal(s) => s })
            .delimited_by(just(Token::LeftBracket), just(Token::RightBracket))
            .map(|(inner, len_raw)| {
                let len = len_raw.parse::<usize>().unwrap_or(0);
                BlazeType::Array(Box::new(inner), len)
            });

        // Raw pointer `*T` or `*mut T` (contextual `mut`).
        let raw_ptr = just(Token::Multiply)
            .ignore_then(select! { Token::Identifier(s) if s == "mut" => () }.or_not())
            .then(ty.clone())
            .map(|(is_mut, inner)| BlazeType::Ptr {
                mutable: is_mut.is_some(),
                inner: Box::new(inner),
            });

        // `int?` is `int | nil`. Postfix, and it may repeat harmlessly — the
        // union constructor deduplicates, so `int??` is still `int?`.
        let atom = raw_ptr
            .or(slice_bracket)
            .or(fixed_array)
            .or(parameterized)
            .or(simple)
            .then(just(Token::Question).repeated())
            .map(|(inner, marks)| {
                if marks.is_empty() {
                    inner
                } else {
                    BlazeType::optional(inner)
                }
            });

        // `int | str | nil`. Lowest precedence, so `list[int] | nil` groups the
        // way it reads.
        atom.separated_by(just(Token::Pipe))
            .at_least(1)
            .map(|mut parts| {
                if parts.len() == 1 {
                    parts.remove(0)
                } else {
                    BlazeType::union(parts)
                }
            })
            .boxed()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chumsky::Stream;
    use logos::Logos;

    fn parse_src(src: &str) -> Program {
        let tokens: Vec<_> = Token::lexer(src)
            .spanned()
            .filter_map(|(tok, span)| tok.ok().map(|t| (t, span)))
            .collect();
        let len = src.len();
        program_parser()
            .parse(Stream::from_iter(len..len, tokens.into_iter()))
            .expect("program should parse")
    }

    #[test]
    fn parses_unsafe_block_and_contextual_identifier() {
        let prog = parse_src(
            "unsafe = 1\n\
             unsafe {\n\
                 x = 2\n\
             }",
        );
        assert_eq!(prog.statements.len(), 2);
        assert!(matches!(
            &prog.statements[0].node,
            StatementNode::Assignment { names, .. } if names == &vec!["unsafe".to_string()]
        ));
        assert!(matches!(
            &prog.statements[1].node,
            StatementNode::Unsafe { body } if body.len() == 1
        ));
    }

    #[test]
    fn parses_struct_and_enum_and_contextual_identifiers() {
        let prog = parse_src(
            "struct = 1\n\
             enum = 2\n\
             @packed\n\
             struct Point {\n\
                 x: f64,\n\
                 y: f64\n\
                 def norm(self) -> f64 {\n\
                     return self.x\n\
                 }\n\
             }\n\
             enum OptionInt {\n\
                 Nothing,\n\
                 Some(i64),\n\
             }",
        );
        assert_eq!(prog.statements.len(), 2);
        assert_eq!(prog.structs.len(), 1);
        let s = &prog.structs[0];
        assert_eq!(s.name, "Point");
        assert!(s.is_packed);
        assert_eq!(s.fields.len(), 2);
        assert_eq!(s.fields[0].0, "x");
        assert_eq!(s.fields[0].1, BlazeType::F64);
        assert_eq!(s.methods.len(), 1);
        assert_eq!(s.methods[0].name, "norm");

        assert_eq!(prog.enums.len(), 1);
        let e = &prog.enums[0];
        assert_eq!(e.name, "OptionInt");
        assert_eq!(e.variants.len(), 2);
        assert_eq!(e.variants[0], ("Nothing".to_string(), vec![]));
        assert_eq!(e.variants[1], ("Some".to_string(), vec![BlazeType::I64]));
    }
}

#[cfg(test)]
mod nesting_tests {
    /// Parse time must grow linearly with nesting. Each bracketed form used to
    /// parse its first element twice (once as a comprehension head, once as a
    /// literal), so every level doubled the work: 25 levels took minutes, and a
    /// hostile script could stall an embedding host before any limit applied.
    /// 60 levels would be about 2^60 steps at that rate; the deadline turns a
    /// regression into a failure rather than a hang.
    #[test]
    fn deep_nesting_parses_in_linear_time() {
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(move || {
                use chumsky::Parser;
                use logos::Logos;
                let d = 60;
                let cases = [
                    format!("x = {}1{}", "(".repeat(d), ")".repeat(d)),
                    format!("x = {}1{}", "[".repeat(d), "]".repeat(d)),
                    format!("x = {}1{}", "f(".repeat(d), ")".repeat(d)),
                    format!("x = {}1{}", "{1: ".repeat(d), "}".repeat(d)),
                    format!("x = {}1{}", "{".repeat(d), "}".repeat(d)),
                    format!("x = a{}0{}", "[a[".repeat(d), "]]".repeat(d)),
                    format!("x = {}xs{}", "[y for y in ".repeat(d), "]".repeat(d)),
                    format!("x = {}1{}", "[{1: (f(".repeat(d), "))}]".repeat(d)),
                ];
                for source in cases {
                    let tokens = crate::lexer::Token::lexer(&source)
                        .spanned()
                        .filter_map(|(t, s)| t.ok().map(|t| (t, s)));
                    let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
                    assert!(super::program_parser().parse(stream).is_ok(), "{}", &source[..20]);
                }
                let _ = done.send(());
            })
            .unwrap();
        wait.recv_timeout(std::time::Duration::from_secs(60))
            .expect("parsing 60 levels of nesting did not finish: parse time is exponential again");
    }

    #[test]
    fn parse_errors_point_to_the_real_mistake_with_readable_tokens() {
        use chumsky::Parser;
        use logos::Logos;
        let first_err = |src: &str| {
            let tokens = crate::lexer::Token::lexer(src)
                .spanned()
                .filter_map(|(t, s)| t.ok().map(|t| (t, s)));
            let stream = chumsky::Stream::from_iter(src.len()..src.len(), tokens);
            let errs = super::program_parser().parse(stream).unwrap_err();
            let e = &errs[0];
            let (line, col, _) = crate::line_col(src, e.span().start);
            (line, col, crate::format_parse_error(e))
        };

        let (line, col, msg) = first_err("x = [1, 2, 3\nprint(x)");
        assert_eq!((line, col), (2, 1), "got {msg}");
        assert!(msg.contains("identifier 'print'"), "got {msg}");

        let (line, col, msg) = first_err("xs = [1, 2 3]");
        assert_eq!((line, col), (1, 12), "got {msg}");
        assert!(msg.contains("integer 3"), "got {msg}");

        let (line, col, msg) = first_err("for i in range(3) {\n    print(i))\n}");
        assert_eq!((line, col), (2, 13), "got {msg}");
        assert!(msg.contains("')'"), "got {msg}");
        assert!(!msg.contains("RightParen"), "got {msg}");
    }

    #[test]
    fn parses_lambda_defaults_short_floats_and_unicode_idents() {
        use chumsky::Parser;
        use logos::Logos;
        let parse_ok = |src: &str| {
            let tokens = crate::lexer::Token::lexer(src)
                .spanned()
                .filter_map(|(t, s)| t.ok().map(|t| (t, s)));
            let stream = chumsky::Stream::from_iter(src.len()..src.len(), tokens);
            super::program_parser().parse(stream)
        };
        assert!(parse_ok("f = lambda a, b=2: a + b").is_ok());
        assert!(parse_ok("f = lambda a=1, b: a + b").is_err());
        assert!(parse_ok("f = lambda a, a: a").is_err());
        assert!(parse_ok("def f(a, a) { return a }").is_err());
        assert!(parse_ok("def f(a, *a) { return a }").is_err());
        assert!(parse_ok("def f(a, **a) { return a }").is_err());
        assert!(parse_ok("x = .5 + 5.").is_ok());
        assert!(parse_ok("r = 1..4").is_ok());
        assert!(parse_ok("café = 1\nα = café + 2").is_ok());
    }
}
