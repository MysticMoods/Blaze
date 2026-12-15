//! Phase 4 Verification Gate 4 tests:
//! - Compiles Blaze modules to `.wasm` + `.wasm.js` glue via `blaze build --target wasm32`
//! - Runs WASM exports, loops, structs, strings, DOM, Canvas, Event, and Fetch bindings under Node 24
//! - Exercises shared validation (`examples/web/shared.bl`) between the live Blaze HTTP backend and WASM client
//! - Verifies `blaze dev --once` rebuilds client WASM + server checks

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BLAZE: &str = env!("CARGO_BIN_EXE_blaze");

fn node_available() -> bool {
    Command::new("node").arg("--version").output().is_ok()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("blaze_wasm_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn blaze_build_wasm32_and_run_in_node() {
    if !node_available() {
        eprintln!("skipping: node is not installed");
        return;
    }
    let dir = temp_dir("math_struct");
    let bl = dir.join("calc.bl");
    let wasm = dir.join("calc.wasm");
    std::fs::write(
        &bl,
        r#"
struct Point {
    x: i32
    y: i32
    def norm2(self) -> i32 {
        return self.x * self.x + self.y * self.y
    }
}

@wasm_export("fib")
def fib(n: i32) -> i32 {
    a: i32 = 0
    b: i32 = 1
    for i in range(n) {
        tmp: i32 = a + b
        a = b
        b = tmp
    }
    return a
}

@wasm_export("point_norm2")
def point_norm2(x: i32, y: i32) -> i32 {
    p = Point(x, y)
    return p.norm2()
}
"#,
    )
    .unwrap();

    let build = Command::new(BLAZE)
        .args(["build", "--target", "wasm32", "-o"])
        .arg(&wasm)
        .arg(&bl)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(wasm.is_file(), "expected {}", wasm.display());
    let js_glue = wasm.with_extension("wasm.js");
    assert!(js_glue.is_file(), "expected {}", js_glue.display());

    let runner = dir.join("check.mjs");
    std::fs::write(
        &runner,
        r#"
import assert from "node:assert/strict";
import { loadBlazeWasm } from "./calc.wasm.js";

const app = await loadBlazeWasm("./calc.wasm");
assert.equal(app.fib(10), 55);
assert.equal(app.point_norm2(3, 4), 25);
console.log("WASM_OK");
"#,
    )
    .unwrap();

    let node = Command::new("node")
        .arg(&runner)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        node.status.success(),
        "node failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&node.stdout),
        String::from_utf8_lossy(&node.stderr)
    );
    assert!(String::from_utf8_lossy(&node.stdout).contains("WASM_OK"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verification_gate_4_fullstack_wasm_and_blaze_backend() {
    if !node_available() {
        eprintln!("skipping: node is not installed");
        return;
    }

    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/web");
    let work = temp_dir("gate4");
    for f in ["shared.bl", "client.bl", "server.bl", "index.html"] {
        std::fs::copy(src_dir.join(f), work.join(f)).unwrap();
    }

    // 1. Run `blaze dev --once` to compile client.wasm + client.wasm.js and validate server.bl.
    let dev = Command::new(BLAZE)
        .args(["dev", "--once"])
        .arg(&work)
        .output()
        .unwrap();
    assert!(
        dev.status.success(),
        "blaze dev --once failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&dev.stdout),
        String::from_utf8_lossy(&dev.stderr)
    );
    assert!(work.join("client.wasm").is_file());
    assert!(work.join("client.wasm.js").is_file());

    // 2. Start the live Blaze HTTP backend sharing `shared.bl`.
    let mut srv = Command::new(BLAZE)
        .args(["run", "server.bl"])
        .current_dir(&work)
        .env("BLAZE_DEV_PORT", "0")
        .env("BLAZE_MAX_REQUESTS", "3")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut reader = BufReader::new(srv.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let port: u16 = line
        .trim()
        .strip_prefix("LISTENING ")
        .expect("expected LISTENING <port> from server.bl")
        .parse()
        .unwrap();

    // 3. Drive the compiled WASM frontend in Node 24 against a mock DOM + Canvas + real `fetch` to server.bl.
    let test_js = work.join("gate4.mjs");
    std::fs::write(
        &test_js,
        format!(
            r##"
import assert from "node:assert/strict";
import {{ loadBlazeWasm }} from "./client.wasm.js";

const elements = {{
  "#status": {{ textContent: "", classes: new Set(), value: "" }},
  "#task-title": {{ textContent: "", value: "Build Blaze WASM", classes: new Set() }},
  "#task-list": {{ textContent: "", innerHTML: "" }},
  "#api-response": {{ textContent: "" }},
  "#chart": {{ width: 400, height: 120, ops: [] }},
  "#add-btn": {{ listeners: {{}} }},
}};
for (const el of Object.values(elements)) {{
  el.classList = {{
    add: (c) => el.classes?.add(c),
    remove: (c) => el.classes?.delete(c),
  }};
  el.addEventListener = (evt, fn) => {{ el.listeners[evt] = fn; }};
}}
elements["#chart"].getContext = () => ({{
  fillStyle: "",
  fillRect: (x, y, w, h) => elements["#chart"].ops.push(["rect", x, y, w, h]),
  fillText: (t, x, y) => elements["#chart"].ops.push(["text", t, x, y]),
}});
const mockDoc = {{ querySelector: (sel) => elements[sel] || null }};

const app = await loadBlazeWasm("./client.wasm", {{ document: mockDoc }});
app.init();
assert.equal(elements["#status"].textContent, "Blaze WASM Ready");
assert.ok(elements["#chart"].ops.some((op) => op[0] === "rect"));

// Shared validation catches short title client-side before sending
assert.equal(app.submit_task("ab", 3), 1);
assert.equal(elements["#status"].textContent, "Title must be at least 3 characters");
assert.ok(elements["#status"].classes.has("error"));

// Shared validation rejects invalid priority client-side AND server-side
assert.equal(app.submit_task("Valid Name", 9), 2);
const badSrv = await fetch("http://127.0.0.1:{port}/api/tasks", {{
  method: "POST",
  headers: {{ "Content-Type": "application/json" }},
  body: JSON.stringify({{ title: "Valid Name", priority: 9 }}),
}});
assert.equal(badSrv.status, 400);
const badBody = await badSrv.json();
assert.equal(badBody.code, 2);

// Valid submit updates DOM + Canvas + syncs with live Blaze backend via web.fetch_post
const status = app.sync_from_input(
  "http://127.0.0.1:{port}/api/tasks",
  JSON.stringify({{ title: "Build Blaze WASM", priority: 3 }})
);
assert.equal(status, 0);
assert.equal(elements["#status"].textContent, "Valid task");
assert.ok(elements["#task-list"].innerHTML.includes("Build Blaze WASM"));

// Wait briefly for web.fetch_post -> on_tasks_loaded callback
await new Promise((r) => setTimeout(r, 250));
assert.ok(elements["#api-response"].textContent.includes("Build Blaze WASM"));

const listRes = await fetch("http://127.0.0.1:{port}/api/tasks");
assert.equal(listRes.status, 200);
const listed = await listRes.json();
assert.equal(listed.count, 1);
assert.equal(listed.tasks[0].title, "Build Blaze WASM");

console.log("GATE_4_PASSED");
"##
        ),
    )
    .unwrap();

    let node = Command::new("node")
        .arg(&test_js)
        .current_dir(&work)
        .output()
        .unwrap();
    let srv_out = srv.wait_with_output().unwrap();

    assert!(
        node.status.success(),
        "Gate 4 node client failed:\nstdout: {}\nstderr: {}\nserver stderr: {}",
        String::from_utf8_lossy(&node.stdout),
        String::from_utf8_lossy(&node.stderr),
        String::from_utf8_lossy(&srv_out.stderr)
    );
    assert!(String::from_utf8_lossy(&node.stdout).contains("GATE_4_PASSED"));
    assert!(srv_out.status.success(), "server exited non-zero: {:?}", srv_out.status);

    let _ = std::fs::remove_dir_all(&work);
}
