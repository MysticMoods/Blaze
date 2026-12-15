"""Reproducible v1.5.0 benchmark sweep across Blaze (Native AOT & VM), C, Rust, and Python 3.

Usage:
    python3 bench/v150_suite.py [--runs 5]
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import re
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_BLAZE = REPO / "target" / "release" / "blaze"

FIB_BL = """# @strict
def fib(n: i64) -> i64 {
    if n < 2 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}
print(fib(35))
"""

FIB_PY = """def fib(n: int) -> int:
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)
print(fib(35))
"""

FIB_C = """#include <stdio.h>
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

FIB_RS = """fn fib(n: i64) -> i64 {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}
fn main() {
    println!("{}", fib(std::hint::black_box(35)));
}
"""

SIEVE_BL = """# @strict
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

SIEVE_PY = """def sieve(n: int) -> int:
    flags = bytearray([1]) * (n + 1)
    flags[0] = 0
    flags[1] = 0
    p = 2
    while p * p <= n:
        if flags[p]:
            j = p * p
            step = p
            flags[j:n + 1:step] = bytearray(((n - j) // step) + 1)
        p += 1
    return sum(flags)
print(sieve(1000000))
"""

SIEVE_C = """#include <stdio.h>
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

SIEVE_RS = """fn sieve(n: usize) -> usize {
    let mut flags = vec![1u8; n + 1];
    flags[0] = 0;
    flags[1] = 0;
    let mut p = 2usize;
    while p * p <= n {
        if flags[p] == 1 {
            let mut j = p * p;
            while j <= n {
                flags[j] = 0;
                j += p;
            }
        }
        p += 1;
    }
    flags[2..=n].iter().map(|&b| b as usize).sum()
}
fn main() {
    println!("{}", sieve(std::hint::black_box(1_000_000)));
}
"""

CSV_HASH_BL = """import csv
import hash
rows_txt = []
for i in range(10000) {
    rows_txt.append(f"node_{i % 64},{100 + (i % 900)},\\"ok,strict\\",{i}")
}
raw = "\\n".join(rows_txt)
rows = csv.parse(raw)
acc = 0
for r in rows {
    d = hash.sha256_hex(f"{r[0]}:{r[1]}:{r[3]}")
    acc = acc + len(d)
}
print(f"{len(rows)} {acc}")
"""

CSV_HASH_PY = """import csv
import hashlib
rows_txt = [f'node_{i % 64},{100 + (i % 900)},"ok,strict",{i}' for i in range(10000)]
rows = list(csv.reader(rows_txt))
acc = 0
for r in rows:
    d = hashlib.sha256(f"{r[0]}:{r[1]}:{r[3]}".encode()).hexdigest()
    acc += len(d)
print(f"{len(rows)} {acc}")
"""

CSV_HASH_C = r"""#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const uint32_t K[64] = {
    0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
    0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
    0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
    0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
    0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
    0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
    0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
    0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2
};
static inline uint32_t rotr(uint32_t x, int n) { return (x >> n) | (x << (32 - n)); }
static void sha256_hex_len(const char *msg, size_t len, char out[65], int *out_len) {
    uint8_t blk[64];
    memset(blk, 0, sizeof(blk));
    memcpy(blk, msg, len);
    blk[len] = 0x80;
    uint64_t bits = (uint64_t)len * 8ULL;
    for (int i = 0; i < 8; i++) blk[63 - i] = (uint8_t)((bits >> (i * 8)) & 0xFF);
    uint32_t w[64];
    for (int i = 0; i < 16; i++)
        w[i] = ((uint32_t)blk[i*4]<<24)|((uint32_t)blk[i*4+1]<<16)|((uint32_t)blk[i*4+2]<<8)|blk[i*4+3];
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = rotr(w[i-15],7) ^ rotr(w[i-15],18) ^ (w[i-15]>>3);
        uint32_t s1 = rotr(w[i-2],17) ^ rotr(w[i-2],19) ^ (w[i-2]>>10);
        w[i] = w[i-16] + s0 + w[i-7] + s1;
    }
    uint32_t a=0x6a09e667,b=0xbb67ae85,c=0x3c6ef372,d=0xa54ff53a,e=0x510e527f,f=0x9b05688c,g=0x1f83d9ab,h=0x5be0cd19;
    for (int i = 0; i < 64; i++) {
        uint32_t S1 = rotr(e,6)^rotr(e,11)^rotr(e,25);
        uint32_t ch = (e&f)^((~e)&g);
        uint32_t t1 = h + S1 + ch + K[i] + w[i];
        uint32_t S0 = rotr(a,2)^rotr(a,13)^rotr(a,22);
        uint32_t maj = (a&b)^(a&c)^(b&c);
        uint32_t t2 = S0 + maj;
        h=g; g=f; f=e; e=d+t1; d=c; c=b; b=a; a=t1+t2;
    }
    uint32_t st[8] = {
        a+0x6a09e667, b+0xbb67ae85, c+0x3c6ef372, d+0xa54ff53a,
        e+0x510e527f, f+0x9b05688c, g+0x1f83d9ab, h+0x5be0cd19
    };
    static const char hx[] = "0123456789abcdef";
    for (int i = 0; i < 8; i++) {
        for (int n = 0; n < 8; n++) out[i*8 + (7-n)] = hx[(st[i] >> (n*4)) & 0xF];
    }
    out[64] = '\0';
    *out_len = (int)strlen(out);
}
int main(void) {
    size_t cap = 600000;
    char *raw = malloc(cap);
    size_t pos = 0;
    for (int i = 0; i < 10000; i++) {
        if (i > 0) raw[pos++] = '\n';
        pos += (size_t)snprintf(raw + pos, cap - pos, "node_%d,%d,\"ok,strict\",%d", i % 64, 100 + (i % 900), i);
    }
    char fields[4][64];
    int row_cnt = 0;
    long long acc = 0;
    int col = 0, flen = 0, in_q = 0;
    for (size_t i = 0; i <= pos; i++) {
        char ch = (i < pos) ? raw[i] : '\n';
        if (in_q) {
            if (ch == '"') in_q = 0;
            else if (flen < 63) fields[col][flen++] = ch;
        } else {
            if (ch == '"') in_q = 1;
            else if (ch == ',') { fields[col][flen] = '\0'; col++; flen = 0; }
            else if (ch == '\n') {
                fields[col][flen] = '\0';
                char msg[256];
                char hex[65];
                int mlen = snprintf(msg, sizeof(msg), "%s:%s:%s", fields[0], fields[1], fields[3]);
                int dlen = 0;
                sha256_hex_len(msg, (size_t)mlen, hex, &dlen);
                acc += dlen;
                row_cnt++;
                col = 0; flen = 0;
            } else if (flen < 63) fields[col][flen++] = ch;
        }
    }
    free(raw);
    printf("%d %lld\n", row_cnt, acc);
    return 0;
}
"""

CSV_HASH_RS = r"""const K: [u32; 64] = [
    0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
    0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
    0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
    0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
    0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
    0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
    0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
    0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2
];
fn sha256_hex(msg: &[u8]) -> String {
    let mut blk = [0u8; 64];
    blk[..msg.len()].copy_from_slice(msg);
    blk[msg.len()] = 0x80;
    let bits = (msg.len() as u64) * 8;
    blk[56..64].copy_from_slice(&bits.to_be_bytes());
    let mut w = [0u32; 64];
    for i in 0..16 { w[i] = u32::from_be_bytes([blk[i*4], blk[i*4+1], blk[i*4+2], blk[i*4+3]]); }
    for i in 16..64 {
        let s0 = w[i-15].rotate_right(7) ^ w[i-15].rotate_right(18) ^ (w[i-15] >> 3);
        let s1 = w[i-2].rotate_right(17) ^ w[i-2].rotate_right(19) ^ (w[i-2] >> 10);
        w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1);
    }
    let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h): (u32, u32, u32, u32, u32, u32, u32, u32) =
        (0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19);
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        h=g; g=f; f=e; e=d.wrapping_add(t1); d=c; c=b; b=a; a=t1.wrapping_add(t2);
    }
    let out = [a.wrapping_add(0x6a09e667),b.wrapping_add(0xbb67ae85),c.wrapping_add(0x3c6ef372),d.wrapping_add(0xa54ff53a),
               e.wrapping_add(0x510e527f),f.wrapping_add(0x9b05688c),g.wrapping_add(0x1f83d9ab),h.wrapping_add(0x5be0cd19)];
    format!("{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}", out[0],out[1],out[2],out[3],out[4],out[5],out[6],out[7])
}
fn parse_csv(raw: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::with_capacity(10000);
    let mut row = Vec::with_capacity(4);
    let mut field = String::new();
    let mut in_q = false;
    for ch in raw.chars() {
        if in_q {
            if ch == '"' { in_q = false; } else { field.push(ch); }
        } else if ch == '"' && field.is_empty() {
            in_q = true;
        } else if ch == ',' {
            row.push(std::mem::take(&mut field));
        } else if ch == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(ch);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}
fn main() {
    let mut lines = Vec::with_capacity(10000);
    for i in 0..10000 { lines.push(format!("node_{},{},\"ok,strict\",{}", i % 64, 100 + (i % 900), i)); }
    let raw = lines.join("\n");
    let rows = parse_csv(&raw);
    let mut acc = 0usize;
    for r in &rows {
        let s = format!("{}:{}:{}", r[0], r[1], r[3]);
        acc += sha256_hex(s.as_bytes()).len();
    }
    println!("{} {}", rows.len(), acc);
}
"""

AIO_HTTP_BL = """import aio
import sys

shutting_down = false
port_bound = 0

async def handle_conn(conn, lst_fd) {
    global shutting_down
    buf = ""
    while true {
        chunk = await aio.tcp_read(conn, 2048)
        if len(chunk) == 0 {
            break
        }
        buf = buf + chunk.decode()
        if "\\r\\n\\r\\n" in buf {
            break
        }
    }
    first = buf.split("\\r\\n")[0].split(" ")
    path = first[1] if len(first) >= 2 else "/"
    if path == "/shutdown" {
        shutting_down = true
        body = "{\\"ok\\":false}"
        await aio.tcp_write(conn, f"HTTP/1.1 200 OK\\r\\nContent-Type: application/json\\r\\nContent-Length: {len(body)}\\r\\nConnection: close\\r\\n\\r\\n{body}")
        aio.tcp_close(conn)
        wake = await aio.tcp_connect("127.0.0.1", port_bound)
        aio.tcp_close(wake)
        return
    }
    body = "{\\"ok\\":true}"
    await aio.tcp_write(conn, f"HTTP/1.1 200 OK\\r\\nContent-Type: application/json\\r\\nContent-Length: {len(body)}\\r\\nConnection: close\\r\\n\\r\\n{body}")
    aio.tcp_close(conn)
}

async def serve(port: int) {
    global port_bound
    lst = aio.tcp_listen(port, "127.0.0.1")
    port_bound = int(aio.local_address(lst).split(":")[1])
    print(f"READY {port_bound}")
    sys.flush()
    while not shutting_down {
        conn = await aio.tcp_accept(lst)
        if shutting_down {
            aio.tcp_close(conn)
            break
        }
        aio.spawn(handle_conn(conn, lst))
    }
    aio.tcp_close(lst)
}

aio.run(serve(0))
"""

AIO_HTTP_PY = """import asyncio
import sys

stop_ev = None

async def handle_conn(reader, writer):
    data = await reader.readuntil(b"\\r\\n\\r\\n")
    first = data.split(b"\\r\\n", 1)[0].split(b" ")
    path = first[1] if len(first) >= 2 else b"/"
    if path == b"/shutdown":
        body = b'{"ok":false}'
        writer.write(b"HTTP/1.1 200 OK\\r\\nContent-Type: application/json\\r\\nContent-Length: 12\\r\\nConnection: close\\r\\n\\r\\n" + body)
        await writer.drain()
        writer.close()
        stop_ev.set()
        return
    body = b'{"ok":true}'
    writer.write(b"HTTP/1.1 200 OK\\r\\nContent-Type: application/json\\r\\nContent-Length: 11\\r\\nConnection: close\\r\\n\\r\\n" + body)
    await writer.drain()
    writer.close()

async def main():
    global stop_ev
    stop_ev = asyncio.Event()
    srv = await asyncio.start_server(handle_conn, "127.0.0.1", 0)
    port = srv.sockets[0].getsockname()[1]
    print(f"READY {port}", flush=True)
    await stop_ev.wait()
    srv.close()
    await srv.wait_closed()

asyncio.run(main())
"""


def measure_cmd(cmd, env=None, runs=5):
    times_ms = []
    rss_kb = []
    stdout_val = ""
    # Warm-up
    subprocess.run(cmd, env=env, capture_output=True, text=True, check=True)
    for _ in range(runs):
        t0 = time.perf_counter()
        res = subprocess.run(["/usr/bin/time", "-v", *cmd], env=env, capture_output=True, text=True, check=True)
        t1 = time.perf_counter()
        times_ms.append((t1 - t0) * 1000.0)
        stdout_val = res.stdout.strip()
        m = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", res.stderr)
        rss_kb.append(int(m.group(1)) if m else 0)
    return {
        "median_ms": round(statistics.median(times_ms), 2),
        "rss_mb": round(statistics.median(rss_kb) / 1024.0, 2),
        "out": stdout_val,
    }


async def drive_http(port: int, total_requests: int = 2000, concurrency: int = 32) -> float:
    sem = asyncio.Semaphore(concurrency)
    req_bytes = f"GET /ping HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n".encode()

    async def one():
        async with sem:
            reader, writer = await asyncio.open_connection("127.0.0.1", port)
            writer.write(req_bytes)
            await writer.drain()
            data = await reader.read()
            writer.close()
            assert b'{"ok":true}' in data

    t0 = time.perf_counter()
    await asyncio.gather(*(one() for _ in range(total_requests)))
    return time.perf_counter() - t0


def measure_http_server(cmd, env=None, runs=5, total_requests=2000, concurrency=32):
    rps_list = []
    rss_kb = []
    # Warmup + measured runs
    for idx in range(runs + 1):
        proc = subprocess.Popen(
            ["/usr/bin/time", "-v", *cmd],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        port = None
        for _ in range(100):
            ln = proc.stdout.readline()
            m = re.search(r"READY\s+(\d+)", ln)
            if m:
                port = int(m.group(1))
                break
        assert port is not None, f"failed startup: {proc.stderr.read()}"
        elapsed = asyncio.run(drive_http(port, total_requests=total_requests, concurrency=concurrency))
        # Shutdown
        with socket.create_connection(("127.0.0.1", port), timeout=5) as s:
            s.sendall(f"GET /shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n".encode())
            s.recv(1024)
        _, err = proc.communicate(timeout=10)
        assert proc.returncode == 0, err
        m_rss = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", err)
        if idx > 0:
            rps_list.append(total_requests / elapsed)
            rss_kb.append(int(m_rss.group(1)) if m_rss else 0)
    return {
        "median_rps": round(statistics.median(rps_list), 1),
        "rss_mb": round(statistics.median(rss_kb) / 1024.0, 2),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--blaze", default=str(DEFAULT_BLAZE))
    args = ap.parse_args()
    blaze = str(Path(args.blaze).resolve())
    env = os.environ.copy()
    env["BLAZE_PATH"] = str(REPO / "stdlib")

    results = {}
    with tempfile.TemporaryDirectory(prefix="blaze_v150_bench_") as td:
        w = Path(td)
        benchmarks = [
            ("fib35", FIB_BL, FIB_PY, FIB_C, FIB_RS, "9227465"),
            ("sieve1m", SIEVE_BL, SIEVE_PY, SIEVE_C, SIEVE_RS, "78498"),
            ("csv_hash_10k", CSV_HASH_BL, CSV_HASH_PY, CSV_HASH_C, CSV_HASH_RS, "10000 640000"),
        ]
        for key, bl_src, py_src, c_src, rs_src, expected in benchmarks:
            bl_file = w / f"{key}.bl"
            py_file = w / f"{key}.py"
            c_file = w / f"{key}_ref.c"
            rs_file = w / f"{key}_ref.rs"
            bl_file.write_text(bl_src)
            py_file.write_text(py_src)
            c_file.write_text(c_src)
            rs_file.write_text(rs_src)

            bl_bin = w / f"{key}_bl"
            c_bin = w / f"{key}_c"
            rs_bin = w / f"{key}_rs"
            subprocess.run([blaze, "build", "--target", "native", str(bl_file), "-o", str(bl_bin)], env=env, check=True, stdout=subprocess.DEVNULL)
            subprocess.run(["gcc", "-O3", str(c_file), "-o", str(c_bin)], check=True)
            subprocess.run(["rustc", "-O", str(rs_file), "-o", str(rs_bin)], check=True)

            row = {
                "blaze_native": measure_cmd([str(bl_bin)], env=env, runs=args.runs),
                "blaze_vm": measure_cmd([blaze, "run", str(bl_file)], env=env, runs=args.runs),
                "c_o3": measure_cmd([str(c_bin)], runs=args.runs),
                "rust_o": measure_cmd([str(rs_bin)], runs=args.runs),
                "python3": measure_cmd(["python3", str(py_file)], runs=args.runs),
            }
            for target_name, m in row.items():
                assert m["out"] == expected, f"{key} {target_name}: expected {expected!r}, got {m['out']!r}"
            results[key] = row

        # Async HTTP throughput benchmark (2,000 requests @ c=32)
        aio_bl = w / "aio_http.bl"
        aio_py = w / "aio_http.py"
        aio_bl.write_text(AIO_HTTP_BL)
        aio_py.write_text(AIO_HTTP_PY)
        aio_bin = w / "aio_http_bl"
        subprocess.run([blaze, "build", "--target", "native", str(aio_bl), "-o", str(aio_bin)], env=env, check=True, stdout=subprocess.DEVNULL)

        results["aio_http_2000_c32"] = {
            "blaze_native_aio": measure_http_server([str(aio_bin)], env=env, runs=args.runs),
            "python3_asyncio": measure_http_server(["python3", str(aio_py)], runs=args.runs),
        }

    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
