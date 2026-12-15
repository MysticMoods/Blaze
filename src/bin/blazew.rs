//! Windowed launcher for the IDLE editor.
//!
//! Its only job is to re-exec `blaze.exe idle` without a console window, so the
//! GUI can be started from a shortcut. Windows-only; on other platforms this
//! builds as a stub that explains itself, since Cargo has no way to skip a
//! binary target per-platform.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let mut exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("blazew.exe"));
    exe.set_file_name("blaze.exe");

    // Anything passed through is a file to open, so a shortcut *and* a "open
    // with" on a `.bl` both land in the editor.
    let _ = Command::new(exe)
        .arg("idle")
        .args(std::env::args_os().skip(1))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("blazew is a Windows-only launcher for the IDLE editor; run `blaze` instead.");
    std::process::exit(1);
}
