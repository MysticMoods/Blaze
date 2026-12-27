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

sum_loop = 0
for i in range(10) {
    if i == 2 { continue }
    if i == 5 { break }
    sum_loop = sum_loop + i
}
print("loop", sum_loop)
print("bit", 6 & 3, 6 | 3, 6 ^ 3, 1 << 3, 16 >> 2)

xs = [10, 20, 30]
print("list", xs, xs[0], xs[-1], len(xs))

d = {"alpha": 1, "beta": 2}
d["gamma"] = 3
print("dict", d["alpha"], d.get("missing", 99), len(d))

class Counter {
    def init(self, start) {
        self.value = start
    }
    def inc(self, by) {
        self.value += by
        return self.value
    }
}
c = Counter(10)
print("class", c.inc(5), c.value)
print("ops", 7 // 2, 2 ** 5, 1 and 7, 0 or 8)
print(f"fstr:{c.value}")
rng = []
for k in range(2, 6, 2) {
    rng.append(k)
}
print("range2", rng)
"#;

#[test]
fn constructs_outside_the_subset_are_rejected() {
    let cases = [
        ("a_tuple", "t = (1, 2)\nprint(t)"),
        ("a_set", "s = {1, 2}\nprint(s)"),
        ("a_yield", "def g() { yield 1 }"),
        ("an_import", "import random\nprint(1)"),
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

#[test]
fn freestanding_examples_check_and_compile_with_gcc() {
    let Some(cc) = c_compiler() else {
        eprintln!("skipping gcc freestanding check: no C compiler found");
        return;
    };

    for name in ["arduino_blink.bl", "hello_kernel.bl", "web_counter.bl"] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("freestanding")
            .join(name);
        let source = std::fs::read_to_string(&path).expect("read example");
        let program = blaze::parse_program(&source, name).expect("parse example");

        if let Err(errors) = blaze::typechecker::check_program_with_mode(
            &program,
            blaze::typechecker::CheckMode::Freestanding,
        ) {
            panic!(
                "{name}: freestanding typecheck failed:\n{}",
                errors.iter().map(|e| e.message.as_str()).collect::<Vec<_>>().join("\n")
            );
        }

        let unsupported = blaze::codegen::unsupported_constructs_for_mode(
            &program,
            blaze::codegen::CodegenMode::Freestanding,
        );
        assert!(
            unsupported.is_empty(),
            "{name}: unsupported freestanding constructs: {unsupported:?}"
        );

        let c_code = blaze::codegen::Codegen::new_freestanding().transpile_program(&program);
        let c_path = scratch(&format!("freestanding_{name}.c"));
        let obj_path = scratch(&format!("freestanding_{name}.o"));
        std::fs::write(&c_path, &c_code).expect("write generated C");

        let build = Command::new(&cc)
            .args(["-std=c11", "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-c", "-o"])
            .arg(&obj_path)
            .arg(&c_path)
            .output()
            .expect("launch C compiler");

        let _ = std::fs::remove_file(&c_path);
        let _ = std::fs::remove_file(&obj_path);

        assert!(
            build.status.success(),
            "{name}: {cc} -ffreestanding failed:\n{}\n--- generated C ---\n{c_code}",
            String::from_utf8_lossy(&build.stderr)
        );
    }
}

#[test]
fn qemu_64bit_kernel_builds_with_linker_and_boots() {
    if !cfg!(target_arch = "x86_64") || c_compiler().is_none() {
        eprintln!("skipping x86_64 kernel build test");
        return;
    }

    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("freestanding");
    let work_dir = scratch("qemu_kernel_build");
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir).expect("create work dir");

    for file in ["qemu_kernel.bl", "qemu_kernel.ld", "qemu_boot.h"] {
        std::fs::copy(src_dir.join(file), work_dir.join(file)).expect("copy kernel asset");
    }

    let elf_path = work_dir.join("qemu_kernel.elf");
    let ld_path = work_dir.join("qemu_kernel.ld");
    let bl_path = work_dir.join("qemu_kernel.bl");

    let build = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .arg("build")
        .arg("--target")
        .arg("x86_64-kernel")
        .arg("--linker")
        .arg(&ld_path)
        .arg("-o")
        .arg(&elf_path)
        .arg(&bl_path)
        .output()
        .expect("run blaze build");

    assert!(
        build.status.success(),
        "blaze build x86_64-kernel failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );
    assert!(elf_path.is_file(), "kernel ELF was not produced");

    let has_qemu = Command::new("qemu-system-x86_64")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_qemu {
        let _ = std::fs::remove_dir_all(&work_dir);
        return;
    }

    let serial_path = work_dir.join("serial.log");
    let mut child = Command::new("qemu-system-x86_64")
        .args(["-kernel"])
        .arg(&elf_path)
        .args([
            "-device",
            "isa-debug-exit,iobase=0xf4,iosize=0x04",
            "-display",
            "none",
            "-monitor",
            "none",
            "-no-reboot",
            "-serial",
        ])
        .arg(format!("file:{}", serial_path.display()))
        .spawn()
        .expect("spawn qemu-system-x86_64");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(_status) = child.try_wait().expect("poll qemu") {
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&work_dir);
            panic!("qemu-system-x86_64 timed out after 5s");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    let serial_out = std::fs::read_to_string(&serial_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&work_dir);
    assert!(
        serial_out.contains("BLAZE_OS_64: OK"),
        "expected serial banner from Blaze kernel, got: {:?}",
        serial_out
    );
}

#[test]
fn freestanding_multifile_imports_link_and_compile_with_gcc() {
    let Some(cc) = c_compiler() else {
        eprintln!("skipping gcc freestanding multifile test");
        return;
    };
    let dir = scratch("freestanding_multifile");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");

    std::fs::write(
        dir.join("hw.bl"),
        r#"
const BASE_PIN: u8 = 25

struct PinCfg {
    pin: u8
    active_low: bool
}

enum PinState {
    Low,
    High,
}

def make_pin(pin: u8) -> PinCfg {
    return PinCfg(pin, false)
}
"#,
    )
    .unwrap();

    let main_bl = dir.join("main.bl");
    std::fs::write(
        &main_bl,
        r#"
import hw
from hw import PinCfg, PinState, BASE_PIN

def init_board() -> u8 {
    cfg: PinCfg = hw.make_pin(BASE_PIN)
    st: PinState = PinState.High
    match st {
        case PinState.High {
            return cfg.pin
        }
        case PinState.Low {
            return 0
        }
    }
    return 0
}
"#,
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .args(["build", "--target", "x86_64-kernel"])
        .arg(&main_bl)
        .output()
        .expect("run blaze build");

    let c_path = dir.join("main.c");
    assert!(
        c_path.is_file(),
        "expected main.c from freestanding build; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let obj_path = dir.join("main.o");
    let cc_out = Command::new(&cc)
        .args(["-std=c11", "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-c", "-o"])
        .arg(&obj_path)
        .arg(&c_path)
        .output()
        .expect("gcc");
    let stderr = String::from_utf8_lossy(&cc_out.stderr);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(cc_out.status.success(), "gcc failed:\n{stderr}");
}

#[test]
fn pico_blink_checks_and_compiles_against_pico_stub_header() {
    let Some(cc) = c_compiler() else {
        eprintln!("skipping gcc pico stub test");
        return;
    };
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("freestanding")
        .join("pico_blink.bl");
    let source = std::fs::read_to_string(&path).expect("read pico_blink.bl");
    let program = blaze::parse_program(&source, "pico_blink.bl").expect("parse pico_blink");
    assert!(
        blaze::typechecker::check_program_with_mode(
            &program,
            blaze::typechecker::CheckMode::Freestanding,
        )
        .is_ok()
    );
    assert!(
        blaze::codegen::unsupported_constructs_for_mode(
            &program,
            blaze::codegen::CodegenMode::Freestanding,
        )
        .is_empty()
    );

    let c_code = blaze::codegen::Codegen::new_freestanding().transpile_program(&program);
    let dir = scratch("pico_stub_build");
    let _ = std::fs::remove_dir_all(&dir);
    let inc_dir = dir.join("pico");
    std::fs::create_dir_all(&inc_dir).unwrap();
    std::fs::write(
        inc_dir.join("stdlib.h"),
        r#"
#include <stdbool.h>
#include <stdint.h>
bool stdio_init_all(void);
void gpio_init(uint32_t pin);
void gpio_set_dir(uint32_t pin, bool out);
void gpio_put(uint32_t pin, bool value);
void sleep_ms(uint32_t ms);
"#,
    )
    .unwrap();
    let c_path = dir.join("pico_blink.c");
    let o_path = dir.join("pico_blink.o");
    std::fs::write(&c_path, &c_code).unwrap();

    let out = Command::new(&cc)
        .args(["-std=c11", "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&dir)
        .args(["-c", "-o"])
        .arg(&o_path)
        .arg(&c_path)
        .output()
        .expect("gcc");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "gcc failed:\n{stderr}\n--- C ---\n{c_code}");
}

#[test]
fn pure_blaze_pico_blink_compiles_to_rp2040_uf2() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("freestanding")
        .join("pico_pure_blink.bl");
    let source = std::fs::read_to_string(&path).expect("read pico_pure_blink.bl");
    let program = blaze::parse_program(&source, "pico_pure_blink.bl").expect("parse");
    blaze::typechecker::check_program_with_mode(
        &program,
        blaze::typechecker::CheckMode::Freestanding,
    )
    .expect("typecheck pure blink");

    let uf2 = blaze::rp2040::compile_program_to_uf2(&program).expect("compile uf2");
    assert!(uf2.len() >= 1024 && uf2.len().is_multiple_of(512));
    let boot2 = &uf2[32..32 + 256];
    let crc = u32::from_le_bytes(boot2[252..256].try_into().unwrap());
    assert_eq!(crc, blaze::rp2040::rp2040_crc32(&boot2[..252]));
}

#[test]
fn hosted_exceptions_slicing_bytes_strings_and_c_interop_match_vm() {
    let script_src = r#"
c_import("string.h")
extern def strlen(s: str) -> int

out = ""
try {
    x = 1 / 0
} catch e {
    out = f"caught:{'Division' in e.message}"
} finally {
    out = out + ":fin"
}
print(out)

try {
    throw "boom"
} catch e {
    print("thrown", e)
}

s = "  Hello, Blaze World!  ".strip()
print("slice", s[7:12], s[:5], s[-6:])
print("find", s.find("Blaze"), s.find("Nope"))
print("split", s.split(", "))
print("join", "-".join(["a", "b", "c"]))
print("rep", s.lower().replace("blaze", "c11"))

raw = "pico-led".encode()
print("bytes", len(raw), raw[0], raw[:4].decode(), b"led" in raw)
print("strlen", strlen("blaze"))
"#;

    let script = scratch("hosted_step1.bl");
    let exe = script.with_extension("bin");
    let c_path = script.with_extension("c");
    std::fs::write(&script, script_src).unwrap();

    let native_out = {
        let compile = Command::new(env!("CARGO_BIN_EXE_blaze"))
            .args(["build", "--target", "native"])
            .arg(&script)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("blaze build");
        assert!(
            compile.status.success(),
            "build failed:\n{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let run = Command::new(&exe).output().expect("run native");
        assert!(run.status.success());
        String::from_utf8_lossy(&run.stdout).into_owned()
    };
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&c_path);
    let _ = std::fs::remove_file(&exe);

    let lines: Vec<&str> = native_out.lines().collect();
    assert_eq!(
        lines,
        vec![
            "caught:true:fin",
            "thrown boom",
            "slice Blaze Hello World!",
            "find 7 -1",
            "split [\"Hello\", \"Blaze World!\"]",
            "join a-b-c",
            "rep hello, c11 world!",
            "bytes 8 112 pico true",
            "strlen 5",
        ]
    );
}

#[test]
fn hosted_json_and_sqlite_match_vm() {
    let source = r#"
import json
import sqlite

def insert_and_query() {
    db = sqlite.connect(":memory:")
    sqlite.execute(db, "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, score REAL)")
    sqlite.execute(db, "INSERT INTO users (id, name, score) VALUES (1, 'alice', 9.5)")
    sqlite.execute(db, "INSERT INTO users (id, name, score) VALUES (2, 'bob', 7.25)")
    rows = sqlite.query(db, "SELECT id, name, score FROM users ORDER BY id")
    encoded = json.dumps({"count": len(rows), "first": rows[0]["name"]})
    decoded = json.loads(encoded)
    print(encoded)
    print(decoded["count"], decoded["first"], rows[1]["score"])
    try {
        json.loads("{bad json")
    } catch e {
        print("json_err", len(e.message) > 0, e.kind != "")
    }
}

insert_and_query()
"#;

    let script = scratch("hosted_json_sqlite.bl");
    let exe = script.with_extension("bin");
    let c_path = script.with_extension("c");
    std::fs::write(&script, source).unwrap();

    let vm_run = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .arg("run")
        .arg(&script)
        .output()
        .expect("vm run");
    assert!(vm_run.status.success(), "{}", String::from_utf8_lossy(&vm_run.stderr));

    let compile = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .args(["build", "--target", "native"])
        .arg(&script)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("blaze build");
    assert!(compile.status.success(), "{}", String::from_utf8_lossy(&compile.stderr));

    let native_run = Command::new(&exe).output().expect("run native");
    assert!(native_run.status.success(), "{}", String::from_utf8_lossy(&native_run.stderr));

    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&c_path);
    let _ = std::fs::remove_file(&exe);

    let vm_out = String::from_utf8_lossy(&vm_run.stdout);
    let nat_out = String::from_utf8_lossy(&native_run.stdout);
    assert_eq!(nat_out, vm_out);
}

#[test]
fn hosted_native_async_channels_and_tcp_poll_match_vm() {
    let source = r#"
import aio

async def producer(ch) {
    for x in [10, 20, 30] {
        await ch.send(x)
    }
    ch.close()
}

async def consumer(ch) {
    total = 0
    while true {
        v = await ch.recv()
        if v == nil {
            break
        }
        total += v
    }
    return total
}

async def tcp_server(listener) {
    conn = await aio.tcp_accept(listener)
    msg = await aio.tcp_read(conn, 64)
    await aio.tcp_write(conn, msg.decode().upper())
    aio.tcp_close(conn)
    aio.tcp_close(listener)
}

async def tcp_client(port) {
    sock = await aio.tcp_connect("127.0.0.1", port)
    await aio.tcp_write(sock, "native-aio")
    resp = (await aio.tcp_read_all(sock)).decode()
    aio.tcp_close(sock)
    return resp
}

async def fail_coro() {
    throw "async boom"
}

async def main() {
    ch = aio.channel(2)
    _, sum = await aio.gather(producer(ch), consumer(ch))

    listener = aio.tcp_listen(0, "127.0.0.1")
    port = int(aio.local_address(listener).split(":")[1])
    _, reply = await aio.gather(tcp_server(listener), tcp_client(port))

    caught = "none"
    try {
        await fail_coro()
    } catch e {
        caught = str(e)
    }

    await aio.sleep(0.01)
    print(sum, reply, caught)
    return sum
}

final = aio.run(main())
print("final", final)
"#;

    let script = scratch("hosted_async_poll.bl");
    let exe = script.with_extension("bin");
    let c_path = script.with_extension("c");
    std::fs::write(&script, source).unwrap();

    let vm_run = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .arg("run")
        .arg(&script)
        .output()
        .expect("vm run");
    assert!(vm_run.status.success(), "{}", String::from_utf8_lossy(&vm_run.stderr));

    let compile = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .args(["build", "--target", "native"])
        .arg(&script)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("blaze build");
    assert!(compile.status.success(), "{}", String::from_utf8_lossy(&compile.stderr));

    let native_run = Command::new(&exe).output().expect("run native");
    assert!(native_run.status.success(), "{}", String::from_utf8_lossy(&native_run.stderr));

    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&c_path);
    let _ = std::fs::remove_file(&exe);

    let vm_out = String::from_utf8_lossy(&vm_run.stdout);
    let nat_out = String::from_utf8_lossy(&native_run.stdout);
    assert_eq!(nat_out, vm_out);
    assert!(nat_out.contains("60 NATIVE-AIO async boom\nfinal 60\n"), "{nat_out}");
}

#[test]
fn verification_gate_3_native_aot_async_http_json_sqlite_server() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_path = manifest_dir.join("tests/test_aio_http_sqlite.bl");
    let source = std::fs::read_to_string(&src_path).expect("read test_aio_http_sqlite.bl");

    let script = scratch("gate3_native.bl");
    let exe = script.with_extension("bin");
    let c_path = script.with_extension("c");
    std::fs::write(&script, &source).unwrap();

    let vm_run = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .arg("run")
        .arg(&script)
        .output()
        .expect("vm run");
    assert!(
        vm_run.status.success(),
        "vm failed:\n{}",
        String::from_utf8_lossy(&vm_run.stderr)
    );

    let compile = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .args(["build", "--target", "native"])
        .arg(&script)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("blaze build native");
    assert!(
        compile.status.success(),
        "native build failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let native_run = Command::new(&exe).output().expect("run native gate 3");
    assert!(
        native_run.status.success(),
        "native binary failed:\n{}",
        String::from_utf8_lossy(&native_run.stderr)
    );

    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&c_path);
    let _ = std::fs::remove_file(&exe);

    let vm_out = String::from_utf8_lossy(&vm_run.stdout);
    let nat_out = String::from_utf8_lossy(&native_run.stdout);
    assert!(nat_out.contains("test_aio_http_sqlite: ALL PASSED"), "{nat_out}");
    assert_eq!(nat_out, vm_out);
}
