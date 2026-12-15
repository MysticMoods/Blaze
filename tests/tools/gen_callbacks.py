"""Generate the callback-builtin corpus and CPython's expected output for it.

`sorted(xs, key=f)`, `map`, `filter`, `reduce`, `min`/`max` with a key: the
builtins that call a function back. Each entry below is one expression written in
**Python** syntax and translated to Blaze, so CPython is the reference and any
divergence shows up as a diff rather than as a `.out` file I wrote by hand.

Two translations are needed, and both are mechanical:

- `True`/`False` become `true`/`false`. Nothing here puts those words inside a
  string literal, so a plain replace is safe.
- `map`, `filter`, `zip`, and `enumerate` are lazy in both languages, so an entry
  that cares about their elements wraps them in `list()` explicitly rather than
  relying on the generator to do it. A bare one would compare two unequal and
  uninteresting reprs.

Run from the repository root:

    python tests/tools/gen_callbacks.py

and it rewrites tests/cases/callbacks_cpython.{bl,out}. Do **not** bless that
`.out` — it holds CPython's answers, not Blaze's.
"""
import functools
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0].rsplit("\\", 1)[0])
from gen_methods import fmt  # noqa: E402  -- one renderer for every corpus

# Helpers the expressions call. Same meaning in both languages, different syntax,
# so each is written twice; nothing else in this file is duplicated.
PRELUDE_PY = """
def neg(n): return -n
def is_even(n): return n % 2 == 0
def add2(a, b): return a + b
def mul2(a, b): return a * b
def second(pair): return pair[1]
def nothing(): return None
def shout(s): return s.upper() + "!"
def squares_gen(n):
    i = 0
    while i < n:
        yield i * i
        i += 1
def take_gen(src, k):
    n = 0
    for v in src:
        if n >= k: return
        yield v
        n += 1
"""

PRELUDE_BL = """\
def neg(n) { return 0 - n }
def is_even(n) { return n % 2 == 0 }
def add2(a, b) { return a + b }
def mul2(a, b) { return a * b }
def second(pair) { return pair[1] }
# There is a `nil` literal now, but this shared helper has to read the same in
# both languages, and Python has no `nil` -- so a function returning None it is.
def nothing() {}
def shout(s) { return s.upper() + "!" }
def squares_gen(n) {
    i = 0
    while i < n {
        yield i * i
        i = i + 1
    }
}
def take_gen(src, k) {
    n = 0
    for v in src {
        if n >= k { return }
        yield v
        n = n + 1
    }
}
"""

EXPRS = [
    # --- sorted -------------------------------------------------------------
    'sorted([3, 1, 2])',
    'sorted([])',
    'sorted(["pear", "fig", "banana", "kiwi"])',
    'sorted(["pear", "fig", "banana", "kiwi"], key=len)',
    'sorted(["pear", "fig", "banana", "kiwi"], key=len, reverse=True)',
    # Equal keys must keep their input order, and `reverse` must not undo that:
    # CPython flips the comparison, it does not reverse the finished list.
    'sorted(["dd", "a", "cc", "b", "ee"], key=len)',
    'sorted(["dd", "a", "cc", "b", "ee"], key=len, reverse=True)',
    'sorted([3, 1, 2], key=neg)',
    'sorted([], key=neg)',
    'sorted([[1, "b"], [1, "a"], [0, "c"]])',
    'sorted([[1, "b"], [1, "a"], [0, "c"]], key=second)',
    'sorted((3, 1, 2))',
    'sorted(range(5), key=neg)',
    'sorted({3, 1, 2}, key=neg)',
    'sorted("banana")',
    # A key that maps everything to one value leaves the input order untouched.
    'sorted(["x", "y", "z"], key=len)',
    # --- min / max ----------------------------------------------------------
    'min([3, 1, 2])',
    'max([3, 1, 2])',
    'min(["pear", "fig", "banana"], key=len)',
    # Several equal extremes: the first wins, in both directions.
    'max(["pear", "kiwi", "fig"], key=len)',
    'min(["dd", "cc", "a"], key=len)',
    'min([], default=42)',
    'max([], default="none")',
    'min([[2, 1], [1, 9]])',
    'max(range(4), key=neg)',
    'min("banana")',
    'max({1, 5, 3})',
    # --- map / filter -------------------------------------------------------
    'list(map(neg, [1, 2, 3]))',
    'list(map(neg, []))',
    'list(map(shout, ["a", "b"]))',
    'list(map(neg, range(4)))',
    'list(filter(is_even, range(10)))',
    'list(filter(is_even, []))',
    # `filter(None, xs)` keeps the truthy elements -- including Blaze's own
    # notion of truthiness for empty containers.
    'list(filter(nothing(), [0, 1, "", "a", [], [0]]))',
    # --- reduce -------------------------------------------------------------
    'reduce(add2, [1, 2, 3, 4])',
    'reduce(add2, [1, 2, 3, 4], 10)',
    'reduce(mul2, [1, 2, 3, 4])',
    'reduce(add2, [], 0)',
    'reduce(add2, ["a", "b", "c"])',
    'reduce(add2, [7])',
    # --- any / all ----------------------------------------------------------
    'any([0, 0, 1])',
    'any([0, 0])',
    'any([])',
    'all([1, 1])',
    'all([1, 0])',
    'all([])',
    'any(["", "x"])',
    'all([[1], [2]])',
    # --- enumerate / zip ----------------------------------------------------
    'list(enumerate(["a", "b", "c"]))',
    'list(enumerate(["a", "b"], 1))',
    'list(enumerate([]))',
    'list(zip([1, 2, 3], ["a", "b"]))',
    'list(zip([], [1]))',
    'list(zip(range(3), "abc"))',
    # --- several iterables --------------------------------------------------
    # `map` and `zip` are variadic. The shortest source ends the run, and a
    # source is not advanced once an earlier one has been found exhausted.
    'list(map(add2, [1, 2, 3], [10, 20, 30]))',
    'list(map(add2, [1, 2, 3], [10, 20]))',
    'list(map(add2, [1, 2], [10, 20, 30]))',
    'list(map(add2, "ab", "cd"))',
    'list(map(add2, range(3), squares_gen(3)))',
    'list(map(mul2, [1, 2], []))',
    'list(zip([1, 2], "ab", [True, False]))',
    'list(zip([1, 2, 3]))',
    'list(zip())',
    'list(zip([1, 2], [], [3, 4]))',
    'list(enumerate(zip([1, 2], "ab")))',
    'list(map(second, zip([1, 2], "ab")))',
    # --- a dict iterates as its keys ----------------------------------------
    # Only order-independent results here: Blaze sorts a dict's keys (its output
    # has to be reproducible) where CPython preserves insertion order, so
    # `list(d)` would differ by arrangement even though the elements agree.
    'sorted({"b": 2, "a": 1, "c": 3})',
    'min({"b": 2, "a": 1})',
    'max({"b": 2, "a": 1})',
    'sorted(map(shout, {"b": 2, "a": 1}))',
    'any({"": 1})',
    'all({"x": 1, "y": 2})',
    'sorted(filter(is_even, {1: "a", 2: "b", 4: "c"}))',
    # --- iter / next over every builtin container ---------------------------
    # `iter` and `next` are the protocol `for` uses; these check the two agree
    # with CPython element for element.
    'next(iter([1, 2, 3]))',
    'next(iter((4, 5)))',
    'next(iter("abc"))',
    'next(iter(range(7, 10)))',
    # Not `next(iter(set))` or `next(iter(dict))`: Blaze sorts both so its output
    # is reproducible, where CPython gives set order and insertion order, so the
    # *first* element legitimately differs. `sorted(...)` of them is comparable and
    # is covered above.
    'next(iter([]), "empty")',
    'sorted(iter([3, 1, 2]))',
    'list(iter([3, 1, 2]))',
    'sum(iter(range(5)))',
    'max(iter("hello"))',
    # --- generators ---------------------------------------------------------
    # A generator is an iterable like any other, so every builtin above accepts
    # one. These check the values agree with CPython's, not just the shape.
    'list(squares_gen(5))',
    'list(squares_gen(0))',
    'sum(squares_gen(5))',
    'sorted(squares_gen(4), reverse=True)',
    'max(squares_gen(4))',
    'min(squares_gen(4))',
    'tuple(squares_gen(3))',
    'set(squares_gen(4))',
    'next(squares_gen(3))',
    'next(iter(squares_gen(3)))',
    'len(list(squares_gen(6)))',
    'any(squares_gen(3))',
    'all(squares_gen(3))',
    'reduce(add2, squares_gen(4))',
    'sorted(map(neg, squares_gen(3)))',
    'sorted(filter(is_even, squares_gen(6)))',
    'list(enumerate(squares_gen(3)))',
    'list(zip(squares_gen(3), "abc"))',
    # Delegation, and laziness: `take_gen` stops early, so the source is never
    # fully consumed.
    'list(take_gen(squares_gen(100), 4))',
    'list(take_gen(squares_gen(2), 10))',
    # --- composed, which is the point of having them at all -----------------
    'sorted(map(neg, [1, 3, 2]))',
    'reduce(add2, map(neg, [1, 2, 3]))',
    'sorted(filter(is_even, range(10)), reverse=True)',
    'max(map(len, ["a", "bbb", "cc"]))',
]


def to_blaze(expr):
    return expr.replace("True", "true").replace("False", "false")


def main():
    env = {"reduce": functools.reduce}
    exec(PRELUDE_PY, env)

    lines, expected = [], []
    for expr in EXPRS:
        lines.append("print(%s)" % to_blaze(expr))
        value = eval(expr, env)
        # `range` is the one lazy value both languages print differently by design
        # (`range(0, 3)` vs `range(0, 3, 1)`), so it is compared by its elements.
        # `map`/`filter`/`zip`/`enumerate` need no such handling any more: they are
        # lazy in *both* languages now, and every entry above wraps them in
        # `list()` where the elements are what is being asserted.
        if isinstance(value, range):
            value = list(value)
        expected.append(fmt(value))

    header = (
        "# golden: cpython-derived\n"
        "#\n"
        "# The callback-taking builtins, checked against CPython. Generated by\n"
        "# tests/tools/gen_callbacks.py -- the .out file is CPython's output, so\n"
        "# BLESS=1 deliberately refuses to touch it.\n"
        "#\n"
        "# `map`, `filter`, `zip`, and `enumerate` return lists here where CPython\n"
        "# returns iterators; the generator calls list() on those, so this corpus\n"
        "# asserts the elements agree and documents the container difference.\n\n"
    )
    with open("tests/cases/callbacks_cpython.bl", "w", newline="\n") as f:
        f.write(header + PRELUDE_BL + "\n" + "\n".join(lines) + "\n")
    with open("tests/cases/callbacks_cpython.out", "w", newline="\n") as f:
        f.write("\n".join(expected) + "\n")
    print("wrote %d expressions" % len(EXPRS))


if __name__ == "__main__":
    main()
