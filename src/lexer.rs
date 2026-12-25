// src/lexer.rs
use logos::Logos;

/// Strip the `_` digit separators from a literal, keeping any radix prefix.
///
/// The value itself is parsed in [`crate::parser`], not here, because an integer
/// literal may be too large for an `i64` and the token has to be able to carry it
/// either way. `FloatVal` has always worked this way, for the unrelated reason
/// that `Token` must derive `Hash`.
fn strip_separators(raw: &str) -> String {
    raw.chars().filter(|c| *c != '_').collect()
}

/// Turn a raw string literal (quotes included) into its value.
///
/// Blaze strings are stored *without* their delimiters — `Value::Str` holds the
/// text itself, so this is the only place quotes are stripped. An unrecognized
/// escape keeps its backslash, matching Python.
/// The bytes a `b"..."` literal denotes, delimiters stripped and escapes
/// resolved.
///
/// Adds `\xNN` to the escapes `cook_string` knows, which is the only way to
/// write a byte that is not printable — and the reason a byte string needs its
/// own cooker rather than reusing the character one.
///
/// A non-ASCII character written literally contributes its **UTF-8 bytes**.
/// Python 3 rejects that outright; accepting it costs nothing, cannot be
/// ambiguous (the source is already UTF-8), and makes `b"café"` mean what a
/// reader would expect.
fn cook_bytes(raw: &str) -> Vec<u8> {
    let inner = strip_quotes(raw);

    let mut out = Vec::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        match chars.next() {
            Some('n') => out.push(b'\n'),
            Some('t') => out.push(b'\t'),
            Some('r') => out.push(b'\r'),
            Some('0') => out.push(0),
            Some('\\') => out.push(b'\\'),
            Some('"') => out.push(b'"'),
            Some('\'') => out.push(b'\''),
            Some('x') => {
                // Exactly two hex digits, as Python requires. Anything else
                // keeps its backslash rather than silently losing a byte, which
                // is what `cook_string` does with an unrecognized escape.
                let mut digits = String::new();
                for _ in 0..2 {
                    match chars.peek() {
                        Some(d) if d.is_ascii_hexdigit() => {
                            digits.push(*d);
                            chars.next();
                        }
                        _ => break,
                    }
                }
                match u8::from_str_radix(&digits, 16) {
                    Ok(byte) if digits.len() == 2 => out.push(byte),
                    _ => {
                        out.extend_from_slice(b"\\x");
                        out.extend_from_slice(digits.as_bytes());
                    }
                }
            }
            Some(other) => {
                out.push(b'\\');
                let mut buf = [0u8; 4];
                out.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
            }
            None => out.push(b'\\'),
        }
    }
    out
}

/// The rest of a triple-quoted literal whose opening `delimiter` was just
/// matched: everything up to the closing one, with escapes left for the
/// caller. A backslash always takes the next character with it, so `\"""`
/// does not close the string. `None` (unterminated) is a lexer error, which
/// every caller reports with its location.
fn triple_quoted(lex: &mut logos::Lexer<Token>, delimiter: &str) -> Option<String> {
    let rest = lex.remainder();
    let mut i = 0;
    while i < rest.len() {
        if rest[i..].starts_with(delimiter) {
            let inner = rest[..i].to_string();
            lex.bump(i + delimiter.len());
            return Some(inner);
        }
        let step = if rest[i..].starts_with('\\') { 2 } else { 1 };
        i += step;
        while i < rest.len() && !rest.is_char_boundary(i) {
            i += 1;
        }
    }
    None
}

fn cook_string(raw: &str) -> String {
    cook_inner(strip_quotes(raw))
}

/// The text between a literal's delimiters: one quote of either kind, or
/// three. `raw` starts at the opening quote (any `f`/`b`/`r` prefix removed).
fn strip_quotes(raw: &str) -> &str {
    for delimiter in ["\"\"\"", "'''", "\"", "'"] {
        if raw.len() >= 2 * delimiter.len() {
            if let Some(inner) = raw.strip_prefix(delimiter).and_then(|s| s.strip_suffix(delimiter)) {
                return inner;
            }
        }
    }
    raw
}

/// Resolve the escapes in a literal's contents.
fn cook_inner(inner: &str) -> String {
    if !inner.contains('\\') {
        return inner.to_string();
    }

    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('a') => out.push('\x07'),
            Some('b') => out.push('\x08'),
            Some('f') => out.push('\x0c'),
            Some('v') => out.push('\x0b'),
            // A code point by number: `\xNN`, `\uNNNN`, `\UNNNNNNNN`, each with
            // exactly that many hex digits, as in Python. Anything short or
            // not a character keeps its backslash, like an unknown escape.
            Some(e @ ('x' | 'u' | 'U')) => {
                let want = match e {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let mut digits = String::new();
                while digits.len() < want {
                    match chars.peek() {
                        Some(d) if d.is_ascii_hexdigit() => {
                            digits.push(*d);
                            chars.next();
                        }
                        _ => break,
                    }
                }
                let decoded = (digits.len() == want)
                    .then(|| u32::from_str_radix(&digits, 16).ok().and_then(char::from_u32))
                    .flatten();
                match decoded {
                    Some(ch) => out.push(ch),
                    None => {
                        out.push('\\');
                        out.push(e);
                        out.push_str(&digits);
                    }
                }
            }
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            // A backslash at the end of a line joins it to the next, as in
            // Python -- what makes a long triple-quoted string wrappable.
            Some('\n') => {}
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

// Added Eq and Hash here to make Chumsky happy!
#[derive(Logos, Debug, PartialEq, Eq, Hash, Clone)] 
pub enum Token {
    // --- Keywords ---
    #[token("def")] KwDef,
    #[token("class")] KwClass,
    #[token("if")] KwIf,
    #[token("else")] KwElse,
    /// `elif c { .. }` is exactly `else if c { .. }`. Blaze had only the second
    /// spelling, and because newlines mean nothing to the parser, the first
    /// did not fail to parse: `} elif c { .. }` read as the variable `elif`,
    /// the expression `c`, and a set literal, and failed only when run.
    #[token("elif")] KwElif,
    #[token("while")] KwWhile,
    #[token("return")] KwReturn,
    #[token("yield")] KwYield,
    #[token("import")] KwImport,
    #[token("from")] KwFrom,
    #[token("for")] KwFor,
    #[token("in")] KwIn,
    // The unit value. `Value::Nil` has always existed -- every function returns
    // something -- but until now there was no way to *write* one, so tests had to
    // obtain nil from a function that fell off its end.
    // Python's capitalised spellings are accepted for the three constants, so
    // pasted code runs: they lex to the very same tokens, and so are literals
    // everywhere a lowercase one is (patterns, narrowing, constants).
    #[token("nil")]
    #[token("None")] KwNil,
    #[token("true")]
    #[token("True")] KwTrue,
    #[token("false")]
    #[token("False")] KwFalse,
    #[token("and")] KwAnd,
    #[token("or")] KwOr,
    #[token("not")] KwNot,
    #[token("try")] KwTry,
    #[token("catch")] KwCatch,
    /// Python's spelling of `catch`: `except ValueError as e { }`.
    #[token("except")] KwExcept,
    #[token("new")] KwNew,
    #[token("extends")] KwExtends,
    #[token("break")] KwBreak,
    #[token("continue")] KwContinue,
    #[token("global")] KwGlobal,
    // Python's empty statement, for a body that must say something.
    #[token("pass")] KwPass,
    #[token("nonlocal")] KwNonlocal,
    // `raise` is Python's spelling of `throw`, and lexes to the same token.
    #[token("throw")]
    #[token("raise")] KwThrow,
    #[token("finally")] KwFinally,
    #[token("super")] KwSuper,
    #[token("assert")] KwAssert,
    #[token("with")] KwWith,
    #[token("@")] At,
    #[token("as")] KwAs,
    #[token("del")] KwDel,
    #[token("is")] KwIs,
    // Hard keywords, not Python's soft ones. Making them soft would mean deciding
    // between a keyword and an identifier from context, which chumsky's
    // backtracking makes expensive and error-prone; the cost is that `match` and
    // `case` are no longer available as variable names.
    #[token("match")] KwMatch,
    #[token("case")] KwCase,
    #[token("async")] KwAsync,
    #[token("lambda")] KwLambda,
    #[token("await")] KwAwait,


    // --- Identifiers ---
    #[regex(r"[\p{XID_Start}_][\p{XID_Continue}]*", |lex| lex.slice().to_string())]
    Identifier(String),

    // --- Syntax Symbols ---
    #[token("(")] LeftParen,
    #[token(")")] RightParen,
    #[token("{")] LeftBrace,
    #[token("}")] RightBrace,
    #[token("[")] LeftBracket,
    #[token("]")] RightBracket,
    #[token(".")] Dot,
    #[token(":")] Colon,
    #[token(":=")] Walrus,
    #[token(",")] Comma,
    /// An optional statement separator: `a = 1; b = 2`. Blaze needs none --
    /// a statement ends where the next begins -- but Python allows one, and
    /// pasted code uses it.
    #[token(";")] Semicolon,

    // --- Compound assignment ---
    // Declared before the bare operators so the longer form wins the match.
    #[token("**=")] PowAssign,
    #[token("//=")] FloorDivAssign,
    #[token("+=")] PlusAssign,
    #[token("-=")] MinusAssign,
    #[token("*=")] MulAssign,
    #[token("/=")] DivAssign,
    #[token("%=")] ModAssign,

    // --- Operators ---
    // Longest-match wins, so this beats `-` followed by `>`.
    #[token("->")] Arrow,
    #[token("=")] Assign,
    #[token("==")] Equals,
    #[token("!=")] NotEquals,
    #[token(">=")] GreaterThanEq,
    #[token("<=")] LessThanEq,
    #[token(">")] GreaterThan,
    #[token("<")] LessThan,
    #[token("+")] Plus,
    #[token("-")] Minus,
    #[token("**")] Power,
    #[token("*")] Multiply,
    #[token("//")] FloorDivide,
    #[token("/")] Divide,
    #[token("%")] Modulo,

    // --- Bitwise ---
    // Shifts precede the comparison operators so `<<` is not read as two `<`.
    #[token("<<")] Shl,
    #[token(">>")] Shr,
    #[token("&")] Ampersand,
    #[token("|")] Pipe,
    /// `x |> f(y)` is `f(x, y)`. From Elixir and F#.
    #[token("|>")] PipeArrow,
    // `...rest` in a sequence pattern. Logos prefers the longest match, so this
    // wins over three `Dot`s.
    #[token("...")] Ellipsis,
    /// `a..b`, a range excluding `b`, and `a..=b`, including it. From Rust
    /// and Kotlin.
    #[token("..")] DotDot,
    #[token("..=")] DotDotEq,
    #[token("^")] Caret,
    #[token("~")] Tilde,

    // Only ever a type annotation's `int?`. It is not an operator, so it appears
    // nowhere in the expression grammar.
    #[token("?")] Question,
    /// `a ?? b`: `a`, unless it is nil. From C#, Swift, and Kotlin.
    #[token("??")] Coalesce,
    /// `a?.b`: nil if `a` is, short-circuiting the rest of the chain.
    #[token("?.")] QuestionDot,



    // --- Values ---
    // Radix-prefixed forms come first so the decimal rule cannot claim the
    // leading `0`. Underscores are digit separators and are stripped.
    //
    // Stored as the literal text, radix prefix included, so a value too large for
    // an `i64` still lexes; the parser decides between `Int` and a bignum.
    #[regex("0[xX][0-9a-fA-F_]+", |lex| strip_separators(lex.slice()))]
    #[regex("0[bB][01_]+", |lex| strip_separators(lex.slice()))]
    #[regex("0[oO][0-7_]+", |lex| strip_separators(lex.slice()))]
    #[regex("[0-9][0-9_]*", |lex| strip_separators(lex.slice()))]
    IntVal(String),

    // Stored as a String so Token can derive Hash, which chumsky requires.
    #[regex(r"[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9]+)?", |lex| lex.slice().replace('_', ""))]
    #[regex(r"\.[0-9][0-9_]*([eE][+-]?[0-9]+)?", |lex| lex.slice().replace('_', ""))]
    #[regex(r"[0-9][0-9_]*[eE][+-]?[0-9]+", |lex| lex.slice().replace('_', ""))]
    FloatVal(String),

    // Allows escaped characters inside the literal, including \" and \\.
    // Either quote, as in Python: `'it\'s'` and `"say \"hi\""`, and so
    // `f"{d['key']}"` -- a string inside an f-string hole. A triple quote is
    // scanned by `triple_quoted` (a regex for it is fragile around escapes);
    // Logos takes the longest match, so `"""` beats the empty string `""`. A
    // raw string (`r"\d+"`) keeps every backslash, for regular expressions.
    #[regex(r#""([^"\\]|\\.)*""#, |lex| cook_string(lex.slice()))]
    #[regex(r#"'([^'\\]|\\.)*'"#, |lex| cook_string(lex.slice()))]
    #[token("\"\"\"", |lex| triple_quoted(lex, "\"\"\"").map(|t| cook_inner(&t)))]
    #[token("'''", |lex| triple_quoted(lex, "'''").map(|t| cook_inner(&t)))]
    #[regex(r#"[rR]"([^"\\]|\\.)*""#, |lex| strip_quotes(&lex.slice()[1..]).to_string())]
    #[regex(r#"[rR]'([^'\\]|\\.)*'"#, |lex| strip_quotes(&lex.slice()[1..]).to_string())]
    #[token("r\"\"\"", |lex| triple_quoted(lex, "\"\"\""))]
    #[token("r'''", |lex| triple_quoted(lex, "'''"))]
    StringVal(String),

    // Interpolated string: f"total is {a + b}". Escapes are resolved here, but
    // the `{...}` holes are left intact for the parser to split and re-parse.
    #[regex(r#"f"([^"\\]|\\.)*""#, |lex| cook_string(&lex.slice()[1..]))]
    #[regex(r#"f'([^'\\]|\\.)*'"#, |lex| cook_string(&lex.slice()[1..]))]
    #[token("f\"\"\"", |lex| triple_quoted(lex, "\"\"\"").map(|t| cook_inner(&t)))]
    #[token("f'''", |lex| triple_quoted(lex, "'''").map(|t| cook_inner(&t)))]
    FStringVal(String),

    // Byte string: b"PNG\x89". Logos prefers the longest match, so this wins
    // over an identifier `b` followed by a string.
    #[regex(r#"b"([^"\\]|\\.)*""#, |lex| cook_bytes(&lex.slice()[1..]))]
    #[regex(r#"b'([^'\\]|\\.)*'"#, |lex| cook_bytes(&lex.slice()[1..]))]
    BytesVal(Vec<u8>),

    // Skip whitespace and comments.
    //
    // `\r` belongs here for CRLF sources. It used to be missing, which made every
    // carriage return an *error* token -- invisible only because every caller
    // filters lexer errors out before parsing. The formatter cannot: it has to
    // reproduce the file it read, so it refuses input it cannot lex.
    #[regex(r"[ \t\r\n\f]+", logos::skip)]
    #[regex(r"#[^\n]*", logos::skip)]
    Error,
}

/// What to call an invalid span in a message. A literal that never closes
/// lexes as an error at its opening quote, and "unrecognized `\"\"\"`" would
/// not say what is actually wrong.
pub fn describe_invalid(text: &str) -> String {
    let unprefixed = text.trim_start_matches(['f', 'b', 'r', 'R']);
    if unprefixed.starts_with('"') || unprefixed.starts_with('\'') {
        "unterminated string literal".to_string()
    } else {
        format!("unrecognized {:?}", text)
    }
}

/// Byte ranges of `code` that are not any token: a stray `$` or backtick, an
/// unterminated string.
///
/// Every caller used to `filter_map` these out of the token stream before
/// parsing, so an invalid character simply **vanished**: `x = 10 $ 3` ran as
/// `x = 10` followed by a bare `3`, with no diagnostic at all. Anything that
/// parses source has to check this first and refuse.
///
/// A leading UTF-8 byte-order mark is not an error. Editors write one, and the
/// formatter already preserves it.
pub fn invalid_spans(code: &str) -> Vec<std::ops::Range<usize>> {
    let bom = if code.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let mut spans: Vec<std::ops::Range<usize>> = Vec::new();
    for (token, span) in Token::lexer(code).spanned() {
        if !matches!(token, Err(_) | Ok(Token::Error)) || span.end <= bom {
            continue;
        }
        // Adjacent bad bytes are one problem, not one per character.
        match spans.last_mut() {
            Some(last) if last.end == span.start => last.end = span.end,
            _ => spans.push(span),
        }
    }
    spans
}

/// Maximum bracket/brace/paren nesting depth accepted by the parser.
/// Keeps hostile deeply nested input from aborting the process via stack
/// overflow or panicking inside chumsky's `stacker`.
pub const MAX_NESTING_DEPTH: usize = 512;

/// Maximum chained operators in a single expression. Flat left-deep chains
/// like `1 + 1 + ...` (100k terms) build ASTs deep enough to overflow the
/// native stack during drop, typechecking, or compilation.
pub const MAX_EXPR_CHAIN: usize = 1024;

/// Reject input whose bracket nesting or operator chain depth would overflow
/// the native stack during parsing or AST traversal.
pub fn check_syntax_limits(code: &str) -> Result<(), (std::ops::Range<usize>, String)> {
    let mut chain_stack: Vec<usize> = vec![0];
    let mut prev_was_value = false;

    for (token, span) in Token::lexer(code).spanned() {
        let Ok(tok) = token else {
            continue;
        };
        match tok {
            Token::LeftParen | Token::LeftBracket | Token::LeftBrace => {
                if chain_stack.len() >= MAX_NESTING_DEPTH {
                    return Err((
                        span,
                        format!("nesting depth exceeds limit of {MAX_NESTING_DEPTH}"),
                    ));
                }
                chain_stack.push(0);
                prev_was_value = false;
            }
            Token::RightParen | Token::RightBracket | Token::RightBrace => {
                if chain_stack.len() > 1 {
                    chain_stack.pop();
                }
                if let Some(top) = chain_stack.last_mut() {
                    *top = 0;
                }
                prev_was_value = true;
            }
            Token::Plus
            | Token::Minus
            | Token::Multiply
            | Token::Divide
            | Token::FloorDivide
            | Token::Modulo
            | Token::Power
            | Token::Shl
            | Token::Shr
            | Token::Ampersand
            | Token::Pipe
            | Token::PipeArrow
            | Token::Caret
            | Token::Tilde
            | Token::Equals
            | Token::NotEquals
            | Token::LessThan
            | Token::LessThanEq
            | Token::GreaterThan
            | Token::GreaterThanEq
            | Token::Coalesce
            | Token::KwAnd
            | Token::KwOr
            | Token::KwNot
            | Token::KwIs
            | Token::KwIn => {
                if let Some(top) = chain_stack.last_mut() {
                    *top += 1;
                    if *top > MAX_EXPR_CHAIN {
                        return Err((
                            span,
                            format!(
                                "expression too deeply chained (exceeds limit of {MAX_EXPR_CHAIN} operators)"
                            ),
                        ));
                    }
                }
                prev_was_value = false;
            }
            Token::Comma
            | Token::Semicolon
            | Token::Colon
            | Token::Assign
            | Token::PlusAssign
            | Token::MinusAssign
            | Token::MulAssign
            | Token::DivAssign
            | Token::FloorDivAssign
            | Token::ModAssign
            | Token::PowAssign
            | Token::KwDef
            | Token::KwClass
            | Token::KwIf
            | Token::KwElif
            | Token::KwElse
            | Token::KwWhile
            | Token::KwFor
            | Token::KwReturn
            | Token::KwYield
            | Token::KwImport
            | Token::KwFrom
            | Token::KwTry
            | Token::KwCatch
            | Token::KwExcept
            | Token::KwFinally
            | Token::KwWith
            | Token::KwMatch
            | Token::KwCase
            | Token::KwBreak
            | Token::KwContinue
            | Token::KwPass
            | Token::KwThrow
            | Token::KwAssert
            | Token::KwDel
            | Token::KwGlobal
            | Token::KwNonlocal => {
                if let Some(top) = chain_stack.last_mut() {
                    *top = 0;
                }
                prev_was_value = false;
            }
            Token::Identifier(_)
            | Token::IntVal(_)
            | Token::FloatVal(_)
            | Token::StringVal(_)
            | Token::FStringVal(_)
            | Token::BytesVal(_)
            | Token::KwTrue
            | Token::KwFalse
            | Token::KwNil
            | Token::KwSuper => {
                // Two adjacent values without an operator indicate a new statement.
                if prev_was_value {
                    if let Some(top) = chain_stack.last_mut() {
                        *top = 0;
                    }
                }
                prev_was_value = true;
            }
            _ => {}
        }
    }
    Ok(())
}

impl Token {
    /// If this token is a keyword, its spelling.
    ///
    /// The parser accepts any keyword as a property name after a `.` — nothing
    /// else can follow one, so `gen.throw(e)` and `obj.match` are unambiguous —
    /// and reads the name from here, so a new keyword is spelled in one place.
    pub fn keyword_name(&self) -> Option<&'static str> {
        match self {
            Token::KwDef => Some("def"),
            Token::KwClass => Some("class"),
            Token::KwIf => Some("if"),
            Token::KwElse => Some("else"),
            Token::KwElif => Some("elif"),
            Token::KwWhile => Some("while"),
            Token::KwReturn => Some("return"),
            Token::KwYield => Some("yield"),
            Token::KwImport => Some("import"),
            Token::KwFrom => Some("from"),
            Token::KwFor => Some("for"),
            Token::KwIn => Some("in"),
            Token::KwNil => Some("nil"),
            Token::KwTrue => Some("true"),
            Token::KwFalse => Some("false"),
            Token::KwAnd => Some("and"),
            Token::KwOr => Some("or"),
            Token::KwNot => Some("not"),
            Token::KwTry => Some("try"),
            Token::KwCatch => Some("catch"),
            Token::KwNew => Some("new"),
            Token::KwExtends => Some("extends"),
            Token::KwBreak => Some("break"),
            Token::KwContinue => Some("continue"),
            Token::KwGlobal => Some("global"),
            Token::KwPass => Some("pass"),
            Token::KwNonlocal => Some("nonlocal"),
            Token::KwThrow => Some("throw"),
            Token::KwFinally => Some("finally"),
            Token::KwSuper => Some("super"),
            Token::KwAssert => Some("assert"),
            Token::KwWith => Some("with"),
            Token::KwAs => Some("as"),
            Token::KwDel => Some("del"),
            Token::KwIs => Some("is"),
            Token::KwMatch => Some("match"),
            Token::KwCase => Some("case"),
            Token::KwAsync => Some("async"),
            Token::KwAwait => Some("await"),
            Token::KwLambda => Some("lambda"),
            Token::KwExcept => Some("except"),
            _ => None,
        }
    }

    /// A short, human-readable name for error messages (e.g. `'='`, `')'`,
    /// `identifier 'x'`, `'as'`), instead of Rust's `Debug` variant names.
    pub fn display_name(&self) -> String {
        if let Some(kw) = self.keyword_name() {
            return format!("'{kw}'");
        }
        match self {
            Token::Identifier(s) => format!("identifier '{s}'"),
            Token::IntVal(s) => format!("integer {s}"),
            Token::FloatVal(s) => format!("float {s}"),
            Token::StringVal(s) => {
                if s.len() <= 24 {
                    format!("string {s:?}")
                } else {
                    "string".to_string()
                }
            }
            Token::FStringVal(_) => "f-string".to_string(),
            Token::BytesVal(_) => "bytes literal".to_string(),
            Token::LeftParen => "'('".to_string(),
            Token::RightParen => "')'".to_string(),
            Token::LeftBrace => "'{'".to_string(),
            Token::RightBrace => "'}'".to_string(),
            Token::LeftBracket => "'['".to_string(),
            Token::RightBracket => "']'".to_string(),
            Token::Dot => "'.'".to_string(),
            Token::Colon => "':'".to_string(),
            Token::Walrus => "':='".to_string(),
            Token::Comma => "','".to_string(),
            Token::Semicolon => "';'".to_string(),
            Token::At => "'@'".to_string(),
            Token::PowAssign => "'**='".to_string(),
            Token::FloorDivAssign => "'//='".to_string(),
            Token::PlusAssign => "'+='".to_string(),
            Token::MinusAssign => "'-='".to_string(),
            Token::MulAssign => "'*='".to_string(),
            Token::DivAssign => "'/='".to_string(),
            Token::ModAssign => "'%='".to_string(),
            Token::Arrow => "'->'".to_string(),
            Token::Assign => "'='".to_string(),
            Token::Equals => "'=='".to_string(),
            Token::NotEquals => "'!='".to_string(),
            Token::GreaterThanEq => "'>='".to_string(),
            Token::LessThanEq => "'<='".to_string(),
            Token::GreaterThan => "'>'".to_string(),
            Token::LessThan => "'<'".to_string(),
            Token::Plus => "'+'".to_string(),
            Token::Minus => "'-'".to_string(),
            Token::Power => "'**'".to_string(),
            Token::Multiply => "'*'".to_string(),
            Token::FloorDivide => "'//'".to_string(),
            Token::Divide => "'/'".to_string(),
            Token::Modulo => "'%'".to_string(),
            Token::Shl => "'<<'".to_string(),
            Token::Shr => "'>>'".to_string(),
            Token::Ampersand => "'&'".to_string(),
            Token::Pipe => "'|'".to_string(),
            Token::PipeArrow => "'|>'".to_string(),
            Token::Ellipsis => "'...'".to_string(),
            Token::DotDot => "'..'".to_string(),
            Token::DotDotEq => "'..='".to_string(),
            Token::Caret => "'^'".to_string(),
            Token::Tilde => "'~'".to_string(),
            Token::Question => "'?'".to_string(),
            Token::Coalesce => "'??'".to_string(),
            Token::QuestionDot => "'?.'".to_string(),
            Token::Error => "invalid token".to_string(),
            // Keywords are handled above by `keyword_name()`.
            _ => format!("{self:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_input_is_reported_not_dropped() {
        assert_eq!(invalid_spans("x = 10 $ 3"), vec![7..8]);
        // A run of bad characters is one span.
        assert_eq!(invalid_spans("a = 1 $$ 2"), vec![6..8]);
        assert_eq!(invalid_spans("print(\"open"), vec![6..11]);
        assert!(invalid_spans("x = 1  # $ in a comment is fine").is_empty());
        assert!(invalid_spans("s = \"$ in a string\"").is_empty());
        assert!(invalid_spans("\u{feff}print(1)").is_empty());
        assert!(invalid_spans("x = 1\r\ny = 2\r\n").is_empty());
    }

    #[test]
    fn the_repository_corpus_has_no_invalid_input() {
        // Refusing invalid input must not refuse any real program.
        fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|e| e == "bl") {
                    let code = std::fs::read_to_string(&path).unwrap();
                    let bad = invalid_spans(&code);
                    if !bad.is_empty() {
                        found.push(format!("{}: {:?}", path.display(), bad));
                    }
                }
            }
        }
        let mut found = Vec::new();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        walk(&root.join("src"), &mut found);
        walk(&root.join("tests"), &mut found);
        walk(&root.join("lsp"), &mut found);
        assert!(found.is_empty(), "{:#?}", found);
    }

    #[test]
    fn every_keyword_has_its_spelling() {
        // Read from this file's own `#[token("...")]` attributes, so a keyword
        // added later is covered without anyone remembering to list it here —
        // and without `keyword_name`, it would be unreachable after a `.`.
        let source = include_str!("lexer.rs");
        let words: Vec<&str> = source
            .split("#[token(\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .filter(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase()))
            .collect();
        assert!(words.len() >= 37, "found only {:?}", words);
        // An alias (`raise` for `throw`) names its canonical keyword, and the
        // canonical name lexes back to the same token -- which is the property
        // a `.` relies on.
        for word in words {
            let token = Token::lexer(word).next().and_then(|t| t.ok());
            let name = token.as_ref().and_then(|t| t.keyword_name());
            assert!(name.is_some(), "keyword {:?} lexed as {:?}", word, token);
            let again = Token::lexer(name.unwrap()).next().and_then(|t| t.ok());
            assert_eq!(again, token, "{:?} does not round-trip through {:?}", word, name);
        }
    }

    fn lex(src: &str) -> Vec<Token> {
        Token::lexer(src).filter_map(|t| t.ok()).collect()
    }

    #[test]
    fn strings_are_stored_without_delimiters() {
        assert_eq!(cook_string(r#""hi""#), "hi");
        assert_eq!(cook_string(r#""""#), "");
    }

    #[test]
    fn escapes_are_resolved() {
        assert_eq!(cook_string(r#""a\nb""#), "a\nb");
        assert_eq!(cook_string(r#""a\tb""#), "a\tb");
        assert_eq!(cook_string(r#""say \"hi\"""#), "say \"hi\"");
        assert_eq!(cook_string(r#""back\\slash""#), "back\\slash");
    }

    #[test]
    fn unknown_escapes_keep_their_backslash() {
        // Matches Python, rather than erroring or silently dropping the escape.
        assert_eq!(cook_string(r#""\d""#), "\\d");
    }

    #[test]
    fn string_literal_may_contain_escaped_quotes() {
        assert_eq!(
            lex(r#""a\"b""#),
            vec![Token::StringVal("a\"b".to_string())]
        );
    }

    /// The lexer keeps a literal's text; parsing it is the parser's job, because
    /// a literal may be too large for an `i64` and this is where that used to
    /// become an error.
    #[test]
    fn an_integer_literal_keeps_its_text_and_loses_its_separators() {
        assert_eq!(lex("1_000"), vec![Token::IntVal("1000".into())]);
        assert_eq!(lex("0xFF"), vec![Token::IntVal("0xFF".into())]);
        assert_eq!(lex("0b1010"), vec![Token::IntVal("0b1010".into())]);
        // Far past `i64::MAX`, and no longer an error token.
        assert_eq!(
            lex("123456789012345678901234567890"),
            vec![Token::IntVal("123456789012345678901234567890".into())]
        );
    }

    #[test]
    fn compound_operators_win_over_their_prefixes() {
        assert_eq!(lex("+="), vec![Token::PlusAssign]);
        assert_eq!(lex("//="), vec![Token::FloorDivAssign]);
        assert_eq!(lex("**="), vec![Token::PowAssign]);
        // ...and the bare forms still lex correctly.
        assert_eq!(lex("//"), vec![Token::FloorDivide]);
        assert_eq!(lex("**"), vec![Token::Power]);
    }

    #[test]
    fn comments_and_whitespace_are_skipped() {
        assert_eq!(
            lex("1 # trailing\n2"),
            vec![Token::IntVal("1".into()), Token::IntVal("2".into())]
        );
    }

    #[test]
    fn syntax_limits_reject_deep_nesting_and_long_chains() {
        assert!(check_syntax_limits(&format!("x = {}1{}", "[".repeat(50), "]".repeat(50))).is_ok());
        assert!(check_syntax_limits(&format!("x = {}1{}", "[".repeat(5000), "]".repeat(5000))).is_err());
        assert!(check_syntax_limits(&format!("x = {}1{}", "(".repeat(20000), ")".repeat(20000))).is_err());
        let long_chain = format!("print({})", std::iter::repeat_n("1", 2000).collect::<Vec<_>>().join(" + "));
        assert!(check_syntax_limits(&long_chain).is_err());
        // Many separate statements and list elements must not trip the chain limit.
        let many_stmts = "a + b\n".repeat(2000);
        assert!(check_syntax_limits(&many_stmts).is_ok());
        let big_list = format!("xs = [{}]", std::iter::repeat_n("1", 2000).collect::<Vec<_>>().join(", "));
        assert!(check_syntax_limits(&big_list).is_ok());
    }
}