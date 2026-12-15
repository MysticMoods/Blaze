//! Every program in `examples/` runs, prints exactly its committed `.out`, and
//! draws no warning from the checker.
//!
//! The examples are what a newcomer runs first, so they are held to the same
//! standard as `tests/cases/`: a change that breaks one, or changes what it
//! prints, fails here rather than being discovered by the reader. After an
//! intended change, `BLESS=1 cargo test --test examples` rewrites the `.out`
//! files -- read the diff.

use std::path::Path;
use std::process::Command;

const BLAZE: &str = env!("CARGO_BIN_EXE_blaze");

#[test]
fn every_example_runs_cleanly_and_prints_what_it_should() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut scripts: Vec<_> = std::fs::read_dir(&dir)
        .expect("examples/ exists")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "bl"))
        .collect();
    scripts.sort();
    assert!(!scripts.is_empty(), "no examples found in {}", dir.display());

    let bless = std::env::var_os("BLESS").is_some();
    let mut failures = Vec::new();
    for script in &scripts {
        let output = Command::new(BLAZE)
            .arg("run")
            .arg(script)
            .output()
            .expect("failed to run blaze");
        let name = script.file_name().unwrap().to_string_lossy().into_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            failures.push(format!("{name}: exited with {}\n{stderr}", output.status));
            continue;
        }
        // An example is the language at its best; a warning in one is either
        // a bug in the example or a false positive in the checker.
        if !stderr.trim().is_empty() {
            failures.push(format!("{name}: wrote to stderr\n{stderr}"));
        }
        let expected_path = script.with_extension("out");
        if bless {
            std::fs::write(&expected_path, &stdout).unwrap();
            continue;
        }
        match std::fs::read_to_string(&expected_path) {
            Ok(expected) if expected.replace("\r\n", "\n") == stdout => {}
            Ok(_) => failures.push(format!(
                "{name}: output differs from {} (BLESS=1 to accept)",
                expected_path.display()
            )),
            Err(_) => failures.push(format!("{name}: no {} committed", expected_path.display())),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
