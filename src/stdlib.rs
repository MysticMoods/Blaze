use std::collections::HashMap;
// At module scope: a `use` inside `load_random` does not reach the nested items
// its `entry!` invocations expand into. `RngExt` (not `Rng`) is what carries
// `random`/`random_range` in rand 0.10; `Rng` is the core trait it extends.
use rand::{RngExt, SeedableRng};
use crate::instructions::Value;
use std::time::{SystemTime, UNIX_EPOCH};

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::Duration;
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
        // A browser cannot load a native library.
        #[cfg(target_family = "wasm")]
        "ffi" => Some("the 'ffi' module is not available in a WebAssembly build"),
        _ => None,
    }
}

/// Arguments the script itself should see: everything after `blaze run <file>`,
/// with the script path first. Set by `main` before the VM starts.
pub static SCRIPT_ARGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Standard-library modules written **in Blaze**, compiled into the binary.
///
/// The modules below are pure logic — no OS, no FFI — and expressing them in
/// Blaze rather than Rust costs about a fifth of the code and makes the language
/// exercise itself: `collections` is where classes, `itertools` where generators,
/// and `argparse` where dicts and strings all get used the way a user would.
///
/// They load through exactly the same path a user's `.bl` module does
/// (`VM::build_module`), so there is no second module system to keep in step.
/// Resolution puts them *before* the working directory, so a stray `csv.bl` next
/// to a script cannot silently replace the real one.
pub fn embedded_source(name: &str) -> Option<&'static str> {
    let source = match name {
        "collections" => include_str!("bl/collections.bl"),
        "itertools" => include_str!("bl/itertools.bl"),
        "functools" => include_str!("bl/functools.bl"),
        "statistics" => include_str!("bl/statistics.bl"),
        "textwrap" => include_str!("bl/textwrap.bl"),
        "csv" => include_str!("bl/csv.bl"),
        "argparse" => include_str!("bl/argparse.bl"),
        "logging" => include_str!("bl/logging.bl"),
        "urllib" => include_str!("bl/urllib.bl"),
        "io" => include_str!("bl/io.bl"),
        "enum" => include_str!("bl/enum.bl"),
        "copy" => include_str!("bl/copy.bl"),
        "datetime" => include_str!("bl/datetime.bl"),
        "bisect" => include_str!("bl/bisect.bl"),
        "heapq" => include_str!("bl/heapq.bl"),
        "operator" => include_str!("bl/operator.bl"),
        "string" => include_str!("bl/string.bl"),
        "fractions" => include_str!("bl/fractions.bl"),
        "shlex" => include_str!("bl/shlex.bl"),
        "pprint" => include_str!("bl/pprint.bl"),
        "unittest" => include_str!("bl/unittest.bl"),
        "typing" => include_str!("bl/typing.bl"),
        "dataclasses" => include_str!("bl/dataclasses.bl"),
        _ => return None,
    };
    Some(source)
}

/// Every module name this build can `import`, for diagnostics and for the tests
/// that check the two lists have not drifted apart.
pub const NATIVE_MODULES: &[&str] = &[
    "sys", "math", "time", "random", "fs", "json", "net", "thread", "crypto", "sqlite", "ffi",
    "process", "aio", "regex", "tkinter", "lang", "struct", "web",
];

/// The error for an `import` that resolved to nothing.
///
/// It names the standard library rather than only reporting the miss, because
/// the usual cause is a module that exists under another name -- `aio` for
/// `async`, `fs` for `os`, `regex` for `re` -- and a bare "not found" leaves the
/// reader to guess. A near-miss is called out first.
pub fn module_not_found(name: &str) -> String {
    let mut available: Vec<&str> = NATIVE_MODULES
        .iter()
        .chain(EMBEDDED_MODULES.iter())
        .copied()
        .filter(|m| unavailable_reason(m).is_none())
        .collect();
    available.sort_unstable();

    // A single edit apart, which catches a typo and the common Python spelling.
    let close: Vec<&str> = available
        .iter()
        .copied()
        .filter(|m| within_one_edit(m, name))
        .collect();

    if !close.is_empty() {
        return format!(
            "Module not found: {}. Did you mean {}?",
            name,
            close.join(" or ")
        );
    }
    // Deliberately *not* the whole list: it is thirty names long and would bury
    // the one line that matters. The near-miss above is what actually helps.
    format!(
        "Module not found: {}. No standard-library module by that name, and no '{}.bl' beside the script or on BLAZE_PATH.",
        name, name
    )
}

/// True when one insertion, deletion, or substitution turns `a` into `b`.
fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };

    let mut i = 0;
    let mut j = 0;
    let mut budget = 1;
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
            continue;
        }
        if budget == 0 {
            return false;
        }
        budget -= 1;
        // Same length means a substitution; otherwise the longer one has the
        // extra character.
        if short.len() == long.len() {
            i += 1;
        }
        j += 1;
    }
    true
}

pub const EMBEDDED_MODULES: &[&str] = &[
    "collections",
    "itertools",
    "functools",
    "statistics",
    "textwrap",
    "csv",
    "argparse",
    "logging",
    "urllib",
    "io",
    "enum",
    "copy",
    "datetime",
    "bisect",
    "heapq",
    "operator",
    "string",
    "fractions",
    "shlex",
    "pprint",
    "unittest",
    "typing",
    "dataclasses",
];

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
        #[cfg(not(target_family = "wasm"))]
        "ffi" => Some(load_ffi()),
        "process" => Some(load_process()),
        "regex" => Some(load_regex()),
        // Named `aio` because `async` is a keyword: `import async` would not parse.
        "aio" => Some(crate::aio::load()),
        // Blaze's own lexer, parser, and checker, for tools written in Blaze.
        "lang" => Some(crate::lang::load()),
        // Binary pack/unpack matching CPython struct format specifications.
        "struct" => Some(crate::struct_mod::load()),
        // Browser bindings (DOM, events, fetch, WebSocket, Canvas) — simulated in VM, native imports on wasm32.
        "web" => Some(load_web()),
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
        .map(|s| Value::Str(s.into()))
        .collect();
    dict.insert("argv".to_string(), Value::new_list(args));

    dict.insert("platform".to_string(), Value::Str(crate::text::Text::from(std::env::consts::OS.to_string())));
    dict.insert("version".to_string(), Value::Str(crate::text::Text::from(env!("CARGO_PKG_VERSION").to_string())));

    dict.insert("getenv".to_string(), Value::NativeFunction(|args| {
        crate::sandbox::require(crate::sandbox::Capability::Environment, "sys.getenv")?;
        let Some(Value::Str(name)) = args.first() else {
            return Err("sys.getenv expects (name: string, [default])".to_string());
        };
        match std::env::var(name.as_str()) {
            Ok(value) => Ok(Value::Str(crate::text::Text::from(value))),
            // Absent variables yield the caller's default, or nil.
            Err(_) => Ok(args.get(1).cloned().unwrap_or(Value::Nil)),
        }
    }));

    dict.insert("setenv".to_string(), Value::NativeFunction(|args| {
        crate::sandbox::require(crate::sandbox::Capability::Environment, "sys.setenv")?;
        match (args.first(), args.get(1)) {
            (Some(Value::Str(name)), Some(Value::Str(value))) => {
                std::env::set_var(name.as_str(), value.as_str());
                Ok(Value::Nil)
            }
            _ => Err("sys.setenv expects (name: string, value: string)".to_string()),
        }
    }));

    dict.insert("environ".to_string(), Value::NativeFunction(|_args| {
        crate::sandbox::require(crate::sandbox::Capability::Environment, "sys.environ")?;
        let vars = std::env::vars().map(|(k, v)| (k, Value::Str(crate::text::Text::from(v)))).collect();
        Ok(crate::instructions::dict_from_strings(vars))
    }));

    dict.insert("cwd".to_string(), Value::NativeFunction(|_args| {
        crate::sandbox::require(crate::sandbox::Capability::Environment, "sys.cwd")?;
        std::env::current_dir()
            .map(|p| Value::Str(crate::text::Text::from(p.to_string_lossy().into_owned())))
            .map_err(|e| e.to_string())
    }));

    dict.insert("exit".to_string(), Value::NativeFunction(|args| {
        let code = match args.first() {
            Some(Value::Int(n)) => *n as i32,
            None => 0,
            Some(other) => return Err(format!("sys.exit expects an int, got {:?}", other)),
        };
        // Inside an embedded interpreter, exiting would end the *host*: it
        // raises `SystemExit` to the host instead, which no `catch` sees.
        if !crate::instructions::with_isolate(|isolate| isolate.sandbox.exit_process.get()) {
            return Err(format!("SystemExit: {}", code));
        }
        // Flush so buffered output is not lost on the way out.
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(code);
    }));

    // Raw standard streams, for programs that speak a protocol over them — a
    // language server's messages are a `Content-Length:` header and then exactly
    // that many bytes of JSON, with no newline to stop at. `input()` cannot read
    // one: it reads a whole line and trims it.
    //
    // All four share Rust's process-wide handles, so the buffering is consistent
    // however they are mixed: a `read_line` followed by `read_bytes` gets the
    // bytes after the line, not the rest of some earlier buffer.
    dict.insert("read_line".to_string(), Value::NativeFunction(|_args| {
        crate::sandbox::require(crate::sandbox::Capability::Stdin, "sys.read_line")?;
        // The line *with* its terminator, and "" only at end of input — so an
        // empty line ("\n") and end of input can be told apart, which trimming
        // makes impossible.
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| format!("sys.read_line: {}", e))?;
        Ok(Value::Str(crate::text::Text::from(line)))
    }));

    dict.insert("read_bytes".to_string(), Value::NativeFunction(|args| {
        crate::sandbox::require(crate::sandbox::Capability::Stdin, "sys.read_bytes")?;
        use std::io::Read;
        let n = match args.first() {
            Some(Value::Int(n)) if *n >= 0 => *n as usize,
            Some(other) => {
                return Err(format!(
                    "sys.read_bytes expects a non-negative int, got {}",
                    crate::vm::type_name(other)
                ))
            }
            None => return Err("sys.read_bytes expects a byte count".to_string()),
        };
        // Exactly `n` bytes, or fewer only at end of input: a short read in the
        // middle of a message is not the end of the message.
        let mut buf = Vec::with_capacity(n.min(1 << 20));
        std::io::stdin()
            .lock()
            .take(n as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("sys.read_bytes: {}", e))?;
        Ok(Value::Bytes(std::rc::Rc::new(buf)))
    }));

    dict.insert("write".to_string(), Value::NativeFunction(|args| {
        use std::io::Write;
        // A host capturing output gets text; bytes that are not UTF-8 are
        // shown with replacement characters, as a sink of `&str` must.
        if crate::instructions::with_isolate(|isolate| isolate.sandbox.captures_output()) {
            for arg in &args {
                let text = match arg {
                    Value::Str(s) => s.clone(),
                    Value::Bytes(b) => crate::text::Text::from(String::from_utf8_lossy(b).into_owned()),
                    other => {
                        return Err(format!(
                            "sys.write expects str or bytes, got {}",
                            crate::vm::type_name(other)
                        ))
                    }
                };
                crate::instructions::with_isolate(|isolate| isolate.sandbox.write_output(&text));
            }
            return Ok(Value::Nil);
        }
        let mut out = std::io::stdout().lock();
        for arg in &args {
            let written = match arg {
                Value::Str(s) => out.write_all(s.as_bytes()),
                Value::Bytes(b) => out.write_all(b),
                other => {
                    return Err(format!(
                        "sys.write expects str or bytes, got {}",
                        crate::vm::type_name(other)
                    ))
                }
            };
            written.map_err(|e| format!("sys.write: {}", e))?;
        }
        Ok(Value::Nil)
    }));

    dict.insert("flush".to_string(), Value::NativeFunction(|_args| {
        use std::io::Write;
        std::io::stdout()
            .flush()
            .map_err(|e| format!("sys.flush: {}", e))?;
        Ok(Value::Nil)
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
// Kept digit for digit as published, so they can be checked against the
// reference; the extra digits round to the same `f64`.
#[allow(clippy::excessive_precision)]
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
    // Lentz's algorithm on the continued fraction
    //   erfc(x) = exp(-x²)/√π · 1/(x + (1/2)/(x + 1/(x + (3/2)/(x + ...))))
    // -- every partial denominator is x, the numerators run 1, 1/2, 1, 3/2, ...
    let tiny = 1e-300;
    let mut f = tiny;
    let mut c = f;
    let mut d = 0.0f64;
    for i in 0..300 {
        let a = if i == 0 { 1.0 } else { i as f64 / 2.0 };
        let b = x;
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
                return Ok(Value::Tuple((vec![Value::Float(x), Value::Int(0)]).into()));
            }
            let exp = x.abs().log2().floor() as i32 + 1;
            let mantissa = x / (2f64).powi(exp);
            Ok(Value::Tuple((vec![
                Value::Float(mantissa),
                Value::Int(exp as i64),
            ]).into()))
        }),
    );
    dict.insert(
        "modf".to_string(),
        Value::NativeFunction(|args| {
            let x = num(&args, 0, "modf")?;
            // Fractional part first, matching Python's ordering.
            Ok(Value::Tuple((vec![
                Value::Float(x.fract()),
                Value::Float(x.trunc()),
            ]).into()))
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
        // A sleeping run cannot notice its time limit until it wakes.
        crate::instructions::with_isolate(|isolate| isolate.sandbox.sleep_allowed(secs))?;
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
        Ok(Value::Str(crate::text::Text::from(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            y, m, d, rest / 3600, rest % 3600 / 60, rest % 60
        ))))
    });

    crate::instructions::dict_from_strings(dict)
}

/// The `random` module.
///
/// Every entry draws from one seedable generator, so `random.seed(n)` makes a
/// whole run reproducible — which is what makes randomness testable at all.
fn load_random() -> Value {
    // The generator is the isolate's, so `random.seed(n)` in one embedded
    // interpreter cannot change what another draws. OS-seeded by default.
    fn with_rng<T>(f: impl FnOnce(&mut rand::rngs::StdRng) -> T) -> T {
        crate::instructions::with_isolate(|isolate| f(&mut isolate.rng.borrow_mut()))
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
        with_rng(|r| *r = rand::rngs::StdRng::seed_from_u64(n as u64));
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
            Some(Value::Str(p)) => Ok(String::from(p.clone())),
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
            .map(|s| Value::Str(s.into()))
            .map_err(|e| format!("fs.read_file({}): {}", path, e))
    });

    entry!("read_lines", |args| {
        let path = path_arg(&args, 0, "read_lines")?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("fs.read_lines({}): {}", path, e))?;
        // Line endings stripped, and no trailing empty line — what a caller
        // iterating lines almost always wants.
        Ok(Value::new_list(
            text.lines().map(|l| Value::Str(crate::text::Text::from(l.to_string()))).collect(),
        ))
    });

    entry!("write_file", |args| {
        let path = path_arg(&args, 0, "write_file")?;
        let body = match args.get(1) {
            Some(Value::Str(s)) => s.clone(),
            Some(other) => crate::text::Text::from(crate::instructions::format_value(other, false)),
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
            Some(other) => crate::text::Text::from(crate::instructions::format_value(other, false)),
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
        Ok(Value::new_list(names.into_iter().map(|s| Value::Str(s.into())).collect()))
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
        Ok(Value::new_list(found.into_iter().map(|s| Value::Str(s.into())).collect()))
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
        Ok(Value::Str(crate::text::Text::from(out.to_string_lossy().into_owned())))
    });

    entry!("basename", |args| {
        let path = path_arg(&args, 0, "basename")?;
        Ok(Value::Str(
            crate::text::Text::from(std::path::Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()),
        ))
    });

    entry!("dirname", |args| {
        let path = path_arg(&args, 0, "dirname")?;
        Ok(Value::Str(
            crate::text::Text::from(std::path::Path::new(&path)
                .parent()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()),
        ))
    });

    entry!("extension", |args| {
        let path = path_arg(&args, 0, "extension")?;
        // Without the dot, and empty when there is none — `Path::extension`'s
        // convention, not `os.path.splitext`'s ".txt".
        Ok(Value::Str(
            crate::text::Text::from(std::path::Path::new(&path)
                .extension()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()),
        ))
    });

    entry!("stem", |args| {
        let path = path_arg(&args, 0, "stem")?;
        Ok(Value::Str(
            crate::text::Text::from(std::path::Path::new(&path)
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()),
        ))
    });

    // Shell-style matching against a *path*, with `*` stopping at a separator
    // and `**` crossing them. `?` is one character, and a character class works.
    entry!("glob", |args| {
        let pattern = match args.first() {
            Some(Value::Str(p)) => p.clone(),
            _ => return Err("fs.glob expects (pattern: string)".to_string()),
        };
        // The literal prefix decides where to start walking, so `logs/**/*.txt`
        // does not read the whole disk.
        let cut = pattern
            .char_indices()
            .find(|(_, c)| matches!(c, '*' | '?' | '['))
            .map(|(i, _)| i)
            .unwrap_or(pattern.len());
        let root = match pattern[..cut].rfind(['/', '\\']) {
            Some(i) => pattern[..i].to_string(),
            None => ".".to_string(),
        };

        let mut found = Vec::new();
        let mut stack = vec![std::path::PathBuf::from(if root.is_empty() { "." } else { &root })];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let text = path.to_string_lossy().replace('\\', "/");
                let trimmed = text.strip_prefix("./").unwrap_or(&text).to_string();
                if path.is_dir() {
                    stack.push(path);
                }
                if glob_matches(&pattern.replace('\\', "/"), &trimmed) {
                    found.push(Value::Str(crate::text::Text::from(trimmed)));
                }
            }
        }
        // Sorted, for the same reason `read_dir` is: a directory's order is
        // filesystem-dependent, and a script whose output varies by machine is
        // not reproducible.
        found.sort_by(|a, b| match (a, b) {
            (Value::Str(x), Value::Str(y)) => x.cmp(y),
            _ => std::cmp::Ordering::Equal,
        });
        Ok(Value::new_list(found))
    });

    entry!("rename", |args| {
        let (Some(Value::Str(from)), Some(Value::Str(to))) = (args.first(), args.get(1)) else {
            return Err("fs.rename expects (from: string, to: string)".to_string());
        };
        std::fs::rename(from, to).map_err(|e| format!("fs.rename: {}", e))?;
        Ok(Value::Nil)
    });

    // Create the file if it is missing, leaving an existing one untouched.
    entry!("touch", |args| {
        let Some(Value::Str(path)) = args.first() else {
            return Err("fs.touch expects (path: string)".to_string());
        };
        if !std::path::Path::new(path).exists() {
            std::fs::write(path, "").map_err(|e| format!("fs.touch: {}", e))?;
            return Ok(Value::Bool(true));
        }
        Ok(Value::Bool(false))
    });

    entry!("temp_dir", |_args| {
        Ok(Value::Str(crate::text::Text::from(std::env::temp_dir().to_string_lossy().into_owned())))
    });

    // A path in the temp directory that does not exist yet. It is not created,
    // so this is a name to use rather than a reservation -- two processes racing
    // could pick the same one, which is why the random part is 16 hex digits.
    entry!("temp_path", |args| {
        let suffix = match args.first() {
            Some(Value::Str(s)) => s.clone(),
            _ => crate::text::Text::from(String::new()),
        };
        let mut bytes = [0u8; 8];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
        let name = format!("blaze_{}{}", hex_encode(&bytes), suffix);
        Ok(Value::Str(
            crate::text::Text::from(std::env::temp_dir().join(name).to_string_lossy().into_owned()),
        ))
    });

    // Bytes as a list of integers, for the files that are not text. Blaze has no
    // bytes type; a list of 0..255 is the honest stand-in.
    // Real bytes, not a list of integers. This used to hand back a list, which
    // meant a 10 MB file became ten million boxed `Value::Int`s -- and could not
    // be written back without validating every one of them again.
    entry!("read_bytes", |args| {
        let Some(Value::Str(path)) = args.first() else {
            return Err("fs.read_bytes expects (path: string)".to_string());
        };
        let bytes = std::fs::read(path).map_err(|e| format!("fs.read_bytes: {}", e))?;
        Ok(Value::Bytes(std::rc::Rc::new(bytes)))
    });

    entry!("write_bytes", |args| {
        let Some(Value::Str(path)) = args.first() else {
            return Err("fs.write_bytes expects (path: string, data: bytes)".to_string());
        };
        // A list of byte values is still accepted, because that is what
        // `read_bytes` used to return and scripts were written against it.
        let out: Vec<u8> = match args.get(1) {
            Some(Value::Bytes(b)) => (**b).clone(),
            Some(Value::List(items)) => {
                let borrowed = items.borrow();
                let mut out = Vec::with_capacity(borrowed.len());
                for value in borrowed.iter() {
                    match value {
                        Value::Int(n) if (0..=255).contains(n) => out.push(*n as u8),
                        other => {
                            return Err(format!(
                                "fs.write_bytes: every element must be 0..255, got {}",
                                crate::instructions::format_value(other, true)
                            ))
                        }
                    }
                }
                out
            }
            _ => return Err("fs.write_bytes expects (path: string, data: bytes)".to_string()),
        };
        std::fs::write(path, out).map_err(|e| format!("fs.write_bytes: {}", e))?;
        Ok(Value::Nil)
    });

    entry!("absolute", |args| {
        let path = path_arg(&args, 0, "absolute")?;
        // Lexical only, like `os.path.abspath`: it does not resolve symlinks and
        // does not require the path to exist.
        std::path::absolute(&path)
            .map(|p| Value::Str(crate::text::Text::from(p.to_string_lossy().into_owned())))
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
        Value::Str(s) => serde_json::Value::String(String::from(s.clone())),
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

/// JSON as Python's `json.dumps` writes it by default: `", "` between items
/// and `": "` after a key, on one line. Strings and numbers are serde's own
/// rendering, so escaping and exact integers are unchanged.
fn write_python_json(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_python_json(item, out);
            }
            out.push(']');
        }
        serde_json::Value::Object(entries) => {
            out.push('{');
            for (i, (key, item)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&serde_json::Value::String(key.clone()).to_string());
                out.push_str(": ");
                write_python_json(item, out);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn json_to_value(jv: &serde_json::Value) -> Value {
    match jv {
        // JSON's null is Blaze's nil. It was `0`, which made a missing value
        // indistinguishable from a real zero — `[1, null]` read back as `[1, 0]`.
        serde_json::Value::Null => Value::Nil,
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
        serde_json::Value::String(s) => Value::Str(crate::text::Text::from(s.clone())),
        serde_json::Value::Array(arr) => {
            let v = arr.iter().map(json_to_value).collect();
            Value::new_list(v)
        }
        // In the document's order, which a dict keeps.
        serde_json::Value::Object(obj) => Value::new_dict(
            obj.iter()
                .map(|(k, v)| (crate::instructions::Key::from(k.as_str()), json_to_value(v)))
                .collect::<crate::instructions::FieldMap>(),
        ),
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
            Ok(Value::Str(crate::text::Text::from(jv.to_string())))
        } else {
            Err("json.stringify expects an argument".to_string())
        }
    }));
    // Python's names. `loads` is `parse`; `dumps` writes Python's default
    // separators, `{"a": [1, 2]}`, where `stringify` is compact.
    let parse = dict.get("parse").cloned().expect("defined above");
    dict.insert("loads".to_string(), parse);
    dict.insert("dumps".to_string(), Value::NativeFunction(|args| {
        let value = args.first().ok_or("json.dumps expects an argument")?;
        let mut out = String::new();
        write_python_json(&value_to_json(value), &mut out);
        Ok(Value::Str(crate::text::Text::from(out)))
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
            Ok(Value::Str(txt.into()))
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
    /// Listening sockets, kept apart from connected ones: they share the handle
    /// counter but accept rather than read.
    static LISTENERS: RefCell<HashMap<i64, std::net::TcpListener>> = RefCell::new(HashMap::new());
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
                        Ok(body_str) => Ok(Value::Str(crate::text::Text::from(body_str))),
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
        let (Some(Value::Int(id)), Some(data_val)) = (args.first(), args.get(1)) else {
            return Err("net.tcp_write expects (socket_id: int, data: string or bytes)".to_string());
        };
        let bytes: &[u8] = match data_val {
            Value::Str(s) => s.as_str().as_bytes(),
            Value::Bytes(b) => b.as_slice(),
            _ => return Err("net.tcp_write expects (socket_id: int, data: string or bytes)".to_string()),
        };
        let res = SOCKETS.with(|sockets| {
            if let Some(stream) = sockets.borrow().get(id) {
                let mut s = stream;
                s.write_all(bytes).map(|_| 0).map_err(|e| e.to_string())
            } else {
                Err(format!("Socket {} not found", id))
            }
        });
        match res {
            Ok(_) => Ok(Value::Int(0)),
            Err(e) => Err(e),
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
                            buf.truncate(n);
                            Ok(Value::Bytes(std::rc::Rc::new(buf)))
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

    dict.insert("tcp_read_bytes".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(id)), Some(Value::Int(size))) = (args.first(), args.get(1)) {
            let res = SOCKETS.with(|sockets| {
                if let Some(stream) = sockets.borrow().get(id) {
                    let mut buf = vec![0; *size as usize];
                    let mut s = stream;
                    match s.read(&mut buf) {
                        Ok(n) => {
                            buf.truncate(n);
                            Ok(Value::Bytes(std::rc::Rc::new(buf)))
                        }
                        Err(e) => Err(e.to_string()),
                    }
                } else {
                    Err(format!("Socket {} not found", id))
                }
            });
            res
        } else {
            Err("net.tcp_read_bytes expects (socket_id: int, size: int)".to_string())
        }
    }));

    // A full request, and the only shape that can send a body or set a header.
    // `http_get` stays as the one-liner for the common case.
    //
    // Returns `{status, ok, body, headers}` rather than raising on 404 or 500:
    // a status code is an answer, not a failure, and only a transport error --
    // no route to host, TLS refused -- raises.
    #[cfg(feature = "http")]
    dict.insert("http".to_string(), Value::NativeFunction(|args| {
        let method = match args.first() {
            Some(Value::Str(m)) => m.to_uppercase(),
            _ => return Err("net.http expects (method, url, [body], [headers])".to_string()),
        };
        let Some(Value::Str(url)) = args.get(1) else {
            return Err("net.http expects a url as its second argument".to_string());
        };

        let mut request = ureq::http::Request::builder().method(method.as_str()).uri(url.as_str());
        if let Some(Value::Dict(headers)) = args.get(3) {
            for (key, value) in headers.borrow().iter() {
                let crate::instructions::Key::Str(name) = key else {
                    return Err("net.http: header names must be strings".to_string());
                };
                request = request.header(
                    name.as_str(),
                    crate::instructions::format_value(value, true),
                );
            }
        }

        let body = match args.get(2) {
            None | Some(Value::Nil) => String::new(),
            Some(Value::Str(text)) => String::from(text.clone()),
            Some(other) => crate::instructions::format_value(other, true),
        };

        let built = request
            .body(body)
            .map_err(|e| format!("net.http: could not build the request: {}", e))?;
        let response = ureq::run(built).map_err(|e| format!("net.http: {}", e))?;

        let status = response.status().as_u16() as i64;
        let mut headers = HashMap::new();
        for (name, value) in response.headers().iter() {
            headers.insert(
                name.as_str().to_string(),
                Value::Str(crate::text::Text::from(value.to_str().unwrap_or("").to_string())),
            );
        }
        let text = response
            .into_body()
            .read_to_string()
            .map_err(|e| format!("net.http: could not read the body: {}", e))?;

        let mut out = HashMap::new();
        out.insert("status".to_string(), Value::Int(status));
        out.insert("ok".to_string(), Value::Bool((200..300).contains(&status)));
        out.insert("body".to_string(), Value::Str(crate::text::Text::from(text)));
        out.insert("headers".to_string(), crate::instructions::dict_from_strings(headers));
        Ok(crate::instructions::dict_from_strings(out))
    }));

    // -- Listening --
    //
    // `tcp_listen` returns a listener handle; `tcp_accept` blocks for the next
    // client and hands back an ordinary socket handle, so everything below reads
    // and writes with `tcp_read`/`tcp_write`.

    dict.insert("tcp_listen".to_string(), Value::NativeFunction(|args| {
        let port = match args.first() {
            Some(Value::Int(p)) => *p,
            _ => return Err("net.tcp_listen expects (port: int, [host: string])".to_string()),
        };
        let host = match args.get(1) {
            Some(Value::Str(h)) => h.clone(),
            // Loopback by default: a server that is reachable from the network
            // should have to say so.
            _ => crate::text::Text::from("127.0.0.1".to_string()),
        };
        let listener = std::net::TcpListener::bind(format!("{}:{}", host, port))
            .map_err(|e| format!("net.tcp_listen on {}:{}: {}", host, port, e))?;
        let id = SOCKET_ID_COUNTER.with(|counter| {
            let mut c = counter.borrow_mut();
            *c += 1;
            *c
        });
        LISTENERS.with(|table| table.borrow_mut().insert(id, listener));
        Ok(Value::Int(id))
    }));

    dict.insert("tcp_accept".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(id)) = args.first() else {
            return Err("net.tcp_accept expects a handle from net.tcp_listen".to_string());
        };
        let stream = LISTENERS.with(|table| match table.borrow().get(id) {
            Some(listener) => listener
                .accept()
                .map(|(stream, _)| stream)
                .map_err(|e| format!("net.tcp_accept: {}", e)),
            None => Err(format!("no such listener: {}", id)),
        })?;
        let client = SOCKET_ID_COUNTER.with(|counter| {
            let mut c = counter.borrow_mut();
            *c += 1;
            *c
        });
        SOCKETS.with(|sockets| sockets.borrow_mut().insert(client, stream));
        Ok(Value::Int(client))
    }));

    dict.insert("tcp_close".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(id)) = args.first() else {
            return Err("net.tcp_close expects a handle".to_string());
        };
        let closed = SOCKETS.with(|s| s.borrow_mut().remove(id).is_some())
            || LISTENERS.with(|l| l.borrow_mut().remove(id).is_some());
        Ok(Value::Bool(closed))
    }));

    // Read until the peer closes, rather than a fixed number of bytes.
    dict.insert("tcp_read_all".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(id)) = args.first() else {
            return Err("net.tcp_read_all expects a socket handle".to_string());
        };
        SOCKETS.with(|sockets| match sockets.borrow().get(id) {
            Some(stream) => {
                let mut buffer = Vec::new();
                let mut handle = stream;
                handle
                    .read_to_end(&mut buffer)
                    .map_err(|e| format!("net.tcp_read_all: {}", e))?;
                Ok(Value::Str(crate::text::Text::from(String::from_utf8_lossy(&buffer).into_owned())))
            }
            None => Err(format!("Socket {} not found", id)),
        })
    }));

    // Read one CRLF- or LF-terminated line. What a text protocol needs, and
    // what `tcp_read(n)` cannot do without over-reading into the next message.
    dict.insert("tcp_read_line".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(id)) = args.first() else {
            return Err("net.tcp_read_line expects a socket handle".to_string());
        };
        SOCKETS.with(|sockets| match sockets.borrow().get(id) {
            Some(stream) => {
                let mut line = Vec::new();
                let mut byte = [0u8; 1];
                let mut handle = stream;
                loop {
                    match handle.read(&mut byte) {
                        Ok(0) => break,
                        Ok(_) => {
                            if byte[0] == b'\n' {
                                break;
                            }
                            line.push(byte[0]);
                        }
                        Err(e) => return Err(format!("net.tcp_read_line: {}", e)),
                    }
                }
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                Ok(Value::Str(crate::text::Text::from(String::from_utf8_lossy(&line).into_owned())))
            }
            None => Err(format!("Socket {} not found", id)),
        })
    }));

    dict.insert("set_timeout".to_string(), Value::NativeFunction(|args| {
        let (Some(Value::Int(id)), Some(Value::Int(ms))) = (args.first(), args.get(1)) else {
            return Err("net.set_timeout expects (socket_id: int, ms: int)".to_string());
        };
        // Zero means "wait for ever", which is what a fresh socket does.
        let limit = if *ms <= 0 {
            None
        } else {
            Some(Duration::from_millis(*ms as u64))
        };
        SOCKETS.with(|sockets| match sockets.borrow().get(id) {
            Some(stream) => {
                stream
                    .set_read_timeout(limit)
                    .and_then(|_| stream.set_write_timeout(limit))
                    .map_err(|e| format!("net.set_timeout: {}", e))?;
                Ok(Value::Nil)
            }
            None => Err(format!("Socket {} not found", id)),
        })
    }));

    dict.insert("local_address".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(id)) = args.first() else {
            return Err("net.local_address expects a handle".to_string());
        };
        let from_listener = LISTENERS.with(|table| {
            table
                .borrow()
                .get(id)
                .and_then(|l| l.local_addr().ok())
                .map(|a| a.to_string())
        });
        let address = from_listener.or_else(|| {
            SOCKETS.with(|table| {
                table
                    .borrow()
                    .get(id)
                    .and_then(|s| s.local_addr().ok())
                    .map(|a| a.to_string())
            })
        });
        match address {
            Some(text) => Ok(Value::Str(crate::text::Text::from(text))),
            None => Err(format!("no such socket or listener: {}", id)),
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
            Some(Value::Function(function)) => Some(function.name.to_string()),
            Some(Value::Str(name)) => Some(name.to_string()),
            _ => None,
        };
        if let Some(func_name) = named {
            // Arguments cross the boundary as JSON, for the same reason a queued
            // value does: a `Value` holds `Rc`s and is not `Send`. This is the
            // *only* way to hand a thread anything, since it re-compiles the
            // program and so starts with none of the caller's module state --
            // pass it the queue and lock handles it needs.
            let encoded_args = match args.get(1) {
                None | Some(Value::Nil) => String::from("[]"),
                Some(list) => serde_json::to_string(&value_to_json(list)).map_err(|e| {
                    format!("thread.spawn: these arguments cannot be sent to a thread: {}", e)
                })?,
            };

            // Read here, in the spawning thread: the new thread starts with an
            // isolate of its own, which knows no source until it is told, and
            // inherits the spawning isolate's capabilities and resource limits.
            let (source, parent_limits, parent_caps) = crate::instructions::with_isolate(|isolate| {
                let source = isolate
                    .main_source
                    .borrow()
                    .as_ref()
                    .map(|(code, file)| (code.to_string(), file.to_string()));
                let limits = isolate.sandbox.limits.get();
                let caps: Vec<crate::sandbox::Capability> = crate::sandbox::Capability::ALL
                    .iter()
                    .copied()
                    .filter(|&c| isolate.sandbox.allows(c))
                    .collect();
                (source, limits, caps)
            });
            let spawned = std::thread::Builder::new()
                .stack_size(THREAD_STACK_BYTES)
                .spawn(move || {
                if let Some((code, file)) = &source {
                    crate::vm::set_main_source(code, file);
                    let code = code.as_str();
                    use logos::Logos;
                    use chumsky::Parser;
                    let lex = crate::lexer::Token::lexer(code);
                    let iter = lex.spanned().filter_map(|(t, s)| match t {
                        Ok(token) => Some((token, s)),
                        Err(_) => None,
                    });
                    let stream = chumsky::Stream::from_iter(code.len()..code.len(), iter);
                    if crate::lexer::check_syntax_limits(code).is_err() {
                        return;
                    }
                    match crate::parser::program_parser().parse(stream) {
                        Ok(mut ast_tree) => {
                            // Of the top-level statements only the imports run
                            // again: re-running the rest would repeat every side
                            // effect the program has already had, once per
                            // thread. Without the imports, a function using a
                            // module imported at the top -- `thread.put(q, x)`
                            // itself -- died with an unbound name, and whoever
                            // waited on its queue waited for ever. An imported
                            // `.bl` module's own top level does run again here.
                            use crate::ast::StatementNode;
                            ast_tree.statements.retain(|s| {
                                matches!(s.node, StatementNode::Import { .. } | StatementNode::ImportFrom { .. })
                            });
                            let bytecode = crate::compiler::compile_to_bytecode(ast_tree, 0);
                            let mut thread_vm = crate::vm::VM::new(&bytecode);
                            thread_vm.isolate.sandbox.set_granted(&parent_caps);
                            thread_vm.isolate.sandbox.limits.set(parent_limits);
                            thread_vm.isolate.sandbox.begin_run();
                            if let Err(e) = thread_vm.run() {
                                eprintln!("Thread VM import error: {}", e);
                                return;
                            }

                            let arguments = match serde_json::from_str::<serde_json::Value>(&encoded_args)
                            {
                                Ok(serde_json::Value::Array(items)) => {
                                    items.iter().map(json_to_value).collect()
                                }
                                _ => Vec::new(),
                            };

                            // Through `call_value`, so the callee's parameters
                            // and locals get their slots. Pushing a bare frame
                            // left `slots` empty, and any function with a local
                            // died on `Local slot 0 out of range`.
                            let called = thread_vm
                                .function_ref(&func_name)
                                .and_then(|f| thread_vm.call_value(&Value::Function(f), arguments));
                            if let Err(e) = called {
                                eprintln!("Thread VM runtime error: {}", e);
                            }
                        }
                        Err(e) => {
                            eprintln!("Thread VM parse error: {:?}", e);
                        }
                    }
                }
            });
            let handle = spawned.map_err(|e| format!("thread.spawn: {}", e))?;
            let id = next_handle();
            THREADS.lock().unwrap().insert(id, handle);
            Ok(Value::Int(id))
        } else if let Some(Value::NativeFunction(func)) = args.first() {
            let func_clone = *func;
            let handle = std::thread::Builder::new()
                .stack_size(THREAD_STACK_BYTES)
                .spawn(move || {
                    let _ = func_clone(Vec::new());
                })
                .map_err(|e| format!("thread.spawn: {}", e))?;
            let id = next_handle();
            THREADS.lock().unwrap().insert(id, handle);
            Ok(Value::Int(id))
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

    dict.insert("join".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(id)) = args.first() else {
            return Err("thread.join expects a handle from thread.spawn".to_string());
        };
        let handle = THREADS
            .lock()
            .unwrap()
            .remove(id)
            .ok_or_else(|| format!("no such thread, or it was already joined: {}", id))?;
        handle
            .join()
            .map_err(|_| format!("thread {} panicked", id))?;
        Ok(Value::Nil)
    }));

    dict.insert("join_all".to_string(), Value::NativeFunction(|_args| {
        // Drained first, so a thread spawned by one of these is not waited on
        // while the table is locked.
        let handles: Vec<_> = THREADS.lock().unwrap().drain().collect();
        let mut failed = Vec::new();
        for (id, handle) in handles {
            if handle.join().is_err() {
                failed.push(id.to_string());
            }
        }
        if failed.is_empty() {
            Ok(Value::Nil)
        } else {
            Err(format!("these threads panicked: {}", failed.join(", ")))
        }
    }));

    dict.insert("is_running".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(id)) = args.first() else {
            return Err("thread.is_running expects a handle".to_string());
        };
        Ok(Value::Bool(
            THREADS
                .lock()
                .unwrap()
                .get(id)
                .map(|h| !h.is_finished())
                .unwrap_or(false),
        ))
    }));

    dict.insert("cpu_count".to_string(), Value::NativeFunction(|_args| {
        Ok(Value::Int(
            std::thread::available_parallelism()
                .map(|n| n.get() as i64)
                .unwrap_or(1),
        ))
    }));

    // -- Locks --

    dict.insert("lock".to_string(), Value::NativeFunction(|_args| {
        let id = next_handle();
        LOCKS
            .lock()
            .unwrap()
            .insert(id, Arc::new((Mutex::new(false), Condvar::new())));
        Ok(Value::Int(id))
    }));

    dict.insert("acquire".to_string(), Value::NativeFunction(|args| {
        let lock = lock_named(args.first(), "thread.acquire")?;
        let (held, signal) = &*lock;
        let mut taken = held.lock().unwrap();
        while *taken {
            taken = signal.wait(taken).unwrap();
        }
        *taken = true;
        Ok(Value::Bool(true))
    }));

    dict.insert("try_acquire".to_string(), Value::NativeFunction(|args| {
        let lock = lock_named(args.first(), "thread.try_acquire")?;
        let (held, _) = &*lock;
        let mut taken = held.lock().unwrap();
        if *taken {
            return Ok(Value::Bool(false));
        }
        *taken = true;
        Ok(Value::Bool(true))
    }));

    dict.insert("release".to_string(), Value::NativeFunction(|args| {
        let lock = lock_named(args.first(), "thread.release")?;
        let (held, signal) = &*lock;
        let mut taken = held.lock().unwrap();
        if !*taken {
            return Err("thread.release: that lock is not held".to_string());
        }
        *taken = false;
        signal.notify_one();
        Ok(Value::Nil)
    }));

    // -- Queues --

    dict.insert("queue".to_string(), Value::NativeFunction(|_args| {
        let id = next_handle();
        QUEUES
            .lock()
            .unwrap()
            .insert(id, Arc::new((Mutex::new(VecDeque::new()), Condvar::new())));
        Ok(Value::Int(id))
    }));

    dict.insert("put".to_string(), Value::NativeFunction(|args| {
        let queue = queue_named(args.first(), "thread.put")?;
        let value = args.get(1).ok_or("thread.put expects (queue, value)")?;
        // A `Value` holds `Rc`s and cannot cross a thread boundary, so what
        // travels is its JSON. The receiver therefore gets a *copy*, and a value
        // JSON cannot express (a function, an object) is refused here rather
        // than arriving as something else.
        let encoded = serde_json::to_string(&value_to_json(value))
            .map_err(|e| format!("thread.put: this value cannot be sent between threads: {}", e))?;
        let (items, signal) = &*queue;
        items.lock().unwrap().push_back(encoded);
        signal.notify_one();
        Ok(Value::Nil)
    }));

    dict.insert("get".to_string(), Value::NativeFunction(|args| {
        let queue = queue_named(args.first(), "thread.get")?;
        let timeout = match args.get(1) {
            None | Some(Value::Nil) => None,
            Some(Value::Int(ms)) if *ms >= 0 => Some(Duration::from_millis(*ms as u64)),
            _ => return Err("thread.get: timeout must be milliseconds, or nil to wait".to_string()),
        };
        let (items, signal) = &*queue;
        let mut queued = items.lock().unwrap();
        loop {
            if let Some(encoded) = queued.pop_front() {
                return decode_queued(&encoded);
            }
            match timeout {
                // Nil on timeout, so a worker loop can poll without an error path.
                Some(limit) => {
                    let (next, outcome) = signal.wait_timeout(queued, limit).unwrap();
                    queued = next;
                    if outcome.timed_out() && queued.is_empty() {
                        return Ok(Value::Nil);
                    }
                }
                None => queued = signal.wait(queued).unwrap(),
            }
        }
    }));

    dict.insert("try_get".to_string(), Value::NativeFunction(|args| {
        let queue = queue_named(args.first(), "thread.try_get")?;
        let (items, _) = &*queue;
        let taken = items.lock().unwrap().pop_front();
        match taken {
            Some(encoded) => decode_queued(&encoded),
            None => Ok(Value::Nil),
        }
    }));

    dict.insert("queue_size".to_string(), Value::NativeFunction(|args| {
        let queue = queue_named(args.first(), "thread.queue_size")?;
        let (items, _) = &*queue;
        let size = items.lock().unwrap().len();
        Ok(Value::Int(size as i64))
    }));

    crate::instructions::dict_from_strings(dict)
}

/// Handles for the cross-thread tables. Global rather than thread-local, unlike
/// the file and socket tables, because the whole point is that another thread
/// can reach them.
static NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);
static THREADS: LazyLock<Mutex<HashMap<i64, std::thread::JoinHandle<()>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
#[allow(clippy::type_complexity)]
static LOCKS: LazyLock<Mutex<HashMap<i64, Arc<(Mutex<bool>, Condvar)>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
#[allow(clippy::type_complexity)]
static QUEUES: LazyLock<Mutex<HashMap<i64, Arc<(Mutex<VecDeque<String>>, Condvar)>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn next_handle() -> i64 {
    NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)
}

fn lock_named(arg: Option<&Value>, who: &str) -> Result<Arc<(Mutex<bool>, Condvar)>, String> {
    let Some(Value::Int(id)) = arg else {
        return Err(format!("{} expects a handle from thread.lock()", who));
    };
    LOCKS
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .ok_or_else(|| format!("{}: no such lock: {}", who, id))
}

#[allow(clippy::type_complexity)]
fn queue_named(
    arg: Option<&Value>,
    who: &str,
) -> Result<Arc<(Mutex<VecDeque<String>>, Condvar)>, String> {
    let Some(Value::Int(id)) = arg else {
        return Err(format!("{} expects a handle from thread.queue()", who));
    };
    QUEUES
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .ok_or_else(|| format!("{}: no such queue: {}", who, id))
}

fn decode_queued(encoded: &str) -> Result<Value, String> {
    serde_json::from_str::<serde_json::Value>(encoded)
        .map(|json| json_to_value(&json))
        .map_err(|e| format!("thread.get: could not decode the queued value: {}", e))
}

#[cfg(feature = "sqlite")]
thread_local! {
    static SQLITE_DBS: RefCell<HashMap<i64, rusqlite::Connection>> = RefCell::new(HashMap::new());
    static SQLITE_ID_COUNTER: RefCell<i64> = const { RefCell::new(0) };
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let packed = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        for i in 0..4 {
            // Positions past the end of a short chunk are padding, not zeroes.
            if i <= chunk.len() {
                out.push(BASE64_ALPHABET[((packed >> (18 - 6 * i)) & 0x3F) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut accumulated = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::new();
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '=') {
        let index = BASE64_ALPHABET
            .iter()
            .position(|b| *b as char == c)
            .ok_or_else(|| format!("not valid base64: '{}'", c))?;
        accumulated = (accumulated << 6) | index as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulated >> bits) as u8);
        }
    }
    Ok(out)
}

/// Shell glob matching, over path text.
///
/// `*` stops at a separator and `**` crosses them — the distinction every build
/// tool relies on, and the reason this is not a plain wildcard match.
fn glob_matches(pattern: &str, text: &str) -> bool {
    fn walk(p: &[char], t: &[char]) -> bool {
        if p.is_empty() {
            return t.is_empty();
        }
        match p[0] {
            '*' => {
                // `**` matches across separators; a single `*` stops at one.
                let (rest, crosses) = if p.get(1) == Some(&'*') {
                    // A trailing `/` after `**` is optional, so `a/**/b` also
                    // matches `a/b`.
                    let after = if p.get(2) == Some(&'/') { &p[3..] } else { &p[2..] };
                    (after, true)
                } else {
                    (&p[1..], false)
                };
                for split in 0..=t.len() {
                    if !crosses && t[..split].contains(&'/') {
                        break;
                    }
                    if walk(rest, &t[split..]) {
                        return true;
                    }
                }
                // `a/**/b` against `a/b`: the `**` consumed nothing and the `/`
                // was dropped above, which the loop at split 0 already covered.
                false
            }
            '?' => !t.is_empty() && t[0] != '/' && walk(&p[1..], &t[1..]),
            '[' => {
                let Some(close) = p.iter().position(|c| *c == ']') else {
                    return !t.is_empty() && t[0] == '[' && walk(&p[1..], &t[1..]);
                };
                if t.is_empty() {
                    return false;
                }
                let (negated, set) = match p[1] {
                    '!' | '^' => (true, &p[2..close]),
                    _ => (false, &p[1..close]),
                };
                let mut hit = set.contains(&t[0]);
                // A `a-z` range inside the class.
                for window in set.windows(3) {
                    if window[1] == '-' && t[0] >= window[0] && t[0] <= window[2] {
                        hit = true;
                    }
                }
                hit != negated && walk(&p[close + 1..], &t[1..])
            }
            literal => !t.is_empty() && t[0] == literal && walk(&p[1..], &t[1..]),
        }
    }

    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    walk(&p, &t)
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn hex_decode(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("hex string must have an even number of digits".to_string());
    }
    (0..text.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&text[i..i + 2], 16)
                .map_err(|_| format!("not valid hex: '{}'", &text[i..i + 2]))
        })
        .collect()
}

/// Hashing, encoding, and random tokens.
///
/// Every function takes **text or bytes** and returns hex or base64. A digest of
/// text is the digest of its UTF-8, which is what a command-line `sha256sum` of
/// the same text prints; passing bytes is how a file or a wire frame is hashed
/// without going through a lossy round trip.
///
/// The output stays a hex or base64 *string* rather than bytes, because that is
/// the form a digest is compared, logged, and transmitted in.
fn digest_input(args: &[Value], who: &str) -> Result<Vec<u8>, String> {
    match args.first() {
        Some(Value::Str(text)) => Ok(text.as_bytes().to_vec()),
        Some(Value::Bytes(b)) => Ok((**b).clone()),
        other => Err(format!(
            "crypto.{} expects text or bytes, got {}",
            who,
            other.map(crate::vm::type_name).unwrap_or("nothing")
        )),
    }
}
fn load_crypto() -> Value {
    use sha2::Digest;
    let mut dict = HashMap::new();

    macro_rules! digest {
        ($name:literal, $algorithm:ty) => {
            dict.insert($name.to_string(), Value::NativeFunction(|args| {
                let data = digest_input(&args, $name)?;
                let mut hasher = <$algorithm>::new();
                hasher.update(&data);
                Ok(Value::Str(crate::text::Text::from(hex_encode(&hasher.finalize()))))
            }));
        };
    }

    digest!("sha256", sha2::Sha256);
    digest!("sha512", sha2::Sha512);
    digest!("sha384", sha2::Sha384);
    digest!("sha224", sha2::Sha224);
    digest!("sha1", sha1::Sha1);
    digest!("md5", md5::Md5);

    // HMAC, for signing a message with a shared key. SHA-256 and SHA-512 are the
    // two worth having; MD5 and SHA-1 are deliberately absent here even though
    // their plain digests are offered for reading old data.
    macro_rules! mac {
        ($name:literal, $algorithm:ty) => {
            dict.insert($name.to_string(), Value::NativeFunction(|args| {
                use hmac::Mac;
                let (Some(Value::Str(key)), Some(Value::Str(message))) =
                    (args.first(), args.get(1))
                else {
                    return Err(
                        concat!("crypto.", $name, " expects (key: string, message: string)")
                            .to_string(),
                    );
                };
                let mut mac = <hmac::Hmac<$algorithm>>::new_from_slice(key.as_bytes())
                    .map_err(|e| format!("crypto.{}: {}", $name, e))?;
                mac.update(message.as_bytes());
                Ok(Value::Str(crate::text::Text::from(hex_encode(&mac.finalize().into_bytes()))))
            }));
        };
    }

    mac!("hmac_sha256", sha2::Sha256);
    mac!("hmac_sha512", sha2::Sha512);

    dict.insert("base64_encode".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Str(text)) = args.first() else {
            return Err("crypto.base64_encode expects a string".to_string());
        };
        Ok(Value::Str(crate::text::Text::from(base64_encode(text.as_bytes()))))
    }));

    dict.insert("base64_decode".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Str(text)) = args.first() else {
            return Err("crypto.base64_decode expects a string".to_string());
        };
        let bytes = base64_decode(text)?;
        String::from_utf8(bytes)
            .map(|s| Value::Str(s.into()))
            .map_err(|_| "base64 decoded to bytes that are not valid UTF-8".to_string())
    }));

    dict.insert("hex_encode".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Str(text)) = args.first() else {
            return Err("crypto.hex_encode expects a string".to_string());
        };
        Ok(Value::Str(crate::text::Text::from(hex_encode(text.as_bytes()))))
    }));

    dict.insert("hex_decode".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Str(text)) = args.first() else {
            return Err("crypto.hex_decode expects a string".to_string());
        };
        let bytes = hex_decode(text)?;
        String::from_utf8(bytes)
            .map(|s| Value::Str(s.into()))
            .map_err(|_| "hex decoded to bytes that are not valid UTF-8".to_string())
    }));

    // Random bytes as hex. Drawn from the OS, **not** from the `random` module's
    // seeded generator: `random.seed` makes a run reproducible, which is exactly
    // what a token must never be.
    dict.insert("random_hex".to_string(), Value::NativeFunction(|args| {
        let count = match args.first() {
            None | Some(Value::Nil) => 32usize,
            Some(Value::Int(n)) if *n > 0 && *n <= 1024 => *n as usize,
            _ => return Err("crypto.random_hex expects a byte count between 1 and 1024".to_string()),
        };
        let mut bytes = vec![0u8; count];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
        Ok(Value::Str(crate::text::Text::from(hex_encode(&bytes))))
    }));

    dict.insert("uuid4".to_string(), Value::NativeFunction(|_args| {
        let mut bytes = [0u8; 16];
        rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
        // Version 4, variant 1, as RFC 4122 requires.
        bytes[6] = (bytes[6] & 0x0F) | 0x40;
        bytes[8] = (bytes[8] & 0x3F) | 0x80;
        let hex = hex_encode(&bytes);
        Ok(Value::Str(crate::text::Text::from(format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        ))))
    }));

    // Compare two secrets without leaking, through timing, how much of the
    // prefix matched. Always reads both strings to the end.
    dict.insert("constant_time_equals".to_string(), Value::NativeFunction(|args| {
        let (Some(Value::Str(a)), Some(Value::Str(b))) = (args.first(), args.get(1)) else {
            return Err("crypto.constant_time_equals expects two strings".to_string());
        };
        let (left, right) = (a.as_bytes(), b.as_bytes());
        let mut difference = (left.len() ^ right.len()) as u8;
        for i in 0..left.len().max(right.len()) {
            difference |= left.get(i).copied().unwrap_or(0) ^ right.get(i).copied().unwrap_or(0);
        }
        Ok(Value::Bool(difference == 0))
    }));

    crate::instructions::dict_from_strings(dict)
}

/// The values a statement's `?` placeholders are bound to: a list or tuple of
/// nil, bools, numbers, strings and bytes. Anything else is refused rather than
/// written as its printed form.
#[cfg(feature = "sqlite")]
fn sql_params(given: Option<&Value>, what: &str) -> Result<Vec<rusqlite::types::Value>, String> {
    use rusqlite::types::Value as Sql;
    let items: Vec<Value> = match given {
        None | Some(Value::Nil) => return Ok(Vec::new()),
        Some(Value::List(l)) => l.borrow().clone(),
        Some(Value::Tuple(t)) => t.to_vec(),
        Some(other) => {
            return Err(format!(
                "TypeError: sqlite.{} parameters must be a list or tuple, not {}",
                what,
                crate::vm::type_name(other)
            ))
        }
    };
    items
        .iter()
        .enumerate()
        .map(|(i, v)| {
            Ok(match v {
                Value::Nil => Sql::Null,
                Value::Bool(b) => Sql::Integer(i64::from(*b)),
                Value::Int(n) => Sql::Integer(*n),
                Value::Float(f) => Sql::Real(*f),
                Value::Str(s) => Sql::Text(s.as_str().to_string()),
                Value::Bytes(b) => Sql::Blob(b.to_vec()),
                other => {
                    return Err(format!(
                        "TypeError: sqlite.{} parameter {} has unsupported type {}",
                        what,
                        i + 1,
                        crate::vm::type_name(other)
                    ))
                }
            })
        })
        .collect()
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

    // `execute(db, sql, [params])` and `query(db, sql, [params])`. Each `?`
    // in the SQL is bound to the next parameter by SQLite itself, so a value
    // can never change the statement: this is the only safe way to put user
    // input into a query. The parameters used to be ignored, which left
    // string concatenation -- SQL injection -- as the only option.
    dict.insert("execute".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(id)), Some(Value::Str(sql))) = (args.first(), args.get(1)) {
            let params = sql_params(args.get(2), "execute")?;
            SQLITE_DBS.with(|dbs| {
                if let Some(conn) = dbs.borrow().get(id) {
                    // The number of rows changed, as Python's `rowcount`.
                    let changed = conn
                        .execute(sql.as_str(), rusqlite::params_from_iter(params))
                        .map_err(|e| e.to_string())?;
                    Ok(Value::Int(changed as i64))
                } else {
                    Err(format!("sqlite connection {} not found", id))
                }
            })
        } else {
            Err("sqlite.execute expects (connection_id, sql_string, [params])".to_string())
        }
    }));

    dict.insert("query".to_string(), Value::NativeFunction(|args| {
        if let (Some(Value::Int(id)), Some(Value::Str(sql))) = (args.first(), args.get(1)) {
            let params = sql_params(args.get(2), "query")?;
            SQLITE_DBS.with(|dbs| {
                if let Some(conn) = dbs.borrow().get(id) {
                    let mut stmt = conn.prepare(sql.as_str()).map_err(|e| e.to_string())?;
                    let column_names: Vec<String> = stmt.column_names().into_iter().map(|s| s.to_string()).collect();
                    
                    let mut rows_out = Vec::new();
                    let mut rows = stmt
                        .query(rusqlite::params_from_iter(params))
                        .map_err(|e| e.to_string())?;

                    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                        // In column order: a dict keeps insertion order, and a
                        // `HashMap` here gave every row its keys in random order.
                        let mut row_dict = crate::instructions::FieldMap::default();
                        for (i, name) in column_names.iter().enumerate() {
                            let val: rusqlite::types::Value = row.get(i).map_err(|e| e.to_string())?;
                            let blaze_val = match val {
                                // SQL NULL is nil, not a zero that
                                // could be mistaken for stored data.
                                rusqlite::types::Value::Null => Value::Nil,
                                rusqlite::types::Value::Integer(i) => Value::Int(i),
                                rusqlite::types::Value::Real(f) => Value::Float(f),
                                rusqlite::types::Value::Text(t) => Value::Str(crate::text::Text::from(t)),
                                rusqlite::types::Value::Blob(b) => Value::Bytes(std::rc::Rc::new(b)),
                            };
                            row_dict.insert(crate::instructions::Key::Str(crate::text::Text::from(name.clone())), blaze_val);
                        }
                        rows_out.push(Value::new_dict(row_dict));
                    }
                    Ok(Value::new_list(rows_out))
                } else {
                    Err(format!("sqlite connection {} not found", id))
                }
            })
        } else {
            Err("sqlite.query expects (connection_id, sql_string, [params])".to_string())
        }
    }));

    crate::instructions::dict_from_strings(dict)
}

#[cfg(not(target_family = "wasm"))]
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
                        typs.push(s.to_string());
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

    dict.insert("alloc".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(size)) = args.first() else {
            return Err("ffi.alloc expects (size: int)".to_string());
        };
        let sz = usize::try_from(*size).map_err(|_| format!("ffi.alloc invalid size {size}"))?;
        let ptr = crate::ffi::alloc_buffer(sz)?;
        Ok(Value::Int(ptr as i64))
    }));

    dict.insert("free".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(ptr)) = args.first() else {
            return Err("ffi.free expects (ptr: int)".to_string());
        };
        crate::ffi::free_buffer(*ptr as usize)?;
        Ok(Value::Nil)
    }));

    dict.insert("read_bytes".to_string(), Value::NativeFunction(|args| {
        let (Some(Value::Int(ptr)), Some(Value::Int(offset)), Some(Value::Int(len))) =
            (args.first(), args.get(1), args.get(2))
        else {
            return Err("ffi.read_bytes expects (ptr: int, offset: int, len: int)".to_string());
        };
        let off = usize::try_from(*offset).map_err(|_| "ffi.read_bytes negative offset".to_string())?;
        let l = usize::try_from(*len).map_err(|_| "ffi.read_bytes negative len".to_string())?;
        let bytes = crate::ffi::read_bytes(*ptr as usize, off, l)?;
        Ok(Value::Bytes(std::rc::Rc::new(bytes)))
    }));

    dict.insert("write_bytes".to_string(), Value::NativeFunction(|args| {
        let (Some(Value::Int(ptr)), Some(Value::Int(offset)), Some(data)) =
            (args.first(), args.get(1), args.get(2))
        else {
            return Err("ffi.write_bytes expects (ptr: int, offset: int, data: bytes|str)".to_string());
        };
        let off = usize::try_from(*offset).map_err(|_| "ffi.write_bytes negative offset".to_string())?;
        let raw: &[u8] = match data {
            Value::Bytes(b) => b.as_slice(),
            Value::Str(s) => s.as_str().as_bytes(),
            _ => return Err("ffi.write_bytes data must be bytes or string".to_string()),
        };
        crate::ffi::write_bytes(*ptr as usize, off, raw)?;
        Ok(Value::Nil)
    }));

    dict.insert("read_i32".to_string(), Value::NativeFunction(|args| {
        let (Some(Value::Int(ptr)), Some(Value::Int(offset))) = (args.first(), args.get(1)) else {
            return Err("ffi.read_i32 expects (ptr: int, offset: int)".to_string());
        };
        let off = usize::try_from(*offset).map_err(|_| "ffi.read_i32 negative offset".to_string())?;
        Ok(Value::Int(crate::ffi::read_i32(*ptr as usize, off)?))
    }));

    dict.insert("write_i32".to_string(), Value::NativeFunction(|args| {
        let (Some(Value::Int(ptr)), Some(Value::Int(offset)), Some(Value::Int(val))) =
            (args.first(), args.get(1), args.get(2))
        else {
            return Err("ffi.write_i32 expects (ptr: int, offset: int, val: int)".to_string());
        };
        let off = usize::try_from(*offset).map_err(|_| "ffi.write_i32 negative offset".to_string())?;
        crate::ffi::write_i32(*ptr as usize, off, *val)?;
        Ok(Value::Nil)
    }));

    dict.insert("read_u64".to_string(), Value::NativeFunction(|args| {
        let (Some(Value::Int(ptr)), Some(Value::Int(offset))) = (args.first(), args.get(1)) else {
            return Err("ffi.read_u64 expects (ptr: int, offset: int)".to_string());
        };
        let off = usize::try_from(*offset).map_err(|_| "ffi.read_u64 negative offset".to_string())?;
        Ok(Value::Int(crate::ffi::read_u64(*ptr as usize, off)?))
    }));

    dict.insert("write_u64".to_string(), Value::NativeFunction(|args| {
        let (Some(Value::Int(ptr)), Some(Value::Int(offset)), Some(Value::Int(val))) =
            (args.first(), args.get(1), args.get(2))
        else {
            return Err("ffi.write_u64 expects (ptr: int, offset: int, val: int)".to_string());
        };
        let off = usize::try_from(*offset).map_err(|_| "ffi.write_u64 negative offset".to_string())?;
        crate::ffi::write_u64(*ptr as usize, off, *val)?;
        Ok(Value::Nil)
    }));

    dict.insert("read_cstr".to_string(), Value::NativeFunction(|args| {
        let Some(Value::Int(ptr)) = args.first() else {
            return Err("ffi.read_cstr expects (ptr: int)".to_string());
        };
        Ok(Value::Str(crate::text::Text::from(crate::ffi::read_cstr(*ptr as usize)?)))
    }));

    crate::instructions::dict_from_strings(dict)
}

thread_local! {
    /// Compiled patterns, keyed by their source text.
    ///
    /// Compiling a regex costs far more than running one, and Blaze code
    /// naturally puts the pattern inside the loop (`regex.find_all(p, line)`).
    /// Caching means the second call through a pattern is free, which is what
    /// lets every function here take a plain string instead of forcing users to
    /// carry a handle around.
    static PATTERNS: RefCell<HashMap<String, regex::Regex>> = RefCell::new(HashMap::new());
}

/// Compile `pattern`, or hand back the cached copy.
fn compiled<T>(pattern: &str, body: impl FnOnce(&regex::Regex) -> T) -> Result<T, String> {
    PATTERNS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if !cache.contains_key(pattern) {
            let compiled = regex::Regex::new(pattern)
                .map_err(|e| format!("bad regular expression '{}': {}", pattern, first_line(&e)))?;
            cache.insert(pattern.to_string(), compiled);
        }
        Ok(body(&cache[pattern]))
    })
}

/// `regex::Error` renders as a multi-line diagram; a Blaze error is one line.
fn first_line(error: &regex::Error) -> String {
    let text = error.to_string();
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let first = lines.next().unwrap_or("invalid pattern").trim().to_string();
    match lines.next_back() {
        Some(last) if last.trim() != first => format!("{} ({})", first, last.trim()),
        _ => first,
    }
}

fn str_arg(args: &[Value], index: usize, who: &str) -> Result<String, String> {
    match args.get(index) {
        Some(Value::Str(s)) => Ok(String::from(s.clone())),
        _ => Err(format!("{} expects a string as argument {}", who, index + 1)),
    }
}

/// One match, as `{start, end, text, groups, named}`.
///
/// `start` and `end` are **character** offsets, not byte offsets: Blaze strings
/// are indexed by character everywhere else, and handing back byte offsets would
/// make `text[m["start"]:m["end"]]` silently wrong for any non-ASCII input.
fn match_value(haystack: &str, captures: &regex::Captures) -> Value {
    let whole = captures.get(0).expect("group 0 always participates");
    let char_index = |byte: usize| haystack[..byte].chars().count() as i64;

    let groups: Vec<Value> = captures
        .iter()
        .skip(1)
        .map(|group| match group {
            Some(m) => Value::Str(crate::text::Text::from(m.as_str().to_string())),
            // A group that did not participate is nil, not "".
            None => Value::Nil,
        })
        .collect();

    let mut out = HashMap::new();
    out.insert("text".to_string(), Value::Str(crate::text::Text::from(whole.as_str().to_string())));
    out.insert("start".to_string(), Value::Int(char_index(whole.start())));
    out.insert("end".to_string(), Value::Int(char_index(whole.end())));
    out.insert("groups".to_string(), Value::new_list(groups));
    // Filled in by `match_value_named`, which knows the pattern's group names.
    out.insert(
        "named".to_string(),
        crate::instructions::dict_from_strings(HashMap::new()),
    );
    crate::instructions::dict_from_strings(out)
}

/// The same, plus the named groups this pattern declares.
fn match_value_named(haystack: &str, re: &regex::Regex, captures: &regex::Captures) -> Value {
    let base = match_value(haystack, captures);
    let mut named = HashMap::new();
    for name in re.capture_names().flatten() {
        named.insert(
            name.to_string(),
            match captures.name(name) {
                Some(m) => Value::Str(crate::text::Text::from(m.as_str().to_string())),
                None => Value::Nil,
            },
        );
    }
    if let Value::Dict(map) = &base {
        map.borrow_mut().insert(
            crate::instructions::Key::from("named"),
            crate::instructions::dict_from_strings(named),
        );
    }
    base
}

/// Regular expressions, over Rust's `regex` crate.
///
/// Two deliberate absences, both because the engine guarantees linear time and
/// cannot express them: **no backreferences** and **no lookaround**. Both are
/// reported as a pattern error rather than silently matching something else,
/// which is the trade for a pattern that can never take exponential time on a
/// crafted input.
fn load_regex() -> Value {
    let mut dict = HashMap::new();

    // Named `test`, not `match`: `match` is a hard keyword, so `regex.match(...)`
    // would not parse.
    dict.insert("test".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.test")?;
        let text = str_arg(&args, 1, "regex.test")?;
        compiled(&pattern, |re| Value::Bool(re.is_match(&text)))
    }));

    dict.insert("find".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.find")?;
        let text = str_arg(&args, 1, "regex.find")?;
        compiled(&pattern, |re| match re.captures(&text) {
            Some(caps) => match_value_named(&text, re, &caps),
            None => Value::Nil,
        })
    }));

    dict.insert("find_all".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.find_all")?;
        let text = str_arg(&args, 1, "regex.find_all")?;
        compiled(&pattern, |re| {
            Value::new_list(
                re.captures_iter(&text)
                    .map(|caps| match_value_named(&text, re, &caps))
                    .collect(),
            )
        })
    }));

    // Just the matched text, which is what most uses actually want.
    dict.insert("find_texts".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.find_texts")?;
        let text = str_arg(&args, 1, "regex.find_texts")?;
        compiled(&pattern, |re| {
            Value::new_list(
                re.find_iter(&text)
                    .map(|m| Value::Str(crate::text::Text::from(m.as_str().to_string())))
                    .collect(),
            )
        })
    }));

    dict.insert("captures".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.captures")?;
        let text = str_arg(&args, 1, "regex.captures")?;
        compiled(&pattern, |re| match re.captures(&text) {
            Some(caps) => Value::new_list(
                caps.iter()
                    .skip(1)
                    .map(|g| match g {
                        Some(m) => Value::Str(crate::text::Text::from(m.as_str().to_string())),
                        None => Value::Nil,
                    })
                    .collect(),
            ),
            None => Value::Nil,
        })
    }));

    // `$1` and `$name` in the replacement, as the regex crate spells them.
    // A third argument limits how many are replaced; 0 means all.
    dict.insert("replace".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.replace")?;
        let text = str_arg(&args, 1, "regex.replace")?;
        let replacement = str_arg(&args, 2, "regex.replace")?;
        let limit = match args.get(3) {
            None | Some(Value::Nil) => 0usize,
            Some(Value::Int(n)) if *n >= 0 => *n as usize,
            _ => return Err("regex.replace: count must be a non-negative integer".to_string()),
        };
        compiled(&pattern, |re| {
            Value::Str(if limit == 0 {
                crate::text::Text::from(re.replace_all(&text, replacement.as_str()).into_owned())
            } else {
                crate::text::Text::from(re.replacen(&text, limit, replacement.as_str()).into_owned())
            })
        })
    }));

    dict.insert("split".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.split")?;
        let text = str_arg(&args, 1, "regex.split")?;
        compiled(&pattern, |re| {
            Value::new_list(
                re.split(&text)
                    .map(|piece| Value::Str(crate::text::Text::from(piece.to_string())))
                    .collect(),
            )
        })
    }));

    dict.insert("count".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.count")?;
        let text = str_arg(&args, 1, "regex.count")?;
        compiled(&pattern, |re| Value::Int(re.find_iter(&text).count() as i64))
    }));

    // Quote every metacharacter, so user input can be matched literally.
    dict.insert("escape".to_string(), Value::NativeFunction(|args| {
        let text = str_arg(&args, 0, "regex.escape")?;
        Ok(Value::Str(crate::text::Text::from(regex::escape(&text))))
    }));

    // Check a pattern without running it, for validating user-supplied input.
    dict.insert("is_valid".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.is_valid")?;
        Ok(Value::Bool(regex::Regex::new(&pattern).is_ok()))
    }));

    // The names this pattern's groups declare, in order.
    dict.insert("group_names".to_string(), Value::NativeFunction(|args| {
        let pattern = str_arg(&args, 0, "regex.group_names")?;
        compiled(&pattern, |re| {
            Value::new_list(
                re.capture_names()
                    .skip(1)
                    .map(|n| match n {
                        Some(name) => Value::Str(crate::text::Text::from(name.to_string())),
                        None => Value::Nil,
                    })
                    .collect(),
            )
        })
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
        ret.insert("stdout".to_string(), Value::Str(crate::text::Text::from(String::from_utf8_lossy(&output.stdout).into_owned())));
        ret.insert("stderr".to_string(), Value::Str(crate::text::Text::from(String::from_utf8_lossy(&output.stderr).into_owned())));
        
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

fn load_web() -> Value {
    use std::cell::RefCell;
    thread_local! {
        static MOCK_DOM_TEXT: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
        static MOCK_DOM_VAL: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
        static MOCK_CANVAS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    let mut dict: HashMap<String, Value> = HashMap::new();
    fn sarg(args: &[Value], i: usize) -> Result<String, String> {
        match args.get(i) {
            Some(Value::Str(s)) => Ok(s.to_string()),
            _ => Err(format!("web argument {} must be str", i + 1)),
        }
    }
    fn iarg(args: &[Value], i: usize) -> Result<i64, String> {
        match args.get(i) {
            Some(Value::Int(v)) => Ok(*v),
            _ => Err(format!("web argument {} must be int", i + 1)),
        }
    }

    dict.insert("log".to_string(), Value::NativeFunction(|args| {
        if let Some(v) = args.first() {
            println!("{}", crate::instructions::format_value(v, false));
        }
        Ok(Value::Nil)
    }));
    dict.insert("log_int".to_string(), Value::NativeFunction(|args| {
        println!("{}", iarg(&args, 0)?);
        Ok(Value::Nil)
    }));
    dict.insert("dom_set_text".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let txt = sarg(&args, 1)?;
        MOCK_DOM_TEXT.with(|m| m.borrow_mut().insert(sel, txt));
        Ok(Value::Nil)
    }));
    dict.insert("dom_get_text".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let out = MOCK_DOM_TEXT.with(|m| m.borrow().get(&sel).cloned().unwrap_or_default());
        Ok(Value::Str(out.into()))
    }));
    dict.insert("dom_set_value".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let val = sarg(&args, 1)?;
        MOCK_DOM_VAL.with(|m| m.borrow_mut().insert(sel, val));
        Ok(Value::Nil)
    }));
    dict.insert("dom_get_value".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let out = MOCK_DOM_VAL.with(|m| m.borrow().get(&sel).cloned().unwrap_or_default());
        Ok(Value::Str(out.into()))
    }));
    dict.insert("dom_set_html".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let html = sarg(&args, 1)?;
        MOCK_DOM_TEXT.with(|m| m.borrow_mut().insert(sel, html));
        Ok(Value::Nil)
    }));
    dict.insert("dom_add_class".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, sarg(&args, 1)?);
        Ok(Value::Nil)
    }));
    dict.insert("dom_remove_class".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, sarg(&args, 1)?);
        Ok(Value::Nil)
    }));
    dict.insert("dom_set_attr".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, sarg(&args, 1)?, sarg(&args, 2)?);
        Ok(Value::Nil)
    }));
    dict.insert("dom_append".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let html = sarg(&args, 1)?;
        MOCK_DOM_TEXT.with(|m| {
            let mut map = m.borrow_mut();
            let entry = map.entry(sel).or_default();
            entry.push_str(&html);
        });
        Ok(Value::Nil)
    }));
    dict.insert("on_event".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, sarg(&args, 1)?, args.get(2));
        Ok(Value::Nil)
    }));
    dict.insert("fetch_get".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, args.get(1));
        Ok(Value::Nil)
    }));
    dict.insert("fetch_post".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, sarg(&args, 1)?, args.get(2));
        Ok(Value::Nil)
    }));
    dict.insert("ws_connect".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, args.get(1));
        Ok(Value::Int(0))
    }));
    dict.insert("ws_send".to_string(), Value::NativeFunction(|args| {
        let _ = (iarg(&args, 0)?, sarg(&args, 1)?);
        Ok(Value::Nil)
    }));
    dict.insert("canvas_clear".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let color = sarg(&args, 1)?;
        MOCK_CANVAS.with(|c| c.borrow_mut().push(format!("clear:{sel}:{color}")));
        Ok(Value::Nil)
    }));
    dict.insert("canvas_fill_rect".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let (x, y, w, h) = (iarg(&args, 1)?, iarg(&args, 2)?, iarg(&args, 3)?, iarg(&args, 4)?);
        let color = sarg(&args, 5)?;
        MOCK_CANVAS.with(|c| c.borrow_mut().push(format!("rect:{sel}:{x},{y},{w},{h}:{color}")));
        Ok(Value::Nil)
    }));
    dict.insert("canvas_fill_circle".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let (cx, cy, r) = (iarg(&args, 1)?, iarg(&args, 2)?, iarg(&args, 3)?);
        let color = sarg(&args, 4)?;
        MOCK_CANVAS.with(|c| c.borrow_mut().push(format!("circle:{sel}:{cx},{cy},{r}:{color}")));
        Ok(Value::Nil)
    }));
    dict.insert("canvas_draw_text".to_string(), Value::NativeFunction(|args| {
        let sel = sarg(&args, 0)?;
        let text = sarg(&args, 1)?;
        let (x, y) = (iarg(&args, 2)?, iarg(&args, 3)?);
        let color = sarg(&args, 4)?;
        MOCK_CANVAS.with(|c| c.borrow_mut().push(format!("text:{sel}:{text}:{x},{y}:{color}")));
        Ok(Value::Nil)
    }));
    dict.insert("canvas_begin_path".to_string(), Value::NativeFunction(|args| {
        let _ = sarg(&args, 0)?;
        Ok(Value::Nil)
    }));
    dict.insert("canvas_move_to".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, iarg(&args, 1)?, iarg(&args, 2)?);
        Ok(Value::Nil)
    }));
    dict.insert("canvas_line_to".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, iarg(&args, 1)?, iarg(&args, 2)?);
        Ok(Value::Nil)
    }));
    dict.insert("canvas_stroke".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, sarg(&args, 1)?, iarg(&args, 2)?);
        Ok(Value::Nil)
    }));
    dict.insert("request_animation_frame".to_string(), Value::NativeFunction(|args| {
        let _ = args.first();
        Ok(Value::Nil)
    }));
    dict.insert("ws_connect_bin".to_string(), Value::NativeFunction(|args| {
        let _ = (sarg(&args, 0)?, args.get(1));
        Ok(Value::Int(0))
    }));
    dict.insert("ws_send_bytes".to_string(), Value::NativeFunction(|args| {
        let _ = (iarg(&args, 0)?, args.get(1), args.get(2));
        Ok(Value::Nil)
    }));

    crate::instructions::dict_from_strings(dict)
}

#[cfg(test)]
mod module_listing_tests {
    use super::*;

    /// The two published lists exist so a caller can say what this build can
    /// import. They drift the moment someone adds a module and forgets one, so
    /// each name is checked against the loader that actually answers for it.
    #[test]
    fn every_listed_native_module_loads() {
        for name in NATIVE_MODULES {
            // Two are conditional: `sqlite` behind a feature, `tkinter` behind
            // the platform. Both report *why* they are missing, which is the
            // thing worth asserting.
            let available = load_module(name).is_some();
            let explained = unavailable_reason(name).is_some();
            assert!(
                available || explained,
                "'{}' is listed but neither loads nor explains itself",
                name
            );
        }
    }

    #[test]
    fn every_listed_embedded_module_has_source() {
        for name in EMBEDDED_MODULES {
            assert!(
                embedded_source(name).is_some(),
                "'{}' is listed but has no embedded source",
                name
            );
        }
    }

    /// A native module must not also be embedded: `load_module` runs first, so
    /// the Blaze source would never be reached and the duplicate would be a
    /// silent dead file.
    #[test]
    fn the_two_kinds_do_not_overlap() {
        for name in EMBEDDED_MODULES {
            assert!(
                !NATIVE_MODULES.contains(name),
                "'{}' is both native and embedded; the embedded copy is unreachable",
                name
            );
        }
    }
}
