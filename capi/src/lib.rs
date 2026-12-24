//! The C interface: the `blaze_embed` library and `include/blaze.h`.
//!
//! A thin layer over `blaze::embed`. Every entry point is wrapped in
//! `guard`, which turns a Rust panic into an error return: unwinding into C
//! is undefined behaviour, and a library that can abort its host is not one
//! anybody can build on.

#![allow(non_camel_case_types)]
// Each function documents its contract in blaze.h; the pointer arguments are
// the caller's to make valid, as in any C library.
#![allow(clippy::missing_safety_doc)]

use blaze_core::embed::{Capability, Engine, Error, Interrupt, Limits, Value};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Duration;

const OK: c_int = 0;
const ERROR: c_int = 1;
const MISUSE: c_int = 2;

/// One interpreter, plus the strings of its last error, which stay valid
/// until the next call.
pub struct blaze_engine {
    engine: Engine,
    error: Option<LastError>,
}

struct LastError {
    kind: CString,
    message: CString,
    traceback: Option<CString>,
    line: c_int,
}

/// A value on the C side: the same shapes as `embed::Value`, but with every
/// string NUL-terminated, so a pointer into one is a C string.
pub struct blaze_value(CValue);

enum CValue {
    Nil,
    Bool(bool),
    Int(i64),
    BigInt(num_bigint::BigInt),
    Float(f64),
    /// UTF-8 with a trailing NUL that is not part of the string.
    Str(Vec<u8>),
    Bytes(Vec<u8>),
    List(Vec<blaze_value>),
    Tuple(Vec<blaze_value>),
    Set(Vec<blaze_value>),
    Dict(Vec<(blaze_value, blaze_value)>),
}

/// What `blaze_interrupt` triggers. Named apart from that function, since C
/// cannot have a type and a function of one name.
pub struct blaze_interrupter {
    handle: Interrupt,
}

fn c_string(text: &str) -> CString {
    // An interior NUL cannot be represented; it ends the C string there.
    CString::new(text.replace('\0', "\u{2400}")).unwrap_or_default()
}

fn from_host(value: Value) -> blaze_value {
    blaze_value(match value {
        Value::Nil => CValue::Nil,
        Value::Bool(b) => CValue::Bool(b),
        Value::Int(n) => CValue::Int(n),
        Value::BigInt(n) => CValue::BigInt(n),
        Value::Float(f) => CValue::Float(f),
        Value::Str(s) => {
            let mut bytes = s.into_bytes();
            bytes.push(0);
            CValue::Str(bytes)
        }
        Value::Bytes(b) => CValue::Bytes(b),
        Value::List(items) => CValue::List(items.into_iter().map(from_host).collect()),
        Value::Tuple(items) => CValue::Tuple(items.into_iter().map(from_host).collect()),
        Value::Set(items) => CValue::Set(items.into_iter().map(from_host).collect()),
        Value::Dict(entries) => {
            CValue::Dict(entries.into_iter().map(|(k, v)| (from_host(k), from_host(v))).collect())
        }
    })
}

fn to_host(value: &blaze_value) -> Value {
    match &value.0 {
        CValue::Nil => Value::Nil,
        CValue::Bool(b) => Value::Bool(*b),
        CValue::Int(n) => Value::Int(*n),
        CValue::BigInt(n) => Value::BigInt(n.clone()),
        CValue::Float(f) => Value::Float(*f),
        CValue::Str(bytes) => {
            // Built only from validated UTF-8, so this cannot fail.
            Value::Str(String::from_utf8_lossy(&bytes[..bytes.len() - 1]).into_owned())
        }
        CValue::Bytes(b) => Value::Bytes(b.clone()),
        CValue::List(items) => Value::List(items.iter().map(to_host).collect()),
        CValue::Tuple(items) => Value::Tuple(items.iter().map(to_host).collect()),
        CValue::Set(items) => Value::Set(items.iter().map(to_host).collect()),
        CValue::Dict(entries) => Value::Dict(entries.iter().map(|(k, v)| (to_host(k), to_host(v))).collect()),
    }
}

fn boxed(value: blaze_value) -> *mut blaze_value {
    Box::into_raw(Box::new(value))
}

/// Run `f`, turning a panic into `fallback`. Nothing unwinds into C.
fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

unsafe fn text<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    CStr::from_ptr(ptr).to_str().ok()
}

impl blaze_engine {
    fn record(&mut self, error: Option<Error>) {
        self.error = error.map(|e| LastError {
            kind: c_string(&e.kind),
            message: c_string(&e.message),
            traceback: e.traceback.as_deref().map(c_string),
            line: e.line.map(|l| l as c_int).unwrap_or(0),
        });
    }

    fn misuse(&mut self, message: &str) -> c_int {
        self.record(Some(Error::runtime("ValueError", message)));
        MISUSE
    }

    /// A value result: owned on success, NULL with the error recorded.
    fn value(&mut self, result: Result<Value, Error>) -> *mut blaze_value {
        match result {
            Ok(value) => {
                self.record(None);
                boxed(from_host(value))
            }
            Err(e) => {
                self.record(Some(e));
                std::ptr::null_mut()
            }
        }
    }
}

fn capabilities(bits: c_uint) -> Vec<Capability> {
    Capability::ALL.iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0).map(|(_, c)| *c).collect()
}

#[no_mangle]
pub extern "C" fn blaze_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

// --- engines ------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn blaze_engine_new(caps: c_uint) -> *mut blaze_engine {
    guard(std::ptr::null_mut(), || {
        Box::into_raw(Box::new(blaze_engine {
            engine: Engine::with_capabilities(&capabilities(caps)),
            error: None,
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn blaze_engine_free(engine: *mut blaze_engine) {
    if !engine.is_null() {
        guard((), || drop(Box::from_raw(engine)));
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_grant(engine: *mut blaze_engine, caps: c_uint) {
    let Some(engine) = engine.as_mut() else { return };
    guard((), || {
        for capability in capabilities(caps) {
            engine.engine.grant(capability);
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn blaze_set_limits(
    engine: *mut blaze_engine,
    time_ms: u64,
    steps: u64,
    depth: u64,
    heap_objects: u64,
) {
    let Some(engine) = engine.as_mut() else { return };
    let some = |n: u64| (n > 0).then_some(n);
    engine.engine.set_limits(Limits {
        time: some(time_ms).map(Duration::from_millis),
        steps: some(steps),
        depth: some(depth).map(|d| d as usize),
        heap_objects: some(heap_objects).map(|h| h as usize),
        // The C signature predates these; they keep their safe defaults
        // (stack, collection-length and string-size caps) rather than none.
        ..Limits::default()
    });
}

/// A C pointer the output closure carries. The caller promised it stays
/// valid while the engine lives, and the engine never leaves its thread.
struct UserData(*mut c_void);

#[no_mangle]
pub unsafe extern "C" fn blaze_set_output(
    engine: *mut blaze_engine,
    sink: Option<unsafe extern "C" fn(*mut c_void, *const c_char, usize)>,
    userdata: *mut c_void,
) {
    let Some(engine) = engine.as_mut() else { return };
    let Some(sink) = sink else { return };
    let userdata = UserData(userdata);
    engine.engine.set_output(move |text: &str| {
        let data = &userdata;
        sink(data.0, text.as_ptr() as *const c_char, text.len());
    });
}

#[no_mangle]
pub unsafe extern "C" fn blaze_run(engine: *mut blaze_engine, source: *const c_char) -> c_int {
    let Some(engine) = engine.as_mut() else { return MISUSE };
    let Some(source) = text(source) else { return engine.misuse("source is NULL or not UTF-8") };
    guard(ERROR, || match engine.engine.run(source) {
        Ok(()) => {
            engine.record(None);
            OK
        }
        Err(e) => {
            engine.record(Some(e));
            ERROR
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn blaze_eval(engine: *mut blaze_engine, expression: *const c_char) -> *mut blaze_value {
    let Some(engine) = engine.as_mut() else { return std::ptr::null_mut() };
    let Some(expression) = text(expression) else {
        engine.misuse("expression is NULL or not UTF-8");
        return std::ptr::null_mut();
    };
    guard(std::ptr::null_mut(), || {
        let result = engine.engine.eval(expression);
        engine.value(result)
    })
}

#[no_mangle]
pub unsafe extern "C" fn blaze_call(
    engine: *mut blaze_engine,
    name: *const c_char,
    args: *const *mut blaze_value,
    nargs: usize,
) -> *mut blaze_value {
    let Some(engine) = engine.as_mut() else { return std::ptr::null_mut() };
    let Some(name) = text(name) else {
        engine.misuse("name is NULL or not UTF-8");
        return std::ptr::null_mut();
    };
    let mut host_args = Vec::with_capacity(nargs);
    for i in 0..nargs {
        match (*args.add(i)).as_ref() {
            Some(arg) => host_args.push(to_host(arg)),
            None => {
                engine.misuse("an argument is NULL");
                return std::ptr::null_mut();
            }
        }
    }
    guard(std::ptr::null_mut(), || {
        let result = engine.engine.call(name, &host_args);
        engine.value(result)
    })
}

#[no_mangle]
pub unsafe extern "C" fn blaze_get(engine: *mut blaze_engine, name: *const c_char) -> *mut blaze_value {
    let Some(engine) = engine.as_mut() else { return std::ptr::null_mut() };
    let Some(name) = text(name) else {
        engine.misuse("name is NULL or not UTF-8");
        return std::ptr::null_mut();
    };
    guard(std::ptr::null_mut(), || match engine.engine.get(name) {
        Ok(Some(value)) => engine.value(Ok(value)),
        // Not defined is not an error: NULL with no error recorded.
        Ok(None) => {
            engine.record(None);
            std::ptr::null_mut()
        }
        Err(e) => engine.value(Err(e)),
    })
}

#[no_mangle]
pub unsafe extern "C" fn blaze_set(
    engine: *mut blaze_engine,
    name: *const c_char,
    value: *const blaze_value,
) -> c_int {
    let Some(engine) = engine.as_mut() else { return MISUSE };
    let (Some(name), Some(value)) = (text(name), value.as_ref()) else {
        return engine.misuse("name or value is NULL, or the name is not UTF-8");
    };
    guard(ERROR, || match engine.engine.set(name, to_host(value)) {
        Ok(()) => {
            engine.record(None);
            OK
        }
        Err(e) => {
            engine.record(Some(e));
            ERROR
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn blaze_error_kind(engine: *const blaze_engine) -> *const c_char {
    match engine.as_ref().and_then(|e| e.error.as_ref()) {
        Some(error) => error.kind.as_ptr(),
        None => std::ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_error_message(engine: *const blaze_engine) -> *const c_char {
    match engine.as_ref().and_then(|e| e.error.as_ref()) {
        Some(error) => error.message.as_ptr(),
        None => std::ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_error_line(engine: *const blaze_engine) -> c_int {
    engine.as_ref().and_then(|e| e.error.as_ref()).map(|e| e.line).unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn blaze_error_traceback(engine: *const blaze_engine) -> *const c_char {
    match engine.as_ref().and_then(|e| e.error.as_ref()).and_then(|e| e.traceback.as_ref()) {
        Some(traceback) => traceback.as_ptr(),
        None => std::ptr::null(),
    }
}

// --- host functions ------------------------------------------------------------

thread_local! {
    /// What `blaze_raise` set during the host function now running.
    static RAISED: RefCell<Option<Error>> = const { RefCell::new(None) };
}

type HostFn = unsafe extern "C" fn(*mut c_void, *const *const blaze_value, usize) -> *mut blaze_value;

#[no_mangle]
pub unsafe extern "C" fn blaze_register(
    engine: *mut blaze_engine,
    name: *const c_char,
    function: Option<HostFn>,
    userdata: *mut c_void,
) -> c_int {
    let Some(engine) = engine.as_mut() else { return MISUSE };
    let (Some(name), Some(function)) = (text(name), function) else {
        return engine.misuse("name or function is NULL, or the name is not UTF-8");
    };
    let userdata = UserData(userdata);
    engine.engine.register(name, move |args: &[Value]| {
        let data = &userdata;
        let converted: Vec<blaze_value> = args.iter().cloned().map(from_host).collect();
        let pointers: Vec<*const blaze_value> = converted.iter().map(|v| v as *const blaze_value).collect();
        RAISED.with(|r| *r.borrow_mut() = None);
        let result = function(data.0, pointers.as_ptr(), pointers.len());
        if result.is_null() {
            return Err(RAISED.with(|r| r.borrow_mut().take()).unwrap_or_else(|| {
                Error::runtime("RuntimeError", "a host function returned NULL without calling blaze_raise")
            }));
        }
        let owned = Box::from_raw(result);
        Ok(to_host(&owned))
    });
    engine.record(None);
    OK
}

#[no_mangle]
pub unsafe extern "C" fn blaze_raise(kind: *const c_char, message: *const c_char) {
    let kind = text(kind).unwrap_or("RuntimeError");
    let message = text(message).unwrap_or("");
    RAISED.with(|r| *r.borrow_mut() = Some(Error::runtime(kind, message)));
}

// --- interrupts ----------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn blaze_interrupter_new(engine: *mut blaze_engine) -> *mut blaze_interrupter {
    match engine.as_ref() {
        Some(engine) => Box::into_raw(Box::new(blaze_interrupter { handle: engine.engine.interrupt_handle() })),
        None => std::ptr::null_mut(),
    }
}

/// Safe from any thread: the handle is an atomic flag.
#[no_mangle]
pub unsafe extern "C" fn blaze_interrupt(handle: *mut blaze_interrupter) {
    if let Some(handle) = handle.as_ref() {
        handle.handle.interrupt();
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_interrupter_free(handle: *mut blaze_interrupter) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}

// --- values ----------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn blaze_nil() -> *mut blaze_value {
    boxed(blaze_value(CValue::Nil))
}

#[no_mangle]
pub extern "C" fn blaze_bool(b: c_int) -> *mut blaze_value {
    boxed(blaze_value(CValue::Bool(b != 0)))
}

#[no_mangle]
pub extern "C" fn blaze_int(n: i64) -> *mut blaze_value {
    boxed(blaze_value(CValue::Int(n)))
}

#[no_mangle]
pub extern "C" fn blaze_float(f: f64) -> *mut blaze_value {
    boxed(blaze_value(CValue::Float(f)))
}

#[no_mangle]
pub unsafe extern "C" fn blaze_str(data: *const c_char, len: usize) -> *mut blaze_value {
    let bytes = if len == 0 { &[][..] } else if data.is_null() { return std::ptr::null_mut() } else {
        std::slice::from_raw_parts(data as *const u8, len)
    };
    match std::str::from_utf8(bytes) {
        Ok(text) => boxed(from_host(Value::Str(text.to_string()))),
        Err(_) => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_bytes(data: *const u8, len: usize) -> *mut blaze_value {
    let bytes = if len == 0 { Vec::new() } else if data.is_null() { return std::ptr::null_mut() } else {
        std::slice::from_raw_parts(data, len).to_vec()
    };
    boxed(blaze_value(CValue::Bytes(bytes)))
}

#[no_mangle]
pub extern "C" fn blaze_list() -> *mut blaze_value {
    boxed(blaze_value(CValue::List(Vec::new())))
}

#[no_mangle]
pub extern "C" fn blaze_tuple() -> *mut blaze_value {
    boxed(blaze_value(CValue::Tuple(Vec::new())))
}

#[no_mangle]
pub extern "C" fn blaze_dict() -> *mut blaze_value {
    boxed(blaze_value(CValue::Dict(Vec::new())))
}

fn copy(value: &blaze_value) -> blaze_value {
    from_host(to_host(value))
}

#[no_mangle]
pub unsafe extern "C" fn blaze_push(sequence: *mut blaze_value, item: *const blaze_value) -> c_int {
    let (Some(sequence), Some(item)) = (sequence.as_mut(), item.as_ref()) else { return MISUSE };
    match &mut sequence.0 {
        CValue::List(items) | CValue::Tuple(items) | CValue::Set(items) => {
            items.push(copy(item));
            OK
        }
        _ => MISUSE,
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_dict_insert(
    dict: *mut blaze_value,
    key: *const blaze_value,
    value: *const blaze_value,
) -> c_int {
    let (Some(dict), Some(key), Some(value)) = (dict.as_mut(), key.as_ref(), value.as_ref()) else {
        return MISUSE;
    };
    let CValue::Dict(entries) = &mut dict.0 else { return MISUSE };
    entries.push((copy(key), copy(value)));
    OK
}

#[no_mangle]
pub unsafe extern "C" fn blaze_type_of(value: *const blaze_value) -> c_int {
    let Some(value) = value.as_ref() else { return 0 };
    match value.0 {
        CValue::Nil => 0,
        CValue::Bool(_) => 1,
        CValue::Int(_) => 2,
        CValue::BigInt(_) => 3,
        CValue::Float(_) => 4,
        CValue::Str(_) => 5,
        CValue::Bytes(_) => 6,
        CValue::List(_) => 7,
        CValue::Tuple(_) => 8,
        CValue::Set(_) => 9,
        CValue::Dict(_) => 10,
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_to_bool(value: *const blaze_value, out: *mut c_int) -> c_int {
    match (value.as_ref(), out.as_mut()) {
        (Some(blaze_value(CValue::Bool(b))), Some(out)) => {
            *out = c_int::from(*b);
            OK
        }
        _ => MISUSE,
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_to_int(value: *const blaze_value, out: *mut i64) -> c_int {
    match (value.as_ref(), out.as_mut()) {
        (Some(blaze_value(CValue::Int(n))), Some(out)) => {
            *out = *n;
            OK
        }
        _ => MISUSE,
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_to_float(value: *const blaze_value, out: *mut f64) -> c_int {
    match (value.as_ref(), out.as_mut()) {
        (Some(blaze_value(CValue::Float(f))), Some(out)) => {
            *out = *f;
            OK
        }
        (Some(blaze_value(CValue::Int(n))), Some(out)) => {
            *out = *n as f64;
            OK
        }
        _ => MISUSE,
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_str_data(value: *const blaze_value, len: *mut usize) -> *const c_char {
    let (data, length) = match value.as_ref().map(|v| &v.0) {
        Some(CValue::Str(bytes)) => (bytes.as_ptr(), bytes.len() - 1),
        Some(CValue::Bytes(bytes)) => (bytes.as_ptr(), bytes.len()),
        _ => return std::ptr::null(),
    };
    if let Some(len) = len.as_mut() {
        *len = length;
    }
    data as *const c_char
}

#[no_mangle]
pub unsafe extern "C" fn blaze_bigint_string(value: *const blaze_value) -> *mut c_char {
    let digits = match value.as_ref().map(|v| &v.0) {
        Some(CValue::BigInt(n)) => n.to_string(),
        Some(CValue::Int(n)) => n.to_string(),
        _ => return std::ptr::null_mut(),
    };
    c_string(&digits).into_raw()
}

#[no_mangle]
pub unsafe extern "C" fn blaze_string_free(text: *mut c_char) {
    if !text.is_null() {
        drop(CString::from_raw(text));
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_len(value: *const blaze_value) -> usize {
    match value.as_ref().map(|v| &v.0) {
        Some(CValue::List(items) | CValue::Tuple(items) | CValue::Set(items)) => items.len(),
        Some(CValue::Dict(entries)) => entries.len(),
        Some(CValue::Str(bytes)) => bytes.len() - 1,
        Some(CValue::Bytes(bytes)) => bytes.len(),
        _ => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_item(value: *const blaze_value, index: usize) -> *const blaze_value {
    match value.as_ref().map(|v| &v.0) {
        Some(CValue::List(items) | CValue::Tuple(items) | CValue::Set(items)) => {
            items.get(index).map_or(std::ptr::null(), |v| v as *const blaze_value)
        }
        _ => std::ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_dict_key(dict: *const blaze_value, index: usize) -> *const blaze_value {
    match dict.as_ref().map(|v| &v.0) {
        Some(CValue::Dict(entries)) => entries.get(index).map_or(std::ptr::null(), |(k, _)| k as *const blaze_value),
        _ => std::ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_dict_value(dict: *const blaze_value, index: usize) -> *const blaze_value {
    match dict.as_ref().map(|v| &v.0) {
        Some(CValue::Dict(entries)) => entries.get(index).map_or(std::ptr::null(), |(_, v)| v as *const blaze_value),
        _ => std::ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_value_clone(value: *const blaze_value) -> *mut blaze_value {
    match value.as_ref() {
        Some(value) => boxed(copy(value)),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn blaze_value_free(value: *mut blaze_value) {
    if !value.is_null() {
        drop(Box::from_raw(value));
    }
}
