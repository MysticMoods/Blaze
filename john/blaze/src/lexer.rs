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

#[cfg(test)]
mod tests {
    use super::*;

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