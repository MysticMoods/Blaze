//! 3-Target Telemetry & Oscilloscope Verification Suite:
//! Exercises all 5 stress/failure modes across VM, Native AOT (`--target native`),
//! WebAssembly (`--target wasm32`), RP2040 (`--target rp2040`), and `blaze lsp`.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const BLAZE: &str = env!("CARGO_BIN_EXE_blaze");

fn work_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("blaze_telemetry_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/telemetry");
    for name in [
        "protocol.bl",
        "sim_pico.bl",
        "ws.bl",
        "hub.bl",
        "dashboard.bl",
        "dashboard.html",
        "pico_edge.bl",
    ] {
        std::fs::copy(src.join(name), dir.join(name)).unwrap();
    }
    dir
}

fn node_available() -> bool {
    Command::new("node").arg("--version").output().is_ok()
}

fn read_rss_kb(pid: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * 4)
}

#[test]
fn failure_mode_3_and_4_cross_target_parity_rp2040_and_60fps_wasm_zero_leak() {
    if !node_available() {
        eprintln!("skipping: node not installed");
        return;
    }
    let dir = work_dir("parity");

    // 1. RP2040 .uf2 compilation with shared protocol.bl + hardware UART0/GPIO25
    let uf2_out = dir.join("pico_edge.uf2");
    let rp = Command::new(BLAZE)
        .args(["build", "--target", "rp2040", "-o"])
        .arg(dir.join("pico_edge.elf"))
        .arg(dir.join("pico_edge.bl"))
        .output()
        .unwrap();
    assert!(
        rp.status.success(),
        "rp2040 build failed: {}",
        String::from_utf8_lossy(&rp.stderr)
    );
    let uf2 = std::fs::read(&uf2_out).expect("pico_edge.uf2 missing");
    assert!(uf2.len() >= 1024 && uf2.len().is_multiple_of(512));
    assert_eq!(&uf2[0..4], &0x0A32_4655u32.to_le_bytes());

    // 2. Encode known TelemetryPacket bytes in VM (`blaze run`)
    let vm_check = dir.join("vm_encode.bl");
    std::fs::write(
        &vm_check,
        r#"
from protocol import PACKET_MAGIC, TelemetryPacket, encode_packet, verify_packet, decode_packet
buf = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
pkt = TelemetryPacket(PACKET_MAGIC, 2450, 42, 123456, 0, 1, 0)
crc = encode_packet(pkt, buf)
assert(verify_packet(buf))
dec = decode_packet(buf)
assert(dec.sample_mv == 2450 and dec.seq == 42 and dec.timestamp_ms == 123456)
print("VM_BYTES:" + ",".join([str(b) for b in buf]) + ":CRC:" + str(crc))
"#,
    )
    .unwrap();
    let vm_res = Command::new(BLAZE).args(["run"]).arg(&vm_check).output().unwrap();
    assert!(
        vm_res.status.success(),
        "vm encode failed: {}",
        String::from_utf8_lossy(&vm_res.stderr)
    );
    let vm_line = String::from_utf8_lossy(&vm_res.stdout).trim().to_string();
    let expected_bytes = vm_line
        .strip_prefix("VM_BYTES:")
        .unwrap()
        .split(":CRC:")
        .next()
        .unwrap()
        .to_string();

    // 3. Encode the exact same packet in Native AOT (`--target native`) & compare bytes bit-for-bit!
    let native_src = dir.join("native_encode.bl");
    let native_exe = dir.join("native_encode");
    std::fs::write(
        &native_src,
        r#"
from protocol import PACKET_MAGIC, TelemetryPacket, encode_packet, verify_packet, decode_packet
buf = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
pkt = TelemetryPacket(PACKET_MAGIC, 2450, 42, 123456, 0, 1, 0)
crc = encode_packet(pkt, buf)
assert(verify_packet(buf))
dec = decode_packet(buf)
out = str(buf[0])
for i in range(1, 16) {
    out = out + "," + str(buf[i])
}
print("NATIVE_BYTES:" + out)
"#,
    )
    .unwrap();
    let nb = Command::new(BLAZE)
        .args(["build", "--target", "native", "-o"])
        .arg(&native_exe)
        .arg(&native_src)
        .output()
        .unwrap();
    assert!(nb.status.success(), "native parity build failed: {}", String::from_utf8_lossy(&nb.stderr));
    let nrun = Command::new(&native_exe).output().unwrap();
    assert!(nrun.status.success());
    let native_line = String::from_utf8_lossy(&nrun.stdout).trim().to_string();
    assert_eq!(
        native_line.strip_prefix("NATIVE_BYTES:").unwrap(),
        expected_bytes,
        "Native AOT bytes differ from VM bytes!"
    );

    // 4. Compile dashboard.bl -> wasm32 and verify BOTH byte-exact CRC16 decode AND 600 frames @ 60 FPS zero heap leak!
    let wasm_path = dir.join("dashboard.wasm");
    let wb = Command::new(BLAZE)
        .args(["build", "--target", "wasm32", "-o"])
        .arg(&wasm_path)
        .arg(dir.join("dashboard.bl"))
        .output()
        .unwrap();
    assert!(wb.status.success(), "wasm build failed: {}", String::from_utf8_lossy(&wb.stderr));

    let js_test = dir.join("wasm_stress.mjs");
    std::fs::write(
        &js_test,
        format!(
            r##"
import assert from "node:assert/strict";
import {{ loadBlazeWasm }} from "./dashboard.wasm.js";

const expected = [{expected_bytes}];
let strokeOps = 0;
let rafScheduled = 0;
const mockCtx = {{
  fillStyle: "",
  strokeStyle: "",
  lineWidth: 1,
  fillRect() {{}},
  beginPath() {{}},
  moveTo() {{}},
  lineTo() {{}},
  arc() {{}},
  fill() {{}},
  fillText() {{}},
  stroke() {{ strokeOps++; }},
}};
const elements = {{
  "#scope": {{ width: 640, height: 240, getContext: () => mockCtx }},
  "#scope-status": {{ textContent: "" }},
}};
const mockDoc = {{ querySelector: (s) => elements[s] || null }};
const mockSockets = [];
class MockWS {{
  constructor(url) {{ this.url = url; this.readyState = 1; mockSockets.push(this); }}
  send(data) {{ this.lastSent = data; }}
}}

const app = await loadBlazeWasm("./dashboard.wasm", {{
  document: mockDoc,
  WebSocket: MockWS,
  requestAnimationFrame: () => {{ rafScheduled++; }},
}});

const startMemBytes = app.exports.memory.buffer.byteLength;
const startHeap = app.exports.blaze_heap_mark();

app.start_scope("ws://127.0.0.1:9999/ws");
assert.equal(mockSockets.length, 1);

// Feed the exact 16 bytes produced by VM + Native AOT into WASM decoder via MockWS
const pktBytes = new Uint8Array(expected);
await mockSockets[0].onmessage({{ data: pktBytes.buffer }});
assert.equal(app.get_bad_crc_frames(), 0);
assert.equal(app.get_total_frames(), 1);
assert.equal(app.get_last_mv(), 2450);
assert.equal(app.get_last_seq(), 42);

// Run 600 simulated frames (10s @ 60 FPS) with heap mark/restore & verify 0 byte linear-memory growth
const markBeforeLoop = app.exports.blaze_heap_mark();
for (let frame = 0; frame < 600; frame++) {{
  const mark = app.exports.blaze_heap_mark();
  const ptr = app.exports.blaze_alloc(16);
  const u8 = new Uint8Array(app.exports.memory.buffer);
  u8.set(pktBytes, ptr);
  const mv = app.exports.on_ws_packet(ptr, 16);
  assert.equal(mv, 2450);
  app.exports.draw_once();
  app.exports.blaze_heap_restore(mark);
}}
assert.equal(app.get_bad_crc_frames(), 0);
assert.equal(app.get_total_frames(), 601);
assert.equal(app.exports.blaze_heap_mark(), markBeforeLoop, "heap pointer leaked during 60 FPS loop!");
assert.equal(app.exports.memory.buffer.byteLength, startMemBytes, "WASM memory grew!");
assert.ok(strokeOps >= 601);
console.log("WASM_60FPS_OK startHeap=" + startHeap);
"##
        ),
    )
    .unwrap();

    let node = Command::new("node").arg(&js_test).current_dir(&dir).output().unwrap();
    assert!(
        node.status.success(),
        "WASM 60fps test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&node.stdout),
        String::from_utf8_lossy(&node.stderr)
    );
    assert!(String::from_utf8_lossy(&node.stdout).contains("WASM_60FPS_OK"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn failure_mode_1_and_2_native_aot_deep_async_ws_roundtrip_and_arc_soak() {
    if !node_available() {
        eprintln!("skipping: node not installed");
        return;
    }
    let dir = work_dir("soak");
    let hub_exe = dir.join("telemetry_hub");
    let build = Command::new(BLAZE)
        .args(["build", "--target", "native", "-o"])
        .arg(&hub_exe)
        .arg(dir.join("hub.bl"))
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "native hub build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    // 2 device connections (1 abrupt drop + 1 1,500-pkt VM generator) & 2 HTTP/WS connections (1 WS + 1 /api/stats)
    let mut hub = Command::new(&hub_exe)
        .env("BLAZE_HUB_DEV_PORT", "0")
        .env("BLAZE_HUB_HTTP_PORT", "0")
        .env("BLAZE_HUB_MAX_DEV_CONNS", "2")
        .env("BLAZE_HUB_MAX_HTTP_CONNS", "2")
        .env("BLAZE_HUB_DB", ":memory:")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let hub_pid = hub.id();
    let mut reader = BufReader::new(hub.stdout.take().unwrap());
    let mut ports_line = String::new();
    reader.read_line(&mut ports_line).unwrap();
    // HUB_PORTS dev=12345 http=23456
    let parts: Vec<&str> = ports_line.split_whitespace().collect();
    let dev_port: u16 = parts[1].strip_prefix("dev=").unwrap().parse().unwrap();
    let http_port: u16 = parts[2].strip_prefix("http=").unwrap().parse().unwrap();

    let rss_start = read_rss_kb(hub_pid).unwrap_or(0);

    // 1. Connect Node WebSocket client to Hub /ws + forward control packet back when telemetry arrives
    let dashboard_wasm = dir.join("dashboard.wasm");
    let wb = Command::new(BLAZE)
        .args(["build", "--target", "wasm32", "-o"])
        .arg(&dashboard_wasm)
        .arg(dir.join("dashboard.bl"))
        .output()
        .unwrap();
    assert!(wb.status.success());

    let ws_driver = dir.join("ws_live.mjs");
    std::fs::write(
        &ws_driver,
        format!(
            r#"
import assert from "node:assert/strict";
import {{ loadBlazeWasm }} from "./dashboard.wasm.js";

const mockDoc = {{ querySelector: () => null }};
const app = await loadBlazeWasm("./dashboard.wasm", {{ document: mockDoc }});

const ws = new WebSocket("ws://127.0.0.1:{http_port}/ws");
ws.binaryType = "arraybuffer";
let got = 0;

await new Promise((resolve, reject) => {{
  const timer = setTimeout(() => reject(new Error("WS timed out with got=" + got)), 15000);
  ws.onopen = () => {{
    console.log("WS_CONNECTED");
  }};
  ws.onmessage = (ev) => {{
    const raw = new Uint8Array(ev.data);
    const mark = app.exports.blaze_heap_mark();
    const ptr = app.exports.blaze_alloc(raw.length);
    new Uint8Array(app.exports.memory.buffer).set(raw, ptr);
    const mv = app.exports.on_ws_packet(ptr, raw.length);
    app.exports.blaze_heap_restore(mark);
    assert.ok(mv >= 0 && mv <= 3300);
    got++;
    if (got === 5) {{
      // Send a binary ToggleGpio command from WASM protocol encoder over live WebSocket!
      const p = app.exports.blaze_heap_mark();
      const cbuf = app.exports.blaze_alloc(6);
      app.exports.send_toggle_gpio();
      // Also send raw valid cmd packet directly over WebSocket
      const cmd = new Uint8Array([0xFE, 0xCA, 2, 1, 0, 0]);
      // Compute protocol cmd_checksum
      let x = 0x5A;
      for (let i = 0; i < 5; i++) {{
        x = (x ^ cmd[i]) & 0xFF;
        x = (x * 33 + 7) & 0xFF;
      }}
      cmd[5] = x;
      ws.send(cmd);
      app.exports.blaze_heap_restore(p);
    }}
    if (got >= 1500) {{
      clearTimeout(timer);
      ws.close();
      resolve();
    }}
  }};
  ws.onerror = (e) => reject(new Error("ws error at got=" + got + ": " + (e.message || e.error?.message || "closed")));
}});

assert.equal(app.get_bad_crc_frames(), 0);
assert.ok(app.get_total_frames() >= 1500);
console.log("WS_RECEIVED_" + got);
"#
        ),
    )
    .unwrap();

    let mut ws_child = Command::new("node")
        .arg(&ws_driver)
        .current_dir(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ws_out = BufReader::new(ws_child.stdout.take().unwrap());
    let mut first_ws = String::new();
    ws_out.read_line(&mut first_ws).unwrap();
    assert_eq!(first_ws.trim(), "WS_CONNECTED");

    // 2. First edge connection: send partial garbage & abruptly disconnect to exercise try/catch/finally cleanup!
    {
        let mut bad_sock = std::net::TcpStream::connect(("127.0.0.1", dev_port)).unwrap();
        let _ = bad_sock.write_all(&[0x12, 0x34, 0x56, 0x78, 0xAA, 0xBB]);
        let _ = bad_sock.shutdown(std::net::Shutdown::Both);
    }

    // 3. Second edge connection: run VM `sim_pico.bl` streaming 1,500 telemetry packets at max rate!
    let sim = Command::new(BLAZE)
        .args(["run"])
        .arg(dir.join("sim_pico.bl"))
        .env("BLAZE_HUB_HOST", "127.0.0.1")
        .env("BLAZE_HUB_PORT", dev_port.to_string())
        .env("BLAZE_SIM_HZ", "2000")
        .env("BLAZE_SIM_PACKETS", "1500")
        .output()
        .unwrap();
    assert!(
        sim.status.success(),
        "VM simulator failed: {}",
        String::from_utf8_lossy(&sim.stderr)
    );

    let ws_res = ws_child.wait_with_output().unwrap();
    let mut rest_ws = String::new();
    ws_out.read_to_string(&mut rest_ws).unwrap();
    if !ws_res.status.success() {
        let _ = hub.kill();
        let mut hub_rest = String::new();
        let _ = reader.read_to_string(&mut hub_rest);
        let hub_out = hub.wait_with_output().unwrap();
        panic!(
            "WS dashboard failed:\nstdout: {rest_ws}\nstderr: {}\nhub status: {:?}\nhub stdout: {hub_rest}\nhub stderr: {}",
            String::from_utf8_lossy(&ws_res.stderr),
            hub_out.status,
            String::from_utf8_lossy(&hub_out.stderr)
        );
    }
    assert!(rest_ws.contains("WS_RECEIVED_1500"), "got: {rest_ws}");

    let rss_after = read_rss_kb(hub_pid).unwrap_or(0);
    // 4. Fetch /api/stats (2nd HTTP connection, triggers clean exit after db writer drains)
    let mut stats_sock = std::net::TcpStream::connect(("127.0.0.1", http_port)).unwrap();
    stats_sock
        .write_all(b"GET /api/stats HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut stats_raw = String::new();
    stats_sock.read_to_string(&mut stats_raw).unwrap();
    let stats_json = stats_raw.split("\r\n\r\n").nth(1).unwrap();
    let stats: Value = serde_json::from_str(stats_json).unwrap();
    assert_eq!(stats["received"], 1500);
    assert_eq!(stats["crc_errors"], 0);
    assert_eq!(stats["sqlite_rows"], 1500);
    assert_ne!(stats["last_zlib_crc"], 0);

    let hub_out = hub.wait_with_output().unwrap();
    assert!(
        hub_out.status.success(),
        "Native Hub exited with error:\nstderr: {}",
        String::from_utf8_lossy(&hub_out.stderr)
    );

    // Check RSS growth remained bounded under 20 MB across 1,500 frames & WS fanout
    if rss_start > 0 && rss_after > 0 {
        let growth_kb = rss_after.saturating_sub(rss_start);
        assert!(growth_kb < 20_480, "Excessive RSS growth: {growth_kb} KB ({rss_start} -> {rss_after})");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn failure_mode_5_lsp_scale_across_multifile_freestanding_and_hosted_project() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/telemetry");
    let frame = |v: &Value| {
        let body = serde_json::to_vec(v).unwrap();
        let mut msg = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        msg.extend(body);
        msg
    };

    let mut payload = frame(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}));
    let files = ["protocol.bl", "sim_pico.bl", "ws.bl", "hub.bl", "dashboard.bl", "pico_edge.bl"];
    for f in &files {
        let p = dir.join(f);
        let uri = format!("file://{}", p.display());
        let text = std::fs::read_to_string(&p).unwrap();
        payload.extend(frame(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {"textDocument": {"uri": uri, "languageId": "blaze", "version": 1, "text": text}}
        })));
    }
    let proto_uri = format!("file://{}", dir.join("protocol.bl").display());
    payload.extend(frame(&json!({
        "jsonrpc": "2.0", "id": 2, "method": "textDocument/hover",
        "params": {"textDocument": {"uri": proto_uri}, "position": {"line": 27, "character": 8}}
    })));
    payload.extend(frame(&json!({
        "jsonrpc": "2.0", "id": 3, "method": "textDocument/completion",
        "params": {"textDocument": {"uri": proto_uri}, "position": {"line": 27, "character": 0}}
    })));
    payload.extend(frame(&json!({"jsonrpc": "2.0", "id": 99, "method": "shutdown"})));
    payload.extend(frame(&json!({"jsonrpc": "2.0", "method": "exit"})));

    let t0 = Instant::now();
    let mut child = Command::new(BLAZE)
        .args(["lsp"])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&payload).unwrap();
    let out = child.wait_with_output().unwrap();
    let elapsed = t0.elapsed();

    assert!(out.status.success(), "lsp exited badly: {}", String::from_utf8_lossy(&out.stderr));
    let text_out = String::from_utf8_lossy(&out.stdout);
    assert!(text_out.contains("crc16_ccitt"), "expected hover on crc16_ccitt: {text_out}");
    assert!(elapsed.as_secs_f64() < 15.0, "LSP multi-file scale test took too long: {elapsed:?}");
}

#[test]
fn asan_lsan_zero_leaks_on_telemetry_hub_and_arc_churn() {
    let probe_dir = std::env::temp_dir().join(format!("blaze_asan_probe_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&probe_dir);
    std::fs::create_dir_all(&probe_dir).unwrap();
    let probe_c = probe_dir.join("probe.c");
    let probe_exe = probe_dir.join("probe");
    std::fs::write(&probe_c, "int main(void) { return 0; }\n").unwrap();
    let ok = Command::new("gcc")
        .args(["-O1", "-fsanitize=address,leak"])
        .arg(&probe_c)
        .arg("-o")
        .arg(&probe_exe)
        .output()
        .is_ok_and(|o| o.status.success());
    let _ = std::fs::remove_dir_all(&probe_dir);
    if !ok {
        eprintln!("skipping ASan/LSan pass: gcc -fsanitize=address,leak unavailable");
        return;
    }

    let dir = work_dir("asan");
    // 1. Telemetry hub under ASan + LSan (tests async try/finally, dict literals, channels, SQLite, zlib)
    let c_cmd = Command::new(BLAZE)
        .args(["compile"])
        .arg(dir.join("hub.bl"))
        .output()
        .unwrap();
    assert!(c_cmd.status.success(), "compile hub failed: {}", String::from_utf8_lossy(&c_cmd.stderr));
    let hub_asan = dir.join("hub_asan");
    let gcc_hub = Command::new("gcc")
        .args(["-O1", "-g", "-fsanitize=address,leak"])
        .arg(dir.join("hub.c"))
        .arg("-o")
        .arg(&hub_asan)
        .args(["-lm", "-lsqlite3", "-lz"])
        .output()
        .unwrap();
    assert!(gcc_hub.status.success(), "gcc hub asan failed: {}", String::from_utf8_lossy(&gcc_hub.stderr));

    let mut hub = Command::new(&hub_asan)
        .env("BLAZE_HUB_DEV_PORT", "0")
        .env("BLAZE_HUB_HTTP_PORT", "0")
        .env("BLAZE_HUB_MAX_DEV_CONNS", "1")
        .env("BLAZE_HUB_MAX_HTTP_CONNS", "1")
        .env("BLAZE_HUB_DB", ":memory:")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(hub.stdout.take().unwrap());
    let mut ports_line = String::new();
    reader.read_line(&mut ports_line).unwrap();
    let parts: Vec<&str> = ports_line.split_whitespace().collect();
    let dev_port: u16 = parts[1].strip_prefix("dev=").unwrap().parse().unwrap();
    let http_port: u16 = parts[2].strip_prefix("http=").unwrap().parse().unwrap();

    let sim = Command::new(BLAZE)
        .args(["run"])
        .arg(dir.join("sim_pico.bl"))
        .env("BLAZE_HUB_HOST", "127.0.0.1")
        .env("BLAZE_HUB_PORT", dev_port.to_string())
        .env("BLAZE_SIM_HZ", "2000")
        .env("BLAZE_SIM_PACKETS", "200")
        .output()
        .unwrap();
    assert!(sim.status.success(), "sim_pico failed: {}", String::from_utf8_lossy(&sim.stderr));

    let mut stats_sock = std::net::TcpStream::connect(("127.0.0.1", http_port)).unwrap();
    stats_sock
        .write_all(b"GET /api/stats HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut stats_raw = String::new();
    stats_sock.read_to_string(&mut stats_raw).unwrap();
    let stats_json = stats_raw.split("\r\n\r\n").nth(1).unwrap();
    let stats: Value = serde_json::from_str(stats_json).unwrap();
    assert_eq!(stats["received"], 200);
    assert_eq!(stats["sqlite_rows"], 200);

    let hub_out = hub.wait_with_output().unwrap();
    assert!(
        hub_out.status.success(),
        "Telemetry hub leaked or faulted under ASan/LSan:\nstderr: {}",
        String::from_utf8_lossy(&hub_out.stderr)
    );

    // 2. 100k ARC + JSON churn under ASan + LSan (verifies zero temp / discarded expression leaks)
    let churn_bl = dir.join("churn.bl");
    std::fs::write(
        &churn_bl,
        r#"import json
def run_churn(iters) {
    checksum = 0
    ring = []
    for i in range(iters) {
        tag = f"dev_{i % 64}"
        vals = [i % 251, (i * 3) % 251, (i * 7) % 251]
        obj = {"id": i, "tag": tag, "vals": vals}
        encoded = json.dumps(obj)
        decoded = json.loads(encoded)
        dv = decoded["vals"]
        acc = decoded["id"] + dv[0] + dv[1] + dv[2] + len(decoded["tag"])
        checksum = (checksum + acc) % 1000000007
        ring.append(decoded)
        if len(ring) > 32 {
            ring.pop(0)
        }
    }
    return checksum
}
print(run_churn(100000))
"#,
    )
    .unwrap();
    let c_churn = Command::new(BLAZE).args(["compile"]).arg(&churn_bl).output().unwrap();
    assert!(c_churn.status.success());
    let churn_asan = dir.join("churn_asan");
    let gcc_churn = Command::new("gcc")
        .args(["-O1", "-g", "-fsanitize=address,leak"])
        .arg(dir.join("churn.c"))
        .arg("-o")
        .arg(&churn_asan)
        .arg("-lm")
        .output()
        .unwrap();
    assert!(gcc_churn.status.success());
    let churn_run = Command::new(&churn_asan).output().unwrap();
    assert!(
        churn_run.status.success(),
        "ARC churn failed under ASan/LSan:\nstderr: {}",
        String::from_utf8_lossy(&churn_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&churn_run.stdout).trim(), "38024132");

    let _ = std::fs::remove_dir_all(&dir);
}
