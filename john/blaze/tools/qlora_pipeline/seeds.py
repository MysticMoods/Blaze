"""Task seed generator across 6 Blaze categories for QLoRA synthesis."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import List


@dataclass(frozen=True)
class TaskSeed:
    seed_id: str
    category: str
    instruction: str


def load_anchors(repo_root: Path) -> str:
    """Load one compact verified anchor snippet from repo tests."""
    path = repo_root / "tests" / "test_aio_http_sqlite.bl"
    if path.is_file():
        lines = path.read_text(encoding="utf-8").splitlines()[12:38]
        return "# Anchor from test_aio_http_sqlite.bl\n" + "\n".join(lines)
    return ""


_TEMPLATES: dict[str, list[str]] = {
    "a_parsers": [
        "Write a Blaze program implementing run-length encoding (`rle_encode(s: str) -> str`) and decoding (`rle_decode(s: str) -> str`) over lowercase ASCII strings. Test multiple inputs and edge cases (empty string, single char, runs > 9) inside `main() -> nil`, print `PASS` on success.",
        "Write a Blaze program implementing a key=value query-string parser (`parse_kv(s: str) -> dict[str, str]`) splitting on `&` and `=`, ignoring empty segments. Assert expected keys/values and edge cases inside `main() -> nil`, print `PASS`.",
        "Write a Blaze program that finds the longest substring without repeating ASCII characters (`longest_unique(s: str) -> int`) using a sliding window over `s[i:i+1]`. Verify against empty, all-identical, and mixed strings in `main() -> nil`, print `PASS`.",
        "Write a Blaze program implementing a balanced delimiter checker (`is_balanced(s: str) -> bool`) supporting `()`, `[]`, `{}` with a list stack. Verify balanced and unbalanced edge cases in `main() -> nil`, print `PASS`.",
        "Write a Blaze program implementing hex encoding and decoding (`hex_encode(b: bytes) -> str` and `hex_decode(s: str) -> bytes`). Verify round-trip and invalid-length handling in `main() -> nil`, print `PASS`.",
    ],
    "b_strict_numeric": [
        "Write a `# @strict` Blaze module with unboxed `i64` arithmetic implementing iterative Fibonacci and binary search over a fixed array `[i64; 8]`. Verify outputs in `def main() -> nil` with runtime checks and print the results.",
        "Write a `# @strict` Blaze program computing prefix sums and range queries on `[i64; 6]` plus an `i64` dot-product helper `def dot(a: [i64; 4], b: [i64; 4]) -> i64`. Verify sums in `main() -> nil` and print `PASS`.",
        "Write a `# @strict` Blaze program implementing CRC16-CCITT (`0x1021`, init `0xFFFF`) over a fixed `[u8; 8]` byte buffer (`def crc16(buf: [u8; 8], count: i32) -> u16`). Verify deterministic checksums in `main() -> nil` and print the hex/int checksum.",
        "Write a `# @strict` Blaze program implementing integer GCD, LCM, and modular exponentiation (`mod_pow(base: i64, exp: i64, m: i64) -> i64`) using typed `i64` loops. Verify properties in `main() -> nil` and print `PASS`.",
        "Write a `# @strict` Blaze program implementing a fixed-capacity ring buffer over `[i32; 8]` (push/pop index wraparound with count). Assert FIFO order and wraparound in `main() -> nil` and print `PASS`.",
    ],
    "c_structs_enums": [
        "Write a Blaze program defining a `struct Point { x: i64\\n y: i64 }` (newline-separated fields) and `enum Dir { North, East, South, West }` with a step helper `def move_pt(p: Point, d: Dir) -> Point` using `if d == Dir.North { ... } elif ...`. Test all 4 directions in `main() -> nil` and print final coordinates.",
        "Write a Blaze program defining `enum TokenKind { Num, Op, End }` and `struct Token { kind: TokenKind\\n value: i64 }` with a helper `def eval_pair(a: Token, b: Token, op: i64) -> i64`. Assert results in `main() -> nil` and print `PASS`.",
        "Write a Blaze program using a `class Counter` (`def init(self, start: int)`) and an `enum Mode { StepUp, StepDown }` to simulate state transitions. Assert state values after a sequence of commands in `main() -> nil` and print `PASS`.",
        "Write a Blaze program defining `struct Rect { w: i64\\n h: i64 }` and `def area(r: Rect) -> i64` / `def perimeter(r: Rect) -> i64` plus `enum ShapeTag { Small, Large }` classification helper. Test in `main() -> nil` and print `PASS`.",
        "Write a Blaze program modeling a simple traffic light with `enum Signal { Red, Yellow, Green }` and `struct Intersection { sig: Signal\\n ticks: i64 }`, advancing transitions cleanly via `if/elif`. Verify full cycle in `main() -> nil` and print `PASS`.",
    ],
    "d_error_handling": [
        "Write a Blaze program implementing `def parse_port(raw: str) -> int` that trims whitespace, validates digits (`'0' <= ch and ch <= '9'`), enforces range `1..65535`, and throws descriptive errors. Test valid ports and verify invalid inputs via `try { ... } catch e { msg = str(e) } finally { ... }` in `main() -> nil`, print `PASS`.",
        "Write a Blaze program implementing `def safe_div(a: int, b: int) -> int` that throws on zero divisor, nested inside a `try/catch/finally` helper verifying cleanup `finally` ALWAYS executes on both normal and error paths. Assert log trace in `main() -> nil` and print `PASS`.",
        "Write a Blaze program validating a multi-field JSON payload (`json.loads`) inside `try/catch` and throwing custom error messages for missing keys or negative amounts. Test both valid and failing payloads in `main() -> nil` and print `PASS`.",
        "Write a Blaze program implementing a recursive-safe bounded integer accumulator with explicit validation errors and `try/catch/finally` state rollback semantics (`balance` preserved on throw). Assert rollback invariants in `main() -> nil` and print `PASS`.",
    ],
    "e_async_aio": [
        "Write a Blaze `import aio` program with an `async def producer(ch: int) -> nil` sending 5 integers (`aio.chan_send`) and a sentinel `-1`, and `async def consumer(ch: int) -> int` summing them (`aio.chan_recv`) inside `try/finally`. Run with `aio.run(main())`, verify sum == 150, print `PASS`.",
        "Write a Blaze `import aio` program spawning two concurrent `async def` workers writing to a shared channel (`aio.chan_send`/`aio.chan_recv`) and collecting totals with `await`. Verify exact combined sum in `main() -> nil` and print `PASS`.",
        "Write a Blaze `import aio` loopback TCP echo test (`aio.tcp_listen(0, \"127.0.0.1\")`, `aio.local_address`, `aio.tcp_connect`, `aio.tcp_accept`, `aio.tcp_write`, `aio.tcp_read`, `aio.tcp_close`) ensuring client receives exact echoed bytes cleanly. Verify in `aio.run(main())` and print `PASS`.",
        "Write a Blaze `import aio` pipeline with two chained channels (`ch1 -> stage -> ch2`) transforming numbers in `async def` tasks with `try/finally` completion markers. Assert transformed total in `aio.run(main())` and print `PASS`.",
    ],
    "f_c_ffi": [
        "Write a Blaze Native AOT C FFI program using `link(\"m\")`, `c_import(\"math.h\")`, `extern def hypot(x: f64, y: f64) -> f64` and `extern def sqrt(x: f64) -> f64` to compute triangle hypotenuses and distances. Verify `(3.0, 4.0) -> 5.0` inside `main() -> nil` and print `PASS`.",
        "Write a Blaze Native AOT C FFI program using `c_import(\"string.h\")`, `extern def strlen(s: str) -> int`, and `c_import(\"ctype.h\")` or `c_import(\"stdlib.h\")` `extern def atoi(s: str) -> int` to compute string lengths and integer parses. Verify assertions in `main() -> nil` and print `PASS`.",
        "Write a Blaze Native AOT C FFI program using `link(\"z\")`, `c_import(\"zlib.h\")`, and `extern def crc32(crc: u64, buf: bytes, length: u32) -> u64` to verify zlib CRC32 on `b\"123456789\"` (`0xCBF43926` == `3421780262`). Assert equality in `main() -> nil` and print `PASS`.",
        "Write a Blaze Native AOT C FFI program using `link(\"m\")`, `c_import(\"math.h\")`, `extern def fmod(x: f64, y: f64) -> f64`, `extern def floor(x: f64) -> f64` to normalize angles into `[0, 360)`. Assert edge cases (`-30.0`, `390.0`) in `main() -> nil` and print `PASS`.",
    ],
}


def generate_seeds(count: int) -> List[TaskSeed]:
    categories = list(_TEMPLATES.keys())
    seeds: List[TaskSeed] = []
    for idx in range(count):
        cat = categories[idx % len(categories)]
        prompts = _TEMPLATES[cat]
        prompt = prompts[(idx // len(categories)) % len(prompts)]
        seeds.append(
            TaskSeed(
                seed_id=f"{cat}_{idx:04d}",
                category=cat,
                instruction=prompt,
            )
        )
    return seeds
