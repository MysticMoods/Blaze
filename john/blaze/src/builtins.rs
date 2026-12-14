//! Methods on the primitive types: `str`, `list`, and `dict`.
//!
//! The set of names here is CPython's, deliberately: 46 of `str`'s 47 methods,
//! all 11 of `list`'s, and all 11 of `dict`'s. Matching an external standard
//! means "complete" is something that can be checked rather than declared, and
//! `tests/cases/methods_*.bl` diffs the results against CPython's.
//!
//! # Resolution
//!
//! [`method_for`] maps a receiver type and a name to an implementation
//! *directly*, without going through the global namespace. That matters now
//! that the names include `count`, `index`, `copy`, and `format`: resolving
//! through globals, as method dispatch used to, meant a user writing
//! `count = 0` would break every `xs.count(...)` in the program.
//!
//! Each implementation is also registered as a free function by [`install`], so
//! `xs.count(1)` and `count(xs, 1)` remain two spellings of one function — but
//! shadowing the free function no longer breaks the method.
//!
//! # Where these differ from CPython
//!
//! - `encode`/`decode` are UTF-8 only.
//! - `format` takes positional fields only (`{}`, `{0}`); a plain builtin
//!   cannot receive keyword arguments. Use `format_map` with a dict for named
//!   fields.
//! - `isidentifier` follows *Blaze's* lexer, not Python's Unicode rules.
//! - `isdecimal`/`isdigit` recognise ASCII digits only; `isnumeric` is Unicode.
//! - `casefold` is `to_lowercase`, which differs for a few characters (`ß`).

use crate::instructions::{format_float, format_value, Key, NativeVmDef, Value};
use crate::vm::{resolve_index, sequence_items, try_sequence_items, type_name};
use crate::text::Text;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

pub type Native = fn(Vec<Value>) -> Result<Value, String>;

// --- argument helpers -------------------------------------------------------

fn want_str(args: &[Value], i: usize, name: &str) -> Result<String, String> {
    match args.get(i) {
        Some(Value::Str(s)) => Ok(String::from(s.clone())),
        Some(other) => Err(format!(
            "{}() argument {} must be a string, got {}",
            name,
            i + 1,
            type_name(other)
        )),
        None => Err(format!("{}() requires argument {}", name, i + 1)),
    }
}

fn want_int(args: &[Value], i: usize, name: &str) -> Result<i64, String> {
    match args.get(i) {
        Some(Value::Int(n)) => Ok(*n),
        Some(other) => Err(format!(
            "{}() argument {} must be an integer, got {}",
            name,
            i + 1,
            type_name(other)
        )),
        None => Err(format!("{}() requires argument {}", name, i + 1)),
    }
}

fn opt_int(args: &[Value], i: usize, name: &str) -> Result<Option<i64>, String> {
    match args.get(i) {
        None | Some(Value::Nil) => Ok(None),
        Some(Value::Int(n)) => Ok(Some(*n)),
        Some(other) => Err(format!(
            "{}() argument {} must be an integer, got {}",
            name,
            i + 1,
            type_name(other)
        )),
    }
}

fn want_list(args: &[Value], i: usize, name: &str) -> Result<Rc<RefCell<Vec<Value>>>, String> {
    match args.get(i) {
        Some(Value::List(l)) => Ok(l.clone()),
        Some(other) => Err(format!(
            "{}() argument {} must be a list, got {}",
            name,
            i + 1,
            type_name(other)
        )),
        None => Err(format!("{}() requires argument {}", name, i + 1)),
    }
}

fn want_dict(
    args: &[Value],
    i: usize,
    name: &str,
) -> Result<Rc<RefCell<crate::instructions::FieldMap>>, String> {
    match args.get(i) {
        Some(Value::Dict(d)) | Some(Value::Object(_, d)) => Ok(d.clone()),
        Some(other) => Err(format!(
            "{}() argument {} must be a dict, got {}",
            name,
            i + 1,
            type_name(other)
        )),
        None => Err(format!("{}() requires argument {}", name, i + 1)),
    }
}

/// The key argument of a dict method. Any hashable value will do now, so this
/// reports "unhashable type: list" rather than "must be a string".
fn want_key(args: &[Value], i: usize, name: &str) -> Result<Key, String> {
    match args.get(i) {
        Some(v) => Key::of(v).map_err(|e| format!("{}(): {}", name, e)),
        None => Err(format!("{}() requires argument {}", name, i + 1)),
    }
}

/// A single fill character, defaulting to a space — the optional second
/// argument of `center`, `ljust`, and `rjust`.
fn fill_char(args: &[Value], i: usize, name: &str) -> Result<char, String> {
    match args.get(i) {
        None | Some(Value::Nil) => Ok(' '),
        Some(Value::Str(s)) => {
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(c),
                _ => Err(format!("{}() fill must be exactly one character", name)),
            }
        }
        Some(other) => Err(format!(
            "{}() fill must be a string, got {}",
            name,
            type_name(other)
        )),
    }
}

// --- string index arithmetic ------------------------------------------------

/// Byte offset of character `n`, clamped to the ends of the string.
fn byte_at(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(b, _)| b)
}

/// The byte range of the character slice `[start, end)`, applying Python's
/// clamping: negative offsets count from the end, and out-of-range values
/// saturate rather than erroring.
fn char_span(s: &str, start: Option<i64>, end: Option<i64>) -> (usize, usize) {
    let len = s.chars().count() as i64;
    let clamp = |i: i64| -> usize {
        let i = if i < 0 { i + len } else { i };
        i.clamp(0, len) as usize
    };
    let lo = clamp(start.unwrap_or(0));
    let hi = clamp(end.unwrap_or(len)).max(lo);
    (byte_at(s, lo), byte_at(s, hi))
}

/// Character index of a byte offset — every position Blaze reports is in
/// characters, so `"héllo".find("llo")` is 2 and not 3.
fn char_index(s: &str, byte: usize) -> i64 {
    s[..byte].chars().count() as i64
}

/// Shared by `find`/`rfind`/`index`/`rindex`: the character position of `sub`
/// within a slice of `s`, or -1.
fn locate(args: &[Value], name: &str, from_end: bool) -> Result<i64, String> {
    let s = want_str(args, 0, name)?;
    let sub = want_str(args, 1, name)?;
    let (lo, hi) = char_span(&s, opt_int(args, 2, name)?, opt_int(args, 3, name)?);
    let window = &s[lo..hi];
    let found = if from_end {
        window.rfind(&sub)
    } else {
        window.find(&sub)
    };
    Ok(match found {
        Some(byte) => char_index(&s, lo + byte),
        None => -1,
    })
}

/// The characters to remove for `strip`/`lstrip`/`rstrip`. `None` means
/// whitespace, matching an omitted argument in Python.
fn strip_set(args: &[Value], name: &str) -> Result<Option<Vec<char>>, String> {
    match args.get(1) {
        None | Some(Value::Nil) => Ok(None),
        Some(Value::Str(s)) => Ok(Some(s.chars().collect())),
        Some(other) => Err(format!(
            "{}() argument 2 must be a string, got {}",
            name,
            type_name(other)
        )),
    }
}

/// Render a value the way `join` and `format` splice it into text: bare, like
/// `str()`, rather than the quoted form used inside a collection.
pub(crate) fn as_text(v: &Value) -> String {
    match v {
        Value::Str(s) => String::from(s.clone()),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => format_float(*f),
        other => format_value(other, false),
    }
}

fn bool_val(b: bool) -> Result<Value, String> {
    Ok(Value::Bool(b))
}

/// Python's rule for `title`/`istitle`: a word starts after any non-alphabetic
/// character, which is why `"they're".title()` is `"They'Re"`.
fn is_word_char(c: char) -> bool {
    c.is_alphabetic()
}

// --- str --------------------------------------------------------------------

fn str_capitalize(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "capitalize")?;
    let mut chars = s.chars();
    Ok(Value::Str(match chars.next() {
        Some(first) => crate::text::Text::from(first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()),
        None => crate::text::Text::from(String::new()),
    }))
}

fn str_casefold(args: Vec<Value>) -> Result<Value, String> {
    Ok(Value::Str(crate::text::Text::from(want_str(&args, 0, "casefold")?.to_lowercase())))
}

fn check_padded_str_bytes(
    base_bytes: usize,
    pad_chars: usize,
    fill_char_bytes: usize,
    what: &str,
) -> Result<(), String> {
    let total = pad_chars
        .checked_mul(fill_char_bytes)
        .and_then(|extra| base_bytes.checked_add(extra))
        .ok_or_else(|| format!("MemoryError: {}() result size overflow", what))?;
    crate::sandbox::check_string_bytes(total, what)
}

fn str_center(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "center")?;
    let width = want_int(&args, 1, "center")?;
    let fill = fill_char(&args, 2, "center")?;
    let len = s.chars().count() as i64;
    if width <= len {
        return Ok(Value::Str(crate::text::Text::from(s)));
    }
    let total = width - len;
    // CPython's rule verbatim (`stringobject.c`): the odd character goes left
    // only when both the padding and the target width are odd, so center(6) is
    // "  hi  " but center(7) is "   hi  ".
    let total_usize = usize::try_from(total)
        .map_err(|_| "MemoryError: center() width exceeds addressable memory".to_string())?;
    check_padded_str_bytes(s.len(), total_usize, fill.len_utf8(), "center")?;
    let left = (total / 2 + (total & width & 1)) as usize;
    let right = total_usize - left;
    let mut out: String = std::iter::repeat_n(fill, left).collect();
    out.push_str(&s);
    out.extend(std::iter::repeat_n(fill, right));
    Ok(Value::Str(crate::text::Text::from(out)))
}

fn str_count(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "count")?;
    let sub = want_str(&args, 1, "count")?;
    let (lo, hi) = char_span(&s, opt_int(&args, 2, "count")?, opt_int(&args, 3, "count")?);
    let window = &s[lo..hi];
    // An empty needle matches between every character, and at both ends.
    if sub.is_empty() {
        return Ok(Value::Int(window.chars().count() as i64 + 1));
    }
    Ok(Value::Int(window.matches(&sub).count() as i64))
}

/// The affix argument of `startswith`/`endswith`: one string, or a tuple of
/// them, any of which may match -- as in Python.
fn affixes(args: &[Value], name: &str) -> Result<Vec<String>, String> {
    match args.get(1) {
        Some(Value::Tuple(items)) => items
            .iter()
            .map(|v| match v {
                Value::Str(s) => Ok(s.to_string()),
                other => Err(format!(
                    "tuple for {}() must only contain str, not {}",
                    name,
                    crate::vm::type_name(other)
                )),
            })
            .collect(),
        _ => Ok(vec![want_str(args, 1, name)?]),
    }
}

fn str_endswith(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "endswith")?;
    let suffixes = affixes(&args, "endswith")?;
    let (lo, hi) = char_span(&s, opt_int(&args, 2, "endswith")?, opt_int(&args, 3, "endswith")?);
    bool_val(suffixes.iter().any(|x| s[lo..hi].ends_with(x.as_str())))
}

fn str_startswith(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "startswith")?;
    let prefixes = affixes(&args, "startswith")?;
    let (lo, hi) = char_span(
        &s,
        opt_int(&args, 2, "startswith")?,
        opt_int(&args, 3, "startswith")?,
    );
    bool_val(prefixes.iter().any(|p| s[lo..hi].starts_with(p.as_str())))
}

fn str_expandtabs(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "expandtabs")?;
    let size_i64 = opt_int(&args, 1, "expandtabs")?.unwrap_or(8).max(0);
    let size = usize::try_from(size_i64)
        .map_err(|_| "MemoryError: expandtabs() tabsize exceeds addressable memory".to_string())?;
    let mut out = String::new();
    let mut column = 0usize;
    for c in s.chars() {
        match c {
            '\t' => {
                // A tab advances to the next multiple of `size`; a size of zero
                // deletes it, as in Python.
                let width = if size == 0 { 0 } else { size - (column % size) };
                let next_len = out
                    .len()
                    .checked_add(width)
                    .ok_or_else(|| "MemoryError: expandtabs() result size overflow".to_string())?;
                crate::sandbox::check_string_bytes(next_len, "expandtabs")?;
                out.extend(std::iter::repeat_n(' ', width));
                column = column.saturating_add(width);
            }
            '\n' | '\r' => {
                crate::sandbox::check_string_bytes(out.len() + c.len_utf8(), "expandtabs")?;
                out.push(c);
                column = 0;
            }
            _ => {
                crate::sandbox::check_string_bytes(out.len() + c.len_utf8(), "expandtabs")?;
                out.push(c);
                column = column.saturating_add(1);
            }
        }
    }
    Ok(Value::Str(crate::text::Text::from(out)))
}

fn str_find(args: Vec<Value>) -> Result<Value, String> {
    Ok(Value::Int(locate(&args, "find", false)?))
}

fn str_rfind(args: Vec<Value>) -> Result<Value, String> {
    Ok(Value::Int(locate(&args, "rfind", true)?))
}

fn str_index(args: Vec<Value>) -> Result<Value, String> {
    // `index` is `find` that raises instead of returning -1.
    match locate(&args, "index", false)? {
        -1 => Err("index(): substring not found".to_string()),
        n => Ok(Value::Int(n)),
    }
}

fn str_rindex(args: Vec<Value>) -> Result<Value, String> {
    match locate(&args, "rindex", true)? {
        -1 => Err("rindex(): substring not found".to_string()),
        n => Ok(Value::Int(n)),
    }
}

/// Substitute `{}`, `{0}`, `{1}` ... from `positional`, and named fields from
/// `named`. `{{` and `}}` are literal braces.
fn interpolate(
    template: &str,
    positional: &[Value],
    named: Option<&crate::instructions::FieldMap>,
    name: &str,
) -> Result<String, String> {
    let mut out = String::new();
    let mut next = 0usize;
    // Python refuses to mix `{}` with `{0}` in one template rather than guess
    // what the author meant, and so does this.
    let mut automatic: Option<bool> = None;
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut field = String::new();
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '}' {
                        closed = true;
                        break;
                    }
                    field.push(c);
                }
                if !closed {
                    return Err(format!("{}(): unmatched brace", name));
                }
                // `{0!r:>10}`: which argument, then an optional conversion,
                // then an optional format spec -- as in f-strings.
                let (field, spec) = match field.split_once(':') {
                    Some((f, spec)) => (f.to_string(), Some(spec.to_string())),
                    None => (field, None),
                };
                let (field, conversion) = match field.split_once('!') {
                    Some((f, c)) => (f.to_string(), Some(c.to_string())),
                    None => (field, None),
                };
                let value = if field.is_empty() {
                    if automatic == Some(false) {
                        return Err(format!(
                            "{}(): cannot mix automatic fields with numbered ones",
                            name
                        ));
                    }
                    automatic = Some(true);
                    let v = positional.get(next).ok_or_else(|| {
                        format!("{}(): not enough arguments for field {}", name, next)
                    })?;
                    next += 1;
                    v.clone()
                } else if let Ok(idx) = field.parse::<usize>() {
                    if automatic == Some(true) {
                        return Err(format!(
                            "{}(): cannot mix automatic fields with numbered ones",
                            name
                        ));
                    }
                    automatic = Some(false);
                    positional
                        .get(idx)
                        .ok_or_else(|| format!("{}(): no argument at index {}", name, idx))?
                        .clone()
                } else {
                    match named {
                        Some(map) => map
                            .get(&Key::Str(crate::text::Text::from(field.clone())))
                            .cloned()
                            .ok_or_else(|| format!("{}(): no key '{}'", name, field))?,
                        None => {
                            return Err(format!(
                                "format(): named field '{}' needs format_map() -- builtins take no keyword arguments",
                                field
                            ))
                        }
                    }
                };
                let value = match conversion.as_deref() {
                    None => value,
                    Some("r") | Some("a") => Value::Str(crate::text::Text::from(crate::instructions::format_value(&value, true))),
                    Some("s") => Value::Str(crate::text::Text::from(as_text(&value))),
                    Some(other) => {
                        return Err(format!("{}(): unknown conversion specifier {}", name, other))
                    }
                };
                match spec {
                    Some(spec) => out.push_str(&crate::format_spec::format_value_with(
                        &value,
                        &spec,
                        &as_text(&value),
                    )?),
                    None => out.push_str(&as_text(&value)),
                }
            }
            _ => out.push(c),
        }
    }
    Ok(out)
}

fn str_format(args: Vec<Value>) -> Result<Value, String> {
    let template = want_str(&args, 0, "format")?;
    if let Some(Value::Tuple(items)) = args.get(1) {
        let positional = items.as_ref();
        let named_dict = match args.get(2) {
            Some(Value::Dict(d)) => Some(d),
            _ => None,
        };
        let named_borrow = named_dict.as_ref().map(|d| d.borrow());
        let named = named_borrow.as_deref();
        return Ok(Value::Str(crate::text::Text::from(interpolate(
            &template,
            positional,
            named,
            "format",
        )?)));
    }
    // Flat positional arguments (e.g. from CallMethod or direct call)
    Ok(Value::Str(crate::text::Text::from(interpolate(
        &template,
        &args[1..],
        None,
        "format",
    )?)))
}

fn str_format_map(args: Vec<Value>) -> Result<Value, String> {
    let template = want_str(&args, 0, "format_map")?;
    let map = want_dict(&args, 1, "format_map")?;
    let borrowed = map.borrow();
    Ok(Value::Str(crate::text::Text::from(interpolate(
        &template,
        &[],
        Some(&borrowed),
        "format_map",
    )?)))
}

/// Shared by the `is*` predicates: every character must satisfy `pred`, and the
/// empty string is false — both are Python's rules.
fn all_chars(args: &[Value], name: &str, pred: fn(char) -> bool) -> Result<Value, String> {
    let s = want_str(args, 0, name)?;
    bool_val(!s.is_empty() && s.chars().all(pred))
}

fn str_isalnum(args: Vec<Value>) -> Result<Value, String> {
    all_chars(&args, "isalnum", |c| c.is_alphanumeric())
}
fn str_isalpha(args: Vec<Value>) -> Result<Value, String> {
    all_chars(&args, "isalpha", |c| c.is_alphabetic())
}
fn str_isdecimal(args: Vec<Value>) -> Result<Value, String> {
    all_chars(&args, "isdecimal", |c| c.is_ascii_digit())
}
fn str_isdigit(args: Vec<Value>) -> Result<Value, String> {
    all_chars(&args, "isdigit", |c| c.is_ascii_digit())
}
fn str_isnumeric(args: Vec<Value>) -> Result<Value, String> {
    all_chars(&args, "isnumeric", |c| c.is_numeric())
}
fn str_isspace(args: Vec<Value>) -> Result<Value, String> {
    all_chars(&args, "isspace", |c| c.is_whitespace())
}

fn str_isprintable(args: Vec<Value>) -> Result<Value, String> {
    // Unlike the others, Python calls the empty string printable.
    let s = want_str(&args, 0, "isprintable")?;
    bool_val(
        s.chars()
            .all(|c| c == ' ' || (!c.is_control() && !c.is_whitespace())),
    )
}

fn str_isascii(args: Vec<Value>) -> Result<Value, String> {
    // Also true for the empty string, per Python.
    bool_val(want_str(&args, 0, "isascii")?.is_ascii())
}

fn str_isidentifier(args: Vec<Value>) -> Result<Value, String> {
    // Blaze's own lexer rule, not Python's Unicode one.
    let s = want_str(&args, 0, "isidentifier")?;
    let mut chars = s.chars();
    let ok = match chars.next() {
        Some(c) => {
            (c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    };
    bool_val(ok)
}

fn str_islower(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "islower")?;
    bool_val(s.chars().any(|c| c.is_alphabetic()) && !s.chars().any(|c| c.is_uppercase()))
}

fn str_isupper(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "isupper")?;
    bool_val(s.chars().any(|c| c.is_alphabetic()) && !s.chars().any(|c| c.is_lowercase()))
}

fn str_istitle(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "istitle")?;
    let mut cased = false;
    let mut start_of_word = true;
    for c in s.chars() {
        if is_word_char(c) {
            if start_of_word {
                if c.is_lowercase() {
                    return bool_val(false);
                }
            } else if c.is_uppercase() {
                return bool_val(false);
            }
            cased = true;
            start_of_word = false;
        } else {
            start_of_word = true;
        }
    }
    bool_val(cased)
}

fn str_title(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "title")?;
    let mut out = String::new();
    let mut start_of_word = true;
    for c in s.chars() {
        if is_word_char(c) {
            if start_of_word {
                out.extend(c.to_uppercase());
            } else {
                out.extend(c.to_lowercase());
            }
            start_of_word = false;
        } else {
            out.push(c);
            start_of_word = true;
        }
    }
    Ok(Value::Str(crate::text::Text::from(out)))
}

fn str_swapcase(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "swapcase")?;
    let mut out = String::new();
    for c in s.chars() {
        if c.is_uppercase() {
            out.extend(c.to_lowercase());
        } else if c.is_lowercase() {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    Ok(Value::Str(crate::text::Text::from(out)))
}

fn str_ljust(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "ljust")?;
    let width = want_int(&args, 1, "ljust")?;
    let fill = fill_char(&args, 2, "ljust")?;
    let pad_i64 = width.saturating_sub(s.chars().count() as i64).max(0);
    let pad = usize::try_from(pad_i64)
        .map_err(|_| "MemoryError: ljust() width exceeds addressable memory".to_string())?;
    check_padded_str_bytes(s.len(), pad, fill.len_utf8(), "ljust")?;
    Ok(Value::Str(
        crate::text::Text::from(s + &std::iter::repeat_n(fill, pad).collect::<String>()),
    ))
}

fn str_rjust(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "rjust")?;
    let width = want_int(&args, 1, "rjust")?;
    let fill = fill_char(&args, 2, "rjust")?;
    let pad_i64 = width.saturating_sub(s.chars().count() as i64).max(0);
    let pad = usize::try_from(pad_i64)
        .map_err(|_| "MemoryError: rjust() width exceeds addressable memory".to_string())?;
    check_padded_str_bytes(s.len(), pad, fill.len_utf8(), "rjust")?;
    Ok(Value::Str(
        crate::text::Text::from(std::iter::repeat_n(fill, pad).collect::<String>() + &s),
    ))
}

fn str_zfill(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "zfill")?;
    let width = want_int(&args, 1, "zfill")?;
    let pad_i64 = width.saturating_sub(s.chars().count() as i64).max(0);
    let pad = usize::try_from(pad_i64)
        .map_err(|_| "MemoryError: zfill() width exceeds addressable memory".to_string())?;
    if pad == 0 {
        return Ok(Value::Str(crate::text::Text::from(s)));
    }
    check_padded_str_bytes(s.len(), pad, 1, "zfill")?;
    let zeros: String = std::iter::repeat_n('0', pad).collect();
    // A leading sign stays in front of the padding: "-5".zfill(4) is "-005".
    Ok(Value::Str(match s.chars().next() {
        Some(sign @ ('+' | '-')) => crate::text::Text::from(format!("{}{}{}", sign, zeros, &s[1..])),
        _ => crate::text::Text::from(zeros + &s),
    }))
}

fn str_lower(args: Vec<Value>) -> Result<Value, String> {
    Ok(Value::Str(crate::text::Text::from(want_str(&args, 0, "lower")?.to_lowercase())))
}

fn str_upper(args: Vec<Value>) -> Result<Value, String> {
    Ok(Value::Str(crate::text::Text::from(want_str(&args, 0, "upper")?.to_uppercase())))
}

fn str_strip(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "strip")?;
    Ok(Value::Str(match strip_set(&args, "strip")? {
        Some(set) => crate::text::Text::from(s.trim_matches(|c| set.contains(&c)).to_string()),
        None => crate::text::Text::from(s.trim().to_string()),
    }))
}

fn str_lstrip(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "lstrip")?;
    Ok(Value::Str(match strip_set(&args, "lstrip")? {
        Some(set) => crate::text::Text::from(s.trim_start_matches(|c| set.contains(&c)).to_string()),
        None => crate::text::Text::from(s.trim_start().to_string()),
    }))
}

fn str_rstrip(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "rstrip")?;
    Ok(Value::Str(match strip_set(&args, "rstrip")? {
        Some(set) => crate::text::Text::from(s.trim_end_matches(|c| set.contains(&c)).to_string()),
        None => crate::text::Text::from(s.trim_end().to_string()),
    }))
}

fn str_removeprefix(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "removeprefix")?;
    let prefix = want_str(&args, 1, "removeprefix")?;
    Ok(Value::Str(crate::text::Text::from(s.strip_prefix(&prefix).unwrap_or(&s).to_string())))
}

fn str_removesuffix(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "removesuffix")?;
    let suffix = want_str(&args, 1, "removesuffix")?;
    Ok(Value::Str(crate::text::Text::from(s.strip_suffix(&suffix).unwrap_or(&s).to_string())))
}

fn str_replace(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "replace")?;
    let from = want_str(&args, 1, "replace")?;
    let to = want_str(&args, 2, "replace")?;
    let max_count = opt_int(&args, 3, "replace")?;
    // Pre-check worst-case expansion when `to` is larger than `from`.
    if to.len() > from.len() {
        let occurrences = if from.is_empty() {
            s.chars().count() + 1
        } else {
            s.matches(&from).count()
        };
        let applied = match max_count {
            Some(n) if n >= 0 => occurrences.min(n as usize),
            _ => occurrences,
        };
        let growth = applied
            .checked_mul(to.len() - from.len())
            .and_then(|extra| s.len().checked_add(extra))
            .ok_or_else(|| "MemoryError: replace() result size overflow".to_string())?;
        crate::sandbox::check_string_bytes(growth, "replace")?;
    }
    Ok(Value::Str(match max_count {
        // A negative count means "all", as in Python.
        Some(n) if n >= 0 => crate::text::Text::from(s.replacen(&from, &to, n as usize)),
        _ => crate::text::Text::from(s.replace(&from, &to)),
    }))
}

fn partition_at(args: &[Value], name: &str, from_end: bool) -> Result<Value, String> {
    let s = want_str(args, 0, name)?;
    let sep = want_str(args, 1, name)?;
    if sep.is_empty() {
        return Err(format!("{}(): separator must not be empty", name));
    }
    let found = if from_end { s.rfind(&sep) } else { s.find(&sep) };
    Ok(Value::Tuple(match found {
        Some(at) => (vec![
            Value::Str(crate::text::Text::from(s[..at].to_string())),
            Value::Str(crate::text::Text::from(sep.clone())),
            Value::Str(crate::text::Text::from(s[at + sep.len()..].to_string())),
        ]).into(),
        // Python pads on the right for `partition` and on the left for
        // `rpartition`, so the separator always lands in the middle slot.
        None if from_end => (vec![
            Value::Str(crate::text::Text::from(String::new())),
            Value::Str(crate::text::Text::from(String::new())),
            Value::Str(crate::text::Text::from(s)),
        ]).into(),
        None => (vec![
            Value::Str(crate::text::Text::from(s)),
            Value::Str(crate::text::Text::from(String::new())),
            Value::Str(crate::text::Text::from(String::new())),
        ]).into(),
    }))
}

fn str_partition(args: Vec<Value>) -> Result<Value, String> {
    partition_at(&args, "partition", false)
}

fn str_rpartition(args: Vec<Value>) -> Result<Value, String> {
    partition_at(&args, "rpartition", true)
}

fn split_str(args: &[Value], name: &str, from_end: bool) -> Result<Value, String> {
    let s = want_str(args, 0, name)?;
    let maxsplit = opt_int(args, 2, name)?.unwrap_or(-1);
    let sep = match args.get(1) {
        None | Some(Value::Nil) => None,
        Some(Value::Str(sep)) if sep.is_empty() => {
            return Err(format!("{}(): separator must not be empty", name))
        }
        Some(Value::Str(sep)) => Some(sep.clone()),
        Some(other) => {
            return Err(format!(
                "{}() argument 2 must be a string, got {}",
                name,
                type_name(other)
            ))
        }
    };

    let parts: Vec<Text> = match (&sep, maxsplit) {
        // No separator splits on runs of whitespace and drops empty fields.
        (None, n) if n < 0 => s.split_whitespace().map(Text::from).collect(),
        (None, n) => {
            let n = n as usize;
            if from_end {
                let mut out: Vec<Text> = s
                    .rsplitn(n + 1, char::is_whitespace)
                    .map(Text::from)
                    .collect();
                out.reverse();
                out
            } else {
                s.splitn(n + 1, char::is_whitespace)
                    .map(Text::from)
                    .collect()
            }
        }
        (Some(sep), n) if n < 0 => s.split(sep.as_str()).map(Text::from).collect(),
        (Some(sep), n) => {
            let n = n as usize;
            if from_end {
                let mut out: Vec<Text> = s
                    .rsplitn(n + 1, sep.as_str())
                    .map(Text::from)
                    .collect();
                out.reverse();
                out
            } else {
                s.splitn(n + 1, sep.as_str()).map(Text::from).collect()
            }
        }
    };
    Ok(Value::new_list(parts.into_iter().map(Value::Str).collect()))
}

fn str_split(args: Vec<Value>) -> Result<Value, String> {
    split_str(&args, "split", false)
}

fn str_rsplit(args: Vec<Value>) -> Result<Value, String> {
    split_str(&args, "rsplit", true)
}

fn str_splitlines(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "splitlines")?;
    let keepends = matches!(args.get(1), Some(Value::Bool(true)));
    let mut lines: Vec<Value> = Vec::new();
    let mut current = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' || c == '\n' {
            if keepends {
                current.push(c);
            }
            // Treat CRLF as one break rather than two.
            if c == '\r' && chars.peek() == Some(&'\n') {
                let lf = chars.next().unwrap();
                if keepends {
                    current.push(lf);
                }
            }
            lines.push(Value::Str(std::mem::take(&mut current).into()));
        } else {
            current.push(c);
        }
    }
    // A trailing break does not produce an extra empty line.
    if !current.is_empty() {
        lines.push(Value::Str(crate::text::Text::from(current)));
    }
    Ok(Value::new_list(lines))
}

fn str_maketrans(args: Vec<Value>) -> Result<Value, String> {
    // `str.maketrans` is a static method in Python, so `"abc".maketrans(x, y)`
    // ignores the receiver. Method dispatch here always prepends it, so a third
    // argument means the first is the receiver and is dropped.
    let base = if args.len() >= 3 { 1 } else { 0 };
    // Blaze dicts are string-keyed, so the table maps one-character strings to
    // their replacements rather than Python's ordinal-to-ordinal mapping.
    let from = want_str(&args, base, "maketrans")?;
    let to = want_str(&args, base + 1, "maketrans")?;
    if from.chars().count() != to.chars().count() {
        return Err("maketrans(): both arguments must be the same length".to_string());
    }
    let mut table = crate::instructions::FieldMap::default();
    for (a, b) in from.chars().zip(to.chars()) {
        table.insert(Key::Str(crate::text::Text::from(a.to_string())), Value::Str(crate::text::Text::from(b.to_string())));
    }
    Ok(Value::new_dict(table))
}

fn str_translate(args: Vec<Value>) -> Result<Value, String> {
    let s = want_str(&args, 0, "translate")?;
    let table = want_dict(&args, 1, "translate")?;
    let borrowed = table.borrow();
    let mut out = String::new();
    for c in s.chars() {
        match borrowed.get(&Key::Str(crate::text::Text::from(c.to_string()))) {
            // Mapping to nil deletes the character, as `None` does in Python.
            Some(Value::Nil) => {}
            Some(v) => out.push_str(&as_text(v)),
            None => out.push(c),
        }
    }
    Ok(Value::Str(crate::text::Text::from(out)))
}

/// Accepts both spellings: CPython's `", ".join(xs)` and the free function
/// Blaze already had, `join(xs, ", ")`. The argument types decide which.
fn str_join(args: Vec<Value>) -> Result<Value, String> {
    let (items, sep) = match (args.first(), args.get(1)) {
        (Some(Value::Str(sep)), Some(seq)) => (
            try_sequence_items(seq)?.ok_or("join() requires a sequence to join")?,
            sep.clone(),
        ),
        (Some(seq), Some(Value::Str(sep))) => (
            try_sequence_items(seq)?.ok_or("join() requires a sequence to join")?,
            sep.clone(),
        ),
        _ => return Err("join() requires a separator and a sequence".to_string()),
    };
    let mut parts = Vec::with_capacity(items.len());
    let mut total_bytes = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let part = as_text(item);
        if idx > 0 {
            total_bytes = total_bytes
                .checked_add(sep.len())
                .ok_or_else(|| "MemoryError: join() result size overflow".to_string())?;
        }
        total_bytes = total_bytes
            .checked_add(part.len())
            .ok_or_else(|| "MemoryError: join() result size overflow".to_string())?;
        crate::sandbox::check_string_bytes(total_bytes, "join")?;
        parts.push(part);
    }
    Ok(Value::Str(crate::text::Text::from(parts.join(&sep))))
}

// --- list -------------------------------------------------------------------

fn list_append(args: Vec<Value>) -> Result<Value, String> {
    let l = want_list(&args, 0, "append")?;
    let item = args.get(1).ok_or("append() requires a value")?;
    l.borrow_mut().push(item.clone());
    Ok(Value::Nil)
}

fn list_clear(args: Vec<Value>) -> Result<Value, String> {
    want_list(&args, 0, "clear")?.borrow_mut().clear();
    Ok(Value::Nil)
}

fn list_copy(args: Vec<Value>) -> Result<Value, String> {
    // A shallow copy, as in Python: the new list is a distinct object but the
    // elements are shared.
    let l = want_list(&args, 0, "copy")?;
    let items = l.borrow().clone();
    Ok(Value::new_list(items))
}

fn list_count(args: Vec<Value>) -> Result<Value, String> {
    let l = want_list(&args, 0, "count")?;
    let needle = args.get(1).ok_or("count() requires a value")?;
    let n = l.borrow().iter().filter(|v| *v == needle).count();
    Ok(Value::Int(n as i64))
}

/// `count` for any sequence that is not a list -- a tuple, a range, a set.
/// These used to share the list's implementation, which refused anything
/// else, so `(1, 2, 1).count(1)` was a TypeError.
fn seq_count(args: Vec<Value>) -> Result<Value, String> {
    let receiver = args.first().ok_or("count() requires a receiver")?;
    let needle = args.get(1).ok_or("count() requires a value")?;
    let items = sequence_items(receiver)
        .ok_or_else(|| format!("count() is not defined on {}", type_name(receiver)))?;
    Ok(Value::Int(items.iter().filter(|v| *v == needle).count() as i64))
}

/// `index` for a tuple or a range, with Python's message.
fn seq_index(args: Vec<Value>) -> Result<Value, String> {
    let receiver = args.first().ok_or("index() requires a receiver")?;
    let needle = args.get(1).ok_or("index() requires a value")?;
    let kind = type_name(receiver);
    let items = sequence_items(receiver).ok_or_else(|| format!("index() is not defined on {}", kind))?;
    match items.iter().position(|v| v == needle) {
        Some(i) => Ok(Value::Int(i as i64)),
        None => Err(format!("ValueError: {}.index(x): x not in {}", kind, kind)),
    }
}

fn list_extend(args: Vec<Value>) -> Result<Value, String> {
    let l = want_list(&args, 0, "extend")?;
    let extra = args
        .get(1)
        .and_then(sequence_items)
        .ok_or("extend() requires a sequence")?;
    l.borrow_mut().extend(extra);
    Ok(Value::Nil)
}

fn list_index(args: Vec<Value>) -> Result<Value, String> {
    let l = want_list(&args, 0, "index")?;
    let needle = args.get(1).ok_or("index() requires a value")?;
    let items = l.borrow();
    match items.iter().position(|v| v == needle) {
        Some(i) => Ok(Value::Int(i as i64)),
        None => Err("index(): value not in list".to_string()),
    }
}

fn list_insert(args: Vec<Value>) -> Result<Value, String> {
    let l = want_list(&args, 0, "insert")?;
    let at = want_int(&args, 1, "insert")?;
    let item = args.get(2).ok_or("insert() requires a value")?;
    let mut items = l.borrow_mut();
    let len = items.len() as i64;
    // Python clamps rather than raising: an index past either end appends or
    // prepends instead of failing.
    let at = if at < 0 { (at + len).max(0) } else { at.min(len) } as usize;
    items.insert(at, item.clone());
    Ok(Value::Nil)
}

fn list_remove(args: Vec<Value>) -> Result<Value, String> {
    let l = want_list(&args, 0, "remove")?;
    let needle = args.get(1).ok_or("remove() requires a value")?;
    let mut items = l.borrow_mut();
    match items.iter().position(|v| v == needle) {
        Some(i) => {
            items.remove(i);
            Ok(Value::Nil)
        }
        None => Err("remove(): value not in list".to_string()),
    }
}

fn list_reverse(args: Vec<Value>) -> Result<Value, String> {
    want_list(&args, 0, "reverse")?.borrow_mut().reverse();
    Ok(Value::Nil)
}

/// `pop` serves both a list and a dict, so it dispatches on the receiver — the
/// two have different signatures in Python and both are reachable here.
fn pop(mut args: Vec<Value>) -> Result<Value, String> {
    if args.len() == 2 {
        if let Some(Value::Tuple(rest)) = args.get(1) {
            let rest_vec = rest.to_vec();
            args.truncate(1);
            args.extend(rest_vec);
        }
    }
    match args.first() {
        Some(Value::List(l)) => {
            let mut items = l.borrow_mut();
            let idx = match args.get(1) {
                Some(Value::Int(i)) => resolve_index(*i, items.len(), "List")?,
                None | Some(Value::Nil) => {
                    if items.is_empty() {
                        return Err("pop() from an empty list".to_string());
                    }
                    items.len() - 1
                }
                Some(other) => {
                    return Err(format!(
                        "pop() index must be an integer, got {}",
                        type_name(other)
                    ))
                }
            };
            if args.len() > 2 {
                return Err(format!("pop() takes at most 1 argument, got {}", args.len() - 1));
            }
            Ok(items.remove(idx))
        }
        Some(Value::Dict(d)) | Some(Value::Object(_, d)) => {
            let key = want_key(&args, 1, "pop")?;
            let removed = d.borrow_mut().remove(&key);
            match removed {
                Some(v) => Ok(v),
                // A supplied default is returned instead of raising.
                None => match args.get(2) {
                    Some(default) => Ok(default.clone()),
                    None => Err(format!(
                        "pop(): key not found: {}",
                        format_value(&key.to_value(), true)
                    )),
                },
            }
        }
        Some(Value::Set(_)) => set_pop(args),
        Some(other) => Err(format!(
            "pop() requires a list, dict, or set, got {}",
            type_name(other)
        )),
        None => Err("pop() requires a list, dict, or set".to_string()),
    }
}

// --- dict -------------------------------------------------------------------

/// A dict's keys in insertion order -- the order `keys()`, `values()`, and
/// `items()` all report, as in Python.
fn ordered_keys(d: &Rc<RefCell<crate::instructions::FieldMap>>) -> Vec<Key> {
    d.borrow().keys().cloned().collect()
}

fn dict_keys(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "keys")?;
    Ok(Value::new_list(
        ordered_keys(&d).iter().map(Key::to_value).collect(),
    ))
}

fn dict_values(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "values")?;
    let keys = ordered_keys(&d);
    let borrowed = d.borrow();
    Ok(Value::new_list(
        keys.iter().map(|k| borrowed[k].clone()).collect(),
    ))
}

fn dict_items(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "items")?;
    let keys = ordered_keys(&d);
    let borrowed = d.borrow();
    Ok(Value::new_list(
        keys.into_iter()
            .map(|k| {
                let v = borrowed[&k].clone();
                // A tuple per pair, as Python's `items()` yields.
                Value::Tuple((vec![k.to_value(), v]).into())
            })
            .collect(),
    ))
}

fn dict_has(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "has")?;
    let key = want_key(&args, 1, "has")?;
    let found = d.borrow().contains_key(&key);
    bool_val(found)
}

fn dict_get(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "get")?;
    let key = want_key(&args, 1, "get")?;
    let found = d.borrow().get(&key).cloned();
    Ok(found.unwrap_or_else(|| args.get(2).cloned().unwrap_or(Value::Nil)))
}

fn dict_clear(args: Vec<Value>) -> Result<Value, String> {
    want_dict(&args, 0, "clear")?.borrow_mut().clear();
    Ok(Value::Nil)
}

fn dict_copy(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "copy")?;
    let cloned = d.borrow().clone();
    Ok(Value::new_dict(cloned))
}

fn dict_setdefault(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "setdefault")?;
    let key = want_key(&args, 1, "setdefault")?;
    let default = args.get(2).cloned().unwrap_or(Value::Nil);
    let mut borrowed = d.borrow_mut();
    if let Some(existing) = borrowed.get(&key) {
        return Ok(existing.clone());
    }
    borrowed.insert(key, default.clone());
    Ok(default)
}

fn dict_update(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "update")?;
    // Case 1: Bound through NativeVmDef with *args, **kwargs
    if let Some(Value::Tuple(items)) = args.get(1) {
        if items.len() > 1 {
            return Err(format!("update() takes at most 1 positional argument ({} given)", items.len()));
        }
        if let Some(first) = items.first() {
            update_from_value(&d, first)?;
        }
        if let Some(Value::Dict(kwargs)) = args.get(2) {
            let entries: Vec<(Key, Value)> = kwargs
                .borrow()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            d.borrow_mut().extend(entries);
        }
        return Ok(Value::Nil);
    }

    // Case 2: Flat positional argument (e.g. CallMethod or direct unit test)
    if let Some(other_val) = args.get(1) {
        if other_val != &Value::Nil {
            update_from_value(&d, other_val)?;
        }
    }
    Ok(Value::Nil)
}

fn update_from_value(d: &Rc<RefCell<crate::instructions::FieldMap>>, value: &Value) -> Result<(), String> {
    if let Value::Dict(other) = value {
        if !Rc::ptr_eq(d, other) {
            let entries: Vec<(Key, Value)> = other
                .borrow()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            d.borrow_mut().extend(entries);
        }
        return Ok(());
    }
    if let Some(items) = try_sequence_items(value)? {
        for item in items {
            let pair = sequence_items(&item).ok_or_else(|| {
                "cannot convert dictionary update sequence element to a sequence".to_string()
            })?;
            if pair.len() != 2 {
                return Err(format!(
                    "dictionary update sequence element has length {}, 2 is required",
                    pair.len()
                ));
            }
            let key = Key::of(&pair[0])?;
            d.borrow_mut().insert(key, pair[1].clone());
        }
        return Ok(());
    }
    Err(format!("cannot update dictionary from {}", type_name(value)))
}

fn dict_popitem(args: Vec<Value>) -> Result<Value, String> {
    let d = want_dict(&args, 0, "popitem")?;
    // The most recently inserted pair, as in Python.
    let (key, value) = d
        .borrow_mut()
        .pop_last()
        .ok_or_else(|| "popitem(): dictionary is empty".to_string())?;
    Ok(Value::Tuple((vec![key.to_value(), value]).into()))
}

fn dict_fromkeys(args: Vec<Value>) -> Result<Value, String> {
    // A class method in Python, so `d.fromkeys(ks)` ignores `d`. Dispatch here
    // prepends the receiver regardless, so a leading dict is skipped.
    let args = match args.first() {
        Some(Value::Dict(_)) | Some(Value::Object(..)) => &args[1..],
        _ => &args[..],
    };
    let keys = match args.first() {
        Some(v) => try_sequence_items(v)?.ok_or("fromkeys() requires a sequence of keys")?,
        None => return Err("fromkeys() requires a sequence of keys".to_string()),
    };
    let value = args.get(1).cloned().unwrap_or(Value::Nil);
    let mut out = crate::instructions::FieldMap::default();
    for key in keys {
        out.insert(
            Key::of(&key).map_err(|e| format!("fromkeys(): {}", e))?,
            value.clone(),
        );
    }
    Ok(Value::new_dict(out))
}


// --- set ---------------------------------------------------------------------

fn want_set(
    args: &[Value],
    i: usize,
    name: &str,
) -> Result<Rc<RefCell<HashSet<Key>>>, String> {
    match args.get(i) {
        Some(Value::Set(s)) => Ok(s.clone()),
        Some(other) => Err(format!(
            "{}() argument {} must be a set, got {}",
            name,
            i + 1,
            type_name(other)
        )),
        None => Err(format!("{}() requires argument {}", name, i + 1)),
    }
}

/// The keys of an operand to a set operation.
///
/// The *methods* accept any iterable, as Python's do — `a.union([1, 2])` is
/// valid — while the operators (`|`, `&`, ...) require an actual set. This is
/// the method form.
fn operand_keys(v: &Value, name: &str) -> Result<HashSet<Key>, String> {
    match v {
        Value::Set(s) => Ok(s.borrow().clone()),
        other => match try_sequence_items(other)? {
            Some(items) => {
                let mut keys = HashSet::new();
                for item in items {
                    keys.insert(Key::of(&item).map_err(|e| format!("{}(): {}", name, e))?);
                }
                Ok(keys)
            }
            None => Err(format!(
                "{}() argument must be a set or sequence, got {}",
                name,
                type_name(other)
            )),
        },
    }
}

/// Fold every operand after the receiver, so `a.union(b, c)` works like
/// Python's variadic form.
fn fold_operands(
    args: &[Value],
    name: &str,
    mut acc: HashSet<Key>,
    combine: fn(&HashSet<Key>, &HashSet<Key>) -> HashSet<Key>,
) -> Result<HashSet<Key>, String> {
    let operands: &[Value] = match args.get(1) {
        Some(Value::Tuple(items)) => items.as_ref(),
        _ => if args.len() > 1 { &args[1..] } else { &[] },
    };
    if operands.is_empty() {
        return Err(format!("{}() requires at least one other set", name));
    }
    for other in operands {
        acc = combine(&acc, &operand_keys(other, name)?);
    }
    Ok(acc)
}

fn union_of(a: &HashSet<Key>, b: &HashSet<Key>) -> HashSet<Key> {
    a.union(b).cloned().collect()
}
fn intersection_of(a: &HashSet<Key>, b: &HashSet<Key>) -> HashSet<Key> {
    a.intersection(b).cloned().collect()
}
fn difference_of(a: &HashSet<Key>, b: &HashSet<Key>) -> HashSet<Key> {
    a.difference(b).cloned().collect()
}
fn symmetric_difference_of(a: &HashSet<Key>, b: &HashSet<Key>) -> HashSet<Key> {
    a.symmetric_difference(b).cloned().collect()
}

fn set_add(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "add")?;
    let value = args.get(1).ok_or("add() requires a value")?;
    let key = Key::of(value).map_err(|e| format!("add(): {}", e))?;
    set.borrow_mut().insert(key);
    Ok(Value::Nil)
}

fn set_discard(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "discard")?;
    let value = args.get(1).ok_or("discard() requires a value")?;
    // An unhashable value cannot be in the set, so discarding it is a no-op
    // rather than an error — as in Python.
    if let Ok(key) = Key::of(value) {
        set.borrow_mut().remove(&key);
    }
    Ok(Value::Nil)
}

fn set_remove(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "remove")?;
    let value = args.get(1).ok_or("remove() requires a value")?;
    let key = Key::of(value).map_err(|e| format!("remove(): {}", e))?;
    // Unlike `discard`, a missing element is an error.
    if !set.borrow_mut().remove(&key) {
        return Err(format!(
            "remove(): {} is not in the set",
            format_value(&key.to_value(), true)
        ));
    }
    Ok(Value::Nil)
}

fn set_pop(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "pop")?;
    // Python removes an arbitrary element; the smallest is chosen here so the
    // result is reproducible, the same reason iteration and display are sorted.
    let smallest = set.borrow().iter().min().cloned();
    match smallest {
        Some(key) => {
            set.borrow_mut().remove(&key);
            Ok(key.to_value())
        }
        None => Err("pop(): set is empty".to_string()),
    }
}

fn set_clear(args: Vec<Value>) -> Result<Value, String> {
    want_set(&args, 0, "clear")?.borrow_mut().clear();
    Ok(Value::Nil)
}

fn set_copy(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "copy")?;
    let cloned = set.borrow().clone();
    Ok(Value::set_of_keys(cloned))
}

fn set_union(args: Vec<Value>) -> Result<Value, String> {
    let base = want_set(&args, 0, "union")?.borrow().clone();
    Ok(Value::set_of_keys(fold_operands(
        &args, "union", base, union_of,
    )?))
}

fn set_intersection(args: Vec<Value>) -> Result<Value, String> {
    let base = want_set(&args, 0, "intersection")?.borrow().clone();
    Ok(Value::set_of_keys(fold_operands(
        &args,
        "intersection",
        base,
        intersection_of,
    )?))
}

fn set_difference(args: Vec<Value>) -> Result<Value, String> {
    let base = want_set(&args, 0, "difference")?.borrow().clone();
    Ok(Value::set_of_keys(fold_operands(
        &args,
        "difference",
        base,
        difference_of,
    )?))
}

fn set_symmetric_difference(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "symmetric_difference")?;
    let other = operand_keys(
        args.get(1)
            .ok_or("symmetric_difference() requires another set")?,
        "symmetric_difference",
    )?;
    let result = symmetric_difference_of(&set.borrow(), &other);
    Ok(Value::set_of_keys(result))
}

/// The four `*_update` methods, which replace the receiver's contents in place.
fn update_in_place(
    args: &[Value],
    name: &str,
    combine: fn(&HashSet<Key>, &HashSet<Key>) -> HashSet<Key>,
) -> Result<Value, String> {
    let set = want_set(args, 0, name)?;
    // Every operand is read before the receiver is touched, so `a.update(a)`
    // cannot deadlock on the RefCell.
    let mut acc = set.borrow().clone();
    let operands: &[Value] = match args.get(1) {
        Some(Value::Tuple(items)) => items.as_ref(),
        _ => if args.len() > 1 { &args[1..] } else { &[] },
    };
    if operands.is_empty() {
        return Err(format!("{}() requires at least one other set", name));
    }
    for other in operands {
        acc = combine(&acc, &operand_keys(other, name)?);
    }
    *set.borrow_mut() = acc;
    Ok(Value::Nil)
}

fn set_update(args: Vec<Value>) -> Result<Value, String> {
    update_in_place(&args, "update", union_of)
}
fn set_intersection_update(args: Vec<Value>) -> Result<Value, String> {
    update_in_place(&args, "intersection_update", intersection_of)
}
fn set_difference_update(args: Vec<Value>) -> Result<Value, String> {
    update_in_place(&args, "difference_update", difference_of)
}
fn set_symmetric_difference_update(args: Vec<Value>) -> Result<Value, String> {
    update_in_place(&args, "symmetric_difference_update", symmetric_difference_of)
}

fn set_isdisjoint(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "isdisjoint")?;
    let other = operand_keys(
        args.get(1).ok_or("isdisjoint() requires another set")?,
        "isdisjoint",
    )?;
    let disjoint = set.borrow().is_disjoint(&other);
    bool_val(disjoint)
}

fn set_issubset(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "issubset")?;
    let other = operand_keys(
        args.get(1).ok_or("issubset() requires another set")?,
        "issubset",
    )?;
    let subset = set.borrow().is_subset(&other);
    bool_val(subset)
}

fn set_issuperset(args: Vec<Value>) -> Result<Value, String> {
    let set = want_set(&args, 0, "issuperset")?;
    let other = operand_keys(
        args.get(1).ok_or("issuperset() requires another set")?,
        "issuperset",
    )?;
    let superset = set.borrow().is_superset(&other);
    bool_val(superset)
}

// --- dispatch ---------------------------------------------------------------
// --- parameter specifications and method definitions -----------------------
static POS_0: &[&str] = &["/self"];
static POS_1: &[&str] = &["/self", "/1"];
static POS_2: &[&str] = &["/self", "/1", "/2"];
static POS_3: &[&str] = &["/self", "/1", "/2", "/3"];
static POS_VAR: &[&str] = &["/self", "*args"];

macro_rules! pos_def {
    ($static_name:ident, $name:literal, $func:ident, $params:expr) => {
        static $static_name: NativeVmDef = NativeVmDef {
            name: $name,
            params: $params,
            func: |vm, args| vm.call_native($func, args),
        };
    };
}
macro_rules! kw_def {
    ($static_name:ident, $name:literal, $func:ident, $params:expr) => {
        static $static_name: NativeVmDef = NativeVmDef {
            name: $name,
            params: $params,
            func: |vm, args| vm.call_native($func, args),
        };
    };
}

// Set methods
pos_def!(SET_ADD, "add", set_add, POS_1);
pos_def!(SET_CLEAR, "clear", set_clear, POS_0);
pos_def!(SET_COPY, "copy", set_copy, POS_0);
pos_def!(SET_DIFFERENCE, "difference", set_difference, POS_VAR);
pos_def!(SET_DIFFERENCE_UPDATE, "difference_update", set_difference_update, POS_VAR);
pos_def!(SET_DISCARD, "discard", set_discard, POS_1);
pos_def!(SET_INTERSECTION, "intersection", set_intersection, POS_VAR);
pos_def!(SET_INTERSECTION_UPDATE, "intersection_update", set_intersection_update, POS_VAR);
pos_def!(SET_ISDISJOINT, "isdisjoint", set_isdisjoint, POS_1);
pos_def!(SET_ISSUBSET, "issubset", set_issubset, POS_1);
pos_def!(SET_ISSUPERSET, "issuperset", set_issuperset, POS_1);
pos_def!(SET_POP, "pop", set_pop, POS_0);
pos_def!(SET_REMOVE, "remove", set_remove, POS_1);
pos_def!(SET_SYMMETRIC_DIFFERENCE, "symmetric_difference", set_symmetric_difference, POS_1);
pos_def!(SET_SYMMETRIC_DIFFERENCE_UPDATE, "symmetric_difference_update", set_symmetric_difference_update, POS_1);
pos_def!(SET_UNION, "union", set_union, POS_VAR);
pos_def!(SET_UPDATE, "update", set_update, POS_VAR);

/// All 17 of CPython's `set` methods.
const SET_METHODS: &[(&str, &NativeVmDef)] = &[
    ("add", &SET_ADD),
    ("clear", &SET_CLEAR),
    ("copy", &SET_COPY),
    ("difference", &SET_DIFFERENCE),
    ("difference_update", &SET_DIFFERENCE_UPDATE),
    ("discard", &SET_DISCARD),
    ("intersection", &SET_INTERSECTION),
    ("intersection_update", &SET_INTERSECTION_UPDATE),
    ("isdisjoint", &SET_ISDISJOINT),
    ("issubset", &SET_ISSUBSET),
    ("issuperset", &SET_ISSUPERSET),
    ("pop", &SET_POP),
    ("remove", &SET_REMOVE),
    ("symmetric_difference", &SET_SYMMETRIC_DIFFERENCE),
    ("symmetric_difference_update", &SET_SYMMETRIC_DIFFERENCE_UPDATE),
    ("union", &SET_UNION),
    ("update", &SET_UPDATE),
];

/// `clear`, `copy`, `remove`, and `update` name a method on more than one type.
/// Reached through a dot the receiver picks the implementation, but the *free
/// function* form has only one name to bind, so these dispatch on their first
/// argument. (`pop` already did, and `count`/`index` read a list or a sequence.)
macro_rules! by_receiver {
    ($name:ident, $label:literal, $($variant:pat => $imp:ident),+ $(,)?) => {
        fn $name(args: Vec<Value>) -> Result<Value, String> {
            match args.first() {
                $(Some($variant) => $imp(args),)+
                Some(other) => Err(format!(
                    concat!($label, "() does not apply to {}"),
                    type_name(other)
                )),
                None => Err(concat!($label, "() requires an argument").to_string()),
            }
        }
    };
}

by_receiver!(clear_any, "clear",
    Value::List(_) => list_clear,
    Value::Set(_) => set_clear,
    Value::Dict(_) | Value::Object(..) => dict_clear);
by_receiver!(copy_any, "copy",
    Value::List(_) => list_copy,
    Value::Set(_) => set_copy,
    Value::Dict(_) | Value::Object(..) => dict_copy);
by_receiver!(remove_any, "remove",
    Value::List(_) => list_remove,
    Value::Set(_) => set_remove);
by_receiver!(update_any, "update",
    Value::Set(_) => set_update,
    Value::Dict(_) | Value::Object(..) => dict_update);

// String methods
pos_def!(STR_CAPITALIZE, "capitalize", str_capitalize, POS_0);
pos_def!(STR_CASEFOLD, "casefold", str_casefold, POS_0);
pos_def!(STR_CENTER, "center", str_center, POS_2);
pos_def!(STR_COUNT, "count", str_count, POS_3);
kw_def!(STR_ENCODE, "encode", str_encode, &["/self", "encoding", "errors"]);
pos_def!(STR_ENDSWITH, "endswith", str_endswith, POS_3);
kw_def!(STR_EXPANDTABS, "expandtabs", str_expandtabs, &["/self", "tabsize"]);
pos_def!(STR_FIND, "find", str_find, POS_3);
kw_def!(STR_FORMAT, "format", str_format, &["/self", "*args", "**kwargs"]);
pos_def!(STR_FORMAT_MAP, "format_map", str_format_map, POS_1);
pos_def!(STR_INDEX, "index", str_index, POS_3);
pos_def!(STR_ISALNUM, "isalnum", str_isalnum, POS_0);
pos_def!(STR_ISALPHA, "isalpha", str_isalpha, POS_0);
pos_def!(STR_ISASCII, "isascii", str_isascii, POS_0);
pos_def!(STR_ISDECIMAL, "isdecimal", str_isdecimal, POS_0);
pos_def!(STR_ISDIGIT, "isdigit", str_isdigit, POS_0);
pos_def!(STR_ISIDENTIFIER, "isidentifier", str_isidentifier, POS_0);
pos_def!(STR_ISLOWER, "islower", str_islower, POS_0);
pos_def!(STR_ISNUMERIC, "isnumeric", str_isnumeric, POS_0);
pos_def!(STR_ISPRINTABLE, "isprintable", str_isprintable, POS_0);
pos_def!(STR_ISSPACE, "isspace", str_isspace, POS_0);
pos_def!(STR_ISTITLE, "istitle", str_istitle, POS_0);
pos_def!(STR_ISUPPER, "isupper", str_isupper, POS_0);
pos_def!(STR_JOIN, "join", str_join, POS_1);
pos_def!(STR_LJUST, "ljust", str_ljust, POS_2);
pos_def!(STR_LOWER, "lower", str_lower, POS_0);
pos_def!(STR_LSTRIP, "lstrip", str_lstrip, POS_1);
pos_def!(STR_MAKETRANS, "maketrans", str_maketrans, POS_3);
pos_def!(STR_PARTITION, "partition", str_partition, POS_1);
pos_def!(STR_REMOVEPREFIX, "removeprefix", str_removeprefix, POS_1);
pos_def!(STR_REMOVESUFFIX, "removesuffix", str_removesuffix, POS_1);
kw_def!(STR_REPLACE, "replace", str_replace, &["/self", "old", "new", "count"]);
pos_def!(STR_RFIND, "rfind", str_rfind, POS_3);
pos_def!(STR_RINDEX, "rindex", str_rindex, POS_3);
pos_def!(STR_RJUST, "rjust", str_rjust, POS_2);
pos_def!(STR_RPARTITION, "rpartition", str_rpartition, POS_1);
kw_def!(STR_RSPLIT, "rsplit", str_rsplit, &["/self", "sep", "maxsplit"]);
pos_def!(STR_RSTRIP, "rstrip", str_rstrip, POS_1);
kw_def!(STR_SPLIT, "split", str_split, &["/self", "sep", "maxsplit"]);
kw_def!(STR_SPLITLINES, "splitlines", str_splitlines, &["/self", "keepends"]);
pos_def!(STR_STARTSWITH, "startswith", str_startswith, POS_3);
pos_def!(STR_STRIP, "strip", str_strip, POS_1);
pos_def!(STR_SWAPCASE, "swapcase", str_swapcase, POS_0);
pos_def!(STR_TITLE, "title", str_title, POS_0);
pos_def!(STR_TRANSLATE, "translate", str_translate, POS_1);
pos_def!(STR_UPPER, "upper", str_upper, POS_0);
pos_def!(STR_ZFILL, "zfill", str_zfill, POS_1);
pos_def!(STR_STARTS_WITH, "starts_with", str_startswith, POS_3);
pos_def!(STR_ENDS_WITH, "ends_with", str_endswith, POS_3);

/// CPython's 46 implementable `str` methods, plus the two snake_case spellings
/// Blaze shipped first. `encode` is absent — it returns bytes.
const STR_METHODS: &[(&str, &NativeVmDef)] = &[
    ("capitalize", &STR_CAPITALIZE),
    ("casefold", &STR_CASEFOLD),
    ("center", &STR_CENTER),
    ("count", &STR_COUNT),
    ("encode", &STR_ENCODE),
    ("endswith", &STR_ENDSWITH),
    ("expandtabs", &STR_EXPANDTABS),
    ("find", &STR_FIND),
    ("format", &STR_FORMAT),
    ("format_map", &STR_FORMAT_MAP),
    ("index", &STR_INDEX),
    ("isalnum", &STR_ISALNUM),
    ("isalpha", &STR_ISALPHA),
    ("isascii", &STR_ISASCII),
    ("isdecimal", &STR_ISDECIMAL),
    ("isdigit", &STR_ISDIGIT),
    ("isidentifier", &STR_ISIDENTIFIER),
    ("islower", &STR_ISLOWER),
    ("isnumeric", &STR_ISNUMERIC),
    ("isprintable", &STR_ISPRINTABLE),
    ("isspace", &STR_ISSPACE),
    ("istitle", &STR_ISTITLE),
    ("isupper", &STR_ISUPPER),
    ("join", &STR_JOIN),
    ("ljust", &STR_LJUST),
    ("lower", &STR_LOWER),
    ("lstrip", &STR_LSTRIP),
    ("maketrans", &STR_MAKETRANS),
    ("partition", &STR_PARTITION),
    ("removeprefix", &STR_REMOVEPREFIX),
    ("removesuffix", &STR_REMOVESUFFIX),
    ("replace", &STR_REPLACE),
    ("rfind", &STR_RFIND),
    ("rindex", &STR_RINDEX),
    ("rjust", &STR_RJUST),
    ("rpartition", &STR_RPARTITION),
    ("rsplit", &STR_RSPLIT),
    ("rstrip", &STR_RSTRIP),
    ("split", &STR_SPLIT),
    ("splitlines", &STR_SPLITLINES),
    ("startswith", &STR_STARTSWITH),
    ("strip", &STR_STRIP),
    ("swapcase", &STR_SWAPCASE),
    ("title", &STR_TITLE),
    ("translate", &STR_TRANSLATE),
    ("upper", &STR_UPPER),
    ("zfill", &STR_ZFILL),
    ("starts_with", &STR_STARTS_WITH),
    ("ends_with", &STR_ENDS_WITH),
];

// List methods
pos_def!(LIST_APPEND, "append", list_append, POS_1);
pos_def!(LIST_CLEAR, "clear", list_clear, POS_0);
pos_def!(LIST_COPY, "copy", list_copy, POS_0);
pos_def!(LIST_COUNT, "count", list_count, POS_1);
pos_def!(LIST_EXTEND, "extend", list_extend, POS_1);
pos_def!(LIST_INDEX, "index", list_index, POS_3);
pos_def!(LIST_INSERT, "insert", list_insert, POS_2);
pos_def!(LIST_POP, "pop", pop, POS_VAR);
pos_def!(LIST_REMOVE, "remove", list_remove, POS_1);
pos_def!(LIST_REVERSE, "reverse", list_reverse, POS_0);
pos_def!(LIST_JOIN, "join", str_join, POS_1);

/// All 11 of CPython's `list` methods.
const LIST_METHODS: &[(&str, &NativeVmDef)] = &[
    ("append", &LIST_APPEND),
    ("clear", &LIST_CLEAR),
    ("copy", &LIST_COPY),
    ("count", &LIST_COUNT),
    ("extend", &LIST_EXTEND),
    ("index", &LIST_INDEX),
    ("insert", &LIST_INSERT),
    ("pop", &LIST_POP),
    ("remove", &LIST_REMOVE),
    ("reverse", &LIST_REVERSE),
    ("join", &LIST_JOIN),
];

// Dict methods
pos_def!(DICT_CLEAR, "clear", dict_clear, POS_0);
pos_def!(DICT_COPY, "copy", dict_copy, POS_0);
pos_def!(DICT_FROMKEYS, "fromkeys", dict_fromkeys, POS_2);
pos_def!(DICT_GET, "get", dict_get, POS_2);
pos_def!(DICT_HAS, "has", dict_has, POS_1);
pos_def!(DICT_ITEMS, "items", dict_items, POS_0);
pos_def!(DICT_KEYS, "keys", dict_keys, POS_0);
pos_def!(DICT_POP, "pop", pop, POS_VAR);
pos_def!(DICT_POPITEM, "popitem", dict_popitem, POS_0);
pos_def!(DICT_SETDEFAULT, "setdefault", dict_setdefault, POS_2);
kw_def!(DICT_UPDATE, "update", dict_update, &["/self", "*args", "**kwargs"]);
pos_def!(DICT_VALUES, "values", dict_values, POS_0);

/// All 11 of CPython's `dict` methods, plus Blaze's own `has`.
const DICT_METHODS: &[(&str, &NativeVmDef)] = &[
    ("clear", &DICT_CLEAR),
    ("copy", &DICT_COPY),
    ("fromkeys", &DICT_FROMKEYS),
    ("get", &DICT_GET),
    ("has", &DICT_HAS),
    ("items", &DICT_ITEMS),
    ("keys", &DICT_KEYS),
    ("pop", &DICT_POP),
    ("popitem", &DICT_POPITEM),
    ("setdefault", &DICT_SETDEFAULT),
    ("update", &DICT_UPDATE),
    ("values", &DICT_VALUES),
];

/// Methods that read a sequence without mutating it, so they work on the
/// immutable sequence types too.
/// `"text".encode()` -- text to its UTF-8 bytes.
///
/// UTF-8 only. A Rust `String` is already UTF-8, so this is a view of the
/// storage rather than a conversion, and no other encoding could be produced
/// without a table this interpreter does not carry.
fn str_encode(args: Vec<Value>) -> Result<Value, String> {
    match args.first() {
        Some(Value::Str(s)) => {
            if let Some(enc_val) = args.get(1) {
                if enc_val != &Value::Nil {
                    let enc = want_str(&args, 1, "encode")?;
                    let enc_lower = enc.to_lowercase();
                    if enc_lower != "utf-8" && enc_lower != "utf8" {
                        return Err(format!("unknown encoding: {}", enc));
                    }
                }
            }
            Ok(Value::Bytes(std::rc::Rc::new(s.as_bytes().to_vec())))
        }
        other => Err(format!(
            "encode() requires a string, got {}",
            other.map(crate::vm::type_name).unwrap_or("nothing")
        )),
    }
}

// Bytes methods
kw_def!(BYTES_DECODE, "decode", bytes_decode, &["/self", "encoding", "errors"]);
pos_def!(BYTES_HEX, "hex", bytes_hex, POS_0);
pos_def!(BYTES_COUNT, "count", bytes_count, POS_3);
pos_def!(BYTES_STARTSWITH, "startswith", bytes_startswith, POS_3);
pos_def!(BYTES_ENDSWITH, "endswith", bytes_endswith, POS_3);

/// A byte string's own methods.
///
/// Deliberately few. `bytes` exists so binary data can be *carried* accurately;
/// the text operations belong on `str`, and offering `upper` or `strip` here
/// would invite treating bytes as latin-1 text, which is the mistake Python 2
/// made and Python 3 exists to prevent.
const BYTES_METHODS: &[(&str, &NativeVmDef)] = &[
    ("decode", &BYTES_DECODE),
    ("hex", &BYTES_HEX),
    ("count", &BYTES_COUNT),
    ("startswith", &BYTES_STARTSWITH),
    ("endswith", &BYTES_ENDSWITH),
];

/// The bytes of the receiver, for a method that only accepts one.
fn bytes_arg(args: &[Value], who: &str) -> Result<std::rc::Rc<Vec<u8>>, String> {
    match args.first() {
        Some(Value::Bytes(b)) => Ok(b.clone()),
        other => Err(format!(
            "{}() requires bytes, got {}",
            who,
            other.map(crate::vm::type_name).unwrap_or("nothing")
        )),
    }
}

/// `b"abc".decode()` -- bytes back to text.
///
/// Refuses invalid UTF-8 rather than replacing it, because a silent replacement
/// character is a corrupted string that looks fine until something downstream
/// compares it.
fn bytes_decode(args: Vec<Value>) -> Result<Value, String> {
    let bytes = bytes_arg(&args, "decode")?;
    if let Some(enc_val) = args.get(1) {
        if enc_val != &Value::Nil {
            let enc = want_str(&args, 1, "decode")?;
            let enc_lower = enc.to_lowercase();
            if enc_lower != "utf-8" && enc_lower != "utf8" {
                return Err(format!("unknown encoding: {}", enc));
            }
        }
    }
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok(Value::Str(crate::text::Text::from(text.to_string()))),
        Err(e) => Err(format!("cannot decode as UTF-8: {}", e)),
    }
}

/// Lowercase hex, two digits per byte, as CPython's `bytes.hex()`.
fn bytes_hex(args: Vec<Value>) -> Result<Value, String> {
    let bytes = bytes_arg(&args, "hex")?;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes.iter() {
        out.push_str(&format!("{:02x}", byte));
    }
    Ok(Value::Str(crate::text::Text::from(out)))
}

/// Occurrences of a sub-sequence, or of a single byte given as an integer.
fn bytes_count(args: Vec<Value>) -> Result<Value, String> {
    let bytes = bytes_arg(&args, "count")?;
    let needle = bytes_needle(args.get(1), "count")?;
    if needle.is_empty() {
        return Ok(Value::Int(bytes.len() as i64 + 1));
    }
    let mut count = 0i64;
    let mut at = 0usize;
    // Non-overlapping, as CPython counts.
    while at + needle.len() <= bytes.len() {
        if bytes[at..at + needle.len()] == needle[..] {
            count += 1;
            at += needle.len();
        } else {
            at += 1;
        }
    }
    Ok(Value::Int(count))
}

fn bytes_startswith(args: Vec<Value>) -> Result<Value, String> {
    let bytes = bytes_arg(&args, "startswith")?;
    let needle = bytes_needle(args.get(1), "startswith")?;
    Ok(Value::Bool(bytes.starts_with(&needle)))
}

fn bytes_endswith(args: Vec<Value>) -> Result<Value, String> {
    let bytes = bytes_arg(&args, "endswith")?;
    let needle = bytes_needle(args.get(1), "endswith")?;
    Ok(Value::Bool(bytes.ends_with(&needle)))
}

/// A sub-sequence argument: bytes, or a single byte written as an integer --
/// which is what indexing a `bytes` hands back, so the two have to agree.
fn bytes_needle(arg: Option<&Value>, who: &str) -> Result<Vec<u8>, String> {
    match arg {
        Some(Value::Bytes(b)) => Ok((**b).clone()),
        Some(Value::Int(n)) if (0..=255).contains(n) => Ok(vec![*n as u8]),
        other => Err(format!(
            "{}() expects bytes or a byte value, got {}",
            who,
            other.map(crate::vm::type_name).unwrap_or("nothing")
        )),
    }
}

pos_def!(SEQ_COUNT, "count", seq_count, POS_1);
pos_def!(SEQ_INDEX, "index", seq_index, POS_3);
pos_def!(SEQ_JOIN, "join", str_join, POS_1);

const SEQ_METHODS: &[(&str, &NativeVmDef)] = &[
    ("count", &SEQ_COUNT),
    ("index", &SEQ_INDEX),
    ("join", &SEQ_JOIN),
];

/// The implementation of `prop` for this receiver, or `None` if the name is not
/// a method of that type.
///
/// This is a direct lookup, deliberately not a global-namespace one: names like
/// `count` and `index` are plausible variable names, and resolving through
/// globals would let `count = 0` break every `xs.count(...)` in the program.
pub fn method_for(receiver: &Value, prop: &str) -> Option<(&'static str, &'static NativeVmDef)> {
    // A set answers to its own 17 methods first, then to the read-only sequence
    // helpers, so `s.count(x)` still works alongside `s.union(t)`.
    if matches!(receiver, Value::Set(_)) {
        return SET_METHODS
            .iter()
            .chain(SEQ_METHODS)
            .find(|(name, _)| *name == prop)
            .copied();
    }
    let table = match receiver {
        Value::Str(_) => STR_METHODS,
        Value::Bytes(_) => BYTES_METHODS,
        Value::List(_) => LIST_METHODS,
        Value::Dict(_) => DICT_METHODS,
        Value::Tuple(_) | Value::Range(..) => SEQ_METHODS,
        _ => return None,
    };
    table.iter().find(|(name, _)| *name == prop).copied()
}

/// Every method name a built-in value answers to, for `dir()`.
pub fn method_names(receiver: &Value) -> Vec<&'static str> {
    let tables: &[&[(&'static str, &'static NativeVmDef)]] = match receiver {
        Value::Set(_) => &[SET_METHODS, SEQ_METHODS],
        Value::Str(_) => &[STR_METHODS],
        Value::Bytes(_) => &[BYTES_METHODS],
        Value::List(_) => &[LIST_METHODS],
        Value::Dict(_) => &[DICT_METHODS],
        Value::Tuple(_) | Value::Range(..) => &[SEQ_METHODS],
        _ => &[],
    };
    tables.iter().flat_map(|t| t.iter().map(|(name, _)| *name)).collect()
}

pos_def!(DISPATCH_CLEAR, "clear", clear_any, POS_0);
pos_def!(DISPATCH_COPY, "copy", copy_any, POS_0);
pos_def!(DISPATCH_REMOVE, "remove", remove_any, POS_1);
kw_def!(DISPATCH_UPDATE, "update", update_any, &["/self", "*args", "**kwargs"]);
pos_def!(DISPATCH_POP, "pop", pop, POS_VAR);

/// Register every method as a free function as well, so `count(xs, 1)` and
/// `xs.count(1)` stay two spellings of one implementation.
///
/// `list` wins where a name appears in more than one table and the two differ,
/// because those implementations (`pop`, `count`, `index`) already dispatch on
/// the receiver's type themselves.
pub fn install(globals: &mut crate::fxhash::FastMap<String, Value>) {
    for (name, def) in DICT_METHODS
        .iter()
        .chain(STR_METHODS)
        .chain(SEQ_METHODS)
        .chain(SET_METHODS)
        .chain(LIST_METHODS)
    {
        globals.insert((*name).to_string(), Value::NativeVm(def, None));
    }

    // Last word: a name shared by several types needs the dispatching form as
    // its free function, not whichever table happened to be chained last.
    for (name, def) in [
        ("clear", &DISPATCH_CLEAR),
        ("copy", &DISPATCH_COPY),
        ("remove", &DISPATCH_REMOVE),
        ("update", &DISPATCH_UPDATE),
        ("pop", &DISPATCH_POP),
    ] {
        globals.insert(name.to_string(), Value::NativeVm(def, None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Every name CPython exposes on these types, so a missing one is a test
    /// failure rather than something noticed later.
    const CPYTHON_STR: &[&str] = &[
        "capitalize", "casefold", "center", "count", "encode", "endswith", "expandtabs", "find",
        "format", "format_map", "index", "isalnum", "isalpha", "isascii", "isdecimal", "isdigit",
        "isidentifier", "islower", "isnumeric", "isprintable", "isspace", "istitle", "isupper",
        "join", "ljust", "lower", "lstrip", "maketrans", "partition", "removeprefix",
        "removesuffix", "replace", "rfind", "rindex", "rjust", "rpartition", "rsplit", "rstrip",
        "split", "splitlines", "startswith", "strip", "swapcase", "title", "translate", "upper",
        "zfill",
    ];
    const CPYTHON_LIST: &[&str] = &[
        "append", "clear", "copy", "count", "extend", "index", "insert", "pop", "remove",
        "reverse", "sort",
    ];
    const CPYTHON_SET: &[&str] = &[
        "add", "clear", "copy", "difference", "difference_update", "discard",
        "intersection", "intersection_update", "isdisjoint", "issubset", "issuperset",
        "pop", "remove", "symmetric_difference", "symmetric_difference_update", "union",
        "update",
    ];
    const CPYTHON_DICT: &[&str] = &[
        "clear", "copy", "fromkeys", "get", "items", "keys", "pop", "popitem", "setdefault",
        "update", "values",
    ];

    fn a_str() -> Value {
        Value::Str(crate::text::Text::from(String::new()))
    }
    fn a_list() -> Value {
        Value::new_list(Vec::new())
    }
    fn a_dict() -> Value {
        Value::new_dict(HashMap::new())
    }

    /// All 47 now. `encode` was the last gap, and it was a gap because there
    /// was no bytes type for it to return.
    #[test]
    fn every_cpython_str_method_resolves() {
        let missing: Vec<&str> = CPYTHON_STR
            .iter()
            .copied()
            .filter(|m| method_for(&a_str(), m).is_none())
            .collect();
        assert!(missing.is_empty(), "unexpected gaps in str: {:?}", missing);
    }

    #[test]
    fn text_round_trips_through_its_bytes() {
        let text = Value::Str(crate::text::Text::from("héllo".to_string()));
        let encoded = str_encode(vec![text.clone()]).unwrap();
        // Six bytes for five characters: the point of keeping the two apart.
        let Value::Bytes(raw) = &encoded else {
            panic!("encode did not produce bytes")
        };
        assert_eq!(raw.len(), 6);
        assert_eq!(bytes_decode(vec![encoded]).unwrap(), text);
    }

    #[test]
    fn invalid_utf8_is_refused_rather_than_replaced() {
        let bad = Value::Bytes(std::rc::Rc::new(vec![0xff, 0xfe]));
        assert!(bytes_decode(vec![bad]).is_err());
    }

    #[test]
    fn every_cpython_list_method_resolves() {
        let missing: Vec<&str> = CPYTHON_LIST
            .iter()
            .copied()
            // `sort` takes a `key` callback, so it resolves through
            // `callbacks::method_for` instead -- a different table, but still a
            // method that resolves.
            .filter(|m| {
                method_for(&a_list(), m).is_none()
                    && crate::callbacks::method_for(&a_list(), m).is_none()
            })
            .collect();
        assert!(missing.is_empty(), "missing on list: {:?}", missing);
    }

    #[test]
    fn every_cpython_dict_method_resolves() {
        let missing: Vec<&str> = CPYTHON_DICT
            .iter()
            .copied()
            .filter(|m| method_for(&a_dict(), m).is_none())
            .collect();
        assert!(missing.is_empty(), "missing on dict: {:?}", missing);
    }

    fn a_set() -> Value {
        Value::new_set(Vec::new()).expect("empty set")
    }

    #[test]
    fn every_cpython_set_method_resolves() {
        let missing: Vec<&str> = CPYTHON_SET
            .iter()
            .copied()
            .filter(|m| method_for(&a_set(), m).is_none())
            .collect();
        assert!(missing.is_empty(), "missing on set: {:?}", missing);
    }

    #[test]
    fn a_set_holds_only_hashable_values() {
        // A list could be mutated after insertion, so it can never be a member.
        assert!(Value::new_set(vec![Value::new_list(vec![])]).is_err());
        assert!(set_add(vec![a_set(), Value::new_list(vec![])]).is_err());
        // Discarding an unhashable value is a no-op, not an error, as in Python.
        assert!(set_discard(vec![a_set(), Value::new_list(vec![])]).is_ok());
    }

    #[test]
    fn updating_a_set_with_itself_does_not_deadlock() {
        // Both operands are the same Rc; reading before writing is what saves it.
        let s = Value::new_set(vec![Value::Int(1)]).unwrap();
        assert!(set_update(vec![s.clone(), s.clone()]).is_ok());
        assert!(set_intersection_update(vec![s.clone(), s.clone()]).is_ok());
        assert!(set_difference_update(vec![s.clone(), s.clone()]).is_ok());
        let Value::Set(inner) = s else { panic!("expected a set") };
        // `a.difference_update(a)` empties it, as in Python.
        assert!(inner.borrow().is_empty());
    }

    #[test]
    fn set_methods_take_any_iterable_like_pythons() {
        let s = Value::new_set(vec![Value::Int(1)]).unwrap();
        let xs = Value::new_list(vec![Value::Int(2)]);
        let Value::Set(result) = call(set_union, vec![s, xs]) else {
            panic!("expected a set");
        };
        assert_eq!(result.borrow().len(), 2);
    }

    #[test]
    fn methods_do_not_leak_across_types() {
        assert!(method_for(&a_str(), "append").is_none());
        assert!(method_for(&a_list(), "upper").is_none());
        assert!(method_for(&a_dict(), "sort").is_none());
        // `print` is a global, never reachable through a dot.
        assert!(method_for(&a_str(), "print").is_none());
    }

    fn call(f: Native, args: Vec<Value>) -> Value {
        f(args).expect("call should succeed")
    }
    fn s(v: &str) -> Value {
        Value::Str(crate::text::Text::from(v.to_string()))
    }

    #[test]
    fn string_positions_are_in_characters_not_bytes() {
        // "héllo" is six bytes but five characters; Python reports 2.
        assert_eq!(call(str_find, vec![s("héllo"), s("llo")]), Value::Int(2));
        assert_eq!(call(str_count, vec![s("héllo"), s("l")]), Value::Int(2));
    }

    #[test]
    fn find_and_index_differ_only_when_absent() {
        assert_eq!(call(str_find, vec![s("abc"), s("z")]), Value::Int(-1));
        assert!(str_index(vec![s("abc"), s("z")]).is_err());
    }

    #[test]
    fn title_follows_pythons_word_rule() {
        // Not a typo: Python's boundary is any non-alphabetic character, so the
        // apostrophe starts a new word.
        assert_eq!(call(str_title, vec![s("they're ok")]), s("They'Re Ok"));
        assert_eq!(call(str_istitle, vec![s("They'Re Ok")]), Value::Bool(true));
    }

    #[test]
    fn zfill_keeps_the_sign_in_front() {
        assert_eq!(call(str_zfill, vec![s("-5"), Value::Int(4)]), s("-005"));
        assert_eq!(call(str_zfill, vec![s("5"), Value::Int(4)]), s("0005"));
    }

    #[test]
    fn split_without_a_separator_collapses_whitespace() {
        let Value::List(parts) = call(str_split, vec![s("  a  b  ")]) else {
            panic!("expected a list");
        };
        assert_eq!(parts.borrow().len(), 2);
    }

    #[test]
    fn an_empty_needle_counts_the_gaps() {
        // Python: "abc".count("") == 4.
        assert_eq!(call(str_count, vec![s("abc"), s("")]), Value::Int(4));
    }

    #[test]
    fn format_refuses_to_mix_field_numbering_styles() {
        // Python raises here rather than guessing, and so does this.
        assert!(str_format(vec![s("{} and {0}"), s("x")]).is_err());
        assert!(str_format(vec![s("{0} and {}"), s("x")]).is_err());
        // Either style on its own is fine.
        assert_eq!(call(str_format, vec![s("{} {}"), s("a"), s("b")]), s("a b"));
        assert_eq!(
            call(str_format, vec![s("{1} {0}"), s("a"), s("b")]),
            s("b a")
        );
    }

    #[test]
    fn join_accepts_both_argument_orders() {
        let xs = Value::new_list(vec![s("a"), s("b")]);
        assert_eq!(call(str_join, vec![s("-"), xs.clone()]), s("a-b"));
        assert_eq!(call(str_join, vec![xs, s("-")]), s("a-b"));
    }

    #[test]
    fn list_copy_is_shallow_but_distinct() {
        let original = Value::new_list(vec![Value::Int(1)]);
        let copied = call(list_copy, vec![original.clone()]);
        call(list_append, vec![copied, Value::Int(2)]);
        let Value::List(l) = original else {
            panic!("expected a list");
        };
        assert_eq!(l.borrow().len(), 1, "the copy must not alias the original");
    }

    #[test]
    fn insert_clamps_instead_of_failing() {
        let xs = Value::new_list(vec![Value::Int(1)]);
        call(list_insert, vec![xs.clone(), Value::Int(99), Value::Int(2)]);
        call(list_insert, vec![xs.clone(), Value::Int(-99), Value::Int(0)]);
        let Value::List(l) = xs else { panic!("expected a list") };
        assert_eq!(*l.borrow(), vec![Value::Int(0), Value::Int(1), Value::Int(2)]);
    }

    #[test]
    fn updating_a_dict_with_itself_does_not_deadlock() {
        // Both arguments are the same Rc, so a naive borrow_mut + borrow panics.
        let d = Value::new_dict(HashMap::from([(Key::from("a"), Value::Int(1))]));
        assert!(dict_update(vec![d.clone(), d]).is_ok());
    }

    #[test]
    fn pop_dispatches_on_its_receiver() {
        let xs = Value::new_list(vec![Value::Int(1), Value::Int(2)]);
        assert_eq!(call(pop, vec![xs]), Value::Int(2));

        let d = Value::new_dict(HashMap::from([(Key::from("a"), Value::Int(1))]));
        assert_eq!(call(pop, vec![d.clone(), s("a")]), Value::Int(1));
        // A default keeps a missing key from raising.
        assert_eq!(call(pop, vec![d, s("zz"), Value::Int(7)]), Value::Int(7));
    }
}
