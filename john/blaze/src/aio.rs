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
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::instructions::{GenState, Key, NativeVmDef, Value};
use crate::vm::{type_name, Resume, VM};

/// Why a task cannot run right now.
enum Blocked {
    /// Nothing is stopping it.
    Ready,
    /// Waiting for a deadline.
    Until(Instant),
    /// Waiting for other tasks to finish. The values they return are what this
    /// task is resumed with.
    OnTasks(Vec<usize>),
}

struct Task {
    state: Rc<RefCell<GenState>>,
    /// The value its suspended `await` evaluates to when it next runs.
    send: Value,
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
}

impl Scheduler {
    /// Every value the loop holds, for the collector. A task awaiting another is
    /// a suspended coroutine held by nothing but this list, and a finished task's
    /// result waits here until someone awaits it.
    pub(crate) fn for_each_value(&self, visit: &mut dyn FnMut(&Value)) {
        for task in &self.tasks {
            visit(&Value::Coroutine(task.state.clone()));
            visit(&task.send);
            if let Some(Ok(value) | Err(value)) = &task.result {
                visit(value);
            }
        }
    }

    fn add(&mut self, state: Rc<RefCell<GenState>>) -> usize {
        self.tasks.push(Task {
            state,
            send: Value::Nil,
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
        }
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
            // Nothing can run. Either time will fix it, or nothing will.
            let deadline = vm
                .scheduler
                .as_ref()
                .expect("set by aio.run")
                .next_deadline();
            match deadline {
                Some(at) => {
                    let wait = at.saturating_duration_since(Instant::now());
                    vm.isolate.sandbox.sleep_allowed(wait.as_secs_f64())?;
                    std::thread::sleep(wait);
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
        let task = &mut scheduler.tasks[index];
        // Collect what the tasks it waited for returned. Done here, at the moment
        // of resumption, because a task may have finished after this one blocked.
        let waiting_for = match &task.blocked {
            Blocked::OnTasks(ids) => Some((ids.clone(), task.wants_list)),
            _ => None,
        };
        let state = task.state.clone();
        let pending = std::mem::replace(&mut task.send, Value::Nil);
        task.blocked = Blocked::Ready;

        let mut failure = None;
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
        for item in items.iter().cloned() {
            // Accepts a coroutine or an already-spawned task, so
            // `gather(f(), spawn(g()))` works.
            let id = match &item {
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

/// The module's contents, as `load_module` expects them.
pub fn load() -> Value {
    let mut dict = crate::instructions::FieldMap::default();
    for def in [&RUN, &SLEEP, &SPAWN, &GATHER] {
        dict.insert(Key::from(def.name), Value::NativeVm(def, None));
    }
    Value::new_dict(dict)
}
