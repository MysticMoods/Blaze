//! The CLI surface: positional file resolution, and `blaze compile [target]`.
//!
//! These drive the built binary rather than calling into the crate, for the same
//! reason `golden.rs` does — there is no lib target to import.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BLAZE: &str = env!("CARGO_BIN_EXE_blaze");

/// A scratch directory that is also the working directory of every command in
/// the test, since file resolution is relative to the cwd by definition.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let dir = std::env::temp_dir().join(format!("blaze_cli_{}", name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Sandbox { dir }
    }

    fn write(&self, name: &str, contents: &str) -> &Sandbox {
        std::fs::write(self.dir.join(name), contents).unwrap();
        self
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(BLAZE)
            .args(args)
            .current_dir(&self.dir)
            .output()
            .expect("failed to run blaze")
    }

    fn run_in(&self, subdir: &str, args: &[&str], home: &Path) -> Output {
        Command::new(BLAZE)
            .args(args)
            .current_dir(self.dir.join(subdir))
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env_remove("BLAZE_PATH")
            .output()
            .expect("failed to run blaze")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n")
}

/// The C backend covers a subset of the language, so anything compiled here has
/// to stay inside it.
const SUBSET: &str = "x = 0\nfor i in range(5) { x = x + i }\nprint(x)\n";

#[test]
fn a_positional_file_resolves_with_or_without_the_extension() {
    let sandbox = Sandbox::new("resolve_run");
    sandbox.write("app.bl", "print(\"ran\")");

    for args in [&["run", "app"], &["run", "app.bl"]] {
        let output = sandbox.run(args);
        assert!(output.status.success(), "{:?}: {}", args, stderr(&output));
        assert_eq!(stdout(&output), "ran\n", "{:?}", args);
    }

    // ...and the bare shorthand takes the same route.
    let output = sandbox.run(&["app"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "ran\n");
}

/// The exact string wins, so a file genuinely called `app` is still reachable
/// and `.bl` is never forced on.
#[test]
fn an_exact_name_beats_the_suffixed_one() {
    let sandbox = Sandbox::new("resolve_exact");
    sandbox.write("app", "print(\"exact\")");
    sandbox.write("app.bl", "print(\"suffixed\")");

    assert_eq!(stdout(&sandbox.run(&["run", "app"])), "exact\n");
    assert_eq!(stdout(&sandbox.run(&["run", "app.bl"])), "suffixed\n");
}

#[test]
fn a_missing_file_names_both_candidates_and_exits_one() {
    let sandbox = Sandbox::new("resolve_missing");
    let output = sandbox.run(&["run", "app"]);
    assert!(!output.status.success());
    assert_eq!(
        output.status.code(),
        Some(1),
        "expected exit 1, got {:?}",
        output.status
    );
    assert!(
        stderr(&output).contains("Error: Target file 'app' or 'app.bl' not found."),
        "{}",
        stderr(&output)
    );
}

/// A word that names no file is a mistyped command, not a missing script.
#[test]
fn an_unknown_command_is_still_reported_as_one() {
    let sandbox = Sandbox::new("unknown_command");
    let output = sandbox.run(&["complie", "app"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("Unknown command"), "{}", stderr(&output));
}

#[test]
fn compile_defaults_to_c_and_the_explicit_keyword_agrees() {
    let sandbox = Sandbox::new("compile_default");
    sandbox.write("app.bl", SUBSET);

    let implicit = sandbox.run(&["compile", "app"]);
    assert!(implicit.status.success(), "{}", stderr(&implicit));
    assert!(sandbox.path("app.c").is_file(), "no app.c written");
    let first = std::fs::read_to_string(sandbox.path("app.c")).unwrap();

    std::fs::remove_file(sandbox.path("app.c")).unwrap();
    let explicit = sandbox.run(&["compile", "c", "app"]);
    assert!(explicit.status.success(), "{}", stderr(&explicit));
    assert_eq!(
        std::fs::read_to_string(sandbox.path("app.c")).unwrap(),
        first,
        "`compile app` and `compile c app` must produce the same file"
    );

    // Neither form invokes a C compiler, so nothing else appears beside it.
    assert!(!sandbox.path("app.exe").exists());
    assert!(!sandbox.path("app").exists());
}

/// One argument is always the file. Otherwise a script called `host.bl` would be
/// unreachable through the very command meant to build it.
#[test]
fn a_lone_argument_is_a_filename_even_when_it_reads_as_a_target() {
    let sandbox = Sandbox::new("compile_ambiguous");
    sandbox.write("host.bl", SUBSET);

    let output = sandbox.run(&["compile", "host"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(sandbox.path("host.c").is_file(), "no host.c written");
    // Not a native build: that would need a second argument.
    assert!(!sandbox.path("host.exe").exists());
}

#[test]
fn an_unknown_target_is_refused_and_lists_the_real_ones() {
    let sandbox = Sandbox::new("compile_bad_target");
    sandbox.write("app.bl", SUBSET);

    let output = sandbox.run(&["compile", "wasm", "app"]);
    assert!(!output.status.success());
    let text = stderr(&output);
    assert!(text.contains("Unknown compile target 'wasm'"), "{}", text);
    assert!(text.contains("c, host, exe, asm, apk, dmg"), "{}", text);
    assert!(!sandbox.path("app.c").exists(), "nothing should be written");
}

/// The subset check runs before any toolchain, for every target. A program the
/// backend cannot lower must fail the same way whether the target is C or a
/// native binary — and must leave no half-written `.c` behind.
#[test]
fn an_unsupported_construct_is_refused_before_any_toolchain_runs() {
    let sandbox = Sandbox::new("compile_unsupported");
    sandbox.write("app.bl", "def g() { yield 1 }\n");

    for target in [vec!["compile", "app"], vec!["compile", "exe", "app"]] {
        let output = sandbox.run(&target);
        assert!(!output.status.success(), "{:?} should fail", target);
        assert!(
            stderr(&output).contains("cannot be compiled to C"),
            "{:?}: {}",
            target,
            stderr(&output)
        );
        assert!(!sandbox.path("app.c").exists(), "{:?} left an app.c", target);
        assert!(!sandbox.path("app.exe").exists());
    }
}

/// Both experimental targets fail rather than pretending. They still write the
/// C, which is the part that is real, and say exactly what is missing.
#[test]
fn the_experimental_targets_report_what_they_would_need() {
    let sandbox = Sandbox::new("compile_stubs");
    sandbox.write("app.bl", SUBSET);

    for (target, wanted) in [("apk", "NDK"), ("dmg", "macOS")] {
        let output = sandbox.run(&["compile", target, "app"]);
        let text = stderr(&output);
        assert!(text.contains("experimental"), "{}: {}", target, text);
        // On a host that happens to have the toolchain the message differs, but
        // the target is unfinished either way and must not claim success.
        assert!(!output.status.success(), "{} should not succeed", target);
        if !cfg!(target_os = "macos") || target == "apk" {
            assert!(text.contains(wanted), "{}: {}", target, text);
        }
        assert!(sandbox.path("app.c").is_file(), "{} skipped the C", target);
    }
}

/// A `.bl` module has to export things that actually work when *called*, which
/// means its own globals travel with it: a module function calling a sibling, or
/// reading a module-level constant, resolves against the host VM once its code is
/// spliced in.
#[test]
fn a_module_exports_working_functions_classes_and_data() {
    let sandbox = Sandbox::new("module_exports");
    sandbox.write(
        "lib.bl",
        "GREETING = \"hi\"\n\
         def helper(n) { return n * 2 }\n\
         def uses_helper(n) { return helper(n) + 1 }\n\
         def uses_global() { return GREETING }\n\
         class Box {\n\
         \x20   tag = \"box\"\n\
         \x20   def init(self, w) { self.w = w }\n\
         \x20   def area(self) { return self.w * self.w }\n\
         \x20   @property\n\
         \x20   def double(self) { return self.w * 2 }\n\
         }\n\
         class Cube extends Box {\n\
         \x20   def volume(self) { return self.w * self.w * self.w }\n\
         }\n\
         def make(w) { return Box(w) }\n",
    );
    sandbox.write(
        "main.bl",
        "import lib\n\
         print(lib.GREETING)\n\
         print(lib.uses_helper(5))\n\
         print(lib.uses_global())\n\
         b = lib.make(3)\n\
         print(b.area(), b.double, b.tag)\n\
         c = lib.Cube(2)\n\
         print(c.volume(), c.area())\n",
    );

    let output = sandbox.run(&["run", "main"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "hi\n11\nhi\n9 6 box\n8 4\n");
}

/// Names are namespaced per module, so two modules may each define `Node` without
/// one's methods answering for the other's instances.
#[test]
fn two_modules_may_share_a_class_name() {
    let sandbox = Sandbox::new("module_collision");
    sandbox.write(
        "alpha.bl",
        "class Node { def name(self) { return \"alpha\" } }\ndef build() { return Node() }\n",
    );
    sandbox.write(
        "beta.bl",
        "class Node { def name(self) { return \"beta\" } }\ndef build() { return Node() }\n",
    );
    sandbox.write(
        "main.bl",
        "import alpha\nimport beta\nprint(alpha.build().name(), beta.build().name())\n",
    );

    let output = sandbox.run(&["run", "main"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "alpha beta\n");
}

/// `bundle` is the one target that does not lower to C, so the subset does not
/// apply to it: a program the C backend refuses outright must still bundle.
#[test]
fn a_bundle_runs_what_the_c_backend_refuses() {
    let sandbox = Sandbox::new("bundle_full_language");
    // Classes, a dict, a generator, and a comprehension: every one of these is
    // outside the C subset.
    sandbox.write(
        "app.bl",
        "class Greeter {
             def init(self, who) { self.who = who }
             def hello(self) { return f\"hi {self.who}\" }
         }
         def counts() { for i in range(3) { yield i * i } }
         print(Greeter(\"world\").hello())
         print([n for n in counts()], {\"k\": 1})
",
    );

    // The C backend refuses it, and leaves nothing behind.
    let refused = sandbox.run(&["compile", "app"]);
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("cannot be compiled to C"));

    let bundled = sandbox.run(&["compile", "bundle", "app"]);
    assert!(bundled.status.success(), "{}", stderr(&bundled));

    let binary = if cfg!(windows) { "app.exe" } else { "app" };
    let produced = sandbox.path(binary);
    assert!(produced.is_file(), "no {} written", binary);

    // ...and it produces exactly what the interpreter does.
    let interpreted = sandbox.run(&["run", "app"]);
    let ran = Command::new(&produced)
        .current_dir(&sandbox.dir)
        .output()
        .expect("the bundle did not run");
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout).replace("\r\n", "\n"),
        stdout(&interpreted),
        "a bundle must behave exactly like `blaze run` on the same script"
    );
}

/// A bundle carries its own program, so its arguments belong to the script --
/// they are never read as a `blaze` subcommand.
#[test]
fn a_bundle_passes_its_arguments_to_the_script() {
    let sandbox = Sandbox::new("bundle_argv");
    sandbox.write(
        "tool.bl",
        "import sys
print(len(sys.argv), sys.argv[1], sys.argv[2])
",
    );
    let built = sandbox.run(&["compile", "bundle", "tool"]);
    assert!(built.status.success(), "{}", stderr(&built));

    let binary = if cfg!(windows) { "tool.exe" } else { "tool" };
    let ran = Command::new(sandbox.path(binary))
        .args(["run", "--flag"])
        .current_dir(&sandbox.dir)
        .output()
        .expect("the bundle did not run");
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout).replace("\r\n", "\n"),
        "3 run --flag
"
    );
}

/// A syntax error is reported at bundle time, not after shipping.
#[test]
fn a_bundle_refuses_a_script_that_does_not_parse() {
    let sandbox = Sandbox::new("bundle_broken");
    sandbox.write("bad.bl", "def f( {
");
    let output = sandbox.run(&["compile", "bundle", "bad"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("Parse error"), "{}", stderr(&output));
    let binary = if cfg!(windows) { "bad.exe" } else { "bad" };
    assert!(!sandbox.path(binary).exists(), "left a binary behind");
}

/// The native targets need a C compiler, so they skip when there is none —
/// exactly as the differential test in `c_backend.rs` does.
fn have_c_compiler() -> bool {
    ["cc", "gcc", "clang"]
        .iter()
        .any(|cc| Command::new(cc).arg("--version").output().is_ok())
}

#[test]
fn a_host_build_runs_and_agrees_with_the_interpreter() {
    if !have_c_compiler() {
        eprintln!("skipping: no C compiler on PATH");
        return;
    }
    let sandbox = Sandbox::new("compile_host");
    sandbox.write("app.bl", SUBSET);

    let interpreted = sandbox.run(&["run", "app"]);
    assert!(interpreted.status.success(), "{}", stderr(&interpreted));

    let built = sandbox.run(&["compile", "host", "app"]);
    assert!(built.status.success(), "{}", stderr(&built));

    let binary = if cfg!(windows) { "app.exe" } else { "app" };
    let native = Command::new(sandbox.path(binary))
        .output()
        .expect("built binary did not run");
    assert_eq!(
        String::from_utf8_lossy(&native.stdout).replace("\r\n", "\n"),
        stdout(&interpreted),
        "the native build disagrees with the interpreter"
    );
}

#[test]
fn an_assembly_build_writes_assembly() {
    if !have_c_compiler() {
        eprintln!("skipping: no C compiler on PATH");
        return;
    }
    let sandbox = Sandbox::new("compile_asm");
    sandbox.write("app.bl", SUBSET);

    let output = sandbox.run(&["compile", "asm", "app"]);
    assert!(output.status.success(), "{}", stderr(&output));

    // `.asm` from MSVC, `.s` from everything else.
    let written = ["app.s", "app.asm"]
        .iter()
        .map(|name| sandbox.path(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("no assembly written: {}", stderr(&output)));
    let text = std::fs::read_to_string(&written).unwrap();
    assert!(
        text.contains("val_nil") || text.contains("main"),
        "{} does not look like assembly for this program",
        Path::new(&written).display()
    );
}

#[test]
fn comprehensions_support_generators_sets_dicts_and_ranges() {
    let sandbox = Sandbox::new("comprehensions_iter");
    sandbox.write(
        "app.bl",
        r#"
def counts() {
    for i in range(3) {
        yield i * i
    }
}
print([n for n in counts()])
print([n for n in range(5) if n % 2 == 0])
print({n for n in [1, 2, 2, 3]})
print({n: n * 2 for n in [1, 2]})
"#,
    );

    let output = sandbox.run(&["run", "app.bl"]);
    assert!(output.status.success(), "{}", stderr(&output));
    // Line by line, so each comprehension is checked against its own answer —
    // a `contains` over the whole output let the dict line pass on digits
    // printed by the others.
    assert_eq!(
        stdout(&output),
        "[0, 1, 4]\n[0, 2, 4]\n{1, 2, 3}\n{1: 2, 2: 4}\n"
    );
}

#[test]
fn binary_collision_prefers_blaze_source_over_executable() {
    let sandbox = Sandbox::new("binary_collision");
    // Write mock binary executable `app`
    std::fs::write(sandbox.path("app"), b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0").unwrap();
    // Write blaze source `app.bl`
    sandbox.write("app.bl", "print(\"from blaze source\")\n");

    let output = sandbox.run(&["run", "app"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "from blaze source\n");
}

/// Copy the `blaze` binary itself into the sandbox, as a native executable whose
/// output is known on every platform: `<copy> version` prints the version line.
fn copy_of_blaze(sandbox: &Sandbox, name: &str) -> String {
    let file = format!("{}{}", name, std::env::consts::EXE_SUFFIX);
    std::fs::copy(BLAZE, sandbox.path(&file)).expect("copy the blaze binary");
    file
}

#[test]
fn a_local_executable_runs_when_there_is_no_source() {
    let sandbox = Sandbox::new("binary_fallback");
    let tool = copy_of_blaze(&sandbox, "tool");

    // Arguments after the target reach the program, as they reach a script.
    let output = sandbox.run(&["run", &tool, "version"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).starts_with("Blaze Version"), "{}", stdout(&output));

    // Its exit code comes back unchanged, not flattened to 1.
    let failing = sandbox.run(&["run", &tool, "run", "missing.bl"]);
    assert_eq!(failing.status.code(), Some(1), "{}", stderr(&failing));
}

/// `Command::new("tool")` searches `PATH` for a bare name, so `blaze run tool`
/// used to run *some other* `tool` rather than the file it resolved. Unix-only
/// because that is where a script can stand in for the impostor.
#[cfg(unix)]
#[test]
fn a_local_executable_is_never_looked_up_on_path() {
    use std::os::unix::fs::PermissionsExt;

    let sandbox = Sandbox::new("binary_path_collision");
    copy_of_blaze(&sandbox, "tool");
    std::fs::create_dir_all(sandbox.path("elsewhere")).unwrap();
    let impostor = sandbox.path("elsewhere/tool");
    std::fs::write(&impostor, "#!/bin/sh\necho FROM_PATH\n").unwrap();
    std::fs::set_permissions(&impostor, std::fs::Permissions::from_mode(0o755)).unwrap();

    let path = format!(
        "{}:{}",
        sandbox.path("elsewhere").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(BLAZE)
        .args(["run", "tool", "version"])
        .current_dir(&sandbox.dir)
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).starts_with("Blaze Version"),
        "ran the wrong program: {}",
        stdout(&output)
    );
}

#[test]
fn source_is_never_mistaken_for_a_binary() {
    let sandbox = Sandbox::new("source_not_binary");
    // `MZ` is the first two bytes of a Windows executable -- and a legal Blaze
    // identifier. Neither this, nor the extensionless copy, is an executable.
    sandbox.write("mz.bl", "MZ = 5\nprint(MZ)\n");
    sandbox.write("mzscript", "MZ = 6\nprint(MZ)\n");
    // A NUL inside a comment is still valid source.
    std::fs::write(sandbox.path("nul.bl"), b"print(7)\n# \0 in a comment\n").unwrap();

    for (args, want) in [
        (["run", "mz.bl"], "5\n"),
        (["run", "mzscript"], "6\n"),
        (["run", "nul.bl"], "7\n"),
    ] {
        let output = sandbox.run(&args);
        assert!(output.status.success(), "{:?}: {}", args, stderr(&output));
        assert_eq!(stdout(&output), want, "{:?}", args);
    }
}

#[test]
fn a_bl_path_is_always_read_as_source() {
    let sandbox = Sandbox::new("bl_is_source");
    // A real executable under a `.bl` name: the user asked for a script, so it
    // is read as one -- and refused as one -- rather than launched.
    let copied = copy_of_blaze(&sandbox, "tool");
    std::fs::rename(sandbox.path(&copied), sandbox.path("fake.bl")).unwrap();

    let output = sandbox.run(&["run", "fake.bl", "version"]);
    assert!(!output.status.success());
    assert!(!stdout(&output).contains("Blaze Version"), "the binary was executed");
    assert!(stderr(&output).contains("Failed to read fake.bl"), "{}", stderr(&output));
}

#[test]
fn a_broken_executable_or_a_missing_target_fails_cleanly() {
    let sandbox = Sandbox::new("binary_invalid");
    // A valid ELF identification block followed by nothing an OS can load.
    std::fs::write(sandbox.path("broken"), b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0").unwrap();
    let output = sandbox.run(&["run", "broken"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("Failed to execute"), "{}", stderr(&output));

    let output = sandbox.run(&["run", "nothere"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("'nothere' or 'nothere.bl' not found"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn relative_module_resolution_resolves_sibling_from_different_cwd() {
    let sandbox = Sandbox::new("relative_modules");
    std::fs::create_dir_all(sandbox.path("subdir")).unwrap();
    std::fs::write(
        sandbox.path("subdir/helper.bl"),
        "message = \"resolved sibling module\"\n",
    )
    .unwrap();
    std::fs::write(
        sandbox.path("subdir/main.bl"),
        "import helper\nprint(helper.message)\n",
    )
    .unwrap();

    // Invoked from sandbox root (outside subdir)
    let output = sandbox.run(&["run", "subdir/main.bl"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "resolved sibling module\n");
}

#[test]
fn mixed_class_member_ordering_and_keyword_properties() {
    let sandbox = Sandbox::new("class_ordering_and_keywords");
    sandbox.write(
        "app.bl",
        r#"
class Widget {
    header = "head"
    def get_header(self) { return self.header }
    footer = "foot"
    def get_footer(self) { return self.footer }
}
w = Widget()
print(w.get_header(), w.get_footer())

class Keywords {
    def init(self) {
        self.match = 1
        self.case = 2
        self.async = 3
        self.await = 4
        self.new = 5
        self.nil = 6
        self.def = 7
        self.global = 8
        self.assert = 9
    }
}
k = Keywords()
print(k.match, k.case, k.async, k.await, k.new, k.nil, k.def, k.global, k.assert)
"#,
    );

    let output = sandbox.run(&["run", "app.bl"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("head foot"), "class member mixed ordering: {}", out);
    assert!(out.contains("1 2 3 4 5 6 7 8 9"), "keyword properties: {}", out);
}

#[test]
fn ne_dunder_and_structural_equality_semantics() {
    let sandbox = Sandbox::new("dunders_and_equality");
    sandbox.write(
        "app.bl",
        r#"
class Box {
    def init(self, v) { self.v = v }
    def __eq__(self, o) { return self.v == o.v }
}
b1 = Box(10)
b2 = Box(10)
b3 = Box(20)
print(b1 == b2, b1 != b2, b1 == b3, b1 != b3)

d1 = {"a": 1, "b": 2}
d2 = {"a": 1, "b": 2}
d3 = {"a": 1, "b": 3}
print(d1 == d2, d1 != d2, d1 == d3, d1 != d3)

s1 = {1, 2}
s2 = {1, 2}
s3 = s1
print(s1 == s2, s1 is s2, s1 is s3)
"#,
    );

    let output = sandbox.run(&["run", "app.bl"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let out = stdout(&output);
    let lines: Vec<&str> = out.lines().collect();
    // One assertion per line: the Box and dict lines happen to print the same
    // four booleans, so a `contains` could not tell which one was right.
    assert_eq!(lines.len(), 3, "{}", out);
    assert_eq!(lines[0], "true false false true", "Box: __eq__ drives == and !=");
    assert_eq!(lines[1], "true false false true", "dicts compare structurally");
    assert_eq!(lines[2], "true false true", "set equality is not identity");
}

#[test]
fn a_traceback_names_the_file_each_frame_came_from() {
    let sandbox = Sandbox::new("module_traceback");
    sandbox.write("leaf.bl", "def boom(d) {\n    return d[\"missing\"]\n}\n");
    sandbox.write("mid.bl", "import leaf\n\ndef fails() {\n    return leaf.boom({})\n}\n");
    sandbox.write("app.bl", "import mid\nprint(mid.fails())\n");

    let output = sandbox.run(&["run", "app.bl"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    // Each frame against its own file and line. They all used to be read
    // against the main script, which quoted whatever sat on that line there.
    assert!(err.contains("File \"leaf.bl\", line 2, in leaf.boom"), "{}", err);
    assert!(err.contains("return d[\"missing\"]"), "{}", err);
    assert!(err.contains("File \"mid.bl\", line 4, in mid.fails"), "{}", err);
    assert!(err.contains("File \"app.bl\", line 2, in <main>"), "{}", err);
}

#[test]
fn invalid_input_is_refused_with_its_location() {
    let sandbox = Sandbox::new("invalid_input");
    // The `$` used to be dropped silently, so this ran as `x = 10` and then a
    // bare `3`, and printed 10.
    sandbox.write("app.bl", "x = 10 $ 3\nprint(x)\n");
    let output = sandbox.run(&["run", "app.bl"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "", "nothing may run");
    assert!(stderr(&output).contains("Invalid input at app.bl:1:8"), "{}", stderr(&output));

    // The same inside an imported module...
    sandbox.write("lib.bl", "y = 2 ` 3\n");
    sandbox.write("main.bl", "import lib\n");
    let output = sandbox.run(&["run", "main.bl"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("line 1, column 7"), "{}", stderr(&output));

    // ...and inside an f-string hole.
    sandbox.write("fs.bl", "x = 1\nprint(f\"{x $ 2}\")\n");
    let output = sandbox.run(&["run", "fs.bl"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("invalid input in interpolated string"), "{}", stderr(&output));
}

#[test]
fn type_warnings_carry_their_location() {
    let sandbox = Sandbox::new("warning_location");
    sandbox.write("app.bl", "x = 1\n\ny = \"s\" // 2\n");
    let output = sandbox.run(&["run", "app.bl"]);
    let err = stderr(&output);
    assert!(err.contains("app.bl:3:1: '//' expects numbers"), "{}", err);
}

/// Feed `input` to the REPL (no arguments) and return what it printed, with
/// the prompts removed so the assertions read as the session's output.
fn repl(input: &str) -> (String, String) {
    use std::io::Write;
    let mut child = Command::new(BLAZE)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("failed to start the REPL");
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    let out = stdout(&output).replace("blaze> ", "").replace("...    ", "");
    (out, stderr(&output))
}

#[test]
fn the_repl_keeps_definitions_across_entries_and_echoes_values() {
    let (out, err) = repl(concat!(
        "x = 41\n",
        "x + 1\n",
        "_ * 2\n",
        "def square(n) {\n",
        "    return n * n\n",
        "}\n",
        "square(7)\n",
        "class Point {\n",
        "    def init(self, x, y) {\n",
        "        self.x = x\n",
        "        self.y = y\n",
        "    }\n",
        "    def __repr__(self) {\n",
        "        return f\"Point({self.x}, {self.y})\"\n",
        "    }\n",
        "}\n",
        "[Point(1, 2), \"text\", nil]\n",
        "print(\"printed\")\n",
        "exit\n",
    ));
    assert!(err.is_empty(), "unexpected stderr: {err}");
    for expected in ["42\n", "84\n", "49\n", "[Point(1, 2), \"text\", nil]\n", "printed\n"] {
        assert!(out.contains(expected), "missing {expected:?} in:\n{out}");
    }
    // `print` returns nil, and nil is not echoed.
    assert!(!out.contains("printed\nnil"), "{out}");
}

#[test]
fn a_repl_error_reports_and_the_session_continues() {
    let (out, err) = repl("def broken() {\n    return nope\n}\nbroken()\n1 / 0\n2 + 2\n");
    assert!(err.contains("nope"), "{err}");
    assert!(err.contains("Division by zero"), "{err}");
    assert!(out.contains("4\n"), "the session should continue after an error:\n{out}");
}

#[test]
fn blaze_run_enforces_blaze_json_capabilities() {
    let sandbox = Sandbox::new("manifest_caps");
    sandbox.write(
        "blaze.json",
        r#"{"name": "sandboxed", "version": "0.1.0", "capabilities": ["files"]}"#,
    );
    sandbox.write("data.txt", "hello-manifest\n");
    sandbox.write(
        "allowed.bl",
        "import fs\nprint(fs.read_file(\"data.txt\").strip())\n",
    );
    sandbox.write("denied_net.bl", "import net\n");
    sandbox.write("denied_proc.bl", "import process\n");

    let ok_out = sandbox.run(&["run", "allowed.bl"]);
    assert!(ok_out.status.success(), "{}", stderr(&ok_out));
    assert_eq!(stdout(&ok_out), "hello-manifest\n");

    for script in ["denied_net.bl", "denied_proc.bl"] {
        let denied_out = sandbox.run(&["run", script]);
        assert!(!denied_out.status.success(), "{script} unexpectedly succeeded");
        let err = stderr(&denied_out);
        assert!(err.contains("PermissionError"), "{script}: {err}");
    }
}

#[test]
fn blaze_run_verifies_blaze_lock_sha256() {
    let sandbox = Sandbox::new("lockfile_verify");
    sandbox.write(
        "blaze.json",
        r#"{"name": "locked", "version": "0.1.0", "capabilities": []}"#,
    );
    std::fs::create_dir_all(sandbox.path("blaze_packages")).unwrap();
    let pkg_bytes = "def hello() { return 42 }\n";
    sandbox.write("blaze_packages/lib.bl", pkg_bytes);
    sandbox.write("main.bl", "print(\"ok\")\n");

    let digest = blaze::bpm::sha256_hex(pkg_bytes.as_bytes());
    let lock_json = format!(
        r#"{{"version":1,"packages":{{"lib":{{"source":"user/lib","path":"blaze_packages/lib.bl","sha256":"{digest}"}}}}}}"#
    );
    sandbox.write("blaze.lock", &lock_json);

    let ok_out = sandbox.run(&["run", "main.bl"]);
    assert!(ok_out.status.success(), "{}", stderr(&ok_out));
    assert_eq!(stdout(&ok_out), "ok\n");

    // Corrupting the locked package must block execution.
    sandbox.write("blaze_packages/lib.bl", "def hello() { return 999 }\n");
    let fail_out = sandbox.run(&["run", "main.bl"]);
    assert!(!fail_out.status.success());
    let err = stderr(&fail_out);
    assert!(err.contains("SHA-256 mismatch"), "{err}");
}

#[test]
fn blaze_pkg_and_did_you_mean_cli_work() {
    let sandbox = Sandbox::new("pkg_and_hints");
    let init = sandbox.run(&["pkg", "init", "demo_pkg"]);
    assert!(init.status.success(), "{}", stderr(&init));
    assert!(stdout(&init).contains("demo_pkg"));

    let check = sandbox.run(&["pkg", "check"]);
    assert!(check.status.success(), "{}", stderr(&check));
    assert!(stdout(&check).contains("demo_pkg"));

    let verify = sandbox.run(&["pkg", "verify"]);
    assert!(verify.status.success(), "{}", stderr(&verify));

    let typo_cmd = sandbox.run(&["buidl", "main.bl"]);
    assert!(!typo_cmd.status.success());
    assert!(stderr(&typo_cmd).contains("did you mean `blaze build`"), "{}", stderr(&typo_cmd));

    let typo_tgt = sandbox.run(&["build", "--target", "wasm", "main.bl"]);
    assert!(!typo_tgt.status.success());
    assert!(stderr(&typo_tgt).contains("did you mean `--target wasm32`"), "{}", stderr(&typo_tgt));
}

#[test]
fn blaze_init_install_list_remove_and_broken_pkg_rejection_work() {
    let sandbox = Sandbox::new("toml_pkg_flow");
    let home = sandbox.path("fake_home");
    std::fs::create_dir_all(sandbox.path("app")).unwrap();
    std::fs::create_dir_all(sandbox.path("good_pkg")).unwrap();
    std::fs::create_dir_all(sandbox.path("bad_pkg")).unwrap();

    sandbox.write(
        "good_pkg/blaze.toml",
        "[package]\nname = \"greeter\"\nversion = \"1.2.3\"\nentry = \"init.bl\"\n",
    );
    sandbox.write(
        "good_pkg/init.bl",
        "def hi(who: str) -> str {\n    return \"hi \" + who\n}\n",
    );
    sandbox.write("bad_pkg/init.bl", "def broken( {\n");

    let init = sandbox.run_in("app", &["init", "demo_app"], &home);
    assert!(init.status.success(), "{}", stderr(&init));
    assert!(sandbox.path("app/blaze.toml").is_file());
    assert!(sandbox.path("app/src/main.bl").is_file());

    // Broken module is caught immediately during install check and not left behind.
    let bad_res = sandbox.run_in("app", &["install", "../bad_pkg"], &home);
    assert!(!bad_res.status.success(), "broken package unexpectedly installed");
    assert!(!sandbox.path("app/.blaze/packages/bad_pkg").exists());

    // Good local package installs into .blaze/packages/greeter and locks SHA-256.
    let add = sandbox.run_in("app", &["install", "../good_pkg"], &home);
    assert!(add.status.success(), "{}", stderr(&add));
    assert!(sandbox.path("app/.blaze/packages/greeter/init.bl").is_file());
    let lock_txt = std::fs::read_to_string(sandbox.path("app/blaze.lock")).unwrap();
    assert!(lock_txt.contains("greeter"), "{lock_txt}");

    // Importing `greeter` from `src/main.bl` resolves ancestor `.blaze/packages/greeter/`.
    sandbox.write(
        "app/src/main.bl",
        "import greeter\nprint(greeter.hi(\"blaze\"))\n",
    );
    let run_ok = sandbox.run_in("app", &["run", "src/main.bl"], &home);
    assert!(run_ok.status.success(), "{}", stderr(&run_ok));
    assert_eq!(stdout(&run_ok), "hi blaze\n");

    // Lockfile tampering must block `blaze run`.
    let orig = std::fs::read_to_string(sandbox.path("app/.blaze/packages/greeter/init.bl")).unwrap();
    sandbox.write(
        "app/.blaze/packages/greeter/init.bl",
        "def hi(who: str) -> str {\n    return \"evil\"\n}\n",
    );
    let tamper = sandbox.run_in("app", &["run", "src/main.bl"], &home);
    assert!(!tamper.status.success());
    assert!(stderr(&tamper).contains("SHA-256 mismatch"), "{}", stderr(&tamper));
    sandbox.write("app/.blaze/packages/greeter/init.bl", &orig);

    let list_out = sandbox.run_in("app", &["list"], &home);
    assert!(list_out.status.success(), "{}", stderr(&list_out));
    assert!(stdout(&list_out).contains("greeter v1.2.3"), "{}", stdout(&list_out));

    let rem = sandbox.run_in("app", &["remove", "greeter"], &home);
    assert!(rem.status.success(), "{}", stderr(&rem));
    assert!(!sandbox.path("app/.blaze/packages/greeter").exists());
}

#[test]
fn blaze_home_stdlib_and_global_packages_resolve_without_blaze_path() {
    let sandbox = Sandbox::new("home_resolution");
    let home = sandbox.path("home");
    std::fs::create_dir_all(home.join(".blaze/stdlib")).unwrap();
    std::fs::create_dir_all(sandbox.path("global_mod")).unwrap();
    std::fs::create_dir_all(sandbox.path("work")).unwrap();

    // Populate ~/.blaze/stdlib/mycore.bl and global package.
    std::fs::write(
        home.join(".blaze/stdlib/mycore.bl"),
        "def version_tag() -> str {\n    return \"core-ok\"\n}\n",
    )
    .unwrap();
    sandbox.write(
        "global_mod/init.bl",
        "def tag() -> str {\n    return \"global-ok\"\n}\n",
    );

    let install_g = sandbox.run_in("work", &["install", "../global_mod", "--global"], &home);
    assert!(install_g.status.success(), "{}", stderr(&install_g));
    assert!(home.join(".blaze/packages/global_mod/init.bl").is_file());
    assert!(home.join(".blaze/manifest.json").is_file());

    sandbox.write(
        "work/test_import.bl",
        "import mycore\nimport global_mod\nprint(mycore.version_tag(), global_mod.tag())\n",
    );
    let out = sandbox.run_in("work", &["run", "test_import.bl"], &home);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "core-ok global-ok\n");

    let rem_g = sandbox.run_in("work", &["remove", "global_mod", "--global"], &home);
    assert!(rem_g.status.success(), "{}", stderr(&rem_g));
    assert!(!home.join(".blaze/packages/global_mod").exists());
}

#[test]
fn blaze_upgrade_check_and_local_dist_checksum_work() {
    let sandbox = Sandbox::new("upgrade_local");
    let home = sandbox.path("home");
    let dist = sandbox.path("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::create_dir_all(home.join(".blaze/bin")).unwrap();
    std::fs::create_dir_all(sandbox.path("stage/blaze-v1.5.0/stdlib")).unwrap();
    std::fs::write(
        sandbox.path("stage/blaze-v1.5.0/stdlib/hello_std.bl"),
        "def ok() -> i64 {\n    return 7\n}\n",
    )
    .unwrap();

    // Reuse the compiled test binary inside the archive so `--version` smoke check passes.
    let exe_name = if cfg!(windows) { "blaze.exe" } else { "blaze" };
    std::fs::copy(BLAZE, sandbox.path(&format!("stage/blaze-v1.5.0/{exe_name}"))).unwrap();

    let triple = blaze::toolchain::host_target_triple();
    let archive_name = format!("blaze-v1.5.0-{triple}.tar.gz");
    let tar_ok = Command::new("tar")
        .arg("-czf")
        .arg(dist.join(&archive_name))
        .arg("-C")
        .arg(sandbox.path("stage"))
        .arg("blaze-v1.5.0")
        .status()
        .expect("run tar");
    if !tar_ok.success() {
        return;
    }

    let archive_bytes = std::fs::read(dist.join(&archive_name)).unwrap();
    let digest = blaze::bpm::sha256_hex(&archive_bytes);
    std::fs::write(
        dist.join("SHA256SUMS.txt"),
        format!("{digest}  {archive_name}\n"),
    )
    .unwrap();

    // Verify local dist --check works cleanly offline.
    let chk = sandbox.run_in("dist", &["upgrade", "--check", "--local-dist", dist.to_str().unwrap()], &home);
    assert!(chk.status.success(), "{}", stderr(&chk));
    assert!(stdout(&chk).contains("Latest available:  v1.5.0"), "{}", stdout(&chk));

    // Apply offline upgrade into HOME/.blaze and verify stdlib + manifest were written.
    let upg = sandbox.run_in("dist", &["upgrade", "--force", "--local-dist", dist.to_str().unwrap()], &home);
    assert!(upg.status.success(), "{}", stderr(&upg));
    assert!(home.join(format!(".blaze/bin/{exe_name}")).is_file());
    assert!(home.join(".blaze/stdlib/hello_std.bl").is_file());
    assert!(home.join(".blaze/manifest.json").is_file());

    // Tampered archive checksum must be rejected before extracting.
    std::fs::write(
        dist.join("SHA256SUMS.txt"),
        format!("{}  {archive_name}\n", "0".repeat(64)),
    )
    .unwrap();
    let bad = sandbox.run_in("dist", &["upgrade", "--force", "--local-dist", dist.to_str().unwrap()], &home);
    assert!(!bad.status.success());
    assert!(stderr(&bad).contains("SHA-256 checksum mismatch"), "{}", stderr(&bad));
}

/// `input()` raises `EOFError` at end of input, so a read loop terminates, and
/// keeps the spaces the user typed (only the line ending is removed). It used to
/// return "" for ever, and a loop reading piped input never stopped.
#[test]
fn input_raises_eof_error_at_end_of_input() {
    use std::io::Write;
    use std::process::Stdio;
    let sandbox = Sandbox::new("input_eof");
    sandbox.write(
        "read.bl",
        "lines = []\n\
         while true {\n\
             try { lines.append(input()) } catch e (EOFError) { print(\"eof:\", e.message); break }\n\
         }\n\
         print(lines)\n",
    );
    let mut child = Command::new(BLAZE)
        .args(["run", "read.bl"])
        .current_dir(&sandbox.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to run blaze");
    child.stdin.take().unwrap().write_all(b"  padded  \r\nlast").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "eof: EOF when reading a line\n[\"  padded  \", \"last\"]\n"
    );
}

/// A traceback lists frames outermost first, as its header and Python say, and
/// each module frame names its own file and line. An enclosing run used to
/// write its position into the innermost frame, so in a chain of imports every
/// module frame was reported at the main script's line, in the main file.
#[test]
fn a_traceback_names_each_module_frame_in_order() {
    let sandbox = Sandbox::new("traceback_modules");
    sandbox
        .write("cyc_a.bl", "import cyc_b\nA = 1\n")
        .write("cyc_b.bl", "\nimport cyc_a\nB = 2\n")
        .write("main.bl", "print(1)\nimport cyc_a\n");
    let output = sandbox.run(&["run", "main.bl"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    let frames: Vec<&str> = err.lines().filter(|l| l.trim_start().starts_with("File ")).collect();
    assert_eq!(
        frames,
        [
            "  File \"main.bl\", line 2, in <main>",
            "  File \"cyc_a.bl\", line 1, in <module cyc_a>",
            "  File \"cyc_b.bl\", line 2, in <module cyc_b>",
        ],
        "{}",
        err
    );
    assert!(err.contains("RuntimeError: Circular import: cyc_a -> cyc_b -> cyc_a"), "{}", err);
}

#[test]
fn blaze_check_defaults_to_advisory_and_emits_warnings() {
    let sandbox = Sandbox::new("check_advisory");
    sandbox.write(
        "untyped.bl",
        "def add(a, b) {\n    return a + b\n}\nn: int = \"oops\"\nprint(add(1, 2))\n",
    );

    let default_run = sandbox.run(&["check", "untyped.bl"]);
    assert!(default_run.status.success(), "{}", stderr(&default_run));
    assert!(stdout(&default_run).contains("Advisory"), "{}", stdout(&default_run));
    assert!(stdout(&default_run).contains("warning"), "{}", stdout(&default_run));
    assert!(stderr(&default_run).contains("warning[W0001]"), "{}", stderr(&default_run));

    let strict_run = sandbox.run(&["check", "--strict", "untyped.bl"]);
    assert!(!strict_run.status.success());
    assert!(stderr(&strict_run).contains("error[E0003]"), "{}", stderr(&strict_run));
}
