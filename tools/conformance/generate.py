#!/usr/bin/env python3
"""Ask a local Ollama model to write conformance cases, keeping only good ones.

    uv run --no-project tools/conformance/generate.py --hours 3
    uv run --no-project tools/conformance/generate.py --count 50 --model qwen2.5-coder:7b

Every program the model writes is checked before it is kept: it must run on
the VM with exit 0, print something, print nothing to stderr (so no checker
warnings), give the same output twice, define `def main()` and call it, and
survive `blaze fmt`. Survivors go to tests/conformance/generated/ with the VM's
output as their `.out`, so the VM is the reference for generated cases. Read a
few before trusting them; a wrong VM answer would be enshrined here.

Runs until --count cases are kept or --hours pass; Ctrl-C stops it cleanly.
Progress goes to target/conformance/generate.log; stdout gets one line a case.
"""

from __future__ import annotations

import argparse
import difflib
import hashlib
import json
import random
import re
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GEN_DIR = ROOT / "tests" / "conformance" / "generated"
LOG = ROOT / "target" / "conformance" / "generate.log"
sys.path.insert(0, str(Path(__file__).parent))
from run import find_blaze  # noqa: E402

# "core" topics use only what every backend is meant to share; the rest map
# out which wider features each backend refuses.
TOPICS = {
    "core": [
        "integer arithmetic with + - * and negative numbers",
        "floor division // and modulo % with every combination of signs",
        "nested for loops over range() with two or three arguments",
        "a while loop that uses break and continue",
        "recursive functions: factorial, gcd, fast power",
        "comparisons <, <=, >, >=, ==, != inside if / elif / else",
        "and / or / not, with short-circuit side effects printed",
        "float arithmetic with + - * / and printing floats",
        "a struct with i64 fields and a method that computes from them",
        "several small functions calling each other with early return",
        "digit sums, reversing a number, counting divisors using // and %",
        "integers near the i64 limits, without overflowing",
        "collatz sequence lengths",
        "the integer square root found by binary search",
    ],
    "wide": [
        "a list built with append and summed in a loop",
        "string concatenation and len() of strings",
        "a dict counting things",
        "a class with init and a method",
        "try / catch around a division by zero",
        "a match statement over integers",
        "an f-string printing several values",
        "a closure that keeps a counter",
    ],
}

SYSTEM = """You write small test programs in Blaze, a language with Python-like
semantics but `{ }` blocks instead of indentation, `#` comments, `true`/`false`/`nil`,
and type annotations like `x: i64 = 3`, `def f(a: i64) -> i64 { ... }`.
Rules for every program you write:
- Put all the work in `def main() -> i64 { ... return 0 }` and end the file with the line `main()`.
- Annotate every variable and parameter (`i64`, `f64`, `bool`, `str`).
- Print one value per print() call. No input, no randomness, no time, no files.
- Keep it under 40 lines. Reply with only the program, in one ```blaze code block."""

EXAMPLE = '''```blaze
# Floor division and modulo of negative numbers.
def check(a: i64, b: i64) -> i64 {
    print(a // b)
    print(a % b)
    return 0
}

def main() -> i64 {
    check(7, 2)
    check(-7, 2)
    i: i64 = 0
    while i < 3 {
        print(i * i)
        i = i + 1
    }
    return 0
}

main()
```'''


def log(msg: str) -> None:
    LOG.parent.mkdir(parents=True, exist_ok=True)
    with LOG.open("a", encoding="utf-8") as f:
        f.write(time.strftime("%H:%M:%S ") + msg + "\n")


def ask(host: str, model: str, topic: str, temperature: float) -> str:
    # Raw ChatML: both installed models are Qwen-family, and blaze-coder's
    # Modelfile template is a bare {{ .Prompt }} that would drop a system message.
    prompt = (f"<|im_start|>system\n{SYSTEM}<|im_end|>\n"
              f"<|im_start|>user\nWrite a program testing: floor division.<|im_end|>\n"
              f"<|im_start|>assistant\n{EXAMPLE}<|im_end|>\n"
              f"<|im_start|>user\nWrite a program testing: {topic}.<|im_end|>\n"
              f"<|im_start|>assistant\n")
    body = json.dumps({"model": model, "prompt": prompt, "raw": True, "stream": False,
                       "options": {"temperature": temperature, "num_predict": 900,
                                   "stop": ["<|im_end|>"]}}).encode()
    req = urllib.request.Request(f"{host}/api/generate", body, {"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=600) as r:
        return json.loads(r.read())["response"]


def extract(reply: str) -> str | None:
    m = re.search(r"```[a-zA-Z]*\n(.*?)```", reply, re.S)
    code = (m.group(1) if m else reply).strip()
    if not re.search(r"^def main\(", code, re.M) or not re.search(r"^main\(\)\s*$", code, re.M):
        return None
    return code + "\n"


def vet(blaze: str, code: str) -> tuple[str | None, str]:
    """(formatted code, its output) if the program is good, else (None, why)."""
    with tempfile.TemporaryDirectory(prefix="conf-gen-") as tmp:
        f = Path(tmp) / "case.bl"
        f.write_text(code, encoding="utf-8")
        fmt = subprocess.run([blaze, "fmt", str(f)], capture_output=True, text=True)
        if fmt.returncode != 0:
            return None, "fmt: " + (fmt.stderr.strip().splitlines() or ["?"])[0]
        outs = []
        for _ in range(2):
            try:
                p = subprocess.run([blaze, "run", str(f)], capture_output=True, text=True,
                                   timeout=10, cwd=tmp, errors="replace")
            except subprocess.TimeoutExpired:
                return None, "timeout"
            if p.returncode != 0:
                return None, "run: " + (p.stderr.strip().splitlines() or ["?"])[-1][:120]
            if p.stderr.strip():
                return None, "stderr: " + p.stderr.strip().splitlines()[0][:120]
            outs.append(p.stdout)
        if not outs[0].strip():
            return None, "printed nothing"
        if outs[0] != outs[1]:
            return None, "nondeterministic"
        return f.read_text(encoding="utf-8"), outs[0]


def near_duplicate(code: str, threshold: float = 0.85) -> bool:
    """A small model repeats itself; one more copy with a line added adds nothing."""
    body = code.splitlines()
    for p in GEN_DIR.glob("*.bl"):
        other = p.read_text(encoding="utf-8").splitlines()[1:]  # skip our header
        if difflib.SequenceMatcher(None, body, other).ratio() >= threshold:
            return True
    return False


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--model", default="blaze-coder", help="ollama model (also try qwen2.5-coder:7b)")
    ap.add_argument("--host", default="http://localhost:11434")
    ap.add_argument("--count", type=int, default=1000, help="stop after keeping this many")
    ap.add_argument("--hours", type=float, default=0, help="stop after this long (0 = no limit)")
    ap.add_argument("--tier", choices=["core", "wide", "all"], default="all")
    ap.add_argument("--blaze", help="path to the blaze binary")
    args = ap.parse_args()

    blaze = find_blaze(args.blaze)
    topics = [(t, x) for t in TOPICS for x in TOPICS[t] if args.tier in ("all", t)]
    GEN_DIR.mkdir(parents=True, exist_ok=True)
    seen = {hashlib.sha1(re.sub(r"\s+", "", p.read_text()).encode()).hexdigest()
            for p in GEN_DIR.glob("*.bl")}
    deadline = time.time() + args.hours * 3600 if args.hours else float("inf")
    kept = tried = 0
    reasons: dict[str, int] = {}
    log(f"start model={args.model} tier={args.tier}")
    try:
        while kept < args.count and time.time() < deadline:
            tier, topic = random.choice(topics)
            tried += 1
            try:
                reply = ask(args.host, args.model, topic, random.uniform(0.5, 1.0))
            except Exception as e:
                log(f"ollama error: {e}")
                print(f"ollama error: {e}", file=sys.stderr)
                time.sleep(10)
                continue
            code = extract(reply)
            if code is None:
                why = "no main() shape"
            else:
                code, why = vet(blaze, code)
            if code is None:
                key = why.split(":")[0]
                reasons[key] = reasons.get(key, 0) + 1
                log(f"reject [{topic}] {why}")
                continue
            digest = hashlib.sha1(re.sub(r"\s+", "", code).encode()).hexdigest()
            if digest in seen or near_duplicate(code):
                reasons["duplicate"] = reasons.get("duplicate", 0) + 1
                continue
            seen.add(digest)
            slug = re.sub(r"[^a-z0-9]+", "_", topic.lower())[:28].strip("_")
            name = f"{tier}_{slug}_{digest[:6]}"
            header = f"# generated by {args.model} ({tier}): {topic}\n"
            (GEN_DIR / f"{name}.bl").write_text(header + code, encoding="utf-8")
            (GEN_DIR / f"{name}.out").write_text(why, encoding="utf-8")  # why = VM output here
            kept += 1
            log(f"keep {name}")
            print(f"[{kept} kept / {tried} tried] {name}", flush=True)
    except KeyboardInterrupt:
        pass
    summary = ", ".join(f"{k} {v}" for k, v in sorted(reasons.items(), key=lambda kv: -kv[1]))
    print(f"done: kept {kept} of {tried}. rejected: {summary or 'none'}")
    log(f"done kept={kept} tried={tried} rejected: {summary}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
