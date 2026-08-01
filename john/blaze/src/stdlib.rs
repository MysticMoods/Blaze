use std::collections::HashMap;
// At module scope: a `use` inside `load_random` does not reach the nested items
// its `entry!` invocations expand into. `RngExt` (not `Rng`) is what carries
// `random`/`random_range` in rand 0.10; `Rng` is the core trait it extends.
use rand::{RngExt, SeedableRng};
use crate::instructions::Value;
use std::time::{SystemTime, UNIX_EPOCH};

use std::cell::RefCell;
// Only the tkinter widget tables hold `Rc`, and they are Windows-only. Without
// the gate this is an unused import everywhere else — which is invisible from a
// Windows box and shows up as a warning in the Linux and macOS CI jobs.
#[cfg(windows)]
use std::rc::Rc;
#[cfg(windows)]
use native_windows_gui as nwg;

#[cfg(windows)]
thread_local! {
    static WINDOWS: RefCell<Vec<Rc<nwg::Window>>> = const { RefCell::new(Vec::new()) };
    static LABELS: RefCell<Vec<Rc<nwg::Label>>> = const { RefCell::new(Vec::new()) };
    static BUTTONS: RefCell<Vec<Rc<nwg::Button>>> = const { RefCell::new(Vec::new()) };
    static TEXT_INPUTS: RefCell<Vec<Rc<nwg::TextInput>>> = const { RefCell::new(Vec::new()) };
    static EVENT_QUEUE: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) };
}

/// Modules whose availability depends on the platform or on Cargo features.
/// `import` of an unavailable module reports that fact rather than silently
/// falling through to a file lookup.
pub fn unavailable_reason(name: &str) -> Option<&'static str> {
    match name {
        #[cfg(not(windows))]
        "tkinter" => Some("the 'tkinter' module is only available on Windows"),
        #[cfg(not(feature = "sqlite"))]
        "sqlite" => Some("this build was compiled without the 'sqlite' feature"),
        _ => None,
    }
}

/// Arguments the script itself should see: everything after `blaze run <file>`,
/// with the script path first. Set by `main` before the VM starts.
pub static SCRIPT_ARGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

pub fn load_module(name: &str) -> Option<Value> {
    match name {
        "sys" => Some(load_sys()),
        "math" => Some(load_math()),
        "time" => Some(load_time()),
        "random" => Some(load_random()),
        #[cfg(windows)]
        "tkinter" => Some(load_tkinter()),
        "fs" => Some(load_fs()),
        "json" => Some(load_json()),
        "net" => Some(load_net()),
        "thread" => Some(load_thread()),
        "crypto" => Some(load_crypto()),
        #[cfg(feature = "sqlite")]
        "sqlite" => Some(load_sqlite()),
        "ffi" => Some(load_ffi()),
        "process" => Some(load_process()),
        // Named `aio` because `async` is a keyword: `import async` would not parse.
        "aio" => Some(crate::aio::load()),
        _ => None,
    }
}

/// Process-level access: arguments, environment, exit, and streams.
fn load_sys() -> Value {
    let mut dict = HashMap::new();

    let args: Vec<Value> = SCRIPT_ARGS
        .get()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(Value::Str)
        .collect();
    dict.insert("argv".to_string(), Value::new_list(args));

    dict.insert("platform".to_string(), Value::Str(std::env::consts::OS.to_string()));
    dict.insert("version".to_string(), Value::Str(env!("CARGO_PKG_VERSION").to_string()));

    dict.insert("getenv".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Str(name)) = args.first() else {
            return Err("sys.getenv expects (name: string, [default])".to_string());
        };
        match std::env::var(name.as_str()) {
            Ok(value) => Ok(Value::Str(value)),
            // Absent variables yield the caller's default, or nil.
            Err(_) => Ok(args.get(1).cloned().unwrap_or(Value::Nil)),
        }
    }));

    dict.insert("setenv".to_string(), Value::NativeFunction(|args| {
        match (args.first(), args.get(1)) {
            (Some(Value::Str(name)), Some(Value::Str(value))) => {
                std::env::set_var(name.as_str(), value.as_str());
                Ok(Value::Nil)
            }
            _ => Err("sys.setenv expects (name: string, value: string)".to_string()),
        }
    }));

    dict.insert("environ".to_string(), Value::NativeFunction(|_args| {
        let vars = std::env::vars().map(|(k, v)| (k, Value::Str(v))).collect();
        Ok(crate::instructions::dict_from_strings(vars))
    }));

    dict.insert("cwd".to_string(), Value::NativeFunction(|_args| {
        std::env::current_dir()
            .map(|p| Value::Str(p.to_string_lossy().into_owned()))
            .map_err(|e| e.to_string())
    }));

    dict.insert("exit".to_string(), Value::NativeFunction(|args| {
        let code = match args.first() {
            Some(Value::Int(n)) => *n as i32,
            None => 0,
            Some(other) => return Err(format!("sys.exit expects an int, got {:?}", other)),
        };
        // Flush so buffered output is not lost on the way out.
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(code);
    }));

    dict.insert("eprint".to_string(), Value::NativeFunction(|args| {
        let rendered: Vec<String> = args
            .iter()
            .map(|v| crate::instructions::format_value(v, false))
            .collect();
        eprintln!("{}", rendered.join(" "));
        Ok(Value::Nil)
    }));

    crate::instructions::dict_from_strings(dict)
}

// ---------------------------------------------------------------------------
// math
//
// A complete implementation of CPython's `math` module: every one of its 61
// public names. Anything Rust's std does not provide (the gamma and error
// functions, `nextafter`, `ulp`, exact `fsum`) is implemented here and checked
// against CPython.
// ---------------------------------------------------------------------------

/// Coerce an argument to f64, accepting ints as Python does.
fn num(args: &[Value], i: usize, who: &str) -> Result<f64, String> {
    match args.get(i) {
        Some(Value::Float(f)) => Ok(*f),
        Some(Value::Int(n)) => Ok(*n as f64),
        Some(Value::Bool(b)) => Ok(if *b { 1.0 } else { 0.0 }),
        // `math` is float-only, so an arbitrary-precision argument is rounded.
        // Beyond about 1.8e308 there is no float to round *to*, and returning
        // infinity silently would be worse than saying so.
        Some(Value::BigInt(n)) => {
            use num_traits::ToPrimitive;
            match n.to_f64() {
                Some(f) if f.is_finite() => Ok(f),
                _ => Err(format!(
                    "math.{} received an integer too large to convert to a float",
                    who
                )),
            }
        }
        Some(other) => Err(format!(
            "math.{} expects a number, got {}",
            who,
            crate::vm::type_name(other)
        )),
        None => Err(format!("math.{} takes an argument", who)),
    }
}

/// Coerce to an integer, rejecting floats with a fractional part the way
/// CPython's integer-only functions do.
fn int(args: &[Value], i: usize, who: &str) -> Result<i64, String> {
    match args.get(i) {
        Some(Value::Int(n)) => Ok(*n),
        Some(Value::Float(f)) if f.fract() == 0.0 => Ok(*f as i64),
        Some(Value::Float(_)) => Err(format!("math.{} expects an integer", who)),
        Some(other) => Err(format!(
            "math.{} expects an integer, got {}",
            who,
            crate::vm::type_name(other)
        )),
        None => Err(format!("math.{} takes an argument", who)),
    }
}

/// An integer argument, at arbitrary precision.
///
/// [`int`] above yields an `i64` and is right for every function whose result is
/// a float anyway. The *integer-valued* ones need this instead: `factorial(30)`
/// has an exact answer that no `i64` holds, and refusing a promoted integer
/// contradicted `type()`, which calls one an `"int"` like any other — the error
/// read `expects an integer, got int`.
fn big_int(args: &[Value], i: usize, who: &str) -> Result<num_bigint::BigInt, String> {
    use num_traits::FromPrimitive;
    match args.get(i) {
        Some(Value::Int(n)) => Ok((*n).into()),
        Some(Value::BigInt(n)) => Ok((**n).clone()),
        Some(Value::Bool(b)) => Ok(i64::from(*b).into()),
        Some(Value::Float(f)) if f.is_finite() && f.fract() == 0.0 => {
            num_bigint::BigInt::from_f64(*f)
                .ok_or_else(|| format!("math.{} expects an integer", who))
        }
        Some(Value::Float(_)) => Err(format!("math.{} expects an integer", who)),
        Some(other) => Err(format!(
            "math.{} expects an integer, got {}",
            who,
            crate::vm::type_name(other)
        )),
        None => Err(format!("math.{} takes an argument", who)),
    }
}

/// How many multiplications a single call may do.
///
/// `factorial`, `comb`, and `perm` each loop once per unit of their argument, so
/// an absurd one is not slow but effectively non-terminating — and the result
/// would exhaust memory long before it finished. Refused with a reason, as an
/// over-large `**` exponent is. 100_000! already runs to 456_574 digits.
const MAX_INT_ITERATIONS: u64 = 100_000;

fn iteration_count(n: &num_bigint::BigInt, who: &str) -> Result<u64, String> {
    use num_traits::ToPrimitive;
    match n.to_u64() {
        Some(k) if k <= MAX_INT_ITERATIONS => Ok(k),
        _ => Err(format!(
            "math.{} argument is too large; the result would exhaust memory",
            who
        )),
    }
}

/// The numbers in a list/tuple/set/range argument.
fn numbers(args: &[Value], i: usize, who: &str) -> Result<Vec<f64>, String> {
    let seq = args
        .get(i)
        .and_then(crate::vm::sequence_items)
        .ok_or_else(|| format!("math.{} expects a sequence", who))?;
    seq.iter()
        .map(|v| match v {
            Value::Float(f) => Ok(*f),
            Value::Int(n) => Ok(*n as f64),
            other => Err(format!(
                "math.{} expects numbers, got {}",
                who,
                crate::vm::type_name(other)
            )),
        })
        .collect()
}

/// Lanczos approximation, g=7 n=9 — accurate to roughly 1e-15 relative, which
/// is what CPython's own implementation targets.
const LANCZOS_G: f64 = 7.0;
const LANCZOS_C: [f64; 9] = [
    0.99999999999980993,
    676.5203681218851,
    -1259.1392167224028,
    771.32342877765313,
    -176.61502916214059,
    12.507343278686905,
    -0.13857109526572012,
    9.9843695780195716e-6,
    1.5056327351493116e-7,
];

fn gamma_fn(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    // Poles at zero and the negative integers.
    if x == 0.0 || (x < 0.0 && x.fract() == 0.0) {
        return f64::NAN;
    }
    if x < 0.5 {
        // Reflection, so the series only ever runs on the right half-plane.
        std::f64::consts::PI / ((std::f64::consts::PI * x).sin() * gamma_fn(1.0 - x))
    } else {
        let x = x - 1.0;
        let mut a = LANCZOS_C[0];
        let t = x + LANCZOS_G + 0.5;
        for (i, c) in LANCZOS_C.iter().enumerate().skip(1) {
            a += c / (x + i as f64);
        }
        let result = (2.0 * std::f64::consts::PI).sqrt() * t.powf(x + 0.5) * (-t).exp() * a;
        // Γ(n) is an exact integer for small positive n; snap to it so
        // `gamma(5)` is 24.0 rather than 23.999999999999996.
        let rounded = result.round();
        if x.fract() == 0.0 && result.is_finite() && (result - rounded).abs() < 1e-6 * result.abs()
        {
            rounded
        } else {
            result
        }
    }
}

fn lgamma_fn(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x == 0.0 || (x < 0.0 && x.fract() == 0.0) {
        return f64::INFINITY;
    }
    // Γ(1) and Γ(2) are exactly 1, so their logs are exactly zero. The Lanczos
    // series lands a few ulp off, and CPython reports these as exact.
    if x == 1.0 || x == 2.0 {
        return 0.0;
    }
    if x < 0.5 {
        // log|Γ(x)| via reflection, staying in logs to avoid overflow.
        let s = (std::f64::consts::PI * x).sin().abs();
        std::f64::consts::PI.ln() - s.ln() - lgamma_fn(1.0 - x)
    } else {
        let x = x - 1.0;
        let mut a = LANCZOS_C[0];
        let t = x + LANCZOS_G + 0.5;
        for (i, c) in LANCZOS_C.iter().enumerate().skip(1) {
            a += c / (x + i as f64);
        }
        0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + a.ln()
    }
}

/// erf by Maclaurin series for small |x|, and 1 - erfc from a continued
/// fraction beyond it — the crossover keeps both branches well inside their
/// convergent range.
fn erf_fn(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x.abs() > 6.0 {
        return x.signum();
    }
    if x.abs() < 2.0 {
        let mut term = x;
        let mut sum = x;
        let x2 = x * x;
        for n in 1..200 {
            term *= -x2 / n as f64;
            let add = term / (2 * n + 1) as f64;
            sum += add;
            if add.abs() < 1e-18 * sum.abs() {
                break;
            }
        }
        2.0 / std::f64::consts::PI.sqrt() * sum
    } else {
        x.signum() * (1.0 - erfc_fn(x.abs()))
    }
}

fn erfc_fn(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x < 0.0 {
        return 2.0 - erfc_fn(-x);
    }
    if x < 2.0 {
        return 1.0 - erf_fn(x);
    }
    if x > 30.0 {
        return 0.0;
    }
    // Lentz's algorithm on the continued fraction for erfc.
    let tiny = 1e-300;
    let mut f = tiny;
    let mut c = f;
    let mut d = 0.0f64;
    for i in 0..300 {
        let (a, b) = if i == 0 {
            (1.0, x)
        } else {
            (i as f64 / 2.0, if i % 2 == 1 { x } else { x })
        };
        let (a, b) = if i == 0 { (a, b) } else { (a, b) };
        d = b + a * d;
        if d.abs() < tiny {
            d = tiny;
        }
        c = b + a / c;
        if c.abs() < tiny {
            c = tiny;
        }
        d = 1.0 / d;
        let delta = c * d;
        f *= delta;
        if (delta - 1.0).abs() < 1e-17 {
            break;
        }
    }
    (-x * x).exp() / std::f64::consts::PI.sqrt() * f
}

/// Shewchuk's exact summation: keeps every partial that cannot be absorbed, so
/// the result is correctly rounded rather than order-dependent.
fn fsum_exact(values: &[f64]) -> f64 {
    let mut partials: Vec<f64> = Vec::new();
    for &v in values {
        let mut x = v;
        let mut i = 0;
        for j in 0..partials.len() {
            let mut y = partials[j];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let hi = x + y;
            let lo = y - (hi - x);
            if lo != 0.0 {
                partials[i] = lo;
                i += 1;
            }
            x = hi;
        }
        partials.truncate(i);
        partials.push(x);
    }
    partials.iter().sum()
}

fn factorial_checked(n: num_bigint::BigInt) -> Result<Value, String> {
    use num_traits::{One, Signed};
    if n.is_negative() {
        return Err("math.factorial expects a non-negative integer".to_string());
    }
    let limit = iteration_count(&n, "factorial")?;
    let mut acc = num_bigint::BigInt::one();
    for i in 2..=limit {
        acc *= i;
    }
    Ok(Value::integer(acc))
}

/// `n` choose `k`, built up multiplicatively so the intermediates stay as small
/// as they can. Each division is exact — `acc` after step `i` is `C(n, i+1)`.
fn comb_of(n: num_bigint::BigInt, k: num_bigint::BigInt, who: &str) -> Result<Value, String> {
    use num_traits::{One, Signed};
    if n.is_negative() || k.is_negative() {
        return Err(format!("math.{} expects non-negative integers", who));
    }
    if k > n {
        return Ok(Value::Int(0));
    }
    // `C(n, k) == C(n, n - k)`, so take whichever needs fewer steps.
    let smaller = (&n - &k).min(k);
    let limit = iteration_count(&smaller, who)?;
    let mut acc = num_bigint::BigInt::one();
    for i in 0..limit {
        acc *= &n - i;
        acc /= i + 1;
    }
    Ok(Value::integer(acc))
}

/// Declare a one-argument float function.
macro_rules! f1 {
    ($dict:expr, $name:literal, $body:expr) => {
        $dict.insert(
            $name.to_string(),
            Value::NativeFunction(|args| {
                let x = num(&args, 0, $name)?;
                #[allow(clippy::redundant_closure_call)]
                Ok(Value::Float(($body)(x)))
            }),
        );
    };
}

/// Declare a two-argument float function.
macro_rules! f2 {
    ($dict:expr, $name:literal, $body:expr) => {
        $dict.insert(
            $name.to_string(),
            Value::NativeFunction(|args| {
                let x = num(&args, 0, $name)?;
                let y = num(&args, 1, $name)?;
                #[allow(clippy::redundant_closure_call)]
                Ok(Value::Float(($body)(x, y)))
            }),
        );
    };
}

/// Declare a one-argument float predicate.
macro_rules! p1 {
    ($dict:expr, $name:literal, $body:expr) => {
        $dict.insert(
            $name.to_string(),
            Value::NativeFunction(|args| {
                let x = num(&args, 0, $name)?;
                #[allow(clippy::redundant_closure_call)]
                Ok(Value::Bool(($body)(x)))
            }),
        );
    };
}

fn load_math() -> Value {
    let mut dict = HashMap::new();

    // --- Constants ---
    dict.insert("pi".to_string(), Value::Float(std::f64::consts::PI));
    dict.insert("e".to_string(), Value::Float(std::f64::consts::E));
    dict.insert("tau".to_string(), Value::Float(std::f64::consts::TAU));
    dict.insert("inf".to_string(), Value::Float(f64::INFINITY));
    dict.insert("nan".to_string(), Value::Float(f64::NAN));

    // --- Power and logarithms ---
    f1!(dict, "sqrt", |x: f64| x.sqrt());
    f1!(dict, "cbrt", |x: f64| x.cbrt());
    f1!(dict, "exp", |x: f64| x.exp());
    f1!(dict, "exp2", |x: f64| x.exp2());
    f1!(dict, "expm1", |x: f64| x.exp_m1());
    f1!(dict, "log2", |x: f64| x.log2());
    f1!(dict, "log10", |x: f64| x.log10());
    f1!(dict, "log1p", |x: f64| x.ln_1p());
    f2!(dict, "pow", |x: f64, y: f64| x.powf(y));

    // `log(x)` is natural; `log(x, base)` changes it.
    dict.insert(
        "log".to_string(),
        Value::NativeFunction(|args| {
            let x = num(&args, 0, "log")?;
            if args.len() > 1 {
                let base = num(&args, 1, "log")?;
                Ok(Value::Float(x.ln() / base.ln()))
            } else {
                Ok(Value::Float(x.ln()))
            }
        }),
    );

    // --- Trigonometry ---
    f1!(dict, "sin", |x: f64| x.sin());
    f1!(dict, "cos", |x: f64| x.cos());
    f1!(dict, "tan", |x: f64| x.tan());
    f1!(dict, "asin", |x: f64| x.asin());
    f1!(dict, "acos", |x: f64| x.acos());
    f1!(dict, "atan", |x: f64| x.atan());
    f2!(dict, "atan2", |y: f64, x: f64| y.atan2(x));
    f1!(dict, "sinh", |x: f64| x.sinh());
    f1!(dict, "cosh", |x: f64| x.cosh());
    f1!(dict, "tanh", |x: f64| x.tanh());
    f1!(dict, "asinh", |x: f64| x.asinh());
    f1!(dict, "acosh", |x: f64| x.acosh());
    f1!(dict, "atanh", |x: f64| x.atanh());
    f1!(dict, "degrees", |x: f64| x.to_degrees());
    f1!(dict, "radians", |x: f64| x.to_radians());

    // --- Rounding and sign ---
    // These return ints, as in Python, so they cannot go through `f1!`.
    dict.insert(
        "floor".to_string(),
        Value::NativeFunction(|args| Ok(Value::Int(num(&args, 0, "floor")?.floor() as i64))),
    );
    dict.insert(
        "ceil".to_string(),
        Value::NativeFunction(|args| Ok(Value::Int(num(&args, 0, "ceil")?.ceil() as i64))),
    );
    dict.insert(
        "trunc".to_string(),
        Value::NativeFunction(|args| Ok(Value::Int(num(&args, 0, "trunc")?.trunc() as i64))),
    );
    f1!(dict, "fabs", |x: f64| x.abs());
    f2!(dict, "copysign", |x: f64, y: f64| x.copysign(y));
    f2!(dict, "fmod", |x: f64, y: f64| x % y);

    // IEEE remainder: nearest, ties to even — not the same as `%`.
    f2!(dict, "remainder", |x: f64, y: f64| {
        let q = (x / y).round();
        let q = if (x / y - q).abs() == 0.5 && q % 2.0 != 0.0 {
            q - (x / y).signum()
        } else {
            q
        };
        x - q * y
    });

    // --- Predicates ---
    p1!(dict, "isnan", |x: f64| x.is_nan());
    p1!(dict, "isinf", |x: f64| x.is_infinite());
    p1!(dict, "isfinite", |x: f64| x.is_finite());

    dict.insert(
        "isclose".to_string(),
        Value::NativeFunction(|args| {
            let a = num(&args, 0, "isclose")?;
            let b = num(&args, 1, "isclose")?;
            // Builtins take no keywords, so the tolerances are positional.
            let rel = if args.len() > 2 { num(&args, 2, "isclose")? } else { 1e-9 };
            let abs = if args.len() > 3 { num(&args, 3, "isclose")? } else { 0.0 };
            if a == b {
                return Ok(Value::Bool(true));
            }
            if a.is_infinite() || b.is_infinite() || a.is_nan() || b.is_nan() {
                return Ok(Value::Bool(false));
            }
            let diff = (a - b).abs();
            Ok(Value::Bool(
                diff <= (rel * b.abs()).max(rel * a.abs()) || diff <= abs,
            ))
        }),
    );

    // --- Float representation ---
    dict.insert(
        "frexp".to_string(),
        Value::NativeFunction(|args| {
            let x = num(&args, 0, "frexp")?;
            if x == 0.0 || !x.is_finite() {
                return Ok(Value::Tuple(vec![Value::Float(x), Value::Int(0)]));
            }
            let exp = x.abs().log2().floor() as i32 + 1;
            let mantissa = x / (2f64).powi(exp);
            Ok(Value::Tuple(vec![
                Value::Float(mantissa),
                Value::Int(exp as i64),
            ]))
        }),
    );
    dict.insert(
        "modf".to_string(),
        Value::NativeFunction(|args| {
            let x = num(&args, 0, "modf")?;
            // Fractional part first, matching Python's ordering.
            Ok(Value::Tuple(vec![
                Value::Float(x.fract()),
                Value::Float(x.trunc()),
            ]))
        }),
    );
    dict.insert(
        "ldexp".to_string(),
        Value::NativeFunction(|args| {
            let x = num(&args, 0, "ldexp")?;
            let n = int(&args, 1, "ldexp")?;
            Ok(Value::Float(x * (2f64).powi(n as i32)))
        }),
    );
    f2!(dict, "nextafter", |x: f64, y: f64| {
        if x.is_nan() || y.is_nan() {
            return f64::NAN;
        }
        if x == y {
            return y;
        }
        if x == 0.0 {
            return f64::from_bits(1).copysign(y);
        }
        // Adjacent floats are adjacent bit patterns, for a fixed sign.
        let bits = x.to_bits();
        let next = if (y > x) == (x > 0.0) { bits + 1 } else { bits - 1 };
        f64::from_bits(next)
    });
    f1!(dict, "ulp", |x: f64| {
        if x.is_nan() {
            return x;
        }
        if x.is_infinite() {
            return f64::INFINITY;
        }
        let x = x.abs();
        if x == 0.0 {
            return f64::from_bits(1);
        }
        let next = f64::from_bits(x.to_bits() + 1);
        next - x
    });

    // --- Integer functions ---
    dict.insert(
        "factorial".to_string(),
        Value::NativeFunction(|args| factorial_checked(big_int(&args, 0, "factorial")?)),
    );
    dict.insert(
        "isqrt".to_string(),
        Value::NativeFunction(|args| {
            use num_traits::Signed;
            let n = big_int(&args, 0, "isqrt")?;
            if n.is_negative() {
                return Err("math.isqrt expects a non-negative integer".to_string());
            }
            // Exact at any width. The float estimate this replaced could not even
            // be formed for an argument past 2^53.
            Ok(Value::integer(n.sqrt()))
        }),
    );
    dict.insert(
        "gcd".to_string(),
        Value::NativeFunction(|args| {
            use num_integer::Integer;
            use num_traits::Zero;
            // No arguments is 0, as in Python.
            let mut acc = num_bigint::BigInt::zero();
            for i in 0..args.len() {
                acc = acc.gcd(&big_int(&args, i, "gcd")?);
            }
            Ok(Value::integer(acc))
        }),
    );
    dict.insert(
        "lcm".to_string(),
        Value::NativeFunction(|args| {
            use num_integer::Integer;
            use num_traits::{One, Zero};
            // No arguments is 1; any zero factor makes the whole thing 0.
            let mut acc = num_bigint::BigInt::one();
            for i in 0..args.len() {
                let n = big_int(&args, i, "lcm")?;
                if n.is_zero() {
                    return Ok(Value::Int(0));
                }
                acc = acc.lcm(&n);
            }
            Ok(Value::integer(acc))
        }),
    );
    dict.insert(
        "comb".to_string(),
        Value::NativeFunction(|args| {
            comb_of(big_int(&args, 0, "comb")?, big_int(&args, 1, "comb")?, "comb")
        }),
    );
    dict.insert(
        "perm".to_string(),
        Value::NativeFunction(|args| {
            use num_traits::{One, Signed};
            let n = big_int(&args, 0, "perm")?;
            let k = if args.len() > 1 {
                big_int(&args, 1, "perm")?
            } else {
                n.clone()
            };
            if n.is_negative() || k.is_negative() {
                return Err("math.perm expects non-negative integers".to_string());
            }
            if k > n {
                return Ok(Value::Int(0));
            }
            let limit = iteration_count(&k, "perm")?;
            let mut acc = num_bigint::BigInt::one();
            for i in 0..limit {
                acc *= &n - i;
            }
            Ok(Value::integer(acc))
        }),
    );

    // --- Sequence functions ---
    dict.insert(
        "hypot".to_string(),
        Value::NativeFunction(|args| {
            // Variadic, like Python's: hypot(3, 4) and hypot(1, 2, 2).
            let mut sum = 0.0;
            for i in 0..args.len() {
                let v = num(&args, i, "hypot")?;
                sum += v * v;
            }
            Ok(Value::Float(sum.sqrt()))
        }),
    );
    dict.insert(
        "dist".to_string(),
        Value::NativeFunction(|args| {
            let p = numbers(&args, 0, "dist")?;
            let q = numbers(&args, 1, "dist")?;
            if p.len() != q.len() {
                return Err("math.dist expects points of the same length".to_string());
            }
            let sum: f64 = p.iter().zip(&q).map(|(a, b)| (a - b) * (a - b)).sum();
            Ok(Value::Float(sum.sqrt()))
        }),
    );
    dict.insert(
        "fsum".to_string(),
        Value::NativeFunction(|args| Ok(Value::Float(fsum_exact(&numbers(&args, 0, "fsum")?)))),
    );
    dict.insert(
        "prod".to_string(),
        Value::NativeFunction(|args| {
            let seq = args
                .first()
                .and_then(crate::vm::sequence_items)
                .ok_or("math.prod expects a sequence")?;
            // Stays an int when every factor is one, as in Python -- at
            // arbitrary precision, so a product that leaves `i64` is exact rather
            // than an error.
            use num_traits::One;
            let all_ints = seq
                .iter()
                .all(|v| matches!(v, Value::Int(_) | Value::BigInt(_) | Value::Bool(_)));
            if all_ints {
                let mut acc = num_bigint::BigInt::one();
                for i in 0..seq.len() {
                    acc *= big_int(&seq, i, "prod")?;
                }
                return Ok(Value::integer(acc));
            }
            let mut acc = 1.0;
            for v in &seq {
                acc *= match v {
                    Value::Int(n) => *n as f64,
                    Value::BigInt(n) => {
                        use num_traits::ToPrimitive;
                        n.to_f64().unwrap_or(f64::INFINITY)
                    }
                    Value::Bool(b) => f64::from(*b),
                    Value::Float(f) => *f,
                    other => {
                        return Err(format!(
                            "math.prod expects numbers, got {}",
                            crate::vm::type_name(other)
                        ))
                    }
                };
            }
            Ok(Value::Float(acc))
        }),
    );
    dict.insert(
        "sumprod".to_string(),
        Value::NativeFunction(|args| {
            let pv = args.first().and_then(crate::vm::sequence_items);
            let qv = args.get(1).and_then(crate::vm::sequence_items);
            let (Some(pv), Some(qv)) = (pv, qv) else {
                return Err("math.sumprod expects two sequences".to_string());
            };
            if pv.len() != qv.len() {
                return Err("math.sumprod expects sequences of the same length".to_string());
            }
            // Stays an int when every factor is one, as in Python.
            let all_ints = pv.iter().chain(&qv).all(|v| matches!(v, Value::Int(_)));
            if all_ints {
                let mut acc: i64 = 0;
                for (a, b) in pv.iter().zip(&qv) {
                    if let (Value::Int(x), Value::Int(y)) = (a, b) {
                        let term = x.checked_mul(*y).ok_or("Integer overflow in math.sumprod")?;
                        acc = acc
                            .checked_add(term)
                            .ok_or("Integer overflow in math.sumprod")?;
                    }
                }
                return Ok(Value::Int(acc));
            }
            let p = numbers(&args, 0, "sumprod")?;
            let q = numbers(&args, 1, "sumprod")?;
            Ok(Value::Float(p.iter().zip(&q).map(|(a, b)| a * b).sum()))
        }),
    );

    // --- Special functions ---
    f1!(dict, "erf", erf_fn);
    f1!(dict, "erfc", erfc_fn);
    f1!(dict, "gamma", gamma_fn);
    f1!(dict, "lgamma", lgamma_fn);

    crate::instructions::dict_from_strings(dict)
}


/// The `time` module.
///
/// Wall-clock and monotonic readings, plus enough date arithmetic to format a
/// timestamp. Deliberately not a full `datetime`: there are no timezones here,
/// only UTC, and saying so is better than implying otherwise.
fn load_time() -> Value {
    let mut dict = HashMap::new();

    /// Seconds since the epoch. A clock before 1970 is an error rather than a
    /// panic — the previous version called `.expect`, which would have taken
    /// the whole interpreter down.
    fn epoch_secs() -> Result<f64, String> {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .map_err(|_| "system clock is before the epoch".to_string())
    }

    /// Civil date from a day count, by Howard Hinnant's algorithm. Correct for
    /// the proleptic Gregorian calendar, so leap years need no special-casing.
    fn civil_from_days(days: i64) -> (i64, i64, i64) {
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        (if m <= 2 { y + 1 } else { y }, m, d)
    }

    macro_rules! entry {
        ($name:literal, $body:expr) => {
            dict.insert($name.to_string(), Value::NativeFunction($body));
        };
    }

    entry!("time", |_args| Ok(Value::Float(epoch_secs()?)));

    entry!("time_ns", |_args| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| Value::Int(d.as_nanos() as i64))
            .map_err(|_| "system clock is before the epoch".to_string())
    });

    entry!("monotonic", |_args| {
        // Measured from the first call, since `Instant` has no absolute zero.
        // Only differences are meaningful, which is all a monotonic clock
        // promises anyway.
        thread_local! {
            static ORIGIN: std::time::Instant = std::time::Instant::now();
        }
        Ok(Value::Float(ORIGIN.with(|o| o.elapsed().as_secs_f64())))
    });

    entry!("sleep", |args| {
        let secs = match args.first() {
            Some(Value::Float(f)) => *f,
            Some(Value::Int(n)) => *n as f64,
            _ => return Err("time.sleep() requires a number of seconds".to_string()),
        };
        if secs < 0.0 {
            return Err("time.sleep() requires a non-negative duration".to_string());
        }
        std::thread::sleep(std::time::Duration::from_secs_f64(secs));
        Ok(Value::Nil)
    });

    // `{year, month, day, hour, minute, second, weekday, yearday}` for a UTC
    // timestamp, defaulting to now. A dict rather than a struct, so it needs no
    // new type and prints readably.
    entry!("utc", |args| {
        let secs = match args.first() {
            None | Some(Value::Nil) => epoch_secs()?,
            Some(Value::Float(f)) => *f,
            Some(Value::Int(n)) => *n as f64,
            Some(other) => {
                return Err(format!(
                    "time.utc() requires a timestamp, got {}",
                    crate::vm::type_name(other)
                ))
            }
        };
        let total = secs.floor() as i64;
        // `rem_euclid`, not `%`: a pre-1970 timestamp is negative and `%` would
        // give a negative time of day.
        let days = total.div_euclid(86_400);
        let rest = total.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        let mut fields = HashMap::new();
        fields.insert("year".to_string(), Value::Int(y));
        fields.insert("month".to_string(), Value::Int(m));
        fields.insert("day".to_string(), Value::Int(d));
        fields.insert("hour".to_string(), Value::Int(rest / 3600));
        fields.insert("minute".to_string(), Value::Int(rest % 3600 / 60));
        fields.insert("second".to_string(), Value::Int(rest % 60));
        // 1970-01-01 was a Thursday, so day 0 is weekday 3 with Monday as 0 —
        // matching Python's `date.weekday()`.
        fields.insert("weekday".to_string(), Value::Int((days + 3).rem_euclid(7)));
        let jan1 = {
            let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
            let cumulative: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
            cumulative[(m - 1) as usize] + if leap && m > 2 { 1 } else { 0 }
        };
        fields.insert("yearday".to_string(), Value::Int(jan1 + d));
        Ok(crate::instructions::dict_from_strings(fields))
    });

    // ISO 8601 in UTC: `2026-07-30T10:00:01Z`. One format, chosen because it
    // sorts lexicographically and is unambiguous, rather than a `strftime`
    // whose directives would all have to be implemented.
    entry!("iso", |args| {
        let secs = match args.first() {
            None | Some(Value::Nil) => epoch_secs()?,
            Some(Value::Float(f)) => *f,
            Some(Value::Int(n)) => *n as f64,
            Some(other) => {
                return Err(format!(
                    "time.iso() requires a timestamp, got {}",
                    crate::vm::type_name(other)
                ))
            }
        };
        let total = secs.floor() as i64;
        let (y, m, d) = civil_from_days(total.div_euclid(86_400));
        let rest = total.rem_euclid(86_400);
        Ok(Value::Str(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            y, m, d, rest / 3600, rest % 3600 / 60, rest % 60
        )))
    });

    crate::instructions::dict_from_strings(dict)
}

/// The `random` module.
///
/// Every entry draws from one seedable generator, so `random.seed(n)` makes a
/// whole run reproducible — which is what makes randomness testable at all.
fn load_random() -> Value {
    thread_local! {
        // Seeded from the thread RNG (itself OS-seeded) by default; `seed()`
        // replaces it with a reproducible one.
        static RNG: RefCell<rand::rngs::StdRng> =
            RefCell::new(rand::rngs::StdRng::from_rng(&mut rand::rng()));
    }

    fn with_rng<T>(f: impl FnOnce(&mut rand::rngs::StdRng) -> T) -> T {
        RNG.with(|r| f(&mut r.borrow_mut()))
    }

    /// A bound as an integer, for `randint` and `randrange`.
    fn int_arg(args: &[Value], i: usize, name: &str) -> Result<i64, String> {
        match args.get(i) {
            Some(Value::Int(n)) => Ok(*n),
            Some(other) => Err(format!(
                "random.{}() argument {} must be an integer, got {}",
                name,
                i + 1,
                crate::vm::type_name(other)
            )),
            None => Err(format!("random.{}() requires argument {}", name, i + 1)),
        }
    }

    let mut dict = HashMap::new();
    macro_rules! entry {
        ($name:literal, $body:expr) => {
            dict.insert($name.to_string(), Value::NativeFunction($body));
        };
    }

    entry!("random", |_args| Ok(Value::Float(
        with_rng(|r| r.random::<f64>())
    )));

    entry!("seed", |args| {
        let n = int_arg(&args, 0, "seed")?;
        RNG.with(|r| *r.borrow_mut() = rand::rngs::StdRng::seed_from_u64(n as u64));
        Ok(Value::Nil)
    });

    entry!("randint", |args| {
        // Inclusive at both ends, as in Python — `randint(1, 6)` is a die.
        let lo = int_arg(&args, 0, "randint")?;
        let hi = int_arg(&args, 1, "randint")?;
        if lo > hi {
            return Err(format!("random.randint({}, {}): empty range", lo, hi));
        }
        Ok(Value::Int(with_rng(|r| r.random_range(lo..=hi))))
    });

    entry!("randrange", |args| {
        // Exclusive at the top, like Python's and like `range`.
        let (lo, hi) = match args.len() {
            1 => (0, int_arg(&args, 0, "randrange")?),
            _ => (
                int_arg(&args, 0, "randrange")?,
                int_arg(&args, 1, "randrange")?,
            ),
        };
        if lo >= hi {
            return Err(format!("random.randrange({}, {}): empty range", lo, hi));
        }
        Ok(Value::Int(with_rng(|r| r.random_range(lo..hi))))
    });

    entry!("uniform", |args| {
        let lo = match args.first() {
            Some(Value::Float(f)) => *f,
            Some(Value::Int(n)) => *n as f64,
            _ => return Err("random.uniform() requires two numbers".to_string()),
        };
        let hi = match args.get(1) {
            Some(Value::Float(f)) => *f,
            Some(Value::Int(n)) => *n as f64,
            _ => return Err("random.uniform() requires two numbers".to_string()),
        };
        Ok(Value::Float(lo + with_rng(|r| r.random::<f64>()) * (hi - lo)))
    });

    entry!("choice", |args| {
        let items = args
            .first()
            .and_then(crate::vm::sequence_items)
            .ok_or("random.choice() requires a sequence")?;
        if items.is_empty() {
            return Err("random.choice(): sequence is empty".to_string());
        }
        let i = with_rng(|r| r.random_range(0..items.len()));
        Ok(items[i].clone())
    });

    entry!("shuffle", |args| {
        // In place, like Python's, so it needs an actual list rather than any
        // sequence — there is nothing to mutate in a tuple or a range.
        let Some(Value::List(list)) = args.first() else {
            return Err("random.shuffle() requires a list".to_string());
        };
        let mut items = list.borrow_mut();
        // Fisher-Yates.
        for i in (1..items.len()).rev() {
            let j = with_rng(|r| r.random_range(0..=i));
            items.swap(i, j);
        }
        Ok(Value::Nil)
    });

    entry!("sample", |args| {
        // `k` distinct elements, without replacement.
        let items = args
            .first()
            .and_then(crate::vm::sequence_items)
            .ok_or("random.sample() requires a sequence")?;
        let k = int_arg(&args, 1, "sample")?;
        if k < 0 || k as usize > items.len() {
            return Err(format!(
                "random.sample(): cannot take {} from {} items",
                k,
                items.len()
            ));
        }
        let mut pool = items;
        let mut taken = Vec::with_capacity(k as usize);
        for _ in 0..k {
            let i = with_rng(|r| r.random_range(0..pool.len()));
            taken.push(pool.swap_remove(i));
        }
        Ok(Value::new_list(taken))
    });

    crate::instructions::dict_from_strings(dict)
}

/// The `fs` module: files, directories, and paths.
///
/// It had four functions and could not read a file, which made the most ordinary
/// script — open a file, look at its lines — impossible without dropping to the
/// `open`/`read`/`close` handle API. The surface here is Python's, spread across
/// `os`, `os.path`, `shutil`, and `pathlib`, gathered into one module because
/// Blaze has no submodules.
fn load_fs() -> Value {
    let mut dict = HashMap::new();

    /// Every entry takes a path first, so this is the one place that check lives.
    fn path_arg(args: &[Value], i: usize, name: &str) -> Result<String, String> {
        match args.get(i) {
            Some(Value::Str(p)) => Ok(p.clone()),
            Some(other) => Err(format!(
                "fs.{}() argument {} must be a string path, got {}",
                name,
                i + 1,
                crate::vm::type_name(other)
            )),
            None => Err(format!("fs.{}() requires a path", name)),
        }
    }

    macro_rules! entry {
        ($name:literal, $body:expr) => {
            dict.insert($name.to_string(), Value::NativeFunction($body));
        };
    }

    // --- reading and writing ------------------------------------------------

    entry!("read_file", |args| {
        let path = path_arg(&args, 0, "read_file")?;
        // Reported rather than lossily decoded: a caller asking for text and
        // silently getting replacement characters is worse than an error.
        std::fs::read_to_string(&path)
            .map(Value::Str)
            .map_err(|e| format!("fs.read_file({}): {}", path, e))
    });

    entry!("read_lines", |args| {
        let path = path_arg(&args, 0, "read_lines")?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("fs.read_lines({}): {}", path, e))?;
        // Line endings stripped, and no trailing empty line — what a caller
        // iterating lines almost always wants.
        Ok(Value::new_list(
            text.lines().map(|l| Value::Str(l.to_string())).collect(),
        ))
    });

    entry!("write_file", |args| {
        let path = path_arg(&args, 0, "write_file")?;
        let body = match args.get(1) {
            Some(Value::Str(s)) => s.clone(),
            Some(other) => crate::instructions::format_value(other, false),
            None => return Err("fs.write_file() requires text".to_string()),
        };
        std::fs::write(&path, body)
            .map(|_| Value::Nil)
            .map_err(|e| format!("fs.write_file({}): {}", path, e))
    });

    entry!("append_file", |args| {
        use std::io::Write;
        let path = path_arg(&args, 0, "append_file")?;
        let body = match args.get(1) {
            Some(Value::Str(s)) => s.clone(),
            Some(other) => crate::instructions::format_value(other, false),
            None => return Err("fs.append_file() requires text".to_string()),
        };
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .map_err(|e| format!("fs.append_file({}): {}", path, e))?;
        file.write_all(body.as_bytes())
            .map(|_| Value::Nil)
            .map_err(|e| format!("fs.append_file({}): {}", path, e))
    });

    // --- inspecting ---------------------------------------------------------

    entry!("exists", |args| {
        let path = path_arg(&args, 0, "exists")?;
        Ok(Value::Bool(std::path::Path::new(&path).exists()))
    });

    entry!("is_file", |args| {
        let path = path_arg(&args, 0, "is_file")?;
        Ok(Value::Bool(std::path::Path::new(&path).is_file()))
    });

    entry!("is_dir", |args| {
        let path = path_arg(&args, 0, "is_dir")?;
        Ok(Value::Bool(std::path::Path::new(&path).is_dir()))
    });

    entry!("size", |args| {
        let path = path_arg(&args, 0, "size")?;
        std::fs::metadata(&path)
            .map(|m| Value::Int(m.len() as i64))
            .map_err(|e| format!("fs.size({}): {}", path, e))
    });

    // --- directories --------------------------------------------------------

    entry!("read_dir", |args| {
        let path = path_arg(&args, 0, "read_dir")?;
        let entries = std::fs::read_dir(&path)
            .map_err(|e| format!("fs.read_dir({}): {}", path, e))?;
        let mut names: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        // Sorted: a directory's order is filesystem-dependent, and a script
        // whose output changes between machines is not reproducible.
        names.sort();
        Ok(Value::new_list(names.into_iter().map(Value::Str).collect()))
    });

    entry!("walk", |args| {
        let root = path_arg(&args, 0, "walk")?;
        // Every file beneath a directory, relative paths joined, sorted. Written
        // iteratively: recursion here would be bounded by directory depth, but a
        // symlink loop would still blow the stack.
        let mut found: Vec<String> = Vec::new();
        let mut pending = vec![std::path::PathBuf::from(&root)];
        while let Some(dir) = pending.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) => return Err(format!("fs.walk({}): {}", dir.display(), e)),
            };
            for entry in entries.flatten() {
                let p = entry.path();
                // `is_dir` follows symlinks; `file_type` does not, so a link
                // pointing at an ancestor cannot send this into a loop.
                match entry.file_type() {
                    Ok(t) if t.is_dir() => pending.push(p),
                    Ok(t) if t.is_file() => found.push(p.to_string_lossy().into_owned()),
                    _ => {}
                }
            }
        }
        found.sort();
        Ok(Value::new_list(found.into_iter().map(Value::Str).collect()))
    });

    entry!("mkdir", |args| {
        let path = path_arg(&args, 0, "mkdir")?;
        // Parents included and an existing directory is not an error, matching
        // `os.makedirs(exist_ok=True)` — the behaviour scripts actually want.
        std::fs::create_dir_all(&path)
            .map(|_| Value::Nil)
            .map_err(|e| format!("fs.mkdir({}): {}", path, e))
    });

    entry!("remove", |args| {
        let path = path_arg(&args, 0, "remove")?;
        let p = std::path::Path::new(&path);
        let result = if p.is_dir() {
            std::fs::remove_dir_all(p)
        } else {
            std::fs::remove_file(p)
        };
        result
            .map(|_| Value::Nil)
            .map_err(|e| format!("fs.remove({}): {}", path, e))
    });

    entry!("copy", |args| {
        let from = path_arg(&args, 0, "copy")?;
        let to = path_arg(&args, 1, "copy")?;
        std::fs::copy(&from, &to)
            .map(|n| Value::Int(n as i64))
            .map_err(|e| format!("fs.copy({} -> {}): {}", from, to, e))
    });

    entry!("move", |args| {
        let from = path_arg(&args, 0, "move")?;
        let to = path_arg(&args, 1, "move")?;
        std::fs::rename(&from, &to)
            .map(|_| Value::Nil)
            .map_err(|e| format!("fs.move({} -> {}): {}", from, to, e))
    });

    // --- paths --------------------------------------------------------------
    //
    // Pure string manipulation: none of these touch the disk, so they work on a
    // path that does not exist. That is `os.path`'s contract too.

    entry!("join", |args| {
        if args.is_empty() {
            return Err("fs.join() requires at least one path".to_string());
        }
        let mut out = std::path::PathBuf::new();
        for (i, part) in args.iter().enumerate() {
            match part {
                Value::Str(s) => out.push(s),
                other => {
                    return Err(format!(
                        "fs.join() argument {} must be a string, got {}",
                        i + 1,
                        crate::vm::type_name(other)
                    ))
                }
            }
        }
        Ok(Value::Str(out.to_string_lossy().into_owned()))
    });

    entry!("basename", |args| {
        let path = path_arg(&args, 0, "basename")?;
        Ok(Value::Str(
            std::path::Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ))
    });

    entry!("dirname", |args| {
        let path = path_arg(&args, 0, "dirname")?;
        Ok(Value::Str(
            std::path::Path::new(&path)
                .parent()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ))
    });

    entry!("extension", |args| {
        let path = path_arg(&args, 0, "extension")?;
        // Without the dot, and empty when there is none — `Path::extension`'s
        // convention, not `os.path.splitext`'s ".txt".
        Ok(Value::Str(
            std::path::Path::new(&path)
                .extension()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ))
    });

    entry!("stem", |args| {
        let path = path_arg(&args, 0, "stem")?;
        Ok(Value::Str(
            std::path::Path::new(&path)
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ))
    });

    entry!("absolute", |args| {
        let path = path_arg(&args, 0, "absolute")?;
        // Lexical only, like `os.path.abspath`: it does not resolve symlinks and
        // does not require the path to exist.
        std::path::absolute(&path)
            .map(|p| Value::Str(p.to_string_lossy().into_owned()))
            .map_err(|e| format!("fs.absolute({}): {}", path, e))
    });

    crate::instructions::dict_from_strings(dict)
}

fn value_to_json(v: &Value) -> serde_json::Value {
    match v {
        Value::Int(i) => serde_json::Value::Number((*i).into()),
        // JSON numbers have no width limit in the grammar, so this is emitted
        // exactly rather than rounded -- and certainly rather than becoming
        // `null`, which is what the catch-all below used to do. `from_string_unchecked`
        // is not available, so the digits go through serde's arbitrary-precision
        // parser, which is exactly what round-trips them.
        // JSON's grammar puts no width limit on a number, so this is emitted
        // exactly rather than rounded -- and certainly rather than becoming
        // `null`, which is what the catch-all below used to do. Round-tripping
        // the digits through serde's `arbitrary_precision` parser is what keeps
        // them exact; an `f64` would lose everything past 2^53.
        Value::BigInt(n) => serde_json::from_str::<serde_json::Value>(&n.to_string())
            .unwrap_or_else(|_| serde_json::Value::String(n.to_string())),
        Value::Float(f) => serde_json::Number::from_f64(*f).map(serde_json::Value::Number).unwrap_or(serde_json::Value::Null),
        Value::Str(s) => serde_json::Value::String(s.clone()),
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::List(l) => {
            let arr = l.borrow().iter().map(value_to_json).collect();
            serde_json::Value::Array(arr)
        }
        Value::Dict(d) | Value::Object(_, d) => {
            // JSON object keys are strings. A key that is not one is rendered
            // the way `str()` would show it, which is what CPython's
            // `json.dumps` does for ints and bools too.
            let obj = d
                .borrow()
                .iter()
                .map(|(k, val)| {
                    let name = match k.as_str() {
                        Some(s) => s.to_string(),
                        None => crate::instructions::format_value(&k.to_value(), false),
                    };
                    (name, value_to_json(val))
                })
                .collect();
            serde_json::Value::Object(obj)
        }
        _ => serde_json::Value::Null,
    }
}

fn json_to_value(jv: &serde_json::Value) -> Value {
    match jv {
        serde_json::Value::Null => Value::Int(0),
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i)
            } else if let Ok(big) = n.to_string().parse::<num_bigint::BigInt>() {
                // An integer past `i64` stays exact. Asking `as_f64` first, as
                // this used to, rounded it -- so a value written by
                // `json.stringify` did not survive being read back.
                Value::integer(big)
            } else if let Some(f) = n.as_f64() {
                Value::Float(f)
            } else {
                Value::Int(0)
            }
        }
        serde_json::Value::String(s) => Value::Str(s.clone()),
        serde_json::Value::Array(arr) => {
            let v = arr.iter().map(json_to_value).collect();
            Value::new_list(v)
        }
        serde_json::Value::Object(obj) => {
            let mut dict = HashMap::new();
            for (k, v) in obj {
                dict.insert(k.clone(), json_to_value(v));
            }
            crate::instructions::dict_from_strings(dict)
        }
    }
}

fn load_json() -> Value {
    let mut dict = HashMap::new();
    dict.insert("parse".to_string(), Value::NativeFunction(|args| {
        if let Some(Value::Str(s)) = args.first() {
            // The lexer already resolved escapes, so this is real JSON text.
            match serde_json::from_str(s.as_str()) {
                Ok(jv) => Ok(json_to_value(&jv)),
                Err(e) => Err(format!("JSON Parse error: {}", e)),
            }
        } else {
            Err("json.parse expects a string".to_string())
        }
    }));
    dict.insert("stringify".to_string(), Value::NativeFunction(|args| {
        if let Some(val) = args.first() {
            let jv = value_to_json(val);
            Ok(Value::Str(jv.to_string()))
        } else {
            Err("json.stringify expects an argument".to_string())
        }
    }));
    crate::instructions::dict_from_strings(dict)
}

#[cfg(windows)]
fn load_tkinter() -> Value {
    let mut dict = HashMap::new();
    
    dict.insert("Tk".to_string(), Value::NativeFunction(|_args| {
        nwg::init().unwrap();
        let mut window = Default::default();
        nwg::Window::builder()
            .size((600, 500))
            .title("Blaze GUI")
            .build(&mut window)
            .unwrap();
        
        let rc_window = Rc::new(window);
        WINDOWS.with(|windows| windows.borrow_mut().push(rc_window));
        Ok(Value::Int(WINDOWS.with(|w| w.borrow().len() as i64) - 1))
    }));

    dict.insert("Label".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(win_id)), Some(Value::Str(text)), Some(Value::Int(x)), Some(Value::Int(y)), Some(Value::Int(w)), Some(Value::Int(h))) = 
            (args.first(), args.get(1), args.get(2), args.get(3), args.get(4), args.get(5)) {
            
            let mut label = Default::default();
            WINDOWS.with(|windows| {
                let win = &windows.borrow()[*win_id as usize];
                nwg::Label::builder()
                    .text(text.as_str())
                    .parent(&**win)
                    .position((*x as i32, *y as i32))
                    .size((*w as i32, *h as i32))
                    .build(&mut label)
                    .unwrap();
            });
            LABELS.with(|labels| labels.borrow_mut().push(Rc::new(label)));
            Ok(Value::Int(0))
        } else {
            Err("tkinter.Label expects (window, text, x, y, w, h)".to_string())
        }
    }));

    dict.insert("Button".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(win_id)), Some(Value::Str(text)), Some(Value::Int(x)), Some(Value::Int(y)), Some(Value::Int(w)), Some(Value::Int(h))) = 
            (args.first(), args.get(1), args.get(2), args.get(3), args.get(4), args.get(5)) {
            
            let mut button = Default::default();
            WINDOWS.with(|windows| {
                let win = &windows.borrow()[*win_id as usize];
                nwg::Button::builder()
                    .text(text.as_str())
                    .parent(&**win)
                    .position((*x as i32, *y as i32))
                    .size((*w as i32, *h as i32))
                    .build(&mut button)
                    .unwrap();
            });
            
            let btn_rc = Rc::new(button);
            let btn_id = BUTTONS.with(|buttons| {
                let mut b = buttons.borrow_mut();
                b.push(btn_rc.clone());
                b.len() - 1
            });
            
            // Bind click event
            let _handler = nwg::bind_event_handler(&btn_rc.handle, &btn_rc.handle, move |evt, _evt_data, _handle| {
                if evt == nwg::Event::OnButtonClick {
                    EVENT_QUEUE.with(|q| q.borrow_mut().push(btn_id as i64));
                }
            });
            
            Ok(Value::Int(btn_id as i64))
        } else {
            Err("tkinter.Button expects (window, text, x, y, w, h)".to_string())
        }
    }));

    dict.insert("TextInput".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(win_id)), Some(Value::Str(text)), Some(Value::Int(x)), Some(Value::Int(y)), Some(Value::Int(w)), Some(Value::Int(h))) = 
            (args.first(), args.get(1), args.get(2), args.get(3), args.get(4), args.get(5)) {
            
            let mut text_input = Default::default();
            WINDOWS.with(|windows| {
                let win = &windows.borrow()[*win_id as usize];
                nwg::TextInput::builder()
                    .text(text.as_str())
                    .parent(&**win)
                    .position((*x as i32, *y as i32))
                    .size((*w as i32, *h as i32))
                    .build(&mut text_input)
                    .unwrap();
            });
            
            let ti_rc = Rc::new(text_input);
            let ti_id = TEXT_INPUTS.with(|inputs| {
                let mut i = inputs.borrow_mut();
                i.push(ti_rc);
                i.len() - 1
            });
            
            Ok(Value::Int(ti_id as i64))
        } else {
            Err("tkinter.TextInput expects (window, placeholder, x, y, w, h)".to_string())
        }
    }));

    dict.insert("get_text".to_string(), Value::NativeFunction(|args| {
        if let Some(Value::Int(id)) = args.first() {
            let txt = TEXT_INPUTS.with(|inputs| {
                inputs.borrow()[*id as usize].text()
            });
            Ok(Value::Str(txt))
        } else {
            Err("tkinter.get_text expects (input_id)".to_string())
        }
    }));

    dict.insert("set_text".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(id)), Some(Value::Str(text))) = (args.first(), args.get(1)) {
            TEXT_INPUTS.with(|inputs| {
                inputs.borrow()[*id as usize].set_text(text.as_str());
            });
            Ok(Value::Int(0))
        } else {
            Err("tkinter.set_text expects (input_id, text)".to_string())
        }
    }));

    dict.insert("poll_event".to_string(), Value::NativeFunction(|_args| {
        nwg::dispatch_thread_events();
        let clicked = EVENT_QUEUE.with(|q| {
            let mut b = q.borrow_mut();
            if !b.is_empty() {
                Some(b.remove(0))
            } else {
                None
            }
        });
        match clicked {
            Some(id) => Ok(Value::Int(id)),
            None => Ok(Value::Int(-1))
        }
    }));

    crate::instructions::dict_from_strings(dict)
}

use std::net::TcpStream;
use std::io::{Read as TcpRead, Write as TcpWrite};

thread_local! {
    static SOCKETS: RefCell<HashMap<i64, TcpStream>> = RefCell::new(HashMap::new());
    static SOCKET_ID_COUNTER: RefCell<i64> = const { RefCell::new(0) };
}

fn load_net() -> Value {
    let mut dict = HashMap::new();

    // TCP below is plain std; only HTTP needs the `ureq` dependency.
    #[cfg(feature = "http")]
    dict.insert("http_get".to_string(), Value::NativeFunction(|args| {
        if let Some(Value::Str(url)) = args.first() {
            let url = url.as_str();
            match ureq::get(url).call() {
                Ok(resp) => {
                    match resp.into_body().read_to_string() {
                        Ok(body_str) => Ok(Value::Str(body_str)),
                        Err(e) => Err(format!("Failed to read HTTP body: {}", e)),
                    }
                }
                Err(e) => Err(format!("HTTP Request failed: {}", e)),
            }
        } else {
            Err("net.http_get expects (url: string)".to_string())
        }
    }));

    dict.insert("tcp_connect".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Str(host)), Some(Value::Int(port))) = (args.first(), args.get(1)) {
            let addr = format!("{}:{}", host.as_str(), port);
            match TcpStream::connect(&addr) {
                Ok(stream) => {
                    let id = SOCKET_ID_COUNTER.with(|counter| {
                        let mut c = counter.borrow_mut();
                        *c += 1;
                        *c
                    });
                    SOCKETS.with(|sockets| {
                        sockets.borrow_mut().insert(id, stream);
                    });
                    Ok(Value::Int(id))
                }
                Err(e) => Err(format!("Failed to connect to {}: {}", addr, e)),
            }
        } else {
            Err("net.tcp_connect expects (host: string, port: int)".to_string())
        }
    }));

    dict.insert("tcp_write".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(id)), Some(Value::Str(data))) = (args.first(), args.get(1)) {
            let res = SOCKETS.with(|sockets| {
                if let Some(stream) = sockets.borrow().get(id) {
                    let mut s = stream;
                    s.write_all(data.as_str().as_bytes()).map(|_| 0).map_err(|e| e.to_string())
                } else {
                    Err(format!("Socket {} not found", id))
                }
            });
            match res {
                Ok(_) => Ok(Value::Int(0)),
                Err(e) => Err(e),
            }
        } else {
            Err("net.tcp_write expects (socket_id: int, data: string)".to_string())
        }
    }));

    dict.insert("tcp_read".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(id)), Some(Value::Int(size))) = (args.first(), args.get(1)) {
            let res = SOCKETS.with(|sockets| {
                if let Some(stream) = sockets.borrow().get(id) {
                    let mut buf = vec![0; *size as usize];
                    let mut s = stream;
                    match s.read(&mut buf) {
                        Ok(n) => {
                            let s = String::from_utf8_lossy(&buf[..n]).into_owned();
                            Ok(Value::Str(s))
                        }
                        Err(e) => Err(e.to_string()),
                    }
                } else {
                    Err(format!("Socket {} not found", id))
                }
            });
            res
        } else {
            Err("net.tcp_read expects (socket_id: int, size: int)".to_string())
        }
    }));

    crate::instructions::dict_from_strings(dict)
}

fn load_thread() -> Value {
    let mut dict = HashMap::new();

    /// A spawned thread runs a whole VM, so it needs the same stack the main
    /// interpreter thread gets. Rust's default for a spawned thread is 2 MB, and
    /// `run_until`'s frame is ~145 KB -- enough for barely a dozen nested
    /// callbacks before the stack aborts the process.
    const THREAD_STACK_BYTES: usize = 64 * 1024 * 1024;

    dict.insert("spawn".to_string(), Value::NativeFunction(|args| {
        // A function value or the string of its name. The string form predates
        // `Value::Function` and stays supported; either way only the *name* crosses
        // the thread boundary, because the new thread re-compiles the program and
        // looks the function up in its own tables.
        let named = match args.first() {
            Some(Value::Function(name)) | Some(Value::Str(name)) => Some(name.clone()),
            _ => None,
        };
        if let Some(func_name) = named {
            let spawned = std::thread::Builder::new()
                .stack_size(THREAD_STACK_BYTES)
                .spawn(move || {
                if let Some(code) = crate::vm::GLOBAL_CODE.get() {
                    use logos::Logos;
                    use chumsky::Parser;
                    let lex = crate::lexer::Token::lexer(code);
                    let iter = lex.spanned().filter_map(|(t, s)| match t {
                        Ok(token) => Some((token, s)),
                        Err(_) => None,
                    });
                    let stream = chumsky::Stream::from_iter(code.len()..code.len(), iter);
                    match crate::parser::program_parser().parse(stream) {
                        Ok(ast_tree) => {
                            let bytecode = crate::compiler::compile_to_bytecode(ast_tree, 0);
                            let mut thread_vm = crate::vm::VM::new(&bytecode);
                            if let Some(&start_pc) = bytecode.functions.get(&func_name) {
                                thread_vm.frames[0].pc = bytecode.instructions.len();
                                thread_vm.frames.push(crate::vm::Frame {
                                    pc: start_pc,
                                    slots: Vec::new(),
                                    cells: std::collections::HashMap::new(),
                                    captured: Vec::new(),
                                    func_name: Some(func_name.clone()),
                                    discard_return: false,
                                pending_return: None,
                            pending_jump: None,
                                });
                                if let Err(e) = thread_vm.run() {
                                    eprintln!("Thread VM runtime error: {}", e);
                                }
                            } else {
                                eprintln!("Thread VM error: function {} not found", func_name);
                            }
                        }
                        Err(e) => {
                            eprintln!("Thread VM parse error: {:?}", e);
                        }
                    }
                }
            });
            spawned.map_err(|e| format!("thread.spawn: {}", e))?;
            Ok(Value::Int(0))
        } else if let Some(Value::NativeFunction(func)) = args.first() {
            let func_clone = *func;
            std::thread::Builder::new()
                .stack_size(THREAD_STACK_BYTES)
                .spawn(move || {
                    let _ = func_clone(Vec::new());
                })
                .map_err(|e| format!("thread.spawn: {}", e))?;
            Ok(Value::Int(0))
        } else {
            Err("thread.spawn expects a function name (string) or native function".to_string())
        }
    }));

    dict.insert("sleep".to_string(), Value::NativeFunction(|args| {
        if let Some(Value::Int(ms)) = args.first() {
            std::thread::sleep(std::time::Duration::from_millis(*ms as u64));
            Ok(Value::Int(0))
        } else {
            Err("thread.sleep expects (ms: int)".to_string())
        }
    }));

    crate::instructions::dict_from_strings(dict)
}

#[cfg(feature = "sqlite")]
thread_local! {
    static SQLITE_DBS: RefCell<HashMap<i64, rusqlite::Connection>> = RefCell::new(HashMap::new());
    static SQLITE_ID_COUNTER: RefCell<i64> = const { RefCell::new(0) };
}

fn load_crypto() -> Value {
    use sha2::{Sha256, Digest};
    let mut dict = HashMap::new();
    dict.insert("sha256".to_string(), Value::NativeFunction(|args| {
        if let Some(Value::Str(s)) = args.first() {
            let mut hasher = Sha256::new();
            hasher.update(s.as_str().as_bytes());
            let result = hasher.finalize();
            let hex = format!("{:x}", result);
            Ok(Value::Str(hex))
        } else {
            Err("crypto.sha256 expects a string".to_string())
        }
    }));
    crate::instructions::dict_from_strings(dict)
}

#[cfg(feature = "sqlite")]
fn load_sqlite() -> Value {
    let mut dict = HashMap::new();

    dict.insert("connect".to_string(), Value::NativeFunction(|args| {
        if let Some(Value::Str(path)) = args.first() {
            let p = path.as_str();
            let conn = if p == ":memory:" {
                rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?
            } else {
                rusqlite::Connection::open(p).map_err(|e| e.to_string())?
            };
            
            let id = SQLITE_ID_COUNTER.with(|c| {
                let mut c = c.borrow_mut();
                *c += 1;
                *c
            });
            SQLITE_DBS.with(|dbs| dbs.borrow_mut().insert(id, conn));
            Ok(Value::Int(id))
        } else {
            Err("sqlite.connect expects a path (string)".to_string())
        }
    }));

    dict.insert("execute".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(id)), Some(Value::Str(sql))) = (args.first(), args.get(1)) {
            SQLITE_DBS.with(|dbs| {
                if let Some(conn) = dbs.borrow().get(id) {
                    conn.execute(sql.as_str(), []).map_err(|e| e.to_string())?;
                    Ok(Value::Int(0))
                } else {
                    Err(format!("sqlite connection {} not found", id))
                }
            })
        } else {
            Err("sqlite.execute expects (connection_id, sql_string)".to_string())
        }
    }));

    dict.insert("query".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(id)), Some(Value::Str(sql))) = (args.first(), args.get(1)) {
            SQLITE_DBS.with(|dbs| {
                if let Some(conn) = dbs.borrow().get(id) {
                    let mut stmt = conn.prepare(sql.as_str()).map_err(|e| e.to_string())?;
                    let column_names: Vec<String> = stmt.column_names().into_iter().map(|s| s.to_string()).collect();
                    
                    let mut rows_out = Vec::new();
                    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
                    
                    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                        let mut row_dict = HashMap::new();
                        for (i, name) in column_names.iter().enumerate() {
                            let val: rusqlite::types::Value = row.get(i).map_err(|e| e.to_string())?;
                            let blaze_val = match val {
                                rusqlite::types::Value::Null => Value::Int(0),
                                rusqlite::types::Value::Integer(i) => Value::Int(i),
                                rusqlite::types::Value::Real(f) => Value::Float(f),
                                rusqlite::types::Value::Text(t) => Value::Str(t),
                                rusqlite::types::Value::Blob(_) => Value::Str("<blob>".to_string()),
                            };
                            row_dict.insert(name.clone(), blaze_val);
                        }
                        rows_out.push(crate::instructions::dict_from_strings(row_dict));
                    }
                    Ok(Value::new_list(rows_out))
                } else {
                    Err(format!("sqlite connection {} not found", id))
                }
            })
        } else {
            Err("sqlite.query expects (connection_id, sql_string)".to_string())
        }
    }));

    crate::instructions::dict_from_strings(dict)
}

fn load_ffi() -> Value {
    let mut dict = HashMap::new();

    dict.insert("open".to_string(), Value::NativeFunction(|args| {
        if let Some(Value::Str(path)) = args.first() {
            let lib_id = crate::ffi::load_library(path.as_str())?;
            Ok(Value::Int(lib_id))
        } else {
            Err("ffi.open expects (path: string)".to_string())
        }
    }));

    dict.insert("call".to_string(), Value::NativeFunction(|args| {
        if args.len() < 4 {
            return Err("ffi.call expects at least 4 arguments: (lib_id, func_name, arg_types, return_type, [args...])".to_string());
        }
        let lib_id = match args.first() {
            Some(Value::Int(id)) => *id,
            _ => return Err("ffi.call arg 0 must be library ID (int)".to_string()),
        };
        let func_name = match args.get(1) {
            Some(Value::Str(s)) => s.clone(),
            _ => return Err("ffi.call arg 1 must be function name (string)".to_string()),
        };
        let arg_types = match args.get(2) {
            Some(Value::List(l)) => {
                let mut typs = Vec::new();
                for val in l.borrow().iter() {
                    if let Value::Str(s) = val {
                        typs.push(s.clone());
                    } else {
                        return Err("ffi.call arg_types list must contain only strings".to_string());
                    }
                }
                typs
            }
            _ => return Err("ffi.call arg 2 must be a list of argument types".to_string()),
        };
        let ret_type = match args.get(3) {
            Some(Value::Str(s)) => s.clone(),
            _ => return Err("ffi.call arg 3 must be return type (string)".to_string()),
        };

        let ffi_args = args[4..].to_vec();

        crate::ffi::call_ffi(lib_id, &func_name, arg_types, &ret_type, ffi_args)
    }));

    crate::instructions::dict_from_strings(dict)
}

fn load_process() -> Value {
    let mut dict = HashMap::new();
    dict.insert("run".to_string(), Value::NativeFunction(|args| {
        let cmd = match args.first() {
            Some(Value::Str(s)) => s.clone(),
            _ => return Err("process.run: cmd (arg 0) must be a string".to_string()),
        };
        let mut cmd_args = Vec::new();
        if let Some(Value::List(l)) = args.get(1) {
            for val in l.borrow().iter() {
                if let Value::Str(s) = val {
                    cmd_args.push(s.clone());
                } else {
                    return Err("process.run: args (arg 1) list must contain only strings".to_string());
                }
            }
        }
        
        use std::process::Command;
        let mut command = Command::new(cmd);
        command.args(&cmd_args);
        
        let output = command.output().map_err(|e| format!("process.run failed to start: {}", e))?;
        
        let mut ret = HashMap::new();
        ret.insert("exit_code".to_string(), Value::Int(output.status.code().unwrap_or(-1) as i64));
        ret.insert("stdout".to_string(), Value::Str(String::from_utf8_lossy(&output.stdout).into_owned()));
        ret.insert("stderr".to_string(), Value::Str(String::from_utf8_lossy(&output.stderr).into_owned()));
        
        Ok(crate::instructions::dict_from_strings(ret))
    }));
    crate::instructions::dict_from_strings(dict)
}

#[cfg(test)]
mod math_tests {
    use super::*;

    /// Reference values from CPython 3.12.
    fn close(actual: f64, expected: f64, tol: f64, what: &str) {
        let rel = (actual - expected).abs() / expected.abs().max(1e-300);
        assert!(
            rel <= tol,
            "{}: got {}, expected {} (rel {:.2e})",
            what,
            actual,
            expected,
            rel
        );
    }

    #[test]
    fn gamma_matches_cpython() {
        close(gamma_fn(5.0), 24.0, 1e-14, "gamma(5)");
        close(gamma_fn(0.5), 1.7724538509055159, 1e-14, "gamma(0.5)");
        close(gamma_fn(-0.5), -3.5449077018110318, 1e-13, "gamma(-0.5)");
        close(gamma_fn(10.0), 362880.0, 1e-13, "gamma(10)");
        // The reflection branch, which is where an implementation usually drifts.
        close(gamma_fn(-1.5), 2.3632718012073544, 1e-13, "gamma(-1.5)");
    }

    #[test]
    fn gamma_is_exact_at_small_integers() {
        // Snapped, so factorial-style use does not accumulate drift.
        assert_eq!(gamma_fn(1.0), 1.0);
        assert_eq!(gamma_fn(5.0), 24.0);
        assert_eq!(gamma_fn(7.0), 720.0);
    }

    #[test]
    fn lgamma_is_exactly_zero_where_cpython_says_so() {
        // The Lanczos series lands a few ulp off for these two.
        assert_eq!(lgamma_fn(1.0), 0.0);
        assert_eq!(lgamma_fn(2.0), 0.0);
        close(lgamma_fn(10.0), 12.801827480081469, 1e-14, "lgamma(10)");
        close(lgamma_fn(0.5), 0.5723649429247001, 1e-13, "lgamma(0.5)");
    }

    #[test]
    fn erf_matches_cpython_across_both_branches() {
        // Below 2.0 uses the series; above it uses the continued fraction.
        close(erf_fn(0.5), 0.5204998778130465, 1e-14, "erf(0.5)");
        close(erf_fn(1.0), 0.8427007929497149, 1e-14, "erf(1)");
        close(erf_fn(2.5), 0.999593047982555, 1e-13, "erf(2.5)");
        close(erf_fn(-1.0), -0.8427007929497149, 1e-14, "erf(-1)");
        assert_eq!(erf_fn(0.0), 0.0);
    }

    #[test]
    fn erfc_matches_cpython_in_the_tail() {
        // Where `1 - erf(x)` would lose every significant digit.
        close(erfc_fn(3.0), 2.20904969985854e-05, 1e-12, "erfc(3)");
        close(erfc_fn(5.0), 1.5374597944280351e-12, 1e-10, "erfc(5)");
        close(erfc_fn(1.0), 0.15729920705028513, 1e-13, "erfc(1)");
    }

    #[test]
    fn fsum_is_exact_where_a_naive_sum_is_not() {
        // The classic case: naive summation gives 0.0, losing the 1.0 entirely.
        assert_eq!(fsum_exact(&[1e100, 1.0, -1e100]), 1.0);
        let tenths = vec![0.1; 10];
        assert_eq!(fsum_exact(&tenths), 1.0);
        assert_ne!(tenths.iter().sum::<f64>(), 1.0, "naive sum should drift");
    }

    fn big(n: i64) -> num_bigint::BigInt {
        n.into()
    }

    #[test]
    fn integer_helpers_match_cpython() {
        assert!(matches!(comb_of(big(10), big(3), "comb"), Ok(Value::Int(120))));
        assert!(matches!(comb_of(big(6), big(0), "comb"), Ok(Value::Int(1))));
        assert!(matches!(comb_of(big(3), big(5), "comb"), Ok(Value::Int(0))));
        assert!(matches!(factorial_checked(big(10)), Ok(Value::Int(3628800))));
        assert!(factorial_checked(big(-1)).is_err());
    }

    /// The invariant the whole bignum design rests on: `Value::integer` demotes,
    /// so a result that fits an `i64` is never handed back as a `BigInt`. Two
    /// spellings of one number would make `==` disagree with itself.
    #[test]
    fn an_exact_result_past_i64_promotes_and_a_small_one_does_not() {
        // 21! is the first factorial that does not fit, and it used to be an
        // error rather than a promotion.
        let twenty_one = factorial_checked(big(21)).unwrap();
        assert!(matches!(twenty_one, Value::BigInt(_)));
        assert_eq!(
            crate::instructions::format_value(&twenty_one, false),
            "51090942171709440000"
        );
        assert!(matches!(factorial_checked(big(20)), Ok(Value::Int(_))));
        // ...and one whose intermediates leave `i64` but whose answer does not.
        assert!(matches!(comb_of(big(60), big(30), "comb"), Ok(Value::Int(_))));
    }

    /// These loop once per unit of their argument, so an absurd one is unbounded
    /// rather than merely slow. Refused with a reason, as an over-large `**`
    /// exponent is.
    #[test]
    fn an_absurd_argument_is_refused_rather_than_attempted() {
        let huge = num_bigint::BigInt::from(1u64) << 70;
        let err = factorial_checked(huge).unwrap_err();
        assert!(err.contains("too large"), "{}", err);
    }
}
