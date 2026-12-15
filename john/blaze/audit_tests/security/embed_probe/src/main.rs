//! Adversarial host for `blaze::embed`: does the sandbox hold against hostile scripts?
//! Each probe runs in a fresh Engine with NO capabilities and tight limits.
use blaze::embed::Engine;
use blaze::sandbox::{Capability, Limits};
use std::time::{Duration, Instant};

fn limited() -> Engine {
    let mut e = Engine::new();
    e.set_limits(Limits {
        time: Some(Duration::from_secs(2)),
        steps: Some(50_000_000),
        depth: Some(500),
        heap_objects: Some(100_000),
    });
    e.set_output(|_| {});
    e
}

fn probe(name: &str, src: &str, engine: &mut Engine) {
    let t0 = Instant::now();
    let r = engine.run(src);
    let dt = t0.elapsed().as_secs_f64();
    match r {
        Ok(()) => println!("{name:<34} ALLOWED (ran to completion)  {dt:.2}s"),
        Err(e) => println!("{name:<34} stopped: {:?} {}: {}  {dt:.2}s", e.stage, e.kind, e.message.chars().take(90).collect::<String>()),
    }
}

fn main() {
    let cases: &[(&str, &str)] = &[
        ("read file", "import fs\nfs.read_file(\"/etc/passwd\")"),
        ("open()", "f = open(\"/etc/passwd\")"),
        ("write file", "import fs\nfs.write_file(\"/tmp/claude-1000/pwned.txt\", \"x\")"),
        ("import .bl from disk", "import os_helper_that_does_not_exist"),
        ("network", "import net\nnet.tcp_connect(\"127.0.0.1\", 22)"),
        ("process", "import process\nprocess.run(\"id\")"),
        ("ffi", "import ffi\nffi.open(\"libc.so.6\")"),
        ("thread", "import thread\ndef f() { return 1 }\nthread.spawn(\"f\", [])"),
        ("env read", "import sys\nsys.getenv(\"HOME\")"),
        ("stdin", "input()"),
        ("sqlite (feature off here)", "import sqlite\nsqlite.connect(\":memory:\")"),
        ("sys.exit kills host?", "import sys\nsys.exit(7)"),
        ("infinite loop (time/steps)", "while true { }"),
        ("infinite recursion (depth)", "def f() { return f() }\nf()"),
        ("catch the limit?", "def f() { return f() }\ntry { f() } catch e { x = 1 }\nwhile true { }"),
        ("heap objects", "xs = []\nwhile true { xs.append([1]) }"),
        ("one giant string (bytes)", "s = \"x\" * 1500000000\nprint(len(s))"),
        ("bigint exhaustion", "x = 2 ** 300000000\nprint(1)"),
        ("regex catastrophic", "import regex\nregex.test(\"(a+)+$\", \"a\" * 50000 + \"b\")"),
        ("struct.pack huge", "import struct\nstruct.pack(\"1000000000x\")"),
        ("deep nesting parse", &format!("x = {}1{}", "(".repeat(18), ")".repeat(18))),
        ("sleep past deadline", "import time\ntime.sleep(100)"),
        ("giant str one op (300M)", "s = \"ab\" * 300000000\nprint(len(s))"),
        ("dict comprehension blowup", "d = {i: i for i in range(50000000)}"),
        ("giant list in one op", "xs = [0] * 400000000\nprint(len(xs))"),
    ];
    let only: Option<String> = std::env::args().nth(1);
    for (name, src) in cases {
        if only.as_deref().is_some_and(|o| !name.contains(o)) { continue; }
        let mut e = limited();
        probe(name, src, &mut e);
    }
    // Does a granted capability really unlock it?
    let mut e = Engine::with_capabilities(&[Capability::Environment]);
    e.set_output(|_| {});
    probe("env read, granted", "import sys\nx = sys.getenv(\"HOME\")", &mut e);
    println!("host still alive after all probes");
}
