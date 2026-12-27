#!/usr/bin/env python3
"""Run every conformance case on every backend and report where they disagree.

    uv run --no-project tools/conformance/run.py            # all cases
    uv run --no-project tools/conformance/run.py -k div     # cases whose name contains "div"
    uv run --no-project tools/conformance/run.py --show     # print each failure's details too

A case is `tests/conformance/<name>.bl` plus `<name>.out`, the expected stdout.
Without a `.out`, the VM's output is taken as expected (and the report says so).

A case defines `def main()` and calls it with a bare `main()` line, so it runs
as written on the VM and the C backend. For WASM the runner exports `main`
(adding `@wasm_export("main")`, dropping the bare call) and runs it in node.
RP2040 firmware cannot run here, so that column only says whether it compiles.

Statuses: PASS, DIFF (ran, wrong output), REFUSED (the backend said it cannot
compile this), CRASH (panic, non-zero exit, or broken output), TIMEOUT,
BUILT (rp2040: compiled, not run), SKIP (tool missing / no main).

Writes target/conformance/report.md; prints only a short summary.

The ratchet (what CI runs):
    run.py --baseline   record every case's status in tests/conformance/baseline.json
    run.py --check      fail if any case that passed in the baseline no longer does
A SKIP (tool not installed) is never counted as a regression; an improvement is
reported, and recorded by re-running with --baseline in the same commit.
"""

from __future__ import annotations

import argparse
import collections
import concurrent.futures as cf
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CASES = ROOT / "tests" / "conformance"
OUT_DIR = ROOT / "target" / "conformance"
BASELINE = CASES / "baseline.json"
GOOD = ("PASS", "BUILT")
BACKENDS = ["vm", "c", "wasm", "rp2040"]
TIMEOUT = 15

NODE_RUNNER = r"""
const [, , glue, wasm] = process.argv;
const out = [];
const { loadBlazeWasm } = await import(glue);
const app = await loadBlazeWasm(wasm, { log: (m) => out.push(String(m)) });
if (typeof app.main !== "function") { console.error("wasm module exports no main"); process.exit(3); }
app.main();
if (out.length) console.log(out.join("\n"));
"""


@dataclass
class Result:
    status: str
    detail: str = ""  # first useful line: refusal reason, first differing line, ...
    output: str = ""


@dataclass
class Case:
    name: str
    path: Path
    expected: str | None
    results: dict[str, Result] = field(default_factory=dict)


def run(cmd: list[str], cwd: Path, timeout: int = TIMEOUT) -> tuple[int | None, str, str]:
    try:
        p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=timeout,
                           errors="replace")
        return p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired:
        return None, "", ""


def first_error_line(stderr: str) -> str:
    """The line of a compiler's stderr that names what it refused."""
    lines = [l.strip() for l in stderr.splitlines() if l.strip()]
    for l in lines:
        if "error[" in l or "unsupported" in l.lower() or "panicked" in l:
            return l[:160]
    return (lines[0] if lines else "(no message)")[:160]


def reason_key(detail: str) -> str:
    """Group refusals by what was refused, not where: strip file:line:col and numbers."""
    d = re.sub(r"\S+\.bl:\d+:\d+:?", "", detail)
    d = re.sub(r"^[^\w`'\"]+", "", d)  # leading emoji / arrows
    return re.sub(r"\d+", "N", d).strip()[:100]


def compile_failed(code: int | None, stderr: str) -> Result:
    if code is None:
        return Result("TIMEOUT", "compiler timed out")
    if "panicked" in stderr:
        return Result("CRASH", "compiler panicked: " + first_error_line(stderr))
    return Result("REFUSED", first_error_line(stderr))


def compare(out: str, expected: str | None) -> Result:
    if expected is None:
        return Result("PASS", output=out)
    got, want = out.rstrip("\n").split("\n"), expected.rstrip("\n").split("\n")
    if got == want:
        return Result("PASS", output=out)
    for i, (g, w) in enumerate(zip(got, want)):
        if g != w:
            return Result("DIFF", f"line {i + 1}: got {g!r}, want {w!r}", out)
    return Result("DIFF", f"got {len(got)} lines, want {len(want)}", out)


def wasm_source(src: str) -> str | None:
    if not re.search(r"^def main\(", src, re.M):
        return None
    src = re.sub(r"^def main\(", '@wasm_export("main")\ndef main(', src, count=1, flags=re.M)
    return re.sub(r"^main\(\)\s*$", "", src, flags=re.M)


def run_backend(blaze: str, case: Case, backend: str, have_node: bool) -> Result:
    with tempfile.TemporaryDirectory(prefix=f"conf-{backend}-") as tmp:
        work = Path(tmp)
        src = case.path.read_text(encoding="utf-8")
        f = work / "case.bl"
        f.write_text(src, encoding="utf-8")

        if backend == "vm":
            code, out, err = run([blaze, "run", "case.bl"], work)
            if code is None:
                return Result("TIMEOUT")
            if code != 0 or "panicked" in err:
                return Result("CRASH", first_error_line(err), out)
            return compare(out, case.expected)

        if backend == "c":
            code, _, err = run([blaze, "compile", "host", "case.bl"], work, 120)
            exe = work / ("case.exe" if os.name == "nt" else "case")
            if code != 0 or not exe.exists():
                return compile_failed(code, err)
            code, out, err = run([str(exe)], work)
            if code is None:
                return Result("TIMEOUT")
            if code != 0:
                return Result("CRASH", f"exit {code}: " + first_error_line(err), out)
            return compare(out, case.expected)

        if backend == "wasm":
            wsrc = wasm_source(src)
            if wsrc is None:
                return Result("SKIP", "no def main")
            f.write_text(wsrc, encoding="utf-8")
            code, _, err = run([blaze, "compile", "wasm32", "case.bl"], work, 60)
            if code != 0 or not (work / "case.wasm").exists():
                return compile_failed(code, err)
            if not have_node:
                return Result("SKIP", "node not installed")
            (work / "run.mjs").write_text(NODE_RUNNER, encoding="utf-8")
            code, out, err = run(["node", "run.mjs", "./case.wasm.js", "./case.wasm"], work)
            if code is None:
                return Result("TIMEOUT")
            if code != 0:
                return Result("CRASH", first_error_line(err), out)
            return compare(out, case.expected)

        if backend == "rp2040":
            code, out, err = run([blaze, "compile", "rp2040", "case.bl"], work, 60)
            if code != 0:
                return compile_failed(code, err)
            built = [p.name for p in work.iterdir() if p.suffix in (".uf2", ".elf", ".bin")]
            if not built:
                return Result("SKIP", "no firmware written: " + first_error_line(out + err))
            return Result("BUILT", ", ".join(built))

    raise ValueError(backend)


def find_blaze(explicit: str | None) -> str:
    if explicit:
        return str(Path(explicit).resolve())
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    for profile in ("release", "debug"):
        p = target / profile / ("blaze.exe" if os.name == "nt" else "blaze")
        if p.exists():
            return str(p)
    print("building blaze (cargo build --release)...", file=sys.stderr)
    subprocess.run(["cargo", "build", "--release"], cwd=ROOT, check=True)
    return find_blaze(None)


def write_report(cases: list[Case], path: Path) -> None:
    lines = ["# Backend conformance report", "",
             "Generated by `tools/conformance/run.py`. Expected output is the case's `.out`;",
             "a `*` after the name means there was none and the VM's output was used.", ""]
    lines += ["| case | " + " | ".join(BACKENDS) + " |", "|---|" + "---|" * len(BACKENDS)]
    for c in cases:
        star = "" if c.expected is not None else " *"
        lines.append(f"| {c.name}{star} | " + " | ".join(c.results[b].status for b in BACKENDS) + " |")

    lines += ["", "## Why backends refused", ""]
    for b in BACKENDS:
        reasons = collections.Counter(reason_key(c.results[b].detail) for c in cases
                                      if c.results[b].status == "REFUSED")
        if reasons:
            lines.append(f"### {b}")
            lines += [f"- {n}× {r}" for r, n in reasons.most_common()]
            lines.append("")

    lines += ["## Failures", ""]
    for c in cases:
        for b in BACKENDS:
            r = c.results[b]
            if r.status in ("DIFF", "CRASH", "TIMEOUT", "REFUSED"):
                lines.append(f"- **{c.name}** / {b}: {r.status} — {r.detail}")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("-k", default="", help="only cases whose name contains this")
    ap.add_argument("--blaze", help="path to the blaze binary (default: target/{release,debug}/blaze)")
    ap.add_argument("--show", action="store_true", help="print every failure's details")
    ap.add_argument("--baseline", action="store_true", help="record statuses in baseline.json")
    ap.add_argument("--check", action="store_true", help="fail on any regression from baseline.json")
    ap.add_argument("-j", type=int, default=os.cpu_count() or 4, help="parallel jobs")
    args = ap.parse_args()

    blaze = find_blaze(args.blaze)
    have_node = shutil.which("node") is not None
    cases = []
    for p in sorted(CASES.rglob("*.bl")):  # includes generated/
        name = p.relative_to(CASES).with_suffix("").as_posix()
        if args.k in name:
            out = p.with_suffix(".out")
            cases.append(Case(name, p, out.read_text(encoding="utf-8") if out.exists() else None))
    if not cases:
        print(f"no cases in {CASES}", file=sys.stderr)
        return 2

    with cf.ThreadPoolExecutor(args.j) as pool:
        futs = {pool.submit(run_backend, blaze, c, b, have_node): (c, b) for c in cases for b in BACKENDS}
        for fut in cf.as_completed(futs):
            c, b = futs[fut]
            try:
                c.results[b] = fut.result()
            except Exception as e:  # a harness bug must show, not vanish
                c.results[b] = Result("CRASH", f"harness error: {e}")

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    report = OUT_DIR / "report.md"
    write_report(cases, report)

    print(f"{len(cases)} cases  ({blaze})")
    for b in BACKENDS:
        counts = collections.Counter(c.results[b].status for c in cases)
        print(f"  {b:7} " + "  ".join(f"{s} {n}" for s, n in sorted(counts.items())))
    if args.show:
        for c in cases:
            for b in BACKENDS:
                r = c.results[b]
                if r.status not in ("PASS", "BUILT", "SKIP"):
                    print(f"  {c.name}/{b}: {r.status} {r.detail}")
    print(f"report: {report.relative_to(ROOT)}")
    vm_bad = sum(c.results["vm"].status != "PASS" for c in cases)
    if args.baseline:
        if args.k:
            print("--baseline needs the whole corpus; drop -k", file=sys.stderr)
            return 2
        data = {c.name: {b: c.results[b].status for b in BACKENDS} for c in cases}
        BASELINE.write_text(json.dumps(data, indent=1, sort_keys=True) + "\n", encoding="utf-8")
        print(f"baseline written: {BASELINE.relative_to(ROOT)}")
    if args.check:
        return check_baseline(cases) or (1 if vm_bad else 0)
    return 1 if vm_bad else 0


def check_baseline(cases: list[Case]) -> int:
    """1 if any case got worse than baseline.json says it was, else 0."""
    if not BASELINE.exists():
        print("no baseline.json: run with --baseline first", file=sys.stderr)
        return 1
    base = json.loads(BASELINE.read_text(encoding="utf-8"))
    worse, better, skipped = [], 0, 0
    for c in cases:
        old = base.get(c.name)
        for b in BACKENDS:
            now = c.results[b].status
            was = old.get(b) if old else None
            if now == "SKIP" and was != "SKIP":
                skipped += 1
            elif was in GOOD and now not in GOOD:
                worse.append(f"  REGRESSION {c.name}/{b}: was {was}, now {now} {c.results[b].detail}")
            elif now in GOOD and was not in GOOD and old is not None:
                better += 1
    for line in worse:
        print(line)
    if skipped:
        print(f"  note: {skipped} results skipped (tool missing), not checked")
    if better:
        print(f"  {better} results improved: re-run with --baseline and commit it")
    print("ratchet: " + (f"FAILED, {len(worse)} regressions" if worse else "ok"))
    return 1 if worse else 0


if __name__ == "__main__":
    sys.exit(main())
