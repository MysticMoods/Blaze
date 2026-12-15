#!/usr/bin/env python3
"""Run every breaking/cases/*.bl under a 10 s timeout and a 4 GB memory cap,
and classify the outcome. Usage: python3 run_breaking.py [blaze-binary]"""
import glob, os, resource, signal, subprocess, sys, time

BLAZE = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else "../target/release/blaze")
LIMIT_S = 10

def cap():
    resource.setrlimit(resource.RLIMIT_AS, (4 << 30, 4 << 30))

for path in sorted(glob.glob(os.path.join(os.path.dirname(__file__), "breaking/cases/*.bl"))):
    name = os.path.basename(path)[:-3]
    t0 = time.time()
    try:
        p = subprocess.run([BLAZE, "run", path], capture_output=True, timeout=LIMIT_S,
                           preexec_fn=cap, stdin=subprocess.DEVNULL)
        dt = time.time() - t0
        rc = p.returncode
        if rc < 0:
            verdict = f"CRASH(signal {signal.Signals(-rc).name})"
        elif b"panicked at" in p.stderr:
            verdict = "PANIC"
        elif rc == 0:
            verdict = "ok"
        else:
            verdict = f"error(rc={rc})"
        out = (p.stdout.decode(errors="replace").strip().splitlines() or [""])[-1][:110]
        err_lines = [l for l in p.stderr.decode(errors="replace").strip().splitlines() if l.strip()]
        err = (err_lines[-1] if err_lines else "")[:150]
    except subprocess.TimeoutExpired:
        dt, verdict, out, err = LIMIT_S, "TIMEOUT", "", ""
    print(f"### {name}  [{verdict}]  {dt:.2f}s")
    if out: print(f"    stdout: {out}")
    if err: print(f"    stderr: {err}")
