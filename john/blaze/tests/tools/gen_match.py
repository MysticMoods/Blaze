"""Generate the `match` corpus and CPython's expected output for it.

Structural pattern matching is a large surface with a lot of quiet ways to be
subtly wrong -- which literals compare equal, whether a string counts as a
sequence, what a `...rest` in the middle captures, whether a subclass matches its
base's pattern. Writing the expected output by hand would mean writing down my own
belief about each of those. So each case below is run under **CPython**, and the
`.out` file holds CPython's answers.

Every case is applied to every subject, which is the point: the interesting bugs
are in the pairs nobody would think to write down.

Two translations, both mechanical:

- `case P { ... }` for `case P: ...`, and `...rest` for `*rest` -- Blaze's blocks
  are braces, and `*` already means multiplication.
- `True`/`False`/`None` become `true`/`false`/`nil`.

Class patterns are keyword-only in Blaze (there is no `__match_args__`), so the
cases here spell out `Point(x=..., y=...)`, which CPython accepts too.

Run from `john/blaze`:

    python tests/tools/gen_match.py

and it rewrites tests/cases/match_cpython.{bl,out}. Do **not** bless that `.out` --
it holds CPython's answers, not Blaze's.
"""
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0].rsplit("\\", 1)[0])
from gen_methods import fmt, key_order  # noqa: E402  -- one renderer for every corpus


class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y


class Point3(Point):
    def __init__(self, x, y, z):
        self.x = x
        self.y = y
        self.z = z


PRELUDE_BL = """\
class Point { def init(self, x, y) { self.x = x  self.y = y } }
class Point3 extends Point { def init(self, x, y, z) { self.x = x  self.y = y  self.z = z } }

# `fmt(_, True)` renders a nested string with quotes and everything else bare;
# this is the same rule, so the two scripts print the same text.
def repr_of(x) { if type(x) == "string" { return "\\"" + x + "\\"" }  return str(x) }
def join_all(xs) { return " ".join([repr_of(x) for x in xs]) }
"""

# (pattern, names it binds). The pattern text is shared; only `...` differs.
CASES = [
    # --- literals -----------------------------------------------------------
    ("0", []),
    ("1", []),
    ('"hi"', []),
    ("True", []),
    ("None", []),
    ("-3", []),
    ("1.5", []),
    # --- capture and wildcard -----------------------------------------------
    ("n", ["n"]),
    ("_", []),
    # --- or -----------------------------------------------------------------
    ("1 | 2 | 3", []),
    ('0 | "" | None', []),
    ("[a] | (a,)", ["a"]),
    # --- as -----------------------------------------------------------------
    ("[a, b] as whole", ["a", "b", "whole"]),
    ("(1 | 2) as small", ["small"]),
    # --- sequences ----------------------------------------------------------
    ("[]", []),
    ("[x]", ["x"]),
    ("[a, b]", ["a", "b"]),
    ("[1, b]", ["b"]),
    ("[[a], b]", ["a", "b"]),
    ("[first, *rest]", ["first", "rest"]),
    ("[*rest]", ["rest"]),
    ("[*init, last]", ["init", "last"]),
    ("[a, *mid, z]", ["a", "mid", "z"]),
    ("[a, b, *rest]", ["a", "b", "rest"]),
    ("[a, *_]", ["a"]),
    ("(a, b)", ["a", "b"]),
    ("(a,)", ["a"]),
    # --- mappings -----------------------------------------------------------
    ('{"kind": k}', ["k"]),
    ('{"kind": "point"}', []),
    ('{"kind": k, "n": m}', ["k", "m"]),
    ('{"n": [a, b]}', ["a", "b"]),
    ("{}", []),
    ("{1: v}", ["v"]),
    # --- classes ------------------------------------------------------------
    ("Point()", []),
    ("Point(x=0, y=0)", []),
    ("Point(x=px, y=py)", ["px", "py"]),
    ("Point3(z=pz)", ["pz"]),
    ("Point(x=[a, b])", ["a", "b"]),
    # --- nesting ------------------------------------------------------------
    ("[Point(x=px), n]", ["px", "n"]),
    ('{"at": Point(x=px, y=py)}', ["px", "py"]),
    ('[{"k": v}]', ["v"]),
]

# Written in Python; `to_blaze` translates. Deliberately includes the shapes that
# *nearly* match each case above.
SUBJECTS = [
    "0",
    "1",
    "2",
    "3",
    "-3",
    "1.5",
    "1.0",
    "True",
    "False",
    "None",
    '""',
    '"hi"',
    '"ab"',
    "[]",
    "[1]",
    "[1, 2]",
    "[1, 2, 3]",
    "[1, 2, 3, 4]",
    "[[7], 8]",
    "()",
    "(1,)",
    "(1, 2)",
    "{}",
    '{"kind": "point"}',
    '{"kind": "point", "n": 5}',
    '{"n": [1, 2]}',
    "{1: 9}",
    "Point(0, 0)",
    "Point(3, 4)",
    "Point([1, 2], 9)",
    "Point3(1, 2, 3)",
    "[Point(5, 6), 7]",
    '{"at": Point(1, 2)}',
    '[{"k": 4}]',
]


def to_blaze(src):
    """Python literal source to Blaze source. Nothing here puts these words
    inside a string literal, so a plain replace is safe."""
    return src.replace("True", "true").replace("False", "false").replace("None", "nil")


def to_blaze_pattern(pattern):
    return to_blaze(pattern).replace("*", "...")


def is_irrefutable(pattern):
    """Whether a pattern always matches.

    CPython rejects a `case _` *after* one of these -- "name capture makes
    remaining patterns unreachable" -- so the fallback arm has to be left off in
    both languages, or the two scripts would not be the same program.
    """
    p = pattern.strip()
    # `True`, `False`, and `None` are identifiers to `str.isidentifier`, but they
    # are *literal* patterns -- treating them as captures would drop the fallback
    # arm and make every non-matching subject return None.
    if p in ("True", "False", "None"):
        return False
    if p == "_" or p.isidentifier():
        return True
    if " as " in p:
        return is_irrefutable(p.rsplit(" as ", 1)[0])
    return False


def probe_for(pattern, names):
    """The CPython `probe(v)` for one case."""
    lines = [
        "def probe(v):",
        "    match v:",
        "        case %s:" % pattern,
        "            return (True, [%s])" % ", ".join(names),
    ]
    if not is_irrefutable(pattern):
        lines += ["        case _:", "            return (False, [])"]
    scope = {"Point": Point, "Point3": Point3}
    exec("\n".join(lines) + "\n", scope)  # noqa: S102 -- this file's whole job
    return scope


def render(v):
    """`fmt`, extended to the classes this corpus defines.

    A capture pattern binds whatever the subject was, and that can be a `Point` --
    at the top level or nested inside a list, tuple, or dict. The shared renderer
    knows only the builtin types, so the containers are walked here to reach an
    object wherever it sits. Blaze shows one with no `__str__` as `<object Name>`.
    """
    if isinstance(v, Point):
        return "<object %s>" % type(v).__name__
    if isinstance(v, list):
        return "[" + ", ".join(render(x) for x in v) + "]"
    if isinstance(v, tuple):
        items = [render(x) for x in v]
        if len(items) == 1:
            return "(" + items[0] + ",)"
        return "(" + ", ".join(items) + ")"
    if isinstance(v, dict):
        # Sorted, because Blaze sorts a dict's keys so its output is reproducible.
        pairs = sorted(v.items(), key=lambda kv: key_order(kv[0]))
        return "{" + ", ".join("%s: %s" % (fmt(k, True), render(x)) for k, x in pairs) + "}"
    return fmt(v, True)


def run_case(scope, subject_src):
    """CPython's answer for one (case, subject) pair."""
    try:
        matched, bound = scope["probe"](eval(subject_src, scope))  # noqa: S307
    except Exception as e:
        # A guardless pattern should never raise. If one does, record it rather
        # than hiding it -- Blaze has to agree about that too.
        return "!! %s: %s" % (type(e).__name__, e)
    if not matched:
        return "-"
    return "m " + " ".join(render(b) for b in bound)


def main():
    bl = [
        # The marker `golden.rs` looks for: `BLESS=1` refuses to rewrite this
        # `.out`, because it holds CPython's answers rather than Blaze's, and
        # blessing it would turn a real divergence into a silently updated file.
        "# golden: cpython-derived",
        "# GENERATED by tests/tools/gen_match.py -- do not edit, and do not BLESS",
        "# the .out: it holds CPython's answers, not Blaze's. Regenerate with",
        "#     python tests/tools/gen_match.py",
        "#",
        "# Every pattern below is applied to every subject. That is the point: the",
        "# interesting disagreements are in the pairs nobody would think to write",
        "# down by hand.",
        "",
        PRELUDE_BL,
    ]
    expected = []

    for i, (pattern, names) in enumerate(CASES):
        bl.append("def probe_%d(v) {" % i)
        bl.append("    match v {")
        bl.append(
            '        case %s { return "m " + join_all([%s]) }'
            % (to_blaze_pattern(pattern), ", ".join(names))
        )
        if not is_irrefutable(pattern):
            bl.append('        case _ { return "-" }')
        bl.append("    }")
        bl.append("}")
        bl.append("")

    for i, (pattern, names) in enumerate(CASES):
        label = "--- case %s" % to_blaze_pattern(pattern)
        bl.append('print("%s")' % label.replace('"', '\\"'))
        expected.append(label)
        scope = probe_for(pattern, names)
        for subject in SUBJECTS:
            bl.append("print(probe_%d(%s))" % (i, to_blaze(subject)))
            expected.append(run_case(scope, subject))

    with open("tests/cases/match_cpython.bl", "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(bl) + "\n")
    with open("tests/cases/match_cpython.out", "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(expected) + "\n")
    print("wrote %d case/subject pairs" % (len(CASES) * len(SUBJECTS)))


if __name__ == "__main__":
    main()
