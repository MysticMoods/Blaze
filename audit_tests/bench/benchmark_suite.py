import os
import subprocess
import tempfile
import time
import resource

BLAZE = "/mnt/Projects/Blaze/john/blaze/target/release/blaze"
BENCH_DIR = "/mnt/Projects/Blaze/audit_tests/bench"

PROGRAMS = {
    "startup": {
        "bl": "x = 1\n",
        "py": "x = 1\n",
        "js": "const x = 1;\n",
        "c": "int main(void) { volatile int x = 1; (void)x; return 0; }\n",
    },
    "fib32": {
        "bl": "def fib(n) {\n    if n <= 1 { return n }\n    return fib(n - 1) + fib(n - 2)\n}\nprint(fib(32))\n",
        "py": "def fib(n):\n    if n <= 1: return n\n    return fib(n - 1) + fib(n - 2)\nprint(fib(32))\n",
        "js": "function fib(n) { return n <= 1 ? n : fib(n - 1) + fib(n - 2); }\nconsole.log(fib(32));\n",
        "c": "#include <stdio.h>\nlong fib(long n) { return n <= 1 ? n : fib(n-1) + fib(n-2); }\nint main(void) { printf(\"%ld\\n\", fib(32)); return 0; }\n",
    },
    "loop10m": {
        "bl": "def run() {\n    s = 0\n    i = 0\n    while i < 10000000 {\n        s += i\n        i += 1\n    }\n    return s\n}\nprint(run())\n",
        "py": "def run():\n    s = 0\n    i = 0\n    while i < 10000000:\n        s += i\n        i += 1\n    return s\nprint(run())\n",
        "js": "function run() { let s = 0, i = 0; while (i < 10000000) { s += i; i++; } return s; }\nconsole.log(run());\n",
        "c": "#include <stdio.h>\nint main(void) { long long s = 0; for (long long i = 0; i < 10000000; i++) s += i; printf(\"%lld\\n\", s); return 0; }\n",
    },
    "strings50k": {
        "bl": "def run() {\n    parts = []\n    for i in range(50000) {\n        parts.append(\"abc\")\n    }\n    s = \"\".join(parts)\n    return len(s)\n}\nprint(run())\n",
        "py": "def run():\n    parts = []\n    for i in range(50000):\n        parts.append(\"abc\")\n    s = \"\".join(parts)\n    return len(s)\nprint(run())\n",
        "js": "function run() { const parts = []; for (let i = 0; i < 50000; i++) parts.push(\"abc\"); return parts.join(\"\").length; }\nconsole.log(run());\n",
        "c": None,
    },
    "dict100k": {
        "bl": "def run() {\n    d = {}\n    for i in range(100000) {\n        d[i] = i * 2\n    }\n    s = 0\n    for i in range(100000) {\n        s += d[i]\n    }\n    return s\n}\nprint(run())\n",
        "py": "def run():\n    d = {}\n    for i in range(100000):\n        d[i] = i * 2\n    s = 0\n    for i in range(100000):\n        s += d[i]\n    return s\nprint(run())\n",
        "js": "function run() { const d = new Map(); for (let i = 0; i < 100000; i++) d.set(i, i * 2); let s = 0; for (let i = 0; i < 100000; i++) s += d.get(i); return s; }\nconsole.log(run());\n",
        "c": None,
    },
}

def measure(cmd, runs=3):
    best_t = None
    max_rss_kb = 0
    out = ""
    for _ in range(runs):
        t0 = time.perf_counter()
        res = subprocess.run(["/usr/bin/time", "-f", "%M", *cmd], capture_output=True, text=True)
        dt = time.perf_counter() - t0
        if res.returncode != 0:
            return None, 0, res.stderr
        out = res.stdout.strip()
        try:
            rss = int(res.stderr.strip().splitlines()[-1])
        except Exception:
            rss = 0
        best_t = dt if best_t is None else min(best_t, dt)
        max_rss_kb = max(max_rss_kb, rss)
    return best_t, max_rss_kb, out

def main():
    os.makedirs(BENCH_DIR, exist_ok=True)
    print(f"{'Benchmark':<12} {'Blaze (ms)':>12} {'Python (ms)':>12} {'Node (ms)':>12} {'C -O3 (ms)':>12} | {'Blaze RSS':>10} {'Py RSS':>10}")
    print("-" * 92)
    for name, impls in PROGRAMS.items():
        row = {}
        rss_row = {}
        with tempfile.TemporaryDirectory() as tmp:
            if impls.get("bl"):
                p = os.path.join(BENCH_DIR, f"{name}.bl")
                with open(p, "w") as f: f.write(impls["bl"])
                t, rss, out = measure([BLAZE, "run", p])
                row["bl"] = t
                rss_row["bl"] = rss
            if impls.get("py"):
                p = os.path.join(BENCH_DIR, f"{name}.py")
                with open(p, "w") as f: f.write(impls["py"])
                t, rss, _ = measure(["python3", p])
                row["py"] = t
                rss_row["py"] = rss
            if impls.get("js"):
                p = os.path.join(BENCH_DIR, f"{name}.js")
                with open(p, "w") as f: f.write(impls["js"])
                t, rss, _ = measure(["node", p])
                row["js"] = t
                rss_row["js"] = rss
            if impls.get("c"):
                p = os.path.join(BENCH_DIR, f"{name}.c")
                bin_p = os.path.join(tmp, name)
                with open(p, "w") as f: f.write(impls["c"])
                subprocess.run(["gcc", "-O3", p, "-o", bin_p], check=True)
                t, rss, _ = measure([bin_p])
                row["c"] = t
        def fmt(k):
            v = row.get(k)
            return f"{v*1000:>10.1f}" if v is not None else f"{'N/A':>10}"
        print(f"{name:<12} {fmt('bl'):>12} {fmt('py'):>12} {fmt('js'):>12} {fmt('c'):>12} | {rss_row.get('bl',0):>7} KB {rss_row.get('py',0):>7} KB")

if __name__ == "__main__":
    main()
