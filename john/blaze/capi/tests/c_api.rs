//! Compile `api.c` against the real `libblaze` and run it: the C interface as
//! a C program sees it, through the header and the shared library, rather than
//! through Rust calls that would skip both.
//!
//! Skipped when no C compiler is on PATH, as `tests/c_backend.rs` is, and on
//! Windows, where `api.c`'s pthreads are not available.

use std::path::PathBuf;
use std::process::Command;

fn c_compiler() -> Option<&'static str> {
    ["cc", "gcc", "clang"]
        .into_iter()
        .find(|cc| Command::new(cc).arg("--version").output().is_ok_and(|o| o.status.success()))
}

#[test]
fn the_c_interface_works_from_c() {
    if cfg!(windows) {
        eprintln!("skipped: api.c uses pthreads");
        return;
    }
    let Some(cc) = c_compiler() else {
        eprintln!("skipped: no C compiler on PATH");
        return;
    };
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    // `cargo test` builds a cdylib's tests but not the cdylib itself.
    let built = Command::new(env!("CARGO"))
        .args(["build", "-p", "blaze-capi", "--quiet"])
        .current_dir(&crate_dir)
        .status()
        .expect("run cargo");
    assert!(built.success(), "building libblaze failed");

    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate_dir.join("..").join("target"));
    let lib_dir = target.join("debug");

    // Once plainly, and once under AddressSanitizer where the compiler has
    // it: it intercepts malloc and free, which Rust's allocator uses too, so
    // a use-after-free, a double free, or a leak on either side of the
    // boundary fails the run. (A leak planted in api.c is reported.)
    run_api_c(cc, &crate_dir, &lib_dir, &lib_dir.join("blaze_capi_test"), &[]);
    let sanitizer_ok = Command::new(cc)
        .args(["-fsanitize=address", "-x", "c", "-", "-o"])
        .arg(lib_dir.join("blaze_asan_probe"))
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().expect("piped").write_all(b"int main(void) { return 0; }")?;
            child.wait()
        })
        .is_ok_and(|status| status.success());
    if sanitizer_ok {
        run_api_c(cc, &crate_dir, &lib_dir, &lib_dir.join("blaze_capi_asan"), &["-fsanitize=address", "-g"]);
    } else {
        eprintln!("note: {} has no AddressSanitizer; ran api.c without it", cc);
    }
}

fn run_api_c(cc: &str, crate_dir: &std::path::Path, lib_dir: &std::path::Path, program: &std::path::Path, extra: &[&str]) {
    let compiled = Command::new(cc)
        .args(extra)
        .arg(crate_dir.join("tests").join("api.c"))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg("-L")
        .arg(lib_dir)
        .arg("-lblaze_embed")
        .arg("-lpthread")
        // usleep, under a strict standard.
        .arg("-D_DEFAULT_SOURCE")
        .arg("-Wall")
        .arg("-Werror")
        .arg(format!("-Wl,-rpath,{}", lib_dir.display()))
        .arg("-o")
        .arg(program)
        .output()
        .expect("run the C compiler");
    assert!(
        compiled.status.success(),
        "api.c did not compile against blaze.h:\n{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let mut run = Command::new(program);
    // Leak checking is Linux's; macOS's AddressSanitizer refuses the option.
    if cfg!(target_os = "linux") {
        run.env("ASAN_OPTIONS", "detect_leaks=1");
    }
    let ran = run
        .output()
        .expect("run the C program");
    assert!(
        ran.status.success(),
        "api.c failed:\n{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "ok\n");
}
