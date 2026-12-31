//! The `aio` module: a cooperative, single-threaded event loop.
//!
//! `async def` and `await` need almost nothing new from the interpreter. A
//! coroutine is a suspended frame — the same `GenState` a generator uses — and
//! `await e` compiles to the same `Yield`. What was missing was only a *driver*:
//! something to decide which suspended frame to resume next, and with what.
//! That is all this file is.
//!
//! The protocol between the two is deliberately small. A coroutine yields a
//! **request**, and the loop yields back an answer:
//!
//! | `await` on | request | the loop | sends back |
//! | --- | --- | --- | --- |
//! | a coroutine | the coroutine itself | runs it as a child task | its result |
//! | `aio.sleep(s)` | a `Sleep` marker | blocks the task until then | nil |
//! | `aio.spawn(c)`'s handle | a `Task` marker | waits for that task | its result |
//! | `aio.gather(..)` | a `Gather` marker | waits for all of them | a list |
//!
//! The markers are ordinary objects, so no new `Value` variant is needed and a
//! program can print one and see what it is waiting on.
//!
//! **Named `aio` rather than `async`** because `async` is a keyword now, and
//! `import async` would not parse.
//!
//! Concurrency here is cooperative and single-threaded, as asyncio's is: a task
//! runs until it awaits. Nothing preempts it, so no lock is ever needed — and a
//! task that never awaits starves every other one, which is the trade that buys
//! that guarantee. `thread.spawn` remains the way to use another core.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
#[cfg(unix)]
use std::net::SocketAddr;
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::rc::Rc;
use crate::clock::Instant;
use std::time::Duration;

use crate::instructions::{GenState, Key, NativeVmDef, Value};
use crate::sandbox::Capability;
use crate::vm::{error_value, type_name, Resume, VM};

/// Pending non-blocking network I/O owned by a suspended task.
enum IoOp {
    Accept { listener: i64 },
    Connect { stream: TcpStream },
    Read { stream: i64, max_bytes: usize },
    ReadAll { stream: i64, buf: Vec<u8> },
    Write { stream: i64, data: Vec<u8>, offset: usize },
}

/// Why a task cannot run right now.
enum Blocked {
    /// Nothing is stopping it.
    Ready,
    /// Waiting for a deadline.
    Until(Instant),
    /// Waiting for other tasks to finish. The values they return are what this
    /// task is resumed with.
    OnTasks(Vec<usize>),
    /// Waiting for non-blocking socket readiness.
    Io(IoOp),
    /// Waiting to push a value into a full channel.
    ChanSend { channel: i64, value: Value },
    /// Waiting to pop a value from an empty channel.
    ChanRecv { channel: i64 },
}

struct ChannelState {
    capacity: usize,
    queue: VecDeque<Value>,
    closed: bool,
}

struct Task {
    state: Rc<RefCell<GenState>>,
    /// The value its suspended `await` evaluates to when it next runs.
    send: Value,
    /// Error object to throw at the suspended `await` when it next runs.
    resume_err: Option<Value>,
    /// `Some` once the body has finished: what it returned, or what it threw.
    ///
    /// A failure is *recorded* rather than aborting the run, so it can be thrown
    /// into whoever awaited this task and their `try`/`catch` gets to handle it —
    /// which is the whole reason `await` reads like an ordinary call.
    result: Option<Result<Value, Value>>,
    blocked: Blocked,
    /// Whether a single awaited task's result is sent bare or wrapped in a list.
    /// `gather` wants the list; `await one_task` wants the value.
    wants_list: bool,
}

/// The tasks of one `aio.run`, plus the id of the one it was called with.
///
/// Lives on the VM for the duration of that call, which is what lets `spawn` —
/// an ordinary builtin, reached from arbitrary Blaze code — add to the loop that
/// is currently running it.
#[derive(Default)]
pub struct Scheduler {
    tasks: Vec<Task>,
    listeners: HashMap<i64, TcpListener>,
    streams: HashMap<i64, TcpStream>,
    channels: HashMap<i64, ChannelState>,
    next_handle: i64,
}

impl Scheduler {
    /// Every value the loop holds, for the collector. A task awaiting another is
    /// a suspended coroutine held by nothing but this list, and a finished task's
    /// result waits here until someone awaits it.
    pub(crate) fn for_each_value(&self, visit: &mut dyn FnMut(&Value)) {
        for task in &self.tasks {
            visit(&Value::Coroutine(task.state.clone()));
            visit(&task.send);
            if let Some(err) = &task.resume_err {
                visit(err);
            }
            if let Blocked::ChanSend { value, .. } = &task.blocked {
                visit(value);
            }
            if let Some(Ok(value) | Err(value)) = &task.result {
                visit(value);
            }
        }
        for ch in self.channels.values() {
            for item in &ch.queue {
                visit(item);
            }
        }
    }

    fn alloc_handle(&mut self) -> i64 {
        self.next_handle += 1;
        self.next_handle
    }

    fn add(&mut self, state: Rc<RefCell<GenState>>) -> usize {
        self.tasks.push(Task {
            state,
            send: Value::Nil,
            resume_err: None,
            result: None,
            blocked: Blocked::Ready,
            wants_list: false,
        });
        self.tasks.len() - 1
    }

    /// Whether a task could make progress now.
    fn runnable(&self, i: usize, now: Instant) -> bool {
        let task = &self.tasks[i];
        if task.result.is_some() {
            return false;
        }
        match &task.blocked {
            Blocked::Ready => true,
            Blocked::Until(deadline) => now >= *deadline,
            Blocked::OnTasks(ids) => ids.iter().all(|id| self.tasks[*id].result.is_some()),
            Blocked::Io(_) => false,
            Blocked::ChanSend { channel, .. } => self
                .channels
                .get(channel)
                .is_none_or(|ch| ch.closed || ch.queue.len() < ch.capacity),
            Blocked::ChanRecv { channel } => self
                .channels
                .get(channel)
                .is_none_or(|ch| ch.closed || !ch.queue.is_empty()),
        }
    }

    fn has_pending_io(&self) -> bool {
        self.tasks
            .iter()
            .any(|t| t.result.is_none() && matches!(t.blocked, Blocked::Io(_)))
    }

    /// The soonest deadline among the sleeping tasks, if any is sleeping.
    fn next_deadline(&self) -> Option<Instant> {
        self.tasks
            .iter()
            .filter(|t| t.result.is_none())
            .filter_map(|t| match t.blocked {
                Blocked::Until(deadline) => Some(deadline),
                _ => None,
            })
            .min()
    }
}

/// Build one of the marker objects the loop understands.
fn marker(kind: &str, field: &str, value: Value) -> Value {
    let mut fields = crate::instructions::FieldMap::default();
    fields.insert(Key::from(field), value);
    Value::new_object(kind.to_string(), fields)
}

/// The field of a marker object, if the value is one of that kind.
fn marker_field(v: &Value, kind: &str, field: &str) -> Option<Value> {
    let Value::Object(name, fields) = v else {
        return None;
    };
    if &**name != kind {
        return None;
    }
    let found = fields.borrow().get(&Key::from(field)).cloned();
    found
}

pub static RUN: NativeVmDef = NativeVmDef {
    name: "run",
    params: &["coroutine"],
    func: |vm, args| {
        let Value::Coroutine(state) = &args[0] else {
            return Err(format!(
                "aio.run() requires a coroutine, got {} — call an `async def` to make one",
                type_name(&args[0])
            ));
        };
        // Nesting one loop inside another would give `spawn` two schedulers to
        // choose between, and the inner run would block the outer one's tasks
        // anyway. Awaiting the coroutine is what was meant.
        if vm.scheduler.is_some() {
            return Err(
                "aio.run() cannot be called while a loop is already running; use `await` \
                 or aio.spawn() instead"
                    .to_string(),
            );
        }

        let mut scheduler = Scheduler::default();
        let root = scheduler.add(state.clone());
        vm.scheduler = Some(scheduler);

        let outcome = drive(vm, root);
        // Taken unconditionally: a scheduler left behind would make the *next*
        // `aio.run` look like a nested one.
        vm.scheduler = None;
        outcome
    },
};

/// Run tasks until the root one finishes.
fn drive(vm: &mut VM, root: usize) -> Result<Value, String> {
    loop {
        if vm.scheduler.as_ref().expect("set by aio.run").has_pending_io() {
            poll_io(vm, Some(Duration::ZERO))?;
        }

        let now = Instant::now();
        let ready: Vec<usize> = {
            let scheduler = vm.scheduler.as_ref().expect("set by aio.run");
            let mut ready: Vec<usize> = (0..scheduler.tasks.len())
                .filter(|i| scheduler.runnable(*i, now))
                .collect();
            // Sleepers whose deadlines have all passed by the time the loop
            // looks -- a slow machine, or a long-running task -- wake in
            // deadline order, as asyncio's do, not in the order they were
            // spawned. An expired deadline is never later than `now`, so every
            // other runnable task keeps its place after them. Without this, a
            // busy runner finished a 0.06s sleep before a 0.01s one.
            ready.sort_by_key(|i| match scheduler.tasks[*i].blocked {
                Blocked::Until(deadline) => deadline,
                _ => now,
            });
            ready
        };

        if ready.is_empty() {
            vm.isolate.sandbox.check_time()?;
            let (deadline, has_io) = {
                let scheduler = vm.scheduler.as_ref().expect("set by aio.run");
                (scheduler.next_deadline(), scheduler.has_pending_io())
            };

            if has_io {
                let timer_wait = deadline.map(|at| at.saturating_duration_since(Instant::now()));
                let sandbox_rem = vm.isolate.sandbox.remaining_time();
                let wait = match (timer_wait, sandbox_rem) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                poll_io(vm, wait)?;
                vm.isolate.sandbox.check_time()?;
                continue;
            }

            // Nothing can run and no I/O is pending. Either time will fix it, or nothing will.
            match deadline {
                Some(at) => {
                    let wait = at.saturating_duration_since(Instant::now());
                    vm.isolate.sandbox.sleep_allowed(wait.as_secs_f64())?;
                    crate::clock::sleep(wait);
                    continue;
                }
                None => {
                    let scheduler = vm.scheduler.as_ref().expect("set by aio.run");
                    return match scheduler.tasks[root].result.clone() {
                        Some(outcome) => finish(vm, outcome),
                        // The root cannot proceed. Usually that means a task it
                        // was waiting on failed and its error has nowhere else to
                        // go; otherwise every task really is blocked on another.
                        None => {
                            let orphan = scheduler
                                .tasks
                                .iter()
                                .find_map(|t| match &t.result {
                                    Some(Err(thrown)) => Some(thrown.clone()),
                                    _ => None,
                                });
                            match orphan {
                                Some(thrown) => finish(vm, Err(thrown)),
                                None => Err(
                                    "aio.run(): every task is blocked forever".to_string()
                                ),
                            }
                        }
                    };
                }
            }
        }

        for i in ready {
            step(vm, i)?;
            // Checked after every step rather than once per sweep, so a loop with
            // a long-running background task still returns as soon as the root
            // is done.
            let finished = vm
                .scheduler
                .as_ref()
                .expect("set by aio.run")
                .tasks[root]
                .result
                .clone();
            if let Some(outcome) = finished {
                return finish(vm, outcome);
            }
        }
    }
}

/// Turn the root task's outcome into `aio.run`'s.
///
/// A thrown value is put back in flight rather than flattened to its message, so
/// a `catch` around `aio.run` binds the object the coroutine actually threw.
fn finish(vm: &mut VM, outcome: Result<Value, Value>) -> Result<Value, String> {
    match outcome {
        Ok(value) => Ok(value),
        Err(thrown) => {
            let message = crate::instructions::format_value(&thrown, false);
            vm.pending_error = Some(thrown);
            Err(message)
        }
    }
}

/// Resume one task and act on what it asks for.
fn step(vm: &mut VM, index: usize) -> Result<(), String> {
    let (state, send, failure) = {
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        // Complete pending channel send/recv atomically at resumption time; if another
        // task raced for the last slot/item earlier in the same tick, re-block cleanly.
        let prev_blocked = std::mem::replace(&mut scheduler.tasks[index].blocked, Blocked::Ready);
        match prev_blocked {
            Blocked::ChanSend { channel, value } => {
                match scheduler.channels.get_mut(&channel) {
                    None => {
                        scheduler.tasks[index].resume_err =
                            Some(error_value(&format!("ValueError: unknown channel {}", channel)));
                    }
                    Some(ch) if ch.closed => {
                        scheduler.tasks[index].resume_err =
                            Some(error_value("ValueError: send on closed channel"));
                    }
                    Some(ch) if ch.queue.len() < ch.capacity => {
                        ch.queue.push_back(value);
                        scheduler.tasks[index].send = Value::Nil;
                    }
                    Some(_) => {
                        scheduler.tasks[index].blocked = Blocked::ChanSend { channel, value };
                        return Ok(());
                    }
                }
            }
            Blocked::ChanRecv { channel } => {
                match scheduler.channels.get_mut(&channel) {
                    None => {
                        scheduler.tasks[index].resume_err =
                            Some(error_value(&format!("ValueError: unknown channel {}", channel)));
                    }
                    Some(ch) => {
                        if let Some(item) = ch.queue.pop_front() {
                            scheduler.tasks[index].send = item;
                        } else if ch.closed {
                            scheduler.tasks[index].send = Value::Nil;
                        } else {
                            scheduler.tasks[index].blocked = Blocked::ChanRecv { channel };
                            return Ok(());
                        }
                    }
                }
            }
            other => {
                scheduler.tasks[index].blocked = other;
            }
        }

        let task = &mut scheduler.tasks[index];
        // Collect what the tasks it waited for returned. Done here, at the moment
        // of resumption, because a task may have finished after this one blocked.
        let waiting_for = match &task.blocked {
            Blocked::OnTasks(ids) => Some((ids.clone(), task.wants_list)),
            _ => None,
        };
        let state = task.state.clone();
        let pending = std::mem::replace(&mut task.send, Value::Nil);
        let mut failure = task.resume_err.take();
        task.blocked = Blocked::Ready;

        let send = match waiting_for {
            Some((ids, wants_list)) => {
                let mut values: Vec<Value> = Vec::with_capacity(ids.len());
                for id in &ids {
                    match scheduler.tasks[*id].result.clone() {
                        Some(Ok(value)) => values.push(value),
                        // The first awaited task that failed decides: its error
                        // is raised at this task's `await`, so the `try` around
                        // it behaves exactly as it would around a call.
                        Some(Err(thrown)) => {
                            failure = Some(thrown);
                            break;
                        }
                        None => values.push(Value::Nil),
                    }
                }
                if wants_list {
                    Value::new_list(values)
                } else {
                    values.into_iter().next().unwrap_or(Value::Nil)
                }
            }
            None => pending,
        };
        (state, send, failure)
    };

    let action = match failure {
        Some(thrown) => Resume::Throw(thrown),
        None => Resume::Send(send),
    };
    // Cleared first, so whatever is there afterwards was put there by *this*
    // resume. `pending_error` carries a thrown value only when the failure came
    // from a `throw`; an internal error leaves it untouched, and a leftover from
    // an earlier task would then be re-raised as if this one had thrown it.
    vm.pending_error = None;
    let outcome = vm.resume_with(&state, action);

    let yielded = match outcome {
        Ok(yielded) => yielded,
        Err(message) => {
            // Recorded, not propagated. Whoever awaited this task is resumed with
            // the error thrown at their `await`; if nobody does, `drive` reports
            // it rather than letting it vanish.
            // A user `throw` leaves its value in `pending_error`; an internal
            // failure leaves only a message, and becomes the same structured
            // `Error` it would anywhere else -- so `e.kind` works either way.
            let thrown = vm
                .pending_error
                .take()
                .unwrap_or_else(|| crate::vm::error_value(&message));
            let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
            scheduler.tasks[index].result = Some(Err(thrown));
            return Ok(());
        }
    };

    let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
    let Some(request) = yielded else {
        // The body returned; its value is in the state, where `yield from` also
        // reads it from.
        let returned = state.borrow().returned.clone();
        scheduler.tasks[index].result = Some(Ok(returned));
        return Ok(());
    };

    interpret_request(vm, index, request)
}

/// Turn what a coroutine awaited into a reason to block.
fn interpret_request(vm: &mut VM, index: usize, request: Value) -> Result<(), String> {
    // A coroutine awaited directly becomes a child task.
    if let Value::Coroutine(child) = &request {
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        let id = scheduler.add(child.clone());
        scheduler.tasks[index].blocked = Blocked::OnTasks(vec![id]);
        scheduler.tasks[index].wants_list = false;
        return Ok(());
    }

    if let Some(Value::Float(seconds)) = marker_field(&request, "Sleep", "seconds") {
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        scheduler.tasks[index].blocked =
            Blocked::Until(Instant::now() + Duration::from_secs_f64(seconds.max(0.0)));
        return Ok(());
    }

    if let Some(Value::Int(id)) = marker_field(&request, "Task", "id") {
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        let id = id as usize;
        if id >= scheduler.tasks.len() {
            return Err("aio: awaited a task from a different run".to_string());
        }
        scheduler.tasks[index].blocked = Blocked::OnTasks(vec![id]);
        scheduler.tasks[index].wants_list = false;
        return Ok(());
    }

    if let Some(Value::List(ids)) = marker_field(&request, "Gather", "ids") {
        let ids: Vec<usize> = ids
            .borrow()
            .iter()
            .filter_map(|v| match v {
                Value::Int(n) => Some(*n as usize),
                _ => None,
            })
            .collect();
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        scheduler.tasks[index].blocked = Blocked::OnTasks(ids);
        // The whole point of `gather` is getting every result back.
        scheduler.tasks[index].wants_list = true;
        return Ok(());
    }

    if let Some(Value::Int(listener)) = marker_field(&request, "TcpAccept", "listener") {
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        scheduler.tasks[index].blocked = Blocked::Io(IoOp::Accept { listener });
        advance_io_task(scheduler, index);
        return Ok(());
    }

    if let Some(Value::Str(host)) = marker_field(&request, "TcpConnect", "host") {
        if let Some(Value::Int(port)) = marker_field(&request, "TcpConnect", "port") {
            let port_u16 = u16::try_from(port)
                .map_err(|_| format!("aio.tcp_connect: invalid port {}", port))?;
            let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
            match start_nonblocking_connect(host.as_str(), port_u16) {
                Ok((stream, true)) => {
                    let id = scheduler.alloc_handle();
                    scheduler.streams.insert(id, stream);
                    scheduler.tasks[index].send = Value::Int(id);
                    scheduler.tasks[index].blocked = Blocked::Ready;
                }
                Ok((stream, false)) => {
                    scheduler.tasks[index].blocked = Blocked::Io(IoOp::Connect { stream });
                }
                Err(msg) => {
                    scheduler.tasks[index].resume_err = Some(error_value(&msg));
                    scheduler.tasks[index].blocked = Blocked::Ready;
                }
            }
            return Ok(());
        }
    }

    if let Some(Value::Int(stream)) = marker_field(&request, "TcpRead", "stream") {
        if let Some(Value::Int(size)) = marker_field(&request, "TcpRead", "size") {
            let max_bytes = usize::try_from(size)
                .map_err(|_| format!("aio.tcp_read: invalid size {}", size))?;
            vm.isolate
                .sandbox
                .check_string_bytes(max_bytes, "aio.tcp_read")?;
            let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
            scheduler.tasks[index].blocked = Blocked::Io(IoOp::Read { stream, max_bytes });
            advance_io_task(scheduler, index);
            return Ok(());
        }
    }

    if let Some(Value::Int(stream)) = marker_field(&request, "TcpReadAll", "stream") {
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        scheduler.tasks[index].blocked = Blocked::Io(IoOp::ReadAll {
            stream,
            buf: Vec::new(),
        });
        advance_io_task(scheduler, index);
        return Ok(());
    }

    if let Some(Value::Int(stream)) = marker_field(&request, "TcpWrite", "stream") {
        if let Some(data_val) = marker_field(&request, "TcpWrite", "data") {
            let data = match data_val {
                Value::Str(s) => s.as_str().as_bytes().to_vec(),
                Value::Bytes(b) => (*b).clone(),
                _ => {
                    return Err("aio.tcp_write expects (stream: int, data: string or bytes)".into())
                }
            };
            let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
            scheduler.tasks[index].blocked = Blocked::Io(IoOp::Write {
                stream,
                data,
                offset: 0,
            });
            advance_io_task(scheduler, index);
            return Ok(());
        }
    }

    if let Some(Value::Int(channel)) = marker_field(&request, "ChanSend", "channel") {
        let value = marker_field(&request, "ChanSend", "value").unwrap_or(Value::Nil);
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        match scheduler.channels.get_mut(&channel) {
            None => {
                scheduler.tasks[index].resume_err =
                    Some(error_value(&format!("ValueError: unknown channel {}", channel)));
                scheduler.tasks[index].blocked = Blocked::Ready;
            }
            Some(ch) if ch.closed => {
                scheduler.tasks[index].resume_err =
                    Some(error_value("ValueError: send on closed channel"));
                scheduler.tasks[index].blocked = Blocked::Ready;
            }
            Some(ch) if ch.queue.len() < ch.capacity => {
                ch.queue.push_back(value);
                scheduler.tasks[index].send = Value::Nil;
                scheduler.tasks[index].blocked = Blocked::Ready;
            }
            Some(_) => {
                scheduler.tasks[index].blocked = Blocked::ChanSend { channel, value };
            }
        }
        return Ok(());
    }

    if let Some(Value::Int(channel)) = marker_field(&request, "ChanRecv", "channel") {
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        match scheduler.channels.get_mut(&channel) {
            None => {
                scheduler.tasks[index].resume_err =
                    Some(error_value(&format!("ValueError: unknown channel {}", channel)));
                scheduler.tasks[index].blocked = Blocked::Ready;
            }
            Some(ch) => {
                if let Some(item) = ch.queue.pop_front() {
                    scheduler.tasks[index].send = item;
                    scheduler.tasks[index].blocked = Blocked::Ready;
                } else if ch.closed {
                    scheduler.tasks[index].send = Value::Nil;
                    scheduler.tasks[index].blocked = Blocked::Ready;
                } else {
                    scheduler.tasks[index].blocked = Blocked::ChanRecv { channel };
                }
            }
        }
        return Ok(());
    }

    Err(format!(
        "cannot await {} — await a coroutine, aio.sleep(), aio.spawn(), or aio.gather()",
        type_name(&request)
    ))
}

pub static SLEEP: NativeVmDef = NativeVmDef {
    name: "sleep",
    params: &["seconds"],
    func: |_vm, args| {
        let seconds = match &args[0] {
            Value::Int(n) => *n as f64,
            Value::Float(f) => *f,
            Value::Nil => 0.0,
            other => {
                return Err(format!(
                    "aio.sleep() requires a number of seconds, got {}",
                    type_name(other)
                ))
            }
        };
        // A marker, not a wait: nothing sleeps until the loop sees this come back
        // through an `await`. `aio.sleep(0)` is therefore "let others run".
        Ok(marker("Sleep", "seconds", Value::Float(seconds)))
    },
};

pub static SPAWN: NativeVmDef = NativeVmDef {
    name: "spawn",
    params: &["coroutine"],
    func: |vm, args| {
        let Value::Coroutine(state) = &args[0] else {
            return Err(format!(
                "aio.spawn() requires a coroutine, got {}",
                type_name(&args[0])
            ));
        };
        let state = state.clone();
        let Some(scheduler) = vm.scheduler.as_mut() else {
            return Err(
                "aio.spawn() needs a running loop; call it from inside aio.run()".to_string(),
            );
        };
        // Starts immediately in the sense that matters: it is runnable from now
        // on, and the loop will pick it up the next time the caller awaits.
        let id = scheduler.add(state);
        Ok(marker("Task", "id", Value::Int(id as i64)))
    },
};

pub static GATHER: NativeVmDef = NativeVmDef {
    name: "gather",
    params: &["*awaitables"],
    func: |vm, args| {
        let Value::Tuple(items) = &args[0] else {
            return Err("aio.gather() expected its arguments as a tuple".to_string());
        };
        let items = items.clone();
        if vm.scheduler.is_none() {
            return Err(
                "aio.gather() needs a running loop; call it from inside aio.run()".to_string(),
            );
        }
        let mut ids = Vec::with_capacity(items.len());
        for item in items.iter() {
            // Accepts a coroutine or an already-spawned task, so
            // `gather(f(), spawn(g()))` works.
            let id = match item {
                Value::Coroutine(state) => {
                    let state = state.clone();
                    vm.scheduler.as_mut().expect("checked above").add(state)
                }
                other => match marker_field(other, "Task", "id") {
                    Some(Value::Int(id)) => id as usize,
                    _ => {
                        return Err(format!(
                            "aio.gather() takes coroutines or spawned tasks, got {}",
                            type_name(other)
                        ))
                    }
                },
            };
            ids.push(Value::Int(id as i64));
        }
        Ok(marker("Gather", "ids", Value::new_list(ids)))
    },
};

pub static TCP_LISTEN: NativeVmDef = NativeVmDef {
    name: "tcp_listen",
    params: &["*args"],
    func: |vm, args| {
        vm.isolate
            .sandbox
            .require(Capability::Network, "aio.tcp_listen")?;
        let Value::Tuple(items) = &args[0] else {
            return Err("aio.tcp_listen() expected arguments as tuple".to_string());
        };
        let (host, port_i64) = match &items[..] {
            [Value::Int(p)] => ("127.0.0.1".to_string(), *p),
            [Value::Int(p), Value::Str(h)] => (h.as_str().to_string(), *p),
            [Value::Str(h), Value::Int(p)] => (h.as_str().to_string(), *p),
            _ => {
                return Err(
                    "aio.tcp_listen() expects (port: int, [host: string]) or (host: string, port: int)"
                        .to_string(),
                )
            }
        };
        let port = u16::try_from(port_i64)
            .map_err(|_| format!("aio.tcp_listen(): invalid port {}", port_i64))?;
        let Some(scheduler) = vm.scheduler.as_mut() else {
            return Err(
                "aio.tcp_listen() needs a running loop; call it from inside aio.run()".to_string(),
            );
        };
        let listener = TcpListener::bind(format!("{}:{}", host, port))
            .map_err(|e| format!("aio.tcp_listen on {}:{}: {}", host, port, e))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("aio.tcp_listen set_nonblocking: {}", e))?;
        let id = scheduler.alloc_handle();
        scheduler.listeners.insert(id, listener);
        Ok(Value::Int(id))
    },
};

pub static TCP_ACCEPT: NativeVmDef = NativeVmDef {
    name: "tcp_accept",
    params: &["listener"],
    func: |vm, args| {
        vm.isolate
            .sandbox
            .require(Capability::Network, "aio.tcp_accept")?;
        let Value::Int(id) = args[0] else {
            return Err("aio.tcp_accept() requires a handle from aio.tcp_listen()".to_string());
        };
        if vm.scheduler.is_none() {
            return Err(
                "aio.tcp_accept() needs a running loop; call it from inside aio.run()".to_string(),
            );
        }
        Ok(marker("TcpAccept", "listener", Value::Int(id)))
    },
};

pub static TCP_CONNECT: NativeVmDef = NativeVmDef {
    name: "tcp_connect",
    params: &["host", "port"],
    func: |vm, args| {
        vm.isolate
            .sandbox
            .require(Capability::Network, "aio.tcp_connect")?;
        let (Value::Str(host), Value::Int(port)) = (&args[0], &args[1]) else {
            return Err("aio.tcp_connect() expects (host: string, port: int)".to_string());
        };
        if vm.scheduler.is_none() {
            return Err(
                "aio.tcp_connect() needs a running loop; call it from inside aio.run()"
                    .to_string(),
            );
        }
        let mut fields = crate::instructions::FieldMap::default();
        fields.insert(Key::from("host"), Value::Str(host.clone()));
        fields.insert(Key::from("port"), Value::Int(*port));
        Ok(Value::new_object("TcpConnect".to_string(), fields))
    },
};

pub static TCP_READ: NativeVmDef = NativeVmDef {
    name: "tcp_read",
    params: &["stream", "size"],
    func: |vm, args| {
        vm.isolate
            .sandbox
            .require(Capability::Network, "aio.tcp_read")?;
        let (Value::Int(stream), Value::Int(size)) = (&args[0], &args[1]) else {
            return Err("aio.tcp_read() expects (stream: int, size: int)".to_string());
        };
        if vm.scheduler.is_none() {
            return Err(
                "aio.tcp_read() needs a running loop; call it from inside aio.run()".to_string(),
            );
        }
        let mut fields = crate::instructions::FieldMap::default();
        fields.insert(Key::from("stream"), Value::Int(*stream));
        fields.insert(Key::from("size"), Value::Int(*size));
        Ok(Value::new_object("TcpRead".to_string(), fields))
    },
};

pub static TCP_READ_ALL: NativeVmDef = NativeVmDef {
    name: "tcp_read_all",
    params: &["stream"],
    func: |vm, args| {
        vm.isolate
            .sandbox
            .require(Capability::Network, "aio.tcp_read_all")?;
        let Value::Int(stream) = args[0] else {
            return Err("aio.tcp_read_all() expects (stream: int)".to_string());
        };
        if vm.scheduler.is_none() {
            return Err(
                "aio.tcp_read_all() needs a running loop; call it from inside aio.run()"
                    .to_string(),
            );
        }
        Ok(marker("TcpReadAll", "stream", Value::Int(stream)))
    },
};

pub static TCP_WRITE: NativeVmDef = NativeVmDef {
    name: "tcp_write",
    params: &["stream", "data"],
    func: |vm, args| {
        vm.isolate
            .sandbox
            .require(Capability::Network, "aio.tcp_write")?;
        let Value::Int(stream) = args[0] else {
            return Err("aio.tcp_write() expects (stream: int, data: string or bytes)".to_string());
        };
        if !matches!(args[1], Value::Str(_) | Value::Bytes(_)) {
            return Err("aio.tcp_write() expects (stream: int, data: string or bytes)".to_string());
        }
        if vm.scheduler.is_none() {
            return Err(
                "aio.tcp_write() needs a running loop; call it from inside aio.run()".to_string(),
            );
        }
        let mut fields = crate::instructions::FieldMap::default();
        fields.insert(Key::from("stream"), Value::Int(stream));
        fields.insert(Key::from("data"), args[1].clone());
        Ok(Value::new_object("TcpWrite".to_string(), fields))
    },
};

pub static TCP_CLOSE: NativeVmDef = NativeVmDef {
    name: "tcp_close",
    params: &["handle"],
    func: |vm, args| {
        vm.isolate
            .sandbox
            .require(Capability::Network, "aio.tcp_close")?;
        let Value::Int(id) = args[0] else {
            return Err("aio.tcp_close() expects (handle: int)".to_string());
        };
        let Some(scheduler) = vm.scheduler.as_mut() else {
            return Err(
                "aio.tcp_close() needs a running loop; call it from inside aio.run()".to_string(),
            );
        };
        let closed = scheduler.streams.remove(&id).is_some()
            || scheduler.listeners.remove(&id).is_some();
        Ok(Value::Bool(closed))
    },
};

pub static LOCAL_ADDRESS: NativeVmDef = NativeVmDef {
    name: "local_address",
    params: &["handle"],
    func: |vm, args| {
        vm.isolate
            .sandbox
            .require(Capability::Network, "aio.local_address")?;
        let Value::Int(id) = args[0] else {
            return Err("aio.local_address() expects (handle: int)".to_string());
        };
        let Some(scheduler) = vm.scheduler.as_ref() else {
            return Err(
                "aio.local_address() needs a running loop; call it from inside aio.run()"
                    .to_string(),
            );
        };
        let addr = scheduler
            .listeners
            .get(&id)
            .and_then(|l| l.local_addr().ok())
            .or_else(|| scheduler.streams.get(&id).and_then(|s| s.local_addr().ok()))
            .map(|a| a.to_string())
            .ok_or_else(|| format!("no such aio socket or listener: {}", id))?;
        Ok(Value::Str(crate::text::Text::from(addr)))
    },
};

// --- Non-blocking I/O & poll(2) event loop driver ---

/// Start a non-blocking TCP connect. Returns `(stream, already_connected)`.
fn start_nonblocking_connect(host: &str, port: u16) -> Result<(TcpStream, bool), String> {
    let addr = format!("{}:{}", host, port)
        .to_socket_addrs()
        .map_err(|e| format!("aio.tcp_connect: resolve {}:{}: {}", host, port, e))?
        .next()
        .ok_or_else(|| format!("aio.tcp_connect: no addresses for {}:{}", host, port))?;

    #[cfg(unix)]
    {
        connect_unix_nonblocking(host, port, addr)
    }
    #[cfg(not(unix))]
    {
        let stream = TcpStream::connect(addr)
            .map_err(|e| format!("aio.tcp_connect({}:{}): {}", host, port, e))?;
        stream
            .set_nonblocking(true)
            .map_err(|e| format!("aio.tcp_connect set_nonblocking: {}", e))?;
        Ok((stream, true))
    }
}

#[cfg(unix)]
fn connect_unix_nonblocking(
    host: &str,
    port: u16,
    addr: SocketAddr,
) -> Result<(TcpStream, bool), String> {
    let domain = match addr {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    // SAFETY: valid address family and SOCK_STREAM type.
    let fd = unsafe { libc::socket(domain, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(format!(
            "aio.tcp_connect socket({}:{}): {}",
            host,
            port,
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `fd` is a newly created owned socket descriptor.
    let stream = unsafe { TcpStream::from_raw_fd(fd) };
    stream
        .set_nonblocking(true)
        .map_err(|e| format!("aio.tcp_connect set_nonblocking: {}", e))?;

    let ret = match addr {
        SocketAddr::V4(v4) => {
            // SAFETY: zeroed POD struct populated with valid AF_INET fields.
            let mut sa: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            sa.sin_family = libc::AF_INET as libc::sa_family_t;
            sa.sin_port = v4.port().to_be();
            sa.sin_addr = libc::in_addr {
                s_addr: u32::from_ne_bytes(v4.ip().octets()),
            };
            // SAFETY: `sa` lives for the call and matches `size_of::<sockaddr_in>()`.
            unsafe {
                libc::connect(
                    stream.as_raw_fd(),
                    (&sa as *const libc::sockaddr_in).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            }
        }
        SocketAddr::V6(v6) => {
            // SAFETY: zeroed POD struct populated with valid AF_INET6 fields.
            let mut sa: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
            sa.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            sa.sin6_port = v6.port().to_be();
            sa.sin6_flowinfo = v6.flowinfo();
            sa.sin6_addr = libc::in6_addr {
                s6_addr: v6.ip().octets(),
            };
            sa.sin6_scope_id = v6.scope_id();
            // SAFETY: `sa` lives for the call and matches `size_of::<sockaddr_in6>()`.
            unsafe {
                libc::connect(
                    stream.as_raw_fd(),
                    (&sa as *const libc::sockaddr_in6).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            }
        }
    };

    if ret == 0 {
        return Ok((stream, true));
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EINPROGRESS) || err.kind() == ErrorKind::WouldBlock {
        Ok((stream, false))
    } else {
        Err(format!("aio.tcp_connect({}:{}): {}", host, port, err))
    }
}

#[cfg(unix)]
fn check_socket_error(stream: &TcpStream) -> Result<(), String> {
    let mut so_err: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `so_err` and `len` point to valid initialized stack storage.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            (&mut so_err as *mut libc::c_int).cast::<libc::c_void>(),
            &mut len,
        )
    };
    if rc < 0 {
        return Err(format!(
            "aio.tcp_connect getsockopt: {}",
            std::io::Error::last_os_error()
        ));
    }
    if so_err != 0 {
        return Err(format!(
            "aio.tcp_connect: {}",
            std::io::Error::from_raw_os_error(so_err)
        ));
    }
    Ok(())
}

/// Complete or error one suspended `IoOp`, or put it back if still `WouldBlock`.
fn advance_io_task(scheduler: &mut Scheduler, index: usize) {
    let Blocked::Io(mut op) = std::mem::replace(&mut scheduler.tasks[index].blocked, Blocked::Ready)
    else {
        return;
    };

    let outcome: Option<Result<Value, String>> = match &mut op {
        IoOp::Accept { listener } => match scheduler.listeners.get(listener) {
            None => Some(Err(format!("no such aio listener: {}", listener))),
            Some(l) => match l.accept() {
                Ok((stream, _)) => match stream.set_nonblocking(true) {
                    Ok(()) => {
                        let id = scheduler.alloc_handle();
                        scheduler.streams.insert(id, stream);
                        Some(Ok(Value::Int(id)))
                    }
                    Err(e) => Some(Err(format!("aio.tcp_accept set_nonblocking: {}", e))),
                },
                Err(e) if e.kind() == ErrorKind::WouldBlock => None,
                Err(e) => Some(Err(format!("aio.tcp_accept: {}", e))),
            },
        },
        IoOp::Connect { stream } => {
            #[cfg(unix)]
            match check_socket_error(stream) {
                Ok(()) => {
                    if let IoOp::Connect { stream } = op {
                        let id = scheduler.alloc_handle();
                        scheduler.streams.insert(id, stream);
                        scheduler.tasks[index].send = Value::Int(id);
                    }
                    return;
                }
                Err(e) => Some(Err(e)),
            }
            #[cfg(not(unix))]
            {
                let _ = stream;
                Some(Err("aio.tcp_connect unexpected non-unix wait".to_string()))
            }
        }
        IoOp::Read { stream, max_bytes } => {
            if *max_bytes == 0 {
                Some(Ok(Value::Bytes(Rc::new(Vec::new()))))
            } else {
                match scheduler.streams.get_mut(stream) {
                    None => Some(Err(format!("no such aio socket: {}", stream))),
                    Some(s) => {
                        let mut buf = vec![0u8; *max_bytes];
                        match s.read(&mut buf) {
                            Ok(n) => {
                                buf.truncate(n);
                                Some(Ok(Value::Bytes(Rc::new(buf))))
                            }
                            Err(e) if e.kind() == ErrorKind::WouldBlock => None,
                            Err(e) => Some(Err(format!("aio.tcp_read: {}", e))),
                        }
                    }
                }
            }
        }
        IoOp::ReadAll { stream, buf } => match scheduler.streams.get_mut(stream) {
            None => Some(Err(format!("no such aio socket: {}", stream))),
            Some(s) => {
                let mut chunk = [0u8; 4096];
                loop {
                    match s.read(&mut chunk) {
                        Ok(0) => break Some(Ok(Value::Bytes(Rc::new(std::mem::take(buf))))),
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break None,
                        Err(e) => break Some(Err(format!("aio.tcp_read_all: {}", e))),
                    }
                }
            }
        },
        IoOp::Write {
            stream,
            data,
            offset,
        } => match scheduler.streams.get_mut(stream) {
            None => Some(Err(format!("no such aio socket: {}", stream))),
            Some(s) => loop {
                if *offset >= data.len() {
                    break Some(Ok(Value::Int(data.len() as i64)));
                }
                match s.write(&data[*offset..]) {
                    Ok(0) => break Some(Err("aio.tcp_write: connection closed".to_string())),
                    Ok(n) => *offset += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break None,
                    Err(e) => break Some(Err(format!("aio.tcp_write: {}", e))),
                }
            },
        },
    };

    match outcome {
        Some(Ok(val)) => {
            scheduler.tasks[index].send = val;
            scheduler.tasks[index].blocked = Blocked::Ready;
        }
        Some(Err(msg)) => {
            scheduler.tasks[index].resume_err = Some(error_value(&msg));
            scheduler.tasks[index].blocked = Blocked::Ready;
        }
        None => {
            scheduler.tasks[index].blocked = Blocked::Io(op);
        }
    }
}

/// Poll pending `IoOp` descriptors using OS `poll(2)` on Unix (or retry loop elsewhere).
fn poll_io(vm: &mut VM, timeout: Option<Duration>) -> Result<(), String> {
    #[cfg(unix)]
    {
        struct Entry {
            task_idx: usize,
            fd: RawFd,
            events: libc::c_short,
        }

        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        let mut entries = Vec::new();
        let mut invalid = Vec::new();

        for (idx, task) in scheduler.tasks.iter().enumerate() {
            if task.result.is_some() {
                continue;
            }
            let Blocked::Io(op) = &task.blocked else {
                continue;
            };
            match op {
                IoOp::Accept { listener } => match scheduler.listeners.get(listener) {
                    Some(l) => entries.push(Entry {
                        task_idx: idx,
                        fd: l.as_raw_fd(),
                        events: libc::POLLIN,
                    }),
                    None => invalid.push(idx),
                },
                IoOp::Connect { stream } => entries.push(Entry {
                    task_idx: idx,
                    fd: stream.as_raw_fd(),
                    events: libc::POLLOUT,
                }),
                IoOp::Read { stream, .. } | IoOp::ReadAll { stream, .. } => {
                    match scheduler.streams.get(stream) {
                        Some(s) => entries.push(Entry {
                            task_idx: idx,
                            fd: s.as_raw_fd(),
                            events: libc::POLLIN,
                        }),
                        None => invalid.push(idx),
                    }
                }
                IoOp::Write { stream, .. } => match scheduler.streams.get(stream) {
                    Some(s) => entries.push(Entry {
                        task_idx: idx,
                        fd: s.as_raw_fd(),
                        events: libc::POLLOUT,
                    }),
                    None => invalid.push(idx),
                },
            }
        }

        for idx in invalid {
            advance_io_task(scheduler, idx);
        }

        if entries.is_empty() {
            if let Some(wait) = timeout {
                if !wait.is_zero() {
                    crate::clock::sleep(wait);
                }
            }
            return Ok(());
        }

        let mut pollfds: Vec<libc::pollfd> = entries
            .iter()
            .map(|e| libc::pollfd {
                fd: e.fd,
                events: e.events,
                revents: 0,
            })
            .collect();

        let timeout_ms: libc::c_int = match timeout {
            None => -1,
            Some(d) if d.is_zero() => 0,
            Some(d) => {
                let ms = d.as_millis();
                if ms == 0 {
                    1
                } else {
                    ms.min(libc::c_int::MAX as u128) as libc::c_int
                }
            }
        };

        // SAFETY: `pollfds` is a valid contiguous buffer of `pollfds.len()` structs.
        let ready_count = unsafe {
            libc::poll(
                pollfds.as_mut_ptr(),
                pollfds.len() as libc::nfds_t,
                timeout_ms,
            )
        };
        if ready_count < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(format!("aio poll failed: {}", err));
        }

        for (entry, pfd) in entries.iter().zip(pollfds.iter()) {
            if pfd.revents != 0 {
                advance_io_task(scheduler, entry.task_idx);
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let scheduler = vm.scheduler.as_mut().expect("set by aio.run");
        let io_tasks: Vec<usize> = scheduler
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.result.is_none() && matches!(t.blocked, Blocked::Io(_)))
            .map(|(i, _)| i)
            .collect();
        for idx in io_tasks {
            advance_io_task(scheduler, idx);
        }
        if !scheduler.has_pending_io() {
            return Ok(());
        }
        if let Some(wait) = timeout {
            let step = wait.min(Duration::from_millis(5));
            if !step.is_zero() {
                crate::clock::sleep(step);
            }
        } else {
            crate::clock::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

/// Check whether a value is an `aio.channel` object.
pub fn is_channel(v: &Value) -> bool {
    matches!(v, Value::Object(name, _) if &**name == "Channel")
}

/// Resolve methods (`send`, `recv`, `close`) on a `Channel` object.
pub fn channel_method_for(name: &str) -> Option<&'static NativeVmDef> {
    Some(match name {
        "send" => &CHAN_SEND,
        "recv" => &CHAN_RECV,
        "close" => &CHAN_CLOSE,
        _ => return None,
    })
}

fn channel_id(val: &Value) -> Result<i64, String> {
    match val {
        Value::Int(id) => Ok(*id),
        other => match marker_field(other, "Channel", "id") {
            Some(Value::Int(id)) => Ok(id),
            _ => Err(format!(
                "expected an aio channel handle, got {}",
                type_name(other)
            )),
        },
    }
}

pub static CHANNEL: NativeVmDef = NativeVmDef {
    name: "channel",
    params: &["capacity"],
    func: |vm, args| {
        let capacity = match &args[0] {
            Value::Nil => usize::MAX,
            Value::Int(n) if *n == 0 => usize::MAX,
            Value::Int(n) if *n > 0 => *n as usize,
            Value::Int(n) => {
                return Err(format!("aio.channel() capacity cannot be negative ({n})"))
            }
            other => {
                return Err(format!(
                    "aio.channel() capacity must be int or nil, got {}",
                    type_name(other)
                ))
            }
        };
        let Some(scheduler) = vm.scheduler.as_mut() else {
            return Err(
                "aio.channel() needs a running loop; call it from inside aio.run()".to_string(),
            );
        };
        let id = scheduler.alloc_handle();
        scheduler.channels.insert(
            id,
            ChannelState {
                capacity,
                queue: VecDeque::new(),
                closed: false,
            },
        );
        Ok(marker("Channel", "id", Value::Int(id)))
    },
};

pub static CHAN_SEND: NativeVmDef = NativeVmDef {
    name: "send",
    params: &["channel", "value"],
    func: |vm, args| {
        let id = channel_id(&args[0])?;
        if vm.scheduler.is_none() {
            return Err(
                "channel.send() needs a running loop; call it from inside aio.run()".to_string(),
            );
        }
        let mut fields = crate::instructions::FieldMap::default();
        fields.insert(Key::from("channel"), Value::Int(id));
        fields.insert(Key::from("value"), args[1].clone());
        Ok(Value::new_object("ChanSend".to_string(), fields))
    },
};

pub static CHAN_RECV: NativeVmDef = NativeVmDef {
    name: "recv",
    params: &["channel"],
    func: |vm, args| {
        let id = channel_id(&args[0])?;
        if vm.scheduler.is_none() {
            return Err(
                "channel.recv() needs a running loop; call it from inside aio.run()".to_string(),
            );
        }
        Ok(marker("ChanRecv", "channel", Value::Int(id)))
    },
};

pub static CHAN_CLOSE: NativeVmDef = NativeVmDef {
    name: "close",
    params: &["channel"],
    func: |vm, args| {
        let id = channel_id(&args[0])?;
        let Some(scheduler) = vm.scheduler.as_mut() else {
            return Err(
                "channel.close() needs a running loop; call it from inside aio.run()".to_string(),
            );
        };
        match scheduler.channels.get_mut(&id) {
            Some(ch) => {
                ch.closed = true;
                Ok(Value::Nil)
            }
            None => Err(format!("ValueError: unknown channel {}", id)),
        }
    },
};

/// The module's contents, as `load_module` expects them.
pub fn load() -> Value {
    let mut dict = crate::instructions::FieldMap::default();
    for def in [
        &RUN,
        &SLEEP,
        &SPAWN,
        &GATHER,
        &CHANNEL,
        &TCP_LISTEN,
        &TCP_ACCEPT,
        &TCP_CONNECT,
        &TCP_READ,
        &TCP_READ_ALL,
        &TCP_WRITE,
        &TCP_CLOSE,
        &LOCAL_ADDRESS,
    ] {
        dict.insert(Key::from(def.name), Value::NativeVm(def, None));
    }
    dict.insert(Key::from("chan_send"), Value::NativeVm(&CHAN_SEND, None));
    dict.insert(Key::from("chan_recv"), Value::NativeVm(&CHAN_RECV, None));
    dict.insert(Key::from("chan_close"), Value::NativeVm(&CHAN_CLOSE, None));
    Value::new_dict(dict)
}
