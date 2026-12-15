"""End-to-end 3-target verification for Blaze Control Deck (`apps/control_deck`)."""

import http.server
import json
import os
from pathlib import Path
import re
import socketserver
import subprocess
import tempfile
import threading
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parent.parent.parent
DECK = ROOT / "apps" / "control_deck"


class _WebhookHandler(http.server.BaseHTTPRequestHandler):
    hits = []

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(n).decode("utf-8", "replace")
        _WebhookHandler.hits.append(json.loads(body))
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"ok":true}')

    def log_message(self, *args):
        pass


def main() -> None:
    _WebhookHandler.hits = []
    env = os.environ.copy()
    env["BLAZE_PATH"] = str(ROOT / "stdlib")

    # 1. Verify protocol + RP2040 + WASM32 artifacts
    subprocess.run(["blaze", "run", str(DECK / "test_protocol.bl")], cwd=ROOT, check=True)
    subprocess.run(["blaze", "build", "--target", "rp2040", str(DECK / "pico_node.bl")], cwd=ROOT, check=True)
    subprocess.run(["blaze", "build", "--target", "wasm32", str(DECK / "dashboard.bl")], cwd=ROOT, check=True)
    subprocess.run(["blaze", "check", str(DECK / "hub_daemon.bl")], cwd=ROOT, env=env, check=True)

    # 2. Compile Native AOT hub_daemon with GCC AddressSanitizer + LeakSanitizer
    with socketserver.TCPServer(("127.0.0.1", 0), _WebhookHandler) as wh_srv:
        wh_port = wh_srv.server_address[1]
        threading.Thread(target=wh_srv.serve_forever, daemon=True).start()

        with tempfile.TemporaryDirectory(prefix="control_deck_e2e_") as td:
            td_path = Path(td)
            subprocess.run(["blaze", "compile", str(DECK / "hub_daemon.bl")], cwd=ROOT, env=env, check=True)
            c_src = DECK / "hub_daemon.c"
            exe = td_path / "hub_daemon_asan"
            db_path = td_path / "deck.sqlite"
            subprocess.run(
                ["gcc", "-O1", "-g", "-fsanitize=address,leak", str(c_src), "-lm", "-lsqlite3", "-lpthread", "-o", str(exe)],
                check=True,
            )

            proc = subprocess.Popen(
                [
                    str(exe),
                    "--config", str(DECK / "deck.toml"),
                    "--simulate-pico",
                    "--port", "0",
                    "--db", str(db_path),
                    "--webhook", f"http://127.0.0.1:{wh_port}/alert",
                    "--alert-adc", "600",
                ],
                cwd=ROOT,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )

            port = None
            for _ in range(100):
                ln = proc.stdout.readline()
                m = re.search(r"CONTROL_DECK_READY .*port=(\d+)", ln)
                if m:
                    port = int(m.group(1))
                    break
                assert proc.poll() is None, f"daemon exited early: {proc.stderr.read()}"
            assert port is not None, "never saw CONTROL_DECK_READY"
            base = f"http://127.0.0.1:{port}"

            # 3. Collect live SSE telemetry frames from both linux (/proc) & simulated pico
            sse_frames = []
            with urllib.request.urlopen(f"{base}/events", timeout=12) as resp:
                assert resp.status == 200
                for raw_ln in resp:
                    ln = raw_ln.decode("utf-8", "replace").strip()
                    if ln.startswith("data: "):
                        sse_frames.append(json.loads(ln[6:]))
                        if len(sse_frames) >= 10:
                            break
            assert any(f["node_name"] == "linux" for f in sse_frames), sse_frames
            assert any(f["node_name"] == "pico" for f in sse_frames), sse_frames

            # 4. Verify web asset serving + SQLite REST endpoints
            assert "Blaze v1.5 Control Deck" in urllib.request.urlopen(f"{base}/").read().decode()
            assert urllib.request.urlopen(f"{base}/dashboard.wasm").read()[:4] == b"\x00asm"
            assert "loadBlazeWasm" in urllib.request.urlopen(f"{base}/dashboard.wasm.js").read().decode()
            status = json.loads(urllib.request.urlopen(f"{base}/api/status").read().decode())
            assert status["status"] == "ok" and status["db_rows"] >= 2, status
            history = json.loads(urllib.request.urlopen(f"{base}/api/history").read().decode())
            assert len(history["rows"]) >= 2

            # 5. Decode SSE frames inside WASM32 under Node 24 & format ControlCmd
            raw_hexes = [f["raw_hex"] for f in sse_frames]
            node_js = """
import { loadBlazeWasm } from "./apps/control_deck/dashboard.wasm.js";
const frames = JSON.parse(process.argv[1]);
const deck = await loadBlazeWasm("./apps/control_deck/dashboard.wasm");
const rxPtr = deck.exports.blaze_alloc(16);
for (const h of frames) {
  const b = Uint8Array.from(Buffer.from(h, "hex"));
  new Uint8Array(deck.exports.memory.buffer, rxPtr, 16).set(b);
  const rc = deck.ingest_frame(rxPtr, 16);
  if (rc <= 0) throw new Error("WASM rejected hub frame rc=" + rc);
}
const cmdPtr = deck.exports.blaze_alloc(6);
deck.format_cmd_bytes(2, 1, cmdPtr);
const cmdHex = Buffer.from(new Uint8Array(deck.exports.memory.buffer, cmdPtr, 6)).toString("hex");
deck.draw_scope();
console.log(JSON.stringify({
  total: deck.get_total_frames(),
  bad: deck.get_bad_crc_frames(),
  pico_mv: deck.get_last_pico_mv(),
  cpu_x100: deck.get_last_cpu_x100(),
  mem_pm: deck.get_last_mem_permille(),
  cmd_hex: cmdHex
}));
"""
            nr = subprocess.run(
                ["node", "--input-type=module", "-e", node_js, json.dumps(raw_hexes)],
                cwd=ROOT,
                capture_output=True,
                text=True,
                check=True,
            )
            nres = json.loads(nr.stdout.strip().splitlines()[-1])
            assert nres["total"] == len(raw_hexes) and nres["bad"] == 0, nres

            # 6. Round-trip ControlCmd via /api/cmd and verify bad checksum fails with 400
            req_cmd = urllib.request.Request(
                f"{base}/api/cmd",
                data=json.dumps({"cmd_hex": nres["cmd_hex"]}).encode(),
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            cmd_resp = json.loads(urllib.request.urlopen(req_cmd).read().decode())
            assert cmd_resp["status"] == "applied" and cmd_resp["led_on"] == "false", cmd_resp

            bad_hex = nres["cmd_hex"][:-2] + ("ff" if nres["cmd_hex"][-2:] != "ff" else "00")
            req_bad = urllib.request.Request(
                f"{base}/api/cmd",
                data=json.dumps({"cmd_hex": bad_hex}).encode(),
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            try:
                urllib.request.urlopen(req_bad)
                raise AssertionError("expected 400 on bad command checksum")
            except urllib.error.HTTPError as err:
                assert err.code == 400

            # 7. Clean shutdown and ASan/LSan 0-leak assertion
            req_sd = urllib.request.Request(
                f"{base}/api/shutdown",
                data=b"{}",
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            assert json.loads(urllib.request.urlopen(req_sd).read().decode())["status"] == "shutting_down"
            _, err = proc.communicate(timeout=10)
            assert proc.returncode == 0, f"rc={proc.returncode}\nSTDERR:\n{err}"
            assert "AddressSanitizer" not in err and "LeakSanitizer" not in err, err
            assert len(_WebhookHandler.hits) >= 1
            print(
                f"E2E PASS: sse_frames={len(sse_frames)}, wasm_bad_crc=0, "
                f"sqlite_rows={status['db_rows']}, webhooks={len(_WebhookHandler.hits)}, asan_leaks=0"
            )
        wh_srv.shutdown()


if __name__ == "__main__":
    main()
