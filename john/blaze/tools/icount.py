"""Deterministic instruction counts for the interpreter, for comparing two
builds when timings cannot be trusted -- a loaded machine, or no `perf`.

    python3 tools/icount.py count <blaze> <script.bl>...
    python3 tools/icount.py ab <old-blaze> <new-blaze> <script.bl>...
    python3 tools/icount.py lines <blaze> <small.bl> <big.bl> [divisor]

`count` and `ab` subtract the start-up of an empty script; a script's own
compile and check still count, so keep the work large next to them. `lines`
runs the same program at two sizes and attributes the *difference* to source
lines -- the cost of the extra work alone, divided by `divisor` (iterations,
calls) if given. Build `blaze` with line tables for it:

    CARGO_PROFILE_RELEASE_DEBUG=line-tables-only CARGO_TARGET_DIR=target/prof \\
        cargo build --release

tools/icount.c single-steps every thread with ptrace, so it is about a
million times slower than a normal run: scale benchmarks down to a few
million instructions. Counts are exact up to a few hundred instructions of
noise (address randomisation, hash seeds); runs go in parallel, since load
cannot change a count. Linux and x86-64 only (`lines` needs addr2line).
"""
import collections
import math
import os
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
TOOL = os.path.join(HERE, "..", "target", "icount")
# Where the kernel loads a PIE with address randomisation off (`setarch -R`).
PIE_BASE = 0x555555554000


def tool():
    source = os.path.join(HERE, "icount.c")
    if not os.path.exists(TOOL) or os.path.getmtime(TOOL) < os.path.getmtime(source):
        os.makedirs(os.path.dirname(TOOL), exist_ok=True)
        subprocess.run(["cc", "-O2", "-o", TOOL, source], check=True)
    return TOOL


def count(blaze, script, profile=None):
    env = dict(os.environ)
    command = [tool(), blaze, "run", script]
    if profile:
        env["ICOUNT_PROFILE"] = profile
        command = ["setarch", "-R"] + command
    r = subprocess.run(command, capture_output=True, text=True, env=env)
    return int(r.stderr.strip().splitlines()[-1]), r.stdout


def parallel(jobs):
    with ThreadPoolExecutor(max(1, len(jobs))) as pool:
        return list(pool.map(lambda job: count(*job), jobs))


def empty_script(tmp):
    path = os.path.join(tmp, "empty.bl")
    with open(path, "w") as f:
        f.write("x = 1\n")
    return path


def main_count(blaze, scripts):
    with tempfile.TemporaryDirectory() as tmp:
        results = parallel([(blaze, empty_script(tmp))] + [(blaze, s) for s in scripts])
    base = results[0][0]
    for script, (n, _) in zip(scripts, results[1:]):
        print(f"{(n - base) / 1e6:9.3f}M  {script}")


def main_ab(old, new, scripts):
    with tempfile.TemporaryDirectory() as tmp:
        empty = empty_script(tmp)
        jobs = [(b, s) for b in (old, new) for s in [empty] + scripts]
        results = dict(zip(jobs, parallel(jobs)))
    logs = []
    for script in scripts:
        (o, oout), (n, nout) = results[(old, script)], results[(new, script)]
        if oout != nout:
            sys.exit(f"{script}: outputs differ")
        o -= results[(old, empty)][0]
        n -= results[(new, empty)][0]
        logs.append(math.log(n / o))
        print(f"{os.path.basename(script):16} old {o / 1e6:8.3f}M  new {n / 1e6:8.3f}M  new/old {n / o:.3f}")
    print(f"geomean new/old {math.exp(sum(logs) / len(logs)):.3f}")


def main_lines(blaze, small, big, divisor):
    with tempfile.TemporaryDirectory() as tmp:
        profiles = [os.path.join(tmp, "small.txt"), os.path.join(tmp, "big.txt")]
        parallel([(blaze, small, profiles[0]), (blaze, big, profiles[1])])
        a, b = (dict(map(lambda kv: (int(kv[0], 16), int(kv[1])), (l.split() for l in open(p)))) for p in profiles)
    diff = {k: b.get(k, 0) - a.get(k, 0) for k in set(a) | set(b)}
    inside = {k: v for k, v in diff.items() if v > 0 and PIE_BASE <= k < PIE_BASE + 0x10000000}
    outside = sum(v for k, v in diff.items() if v > 0) - sum(inside.values())
    addresses = sorted(inside)
    # `-a` prints each address before its chain of inlined frames, which is
    # what keeps the chains apart in one call. The line kept is the innermost
    # frame in Blaze's own src/, so an inlined Vec::push is credited to the
    # line of vm.rs that pushed.
    out = subprocess.run(["addr2line", "-e", blaze, "-a", "-i"] + [hex(k - PIE_BASE) for k in addresses],
                         capture_output=True, text=True).stdout.split("\n")
    chains, current = {}, None
    for entry in out:
        if entry.startswith("0x"):
            current = int(entry, 16) + PIE_BASE
            chains[current] = []
        elif entry and current is not None:
            chains[current].append(entry.split()[0])
    lines = collections.Counter()
    for k in addresses:
        chain = chains.get(k) or ["??"]
        ours = [c for c in chain if "/src/" in c and "/rustc/" not in c and "/.cargo/" not in c]
        lines[(ours[0] if ours else chain[0]).split("/src/")[-1]] += inside[k]
    total = sum(inside.values()) + outside
    print(f"{total / divisor:.0f} instructions per unit; {outside / divisor:.0f} outside the binary (libc)")
    root = os.path.join(HERE, "..", "src")
    for where, n in lines.most_common(30):
        path, _, line = where.rpartition(":")
        text = ""
        if line.isdigit() and os.path.exists(os.path.join(root, path)):
            with open(os.path.join(root, path)) as f:
                text = f.read().splitlines()[int(line) - 1].strip()[:70]
        print(f"{n / divisor:8.1f} {100 * n / total:5.1f}%  {where:26} {text}")


if __name__ == "__main__":
    args = sys.argv[1:]
    if args[:1] == ["count"] and len(args) >= 3:
        main_count(args[1], args[2:])
    elif args[:1] == ["ab"] and len(args) >= 4:
        main_ab(args[1], args[2], args[3:])
    elif args[:1] == ["lines"] and len(args) in (4, 5):
        main_lines(args[1], args[2], args[3], int(args[4]) if len(args) == 5 else 1)
    else:
        sys.exit(__doc__)
