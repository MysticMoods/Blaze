"""The CPython twin of `tests/cases/try_control_flow.bl`.

That case's `.out` holds **CPython's** output, not Blaze's, so `BLESS=1`
refuses to touch it. This is how it is regenerated instead:

    python tests/tools/try_control_flow.py > tests/cases/try_control_flow.out

Unlike the other generators here, this one writes no `.bl` -- the Blaze version
is hand-written, because most of its value is in the comments explaining which
bug each case pins. The two programs have to be kept in step by hand, and the
golden test is what catches it when they are not.
"""
def returns_from_try():
    try: return "returned"
    except Exception: print("UNREACHABLE: swallowed")
    return "fell through"
print(returns_from_try())
def boom(): raise Exception("boom")
try: boom()
except Exception as e: print("caught cleanly:", e)
for i in range(3):
    try: break
    except Exception: print("UNREACHABLE: break")
for i in range(3):
    try: continue
    except Exception: print("UNREACHABLE: continue")
try: boom()
except Exception as e: print("still cleanly:", e)
def break_runs_finally():
    for i in range(3):
        try:
            if i == 1: break
            print("body", i)
        finally: print("fin", i)
    return "done"
print(break_runs_finally())
def continue_runs_finally():
    for i in range(3):
        try:
            if i == 1: continue
            print("body", i)
        finally: print("fin", i)
    return "done"
print(continue_runs_finally())
def nested():
    for i in range(2):
        try:
            try: break
            finally: print("inner")
        finally: print("outer")
    return "done"
print(nested())
def nested_return():
    try:
        try: return "deep"
        finally: print("inner fin")
    finally: print("outer fin")
print(nested_return())
def throws_from_catch():
    try: raise Exception("first")
    except Exception: raise Exception("second")
    finally: print("fin after rethrow")
try: throws_from_catch()
except Exception as e: print("propagated:", e)
def returns_from_catch():
    try: raise Exception("x")
    except Exception: return "returned from catch"
    finally: print("fin after return")
print(returns_from_catch())
def breaks_from_catch():
    for i in range(3):
        try: raise Exception("x")
        except Exception:
            if i == 1: break
            print("caught", i)
        finally: print("fin", i)
    return "done"
print(breaks_from_catch())
def no_finally():
    for i in range(3):
        try: raise Exception("x")
        except Exception:
            if i == 1: break
            print("plain", i)
    return "done"
print(no_finally())
def while_loop():
    i = 0
    while i < 3:
        i = i + 1
        try:
            if i == 2: continue
            print("w", i)
        finally: print("w fin", i)
    return "done"
print(while_loop())
try: boom()
except Exception as e: print("finally, still cleanly:", e)
