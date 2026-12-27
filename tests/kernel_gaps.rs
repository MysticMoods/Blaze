//! Every gap BlazeOS hit in kernel code (`gap.md` there), each run for real.
//!
//! A program is lowered as kernel code, linked to a small C `main` that prints
//! `run(0)`, `run(1)`, ..., and compared with the expected values.

use std::path::{Path, PathBuf};
use std::process::Command;

fn blaze(args: &[&str], dir: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_blaze")).args(args).current_dir(dir).output().expect("run blaze");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("blaze_gap_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `run(0..count)` of a kernel program made of `files`, the last one the entry.
fn kernel_values(name: &str, files: &[(&str, &str)], count: usize) -> Option<Vec<i64>> {
    if !cfg!(target_arch = "x86_64") || Command::new("gcc").arg("--version").output().is_err() {
        eprintln!("skipping: needs gcc on x86_64");
        return None;
    }
    let dir = work_dir(name);
    for (file, source) in files {
        std::fs::write(dir.join(file), format!("# @freestanding\n{source}")).unwrap();
    }
    let entry = files.last().unwrap().0;
    // Linking a program with no `_start` only warns, and the C file is what we want.
    let (ok, text) = blaze(&["build", "--target", "x86_64-kernel", "-o", "k.elf", entry], &dir);
    assert!(ok, "{name}: {text}");
    let c = std::fs::read_to_string(dir.join(entry).with_extension("c")).unwrap();
    let main = format!(
        "{c}\n#include <stdio.h>\nint main(void) {{ for (int i = 0; i < {count}; i++) printf(\"%lld\\n\", (long long)run(i)); return 0; }}\n"
    );
    std::fs::write(dir.join("host.c"), &main).unwrap();
    for level in ["-O0", "-O2"] {
        let gcc = Command::new("gcc")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-Wno-unused-function", "-fcf-protection=none", level, "host.c", "-o", "host"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(gcc.status.success(), "{name}: {}\n{main}", String::from_utf8_lossy(&gcc.stderr));
    }
    let run = Command::new(dir.join("host")).output().unwrap();
    assert!(run.status.success(), "{name}: crashed\n{main}");
    let _ = std::fs::remove_dir_all(&dir);
    Some(String::from_utf8_lossy(&run.stdout).lines().map(|l| l.parse().unwrap()).collect())
}

fn expect(name: &str, source: &str, wanted: &[i64]) {
    if let Some(got) = kernel_values(name, &[("main.bl", source)], wanted.len()) {
        assert_eq!(got, wanted, "{name}");
    }
}

fn refused(name: &str, source: &str, wanted: &str) {
    let dir = work_dir(name);
    std::fs::write(dir.join("main.bl"), format!("# @freestanding\n{source}")).unwrap();
    let (ok, text) = blaze(&["build", "--target", "x86_64-kernel", "-o", "k.elf", "main.bl"], &dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!ok, "{name}: should not build");
    assert!(text.contains(wanted), "{name}: {text}");
}

#[test]
fn a_typed_local_does_not_touch_a_global() {
    expect(
        "shadow",
        "static mut front: i32 = 1
const WIDTH: i32 = 7
static mut row: i32 = 5
def typed() -> i32 { front: i32 = 9
    front += 1
    return front }
def plain() -> nil { front = 3 }
def loops() -> i64 { t: i64 = 0
    for row in range(4) { t += row }
    return t }
def own_const() -> i32 { WIDTH: i32 = 2
    WIDTH = WIDTH + 1
    return WIDTH }
def said() -> nil { global front
    front = 4 }
def run(k: i32) -> i64 {
    if k == 0 { return typed() as i64 }
    if k == 1 { return front as i64 }
    if k == 2 { plain() return front as i64 }
    if k == 3 { return loops() }
    if k == 4 { return row as i64 }
    if k == 5 { return (own_const() * 10 + WIDTH) as i64 }
    said()
    return front as i64
}",
        &[10, 1, 3, 6, 5, 37, 4],
    );
    refused(
        "shadow_late",
        "static mut front: i32 = 1\ndef run(k: i32) -> i32 { front = 2\n front: i32 = 9\n return front }",
        "'front' before its own",
    );
}

#[test]
fn a_typed_local_does_not_touch_a_global_in_native_builds() {
    let dir = work_dir("native_shadow");
    std::fs::write(dir.join("a.bl"), "static mut front: int = 1\ndef f() { front: int = 9 }\nf()\nprint(front)\n").unwrap();
    let (ok, text) = blaze(&["build", "--target", "native", "a.bl", "-o", "a.out"], &dir);
    assert!(ok, "{text}");
    let out = Command::new(dir.join("a.out")).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n");
}

#[test]
fn a_module_writes_its_own_globals() {
    let module = "static mut counter: i32 = 10
def plain() -> nil { counter = counter + 1 }
def said() -> nil { global counter
    counter = counter + 1 }
def local() -> i32 { counter: i32 = 500
    counter = counter + 1
    return counter }
def get() -> i32 { return counter }";
    let main = "import cnt
from cnt import counter
def set_here() -> nil { counter = 40 }
def run(k: i32) -> i64 {
    if k == 0 { cnt.plain() }
    if k == 1 { cnt.said() }
    if k == 2 { cnt.counter = cnt.counter * 2 }
    if k == 3 { cnt.counter += 1 }
    if k == 4 { return cnt.local() as i64 }
    if k == 5 { set_here() }
    return cnt.get() as i64
}";
    if let Some(got) = kernel_values("modules", &[("cnt.bl", module), ("main.bl", main)], 6) {
        assert_eq!(got, [11, 12, 24, 25, 501, 40]);
    }
    let dir = work_dir("modules_late");
    let late = "# @freestanding\nstatic mut counter: i32 = 1\ndef f() -> i32 { counter = 2\n counter: i32 = 3\n return counter }";
    std::fs::write(dir.join("cnt.bl"), late).unwrap();
    std::fs::write(dir.join("main.bl"), "# @freestanding\nimport cnt\ndef run() -> i32 { return cnt.f() }").unwrap();
    let (ok, text) = blaze(&["build", "--target", "x86_64-kernel", "-o", "k.elf", "main.bl"], &dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!ok && text.contains("'counter' before its own"), "{text}");
}

/// The same expressions in the VM, in kernel code and in a `@strict` native build.
#[test]
fn division_rounds_as_in_the_vm() {
    let numbers = [-9i64, -7, -3, -1, 1, 2, 3, 7];
    let mut cases = Vec::new();
    for ty in ["i8", "i16", "i32", "i64"] {
        let id = cases.len();
        cases.push(format!(
            "def d{id}(a: {ty}, b: {ty}) -> i64 {{ q: {ty} = a // b\n r: {ty} = a % b\n s: {ty} = a\n s //= b\n t: {ty} = a\n t %= b\n return (q as i64) * 1000000 + (r as i64) * 10000 + (s as i64) * 100 + (t as i64) }}"
        ));
    }
    let mut calls = Vec::new();
    for a in numbers {
        for b in numbers {
            calls.extend((0..cases.len()).map(|id| format!("d{id}({a}, {b})")));
        }
    }
    for e in ["-7 // 2", "-7 % 3", "7 % -3", "int(-7.0 // 2.0)", "int(7.5 // 2.0)", "int((7 / 2) * 10.0)", "int((2 * 1.75) // 1)"] {
        calls.push(e.to_string());
    }
    let functions = cases.join("\n");
    let dir = work_dir("division");
    let print_all: String = calls.iter().map(|c| format!("print({c})\n")).collect();
    std::fs::write(dir.join("vm.bl"), format!("# @strict\n{functions}\n{print_all}")).unwrap();
    let (ok, vm) = blaze(&["run", "vm.bl"], &dir);
    assert!(ok, "{vm}");
    let wanted: Vec<i64> = vm.lines().map(|l| l.parse().unwrap_or_else(|_| panic!("{l}"))).collect();
    assert_eq!(wanted.len(), calls.len());

    let (ok, text) = blaze(&["build", "--target", "native", "vm.bl", "-o", "vm.out"], &dir);
    assert!(ok, "{text}");
    let native = Command::new(dir.join("vm.out")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&native.stdout), vm, "native build");
    let _ = std::fs::remove_dir_all(&dir);

    let kernel_calls: String = calls
        .iter()
        .enumerate()
        .map(|(k, c)| {
            let c = c.strip_prefix("int(").map_or(c.clone(), |inner| format!("({}) as i64", &inner[..inner.len() - 1]));
            format!("    if k == {k} {{ return {c} }}\n")
        })
        .collect();
    expect("division", &format!("{functions}\ndef run(k: i32) -> i64 {{\n{kernel_calls}    return 0\n}}"), &wanted);
}

#[test]
fn large_unsigned_division_is_left_alone() {
    expect(
        "unsigned",
        "static mut big: u64 = 0
static at: i32 = -7 // 2
def run(k: i32) -> i64 {
    big = 0
    big = big - 1
    if k == 0 { return (big // 16 == 0x0FFFFFFFFFFFFFFF) as i64 }
    if k == 1 { return (big % 16) as i64 }
    n: usize = 100
    if k == 2 { return (n // 7) as i64 }
    return at as i64
}",
        &[1, 15, 14, -4],
    );
}

#[test]
fn bytes_arrays_and_structs_can_be_written_down() {
    expect(
        "literals",
        "struct P { x: i32
    y: i32 }
static mut ps: [P; 2] = [P(1, 2), P(3, 4)]
static mut many: [P; 5] = [P(6, 7); 5]
static mut zeros: [u8; 72] = [0; 72]
static mut sevens: [i32; 6] = [7; 6]
static word: [u8; 5] = b\"hello\"
static mut title: []u8 = b\"Blaze\"
def total(s: []u8) -> i64 { t: i64 = 0
    for c in s { t += c as i64 }
    return t }
def run(k: i32) -> i64 {
    if k == 0 { return total(b\"abc\") }
    if k == 1 { s = b\"a\\n??(\"
        return len(s) * 1000 + (s[1] as i64) }
    if k == 2 { return (ps[1].x * 10 + ps[1].y) as i64 }
    if k == 3 { return (many[4].x * 10 + many[4].y) as i64 }
    if k == 4 { return total(zeros[0:72]) + (len(zeros) as i64) }
    if k == 5 { return (sevens[0] + sevens[5]) as i64 }
    if k == 6 { row: [i32; 9] = [k; 9]
        return (row[0] + row[8]) as i64 }
    if k == 7 { return (word[4] as i64) + len(title) }
    return total(b\"yes\" if k == 8 else b\"no\")
}",
        &[294, 5010, 34, 67, 72, 14, 12, 116, 337],
    );
    refused("array_length", "static mut a: [u8; 3] = [0; 4]\ndef run() -> nil { a[0] = 1 }", "'a' is declared [u8; 3]");
    refused("struct_kind", "struct P { x: i32 }\nstatic mut a: [P; 2] = [P(1), 5]\ndef run() -> nil { a[0].x = 1 }", "'a' is declared");
}

#[test]
fn pointers_become_slices_and_arrays_have_addresses() {
    expect(
        "pointers",
        "static mut data: [u8; 4] = [1, 2, 3, 4]
def total(s: []u8) -> i64 { t: i64 = 0
    for c in s { t += c as i64 }
    return t }
def run(k: i32) -> i64 {
    p: *mut u8 = &mut data
    a: i32 = 1
    b: usize = 3
    unsafe {
        if k == 0 { return total(p[0:4]) }
        if k == 1 { return total(p[a:b]) }
        s = p[2:4]
        if k == 2 { return len(s) }
        if k == 3 { p[0] = 50 }
    }
    if k == 4 { return total(data[a:4]) }
    return data[0] as i64
}",
        &[10, 5, 2, 50, 9, 50],
    );
    refused("open_slice", "def run(p: *u8) -> i64 { unsafe { return len(p[1:]) } }", "needs an end");
    refused("safe_slice", "def run(p: *u8) -> i64 { return len(p[0:1]) }", "requires an 'unsafe");
    refused("float_bound", "def run(s: []u8) -> i64 { return len(s[0:1.5]) }", "slice bounds must be int");
}

#[test]
fn functions_have_addresses_and_naked_ones_add_nothing() {
    expect(
        "functions",
        "static mut spot: usize = 0
@export(\"asm_seven\")
def seven() -> i64 { return 7 }
@naked
def raw() -> i64 { unsafe { asm(\"named_label: movq $42, %rax\\nret\") } }
def run(k: i32) -> i64 {
    if k == 0 { return raw() + raw() }
    if k == 1 { spot = &seven as usize
        return (spot != 0 and spot != (&raw as usize)) as i64 }
    if k == 2 { return seven() }
    code: *u8 = (&raw as usize) as *u8
    unsafe { return code[0] as i64 }
}",
        // 0x48 is the first byte of `movq $42, %rax`: nothing comes before it.
        &[84, 1, 7, 0x48],
    );
    refused("naked_body", "@naked\ndef f() -> i64 { return 1 }", "`@naked` function `f`");
}

#[test]
fn a_global_written_by_assembly_is_really_read() {
    expect(
        "asm_global",
        "static mut ticks: i64 = 5
def tick() -> nil { unsafe { asm(\"incq ticks(%rip)\") } }
def run(k: i32) -> i64 { if k >= 0 { tick() }
    return ticks }",
        &[6, 7, 8],
    );
}

#[test]
fn a_kernel_without_fractions_uses_no_sse() {
    if !cfg!(target_arch = "x86_64") || Command::new("objdump").arg("--version").output().is_err() {
        return;
    }
    let dir = work_dir("no_sse");
    let source = "# @freestanding\nstatic mut a: [u8; 64] = [1; 64]\n@export(\"_start\")\ndef start() -> nil { b: [u8; 64] = a\n a = b\n for i in range(64) { a[i] = 0 }\n a[3] = 2 }";
    std::fs::write(dir.join("k.bl"), source).unwrap();
    let (ok, text) = blaze(&["build", "--target", "x86_64-kernel", "-o", "k.elf", "k.bl"], &dir);
    assert!(ok, "{text}");
    let out = Command::new("objdump").args(["-d", "k.elf"]).current_dir(&dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let code = String::from_utf8_lossy(&out.stdout);
    assert!(code.contains("<_start>") && !code.contains("%xmm"), "{code}");
}

#[test]
fn wide_ports_are_available() {
    let source = "def run(k: i32) -> i64 { unsafe {
    if k > 100 { outw(0x1F0, 0xBEEF)
        outl(0xCF8, 0x80000000)
        return (inw(0x1F0) as i64) + (inl(0xCFC) as i64) }
    }
    return 1 }";
    expect("ports", source, &[1]);
    refused("port_value", "def run(v: u32) -> nil { unsafe { outw(0x1F0, v) } }", "outw(): value is u32 but u16 expected");
    refused("port_unsafe", "def run() -> u32 { return inl(0xCFC) }", "inl() requires an 'unsafe");
}

#[test]
fn reserved_words_are_named_in_errors() {
    for (source, word) in [
        ("from: int = 3", "from"),
        ("class = 4", "class"),
        ("def f(match: int) { return 1 }", "match"),
        ("def f(a, in) { return 1 }", "in"),
        ("for is in range(3) { }", "is"),
        ("static mut new: i32 = 1", "new"),
    ] {
        let dir = work_dir("reserved");
        std::fs::write(dir.join("r.bl"), source).unwrap();
        let (_, text) = blaze(&["check", "r.bl"], &dir);
        assert!(text.contains(&format!("'{word}' is a reserved word")), "{source}: {text}");
    }
    let dir = work_dir("not_reserved");
    std::fs::write(dir.join("r.bl"), "if x:\n    y = 1\n").unwrap();
    let (_, text) = blaze(&["check", "r.bl"], &dir);
    assert!(!text.contains("reserved word"), "{text}");
}

#[test]
fn a_repeated_list_works_in_the_vm_too() {
    let dir = work_dir("repeat_vm");
    std::fs::write(dir.join("r.bl"), "n = 3\nprint([0; 2], [n; n], [[1, 2]; 2])\n").unwrap();
    let (ok, text) = blaze(&["run", "r.bl"], &dir);
    assert!(ok && text == "[0, 0] [3, 3, 3] [[1, 2], [1, 2]]\n", "{text}");
    let (ok, text) = blaze(&["fmt", "--check", "r.bl"], &dir);
    assert!(ok, "{text}");
}
