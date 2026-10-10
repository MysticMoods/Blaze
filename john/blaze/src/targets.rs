// src/targets.rs
//! Positional file resolution, and the `blaze compile [target] <file>` pipeline.
//!
//! Every target starts the same way — transpile to C via [`crate::codegen`] —
//! and then differs only in what it hands that C to. So the shared work lives in
//! [`transpile_to_c`] and each target is a small function over its output.
//!
//! # The honest limit
//!
//! The C backend covers a **subset** of Blaze: assignment, `if`/`while`/`for`,
//! `return`, `def`, the arithmetic and comparison operators, and
//! `print`/`len`/`range`. Anything else is refused with a line and column rather
//! than lowered incorrectly. That refusal happens before any toolchain runs, so
//! `blaze compile exe big_program.bl` fails fast and says what it could not
//! translate — it does not hand a C compiler something that would build cleanly
//! and behave differently.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A native executable format `blaze run` hands to the operating system rather
/// than reading as source.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ExecutableFormat {
    Elf,
    /// Windows PE — which is also what a bundle built by `blaze compile bundle`
    /// is on Windows; bundles on the other platforms are ELF or Mach-O.
    Pe,
    MachO,
    /// A universal ("fat") Mach-O holding several architectures.
    MachOFat,
}

/// Identify a native executable by its header, or `None` for anything else.
///
/// Every check reads a real header structure, not a loose byte pattern, because
/// the cost of a false positive is refusing to run a valid script: `MZ = 5` is a
/// legal first line of Blaze, and a NUL can sit in a comment. So PE needs the
/// `PE\0\0` signature at the offset the DOS header names, ELF needs a sane
/// identification block, and a fat Mach-O needs a plausible architecture count
/// (Java class files share its magic, but their next word is a version >= 45).
///
/// A path ending in `.bl` is never an executable: the user named a source file,
/// and that is what it is treated as, whatever its bytes are.
pub fn executable_format(path: &Path) -> Option<ExecutableFormat> {
    use std::io::{Read, Seek, SeekFrom};

    if is_source_path(path) {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut header = [0u8; 64];
    let mut n = 0;
    while n < header.len() {
        match file.read(&mut header[n..]) {
            Ok(0) => break,
            Ok(read) => n += read,
            Err(_) => return None,
        }
    }
    let header = &header[..n];
    let be32 = |at: usize| u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);

    if n >= 7
        && header[..4] == *b"\x7fELF"
        && matches!(header[4], 1 | 2) // 32- or 64-bit
        && matches!(header[5], 1 | 2) // little- or big-endian
        && header[6] == 1 // ELF version
    {
        return Some(ExecutableFormat::Elf);
    }
    if n >= 4 && matches!(be32(0), 0xfeed_face | 0xfeed_facf | 0xcefa_edfe | 0xcffa_edfe) {
        return Some(ExecutableFormat::MachO);
    }
    if n >= 8 && be32(0) == 0xcafe_babe && (1..=30).contains(&be32(4)) {
        return Some(ExecutableFormat::MachOFat);
    }
    if n >= 64 && header[..2] == *b"MZ" {
        let pe_offset = u32::from_le_bytes([header[0x3c], header[0x3d], header[0x3e], header[0x3f]]);
        let mut signature = [0u8; 4];
        if file.seek(SeekFrom::Start(u64::from(pe_offset))).is_ok()
            && file.read_exact(&mut signature).is_ok()
            && signature == *b"PE\0\0"
        {
            return Some(ExecutableFormat::Pe);
        }
    }
    None
}

/// Whether `path` is a native executable. See [`executable_format`].
pub fn is_binary_executable(path: &Path) -> bool {
    executable_format(path).is_some()
}

/// A path the user spelled as Blaze source.
pub fn is_source_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "bl")
}

/// Resolve a positional `<file>` argument to a path that exists.
///
/// `blaze run app` should find `app.bl`, and `blaze run app.bl` should keep
/// working. The rules, in order:
///
/// 1. A name ending in `.bl` is that file and nothing else.
/// 2. Otherwise, if `<name>` exists and is a native executable while `<name>.bl`
///    also exists, the source wins — the usual case being a script and the
///    binary `blaze compile host` built from it, side by side.
/// 3. Otherwise the exact name wins if it exists, so a source file genuinely
///    called `app` is reachable and the suffix is never forced on.
/// 4. Otherwise `<name>.bl`.
pub fn resolve_blaze_file(input: &str) -> Result<PathBuf, String> {
    let exact = Path::new(input);
    if input.ends_with(".bl") {
        if exact.is_file() {
            return Ok(exact.to_path_buf());
        }
        return Err(format!("Error: Target file '{}' not found.", input));
    }

    let suffixed = PathBuf::from(format!("{}.bl", input));
    if exact.is_file() {
        if is_binary_executable(exact) && suffixed.is_file() {
            return Ok(suffixed);
        }
        return Ok(exact.to_path_buf());
    }

    if suffixed.is_file() {
        return Ok(suffixed);
    }
    Err(format!(
        "Error: Target file '{}' or '{}.bl' not found.",
        input, input
    ))
}

/// What `blaze compile` should produce.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    /// Transpiled C source, and nothing else. The default.
    C,
    /// A native executable for the machine doing the compiling.
    Host,
    /// A Windows `.exe`, cross-compiled when the host is not Windows.
    Exe,
    /// Assembly, via the system compiler's `-S`.
    Asm,
    /// Android package. A stub: it reports what it would need.
    Apk,
    /// macOS disk image. A stub: it reports what it would need.
    Dmg,
    /// The interpreter with the script appended to it: one self-contained
    /// executable that runs the **whole** language, not the C subset.
    Bundle,
}

impl Target {
    /// The keyword, if this argument names a target.
    ///
    /// Returning `None` rather than erroring is what lets `blaze compile app`
    /// treat its single argument as a filename.
    pub fn parse(word: &str) -> Option<Target> {
        match word {
            "c" => Some(Target::C),
            "host" => Some(Target::Host),
            "exe" => Some(Target::Exe),
            "asm" => Some(Target::Asm),
            "apk" => Some(Target::Apk),
            "dmg" => Some(Target::Dmg),
            "bundle" => Some(Target::Bundle),
            _ => None,
        }
    }

    pub const ALL: &'static str = "c, host, exe, asm, apk, dmg, bundle";

    /// Whether this target lowers the program to C.
    ///
    /// `bundle` is the one that does not: it ships the interpreter rather than
    /// translating anything, which is exactly why it is not limited to the
    /// backend's subset. Every other target must go through the subset check
    /// before a toolchain is invoked.
    fn lowers_to_c(self) -> bool {
        !matches!(self, Target::Bundle)
    }
}

/// `blaze compile [target] <file>`.
///
/// One argument is always the file, so a script named `host.bl` still compiles
/// with `blaze compile host` — the target keyword is only read when a second
/// argument follows it.
pub fn run(args: &[String]) -> bool {
    let (target, input) = match args {
        [file] => (Target::C, file),
        [word, file] => match Target::parse(word) {
            Some(target) => (target, file),
            None => {
                eprintln!("Unknown compile target '{}'. Expected one of: {}", word, Target::ALL);
                return false;
            }
        },
        _ => {
            eprintln!("Usage: blaze compile [{}] <file>", Target::ALL);
            return false;
        }
    };

    let source = match resolve_blaze_file(input) {
        Ok(path) => path,
        Err(message) => {
            eprintln!("{}", message);
            return false;
        }
    };

    // `bundle` carries the interpreter, so there is nothing to lower and no
    // subset to be limited by. Every other target goes through the C backend,
    // which is where an unsupported construct is reported -- once, before any
    // toolchain runs.
    if !target.lowers_to_c() {
        return build_bundle(&source);
    }

    let c_path = match transpile_to_c(&source) {
        Some(path) => path,
        None => return false,
    };

    match target {
        Target::C => {
            println!("Wrote {}", c_path.display());
            eprintln!("Note: this writes C source; it does not invoke a C compiler.");
            true
        }
        Target::Host => build_native(&c_path, &output_path(&source, host_exe_suffix()), &[]),
        Target::Exe => build_windows(&c_path, &output_path(&source, "exe")),
        Target::Asm => build_assembly(&c_path, &source),
        Target::Apk => build_apk(&c_path, &source),
        Target::Dmg => build_dmg(&c_path, &source),
        Target::Bundle => unreachable!("handled above, before the C backend"),
    }
}

/// Copy this interpreter and append the script to the copy.
///
/// The result runs the **entire** language -- classes, generators, `match`,
/// async, imports, the whole standard library -- because nothing is translated:
/// the binary *is* the interpreter, carrying its program.
///
/// The payload is the script's **source**, not bytecode, and that is deliberate.
/// Bytecode would need a serialization format for `Instruction` and `Value` and
/// a version check to go with it, and `thread.spawn` re-compiles the original
/// source in each new thread -- so the source has to be there for threads to
/// work at all. The cost is that the script is readable inside the executable;
/// this bundles, it does not obfuscate.
fn build_bundle(source: &Path) -> bool {
    let name = source.display().to_string();
    let code = match std::fs::read_to_string(source) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("❌ Failed to read {}: {}", name, e);
            return false;
        }
    };

    // Refuse to bundle something that will not run. The error is far cheaper
    // here than after shipping.
    if crate::parse_program(&code, &name).is_none() {
        return false;
    }

    let interpreter = match std::env::current_exe() {
        Ok(path) => path,
        Err(e) => {
            eprintln!("❌ Could not locate the interpreter to bundle: {}", e);
            return false;
        }
    };
    let out = output_path(source, host_exe_suffix());
    if let Err(e) = std::fs::copy(&interpreter, &out) {
        eprintln!("❌ Failed to write {}: {}", out.display(), e);
        return false;
    }
    if let Err(e) = crate::bundle::append_payload(&out, &code) {
        eprintln!("❌ Failed to append the script to {}: {}", out.display(), e);
        let _ = std::fs::remove_file(&out);
        return false;
    }

    let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    println!("Wrote {} ({} MB)", out.display(), size / (1024 * 1024));
    eprintln!("Note: this bundles the interpreter with your script.");
    eprintln!("      Self-contained and runs the whole language, but not native code.");
    true
}

/// Lex, parse, check against the backend's subset, and write `<file>.c`.
///
/// Returns the path written, or `None` after reporting why it could not be.
fn transpile_to_c(source: &Path) -> Option<PathBuf> {
    let name = source.display().to_string();
    let code = match std::fs::read_to_string(source) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("❌ Failed to read {}: {}", name, e);
            return None;
        }
    };

    let ast = crate::parse_program(&code, &name)?;

    // The backend covers a subset. Emitting C that quietly drops a construct is
    // worse than not compiling at all.
    let unsupported = crate::codegen::unsupported_constructs(&ast);
    if !unsupported.is_empty() {
        crate::report_unsupported(&code, &name, &unsupported);
        return None;
    }

    let mut transpiler = crate::codegen::Codegen::new();
    let c_code = transpiler.transpile(&ast.functions, &ast.classes, &ast.statements);

    let c_path = source.with_extension("c");
    if let Err(e) = std::fs::write(&c_path, c_code) {
        eprintln!("❌ Failed to write {}: {}", c_path.display(), e);
        return None;
    }
    Some(c_path)
}

/// `<source>` with a new extension, or with none at all on Unix.
fn output_path(source: &Path, extension: &str) -> PathBuf {
    if extension.is_empty() {
        source.with_extension("")
    } else {
        source.with_extension(extension)
    }
}

fn host_exe_suffix() -> &'static str {
    if cfg!(windows) {
        "exe"
    } else {
        ""
    }
}

/// The first of `candidates` that is on `PATH`.
///
/// Probed with `--version` rather than by searching `PATH` by hand, so a shim or
/// an alias counts. MSVC's `cl` has no `--version` and prints its banner for a
/// bare invocation, which is why it is probed with no argument.
fn find_tool(candidates: &[&str]) -> Option<String> {
    for name in candidates {
        let probe = if *name == "cl" {
            Command::new(name).output()
        } else {
            Command::new(name).arg("--version").output()
        };
        if probe.is_ok() {
            return Some((*name).to_string());
        }
    }
    None
}

/// The C compilers to try for this host, most idiomatic first.
fn host_compilers() -> &'static [&'static str] {
    if cfg!(windows) {
        // `cl` last: it needs a Developer Command Prompt for its environment, so
        // a plain shell is far likelier to have a working MinGW gcc or clang.
        &["gcc", "clang", "cl"]
    } else if cfg!(target_os = "macos") {
        &["clang", "gcc", "cc"]
    } else {
        &["gcc", "clang", "cc"]
    }
}

fn is_msvc(compiler: &str) -> bool {
    compiler == "cl" || compiler.ends_with("cl.exe")
}

/// Invoke `compiler` on `c_path`, writing `output`, and report the result.
fn invoke(compiler: &str, c_path: &Path, output: &Path, extra: &[&str]) -> bool {
    let mut command = Command::new(compiler);
    if is_msvc(compiler) {
        // MSVC spells everything differently: `/Fe:` for the executable, `/Fa`
        // for assembly, and no `-o` at all.
        command.arg("/nologo").arg(c_path);
        if extra.contains(&"-S") {
            command.arg("/FA").arg(format!("/Fa{}", output.display()));
        } else {
            command.arg(format!("/Fe:{}", output.display()));
        }
    } else {
        command.arg(c_path).args(extra).arg("-o").arg(output);
        // The transpiled runtime calls into libm.
        if !cfg!(windows) {
            command.arg("-lm");
        }
    }

    let described = format!("{} {}", compiler, c_path.display());
    match command.status() {
        Ok(status) if status.success() => {
            println!("Wrote {}", output.display());
            true
        }
        Ok(status) => {
            eprintln!("❌ {} failed with {}", described, status);
            false
        }
        Err(e) => {
            eprintln!("❌ Could not run {}: {}", compiler, e);
            false
        }
    }
}

fn build_native(c_path: &Path, output: &Path, extra: &[&str]) -> bool {
    match find_tool(host_compilers()) {
        Some(compiler) => invoke(&compiler, c_path, output, extra),
        None => {
            eprintln!(
                "❌ No C compiler found. Tried: {}.",
                host_compilers().join(", ")
            );
            eprintln!("   {} was written; compile it yourself.", c_path.display());
            false
        }
    }
}

fn build_windows(c_path: &Path, output: &Path) -> bool {
    if cfg!(windows) {
        return build_native(c_path, output, &[]);
    }
    // Cross-compiling. MinGW is the only toolchain that produces a PE binary
    // from a Unix host without a full SDK.
    const MINGW: &[&str] = &["x86_64-w64-mingw32-gcc", "x86_64-w64-mingw32-clang"];
    match find_tool(MINGW) {
        Some(compiler) => invoke(&compiler, c_path, output, &[]),
        None => {
            eprintln!("❌ No MinGW cross-compiler found. Tried: {}.", MINGW.join(", "));
            eprintln!("   Install one (Debian/Ubuntu: `apt install gcc-mingw-w64-x86-64`),");
            eprintln!("   or use `blaze compile host` to build for this machine instead.");
            false
        }
    }
}

fn build_assembly(c_path: &Path, source: &Path) -> bool {
    // `.asm` is what MSVC writes and `.s` is what everything else writes, so the
    // extension follows the compiler rather than the host.
    let compiler = match find_tool(host_compilers()) {
        Some(compiler) => compiler,
        None => {
            eprintln!("❌ No C compiler found. Tried: {}.", host_compilers().join(", "));
            return false;
        }
    };
    let extension = if is_msvc(&compiler) { "asm" } else { "s" };
    invoke(&compiler, c_path, &output_path(source, extension), &["-S"])
}

// --- experimental targets -----------------------------------------------------
//
// Both are stubs, and say so. They do the part that is real -- the C is already
// written by the time they run -- and then report exactly which tool is missing
// rather than pretending to package something.

fn build_apk(c_path: &Path, source: &Path) -> bool {
    eprintln!("⚠️  `apk` is an experimental target and is not finished.");

    let ndk = std::env::var("ANDROID_NDK_HOME")
        .or_else(|_| std::env::var("ANDROID_NDK_ROOT"))
        .ok();
    let Some(ndk) = ndk else {
        eprintln!("❌ Android NDK not configured.");
        eprintln!("   Set ANDROID_NDK_HOME (or ANDROID_NDK_ROOT) to your NDK install.");
        eprintln!("   {} was written and is valid C.", c_path.display());
        return false;
    };

    // stderr, with the rest of the report: stdout is the program's output.
    eprintln!("NDK found at {}", ndk);
    eprintln!("❌ Not implemented past this point. Still needed:");
    eprintln!("   - a NativeActivity entry point; the transpiled C has a plain `main`");
    eprintln!("   - an AndroidManifest.xml and resource table (aapt2)");
    eprintln!("   - a per-ABI clang invocation, then zipalign and apksigner");
    eprintln!("   Target would be {}", output_path(source, "apk").display());
    false
}

fn build_dmg(c_path: &Path, source: &Path) -> bool {
    eprintln!("⚠️  `dmg` is an experimental target and is not finished.");

    if !cfg!(target_os = "macos") {
        eprintln!("❌ A .dmg can only be built on macOS: it needs `hdiutil`, which");
        eprintln!("   ships with the OS and has no cross-platform equivalent.");
        eprintln!("   {} was written and is valid C.", c_path.display());
        return false;
    }
    if find_tool(&["hdiutil"]).is_none() {
        eprintln!("❌ `hdiutil` not found on PATH, although the host is macOS.");
        return false;
    }

    eprintln!("❌ Not implemented past this point. Still needed:");
    eprintln!("   - a Mach-O binary via clang (that part `blaze compile host` already does)");
    eprintln!("   - a .app bundle: Contents/MacOS, Contents/Info.plist");
    eprintln!("   - hdiutil create, or create-dmg for a styled image");
    eprintln!("   Target would be {}", output_path(source, "dmg").display());
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_target_keyword_parses_and_nothing_else_does() {
        assert_eq!(Target::parse("c"), Some(Target::C));
        assert_eq!(Target::parse("host"), Some(Target::Host));
        assert_eq!(Target::parse("exe"), Some(Target::Exe));
        assert_eq!(Target::parse("asm"), Some(Target::Asm));
        assert_eq!(Target::parse("apk"), Some(Target::Apk));
        assert_eq!(Target::parse("dmg"), Some(Target::Dmg));
        // A filename must not be mistaken for a target.
        assert_eq!(Target::parse("app"), None);
        assert_eq!(Target::parse("app.bl"), None);
        assert_eq!(Target::parse("C"), None);
    }

    /// The exact string wins, so a file really called `app` stays reachable and
    /// the suffix is never forced on.
    #[test]
    fn resolution_prefers_the_exact_name_then_adds_bl() {
        let dir = std::env::temp_dir().join("blaze_resolve_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();

        std::fs::write("app.bl", "print(1)").unwrap();
        assert_eq!(resolve_blaze_file("app").unwrap(), PathBuf::from("app.bl"));
        assert_eq!(resolve_blaze_file("app.bl").unwrap(), PathBuf::from("app.bl"));

        std::fs::write("bare", "print(1)").unwrap();
        assert_eq!(resolve_blaze_file("bare").unwrap(), PathBuf::from("bare"));

        // A directory is not a file, so it must not resolve.
        std::fs::create_dir("adir").unwrap();
        assert!(resolve_blaze_file("adir").is_err());

        std::env::set_current_dir(previous).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn executable_formats_are_read_from_real_headers() {
        let dir = std::env::temp_dir().join("blaze_executable_format_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let probe = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            executable_format(&path)
        };

        // A minimal PE: the DOS header's `e_lfanew` (at 0x3c) names the offset of
        // the `PE\0\0` signature.
        let mut pe = vec![0u8; 0x48];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c] = 0x40;
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        assert_eq!(probe("pe", &pe), Some(ExecutableFormat::Pe));
        // `MZ` alone is two letters of text, and `MZ = 5` is valid Blaze.
        assert_eq!(probe("mz_text", b"MZ = 5\nprint(MZ)\n"), None);
        let mut no_signature = pe.clone();
        no_signature[0x40..0x44].copy_from_slice(b"XXXX");
        assert_eq!(probe("mz_no_pe", &no_signature), None);

        assert_eq!(
            probe("elf", b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0"),
            Some(ExecutableFormat::Elf)
        );
        assert_eq!(probe("elf_bad_class", b"\x7fELF\x09\x01\x01\0"), None);

        assert_eq!(probe("macho", b"\xcf\xfa\xed\xfe\x07\0\0\x01"), Some(ExecutableFormat::MachO));
        assert_eq!(probe("fat", b"\xca\xfe\xba\xbe\0\0\0\x02"), Some(ExecutableFormat::MachOFat));
        // A Java class file shares the fat magic; its next word is a version.
        assert_eq!(probe("java", b"\xca\xfe\xba\xbe\0\0\0\x34"), None);

        // Text containing a NUL is not an executable either.
        assert_eq!(probe("nul_text", b"print(1)\n# \0\n"), None);
        assert_eq!(probe("empty", b""), None);

        // A `.bl` path is source whatever it holds.
        assert_eq!(probe("disguised.bl", &pe), None);

        // And the real thing: this test binary is a native executable.
        let me = std::env::current_exe().unwrap();
        assert!(is_binary_executable(&me), "{}", me.display());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_and_source_collision_prefers_blaze_source() {
        let dir = std::env::temp_dir().join("blaze_binary_collision_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let app_path = dir.join("app");
        let app_bl_path = dir.join("app.bl");

        // Write binary executable `app` (e.g. mock ELF)
        std::fs::write(&app_path, b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0").unwrap();
        // Write blaze source `app.bl`
        std::fs::write(&app_bl_path, "print(\"source\")").unwrap();

        // Given "app", resolver must prefer "app.bl" over the binary executable "app"
        assert_eq!(
            resolve_blaze_file(app_path.to_str().unwrap()).unwrap(),
            app_bl_path
        );

        // If app.bl is removed, binary executable "app" still resolves
        std::fs::remove_file(&app_bl_path).unwrap();
        assert_eq!(
            resolve_blaze_file(app_path.to_str().unwrap()).unwrap(),
            app_path
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_names_both_candidates() {
        let err = resolve_blaze_file("definitely_not_here").unwrap_err();
        assert_eq!(
            err,
            "Error: Target file 'definitely_not_here' or 'definitely_not_here.bl' not found."
        );
        // ...but not "'x.bl' or 'x.bl.bl'".
        let err = resolve_blaze_file("definitely_not_here.bl").unwrap_err();
        assert_eq!(err, "Error: Target file 'definitely_not_here.bl' not found.");
    }

    #[test]
    fn an_output_path_swaps_the_extension() {
        assert_eq!(output_path(Path::new("app.bl"), "exe"), PathBuf::from("app.exe"));
        assert_eq!(output_path(Path::new("app.bl"), "s"), PathBuf::from("app.s"));
        // An empty extension is the Unix executable, which has none.
        assert_eq!(output_path(Path::new("app.bl"), ""), PathBuf::from("app"));
        assert_eq!(
            output_path(Path::new("dir/app.bl"), "apk"),
            PathBuf::from("dir/app.apk")
        );
    }
}
