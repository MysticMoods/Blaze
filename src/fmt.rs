// src/fmt.rs
//! The source formatter behind `blaze fmt`.
//!
//! # Why this works on tokens rather than the AST
//!
//! The obvious way to write a formatter is to pretty-print the AST. That is the
//! wrong shape for Blaze, for two reasons that are properties of the language
//! rather than of this implementation:
//!
//! 1. **Comments are gone by then.** The lexer `logos::skip`s them, and no AST
//!    node has anywhere to put one. A formatter that deletes every comment is not
//!    a formatter.
//! 2. **`program_parser` sorts top-level items** into `Program { classes,
//!    functions, statements }`, so printing the AST back out would move every
//!    `def` above every statement. That is a rewrite, not a reformat.
//!
//! Working on the token stream avoids both, and buys the invariant this module
//! is built around:
//!
//! > **The token stream of the output is identical to the token stream of the
//! > input.**
//!
//! Blaze is whitespace-insensitive — whitespace and `#` comments are skipped, and
//! blocks are `{ }` — so the token stream *is* the program. Preserving it exactly
//! is therefore a proof that formatting cannot change what a program does. It is
//! checked over the whole test corpus in `tests::token_stream_is_preserved`.
//!
//! # What is normalized, and what is left alone
//!
//! Normalized: indentation (four spaces per nesting level), the space between
//! every pair of tokens, blank lines (at most one, and none against a delimiter),
//! trailing whitespace, and the final newline.
//!
//! **Left alone: where the lines break.** This is the one design decision worth
//! arguing about, and it follows from the same property as everything else. In a
//! whitespace-insensitive language a line break carries no meaning, so it is pure
//! authorial intent — and there is no statement terminator from which a formatter
//! could re-derive it. `async def add(a, b) { return a + b }` stays on one line;
//! a block the author spread over five lines keeps its five. The formatter fixes
//! how the code is *spaced*, not how it is *shaped*.
//!
//! The consequence is idempotence, which is the other invariant here: since the
//! output's line structure is the input's, formatting twice cannot differ from
//! formatting once (`tests::formatting_is_idempotent`).

use crate::lexer::Token;
use logos::Logos;

/// One indentation level. Four spaces, matching the `.bl` corpus.
const INDENT: &str = "    ";

/// A delimiter currently open, and — for a brace — which kind it is.
///
/// `{` is the only ambiguous one: it opens a block *or* a dict/set literal, and
/// the two want opposite spacing (`{ return 1 }` against `{1: 2}`). See
/// [`brace_is_literal`].
#[derive(Clone, Copy, PartialEq)]
enum Delim {
    Paren,
    Bracket,
    Block,
    Literal,
}

/// A token or a comment, with the whitespace that preceded it in the source.
struct Item {
    kind: Kind,
    /// The exact source text, so a string literal or a float is reproduced
    /// byte-for-byte rather than re-rendered.
    text: String,
    /// Newlines between this item and the previous one. The *only* layout
    /// information taken from the input.
    newlines: usize,
    /// How much whitespace separated it from the previous item. Two or more on
    /// one line is meaningful — see [`Emitter::emit`].
    gap: usize,
}

enum Kind {
    Tok(Token),
    Comment,
}

impl Item {
    fn token(&self) -> Option<&Token> {
        match &self.kind {
            Kind::Tok(t) => Some(t),
            Kind::Comment => None,
        }
    }
}

/// Format Blaze source.
///
/// Fails only on input the lexer cannot read; every lexable file has a
/// formatting. The caller is expected to have checked that it also *parses* —
/// see `main::fmt_file` — because the brace heuristics below assume a
/// well-formed program.
pub fn format(src: &str) -> Result<String, String> {
    // A UTF-8 BOM is not a token, and two files in this repository's own test
    // corpus carry one. Set it aside and put it back: a formatter changes layout,
    // not the encoding it was handed.
    let (bom, body) = match src.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", src),
    };

    let items = scan(body)?;
    if items.is_empty() {
        return Ok(bom.to_string());
    }
    Ok(bom.to_string() + &Emitter::new(dominant_newline(body)).run(&items))
}

/// The line ending to write: whichever the file mostly uses already.
///
/// Rewriting every line of a CRLF checkout into LF would be a diff the author did
/// not ask for. Taking the *majority* rather than "any CRLF at all" matters
/// because files with mixed endings exist — two in this repository — and a single
/// stray `\r\n` must not convert the whole file. Mixed input is normalized either
/// way, which is a thing a formatter should be doing.
fn dominant_newline(src: &str) -> &'static str {
    let crlf = src.matches("\r\n").count();
    let total = src.matches('\n').count();
    if crlf * 2 > total {
        "\r\n"
    } else {
        "\n"
    }
}

// --- scanning -----------------------------------------------------------------

/// Split the source into tokens and comments.
///
/// The lexer skips whitespace and comments, so both have to be recovered from the
/// gaps between token spans. Nothing else can appear in a gap, which is what makes
/// scanning for `#` here unambiguous — a `#` inside a string is inside that
/// string's span.
fn scan(src: &str) -> Result<Vec<Item>, String> {
    let mut items = Vec::new();
    let mut lexer = Token::lexer(src);
    let mut end = 0usize;

    while let Some(result) = lexer.next() {
        let span = lexer.span();
        let gap = &src[end..span.start];
        let newlines = harvest_comments(gap, &mut items);
        let token = result.map_err(|_| {
            let (line, col, _) = crate::line_col(src, span.start);
            format!(
                "cannot format: unrecognized input at line {}, column {}",
                line, col
            )
        })?;
        items.push(Item {
            kind: Kind::Tok(token),
            text: src[span.start..span.end].to_string(),
            newlines,
            gap: gap.len(),
        });
        end = span.end;
    }

    harvest_comments(&src[end..], &mut items);
    Ok(items)
}

/// Push every comment in `gap` onto `items`, and return the newlines left over
/// between the last one and whatever follows.
fn harvest_comments(gap: &str, items: &mut Vec<Item>) -> usize {
    let mut newlines = 0;
    let mut rest = gap;
    while let Some(start) = rest.find('#') {
        newlines += rest[..start].matches('\n').count();
        let end = rest[start..]
            .find('\n')
            .map(|i| start + i)
            .unwrap_or(rest.len());
        items.push(Item {
            kind: Kind::Comment,
            text: rest[start..end].trim_end().to_string(),
            newlines,
            gap: 1,
        });
        newlines = 0;
        rest = &rest[end..];
    }
    newlines + rest.matches('\n').count()
}

// --- emitting -----------------------------------------------------------------

struct Emitter<'a> {
    out: String,
    newline: &'a str,
    /// The open delimiters, each with the line it was opened on.
    stack: Vec<Delim>,
    opened_on: Vec<usize>,
    /// Counts line breaks written, so an opener knows its line.
    line: usize,

    /// The previous *token*; comments are skipped, since they carry no syntax.
    prev: Option<Token>,
    /// The previous token was a prefix operator (`-x`, `~x`, `*args`), which
    /// binds to its operand.
    prev_prefix: bool,
    /// The previous token was a property name — it followed a `.`. The parser
    /// accepts a keyword there (`gen.throw(e)`, `d.items()`), so `throw` in that
    /// position ends a value even though the statement keyword never does.
    prev_after_dot: bool,
    /// `lambda`s whose parameter colon has not been reached. Their parameters
    /// hold no colon, so the next one is theirs.
    lambdas_open: usize,
    /// The previous token was a lambda's colon, which is spaced as Python
    /// spaces it (`lambda x: x`) even inside brackets, where a colon would
    /// otherwise bound a slice.
    prev_lambda_colon: bool,
    started: bool,
}

impl<'a> Emitter<'a> {
    fn new(newline: &'a str) -> Self {
        Emitter {
            out: String::new(),
            newline,
            stack: Vec::new(),
            opened_on: Vec::new(),
            line: 0,
            prev: None,
            prev_prefix: false,
            prev_after_dot: false,
            lambdas_open: 0,
            prev_lambda_colon: false,
            started: false,
        }
    }

    /// How many distinct lines, before `line`, hold a delimiter still open.
    fn levels_below(&self, line: usize) -> usize {
        let mut lines: Vec<usize> = self.opened_on.iter().copied().filter(|&l| l < line).collect();
        lines.dedup();
        lines.len()
    }

    /// Whether the previous token ended a value, in context. Only differs from
    /// [`ends_value`] for a keyword used as a property name.
    fn prev_ends_value(&self, prev: &Token) -> bool {
        ends_value(prev) || self.prev_after_dot
    }

    fn run(mut self, items: &[Item]) -> String {
        let annotations = find_annotations(items);
        for (item, annotation) in items.iter().zip(annotations) {
            self.emit(item, annotation);
        }
        // Exactly one trailing newline, always.
        while self.out.ends_with('\n') || self.out.ends_with('\r') {
            self.out.pop();
        }
        self.out.push_str(self.newline);
        self.out
    }

    fn emit(&mut self, item: &Item, annotation: bool) {
        let token = item.token().cloned();

        // A closing delimiter belongs to the level it closes, so leave that level
        // before the indent is computed. Keep what was popped: whether a `}` was a
        // block or a literal decides its spacing, and nothing in the token itself
        // records that.
        let mut closed = None;
        let mut closed_line = None;
        if let Some(t) = &token {
            if is_closer(t) {
                closed = self.stack.pop();
                closed_line = self.opened_on.pop();
            }
        }

        let breaks = self.line_breaks(item, &token);
        if breaks > 0 {
            for _ in 0..breaks {
                self.out.push_str(self.newline);
            }
            self.line += 1;
            // One level per *line* holding an open delimiter, not one per
            // delimiter: `parse([` opens two on one line, and its contents sit
            // one level in. A line starting with a closer is indented as the
            // line that opened it was.
            let below = closed_line.unwrap_or(usize::MAX);
            for _ in 0..self.levels_below(below) {
                self.out.push_str(INDENT);
            }
        } else if self.started {
            let space = match (&token, &self.prev) {
                // A trailing comment sits two spaces off the code, as in Python.
                (None, _) => {
                    self.out.push(' ');
                    true
                }
                (Some(cur), Some(prev)) => self.needs_space(prev, cur, closed, item, annotation),
                (Some(_), None) => false,
            };
            if space {
                self.out.push(' ');
                // Blaze has no statement terminator, so when two statements share
                // a line the *only* thing separating them is a wide gap:
                // `global n  n = n + 1`. Collapsing that to one space would leave
                // the reader nothing to go on, so a deliberate gap is kept — at a
                // normalized width of two, the same as a trailing comment.
                if item.gap >= 2 {
                    self.out.push(' ');
                }
            }
        }

        self.out.push_str(&item.text);

        if let Some(t) = token {
            if let Some(delim) = opener_kind(&t, self.prev.as_ref(), &self.stack) {
                self.stack.push(delim);
                self.opened_on.push(self.line);
            }
            let after_a_value = self
                .prev
                .as_ref()
                .is_some_and(|p| self.prev_ends_value(p));
            self.prev_prefix = is_prefix_use(&t, after_a_value);
            self.prev_after_dot = matches!(self.prev, Some(Token::Dot | Token::QuestionDot));
            self.prev_lambda_colon = false;
            match t {
                Token::KwLambda => self.lambdas_open += 1,
                Token::Colon if self.lambdas_open > 0 => {
                    self.lambdas_open -= 1;
                    self.prev_lambda_colon = true;
                }
                _ => {}
            }
            self.prev = Some(t);
        }
        self.started = true;
    }

    /// How many newlines to write before this item: none, one, or two (a single
    /// blank line). Runs of blank lines collapse, and a blank line never sits
    /// immediately inside a delimiter.
    fn line_breaks(&self, item: &Item, token: &Option<Token>) -> usize {
        if !self.started {
            return 0;
        }
        if item.newlines == 0 {
            return 0;
        }
        let against_delimiter = self.prev.as_ref().is_some_and(is_opener)
            || token.as_ref().is_some_and(is_closer);
        if item.newlines >= 2 && !against_delimiter {
            2
        } else {
            1
        }
    }

    fn needs_space(
        &self,
        prev: &Token,
        cur: &Token,
        closed: Option<Delim>,
        item: &Item,
        annotation: bool,
    ) -> bool {
        use Token::*;

        // A prefix operator binds to its operand: `-1`, `~mask`, `*args`.
        if self.prev_prefix {
            return false;
        }

        // `.` binds tighter than anything, on both sides.
        // `a..b` and `a..=b` hug, as Rust and Kotlin write them.
        if matches!(prev, Dot | QuestionDot | DotDot | DotDotEq)
            || matches!(cur, Dot | QuestionDot | DotDot | DotDotEq)
        {
            return false;
        }
        // `...rest`, and `@decorator`.
        if matches!(prev, Ellipsis | At) {
            return false;
        }
        // A comma, or a `;` between statements, hugs what precedes it.
        if matches!(cur, Comma | Semicolon) {
            return false;
        }
        // A colon hugs what precedes it everywhere.
        if matches!(cur, Colon) {
            return false;
        }
        // `int?` — a postfix marker on a type, so it binds to the name before it.
        if matches!(cur, Question) {
            return false;
        }

        // Nothing between a delimiter and its own closer: `()`, `[]`, `{}`.
        if is_opener(prev) && is_closer(cur) {
            return false;
        }
        // Otherwise a block brace is spaced inside and the rest are not. These
        // come before the rule for what follows a colon, because by here a closer
        // has already been popped off the stack that rule consults.
        if is_opener(prev) {
            return matches!(prev, LeftBrace) && self.stack.last() == Some(&Delim::Block);
        }
        if is_closer(cur) {
            return closed == Some(Delim::Block);
        }

        // What follows a colon depends on whether it separates a key from a value
        // (`{1: 2}`) or bounds a slice (`xs[1:2]`), which the innermost open
        // delimiter decides.
        if matches!(prev, Colon) {
            return self.prev_lambda_colon || self.stack.last() != Some(&Delim::Bracket);
        }

        // A keyword argument or a parameter default binds tight: `f(key=neg)`,
        // `def f(n=1)`. Outside a parameter list the same token is an assignment
        // and gets its spaces. This is Python's rule, and it is why the innermost
        // delimiter has to be tracked at all.
        if matches!(prev, Assign) || matches!(cur, Assign) {
            return self.stack.last() != Some(&Delim::Paren);
        }

        // A call or a subscript hugs the thing it applies to.
        if matches!(cur, LeftParen) {
            // ...except that `who (str)` is an annotation, not a call, and the
            // token stream cannot tell them apart. Preserve the author's space.
            return !self.prev_ends_value(prev) || (annotation && item.gap > 0);
        }
        if matches!(cur, LeftBracket) {
            return !self.prev_ends_value(prev);
        }

        true
    }

}

// --- token classification -----------------------------------------------------

fn is_opener(t: &Token) -> bool {
    matches!(t, Token::LeftParen | Token::LeftBracket | Token::LeftBrace)
}

fn is_closer(t: &Token) -> bool {
    matches!(t, Token::RightParen | Token::RightBracket | Token::RightBrace)
}

/// The `Delim` a token opens, if it opens one.
fn opener_kind(t: &Token, prev: Option<&Token>, stack: &[Delim]) -> Option<Delim> {
    match t {
        Token::LeftParen => Some(Delim::Paren),
        Token::LeftBracket => Some(Delim::Bracket),
        Token::LeftBrace => Some(if brace_is_literal(prev, stack) {
            Delim::Literal
        } else {
            Delim::Block
        }),
        _ => None,
    }
}

/// Whether a token can end a value, and therefore whether what follows it is a
/// continuation (`f(x)`, `xs[0]`) rather than something new.
fn ends_value(t: &Token) -> bool {
    use Token::*;
    matches!(
        t,
        Identifier(_)
            | IntVal(_)
            | FloatVal(_)
            | StringVal(_)
            | FStringVal(_)
            | BytesVal(_)
            | RightParen
            | RightBracket
            | RightBrace
            | KwTrue
            | KwFalse
            | KwNil
            | KwSuper
            // `int?` ends a type, so a `(` after it is not a call: `f(x (int?))`.
            | Question
    )
}

/// Whether `{` opens a dict or set literal rather than a block.
///
/// There is no token that distinguishes them, so this reads the position: a
/// literal appears where a *value* is expected, a block where a value has just
/// finished (`while x {`) or after a keyword that introduces one (`else {`).
///
/// The one case it gets wrong is a dict literal as the else-arm of a ternary
/// (`a if c else {1: 2}`), which is spaced as a block. Only spacing is affected —
/// the token stream is untouched either way.
fn brace_is_literal(prev: Option<&Token>, stack: &[Delim]) -> bool {
    use Token::*;
    match prev {
        None => false,
        // `if x: { }` writes the optional colon before a block, but a colon
        // inside a literal or a subscript is separating a key or a slice bound.
        Some(Colon) => matches!(stack.last(), Some(Delim::Literal | Delim::Bracket | Delim::Paren)),
        Some(KwElse | KwTry | KwFinally) => false,
        Some(t) => !ends_value(t),
    }
}

/// Whether this `-`, `~`, or `*` is being used as a prefix rather than between
/// two operands: `x = -1`, `~mask`, `def f(*args)`.
fn is_prefix_use(t: &Token, after_a_value: bool) -> bool {
    match t {
        Token::Tilde => true,
        // `*` and `**` are binary between two values (`a * b`, `2 ** 3`) and
        // prefixes where no value precedes them (`*args`, `f(**opts)`). Position
        // is the only thing that tells them apart, exactly as in Python.
        Token::Minus | Token::Multiply | Token::Power => !after_a_value,
        _ => false,
    }
}

/// Mark every `(` that looks like a type annotation rather than a call.
///
/// `who (str)` and `print (1)` are the same shape to the lexer, and Blaze accepts
/// the annotation in parameter *and* assignment position, so neither the
/// surrounding tokens nor the position settles it. The compromise: a `(` whose
/// contents are type-shaped keeps whatever spacing the author gave it, and every
/// other `(` is closed up against its callee. That leaves `print (1)` fixed and
/// `who (str)` intact, and — since the output preserves the same spacing — it is
/// still idempotent.
fn find_annotations(items: &[Item]) -> Vec<bool> {
    let mut flags = vec![false; items.len()];
    for (i, item) in items.iter().enumerate() {
        if !matches!(item.token(), Some(Token::LeftParen)) {
            continue;
        }
        let mut depth = 0usize;
        let mut body = 0usize;
        for later in &items[i + 1..] {
            match later.token() {
                Some(Token::LeftParen) => break,
                Some(Token::RightParen) if depth == 0 => {
                    flags[i] = body > 0;
                    break;
                }
                Some(Token::LeftBracket) => {
                    depth += 1;
                    body += 1;
                }
                Some(Token::RightBracket) => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    body += 1;
                }
                // `?` and `|` are type-shaped too, so `n (int?)` and
                // `n (int | str)` are annotations rather than calls. `|` is also
                // an operator, but `(a | b)` of *identifiers* is bitwise-or on
                // two names, which nobody writes with a space before the paren —
                // and if they do, the space is preserved, not introduced.
                Some(Token::Identifier(_))
                | Some(Token::Comma)
                | Some(Token::Question)
                | Some(Token::Pipe) => body += 1,
                Some(_) => break,
                None => break,
            }
        }
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn fmt(src: &str) -> String {
        format(src).expect("lexes")
    }

    /// The tokens a source file reduces to, which formatting must not change.
    fn tokens(src: &str) -> Vec<Token> {
        Token::lexer(src).filter_map(|t| t.ok()).collect()
    }

    /// Every `.bl` file in the repository, which is the corpus the invariants
    /// below are checked against.
    fn corpus() -> Vec<PathBuf> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
        let mut files = Vec::new();
        for dir in [root.clone(), root.join("cases")] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "bl") {
                    files.push(path);
                }
            }
        }
        files.sort();
        assert!(files.len() > 40, "corpus looks wrong: {} files", files.len());
        files
    }

    // --- the two invariants ----------------------------------------------------

    /// The whole safety argument. Blaze skips whitespace and comments, so the
    /// token stream *is* the program: reproducing it exactly means formatting
    /// cannot change behaviour, whatever it does to the layout.
    #[test]
    fn token_stream_is_preserved() {
        for path in corpus() {
            let src = std::fs::read_to_string(&path).unwrap();
            assert_eq!(
                tokens(&fmt(&src)),
                tokens(&src),
                "formatting changed the tokens of {}",
                path.display()
            );
        }
    }

    /// Formatting twice must equal formatting once, or `--check` could never
    /// settle and the formatter would fight itself in review.
    #[test]
    fn formatting_is_idempotent() {
        for path in corpus() {
            let src = std::fs::read_to_string(&path).unwrap();
            let once = fmt(&src);
            assert_eq!(fmt(&once), once, "not idempotent: {}", path.display());
        }
    }

    /// A formatter that drops comments is not a formatter. They are skipped by
    /// the lexer, so this is the only thing checking they survive.
    #[test]
    fn comments_are_preserved() {
        for path in corpus() {
            let src = std::fs::read_to_string(&path).unwrap();
            let before = src.matches('#').count();
            let after = fmt(&src).matches('#').count();
            assert_eq!(before, after, "comments lost in {}", path.display());
        }
    }

    // --- layout ----------------------------------------------------------------

    #[test]
    fn indentation_follows_nesting() {
        assert_eq!(
            fmt("def f() {\nif x {\nreturn 1\n}\n}"),
            "def f() {\n    if x {\n        return 1\n    }\n}\n"
        );
    }

    #[test]
    fn range_literals_and_safe_navigation_hug() {
        assert_eq!(fmt("xs = 0 .. n\nys = 1 ..= 5\nz = a ?. b"), "xs = 0..n\nys = 1..=5\nz = a?.b\n");
        assert_eq!(fmt("y = a??b |> f"), "y = a ?? b |> f\n");
    }

    #[test]
    fn a_lambda_colon_is_spaced_even_inside_brackets() {
        assert_eq!(fmt("fs = [lambda:i for i in xs]"), "fs = [lambda: i for i in xs]\n");
        assert_eq!(fmt("xs[1:2]"), "xs[1:2]\n");
        assert_eq!(fmt("[lambda a,b:a[1:2]]"), "[lambda a, b: a[1:2]]\n");
    }

    #[test]
    fn several_brackets_opened_on_one_line_indent_once() {
        // `f([` opens two delimiters but one line: its contents sit one level
        // in, and `])` closes flush with the line that opened them.
        assert_eq!(
            fmt("xs = f([\n1,\n2,\n])"),
            "xs = f([\n    1,\n    2,\n])\n"
        );
        assert_eq!(
            fmt("def g() {\nh.append({\n\"k\": 1,\n})\n}"),
            "def g() {\n    h.append({\n        \"k\": 1,\n    })\n}\n"
        );
        // Opened on different lines, they still nest a level each.
        assert_eq!(
            fmt("f(\na[\n1\n]\n)"),
            "f(\n    a[\n        1\n    ]\n)\n"
        );
    }

    #[test]
    fn a_block_written_on_one_line_stays_on_one_line() {
        // The author's line structure is the only statement-boundary signal a
        // whitespace-insensitive language has, so it is preserved.
        assert_eq!(fmt("def f(){return 1}"), "def f() { return 1 }\n");
    }

    #[test]
    fn blank_lines_collapse_and_never_touch_a_delimiter() {
        assert_eq!(fmt("a = 1\n\n\n\nb = 2"), "a = 1\n\nb = 2\n");
        assert_eq!(fmt("def f() {\n\n    x = 1\n\n}"), "def f() {\n    x = 1\n}\n");
    }

    #[test]
    fn leading_and_trailing_blank_lines_go() {
        assert_eq!(fmt("\n\n\nx = 1\n\n\n"), "x = 1\n");
    }

    #[test]
    fn an_empty_file_stays_empty() {
        assert_eq!(fmt(""), "");
        assert_eq!(fmt("   \n\n  "), "");
    }

    #[test]
    fn crlf_input_keeps_its_line_endings() {
        assert_eq!(fmt("a = 1\r\nb = 2\r\n"), "a = 1\r\nb = 2\r\n");
        assert_eq!(fmt("a = 1\nb = 2\n"), "a = 1\nb = 2\n");
        // Mixed endings are normalized to whichever the file mostly uses -- one
        // stray `\r\n` must not convert an LF file.
        assert_eq!(fmt("a = 1\r\nb = 2\nc = 3\n"), "a = 1\nb = 2\nc = 3\n");
        assert_eq!(fmt("a = 1\nb = 2\r\nc = 3\r\n"), "a = 1\r\nb = 2\r\nc = 3\r\n");
    }

    /// Two files in `tests/` carry a UTF-8 BOM, which is not a token and which
    /// the lexer cannot read. It survives untouched.
    #[test]
    fn a_byte_order_mark_survives() {
        assert_eq!(fmt("\u{feff}x=1"), "\u{feff}x = 1\n");
        assert_eq!(fmt("\u{feff}"), "\u{feff}");
    }

    // --- spacing ---------------------------------------------------------------

    #[test]
    fn operators_are_spaced_and_calls_are_not() {
        assert_eq!(fmt("x=a+b*c"), "x = a + b * c\n");
        assert_eq!(fmt("print ( 1 , 2 )"), "print(1, 2)\n");
        assert_eq!(fmt("xs [ 0 ] . upper ( )"), "xs[0].upper()\n");
        assert_eq!(fmt("a<b<=c"), "a < b <= c\n");
        assert_eq!(fmt("f()(x)[0]"), "f()(x)[0]\n");
    }

    #[test]
    fn a_prefix_operator_binds_to_its_operand() {
        assert_eq!(fmt("x = - 1"), "x = -1\n");
        assert_eq!(fmt("y = a - - b"), "y = a - -b\n");
        assert_eq!(fmt("z = ~ mask & 0xFF"), "z = ~mask & 0xFF\n");
        assert_eq!(fmt("def f( * args ) { }"), "def f(*args) {}\n");
        assert_eq!(fmt("n = a * b"), "n = a * b\n");
        assert_eq!(fmt("p = 2 ** - 1"), "p = 2 ** -1\n");
    }

    /// The ambiguous one: `{` opens a block or a literal, and they want opposite
    /// spacing. Both spellings appear in the corpus.
    #[test]
    fn a_brace_is_spaced_as_a_block_or_hugged_as_a_literal() {
        assert_eq!(fmt("d={1:2}"), "d = {1: 2}\n");
        assert_eq!(fmt("s={1,2}"), "s = {1, 2}\n");
        assert_eq!(fmt("while x{y()}"), "while x { y() }\n");
        assert_eq!(fmt("if x in {1,2}{y()}"), "if x in {1, 2} { y() }\n");
        assert_eq!(fmt("d={\"k\":{1:2}}"), "d = {\"k\": {1: 2}}\n");
        assert_eq!(fmt("try{a()}catch e{b()}"), "try { a() } catch e { b() }\n");
        assert_eq!(fmt("if x:{y()}else{z()}"), "if x: { y() } else { z() }\n");
        assert_eq!(fmt("def f() { d = {} }"), "def f() { d = {} }\n");
    }

    #[test]
    fn a_colon_separates_a_key_but_bounds_a_slice() {
        assert_eq!(fmt("d = {\"a\" : 1}"), "d = {\"a\": 1}\n");
        assert_eq!(fmt("xs[1 : 3]"), "xs[1:3]\n");
        assert_eq!(fmt("xs[ : 3]"), "xs[:3]\n");
        assert_eq!(fmt("xs[1 : ]"), "xs[1:]\n");
        assert_eq!(fmt("xs[a:b:c]"), "xs[a:b:c]\n");
        // A dict inside a subscript still uses the dict rule.
        assert_eq!(fmt("f(d[{1 : 2}])"), "f(d[{1: 2}])\n");
    }

    #[test]
    fn patterns_and_decorators_hug_their_operand() {
        assert_eq!(
            fmt("match v{case [a, ... rest]{p(a)}}"),
            "match v { case [a, ...rest] { p(a) } }\n"
        );
        assert_eq!(fmt("@ property\ndef f() { }"), "@property\ndef f() {}\n");
    }

    /// `who (str)` is an annotation and `print (1)` is a call written badly; the
    /// tokens are the same shape, so only the contents distinguish them.
    #[test]
    fn a_type_annotation_keeps_its_space_but_a_call_does_not() {
        assert_eq!(
            fmt("def typed(who (str)) { return who }"),
            "def typed(who (str)) { return who }\n"
        );
        assert_eq!(fmt("print (1)"), "print(1)\n");
        assert_eq!(fmt("x (int) = 5"), "x (int) = 5\n");
        // Already tight? Left tight -- the formatter does not add the space.
        assert_eq!(fmt("def typed(who(str)) { return who }"),
                   "def typed(who(str)) { return who }\n");
    }

    /// `**` is exponentiation between two values and a keyword spread where no
    /// value precedes it. Nothing but position distinguishes them.
    #[test]
    fn a_double_star_is_a_prefix_only_where_no_value_precedes_it() {
        assert_eq!(fmt("f(**opts)"), "f(**opts)
");
        assert_eq!(fmt("f(a, **opts)"), "f(a, **opts)
");
        assert_eq!(fmt("x = 2 ** 3"), "x = 2 ** 3
");
        assert_eq!(fmt("x = 2**3"), "x = 2 ** 3
");
        // Both spreads in one call, neither spaced.
        assert_eq!(fmt("f(*xs, **opts)"), "f(*xs, **opts)
");
    }

    /// An optional or a union is still a type, so the annotation rule has to see
    /// through the `?` and the `|` that spell them.
    #[test]
    fn optional_and_union_annotations_are_not_read_as_calls() {
        assert_eq!(fmt("x (int?) = nil"), "x (int?) = nil\n");
        assert_eq!(fmt("x (int | str) = 1"), "x (int | str) = 1\n");
        assert_eq!(
            fmt("def f(v (list[int]?)) { return v }"),
            "def f(v (list[int]?)) { return v }\n"
        );
        // The `?` binds to the type it marks, however it was written.
        assert_eq!(fmt("x (int ?) = nil"), "x (int?) = nil\n");
    }

    // --- comments --------------------------------------------------------------

    #[test]
    fn a_trailing_comment_stays_on_its_line() {
        assert_eq!(fmt("x = 1 # why"), "x = 1  # why\n");
        assert_eq!(fmt("x = 1    #why"), "x = 1  #why\n");
    }

    #[test]
    fn an_own_line_comment_is_indented_with_its_block() {
        assert_eq!(
            fmt("def f() {\n# explain\nreturn 1\n}"),
            "def f() {\n    # explain\n    return 1\n}\n"
        );
    }

    #[test]
    fn a_file_of_only_comments_survives() {
        assert_eq!(fmt("# one\n# two\n"), "# one\n# two\n");
    }

    #[test]
    fn trailing_whitespace_in_a_comment_goes() {
        assert_eq!(fmt("x = 1  # note   \n"), "x = 1  # note\n");
    }

    // --- refusal ---------------------------------------------------------------

    #[test]
    fn unlexable_input_is_refused_rather_than_mangled() {
        let err = format("x = 1 $ 2").unwrap_err();
        assert!(err.contains("line 1"), "{}", err);
    }

    // --- the things a whitespace-insensitive language needs ---------------------

    /// Python's rule, and it needs the delimiter stack: the same token is an
    /// assignment at statement level and a keyword argument inside a call.
    #[test]
    fn a_keyword_argument_hugs_its_name_but_an_assignment_does_not() {
        assert_eq!(fmt("xs.sort(key = neg)"), "xs.sort(key=neg)\n");
        assert_eq!(fmt("def f(n = 1, m = 2) { }"), "def f(n=1, m=2) {}\n");
        assert_eq!(fmt("case Point(x = px) { }"), "case Point(x=px) {}\n");
        assert_eq!(fmt("x=1"), "x = 1\n");
        assert_eq!(fmt("f(a)[0]=1"), "f(a)[0] = 1\n");
        assert_eq!(fmt("d={\"k\":1}"), "d = {\"k\": 1}\n");
    }

    /// Blaze has no statement terminator, so two statements on one line are
    /// separated by nothing but space. Collapsing it would leave the reader no
    /// signal at all, so a deliberate gap survives at a normalized width.
    #[test]
    fn a_wide_gap_survives_because_it_separates_statements() {
        assert_eq!(
            fmt("def f() { global n  n = n + 1  return n }"),
            "def f() { global n  n = n + 1  return n }\n"
        );
        // ...but only where a space belongs at all; hugging still wins.
        assert_eq!(fmt("print(  1  )"), "print(1)\n");
        assert_eq!(fmt("xs  [  0  ]"), "xs[0]\n");
    }

    /// The parser accepts a keyword after a `.`, which is how `gen.throw(e)` is
    /// spelled. It ends a value there, so the call hugs it.
    #[test]
    fn a_keyword_used_as_a_property_name_still_ends_a_value() {
        assert_eq!(fmt("gen.throw (\"boom\")"), "gen.throw(\"boom\")\n");
        assert_eq!(fmt("gen.close()"), "gen.close()\n");
        // The statement keyword is untouched.
        assert_eq!(fmt("throw (\"boom\")"), "throw (\"boom\")\n");
    }
}
