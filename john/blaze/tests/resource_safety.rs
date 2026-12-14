//! Regression tests for P0 resource safety limits across embedded, CLI, and
//! REPL execution modes.

use blaze::embed::{Capability, Engine, Limits, Stage, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const BLAZE: &str = env!("CARGO_BIN_EXE_blaze");

fn run_cli_script(code: &str) -> std::process::Output {
    let dir = std::env::temp_dir().join(format!(
        "blaze_rs_{}_{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("test.bl");
    std::fs::write(&file, code).unwrap();
    let out = Command::new(BLAZE)
        .args(["run", file.to_str().unwrap()])
        .output()
        .expect("failed to run blaze");
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn run_repl(input: &str) -> std::process::Output {
    let mut child = Command::new(BLAZE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn blaze REPL");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().expect("failed to wait for blaze REPL")
}

#[test]
fn embedded_default_recursion_limit_blocks_runaway_and_survives() {
    let mut engine = Engine::new();
    // Within default limit (1000) succeeds.
    engine
        .run("def sum_down(n) { return 0 if n == 0 else n + sum_down(n - 1) }\nok = sum_down(50)")
        .unwrap();
    assert_eq!(engine.get("ok").unwrap(), Some(Value::Int(1275)));

    // Infinite recursion fails safely with RecursionError.
    let err = engine.run("def inf() { return inf() }\ninf()").unwrap_err();
    assert_eq!((err.stage, err.kind.as_str()), (Stage::Runtime, "RecursionError"));

    // Engine remains usable after the error.
    assert_eq!(engine.eval("2 + 2").unwrap(), Value::Int(4));
}

#[test]
fn recursion_limit_is_checked_on_every_call_not_every_1024_instructions() {
    let mut engine = Engine::new();
    engine.set_limits(Limits {
        depth: Some(50),
        ..Limits::default()
    });
    // 40 frames is within limit.
    engine
        .run("def f(n) { return 0 if n == 0 else 1 + f(n - 1) }\nok = f(40)")
        .unwrap();
    assert_eq!(engine.get("ok").unwrap(), Some(Value::Int(40)));

    // 60 frames completes in well under 1024 instructions, yet must still be caught.
    let err = engine.run("f(60)").unwrap_err();
    assert_eq!(err.kind, "RecursionError");
    assert_eq!(engine.eval("10 + 5").unwrap(), Value::Int(15));
}

#[test]
fn recursion_and_memory_errors_are_catchable_and_vm_stays_valid() {
    let mut engine = Engine::new();
    engine
        .run(
            "def f() { return f() }\n\
             caught_rec = false\n\
             try { f() } catch e (RecursionError) { caught_rec = true }\n\
             caught_mem = false\n\
             try { x = [0] * 400000000 } catch e (MemoryError) { caught_mem = true }",
        )
        .unwrap();
    assert_eq!(engine.get("caught_rec").unwrap(), Some(Value::Bool(true)));
    assert_eq!(engine.get("caught_mem").unwrap(), Some(Value::Bool(true)));
}

#[test]
fn large_sequence_repetitions_fail_safely() {
    let mut engine = Engine::new();
    // Within limits succeeds.
    assert_eq!(engine.eval("[0] * 3").unwrap(), Value::List(vec![Value::Int(0); 3]));
    assert_eq!(engine.eval("\"ab\" * 2").unwrap(), Value::from("abab"));

    for expr in [
        "[0] * 400000000",
        "(0,) * 400000000",
        "\"a\" * 1000000000",
        "b\"a\" * 1000000000",
    ] {
        let err = engine.eval(expr).unwrap_err();
        assert_eq!(err.kind, "MemoryError", "{}: {:?}", expr, err);
    }
    assert_eq!(engine.eval("1 + 1").unwrap(), Value::Int(2));
}

#[test]
fn struct_pack_and_calcsize_reject_huge_formats_and_overflows() {
    let mut engine = Engine::new();
    engine.run("import struct").unwrap();

    // Normal usage still works.
    assert_eq!(engine.eval("struct.calcsize(\"4x i\")").unwrap(), Value::Int(8));
    assert_eq!(
        engine.eval("struct.pack(\"<2x B\", 7)").unwrap(),
        Value::Bytes(vec![0, 0, 7])
    );

    // Huge padding / buffers fail with MemoryError, not OOM.
    for expr in [
        "struct.pack(\"1000000000x\")",
        "struct.calcsize(\"1000000000x\")",
        "struct.calcsize(\"1000000000s\")",
        "struct.calcsize(\"1000000000i\")",
    ] {
        let err = engine.eval(expr).unwrap_err();
        assert_eq!(err.kind, "MemoryError", "{}: {:?}", expr, err);
    }

    // Integer overflow in repeat count fails with OverflowError, not Rust panic.
    let err = engine
        .eval("struct.calcsize(\"999999999999999999999x\")")
        .unwrap_err();
    assert_eq!(err.kind, "OverflowError", "{:?}", err);
    assert_eq!(engine.eval("3 * 3").unwrap(), Value::Int(9));
}

#[test]
fn bytearray_range_materialization_and_string_methods_are_bounded() {
    let mut engine = Engine::new();

    // Normal usage works, and lazy range iteration is still unbounded by collection cap.
    engine
        .run("b = bytearray(3)\nr = list(range(4))\nc = 0\nfor i in range(10000000) { if i == 5 { break }\n c += 1 }")
        .unwrap();
    assert_eq!(engine.get("c").unwrap(), Some(Value::Int(5)));

    for expr in [
        "bytearray(400000000)",
        "list(range(400000000))",
        "[*range(400000000)]",
        "\",\".join(range(400000000))",
        "\"a\".center(1000000000)",
        "\"a\".ljust(1000000000)",
        "\"a\".rjust(1000000000)",
        "\"1\".zfill(1000000000)",
        "\"\\t\".expandtabs(1000000000)",
    ] {
        let err = engine.eval(expr).unwrap_err();
        assert_eq!(err.kind, "MemoryError", "{}: {:?}", expr, err);
    }
}

#[test]
fn embedder_can_configure_stricter_limits() {
    let mut engine = Engine::new();
    engine.set_limits(Limits {
        max_collection_len: Some(10),
        max_string_bytes: Some(32),
        max_memory_bytes: Some(128),
        stack_depth: Some(64),
        ..Limits::default()
    });

    assert!(engine.eval("[1] * 10").is_err()); // 10 * 32B = 320B > 128B max_memory_bytes
    assert!(engine.eval("[1] * 3").is_ok());
    assert!(engine.eval("\"a\" * 33").is_err());
    assert!(engine.eval("\"a\" * 32").is_ok());
    assert!(engine.eval("\"a\" * 20 + \"b\" * 20").is_err());
}

#[test]
fn cli_and_repl_enforce_default_limits_and_repl_survives() {
    for (code, expected_err) in [
        ("def f() { return f() }\nf()\n", "RecursionError"),
        ("x = [0] * 400000000\n", "MemoryError"),
        ("import struct\nstruct.pack(\"1000000000x\")\n", "MemoryError"),
        ("bytearray(400000000)\n", "MemoryError"),
        ("list(range(400000000))\n", "MemoryError"),
    ] {
        let out = run_cli_script(code);
        assert!(!out.status.success(), "expected failure for: {}", code);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_err),
            "expected {} in stderr for {:?}, got: {}",
            expected_err,
            code,
            stderr
        );
    }

    let repl_out = run_repl(
        "def f() { return f() }\n\
         f()\n\
         [0] * 400000000\n\
         import struct\n\
         struct.pack(\"1000000000x\")\n\
         1 + 1\n\
         exit\n",
    );
    assert!(repl_out.status.success());
    let stdout = String::from_utf8_lossy(&repl_out.stdout);
    let stderr = String::from_utf8_lossy(&repl_out.stderr);
    assert!(stderr.contains("RecursionError"), "stderr: {}", stderr);
    assert!(stderr.contains("MemoryError"), "stderr: {}", stderr);
    assert!(stdout.contains("2"), "REPL did not survive to print 2: {}", stdout);
}

#[test]
fn thread_spawn_inherits_limits() {
    let mut engine = Engine::with_capabilities(&[Capability::Threads]);
    engine.set_limits(Limits {
        depth: Some(25),
        ..Limits::default()
    });
    // Spawning a thread that exceeds the parent's depth limit must not crash the process.
    engine
        .run(
            "import thread\n\
             def boom() { return boom() }\n\
             h = thread.spawn(boom)\n\
             thread.join(h)",
        )
        .unwrap();
    assert_eq!(engine.eval("5 + 5").unwrap(), Value::Int(10));
}
