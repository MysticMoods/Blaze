"""Time each benchmark under Blaze and under CPython, and check they agree.

    python3 bench/run.py [path/to/blaze] [--runs N]     # from john/blaze

Every benchmark is a pair, `<name>.bl` and `<name>.py`, computing the same thing.
Output is compared first: a speedup that changes the answer is a bug, not a
speedup. Times are the best of N runs (default 3), wall clock, including start
up, for both interpreters alike. Build Blaze with `cargo build --release` first;
a debug build is many times slower and says nothing.
"""
import os
import subprocess
import sys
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

    print(f"{'benchmark':<10} {'blaze':>9} {'cpython':>9} {'ratio':>7}")
    ratios = []
    for name in names:
        b_time, b_out = best_time([blaze, "run", os.path.join(HERE, name + ".bl")], runs)
        p_time, p_out = best_time([sys.executable, os.path.join(HERE, name + ".py")], runs)
        if b_out.strip() != p_out.replace("True", "true").replace("False", "false").strip():
            sys.exit(f"{name}: outputs differ\n  blaze:   {b_out.strip()}\n  cpython: {p_out.strip()}")
        ratio = b_time / p_time
        ratios.append(ratio)
        print(f"{name:<10} {b_time * 1000:>7.0f}ms {p_time * 1000:>7.0f}ms {ratio:>6.2f}x")
    geo = 1.0
    for r in ratios:
        geo *= r
    geo **= 1 / len(ratios)
    print(f"{'geomean':<10} {'':>9} {'':>9} {geo:>6.2f}x   (blaze time / cpython time; below 1 is faster)")


if __name__ == "__main__":
    main()
