//! Tests for `blaze compile`, the C transpiler.
//!
//! The backend covers a subset of the language, and the danger is not that the
//! subset is small — it is that anything outside it used to lower to
//! `val_nil()` and produce C that compiled cleanly and did the wrong thing. So
//! there are two obligations, one test each:
//!
//! 1. Anything outside the subset is **rejected**, not silently dropped.
//! 2. Anything inside the subset produces C whose output **matches the
//!    interpreter**, byte for byte.
//!
//! The second is a real differential test: it invokes a C compiler, runs the
//! resulting executable, and diffs against `blaze run`. It skips when no C
//! compiler is on PATH, since one is not required to build Blaze.

use std::path::PathBuf;
use std::process::Command;

fn normalize(s: &str) -> String {
    s.replace("\r\n", "\n")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("blaze_c_backend");
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join(name)
}

fn blaze(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_blaze"))
        .args(args)
        .output()
        .expect("failed to launch blaze")
}

/// The first C compiler on PATH, honouring `CC`. `None` means the differential
/// test cannot run here.
fn c_compiler() -> Option<String> {
    let mut candidates = Vec::new();
    if let Ok(cc) = std::env::var("CC") {
        candidates.push(cc);
    }
    candidates.extend(["cc", "gcc", "clang"].map(String::from));

    candidates.into_iter().find(|cc| {
        Command::new(cc)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// Exercises every construct the backend claims to support. If this drifts out
/// of the supported subset the first test below will say so.
const SUPPORTED: &str = r#"
def fib(n) {
    if n < 2 { return n }
    return fib(n - 1) + fib(n - 2)
}

def parity(n) {
    if n % 2 == 0 { return "even" }
    return "odd"
}

i = 0
while i < 6 {
    print(i, fib(i), parity(i))
    i = i + 1
}

for k in range(3) { print("k", k) }
for k in range(2) { for j in range(2) { print(k, j) } }

total = 0
for k in range(10) { total = total + k }
print("total", total)

# Blaze divides two ints to an int, and takes the divisor's sign for `%`.
print("div", 7 / 2, 7.0 / 2, 8 / 4)
print("mod", 7 % 3, 7 % 3.0, 2.5 % 2)
print("cmp", 1 != 2, 3 <= 3, 2 >= 5, 1 == 1.0, "a" < "b")
print("bool", true, false)
print("float", 2.0, 2.5, 0.1, 1.0 / 3.0)
print("len", len("hello"), len(range(4)))

a, b = 1, 2
a, b = b, a
print("swap", a, b)

# First assigned inside a block, then read outside it: Blaze scopes to the
# function, so the C declaration has to be hoisted.
if 1 > 2 { branch = "then" } else { branch = "else" }
print("branch", branch)
"#;

#[test]
fn constructs_outside_the_subset_are_rejected() {
    let cases = [
        ("a_class", "class Point { def init(self) { self.x = 1 } }"),
        ("a_break", "while 1 < 2 { break }"),
        ("a_list", "xs = [1, 2, 3]\nprint(xs)"),
        ("a_dict", "d = {\"k\": 1}\nprint(d)"),
        ("a_try", "try { print(1) } catch e { print(2) }"),
        ("an_import", "import math\nprint(1)"),
        ("a_chain", "x = 1 < 2 < 3"),
        ("a_builtin", "print(upper(\"a\"))"),
    ];

    for (name, source) in cases {
        let script = scratch(&format!("reject_{name}.bl"));
        let emitted = script.with_extension("c");
        let _ = std::fs::remove_file(&emitted);
        std::fs::write(&script, source).expect("write script");

        let out = blaze(&["compile", script.to_str().unwrap()]);
        let stderr = normalize(&String::from_utf8_lossy(&out.stderr));

        assert!(
            !out.status.success(),
            "{name}: compiling an unsupported construct must fail, got:\n{stderr}"
        );
        assert!(
            stderr.contains("cannot be compiled to C"),
            "{name}: expected an explanation, got:\n{stderr}"
        );
        // The point of the check: no output file, so nothing wrong can be run.
        assert!(
            !emitted.exists(),
            "{name}: a rejected program must not leave a .c file behind"
        );

        let _ = std::fs::remove_file(&script);
    }
}

#[test]
fn the_supported_subset_matches_the_interpreter() {
    let script = scratch("supported.bl");
    std::fs::write(&script, SUPPORTED).expect("write script");

    let compiled = blaze(&["compile", script.to_str().unwrap()]);
    let stderr = normalize(&String::from_utf8_lossy(&compiled.stderr));
    assert!(
        compiled.status.success(),
        "the fixture must stay inside the supported subset:\n{stderr}"
    );

    let emitted = script.with_extension("c");
    assert!(emitted.exists(), "no .c file was written");

    let Some(cc) = c_compiler() else {
        eprintln!("skipping: no C compiler on PATH, so the emitted C is unverified");
        return;
    };

    let exe = scratch(if cfg!(windows) { "supported.exe" } else { "supported" });
    let _ = std::fs::remove_file(&exe);
    let build = Command::new(&cc)
        .arg("-o")
        .arg(&exe)
        .arg(&emitted)
        .arg("-lm")
        .output()
        .expect("failed to launch the C compiler");
    assert!(
        build.status.success(),
        "the emitted C must compile; {cc} said:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let native = Command::new(&exe).output().expect("failed to run the built program");
    assert!(
        native.status.success(),
        "the built program exited {:?}",
        native.status.code()
    );

    let interpreted = blaze(&["run", script.to_str().unwrap()]);
    assert!(interpreted.status.success(), "the fixture must run cleanly");

    let from_c = normalize(&String::from_utf8_lossy(&native.stdout));
    let from_vm = normalize(&String::from_utf8_lossy(&interpreted.stdout));

    assert_eq!(
        from_vm, from_c,
        "compiled output diverges from the interpreter\n--- blaze run ---\n{from_vm}\n--- compiled ---\n{from_c}"
    );

    for path in [&script, &emitted, &exe] {
        let _ = std::fs::remove_file(path);
    }
}
