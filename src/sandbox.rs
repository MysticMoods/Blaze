//! What an interpreter may touch outside itself, and how much it may use.
//!
//! Every route from Blaze code to the outside world -- files, the network,
//! subprocesses, foreign libraries, threads, the GUI, the environment, and
//! standard input -- is behind a [`Capability`], and an interpreter holds a
//! set of them. The command line grants all of them; an embedded engine
//! starts with none, because a host running a user's script must opt *in* to
//! each thing it lets that script do. Output (`print`, `sys.write`) needs no
//! capability, but goes through a sink the host can replace.
//!
//! Limits bound a run: wall-clock time, instruction steps, call depth, and
//! the number of live heap objects, plus an interrupt a host can trigger from
//! another thread. They are checked every 1024 instructions, alongside the
//! collector's own check, so the hot path pays nothing for them. A run that
//! exceeds one is **aborted, not raised**: it unwinds straight to the host,
//! past every `catch` and `finally`, because a limit a script could catch is
//! not a limit -- `while true { try { spin() } catch e { } }` would defeat it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use crate::clock::Instant;
use std::time::Duration;

/// One kind of access to the world outside the interpreter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Capability {
    /// `open`, the `fs` and `sqlite` modules, and importing `.bl` files from
    /// disk. The standard library's own Blaze modules need no capability.
    Files,
    /// The `net` module.
    Network,
    /// The `process` module.
    Processes,
    /// The `ffi` module: loading native libraries, which could do anything.
    Ffi,
    /// The `thread` module. A thread runs a fresh interpreter, outside this
    /// one's limits, so it is a capability of its own.
    Threads,
    /// The `tkinter` module.
    Gui,
    /// `sys.getenv` and `sys.cwd`.
    Environment,
    /// `input`, `sys.read_line`, and `sys.read_bytes`.
    Stdin,
}

impl Capability {
    pub const ALL: [Capability; 8] = [
        Capability::Files,
        Capability::Network,
        Capability::Processes,
        Capability::Ffi,
        Capability::Threads,
        Capability::Gui,
        Capability::Environment,
        Capability::Stdin,
    ];

    fn bit(self) -> u16 {
        1 << (self as u16)
    }

    pub fn name(self) -> &'static str {
        match self {
            Capability::Files => "Files",
            Capability::Network => "Network",
            Capability::Processes => "Processes",
            Capability::Ffi => "Ffi",
            Capability::Threads => "Threads",
            Capability::Gui => "Gui",
            Capability::Environment => "Environment",
            Capability::Stdin => "Stdin",
        }
    }

    /// The capability a native module needs, if any.
    pub fn for_module(module: &str) -> Option<Capability> {
        Some(match module {
            "fs" | "sqlite" | "lang" => Capability::Files,
            "net" => Capability::Network,
            "process" => Capability::Processes,
            "ffi" => Capability::Ffi,
            "thread" => Capability::Threads,
            "tkinter" => Capability::Gui,
            _ => return None,
        })
    }
}

/// Bounds on one run. `None` is unbounded for that dimension.
///
/// `Limits::default()` applies safe resource defaults (bounded recursion depth,
/// VM stack depth, collection length, and string/byte buffer size) so that
/// `Limits { time: Some(...), ..Limits::default() }` never accidentally
/// disables allocation or recursion protections. Use [`Limits::unbounded()`]
/// when all limits must be disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Option<Duration>,
    pub steps: Option<u64>,
    pub depth: Option<usize>,
    pub stack_depth: Option<usize>,
    pub heap_objects: Option<usize>,
    pub max_collection_len: Option<usize>,
    pub max_string_bytes: Option<usize>,
    pub max_memory_bytes: Option<usize>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            time: None,
            steps: None,
            depth: Some(1000),
            stack_depth: Some(65_536),
            heap_objects: None,
            max_collection_len: Some(2_000_000),
            max_string_bytes: Some(16 * 1024 * 1024),
            max_memory_bytes: None,
        }
    }
}

impl Limits {
    /// Default limits for CLI and REPL execution: safe recursion, stack, and
    /// single-allocation bounds without imposing a step or wall-clock timeout.
    pub fn cli_default() -> Self {
        Limits {
            time: None,
            steps: None,
            depth: Some(1000),
            stack_depth: Some(131_072),
            heap_objects: None,
            max_collection_len: Some(2_000_000),
            max_string_bytes: Some(64 * 1024 * 1024),
            max_memory_bytes: None,
        }
    }

    /// All limits disabled (`None`).
    pub fn unbounded() -> Self {
        Limits {
            time: None,
            steps: None,
            depth: None,
            stack_depth: None,
            heap_objects: None,
            max_collection_len: None,
            max_string_bytes: None,
            max_memory_bytes: None,
        }
    }
}

/// A handle that stops a running engine from any thread: the next check
/// aborts the run with a `KeyboardInterrupt`.
#[derive(Debug, Clone, Default)]
pub struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    pub fn interrupt(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Where `print` and `sys.write` send text.
pub type OutputSink = dyn Fn(&str);

/// Where `input()` and `sys.read_line` read from: the next line, with its line
/// ending, or `None` at the end of the input.
pub type InputSource = dyn Fn() -> Option<String>;

/// One interpreter's policy, limits, and the running totals they bound.
pub struct Sandbox {
    granted: Cell<u16>,
    /// Whether `sys.exit` ends the process. Only the command line's; inside an
    /// engine it raises `SystemExit` to the host instead.
    pub exit_process: Cell<bool>,
    pub limits: Cell<Limits>,
    /// When the current run must finish by, from `limits.time`.
    deadline: Cell<Option<Instant>>,
    steps: Cell<u64>,
    interrupt: RefCell<Option<Interrupt>>,
    pub output: RefCell<Option<Rc<OutputSink>>>,
    /// Standard input when this is `None`.
    pub input: RefCell<Option<Rc<InputSource>>>,
}

impl Sandbox {
    /// Everything granted, with safe CLI resource defaults: the command line's
    /// sandbox, and what an isolate starts with.
    pub fn unrestricted() -> Sandbox {
        let all = Capability::ALL.iter().fold(0, |bits, c| bits | c.bit());
        Sandbox {
            granted: Cell::new(all),
            exit_process: Cell::new(true),
            limits: Cell::new(Limits::cli_default()),
            deadline: Cell::new(None),
            steps: Cell::new(0),
            interrupt: RefCell::new(None),
            output: RefCell::new(None),
            input: RefCell::new(None),
        }
    }

    pub fn allows(&self, capability: Capability) -> bool {
        self.granted.get() & capability.bit() != 0
    }

    pub fn set_granted(&self, capabilities: &[Capability]) {
        self.granted.set(capabilities.iter().fold(0, |bits, c| bits | c.bit()));
    }

    pub fn grant(&self, capability: Capability) {
        self.granted.set(self.granted.get() | capability.bit());
    }

    /// `Err` -- a `PermissionError` message -- unless `capability` is granted.
    pub fn require(&self, capability: Capability, what: &str) -> Result<(), String> {
        if self.allows(capability) {
            Ok(())
        } else {
            Err(format!(
                "PermissionError: {} needs the {} capability, which this interpreter was not given",
                what,
                capability.name()
            ))
        }
    }

    pub fn interrupt_handle(&self) -> Interrupt {
        self.interrupt.borrow_mut().get_or_insert_with(Interrupt::default).clone()
    }

    /// Start the clock and the step count for a new run.
    pub fn begin_run(&self) {
        self.steps.set(0);
        self.deadline.set(self.limits.get().time.map(|t| Instant::now() + t));
        if let Some(interrupt) = &*self.interrupt.borrow() {
            interrupt.0.store(false, Ordering::Relaxed);
        }
    }

    /// The periodic check: `Some(reason)` when the run must stop now. `steps`
    /// is how many instructions ran since the last check. `heap(collect)`
    /// counts the registered objects -- an upper bound, since the registry
    /// still holds dead ones -- and collects first when asked, which is only
    /// done once the cheap count is over the limit.
    pub fn exceeded(&self, steps: u64, depth: usize, mut heap: impl FnMut(bool) -> usize) -> Option<String> {
        if let Some(interrupt) = &*self.interrupt.borrow() {
            if interrupt.0.swap(false, Ordering::Relaxed) {
                return Some("KeyboardInterrupt: interrupted by the host".into());
            }
        }
        let limits = self.limits.get();
        let total = self.steps.get() + steps;
        self.steps.set(total);
        if limits.steps.is_some_and(|max| total > max) {
            return Some(format!("TimeoutError: ran more than {} steps", limits.steps.unwrap()));
        }
        if let Some(deadline) = self.deadline.get() {
            if Instant::now() >= deadline {
                return Some(format!(
                    "TimeoutError: ran longer than {:?}",
                    limits.time.unwrap_or_default()
                ));
            }
        }
        if limits.depth.is_some_and(|max| depth > max) {
            return Some(format!("RecursionError: call depth exceeded {}", limits.depth.unwrap()));
        }
        if let Some(max) = limits.heap_objects {
            if heap(false) > max && heap(true) > max {
                return Some(format!("MemoryError: more than {} live objects", max));
            }
        }
        None
    }

    /// How long a sleep may block: `Err` if it would outlast the time limit,
    /// which a sleeping run cannot notice until it wakes.
    pub fn sleep_allowed(&self, seconds: f64) -> Result<(), String> {
        if let Some(deadline) = self.deadline.get() {
            let wake = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
            if wake > deadline {
                return Err(format!(
                    "TimeoutError: sleeping {}s would outlast the time limit",
                    seconds
                ));
            }
        }
        Ok(())
    }

    /// Remaining wall-clock time before the run limit expires, if one is set.
    pub fn remaining_time(&self) -> Option<Duration> {
        self.deadline
            .get()
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

    /// `Err` (`TimeoutError`) if the wall-clock time limit has expired.
    pub fn check_time(&self) -> Result<(), String> {
        if let Some(deadline) = self.deadline.get() {
            if Instant::now() >= deadline {
                return Err(format!(
                    "TimeoutError: ran longer than {:?}",
                    self.limits.get().time.unwrap_or_default()
                ));
            }
        }
        Ok(())
    }

    /// The next line of input, from the host's source or standard input,
    /// with its line ending; `None` at the end.
    pub fn read_line(&self) -> Result<Option<String>, String> {
        let source = self.input.borrow().clone();
        if let Some(source) = source {
            return Ok(source());
        }
        let mut line = String::new();
        match std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())? {
            0 => Ok(None),
            _ => Ok(Some(line)),
        }
    }

    /// Write program output to the host's sink, or to standard output.
    pub fn write_output(&self, text: &str) {
        let sink = self.output.borrow().clone();
        match sink {
            Some(sink) => sink(text),
            None => {
                use std::io::Write;
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(text.as_bytes());
            }
        }
    }

    /// Whether output goes to the host rather than standard output.
    pub fn captures_output(&self) -> bool {
        self.output.borrow().is_some()
    }

    /// Check call frame depth and VM stack slot depth against configured limits.
    pub fn check_depth(&self, next_depth: usize, next_stack_len: usize) -> Result<(), String> {
        let limits = self.limits.get();
        if let Some(max) = limits.depth {
            if next_depth > max {
                return Err(format!("RecursionError: call depth exceeded {}", max));
            }
        }
        if let Some(max) = limits.stack_depth {
            if next_stack_len > max {
                return Err(format!("RecursionError: VM stack depth exceeded {}", max));
            }
        }
        Ok(())
    }

    /// Check a single collection allocation length against `max_collection_len`
    /// and `max_memory_bytes`.
    pub fn check_collection_len(&self, len: usize, elem_bytes: usize, what: &str) -> Result<(), String> {
        let limits = self.limits.get();
        if let Some(max) = limits.max_collection_len {
            if len > max {
                return Err(format!(
                    "MemoryError: {} length {} exceeds limit of {}",
                    what, len, max
                ));
            }
        }
        if let Some(max_bytes) = limits.max_memory_bytes {
            let needed = len.saturating_mul(elem_bytes);
            if needed > max_bytes {
                return Err(format!(
                    "MemoryError: {} allocation of {} bytes exceeds limit of {} bytes",
                    what, needed, max_bytes
                ));
            }
        }
        Ok(())
    }

    /// Check a single string or byte-buffer allocation size against
    /// `max_string_bytes` and `max_memory_bytes`.
    pub fn check_string_bytes(&self, bytes: usize, what: &str) -> Result<(), String> {
        let limits = self.limits.get();
        if let Some(max) = limits.max_string_bytes {
            if bytes > max {
                return Err(format!(
                    "MemoryError: {} size {} bytes exceeds limit of {} bytes",
                    what, bytes, max
                ));
            }
        }
        if let Some(max_bytes) = limits.max_memory_bytes {
            if bytes > max_bytes {
                return Err(format!(
                    "MemoryError: {} allocation of {} bytes exceeds limit of {} bytes",
                    what, bytes, max_bytes
                ));
            }
        }
        Ok(())
    }
}

/// Check `capability` against the current isolate's sandbox: for native
/// code with no VM in hand.
pub fn require(capability: Capability, what: &str) -> Result<(), String> {
    crate::instructions::with_isolate(|isolate| isolate.sandbox.require(capability, what))
}

/// Check a single collection allocation length against the current isolate's limits.
pub fn check_collection_len(len: usize, elem_bytes: usize, what: &str) -> Result<(), String> {
    crate::instructions::with_isolate(|isolate| {
        isolate.sandbox.check_collection_len(len, elem_bytes, what)
    })
}

/// Check a single string or byte-buffer allocation size against the current isolate's limits.
pub fn check_string_bytes(bytes: usize, what: &str) -> Result<(), String> {
    crate::instructions::with_isolate(|isolate| isolate.sandbox.check_string_bytes(bytes, what))
}
