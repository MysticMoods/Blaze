"""Combinatorial task seed generator across 6 Blaze categories (500+ unique tasks)."""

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


def _build_a_parsers() -> List[str]:
    out: List[str] = []
    # Run-length codecs across varying markers/alphabets
    for marker in ("counts-after", "counts-before"):
        for sample in ("aaabbbcca", "wwwwaaadexxxxxx", "abcdef"):
            out.append(
                f"Write a Blaze program implementing run-length encoding ({marker}, e.g. 'aaab' -> 'a3b1' or '3a1b') with `rle_encode(s: str) -> str` and `rle_decode(s: str) -> str` using explicit type annotations and `'0' <= ch and ch <= '9'` checks (avoid `.isdigit()`). Verify round-trip on empty string and `\"{sample}\"` in `def main() -> nil`, print `PASS`."
            )
    # Delimited KV / config parsers
    for pair_sep, kv_sep in (("&", "="), (";", "="), (",", ":"), ("|", "->")):
        for strip_ws in ("trimming whitespace around keys/values", "preserving exact values"):
            out.append(
                f"Write a Blaze program implementing `parse_kv(s: str) -> dict[str, str]` splitting records on `'{pair_sep}'` and key/value on `'{kv_sep}'`, skipping empty records and {strip_ws}. Verify normal, missing-separator, and empty-input cases in `def main() -> nil`, print `PASS`."
            )
    # Delimiter balance & stack checkers
    for pairs_desc, extra in (
        ("`()`, `[]`, `{}`", "unclosed opener and extra closer"),
        ("`()` and `[]` with escaped chars skipped", "nested valid and mismatched closer"),
        ("`<>` and `{}`", "deeply nested tags"),
    ):
        out.append(
            f"Write a Blaze program implementing `is_balanced(s: str) -> bool` supporting {pairs_desc} via a `list[str]` stack (indexing `s[i:i+1]`). Assert true/false edge cases ({extra}) inside `def main() -> nil`, print `PASS`."
        )
    # Hex/cipher/varint/csv/sliding-window/glob/norm/kv across extra variants
    for algo_desc in (
        "hex encoding/decoding (`hex_encode(b: bytes) -> str`, `hex_decode(s: str) -> bytes`)",
        "Caesar cipher shift on ASCII lowercase (`shift_str(s: str, k: int) -> str` with wraparound mod 26)",
        "LEB128 unsigned varint encode/decode into `list[int]` (`encode_uvarint(n: int) -> list[int]`)",
        "CSV single-line splitter handling quoted commas and doubled quotes `\"\"` (`split_csv_line(line: str) -> list[str]`)",
        "longest substring without repeating ASCII chars (`longest_unique(s: str) -> int`) using `s[i:i+1]`",
        "exact wildcard pattern matcher supporting `?` and `*` (`glob_match(pat: str, text: str) -> bool`)",
        "URL path normalizer collapsing `//`, `/./`, `/dir/../` (`norm_path(p: str) -> str`)",
        "JSON-like flat object serializer (`serialize_kv(d: dict[str, str]) -> str` escaping quotes and backslashes)",
        "Base16 nibble checksum formatter & verifier (`add_tag(msg: str) -> str`)",
        "snake_case to camelCase converter (`to_camel(s: str) -> str`) handling leading/multiple underscores",
        "trim-and-collapse internal whitespace helper (`collapse_ws(s: str) -> str`)",
    ):
        for tag in (
            "normal inputs + empty boundary",
            "multi-token inputs + repeated separators",
            "edge boundary + roundtrip check",
            "unicode-safe ASCII subset + invalid case",
        ):
            out.append(
                f"Write a Blaze program implementing {algo_desc} avoiding `.isdigit()`/`.isalpha()`/`.format()` and using only `str` methods `.split`, `.strip`, `.find`, `.replace`. Test {tag} inside `def main() -> nil`, print `PASS`."
            )
    # String tokenizers & state machines
    for mode in ("words and integers", "identifiers and +/-/* operators", "ini sections `[sec]` and `k=v` lines"):
        for strict_hint in ("", "# @strict "):
            for check_case in ("mixed spacing", "empty lines and comments `#`", "consecutive tokens"):
                out.append(
                    f"Write a {strict_hint}Blaze tokenizer/scanner for {mode} avoiding `.isdigit()` (use `'0' <= c and c <= '9'`) and storing tokens in a `list[str]`. Test {check_case} in `def main() -> nil`, print `PASS`."
                )
    return out


def _build_b_strict_numeric() -> List[str]:
    out: List[str] = []
    # Fixed array & slice reductions
    for n in (4, 6, 8, 10, 12):
        for ty in ("i64", "i32", "f64"):
            for op in ("prefix sum and range sum query", "dot product and max-element index scan", "in-place reverse and sortedness check"):
                zero = "0.0" if ty == "f64" else "0"
                init_vals = ", ".join([f"{i + 1}.0" if ty == "f64" else str(i + 1) for i in range(n)])
                out.append(
                    f"Write a `# @strict` Blaze program with explicit variable type annotations (`arr: [{ty}; {n}] = [{init_vals}]`, `acc: {ty} = {zero}`) implementing {op} over `[{ty}; {n}]` (do NOT pass untyped `list` where `[{ty}; {n}]` is expected). Verify assertions in `def main() -> nil`, print `PASS`."
                )
    # Bitwise / checksum / number theory kernels
    for algo in (
        "CRC16-CCITT (`0x1021`, init `0xFFFF`) over `[u8; 8]`",
        "FNV-1a 32-bit hash over `[u8; 8]` returning `u32`",
        "iterative GCD and LCM over `i64` pairs",
        "modular exponentiation `(base ** exp) mod m` by squaring (`i64`)",
        "fixed-capacity ring buffer over `[i32; 8]` tracking head, tail, count",
        "insertion sort over `[i64; 8]` preserving all elements",
        "binary search returning `-1` or index over sorted `[i64; 8]`",
        "1D moving-average filter over `[f64; 8]` with window size 3",
        "Hamming weight / popcount and parity over `u32`",
        "fixed-point `Q16.16` multiply and add using `i64` intermediates",
        "Fibonacci matrix/iterative step up to `n = 30` (`i64`)",
    ):
        for check in ("edge boundaries (0, 1, max)", "multiple deterministic vectors", "wraparound/empty edge cases"):
            out.append(
                f"Write a `# @strict` Blaze numeric program implementing {algo}. Annotate every parameter, return type, and fixed array (`x: [T; N] = [...]`). Verify {check} in `def main() -> nil`, print `PASS`."
            )
    return out


def _build_c_structs_enums() -> List[str]:
    out: List[str] = []
    domains = [
        ("Point { x: i64\\n y: i64 }", "Dir { North, East, South, West }", "move_pt(p: Point, d: Dir) -> Point"),
        ("Rect { w: i64\\n h: i64 }", "Scale { Half, Double, Triple }", "scale_rect(r: Rect, s: Scale) -> Rect"),
        ("Token { kind: TokKind\\n val: i64 }", "TokKind { Lit, Add, Mul }", "apply_tok(acc: i64, t: Token) -> i64"),
        ("Traffic { sig: Signal\\n ticks: i64 }", "Signal { Red, Yellow, Green }", "next_sig(t: Traffic) -> Traffic"),
        ("Packet { kind: PktKind\\n seq: i64\\n val: i64 }", "PktKind { Data, Ack, Reset }", "handle_pkt(p: Packet) -> i64"),
        ("Account { tier: Tier\\n balance: i64 }", "Tier { Free, Pro, Enterprise }", "bonus(a: Account) -> i64"),
        ("Task { state: State\\n retries: i64 }", "State { Pending, Running, Done, Failed }", "advance(t: Task) -> Task"),
        ("Sensor { kind: Kind\\n raw: i64 }", "Kind { Temp, Voltage, Current }", "calibrate(s: Sensor) -> i64"),
    ]
    for st, en, fn_sig in domains:
        for style in (
            "using newline-separated struct fields and `if/elif` enum comparison (do NOT use `match` so Native AOT compiles cleanly)",
            "testing every enum variant explicitly in `def main() -> nil` with runtime checks",
            "passing structs by value across 2 helper functions and checking invariants",
            "combining enum equality checks (`==`) with field arithmetic",
            "computing deterministic checksum over variant sequence",
        ):
            out.append(
                f"Write a Blaze program defining `struct {st}` and `enum {en}` with typed helper `def {fn_sig}` {style}. Assert expected results inside `def main() -> nil` and print `PASS`."
            )
    # Class + enum combos
    for cls_name, field in (("Buffer", "size"), ("Pipeline", "stage"), ("Machine", "cycles"), ("Scheduler", "queued"), ("Ledger", "balance"), ("Queue", "depth")):
        for n_ops in (3, 5, 7, 9):
            out.append(
                f"Write a Blaze program using `class {cls_name}` (`def init(self, v: int)`) and an `enum Cmd {{ Inc, Dec, Reset }}` dispatched via `if/elif` (not `match`), executing {n_ops} transitions updating `self.{field}` in `def main() -> nil`. Assert final `self.{field}` and print `PASS`."
            )
    return out


def _build_d_error_handling() -> List[str]:
    out: List[str] = []
    validators = [
        ("`parse_port(raw: str) -> int` validating whitespace-trimmed digits (`'0' <= ch and ch <= '9'`) in range `1..65535`", "\" 8080 \"", "\"99999\""),
        ("`parse_hex_byte(raw: str) -> int` validating 2 hex chars `'0'..'9'`/`'a'..'f'`/`'A'..'F'` into `0..255`", "\"FF\"", "\"ZZ\""),
        ("`safe_div(a: int, b: int) -> int` throwing on zero divisor or overflow sentinel", "20, 4", "20, 0"),
        ("`withdraw(bal: int, amt: int) -> int` throwing when `amt <= 0` or `amt > bal` with balance rollback", "100, 40", "100, 150"),
        ("`validate_email(s: str) -> str` checking exactly one `@`, non-empty user, and `.` in domain", "\"a@b.io\"", "\"bad-email\""),
        ("`parse_semver(s: str) -> list[int]` splitting on `.` into 3 non-negative integers", "\"1.4.0\"", "\"1.x\""),
        ("`bounded_index(xs: list[int], idx: int) -> int` throwing `IndexError: out of bounds` cleanly", "[10, 20, 30], 1", "[10, 20, 30], 5"),
        ("`check_json_order(raw: str) -> int` calling `json.loads(raw)` and throwing if qty <= 0 or key missing", "'{\"qty\":3}'", "'{\"qty\":-1}'"),
        ("`parse_bool_strict(s: str) -> bool` accepting only `'true'`/`'false'`/`'1'`/`'0'` after `.strip().lower()`", "\" TRUE \"", "\"maybe\""),
        ("`clamp_ratio(num: int, den: int) -> float` throwing on zero `den` or negative ratio", "3, 4", "3, 0"),
        ("`require_nonempty(keys: list[str], d: dict[str, str]) -> int` throwing the missing key name", "[\"host\"], {\"host\":\"lo\"}", "[\"host\"], {}"),
        ("`parse_ipv4_octet(s: str) -> int` checking 1..3 ASCII digits in `0..255`", "\"192\"", "\"300\""),
        ("`validate_slug(s: str) -> str` ensuring length 3..32 and lowercase `[a-z0-9-]` only", "\"blaze-v1\"", "\"A!B\""),
    ]
    for desc, good_arg, bad_arg in validators:
        for pattern in (
            "using `try { ... } catch e { msg = str(e) } finally { ... }` verifying `finally` always runs on BOTH valid and failing calls",
            "verifying `str(e)` contains expected substring inside `catch e` (avoid `e.message`)",
            "nested inside an outer helper propagating uncaught errors cleanly",
            "recording an audit trail list `events: list[str]` across `try`, `catch`, and `finally` blocks",
            "testing boundary values + 2 distinct malformed inputs",
        ):
            out.append(
                f"Write a Blaze program implementing {desc}, {pattern}. Test valid (`{good_arg}`) and failing (`{bad_arg}`) calls in `def main() -> nil`, print `PASS`."
            )
    return out


def _build_e_async_aio() -> List[str]:
    out: List[str] = []
    for count in (3, 5, 8, 10):
        for mult in (2, 5, 10, 25):
            expected = sum(i * mult for i in range(1, count + 1))
            out.append(
                f"Write a Blaze `import aio` program with `async def producer(ch: int) -> nil` sending `{count}` values (`i * {mult}` for `i` in `1..{count+1}`) plus `-1` sentinel via `await aio.chan_send(ch, ...)`, and `async def consumer(ch: int) -> int` summing with `await aio.chan_recv(ch)` inside `try/finally`. Verify `total == {expected}` in `aio.run(main())`, print `PASS`."
            )
    for workers in (2, 3, 4):
        for msgs in (3, 4, 6):
            total_sum = workers * sum(range(1, msgs + 1))
            out.append(
                f"Write a Blaze `import aio` program spawning `{workers}` concurrent `async def` producers writing `1..{msgs}` into a shared `ch = aio.channel()` via `aio.chan_send`, reading `{workers * msgs}` items in `main()` via `aio.chan_recv`, and asserting sum `== {total_sum}` before printing `PASS`."
            )
    for payload in ("ping", "hello-blaze", "DATA:1234", "ack-ok"):
        for rounds in (1, 2, 3):
            out.append(
                f"Write a Blaze `import aio` loopback TCP test using `aio.tcp_listen(0, \"127.0.0.1\")`, `aio.local_address(lst)[\"port\"]`, `aio.tcp_connect`, `aio.tcp_accept`, `aio.tcp_write`, `aio.tcp_read`, and `aio.tcp_close` echoing `\"{payload}\"` for `{rounds}` connection(s). Assert echoed response matches exactly and print `PASS`."
            )
    for stages in (2, 3, 4):
        for factor in (2, 3, 4, 5, 6):
            out.append(
                f"Write a Blaze `import aio` {stages}-stage channel pipeline transforming `1..4` by multiplying by `{factor}` per stage (`aio.chan_send`/`aio.chan_recv` + sentinel `-1`). Verify final output total in `aio.run(main())`, print `PASS`."
            )
    for delay_ms in (5, 10, 15):
        for n in (3, 5, 7):
            out.append(
                f"Write a Blaze `import aio` timer/channel producer sleeping `{delay_ms / 1000.0}`s (`await aio.sleep(...)`) between sending `{n}` items (`1..{n}`) on `ch = aio.channel()`. Verify exact received count and sum in `aio.run(main())`, print `PASS`."
            )
    return out


def _build_f_c_ffi() -> List[str]:
    out: List[str] = []
    math_specs = [
        ("hypot(x: f64, y: f64) -> f64", "hypot(3.0, 4.0) == 5.0 and hypot(5.0, 12.0) == 13.0"),
        ("sqrt(x: f64) -> f64", "sqrt(81.0) == 9.0 and sqrt(2.25) == 1.5"),
        ("fmod(x: f64, y: f64) -> f64", "fmod(10.5, 4.0) == 2.5"),
        ("floor(x: f64) -> f64` and `ceil(x: f64) -> f64", "floor(3.9) == 3.0 and ceil(3.1) == 4.0"),
        ("pow(x: f64, y: f64) -> f64", "pow(2.0, 10.0) == 1024.0"),
        ("fabs(x: f64) -> f64", "fabs(-42.5) == 42.5"),
        ("cos(x: f64) -> f64", "cos(0.0) == 1.0"),
        ("sin(x: f64) -> f64", "sin(0.0) == 0.0"),
        ("exp(x: f64) -> f64", "exp(0.0) == 1.0"),
    ]
    for sig, check_expr in math_specs:
        for extra in ("single check", "with typed wrapper function", "looping over 3 pairs/values", "comparing error margin < 1e-9"):
            out.append(
                f"Write a Blaze Native AOT C FFI program with `link(\"m\")`, `c_import(\"math.h\")`, `extern def {sig}` ({extra}). Assert `{check_expr}` inside `def main() -> nil` and print `PASS`."
            )

    libc_specs = [
        ("`c_import(\"string.h\")`", "extern def strlen(s: str) -> int` and `extern def strcmp(a: str, b: str) -> int", "strlen(\"blaze\") == 5 and strcmp(\"abc\", \"abc\") == 0"),
        ("`c_import(\"stdlib.h\")`", "extern def atoi(s: str) -> int` and `extern def abs(n: i32) -> i32", "atoi(\" -42 \") == -42 and abs(-9) == 9"),
        ("`c_import(\"zlib.h\")` (`link(\"z\")`)", "extern def crc32(crc: u64, buf: bytes, length: u32) -> u64", "crc32(0, b\"123456789\", 9) == 3421780262"),
        ("`c_import(\"zlib.h\")` (`link(\"z\")`)", "extern def adler32(adler: u64, buf: bytes, length: u32) -> u64", "adler32(1, b\"Wikipedia\", 9) == 300286872"),
        ("`c_import(\"ctype.h\")`", "extern def isdigit(c: i32) -> i32` and `extern def toupper(c: i32) -> i32", "isdigit(53) != 0 and toupper(97) == 65"),
        ("`c_import(\"ctype.h\")`", "extern def isalpha(c: i32) -> i32` and `extern def tolower(c: i32) -> i32", "isalpha(65) != 0 and tolower(90) == 122"),
        ("`c_import(\"string.h\")`", "extern def strncmp(a: str, b: str, n: usize) -> i32", "strncmp(\"blaze-lang\", \"blaze-ide\", 5) == 0"),
        ("`c_import(\"stdlib.h\")`", "extern def labs(n: i64) -> i64", "labs(-1000000000) == 1000000000"),
    ]
    for hdr, ext, check_expr in libc_specs:
        for style in ("direct assertions in `main()`", "wrapped in idiomatic typed Blaze helper function", "testing empty + boundary + nominal inputs", "verifying multiple test cases in a helper"):
            out.append(
                f"Write a Blaze Native AOT C FFI program using {hdr} and `{ext}` ({style}). Verify `{check_expr}` inside `def main() -> nil`, print `PASS`."
            )
    return out


def generate_seeds(count: int) -> List[TaskSeed]:
    """Generate balanced, distinct task seeds across all 6 categories (up to 450+ unique tasks)."""
    pools = {
        "a_parsers": _build_a_parsers(),
        "b_strict_numeric": _build_b_strict_numeric(),
        "c_structs_enums": _build_c_structs_enums(),
        "d_error_handling": _build_d_error_handling(),
        "e_async_aio": _build_e_async_aio(),
        "f_c_ffi": _build_f_c_ffi(),
    }
    cats = list(pools.keys())
    cursors = {c: 0 for c in cats}
    seeds: List[TaskSeed] = []
    for idx in range(count):
        cat = cats[idx % len(cats)]
        pool = pools[cat]
        prompt = pool[cursors[cat] % len(pool)]
        cursors[cat] += 1
        seeds.append(TaskSeed(seed_id=f"{cat}_{idx:04d}", category=cat, instruction=prompt))
    return seeds
