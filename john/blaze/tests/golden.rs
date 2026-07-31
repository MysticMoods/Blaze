//! Golden-output tests.
//!
//! Each `tests/cases/<name>.bl` is executed and its stdout compared byte-for-byte
//! against `tests/cases/<name>.out`. Unlike `blaze test` — which only checks that a
//! script does not error — a wrong *answer* fails here.
//!
//! Blaze is a binary-only crate, so the interpreter is driven as a subprocess via
//! the `CARGO_BIN_EXE_blaze` path that Cargo provides to integration tests.
//!
//! To regenerate every expectation after an intentional change:
//!
//! ```text
//! BLESS=1 cargo test --test golden
//! ```
//!
//! Cases must be deterministic and must not touch the network, the clock, or the
//! host OS; non-hermetic scripts belong in `tests/test_*.bl` instead.

use std::path::{Path, PathBuf};
use std::process::Command;

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases")
}

/// A case carrying this marker has expectations produced by *another*
/// implementation — CPython — rather than by Blaze.
///
/// `BLESS=1` must not touch those. Overwriting them with Blaze's own output
/// would turn a real divergence into a silently updated file, which is the one
/// failure the comparison exists to catch. Regenerate them with the scripts in
/// `tests/tools/` instead.
const EXTERNAL_MARKER: &str = "# golden: cpython-derived";

fn is_externally_derived(script: &Path) -> bool {
    std::fs::read_to_string(script)
        .map(|s| s.lines().any(|l| l.trim() == EXTERNAL_MARKER))
        .unwrap_or(false)
}

/// Normalize line endings so goldens are identical on Windows and Unix.
fn normalize(s: &str) -> String {
    s.replace("\r\n", "\n")
}

fn run_case(script: &Path) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .arg("run")
        .arg(script)
        .current_dir(cases_dir())
        .output()
        .unwrap_or_else(|e| panic!("failed to launch blaze for {}: {e}", script.display()));

    let stdout = normalize(&String::from_utf8_lossy(&output.stdout));
    let stderr = normalize(&String::from_utf8_lossy(&output.stderr));

    // Scripts here are expected to succeed; surface stderr rather than silently
    // comparing against empty output.
    assert!(
        output.status.success(),
        "{} exited with {:?}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        script.display(),
        output.status.code()
    );
    stdout
}

#[test]
fn golden_cases_match() {
    let dir = cases_dir();
    let bless = std::env::var("BLESS").is_ok();

    let mut scripts: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "bl"))
        // `_`-prefixed files are scratch; ignore them so a stray file cannot
        // break the run.
        .filter(|p| {
            !p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('_'))
        })
        .collect();
    scripts.sort();

    assert!(!scripts.is_empty(), "no .bl cases found in {}", dir.display());

    let mut failures = Vec::new();
    for script in &scripts {
        let actual = run_case(script);
        let expected_path = script.with_extension("out");

        if bless {
            if is_externally_derived(script) {
                // Left alone deliberately: still compared below, so a real
                // divergence fails the run instead of being blessed away.
                eprintln!(
                    "not blessing {} — its expectations come from CPython; \
                     regenerate with tests/tools/",
                    script.file_name().unwrap_or_default().to_string_lossy()
                );
            } else {
                std::fs::write(&expected_path, &actual).expect("failed to write golden file");
                continue;
            }
        }

        let expected = match std::fs::read_to_string(&expected_path) {
            Ok(s) => normalize(&s),
            Err(_) => {
                failures.push(format!(
                    "{}: missing golden file (run with BLESS=1 to create it)",
                    script.display()
                ));
                continue;
            }
        };

        if actual != expected {
            failures.push(format!(
                "{}:\n--- expected ---\n{expected}\n--- actual ---\n{actual}",
                script.display()
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "{} golden case(s) failed:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// Run a throwaway script, returning (success, stderr).
///
/// These are written outside `tests/cases/` on purpose: Cargo runs tests in
/// parallel, and a temp file inside the cases directory would race with
/// `golden_cases_match`'s directory scan.
fn run_scratch(name: &str, source: &str) -> (bool, String) {
    let path = std::env::temp_dir().join(format!("blaze_golden_{name}.bl"));
    std::fs::write(&path, source).expect("write scratch script");

    let output = Command::new(env!("CARGO_BIN_EXE_blaze"))
        .arg("run")
        .arg(&path)
        .output()
        .expect("failed to launch blaze");

    let _ = std::fs::remove_file(&path);
    (
        output.status.success(),
        normalize(&String::from_utf8_lossy(&output.stderr)),
    )
}

/// Failures must be observable by a caller, not just printed.
#[test]
fn failing_script_exits_nonzero() {
    let (ok, _) = run_scratch("failing", "x = [1]\nprint(x[99])\n");
    assert!(!ok, "a runtime error must exit non-zero");
}

#[test]
fn parse_error_exits_nonzero_and_reports_location() {
    // Not `a, b = 1` — one value for several targets is destructuring now, so
    // that is a runtime unpack error. Too many values is still unparseable.
    let (ok, stderr) = run_scratch("syntax", "a, b = 1, 2, 3\n");
    assert!(!ok, "a parse error must exit non-zero");
    assert!(
        stderr.contains("Parse error at"),
        "parse errors should report a location, got: {stderr}"
    );
}

#[test]
fn successful_script_exits_zero() {
    let (ok, stderr) = run_scratch("success", "print(1 + 1)\n");
    assert!(ok, "a clean script must exit zero, got stderr: {stderr}");
}
