# A sampling profiler for the interpreter, for machines where `perf` is not
# available (perf_event_paranoid, containers). gdb stops the process every few
# milliseconds and records the stack of the thread running the dispatch loop.
#
#     CARGO_PROFILE_RELEASE_DEBUG=line-tables-only cargo build --release
#     SAMPLES=400 gdb -q -batch -x tools/profile.py \
#         --args target/release/blaze run bench/objects.bl
#
# Prints the functions most often on top of the stack ("self") and most often
# anywhere on it ("inclusive"), and the lines of Blaze's own source most often
# executing ("lines"): the first frame on the stack that is in `src/`, so time
# in an inlined `Vec::push` is credited to the line of vm.rs that pushed. A
# few hundred samples are enough to rank the hot spots; they are not precise
# to a percent.
import collections
import os
import signal
import threading

import gdb

SAMPLES = int(os.environ.get("SAMPLES", "300"))
self_counts = collections.Counter()
inclusive = collections.Counter()
lines = collections.Counter()

gdb.execute("set pagination off")
gdb.execute("set print thread-events off")
gdb.execute("handle SIGINT stop nopass")
gdb.execute("starti", to_string=True)
pid = gdb.selected_inferior().pid

taken = 0
while taken < SAMPLES:
    timer = threading.Timer(0.004, lambda: os.kill(pid, signal.SIGINT))
    timer.start()
    try:
        gdb.execute("continue", to_string=True)
    except gdb.error:
        break
    timer.cancel()
    inferior = gdb.selected_inferior()
    if not inferior.is_valid() or not inferior.threads():
        break
    # The interpreter runs on its own big-stack thread; find the one in the
    # dispatch loop.
    for thread in inferior.threads():
        thread.switch()
        frame, names, line = gdb.newest_frame(), [], None
        while frame is not None and len(names) < 60:
            names.append((frame.name() or "??")[:110])
            if line is None:
                sal = frame.find_sal()
                path = sal.symtab.filename if sal.symtab else ""
                if "/blaze/src/" in path or path.startswith("src/"):
                    line = f"{path.split('src/')[-1]}:{sal.line}"
            frame = frame.older()
        if any("run_until" in n for n in names):
            taken += 1
            self_counts[names[0]] += 1
            lines[line or "(outside src/)"] += 1
            for name in set(names):
                inclusive[name] += 1
            break

if taken:
    print("=== self (top) ===")
    for name, count in self_counts.most_common(25):
        print(f"{100 * count / taken:5.1f}%  {name}")
    print("=== inclusive (top) ===")
    for name, count in inclusive.most_common(40):
        print(f"{100 * count / taken:5.1f}%  {name}")
    print("=== lines (first frame in src/) ===")
    for line, count in lines.most_common(40):
        print(f"{100 * count / taken:5.1f}%  {line}")
gdb.execute("kill")
