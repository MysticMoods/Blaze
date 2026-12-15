#!/usr/bin/env python3
"""Cross-language benchmark. Best of N runs; reports wall time, CPU (user+sys) and peak RSS
of each child via os.wait4, and checks every language printed the same answer.
    python3 xbench.py [--runs N] [--blaze PATH]      (run from audit_tests/bench)"""
import os, subprocess, sys, time

runs = 5
blaze = os.path.abspath("../../target/release/blaze")
a = sys.argv[1:]
if "--runs" in a: runs = int(a[a.index("--runs") + 1])
if "--blaze" in a: blaze = os.path.abspath(a[a.index("--blaze") + 1])

LANGS = {
    "blaze": lambda n: [blaze, "run", f"{n}.bl"],
    "cpython": lambda n: [sys.executable, f"{n}.py"],
    "node": lambda n: ["node", f"{n}.js"],
    "c -O2": lambda n: [f"./{n}.cbin"],
}
EXT = {"blaze": ".bl", "cpython": ".py", "node": ".js", "c -O2": ".cbin"}
BENCH = ["empty", "fib", "loop", "calls", "mandel", "sort", "dicts", "strings", "objects", "scan"]

def once(cmd):
    t0 = time.perf_counter()
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    out, err = p.communicate()
    _, status, ru = os.wait4(p.pid, 0) if False else (None, p.returncode, None)
    return time.perf_counter() - t0, out.decode().strip(), p.returncode, err.decode()

def measure(cmd):
    best = None
    for _ in range(runs):
        t0 = time.perf_counter()
        pid = os.fork()
        if pid == 0:
            fd = os.open(f"/tmp/claude-1000/xb_out.txt", os.O_WRONLY | os.O_CREAT | os.O_TRUNC)
            os.dup2(fd, 1); os.dup2(os.open(os.devnull, os.O_WRONLY), 2)
            os.execvp(cmd[0], cmd)
        _, status, ru = os.wait4(pid, 0)
        wall = time.perf_counter() - t0
        out = open("/tmp/claude-1000/xb_out.txt").read().strip()
        r = (wall, ru.ru_utime + ru.ru_stime, ru.ru_maxrss, out, os.waitstatus_to_exitcode(status))
        if best is None or r[1] < best[1]: best = r
    return best

print(f"runs={runs}, best-of by CPU time. wall/cpu in ms, rss in MB")
print(f"{'bench':<9}" + "".join(f"{l:>26}" for l in LANGS))
results = {}
for b in BENCH:
    row, outs = f"{b:<9}", {}
    for lang, mk in LANGS.items():
        if not os.path.exists(b + EXT[lang]): row += f"{'-':>26}"; continue
        wall, cpu, rss, out, rc = measure(mk(b))
        results[(b, lang)] = (wall, cpu, rss)
        outs[lang] = out
        row += f"{wall*1000:>10.0f}/{cpu*1000:>6.0f}/{rss/1024:>6.1f}MB" if rc == 0 else f"{'FAIL rc='+str(rc):>26}"
    agree = len(set(o.lower() for o in outs.values())) <= 1
    print(row + ("" if agree else "   OUTPUTS DIFFER: " + repr(outs)))
print()
print("CPU-time ratio vs CPython (blaze/cpython), and vs C:")
for b in BENCH[1:]:
    bz = results.get((b, "blaze")); py = results.get((b, "cpython")); c = results.get((b, "c -O2")); nd = results.get((b, "node"))
    s = f"  {b:<8} blaze/cpython={bz[1]/py[1]:.2f}x"
    if nd: s += f"  blaze/node={bz[1]/nd[1]:.1f}x"
    if c and c[1] > 0.0005: s += f"  blaze/C={bz[1]/c[1]:.0f}x"
    print(s)
