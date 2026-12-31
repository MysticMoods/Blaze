//! The Blaze interpreter for a web page.
//!
//! The page loads `blaze_playground.wasm`, writes a script and the text
//! `input()` should read into memory it got from [`blaze_alloc`], and calls
//! [`blaze_run`]. Output arrives as it is printed, through the `env.blaze_write`
//! import, so a long run shows progress; `blaze_run` returns 0 on success and 1
//! when the script failed, after writing the error. The engine is the embedded
//! one (`blaze::embed`): no files, network, processes, or threads, so a script
//! cannot reach anything outside the page. A runaway loop is stopped by the
//! step limit, or by the page terminating the Web Worker it runs in.
//!
//! The page also supplies the clock (`env.blaze_now`, `env.blaze_epoch`,
//! `env.blaze_sleep`), since this target has none: see `blaze::clock`.
//!
//! Use a fresh instance for each run. A trap (the browser's stack running out
//! on very deeply nested code) leaves this one's memory in an unknown state.
//!
//! No `wasm-bindgen`: three numbers cross each way, which a plain C-style
//! interface does with nothing extra to download.

use blaze_core::embed::{Capability, Engine, Limits};
use std::cell::RefCell;
use std::rc::Rc;

/// Enough for a few seconds of work, so a forgotten loop ends with an error
/// rather than needing the Stop button.
const STEP_LIMIT: u64 = 200_000_000;

#[cfg(target_family = "wasm")]
mod host {
    #[link(wasm_import_module = "env")]
    extern "C" {
        /// Show `len` bytes of UTF-8 at `ptr`; `stream` is 1 for output, 2 for
        /// errors, 3 for a line of input being echoed.
        pub fn blaze_write(stream: u32, ptr: *const u8, len: usize);
        /// Fill `len` bytes at `ptr` with random bytes (`crypto.getRandomValues`).
        pub fn blaze_random(ptr: *mut u8, len: usize);
        /// Seconds on a clock that never goes backwards (`performance.now() / 1000`).
        pub fn blaze_now() -> f64;
        /// Seconds since the Unix epoch (`Date.now() / 1000`).
        pub fn blaze_epoch() -> f64;
        /// Block for this many seconds.
        pub fn blaze_sleep(seconds: f64);
    }

    pub fn install_clock() {
        blaze_core::clock::install(blaze_core::clock::Hooks {
            monotonic: || unsafe { blaze_now() },
            epoch: || unsafe { blaze_epoch() },
            sleep: |s| unsafe { blaze_sleep(s) },
        });
    }

    /// getrandom's hook for a target with no OS: `random` and `rand` end up here.
    #[no_mangle]
    unsafe extern "Rust" fn __getrandom_v03_custom(dest: *mut u8, len: usize) -> Result<(), getrandom::Error> {
        blaze_random(dest, len);
        Ok(())
    }
}

fn write(stream: u32, text: &str) {
    #[cfg(target_family = "wasm")]
    unsafe {
        host::blaze_write(stream, text.as_ptr(), text.len())
    }
    #[cfg(not(target_family = "wasm"))]
    if stream == 2 {
        eprint!("{text}")
    } else {
        print!("{text}")
    }
}

/// Run `source` in a fresh interpreter, sending its output to `write`, with
/// `input()` reading the lines of `stdin`. Returns whether it succeeded; a
/// failure has already been written.
pub fn run(source: &str, stdin: &str) -> bool {
    // A panic is a bug in the interpreter, but the page should still say what it was.
    std::panic::set_hook(Box::new(|info| write(2, &format!("internal error: {info}\n"))));
    #[cfg(target_family = "wasm")]
    host::install_clock();
    let mut engine = Engine::with_capabilities(&[Capability::Stdin]);
    engine.set_file_name("main.bl");
    engine.set_output(|s| write(1, s));
    let lines = Rc::new(RefCell::new(
        stdin.split_inclusive('\n').map(str::to_string).collect::<Vec<_>>().into_iter(),
    ));
    // Echo each line as it is read, as a terminal does, so a prompt and its
    // answer show together: `What is your name? Ada`. Stream 3 is echoed input.
    engine.set_input(move || {
        let line = lines.borrow_mut().next()?;
        write(3, &line);
        if !line.ends_with('\n') {
            write(3, "\n");
        }
        Some(line)
    });
    engine.set_limits(Limits { steps: Some(STEP_LIMIT), ..Limits::default() });
    match engine.run(source) {
        Ok(()) => true,
        Err(e) => {
            let text = match &e.traceback {
                Some(tb) => format!("{tb}\n"),
                None => format!("{e}\n"),
            };
            write(2, &text);
            false
        }
    }
}

/// Memory for the page to write a script into.
#[no_mangle]
pub extern "C" fn blaze_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len.max(1));
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// Give back memory from [`blaze_alloc`].
///
/// # Safety
/// `ptr` and `len` must be exactly what one `blaze_alloc` call returned and was given.
#[no_mangle]
pub unsafe extern "C" fn blaze_free(ptr: *mut u8, len: usize) {
    drop(Vec::from_raw_parts(ptr, 0, len.max(1)));
}

/// Run the UTF-8 script at `src`, with `input()` reading the UTF-8 text at
/// `stdin` line by line. 0 if it succeeded, 1 if not, 2 if either was not UTF-8.
///
/// # Safety
/// `src` and `stdin` must point at `src_len` and `stdin_len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn blaze_run(src: *const u8, src_len: usize, stdin: *const u8, stdin_len: usize) -> u32 {
    let text = |ptr: *const u8, len: usize| std::str::from_utf8(std::slice::from_raw_parts(ptr, len));
    match (text(src, src_len), text(stdin, stdin_len)) {
        (Ok(source), Ok(stdin)) => {
            if run(source, stdin) {
                0
            } else {
                1
            }
        }
        _ => {
            write(2, "the script or its input is not valid UTF-8\n");
            2
        }
    }
}
