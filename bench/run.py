"""Time each benchmark under Blaze and under CPython, and check they agree.

    python3 bench/run.py [path/to/blaze] [--runs N]     # from repository root

Every benchmark is a pair, `<name>.bl` and `<name>.py`, computing the same thing.
Output is compared first: a speedup that changes the answer is a bug, not a
speedup. Times are the best of N runs (default 3), wall clock, including start
up, for both interpreters alike. Build Blaze with `cargo build --release` first;
a debug build is many times slower and says nothing.

Two ratios are printed. `total` is the whole process. `work` subtracts each
interpreter's own start-up, measured on an empty program: CPython takes ~30 ms
to start and Blaze ~5, so on a benchmark this short the total flatters Blaze,
and `work` is the one that says how fast the interpreter actually runs code.
"""
import os
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))


def best_time(command, runs):
    best, output = None, None
    for _ in range(runs):
        start = time.perf_counter()
        result = subprocess.run(command, capture_output=True, text=True)
        elapsed = time.perf_counter() - start
        if result.returncode != 0:
            sys.exit(f"{' '.join(command)} failed:\n{result.stderr}")
        output = result.stdout
        best = elapsed if best is None else min(best, elapsed)
    return best, output


def main():
    args = sys.argv[1:]
    runs = 3
    if "--runs" in args:
        i = args.index("--runs")
        runs = int(args[i + 1])
        del args[i : i + 2]
    blaze = args[0] if args else os.path.join(HERE, "..", "target", "release", "blaze")
    names = sorted(f[:-3] for f in os.listdir(HERE) if f.endswith(".bl"))

    with tempfile.TemporaryDirectory() as tmp:
        empty_bl, empty_py = os.path.join(tmp, "empty.bl"), os.path.join(tmp, "empty.py")
        for path in (empty_bl, empty_py):
            with open(path, "w") as f:
                f.write("x = 1\n")
        b_start, _ = best_time([blaze, "run", empty_bl], max(runs, 5))
        p_start, _ = best_time([sys.executable, empty_py], max(runs, 5))
    print(f"start-up: blaze {b_start * 1000:.1f}ms, cpython {p_start * 1000:.1f}ms")

    print(f"{'benchmark':<10} {'blaze':>9} {'cpython':>9} {'total':>7} {'work':>7}")
    ratios, work_ratios = [], []
    for name in names:
        b_time, b_out = best_time([blaze, "run", os.path.join(HERE, name + ".bl")], runs)
        p_time, p_out = best_time([sys.executable, os.path.join(HERE, name + ".py")], runs)
        if b_out.strip() != p_out.replace("True", "true").replace("False", "false").strip():
            sys.exit(f"{name}: outputs differ\n  blaze:   {b_out.strip()}\n  cpython: {p_out.strip()}")
        ratio = b_time / p_time
        work = max(b_time - b_start, 1e-6) / max(p_time - p_start, 1e-6)
        ratios.append(ratio)
        work_ratios.append(work)
        print(f"{name:<10} {b_time * 1000:>7.0f}ms {p_time * 1000:>7.0f}ms {ratio:>6.2f}x {work:>6.2f}x")
    print(
        f"{'geomean':<10} {'':>9} {'':>9} {geomean(ratios):>6.2f}x {geomean(work_ratios):>6.2f}x"
        "   (blaze time / cpython time; below 1 is faster)"
    )


def geomean(values):
    product = 1.0
    for v in values:
        product *= v
    return product ** (1 / len(values))


if __name__ == "__main__":
    main()
