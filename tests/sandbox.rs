//! The sandbox: what an embedded engine may touch, and how much it may use.
//! Each test is a hole that, left open, would let a script escape its host's
//! control.

use blaze::embed::{Capability, Engine, Limits, Stage};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn denied(engine: &mut Engine, source: &str) -> String {
    let err = engine.run(source).unwrap_err();
    assert_eq!(err.kind, "PermissionError", "{}: {:?}", source, err);
    err.message
}

#[test]
fn every_route_to_the_outside_is_closed_by_default() {
    let mut engine = Engine::new();
    for source in [
        "open(\"x.txt\")",
        "import fs",
        "import sqlite",
        "import net",
        "import process",
        "import ffi",
        "import thread",
        "import lang",
        "import sys\nsys.getenv(\"HOME\")",
        "import sys\nsys.setenv(\"X\", \"1\")",
        "import sys\nsys.environ()",
        "import sys\nsys.cwd()",
        "import sys\nsys.read_line()",
        "import sys\nsys.read_bytes(1)",
        "input()",
    ] {
        let message = denied(&mut engine, source);
        assert!(message.contains("capability"), "{}: {}", source, message);
    }
    // What needs nothing keeps working: computing, and the pure library.
    engine
        .run("import json\nimport math\nimport collections\nimport dataclasses\nx = json.dumps([math.sqrt(4)])")
        .unwrap();
}

#[test]
fn a_granted_capability_opens_exactly_its_own_routes() {
    let path = std::env::temp_dir().join(format!("blaze_sandbox_{}.txt", std::process::id()));
    let mut engine = Engine::with_capabilities(&[Capability::Files]);
    engine.set("path", path.to_string_lossy().to_string()).unwrap();
    engine.run("with open(path, \"w\") as f { f.write(\"ok\") }\nimport fs\nback = fs.read_file(path)").unwrap();
    assert_eq!(engine.eval("back").unwrap(), blaze::embed::Value::from("ok"));
    // Files does not imply anything else.
    denied(&mut engine, "import net");
    denied(&mut engine, "import sys\nsys.getenv(\"HOME\")");
    let _ = std::fs::remove_file(&path);

    let mut later = Engine::new();
    denied(&mut later, "import process");
    later.grant(Capability::Processes);
    later.run("import process").unwrap();
}

#[test]
fn importing_a_module_from_disk_is_reading_a_file() {
    let dir = std::env::temp_dir().join(format!("blaze_sandbox_import_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("helper.bl"), "def f() { return 1 }\n").unwrap();
    // The script "lives" in that directory, so `import helper` looks there.
    let mut engine = Engine::new();
    engine.set_file_name(&dir.join("main.bl").to_string_lossy());
    let message = denied(&mut engine, "import helper");
    assert!(message.contains("helper"), "{}", message);

    let mut trusted = Engine::with_capabilities(&[Capability::Files]);
    trusted.set_file_name(&dir.join("main.bl").to_string_lossy());
    trusted.run("import helper\nr = helper.f()").unwrap();
    assert_eq!(trusted.eval("r").unwrap(), blaze::embed::Value::Int(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sys_exit_never_exits_the_host() {
    let mut engine = Engine::new();
    let err = engine.run("import sys\nsys.exit(3)").unwrap_err();
    assert_eq!((err.kind.as_str(), err.message.as_str()), ("SystemExit", "3"));
    // Still here, and still usable.
    assert_eq!(engine.eval("1 + 1").unwrap(), blaze::embed::Value::Int(2));
}

#[test]
fn output_can_be_captured() {
    let captured = Rc::new(RefCell::new(String::new()));
    let sink = Rc::clone(&captured);
    let mut engine = Engine::new();
    engine.set_output(move |text| sink.borrow_mut().push_str(text));
    engine.run("print(\"a\", 1)\nimport sys\nsys.write(\"b\")\nsys.write(b\"c\")\nprint(\"d\", end=\"\")").unwrap();
    assert_eq!(*captured.borrow(), "a 1\nbcd");
}

#[test]
fn input_can_come_from_the_host() {
    let lines = Rc::new(RefCell::new(vec!["Ada\n".to_string(), "7".to_string()].into_iter()));
    let captured = Rc::new(RefCell::new(String::new()));
    let sink = Rc::clone(&captured);
    let mut engine = Engine::with_capabilities(&[Capability::Stdin]);
    engine.set_output(move |text| sink.borrow_mut().push_str(text));
    let source = Rc::clone(&lines);
    engine.set_input(move || source.borrow_mut().next());
    // The prompt goes to the output, the line ending is dropped, and running
    // out of lines is EOFError, as at a terminal.
    engine
        .run("n = input(\"name? \")\nk = int(input())\nprint(n, k * 2)\ntry { input() } catch e (EOFError) { print(\"eof\") }")
        .unwrap();
    assert_eq!(*captured.borrow(), "name? Ada 14\neof\n");
}

#[test]
fn host_input_still_needs_the_stdin_capability() {
    let mut engine = Engine::new();
    engine.set_input(|| Some("x".to_string()));
    let err = engine.run("input()").unwrap_err();
    assert_eq!(err.kind, "PermissionError");
}

/// A limit must stop the run whatever the script does to resist it.
fn assert_aborts(engine: &mut Engine, source: &str, kind: &str) {
    let started = Instant::now();
    let err = engine.run(source).unwrap_err();
    assert_eq!((err.stage, err.kind.as_str()), (Stage::Runtime, kind), "{}: {:?}", source, err);
    assert!(started.elapsed() < Duration::from_secs(10), "{} took {:?}", source, started.elapsed());
    // The engine survives, and the limit applies afresh to the next run.
    assert_eq!(engine.eval("40 + 2").unwrap(), blaze::embed::Value::Int(42));
}

#[test]
fn a_time_limit_cannot_be_caught_or_slept_past() {
    let mut engine = Engine::new();
    engine.set_limits(Limits { time: Some(Duration::from_millis(100)), ..Limits::default() });
    assert_aborts(&mut engine, "while true { }", "TimeoutError");
    // Not by a catch-all, not by a finally that loops, not by a typed catch.
    assert_aborts(&mut engine, "while true { try { while true { } } catch e { } }", "TimeoutError");
    assert_aborts(
        &mut engine,
        "while true { try { while true { } } finally { while true { } } }",
        "TimeoutError",
    );
    assert_aborts(&mut engine, "try { while true { } } catch e (TimeoutError) { x = 1 }", "TimeoutError");
    assert!(engine.get("x").unwrap().is_none(), "the catch clause ran");
    // Nor from inside a callback a builtin is running.
    assert_aborts(&mut engine, "def spin(v) { while true { } }\nsorted([1, 2], key=spin)", "TimeoutError");
    // A sleep cannot outlast the limit.
    assert_aborts(&mut engine, "import time\ntime.sleep(60)", "TimeoutError");
    assert_aborts(
        &mut engine,
        "import aio\nasync def nap() { await aio.sleep(60) }\naio.run(nap())",
        "TimeoutError",
    );
}

#[test]
fn step_depth_and_heap_limits_hold() {
    let mut steps = Engine::new();
    steps.set_limits(Limits { steps: Some(100_000), ..Limits::default() });
    steps.run("total = 0\nfor i in range(1000) { total += i }").unwrap();
    assert_aborts(&mut steps, "for i in range(10_000_000) { }", "TimeoutError");

    let mut depth = Engine::new();
    depth.set_limits(Limits { depth: Some(200), ..Limits::default() });
    depth.run("def f(n) { return 0 if n == 0 else 1 + f(n - 1) }\nok = f(50)").unwrap();
    assert_aborts(&mut depth, "def g(n) { return g(n + 1) }\ng(0)", "RecursionError");

    let mut heap = Engine::new();
    heap.set_limits(Limits { heap_objects: Some(10_000), ..Limits::default() });
    // Garbage does not count: only what is still reachable.
    heap.run("for i in range(100_000) { x = [i] }").unwrap();
    assert_aborts(&mut heap, "keep = []\nwhile true { keep.append([1]) }", "MemoryError");
}

#[test]
fn the_host_can_interrupt_a_run_from_another_thread() {
    let mut engine = Engine::new();
    let handle = engine.interrupt_handle();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        handle.interrupt();
    });
    assert_aborts(&mut engine, "while true { try { x = 1 } catch e { } }", "KeyboardInterrupt");
    stopper.join().unwrap();
    // An interrupt is spent once it has stopped a run.
    engine.run("for i in range(100_000) { }").unwrap();

    // Spent, so if a `catch` could see it the script would run on for ever:
    // here it lands inside a callback that `sorted` is running, below a
    // catch-all that would otherwise take it.
    let handle = engine.interrupt_handle();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        handle.interrupt();
    });
    assert_aborts(
        &mut engine,
        "def spin(v) { while true { } }
while true { try { sorted([1, 2], key=spin) } catch e { } }",
        "KeyboardInterrupt",
    );
    stopper.join().unwrap();
}

#[test]
fn a_denial_is_an_ordinary_error_the_script_may_handle() {
    // Unlike a limit, a refused capability is the script's to deal with: it
    // can fall back to something else.
    let mut engine = Engine::new();
    engine
        .run("try { import fs\nmode = \"disk\" } catch e (PermissionError) { mode = \"memory\" }")
        .unwrap();
    assert_eq!(engine.eval("mode").unwrap(), blaze::embed::Value::from("memory"));
}
