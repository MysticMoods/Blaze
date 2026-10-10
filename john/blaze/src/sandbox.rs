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
use std::time::{Duration, Instant};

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

/// Bounds on one run. `None` is unbounded.
#[derive(Debug, Clone, Copy, Default)]
pub struct Limits {
    pub time: Option<Duration>,
    pub steps: Option<u64>,
    pub depth: Option<usize>,
    pub heap_objects: Option<usize>,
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
}

impl Sandbox {
    /// Everything granted, nothing bounded: the command line's sandbox, and
    /// what an isolate starts with.
    pub fn unrestricted() -> Sandbox {
        let all = Capability::ALL.iter().fold(0, |bits, c| bits | c.bit());
        Sandbox {
            granted: Cell::new(all),
            exit_process: Cell::new(true),
            limits: Cell::new(Limits::default()),
            deadline: Cell::new(None),
            steps: Cell::new(0),
            interrupt: RefCell::new(None),
            output: RefCell::new(None),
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
}

/// Check `capability` against the current isolate's sandbox: for native
/// code with no VM in hand.
pub fn require(capability: Capability, what: &str) -> Result<(), String> {
    crate::instructions::with_isolate(|isolate| isolate.sandbox.require(capability, what))
}
