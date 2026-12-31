//! Embedding Blaze in a Rust program.
//!
//! ```
//! use blaze::embed::{Engine, Value};
//!
//! let mut engine = Engine::new();
//! engine.register("double", |args| match args {
//!     [Value::Int(n)] => Ok(Value::Int(n * 2)),
//!     _ => Err(blaze::embed::Error::runtime("TypeError", "double() takes one int")),
//! });
//! engine.run("def greet(name) { return f\"hello, {name}\" }").unwrap();
//! assert_eq!(engine.call("greet", &[Value::from("host")]).unwrap(), Value::from("hello, host"));
//! assert_eq!(engine.eval("double(21)").unwrap(), Value::Int(42));
//! ```
//!
//! An [`Engine`] is one interpreter with a heap of its own (an isolate), so any
//! number of them can live in one thread without sharing state. Code runs
//! incrementally: each [`Engine::run`] adds to the same globals, as a REPL
//! entry does. Data crosses the boundary as [`Value`], a plain Rust value --
//! never as one of the interpreter's internal values, which belong to its heap
//! and would be cleared by its collector if they were held anywhere else.
//!
//! An `Engine` is not `Send`: it lives on the thread that made it.
//!
//! **An engine is sandboxed by default.** It can compute, use the pure parts
//! of the standard library, and print, but it cannot touch files, the
//! network, subprocesses, native libraries, threads, the GUI, the
//! environment, or standard input until the host grants the [`Capability`].
//! [`Limits`] bound how long and how deep a run may go, and how much it may
//! hold; a run that breaks one is stopped and reported to the host, past any
//! `catch` in the script. `sys.exit` never exits the host: it comes back as
//! an error of kind `SystemExit`.
//!
//! ```
//! use blaze::embed::{Capability, Engine, Limits};
//! use std::time::Duration;
//!
//! let mut engine = Engine::new();
//! assert_eq!(engine.run("import fs").unwrap_err().kind, "PermissionError");
//!
//! engine.set_limits(Limits { time: Some(Duration::from_millis(50)), ..Limits::default() });
//! let err = engine.run("while true { try { x = 1 } catch e { } }").unwrap_err();
//! assert_eq!(err.kind, "TimeoutError");
//!
//! let mut trusted = Engine::with_capabilities(&Capability::ALL);
//! assert!(trusted.run("import fs").is_ok());
//! ```

use crate::instructions::{Key, NativeVmDef, Value as Inner};
use crate::vm::VM;
use std::rc::Rc;

pub use crate::sandbox::{Capability, Interrupt, Limits};

/// A value passed into or out of an [`Engine`].
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    /// An integer outside the `i64` range; Blaze's integers have no limit.
    BigInt(num_bigint::BigInt),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Tuple(Vec<Value>),
    /// A set's members, in Blaze's (sorted) display order.
    Set(Vec<Value>),
    /// A dict's entries, in insertion order.
    Dict(Vec<(Value, Value)>),
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Int(n)
    }
}
impl From<f64> for Value {
    fn from(f: f64) -> Value {
        Value::Float(f)
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}
impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Str(s.to_string())
    }
}
impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::Str(s)
    }
}
impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(items: Vec<T>) -> Value {
        Value::List(items.into_iter().map(Into::into).collect())
    }
}

/// Which stage refused the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// It could not be lexed or parsed.
    Syntax,
    /// The checker found something the compiler cannot honour (a non-constant
    /// class field, a wrapping method decorator, ...).
    Check,
    /// It raised while running, or a value could not cross the boundary.
    Runtime,
}

/// Why a call into an [`Engine`] failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub stage: Stage,
    /// The error's type as Blaze names it: `"SyntaxError"`, `"KeyError"`,
    /// a user error class's name, ...
    pub kind: String,
    pub message: String,
    /// Where it happened, 1-based, in the source that raised it -- the
    /// innermost frame for a runtime error.
    pub line: Option<usize>,
    pub column: Option<usize>,
    /// The full traceback, for a runtime error raised by Blaze code.
    pub traceback: Option<String>,
}

impl Error {
    /// An error for a host function to return: it is raised in the Blaze code
    /// that called it, as an error of `kind`, so `catch e (ValueError)` works.
    pub fn runtime(kind: &str, message: &str) -> Error {
        Error {
            stage: Stage::Runtime,
            kind: kind.to_string(),
            message: message.to_string(),
            line: None,
            column: None,
            traceback: None,
        }
    }

    fn at(stage: Stage, kind: &str, message: String, source: &str, offset: usize) -> Error {
        let (line, column, _) = crate::line_col(source, offset);
        Error {
            stage,
            kind: kind.to_string(),
            message,
            line: Some(line),
            column: Some(column),
            traceback: None,
        }
    }

    /// Read a runtime failure: a traceback whose last line is `Kind: message`
    /// and whose first `line N` is the innermost frame (Blaze lists frames
    /// innermost first), or a bare message.
    fn from_runtime(text: String) -> Error {
        let last = text.lines().last().unwrap_or("").to_string();
        let (kind, message) = match last.split_once(": ") {
            Some((kind, message))
                if !kind.is_empty() && kind.chars().all(|c| c.is_alphanumeric() || c == '_') =>
            {
                (kind.to_string(), message.to_string())
            }
            _ => {
                // No traceback: classify the message as the VM would.
                let kind = match crate::vm::error_value(&text) {
                    Inner::Object(_, fields) => match fields.borrow().get(&Key::from("kind")) {
                        Some(Inner::Str(kind)) => kind.to_string(),
                        _ => "RuntimeError".to_string(),
                    },
                    _ => "RuntimeError".to_string(),
                };
                (kind, text.clone())
            }
        };
        let line = text
            .match_indices(", line ")
            .next()
            .and_then(|(at, found)| {
                text[at + found.len()..].split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
            });
        let traceback = text.starts_with("Traceback").then_some(text);
        Error { stage: Stage::Runtime, kind, message, line, column: None, traceback }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.line, self.column) {
            (Some(line), Some(column)) => write!(f, "{}:{}: {}: {}", line, column, self.kind, self.message),
            (Some(line), None) => write!(f, "line {}: {}: {}", line, self.kind, self.message),
            _ => write!(f, "{}: {}", self.kind, self.message),
        }
    }
}

impl std::error::Error for Error {}

/// A function the host makes callable from Blaze.
pub type HostFunction = dyn Fn(&[Value]) -> Result<Value, Error>;

/// One Blaze interpreter.
pub struct Engine {
    vm: VM,
    /// What `run` calls the source in tracebacks.
    file: String,
    warnings: Vec<String>,
}

/// The hidden global an `eval`'s value is parked in. A `#` starts a comment,
/// so no program can name it.
const EVAL_RESULT: &str = "embed#result";

impl Default for Engine {
    fn default() -> Self {
        Engine::new()
    }
}

impl Engine {
    /// A fresh, sandboxed interpreter: the builtins and the standard library,
    /// no capabilities, and no limits.
    pub fn new() -> Engine {
        Engine::with_capabilities(&[])
    }

    /// A fresh interpreter granted exactly `capabilities`.
    /// `Engine::with_capabilities(&Capability::ALL)` trusts the code fully,
    /// as the command line does.
    pub fn with_capabilities(capabilities: &[Capability]) -> Engine {
        let engine = Engine::unrestricted();
        let sandbox = &engine.vm.isolate.sandbox;
        sandbox.set_granted(capabilities);
        sandbox.exit_process.set(false);
        sandbox.limits.set(Limits::default());
        engine
    }

    fn unrestricted() -> Engine {
        let empty = crate::compiler::CompiledProgram {
            instructions: vec![crate::instructions::Instruction::Halt],
            instruction_spans: [std::ops::Range { start: 0, end: 0 }].to_vec(),
            functions: Default::default(),
            function_params: Default::default(),
            classes: Default::default(),
            method_kinds: Default::default(),
        };
        Engine { vm: VM::new_isolated(&empty), file: "<embed>".to_string(), warnings: Vec::new() }
    }

    /// Grant one more capability.
    pub fn grant(&mut self, capability: Capability) {
        self.vm.isolate.sandbox.grant(capability);
    }

    /// Whether code in this engine may use `capability`.
    pub fn allows(&self, capability: Capability) -> bool {
        self.vm.isolate.sandbox.allows(capability)
    }

    /// Bound every later `run`, `eval`, and `call`: each starts its own clock
    /// and step count.
    pub fn set_limits(&mut self, limits: Limits) {
        self.vm.isolate.sandbox.limits.set(limits);
    }

    /// Send `print` and `sys.write` to `sink` instead of standard output.
    pub fn set_output(&mut self, sink: impl Fn(&str) + 'static) {
        *self.vm.isolate.sandbox.output.borrow_mut() = Some(Rc::new(sink));
    }

    /// Read `input()` and `sys.read_line` from `source` instead of standard
    /// input: it returns the next line (its line ending is optional) or `None`
    /// at the end. Reading still needs [`Capability::Stdin`].
    pub fn set_input(&mut self, source: impl Fn() -> Option<String> + 'static) {
        *self.vm.isolate.sandbox.input.borrow_mut() = Some(Rc::new(source));
    }

    /// A handle that stops a run from any thread. The run ends with an error
    /// of kind `KeyboardInterrupt`; the engine stays usable.
    pub fn interrupt_handle(&self) -> Interrupt {
        self.vm.isolate.sandbox.interrupt_handle()
    }

    /// Name the source in tracebacks and errors (`<embed>` by default).
    pub fn set_file_name(&mut self, name: &str) {
        self.file = name.to_string();
    }

    /// The checker's warnings from the most recent `run` or `eval`: advisory,
    /// as on the command line, and never a reason the code did not run.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Run `source`. Definitions and globals persist into later calls.
    pub fn run(&mut self, source: &str) -> Result<(), Error> {
        let program = self.parse(source)?;
        self.execute(program, source)
    }

    /// Evaluate one expression and return its value. Like `run`, it may define
    /// things through the functions it calls.
    pub fn eval(&mut self, expression: &str) -> Result<Value, Error> {
        let mut program = self.parse(expression)?;
        let only_expression = program.functions.is_empty()
            && program.classes.is_empty()
            && matches!(
                program.statements.as_slice(),
                [crate::ast::Statement { node: crate::ast::StatementNode::ExprStatement(_), .. }]
            );
        if !only_expression {
            return Err(Error::at(
                Stage::Syntax,
                "SyntaxError",
                "eval() takes one expression; use run() for statements".into(),
                expression,
                0,
            ));
        }
        let statement = &mut program.statements[0];
        if let crate::ast::StatementNode::ExprStatement(value) = statement.node.clone() {
            statement.node = crate::ast::StatementNode::Assignment {
                names: vec![EVAL_RESULT.to_string()],
                types: vec![None],
                values: vec![value],
                star: None,
            };
        }
        let outcome = self.execute(program, expression);
        let value = self.vm.globals.remove(EVAL_RESULT);
        outcome?;
        let value = value.unwrap_or(Inner::Nil);
        self.to_host(&value)
    }

    /// A global's value, or `None` if nothing by that name is defined.
    /// A function, class, or object has no host form and is an error.
    pub fn get(&self, name: &str) -> Result<Option<Value>, Error> {
        match self.vm.globals.get(name) {
            Some(value) => self.to_host(value).map(Some),
            // A top-level `def` lives in the function table, not the globals:
            // defined, but with no host form.
            None if self.vm.functions.contains_key(name) => Err(not_convertible("function")),
            None => Ok(None),
        }
    }

    /// Bind a global, replacing any value it had.
    pub fn set(&mut self, name: &str, value: impl Into<Value>) -> Result<(), Error> {
        let isolate = Rc::clone(&self.vm.isolate);
        let _entered = crate::instructions::enter_isolate(&isolate);
        let inner = to_inner(&value.into())?;
        self.vm.globals.insert(name.to_string(), inner);
        Ok(())
    }

    /// Call a Blaze function, or anything callable bound to a global, by name.
    pub fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, Error> {
        let callee = match self.vm.globals.get(name) {
            Some(value) => value.clone(),
            None if self.vm.functions.contains_key(name) => {
                Inner::Function(self.vm.function_ref(name).map_err(|e| Error::runtime("NameError", &e))?)
            }
            None => {
                return Err(Error::runtime("NameError", &format!("name '{}' is not defined", name)))
            }
        };
        let isolate = Rc::clone(&self.vm.isolate);
        let _entered = crate::instructions::enter_isolate(&isolate);
        let args = args.iter().map(to_inner).collect::<Result<Vec<_>, _>>()?;
        let (frames, stack, handlers) =
            (self.vm.frames.len(), self.vm.stack.len(), self.vm.try_handlers.len());
        self.vm.aborting = None;
        self.vm.isolate.sandbox.begin_run();
        match self.vm.call_value(&callee, args) {
            Ok(result) => self.to_host(&result),
            Err(text) => {
                // A failure part-way through a nested run leaves its frames
                // behind: read the traceback from them, then put the VM back
                // as it was before the call.
                let text = if text.starts_with("Traceback") { text } else { self.vm.traceback(&text) };
                self.vm.frames.truncate(frames);
                self.vm.sync_base();
                self.vm.stack.truncate(stack);
                self.vm.try_handlers.truncate(handlers);
                self.vm.pending_error = None;
                Err(Error::from_runtime(text))
            }
        }
    }

    /// Make `function` callable from Blaze as `name`. It receives the
    /// arguments as host values; an `Err` is raised in the calling code.
    pub fn register(
        &mut self,
        name: &str,
        function: impl Fn(&[Value]) -> Result<Value, Error> + 'static,
    ) {
        let index = self.vm.host_functions.len() as i64;
        self.vm.host_functions.push(Rc::new(function));
        self.vm.globals.insert(
            name.to_string(),
            Inner::NativeVm(&HOST_CALL, Some(Rc::new(Inner::Int(index)))),
        );
    }

    fn parse(&mut self, source: &str) -> Result<crate::ast::Program, Error> {
        use chumsky::Parser;
        use logos::Logos;
        if let Some(bad) = crate::lexer::invalid_spans(source).first() {
            let message = crate::lexer::describe_invalid(&source[bad.clone()]);
            return Err(Error::at(Stage::Syntax, "SyntaxError", message, source, bad.start));
        }
        if let Err((span, message)) = crate::lexer::check_syntax_limits(source) {
            return Err(Error::at(Stage::Syntax, "SyntaxError", message, source, span.start));
        }
        let tokens = crate::lexer::Token::lexer(source)
            .spanned()
            .filter_map(|(t, span)| t.ok().map(|t| (t, span)));
        let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
        crate::parser::program_parser().parse(stream).map_err(|errors| {
            let first = &errors[0];
            let message = crate::format_parse_error(first);
            Error::at(Stage::Syntax, "SyntaxError", message, source, first.span().start)
        })
    }

    fn execute(&mut self, program: crate::ast::Program, source: &str) -> Result<(), Error> {
        if let Err(e) = crate::typechecker::check_program(&program) {
            let offset = e.span.as_ref().map(|s| s.start).unwrap_or(0);
            return Err(Error::at(Stage::Check, "TypeError", e.to_string(), source, offset));
        }
        self.warnings = crate::typechecker::collect_warnings(&program)
            .into_iter()
            .map(|w| match &w.span {
                Some(span) => {
                    let (line, column, _) = crate::line_col(source, span.start);
                    format!("{}:{}: {}", line, column, w.message)
                }
                None => w.message,
            })
            .collect();
        let isolate = Rc::clone(&self.vm.isolate);
        let _entered = crate::instructions::enter_isolate(&isolate);
        crate::vm::set_main_source(source, &self.file);
        self.vm.isolate.sandbox.begin_run();
        let compiled = crate::compiler::compile_to_bytecode(program, self.vm.instructions.len());
        self.vm.run_entry(&compiled, &self.file, source).map_err(Error::from_runtime)
    }

    fn to_host(&self, value: &Inner) -> Result<Value, Error> {
        to_host(value, &mut Vec::new())
    }
}

impl Drop for Engine {
    /// Everything in this engine's heap is garbage once it goes -- nothing
    /// outside holds an internal value -- so every container is cleared,
    /// which breaks the reference cycles that would otherwise leak.
    fn drop(&mut self) {
        let isolate = Rc::clone(&self.vm.isolate);
        let dicts: Vec<_> = isolate.dicts.borrow_mut().drain(..).collect();
        let lists: Vec<_> = isolate.lists.borrow_mut().drain(..).collect();
        // Taken out of the registries first: clearing drops values, and a
        // dropped container must not find its registry borrowed.
        let _entered = crate::instructions::enter_isolate(&isolate);
        for weak in dicts {
            if let Some(dict) = weak.upgrade() {
                let contents = std::mem::take(&mut *dict.borrow_mut());
                drop(contents);
            }
        }
        for weak in lists {
            if let Some(list) = weak.upgrade() {
                let contents = std::mem::take(&mut *list.borrow_mut());
                drop(contents);
            }
        }
    }
}

/// What a registered host function is bound as: its receiver is the index of
/// the closure in `VM::host_functions`.
static HOST_CALL: NativeVmDef = NativeVmDef {
    name: "host function",
    params: &["#host", "*args"],
    func: |vm, args| {
        let Inner::Int(index) = args[0] else { return Err("corrupt host function".into()) };
        let Inner::Tuple(given) = &args[1] else { return Err("corrupt host arguments".into()) };
        let function = Rc::clone(&vm.host_functions[index as usize]);
        let host_args = given
            .iter()
            .map(|v| to_host(v, &mut Vec::new()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| raise(vm, &e))?;
        let result = function(&host_args).map_err(|e| raise(vm, &e))?;
        to_inner(&result).map_err(|e| raise(vm, &e))
    },
};

/// Raise a host-side error in the Blaze code that called the host.
fn raise(vm: &mut VM, error: &Error) -> String {
    vm.pending_error = Some(crate::vm::typed_error(&error.kind, &error.message));
    error.message.clone()
}

fn not_convertible(what: &str) -> Error {
    Error::runtime(
        "TypeError",
        &format!("a {} cannot be passed to the host; return plain data instead", what),
    )
}

/// An internal value as a host one. `seen` holds the containers being
/// converted, so a structure that contains itself is refused rather than
/// recursing for ever.
fn to_host(value: &Inner, seen: &mut Vec<usize>) -> Result<Value, Error> {
    let guard = |address: usize, seen: &mut Vec<usize>| {
        if seen.contains(&address) {
            Err(Error::runtime("ValueError", "a structure that contains itself cannot be passed to the host"))
        } else {
            seen.push(address);
            Ok(())
        }
    };
    Ok(match value {
        Inner::Nil => Value::Nil,
        Inner::Bool(b) => Value::Bool(*b),
        Inner::Int(n) => Value::Int(*n),
        Inner::BigInt(n) => Value::BigInt((**n).clone()),
        Inner::Float(f) => Value::Float(*f),
        Inner::Str(s) => Value::Str(String::from(s.clone())),
        Inner::Bytes(b) => Value::Bytes(b.to_vec()),
        Inner::List(items) => {
            guard(Rc::as_ptr(items) as usize, seen)?;
            let snapshot = items.borrow().clone();
            let out = snapshot.iter().map(|v| to_host(v, seen)).collect::<Result<_, _>>()?;
            seen.pop();
            Value::List(out)
        }
        Inner::Tuple(items) => Value::Tuple(items.iter().map(|v| to_host(v, seen)).collect::<Result<_, _>>()?),
        Inner::Range(range) => {
            let (start, stop, step) = (&range.0, &range.1, &range.2);
            let mut out = Vec::new();
            let mut i = *start;
            while (*step > 0 && i < *stop) || (*step < 0 && i > *stop) {
                out.push(Value::Int(i));
                i += step;
            }
            Value::List(out)
        }
        Inner::Set(keys) => {
            let mut members: Vec<Key> = keys.borrow().iter().cloned().collect();
            members.sort();
            Value::Set(members.iter().map(|k| to_host(&k.to_value(), seen)).collect::<Result<_, _>>()?)
        }
        Inner::Dict(entries) => {
            guard(Rc::as_ptr(entries) as usize, seen)?;
            let snapshot: Vec<(Key, Inner)> =
                entries.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let mut out = Vec::with_capacity(snapshot.len());
            for (k, v) in &snapshot {
                out.push((to_host(&k.to_value(), seen)?, to_host(v, seen)?));
            }
            seen.pop();
            Value::Dict(out)
        }
        Inner::Object(class, _) => return Err(not_convertible(&format!("'{}' object", class))),
        other => return Err(not_convertible(crate::vm::type_name(other))),
    })
}

/// A host value as an internal one, allocated in the current isolate.
fn to_inner(value: &Value) -> Result<Inner, Error> {
    Ok(match value {
        Value::Nil => Inner::Nil,
        Value::Bool(b) => Inner::Bool(*b),
        Value::Int(n) => Inner::Int(*n),
        Value::BigInt(n) => Inner::integer(n.clone()),
        Value::Float(f) => Inner::Float(*f),
        Value::Str(s) => Inner::Str(crate::text::Text::from(s.clone())),
        Value::Bytes(b) => Inner::Bytes(Rc::new(b.clone())),
        Value::List(items) => Inner::new_list(items.iter().map(to_inner).collect::<Result<_, _>>()?),
        Value::Tuple(items) => Inner::Tuple(items.iter().map(to_inner).collect::<Result<_, _>>()?),
        Value::Set(items) => {
            let members = items.iter().map(to_inner).collect::<Result<Vec<_>, _>>()?;
            Inner::new_set(members).map_err(|e| Error::runtime("TypeError", &e))?
        }
        Value::Dict(entries) => {
            let mut map = crate::instructions::FieldMap::default();
            for (k, v) in entries {
                let key = Key::from_owned(to_inner(k)?).map_err(|e| Error::runtime("TypeError", &e))?;
                map.insert(key, to_inner(v)?);
            }
            Inner::new_dict(map)
        }
    })
}
