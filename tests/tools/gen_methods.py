"""Generate a Blaze script and CPython's expected output for it.

Each entry is one expression that is valid in *both* languages, so the same
text drives the Blaze script and the Python eval. The expected output is
rendered in Blaze's `format_value` style, since that is what `print` emits.
"""
import math, sys

def blaze_float(f):
    if f != f or f in (float('inf'), float('-inf')):
        return repr(f)
    if f == int(f) and abs(f) < 1e15:
        return "%.1f" % f
    return repr(f)

def key_order(k):
    """Blaze's total order over dict keys, as a Python sort key."""
    if k is None:
        return (0, 0.0, "", ())
    if isinstance(k, (bool, int, float)):
        return (1, float(k), "", ())
    if isinstance(k, str):
        return (2, 0.0, k, ())
    if isinstance(k, tuple):
        return (3, 0.0, "", tuple(key_order(x) for x in k))
    raise SystemExit("unhashable in key_order: %r" % (k,))


def format_bytes(b):
    out = ['b"']
    for byte in b:
        if byte == ord('\\'):
            out.append('\\\\')
        elif byte == ord('"'):
            out.append('\\"')
        elif byte == ord('\n'):
            out.append('\\n')
        elif byte == ord('\r'):
            out.append('\\r')
        elif byte == ord('\t'):
            out.append('\\t')
        elif 0x20 <= byte <= 0x7e:
            out.append(chr(byte))
        else:
            out.append(f"\\x{byte:02x}")
    out.append('"')
    return "".join(out)


def fmt(v, nested=False):
    if v is None:
        return "nil"
    if v is True:
        return "true"
    if v is False:
        return "false"
    if isinstance(v, (bytes, bytearray)):
        return format_bytes(bytes(v))
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        return blaze_float(v)
    if isinstance(v, str):
        if nested:
            return '"' + v.replace('\\', '\\\\').replace('"', '\\"') + '"'
        return v
    if isinstance(v, list):
        return "[" + ", ".join(fmt(x, True) for x in v) + "]"
    if isinstance(v, tuple):
        items = [fmt(x, True) for x in v]
        if len(items) == 1:
            return "(" + items[0] + ",)"
        return "(" + ", ".join(items) + ")"
    if isinstance(v, (set, frozenset)):
        # Blaze prints a set sorted (its order must be reproducible) and spells
        # the empty one `set()`, since `{}` is the empty dict.
        if not v:
            return "set()"
        items = sorted(v, key=key_order)
        return "{" + ", ".join(fmt(x, True) for x in items) + "}"
    if isinstance(v, dict):
        # Insertion order, Python's own -- which Blaze's dicts keep too.
        # (Sets are still sorted above: Python leaves their order
        # unspecified, and Blaze sorts them so output is reproducible.)
        pairs = list(v.items())
        return "{" + ", ".join("%s: %s" % (fmt(k, True), fmt(x, True)) for k, x in pairs) + "}"
    raise SystemExit("unhandled type: %r" % (v,))

S = '"hello world"'
M = '"  padded  "'
C = '"a,b,,c"'

EXPRS = []

def add(*exprs):
    EXPRS.extend(exprs)

# --- str: case -------------------------------------------------------------
add(
    '"hello".upper()', '"HeLLo".lower()', '"hello world".capitalize()',
    '"HELLO world".capitalize()', '"".capitalize()',
    '"hello world".title()', '"they\'re here".title()', '"ABC def".title()',
    '"Hello World".istitle()', '"hello".istitle()', '"They\'Re".istitle()',
    '"".istitle()', '"HeLLo".swapcase()', '"123".swapcase()',
    '"HELLO".casefold()',
)

# --- str: search -----------------------------------------------------------
add(
    '"hello world".find("o")', '"hello world".find("o", 5)',
    '"hello world".find("z")', '"hello world".rfind("o")',
    '"hello world".find("o", 0, 4)', '"hello".find("")',
    '"hello world".index("world")', '"hello world".rindex("o")',
    '"banana".count("a")', '"banana".count("na")', '"aaa".count("aa")',
    '"abc".count("")', '"banana".count("a", 2)', '"banana".count("a", 0, 3)',
    '"hello".startswith("he")', '"hello".startswith("lo")',
    '"hello".startswith("ll", 2)', '"hello".endswith("lo")',
    '"hello".endswith("he")', '"hello".endswith("ll", 0, 4)',
)

# --- str: predicates -------------------------------------------------------
add(
    '"abc123".isalnum()', '"abc 123".isalnum()', '"".isalnum()',
    '"abc".isalpha()', '"abc1".isalpha()',
    '"123".isdecimal()', '"12.3".isdecimal()', '"123".isdigit()',
    '"123".isnumeric()', '"abc".isnumeric()',
    '"   ".isspace()', '"a b".isspace()', '"".isspace()',
    '"abc".isascii()', '"".isascii()',
    '"abc".islower()', '"aBc".islower()', '"123".islower()',
    '"ABC".isupper()', '"AbC".isupper()',
    '"abc".isprintable()', '"".isprintable()',
    '"name".isidentifier()', '"_x1".isidentifier()', '"1x".isidentifier()',
    '"a b".isidentifier()', '"".isidentifier()',
)

# --- str: trimming and padding --------------------------------------------
add(
    M + '.strip()', M + '.lstrip()', M + '.rstrip()',
    '"xxhixx".strip("x")', '"xxhixx".lstrip("x")', '"xxhixx".rstrip("x")',
    '"abcba".strip("ab")',
    '"hi".center(6)', '"hi".center(7)', '"hi".center(6, "-")', '"hi".center(1)',
    '"hi".ljust(5)', '"hi".ljust(5, ".")', '"hi".rjust(5, ".")', '"hi".rjust(1)',
    '"5".zfill(3)', '"-5".zfill(4)', '"+5".zfill(4)', '"12345".zfill(3)',
    '"".zfill(2)',
)

# --- str: splitting and joining -------------------------------------------
add(
    C + '.split(",")', C + '.split(",", 1)', C + '.rsplit(",", 1)',
    '"a b  c".split()', '"  a b  ".split()', '"a b c".split(" ", 1)',
    '"a-b-c".rsplit("-")', '"a-b-c".rsplit("-", 1)',
    '"a\\nb\\nc".splitlines()', '"a\\nb\\n".splitlines()',
    '"a\\r\\nb".splitlines()', '"".splitlines()',
    '"-".join(["a", "b", "c"])', '"".join(["a", "b"])',
    '", ".join([])',
    '"a,b".partition(",")', '"a,b,c".partition(",")', '"abc".partition(",")',
    '"a,b,c".rpartition(",")', '"abc".rpartition(",")',
)

# --- str: substitution -----------------------------------------------------
add(
    '"aaa".replace("a", "b")', '"aaa".replace("a", "b", 2)',
    '"aaa".replace("a", "b", 0)', '"abc".replace("z", "y")',
    '"prefix_x".removeprefix("prefix_")', '"x".removeprefix("nope")',
    '"x_suffix".removesuffix("_suffix")', '"x".removesuffix("nope")',
    '"a\\tb".expandtabs()', '"a\\tb".expandtabs(4)', '"ab\\tc".expandtabs(4)',
    '"{} and {}".format("a", "b")', '"{1} then {0}".format("a", "b")',
    '"{}".format(3)', '"{}".format(2.5)', '"literal".format()',
)

# --- list ------------------------------------------------------------------
add(
    '[1, 2, 3].count(2)', '[1, 1, 2].count(1)', '[1, 2].count(9)',
    '[1, 2, 3].index(2)', '["a", "b"].index("b")',
    '[3, 1, 2].copy()', '[].copy()',
)

# --- dict ------------------------------------------------------------------
add(
    '{"a": 1, "b": 2}.get("a")', '{"a": 1}.get("z", 9)',
    '{"a": 1}.copy()',
)

# Blaze returns a list where CPython returns a view, so these need the two
# spellings written out separately. Both are in insertion order.
add(
    ('{"a": 1, "b": 2}.keys()', 'list({"a": 1, "b": 2}.keys())'),
    ('{"b": 2, "a": 1}.keys()', 'list({"b": 2, "a": 1}.keys())'),
    ('{"a": 1, "b": 2}.values()', 'list({"a": 1, "b": 2}.values())'),
    ('{"b": 2, "a": 1}.items()', 'list({"b": 2, "a": 1}.items())'),
)

def main():
    bl = []
    expected = []
    for entry in EXPRS:
        # A pair means the two languages need different source for the same
        # meaning; a bare string is valid in both.
        blaze_src, py_src = entry if isinstance(entry, tuple) else (entry, entry)
        bl.append("print(%s)" % blaze_src)
        try:
            expected.append(fmt(eval(py_src)))
        except Exception as exc:
            raise SystemExit("python failed on %s: %s" % (py_src, exc))
    open("methods_corpus.bl", "w", encoding="utf-8").write("\n".join(bl) + "\n")
    open("methods_expected.txt", "w", encoding="utf-8").write("\n".join(expected) + "\n")
    print("%d expressions" % len(EXPRS))


# Guarded, so `from gen_methods import fmt` -- which gen_callbacks.py and
# gen_sets.py do, to share one renderer -- does not rewrite this corpus as a side
# effect of the import.
if __name__ == "__main__":
    main()
