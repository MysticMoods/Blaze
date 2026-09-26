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
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw);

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

fn cook_string(raw: &str) -> String {
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw);

    if !inner.contains('\\') {
        return inner.to_string();
    }

    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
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
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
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
    #[token("nil")] KwNil,
    #[token("true")] KwTrue,
    #[token("false")] KwFalse,
    #[token("and")] KwAnd,
    #[token("or")] KwOr,
    #[token("not")] KwNot,
    #[token("try")] KwTry,
    #[token("catch")] KwCatch,
    #[token("new")] KwNew,
    #[token("extends")] KwExtends,
    #[token("break")] KwBreak,
    #[token("continue")] KwContinue,
    #[token("global")] KwGlobal,
    #[token("nonlocal")] KwNonlocal,
    #[token("throw")] KwThrow,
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
    #[token("await")] KwAwait,


    // --- Identifiers ---
    #[regex("[a-zA-Z_][a-zA-Z0-9_]*", |lex| lex.slice().to_string())]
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
    #[token(",")] Comma,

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
    // `...rest` in a sequence pattern. Logos prefers the longest match, so this
    // wins over three `Dot`s.
    #[token("...")] Ellipsis,
    #[token("^")] Caret,
    #[token("~")] Tilde,

    // Only ever a type annotation's `int?`. It is not an operator, so it appears
    // nowhere in the expression grammar.
    #[token("?")] Question,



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
    #[regex(r"[0-9][0-9_]*[eE][+-]?[0-9]+", |lex| lex.slice().replace('_', ""))]
    FloatVal(String),

    // Allows escaped characters inside the literal, including \" and \\.
    #[regex(r#""([^"\\]|\\.)*""#, |lex| cook_string(lex.slice()))]
    StringVal(String),

    // Interpolated string: f"total is {a + b}". Escapes are resolved here, but
    // the `{...}` holes are left intact for the parser to split and re-parse.
    #[regex(r#"f"([^"\\]|\\.)*""#, |lex| cook_string(&lex.slice()[1..]))]
    FStringVal(String),

    // Byte string: b"PNG\x89". Logos prefers the longest match, so this wins
    // over an identifier `b` followed by a string.
    #[regex(r#"b"([^"\\]|\\.)*""#, |lex| cook_bytes(&lex.slice()[1..]))]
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
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for word in words {
            let token = Token::lexer(word).next().and_then(|t| t.ok());
            assert_eq!(
                token.as_ref().and_then(|t| t.keyword_name()),
                Some(word),
                "keyword {:?} lexed as {:?}",
                word,
                token
            );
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
}