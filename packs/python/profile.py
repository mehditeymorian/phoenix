"""Runs a Python script and samples what it is doing, a few hundred times a second.

    python3 profile.py OUT SCRIPT [arguments]

Needs nothing installed. Writes one line per distinct stack to OUT/cpu.folded.
"""
import atexit
import collections
import os
import runpy
import sys
import threading
import time

out, script = sys.argv[1], os.path.abspath(sys.argv[2])
sys.argv = sys.argv[2:]
sys.path[0] = os.path.dirname(script)
STEP = 0.004
counts, done, own = collections.Counter(), threading.Event(), os.path.abspath(__file__)


def sample():
    me, last = threading.get_ident(), time.perf_counter()
    while not done.wait(STEP):
        now = time.perf_counter()
        # Weighted by the time that really passed, since the wait is only approximate.
        weight, last = max(1, round((now - last) * 1000)), now
        for thread, frame in sys._current_frames().items():
            if thread == me:
                continue
            stack = []
            while frame is not None:
                code = frame.f_code
                if code.co_filename != own and "runpy" not in code.co_filename:
                    name = getattr(code, "co_qualname", code.co_name)
                    stack.append(f"{name} ({code.co_filename}:{frame.f_lineno})".replace(";", ","))
                frame = frame.f_back
            # A thread that only waits is not where the time goes.
            if stack and not any(w in stack[0] for w in ("threading.py", "selectors.py", "queue.py")):
                counts[";".join(reversed(stack))] += weight


def write():
    done.set()
    with open(os.path.join(out, "cpu.folded"), "w") as file:
        file.write("# time milliseconds\n")
        file.writelines(f"{stack} {count}\n" for stack, count in counts.items())


atexit.register(write)
threading.Thread(target=sample, daemon=True).start()
runpy.run_path(script, run_name="__main__")
