//! The VS Code extension's JavaScript, run under Node against this build's
//! `blaze lsp`: the protocol client (vscode-blaze/test/client.test.js) and the
//! editor wiring through a stand-in `vscode` module (extension.test.js).
//!
//! Skipped when Node is not installed, as the C backend's differential test is
//! without a C compiler — the extension needs no npm packages, so Node itself is
//! the only requirement.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Far longer than the suite needs; a hung run fails instead of blocking CI.
const DEADLINE: Duration = Duration::from_secs(180);

#[test]
fn the_extension_tests_pass_under_node() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipping: node is not installed");
        return;
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("vscode-blaze");
    let mut child = Command::new("node")
        .args(["--test", "test/client.test.js", "test/extension.test.js"])
        .current_dir(&dir)
        .env("BLAZE", env!("CARGO_BIN_EXE_blaze"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run node");
    let started = Instant::now();
    while child.try_wait().expect("poll node").is_none() {
        if started.elapsed() > DEADLINE {
            let _ = child.kill();
            panic!("the extension tests did not finish within {:?}", DEADLINE);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let output = child.wait_with_output().expect("collect node output");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
