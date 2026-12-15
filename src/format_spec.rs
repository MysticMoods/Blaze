//! Python's format-specification mini-language: what follows the `:` in
//! `f"{x:>10.2f}"`, and the second argument of `format(x, spec)`.
//!
//! ```text
//! [[fill]align][sign][#][0][width][grouping][.precision][type]
//! ```
//!
//! Pure functions over a `Value`, with no VM: a value that needs its `__str__`
//! run is rendered by the caller first and arrives here as text. Every case
//! the tests below pin was checked against CPython's `format`.

use crate::instructions::{format_float, Value};
use num_bigint::BigInt;

#[derive(Debug, Default, PartialEq)]
struct Spec {
    fill: Option<char>,
    align: Option<char>,
    sign: Option<char>,
    alternate: bool,
    zero: bool,
    width: Option<usize>,
    grouping: Option<char>,
    precision: Option<usize>,
    kind: Option<char>,
}

fn parse(spec: &str) -> Result<Spec, String> {
    let chars: Vec<char> = spec.chars().collect();
    let mut at = 0;
    let mut out = Spec::default();
    let is_align = |c: char| matches!(c, '<' | '>' | '^' | '=');

    if chars.len() >= 2 && is_align(chars[1]) {
        out.fill = Some(chars[0]);
        out.align = Some(chars[1]);
        at = 2;
    } else if !chars.is_empty() && is_align(chars[0]) {
        out.align = Some(chars[0]);
        at = 1;
    }
    if let Some(&c) = chars.get(at) {
        if matches!(c, '+' | '-' | ' ') {
            out.sign = Some(c);
            at += 1;
        }
    }
    if chars.get(at) == Some(&'#') {
        out.alternate = true;
        at += 1;
    }
    if chars.get(at) == Some(&'0') {
        out.zero = true;
        at += 1;
    }
    let digits = |at: &mut usize| {
        let start = *at;
        while chars.get(*at).is_some_and(|c| c.is_ascii_digit()) {
            *at += 1;
        }
        (*at > start).then(|| chars[start..*at].iter().collect::<String>())
    };
    if let Some(width) = digits(&mut at) {
        out.width = Some(width.parse().map_err(|_| "Too many decimal digits in format string")?);
    }
    if let Some(&c) = chars.get(at) {
        if c == ',' || c == '_' {
            out.grouping = Some(c);
            at += 1;
        }
    }
    if chars.get(at) == Some(&'.') {
        at += 1;
        let precision = digits(&mut at).ok_or("Format specifier missing precision")?;
        out.precision =
            Some(precision.parse().map_err(|_| "Too many decimal digits in format string")?);
    }
    if let Some(&c) = chars.get(at) {
        out.kind = Some(c);
        at += 1;
    }
    if at != chars.len() {
        return Err(format!("Invalid format specifier '{}'", spec));
    }
    Ok(out)
}

/// Format `value` by `spec`. `text` is how the value reads as a string, used
/// for anything that is not a number and for an empty spec.
pub fn format_value_with(value: &Value, spec: &str, text: &str) -> Result<String, String> {
    if spec.is_empty() {
        return Ok(text.to_string());
    }
    let spec = parse(spec)?;
    // A bool is a number everywhere else in Blaze, and in a numeric format
    // here; with no type or `s` it reads as its word, as CPython's does.
    let numeric = match value {
        Value::Int(_) | Value::BigInt(_) | Value::Float(_) => true,
        Value::Bool(_) => spec.kind.is_some_and(|k| k != 's'),
        _ => false,
    };
    if !numeric {
        return format_text(text, &spec, value);
    }
    match (value, spec.kind) {
        (Value::Float(_), Some('d' | 'b' | 'o' | 'x' | 'X' | 'c')) => Err(format!(
            "Unknown format code '{}' for object of type 'float'",
            spec.kind.unwrap_or('?')
        )),
        (Value::Float(f), _) => format_float_spec(*f, &spec),
        (_, Some('e' | 'E' | 'f' | 'F' | 'g' | 'G' | '%')) => {
            let as_float = match value {
                Value::Int(n) => *n as f64,
                Value::Bool(b) => f64::from(u8::from(*b)),
                Value::BigInt(n) => {
                    use num_traits::ToPrimitive;
                    n.to_f64().ok_or("int too large to convert to float")?
                }
                _ => unreachable!("numeric"),
            };
            format_float_spec(as_float, &spec)
        }
        _ => {
            let n = value.as_bigint().ok_or("expected an integer")?;
            format_int(&n, &spec)
        }
    }
}

fn format_text(text: &str, spec: &Spec, value: &Value) -> Result<String, String> {
    if let Some(kind) = spec.kind.filter(|&k| k != 's') {
        return Err(format!(
            "Unknown format code '{}' for object of type '{}'",
            kind,
            crate::vm::type_name(value)
        ));
    }
    if spec.sign.is_some() {
        return Err("Sign not allowed in string format specifier".to_string());
    }
    if spec.align == Some('=') {
        return Err("'=' alignment not allowed in string format specifier".to_string());
    }
    let body: String = match spec.precision {
        Some(p) => text.chars().take(p).collect(),
        None => text.to_string(),
    };
    Ok(pad(String::new(), body, spec, '<'))
}

fn format_int(n: &BigInt, spec: &Spec) -> Result<String, String> {
    if spec.precision.is_some() {
        return Err("Precision not allowed in integer format specifier".to_string());
    }
    let negative = n.sign() == num_bigint::Sign::Minus;
    let magnitude = n.magnitude();
    let (digits, prefix) = match spec.kind {
        None | Some('d') | Some('n') => (magnitude.to_str_radix(10), ""),
        Some('b') => (magnitude.to_str_radix(2), "0b"),
        Some('o') => (magnitude.to_str_radix(8), "0o"),
        Some('x') => (magnitude.to_str_radix(16), "0x"),
        Some('X') => (magnitude.to_str_radix(16).to_uppercase(), "0X"),
        Some('c') => {
            use num_traits::ToPrimitive;
            let code = n.to_u32().and_then(char::from_u32).ok_or("%c arg not in range(0x110000)")?;
            return Ok(pad(String::new(), code.to_string(), spec, '<'));
        }
        Some(other) => {
            return Err(format!("Unknown format code '{}' for object of type 'int'", other))
        }
    };
    let every = if matches!(spec.kind, Some('b' | 'o' | 'x' | 'X')) { 4 } else { 3 };
    if spec.grouping == Some(',') && every == 4 {
        return Err(format!("Cannot specify ',' with '{}'.", spec.kind.unwrap_or('?')));
    }
    let digits = match spec.grouping {
        Some(sep) => group(&digits, sep, every),
        None => digits,
    };
    let mut lead = sign_of(negative, spec.sign);
    if spec.alternate {
        lead.push_str(prefix);
    }
    Ok(pad(lead, digits, spec, '>'))
}

fn format_float_spec(x: f64, spec: &Spec) -> Result<String, String> {
    // `-0.0` keeps its sign, as in CPython; a NaN never shows one.
    let negative = x.is_sign_negative() && !x.is_nan();
    let magnitude = x.abs();
    let upper = matches!(spec.kind, Some('E' | 'F' | 'G'));

    let body = if !magnitude.is_finite() {
        let word = if magnitude.is_nan() { "nan" } else { "inf" };
        if upper { word.to_uppercase() } else { word.to_string() }
    } else {
        match spec.kind {
            Some('f' | 'F') => fixed(magnitude, spec.precision.unwrap_or(6), spec.alternate),
            Some('%') => {
                fixed(magnitude * 100.0, spec.precision.unwrap_or(6), spec.alternate) + "%"
            }
            Some('e' | 'E') => {
                let text = scientific(magnitude, spec.precision.unwrap_or(6), spec.alternate);
                if upper { text.to_uppercase() } else { text }
            }
            Some('g' | 'G') => {
                let text = general(magnitude, spec.precision.unwrap_or(6), spec.alternate, false);
                if upper { text.to_uppercase() } else { text }
            }
            None => match spec.precision {
                // No type and no precision: the value's ordinary reading.
                None => format_float(magnitude),
                Some(p) => general(magnitude, p, spec.alternate, true),
            },
            Some(other) => {
                return Err(format!("Unknown format code '{}' for object of type 'float'", other))
            }
        }
    };
    let body = match spec.grouping {
        Some(sep) if magnitude.is_finite() => {
            let split = body.find(|c: char| !c.is_ascii_digit()).unwrap_or(body.len());
            format!("{}{}", group(&body[..split], sep, 3), &body[split..])
        }
        _ => body,
    };
    Ok(pad(sign_of(negative, spec.sign), body, spec, '>'))
}

fn fixed(x: f64, precision: usize, alternate: bool) -> String {
    let text = format!("{:.*}", precision, x);
    if alternate && precision == 0 { text + "." } else { text }
}

/// `d.dddde+XX`, Python's spelling: a signed exponent of at least two digits.
fn scientific(x: f64, precision: usize, alternate: bool) -> String {
    let text = format!("{:.*e}", precision, x);
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let mantissa = if alternate && precision == 0 { format!("{}.", mantissa) } else { mantissa.to_string() };
    format!("{}e{}{:02}", mantissa, if exponent < 0 { '-' } else { '+' }, exponent.abs())
}

/// The `g` rule: scientific when the exponent is below -4 or at least the
/// precision, fixed otherwise, then trailing zeros removed unless `#`. With no
/// type at all (`keep_point`), a fixed result keeps at least one decimal.
fn general(x: f64, precision: usize, alternate: bool, keep_point: bool) -> String {
    let p = precision.max(1);
    if x == 0.0 {
        let text = if alternate { format!("{:.*}", p - 1, 0.0) } else { "0".to_string() };
        return if keep_point && !text.contains('.') { text + ".0" } else { text };
    }
    // The exponent after rounding to `p` significant digits.
    let rounded = format!("{:.*e}", p - 1, x);
    let exponent: i32 = rounded.split_once('e').map_or(0, |(_, e)| e.parse().unwrap_or(0));
    if exponent < -4 || exponent >= p as i32 {
        let text = scientific(x, p - 1, alternate);
        if alternate {
            text
        } else {
            let (mantissa, exp) = text.split_once('e').unwrap_or((&text, ""));
            format!("{}e{}", strip_zeros(mantissa), exp)
        }
    } else {
        let decimals = (p as i32 - 1 - exponent).max(0) as usize;
        let text = format!("{:.*}", decimals, x);
        let text = if alternate { text } else { strip_zeros(&text) };
        if keep_point && !text.contains('.') { text + ".0" } else { text }
    }
}

fn strip_zeros(text: &str) -> String {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text.to_string()
    }
}

fn group(digits: &str, separator: char, every: usize) -> String {
    let count = digits.chars().count();
    let mut out = String::with_capacity(digits.len() + count / every);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (count - i).is_multiple_of(every) {
            out.push(separator);
        }
        out.push(c);
    }
    out
}

fn sign_of(negative: bool, sign: Option<char>) -> String {
    match (negative, sign) {
        (true, _) => "-".to_string(),
        (false, Some('+')) => "+".to_string(),
        (false, Some(' ')) => " ".to_string(),
        _ => String::new(),
    }
}

/// Fit `lead` (sign and prefix) and `body` into the width. `=` pads between
/// them, which is what the `0` flag asks for when no alignment is given.
fn pad(lead: String, body: String, spec: &Spec, default_align: char) -> String {
    let width = spec.width.unwrap_or(0);
    let length = lead.chars().count() + body.chars().count();
    if length >= width {
        return lead + &body;
    }
    let (fill, align) = match (spec.fill, spec.align) {
        (fill, Some(align)) => (fill.unwrap_or(' '), align),
        (None, None) if spec.zero => ('0', '='),
        _ => (' ', default_align),
    };
    let missing = width - length;
    let run = |n: usize| std::iter::repeat_n(fill, n).collect::<String>();
    match align {
        '<' => lead + &body + &run(missing),
        '^' => run(missing / 2) + &lead + &body + &run(missing - missing / 2),
        '=' => lead + &run(missing) + &body,
        _ => run(missing) + &lead + &body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(value: Value, spec: &str) -> String {
        let text = crate::instructions::format_value(&value, false);
        format_value_with(&value, spec, &text).unwrap()
    }

    /// Each expected string is what CPython 3's `format(value, spec)` returns.
    #[test]
    fn floats_match_cpython() {
        let cases: &[(f64, &str, &str)] = &[
            (3.14657, ".2f", "3.15"),
            (2.5, ".0f", "2"),
            (3.5, ".0f", "4"),
            (1234567.891, ",.2f", "1,234,567.89"),
            (1234567.891, "_.1f", "1_234_567.9"),
            (0.5, ".1%", "50.0%"),
            (-3.14657, "+.3f", "-3.147"),
            (3.14657, "+.3f", "+3.147"),
            (3.14657, " .1f", " 3.1"),
            (12345.678, ".3e", "1.235e+04"),
            (0.000123, "E", "1.230000E-04"),
            (1234.5, "g", "1234.5"),
            (1234567.0, "g", "1.23457e+06"),
            (0.0001, "g", "0.0001"),
            (0.00001, "g", "1e-05"),
            (100.0, ".2g", "1e+02"),
            (1.0, ".3", "1.0"),
            (1234.5, ".3", "1.23e+03"),
            (2.0, "#.0f", "2."),
            (3.14657, "10.2f", "      3.15"),
            (3.14657, "<10.2f", "3.15      "),
            (3.14657, "^10.2f", "   3.15   "),
            (-3.14657, "010.2f", "-000003.15"),
            (3.14657, "*>8.1f", "*****3.1"),
            (2.0, "", "2.0"),
            (1e20, "", "1e+20"),
            (f64::INFINITY, "f", "inf"),
            (f64::NEG_INFINITY, "F", "-INF"),
        ];
        for (value, spec, expected) in cases {
            assert_eq!(f(Value::Float(*value), spec), *expected, "format({value}, {spec:?})");
        }
    }

    #[test]
    fn integers_match_cpython() {
        let cases: &[(i64, &str, &str)] = &[
            (42, "", "42"),
            (42, "5", "   42"),
            (42, "<5", "42   "),
            (42, "05", "00042"),
            (-42, "05", "-0042"),
            (1234567, ",", "1,234,567"),
            (1234567, "_", "1_234_567"),
            (255, "x", "ff"),
            (255, "#X", "0XFF"),
            (5, "#b", "0b101"),
            (255, "08b", "11111111"),
            (65535, "_x", "ffff"),
            (1048575, "#_b", "0b1111_1111_1111_1111_1111"),
            (8, "o", "10"),
            (65, "c", "A"),
            (42, "+d", "+42"),
            (7, ".2f", "7.00"),
            (3, "%", "300.000000%"),
            (-7, "=+6", "-    7"),
        ];
        for (value, spec, expected) in cases {
            assert_eq!(f(Value::Int(*value), spec), *expected, "format({value}, {spec:?})");
        }
        let big: BigInt = "123456789012345678901234567890".parse().unwrap();
        assert_eq!(
            f(Value::BigInt(std::rc::Rc::new(big)), ","),
            "123,456,789,012,345,678,901,234,567,890"
        );
    }

    #[test]
    fn strings_and_bools_match_cpython() {
        let s = |t: &str| Value::Str(crate::text::Text::from(t.to_string()));
        assert_eq!(f(s("abc"), "<6"), "abc   ");
        assert_eq!(f(s("abc"), ">6"), "   abc");
        assert_eq!(f(s("abc"), "^7"), "  abc  ");
        assert_eq!(f(s("abc"), "-^7"), "--abc--");
        assert_eq!(f(s("abcdef"), ".3"), "abc");
        assert_eq!(f(s("abc"), "6"), "abc   ");
        assert_eq!(f(Value::Bool(true), ""), "true");
        assert_eq!(f(Value::Bool(true), "d"), "1");
        assert_eq!(f(Value::Bool(true), ">6"), "  true");
    }

    #[test]
    fn nonsense_is_refused_with_cpythons_reason() {
        let err = |v: Value, spec: &str| {
            let text = crate::instructions::format_value(&v, false);
            format_value_with(&v, spec, &text).unwrap_err()
        };
        assert!(err(Value::Str("a".into()), "d").contains("Unknown format code 'd'"));
        assert!(err(Value::Float(1.0), "x").contains("Unknown format code 'x'"));
        assert!(err(Value::Int(1), ".2d").contains("Precision not allowed"));
        assert!(err(Value::Str("a".into()), "+").contains("Sign not allowed"));
        assert!(err(Value::Int(1), ".").contains("missing precision"));
        assert!(err(Value::Int(1), "5q5").contains("Invalid format specifier"));
    }
}
