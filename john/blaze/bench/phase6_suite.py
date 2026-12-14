"""Phase 6 W1-W5 cross-target benchmark & regression gate for Blaze v1.3.0+.

Run from /mnt/Projects/Blaze/john/blaze:
    python3 bench/phase6_suite.py [--check] [--runs 5] [path/to/blaze]
"""
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_BLAZE = os.path.join(REPO, "target", "release", "blaze")

W1_FIB_BL = """# @strict
def fib(n: i64) -> i64 {
    if n < 2 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}
print(fib(35))
"""

W1_FIB_PY = """def fib(n: int) -> int:
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)
print(fib(35))
"""

W1_FIB_C = """#include <stdio.h>
#include <stdint.h>
static int64_t fib(int64_t n) {
    if (n < 2) return n;
    return fib(n - 1) + fib(n - 2);
}
int main(void) {
    printf("%lld\\n", (long long)fib(35));
    return 0;
}
"""

W2_SIEVE_BL = """# @strict
def sieve(n: i64) -> i64 {
    flags: []u8 = [1 for _ in range(n + 1)]
    flags[0] = 0
    flags[1] = 0
    p: i64 = 2
    while p * p <= n {
        if flags[p] == 1 {
            j: i64 = p * p
            while j <= n {
                flags[j] = 0
                j += p
            }
        }
        p += 1
    }
    cnt: i64 = 0
    for k in range(2, n + 1) {
        cnt += flags[k]
    }
    return cnt
}
print(sieve(1000000))
"""

W2_SIEVE_PY = """def sieve(n: int) -> int:
    flags = [1 for _ in range(n + 1)]
    flags[0] = 0
    flags[1] = 0
    p = 2
    while p * p <= n:
        if flags[p] == 1:
            j = p * p
            while j <= n:
                flags[j] = 0
                j += p
        p += 1
    cnt = 0
    for k in range(2, n + 1):
        cnt += flags[k]
    return cnt
print(sieve(1000000))
"""

W2_SIEVE_C = """#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
static int64_t sieve(int64_t n) {
    uint8_t *flags = malloc((size_t)(n + 1));
    for (int64_t i = 0; i <= n; i++) flags[i] = 1;
    flags[0] = 0; flags[1] = 0;
    for (int64_t p = 2; p * p <= n; p++) {
        if (flags[p] == 1) {
            for (int64_t j = p * p; j <= n; j += p) flags[j] = 0;
        }
    }
    int64_t cnt = 0;
    for (int64_t k = 2; k <= n; k++) cnt += flags[k];
    free(flags);
    return cnt;
}
int main(void) {
    printf("%lld\\n", (long long)sieve(1000000));
    return 0;
}
"""

W3_CHURN_BL = """import json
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
"""

W3_CHURN_PY = """import json
def run_churn(iters: int) -> int:
    checksum = 0
    ring = []
    for i in range(iters):
        tag = f"dev_{i % 64}"
        vals = [i % 251, (i * 3) % 251, (i * 7) % 251]
        obj = {"id": i, "tag": tag, "vals": vals}
        encoded = json.dumps(obj)
        decoded = json.loads(encoded)
        dv = decoded["vals"]
        acc = decoded["id"] + dv[0] + dv[1] + dv[2] + len(decoded["tag"])
        checksum = (checksum + acc) % 1000000007
        ring.append(decoded)
        if len(ring) > 32:
            ring.pop(0)
    return checksum
print(run_churn(100000))
"""

W4_ASYNC_BL = """import aio
import json
import sqlite

async def read_http_request(conn) {
    buf = ""
    expected_len = -1
    while true {
        chunk = await aio.tcp_read(conn, 4096)
        if len(chunk) == 0 {
            break
        }
        buf = buf + chunk.decode()
        sep = buf.find("\\r\\n\\r\\n")
        if sep >= 0 {
            if expected_len < 0 {
                expected_len = 0
                for line in buf[:sep].split("\\r\\n") {
                    if line.lower().startswith("content-length:") {
                        expected_len = int(line.split(":")[1].strip())
                    }
                }
            }
            if len(buf) >= sep + 4 + expected_len {
                break
            }
        }
    }
    return buf
}

async def handle_client(conn, db) {
    raw = await read_http_request(conn)
    first_line = raw.split("\\r\\n")[0]
    parts = first_line.split(" ")
    method = parts[0]
    path = parts[1]
    body_idx = raw.find("\\r\\n\\r\\n")
    body = ""
    if body_idx >= 0 {
        body = raw[body_idx + 4:]
    }
    status = "200 OK"
    payload = {}
    if method == "POST" and path == "/items" {
        item = json.loads(body)
        name = item["name"]
        qty = item["qty"]
        sqlite.execute(db, f"INSERT INTO items (name, qty) VALUES ('{name}', {qty})")
        status = "201 Created"
        payload = {"stored": name, "qty": qty}
    } elif method == "GET" and path == "/items/count" {
        rows = sqlite.query(db, "SELECT COUNT(*) AS cnt FROM items")
        payload = {"count": rows[0]["cnt"]}
    } elif method == "GET" and path.startswith("/items/") {
        id_s = path[7:]
        rows = sqlite.query(db, f"SELECT id, name, qty FROM items WHERE id = {id_s}")
        payload = {"found": len(rows), "row": rows}
    } else {
        status = "404 Not Found"
        payload = {"error": "not found"}
    }
    resp_json = json.dumps(payload)
    resp = f"HTTP/1.1 {status}\\r\\nContent-Type: application/json\\r\\nContent-Length: {len(resp_json)}\\r\\nConnection: close\\r\\n\\r\\n{resp_json}"
    await aio.tcp_write(conn, resp)
    aio.tcp_close(conn)
}

async def server_task(listener, db, total_requests) {
    workers = []
    for _ in range(total_requests) {
        conn = await aio.tcp_accept(listener)
        workers.append(aio.spawn(handle_client(conn, db)))
    }
    for w in workers {
        await w
    }
    aio.tcp_close(listener)
}

async def http_request(port, method, path, body_obj) {
    sock = await aio.tcp_connect("127.0.0.1", port)
    body = ""
    if body_obj != nil {
        body = json.dumps(body_obj)
    }
    req = f"{method} {path} HTTP/1.1\\r\\nHost: 127.0.0.1:{port}\\r\\nContent-Length: {len(body)}\\r\\nConnection: close\\r\\n\\r\\n{body}"
    await aio.tcp_write(sock, req)
    raw = (await aio.tcp_read_all(sock)).decode()
    aio.tcp_close(sock)
    sep = raw.find("\\r\\n\\r\\n")
    return json.loads(raw[sep + 4:])
}

async def worker_round(port, base_idx, count_per_worker) {
    ok = 0
    for j in range(count_per_worker) {
        idx = base_idx + j + 1
        r1 = await http_request(port, "POST", "/items", {"name": f"sensor_{idx}", "qty": idx})
        if r1["qty"] == idx {
            ok += 1
        }
        r2 = await http_request(port, "GET", f"/items/{idx}", nil)
        if r2["found"] >= 0 {
            ok += 1
        }
    }
    return ok
}

async def client_driver(port, concurrency, per_worker) {
    clients = []
    for w in range(concurrency) {
        clients.append(aio.spawn(worker_round(port, w * per_worker, per_worker)))
    }
    total_ok = 0
    for ct in clients {
        total_ok += await ct
    }
    final_cnt = await http_request(port, "GET", "/items/count", nil)
    print(f"ASYNC_OK ops={total_ok} rows={final_cnt['count']}")
}

async def main() {
    concurrency = 16
    per_worker = 50
    total_requests = concurrency * per_worker * 2 + 1
    db = sqlite.connect(":memory:")
    sqlite.execute(db, "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, qty INTEGER)")
    listener = aio.tcp_listen(0, "127.0.0.1")
    port = int(aio.local_address(listener).split(":")[1])
    await aio.gather(server_task(listener, db, total_requests), client_driver(port, concurrency, per_worker))
}

aio.run(main())
"""

W5_WASM_BL = """@wasm_export("sieve_buf")
def sieve_buf(flags: [u8; 1000001], n: i32) -> i32 {
    i: i32 = 0
    while i <= n {
        flags[i] = 1
        i += 1
    }
    flags[0] = 0
    flags[1] = 0
    p: i32 = 2
    while p * p <= n {
        if flags[p] == 1 {
            j: i32 = p * p
            while j <= n {
                flags[j] = 0
                j += p
            }
        }
        p += 1
    }
    cnt: i32 = 0
    k: i32 = 2
    while k <= n {
        cnt += flags[k] as i32
        k += 1
    }
    return cnt
}

@wasm_export("step_crc_mix")
def step_crc_mix(acc: i32, sample: i32) -> i32 {
    x: i32 = acc ^ sample
    x = (x * 1664525 + 1013904223) & 0x7FFFFFFF
    return x
}
"""

W5_WASM_MJS = """import { loadBlazeWasm } from "./wasm_bench.wasm.js";
const mode = process.argv[2] || "sieve";
const app = await loadBlazeWasm("./wasm_bench.wasm");
if (mode === "sieve") {
  const before = app.exports.memory.buffer.byteLength;
  const ptr = app.exports.blaze_alloc(1000001);
  const after = app.exports.memory.buffer.byteLength;
  if (after <= before) throw new Error(`expected memory.grow, stayed ${before}`);
  let ans = app.exports.sieve_buf(ptr, 1000000);
  const t0 = performance.now();
  for (let r = 0; r < 10; r++) ans = app.exports.sieve_buf(ptr, 1000000);
  const dt = performance.now() - t0;
  console.log(`WASM_SIEVE_10X ans=${ans} mem=${after} work_ms=${dt.toFixed(2)}`);
} else {
  let acc = 0x12345678;
  for (let i = 0; i < 10000; i++) acc = app.exports.step_crc_mix(acc, i);
  acc = 0x12345678;
  const t0 = performance.now();
  for (let i = 0; i < 1000000; i++) acc = app.exports.step_crc_mix(acc, i);
  const dt = performance.now() - t0;
  console.log(`WASM_BOUNDARY_1M acc=${acc} work_ms=${dt.toFixed(2)}`);
}
"""


def measure_cmd(cmd, cwd):
    t0 = time.perf_counter()
    res = subprocess.run(["/usr/bin/time", "-v"] + cmd, cwd=cwd, capture_output=True, text=True)
    dt_ms = (time.perf_counter() - t0) * 1000.0
    if res.returncode != 0:
        raise RuntimeError(f"command failed {cmd}:\nstdout={res.stdout}\nstderr={res.stderr}")
    m = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", res.stderr)
    rss_kb = int(m.group(1)) if m else 0
    return dt_ms, rss_kb, res.stdout.strip()


def bench(label, cmd, expected, runs, cwd):
    _, _, out0 = measure_cmd(cmd, cwd)
    if expected not in out0:
        raise AssertionError(f"{label}: expected {expected!r}, got {out0!r}")
    ts, rsses = [], []
    for _ in range(runs):
        dt_ms, rss_kb, out = measure_cmd(cmd, cwd)
        if expected not in out:
            raise AssertionError(f"{label}: mismatch {out!r}")
        ts.append(dt_ms)
        rsses.append(rss_kb)
    med_ms = statistics.median(ts)
    med_rss = int(statistics.median(rsses))
    print(f"{label:<30} med={med_ms:8.2f} ms | rss={med_rss:6d} KB | out={out0}")
    return med_ms, med_rss


def main():
    args = sys.argv[1:]
    check_mode = "--check" in args
    if check_mode:
        args.remove("--check")
    runs = 5
    if "--runs" in args:
        idx = args.index("--runs")
        runs = int(args[idx + 1])
        del args[idx : idx + 2]
    blaze = args[0] if args else DEFAULT_BLAZE
    if not os.path.isfile(blaze):
        sys.exit(f"Blaze binary not found at {blaze}; build with `cargo build --release` first.")

    with tempfile.TemporaryDirectory(prefix="blaze_phase6_") as tmp:
        files = {
            "fib35.bl": W1_FIB_BL,
            "fib35.py": W1_FIB_PY,
            "fib35_baseline.c": W1_FIB_C,
            "sieve.bl": W2_SIEVE_BL,
            "sieve.py": W2_SIEVE_PY,
            "sieve_baseline.c": W2_SIEVE_C,
            "arc_churn.bl": W3_CHURN_BL,
            "arc_churn.py": W3_CHURN_PY,
            "async_http_sqlite.bl": W4_ASYNC_BL,
            "wasm_bench.bl": W5_WASM_BL,
            "wasm_bench_run.mjs": W5_WASM_MJS,
        }
        for name, content in files.items():
            with open(os.path.join(tmp, name), "w") as f:
                f.write(content)

        # Build native AOT & C baselines
        compile_ms = {}
        for name in ["fib35", "sieve", "arc_churn", "async_http_sqlite"]:
            t0 = time.perf_counter()
            subprocess.run(
                [blaze, "build", "--target", "native", "-o", os.path.join(tmp, f"{name}_nat"), os.path.join(tmp, f"{name}.bl")],
                cwd=tmp,
                check=True,
                capture_output=True,
            )
            compile_ms[name] = (time.perf_counter() - t0) * 1000.0
        subprocess.run(["gcc", "-O2", os.path.join(tmp, "fib35_baseline.c"), "-o", os.path.join(tmp, "fib35_c")], check=True)
        subprocess.run(["gcc", "-O2", os.path.join(tmp, "sieve_baseline.c"), "-o", os.path.join(tmp, "sieve_c")], check=True)

        # Build WASM32 & RP2040 artifacts
        t0 = time.perf_counter()
        subprocess.run(
            [blaze, "build", "--target", "wasm32", "-o", os.path.join(tmp, "wasm_bench.wasm"), os.path.join(tmp, "wasm_bench.bl")],
            cwd=tmp,
            check=True,
            capture_output=True,
        )
        compile_ms["wasm_bench"] = (time.perf_counter() - t0) * 1000.0
        t0 = time.perf_counter()
        subprocess.run(
            [blaze, "build", "--target", "rp2040", "-o", os.path.join(tmp, "pico_pure_blink.elf"), os.path.join(REPO, "examples/freestanding/pico_pure_blink.bl")],
            cwd=tmp,
            check=True,
            capture_output=True,
        )
        compile_ms["pico_pure_blink"] = (time.perf_counter() - t0) * 1000.0

        print("Compile times (ms):", {k: round(v, 1) for k, v in compile_ms.items()})
        w1_t, w1_r = bench("W1 fib(35) Blaze Native", [os.path.join(tmp, "fib35_nat")], "9227465", runs, tmp)
        bench("W1 fib(35) Blaze VM", [blaze, "run", os.path.join(tmp, "fib35.bl")], "9227465", runs, tmp)
        bench("W1 fib(35) Python", [sys.executable, os.path.join(tmp, "fib35.py")], "9227465", runs, tmp)
        bench("W1 fib(35) C -O2", [os.path.join(tmp, "fib35_c")], "9227465", runs, tmp)

        w2_t, w2_r = bench("W2 Sieve 1M Blaze Native", [os.path.join(tmp, "sieve_nat")], "78498", runs, tmp)
        bench("W2 Sieve 1M Blaze VM", [blaze, "run", os.path.join(tmp, "sieve.bl")], "78498", runs, tmp)
        bench("W2 Sieve 1M Python", [sys.executable, os.path.join(tmp, "sieve.py")], "78498", runs, tmp)
        bench("W2 Sieve 1M C -O2", [os.path.join(tmp, "sieve_c")], "78498", runs, tmp)

        w3_t, w3_r = bench("W3 100k Churn Blaze Native", [os.path.join(tmp, "arc_churn_nat")], "38024132", runs, tmp)
        bench("W3 100k Churn Blaze VM", [blaze, "run", os.path.join(tmp, "arc_churn.bl")], "38024132", runs, tmp)
        bench("W3 100k Churn Python", [sys.executable, os.path.join(tmp, "arc_churn.py")], "38024132", runs, tmp)

        w4_t, w4_r = bench("W4 Async SQLite Native", [os.path.join(tmp, "async_http_sqlite_nat")], "ASYNC_OK ops=1600 rows=800", runs, tmp)
        bench("W4 Async SQLite VM", [blaze, "run", os.path.join(tmp, "async_http_sqlite.bl")], "ASYNC_OK ops=1600 rows=800", runs, tmp)
        w4_rps = 1601.0 / (w4_t / 1000.0)
        print(f"W4 Async throughput: {w4_rps:.0f} req/s")

        if shutil.which("node"):
            bench("W5 WASM32 Sieve 10x (>256KB)", ["node", os.path.join(tmp, "wasm_bench_run.mjs"), "sieve"], "WASM_SIEVE_10X ans=78498", runs, tmp)
            bench("W5 WASM32 Boundary 1M", ["node", os.path.join(tmp, "wasm_bench_run.mjs"), "boundary"], "WASM_BOUNDARY_1M", runs, tmp)

        wasm_sz = os.path.getsize(os.path.join(tmp, "wasm_bench.wasm"))
        uf2_sz = os.path.getsize(os.path.join(tmp, "pico_pure_blink.uf2"))
        print(f"Artifact sizes: wasm_bench.wasm={wasm_sz} B, pico_pure_blink.uf2={uf2_sz} B")

        if check_mode:
            assert w1_t < 80.0, f"Gate W1 failed: fib(35)={w1_t:.2f}ms >= 80ms"
            assert w2_t < 20.0, f"Gate W2 time failed: sieve={w2_t:.2f}ms >= 20ms"
            assert w2_r < 5120, f"Gate W2 RSS failed: {w2_r} KB >= 5120 KB"
            assert w3_r < 15360, f"Gate W3 RSS failed: {w3_r} KB >= 15360 KB"
            assert w4_rps > 6500.0, f"Gate W4 req/s failed: {w4_rps:.0f} <= 6500 req/s"
            print("ALL PHASE 6 GATES PASSED!")


if __name__ == "__main__":
    main()
