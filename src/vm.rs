use std::collections::HashMap;
use crate::fxhash::FastMap;
use crate::compiler::MethodKind;
use crate::compiler::FunctionSignature;
use crate::instructions::{format_value, Args, Instruction, IntOp, IterState, Key, MatchOp, MethodEntry, Value};
use num_bigint::BigInt;
use crate::compiler::CompiledProgram;
use std::cell::RefCell;
use std::rc::Rc;

/// Record the main script's source and file in the current isolate, for
/// `thread.spawn` to recompile and tracebacks to quote. Called before the VM
/// that runs it is built, which then adopts that isolate.
pub fn set_main_source(code: &str, file: &str) {
    crate::instructions::with_isolate(|isolate| {
        *isolate.main_source.borrow_mut() = Some((Rc::from(code), Rc::from(file)));
    });
}

pub struct Frame {
    pub pc: usize,
    /// Where this frame's locals begin on the operand stack. A running frame's
    /// locals -- indexed by the slot the resolver assigned at compile time --
    /// are `VM::stack[base..base + locals]`, and its operands sit above them,
    /// as in CPython: a call's arguments are already in place as the callee's
    /// first slots, so entering a function allocates nothing and moves
    /// nothing, and a return truncates the stack back to `base`. A suspended
    /// generator's frame is detached, and then `base` is relative to the
    /// generator's own saved slice of the stack (`GenState::stack`), whose first
    /// `locals` values are its locals. See `VM::local`, `enter_frame`.
    pub base: usize,
    /// How many locals the frame has: none for the module-level frame, whose
    /// bindings are globals.
    pub locals: usize,
    /// Locals that a nested function closes over, kept in shared cells so the
    /// closure and this frame see each other's writes.
    /// `FastMap` rather than `HashMap`: every call builds one, and the
    /// default hasher's constructor reads a thread-local per call.
    pub cells: FastMap<u16, Rc<RefCell<Value>>>,
    /// Cells this frame captured from its defining scope.
    pub captured: Vec<Rc<RefCell<Value>>>,
    /// Shared, not owned: a frame is built on every call, and a `String` here
    /// cost an allocation per call just to name the frame in a traceback.
    pub func_name: Option<Rc<str>>,
    /// Set for constructor calls: `init`'s own return value is thrown away so
    /// that the freshly built object, already beneath it, is the result.
    pub discard_return: bool,
}

/// Why `VM::run_fast` handed back.
enum Fast<'c> {
    /// This instruction needs the general dispatch.
    Slow(&'c Instruction),
    /// Past the end of the code this run holds.
    End,
    /// The periodic checks are due.
    Checks,
}

/// See `VM::native_sites`: a receiver kind, and the method it reached.
type NativeSite = (u8, Option<&'static crate::instructions::NativeVmDef>);

/// One attribute instruction's inline cache: the class it last saw, and what
/// looking the attribute up as a method found for that class.
type SiteEntry = (Rc<str>, Option<Rc<MethodEntry>>);

/// See `VM::instance_template`.
struct InstanceTemplate {
    /// Shared by every instance, rather than a copy of the name per object.
    name: Rc<str>,
    fields: Vec<(Key, Value)>,
    /// The class's `init`, resolved once: constructing an object then needs
    /// no method lookup and no signature lookup.
    init: Option<Rc<MethodEntry>>,
}

/// One class's cached method lookups: method name to the mangled name and
/// start of the method that answers it, or `None` for a method it lacks.
type MethodsOfClass = FastMap<String, Option<Rc<MethodEntry>>>;

/// Which file a run of instructions was compiled from, so a traceback can name
/// it. The main script needs no entry; it falls back to `GLOBAL_FILE`.
#[derive(Clone)]
struct SourceRegion {
    pcs: std::ops::Range<usize>,
    file: Rc<str>,
    code: Rc<str>,
}

pub struct VM {
    pub stack: Vec<Value>,
    /// The running frame's `Frame::base`, kept here so that reading a local
    /// is one addition, not a walk to the last frame first. **Every change to
    /// `frames` must be followed by `sync_base`**; `fast_local` checks the two
    /// agree in debug builds, which the test suite runs, so a missed one fails
    /// the tests instead of reading the wrong local.
    pub(crate) frame_base: usize,
    pub frames: Vec<Frame>,
    pub functions: FastMap<String, usize>,
    /// Behind an `Rc`, because every call needs its callee's signature and
    /// cloning one deep-copied its parameter names and defaults per call.
    pub function_params: FastMap<String, Rc<crate::compiler::FunctionSignature>>,
    /// (frame_depth, stack_depth, catch_pc, finally_pc)
    pub try_handlers: Vec<crate::instructions::TryHandler>,
    /// Value carried by a `throw`, or by an error being re-raised out of a
    /// `finally`. The Rust error channel is a String, so the value travels here.
    pub(crate) pending_error: Option<Value>,
    pub globals: FastMap<String, Value>,
    /// Shared, so the dispatch loop can hold the code while it runs an
    /// instruction *by reference*. Cloning each instruction before running it
    /// (to free `self` for the instruction's own work) allocated a fresh
    /// `String` for every `LoadGlobal` and `GetProperty`, every time. An import
    /// appends through `Rc::make_mut`, which copies the vector once if the loop
    /// is holding it — once per import, not once per instruction.
    pub instructions: Rc<Vec<Instruction>>,
    pub instruction_spans: Vec<std::ops::Range<usize>>,
    /// Resolved module path -> module dict, so a repeated import is free.
    module_cache: HashMap<String, Value>,
    /// Modules currently being loaded, used to detect circular imports.
    loading_modules: Vec<String>,
    /// Mangled method name -> `@property`/`@staticmethod`/`@classmethod`. Absent
    /// means an ordinary method.
    method_kinds: HashMap<String, crate::compiler::MethodKind>,
    /// Registered-dict count at which the next collection runs.
    next_gc: usize,
    /// Set by `Instruction::Yield`: the value handed out, and the frame lifted off
    /// the stack. Read by `resume_generator`, which is the only thing that can put
    /// them anywhere. A pair of fields rather than a return channel because the
    /// dispatch loop's signature has to stay `Result<(), String>`.
    yielded: Option<Value>,
    suspended: Option<Frame>,
    /// How many `call_value` re-entries are currently active.
    ///
    /// Blaze frames live on the heap, so ordinary recursion costs no Rust stack.
    /// A builtin calling back into the VM does, though — each nesting level adds
    /// a `run_until` frame — so this is capped rather than left to overflow the
    /// real stack, which would abort the process instead of raising.
    native_depth: usize,
    /// An error to raise *instead of* the next instruction, used by `throw()` and
    /// `close()` to resume a generator into a raise rather than into its code.
    ///
    /// A field rather than a parameter because the alternative is a second entry
    /// point into the dispatch loop: the unwinding logic — find a handler, respect
    /// `base_depth`, build the traceback — has to be the same either way, and a
    /// copy of it would drift.
    throwing: Option<String>,
    /// The tasks of the `aio.run` currently executing, if any.
    ///
    /// Lives here rather than inside `run` because `aio.spawn` is an ordinary
    /// builtin, reached from arbitrary Blaze code, and has to add to the loop
    /// that is driving it. `None` means no loop is running, which is what makes
    /// `spawn` outside one an error rather than a silent no-op.
    pub scheduler: Option<crate::aio::Scheduler>,
    /// Values builtins have rooted for the duration of the current instruction;
    /// see [`VM::root`].
    native_roots: Vec<Value>,
    /// The files imported modules' instructions came from. Spans are byte
    /// offsets into *their* source, not the main script's — reading them
    /// against the main script named the wrong file and quoted the wrong line.
    sources: Vec<SourceRegion>,
    /// Addresses of imported modules' namespace dicts, which alone among dicts
    /// accept attribute assignment. Each is held by `module_cache` for the whole
    /// run, so an address cannot be reused by another dict.
    module_namespaces: std::collections::HashSet<usize>,
    /// Each imported module's namespace by module name, so a module-qualified
    /// name (`sub.Shape`) can be resolved to what the module bound there.
    modules_by_name: HashMap<String, Value>,
    /// `find_method`'s answers, by class then method name. Method lookup walks
    /// the MRO and builds a `Class.method` string per step; on object-heavy code
    /// that was a fifth of all time. See `invalidate_class_caches` for when it
    /// is cleared.
    method_cache: RefCell<FastMap<String, MethodsOfClass>>,
    /// Per-instruction inline caches for attribute access, indexed by the
    /// instruction's position: see `method_entry_at`. Cleared with the other
    /// class caches.
    site_cache: RefCell<Vec<Option<SiteEntry>>>,
    /// `obj.name(..)` on a built-in value: per instruction, the receiver kind
    /// last seen (`builtin_kind`) and the method that answered for it -- or
    /// `None` when the call is not a plain built-in one. A built-in type's
    /// methods never change, so nothing ever invalidates it; it spares a
    /// linear search of the method table (47 names for `str`) on every call.
    native_sites: RefCell<Vec<Option<NativeSite>>>,
    /// `mro`'s answers. C3 linearization allocates on every call.
    mro_cache: RefCell<FastMap<String, Rc<Vec<String>>>>,
    /// Each class's seeded fields, base-first, once `check_bases` has passed
    /// for it. Building it walks the MRO and hashes every field name, which
    /// cost a fifth of the time of a loop that constructs objects. Cleared
    /// with the other class caches.
    instance_templates: RefCell<FastMap<String, Rc<InstanceTemplate>>>,
    /// This interpreter's heap registries, hash rules, RNG, and main source;
    /// installed as the thread's current isolate whenever it runs.
    pub(crate) isolate: Rc<crate::instructions::Isolate>,
    /// Functions an embedder registered (`embed::Engine::register`), reached
    /// by index from the global each is bound to.
    pub(crate) host_functions: Vec<Rc<crate::embed::HostFunction>>,
    /// Set when a run broke a sandbox limit. Every `catch` and `finally` on
    /// the way out is skipped while it is set -- a limit the script could
    /// catch would not be one -- and each entry point clears it.
    pub(crate) aborting: Option<String>,
    /// What calling each built-in type does: `int` is bound to a
    /// `Value::Type`, and its constructor lives here.
    type_ctors: FastMap<String, Value>,
}

/// Never collect below this many live dicts; below it a collection cannot pay
/// for itself.
const GC_MIN_THRESHOLD: usize = 256;

/// How a suspended generator is woken up.
pub enum Resume {
    /// The value its suspended `yield` expression evaluates to.
    Send(Value),
    /// Raise this at the suspension point instead, so the body's own `catch` and
    /// `finally` run. `gen.throw(e)` and `gen.close()` both arrive this way.
    Throw(Value),
}

/// Initialize an error instance's fields when `super.init(...)` is called on a built-in error base.
fn error_init(args: Vec<Value>) -> Result<Value, String> {
    if args.is_empty() {
        return Err("init requires receiver".to_string());
    }
    let receiver = &args[0];
    let init_args = &args[1..];
    let Value::Object(class_name, fields) = receiver else {
        return Err("init receiver must be an object".to_string());
    };
    let (message, tuple_args) = if init_args.is_empty() {
        (class_name.to_string(), Vec::new())
    } else if init_args.len() == 1 {
        let msg = match &init_args[0] {
            Value::Nil => class_name.to_string(),
            Value::Str(text) => String::from(text.clone()),
            other => crate::instructions::format_value(other, false),
        };
        (msg, init_args.to_vec())
    } else {
        let tuple = Value::Tuple(std::rc::Rc::from(init_args.to_vec().into_boxed_slice()));
        let msg = crate::instructions::format_value(&tuple, false);
        (msg, init_args.to_vec())
    };
    let mut fields = fields.borrow_mut();
    fields.insert(Key::from("message"), Value::Str(crate::text::Text::from(message)));
    fields.insert(Key::from("args"), Value::Tuple(std::rc::Rc::from(tuple_args.into_boxed_slice())));
    Ok(Value::Nil)
}

impl VM {
    /// A VM in the thread's current isolate -- the one-interpreter-per-thread
    /// case, which is every use but embedding several.
    pub fn new(program: &CompiledProgram) -> Self {
        Self::in_isolate(program, crate::instructions::current_isolate())
    }

    /// A VM with an isolate of its own, sharing no heap, hash rules, random
    /// state, or source with any other: what an embedder running several
    /// interpreters in one thread needs.
    pub fn new_isolated(program: &CompiledProgram) -> Self {
        Self::in_isolate(program, Rc::new(crate::instructions::Isolate::new()))
    }

    /// Restrict this VM's sandbox to exactly `capabilities`.
    pub fn set_capabilities(&mut self, capabilities: &[crate::sandbox::Capability]) {
        self.isolate.sandbox.set_granted(capabilities);
    }

    fn in_isolate(program: &CompiledProgram, isolate: Rc<crate::instructions::Isolate>) -> Self {
        // The builtins and globals built below are allocations of this VM's.
        let _entered = crate::instructions::enter_isolate(&isolate);
        let mut globals = FastMap::default();

        for (name, class_val) in &program.classes {
            globals.insert(name.clone(), class_val.clone());
        }
        
        globals.insert("range".to_string(), Value::NativeFunction(|args| {
            // Previously a non-int argument silently became 0 and a zero step
            // silently produced an empty range; both are now reported.
            let int_at = |i: usize| match &args[i] {
                Value::Int(n) => Ok(*n),
                Value::Bool(b) => Ok(i64::from(*b)),
                // A `Range` stores `i64` bounds and steps one by O(1) arithmetic,
                // which is what keeps `range(10_000_000)` from allocating. An
                // arbitrary-precision bound would mean giving that up, so it is
                // refused -- and refused by *saying so*, rather than reporting
                // that an integer is not an integer.
                Value::BigInt(_) => Err(format!(
                    "range() argument {} is too large: bounds must fit in 64 bits",
                    i + 1
                )),
                other => Err(format!(
                    "range() argument {} must be an integer, got {}",
                    i + 1,
                    type_name(other)
                )),
            };

            let (start, end, step) = match args.len() {
                1 => (0, int_at(0)?, 1),
                2 => (int_at(0)?, int_at(1)?, 1),
                3 => (int_at(0)?, int_at(1)?, int_at(2)?),
                _ => return Err("range() requires 1 to 3 int arguments".to_string()),
            };
            if step == 0 {
                return Err("range() step cannot be zero".to_string());
            }

            // Lazy: the values are computed on access, never stored.
            Ok(Value::Range(Rc::new((start, end, step))))
        }));

        // `print` and `str` are `NativeVm` builtins in callbacks.rs, since running
        // a user `__str__` needs the interpreter.

        // `bytes(x)` — from text (its UTF-8), from a sequence of byte values, or
        // from bytes (itself). Deliberately *not* from a single integer:
        // CPython's `bytes(5)` is five zero bytes, which reads like a conversion
        // and is a common source of confusion. Write a repeated one-byte literal instead.
        globals.insert("bytes".to_string(), Value::NativeFunction(|args| {
            let value = args.first().ok_or("bytes() requires 1 argument")?;
            match value {
                Value::Bytes(b) => Ok(Value::Bytes(b.clone())),
                Value::Str(s) => Ok(Value::Bytes(Rc::new(s.as_bytes().to_vec()))),
                Value::Int(_) => Err(
                    "bytes() does not take an integer; pass a list of byte values, or repeat a one-byte literal"
                        .to_string(),
                ),
                other => {
                    let items = try_sequence_items(other)?.ok_or_else(|| {
                        format!("bytes() requires text or a sequence, got {}", type_name(other))
                    })?;
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            Value::Int(n) if (0..=255).contains(&n) => out.push(n as u8),
                            other => {
                                return Err(format!(
                                    "bytes() needs integers in 0..255, got {}",
                                    type_name(&other)
                                ))
                            }
                        }
                    }
                    Ok(Value::Bytes(Rc::new(out)))
                }
            }
        }));

        // `bytearray(x)` - mutable array of bytes (represented as Value::new_list of byte integers)
        globals.insert("bytearray".to_string(), Value::NativeFunction(|args| {
            match args.first() {
                None => Ok(Value::new_list(Vec::new())),
                Some(Value::Int(n)) => {
                    if *n < 0 {
                        return Err("bytearray: negative count".to_string());
                    }
                    let count = usize::try_from(*n).map_err(|_| {
                        format!("MemoryError: bytearray length {} exceeds addressable memory", n)
                    })?;
                    crate::sandbox::check_collection_len(
                        count,
                        std::mem::size_of::<Value>(),
                        "bytearray",
                    )?;
                    Ok(Value::new_list(vec![Value::Int(0); count]))
                }
                Some(Value::Bytes(b)) => {
                    let items = b.iter().map(|&x| Value::Int(x as i64)).collect();
                    Ok(Value::new_list(items))
                }
                Some(Value::Str(s)) => {
                    let items = s.as_bytes().iter().map(|&x| Value::Int(x as i64)).collect();
                    Ok(Value::new_list(items))
                }
                Some(other) => {
                    let items = try_sequence_items(other)?.ok_or_else(|| {
                        format!("bytearray() requires int, text or a sequence, got {}", type_name(other))
                    })?;
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            Value::Int(n) if (0..=255).contains(&n) => out.push(Value::Int(n)),
                            other => {
                                return Err(format!(
                                    "bytearray() needs integers in 0..255, got {}",
                                    type_name(&other)
                                ))
                            }
                        }
                    }
                    Ok(Value::new_list(out))
                }
            }
        }));

        globals.insert("float".to_string(), Value::NativeFunction(|args| {
            // `float()` is 0.0, as in Python.
            let Some(first) = args.first() else {
                return Ok(Value::Float(0.0));
            };
            match first {
                Value::Float(f) => Ok(Value::Float(*f)),
                Value::Int(n) => Ok(Value::Float(*n as f64)),
                Value::BigInt(n) => {
                    use num_traits::ToPrimitive;
                    // Saturates to infinity above ~1.8e308, as a float literal
                    // that large does. CPython raises instead; the divergence is
                    // narrow and is noted in the golden case.
                    n.to_f64()
                        .map(Value::Float)
                        .ok_or_else(|| "Cannot convert to float".to_string())
                }
                Value::Bool(b) => Ok(Value::Float(if *b { 1.0 } else { 0.0 })),
                Value::Str(s) => s
                    .trim()
                    .parse::<f64>()
                    .map(Value::Float)
                    .map_err(|_| format!("Cannot convert {:?} to float", s)),
                other => Err(format!("Cannot convert {:?} to float", other)),
            }
        }));

        globals.insert("bool".to_string(), Value::NativeFunction(|args| {
            if args.len() > 1 {
                return Err(format!("TypeError: bool expected at most 1 argument, got {}", args.len()));
            }
            // `bool()` is false, as in Python.
            Ok(Value::Bool(args.first().is_some_and(is_truthy)))
        }));

        // `len(x)` compiles straight to Instruction::Len, but `x.len()` goes
        // through a normal call, so the function has to exist as a value too.
        globals.insert("len".to_string(), Value::NativeFunction(|args| {
            if args.len() != 1 {
                return Err(format!("TypeError: len() takes exactly 1 argument ({} given)", args.len()));
            }
            match &args[0] {
                Value::Str(s) => Ok(Value::Int(s.char_count() as i64)),
                Value::Bytes(b) => Ok(Value::Int(b.len() as i64)),
                Value::List(l) => Ok(Value::Int(l.borrow().len() as i64)),
                Value::Tuple(t) => Ok(Value::Int(t.len() as i64)),
                Value::Set(set) => Ok(Value::Int(set.borrow().len() as i64)),
                Value::Range(r) => {
                    Ok(Value::Int(crate::instructions::range_len(r.0, r.1, r.2) as i64))
                }
                Value::Dict(d) => Ok(Value::Int(d.borrow().len() as i64)),
                other => Err(format!("TypeError: object of type '{}' has no len()", type_name(other))),
            }
        }));

        globals.insert("input".to_string(), Value::NativeFunction(|args| {
            use std::io::{self, Write};
            crate::sandbox::require(crate::sandbox::Capability::Stdin, "input()")?;
            if let Some(Value::Str(prompt)) = args.first() {
                crate::instructions::with_isolate(|isolate| isolate.sandbox.write_output(prompt));
                io::stdout().flush().map_err(|e| e.to_string())?;
            }
            // End of input is EOFError, as in Python; returning "" (as this
            // once did) made every read loop spin for ever.
            let line = crate::instructions::with_isolate(|isolate| isolate.sandbox.read_line())?;
            let Some(mut input) = line else {
                return Err("EOFError: EOF when reading a line".to_string());
            };
            // Only the line ending goes, as in Python: leading and trailing
            // spaces are part of what the user typed.
            if input.ends_with('\n') {
                input.pop();
                if input.ends_with('\r') {
                    input.pop();
                }
            }
            Ok(Value::Str(crate::text::Text::from(input)))
        }));

        globals.insert("int".to_string(), Value::NativeFunction(|args| {
            // `int("ff", 16)`, `int("0b101", 0)`: a string in a given base.
            if let (Some(Value::Str(text)), Some(base)) = (args.first(), args.get(1)) {
                let base = match base {
                    Value::Int(b) if *b == 0 || (2..=36).contains(b) => *b as u32,
                    _ => return Err("int() base must be >= 2 and <= 36, or 0".to_string()),
                };
                return parse_int_in_base(text, base).map(Value::integer).ok_or_else(|| {
                    format!("invalid literal for int() with base {}: {:?}", base, text)
                });
            }
            // `int()` is 0, as in Python -- which is what makes
            // `defaultdict(int)` count from zero.
            let Some(first) = args.first() else {
                return Ok(Value::Int(0));
            };
            match first {
                Value::Int(n) => Ok(Value::Int(*n)),
                Value::BigInt(n) => Ok(Value::BigInt(n.clone())),
                // Truncates towards zero, as in Python -- and exactly, however
                // large the float is. `as i64` would saturate at `i64::MAX`.
                Value::Float(f) => {
                    use num_traits::FromPrimitive;
                    if !f.is_finite() {
                        return Err(format!("Cannot convert {} to int", f));
                    }
                    num_bigint::BigInt::from_f64(f.trunc())
                        .map(Value::integer)
                        .ok_or_else(|| format!("Cannot convert {} to int", f))
                }
                Value::Bool(b) => Ok(Value::Int(if *b { 1 } else { 0 })),
                // Reporting the failure beats silently yielding 0. Parsed at
                // arbitrary precision, so a literal too long for an `i64` is a
                // number rather than an error.
                Value::Str(s) => {
                    let text = s.trim();
                    match text.parse::<i64>() {
                        Ok(n) => Ok(Value::Int(n)),
                        Err(_) => text
                            .parse::<num_bigint::BigInt>()
                            .map(Value::integer)
                            .map_err(|_| format!("invalid literal for int() with base 10: {:?}", s)),
                    }
                }
                other => Err(format!("Cannot convert {:?} to int", other)),
            }
        }));

        // `list`, `tuple`, `set`, `sum`, `min`, `max`, and `sorted` live in
        // `callbacks.rs`: each needs every element of its argument, and "every
        // element" means the iterator protocol, which needs the VM.

        // `min`, `max`, and `sorted` live in `callbacks.rs`: each takes a `key`
        // function, which a plain `NativeFunction` has no way to call.

        // A character's Unicode code point, and back. The pair is what lets
        // string handling be written in Blaze at all -- `urllib`'s percent
        // encoding has to see the UTF-8 of a character to encode it.
        globals.insert("ord".to_string(), Value::NativeFunction(|args| {
            if args.len() != 1 {
                return Err(format!("TypeError: ord() takes exactly 1 argument ({} given)", args.len()));
            }
            let Some(Value::Str(text)) = args.first() else {
                return Err("ord() expects a string".to_string());
            };
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(Value::Int(c as i64)),
                _ => Err(format!(
                    "ord() expects a single character, got {} of them",
                    text.chars().count()
                )),
            }
        }));

        globals.insert("chr".to_string(), Value::NativeFunction(|args| {
            if args.len() != 1 {
                return Err(format!("TypeError: chr() takes exactly 1 argument ({} given)", args.len()));
            }
            let code = match args.first() {
                Some(Value::Int(n)) => *n,
                Some(Value::Bool(b)) => i64::from(*b),
                _ => return Err("chr() expects an integer".to_string()),
            };
            u32::try_from(code)
                .ok()
                .and_then(char::from_u32)
                .map(|c| Value::Str(crate::text::Text::from(c.to_string())))
                .ok_or_else(|| format!("chr() argument is not a Unicode code point: {}", code))
        }));

        // Radix rendering, spelled as Python spells it: prefixed, and negative
        // numbers carry the sign in front of the prefix (`-0xff`).
        fn radix(args: &[Value], prefix: &str, base: u32, who: &str) -> Result<Value, String> {
            let value = match args.first() {
                Some(Value::Int(n)) => num_bigint::BigInt::from(*n),
                Some(Value::Bool(b)) => num_bigint::BigInt::from(i64::from(*b)),
                Some(Value::BigInt(n)) => (**n).clone(),
                _ => return Err(format!("{}() expects an integer", who)),
            };
            let negative = value.sign() == num_bigint::Sign::Minus;
            let digits = value.magnitude().to_str_radix(base);
            Ok(Value::Str(crate::text::Text::from(format!(
                "{}{}{}",
                if negative { "-" } else { "" },
                prefix,
                digits
            ))))
        }

        globals.insert("hex".to_string(), Value::NativeFunction(|args| {
            radix(&args, "0x", 16, "hex")
        }));
        globals.insert("bin".to_string(), Value::NativeFunction(|args| {
            radix(&args, "0b", 2, "bin")
        }));
        globals.insert("oct".to_string(), Value::NativeFunction(|args| {
            radix(&args, "0o", 8, "oct")
        }));

        globals.insert("abs".to_string(), Value::NativeFunction(|args| {
            match args.first().ok_or("abs() requires 1 argument")? {
                // `abs(i64::MIN)` is the one case that does not fit, so it
                // promotes rather than failing.
                Value::Int(n) => Ok(match n.checked_abs() {
                    Some(m) => Value::Int(m),
                    None => Value::integer(-num_bigint::BigInt::from(*n)),
                }),
                Value::Bool(b) => Ok(Value::Int(i64::from(*b))),
                Value::BigInt(n) => {
                    use num_traits::Signed;
                    Ok(Value::integer(n.abs()))
                }
                Value::Float(f) => Ok(Value::Float(f.abs())),
                other => Err(format!("abs() expects a number, got {:?}", other)),
            }
        }));

        // `round(x)` and `round(x, digits)`.
        //
        // Follows CPython on the two things about it that surprise people, since
        // a language whose corpus is diffed against CPython cannot afford a third
        // rounding rule: a half rounds to **even** (`round(0.5)` is 0, not 1), and
        // one argument returns an *int* while two return a float.
        static ROUND_DEF: crate::instructions::NativeVmDef = crate::instructions::NativeVmDef {
            name: "round",
            params: &["number", "ndigits"],
            func: |_, args| {
                let value = match args.first().ok_or("round() requires 1 argument")? {
                    // An integer is already round, at any precision.
                    Value::Int(n) => return Ok(Value::Int(*n)),
                    Value::BigInt(n) => return Ok(Value::BigInt(n.clone())),
                    Value::Bool(b) => return Ok(Value::Int(i64::from(*b))),
                    Value::Float(f) => *f,
                    Value::Nil => return Err("round() requires 1 argument".to_string()),
                    other => return Err(format!("round() expects a number, got {:?}", other)),
                };
                let digits = match args.get(1) {
                    None | Some(Value::Nil) => None,
                    Some(Value::Int(n)) => Some(*n),
                    Some(Value::Bool(b)) => Some(i64::from(*b)),
                    Some(other) => {
                        return Err(format!("round() digits must be an integer, got {:?}", other))
                    }
                };

                // `f64::round_ties_even` is exactly Python's rule; `f64::round` is
                // half-away-from-zero and would disagree on every .5.
                let Some(digits) = digits else {
                    if !value.is_finite() {
                        return Err(format!("cannot convert {} to an integer", value));
                    }
                    // Converted through a `BigInt` for the same reason `int()` is:
                    // `as i64` saturates, and `Value::integer` demotes whatever fits,
                    // so the "a BigInt never holds a small value" invariant holds.
                    use num_traits::FromPrimitive;
                    return num_bigint::BigInt::from_f64(value.round_ties_even())
                        .map(Value::integer)
                        .ok_or_else(|| format!("cannot convert {} to an integer", value));
                };

                if !value.is_finite() {
                    return Ok(Value::Float(value));
                }

                // Round on the *decimal* rendering, not by scaling.
                //
                // Scaling looks equivalent and is not: `2.675 * 100.0` rounds up to
                // exactly 267.5, and rounding that gives 2.68 -- where CPython says
                // 2.67, because the stored value is 2.67499999999999982. Rust's
                // `{:.n}` formats the exact binary value, which is the same thing
                // CPython's `_Py_dg_dtoa` does, so the two agree digit for digit.
                if digits >= 0 {
                    // Past 17 significant digits every f64 is already exact, and the
                    // formatter would just emit zeros.
                    if digits > 323 {
                        return Ok(Value::Float(value));
                    }
                    let text = format!("{:.*}", digits as usize, value);
                    return Ok(Value::Float(text.parse::<f64>().unwrap_or(value)));
                }

                // Negative digits round to tens, hundreds, ... There is no decimal
                // rendering to lean on, so this is the scaled form -- which is what
                // CPython falls back to as well.
                if digits < -323 {
                    return Ok(Value::Float(0.0 * value.signum()));
                }
                let scale = 10f64.powi(-digits as i32);
                let scaled = value / scale;
                if !scaled.is_finite() {
                    return Ok(Value::Float(value));
                }
                Ok(Value::Float(scaled.round_ties_even() * scale))
            },
        };
        globals.insert("round".to_string(), Value::NativeVm(&ROUND_DEF, None));

        // Every method of `str`, `list`, and `dict` -- the CPython surface --
        // is registered here as a free function too, so `upper(s)` and
        // `s.upper()` stay two spellings of one implementation.
        crate::builtins::install(&mut globals);

        // After `builtins::install`, because the callback-capable `sorted`,
        // `min`, `max`, and `sort` replace the plain versions registered above
        // and below rather than sitting alongside them.
        crate::callbacks::install(&mut globals);
        // `a..b` calls `range` under a name no program can rebind.
        if let Some(range) = globals.get("range").cloned() {
            globals.insert(crate::parser::RANGE_BUILTIN.to_string(), range);
        }
        // Likewise what `(*a, b)`, `{*a}`, and `{**d}` build with.
        globals.insert(crate::parser::TUPLE_BUILTIN.to_string(), Value::NativeVm(&crate::callbacks::TUPLE, None));
        globals.insert(crate::parser::SET_BUILTIN.to_string(), Value::NativeVm(&crate::callbacks::SET, None));
        globals.insert(crate::parser::CHAIN_BUILTIN.to_string(), Value::NativeVm(&crate::callbacks::CHAIN, None));
        globals.insert(crate::parser::LIST_BUILTIN.to_string(), Value::NativeVm(&crate::callbacks::LIST, None));
        globals.insert(crate::parser::DICT_BUILTIN.to_string(), Value::NativeVm(&crate::callbacks::DICT, None));
        globals.insert(crate::parser::DICT_MERGE.to_string(), Value::NativeVm(&crate::callbacks::DICT_MERGE, None));

        // A constructor per built-in error type, so `throw ValueError("bad")`
        // reads the way it does in Python. Each builds exactly what the VM
        // raises internally — `Object("Error", { kind, message })` — which is
        // what makes a thrown one and a raised one indistinguishable to
        // `catch e (ValueError)` and to `e.kind` alike.
        macro_rules! error_ctor {
            ($name:literal) => {
                globals.insert(
                    $name.to_string(),
                    Value::NativeFunction(|args| {
                        let (message, tuple_args) = if args.is_empty() {
                            ($name.to_string(), Vec::new())
                        } else if args.len() == 1 {
                            let msg = match &args[0] {
                                Value::Nil => $name.to_string(),
                                Value::Str(text) => String::from(text.clone()),
                                other => crate::instructions::format_value(other, false),
                            };
                            (msg, args)
                        } else {
                            let tuple = Value::Tuple(std::rc::Rc::from(args.clone().into_boxed_slice()));
                            let msg = crate::instructions::format_value(&tuple, false);
                            (msg, args)
                        };
                        Ok(typed_error_with_args($name, &message, tuple_args))
                    }),
                );
            };
        }
        error_ctor!("BaseException");
        error_ctor!("Exception");
        error_ctor!("Error");
        error_ctor!("TypeError");
        error_ctor!("ValueError");
        error_ctor!("NameError");
        error_ctor!("AttributeError");
        error_ctor!("AssertionError");
        error_ctor!("IOError");
        error_ctor!("OSError");
        error_ctor!("FileNotFoundError");
        error_ctor!("FileExistsError");
        error_ctor!("PermissionError");
        error_ctor!("IsADirectoryError");
        error_ctor!("TimeoutError");
        error_ctor!("RecursionError");
        error_ctor!("MemoryError");
        error_ctor!("KeyboardInterrupt");
        error_ctor!("SystemExit");
        error_ctor!("RuntimeError");
        error_ctor!("LookupError");
        error_ctor!("IndexError");
        error_ctor!("KeyError");
        error_ctor!("ArithmeticError");
        error_ctor!("ZeroDivisionError");
        error_ctor!("OverflowError");
        error_ctor!("StopIteration");
        error_ctor!("GeneratorExit");
        error_ctor!("EOFError");
        error_ctor!("NotImplementedError");
        error_ctor!("UnicodeError");
        error_ctor!("UnicodeDecodeError");
        error_ctor!("UnicodeEncodeError");

        // `open` returns a file object; see files.rs. The free `read`,
        // `write`, and `close` are its methods, taking the file first.
        globals.insert("open".to_string(), Value::NativeVm(&crate::files::OPEN_DEF, None));
        for name in ["read", "write", "close"] {
            if let Some(def) = crate::files::method_for(name) {
                globals.insert(name.to_string(), Value::NativeVm(def, None));
            }
        }



        // A user's own `def` beats a builtin of the same name.
        //
        // `LoadGlobal` looks in `globals` before the function table, so a
        // builtin would otherwise shadow the user's definition -- and since the
        // builtins now include every method of str/list/dict/set, that means
        // ordinary names like `add`, `count`, `index`, `update`, and `remove`.
        // A script defining `def add(a, b)` got the *set* `add` instead, which
        // is how this was found. Dropping the shadowed builtins here keeps a
        // later `add = 3` assignment working too, since that just writes to
        // `globals` as before.
        // A top-level `def` binds a function object in the globals, as in
        // Python: loading `f` is one lookup and calling it none, since the
        // object carries its entry point and signature. Methods ("Class.m")
        // and nested functions ("inner#0") are reached other ways.
        for (name, start) in &program.functions {
            if !name.contains('.') && !name.contains('#') {
                if let Some(sig) = program.function_params.get(name) {
                    let function = crate::instructions::FunctionRef::new(name, *start, Rc::new(sig.clone()));
                    globals.insert(name.clone(), Value::Function(function));
                }
            }
        }

        // `int`, `str`, `list`, ... are types, not functions: `type(3) == int`
        // and `print(int)` say so. Each keeps its constructor for calls. One a
        // user `def` replaced (removed just above) stays replaced.
        let mut type_ctors = FastMap::default();
        for name in TYPE_CONSTRUCTORS {
            if let Some(ctor) = globals.remove(*name) {
                type_ctors.insert(name.to_string(), ctor);
                globals.insert(name.to_string(), Value::Type(Rc::from(*name)));
            }
        }

        let vm = Self {
            stack: Vec::new(),
            frame_base: 0,
            // The module-level frame holds no slots; its bindings are globals.
            frames: vec![Frame {
                pc: 0,
                base: 0,
                locals: 0,
                cells: FastMap::default(),
                captured: Vec::new(),
                func_name: Some(Rc::from("<main>")),
                discard_return: false,
            }],
            functions: program.functions.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            function_params: program
                .function_params
                .iter()
                .map(|(name, sig)| (name.clone(), Rc::new(sig.clone())))
                .collect(),
            try_handlers: Vec::new(),
            throwing: None,
            scheduler: None,
            native_roots: Vec::new(),
            sources: Vec::new(),
            module_namespaces: std::collections::HashSet::new(),
            modules_by_name: HashMap::new(),
            method_cache: RefCell::new(FastMap::default()),
            site_cache: RefCell::new(Vec::new()),
            native_sites: RefCell::new(Vec::new()),
            mro_cache: RefCell::new(FastMap::default()),
            instance_templates: RefCell::new(FastMap::default()),
            isolate,
            host_functions: Vec::new(),
            aborting: None,
            type_ctors,
            pending_error: None,
            native_depth: 0,
            method_kinds: program.method_kinds.clone(),
            yielded: None,
            suspended: None,
            globals,
            instructions: Rc::new(program.instructions.clone()),
            instruction_spans: program.instruction_spans.clone(),
            module_cache: HashMap::new(),
            next_gc: GC_MIN_THRESHOLD,
            loading_modules: Vec::new(),
        };
        vm.refresh_hash_rules();
        vm
    }

    pub fn run(&mut self) -> Result<(), String> {
        self.run_until(0)
    }

    /// `template % values`, Python's printf-style formatting. Each conversion
    /// is translated into the format-spec mini-language and rendered by the
    /// same engine as f-strings and `format()`, so the three cannot drift.
    ///
    /// `values` is a tuple of arguments, a dict for `%(name)s`, or a single
    /// value; `%%` is a literal percent sign. Too few or too many arguments
    /// are a `TypeError`, with CPython's wording.
    fn percent_format(&mut self, template: &str, values: Value) -> Result<String, String> {
        let mapping = match &values {
            Value::Dict(d) => Some(Rc::clone(d)),
            _ => None,
        };
        let mut positional = match values {
            Value::Tuple(items) => items.to_vec(),
            other => vec![other],
        }
        .into_iter();
        let type_error = |vm: &mut VM, message: &str| {
            vm.pending_error = Some(typed_error("TypeError", message));
            message.to_string()
        };

        let mut out = String::new();
        let mut chars = template.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            if chars.peek() == Some(&'%') {
                chars.next();
                out.push('%');
                continue;
            }
            // %(name)
            let mut key = None;
            if chars.peek() == Some(&'(') {
                chars.next();
                let name: String = chars.by_ref().take_while(|&c| c != ')').collect();
                key = Some(name);
            }
            let mut flags = String::new();
            while let Some(&f) = chars.peek() {
                if "-+ #0".contains(f) {
                    flags.push(f);
                    chars.next();
                } else {
                    break;
                }
            }
            let mut width = String::new();
            while let Some(&d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                width.push(d);
                chars.next();
            }
            let mut precision = None;
            if chars.peek() == Some(&'.') {
                chars.next();
                let mut p = String::new();
                while let Some(&d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    p.push(d);
                    chars.next();
                }
                precision = Some(p);
            }
            let Some(kind) = chars.next() else {
                return Err(type_error(self, "incomplete format"));
            };

            let value = match &key {
                Some(name) => {
                    let Some(map) = &mapping else {
                        return Err(type_error(self, "format requires a mapping"));
                    };
                    let found = map.borrow().get(&Key::from(name.as_str())).cloned();
                    found.ok_or_else(|| format!("Key not found: {:?}", name))?
                }
                None => match positional.next() {
                    Some(v) => v,
                    None => {
                        return Err(type_error(self, "not enough arguments for format string"))
                    }
                },
            };

            // The spec: [fill-and-align][sign][#][0][width][.precision][type].
            let numeric = !matches!(kind, 's' | 'r' | 'a' | 'c');
            let mut spec = String::new();
            if flags.contains('-') {
                spec.push('<');
            }
            if numeric {
                if flags.contains('+') {
                    spec.push('+');
                } else if flags.contains(' ') {
                    spec.push(' ');
                }
                if flags.contains('#') {
                    spec.push('#');
                }
                if flags.contains('0') && !flags.contains('-') {
                    spec.push('0');
                }
            } else if !flags.contains('-') && !width.is_empty() {
                // Text is right-aligned by `%`, left by format specs.
                spec.push('>');
            }
            spec.push_str(&width);
            if let Some(p) = &precision {
                spec.push('.');
                spec.push_str(if p.is_empty() { "0" } else { p });
            }
            let (value, kind) = match kind {
                's' => (Value::Str(crate::text::Text::from(self.render(&value, false)?)), None),
                'r' | 'a' => (Value::Str(crate::text::Text::from(self.render(&value, true)?)), None),
                // `%d` truncates a float, as in Python.
                'd' | 'i' | 'u' => {
                    let as_int = match value {
                        Value::Float(f) if f.is_finite() => {
                            use num_traits::FromPrimitive;
                            Value::integer(BigInt::from_f64(f.trunc()).unwrap_or_default())
                        }
                        other => other,
                    };
                    (as_int, Some('d'))
                }
                // `%c` takes a one-character string as itself.
                'c' if matches!(value, Value::Str(_)) => (value, None),
                'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'x' | 'X' | 'o' | 'c' => (value, Some(kind)),
                other => {
                    let message = format!("unsupported format character '{}'", other);
                    self.pending_error = Some(typed_error("ValueError", &message));
                    return Err(message);
                }
            };
            if let Some(kind) = kind {
                spec.push(kind);
            }
            let text = self.render(&value, false)?;
            out.push_str(&crate::format_spec::format_value_with(&value, &spec, &text)?);
        }
        if mapping.is_none() && positional.next().is_some() {
            return Err(type_error(self, "not all arguments converted during string formatting"));
        }
        Ok(out)
    }

    /// `obj.prop = value`: a property's setter if it has one, otherwise the
    /// field. The whole of `SetProperty`, shared with `setattr`.
    pub(crate) fn set_attribute(&mut self, obj: Value, prop: &str, value: Value) -> Result<(), String> {
        self.set_attribute_at(obj, &crate::text::Text::from(prop), value, None)
    }

    /// `set_attribute`, from the instruction at `site`, whose inline cache
    /// answers the property check without a lookup; see `method_entry_at`.
    fn set_attribute_at(
        &mut self,
        obj: Value,
        prop: &crate::text::Text,
        value: Value,
        site: Option<usize>,
    ) -> Result<(), String> {
        match obj {
            Value::Object(ref class_name, ref d) => {
                // A property is looked up before the field
                // store, and this ordering is not optional:
                // `GetProperty` checks fields *first*, so
                // writing a field named like a property would
                // shadow the getter permanently.
                let is_property = self
                    .method_entry_at(site, class_name, prop)
                    .is_some_and(|entry| entry.kind == Some(MethodKind::Property));
                if is_property {
                    let setter_name = format!(
                        "{}{}",
                        prop,
                        crate::compiler::SETTER_SUFFIX
                    );
                    if self.find_method(class_name, &setter_name).is_none() {
                        return Err(format!(
                            "Cannot set '{}': property of '{}' has no setter",
                            prop, class_name
                        ));
                    }
                    let receiver = obj.clone();
                    self.call_dunder_value(
                        &receiver,
                        &setter_name,
                        vec![value],
                    )?;
                } else {
                    // Overwriting an existing field is the
                    // common case, and needs no new key.
                    let mut fields = d.borrow_mut();
                    match fields.get_str_mut(prop) {
                        Some(slot) => *slot = value,
                        None => {
                            fields.insert(Key::Str(prop.clone()), value);
                        }
                    }
                }
            }
            // `C.count = 1` writes the class's own attribute -- never a base's,
            // as in Python -- and changes what later instances are seeded with,
            // so the cached templates go.
            Value::Class(ref class) => {
                {
                    let mut fields = class.fields.borrow_mut();
                    match fields.iter_mut().find(|(name, _)| name == prop) {
                        Some(slot) => slot.1 = value,
                        None => fields.push((prop.to_string(), value)),
                    }
                }
                self.instance_templates.borrow_mut().clear();
            }
            // `module.name = value`, as Python allows. Only
            // for a module's namespace: on an ordinary dict
            // it stays an error, as `d.x = 1` is in Python.
            Value::Dict(ref d)
                if self.module_namespaces.contains(&(Rc::as_ptr(d) as usize)) =>
            {
                d.borrow_mut().insert(Key::from(prop.as_str()), value);
            }
            _ => return Err("Cannot set property on non-object".to_string()),
        }
        Ok(())
    }

    /// `obj.prop` as a value; see `push_attribute`.
    pub(crate) fn get_attribute(&mut self, obj: Value, prop: &String) -> Result<Value, String> {
        self.push_attribute(obj, prop)?;
        self.stack.pop().ok_or_else(|| "Stack underflow".to_string())
    }

    /// Push `obj.prop`: a field, a method bound to its receiver, a property's
    /// value, or a built-in type's method. The whole of `GetProperty`, kept
    /// here so `getattr` reaches an attribute by exactly the same rules as
    /// writing it out does -- including running a `@property`.
    fn push_attribute(&mut self, obj: Value, prop: &String) -> Result<(), String> {
        self.push_attribute_at(obj, prop, None)
    }

    /// `push_attribute`, from the instruction at `site`; see `method_entry_at`.
    fn push_attribute_at(&mut self, obj: Value, prop: &String, site: Option<usize>) -> Result<(), String> {
        // Field names and string dict keys are the same shape, so one
        // lookup by name serves both, with no allocation.
        // Builtin method call: `xs.append`, `s.upper`, and so on.
        // Dict keys win over methods so data access is never shadowed.
        let is_dict_key = matches!(&obj, Value::Dict(d) if d.borrow().contains_str(prop));
        if !is_dict_key {
            // A method of a primitive type resolves straight to
            // its implementation, so shadowing the free function
            // of the same name cannot break the method call.
            // A method that may take a callback comes first, so
            // `xs.sort(key=f)` finds the re-entrant version.
            if let Some(def) = crate::callbacks::method_for(&obj, prop) {
                self.stack.push(Value::NativeVm(def, Some(Rc::new(obj))));
                return Ok(());
            }
            if let Some((_, def)) =
                crate::builtins::method_for(&obj, prop)
            {
                self.stack.push(Value::NativeVm(def, Some(Rc::new(obj))));
                return Ok(());
            }
            // The generic helpers are still ordinary globals.
            if let Some(method) = builtin_method_for(&obj, prop) {
                let found = match self.globals.get(method) {
                    Some(Value::Type(name)) => self.type_ctors.get(&**name),
                    other => other,
                };
                match found.cloned() {
                    Some(Value::NativeFunction(f)) => {
                        self.stack.push(Value::BoundNative(Rc::new((
                            obj,
                            method,
                            f,
                        ))));
                    }
                    // `sorted`, `min`, and `max` take a
                    // callback, so they arrive as this shape.
                    Some(Value::NativeVm(def, _)) => {
                        self.stack
                            .push(Value::NativeVm(def, Some(Rc::new(obj))));
                    }
                    _ => {
                        return Err(format!(
                            "Builtin '{}' is unavailable",
                            method
                        ))
                    }
                }
                return Ok(());
            }
        }

        // `Class.method` yields the plain function, so a method
        // that does not take `self` acts as a static method.
        if let Value::Class(class) = &obj {
            let class_name = &class.name;
            if prop == "__name__" {
                let short = class_name.rsplit('.').next().unwrap_or(class_name);
                self.stack.push(Value::Str(crate::text::Text::from(short.to_string())));
                return Ok(());
            }
            if let Some(value) = self.class_attribute(class_name, prop) {
                self.stack.push(value);
                return Ok(());
            }
            if let Some((mangled, _)) = self.find_method(class_name, prop) {
                // A classmethod reached through the class binds
                // that class. Everything else — including a
                // property's getter — is the plain function,
                // which is what makes a `self`-less method act
                // as a static one.
                match self.method_kinds.get(&mangled).copied() {
                    Some(MethodKind::Class) => self.stack.push(
                        Value::bound_class_method(class_name.clone(), mangled),
                    ),
                    _ => {
                        let function = self.function_ref(&mangled)?;
                        self.stack.push(Value::Function(function))
                    }
                }
                return Ok(());
            }
            return Err(format!(
                "No method '{}' on class {}", prop, class_name
            ));
        }

        match &obj {
            Value::Dict(d) => {
                let found = d.borrow().get_str(prop).cloned();
                match found {
                    Some(val) => self.stack.push(val),
                    None => {
                        return Err(format!("Property {} not found", prop))
                    }
                }
            }
            Value::Object(class_name, d) => {
                let field = d.borrow().get_str(prop).cloned();
                if let Some(val) = field {
                    self.stack.push(val);
                } else {
                    // Not a field, so look for a method on this
                    // class or anything it extends.
                    match self.method_entry_at(site, class_name, prop) {
                        Some(entry) => {
                            let mangled = entry.mangled.to_string();
                            match entry.kind {
                                // Reading the attribute *is* the
                                // call: that is what a property is.
                                Some(MethodKind::Property) => {
                                    let receiver = Value::Object(
                                        class_name.clone(),
                                        d.clone(),
                                    );
                                    let value = self.call_dunder_value(
                                        &receiver,
                                        prop,
                                        Vec::new(),
                                    )?;
                                    self.stack.push(value);
                                }
                                // No receiver, even through an
                                // instance.
                                Some(MethodKind::Static) => {
                                    let function = self.function_ref(&mangled)?;
                                    self.stack.push(Value::Function(function))
                                }
                                // The *actual* class, so a
                                // subclass's classmethod sees
                                // itself rather than the owner.
                                Some(MethodKind::Class) => {
                                    self.stack.push(Value::bound_class_method(
                                        class_name.to_string(),
                                        mangled,
                                    ))
                                }
                                None => self.stack.push(Value::bound_method(
                                    d.clone(),
                                    class_name.clone(),
                                    entry,
                                )),
                            }
                        }
                        // An attribute set on the class after this instance
                        // was made: the instance has no copy, so it reads
                        // the class's, as Python's lookup falls through.
                        None => match self.class_attribute(class_name, prop) {
                            Some(value) => self.stack.push(value),
                            None => {
                                return Err(format!(
                                    "Property {} not found on object {}",
                                    prop, class_name
                                ));
                            }
                        },
                    }
                }
            }
            Value::List(_)
            | Value::Str(_)
            | Value::Tuple(_)
            | Value::Set(_)
            | Value::Range(..) => {
                return Err(format!(
                    "No method '{}' on {}",
                    prop,
                    type_name(&obj)
                ))
            }
            // `str.lower`, `list.append`, `dict.get`: a type's method,
            // unbound -- the implementation every method already has as a
            // free function taking its receiver first. So
            // `sorted(words, key=str.lower)` works, as in Python.
            Value::Type(name) if prop == "__name__" => {
                self.stack.push(Value::Str(crate::text::Text::from(name.to_string())));
            }
            Value::Type(name) if matches!(&**name, "str" | "list" | "tuple" | "set" | "dict") => {
                let kind: &str = name;
                let sample = match kind {
                    "str" => Value::Str(crate::text::Text::from(String::new())),
                    "list" => Value::new_list(Vec::new()),
                    "tuple" => Value::Tuple(Rc::from(Vec::new())),
                    "set" => Value::new_set(Vec::new())?,
                    _ => Value::new_dict(crate::instructions::FieldMap::default()),
                };
                if let Some(method) = crate::callbacks::method_for(&sample, prop) {
                    self.stack.push(Value::NativeVm(method, None));
                } else if let Some((_, def)) = crate::builtins::method_for(&sample, prop) {
                    self.stack.push(Value::NativeVm(def, None));
                } else {
                    return Err(format!(
                        "No property '{}': type object '{}' has no attribute '{}'",
                        prop, kind, prop
                    ));
                }
            }
            other => return Err(format!(
                "Cannot read property '{}' of {:?}", prop, other
            )),
        }
        Ok(())
    }

    /// Enter a plain function's frame -- `count` positional arguments on the
    /// stack, exactly as many as it has parameters (one fewer with a bound
    /// `receiver`, which takes the first slot), and no defaults, `*args`,
    /// `**kwargs`, keyword-only parameters, generator, or coroutine. `callee`
    /// is how many values sit above the arguments (the function itself, for a
    /// `CallDynamic`) and are dropped; `resume` is where the caller carries on,
    /// and `pc` jumps to the function's start. `false`, having changed
    /// nothing, for anything else: the general
    /// `CallDynamic` arm decides that, and this must agree with it exactly.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn enter_plain(
        &mut self,
        name: Rc<str>,
        start: usize,
        sig: &FunctionSignature,
        captured: Vec<Rc<RefCell<Value>>>,
        receiver: Option<Value>,
        count: usize,
        callee: usize,
        resume: usize,
        pc: &mut usize,
    ) -> bool {
        let params = count + usize::from(receiver.is_some());
        if sig.params.len() != params
            || sig.kwonly != 0
            || sig.vararg.is_some()
            || sig.kwarg.is_some()
            || sig.is_generator
            || sig.is_async
            || sig.slot_count < params
            || self.stack.len() < count + callee
        {
            return false;
        }
        if self
            .isolate
            .sandbox
            .check_depth(self.frames.len() + 1, self.stack.len() + sig.slot_count)
            .is_err()
        {
            return false;
        }
        self.stack.truncate(self.stack.len() - callee);
        // The arguments are already in place as the callee's first slots; a
        // bound receiver goes beneath them as slot 0, and the rest of the
        // locals start as nil.
        let first = self.stack.len() - count;
        if let Some(receiver) = receiver {
            self.stack.insert(first, receiver);
        }
        self.stack.resize(first + sig.slot_count, Value::Nil);
        if let Some(frame) = self.frames.last_mut() {
            frame.pc = resume;
        }
        self.frames.push(Frame {
            pc: start,
            base: first,
            locals: sig.slot_count,
            cells: FastMap::default(),
            captured,
            func_name: Some(name),
            discard_return: false,
        });
        self.sync_base();
        *pc = start;
        true
    }

    /// Run `instruction` if it is one of the hot, simple cases, and say whether
    /// it was. Anything else — an operand of another type, an overflow, an
    /// empty stack — answers `false` *before changing anything*, and the full
    /// dispatch handles it, errors included. So this can only ever agree with
    /// the general arm it shortcuts; it is never the definition of an
    /// instruction.
    #[inline(always)]
    fn fast_step(&mut self, instruction: &Instruction, pc: &mut usize, base_depth: usize) -> bool {
        match *instruction {
            // A plain call: positional arguments, exactly as many as a plain
            // function's parameters -- no defaults to fill, no `*args`,
            // `**kwargs`, or keyword-only parameters, not a generator or a
            // coroutine. The arguments move straight into the new frame's
            // slots. Anything else takes `CallDynamic`'s general arm, which this
            // must agree with exactly.
            Instruction::CallDynamic(Args::Fixed(count), None) => {
                // A function, a closure, or a method bound to its receiver --
                // which takes the first slot, so the method has one more
                // parameter than the call has arguments.
                let (name, start, sig, captured, receiver) = match self.stack.last() {
                    Some(Value::Function(f)) => {
                        (Rc::clone(&f.name), f.start, Rc::clone(&f.sig), Vec::new(), None)
                    }
                    Some(Value::Closure(c)) => {
                        let f = &c.function;
                        (Rc::clone(&f.name), f.start, Rc::clone(&f.sig), c.captured.clone(), None)
                    }
                    Some(Value::BoundMethod(bound)) => {
                        let Some(sig) = bound.entry.sig.clone() else { return false };
                        let receiver = Value::Object(bound.class.clone(), bound.fields.clone());
                        (Rc::clone(&bound.entry.mangled), bound.entry.start, sig, Vec::new(), Some(receiver))
                    }
                    _ => return false,
                };
                let resume = *pc;
                return self.enter_plain(name, start, &sig, captured, receiver, count, 1, resume, pc);
            }
            // `f(args)` for a global `f` -- the `LoadGlobal` it replaced, and
            // the `CallDynamic` after it, at once: a plain function is entered
            // without its value ever reaching the stack. Anything else bound to
            // the name (a builtin, a class) is pushed, exactly as `LoadGlobal`
            // pushes it, and the `CallDynamic` that follows makes the call.
            Instruction::CallGlobal(ref name, count) => {
                let Some(value) = self.globals.get(name.as_str()) else {
                    return false;
                };
                let (fname, start, sig, captured) = match value {
                    Value::Function(f) => (Rc::clone(&f.name), f.start, Rc::clone(&f.sig), Vec::new()),
                    Value::Closure(c) => {
                        let f = &c.function;
                        (Rc::clone(&f.name), f.start, Rc::clone(&f.sig), c.captured.clone())
                    }
                    other => {
                        let other = other.clone();
                        self.stack.push(other);
                        return true;
                    }
                };
                // Resume after the `CallDynamic` this call replaces.
                let resume = *pc + 1;
                if !self.enter_plain(fname, start, &sig, captured, None, count, 0, resume, pc) {
                    let value = self.globals.get(name.as_str()).expect("found above").clone();
                    self.stack.push(value);
                }
                return true;
            }
            // `obj.method(args)` on an object whose class has a plain method:
            // straight into the method's frame, receiver first, skipping the
            // `CallDynamic` that follows. A field of that name, a property,
            // a static or class method, or an unusual signature all go the
            // general way, which is `GetProperty`'s.
            Instruction::CallMethod(ref prop, count) => {
                let Some(Value::Object(class, fields)) = self.stack.last() else {
                    return false;
                };
                if fields.borrow().contains_str(prop) {
                    return false;
                }
                let (class, fields) = (Rc::clone(class), Rc::clone(fields));
                let Some(entry) = self.method_entry_at(Some(*pc - 1), &class, prop) else {
                    return false;
                };
                let Some(sig) = entry.sig.as_ref() else { return false };
                if entry.kind.is_some()
                    || sig.params.len() != count + 1
                    || sig.kwonly != 0
                    || sig.vararg.is_some()
                    || sig.kwarg.is_some()
                    || sig.is_generator
                    || sig.is_async
                    || sig.slot_count < count + 1
                    || self.stack.len() < count + 1
                {
                    return false;
                }
                if self
                    .isolate
                    .sandbox
                    .check_depth(self.frames.len() + 1, self.stack.len() + sig.slot_count)
                    .is_err()
                {
                    return false;
                }
                // The receiver, on top, becomes slot 0 beneath the arguments.
                self.stack.pop();
                let first = self.stack.len() - count;
                self.stack.insert(first, Value::Object(class, fields));
                self.stack.resize(first + sig.slot_count, Value::Nil);
                // Resume after the `CallDynamic` this call replaces.
                if let Some(frame) = self.frames.last_mut() {
                    frame.pc = *pc + 1;
                }
                self.frames.push(Frame {
                    pc: entry.start,
                    base: first,
                    locals: sig.slot_count,
                    cells: FastMap::default(),
                    captured: Vec::new(),
                    func_name: Some(Rc::clone(&entry.mangled)),
                    discard_return: false,
                });
                self.sync_base();
                *pc = entry.start;
            }
            // A return that stays inside this run (the caller's frame is above
            // `base_depth`) from a frame that owns no `try` handler -- so no
            // `finally` can intercept it -- and is not a constructor's.
            // `perform_return` decides everything else.
            Instruction::Return => {
                let depth = self.frames.len();
                if depth <= base_depth + 1
                    || self.try_handlers.last().is_some_and(|h| h.0 >= depth)
                    || self.frames.last().is_none_or(|f| f.discard_return)
                {
                    return false;
                }
                // The value on top of the frame's own part of the stack is the
                // result; everything from the frame's base up is its own.
                let base = self.frames.last().expect("checked above").base;
                if self.stack.len() <= base {
                    return false;
                }
                let result = self.stack.pop().expect("checked above");
                self.stack.truncate(base);
                self.stack.push(result);
                self.frames.pop();
                self.sync_base();
                *pc = self.frames.last().expect("checked above").pc;
            }
            Instruction::LoadLocal(slot) => {
                let Some(value) = self.fast_local(slot) else {
                    return false;
                };
                let value = value.clone();
                self.stack.push(value);
            }
            Instruction::StoreLocal(slot) => {
                // The slot must lie below the value being stored.
                let Some(frame) = self.frames.last() else {
                    return false;
                };
                if frame.base + (slot as usize) + 1 >= self.stack.len() {
                    return false;
                }
                let value = self.stack.pop().expect("checked above");
                crate::instructions::overwrite(self.fast_local_mut(slot).expect("checked above"), value);
            }
            Instruction::Push(ref value) => self.stack.push(value.clone()),
            Instruction::Jump(target) => *pc = target,
            Instruction::Pop => {
                if let Some(value) = self.stack.pop() {
                    crate::instructions::discard(value);
                }
            }
            Instruction::Dup => {
                let Some(top) = self.stack.last() else {
                    return false;
                };
                let top = top.clone();
                self.stack.push(top);
            }
            // A comprehension's append, to the list it is building. Anything
            // else -- or a list already borrowed -- is the general arm's.
            Instruction::AppendTo => {
                let n = self.stack.len();
                if n < 2 {
                    return false;
                }
                if !matches!(&self.stack[n - 2], Value::List(list) if list.try_borrow_mut().is_ok()) {
                    return false;
                }
                let item = self.stack.pop().expect("checked above");
                if let Some(Value::List(list)) = self.stack.pop() {
                    list.borrow_mut().push(item);
                }
            }
            // A bound name; an unbound one may still be a function, or an error.
            Instruction::LoadGlobal(ref name) => {
                let Some(value) = self.globals.get(name) else {
                    return false;
                };
                let value = value.clone();
                self.stack.push(value);
            }
            // Rebinding a name that exists, with no class on either side -- a
            // class binding invalidates the class caches, which the general arm
            // does.
            Instruction::StoreGlobal(ref name) => {
                if matches!(self.stack.last(), None | Some(Value::Class(..))) {
                    return false;
                }
                let Some(slot) = self.globals.get_mut(name.as_str()) else {
                    return false;
                };
                if matches!(slot, Value::Class(..)) {
                    return false;
                }
                *slot = self.stack.pop().expect("checked above");
            }
            // `obj.name = value` on an object whose class has no property of
            // that name: overwrite the field, or add it -- what
            // `set_attribute_at` does there, with the same per-site lookup
            // deciding. A property, a class, a module, or a borrowed object is
            // the general arm's.
            Instruction::SetProperty(ref prop) => {
                let n = self.stack.len();
                if n < 2 {
                    return false;
                }
                let Value::Object(class, fields) = &self.stack[n - 2] else {
                    return false;
                };
                let (class, fields) = (Rc::clone(class), Rc::clone(fields));
                if self
                    .method_entry_at(Some(*pc - 1), &class, prop)
                    .is_some_and(|entry| entry.kind == Some(MethodKind::Property))
                {
                    return false;
                }
                let Ok(mut map) = fields.try_borrow_mut() else {
                    return false;
                };
                let value = self.stack.pop().expect("checked above");
                match map.get_str_mut(prop) {
                    Some(slot) => crate::instructions::overwrite(slot, value),
                    None => {
                        map.insert(Key::Str(prop.clone()), value);
                    }
                }
                drop(map);
                self.stack.pop();
            }
            // A field that exists. A missing one may be a method or a property.
            Instruction::GetProperty(ref prop) => {
                let Some(Value::Object(_, fields)) = self.stack.last() else {
                    return false;
                };
                let Some(value) = fields.borrow().get_str(prop).cloned() else {
                    return false;
                };
                *self.stack.last_mut().expect("checked above") = value;
            }
            // Stepping a range or a list; see `fast_next`.
            Instruction::ForIter(target) => {
                let Some(Value::Iterator(state)) = self.stack.last() else {
                    return false;
                };
                let Some(next) = fast_next(state) else {
                    return false;
                };
                self.stack.pop();
                match next {
                    Some(value) => self.stack.push(value),
                    None => *pc = target,
                }
            }
            Instruction::JumpIfFalse(target) | Instruction::JumpIfTrue(target) => {
                let Some(value) = self.stack.pop() else {
                    return false;
                };
                if is_truthy(&value) == matches!(instruction, Instruction::JumpIfTrue(_)) {
                    *pc = target;
                }
                crate::instructions::discard(value);
            }
            Instruction::Add
            | Instruction::Sub
            | Instruction::Mul
            | Instruction::Mod
            | Instruction::FloorDiv
            | Instruction::BitAnd
            | Instruction::BitOr
            | Instruction::BitXor
            | Instruction::Shl
            | Instruction::Shr
            | Instruction::Lt
            | Instruction::Gt
            | Instruction::LessEq
            | Instruction::GreaterEq
            | Instruction::Eq
            | Instruction::NotEq => {
                let n = self.stack.len();
                if n < 2 {
                    return false;
                }
                let (Value::Int(a), Value::Int(b)) = (&self.stack[n - 2], &self.stack[n - 1]) else {
                    return false;
                };
                // Zero, overflow, and a shift that may not fit all go to the
                // general arm, which raises or promotes.
                let Some(result) = IntOp::of(instruction).and_then(|op| op.apply(*a, *b)) else {
                    return false;
                };
                // Two `Int`s: nothing to drop, so the destructor is skipped.
                if let Some(top) = self.stack.pop() {
                    std::mem::forget(top);
                }
                std::mem::forget(std::mem::replace(&mut self.stack[n - 2], result));
            }
            // The fused runs (see `Instruction::LocalConstOp`). Each checks
            // everything before changing anything, so a `false` leaves the
            // instruction it replaced to run as written.
            Instruction::LocalConstOp(slot, value, op) => {
                let Some(Value::Int(a)) = self.fast_local(slot) else {
                    return false;
                };
                let Some(result) = op.apply(*a, value) else {
                    return false;
                };
                self.stack.push(result);
                *pc += 2;
            }
            Instruction::LocalConstOpStore(slot, value, op, store) => {
                let Some(Value::Int(a)) = self.fast_local(slot) else {
                    return false;
                };
                let Some(result) = op.apply(*a, value) else {
                    return false;
                };
                let Some(target) = self.fast_local_mut(store) else {
                    return false;
                };
                crate::instructions::overwrite(target, result);
                *pc += 3;
            }
            Instruction::LocalConstBranch(slot, value, op, target) => {
                let Some(Value::Int(a)) = self.fast_local(slot) else {
                    return false;
                };
                if op.compare(*a, value) {
                    *pc += 3;
                } else {
                    *pc = target;
                }
            }
            Instruction::LocalLocalOp(a, b, op) => {
                let (Some(Value::Int(a)), Some(Value::Int(b))) = (self.fast_local(a), self.fast_local(b)) else {
                    return false;
                };
                let Some(result) = op.apply(*a, *b) else {
                    return false;
                };
                self.stack.push(result);
                *pc += 2;
            }
            Instruction::ForLocal(iterator, target, variable) => {
                if self.fast_local(variable).is_none() {
                    return false;
                }
                let Some(Value::Iterator(state)) = self.fast_local(iterator) else {
                    return false;
                };
                // A range, the commonest loop, steps as a bare integer. Its
                // borrow ends with this block: `fast_next` borrows again, and
                // a borrow still held would make every list loop fall back.
                let ranged = match state.try_borrow_mut().as_deref_mut() {
                    Ok(IterState::Indexed { source: Value::Range(range), index }) => {
                        Some(range_next(range, index).map(Value::Int))
                    }
                    _ => None,
                };
                let next = match ranged.or_else(|| fast_next(state)) {
                    Some(next) => next,
                    None => return false,
                };
                match next {
                    Some(value) => {
                        crate::instructions::overwrite(self.fast_local_mut(variable).expect("checked above"), value);
                        *pc += 2;
                    }
                    None => *pc = target,
                }
            }
            Instruction::LocalProperty(slot, ref name) => {
                let Some(Value::Object(_, fields)) = self.fast_local(slot) else {
                    return false;
                };
                let Some(value) = fields.borrow().get_str(name).cloned() else {
                    return false;
                };
                self.stack.push(value);
                *pc += 1;
            }
            Instruction::ConstOp(value, op) => {
                let Some(Value::Int(a)) = self.stack.last() else {
                    return false;
                };
                let Some(result) = op.apply(*a, value) else {
                    return false;
                };
                // The old top was an `Int`: nothing to drop.
                std::mem::forget(std::mem::replace(self.stack.last_mut().expect("checked above"), result));
                *pc += 1;
            }
            _ => return false,
        }
        true
    }

    /// The built-in method a plain call of `prop` on `receiver` reaches -- not
    /// one taking a callback (`callbacks::method_for`), which goes the general
    /// way -- remembered for the instruction at `site`; see `native_sites`.
    fn builtin_method_at(&self, site: usize, receiver: &Value, prop: &str) -> Option<&'static crate::instructions::NativeVmDef> {
        let kind = builtin_kind(receiver)?;
        if let Some(Some((seen, answer))) = self.native_sites.borrow().get(site) {
            if *seen == kind {
                return *answer;
            }
        }
        let answer = if crate::callbacks::method_for(receiver, prop).is_some() {
            None
        } else {
            crate::builtins::method_for(receiver, prop).map(|(_, def)| def)
        };
        let mut cache = self.native_sites.borrow_mut();
        if cache.len() <= site {
            cache.resize(site + 1, None);
        }
        cache[site] = Some((kind, answer));
        answer
    }

    /// Local `slot` of the running frame, for the fast paths: only the stack's
    /// own bounds are checked, not the frame's count of locals. The resolver
    /// numbers slots below that count, so the two differ only for bytecode the
    /// compiler never emits -- and `local`, which the general arm uses, still
    /// reports that as an error. Checking both cost 5% on a tight loop.
    #[inline(always)]
    fn fast_local(&self, slot: u16) -> Option<&Value> {
        debug_assert_eq!(Some(self.frame_base), self.frames.last().map(|f| f.base), "frame_base out of sync");
        self.stack.get(self.frame_base + slot as usize)
    }

    #[inline(always)]
    fn fast_local_mut(&mut self, slot: u16) -> Option<&mut Value> {
        debug_assert_eq!(Some(self.frame_base), self.frames.last().map(|f| f.base), "frame_base out of sync");
        self.stack.get_mut(self.frame_base + slot as usize)
    }

    /// Refresh `frame_base` after `frames` changed.
    #[inline(always)]
    pub(crate) fn sync_base(&mut self) {
        self.frame_base = self.frames.last().map_or(0, |f| f.base);
    }

    /// Local `slot` of the running frame.
    #[inline(always)]
    pub(crate) fn local(&self, slot: u16) -> Option<&Value> {
        let frame = self.frames.last()?;
        if (slot as usize) < frame.locals {
            self.stack.get(frame.base + slot as usize)
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn local_mut(&mut self, slot: u16) -> Option<&mut Value> {
        let frame = self.frames.last()?;
        if (slot as usize) < frame.locals {
            let at = frame.base + slot as usize;
            self.stack.get_mut(at)
        } else {
            None
        }
    }

    /// Push `frame`, with `slots` -- from `bind_arguments` -- as its locals on
    /// top of the stack.
    pub(crate) fn enter_frame(&mut self, mut frame: Frame, slots: Vec<Value>) -> Result<(), String> {
        let next_depth = self.frames.len() + 1;
        let next_stack = self.stack.len().saturating_add(slots.len());
        self.isolate.sandbox.check_depth(next_depth, next_stack)?;
        frame.base = self.stack.len();
        frame.locals = slots.len();
        self.stack.extend(slots);
        self.frames.push(frame);
        self.sync_base();
        Ok(())
    }

    /// Run instructions through `fast_step` until one of them needs the general
    /// dispatch (returned, `pc` still at it), the code ends, or `countdown`
    /// says the periodic checks are due -- before the instruction it would have
    /// counted, so each batch is exactly 1024. Kept out of `run_until` on
    /// purpose: in a function that size, the loop's own counters were spilled
    /// to memory and reloaded on every instruction.
    #[inline(never)]
    fn run_fast<'c>(
        &mut self,
        ops: &'c [Instruction],
        pc: &mut usize,
        countdown: &mut u32,
        base_depth: usize,
    ) -> Fast<'c> {
        let (mut at, mut left) = (*pc, *countdown);
        let next = loop {
            let Some(instruction) = ops.get(at) else {
                break Fast::End;
            };
            if left == 0 {
                break Fast::Checks;
            }
            left -= 1;
            at += 1;
            if !self.fast_step(instruction, &mut at, base_depth) {
                at -= 1;
                break Fast::Slow(instruction);
            }
        };
        *pc = at;
        *countdown = left;
        next
    }

    /// The dispatch loop, running until the frame stack shrinks back to
    /// `base_depth`.
    ///
    /// `run` passes 0, which means "until every frame has returned" — the
    /// original behaviour. `call_value` passes the depth it found, so a builtin
    /// can push a frame, run *just* that call to completion, and get its value
    /// back. That re-entrancy is what lets `sorted(xs, key=f)` exist: a callback
    /// has to be invoked in the middle of the builtin's own logic, so returning a
    /// jump target the way `dispatch_dunder` does is not enough.
    fn run_until(&mut self, base_depth: usize) -> Result<(), String> {
        if self.frames.len() <= base_depth {
            return Ok(());
        }
        // Everything this run allocates belongs to this VM's isolate.
        let isolate = Rc::clone(&self.isolate);
        let _entered = crate::instructions::enter_isolate(&isolate);

        // Instructions left before the periodic checks below.
        let mut countdown: u32 = 1024;
        // `throw()`/`close()` resume a generator into a raise: `resume_with`
        // sets `throwing` immediately before calling this, and the first
        // instruction consumes it, so it is read once here rather than from
        // memory before every instruction.
        let mut throw_pending = self.throwing.is_some();

        while self.frames.len() > base_depth {
            let mut pc = self.frames.last().unwrap().pc;
            // Held across instructions rather than cloned per instruction, and
            // as a plain slice, so its length stays in a register. Code is only
            // ever *appended* (an import splices its module on the end), so an
            // older handle is still right for every index it has; reaching past
            // its end is the one sign it may be stale, and then the frame
            // carries on with a fresh one rather than finishing.
            let code = Rc::clone(&self.instructions);
            let ops: &[Instruction] = &code;
            let mut finished = true;

            loop {
                // The commonest instructions, on the operands they almost always
                // see, run in `run_fast` -- a small function of their own, so
                // that `pc` and the countdown stay in registers rather than
                // being spilled by this one's size -- until one needs the
                // general dispatch below.
                let next = if throw_pending {
                    match ops.get(pc) {
                        Some(instruction) => Fast::Slow(instruction),
                        None => Fast::End,
                    }
                } else {
                    self.run_fast(ops, &mut pc, &mut countdown, base_depth)
                };
                let instruction = match next {
                    Fast::Slow(instruction) => instruction,
                    Fast::End => {
                        if ops.len() != self.instructions.len() {
                            if let Some(frame) = self.frames.last_mut() {
                                frame.pc = pc;
                            }
                            finished = false;
                        }
                        break;
                    }
                    // Collection is driven by how much has been allocated, not
                    // by how many instructions have run. A loop that allocates
                    // nothing never pays for a collection; the countdown only
                    // paces the cheap length check.
                    Fast::Checks => {
                        countdown = 1024;
                        let live = self.heap_size();
                        if live >= self.next_gc {
                            self.gc_collect();
                            let remaining = self.heap_size();
                            // Grow the threshold with the surviving set, so
                            // programs with a large live heap do not collect
                            // continuously.
                            self.next_gc = remaining.saturating_mul(2).max(GC_MIN_THRESHOLD);
                        }
                        // The sandbox's limits, on the same cadence. A violation
                        // aborts: see `aborting`.
                        let depth = self.frames.len();
                        let exceeded = isolate.sandbox.exceeded(1024, depth, |collect| {
                            if collect {
                                self.gc_collect();
                            }
                            self.heap_size()
                        });
                        if let Some(reason) = exceeded {
                            if let Some(frame) = self.frames.last_mut() {
                                frame.pc = pc;
                            }
                            self.aborting = Some(reason.clone());
                            return Err(if base_depth == 0 { self.traceback(&reason) } else { reason });
                        }
                        continue;
                    }
                };
                pc += 1;
                // The closure below takes `throwing`, and nothing in this run
                // sets it again (a resume runs its own, nested, loop).
                throw_pending = false;
                // A fused instruction whose fast path did not apply is the
                // instruction it replaced.
                let unfused;
                let instruction = match instruction.unfused() {
                    Some(plain) => {
                        unfused = plain;
                        &unfused
                    }
                    None => instruction,
                };
                // Anything a builtin roots during this instruction is released
                // at its end; see `VM::root`.
                let roots_mark = self.native_roots.len();
                // The frame this instruction runs in, and its position, for
                // the traceback if it fails.
                let (depth_before, instruction_pc) = (self.frames.len(), pc);

                // Every dispatch arm runs inside a closure, so a `return Ok(())`
                // inside it means "done with this instruction" — it does *not*
                // leave the loop. `Return` and `Halt` do need to leave, and the
                // depth check after the closure is what lets them: both shrink the
                // frame stack to `base_depth`, and nothing else can, so that is a
                // reliable signal needing no extra flag.
                //
                // Getting this wrong is silent rather than loud. Returning from
                // the closure alone falls through to the next instruction, which
                // for a function body is the trailing `Push(Nil); Return` the
                // compiler appends — so a callback's real value came back as
                // `nil`, with no error anywhere.
                let res: Result<(), String> = (|| {
                    // `throw()`/`close()` resume a generator into a raise rather
                    // than into its code, so the instruction at the suspension
                    // point is skipped. It is never reached later either: the
                    // error either finds a handler and jumps to it, or finishes
                    // the generator. `pending_error` already holds the value the
                    // `catch` clause will bind.
                    if let Some(message) = self.throwing.take() {
                        return Err(message);
                    }
                    match *instruction {
                        Instruction::LocalConstOp(..)
                        | Instruction::LocalConstOpStore(..)
                        | Instruction::LocalConstBranch(..)
                        | Instruction::LocalLocalOp(..)
                        | Instruction::ConstOp(..)
                        | Instruction::ForLocal(..)
                        | Instruction::LocalProperty(..) => unreachable!("replaced by `unfused` above"),
                        Instruction::Push(ref val) => {
                            self.stack.push(val.clone());
                        }
                        Instruction::Add => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_binary(&a, &b, "__add__", "__radd__", pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            // `+` is also concatenation, for the three sequence
                            // types. A new sequence comes back; neither operand
                            // is touched, which is what keeps it distinct from
                            // `extend`.
                            let res = match (&a, &b) {
                                (Value::Str(x), Value::Str(y)) => {
                                    let total = x.len().checked_add(y.len()).ok_or_else(|| {
                                        "MemoryError: string concatenation size overflow".to_string()
                                    })?;
                                    crate::sandbox::check_string_bytes(total, "string concatenation")?;
                                    let mut joined = String::with_capacity(total);
                                    joined.push_str(x);
                                    joined.push_str(y);
                                    Value::Str(joined.into())
                                }
                                (Value::Bytes(x), Value::Bytes(y)) => {
                                    let total = x.len().checked_add(y.len()).ok_or_else(|| {
                                        "MemoryError: bytes concatenation size overflow".to_string()
                                    })?;
                                    crate::sandbox::check_string_bytes(total, "bytes concatenation")?;
                                    let mut out = Vec::with_capacity(total);
                                    out.extend_from_slice(x);
                                    out.extend_from_slice(y);
                                    Value::Bytes(Rc::new(out))
                                }
                                (Value::List(x), Value::List(y)) => {
                                    let total = x.borrow().len().checked_add(y.borrow().len()).ok_or_else(|| {
                                        "MemoryError: list concatenation length overflow".to_string()
                                    })?;
                                    crate::sandbox::check_collection_len(
                                        total,
                                        std::mem::size_of::<Value>(),
                                        "list concatenation",
                                    )?;
                                    let mut out = x.borrow().clone();
                                    // Borrowed separately, since `xs + xs` is the
                                    // same cell twice and a second `borrow_mut`
                                    // would panic rather than raise.
                                    out.extend(y.borrow().iter().cloned());
                                    Value::new_list(out)
                                }
                                (Value::Tuple(x), Value::Tuple(y)) => {
                                    let total = x.len().checked_add(y.len()).ok_or_else(|| {
                                        "MemoryError: tuple concatenation length overflow".to_string()
                                    })?;
                                    crate::sandbox::check_collection_len(
                                        total,
                                        std::mem::size_of::<Value>(),
                                        "tuple concatenation",
                                    )?;
                                    let mut out = x.to_vec();
                                    out.extend(y.iter().cloned());
                                    Value::Tuple(out.into())
                                }
                                _ => numeric_binop(a, b, "+",
                                    |x, y| Ok(x.checked_add(y)),
                                    |x, y| Ok(x + y),
                                    |x, y| Ok(x + y))?,
                            };
                            self.stack.push(res);
                        }
                        Instruction::Sub => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_binary(&a, &b, "__sub__", "__rsub__", pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            // On two sets, `-` is difference.
                            if let (Value::Set(x), Value::Set(y)) = (&a, &b) {
                                let difference: std::collections::HashSet<Key> =
                                    x.borrow().difference(&y.borrow()).cloned().collect();
                                self.stack.push(Value::set_of_keys(difference));
                                return Ok(());
                            }
                            let res = numeric_binop(a, b, "-",
                                |x, y| Ok(x.checked_sub(y)),
                                |x, y| Ok(x - y),
                                |x, y| Ok(x - y))?;
                            self.stack.push(res);
                        }
                        Instruction::Mul => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_binary(&a, &b, "__mul__", "__rmul__", pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            // Repetition, as in Python: `"-" * 3` and `[0] * 3`.
                            // A count of zero or less gives an empty result
                            // rather than an error, which is what makes
                            // `"-" * width` safe for a computed width.
                            if let Some(repeated) = repeat_sequence(&a, &b)
                                .or_else(|| repeat_sequence(&b, &a))
                            {
                                self.stack.push(repeated?);
                                return Ok(());
                            }
                            let res = numeric_binop(a, b, "*",
                                |x, y| Ok(x.checked_mul(y)),
                                |x, y| Ok(x * y),
                                |x, y| Ok(x * y))?;
                            self.stack.push(res);
                        }
                        Instruction::Div => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            // Python's name first; `__div__` is what Blaze
                            // called it before `/` became true division.
                            for (dunder, reflected) in [("__truediv__", "__rtruediv__"), ("__div__", "__rdiv__")] {
                                if let Some(start) = self.dispatch_binary(&a, &b, dunder, reflected, pc)? {
                                    pc = start;
                                    return Ok(());
                                }
                            }
                            // True division, as in Python 3: two integers give
                            // a float (`7 / 2` is 3.5). `//` is the integer one.
                            if let (Some(x), Some(y)) = (exact_integer(&a), exact_integer(&b)) {
                                self.stack.push(Value::Float(int_true_div(&x, &y)?));
                                return Ok(());
                            }
                            let res = numeric_binop(a, b, "/",
                                |x, y| {
                                    if y == 0 { return Err("Division by zero".to_string()); }
                                    Ok(x.checked_div(y))
                                },
                                |x, y| {
                                    if *y == BigInt::from(0) { return Err("Division by zero".to_string()); }
                                    Ok(x / y)
                                },
                                float_div)?;
                            self.stack.push(res);
                        }
                        Instruction::FloorDiv => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_binary(&a, &b, "__floordiv__", "__rfloordiv__", pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            let res = floor_div_values(a, b)?;
                            self.stack.push(res);
                        }
                        Instruction::Mod => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_binary(&a, &b, "__mod__", "__rmod__", pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            // `"%s is %d" % (name, n)`: printf-style formatting.
                            if let Value::Str(template) = &a {
                                let text = self.percent_format(template, b)?;
                                self.stack.push(Value::Str(crate::text::Text::from(text)));
                                return Ok(());
                            }
                            let res = mod_values(a, b)?;
                            self.stack.push(res);
                        }
                        Instruction::Pow => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_binary(&a, &b, "__pow__", "__rpow__", pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            let res = pow_values(a, b)?;
                            self.stack.push(res);
                        }
                        Instruction::Eq => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_dunder(&a, "__eq__", || vec![b.clone()], pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            self.stack.push(Value::Bool(a == b));
                        }
                        Instruction::NotEq => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            if let Value::Object(ref class_name, _) = a {
                                if self.find_method(class_name, "__ne__").is_some() {
                                    if let Some(start) =
                                        self.dispatch_dunder(&a, "__ne__", || vec![b.clone()], pc)?
                                    {
                                        pc = start;
                                        return Ok(());
                                    }
                                } else if self.find_method(class_name, "__eq__").is_some() {
                                    let eq_val = self.call_dunder_value(&a, "__eq__", vec![b.clone()])?;
                                    self.stack.push(Value::Bool(!is_truthy(&eq_val)));
                                    return Ok(());
                                }
                            }
                            self.stack.push(Value::Bool(a != b));
                        }
                        Instruction::Gt => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            // `a > b` is `b < a`, so the receiver swaps.
                            if let Some(start) =
                                self.dispatch_dunder(&b, "__lt__", || vec![a.clone()], pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            if let Some(result) = set_relation(&a, &b, ">") {
                                self.stack.push(Value::Bool(result));
                                return Ok(());
                            }
                            let ord = compare_values(&a, &b, ">")?;
                            self.stack.push(Value::Bool(ord.is_gt()));
                        }
                        Instruction::Lt => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            // `a > b` is `b < a`, so the receiver swaps.
                            if let Some(start) =
                                self.dispatch_dunder(&a, "__lt__", || vec![b.clone()], pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            if let Some(result) = set_relation(&a, &b, "<") {
                                self.stack.push(Value::Bool(result));
                                return Ok(());
                            }
                            let ord = compare_values(&a, &b, "<")?;
                            self.stack.push(Value::Bool(ord.is_lt()));
                        }
                        Instruction::GreaterEq => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            // `a > b` is `b < a`, so the receiver swaps.
                            if let Some(start) =
                                self.dispatch_dunder(&b, "__le__", || vec![a.clone()], pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            if let Some(result) = set_relation(&a, &b, ">=") {
                                self.stack.push(Value::Bool(result));
                                return Ok(());
                            }
                            let ord = compare_values(&a, &b, ">=")?;
                            self.stack.push(Value::Bool(ord.is_ge()));
                        }
                        Instruction::LessEq => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            // `a > b` is `b < a`, so the receiver swaps.
                            if let Some(start) =
                                self.dispatch_dunder(&a, "__le__", || vec![b.clone()], pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            if let Some(result) = set_relation(&a, &b, "<=") {
                                self.stack.push(Value::Bool(result));
                                return Ok(());
                            }
                            let ord = compare_values(&a, &b, "<=")?;
                            self.stack.push(Value::Bool(ord.is_le()));
                        }
                        Instruction::And => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            self.stack.push(match (a, b) {
                                (Value::Bool(x), Value::Bool(y)) => Value::Bool(x && y),
                                _ => return Err("Type mismatch in And".to_string()),
                            });
                        }
                        Instruction::Or => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            self.stack.push(match (a, b) {
                                (Value::Bool(x), Value::Bool(y)) => Value::Bool(x || y),
                                _ => return Err("Type mismatch in Or".to_string()),
                            });
                        }
                        Instruction::Not => {
                            // The same truthiness `if` and `while` use, so `not x`
                            // and `if x` can never disagree: `not []` is true.
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            self.stack.push(Value::Bool(!is_truthy(&a)));
                        }
                        Instruction::Neg => {
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            self.stack.push(match a {
                                // `-i64::MIN` is the one negation that overflows,
                                // so it promotes rather than failing.
                                Value::Int(n) => match n.checked_neg() {
                                    Some(m) => Value::Int(m),
                                    None => Value::integer(-BigInt::from(n)),
                                },
                                Value::Bool(b) => Value::Int(-i64::from(b)),
                                Value::BigInt(ref n) => Value::integer(-(**n).clone()),
                                Value::Float(f) => Value::Float(-f),
                                other => return Err(format!("Cannot negate {:?}", other)),
                            });
                        }
                        Instruction::Contains => {
                            let haystack = self.stack.pop().ok_or("Stack underflow")?;
                            let needle = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_dunder(&haystack, "__contains__", || vec![needle.clone()], pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            let found = match (&needle, &haystack) {
                                (Value::Str(n), Value::Str(h)) => h.contains(n.as_str()),
                                (_, Value::List(l)) => l.borrow().contains(&needle),
                                (_, Value::Tuple(t)) => t.contains(&needle),
                                // O(1), and an unhashable needle cannot be in a
                                // set by construction, so it is `false` rather
                                // than an error -- matching Python.
                                (_, Value::Set(set)) => match self.key_of(needle.clone()) {
                                    Ok(key) => set.borrow().contains(&key),
                                    Err(_) => false,
                                },
                                // Solved arithmetically: membership in a range
                                // must not depend on its length.
                                (Value::Int(n), Value::Range(range)) => {
                                    let (start, stop, step) = (&range.0, &range.1, &range.2);
                                    let offset = n - start;
                                    let in_bounds = if *step > 0 {
                                        n >= start && n < stop
                                    } else {
                                        n <= start && n > stop
                                    };
                                    in_bounds && offset % step == 0
                                }
                                (_, Value::Range(..)) => false,
                                // For dicts `in` tests keys, as in Python. An
                                // unhashable needle is an error, not `false`.
                                (needle, Value::Dict(d)) => {
                                    let key = self.key_of(needle.clone())?;
                                    d.borrow().contains_key(&key)
                                }
                                // No `__contains__`: Python's fallback is to
                                // iterate, stopping at the first equal element,
                                // so a generator or an infinite iterator works.
                                (_, Value::Object(..) | Value::Generator(_) | Value::Iterator(_))
                                    if !matches!(&haystack, Value::Object(class, _)
                                        if self.find_method(class, "__iter__").is_none()
                                            && self.find_method(class, "__next__").is_none()
                                            && self.find_method(class, "__getitem__").is_none()) =>
                                {
                                    let iterator = self.make_iterator(haystack.clone())?;
                                    self.root(iterator.clone());
                                    let Value::Iterator(state) = &iterator else {
                                        return Err("make_iterator returned a non-iterator".to_string());
                                    };
                                    let state = state.clone();
                                    let mut found = false;
                                    while let Some(item) = self.advance_iterator(&state)? {
                                        if item == needle {
                                            found = true;
                                            break;
                                        }
                                    }
                                    found
                                }
                                _ => {
                                    return Err(format!(
                                        "Cannot test membership of {:?} in {:?}",
                                        needle, haystack
                                    ))
                                }
                            };
                            self.stack.push(Value::Bool(found));
                        }
                        Instruction::BitAnd
                        | Instruction::BitOr
                        | Instruction::BitXor
                        | Instruction::Shl
                        | Instruction::Shr => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;

                            // Two machine integers: `&`, `|`, and `^` cannot
                            // overflow, and a shift is kept here only when it
                            // provably fits. Everything else takes the bignum
                            // path below, which is the definition.
                            if let (Value::Int(x), Value::Int(y)) = (&a, &b) {
                                let (x, y) = (*x, *y);
                                let fast = match instruction {
                                    Instruction::BitAnd => Some(x & y),
                                    Instruction::BitOr => Some(x | y),
                                    Instruction::BitXor => Some(x ^ y),
                                    Instruction::Shr if (0..64).contains(&y) => Some(x >> y),
                                    Instruction::Shl if (0..63).contains(&y) => {
                                        let shifted = x << y;
                                        (shifted >> y == x).then_some(shifted)
                                    }
                                    _ => None,
                                };
                                if let Some(result) = fast {
                                    self.stack.push(Value::Int(result));
                                    return Ok(());
                                }
                            }

                            // On two sets these spell the algebra, as in Python:
                            // `|` union, `&` intersection, `^` symmetric
                            // difference. Both operands must be sets — the
                            // methods are the form that takes any iterable.
                            if let (Value::Set(x), Value::Set(y)) = (&a, &b) {
                                let (left, right) = (x.borrow(), y.borrow());
                                let combined: std::collections::HashSet<Key> = match instruction {
                                    Instruction::BitAnd => left.intersection(&right).cloned().collect(),
                                    Instruction::BitOr => left.union(&right).cloned().collect(),
                                    Instruction::BitXor => {
                                        left.symmetric_difference(&right).cloned().collect()
                                    }
                                    _ => {
                                        return Err(
                                            "Shift operators do not apply to sets".to_string()
                                        )
                                    }
                                };
                                drop((left, right));
                                self.stack.push(Value::set_of_keys(combined));
                                return Ok(());
                            }

                            let (Some(x), Some(y)) = (a.as_bigint(), b.as_bigint()) else {
                                return Err(format!(
                                    "Bitwise operations require integers or two sets, got {} and {}",
                                    type_name(&a),
                                    type_name(&b)
                                ));
                            };
                            // Done in arbitrary precision throughout. `&`, `|`,
                            // and `^` on two `i64`s can never overflow, but `<<`
                            // can, and `1 << 200` is exactly the kind of thing
                            // bignums exist for; keeping one path avoids the
                            // shifts disagreeing with the rest.
                            let result = match instruction {
                                Instruction::BitAnd => x & y,
                                Instruction::BitOr => x | y,
                                Instruction::BitXor => x ^ y,
                                // CPython's rules: a negative count is a
                                // ValueError; one too large to represent shifts
                                // anything right to 0 or -1, and only 0 left.
                                shift_op => {
                                    use num_traits::{Signed, ToPrimitive, Zero};
                                    if y.is_negative() {
                                        return Err("ValueError: negative shift count".to_string());
                                    }
                                    let left = matches!(shift_op, Instruction::Shl);
                                    match y.to_u32() {
                                        Some(shift) if left => x << shift,
                                        Some(shift) => x >> shift,
                                        None if left && !x.is_zero() => {
                                            return Err("OverflowError: shift count too large".to_string())
                                        }
                                        None if x.is_negative() => BigInt::from(-1),
                                        None => BigInt::from(0),
                                    }
                                }
                            };
                            self.stack.push(Value::integer(result));
                        }
                        Instruction::BitNot => {
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            match a.as_bigint() {
                                // `~n` is `-n - 1`, which is what `!` computes on
                                // a two's-complement `i64` and what `BigInt`'s
                                // `Not` computes for any width.
                                Some(n) => self.stack.push(Value::integer(!n)),
                                None => {
                                    return Err(format!("Cannot apply '~' to {:?}", a))
                                }
                            }
                        }
                        Instruction::DeleteIndex => {
                            let index = self.stack.pop().ok_or("Stack underflow")?;
                            let container = self.stack.pop().ok_or("Stack underflow")?;
                            match (&container, &index) {
                                (Value::Dict(d), index) => {
                                    let key = self.key_of(index.clone())?;
                                    if d.borrow_mut().remove(&key).is_none() {
                                        return Err(format!("Key not found: {}", format_value(index, true)));
                                    }
                                }
                                (Value::List(l), Value::Int(i)) => {
                                    let len = l.borrow().len();
                                    let at = resolve_index(*i, len, "List")?;
                                    l.borrow_mut().remove(at);
                                }
                                _ => {
                                    return Err(format!(
                                        "Cannot delete {:?} from {:?}", index, container
                                    ))
                                }
                            }
                        }
                        Instruction::Identical => {
                            let b = self.stack.pop().ok_or("Stack underflow")?;
                            let a = self.stack.pop().ok_or("Stack underflow")?;
                            self.stack.push(Value::Bool(is_identical(&a, &b)));
                        }
                        Instruction::LoadSuperMethod(ref method) => {
                            // The enclosing method is compiled as "Class.method",
                            // so the current frame names the class to start from.
                            let current = self
                                .frames
                                .last()
                                .and_then(|f| f.func_name.clone())
                                .ok_or("super used outside a method")?;
                            let class_name = current
                                .rsplit_once('.')
                                .map(|(c, _)| c.to_string())
                                .ok_or("super used outside a method")?;
                            // `super` continues along the receiver's own MRO, so
                            // a mixin's `super` reaches its sibling rather than
                            // its own base — the point of a linearization.
                            let receiver_class = self
                                .local(0)
                                .and_then(|v| match v {
                                    Value::Object(c, _) => Some(c.clone()),
                                    _ => None,
                                })
                                .unwrap_or_else(|| class_name.as_str().into());
                            let order = self.mro(&receiver_class);
                            let after = order
                                .iter()
                                .position(|c| *c == class_name)
                                .map(|i| i + 1)
                                .unwrap_or(0);
                            let parent = order.get(after).cloned().ok_or_else(|| {
                                format!("Class {} has no parent to call super on", class_name)
                            })?;
                            if method == "init" && is_error_type(&parent) {
                                let receiver = self
                                    .local(0)
                                    .cloned()
                                    .ok_or("super used outside a method")?;
                                self.stack.push(Value::BoundNative(std::rc::Rc::new((
                                    receiver,
                                    "init",
                                    error_init,
                                ))));
                            } else {
                                let entry = self
                                    .method_entry(&parent, method)
                                    .ok_or_else(|| format!("No method {} on {}", method, parent))?;

                                // `self` is always slot 0 of a method frame.
                                let receiver = self
                                    .local(0)
                                    .cloned()
                                    .ok_or("super used outside a method")?;
                                let Value::Object(actual_class, obj_ref) = receiver else {
                                    return Err("super requires a method receiver".to_string());
                                };
                                // Look the method up starting at the parent, but keep the
                                // receiver's real class so `self` stays virtual.
                                self.stack.push(Value::bound_method(obj_ref, actual_class, entry));
                            }
                        }
                        Instruction::Pop => {
                            self.stack.pop();
                        }
                        Instruction::Dup => {
                            let top = self.stack.last().ok_or("Stack underflow")?.clone();
                            self.stack.push(top);
                        }
                        Instruction::Dup2 => {
                            let len = self.stack.len();
                            if len < 2 {
                                return Err("Stack underflow".to_string());
                            }
                            let lower = self.stack[len - 2].clone();
                            let upper = self.stack[len - 1].clone();
                            self.stack.push(lower);
                            self.stack.push(upper);
                        }
                        Instruction::Store(ref name) => {
                            let val = self.stack.pop().ok_or("Stack underflow")?;
                            self.globals.insert(name.clone(), val);
                        }
                        Instruction::StoreLocal(slot) => {
                            let val = self.stack.pop().ok_or("Stack underflow")?;
                            let target = self
                                .local_mut(slot)
                                .ok_or_else(|| format!("Local slot {} out of range", slot))?;
                            *target = val;
                        }
                        Instruction::LoadLocal(slot) => {
                            let value = self
                                .local(slot)
                                .ok_or_else(|| format!("Local slot {} out of range", slot))?
                                .clone();
                            self.stack.push(value);
                        }
                        Instruction::StoreGlobal(ref name) => {
                            let val = self.stack.pop().ok_or("Stack underflow")?;
                            let binds_class = matches!(val, Value::Class(..));
                            // Rebinding is the common case, and needs no new key.
                            let old = match self.globals.get_mut(name) {
                                Some(slot) => Some(std::mem::replace(slot, val)),
                                None => self.globals.insert(name.clone(), val),
                            };
                            if binds_class || matches!(old, Some(Value::Class(..))) {
                                self.invalidate_class_caches();
                            }
                        }
                        Instruction::LoadModuleGlobal(ref slot) => {
                            let Value::Dict(namespace) = &slot.namespace else {
                                return Err("Corrupt module namespace".to_string());
                            };
                            let value = namespace.borrow().get(&slot.key).cloned();
                            match value {
                                Some(value) => self.stack.push(value),
                                None => return Err(format!("Var {} not found", slot.qualified)),
                            }
                        }
                        Instruction::StoreModuleGlobal(ref slot) => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let Value::Dict(namespace) = &slot.namespace else {
                                return Err("Corrupt module namespace".to_string());
                            };
                            let binds_class = matches!(value, Value::Class(..));
                            let old = namespace.borrow_mut().insert(slot.key.clone(), value);
                            if binds_class || matches!(old, Some(Value::Class(..))) {
                                self.invalidate_class_caches();
                            }
                        }
                        // A fused call whose fast path did not apply is the
                        // `LoadGlobal` it replaced (`unfused` leaves it, to
                        // spare copying the name).
                        Instruction::LoadGlobal(ref name) | Instruction::CallGlobal(ref name, _) => {
                            if let Some(val) = self.globals.get(name) {
                                self.stack.push(val.clone());
                            } else if self.functions.contains_key(name) {
                                // Normally bound in the globals already; this
                                // is a function the globals lost (a `del`).
                                let function = self.function_ref(name)?;
                                self.stack.push(Value::Function(function));
                            } else {
                                return Err(format!("Var {} not found", name));
                            }
                        }
                        Instruction::LoadCell(slot) => {
                            let frame = self.frames.last().ok_or("No frame")?;
                            let value = match frame.cells.get(&slot) {
                                Some(cell) => cell.borrow().clone(),
                                // Not yet celled: the slot still holds the value
                                // directly, e.g. before the closure was built.
                                None => self
                                    .local(slot)
                                    .ok_or_else(|| format!("Local slot {} out of range", slot))?
                                    .clone(),
                            };
                            self.stack.push(value);
                        }
                        Instruction::StoreCell(slot) => {
                            let val = self.stack.pop().ok_or("Stack underflow")?;
                            let frame = self.frames.last_mut().ok_or("No frame")?;
                            match frame.cells.get(&slot) {
                                Some(cell) => *cell.borrow_mut() = val,
                                None => {
                                    // First write creates the cell, so any closure
                                    // built later shares this same variable.
                                    frame.cells.insert(slot, Rc::new(RefCell::new(val)));
                                }
                            }
                        }
                        Instruction::LoadCaptured(idx) => {
                            let frame = self.frames.last().ok_or("No frame")?;
                            let cell = frame
                                .captured
                                .get(idx as usize)
                                .ok_or_else(|| format!("Captured slot {} out of range", idx))?;
                            let value = cell.borrow().clone();
                            self.stack.push(value);
                        }
                        Instruction::StoreCaptured(idx) => {
                            let val = self.stack.pop().ok_or("Stack underflow")?;
                            let frame = self.frames.last().ok_or("No frame")?;
                            let cell = frame
                                .captured
                                .get(idx as usize)
                                .ok_or_else(|| format!("Captured slot {} out of range", idx))?;
                            *cell.borrow_mut() = val;
                        }
                        Instruction::MakeClosure(ref function, ref sources) => {
                            let mut captured = Vec::with_capacity(sources.len());
                            for src in sources.iter() {
                                let cell = match *src {
                                    crate::instructions::CaptureSrc::Cell(slot) => {
                                        // Promote the slot to a cell on first
                                        // capture, seeding it with the current value.
                                        let seed = self.local(slot).cloned().unwrap_or(Value::Nil);
                                        let frame = self.frames.last_mut().ok_or("No frame")?;
                                        frame
                                            .cells
                                            .entry(slot)
                                            .or_insert_with(|| Rc::new(RefCell::new(seed)))
                                            .clone()
                                    }
                                    crate::instructions::CaptureSrc::Captured(idx) => {
                                        let frame = self.frames.last().ok_or("No frame")?;
                                        frame
                                            .captured
                                            .get(idx as usize)
                                            .ok_or_else(|| {
                                                format!("Captured slot {} out of range", idx)
                                            })?
                                            .clone()
                                    }
                                };
                                captured.push(cell);
                            }
                            self.stack.push(Value::Closure(Rc::new(
                                crate::instructions::ClosureData { function: self.function_ref(function)?, captured },
                            )));
                        }
                        Instruction::DeclareGlobal(_) => {
                            // Resolved at compile time: the resolver simply does not
                            // give these names a slot, so assignments to them already
                            // emit StoreGlobal. Nothing to do at runtime.
                        }
                        // Legacy name-keyed access. The compiler no longer emits
                        // these; kept so old bytecode still runs.
                        Instruction::Load(ref name) => {
                            if let Some(val) = self.globals.get(name) {
                                self.stack.push(val.clone());
                            } else if self.functions.contains_key(name) {
                                let function = self.function_ref(name)?;
                                self.stack.push(Value::Function(function));
                            } else {
                                return Err(format!("Var {} not found", name));
                            }
                        }
                        Instruction::Jump(target) => {
                            pc = target;
                        }
                        Instruction::JumpIfFalse(target) => {
                            let val = self.stack.pop().ok_or("Stack underflow")?;
                            if !is_truthy(&val) {
                                pc = target;
                            }
                        }
                        Instruction::JumpIfTrue(target) => {
                            let val = self.stack.pop().ok_or("Stack underflow")?;
                            if is_truthy(&val) {
                                pc = target;
                            }
                        }
                        Instruction::Len => {
                            let val = self.stack.pop().ok_or("Stack underflow")?;
                            // `len(x)` compiles to this instruction unless a local
                            // shadows the name, which the compiler can see. A
                            // module-level `def len` or `len = ...` it cannot --
                            // nor one from an earlier REPL entry -- so the name is
                            // checked here, and whatever it is bound to now is
                            // what gets called. (`VM::new` drops the builtin when
                            // a user function takes its name.)
                            if !matches!(self.globals.get("len"), Some(Value::NativeFunction(_))) {
                                let callee = match self.globals.get("len") {
                                    Some(bound) => bound.clone(),
                                    None if self.functions.contains_key("len") => {
                                        Value::Function(self.function_ref("len")?)
                                    }
                                    None => return Err("Var len not found".to_string()),
                                };
                                if let Some(frame) = self.frames.last_mut() {
                                    frame.pc = pc;
                                }
                                let result = self.call_value(&callee, vec![val])?;
                                self.stack.push(result);
                                return Ok(());
                            }
                            if let Some(start) = self.dispatch_dunder(&val, "__len__", Vec::new, pc)? {
                                pc = start;
                                return Ok(());
                            }
                            let len = match val {
                                Value::Str(s) => s.char_count() as i64,
                                // Bytes, not characters -- which is the whole
                                // reason to have the type.
                                Value::Bytes(ref b) => b.len() as i64,
                                Value::List(l) => l.borrow().len() as i64,
                                Value::Tuple(t) => t.len() as i64,
                                Value::Set(ref set) => set.borrow().len() as i64,
                                Value::Range(r) => {
                                    crate::instructions::range_len(r.0, r.1, r.2) as i64
                                }
                                Value::Dict(d) => d.borrow().len() as i64,
                                _ => return Err(format!("TypeError: object of type '{}' has no len()", type_name(&val))),
                            };
                            self.stack.push(Value::Int(len));
                        }
                        Instruction::Halt => {
                            // Only ever reached at `base_depth` 0: `Halt` sits
                            // after the global statements, and a nested run is
                            // always inside a function body.
                            self.frames.truncate(base_depth);
                            self.sync_base();
                            return Ok(());
                        }
                        Instruction::CallDynamic(how, ref kw_names) => {
                            let callee = self.stack.pop().ok_or("Stack underflow")?;

                            // `f(**d)` names its keywords at run time, so they
                            // cannot come from the instruction. This holds them
                            // for as long as `kw` borrows them.
                            let mut runtime_kw: Option<Vec<String>> = None;

                            // The dict sits above the keyword values, so it comes
                            // off first.
                            let mut extra: Vec<(String, Value)> = Vec::new();
                            if let Args::SpreadMap(_) = how {
                                let packed = self.stack.pop().ok_or("Stack underflow")?;
                                let Value::Dict(map) = packed else {
                                    return Err(format!(
                                        "keyword unpacking expects a dict, got {}",
                                        type_name(&packed)
                                    ));
                                };
                                let borrowed = map.borrow();
                                // In the dict's own (insertion) order, as Python
                                // passes them -- which is what `**kwargs` then
                                // receives.
                                let pairs: Vec<(&Key, &Value)> = borrowed.iter().collect();
                                for (key, value) in pairs {
                                    let Key::Str(name) = key else {
                                        return Err(format!(
                                            "keywords must be strings, got {:?}",
                                            key
                                        ));
                                    };
                                    extra.push((String::from(name.clone()), value.clone()));
                                }
                            }

                            let keyword_count = match how {
                                Args::Fixed(n) | Args::Spread(n) | Args::SpreadMap(n) => n,
                            };
                            // The operands are the top of the stack, in order:
                            // one move, rather than a pop each and a reverse.
                            let first = self
                                .stack
                                .len()
                                .checked_sub(keyword_count)
                                .ok_or("Stack underflow")?;
                            let mut args = self.stack.split_off(first);
                            if !matches!(how, Args::Fixed(_)) {
                                // The positional arguments were gathered into one
                                // list, because `f(*xs)` cannot know how many
                                // there are until `xs` exists.
                                let packed = self.stack.pop().ok_or("Stack underflow")?;
                                let Value::List(items) = packed else {
                                    return Err(format!(
                                        "argument unpacking expects a list, got {}",
                                        type_name(&packed)
                                    ));
                                };
                                let mut positional = items.borrow().clone();
                                positional.append(&mut args);
                                args = positional;
                            }

                            if !extra.is_empty() {
                                let mut names: Vec<String> =
                                    kw_names.as_ref().map(|n| (**n).clone()).unwrap_or_default();
                                for (name, value) in extra {
                                    if names.contains(&name) {
                                        return Err(format!(
                                            "got multiple values for keyword argument '{}'",
                                            name
                                        ));
                                    }
                                    names.push(name);
                                    args.push(value);
                                }
                                runtime_kw = Some(names);
                            }
                            let kw: Option<&[String]> = match &runtime_kw {
                                Some(names) => Some(names.as_slice()),
                                None => kw_names.as_ref().map(|n| n.as_slice()),
                            };

                            // An object whose class defines `__call__` is called
                            // through it, as in Python.
                            let callee = match callee {
                                Value::Type(ref name) => self.type_constructor(name)?,
                                Value::Object(ref class, ref fields) => {
                                    match self.method_entry(class, "__call__") {
                                        Some(entry) => Value::bound_method(
                                            Rc::clone(fields),
                                            Rc::clone(class),
                                            entry,
                                        ),
                                        None => callee,
                                    }
                                }
                                other => other,
                            };
                            match callee {
                                Value::NativeFunction(func) => {
                                    // Builtins are Rust fn pointers over a flat
                                    // Vec, with no parameter names to match.
                                    if let Some(names) = kw {
                                        return Err(format!(
                                            "Builtin functions do not accept keyword arguments (got '{}')",
                                            names[0]
                                        ));
                                    }
                                    let result = self.call_native(func, args)?;
                                    self.stack.push(result);
                                }
                                Value::Closure(closure) => {
                                    let function = &closure.function;
                                    let start_pc = function.start;
                                    let sig = Rc::clone(&function.sig);
                                    let slots = bind_arguments(&sig, args, kw, None, &function.name)?;
                                    let frame = Frame {
                                        pc: start_pc,
                                        base: 0,
                                        locals: 0,
                                        cells: FastMap::default(),
                                        captured: closure.captured.clone(),
                                        func_name: Some(Rc::clone(&function.name)),
                                        discard_return: false,
                                    };
                                    // A generator function does not run when
                                    // called; the frame becomes the generator.
                                    if sig.is_async {
                                        self.stack.push(Self::new_coroutine(frame, slots));
                                    } else if sig.is_generator {
                                        self.stack.push(Self::new_generator(frame, slots));
                                    } else {
                                        self.frames.last_mut().unwrap().pc = pc;
                                        self.enter_frame(frame, slots)?;
                                        pc = start_pc;
                                    }
                                }
                                Value::NativeVm(def, receiver) => {
                                    // The one builtin shape that accepts keywords,
                                    // because it carries parameter names.
                                    let mut full = Vec::with_capacity(args.len() + 1);
                                    if let Some(r) = receiver {
                                        full.push((*r).clone());
                                    }
                                    full.extend(args);
                                    let bound = def.bind(full, kw)?;
                                    // The arguments were popped off the stack, so
                                    // a literal passed straight in (`sorted([..],
                                    // key=f)`) is held by nothing else while the
                                    // builtin calls back into Blaze code.
                                    self.native_roots.extend(bound.iter().cloned());
                                    // Sync the caller's pc so a traceback raised
                                    // inside the callback points at this call.
                                    if let Some(frame) = self.frames.last_mut() {
                                        frame.pc = pc;
                                    }
                                    let result = (def.func)(self, bound)?;
                                    self.stack.push(result);
                                }
                                Value::BoundNative(bound) => {
                                    let (receiver, _, func) = &*bound;
                                    let func = *func;
                                    if let Some(names) = kw {
                                        return Err(format!(
                                            "Builtin methods do not accept keyword arguments (got '{}')",
                                            names[0]
                                        ));
                                    }
                                    // The receiver becomes the first argument, so
                                    // `xs.append(1)` is exactly `append(xs, 1)`.
                                    let mut full = Vec::with_capacity(args.len() + 1);
                                    full.push((*receiver).clone());
                                    full.extend(args);
                                    let result = self.call_native(func, full)?;
                                    self.stack.push(result);
                                }
                                Value::BoundMethod(ref bound) => {
                                    let crate::instructions::BoundMethodValue {
                                        fields: obj_ref,
                                        class: actual_class,
                                        entry,
                                    } = &**bound;
                                    // Resolved when the method was bound: no
                                    // lookups left to do.
                                    let func_name: &str = &entry.mangled;
                                    let start_pc = entry.start;
                                    let sig = entry.sig.clone()
                                        .ok_or_else(|| format!("No parameter info for method {}", func_name))?;

                                    // The receiver keeps its real class, so calls it
                                    // makes on `self` still find overrides.
                                    let receiver = Value::Object(actual_class.clone(), obj_ref.clone());
                                    let new_variables =
                                        bind_arguments(&sig, args, kw, Some(receiver), func_name)?;
                                    let frame = Frame {
                                        pc: start_pc,
                                        base: 0,
                                        locals: 0,
                                        cells: FastMap::default(),
                                        captured: Vec::new(),
                                        func_name: Some(Rc::clone(&entry.mangled)),
                                        discard_return: false,
                                    };
                                    if sig.is_async {
                                        self.stack.push(Self::new_coroutine(frame, new_variables));
                                    } else if sig.is_generator {
                                        self.stack.push(Self::new_generator(frame, new_variables));
                                    } else {
                                        self.frames.last_mut().unwrap().pc = pc;
                                        self.enter_frame(frame, new_variables)?;
                                        pc = start_pc;
                                    }
                                }
                                Value::Class(ref class) => {
                                    let class_name = &class.name;
                                    // `Rect(3, 4)` as well as `new Rect(3, 4)`. The
                                    // `new` keyword stays the primary spelling, but a
                                    // class reached as a *value* has no keyword to
                                    // attach — `cls(...)` inside a classmethod being
                                    // the case that matters.
                                    // The same frame push `new` uses: running `init`
                                    // through `construct` instead meant a nested
                                    // dispatch loop per object, a third of all time
                                    // on object-heavy code.
                                    let class_name = class_name.clone();
                                    if let Some(start_pc) = self.begin_instance(&class_name, args, kw, pc)? {
                                        pc = start_pc;
                                    }
                                }
                                Value::BoundClassMethod(ref bound) => {
                                    let (class_name, mangled) = &**bound;
                                    // The class value is the first argument, the way
                                    // an instance is for a bound method.
                                    let class_value = self
                                        .globals
                                        .get(class_name)
                                        .cloned()
                                        .ok_or_else(|| format!("Class {} not found", class_name))?;
                                    let mut full = Vec::with_capacity(args.len() + 1);
                                    full.push(class_value);
                                    full.extend(args);
                                    let callee = Value::Function(self.function_ref(mangled)?);
                                    if let Some(frame) = self.frames.last_mut() {
                                        frame.pc = pc;
                                    }
                                    let result = self.call_value(&callee, full)?;
                                    self.stack.push(result);
                                }
                                Value::Function(function) => {
                                    // Resolved when the reference was made: no
                                    // lookups here, which is most of a call's cost
                                    // saved.
                                    let start_pc = function.start;
                                    let sig = Rc::clone(&function.sig);
                                    let new_variables = bind_arguments(&sig, args, kw, None, &function.name)?;
                                    let frame = Frame {
                                        pc: start_pc,
                                        base: 0,
                                        locals: 0,
                                        cells: FastMap::default(),
                                        captured: Vec::new(),
                                        func_name: Some(Rc::clone(&function.name)),
                                        discard_return: false,
                                    };
                                    if sig.is_async {
                                        self.stack.push(Self::new_coroutine(frame, new_variables));
                                    } else if sig.is_generator {
                                        self.stack.push(Self::new_generator(frame, new_variables));
                                    } else {
                                        self.frames.last_mut().unwrap().pc = pc;
                                        self.enter_frame(frame, new_variables)?;
                                        pc = start_pc;
                                    }
                                }
                                other => {
                                    return Err(format!(
                                        "'{}' object is not callable",
                                        type_name(&other)
                                    ))
                                }
                            }
                        }
                        // `perform_return` leaves the frame in place when a
                        // `finally` must run first, so the depth check below is
                        // what decides whether this run is finished — not merely
                        // whether a frame was popped.
                        Instruction::Yield => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let mut frame = self.frames.pop().ok_or("No frame to suspend")?;
                            self.sync_base();
                            // `pc` already points past this instruction, so resuming
                            // continues after the yield.
                            frame.pc = pc;
                            self.yielded = Some(value);
                            self.suspended = Some(frame);
                            // Popping the frame is what ends the run: the depth
                            // check after this closure sees `frames.len()` back at
                            // `base_depth` and returns, with no per-instruction flag.
                            return Ok(());
                        }
                        Instruction::Return => match self.perform_return()? {
                            Some(next) if self.frames.len() > base_depth => pc = next,
                            _ => return Ok(()),
                        },
                        Instruction::MakeList(count) => {
                            let mut list = Vec::new();
                            for _ in 0..count {
                                list.push(self.stack.pop().ok_or("Stack underflow")?);
                            }
                            list.reverse();
                            self.stack.push(Value::new_list(list));
                        }
                        Instruction::MakeTuple(count) => {
                            let mut tuple = Vec::new();
                            for _ in 0..count {
                                tuple.push(self.stack.pop().ok_or("Stack underflow")?);
                            }
                            tuple.reverse();
                            self.stack.push(Value::Tuple((tuple).into()));
                        }
                        Instruction::MakeSet(count) => {
                            // Restore source order *before* deduplicating, so the
                            // first occurrence wins — matching `set()` and set
                            // comprehensions. Deduplicating while popping kept the
                            // last one instead.
                            let mut popped = Vec::with_capacity(count);
                            for _ in 0..count {
                                popped.push(self.stack.pop().ok_or("Stack underflow")?);
                            }
                            popped.reverse();
                            let set = self.set_of(popped)?;
                            self.stack.push(set);
                        }
                        Instruction::MatchTest(ref op) => {
                            let op = op.clone();
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let holds = match op {
                                MatchOp::Sequence { least, exact } => {
                                    // A string is iterable but deliberately not a
                                    // sequence *pattern*: `case [a, b]` against
                                    // "ab" is almost never the intent, and Python
                                    // excludes `str` for the same reason.
                                    let len = match &value {
                                        Value::List(l) => Some(l.borrow().len()),
                                        Value::Tuple(t) => Some(t.len()),
                                        _ => None,
                                    };
                                    match len {
                                        Some(n) if exact => n == least,
                                        Some(n) => n >= least,
                                        None => false,
                                    }
                                }
                                MatchOp::Mapping => matches!(value, Value::Dict(_)),
                                MatchOp::Has(ref key) => match &value {
                                    // An object's fields and a dict's keys share
                                    // one representation, so one test covers both.
                                    Value::Dict(d) | Value::Object(_, d) => {
                                        d.borrow().contains_key(key)
                                    }
                                    _ => false,
                                },
                                MatchOp::Singleton(want) => match (&value, want) {
                                    (Value::Nil, None) => true,
                                    (Value::Bool(b), Some(w)) => *b == w,
                                    _ => false,
                                },
                                MatchOp::Class(ref name) => match &value {
                                    Value::Object(class_name, _) => {
                                        // Through the MRO, so a subclass matches
                                        // its base's pattern.
                                        let name = self
                                            .resolve_class(name)
                                            .unwrap_or_else(|| name.clone());
                                        self.mro(class_name).contains(&name)
                                    }
                                    _ => false,
                                },
                            };
                            self.stack.push(Value::Bool(holds));
                        }
                        Instruction::SendIter(target) => {
                            let iter = self.stack.pop().ok_or("Stack underflow")?;
                            let sent = self.stack.pop().ok_or("Stack underflow")?;
                            let Value::Iterator(state) = iter else {
                                return Err(format!(
                                    "yield from expects an iterator, got {}",
                                    type_name(&iter)
                                ));
                            };
                            // A generator sub-iterator is resumed *with* the sent
                            // value, which is the whole reason `yield from` cannot
                            // be a `for` loop. Anything else — a list, a range, a
                            // user `__next__` — has nowhere to put it, so it is
                            // dropped, as CPython drops it for a non-generator.
                            let gen = match &*state.borrow() {
                                IterState::Gen(gen) => Some(gen.clone()),
                                _ => None,
                            };
                            let (next, returned) = match gen {
                                Some(gen) => {
                                    let next = self.resume_generator(&gen, sent)?;
                                    let returned = gen.borrow().returned.clone();
                                    (next, returned)
                                }
                                // A plain iterator has no return value; `yield from
                                // [1, 2]` evaluates to nil.
                                None => (self.advance_iterator(&state)?, Value::Nil),
                            };
                            match next {
                                Some(item) => self.stack.push(item),
                                None => {
                                    self.stack.push(returned);
                                    pc = target;
                                }
                            }
                        }
                        Instruction::GetIter => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let iter = self.make_iterator(value)?;
                            self.stack.push(iter);
                        }
                        Instruction::ForIter(target) => {
                            let iter = self.stack.pop().ok_or("Stack underflow")?;
                            let Value::Iterator(state) = iter else {
                                return Err(format!(
                                    "ForIter expects an iterator, got {}",
                                    type_name(&iter)
                                ));
                            };
                            match self.advance_iterator(&state)? {
                                Some(item) => self.stack.push(item),
                                None => pc = target,
                            }
                        }
                        Instruction::MakeDict(count) => {
                            // Pairs come off the stack last-first, so they are
                            // staged and then inserted in source order: on a
                            // duplicate key the *later* entry must win, as in
                            // Python. `{1: "a", true: "b"}` is such a duplicate,
                            // since `true` and `1` are one key.
                            let mut pairs = Vec::with_capacity(count);
                            for _ in 0..count {
                                let v = self.stack.pop().ok_or("Stack underflow")?;
                                let k = self.stack.pop().ok_or("Stack underflow")?;
                                pairs.push((self.key_of(k)?, v));
                            }
                            let mut dict = crate::instructions::FieldMap::with_capacity(pairs.len());
                            for (k, v) in pairs.into_iter().rev() {
                                dict.insert(k, v);
                            }
                            // Registered, so the collector can reach it.
                            self.stack.push(Value::new_dict(dict));
                        }
                        Instruction::Index => {
                            let index_val = self.stack.pop().ok_or("Stack underflow")?;
                            let array_val = self.stack.pop().ok_or("Stack underflow")?;

                            if let Some(start) =
                                self.dispatch_dunder(&array_val, "__getitem__", || vec![index_val.clone()], pc)?
                            {
                                pc = start;
                                return Ok(());
                            }

                            match array_val {
                                Value::List(l) => {
                                    if let Value::Int(idx) = index_val {
                                        let item = resolve_index(idx, l.borrow().len(), "List")?;
                                        let elem = l.borrow()[item].clone(); self.stack.push(elem);
                                    } else {
                                        return Err(index_error(&index_val, "List"));
                                    }
                                }
                                Value::Tuple(t) => {
                                    if let Value::Int(idx) = index_val {
                                        let item = resolve_index(idx, t.len(), "Tuple")?;
                                        self.stack.push(t[item].clone());
                                    } else {
                                        return Err(index_error(&index_val, "Tuple"));
                                    }
                                }
                                Value::Range(range) => {
                                    let (start, stop, step) = *range;
                                    if let Value::Int(idx) = index_val {
                                        let len = crate::instructions::range_len(start, stop, step);
                                        let item = resolve_index(idx, len, "Range")?;
                                        // Arithmetic, so the loop never walks the
                                        // range to reach an element.
                                        self.stack
                                            .push(Value::Int(start + item as i64 * step));
                                    } else {
                                        return Err(index_error(&index_val, "Range"));
                                    }
                                }
                                Value::Bytes(ref b) => {
                                    if let Value::Int(idx) = index_val {
                                        let at = resolve_index(idx, b.len(), "Bytes")?;
                                        self.stack.push(Value::Int(b[at] as i64));
                                        return Ok(());
                                    }
                                    return Err(index_error(&index_val, "Bytes"));
                                }
                                Value::Str(s) => {
                                    if let Value::Int(idx) = index_val {
                                        // O(1) for ASCII text; see `Text::char_at`.
                                        let item = resolve_index(idx, s.char_count(), "String")?;
                                        let c = s.char_at(item).ok_or("String index out of range")?;
                                        self.stack.push(Value::Str(crate::text::Text::from(c)));
                                    } else {
                                        return Err(index_error(&index_val, "String"));
                                    }
                                }
                                Value::Dict(d) => {
                                    let key = self.key_of(index_val)?;
                                    let found = d.borrow().get(&key).cloned();
                                    match found {
                                        Some(val) => self.stack.push(val),
                                        None => {
                                            return Err(format!(
                                                "Key not found: {}",
                                                format_value(&key.to_value(), true)
                                            ))
                                        }
                                    }
                                }
                                _ => return Err("Cannot index this type".to_string()),
                            }
                        }
                        Instruction::WithEnter => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            if let Some(start) =
                                self.dispatch_dunder(&value, "__enter__", Vec::new, pc)?
                            {
                                pc = start;
                                return Ok(());
                            }
                            // No protocol: the value binds as-is, which is what
                            // makes `with open(...) as f` work.
                            self.stack.push(value);
                        }
                        Instruction::WithExit => {
                            // Stack: the context value, then why the block was
                            // left (a `finally` reason). Leaves the reason
                            // `EndFinally` should act on.
                            use crate::instructions::finally_reason::RAISE;
                            let reason = self.stack.pop().ok_or("Stack underflow")?;
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let error = match &reason {
                                Value::Tuple(parts)
                                    if parts.len() == 2 && parts[0] == Value::Int(RAISE) =>
                                {
                                    Some(parts[1].clone())
                                }
                                _ => None,
                            };
                            let exit = match &value {
                                Value::Object(class, _) => self.find_method(class, "__exit__"),
                                _ => None,
                            };
                            if let Some((mangled, _)) = exit {
                                // Python's protocol: `__exit__(type, value,
                                // traceback)`, all nil when the block finished
                                // normally. Called re-entrantly so its answer
                                // can be read here: a truthy return while an
                                // error is in flight swallows the error.
                                //
                                // Blaze code predating the protocol writes
                                // `def __exit__(self)`; that still works, and
                                // is called with no arguments.
                                let takes_arguments = self
                                    .function_params
                                    .get(&mangled)
                                    .is_none_or(|sig| sig.params.len() > 1 || sig.vararg.is_some());
                                let args = match &error {
                                    _ if !takes_arguments => Vec::new(),
                                    Some(e) => {
                                        let kind = (crate::callbacks::TYPE.func)(self, vec![e.clone()])?;
                                        vec![kind, e.clone(), Value::Nil]
                                    }
                                    None => vec![Value::Nil, Value::Nil, Value::Nil],
                                };
                                let answer = self.call_dunder_value(&value, "__exit__", args)?;
                                let suppress = error.is_some() && is_truthy(&answer);
                                self.stack.push(if suppress { Value::Nil } else { reason });
                            } else {
                                // A file object's `__exit__` is its `close`.
                                if crate::files::is_file(&value) {
                                    crate::files::close(&value);
                                }
                                self.stack.push(reason);
                            }
                        }
                        Instruction::SetSlice | Instruction::DeleteSlice => {
                            let assigning = matches!(instruction, Instruction::SetSlice);
                            let replacement = if assigning {
                                Some(self.stack.pop().ok_or("Stack underflow")?)
                            } else {
                                None
                            };
                            let step_val = self.stack.pop().ok_or("Stack underflow")?;
                            let end_val = self.stack.pop().ok_or("Stack underflow")?;
                            let start_val = self.stack.pop().ok_or("Stack underflow")?;
                            let target = self.stack.pop().ok_or("Stack underflow")?;

                            let bound = |v: Value, what: &str| match v {
                                Value::Nil => Ok(None),
                                Value::Int(i) => Ok(Some(i)),
                                other => Err(format!(
                                    "Slice {} must be an integer, got {}",
                                    what,
                                    type_name(&other)
                                )),
                            };
                            let start = bound(start_val, "start")?;
                            let end = bound(end_val, "end")?;
                            let step = bound(step_val, "step")?.unwrap_or(1);

                            let Value::List(list) = target else {
                                return Err(format!(
                                    "Cannot assign to a slice of {}",
                                    type_name(&target)
                                ));
                            };

                            let len = list.borrow().len();
                            let mut indices = slice_indices(start, end, step, len)?;

                            match replacement {
                                Some(value) => {
                                    let items = try_sequence_items(&value)?
                                        .ok_or_else(|| {
                                            format!(
                                                "Can only assign a sequence to a slice, got {}",
                                                type_name(&value)
                                            )
                                        })?;

                                    if step == 1 {
                                        // Contiguous: splice, so the length may change.
                                        let at = indices.first().copied().unwrap_or_else(|| {
                                            // An empty selection still has an
                                            // insertion point.
                                            slice_insert_point(start, len)
                                        });
                                        let mut borrowed = list.borrow_mut();
                                        borrowed.drain(at..at + indices.len());
                                        for (offset, item) in items.into_iter().enumerate() {
                                            borrowed.insert(at + offset, item);
                                        }
                                    } else {
                                        // Extended: one-for-one, as in Python.
                                        if items.len() != indices.len() {
                                            return Err(format!(
                                                "Cannot assign {} value(s) to an extended slice of size {}",
                                                items.len(),
                                                indices.len()
                                            ));
                                        }
                                        let mut borrowed = list.borrow_mut();
                                        for (i, item) in indices.iter().zip(items) {
                                            borrowed[*i] = item;
                                        }
                                    }
                                }
                                None => {
                                    // Remove high-to-low so earlier removals do not
                                    // shift the indices still to be removed.
                                    indices.sort_unstable();
                                    let mut borrowed = list.borrow_mut();
                                    for i in indices.into_iter().rev() {
                                        borrowed.remove(i);
                                    }
                                }
                            }
                        }
                        Instruction::ImportMember(ref module, ref name) => {
                            let source = self.stack.last().ok_or("Stack underflow")?;
                            let Value::Dict(d) = source else {
                                return Err(format!(
                                    "Cannot import from '{}': it is a {}, not a module",
                                    module,
                                    type_name(source)
                                ));
                            };
                            let member = d.borrow().get_str(name).cloned();
                            match member {
                                Some(v) => self.stack.push(v),
                                None => {
                                    return Err(format!(
                                        "Cannot import '{}' from '{}'",
                                        name, module
                                    ))
                                }
                            }
                        }
                        Instruction::AppendTo => {
                            let item = self.stack.pop().ok_or("Stack underflow")?;
                            let target = self.stack.pop().ok_or("Stack underflow")?;
                            match target {
                                Value::List(l) => l.borrow_mut().push(item),
                                other => {
                                    return Err(format!("Cannot append to {}", type_name(&other)))
                                }
                            }
                        }
                        Instruction::InsertInto => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let key = self.stack.pop().ok_or("Stack underflow")?;
                            let target = self.stack.pop().ok_or("Stack underflow")?;
                            match (target, key) {
                                (Value::Dict(d), k) => {
                                    let key = self.key_of(k)?;
                                    d.borrow_mut().insert(key, value);
                                }
                                (other, _) => {
                                    return Err(format!("Cannot insert into {}", type_name(&other)))
                                }
                            }
                        }
                        Instruction::ToList => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            // The full definition of iterable, not
                            // `sequence_items` — this backs `f(*xs)`, and a
                            // generator or a lazy `map` is exactly what gets
                            // spread. The match-pattern `...rest` that also
                            // emits this only ever holds a slice, so nothing is
                            // lost by taking the wider route there.
                            let items = self.iterable_to_vec(&value)?;
                            self.stack.push(Value::new_list(items));
                        }
                        Instruction::ToSet => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let items = try_sequence_items(&value)?
                                .ok_or_else(|| format!("Cannot build a set from {}", type_name(&value)))?;
                            let mut unique: Vec<Value> = Vec::new();
                            for item in items {
                                unique.push(item);
                            }
                            let set = self.set_of(unique)?;
                            self.stack.push(set);
                        }
                        Instruction::Unpack(count) => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            // Any iterable, as in Python: `a, b = gen()` drains
                            // the generator. A non-iterable is a `TypeError`.
                            let items = match self.iterable_to_vec(&value) {
                                Ok(items) => items,
                                Err(e) if e.contains("is not iterable") => {
                                    let message = format!(
                                        "cannot unpack non-iterable {} object",
                                        type_name(&value)
                                    );
                                    self.pending_error = Some(typed_error("TypeError", &message));
                                    return Err(message);
                                }
                                Err(e) => return Err(e),
                            };
                            // A wrong count is a `ValueError`, with CPython's words.
                            if items.len() != count {
                                let message = if items.len() > count {
                                    format!("too many values to unpack (expected {})", count)
                                } else {
                                    format!(
                                        "not enough values to unpack (expected {}, got {})",
                                        count,
                                        items.len()
                                    )
                                };
                                self.pending_error = Some(typed_error("ValueError", &message));
                                return Err(message);
                            }
                            // Pushed in order, so the reverse-order stores that
                            // follow bind left to right.
                            for item in items {
                                self.stack.push(item);
                            }
                        }
                        Instruction::UnpackStar { before, after } => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let mut items = match self.iterable_to_vec(&value) {
                                Ok(items) => items,
                                Err(e) if e.contains("is not iterable") => {
                                    let message = format!(
                                        "cannot unpack non-iterable {} object",
                                        type_name(&value)
                                    );
                                    self.pending_error = Some(typed_error("TypeError", &message));
                                    return Err(message);
                                }
                                Err(e) => return Err(e),
                            };
                            if items.len() < before + after {
                                let message = format!(
                                    "not enough values to unpack (expected at least {}, got {})",
                                    before + after,
                                    items.len()
                                );
                                self.pending_error = Some(typed_error("ValueError", &message));
                                return Err(message);
                            }
                            // In order -- head, the starred list, tail -- so the
                            // reverse-order stores that follow bind left to right.
                            let tail = items.split_off(items.len() - after);
                            let middle = items.split_off(before);
                            self.stack.extend(items);
                            self.stack.push(Value::new_list(middle));
                            self.stack.extend(tail);
                        }
                        Instruction::Slice => {
                            let step_val = self.stack.pop().ok_or("Stack underflow")?;
                            let end_val = self.stack.pop().ok_or("Stack underflow")?;
                            let start_val = self.stack.pop().ok_or("Stack underflow")?;
                            let array_val = self.stack.pop().ok_or("Stack underflow")?;

                            let bound = |v: Value, what: &str| match v {
                                Value::Nil => Ok(None),
                                Value::Int(i) => Ok(Some(i)),
                                other => Err(format!(
                                    "Slice {} must be an integer, got {}",
                                    what,
                                    type_name(&other)
                                )),
                            };
                            let start = bound(start_val, "start")?;
                            let end = bound(end_val, "end")?;
                            let step = bound(step_val, "step")?.unwrap_or(1);

                            match array_val {
                                Value::List(l) => {
                                    let items = l.borrow();
                                    let picked = slice_indices(start, end, step, items.len())?
                                        .into_iter()
                                        .map(|i| items[i].clone())
                                        .collect();
                                    drop(items);
                                    self.stack.push(Value::new_list(picked));
                                }
                                Value::Tuple(t) => {
                                    let picked = slice_indices(start, end, step, t.len())?
                                        .into_iter()
                                        .map(|i| t[i].clone())
                                        .collect();
                                    self.stack.push(Value::Tuple(picked));
                                }
                                Value::Range(range) => {
                                    let (rstart, rstop, rstep) = *range;
                                    let len = crate::instructions::range_len(rstart, rstop, rstep);
                                    let picked = slice_indices(start, end, step, len)?
                                        .into_iter()
                                        .map(|i| Value::Int(rstart + i as i64 * rstep))
                                        .collect();
                                    self.stack.push(Value::new_list(picked));
                                }
                                Value::Bytes(ref b) => {
                                    // A slice of bytes is bytes, where a single
                                    // index is an integer -- Python's asymmetry,
                                    // and the reason `b[0:1]` is the way to get
                                    // one byte back as bytes.
                                    let picked: Vec<u8> = slice_indices(start, end, step, b.len())?
                                        .into_iter()
                                        .map(|i| b[i])
                                        .collect();
                                    self.stack.push(Value::Bytes(Rc::new(picked)));
                                }
                                // ASCII text is sliced by bytes, in time
                                // proportional to the slice rather than the
                                // whole string.
                                Value::Str(s) if s.is_ascii_text() => {
                                    let bytes = s.as_bytes();
                                    let picked: String = slice_indices(start, end, step, bytes.len())?
                                        .into_iter()
                                        .map(|i| bytes[i] as char)
                                        .collect();
                                    self.stack.push(Value::Str(crate::text::Text::from(picked)));
                                }
                                Value::Str(s) => {
                                    let chars: Vec<char> = s.chars().collect();
                                    let picked: String = slice_indices(start, end, step, chars.len())?
                                        .into_iter()
                                        .map(|i| chars[i])
                                        .collect();
                                    self.stack.push(Value::Str(crate::text::Text::from(picked)));
                                }
                                other => {
                                    return Err(format!("Cannot slice {}", type_name(&other)))
                                }
                            }
                        }
                        Instruction::SetIndex => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let index_val = self.stack.pop().ok_or("Stack underflow")?;
                            let array_val = self.stack.pop().ok_or("Stack underflow")?;

                            if let Some(start) = self.dispatch_dunder(
                                &array_val,
                                "__setitem__",
                                || vec![index_val.clone(), value.clone()],
                                pc,
                            )? {
                                // Index assignment is a statement, so the method's
                                // return value is dropped and nothing is left behind.
                                self.frames.last_mut().ok_or("No frame")?.discard_return = true;
                                pc = start;
                                return Ok(());
                            }

                            match array_val {
                                Value::Dict(d) => {
                                    let key = self.key_of(index_val)?;
                                    d.borrow_mut().insert(key, value);
                                }
                                Value::List(l) => {
                                    let Value::Int(idx) = index_val else {
                                        return Err(index_error(&index_val, "List"));
                                    };
                                    let len = l.borrow().len();
                                    let item = resolve_index(idx, len, "List")?;
                                    l.borrow_mut()[item] = value;
                                }
                                other => return Err(format!(
                                    "TypeError: '{}' object does not support item assignment",
                                    type_name(&other)
                                )),
                            }
                        }
                        Instruction::SetupTry(catch_pc, finally_pc) => {
                            let frame_depth = self.frames.len();
                            let stack_depth = self.stack.len();
                            self.try_handlers.push((frame_depth, stack_depth, catch_pc, finally_pc));
                        }
                        Instruction::Throw => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let value = match value {
                                Value::NativeFunction(f) => f(Vec::new()).unwrap_or(value),
                                other => other,
                            };
                            return Err(self.raise(value));
                        }
                        Instruction::EndFinally => {
                            use crate::instructions::finally_reason::{JUMP, RAISE, RETURN};
                            // The reason this block was entered, parked by the
                            // compiler in the statement's own temporary.
                            let reason = self.stack.pop().ok_or("Stack underflow")?;
                            let (kind, payload) = match reason {
                                // Fallen into from the end of the `try`.
                                Value::Nil => return Ok(()),
                                Value::Tuple(parts) if parts.len() == 2 => {
                                    let payload = parts[1].clone();
                                    match parts.first().cloned() {
                                        Some(Value::Int(kind)) => (kind, payload),
                                        _ => return Err("Corrupt finally state".to_string()),
                                    }
                                }
                                _ => return Err("Corrupt finally state".to_string()),
                            };
                            match (kind, payload) {
                                // An error was in flight: resume propagating it.
                                (RAISE, value) => {
                                    let message = crate::instructions::format_value(&value, false);
                                    self.pending_error = Some(value);
                                    return Err(message);
                                }
                                // A `return` was waiting on this cleanup: resume
                                // it, which may reach another finally.
                                (RETURN, value) => {
                                    self.stack.push(value);
                                    match self.perform_return()? {
                                        Some(next) => pc = next,
                                        None => return Ok(()),
                                    }
                                }
                                // A `break` or `continue` owed this cleanup: carry
                                // on where it was going, which is the next
                                // `ExitTry` or the jump itself.
                                (JUMP, Value::Int(target)) => pc = target as usize,
                                _ => return Err("Corrupt finally state".to_string()),
                            }
                        }
                        Instruction::ClearTry => {
                            self.try_handlers.pop();
                        }
                        Instruction::MatchError(ref wanted) => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let matched = self.error_matches(&value, wanted);
                            self.stack.push(Value::Bool(matched));
                        }
                        Instruction::ExitTry => {
                            // `break`/`continue` leaving a `try` block early.
                            // Python runs the block's `finally` on the way out,
                            // and so does this: resume at `pc`, which the
                            // dispatch loop has already advanced past this
                            // instruction, so nested blocks chain unaided.
                            if let Some((_, stack_depth, _, Some(finally_pc))) = self.try_handlers.pop() {
                                self.stack.truncate(stack_depth);
                                self.stack.push(crate::instructions::finally_reason::marker(
                                    crate::instructions::finally_reason::JUMP,
                                    Value::Int(pc as i64),
                                ));
                                if let Some(frame) = self.frames.last_mut() {
                                    frame.pc = finally_pc;
                                }
                                pc = finally_pc;
                            }
                        }
                        Instruction::Instantiate(ref class_name, arg_count, ref kw_names) => {
                            let class_name = class_name.clone();
                            let mut args = Vec::with_capacity(arg_count);
                            for _ in 0..arg_count {
                                args.push(self.stack.pop().ok_or("Stack underflow")?);
                            }
                            args.reverse();
                            let kw: Option<&[String]> = kw_names.as_ref().map(|n| n.as_slice());
                            if let Some(start_pc) = self.begin_instance(&class_name, args, kw, pc)? {
                                pc = start_pc;
                            }
                        }
                        Instruction::SetProperty(ref prop) => {
                            let value = self.stack.pop().ok_or("Stack underflow")?;
                            let obj = self.stack.pop().ok_or("Stack underflow")?;
                            self.set_attribute_at(obj, prop, value, Some(pc - 1))?;
                        }
                        Instruction::GetProperty(ref prop) => {
                            let obj = self.stack.pop().ok_or("Stack underflow")?;
                            self.push_attribute_at(obj, prop, Some(pc - 1))?;
                        }
                        // The fast path took an object's plain method. Here: a
                        // built-in value's built-in method, called directly with
                        // the receiver first -- exactly what the `BoundNative`
                        // that `GetProperty` would build does when called -- and
                        // otherwise `GetProperty` itself, leaving the following
                        // `CallDynamic` to make the call.
                        Instruction::CallMethod(ref prop, count) => {
                            let direct = match self.stack.last() {
                                Some(
                                    Value::List(_)
                                    | Value::Str(_)
                                    | Value::Bytes(_)
                                    | Value::Tuple(_)
                                    | Value::Set(_)
                                    | Value::Range(_),
                                ) => true,
                                // A key of that name wins over the method, as
                                // `GetProperty` decides.
                                Some(Value::Dict(d)) => !d.borrow().contains_str(prop),
                                _ => false,
                            };
                            let native = if direct && self.stack.len() > count {
                                let receiver = self.stack.last().expect("checked above");
                                self.builtin_method_at(pc - 1, receiver, prop)
                            } else {
                                None
                            };
                            match native {
                                Some(def) => {
                                    let receiver = self.stack.pop().ok_or("Stack underflow")?;
                                    let first = self.stack.len() - count;
                                    let mut full = Vec::with_capacity(count + 1);
                                    full.push(receiver);
                                    full.extend(self.stack.drain(first..));
                                    let bound = def.bind(full, None)?;
                                    let result = (def.func)(self, bound)?;
                                    self.stack.push(result);
                                    // The `CallDynamic` this stood in for.
                                    pc += 1;
                                }
                                None => {
                                    let obj = self.stack.pop().ok_or("Stack underflow")?;
                                    self.push_attribute_at(obj, prop, Some(pc - 1))?;
                                }
                            }
                        }

                        Instruction::Import(ref name) => {
                            if let Some(capability) = crate::sandbox::Capability::for_module(name) {
                                self.isolate
                                    .sandbox
                                    .require(capability, &format!("the '{}' module", name))?;
                            }
                            // A native module is built once per interpreter, as
                            // every other kind is, so two imports -- `import math`
                            // and `import math as m` -- are the same object.
                            let native_key = format!("<native>/{}", name);
                            let module = match self.module_cache.get(&native_key) {
                                Some(cached) => cached.clone(),
                                None => match crate::stdlib::load_module(name) {
                                    Some(m) => {
                                        self.module_cache.insert(native_key, m.clone());
                                        m
                                    }
                                    None => {
                                        // Distinguish "built in, but not in this build"
                                        // from "no such module".
                                        if let Some(reason) = crate::stdlib::unavailable_reason(name) {
                                            return Err(format!("Cannot import '{}': {}", name, reason));
                                        }
                                        match crate::stdlib::embedded_source(name) {
                                            Some(source) => self.load_embedded_module(name, source)?,
                                            None => self.load_user_module(name)?,
                                        }
                                    }
                                },
                            };
                            self.stack.push(module);
                        }
                        Instruction::Call(..) => unreachable!("Replaced by CallDynamic"),
                    }
                    Ok(())
                })();
                self.native_roots.truncate(roots_mark);

                // `Return` and `Halt` signal completion by unwinding to
                // `base_depth`; error unwinding never truncates below it.
                if res.is_ok() && self.frames.len() <= base_depth {
                    return Ok(());
                }

                if let Err(err_msg) = res {
                    // Record where this run's own frame failed. A nested run
                    // that failed -- an import's top level, a callback -- leaves
                    // its frames above this one, each already holding its own
                    // position; writing this run's `pc` into the *top* frame
                    // overwrote them, so a module's frame was reported at the
                    // importer's line, in the importer's file.
                    if self.frames.len() > depth_before {
                        if let Some(frame) = self.frames.get_mut(depth_before - 1) {
                            frame.pc = instruction_pc;
                        }
                    } else if let Some(frame) = self.frames.last_mut() {
                        frame.pc = pc;
                    }
                    // A run past a limit is leaving for the host, and no
                    // handler on the way may stop it.
                    if self.aborting.is_some() {
                        return Err(if base_depth == 0 { self.traceback(&err_msg) } else { err_msg });
                    }
                    // A handler installed *below* `base_depth` belongs to the run
                    // that called us, and unwinding to it here would truncate
                    // frames that run is still executing. Propagate instead: the
                    // error travels out through the builtin as an ordinary `Err`
                    // and the outer loop finds the handler itself. `pending_error`
                    // is a field, so a thrown value survives the trip.
                    let handler = match self.try_handlers.last() {
                        Some(&(frame_depth, ..)) if frame_depth > base_depth => {
                            self.try_handlers.pop()
                        }
                        _ if base_depth > 0 => return Err(err_msg),
                        _ => None,
                    };
                    if let Some((frame_depth, stack_depth, catch_pc, finally_pc)) = handler {
                        self.frames.truncate(frame_depth);
                        self.sync_base();
                        self.stack.truncate(stack_depth);

                        // A thrown value travels as itself; an internal error
                        // becomes a structured Error the program can inspect.
                        let error_value = self
                            .pending_error
                            .take()
                            .unwrap_or_else(|| make_error_value(&err_msg));

                        if catch_pc == crate::instructions::NO_CATCH {
                            // try/finally with no catch: clean up, then rethrow.
                            // The error travels as the finally's entry reason.
                            self.stack.push(crate::instructions::finally_reason::marker(
                                crate::instructions::finally_reason::RAISE,
                                error_value,
                            ));
                            pc = finally_pc.unwrap_or(catch_pc);
                        } else {
                            // Reaching a `catch` does not discharge the
                            // `finally`. Put a finally-only handler back, so
                            // leaving the clause by *any* route -- another
                            // `throw`, a `return`, a `break` -- still runs the
                            // cleanup. Without it the finally ran only when the
                            // clause fell out of its own bottom; the compiler
                            // emits the matching `ClearTry` for that path.
                            if finally_pc.is_some() {
                                self.try_handlers.push((
                                    frame_depth,
                                    stack_depth,
                                    crate::instructions::NO_CATCH,
                                    finally_pc,
                                ));
                            }
                            self.stack.push(error_value);
                            pc = catch_pc;
                        }
                        self.frames.last_mut().unwrap().pc = pc;
                    } else {
                        return Err(self.traceback(&err_msg));
                    }
                }
            }
            // Module-level bindings live directly in `self.globals`, so there is
            // nothing to snapshot when the outermost frame finishes.
            if finished {
                self.frames.pop();
                self.sync_base();
            }
        }
        Ok(())
    }

    /// The traceback for `err_msg` raised in the frames now on the stack,
    /// innermost last, ending in Python's `Kind: message` line. Built by the
    /// outermost run as the error leaves it; an entry point that runs code at
    /// a nested depth (a REPL entry, an embedder's call) builds it itself
    /// before discarding the frames, or the error would lose its location.
    pub(crate) fn traceback(&self, err_msg: &str) -> String {
        let mut trace = "Traceback (most recent call last):\n".to_string();
        // Outermost first and the failing frame last, as the header says and
        // as Python prints it.
        for frame in self.frames.iter() {
            let f_name = frame.func_name.as_deref().unwrap_or("<unknown>");
            let mut line_info_str = String::new();
            let current_pc = if frame.pc > 0 { frame.pc - 1 } else { 0 };
            let (file_name, code) = self.source_of(current_pc);
            if let Some(span) = self.instruction_spans.get(current_pc) {
                if span.start > 0 || span.end > 0 {
                    if let Some((line_num, _, line_content)) =
                        code.as_deref().and_then(|code| get_line_info(code, span.start))
                    {
                        line_info_str = format!("  File \"{}\", line {}, in {}\n    {}\n", file_name, line_num, f_name, line_content.trim());
                    }
                }
            }
            if line_info_str.is_empty() {
                line_info_str = format!("  File \"{}\", in {}\n", file_name, f_name);
            }
            trace.push_str(&line_info_str);
        }
        // Python's last line: the kind, then the message.
        let kind = match &self.pending_error {
            Some(thrown) => error_lineage_of(self, thrown).into_iter().next(),
            None => match make_error_value(err_msg) {
                Value::Object(_, fields) => match fields.borrow().get(&Key::from("kind")) {
                    Some(Value::Str(kind)) => Some(kind.to_string()),
                    _ => None,
                },
                _ => None,
            },
        };
        let kind = kind.as_deref().unwrap_or("Error");
        // A message written as `Kind: text` already names its kind.
        let message = err_msg.strip_prefix(kind).and_then(|m| m.strip_prefix(": ")).unwrap_or(err_msg);
        trace.push_str(&format!("{}: {}", kind, message));
        trace
    }

    /// Locate a `.bl` module on disk: alongside the importing script,
    /// relative to CWD, in `blaze_packages/`, then anywhere on `BLAZE_PATH`.
    fn resolve_module_path(&self, name: &str) -> Option<std::path::PathBuf> {
        // The importing file: the module being loaded, or else the main script.
        let importing_file = self
            .loading_modules
            .last()
            .map(std::path::PathBuf::from)
            .or_else(|| {
                self.isolate.main_source.borrow().as_ref().map(|(_, file)| std::path::PathBuf::from(&**file))
            });
        find_module_file(name, importing_file.as_deref())
    }

    /// Load a stdlib module written in Blaze and compiled into the binary.
    ///
    /// Identical to a user module past the point where the source comes from, so
    /// there is only one module system. The cache key cannot collide with a path:
    /// `<builtin>` is not a legal filename on Windows.
    fn load_embedded_module(&mut self, name: &str, source: &str) -> Result<Value, String> {
        let key = format!("<builtin>/{}", name);
        if let Some(cached) = self.module_cache.get(&key) {
            return Ok(cached.clone());
        }
        if self.loading_modules.contains(&key) {
            return Err(format!("Circular import: {}", name));
        }

        self.loading_modules.push(key.clone());
        let result = self.build_module(name, source, &format!("<stdlib {}>", name));
        self.loading_modules.pop();

        let module = result?;
        self.module_cache.insert(key, module.clone());
        Ok(module)
    }

    /// Load a user-written `.bl` module, memoized per VM by resolved path so that
    /// importing the same module twice does not re-parse it or append a second
    /// copy of its bytecode. Cycles are reported instead of recursing forever.
    fn load_user_module(&mut self, name: &str) -> Result<Value, String> {
        // Reading a module from disk is reading a file. The standard
        // library's own Blaze modules are compiled in and need nothing.
        self.isolate
            .sandbox
            .require(crate::sandbox::Capability::Files, &format!("importing '{}' from disk", name))?;
        let path = self.resolve_module_path(name)
            .ok_or_else(|| crate::stdlib::module_not_found(name))?;
        let key = std::fs::canonicalize(&path)
            .unwrap_or_else(|_| path.clone())
            .to_string_lossy()
            .into_owned();

        if let Some(cached) = self.module_cache.get(&key) {
            return Ok(cached.clone());
        }

        if self.loading_modules.contains(&key) {
            let chain = self
                .loading_modules
                .iter()
                .map(|k| {
                    std::path::Path::new(k)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| k.clone())
                })
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(format!("Circular import: {} -> {}", chain, name));
        }

        let code = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read module {}: {}", name, e))?;

        self.loading_modules.push(key.clone());
        // Named relative to the working directory when it is under it, as the
        // main script is; nested lookups start from a canonical path. The
        // directory is canonicalized too, or the two never share a prefix:
        // Windows writes a canonical path `\\?\C:\..`, and macOS resolves
        // `/tmp` to `/private/tmp`.
        let shown = std::env::current_dir()
            .ok()
            .and_then(|cwd| {
                let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
                let absolute = std::fs::canonicalize(&path).ok()?;
                absolute.strip_prefix(cwd).ok().map(|p| p.to_path_buf())
            })
            .unwrap_or_else(|| path.clone());
        let result = self.build_module(name, &code, &shown.display().to_string());
        self.loading_modules.pop();

        let module = result?;
        self.module_cache.insert(key, module.clone());
        Ok(module)
    }

    /// Compile a module's source, run it for its side effects, and splice its
    /// functions into this VM under a `module.name` prefix.
    fn build_module(&mut self, name: &str, code: &str, file: &str) -> Result<Value, String> {
        use chumsky::Parser;
        use logos::Logos;

        // Invalid input is refused here as it is for the main script; it used
        // to be dropped from the token stream without a word.
        if let Some(bad) = crate::lexer::invalid_spans(code).first() {
            let line = code[..bad.start].matches('\n').count() + 1;
            let column = bad.start - code[..bad.start].rfind('\n').map(|i| i + 1).unwrap_or(0) + 1;
            return Err(format!(
                "Syntax error in module {} at line {}, column {}: {}",
                name,
                line,
                column,
                crate::lexer::describe_invalid(&code[bad.clone()])
            ));
        }
        if let Err((span, msg)) = crate::lexer::check_syntax_limits(code) {
            let line = code[..span.start].matches('\n').count() + 1;
            let column = span.start - code[..span.start].rfind('\n').map(|i| i + 1).unwrap_or(0) + 1;
            return Err(format!(
                "Syntax error in module {} at line {}, column {}: {}",
                name, line, column, msg
            ));
        }
        let lex = crate::lexer::Token::lexer(code);
        let iter = lex.spanned().filter_map(|(t, s)| match t {
            Ok(token) => Some((token, s)),
            Err(_) => None,
        });
        let stream = chumsky::Stream::from_iter(code.len()..code.len(), iter);

        // A module's parse error used to arrive as a bare "Syntax error in
        // module x", which is next to useless in a file the caller did not
        // write -- including this crate's own embedded stdlib.
        let ast_tree = crate::parser::program_parser().parse(stream).map_err(|errors| {
            match errors.first() {
                Some(first) => {
                    let offset = first.span().start.min(code.len());
                    let line_start = code[..offset].rfind('\n').map(|i| i + 1).unwrap_or(0);
                    let line = code[..line_start].matches('\n').count() + 1;
                    let column = offset - line_start + 1;
                    let text = code[line_start..]
                        .split('\n')
                        .next()
                        .unwrap_or("")
                        .trim_end();
                    format!(
                        "Syntax error in module {} at line {}, column {}:\n    {}",
                        name,
                        line,
                        column,
                        text.trim()
                    )
                }
                None => format!("Syntax error in module {}", name),
            }
        })?;

        crate::typechecker::check_program(&ast_tree)
            .map_err(|e| format!("Type error in module {}: {}", name, e))?;

        // Compiled for the index it will live at: every jump target and function
        // start the compiler emits is absolute, so code built for anywhere else
        // would jump into whatever host instruction sat at that index.
        let offset = self.instructions.len();
        let spliced = crate::compiler::compile_to_bytecode(ast_tree, offset);
        let file: Rc<str> = Rc::from(file);
        let source: Rc<str> = Rc::from(code);

        let qualify = |n: &str| format!("{}.{}", name, n);

        // The module's own top-level names: whatever its code stores globally
        // (assignments, imports, loop variables, `global x` inside a function,
        // compiler temporaries), plus its functions and classes. A method's key
        // already contains a `.`, which is what distinguishes it from a plain
        // function. Anything else it reads -- `print`, `len` -- is a builtin.
        let mut owned: std::collections::HashSet<String> = spliced
            .instructions
            .iter()
            .filter_map(|instruction| match instruction {
                Instruction::StoreGlobal(n) | Instruction::DeclareGlobal(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        owned.extend(spliced.classes.keys().cloned());
        owned.extend(
            spliced
                .functions
                .keys()
                .filter(|k| !k.contains('.'))
                .cloned(),
        );

        // The module's namespace, created before it runs and filled as it runs,
        // as Python's is. It is the storage for every name the module owns, and
        // also the module value the importer holds — one place, so a module
        // function updating its own global is seen through `mod.name`.
        let namespace = Value::new_dict(crate::instructions::FieldMap::default());
        // Held only by the instructions below until the importer caches it, and
        // the top level about to run can allocate enough to collect.
        self.root(namespace.clone());
        if let Value::Dict(ns) = &namespace {
            self.module_namespaces.insert(Rc::as_ptr(ns) as usize);
        }
        self.modules_by_name.insert(name.to_string(), namespace.clone());
        let mut slots: HashMap<String, Rc<crate::instructions::ModuleSlot>> = HashMap::new();
        let mut slot_for = |n: &str| {
            slots
                .entry(n.to_string())
                .or_insert_with(|| {
                    Rc::new(crate::instructions::ModuleSlot {
                        namespace: namespace.clone(),
                        key: Key::from(n),
                        qualified: qualify(n),
                    })
                })
                .clone()
        };

        // Every global reference in the module's code is name-keyed and resolved
        // at *run* time. Spliced into this VM, `helper()` inside the module would
        // look up an importer global called `helper` -- so each reference to a
        // name the module owns is rewritten to its slot in the namespace. Without
        // this a module function could not call its own sibling, and two modules
        // defining `Node` would share one method table.
        let rewritten: Vec<Instruction> = spliced.instructions.iter().map(|instruction| {
            use Instruction::*;
            match instruction {
                LoadGlobal(n) | CallGlobal(n, _) if owned.contains(n) => LoadModuleGlobal(slot_for(n)),
                StoreGlobal(n) if owned.contains(n) => StoreModuleGlobal(slot_for(n)),
                DeclareGlobal(n) if owned.contains(n) => DeclareGlobal(qualify(n)),
                Instantiate(c, argc, kw) if owned.contains(c) => {
                    Instantiate(qualify(c), *argc, kw.clone())
                }
                // A nested `def` is compiled out of line under a mangled name
                // (`build#0`) that the closure carries at run time, so it needs
                // the same treatment even though no user could write it.
                MakeClosure(f, sources) if spliced.functions.contains_key(f) => {
                    MakeClosure(qualify(f), sources.clone())
                }
                // A class named in `catch e (C)` or `case C(..)` is resolved at
                // run time too, so it has to be the module's own name for it.
                MatchError(names) if names.iter().any(|n| owned.contains(n)) => MatchError(
                    Rc::new(
                        names
                            .iter()
                            .map(|n| if owned.contains(n) { qualify(n) } else { n.clone() })
                            .collect(),
                    ),
                ),
                MatchTest(crate::instructions::MatchOp::Class(c)) if owned.contains(c) => {
                    MatchTest(crate::instructions::MatchOp::Class(qualify(c)))
                }
                other => other.clone(),
            }
        }).collect();
        let splice_start = self.instructions.len();
        Rc::make_mut(&mut self.instructions).extend(rewritten);
        self.instruction_spans
            .extend(spliced.instruction_spans.clone());
        self.sources.push(SourceRegion {
            pcs: splice_start..self.instructions.len(),
            file,
            code: source,
        });

        // Functions and classes are registered before the top level runs, since
        // it may well call and instantiate them.
        let mut exports: HashMap<Key, Value> = HashMap::new();
        for (f_name, start_pc) in &spliced.functions {
            self.functions.insert(qualify(f_name), *start_pc);
        }
        for (f_name, params_data) in &spliced.function_params {
            self.function_params
                .insert(qualify(f_name), Rc::new(params_data.clone()));
        }
        // Exported once both tables hold the function, since its value carries
        // its entry point and signature. A method is reached through its class,
        // never by name, and a nested `def`'s mangled name is not one anybody
        // wrote.
        for f_name in spliced.functions.keys() {
            if !f_name.contains('.') && !f_name.contains('#') {
                let function = self.function_ref(&qualify(f_name))?;
                exports.insert(Key::from(f_name.as_str()), Value::Function(function));
            }
        }
        for (m_name, kind) in &spliced.method_kinds {
            self.method_kinds.insert(qualify(m_name), *kind);
        }

        // A class is reached through its *name*: `find_method` mangles
        // `Class.method` and `new_instance` looks the class up in globals, so the
        // namespaced name has to be the one it carries.
        for (c_name, class_val) in &spliced.classes {
            let Value::Class(class) = class_val else {
                continue;
            };
            let bases = class.extends
                .iter()
                .map(|base| {
                    if owned.contains(base) {
                        qualify(base)
                    } else {
                        base.clone()
                    }
                })
                .collect();
            let qualified =
                Value::Class(Rc::new(crate::instructions::ClassValue {
                    name: qualify(c_name),
                    extends: bases,
                    methods: class.methods.clone(),
                    fields: Rc::clone(&class.fields),
                }));
            // Also in the globals, under the namespaced name, because that is
            // where `Instantiate` and the method lookup find a class.
            self.globals.insert(qualify(c_name), qualified.clone());
            exports.insert(Key::from(c_name.as_str()), qualified);
        }
        if let Value::Dict(ns) = &namespace {
            ns.borrow_mut().extend(exports);
        }
        // New functions and classes: every cached lookup may now be stale.
        self.invalidate_class_caches();

        // Run the top level here, in this VM, from the spliced copy.
        //
        // It used to run in a throwaway child VM from a second copy compiled for
        // index 0, and every value it created there carried the child's
        // *unqualified* names: a function stored in a dispatch table, an object
        // of one of its own classes, and above all the modules *it* imported,
        // whose code was spliced into the child and discarded with it — so a
        // module could not call anything from a module it imported. Running the
        // namespaced code in place makes every name right from the start, sends
        // nested imports through this VM's module cache, and leaves the collector
        // nothing extra to know about.
        let base = self.frames.len();
        self.enter_frame(
            Frame {
            pc: splice_start,
            base: 0,
            locals: 0,
            cells: FastMap::default(),
            captured: Vec::new(),
            func_name: Some(Rc::from(format!("<module {}>", name))),
            discard_return: false,
        },
            Vec::new(),
        )?;
        self.native_depth += 1;
        let outcome = self.run_until(base);
        self.native_depth -= 1;
        if outcome.is_err() {
            // Not cached, so nothing will keep the dict alive; its address must
            // not stay marked as a module's once another dict can reuse it.
            if let Value::Dict(ns) = &namespace {
                self.module_namespaces.remove(&(Rc::as_ptr(ns) as usize));
            }
        }
        outcome?;

        Ok(namespace)
    }

    /// Splice one REPL entry into this VM and run its top level.
    ///
    /// The entry was compiled for `self.instructions.len()`, as an imported
    /// module is, so its jump targets and function starts are already right.
    /// Unlike a module it is not namespaced: what it defines becomes global,
    /// which is what lets the next entry call a function this one defined.
    ///
    /// An error leaves the VM as it was before the entry ran -- no frames, no
    /// operands, no handlers, no parked error -- so the session carries on. The
    /// definitions and any globals already assigned stay, as in Python.
    pub fn run_entry(
        &mut self,
        program: &CompiledProgram,
        file: &str,
        source: &str,
    ) -> Result<(), String> {
        self.aborting = None;
        let start = self.instructions.len();
        Rc::make_mut(&mut self.instructions).extend(program.instructions.iter().cloned());
        self.instruction_spans.extend(program.instruction_spans.iter().cloned());
        self.sources.push(SourceRegion {
            pcs: start..self.instructions.len(),
            file: Rc::from(file),
            code: Rc::from(source),
        });
        for (name, start_pc) in &program.functions {
            self.functions.insert(name.clone(), *start_pc);
        }
        for (name, signature) in &program.function_params {
            self.function_params.insert(name.clone(), Rc::new(signature.clone()));
        }
        // Each top-level `def` binds its function object, as `VM::new` does for a
        // script -- replacing a builtin of the same name, or an earlier entry's
        // definition. A reference taken before keeps the function it saw.
        for name in program.functions.keys() {
            if !name.contains('.') && !name.contains('#') {
                let function = self.function_ref(name)?;
                self.globals.insert(name.clone(), Value::Function(function));
            }
        }
        for (name, kind) in &program.method_kinds {
            self.method_kinds.insert(name.clone(), *kind);
        }
        for (name, class) in &program.classes {
            self.globals.insert(name.clone(), class.clone());
        }
        self.invalidate_class_caches();

        let (frames, stack, handlers) =
            (self.frames.len(), self.stack.len(), self.try_handlers.len());
        self.enter_frame(
            Frame {
            pc: start,
            base: 0,
            locals: 0,
            cells: FastMap::default(),
            captured: Vec::new(),
            func_name: Some(Rc::from("<stdin>")),
            discard_return: false,
        },
            Vec::new(),
        )?;
        let outcome = self
            .run_until(frames)
            .map_err(|e| if e.starts_with("Traceback") { e } else { self.traceback(&e) });
        if outcome.is_err() {
            self.frames.truncate(frames);
            self.sync_base();
            self.stack.truncate(stack);
            self.try_handlers.truncate(handlers);
            self.pending_error = None;
            self.throwing = None;
            self.native_roots.clear();
        }
        outcome
    }

    /// The function registered as `name`, resolved: its entry point and
    /// signature, read once here so that calling it needs neither.
    pub(crate) fn function_ref(&self, name: &str) -> Result<Rc<crate::instructions::FunctionRef>, String> {
        let start = *self
            .functions
            .get(name)
            .ok_or_else(|| format!("Function {} not found", name))?;
        let sig = self
            .function_params
            .get(name)
            .ok_or_else(|| format!("No parameter info for function {}", name))?;
        Ok(crate::instructions::FunctionRef::new(name, start, Rc::clone(sig)))
    }

    /// `prop` as a class attribute of `class_name` or the nearest class in its
    /// MRO that has one.
    fn class_attribute(&self, class_name: &str, prop: &str) -> Option<Value> {
        self.mro(class_name).iter().find_map(|name| match self.globals.get(name) {
            Some(Value::Class(class)) => {
                class.fields.borrow().iter().find(|(f, _)| f == prop).map(|(_, v)| v.clone())
            }
            _ => None,
        })
    }

    /// Field initializers declared by a class's ancestors, nearest parent first.
    /// The caller applies them in reverse so the most distant base is written
    /// first and closer classes override it.
    fn inherited_fields(&self, class_name: &str) -> Vec<(String, Value)> {
        // Skip the class itself; `Instantiate` applies its own fields last so
        // they win. Nearest base first, matching the method lookup order.
        let mut collected = Vec::new();
        for base in self.mro(class_name).into_iter().skip(1) {
            if let Some(Value::Class(class)) = self.globals.get(&base) {
                collected.extend(class.fields.borrow().iter().cloned());
            }
        }
        collected
    }

    /// The canonical name of the class `name` refers to, or `name` itself.
    pub(crate) fn resolve_class_name(&self, name: &str) -> String {
        self.resolve_class(name).unwrap_or_else(|| name.to_string())
    }

    /// Whether `d` is an imported module's namespace.
    pub(crate) fn is_module_namespace(&self, d: &Rc<RefCell<crate::instructions::FieldMap>>) -> bool {
        self.module_namespaces.contains(&(Rc::as_ptr(d) as usize))
    }

    /// Whatever a class-position name refers to: a global, or — for a
    /// module-qualified name like `sub.Shape` — what that module bound.
    fn class_reference(&self, name: &str) -> Option<Value> {
        if let Some(value) = self.globals.get(name) {
            return Some(value.clone());
        }
        let (module, member) = name.rsplit_once('.')?;
        match self.modules_by_name.get(module)? {
            Value::Dict(ns) => ns.borrow().get(&Key::from(member)).cloned(),
            _ => None,
        }
    }

    /// The canonical name of the class `name` refers to — the one its methods
    /// are registered under — or `None` if it names no class.
    ///
    /// A base or a `catch` type is written as the *local* name for a class:
    /// `from shapes import Shape` binds `Shape` to the class `shapes.Shape`.
    /// Walking the hierarchy by the written name found no methods under
    /// `Shape.describe`, so a subclass of an imported class silently inherited
    /// nothing.
    fn resolve_class(&self, name: &str) -> Option<String> {
        match self.class_reference(name)? {
            Value::Class(class) => Some(class.name.clone()),
            _ => None,
        }
    }

    /// C3 linearization of a class and its bases, as Python uses. Falls back to
    /// a plain depth-first order if the hierarchy is inconsistent, so a bad
    /// class definition degrades rather than hanging.
    pub(crate) fn mro(&self, class_name: &str) -> Vec<String> {
        if let Some(cached) = self.mro_cache.borrow().get(class_name) {
            return cached.as_ref().clone();
        }
        let order = self.mro_uncached(class_name);
        self.mro_cache
            .borrow_mut()
            .insert(class_name.to_string(), Rc::new(order.clone()));
        order
    }

    fn mro_uncached(&self, class_name: &str) -> Vec<String> {
        fn bases(vm: &VM, name: &str) -> Vec<String> {
            match vm.globals.get(name) {
                Some(Value::Class(class)) => class
                    .extends
                    .iter()
                    .map(|base| vm.resolve_class(base).unwrap_or_else(|| base.clone()))
                    .collect(),
                _ => Vec::new(),
            }
        }

        fn linearize(vm: &VM, name: &str, stack: &mut Vec<String>) -> Vec<String> {
            // A cycle in `extends` would otherwise recurse forever.
            if stack.iter().any(|n| n == name) {
                return vec![name.to_string()];
            }
            stack.push(name.to_string());

            let parents = bases(vm, name);
            let mut sequences: Vec<Vec<String>> = parents
                .iter()
                .map(|p| linearize(vm, p, stack))
                .collect();
            sequences.push(parents.clone());

            let mut result = vec![name.to_string()];
            loop {
                sequences.retain(|s| !s.is_empty());
                if sequences.is_empty() {
                    break;
                }
                // A good head appears in no sequence's tail.
                let head = sequences
                    .iter()
                    .map(|s| s[0].clone())
                    .find(|c| !sequences.iter().any(|s| s[1..].contains(c)));
                let Some(head) = head else {
                    // Inconsistent hierarchy: take what is left, in order.
                    for seq in &sequences {
                        for c in seq {
                            if !result.contains(c) {
                                result.push(c.clone());
                            }
                        }
                    }
                    break;
                };
                if !result.contains(&head) {
                    result.push(head.clone());
                }
                for seq in &mut sequences {
                    if seq.first() == Some(&head) {
                        seq.remove(0);
                    }
                }
            }

            stack.pop();
            result
        }

        linearize(self, class_name, &mut Vec::new())
    }

    /// If `receiver` is an object whose class defines `method`, push a frame to
    /// call it and return the entry point. This is how operators reach user
    /// classes: `a + b` becomes `a.__add__(b)` when `a` defines it.
    ///
    /// Returns `None` when the receiver is not an object or has no such method,
    /// leaving the caller to take its built-in path.
    /// A binary operator's dunder: `a.__add__(b)`, or failing that the
    /// reflected `b.__radd__(a)`, so `3 * v` and `sum(vectors, 0)` reach a
    /// class that only knows how to be the right operand. Python also falls
    /// back when the first returns `NotImplemented`; Blaze has no such value,
    /// so only an absent method falls through.
    fn dispatch_binary(
        &mut self,
        a: &Value,
        b: &Value,
        method: &str,
        reflected: &str,
        current_pc: usize,
    ) -> Result<Option<usize>, String> {
        if let Some(start) = self.dispatch_dunder(a, method, || vec![b.clone()], current_pc)? {
            return Ok(Some(start));
        }
        self.dispatch_dunder(b, reflected, || vec![a.clone()], current_pc)
    }

    fn dispatch_dunder(
        &mut self,
        receiver: &Value,
        method: &str,
        args: impl FnOnce() -> Vec<Value>,
        current_pc: usize,
    ) -> Result<Option<usize>, String> {
        // Asked of every `+`, `<`, `==`, and index, almost always about two
        // plain values: so the arguments are built only once a receiver turns
        // out to be an object with the method. Building them eagerly cost an
        // allocation and a clone per arithmetic instruction.
        let Value::Object(class_name, obj_ref) = receiver else {
            return Ok(None);
        };
        let Some(entry) = self.method_entry(class_name, method) else {
            return Ok(None);
        };
        let args = args();

        let sig = entry
            .sig
            .clone()
            .ok_or_else(|| format!("No parameter info for {}", entry.mangled))?;
        let bound_self = Value::Object(class_name.clone(), obj_ref.clone());
        // Operators always pass their operands positionally.
        let slots = bind_arguments(&sig, args, None, Some(bound_self), &entry.mangled)?;

        self.frames.last_mut().ok_or("No frame")?.pc = current_pc;
        self.enter_frame(
            Frame {
            pc: entry.start,
            base: 0,
            locals: 0,
            cells: FastMap::default(),
            captured: Vec::new(),
            func_name: Some(Rc::clone(&entry.mangled)),
            discard_return: false,
        },
            slots,
        )?;
        Ok(Some(entry.start))
    }

    /// Walk a class and its `extends` chain looking for a method, returning its
    /// mangled `Class.method` name and bytecode offset.
    pub(crate) fn find_method(&self, class_name: &str, method: &str) -> Option<(String, usize)> {
        self.method_entry(class_name, method)
            .map(|entry| (entry.mangled.to_string(), entry.start))
    }

    /// `find_method`, as the shared entry the method cache holds: what a call
    /// needs (start, signature, kind) without looking any of it up again.
    /// `method_entry`, through the inline cache of the instruction at `site`:
    /// the class it last saw, compared by pointer, and what the lookup found
    /// for it. A hit is one pointer comparison where the shared cache hashes
    /// and compares two strings -- and an attribute instruction almost always
    /// sees one class, as CPython's inline caches rely on too. Instances of a
    /// class share its name's `Rc` (from the instance template), so a pointer
    /// match means the same class; a miss just takes the shared cache.
    fn method_entry_at(&self, site: Option<usize>, class_name: &Rc<str>, method: &str) -> Option<Rc<MethodEntry>> {
        let Some(site) = site else { return self.method_entry(class_name, method) };
        if let Some(Some((class, entry))) = self.site_cache.borrow().get(site) {
            if Rc::ptr_eq(class, class_name) {
                return entry.clone();
            }
        }
        let entry = self.method_entry(class_name, method);
        let mut cache = self.site_cache.borrow_mut();
        if cache.len() <= site {
            cache.resize(site + 1, None);
        }
        cache[site] = Some((Rc::clone(class_name), entry.clone()));
        entry
    }

    pub(crate) fn method_entry(&self, class_name: &str, method: &str) -> Option<Rc<MethodEntry>> {
        if let Some(found) = self
            .method_cache
            .borrow()
            .get(class_name)
            .and_then(|methods| methods.get(method))
        {
            return found.clone();
        }
        let mut found = None;
        for c_name in self.mro(class_name).iter() {
            let mangled = format!("{}.{}", c_name, method);
            if let Some(&start) = self.functions.get(&mangled) {
                found = Some(Rc::new(MethodEntry {
                    sig: self.function_params.get(&mangled).cloned(),
                    kind: self.method_kinds.get(&mangled).copied(),
                    mangled: Rc::from(mangled),
                    start,
                }));
                break;
            }
        }
        self.method_cache
            .borrow_mut()
            .entry(class_name.to_string())
            .or_default()
            .insert(method.to_string(), found.clone());
        found
    }

    /// Forget every cached MRO and method lookup.
    ///
    /// Both depend on the function table and on which class each base name
    /// refers to — and a base is written as a name (`from m import Base`), so
    /// rebinding that name changes the answer. Called on every import (new
    /// functions and classes) and whenever a global is bound to, or rebound
    /// from, a class. Neither happens in a hot loop in practice, which is what
    /// makes caching worth it.
    fn invalidate_class_caches(&self) {
        self.method_cache.borrow_mut().clear();
        self.site_cache.borrow_mut().clear();
        self.mro_cache.borrow_mut().clear();
        self.instance_templates.borrow_mut().clear();
        self.refresh_hash_rules();
    }

    /// Record which classes do not hash by identity, for `Key::of`, which has
    /// no VM to ask. Python's rule, read through the MRO so an inherited
    /// `__hash__` or `__eq__` counts.
    fn refresh_hash_rules(&self) {
        use crate::instructions::HashRule;
        let mut rules = HashMap::new();
        for (name, value) in self.globals.iter() {
            if !matches!(value, Value::Class(..)) {
                continue;
            }
            if self.find_method(name, "__hash__").is_some() {
                rules.insert(name.clone(), HashRule::Dunder);
            } else if self.find_method(name, "__eq__").is_some() {
                rules.insert(name.clone(), HashRule::Unhashable);
            }
        }
        let any = rules.values().any(|r| *r == HashRule::Dunder);
        *self.isolate.hash_rules.borrow_mut() = rules;
        self.isolate.any_dunder_hash.set(any);
    }

    /// The constructor a built-in type calls, or why it has none.
    fn type_constructor(&self, name: &str) -> Result<Value, String> {
        self.type_ctors
            .get(name)
            .cloned()
            .ok_or_else(|| format!("TypeError: cannot create '{}' instances", name))
    }

    /// Call a native function, first running `__hash__` for any argument that
    /// needs it -- see `PREHASHED`. Free when no class defines `__hash__`.
    pub(crate) fn call_native(
        &mut self,
        f: fn(Vec<Value>) -> Result<Value, String>,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        if !self.isolate.any_dunder_hash.get() {
            return f(args);
        }
        let mut keys = Vec::new();
        for arg in &args {
            if let Value::Object(_, fields) = arg {
                if Key::of(arg).is_err() {
                    let address = Rc::as_ptr(fields) as *const () as usize;
                    keys.push((address, self.key_of(arg.clone())?));
                }
            }
        }
        if keys.is_empty() {
            return f(args);
        }
        let saved = std::mem::replace(&mut *self.isolate.prehashed.borrow_mut(), keys);
        let result = f(args);
        *self.isolate.prehashed.borrow_mut() = saved;
        result
    }

    /// The key for `v`, running `__hash__` for an instance whose class defines
    /// one. Every path that can reach the VM builds keys here; `Key::of` is
    /// the fallback for those that cannot, and says so for such an instance.
    pub(crate) fn key_of(&mut self, v: Value) -> Result<Key, String> {
        use crate::instructions::{HashRule, ObjectIdentity, ObjectKey};
        match v {
            Value::Object(ref class, _)
                if self.isolate.hash_rules.borrow().get(&**class).copied() == Some(HashRule::Dunder) =>
            {
                let hashed = self.call_dunder_value(&v, "__hash__", Vec::new())?;
                let hashed = match hashed {
                    Value::Int(_) | Value::BigInt(_) | Value::Bool(_) => Key::from_owned(hashed)?,
                    other => {
                        return Err(format!(
                            "TypeError: __hash__ method should return an integer, not {}",
                            type_name(&other)
                        ))
                    }
                };
                Ok(Key::Object(Rc::new(ObjectKey {
                    identity: ObjectIdentity::Hashed(Rc::clone(class), hashed),
                    value: v,
                })))
            }
            Value::Tuple(items) if items.iter().any(|i| matches!(i, Value::Object(..) | Value::Tuple(_))) => {
                Ok(Key::Tuple(items.iter().cloned().map(|i| self.key_of(i)).collect::<Result<_, _>>()?))
            }
            other => Key::from_owned(other),
        }
    }

    /// A set of `items`, keyed by `key_of`.
    pub(crate) fn set_of(&mut self, items: Vec<Value>) -> Result<Value, String> {
        let mut set = std::collections::HashSet::with_capacity(items.len());
        for v in items {
            set.insert(self.key_of(v)?);
        }
        Ok(Value::set_of_keys(set))
    }

    /// Mark and clear unreachable dicts to break reference cycles.
    ///
    /// This walks values by reference — nothing is cloned. The previous version
    /// cloned every root and every child into a work queue on each pass, which
    /// combined with a fixed step-count trigger made building a large list
    /// quadratic.
    pub fn gc_collect(&self) {
        use std::collections::HashSet;

        fn mark_key(key: &Key, seen: &mut HashSet<usize>) {
            match key {
                Key::Object(o) => mark(&o.value, seen),
                Key::Tuple(items) => items.iter().for_each(|k| mark_key(k, seen)),
                _ => {}
            }
        }

        fn mark(value: &Value, seen: &mut HashSet<usize>) {
            match value {
                Value::BoundMethod(b) => {
                    let d = &b.fields;
                    if seen.insert(d.as_ptr() as usize) {
                        for child in d.borrow().values() {
                            mark(child, seen);
                        }
                    }
                }
                Value::Dict(d) | Value::Object(_, d) => {
                    // Insert before descending, so a cycle terminates.
                    if seen.insert(d.as_ptr() as usize) {
                        for (key, child) in d.borrow().iter() {
                            mark_key(key, seen);
                            mark(child, seen);
                        }
                    }
                }
                // A set holds keys, and only an instance key can reach a
                // container -- but that one keeps its instance alive.
                Value::Set(s) => {
                    if seen.insert(s.as_ptr() as usize) {
                        for key in s.borrow().iter() {
                            mark_key(key, seen);
                        }
                    }
                }
                Value::List(l) => {
                    if seen.insert(l.as_ptr() as usize) {
                        for child in l.borrow().iter() {
                            mark(child, seen);
                        }
                    }
                }
                Value::Tuple(items) => {
                    for child in items.iter() {
                        mark(child, seen);
                    }
                }

                Value::BoundNative(bound) => mark(&bound.0, seen),
                // A bound receiver is a root: `xs.sort` holds the list alive.
                Value::NativeVm(_, Some(receiver)) => mark(receiver, seen),
                // A live `for` holds its sequence only through here, so an
                // iterator is a root. Missing it would let the collector clear the
                // list a loop is walking.
                Value::Iterator(state) => match &*state.borrow() {
                    IterState::Indexed { source, .. } => mark(source, seen),
                    IterState::Object(obj) => mark(obj, seen),
                    IterState::Gen(gen) => mark_generator(gen, seen),
                    // A chain like `map(f, filter(p, xs))` reaches `xs` only
                    // through these, so each link is a root.
                    IterState::Mapped { sources, func } => {
                        for source in sources {
                            mark(source, seen);
                        }
                        mark(func, seen);
                    }
                    IterState::Filtered { source, pred } => {
                        mark(source, seen);
                        mark(pred, seen);
                    }
                    IterState::Enumerated { source, .. } => mark(source, seen),
                    IterState::Zipped { sources } => {
                        for source in sources {
                            mark(source, seen);
                        }
                    }
                    IterState::Chained { outer, inner } => {
                        mark(outer, seen);
                        if let Some(inner) = inner {
                            mark(inner, seen);
                        }
                    }
                },
                // A suspended generator's locals are live even though its frame is
                // not on the frame stack — which is exactly what the collector
                // walks, so without this every local of every suspended generator
                // would be collectable.
                Value::Generator(state) | Value::Coroutine(state) => mark_generator(state, seen),
                Value::Closure(c) => {
                    if seen.insert(Rc::as_ptr(c) as usize) {
                        for cell in &c.captured {
                            if seen.insert(cell.as_ptr() as usize) {
                                mark(&cell.borrow(), seen);
                            }
                        }
                    }
                }
                // A class's constant field defaults are copied into each new
                // instance, so the class holds the only reference to them.
                Value::Class(class) if seen.insert(Rc::as_ptr(&class.fields) as usize) => {
                    for (_, val) in class.fields.borrow().iter() {
                        mark(val, seen);
                    }
                }
                _ => {}
            }
        }

        /// Everything a suspended generator can still reach: its frame's locals,
        /// its cells, its captures, a return waiting on a `finally`, and the
        /// operands it had pushed when it yielded.
        ///
        /// The `running` check is the cycle guard. A generator can reach itself —
        /// `g = gen()` then a local inside holding `g` — and re-entering here would
        /// not terminate. Marking is only ever called on a suspended generator, so
        /// borrowing is safe; a running one has no frame to walk anyway.
        fn mark_generator(
            state: &Rc<RefCell<crate::instructions::GenState>>,
            seen: &mut HashSet<usize>,
        ) {
            if !seen.insert(state.as_ptr() as usize) {
                return;
            }
            let gen = state.borrow();
            // Its locals are the start of `gen.stack`, marked below.
            if let Some(frame) = &gen.frame {
                for cell in frame.cells.values() {
                    if seen.insert(cell.as_ptr() as usize) {
                        mark(&cell.borrow(), seen);
                    }
                }
                for cell in &frame.captured {
                    if seen.insert(cell.as_ptr() as usize) {
                        mark(&cell.borrow(), seen);
                    }
                }
            }
            for operand in &gen.stack {
                mark(operand, seen);
            }
            // A finished body's return value, kept for `yield from` and for the
            // `aio` loop to collect; nothing else holds it.
            mark(&gen.returned, seen);
        }

        let mut reachable = HashSet::new();
        self.for_each_root(&mut |value| mark(value, &mut reachable));

        // Only this VM's own registries: another isolate's containers are
        // not reachable from these roots, and sweeping them would clear data
        // that interpreter is still using.
        {
            let mut dicts_mut = self.isolate.dicts.borrow_mut();
            dicts_mut.retain(|weak| match weak.upgrade() {
                Some(rc) => {
                    if !reachable.contains(&(rc.as_ptr() as usize)) {
                        // Clearing breaks the cycle; Rc then reclaims the memory.
                        rc.borrow_mut().clear();
                    }
                    true
                }
                None => false,
            });
        }
        {
            let mut lists_mut = self.isolate.lists.borrow_mut();
            lists_mut.retain(|weak| match weak.upgrade() {
                Some(rc) => {
                    if !reachable.contains(&(rc.as_ptr() as usize)) {
                        rc.borrow_mut().clear();
                    }
                    true
                }
                None => false,
            });
        }
    }

    /// The file and source text the instruction at `pc` was compiled from. The
    /// innermost region wins, so a module imported by a module is attributed
    /// to itself.
    fn source_of(&self, pc: usize) -> (Rc<str>, Option<Rc<str>>) {
        match self.sources.iter().rev().find(|r| r.pcs.contains(&pc)) {
            Some(region) => (Rc::clone(&region.file), Some(Rc::clone(&region.code))),
            None => match &*self.isolate.main_source.borrow() {
                Some((code, file)) => (Rc::clone(file), Some(Rc::clone(code))),
                None => (Rc::from("<unknown>"), None),
            },
        }
    }

    /// Visit every value the VM itself holds: the collector's roots.
    ///
    /// **Anything that can be the only reference to a container belongs here.**
    /// A value missing from this list is not leaked — it is *cleared* while still
    /// in use, which surfaces far from the cause as an empty list or a missing
    /// key. Each entry below was, at some point, exactly that bug.
    fn for_each_root(&self, visit: &mut dyn FnMut(&Value)) {
        // A running frame's locals are on the operand stack, visited with it.
        fn visit_frame(frame: &Frame, visit: &mut dyn FnMut(&Value)) {
            for cell in frame.cells.values() {
                visit(&cell.borrow());
            }
            for cell in &frame.captured {
                visit(&cell.borrow());
            }
        }

        for value in &self.stack {
            visit(value);
        }
        // Module-level bindings. These are roots in their own right — they used to
        // live in frames[0], and omitting them here would let the collector clear
        // every global dict and object. Classes live here too, and marking a class
        // marks its field defaults.
        for value in self.globals.values() {
            visit(value);
        }
        // Slots, closure cells, and captures of every running frame. A `finally`
        // block's entry reason — including an error in flight — is a slot too.
        for frame in &self.frames {
            visit_frame(frame, visit);
        }
        if let Some(pending) = &self.pending_error {
            visit(pending);
        }
        // Parameter defaults are built once at compile time and deep-copied into
        // each call, so the signature holds the only reference to the original.
        for sig in self.function_params.values() {
            for default in sig.defaults.iter().flatten() {
                visit(default);
            }
        }
        for value in self.module_cache.values() {
            visit(value);
        }
        // Values a builtin holds in Rust across a call back into Blaze code.
        for value in &self.native_roots {
            visit(value);
        }
        // A `yield` in flight between the instruction and `resume_generator`.
        if let Some(value) = &self.yielded {
            visit(value);
        }
        if let Some(frame) = &self.suspended {
            visit_frame(frame, visit);
        }
        // Every task of a running `aio` loop. A coroutine awaiting a child is
        // suspended, and the scheduler is all that holds it.
        if let Some(scheduler) = &self.scheduler {
            scheduler.for_each_value(visit);
        }
    }

    /// Keep `value` alive for the rest of the current instruction.
    ///
    /// For a builtin that holds values in Rust — a partly built result, a list
    /// of sort keys — while it calls back into Blaze code. That callback can run
    /// a collection, and a value only a Rust local refers to is invisible to it:
    /// `sorted(xs, key=f)` came back with its elements emptied. The dispatch loop
    /// truncates these after every instruction, so a root lives exactly as long
    /// as the instruction that made it.
    pub fn root(&mut self, value: Value) {
        self.native_roots.push(value);
    }

    /// Leave the current function, but run any `finally` this frame still owes
    /// first — `return` used to jump straight out, skipping cleanup entirely.
    ///
    /// `Ok(Some(pc))` continues at that address; `Ok(None)` means the last frame
    /// returned and execution is finished.
    fn perform_return(&mut self) -> Result<Option<usize>, String> {
        // Only a handler belonging to *this* frame can intercept the return, and
        // the innermost one with a `finally` does. A catch-only handler between
        // here and it is simply left behind — it used to end the search, so
        // `try { try { return 1 } catch e { } } finally { .. }` skipped the
        // outer cleanup altogether.
        while let Some(&(depth, stack_depth, _, finally_pc)) = self.try_handlers.last() {
            if depth != self.frames.len() {
                break;
            }
            self.try_handlers.pop();
            let Some(finally_pc) = finally_pc else {
                continue;
            };
            let value = self.stack.pop().ok_or("Stack underflow")?;
            self.stack.truncate(stack_depth);
            self.stack.push(crate::instructions::finally_reason::marker(
                crate::instructions::finally_reason::RETURN,
                value,
            ));
            if let Some(frame) = self.frames.last_mut() {
                frame.pc = finally_pc;
            }
            return Ok(Some(finally_pc));
        }

        // Everything from the frame's base up is its own -- its locals and any
        // operands left -- except the return value on top.
        let finished = self.frames.pop();
        self.sync_base();
        if let Some(frame) = &finished {
            let result = if self.stack.len() > frame.base {
                self.stack.pop().expect("checked above")
            } else {
                Value::Nil
            };
            self.stack.truncate(frame.base);
            self.stack.push(result);
        }

        // Drop any handler this frame still owned.
        //
        // `ClearTry` pops the handler at the end of a `try` block, so a block
        // that runs to completion is tidy — but `return` (and `break`, and
        // `continue`) leave from the *middle* of one, and used to leave the
        // handler behind. A later `throw` anywhere in the program then found
        // that dead entry, unwound into a `catch` belonging to a frame that was
        // no longer running, and executed the clause against whatever frame was
        // current: a silent wrong answer, or `Local slot N out of range`.
        //
        // The same hazard as a suspended generator's handlers, and the same fix:
        // an entry is only reachable while the frame that installed it is alive.
        while let Some(&(depth, ..)) = self.try_handlers.last() {
            if depth > self.frames.len() {
                self.try_handlers.pop();
            } else {
                break;
            }
        }

        if finished.map(|f| f.discard_return).unwrap_or(false) {
            // Drop the constructor's return value; the object it initialized is
            // directly beneath it.
            self.stack.pop();
        }
        if self.frames.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.frames.last().unwrap().pc))
    }

    /// Python's `iter()`: turn an iterable into a cursor over it.
    ///
    /// The order of the object cases is the protocol, and it is deliberately
    /// backward-compatible: `__iter__` first, then `__next__` on the object
    /// itself, then the `__len__`/`__getitem__` pair Blaze required before an
    /// iterator protocol existed. Classes written against the old rule keep
    /// working; new ones can use the Python one.
    pub fn make_iterator(&mut self, value: Value) -> Result<Value, String> {
        // Already a cursor. `iter(it)` is `it` in Python too, which is what makes
        // an iterator usable directly in a `for`.
        if matches!(value, Value::Iterator(_)) {
            return Ok(value);
        }

        let state = match &value {
            // No positional access, so flatten once here rather than per step —
            // doing it inside `ForIter` would make iterating an n-element
            // container O(n²). A dict yields its keys, matching `sequence_items`.
            Value::Set(_) | Value::Dict(_) => IterState::Indexed {
                source: Value::new_list(sequence_items(&value).unwrap_or_default()),
                index: 0,
            },
            // Indexable as they are. A list stays aliased so in-place mutation is
            // visible, and a range stays lazy — indexing one is O(1) arithmetic.
            Value::List(_)
            | Value::Tuple(_)
            | Value::Str(_)
            | Value::Bytes(_)
            | Value::Range(..) => {
                IterState::Indexed {
                    source: value.clone(),
                    index: 0,
                }
            }
            // Already a cursor with its own position; no method lookup needed.
            Value::Generator(state) => IterState::Gen(state.clone()),
            // A file iterates over its lines, newlines kept.
            Value::Object(..) if crate::files::is_file(&value) => {
                let lines = crate::files::remaining_lines(self, &value)?;
                return self.make_iterator(Value::new_list(lines));
            }
            Value::Object(class_name, _) => {
                let class_name = class_name.clone();
                if self.find_method(&class_name, "__iter__").is_some() {
                    let produced = self.call_dunder_value(&value, "__iter__", Vec::new())?;
                    // Called exactly once, and the result must already *be* an
                    // iterator — CPython's rule, and not merely a convention: the
                    // usual `__iter__` returns `self`, so recursing here to
                    // re-derive an iterator from it never terminates.
                    return match &produced {
                        Value::Iterator(_) => Ok(produced),
                        // `def __iter__(self) { yield ... }` -- the usual way to
                        // make a class iterable. A generator is already an
                        // iterator, and not an object, so this cannot recurse.
                        Value::Generator(_) => self.make_iterator(produced),
                        Value::Object(produced_class, _)
                            if self.find_method(produced_class, "__next__").is_some() =>
                        {
                            Ok(Value::Iterator(Rc::new(RefCell::new(IterState::Object(
                                produced,
                            )))))
                        }
                        other => Err(format!(
                            "{}.__iter__ must return an iterator, got {}",
                            class_name,
                            type_name(other)
                        )),
                    };
                }
                if self.find_method(&class_name, "__next__").is_some() {
                    IterState::Object(value.clone())
                } else if self.find_method(&class_name, "__getitem__").is_some() {
                    IterState::Indexed {
                        source: value.clone(),
                        index: 0,
                    }
                } else {
                    return Err(format!(
                        "'{}' is not iterable: it defines no __iter__, __next__, or __getitem__",
                        class_name
                    ));
                }
            }
            other => {
                return Err(format!("'{}' object is not iterable", type_name(other)));
            }
        };
        Ok(Value::Iterator(Rc::new(RefCell::new(state))))
    }

    /// Build an uninitialised instance: allocate it and seed its declared fields.
    ///
    /// The half of construction that both `new Class(...)` and calling a class value
    /// must agree on. Kept in one place because getting it wrong is quiet — a missed
    /// base class means a field silently absent, and a missed `deep_copy` means every
    /// instance sharing one mutable default.
    fn new_instance(&mut self, class_name: &str) -> Result<Value, String> {
        let template = self.instance_template(class_name)?;
        let obj = Self::instance_of(&template);
        if error_lineage_of(self, &obj).iter().any(|kind| kind == "BaseException") {
            if let Value::Object(_, obj_ref) = &obj {
                let mut fields = obj_ref.borrow_mut();
                fields.insert(Key::from("kind"), Value::Str(crate::text::Text::from(class_name.to_string())));
                fields.insert(Key::from("message"), Value::Str(crate::text::Text::from(class_name.to_string())));
                fields.insert(Key::from("args"), Value::Tuple(std::rc::Rc::from(vec![].into_boxed_slice())));
            }
        }
        Ok(obj)
    }

    fn instance_of(template: &InstanceTemplate) -> Value {
        let mut attributes = crate::instructions::FieldMap::with_capacity(template.fields.len());
        for (field, value) in template.fields.iter() {
            attributes.insert(field.clone(), deep_copy(value));
        }
        Value::new_object(Rc::clone(&template.name), attributes)
    }

    /// The fields a new instance of `class_name` starts with, already merged
    /// base-first so a subclass overrides, and with the hierarchy checked.
    /// Values are copied per instance by `new_instance`, never shared.
    fn instance_template(&self, class_name: &str) -> Result<Rc<InstanceTemplate>, String> {
        if let Some(template) = self.instance_templates.borrow().get(class_name) {
            return Ok(Rc::clone(template));
        }
        let class_val = self
            .globals
            .get(class_name)
            .cloned()
            .ok_or_else(|| format!("Class {} not found", class_name))?;
        let Value::Class(class) = class_val else {
            return Err(format!("Cannot instantiate non-class {}", class_name));
        };
        self.check_bases(&class.name)?;
        let mut merged: Vec<(Key, Value)> = Vec::new();
        let own_fields = class.fields.borrow();
        let own = own_fields.iter().map(|(f, v)| (f, v));
        for (field, value) in self
            .inherited_fields(&class.name)
            .iter()
            .rev()
            .map(|(f, v)| (f, v))
            .chain(own)
        {
            let key = Key::from(field.as_str());
            match merged.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value.clone(),
                None => merged.push((key, value.clone())),
            }
        }
        let template = Rc::new(InstanceTemplate {
            name: Rc::from(class.name.as_str()),
            fields: merged,
            init: self.method_entry(&class.name, "init"),
        });
        self.instance_templates
            .borrow_mut()
            .insert(class_name.to_string(), Rc::clone(&template));
        Ok(template)
    }

    /// Refuse a class whose hierarchy names a base that is not a class.
    ///
    /// The MRO skips a base it cannot find, so `class W extends Nowhere` used to
    /// instantiate quietly as a class with no base at all — every method and
    /// field it meant to inherit simply absent. Python raises `NameError` at the
    /// definition; classes here are built at compile time and a base may arrive
    /// by `from m import Base`, so this is checked when the class is first used.
    fn check_bases(&self, class_name: &str) -> Result<(), String> {
        let mut pending = vec![class_name.to_string()];
        let mut seen = std::collections::HashSet::new();
        while let Some(current) = pending.pop() {
            if !seen.insert(current.clone()) {
                continue;
            }
            let Some(Value::Class(class)) = self.globals.get(&current) else {
                continue;
            };
            for base in class.extends.iter() {
                // A built-in error kind is a legitimate base: `class Timeout
                // extends IOError` is how a user error joins the hierarchy.
                if is_error_type(base) {
                    continue;
                }
                match self.class_reference(base) {
                    Some(Value::Class(class)) => pending.push(class.name.clone()),
                    Some(other) => {
                        return Err(format!(
                            "Base class '{}' of '{}' is a {}, not a class",
                            base,
                            current,
                            type_name(&other)
                        ))
                    }
                    None => {
                        return Err(format!(
                            "Base class '{}' of '{}' not found",
                            base, current
                        ))
                    }
                }
            }
        }
        Ok(())
    }

    /// Start instantiating `class_name` from the dispatch loop: the new object
    /// goes on the stack, and if the class has an `init`, a frame for it is
    /// pushed — marked `discard_return`, so the object rather than `init`'s
    /// return value is what remains. Returns the `init` frame's first `pc`, or
    /// `None` when there is no `init` to run.
    ///
    /// `new C(..)` and `C(..)` both come here, so both get `check_bases` and
    /// the same field seeding — `new` had a copy of its own that skipped the
    /// check.
    fn begin_instance(
        &mut self,
        class_name: &str,
        args: Vec<Value>,
        kw: Option<&[String]>,
        pc: usize,
    ) -> Result<Option<usize>, String> {
        let template = self.instance_template(class_name)?;
        let obj = self.new_instance(class_name)?;
        let Value::Object(name, obj_ref) = &obj else {
            unreachable!("new_instance always returns an Object");
        };
        let (name, obj_ref) = (name.clone(), obj_ref.clone());
        self.stack.push(obj);
        let Some(init) = template.init.clone() else {
            if self.seed_error_fields(&obj_ref_value(&name, &obj_ref), &args)? {
                return Ok(None);
            }
            if !args.is_empty() {
                return Err(format!(
                    "{}() takes no arguments: the class defines no init",
                    class_name
                ));
            }
            return Ok(None);
        };
        let sig = init
            .sig
            .clone()
            .ok_or_else(|| format!("No parameter info for {}", init.mangled))?;
        let receiver = Value::Object(name, obj_ref);
        let slots = bind_arguments(&sig, args, kw, Some(receiver), &init.mangled)?;
        if let Some(frame) = self.frames.last_mut() {
            frame.pc = pc;
        }
        self.enter_frame(
            Frame {
            pc: init.start,
            base: 0,
            locals: 0,
            cells: FastMap::default(),
            captured: Vec::new(),
            func_name: Some(Rc::clone(&init.mangled)),
            discard_return: true,
        },
            slots,
        )?;
        Ok(Some(init.start))
    }

    /// Give an instance of a user error class -- one whose hierarchy reaches a
    /// built-in kind, as in `class CalcError extends ValueError {}` -- the
    /// constructor the built-in kinds have, when it defines no `init` of its
    /// own: an optional message, and `kind` and `message` fields shaped as
    /// `ValueError("...")` builds them. Python's subclass inherits `__init__`
    /// the same way; without this, `CalcError("bad")` was refused for taking
    /// an argument. Answers whether the class was such an error.
    fn seed_error_fields(&mut self, obj: &Value, args: &[Value]) -> Result<bool, String> {
        let Value::Object(class_name, fields) = obj else {
            return Ok(false);
        };
        if !error_lineage_of(self, obj).iter().any(|kind| kind == "BaseException") {
            return Ok(false);
        }
        let (message, tuple_args) = if args.is_empty() {
            (class_name.to_string(), Vec::new())
        } else if args.len() == 1 {
            let msg = match &args[0] {
                Value::Nil => class_name.to_string(),
                Value::Str(text) => String::from(text.clone()),
                other => self.render(other, false)?,
            };
            (msg, args.to_vec())
        } else {
            let tuple = Value::Tuple(std::rc::Rc::from(args.to_vec().into_boxed_slice()));
            let msg = self.render(&tuple, false)?;
            (msg, args.to_vec())
        };
        let mut fields = fields.borrow_mut();
        fields.insert(Key::from("kind"), Value::Str(crate::text::Text::from(class_name.to_string())));
        fields.insert(Key::from("message"), Value::Str(crate::text::Text::from(message)));
        fields.insert(Key::from("args"), Value::Tuple(std::rc::Rc::from(tuple_args.into_boxed_slice())));
        Ok(true)
    }

    /// Instantiate a class and run its `init`, returning the object.
    ///
    /// The re-entrant counterpart to `Instruction::Instantiate`: used when the class
    /// arrives as a *value* rather than a compile-time name, which is what makes
    /// `cls(...)` work inside a `@classmethod` — the whole point of having one.
    pub fn construct(
        &mut self,
        class_name: &str,
        args: Vec<Value>,
        kw: Option<&[String]>,
    ) -> Result<Value, String> {
        let obj = self.new_instance(class_name)?;
        let Value::Object(ref actual, ref obj_ref) = obj else {
            unreachable!("new_instance always returns an Object");
        };
        // The *lookup* class must be the one the MRO walk actually found `init`
        // on, not the receiver's own: `call_blaze` re-mangles `Class.method` from
        // it, so passing the subclass asks for an `init` that inheritance was
        // supposed to supply. `new B(1)` went through `Instantiate`, which already
        // used the resolved name, so only the class-as-callable form was wrong.
        if let Some(entry) = self.method_entry(actual, "init") {
            let receiver = Value::bound_method(obj_ref.clone(), actual.clone(), entry);
            // `init`'s own return value is discarded; the object is the result.
            self.call_blaze(&receiver, args, kw)?;
        } else if self.seed_error_fields(&obj, &args)? {
        } else if !args.is_empty() {
            return Err(format!(
                "{}() takes no arguments: the class defines no init",
                class_name
            ));
        }
        Ok(obj)
    }

    /// A generator holding a fresh, unstarted frame.
    fn new_generator(frame: Frame, slots: Vec<Value>) -> Value {
        Self::suspended_call(frame, slots, false)
    }

    /// A coroutine: the same suspended frame, carrying the type that says an
    /// event loop rather than a `for` is meant to drive it.
    fn new_coroutine(frame: Frame, slots: Vec<Value>) -> Value {
        Self::suspended_call(frame, slots, true)
    }

    /// A frame that has not started, detached: its locals are the start of the
    /// generator's saved stack, and its `base` is relative to that.
    fn suspended_call(mut frame: Frame, slots: Vec<Value>, is_async: bool) -> Value {
        frame.base = 0;
        frame.locals = slots.len();
        let state = Rc::new(RefCell::new(crate::instructions::GenState {
            frame: Some(frame),
            stack: slots,
            running: false,
            started: false,
            returned: Value::Nil,
            closed: false,
            handlers: Vec::new(),
        }));
        if is_async {
            Value::Coroutine(state)
        } else {
            Value::Generator(state)
        }
    }

    /// Run a generator until its next `yield`, or to completion.
    ///
    /// `sent` becomes the value of the `yield` expression that suspended it, which
    /// is what `send(gen, x)` delivers; plain iteration sends nil.
    ///
    /// The mechanism is the same re-entrancy `call_value` uses — push a frame, run
    /// to a known depth — with one addition: the generator carries its own slice of
    /// the operand stack, because a `yield` can suspend part-way through an
    /// expression and those operands must come back.
    pub fn resume_generator(
        &mut self,
        state: &Rc<RefCell<crate::instructions::GenState>>,
        sent: Value,
    ) -> Result<Option<Value>, String> {
        self.resume_with(state, Resume::Send(sent))
    }

    /// `resume_generator`, but the resumption may be a raise rather than a value.
    ///
    /// `Resume::Throw` is what `gen.throw(e)` and `gen.close()` need: the body
    /// continues from its suspension point with an error in flight, so its own
    /// `try`/`catch` and `finally` get to run. Sharing this body with `send` is
    /// deliberate — the frame handling, the operand splice, and the
    /// finished-generator bookkeeping are identical, and only the first moment
    /// after the frame is pushed differs.
    pub fn resume_with(
        &mut self,
        state: &Rc<RefCell<crate::instructions::GenState>>,
        action: Resume,
    ) -> Result<Option<Value>, String> {
        let (frame, saved_stack, started, saved_handlers) = {
            let mut gen = state.borrow_mut();
            if gen.running {
                // Reachable: `def g() { yield next(it) }` where `it` is `g`'s own
                // generator. Without the guard, the frame would be resumed while
                // already on the frame stack and its slots would be corrupted.
                return Err("generator is already running".to_string());
            }
            match gen.frame.take() {
                // Finished generators are inert rather than an error, so iterating
                // one twice simply yields nothing the second time. Throwing into
                // one is different: there is no body left to handle the error, so
                // it surfaces at the call site — as in Python.
                None => {
                    return match action {
                        Resume::Send(_) => Ok(None),
                        Resume::Throw(value) => Err(self.raise(value)),
                    }
                }
                Some(frame) => {
                    gen.running = true;
                    (
                        frame,
                        std::mem::take(&mut gen.stack),
                        gen.started,
                        std::mem::take(&mut gen.handlers),
                    )
                }
            }
        };

        let base_frames = self.frames.len();
        let base_stack = self.stack.len();
        let base_handlers = self.try_handlers.len();
        if let Err(err) = self.isolate.sandbox.check_depth(
            base_frames + 1,
            base_stack.saturating_add(saved_stack.len()).saturating_add(1),
        ) {
            self.throwing = None;
            return Err(err);
        }
        self.stack.extend(saved_stack);
        // Re-install the body's own `try` handlers, rebased onto where the frame
        // and stack sit *this* time — a later resume is at a different depth, and
        // an absolute depth would truncate frames belonging to the caller.
        for (frames_rel, stack_rel, catch_pc, finally_pc) in saved_handlers {
            self.try_handlers.push((
                base_frames + frames_rel,
                base_stack + stack_rel,
                catch_pc,
                finally_pc,
            ));
        }
        match action {
            Resume::Send(sent) if started => {
                // Lands where the suspended `Yield` instruction's result belongs,
                // so `x = yield v` binds this.
                self.stack.push(sent);
            }
            // A generator that has not started yet enters at its first instruction
            // and has no `yield` expression waiting for a value, so nothing is
            // pushed. Throwing pushes nothing either — the raise takes the place of
            // the value the suspended `yield` would have produced.
            Resume::Send(_) => {}
            Resume::Throw(value) => self.throwing = Some(self.raise(value)),
        }
        // Its locals are the start of the slice just restored.
        let mut frame = frame;
        frame.base += base_stack;
        self.frames.push(frame);
        self.sync_base();

        let outcome = self.run_until(base_frames);
        // Cleared unconditionally. A frame whose `pc` is already past the end of
        // the instruction vector executes nothing, and a leftover here would raise
        // inside the *next* run instead — of any generator, at any point.
        self.throwing = None;
        // Taken unconditionally: leaving either set would let the *next* resume, of
        // any generator, pick up this one's leftovers.
        let yielded = self.yielded.take();
        let suspended = self.suspended.take();

        let mut gen = state.borrow_mut();
        gen.running = false;
        gen.started = true;

        if let Err(e) = outcome {
            // A failed body finishes the generator: Python does the same, and
            // resuming a frame that already unwound would be meaningless.
            gen.stack.clear();
            gen.handlers.clear();
            self.stack.truncate(base_stack);
            self.try_handlers.truncate(base_handlers);
            return Err(e);
        }

        match (yielded, suspended) {
            (Some(value), Some(mut frame)) => {
                // Detached again: its locals travel at the start of its slice.
                frame.base -= base_stack;
                // Everything the body pushed and has not consumed is its own —
                // its operands, and equally its `try` handlers, which must not be
                // left on the VM's stack for an unrelated error to find.
                gen.stack = self.stack.split_off(base_stack);
                gen.handlers = self
                    .try_handlers
                    .split_off(base_handlers)
                    .into_iter()
                    .map(|(frames, stack, catch_pc, finally_pc)| {
                        (frames - base_frames, stack - base_stack, catch_pc, finally_pc)
                    })
                    .collect();
                gen.frame = Some(frame);
                Ok(Some(value))
            }
            // The body returned. Its value ends the iteration rather than becoming
            // an item, so `Ok(None)` — but it is *recorded* rather than thrown away,
            // because `x = yield from g()` binds exactly this.
            _ => {
                gen.returned = self.stack.get(base_stack).cloned().unwrap_or(Value::Nil);
                self.stack.truncate(base_stack);
                self.try_handlers.truncate(base_handlers);
                gen.stack.clear();
                gen.handlers.clear();
                Ok(None)
            }
        }
    }

    /// `gen.close()` — raise `GeneratorExit` at the suspension point so the body's
    /// `finally` clauses run, then finish the generator.
    ///
    /// Three outcomes, matching Python: the body lets the exit through (or was
    /// never started, or is already finished) and this returns quietly; the body
    /// catches it and *returns*, which is also fine; or the body catches it and
    /// yields again, which is an error — a generator that refuses to close would
    /// otherwise leave its caller with no way to release it.
    pub fn close_generator(
        &mut self,
        state: &Rc<RefCell<crate::instructions::GenState>>,
    ) -> Result<Value, String> {
        {
            let mut gen = state.borrow_mut();
            if gen.closed || gen.frame.is_none() {
                // Idempotent, and closing a finished generator is a no-op.
                gen.closed = true;
                return Ok(Value::Nil);
            }
            if !gen.started {
                // Never entered, so there is no `finally` to run and nothing to
                // unwind. Dropping the frame is the whole of the cleanup.
                gen.frame = None;
                gen.closed = true;
                return Ok(Value::Nil);
            }
        }

        let exit = self
            .globals
            .get("GeneratorExit")
            .cloned()
            .unwrap_or_else(|| Value::Str(crate::text::Text::from("GeneratorExit".to_string())));
        let outcome = self.resume_with(state, Resume::Throw(exit));

        let mut gen = state.borrow_mut();
        gen.closed = true;
        gen.frame = None;
        gen.stack.clear();

        match outcome {
            // The exit travelled out, which is the ordinary path: swallowed here,
            // because `close()` asked for it.
            Err(e) if self.error_is_kind(&e, "GeneratorExit") => {
                self.pending_error = None;
                Ok(Value::Nil)
            }
            Err(e) => Err(e),
            // The body caught the exit and yielded rather than finishing.
            Ok(Some(_)) => Err("generator ignored GeneratorExit".to_string()),
            Ok(None) => Ok(Value::Nil),
        }
    }

    /// Every element of anything iterable, draining the protocol when needed.
    ///
    /// `sequence_items` is the no-VM fast path and covers the builtin containers;
    /// it cannot help with an iterator or a user object, because advancing either
    /// may run Blaze code. This is what the builtins that need all the elements
    /// (`sorted`, `sum`, `list`, ...) call, so `sorted(iter(xs))` and
    /// `sum(my_iterable)` work rather than reporting "not iterable".
    pub fn iterable_to_vec(&mut self, value: &Value) -> Result<Vec<Value>, String> {
        if let Some(items) = try_sequence_items(value)? {
            return Ok(items);
        }
        let iter = self.make_iterator(value.clone())?;
        let Value::Iterator(state) = &iter else {
            return Err(format!("'{}' object is not iterable", type_name(value)));
        };
        let state = state.clone();
        self.root(iter.clone());
        let mut items = Vec::new();
        while let Some(v) = self.advance_iterator(&state)? {
            self.isolate.sandbox.check_collection_len(
                items.len() + 1,
                std::mem::size_of::<Value>(),
                "iterable",
            )?;
            // Each step may run Blaze code (a generator body, a `__next__`, a
            // `map` function) and so a collection; what has been drained so far
            // is held only here.
            self.root(v.clone());
            items.push(v);
        }
        Ok(items)
    }

    /// One step of an iterator, for the `next()` builtin. Takes the value rather
    /// than the state so callers need not know the representation.
    pub fn next_of(&mut self, iter: &Value) -> Result<Option<Value>, String> {
        let Value::Iterator(state) = iter else {
            return Err(format!("next() requires an iterator, got {}", type_name(iter)));
        };
        let state = state.clone();
        self.advance_iterator(&state)
    }

    /// The next value, or `None` when the iterator is spent.
    fn advance_iterator(&mut self, state: &Rc<RefCell<IterState>>) -> Result<Option<Value>, String> {
        // What kind of step this is, decided while the borrow is held and acted on
        // after it is released — `__next__` is arbitrary Blaze code and may well
        // touch this same iterator, which would panic on a second borrow.
        enum Step {
            Take(Value, usize),
            /// The next value is already known: a range's, by arithmetic.
            Give(Value),
            Ask(Value),
            Resume(Rc<RefCell<crate::instructions::GenState>>),
            /// Source iterator(s), plus the function/predicate/index it needs.
            Map(Vec<Value>, Value),
            Filter(Value, Value),
            Enumerate(Value, i64),
            Zip(Vec<Value>),
            Chain(Value, Option<Value>),
            Done,
        }

        let step = {
            let mut st = state.borrow_mut();
            match &mut *st {
                // A range's next element is arithmetic, and the general path
                // below would compute its whole length (a 128-bit division)
                // on every step to compare against.
                IterState::Indexed { source: Value::Range(range), index } => {
                    let (start, stop, step) = (&range.0, &range.1, &range.2);
                    let value = *start as i128 + *index as i128 * *step as i128;
                    let inside = match (*step).cmp(&0) {
                        std::cmp::Ordering::Greater => value < *stop as i128,
                        std::cmp::Ordering::Less => value > *stop as i128,
                        std::cmp::Ordering::Equal => false,
                    };
                    if inside {
                        *index += 1;
                        Step::Give(Value::Int(value as i64))
                    } else {
                        Step::Done
                    }
                }
                IterState::Indexed { source, index } => {
                    let len = self.iterable_len(source)?;
                    if *index >= len {
                        Step::Done
                    } else {
                        let at = *index;
                        *index += 1;
                        Step::Take(source.clone(), at)
                    }
                }
                IterState::Object(obj) => Step::Ask(obj.clone()),
                IterState::Gen(state) => Step::Resume(state.clone()),
                IterState::Mapped { sources, func } => Step::Map(sources.clone(), func.clone()),
                IterState::Filtered { source, pred } => {
                    Step::Filter(source.clone(), pred.clone())
                }
                IterState::Enumerated { source, next } => {
                    let at = *next;
                    // Bumped now rather than after the source answers. If it is
                    // exhausted the counter is never read again, so this is
                    // equivalent and keeps the borrow short.
                    *next += 1;
                    Step::Enumerate(source.clone(), at)
                }
                IterState::Zipped { sources } => Step::Zip(sources.clone()),
                IterState::Chained { outer, inner } => Step::Chain(outer.clone(), inner.clone()),
            }
        };

        match step {
            Step::Done => Ok(None),
            Step::Give(value) => Ok(Some(value)),
            Step::Take(source, at) => Ok(Some(self.index_into(&source, at)?)),
            // Plain iteration sends nothing in; `send` is the way to pass a value.
            Step::Resume(state) => self.resume_generator(&state, Value::Nil),
            Step::Map(sources, func) => {
                let Some(args) = self.next_row(&sources)? else {
                    return Ok(None);
                };
                Ok(Some(self.call_value(&func, args)?))
            }
            Step::Filter(source, pred) => {
                // The only step that can consume more than one source element, so
                // the loop lives here rather than in the caller.
                loop {
                    let Some(v) = self.next_of(&source)? else {
                        return Ok(None);
                    };
                    let wanted = match &pred {
                        // `filter(nil, xs)` keeps the truthy elements.
                        Value::Nil => is_truthy(&v),
                        f => is_truthy(&self.call_value(f, vec![v.clone()])?),
                    };
                    if wanted {
                        return Ok(Some(v));
                    }
                }
            }
            Step::Enumerate(source, at) => match self.next_of(&source)? {
                None => Ok(None),
                Some(v) => Ok(Some(Value::Tuple((vec![Value::Int(at), v]).into()))),
            },
            Step::Zip(sources) => match self.next_row(&sources)? {
                Some(row) => Ok(Some(Value::Tuple((row).into()))),
                None => Ok(None),
            },
            Step::Chain(outer, mut inner) => loop {
                if let Some(current) = &inner {
                    if let Some(v) = self.next_of(current)? {
                        return Ok(Some(v));
                    }
                }
                // The current iterable is spent (or there was none yet): take
                // the next. The borrow is not held while either runs, since
                // both may be arbitrary Blaze code.
                let next = match self.next_of(&outer)? {
                    Some(iterable) => Some(self.make_iterator(iterable)?),
                    None => None,
                };
                if let IterState::Chained { inner: slot, .. } = &mut *state.borrow_mut() {
                    slot.clone_from(&next);
                }
                match next {
                    Some(it) => inner = Some(it),
                    None => return Ok(None),
                }
            },
            Step::Ask(obj) => match self.call_dunder_value(&obj, "__next__", Vec::new()) {
                Ok(v) => Ok(Some(v)),
                // Exhaustion travels as an exception, as in Python. Anything else
                // is a real failure and propagates.
                Err(e) if self.error_is_stop_iteration(&e) => {
                    self.pending_error = None;
                    Ok(None)
                }
                Err(e) => Err(e),
            },
        }
    }

    /// One element from each source, or `None` once any of them is spent.
    ///
    /// Shared by `map` and `zip`, whose multi-source behaviour is the same
    /// question asked twice. Two details match CPython and are worth keeping:
    /// sources are advanced left to right and the walk **stops at the first
    /// exhausted one**, so a later generator is not stepped past the end; and no
    /// sources at all yields nothing, rather than an endless run of empty rows.
    fn next_row(&mut self, sources: &[Value]) -> Result<Option<Vec<Value>>, String> {
        if sources.is_empty() {
            return Ok(None);
        }
        let mut row = Vec::with_capacity(sources.len());
        for source in sources {
            match self.next_of(source)? {
                Some(v) => row.push(v),
                None => return Ok(None),
            }
        }
        Ok(Some(row))
    }

    /// Put a thrown value in flight, handing back the message that carries it.
    ///
    /// The value travels in `pending_error` so a `catch` clause binds the object
    /// the program threw; the message is what the traceback and the `error_is_*`
    /// checks see when nothing catches it.
    fn raise(&mut self, value: Value) -> String {
        let value = match value {
            Value::NativeFunction(f) => f(Vec::new()).unwrap_or(value),
            other => other,
        };
        let message = crate::instructions::format_value(&value, false);
        self.pending_error = Some(value);
        message
    }

    /// Whether an error means "this iterator is finished".
    ///
    /// A `throw StopIteration` arrives as the thrown value in `pending_error`; an
    /// internal one arrives only as a message. Both are checked, so a user class
    /// and a builtin can end an iteration the same way.
    fn error_is_stop_iteration(&self, message: &str) -> bool {
        self.error_is_kind(message, "StopIteration")
    }

    /// Whether `value` is one of the error types named in `wanted`.
    ///
    /// Non-raising by construction: a value that is not an error at all matches
    /// nothing, so the next clause -- or the re-throw the compiler puts at the
    /// end of the chain -- gets its turn.
    fn error_matches(&self, value: &Value, wanted: &[String]) -> bool {
        let lineage = error_lineage_of(self, value);
        wanted.iter().any(|w| {
            let w = self.resolve_class(w).unwrap_or_else(|| w.clone());
            lineage.contains(&w)
        })
    }

    /// Whether the in-flight error is of a particular kind.
    ///
    /// A thrown value arrives in `pending_error` and an internal one only as a
    /// message, so both are checked — which is what lets a user class and a
    /// builtin signal the same condition the same way.
    fn error_is_kind(&self, message: &str, kind: &str) -> bool {
        if let Some(value) = &self.pending_error {
            if let Value::Object(_, fields) = value {
                if let Some(Value::Str(k)) = fields.borrow().get(&Key::from("kind")) {
                    return k == kind;
                }
            }
            if let Value::Str(s) = value {
                return s == kind;
            }
        }
        message.contains(kind)
    }

    /// How many elements an indexed iterator's source currently has.
    ///
    /// Re-read every step rather than cached, which is what the index-loop `for`
    /// did: appending to a list while looping over it lengthens the loop. A user
    /// class answers through `__len__`.
    fn iterable_len(&mut self, source: &Value) -> Result<usize, String> {
        Ok(match source {
            Value::List(l) => l.borrow().len(),
            Value::Tuple(t) => t.len(),
            Value::Str(s) => s.char_count(),
            Value::Bytes(b) => b.len(),
            Value::Range(r) => crate::instructions::range_len(r.0, r.1, r.2),
            Value::Object(..) => match self.call_dunder_value(source, "__len__", Vec::new())? {
                Value::Int(n) if n >= 0 => n as usize,
                other => {
                    return Err(format!(
                        "__len__ must return a non-negative integer, got {}",
                        crate::instructions::format_value(&other, false)
                    ))
                }
            },
            other => return Err(format!("'{}' has no length", type_name(other))),
        })
    }

    /// One positional element, by the same rules `Index` uses.
    fn index_into(&mut self, source: &Value, at: usize) -> Result<Value, String> {
        let idx = at as i64;
        Ok(match source {
            Value::List(l) => l.borrow()[at].clone(),
            Value::Tuple(t) => t[at].clone(),
            Value::Bytes(b) => {
                Value::Int(*b.get(at).ok_or("bytes index out of range")? as i64)
            }
            Value::Str(s) => Value::Str(
                crate::text::Text::from(s.chars()
                    .nth(at)
                    .map(|c| c.to_string())
                    .ok_or("string index out of range")?),
            ),
            // O(1) arithmetic, which is what keeps a huge range from ever being
            // materialized.
            Value::Range(r) => {
                let (a, b, c) = (&r.0, &r.1, &r.2);
                if at >= crate::instructions::range_len(*a, *b, *c) {
                    return Err("range index out of range".to_string());
                }
                Value::Int(a + idx * c)
            }
            Value::Object(..) => {
                self.call_dunder_value(source, "__getitem__", vec![Value::Int(idx)])?
            }
            other => return Err(format!("'{}' is not indexable", type_name(other))),
        })
    }

    /// Call a dunder method and return its value, rather than handing back a jump
    /// target the way `dispatch_dunder` does.
    ///
    /// `dispatch_dunder` suits an operator, whose result *is* the whole answer of
    /// the instruction. Iteration needs the value mid-instruction — to decide
    /// whether to jump — so it goes through the re-entrant path instead.
    pub(crate) fn call_dunder_value(
        &mut self,
        receiver: &Value,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        let Value::Object(class_name, obj_ref) = receiver else {
            return Err(format!("{} expects an object", method));
        };
        let Some(entry) = self.method_entry(class_name, method) else {
            return Err(format!("'{}' has no {}", class_name, method));
        };
        let callee = Value::bound_method(obj_ref.clone(), class_name.clone(), entry);
        self.call_value(&callee, args)
    }

    /// Render a value for `print` and `str()`, letting a user's `__str__` run —
    /// including on objects *nested inside* a collection, which is what
    /// `format_value` alone cannot do.
    pub fn render(&mut self, value: &Value, nested: bool) -> Result<String, String> {
        // The closure holds the only `&mut self` for the duration; `format_with`
        // itself needs no VM, which is the whole point of the split.
        let mut on_object = |v: &Value, nested: bool| self.render_object(v, nested);
        crate::instructions::format_with(value, nested, &mut on_object)
    }

    /// `__str__`/`__repr__` for one object, or `None` to let `<object Name>` stand.
    fn render_object(&mut self, value: &Value, nested: bool) -> Result<Option<String>, String> {
        let Value::Object(class_name, _) = value else {
            return Ok(None);
        };
        // CPython uses `__repr__` inside a collection and `__str__` at the top
        // level. Blaze looks for both in that order, with one deliberate
        // divergence: CPython's *nested* fallback is the default `<object ...>`,
        // never `__str__`, so a class defining only `__str__` reads unhelpfully
        // inside a list. Falling back the other way in both positions is what a
        // language with one such dunder should do.
        let order = if nested {
            ["__repr__", "__str__"]
        } else {
            ["__str__", "__repr__"]
        };
        for name in order {
            if self.find_method(class_name, name).is_none() {
                continue;
            }
            let rendered = self.call_dunder_value(value, name, Vec::new())?;
            return Ok(Some(match rendered {
                // Used verbatim, unquoted, even nested: an object's rendering is
                // its own, not a string that happens to be inside a list.
                Value::Str(s) => String::from(s),
                // Anything else is rendered as usual. A `__str__` returning the
                // object itself terminates on the cycle guard `format_with`
                // entered before calling here, rather than recursing.
                other => self.render(&other, nested)?,
            }));
        }
        Ok(None)
    }

    /// Call any callable value from Rust, and hand back what it returned.
    ///
    /// This is the entry point a `NativeVm` builtin uses for its callback. Native
    /// callees run directly; a Blaze function pushes a frame and is driven to
    /// completion by a nested `run_until`.
    pub fn call_value(&mut self, callee: &Value, args: Vec<Value>) -> Result<Value, String> {
        // A callable object: `map(scaler, xs)` where `scaler` has `__call__`.
        if let Value::Object(class, fields) = callee {
            if let Some(entry) = self.method_entry(class, "__call__") {
                let bound = Value::bound_method(Rc::clone(fields), Rc::clone(class), entry);
                return self.call_value(&bound, args);
            }
        }
        if let Value::Type(name) = callee {
            let ctor = self.type_constructor(name)?;
            return self.call_value(&ctor, args);
        }
        match callee {
            Value::NativeFunction(f) => self.call_native(*f, args),
            Value::BoundNative(bound) => {
                let (receiver, _, f) = &**bound;
                let mut full = Vec::with_capacity(args.len() + 1);
                full.push(receiver.clone());
                full.extend(args);
                self.call_native(*f, full)
            }
            Value::NativeVm(def, receiver) => {
                let mut full = Vec::with_capacity(args.len() + 1);
                if let Some(r) = receiver {
                    full.push((**r).clone());
                }
                full.extend(args);
                let bound = def.bind(full, None)?;
                self.native_roots.extend(bound.iter().cloned());
                (def.func)(self, bound)
            }
            Value::BoundClassMethod(bound) => {
                let (class_name, mangled) = &**bound;
                let class_value = self
                    .globals
                    .get(class_name)
                    .cloned()
                    .ok_or_else(|| format!("Class {} not found", class_name))?;
                let mut full = Vec::with_capacity(args.len() + 1);
                full.push(class_value);
                full.extend(args);
                let function = self.function_ref(mangled)?;
                self.call_blaze(&Value::Function(function), full, None)
            }
            Value::Function(_) | Value::Closure(_) | Value::BoundMethod(..) => {
                self.call_blaze(callee, args, None)
            }
            other => Err(format!("'{}' object is not callable", type_name(other))),
        }
    }

    /// Push a frame for a Blaze-defined callee and run only that call.
    fn call_blaze(
        &mut self,
        callee: &Value,
        args: Vec<Value>,
        kw: Option<&[String]>,
    ) -> Result<Value, String> {
        /// Deep enough for any realistic nesting of callback-taking builtins,
        /// shallow enough to stay well clear of the stack.
        ///
        /// Measured with this check lifted: the 64 MB interpreter stack (see
        /// `on_big_stack` in main.rs) carries between 400 and 600 levels before
        /// overflowing, so 64 leaves roughly an eightfold margin. Note the margin
        /// depends on that stack size — raising this without raising that trades a
        /// catchable error for a process abort.
        const MAX_NATIVE_DEPTH: usize = 64;
        if self.native_depth >= MAX_NATIVE_DEPTH {
            return Err(format!(
                "Maximum callback nesting depth ({}) exceeded",
                MAX_NATIVE_DEPTH
            ));
        }

        // Every callee here is already resolved -- a function or closure
        // carries its `FunctionRef`, a bound method its `MethodEntry` -- so
        // nothing is looked up by name.
        let (name, start_pc, sig, captured, receiver) = match callee {
            Value::Function(f) => (Rc::clone(&f.name), f.start, Rc::clone(&f.sig), Vec::new(), None),
            Value::Closure(c) => {
                let f = &c.function;
                (Rc::clone(&f.name), f.start, Rc::clone(&f.sig), c.captured.clone(), None)
            }
            Value::BoundMethod(bound) => {
                let entry = &bound.entry;
                let sig = entry
                    .sig
                    .clone()
                    .ok_or_else(|| format!("No parameter info for {}", entry.mangled))?;
                (
                    Rc::clone(&entry.mangled),
                    entry.start,
                    sig,
                    Vec::new(),
                    // The real class, so an override still wins — same reason
                    // `CallDynamic` keeps them apart.
                    Some(Value::Object(bound.class.clone(), bound.fields.clone())),
                )
            }
            other => return Err(format!("'{}' object is not callable", type_name(other))),
        };
        let slots = bind_arguments(&sig, args, kw, receiver, &name)?;

        let frame = Frame {
            pc: start_pc,
            base: 0,
            locals: 0,
            cells: FastMap::default(),
            captured,
            func_name: Some(name),
            discard_return: false,
        };
        // Calling a generator function yields the generator itself, so
        // `map(gen_fn, xs)` produces generators rather than running any of them.
        if sig.is_async {
            return Ok(Self::new_coroutine(frame, slots));
        }
        if sig.is_generator {
            return Ok(Self::new_generator(frame, slots));
        }

        let base = self.frames.len();
        self.enter_frame(frame, slots)?;

        self.native_depth += 1;
        let outcome = self.run_until(base);
        self.native_depth -= 1;
        // Frames above `base` are deliberately left in place on failure: they are
        // the traceback, and whichever handler catches this truncates to its own
        // depth anyway.
        outcome?;

        self.stack
            .pop()
            .ok_or_else(|| "callback returned no value".to_string())
    }

    /// How many collectable containers are currently registered. Drives the
    /// allocation-based collection trigger.
    fn heap_size(&self) -> usize {
        self.isolate.dicts.borrow().len() + self.isolate.lists.borrow().len()
    }
}

/// Bounds-check a sequence index, returning a catchable error rather than
/// panicking. Negative indices count back from the end, as in Python.
pub(crate) fn resolve_index(idx: i64, len: usize, kind: &str) -> Result<usize, String> {
    let adjusted = if idx < 0 { idx + len as i64 } else { idx };
    if adjusted < 0 || adjusted as usize >= len {
        return Err(format!(
            "{} index {} out of range (length {})",
            kind, idx, len
        ));
    }
    Ok(adjusted as usize)
}

/// The elements of anything list-like, as an owned vector, checking
/// collection-size limits before materializing a lazy `range`.
pub(crate) fn try_sequence_items(v: &Value) -> Result<Option<Vec<Value>>, String> {
    match v {
        Value::Range(r) => Ok(Some(Value::try_range_to_vec(r.0, r.1, r.2)?)),
        _ => Ok(sequence_items(v)),
    }
}

/// The elements of anything list-like, as an owned vector.
///
/// A range materializes here — the point of the lazy representation is that
/// iterating and indexing never do, not that it can never be turned into a list.
pub(crate) fn sequence_items(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::List(l) => Some(l.borrow().clone()),
        Value::Tuple(t) => Some(t.clone().to_vec()),
        // Sorted, so iterating a set is reproducible. Python's order is an
        // implementation detail; a language with golden tests cannot afford one.
        Value::Set(set) => {
            let mut keys: Vec<Key> = set.borrow().iter().cloned().collect();
            keys.sort();
            Some(keys.iter().map(Key::to_value).collect())
        }
        Value::Range(r) => Some(Value::range_to_vec(r.0, r.1, r.2)),
        // A string iterates as its characters, as in Python. This belongs here
        // rather than at each call site: `list`, `set`, and slice assignment each
        // carried their own copy of it, which is why `sorted("banana")` and
        // `min("hello")` — iterating a string anywhere else — did not work.
        Value::Str(s) => Some(s.chars().map(|c| Value::Str(crate::text::Text::from(c.to_string()))).collect()),
        // Bytes iterate as *integers*, not one-byte strings. Python 3's rule,
        // and the point of the type: `b"ab"[0]` is 97, so a byte cannot be
        // mistaken for a character.
        Value::Bytes(b) => Some(b.iter().map(|&n| Value::Int(n as i64)).collect()),
        // A dict iterates as its keys in insertion order, as in Python.
        // `make_iterator` converts one the same way, so `for k in d` and
        // `list(d)` cannot disagree about what iterating a dict means.
        Value::Dict(d) => Some(d.borrow().keys().map(Key::to_value).collect()),
        _ => None,
    }
}

/// Where an *empty* contiguous slice inserts. `xs[2:2] = ys` selects nothing,
/// so there is no first index to splice at — the clamped start is the position.
fn slice_insert_point(start: Option<i64>, len: usize) -> usize {
    match start {
        None => 0,
        Some(i) => {
            let i = if i < 0 { i + len as i64 } else { i };
            i.clamp(0, len as i64) as usize
        }
    }
}

/// A short, user-facing name for a value's type, for error messages.
/// `sequence * count` for the three sequence types, or `None` when this pair is
/// not a repetition at all and should go to the numeric path.
///
/// A `bool` counts as its integer, as everywhere else in the language. The
/// result is capped so that `"x" * 10_000_000_000` reports a length rather than
/// trying to allocate it.
fn repeat_sequence(sequence: &Value, count: &Value) -> Option<Result<Value, String>> {
    let times = match count {
        Value::Int(n) => *n,
        Value::Bool(b) => i64::from(*b),
        _ => return None,
    };

    let (byte_len, elem_len, is_bytes) = match sequence {
        Value::Str(s) => (s.len(), s.len(), true),
        Value::Bytes(b) => (b.len(), b.len(), true),
        Value::List(items) => (0, items.borrow().len(), false),
        Value::Tuple(items) => (0, items.len(), false),
        _ => return None,
    };

    let n = if times <= 0 {
        0usize
    } else {
        match usize::try_from(times) {
            Ok(n) => n,
            Err(_) => {
                if elem_len == 0 {
                    0
                } else {
                    return Some(Err(format!(
                        "MemoryError: repeating this sequence {} times exceeds addressable memory",
                        times
                    )));
                }
            }
        }
    };

    if is_bytes {
        let total_bytes = match byte_len.checked_mul(n) {
            Some(total) => total,
            None => {
                return Some(Err(format!(
                    "MemoryError: repeating this sequence {} times overflows size",
                    times
                )));
            }
        };
        if let Err(e) = crate::sandbox::check_string_bytes(total_bytes, "sequence repetition") {
            return Some(Err(e));
        }
    } else {
        let total_elems = match elem_len.checked_mul(n) {
            Some(total) => total,
            None => {
                return Some(Err(format!(
                    "MemoryError: repeating this sequence {} times overflows length",
                    times
                )));
            }
        };
        if let Err(e) = crate::sandbox::check_collection_len(
            total_elems,
            std::mem::size_of::<Value>(),
            "sequence repetition",
        ) {
            return Some(Err(e));
        }
    }

    Some(Ok(match sequence {
        Value::Str(s) => Value::Str(crate::text::Text::from(s.repeat(n))),
        Value::Bytes(b) => Value::Bytes(Rc::new(b.repeat(n))),
        Value::List(items) => {
            let source = items.borrow();
            let mut out = Vec::with_capacity(source.len() * n);
            for _ in 0..n {
                out.extend(source.iter().cloned());
            }
            Value::new_list(out)
        }
        Value::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len() * n);
            for _ in 0..n {
                out.extend(items.iter().cloned());
            }
            Value::Tuple((out).into())
        }
        _ => unreachable!("length matched only the three sequence types"),
    }))
}

/// The built-in types that are also constructors: each global of these names
/// becomes a `Value::Type`, and its constructor moves to `VM::type_ctors`.
const TYPE_CONSTRUCTORS: &[&str] =
    &["int", "float", "bool", "str", "list", "tuple", "set", "dict", "bytes", "range"];

/// Python's name for a value's type: what `type(v)` is, and what it prints.
/// An instance's type is its class, so it never reaches here.
pub(crate) fn python_type_name(v: &Value) -> &'static str {
    match v {
        Value::Nil => "NoneType",
        Value::Int(_) | Value::BigInt(_) => "int",
        Value::Float(_) => "float",
        Value::Str(_) => "str",
        Value::Bool(_) => "bool",
        Value::List(_) => "list",
        Value::Tuple(_) => "tuple",
        Value::Set(_) => "set",
        Value::Range(..) => "range",
        Value::Dict(_) => "dict",
        Value::Bytes(_) => "bytes",
        Value::Object(..) => "object",
        Value::Class(..) | Value::Type(_) => "type",
        Value::Closure(_) | Value::Function(_) => "function",
        Value::NativeFunction(_) | Value::NativeVm(_, None) => "builtin_function_or_method",
        Value::BoundMethod(..)
        | Value::BoundNative(..)
        | Value::BoundClassMethod(..)
        | Value::NativeVm(_, Some(_)) => "method",
        Value::Iterator(_) => "iterator",
        Value::Generator(_) => "generator",
        Value::Coroutine(_) => "coroutine",
    }
}

/// The names Blaze's `type()` gave a type before it returned type objects,
/// which a type still compares equal to, so `type(x) == "string"` keeps
/// working.
pub(crate) fn blaze_type_alias(python: &str) -> &'static [&'static str] {
    match python {
        "str" => &["string"],
        "NoneType" => &["nil"],
        "type" => &["class"],
        "builtin_function_or_method" => &["builtin", "builtin_function"],
        _ => &[],
    }
}

pub(crate) fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Nil => "nil",
        // One type to a Blaze program: promotion past `i64` is an implementation
        // detail, and `type(2 ** 100)` saying anything but "int" would leak it.
        Value::Int(_) | Value::BigInt(_) => "int",
        Value::Float(_) => "float",
        Value::Str(_) => "string",
        Value::Bool(_) => "bool",
        Value::List(_) => "list",
        Value::Tuple(_) => "tuple",
        Value::Set(_) => "set",
        Value::Range(..) => "range",
        Value::Dict(_) => "dict",
        Value::Object(..) => "object",
        Value::Class(..) => "class",
        Value::Type(_) => "type",
        Value::Closure(_) => "function",
        Value::NativeFunction(_) => "builtin",
        Value::Bytes(_) => "bytes",
        Value::BoundMethod(..) => "method",
        Value::BoundNative(..) => "method",
        Value::Function(_) => "function",
        Value::BoundClassMethod(..) => "classmethod",
        Value::Iterator(_) => "iterator",
        Value::Generator(_) => "generator",
        Value::Coroutine(_) => "coroutine",
        Value::NativeVm(_, Some(_)) => "method",
        Value::NativeVm(_, None) => "builtin_function",
    }
}

/// Normalize a slice's bounds and produce the indices it selects, following
/// Python's rules: negative bounds count from the end, out-of-range bounds
/// clamp rather than raise, and a negative step walks backwards.
///
/// Returning the index list rather than a range keeps the three sequence types
/// (list, tuple, string) on one code path.
fn slice_indices(
    start: Option<i64>,
    end: Option<i64>,
    step: i64,
    len: usize,
) -> Result<Vec<usize>, String> {
    if step == 0 {
        return Err("Slice step cannot be zero".to_string());
    }
    let len = len as i64;
    // Walking backwards can legitimately reach index 0, so the lower stop bound
    // has to sit one below it.
    let (lower, upper) = if step < 0 { (-1, len - 1) } else { (0, len) };

    let clamp = |i: i64| {
        let i = if i < 0 { i + len } else { i };
        i.clamp(lower, upper)
    };

    let begin = start.map_or(if step < 0 { upper } else { lower }, clamp);
    let stop = end.map_or(if step < 0 { lower } else { upper }, clamp);

    let mut out = Vec::new();
    let mut i = begin;
    while if step < 0 { i > stop } else { i < stop } {
        out.push(i as usize);
        i += step;
    }
    Ok(out)
}

/// The two operands of a numeric operation, promoted to a common type.
/// An int paired with a float widens to float, as in Python.
enum NumPair {
    Ints(i64, i64),
    /// At least one operand outgrew an `i64`. Kept separate from `Ints` rather
    /// than promoting everything, so the common path allocates nothing.
    Bigs(BigInt, BigInt),
    Floats(f64, f64),
}

fn numeric_pair(a: &Value, b: &Value) -> Option<NumPair> {
    // A bool counts as the integer 0 or 1, as it does in Python, where `bool` is
    // a subclass of `int`. Blaze had it only in `Key` — so `{1: "a", true: "b"}`
    // was one entry while `1 == true` was false, and `1 in {true}` disagreed with
    // `1 in [true]`. Unifying here settles equality, ordering, and arithmetic in
    // one place rather than three.
    fn as_int(v: &Value) -> Option<i64> {
        match v {
            Value::Int(n) => Some(*n),
            Value::Bool(b) => Some(i64::from(*b)),
            _ => None,
        }
    }
    match (a, b) {
        (Value::Float(x), Value::Float(y)) => Some(NumPair::Floats(*x, *y)),
        // A float on either side widens the whole operation, including a
        // `BigInt` — which may round, or become infinite. Python does the same.
        (Value::Float(x), other) => float_of(other).map(|y| NumPair::Floats(*x, y)),
        (other, Value::Float(y)) => float_of(other).map(|x| NumPair::Floats(x, *y)),
        (x, y) => match (as_int(x), as_int(y)) {
            (Some(x), Some(y)) => Some(NumPair::Ints(x, y)),
            // Only reached once something has already outgrown an `i64`.
            _ => match (x.as_bigint(), y.as_bigint()) {
                (Some(x), Some(y)) => Some(NumPair::Bigs(x, y)),
                _ => None,
            },
        },
    }
}

/// A numeric value as an `f64`, for the operations that widen to float.
fn float_of(v: &Value) -> Option<f64> {
    use num_traits::ToPrimitive;
    match v {
        Value::Int(n) => Some(*n as f64),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Float(f) => Some(*f),
        // `to_f64` saturates to infinity rather than failing, which is what an
        // out-of-range float literal does too.
        Value::BigInt(n) => n.to_f64(),
        _ => None,
    }
}

/// `a ** b` on numbers: the arithmetic of `Instruction::Pow` once any
/// `__pow__` has been ruled out, shared with the `pow` builtin.
pub(crate) fn pow_values(a: Value, b: Value) -> Result<Value, String> {
        // A negative integer exponent widens to float, as in
        // Python. A positive one stays exact however large it
        // grows -- `2 ** 1000` is the headline case for having
        // arbitrary precision at all.
        Ok(match (a.as_bigint(), b.as_bigint()) {
            (Some(base), Some(exp)) if !matches!(a, Value::Float(_)) => {
                use num_traits::{Signed, ToPrimitive};
                if exp.is_negative() {
                    let (x, y) = (base.to_f64(), exp.to_f64());
                    match (x, y) {
                        (Some(x), Some(y)) => Value::Float(x.powf(y)),
                        // Only if the base has no `f64` at
                        // all, which needs a magnitude past
                        // ~1.8e308.
                        _ => {
                            return Err(
                                "'**' received an integer too large to convert to a float"
                                    .to_string(),
                            )
                        }
                    }
                } else {
                    // The result has about `exp * log2(base)`
                    // bits, so a large exponent is not slow --
                    // it is an out-of-memory abort. Refused
                    // with an error instead.
                    let Some(exp) = exp.to_u32() else {
                        return Err(
                            "Exponent too large: the result would not fit in memory"
                                .to_string(),
                        );
                    };
                    Value::integer(num_traits::Pow::pow(base, exp))
                }
            }
            _ => numeric_binop(
                a, b, "**",
                |_, _| unreachable!("two integers are handled above"),
                |_, _| unreachable!("two integers are handled above"),
                |x, y| Ok(x.powf(y)),
            )?,
        })
}

/// `a // b` on numbers, shared by `Instruction::FloorDiv` and `divmod`.
pub(crate) fn floor_div_values(a: Value, b: Value) -> Result<Value, String> {
    numeric_binop(
        a, b, "//",
        int_floor_div,
        |x, y| {
            if *y == BigInt::from(0) { return Err("Division by zero".to_string()); }
            Ok(big_floor_div(x, y))
        },
        float_floor_div,
    )
}

/// `a % b` on numbers, shared by `Instruction::Mod` and `divmod`.
pub(crate) fn mod_values(a: Value, b: Value) -> Result<Value, String> {
    numeric_binop(
        a, b, "%",
        int_mod,
        |x, y| {
            if *y == BigInt::from(0) { return Err("Modulo by zero".to_string()); }
            Ok(big_mod(x, y))
        },
        float_mod,
    )
}

/// Python's floor division on arbitrary-precision integers: the quotient rounds
/// towards negative infinity rather than towards zero.
fn big_floor_div(x: &BigInt, y: &BigInt) -> BigInt {
    let q = x / y;
    // Truncating division already gave the right answer unless it cut a negative
    // result towards zero.
    if (x % y) != BigInt::from(0) && ((x < &BigInt::from(0)) != (y < &BigInt::from(0))) {
        q - 1
    } else {
        q
    }
}

/// Python's `%`, whose result takes the sign of the *divisor*.
fn big_mod(x: &BigInt, y: &BigInt) -> BigInt {
    x - big_floor_div(x, y) * y
}

/// Apply a binary arithmetic operation, promoting operands to a common numeric
/// type. An `i64` result that does not fit promotes to arbitrary precision.
/// `int_op` returns `Ok(None)` to mean "this overflowed an `i64`" — not an
/// error, but a signal to redo the operation in arbitrary precision. `Err` stays
/// reserved for a real failure such as division by zero, which no amount of
/// precision would fix.
fn numeric_binop(
    a: Value,
    b: Value,
    op: &str,
    int_op: fn(i64, i64) -> Result<Option<i64>, String>,
    big_op: fn(&BigInt, &BigInt) -> Result<BigInt, String>,
    float_op: fn(f64, f64) -> Result<f64, String>,
) -> Result<Value, String> {
    match numeric_pair(&a, &b) {
        Some(NumPair::Ints(x, y)) => match int_op(x, y)? {
            Some(n) => Ok(Value::Int(n)),
            // Promotion, not an error. This is the whole of the fast path's cost:
            // one predictable branch on a `checked_*` that almost never trips.
            None => Ok(Value::integer(big_op(&BigInt::from(x), &BigInt::from(y))?)),
        },
        Some(NumPair::Bigs(x, y)) => Ok(Value::integer(big_op(&x, &y)?)),
        Some(NumPair::Floats(x, y)) => Ok(Value::Float(float_op(x, y)?)),
        None => Err(format!(
            "Cannot apply '{}' to {:?} and {:?}",
            op, a, b
        )),
    }
}

/// Order two values. Numbers compare numerically across int/float; strings
/// compare lexicographically. Anything else is an error.
/// `<=`, `<`, `>=`, `>` between two sets, which mean subset and superset rather
/// than an ordering.
///
/// This cannot go through `compare_values`: sets are only *partially* ordered,
/// so `{1}` and `{2}` are neither equal nor is one less than the other, and an
/// `Ordering` has no way to say so.
fn set_relation(a: &Value, b: &Value, op: &str) -> Option<bool> {
    let (Value::Set(x), Value::Set(y)) = (a, b) else {
        return None;
    };
    let (left, right) = (x.borrow(), y.borrow());
    Some(match op {
        "<=" => left.is_subset(&right),
        "<" => left.is_subset(&right) && left.len() < right.len(),
        ">=" => left.is_superset(&right),
        ">" => left.is_superset(&right) && left.len() > right.len(),
        _ => return None,
    })
}

pub(crate) fn compare_values(a: &Value, b: &Value, op: &str) -> Result<std::cmp::Ordering, String> {
    if let (Value::Str(x), Value::Str(y)) = (a, b) {
        return Ok(x.cmp(y));
    }
    // Lexicographic by byte value, which is also what `sorted` on a list of
    // digests wants.
    if let (Value::Bytes(x), Value::Bytes(y)) = (a, b) {
        return Ok(x.cmp(y));
    }
    // Sequences compare element by element, and a prefix sorts before what
    // extends it — Python's rule. This is what makes the decorate-and-sort
    // idiom work: `xs.sort()` over `[[count, name], ...]` is the only way to
    // order by a computed value, since a builtin cannot take `key=`.
    let pair = match (a, b) {
        (Value::List(x), Value::List(y)) => Some((x.borrow().clone(), y.borrow().clone())),
        (Value::Tuple(x), Value::Tuple(y)) => Some((x.to_vec(), y.to_vec())),
        _ => None,
    };
    if let Some((left, right)) = pair {
        for (x, y) in left.iter().zip(right.iter()) {
            match compare_values(x, y, op)? {
                std::cmp::Ordering::Equal => continue,
                unequal => return Ok(unequal),
            }
        }
        return Ok(left.len().cmp(&right.len()));
    }
    match numeric_pair(a, b) {
        Some(NumPair::Ints(x, y)) => Ok(x.cmp(&y)),
        // Exact. Widening both to `f64` first would round them together and call
        // two different integers equal.
        Some(NumPair::Bigs(x, y)) => Ok(x.cmp(&y)),
        Some(NumPair::Floats(x, y)) => x
            .partial_cmp(&y)
            .ok_or_else(|| format!("Cannot compare NaN with '{}'", op)),
        None => Err(format!("Cannot compare {:?} and {:?} with '{}'", a, b, op)),
    }
}

/// Defaults are stored once at compile time, so a mutable one (a list) would be
/// shared by every call — Python's classic footgun. Copying on bind avoids it.
fn deep_copy(v: &Value) -> Value {
    match v {
        Value::List(l) => Value::new_list(l.borrow().iter().map(deep_copy).collect()),
        Value::Dict(d) => Value::new_dict(
            d.borrow().iter().map(|(k, v)| (k.clone(), deep_copy(v))).collect::<crate::instructions::FieldMap>(),
        ),
        other => other.clone(),
    }
}

/// Bind call arguments to parameter names, filling in defaults and collecting any
/// surplus into the vararg. `receiver` is the bound `self` for methods, which
/// occupies the first parameter slot and is not drawn from `args`.
fn bind_arguments(
    sig: &crate::compiler::FunctionSignature,
    args: Vec<Value>,
    kw_names: Option<&[String]>,
    receiver: Option<Value>,
    what: &str,
) -> Result<Vec<Value>, String> {
    // The resolver places parameters in slots 0..params.len(), then the vararg,
    // then the body's other locals — so binding is a positional fill.
    //
    // The usual call passes exactly its parameters, positionally: then the
    // arguments already *are* the first slots, in order, and the only work is
    // to append the locals.
    let positional_only = kw_names.is_none_or(|k| k.is_empty())
        && sig.vararg.is_none()
        && sig.kwarg.is_none()
        && sig.kwonly == 0;
    // `checked_sub`: a method declaring no `self` falls to the general path,
    // which reports it.
    let wanted = sig.params.len().checked_sub(usize::from(receiver.is_some()));
    if positional_only && Some(args.len()) == wanted && sig.slot_count >= sig.params.len() {
        let slots = match receiver {
            None => {
                let mut slots = args;
                slots.resize(sig.slot_count, Value::Nil);
                slots
            }
            Some(self_val) => {
                let mut slots = Vec::with_capacity(sig.slot_count);
                slots.push(self_val);
                slots.extend(args);
                slots.resize(sig.slot_count, Value::Nil);
                slots
            }
        };
        return Ok(slots);
    }
    let mut slots = vec![Value::Nil; sig.slot_count];

    // The compiler emits keyword operands last, so they split off the tail.
    // Calls are the hot path and most carry no keywords, so the tracking vector
    // that keyword binding needs is only allocated when there is one.
    let kw_names = kw_names.unwrap_or(&[]);
    let mut filled = if kw_names.is_empty() {
        Vec::new()
    } else {
        vec![false; sig.params.len()]
    };
    let mark = |i: usize, filled: &mut Vec<bool>| {
        if !filled.is_empty() {
            filled[i] = true;
        }
    };

    let mut args = args;
    let kw_values = args.split_off(args.len() - kw_names.len());
    let mut supplied = args.into_iter();

    let skip = if let Some(self_val) = receiver {
        if sig.params.is_empty() {
            return Err(format!("{} must take 'self' as its first parameter", what));
        }
        slots[0] = self_val;
        mark(0, &mut filled);
        1
    } else {
        0
    };

    // Positional first, so a name can only land in a slot nothing has claimed.
    // Keyword-only parameters are past `positional`, out of a position's reach.
    let positional = sig.params.len() - sig.kwonly;
    let mut unfilled = positional;
    for (i, slot) in slots.iter_mut().enumerate().take(positional).skip(skip) {
        match supplied.next() {
            Some(v) => {
                *slot = v;
                mark(i, &mut filled);
            }
            None => {
                unfilled = i;
                break;
            }
        }
    }
    // Without keywords, everything left takes its default here and the second
    // pass below has nothing to do.
    if kw_names.is_empty() {
        for (j, slot) in slots.iter_mut().enumerate().take(sig.params.len()).skip(unfilled) {
            match sig.defaults.get(j).and_then(|d| d.as_ref()) {
                Some(default) => *slot = deep_copy(default),
                None if j >= positional => {
                    return Err(format!(
                        "{} missing required keyword-only argument '{}'",
                        what, sig.params[j]
                    ))
                }
                None => return Err(format!("Missing argument {} to {}", sig.params[j], what)),
            }
        }
    }

    let mut extra = crate::instructions::FieldMap::default();
    for (name, value) in kw_names.iter().zip(kw_values) {
        if sig.vararg.as_deref() == Some(name.as_str()) {
            return Err(format!(
                "{} cannot be passed by name to {} — it collects extra positional arguments",
                name, what
            ));
        }
        let Some(idx) = sig.params.iter().position(|p| p == name) else {
            // A name no parameter claims belongs to `**kwargs`, if there is one.
            if sig.kwarg.is_some() {
                if extra.insert(Key::from(name.as_str()), value).is_some() {
                    return Err(format!("{} got multiple values for keyword argument '{}'", what, name));
                }
                continue;
            }
            return Err(format!("{} has no parameter named '{}'", what, name));
        };
        if filled[idx] {
            return Err(format!(
                "{} got multiple values for parameter '{}'",
                what, name
            ));
        }
        slots[idx] = value;
        filled[idx] = true;
    }

    // Anything a name or a position did not claim falls back to its default.
    // The keyword-free path already did this inline.
    if !filled.is_empty() {
        for i in skip..sig.params.len() {
            if filled[i] {
                continue;
            }
            match sig.defaults.get(i).and_then(|d| d.as_ref()) {
                Some(default) => slots[i] = deep_copy(default),
                None => return Err(format!("Missing argument {} to {}", sig.params[i], what)),
            }
        }
    }

    if sig.kwarg.is_some() {
        // After the parameters and the vararg, by construction.
        let slot = sig.params.len() + usize::from(sig.vararg.is_some());
        slots[slot] = Value::new_dict(std::mem::take(&mut extra));
    }
    match &sig.vararg {
        Some(_) => {
            // Immediately after the named parameters, by construction. A
            // tuple, as Python's `*args` is.
            let slot = sig.params.len();
            slots[slot] = Value::Tuple(supplied.collect());
        }
        None => {
            if supplied.next().is_some() {
                return Err(format!("Too many arguments provided to {}", what));
            }
        }
    }

    Ok(slots)
}

/// Which *generic* builtins may be called as methods on a given receiver type.
///
/// The type-specific methods — everything CPython puts on `str`, `list`, and
/// `dict` — live in [`crate::builtins`] and resolve before this is consulted.
/// What remains here are the cross-type helpers (`len`, `sorted`, the numeric
/// reducers, the conversions), whose implementations are ordinary globals. The
/// table decides which names are reachable through a dot, keeping `xs.print`
/// from resolving.
fn builtin_method_for(receiver: &Value, prop: &str) -> Option<&'static str> {
    const LIST: &[&str] = &["len", "sorted", "sum", "min", "max", "list", "tuple", "set"];
    // A string iterates as its characters, so it answers to the sequence helpers
    // too -- `"cba".sorted()` should mean what `sorted("cba")` means.
    const STR: &[&str] = &[
        "len", "int", "float", "list", "tuple", "set", "sorted", "sum", "min", "max",
    ];
    const DICT: &[&str] = &["len"];
    const SEQ: &[&str] = &["len", "list", "sorted", "sum", "min", "max"];

    let allowed = match receiver {
        Value::List(_) => LIST,
        Value::Str(_) => STR,
        Value::Dict(_) => DICT,
        Value::Tuple(_) | Value::Set(_) | Value::Range(..) => SEQ,
        _ => return None,
    };
    allowed.iter().copied().find(|m| *m == prop)
}

/// An error value of a stated kind, rather than one classified from its message.
///
/// `make_error_value` guesses the kind from the message shape, which is all it
/// can do for an internal failure; a program that writes `ValueError("...")` has
/// said which it means.
/// An object value from its parts, for the helpers that take one whole.
fn obj_ref_value(name: &Rc<str>, fields: &Rc<RefCell<crate::instructions::FieldMap>>) -> Value {
    Value::Object(Rc::clone(name), Rc::clone(fields))
}

pub(crate) fn typed_error(kind: &str, message: &str) -> Value {
    typed_error_with_args(kind, message, vec![Value::Str(crate::text::Text::from(message.to_string()))])
}

pub(crate) fn typed_error_with_args(kind: &str, message: &str, args: Vec<Value>) -> Value {
    let mut fields = crate::instructions::FieldMap::default();
    fields.insert(Key::from("kind"), Value::Str(crate::text::Text::from(kind.to_string())));
    fields.insert(Key::from("message"), Value::Str(crate::text::Text::from(message.to_string())));
    fields.insert(Key::from("args"), Value::Tuple(std::rc::Rc::from(args.into_boxed_slice())));
    Value::new_object("Error".to_string(), fields)
}

pub(crate) fn is_error_type(name: &str) -> bool {
    name == "BaseException"
        || name == "Exception"
        || name == "Error"
        || ERROR_PARENTS.iter().any(|(kind, parent)| kind == &name || parent == &name)
}

/// The built-in error hierarchy: each kind and the one it specializes.
///
/// A table rather than real `Value::Class` entries, because a VM-raised error is
/// `Object("Error", { kind, message })` and its *kind* is its type — building a
/// class per kind would change that shape, and with it everything that already
/// reads `e.kind`.
///
/// Standard errors inherit `Exception` -> `Error` -> `BaseException`.
/// Exits and interrupts inherit `BaseException` directly.
const ERROR_PARENTS: &[(&str, &str)] = &[
    ("TypeError", "Exception"),
    ("ValueError", "Exception"),
    ("NameError", "Exception"),
    ("AttributeError", "Exception"),
    ("AssertionError", "Exception"),
    ("IOError", "Exception"),
    // Python's `IOError` is an alias of `OSError`; a chain is the nearest a
    // table can come, and puts every OS failure under `catch e (IOError)`.
    ("OSError", "IOError"),
    ("FileNotFoundError", "OSError"),
    ("FileExistsError", "OSError"),
    ("PermissionError", "OSError"),
    ("IsADirectoryError", "OSError"),
    ("TimeoutError", "OSError"),
    ("RecursionError", "RuntimeError"),
    // Raised by `raise NotImplementedError` in an abstract method, as in Python.
    ("NotImplementedError", "RuntimeError"),
    // What `input()` raises at end of file, so a read loop can stop.
    ("EOFError", "Exception"),
    ("UnicodeError", "ValueError"),
    ("UnicodeDecodeError", "UnicodeError"),
    ("UnicodeEncodeError", "UnicodeError"),
    ("MemoryError", "Exception"),
    // What a sandbox raises when a limit is hit, or the host interrupts.
    ("KeyboardInterrupt", "BaseException"),
    ("SystemExit", "BaseException"),
    ("GeneratorExit", "BaseException"),
    ("RuntimeError", "Exception"),
    ("StopIteration", "Exception"),
    ("LookupError", "Exception"),
    // Both kinds of "it was not there", so `catch e (LookupError)` takes either.
    ("IndexError", "LookupError"),
    ("KeyError", "LookupError"),
    ("ArithmeticError", "Exception"),
    ("ZeroDivisionError", "ArithmeticError"),
    ("OverflowError", "ArithmeticError"),
    ("Exception", "Error"),
    ("Error", "BaseException"),
];

/// Every error type a value answers to, nearest first.
///
/// A user class contributes its MRO, so `class Timeout extends IOError` is
/// caught by `catch e (IOError)`; a built-in kind contributes its chain from
/// `ERROR_PARENTS`. The two are walked in that order and joined, which is what
/// lets a user class extend a built-in kind.
pub(crate) fn error_lineage_of(vm: &VM, value: &Value) -> Vec<String> {
    let Value::Object(class, fields) = value else {
        // A thrown string is not an error object and has no type. Only a bare
        // `catch` takes one -- stated plainly rather than guessed at, since
        // guessing would mean `catch e (Error)` silently swallowing strings.
        return Vec::new();
    };

    if &**class == "Error" {
        // A VM-raised error: the generic class name says nothing, the kind says
        // everything.
        let kind = match fields.borrow().get(&Key::from("kind")) {
            Some(Value::Str(kind)) => kind.clone(),
            _ => crate::text::Text::from(class.to_string()),
        };
        return with_error_parents(vec![String::from(kind)]);
    }
    class_lineage(vm, class)
}

/// A class and everything it inherits from, nearest first: its MRO, then the
/// built-in error chain from whichever name reaches it -- so `class Timeout
/// extends IOError` reaches `IOError` and `Error`. Shared by typed `catch`,
/// `isinstance`, and `issubclass`, so the three cannot disagree.
pub(crate) fn class_lineage(vm: &VM, class: &str) -> Vec<String> {
    with_error_parents(vm.mro(class))
}

fn with_error_parents(mut names: Vec<String>) -> Vec<String> {
    let mut at = 0usize;
    while at < names.len() {
        if let Some((_, parent)) = ERROR_PARENTS.iter().find(|(k, _)| *k == names[at]) {
            if !names.iter().any(|n| n == parent) {
                names.push(parent.to_string());
            }
        }
        at += 1;
    }
    names
}

/// Wrap an internal error message as a value programs can inspect: `e.kind` and
/// `e.message`. Classified by message shape so libraries can branch on the kind
/// without parsing text.
pub(crate) fn error_value(message: &str) -> Value {
    make_error_value(message)
}

pub(crate) fn make_error_value(message: &str) -> Value {
    // `Kind: message`, for a built-in kind: what native code with no VM in
    // hand writes to raise a particular type (`PermissionError: ...`).
    if let Some((kind, rest)) = message.split_once(": ") {
        if is_error_type(kind) {
            return typed_error(kind, rest);
        }
    }
    // First, because "StopIteration" would otherwise fall through to
    // `RuntimeError` and `ForIter` would stop recognising the end of an iteration.
    let kind = if message == "StopIteration" || message.starts_with("StopIteration:") {
        "StopIteration"
    } else if message == "GeneratorExit" || message.starts_with("GeneratorExit:") {
        // Same reasoning as `StopIteration` above: `close()` recognises this kind,
        // and a fall-through to `RuntimeError` would make it unrecognisable.
        "GeneratorExit"
    } else if message.contains("too large") {
        // Integer arithmetic no longer overflows -- it promotes. What is left is
        // the handful of places that genuinely cannot take an arbitrary-precision
        // value: a `range` bound, a `**` exponent, and a conversion to `f64`.
        "OverflowError"
    } else if message.contains("index") && message.contains("out of range") {
        "IndexError"
    } else if message.starts_with("Key not found") || message.contains("is not in the set") {
        // Python raises KeyError from `set.remove` too, not just from a dict.
        "KeyError"
    } else if message.starts_with("Division by zero") || message.starts_with("Modulo by zero") {
        "ZeroDivisionError"
    } else if message.starts_with("No method ")
        || message.starts_with("No property ")
        || (message.starts_with("Property ") && message.contains(" not found"))
        || message.starts_with("Cannot read property ")
    {
        // Python's name for this, so `catch e { if e.kind == "AttributeError" }`
        // reads the same in both languages.
        "AttributeError"
    } else if message.starts_with("Var ") || message.contains("not found") {
        "NameError"
    } else if message.starts_with("invalid literal for ") {
        // `int("abc")`, as in Python.
        "ValueError"
    } else if message.contains("is not callable")
        || message.contains("is not iterable")
        || message.contains("unhashable type")
        || message.contains("got multiple values for")
        || message.contains("has no parameter named")
        || message.starts_with("Missing argument")
        || message.starts_with("Too many arguments")
    {
        // Python's kind for all three, so `catch e { if e.kind == "TypeError" }`
        // reads the same in both languages.
        "TypeError"
    } else if message.starts_with("Cannot ")
        || message.contains("must be")
        || message.contains("expects")
        || message.contains("requires")
    {
        "TypeError"
    } else {
        "RuntimeError"
    };

    typed_error(kind, message)
}

/// Reference identity. Containers compare by address; immutable scalars have no
/// meaningful address, so they fall back to equality.
fn is_identical(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::List(x), Value::List(y)) => Rc::ptr_eq(x, y),
        (Value::Set(x), Value::Set(y)) => Rc::ptr_eq(x, y),
        (Value::Dict(x), Value::Dict(y)) => Rc::ptr_eq(x, y),
        (Value::Object(_, x), Value::Object(_, y)) => Rc::ptr_eq(x, y),
        (Value::Closure(x), Value::Closure(y)) => Rc::ptr_eq(x, y),
        (Value::Generator(x), Value::Generator(y)) => Rc::ptr_eq(x, y),
        (Value::Coroutine(x), Value::Coroutine(y)) => Rc::ptr_eq(x, y),
        (Value::Iterator(x), Value::Iterator(y)) => Rc::ptr_eq(x, y),
        // A tuple is a plain `Vec`, with no allocation of its own to compare, so
        // two tuples are identical when their elements are. Falling through to
        // `==` called `([1], 2) is ([1], 2)` true although the two lists inside
        // are different objects — and `[1] is [1]` is false.
        (Value::Tuple(x), Value::Tuple(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(a, b)| is_identical(a, b))
        }
        (Value::Nil, Value::Nil) => true,
        // Two values of different types are never identical, which is what keeps
        // `1 is true` false now that `1 == true` is true. Spelled out rather than
        // left to the `==` fallthrough, because that fallthrough is exactly what
        // would let the two operators mean the same thing.
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(_) | Value::Float(_) | Value::Bool(_), _) => false,
        _ => a == b,
    }
}

/// Blaze truthiness: nil, zero, empty string, and empty collections are false.
pub(crate) fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Nil => false,
        Value::Int(n) => *n != 0,
        // Always true: a `BigInt` never holds a value that fits in an `i64`, so
        // it is never zero. Spelled out because the catch-all below would answer
        // correctly by accident rather than by reason.
        Value::BigInt(_) => true,
        Value::Float(f) => *f != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::Bytes(b) => !b.is_empty(),
        Value::Bool(b) => *b,
        Value::List(l) => !l.borrow().is_empty(),
        Value::Tuple(t) => !t.is_empty(),
        Value::Set(set) => !set.borrow().is_empty(),
        Value::Dict(d) => !d.borrow().is_empty(),
        // An empty range is falsy, as in Python: `if range(0)` must not run.
        Value::Range(r) => crate::instructions::range_len(r.0, r.1, r.2) != 0,
        _ => true,
    }
}

/// Why an index was not usable: too large to be one, or not an integer at all.
///
/// An arbitrary-precision integer *is* an integer, so "must be integer" would be
/// simply wrong for it -- and it can never be a valid index, since no sequence
/// has that many elements.
fn index_error(index: &Value, what: &str) -> String {
    match index {
        Value::BigInt(_) => format!("{} index out of range", what),
        // Python's words, plus the likeliest cause since `/` became true
        // division: `xs[n / 2]` that used to work.
        Value::Float(_) => format!(
            "{} indices must be integers, not float (use // for integer division)",
            what.to_lowercase()
        ),
        other => format!("{} indices must be integers, not {}", what.to_lowercase(), type_name(other)),
    }
}

/// Float `/`. Division by zero raises, as it does for every other numeric `/`,
/// `//`, and `%` — it used to return `inf` here alone, so `5.0 / 0.0` and
/// `5.0 // 0.0` disagreed about whether dividing by zero was an error.
fn float_div(x: f64, y: f64) -> Result<f64, String> {
    if y == 0.0 {
        return Err("Division by zero".to_string());
    }
    Ok(x / y)
}

/// Float `//` and `%` together, exactly as CPython's `float_divmod` computes
/// them, so that `(a // b) * b + a % b == a` holds as closely as floating point
/// allows and both match Python digit for digit.
///
/// The remainder starts from `fmod` (Rust's `%` on `f64`), which is exact —
/// never `a - floor(a / b) * b`, whose quotient rounds before it is multiplied
/// back: that form gave `1e300 % 7.0 == 0.0` (the answer is `1.0`) and
/// `5.0 % inf == NaN` (the answer is `5.0`). `fmod` takes the sign of the
/// dividend, so it is moved onto the divisor's side when they differ.
fn float_divmod(x: f64, y: f64) -> (f64, f64) {
    let mut rem = x % y;
    let mut div = (x - rem) / y;
    if rem != 0.0 {
        if (y < 0.0) != (rem < 0.0) {
            rem += y;
            div -= 1.0;
        }
    } else {
        // A zero remainder takes the divisor's sign, as in Python.
        rem = 0.0_f64.copysign(y);
    }
    let floor_div = if div != 0.0 {
        // `div` is already integral bar rounding error; snap to the nearest.
        let floored = div.floor();
        if div - floored > 0.5 {
            floored + 1.0
        } else {
            floored
        }
    } else {
        0.0_f64.copysign(x / y)
    };
    (floor_div, rem)
}

fn float_floor_div(x: f64, y: f64) -> Result<f64, String> {
    if y == 0.0 {
        return Err("Division by zero".to_string());
    }
    Ok(float_divmod(x, y).0)
}

fn float_mod(x: f64, y: f64) -> Result<f64, String> {
    if y == 0.0 {
        return Err("Modulo by zero".to_string());
    }
    Ok(float_divmod(x, y).1)
}

/// Floor division matching Python: the quotient rounds toward negative infinity.
pub(crate) fn int_floor_div(x: i64, y: i64) -> Result<Option<i64>, String> {
    if y == 0 {
        return Err("Division by zero".to_string());
    }
    // `None` means "overflowed"; `numeric_binop` redoes it in arbitrary
    // precision rather than failing.
    let Some(q) = x.checked_div(y) else {
        return Ok(None);
    };
    let r = x % y;
    if r != 0 && ((r < 0) != (y < 0)) {
        Ok(q.checked_sub(1))
    } else {
        Ok(Some(q))
    }
}

/// Modulo matching Python: the result takes the sign of the divisor.
/// `text` as an integer in `base` (2-36), or with `base` 0, in the base its
/// `0x`/`0o`/`0b` prefix names -- Python's `int(text, base)`. A prefix that
/// matches the base is allowed, as are surrounding spaces, a sign, and `_`
/// between digits.
fn parse_int_in_base(text: &str, base: u32) -> Option<BigInt> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let lower = digits.to_ascii_lowercase();
    let prefixed = |p: &str| lower.starts_with(p);
    let (base, digits) = match base {
        0 if prefixed("0x") => (16, &digits[2..]),
        0 if prefixed("0o") => (8, &digits[2..]),
        0 if prefixed("0b") => (2, &digits[2..]),
        0 => (10, digits),
        16 if prefixed("0x") => (16, &digits[2..]),
        8 if prefixed("0o") => (8, &digits[2..]),
        2 if prefixed("0b") => (2, &digits[2..]),
        b => (b, digits),
    };
    let digits = digits.strip_prefix('_').unwrap_or(digits);
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let value = BigInt::parse_bytes(digits.replace('_', "").as_bytes(), base)?;
    Some(if negative { -value } else { value })
}

/// An integer operand of `/`: an `Int`, a `BigInt`, or a `Bool` (a bool is a
/// number). `None` for anything else, which takes the general path.
fn exact_integer(v: &Value) -> Option<BigInt> {
    match v {
        Value::Int(n) => Some(BigInt::from(*n)),
        Value::Bool(b) => Some(BigInt::from(i64::from(*b))),
        Value::BigInt(n) => Some((**n).clone()),
        _ => None,
    }
}

/// `a / b` for two integers, correctly rounded as CPython's is -- even when
/// either is far beyond what an `f64` holds exactly, where converting both
/// first would round twice.
///
/// Small operands (below 2^53) are exact as floats, so one IEEE division is
/// already correctly rounded. Otherwise the quotient is computed in integers
/// to 56 or 57 significant bits -- the 53 kept, a guard bit, and room below it
/// -- with a sticky bit for any remainder in the lowest, and the one rounding
/// left happens in the conversion to `f64`. (55 was too few: a quotient can
/// come out a bit shorter than the operands' lengths suggest, and the sticky
/// bit then landed on the guard bit.)
fn int_true_div(a: &BigInt, b: &BigInt) -> Result<f64, String> {
    use num_bigint::Sign;
    use num_traits::{ToPrimitive, Zero};
    if b.is_zero() {
        return Err("Division by zero".to_string());
    }
    let negative = (a.sign() == Sign::Minus) != (b.sign() == Sign::Minus);
    let (n, d) = (a.magnitude(), b.magnitude());
    let sign = if negative { -1.0 } else { 1.0 };
    const EXACT: u64 = 1 << 53;
    if let (Some(x), Some(y)) = (n.to_u64(), d.to_u64()) {
        if x <= EXACT && y <= EXACT {
            return Ok(sign * (x as f64 / y as f64));
        }
    }
    if n.is_zero() {
        return Ok(sign * 0.0);
    }
    // Scale so the integer quotient has at least 56 significant bits.
    let shift = 57 + d.bits() as i64 - n.bits() as i64;
    let (q, r) = if shift >= 0 {
        let scaled = n << shift as usize;
        (&scaled / d, &scaled % d)
    } else {
        let scaled = d << (-shift) as usize;
        (n / &scaled, n % &scaled)
    };
    let mut q = q.to_u64().ok_or("integer division overflowed its working precision")?;
    if !r.is_zero() {
        q |= 1;
    }
    // u64 -> f64 rounds to nearest, ties to even: the single rounding.
    let mut value = q as f64;
    // Undo the scaling by exact powers of two.
    let mut exp = -shift;
    while exp > 0 {
        let step = exp.min(1000);
        value *= 2f64.powi(step as i32);
        exp -= step;
    }
    while exp < 0 {
        let step = (-exp).min(1000);
        value /= 2f64.powi(step as i32);
        exp += step;
    }
    if value.is_infinite() {
        return Err("integer division result too large for a float".to_string());
    }
    Ok(sign * value)
}

/// Which built-in type a value is, for `VM::native_sites`: a method lookup
/// depends on nothing else. `None` for a value with no built-in methods.
fn builtin_kind(value: &Value) -> Option<u8> {
    Some(match value {
        Value::Str(_) => 1,
        Value::Bytes(_) => 2,
        Value::List(_) => 3,
        Value::Dict(_) => 4,
        Value::Tuple(_) => 5,
        Value::Range(_) => 6,
        Value::Set(_) => 7,
        _ => return None,
    })
}

/// One step of a range or list iterator, by the same rules as
/// `advance_iterator`: `Some(Some(v))` is the next value, `Some(None)` the end,
/// and `None` anything else -- another kind of iterator, or one already borrowed
/// -- for the general path to decide. A list's length is read every step, so
/// one that grows or shrinks during the loop behaves as it does there.
#[inline]
fn fast_next(state: &RefCell<IterState>) -> Option<Option<Value>> {
    let mut st = state.try_borrow_mut().ok()?;
    let IterState::Indexed { source, index } = &mut *st else {
        return None;
    };
    match source {
        Value::Range(range) => Some(range_next(range, index).map(Value::Int)),
        Value::List(items) => {
            let items = items.try_borrow().ok()?;
            let item = items.get(*index).cloned();
            if item.is_some() {
                *index += 1;
            }
            Some(item)
        }
        _ => None,
    }
}

/// The next value of a range at `index`, advancing it; `None` at the end.
#[inline(always)]
fn range_next(range: &(i64, i64, i64), index: &mut usize) -> Option<i64> {
    let (start, stop, step) = *range;
    let value = start as i128 + *index as i128 * step as i128;
    let inside = match step.cmp(&0) {
        std::cmp::Ordering::Greater => value < stop as i128,
        std::cmp::Ordering::Less => value > stop as i128,
        std::cmp::Ordering::Equal => false,
    };
    if inside {
        *index += 1;
    }
    inside.then_some(value as i64)
}

pub(crate) fn int_mod(x: i64, y: i64) -> Result<Option<i64>, String> {
    if y == 0 {
        return Err("Modulo by zero".to_string());
    }
    let Some(r) = x.checked_rem(y) else {
        return Ok(None);
    };
    if r != 0 && ((r < 0) != (y < 0)) {
        Ok(r.checked_add(y))
    } else {
        Ok(Some(r))
    }
}


/// Where `import name` finds a `.bl` file, from a file at `importing_file`:
/// beside it (and in its `blaze_packages/`), then relative to the working
/// directory, then on `BLAZE_PATH`. The one list of candidates, used by the VM
/// and by the language server's go-to-definition, so the two cannot disagree
/// about which file a module is.
///
/// Built-in and embedded standard-library modules are found before any file and
/// have none; callers check `stdlib` first.
pub(crate) fn find_module_file(
    name: &str,
    importing_file: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    crate::pkg_manager::resolve_module_file(name, importing_file)
}

fn get_line_info(code: &str, offset: usize) -> Option<(usize, usize, String)> {
    if offset >= code.len() {
        return None;
    }
    let mut line_num = 1;
    let mut col_num = 1;
    let mut line_start = 0;
    for (i, c) in code.char_indices() {
        if i == offset {
            col_num = offset - line_start + 1;
            break;
        }
        if c == '\n' {
            line_num += 1;
            line_start = i + 1;
        }
    }
    let line_end = code[line_start..].find('\n')
        .map(|idx| line_start + idx)
        .unwrap_or(code.len());
    let line_content = code[line_start..line_end].to_string();
    Some((line_num, col_num, line_content))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `source` through the real pipeline — lexer, parser, compiler, VM —
    /// so a test exercises the dispatch loop, and the collections it triggers,
    /// rather than a hand-built frame.
    fn run_program(source: &str) -> (VM, Result<(), String>) {
        use chumsky::Parser;
        use logos::Logos;
        let tokens = crate::lexer::Token::lexer(source)
            .spanned()
            .filter_map(|(t, span)| t.ok().map(|t| (t, span)));
        let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
        let program = crate::parser::program_parser()
            .parse(stream)
            .expect("test program should parse");
        let bytecode = crate::compiler::compile_to_bytecode(program, 0);
        let mut vm = VM::new(&bytecode);
        let result = vm.run();
        (vm, result)
    }

    #[test]
    fn indices_count_back_from_the_end() {
        assert_eq!(resolve_index(0, 3, "List"), Ok(0));
        assert_eq!(resolve_index(2, 3, "List"), Ok(2));
        assert_eq!(resolve_index(-1, 3, "List"), Ok(2));
        assert_eq!(resolve_index(-3, 3, "List"), Ok(0));
    }

    #[test]
    fn out_of_range_indices_are_errors_not_panics() {
        assert!(resolve_index(3, 3, "List").is_err());
        assert!(resolve_index(-4, 3, "List").is_err());
        assert!(resolve_index(0, 0, "List").is_err());
    }

    fn sig(params: &[&str], defaults: &[Option<Value>], vararg: Option<&str>) -> crate::compiler::FunctionSignature {
        crate::compiler::FunctionSignature {
            params: params.iter().map(|p| p.to_string()).collect(),
            kwonly: 0,
            defaults: defaults.to_vec(),
            vararg: vararg.map(|v| v.to_string()),
            kwarg: None,
            slot_count: params.len() + usize::from(vararg.is_some()),
            is_generator: false,
            is_async: false,
        }
    }

    #[test]
    fn range_length_is_computed_not_counted() {
        use crate::instructions::range_len;
        assert_eq!(range_len(0, 5, 1), 5);
        assert_eq!(range_len(2, 5, 1), 3);
        // A partial final stride still counts.
        assert_eq!(range_len(0, 10, 3), 4);
        assert_eq!(range_len(10, 0, -3), 4);
        assert_eq!(range_len(0, 1000000, 1), 1000000);
    }

    #[test]
    fn empty_ranges_have_zero_length() {
        use crate::instructions::range_len;
        assert_eq!(range_len(0, 0, 1), 0);
        assert_eq!(range_len(5, 0, 1), 0);
        assert_eq!(range_len(0, 10, -1), 0);
        // Guarded rather than dividing by zero.
        assert_eq!(range_len(0, 10, 0), 0);
    }

    #[test]
    fn range_length_does_not_overflow_on_extreme_bounds() {
        use crate::instructions::range_len;
        // The span here is 2^64-1, which is why the arithmetic widens to i128.
        // Three strides fit: MIN, -1, MAX-1 — CPython agrees.
        assert_eq!(range_len(i64::MIN, i64::MAX, i64::MAX), 3);
        // A length CPython itself cannot express in a ssize_t.
        assert_eq!(range_len(i64::MIN, i64::MAX, 1), u64::MAX as usize);
    }

    #[test]
    fn keywords_fill_by_name_and_leave_defaults_alone() {
        let s = sig(
            &["a", "b", "c"],
            &[None, Some(Value::Int(2)), Some(Value::Int(3))],
            None,
        );
        let slots = bind_arguments(
            &s,
            vec![Value::Int(1), Value::Int(30)],
            Some(&["c".to_string()]),
            None,
            "f",
        )
        .unwrap();
        // `b` was named by neither, so it keeps its default.
        assert_eq!(slots[0], Value::Int(1));
        assert_eq!(slots[1], Value::Int(2));
        assert_eq!(slots[2], Value::Int(30));
    }

    #[test]
    fn keyword_order_does_not_matter() {
        let s = sig(&["a", "b"], &[None, None], None);
        let slots = bind_arguments(
            &s,
            vec![Value::Int(20), Value::Int(10)],
            Some(&["b".to_string(), "a".to_string()]),
            None,
            "f",
        )
        .unwrap();
        assert_eq!(slots[0], Value::Int(10));
        assert_eq!(slots[1], Value::Int(20));
    }

    #[test]
    fn a_parameter_cannot_be_given_twice() {
        let s = sig(&["a", "b"], &[None, Some(Value::Int(2))], None);
        let err = bind_arguments(
            &s,
            vec![Value::Int(1), Value::Int(9)],
            Some(&["a".to_string()]),
            None,
            "f",
        )
        .unwrap_err();
        assert!(err.contains("multiple values"), "{}", err);
    }

    #[test]
    fn unknown_keyword_is_rejected() {
        let s = sig(&["a"], &[None], None);
        let err = bind_arguments(&s, vec![Value::Int(1)], Some(&["z".to_string()]), None, "f")
            .unwrap_err();
        assert!(err.contains("no parameter named 'z'"), "{}", err);
    }

    #[test]
    fn vararg_cannot_be_named() {
        // Otherwise it would be ambiguous with the positional overflow it collects.
        let s = sig(&["a"], &[None], Some("rest"));
        let err = bind_arguments(
            &s,
            vec![Value::Int(1), Value::Int(2)],
            Some(&["rest".to_string()]),
            None,
            "v",
        )
        .unwrap_err();
        assert!(err.contains("rest"), "{}", err);
    }

    #[test]
    fn keyword_free_calls_still_bind_positionally() {
        // The fast path skips the tracking vector entirely, so it needs its own
        // coverage for the defaults it fills inline.
        let s = sig(&["a", "b"], &[None, Some(Value::Int(7))], None);
        let slots = bind_arguments(&s, vec![Value::Int(1)], None, None, "f").unwrap();
        assert_eq!(slots[0], Value::Int(1));
        assert_eq!(slots[1], Value::Int(7));

        let err = bind_arguments(&s, vec![], None, None, "f").unwrap_err();
        assert!(err.contains("Missing argument a"), "{}", err);
    }

    #[test]
    fn slice_bounds_clamp_instead_of_erroring() {
        // Out-of-range bounds are legal for a slice, unlike a plain index.
        assert_eq!(slice_indices(Some(100), None, 1, 6), Ok(vec![]));
        assert_eq!(slice_indices(Some(-100), Some(2), 1, 6), Ok(vec![0, 1]));
        assert_eq!(slice_indices(None, Some(999), 1, 3), Ok(vec![0, 1, 2]));
        // An inverted range is empty, not an error.
        assert_eq!(slice_indices(Some(3), Some(1), 1, 6), Ok(vec![]));
    }

    #[test]
    fn negative_slice_bounds_count_from_the_end() {
        assert_eq!(slice_indices(Some(-2), None, 1, 6), Ok(vec![4, 5]));
        assert_eq!(slice_indices(None, Some(-2), 1, 6), Ok(vec![0, 1, 2, 3]));
        assert_eq!(slice_indices(Some(-4), Some(-1), 1, 6), Ok(vec![2, 3, 4]));
    }

    #[test]
    fn negative_step_walks_backwards_and_reaches_zero() {
        // The lower bound has to sit at -1 for a backwards walk, or index 0
        // would never be emitted.
        assert_eq!(slice_indices(None, None, -1, 4), Ok(vec![3, 2, 1, 0]));
        assert_eq!(slice_indices(Some(4), Some(1), -1, 6), Ok(vec![4, 3, 2]));
        assert_eq!(slice_indices(None, None, -2, 6), Ok(vec![5, 3, 1]));
    }

    #[test]
    fn zero_step_is_an_error_not_an_infinite_loop() {
        assert!(slice_indices(None, None, 0, 5).is_err());
    }

    #[test]
    fn slicing_an_empty_sequence_is_empty() {
        assert_eq!(slice_indices(None, None, 1, 0), Ok(vec![]));
        assert_eq!(slice_indices(None, None, -1, 0), Ok(vec![]));
        assert_eq!(slice_indices(Some(-1), Some(3), 1, 0), Ok(vec![]));
    }

    #[test]
    fn floor_div_and_mod_follow_python_signs() {
        // `Ok(None)` would mean "overflowed, redo it in arbitrary precision";
        // none of these do.
        assert_eq!(int_floor_div(7, 2), Ok(Some(3)));
        assert_eq!(int_floor_div(-7, 2), Ok(Some(-4)));
        assert_eq!(int_floor_div(7, -2), Ok(Some(-4)));
        assert_eq!(int_mod(7, 3), Ok(Some(1)));
        assert_eq!(int_mod(-7, 3), Ok(Some(2)));
        assert_eq!(int_mod(7, -3), Ok(Some(-2)));
    }

    /// The arbitrary-precision versions must agree with the `i64` ones on every
    /// sign combination, or an operation would change meaning at the point it
    /// promotes -- the one place a bug here would be invisible in small tests.
    #[test]
    fn big_floor_div_and_mod_agree_with_the_i64_versions() {
        for x in [-9i64, -7, -1, 0, 1, 7, 9] {
            for y in [-3i64, -2, -1, 1, 2, 3] {
                let (bx, by) = (BigInt::from(x), BigInt::from(y));
                assert_eq!(
                    big_floor_div(&bx, &by),
                    BigInt::from(int_floor_div(x, y).unwrap().unwrap()),
                    "// on {} and {}",
                    x,
                    y
                );
                assert_eq!(
                    big_mod(&bx, &by),
                    BigInt::from(int_mod(x, y).unwrap().unwrap()),
                    "% on {} and {}",
                    x,
                    y
                );
            }
        }
    }

    #[test]
    fn division_by_zero_is_an_error() {
        assert!(int_floor_div(1, 0).is_err());
        assert!(int_mod(1, 0).is_err());
    }

    #[test]
    fn numeric_pair_widens_int_to_float() {
        assert!(matches!(
            numeric_pair(&Value::Int(1), &Value::Float(2.0)),
            Some(NumPair::Floats(1.0, 2.0))
        ));
        assert!(matches!(
            numeric_pair(&Value::Int(1), &Value::Int(2)),
            Some(NumPair::Ints(1, 2))
        ));
        assert!(numeric_pair(&Value::Int(1), &Value::Str("x".into())).is_none());
    }

    #[test]
    fn comparison_spans_numeric_types_and_strings() {
        assert!(compare_values(&Value::Int(1), &Value::Float(2.0), "<").unwrap().is_lt());
        assert!(compare_values(&Value::Str("a".into()), &Value::Str("b".into()), "<").unwrap().is_lt());
        assert!(compare_values(&Value::Nil, &Value::Int(1), "<").is_err());
    }

    #[test]
    fn truthiness_covers_empty_collections() {
        assert!(!is_truthy(&Value::Nil));
        assert!(!is_truthy(&Value::Int(0)));
        assert!(!is_truthy(&Value::Str(crate::text::Text::from(String::new()))));
        assert!(!is_truthy(&Value::new_list(vec![])));
        assert!(is_truthy(&Value::Int(1)));
        assert!(is_truthy(&Value::new_list(vec![Value::Int(1)])));
    }

    #[test]
    fn gc_marking_terminates_on_a_self_referential_list() {
        // Marking used to have no cycle guard for lists; a self-reference would
        // recurse forever.
        let list = Value::new_list(vec![Value::Int(1)]);
        if let Value::List(l) = &list {
            l.borrow_mut().push(list.clone());
        }
        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);
        vm.stack.push(list);
        vm.gc_collect(); // must return rather than hang
    }

    #[test]
    fn gc_clears_unreachable_cycles_but_keeps_live_data() {

        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);

        // An unreachable pair that references each other.
        {
            let a = Value::new_dict(HashMap::new());
            let b = Value::new_dict(HashMap::new());
            if let (Value::Dict(da), Value::Dict(db)) = (&a, &b) {
                da.borrow_mut().insert("peer".into(), b.clone());
                db.borrow_mut().insert("peer".into(), a.clone());
            }
        }

        // A live dict held by a frame variable.
        let live = Value::new_dict(HashMap::new());
        if let Value::Dict(d) = &live {
            d.borrow_mut().insert("keep".into(), Value::Int(7));
        }
        vm.globals.insert("live".into(), live.clone());

        vm.gc_collect();

        match &live {
            Value::Dict(d) => assert_eq!(d.borrow().get(&Key::from("keep")), Some(&Value::Int(7))),
            _ => panic!("expected a dict"),
        }
        // The cycle's contents are cleared, which drops the Rcs holding it alive.
        let still_registered = crate::instructions::with_isolate(|i| i.dicts.borrow().len());
        assert!(still_registered >= 1, "the live dict must remain registered");
    }

    #[test]
    fn an_iterator_keeps_its_sequence_alive_through_a_collection() {
        // A live `for` loop holds its sequence *only* through the iterator parked
        // in a slot. If the collector does not walk `Value::Iterator`, it clears
        // the list mid-loop and the rest of the iteration sees nothing — a silent
        // wrong answer rather than a crash.
        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);

        let iter = vm
            .make_iterator(Value::new_list(vec![Value::Int(1), Value::Int(2)]))
            .expect("a list is iterable");
        // The iterator is the only reference: the list itself is not in a global,
        // on the stack, or in a frame.
        vm.stack.push(iter.clone());

        vm.gc_collect();

        assert_eq!(vm.next_of(&iter).unwrap(), Some(Value::Int(1)));
        assert_eq!(vm.next_of(&iter).unwrap(), Some(Value::Int(2)));
        assert_eq!(vm.next_of(&iter).unwrap(), None);
    }

    #[test]
    fn an_exhausted_iterator_stays_exhausted() {
        // `for` over a partly-consumed iterator has to resume where it left off
        // and then stop, which only works if the position lives in the iterator
        // rather than in the loop.
        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);
        let iter = vm.make_iterator(Value::new_list(vec![Value::Int(9)])).unwrap();
        assert_eq!(vm.next_of(&iter).unwrap(), Some(Value::Int(9)));
        assert_eq!(vm.next_of(&iter).unwrap(), None);
        assert_eq!(vm.next_of(&iter).unwrap(), None, "must not restart");

        // `iter()` of an iterator is that same iterator, which is what lets one be
        // used directly in a `for`.
        let again = vm.make_iterator(iter.clone()).unwrap();
        match (&iter, &again) {
            (Value::Iterator(a), Value::Iterator(b)) => assert!(Rc::ptr_eq(a, b)),
            _ => panic!("expected iterators"),
        }
    }

    #[test]
    fn a_range_iterator_does_not_materialize() {
        // The whole reason `for i in range(10_000_000)` is affordable: stepping a
        // range is arithmetic, so no elements are ever allocated.
        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);
        let before = crate::instructions::with_isolate(|i| i.lists.borrow().len());
        let iter = vm
            .make_iterator(Value::Range(Rc::new((0, 10_000_000, 1))))
            .expect("a range is iterable");
        assert_eq!(vm.next_of(&iter).unwrap(), Some(Value::Int(0)));
        assert_eq!(vm.next_of(&iter).unwrap(), Some(Value::Int(1)));
        assert_eq!(
            crate::instructions::with_isolate(|i| i.lists.borrow().len()),
            before,
            "stepping a range must allocate no container"
        );
    }

    #[test]
    fn gc_reclaims_a_pure_list_cycle() {
        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);

        // A self-referential list, unreachable from any root. Before lists were
        // registered, nothing could ever reclaim this.
        let leaked_ptr = {
            let a = Value::new_list(Vec::new());
            let ptr = match &a {
                Value::List(l) => {
                    l.borrow_mut().push(a.clone());
                    l.as_ptr() as usize
                }
                _ => unreachable!(),
            };
            ptr
        };

        let live = Value::new_list(vec![Value::Int(7)]);
        vm.globals.insert("live".into(), live.clone());

        vm.gc_collect();

        // The reachable list keeps its contents.
        match &live {
            Value::List(l) => assert_eq!(l.borrow().as_slice(), &[Value::Int(7)]),
            _ => panic!("expected a list"),
        }
        // The cycle was cleared, so its Rc dropped and the weak entry is gone.
        let still_alive = crate::instructions::with_isolate(|isolate| { let lists = &isolate.lists;
            lists
                .borrow()
                .iter()
                .filter_map(|w| w.upgrade())
                .any(|rc| rc.as_ptr() as usize == leaked_ptr)
        });
        assert!(!still_alive, "an unreachable list cycle must be reclaimed");
    }

    #[test]
    fn lists_alias_rather_than_copy() {
        let a = Value::new_list(vec![Value::Int(1)]);
        let b = a.clone();
        if let Value::List(l) = &b {
            l.borrow_mut().push(Value::Int(2));
        }
        // Mutation through one binding is visible through the other.
        match &a {
            Value::List(l) => assert_eq!(l.borrow().len(), 2),
            _ => panic!("expected a list"),
        }
    }

    #[test]
    fn float_floor_div_and_mod_follow_python_signs_and_identity() {
        // (a // b) * b + (a % b) == a
        let cases = [
            (7.0, 3.0, 2.0, 1.0),
            (-7.0, 3.0, -3.0, 2.0),
            (7.0, -3.0, -3.0, -2.0),
            (-7.0, -3.0, 2.0, -1.0),
            (10.5, 3.0, 3.0, 1.5),
            (-10.5, 3.0, -4.0, 1.5),
            (10.5, -3.0, -4.0, -1.5),
            (-10.5, -3.0, 3.0, -1.5),
        ];

        for (a, b, expected_div, expected_mod) in cases {
            let div_prog = CompiledProgram {
                instructions: vec![
                    Instruction::Push(Value::Float(a)),
                    Instruction::Push(Value::Float(b)),
                    Instruction::FloorDiv,
                    Instruction::Halt,
                ],
                instruction_spans: vec![0..0; 4],
                functions: HashMap::new(),
                function_params: HashMap::new(),
                classes: HashMap::new(),
                method_kinds: HashMap::new(),
            };
            let mut vm = VM::new(&div_prog);
            vm.run().unwrap();
            let div_res = match vm.stack.pop().unwrap() {
                Value::Float(f) => f,
                _ => panic!("expected float"),
            };
            assert_eq!(div_res, expected_div, "{} // {}", a, b);

            let mod_prog = CompiledProgram {
                instructions: vec![
                    Instruction::Push(Value::Float(a)),
                    Instruction::Push(Value::Float(b)),
                    Instruction::Mod,
                    Instruction::Halt,
                ],
                instruction_spans: vec![0..0; 4],
                functions: HashMap::new(),
                function_params: HashMap::new(),
                classes: HashMap::new(),
                method_kinds: HashMap::new(),
            };
            let mut vm = VM::new(&mod_prog);
            vm.run().unwrap();
            let mod_res = match vm.stack.pop().unwrap() {
                Value::Float(f) => f,
                _ => panic!("expected float"),
            };
            assert_eq!(mod_res, expected_mod, "{} % {}", a, b);

            // Verify identity: (a // b) * b + (a % b) == a
            assert!(((div_res * b + mod_res) - a).abs() < 1e-12, "identity broken for {}, {}", a, b);
        }

        // Where `a - floor(a / b) * b` goes wrong, and CPython's answers.
        assert_eq!(float_mod(1e300, 7.0), Ok(1.0));
        assert_eq!(float_mod(1e22, 3.0), Ok(1.0));
        assert_eq!(float_mod(0.7, 0.1), Ok(0.09999999999999992));
        assert_eq!(float_mod(5.0, f64::INFINITY), Ok(5.0));
        assert_eq!(float_mod(-5.0, f64::INFINITY), Ok(f64::INFINITY));
        assert_eq!(float_mod(5.0, f64::NEG_INFINITY), Ok(f64::NEG_INFINITY));
        assert_eq!(float_floor_div(-5.0, f64::INFINITY), Ok(-1.0));
        assert_eq!(float_floor_div(1.0, 0.1), Ok(9.0));
        assert!(float_mod(f64::INFINITY, 2.0).unwrap().is_nan());
        assert!(float_mod(f64::NAN, 2.0).unwrap().is_nan());
        assert!(float_div(5.0, 0.0).is_err());
        assert!(float_div(5.0, -0.0).is_err());

        // Division by 0.0
        let zero_div_prog = CompiledProgram {
            instructions: vec![
                Instruction::Push(Value::Float(5.0)),
                Instruction::Push(Value::Float(0.0)),
                Instruction::FloorDiv,
                Instruction::Halt,
            ],
            instruction_spans: vec![0..0; 4],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        assert!(VM::new(&zero_div_prog).run().is_err());

        let zero_mod_prog = CompiledProgram {
            instructions: vec![
                Instruction::Push(Value::Float(5.0)),
                Instruction::Push(Value::Float(0.0)),
                Instruction::Mod,
                Instruction::Halt,
            ],
            instruction_spans: vec![0..0; 4],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        assert!(VM::new(&zero_mod_prog).run().is_err());
    }

    #[test]
    fn set_identity_handles_distinct_and_aliased_sets() {
        let s1 = Value::new_set(vec![Value::Int(1), Value::Int(2)]).unwrap();
        let s2 = Value::new_set(vec![Value::Int(1), Value::Int(2)]).unwrap();
        let s3 = s1.clone();

        // Structural equality holds
        assert_eq!(s1, s2);
        // But distinct instances are NOT identical
        assert!(!is_identical(&s1, &s2));
        // Aliased instances ARE identical
        assert!(is_identical(&s1, &s3));

        // Distinct empty sets are not identical
        let e1 = Value::new_set(vec![]).unwrap();
        let e2 = Value::new_set(vec![]).unwrap();
        assert_eq!(e1, e2);
        assert!(!is_identical(&e1, &e2));
    }

    #[test]
    fn not_eq_uses_ne_or_negated_eq() {
        // Primitives never reach the dunder path.
        let (vm, result) = run_program(
            r#"
class OnlyEq {
    def init(self, v) {
        self.v = v
    }
    def __eq__(self, o) {
        return self.v == o.v
    }
}
class OnlyNe {
    def init(self, v) {
        self.v = v
    }
    def __ne__(self, o) {
        return "ne called"
    }
}
class Both {
    def __eq__(self, o) {
        return true
    }
    def __ne__(self, o) {
        return "ne wins"
    }
}
class Neither {
    def init(self, v) {
        self.v = v
    }
}
class Sub extends OnlyEq { }
n = Neither(1)
results = [
    1 != 2, 2 != 2, "a" != "a", [1] != [2],
    OnlyEq(1) != OnlyEq(1), OnlyEq(1) != OnlyEq(2),
    OnlyNe(1) != OnlyNe(1),
    Both() != Both(), Both() == Both(),
    n != Neither(1), n != n,
    Sub(3) != Sub(3), Sub(3) != Sub(4),
]
"#,
        );
        result.unwrap();
        assert_eq!(
            vm.globals.get("results").map(|v| crate::instructions::format_value(v, false)),
            Some(
                // __eq__ only: negated. __ne__ only: its own answer, returned as
                // is. Both: __ne__. Neither: identity. Inherited __eq__ counts.
                r#"[true, false, false, true, false, true, "ne called", "ne wins", true, true, false, false, true]"#
                    .to_string()
            )
        );
    }

    #[test]
    fn gc_marks_captured_cells_in_active_frames_and_survives() {

        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);

        // 1. Unreachable cyclic list that should be reclaimed
        let leaked_ptr = {
            let a = Value::new_list(Vec::new());
            let ptr = match &a {
                Value::List(l) => {
                    l.borrow_mut().push(a.clone());
                    l.as_ptr() as usize
                }
                _ => unreachable!(),
            };
            ptr
        };

        // 2. Active frame with cells and captured holding live list & dict
        let captured_list = Value::new_list(vec![Value::Int(10), Value::Int(20)]);
        let captured_dict = Value::new_dict(HashMap::new());
        if let Value::Dict(d) = &captured_dict {
            d.borrow_mut().insert(Key::from("answer"), Value::Int(42));
        }

        let cell1 = Rc::new(RefCell::new(captured_list.clone()));
        let cell2 = Rc::new(RefCell::new(captured_dict.clone()));

        let mut frame = Frame {
            pc: 0,
            base: 0,
            locals: 0,
            cells: FastMap::default(),
            captured: vec![cell2.clone()],
            func_name: Some(Rc::from("test_func")),
            discard_return: false,
        };
        frame.cells.insert(0, cell1.clone());
        vm.frames.push(frame);
        vm.sync_base();

        // Run GC
        vm.gc_collect();

        // Verify leaked list cycle was reclaimed
        let leaked_alive = crate::instructions::with_isolate(|isolate| { let lists = &isolate.lists;
            lists
                .borrow()
                .iter()
                .filter_map(|w| w.upgrade())
                .any(|rc| rc.as_ptr() as usize == leaked_ptr)
        });
        assert!(!leaked_alive, "unreachable cycle must be reclaimed");

        // Verify captured list and dict in active frame survived
        {
            let b1 = cell1.borrow();
            match &*b1 {
                Value::List(l) => assert_eq!(l.borrow().as_slice(), &[Value::Int(10), Value::Int(20)]),
                _ => panic!("expected captured list in cell1"),
            }
        }
        {
            let b2 = cell2.borrow();
            match &*b2 {
                Value::Dict(d) => assert_eq!(d.borrow().get(&Key::from("answer")), Some(&Value::Int(42))),
                _ => panic!("expected captured dict in cell2"),
            }
        }

        // Mutating cell1 remains valid after GC
        {
            let b1 = cell1.borrow();
            if let Value::List(l) = &*b1 {
                l.borrow_mut().push(Value::Int(30));
            }
        }
        {
            let b1 = cell1.borrow();
            match &*b1 {
                Value::List(l) => assert_eq!(l.borrow().len(), 3),
                _ => panic!("expected 3 items in list"),
            }
        }
    }

    #[test]
    fn gc_marks_closure_captured_cells_and_survives_repeated_pressure() {
        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);

        // Closure captured cell holding list
        let live_list = Value::new_list(vec![Value::Str("survivor".into())]);
        let cell = Rc::new(RefCell::new(live_list.clone()));
        let closure = Value::Closure(Rc::new(crate::instructions::ClosureData {
            function: crate::instructions::FunctionRef::new("closed", 0, Rc::new(Default::default())),
            captured: vec![cell.clone()],
        }));
        vm.globals.insert("closure_fn".into(), closure);

        // Repeated allocation pressure with unreachable cycles
        for _ in 0..10 {
            // Allocate unreachable cyclic garbage
            let garbage = Value::new_list(vec![]);
            if let Value::List(g) = &garbage {
                g.borrow_mut().push(garbage.clone());
            }
            vm.gc_collect();
        }

        // Ensure captured list inside closure is still intact
        {
            let b = cell.borrow();
            match &*b {
                Value::List(l) => assert_eq!(l.borrow().as_slice(), &[Value::Str("survivor".into())]),
                _ => panic!("closure captured cell must survive GC pressure"),
            }
        }
    }

    #[test]
    fn gc_marks_an_error_in_flight_through_a_finally() {
        // The error travels through the `finally` as that block's entry reason,
        // held in a frame slot. The cleanup allocates enough cyclic garbage to
        // force several collections while it is the only reference.
        let (vm, result) = run_program(
            r#"
def payload() {
    throw [10, [20], {"code": 500}]
}
caught = nil
try {
    try {
        payload()
    } finally {
        for i in range(5000) {
            junk = [i]
            junk.append(junk)
        }
    }
} catch e {
    caught = e
}
"#,
        );
        result.unwrap();
        assert_eq!(
            vm.globals.get("caught").map(|v| crate::instructions::format_value(v, false)),
            Some(r#"[10, [20], {"code": 500}]"#.to_string())
        );
    }

    #[test]
    fn a_nested_finally_cannot_drop_an_error_in_flight() {
        // The outer error is in flight while its `finally` calls code that runs a
        // whole try/finally/catch of its own. With one VM-wide slot for "the
        // error being unwound", the inner one overwrote it, and the outer
        // `finally` then fell through as though nothing had been raised.
        let (vm, result) = run_program(
            r#"
log = []
def helper() {
    try {
        try {
            throw "inner"
        } finally {
            log.append("inner finally")
        }
    } catch e {
        log.append("helper caught " + e)
    }
}
def outer() {
    try {
        throw "OUTER"
    } finally {
        helper()
        try {
            try {
                throw "same frame"
            } finally {
                log.append("same-frame finally")
            }
        } catch e {
            log.append("caught " + e)
        }
    }
    log.append("BUG: fell out of the try")
}
try {
    outer()
} catch e {
    log.append("outer caught " + e)
}
"#,
        );
        result.unwrap();
        assert_eq!(
            vm.globals.get("log").map(|v| crate::instructions::format_value(v, false)),
            Some(
                r#"["inner finally", "helper caught inner", "same-frame finally", "caught same frame", "outer caught OUTER"]"#
                    .to_string()
            )
        );
    }

    #[test]
    fn gc_marks_function_params_defaults_and_survives() {
        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);

        let default_list = Value::new_list(vec![Value::Str("default_tag".into())]);
        let mut default_dict_map = HashMap::new();
        default_dict_map.insert(Key::from("retry"), Value::Int(3));
        let default_dict = Value::new_dict(default_dict_map);

        let sig = crate::compiler::FunctionSignature {
            params: vec!["tags".into(), "opts".into()],
            kwonly: 0,
            defaults: vec![Some(default_list.clone()), Some(default_dict.clone())],
            vararg: None,
            kwarg: None,
            slot_count: 2,
            is_generator: false,
            is_async: false,
        };
        vm.function_params.insert("fetch".into(), Rc::new(sig));

        for _ in 0..10 {
            let garbage = Value::new_list(vec![]);
            if let Value::List(g) = &garbage {
                g.borrow_mut().push(garbage.clone());
            }
            vm.gc_collect();
        }

        match &default_list {
            Value::List(l) => assert_eq!(l.borrow().as_slice(), &[Value::Str("default_tag".into())]),
            _ => panic!("expected list"),
        }
        match &default_dict {
            Value::Dict(d) => assert_eq!(d.borrow().get(&Key::from("retry")), Some(&Value::Int(3))),
            _ => panic!("expected dict"),
        }
    }

    #[test]
    fn gc_marks_class_field_defaults_and_survives() {
        let program = CompiledProgram {
            instructions: vec![Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: HashMap::new(),
            function_params: HashMap::new(),
            classes: HashMap::new(),
            method_kinds: HashMap::new(),
        };
        let mut vm = VM::new(&program);

        let field_list = Value::new_list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
        let fields = Rc::new(RefCell::new(vec![("items".to_string(), field_list.clone())]));
        let class_val = Value::Class(Rc::new(crate::instructions::ClassValue {
            name: "Config".into(),
            extends: vec![],
            methods: HashMap::new(),
            fields,
        }));
        vm.globals.insert("Config".into(), class_val);

        for _ in 0..10 {
            let garbage = Value::new_list(vec![]);
            if let Value::List(g) = &garbage {
                g.borrow_mut().push(garbage.clone());
            }
            vm.gc_collect();
        }

        match &field_list {
            Value::List(l) => assert_eq!(l.borrow().as_slice(), &[Value::Int(1), Value::Int(2), Value::Int(3)]),
            _ => panic!("class field default list must not be cleared"),
        }
    }
}

/// Two interpreters in one thread must not share a heap. Each test builds
/// both before running either, which is the order that exposed the shared
/// thread-local state: whichever was built or ran last owned it.
#[cfg(test)]
mod isolation_tests {
    use super::*;

    fn compiled(source: &str) -> CompiledProgram {
        use chumsky::Parser;
        use logos::Logos;
        let tokens = crate::lexer::Token::lexer(source)
            .spanned()
            .filter_map(|(t, span)| t.ok().map(|t| (t, span)));
        let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
        let program = crate::parser::program_parser().parse(stream).expect("test program should parse");
        crate::compiler::compile_to_bytecode(program, 0)
    }

    fn list_len(vm: &VM, name: &str) -> usize {
        match vm.globals.get(name) {
            Some(Value::List(items)) => items.borrow().len(),
            other => panic!("{} is not a list: {:?}", name, other),
        }
    }

    #[test]
    fn one_interpreters_collector_never_clears_anothers_data() {
        let mut keeper = VM::new_isolated(&compiled("data = [[i] for i in range(200)]"));
        let mut churner = VM::new_isolated(&compiled(
            "for i in range(50000) { x = [i]; y = {\"k\": x} }\nkept = [1]",
        ));
        keeper.run().unwrap();
        // Enough allocation to trigger collections of its own, and one more
        // by hand: none of them may reach the keeper's lists.
        churner.run().unwrap();
        churner.gc_collect();
        assert_eq!(list_len(&keeper, "data"), 200);
        let Some(Value::List(data)) = keeper.globals.get("data") else { unreachable!() };
        assert!(
            data.borrow().iter().all(|inner| matches!(inner, Value::List(l) if l.borrow().len() == 1)),
            "the keeper's inner lists were cleared by the other interpreter's collector"
        );
        assert_eq!(list_len(&churner, "kept"), 1);
    }

    #[test]
    fn hash_rules_belong_to_their_own_interpreter() {
        // The same class name, hashable in one program and not in the other.
        let mut hashable = VM::new_isolated(&compiled(
            "class P { def __init__(self, x) { self.x = x }\n\
             def __eq__(self, o) { return self.x == o.x }\n\
             def __hash__(self) { return hash(self.x) } }\n\
             d = {P(1): \"found\"}\nresult = [d[P(1)]]",
        ));
        let mut unhashable = VM::new_isolated(&compiled(
            "class P { def __eq__(self, o) { return true } }\nresult = [1]",
        ));
        unhashable.run().unwrap();
        hashable.run().expect("the other program's rules leaked into this one");
        assert_eq!(list_len(&hashable, "result"), 1);
    }

    #[test]
    fn each_interpreter_has_its_own_random_state() {
        // Two draws after one seed, uninterrupted, are the reference; then the
        // same two draws with another interpreter reseeding and drawing in
        // between. Shared state would change the second draw.
        let source = "import random\nrandom.seed(42)\ndef draw() { return random.random() }";
        // Each interpreter's own `draw`: a function value carries the entry
        // point it was resolved against.
        let draw_in = |vm: &VM| vm.globals.get("draw").cloned().expect("draw is defined");

        let mut reference = VM::new_isolated(&compiled(source));
        reference.run().unwrap();
        let draw = draw_in(&reference);
        let expected = [
            reference.call_value(&draw, Vec::new()).unwrap(),
            reference.call_value(&draw, Vec::new()).unwrap(),
        ];

        let mut a = VM::new_isolated(&compiled(source));
        let mut b = VM::new_isolated(&compiled(
            "import random\nrandom.seed(7)\nfor i in range(10) { random.random() }",
        ));
        a.run().unwrap();
        let draw = draw_in(&a);
        let first = a.call_value(&draw, Vec::new()).unwrap();
        b.run().unwrap();
        let second = a.call_value(&draw, Vec::new()).unwrap();
        assert_eq!([first, second], expected);
    }
}
