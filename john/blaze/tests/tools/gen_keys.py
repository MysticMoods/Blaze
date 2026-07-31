"""CPython's answers for dict-key behaviour, in Blaze's display format.

Same method as gen_methods.py: every expression below is valid in both
languages, so one text drives the Blaze script and the Python eval.
"""
import re
import sys

sys.path.insert(0, ".")
from gen_methods import fmt

EXPRS = [
    # Mixed key types in one dict.
    '{1: "a", "1": "b", 2.5: "c"}',
    '{1: "a", "1": "b", 2.5: "c"}[1]',
    '{1: "a", "1": "b", 2.5: "c"}["1"]',
    '{1: "a", "1": "b", 2.5: "c"}[2.5]',
    # Numeric unification: 1, 1.0 and True are one key.
    '{1: "int", 1.0: "float"}',
    '{1.0: "float", 1: "int"}',
    '{1: "one", True: "bool"}',
    '{True: "bool", 1: "one"}',
    '{0: "zero", False: "bool"}',
    '{1: "a"}[1.0]',
    '{1.0: "a"}[1]',
    '{1: "a"}[True]',
    'len({1: "a", 1.0: "b", True: "c"})',
    # A later duplicate wins.
    '{"a": 1, "a": 2}',
    '{1: 1, 2: 2, 1: 3}',
    # Non-integral floats stay distinct from ints.
    '{2.5: "a", 2: "b"}',
    'len({2.5: "a", 2.0: "b", 2: "c"})',
    # Negative and large ints.
    '{-1: "neg", 0: "zero"}',
    '{-0.0: "a", 0: "b"}',
    # Tuple keys, including nested ones.
    '{(0, 0): "origin", (1, 2): "point"}',
    '{(0, 0): "origin"}[(0, 0)]',
    '{("a", 1): "mixed"}',
    '{((1, 2), 3): "nested"}',
    'len({(1, 2): "a", (1, 2): "b"})',
    # `in` tests keys.
    '1 in {1: "a"}',
    '"1" in {1: "a"}',
    '1.0 in {1: "a"}',
    '2 in {1: "a"}',
    '(1, 2) in {(1, 2): "a"}',
    # Sorted views. Blaze sorts; CPython needs to be asked to.
    ('{3: "c", 1: "a", 2: "b"}.keys()', 'sorted({3: "c", 1: "a", 2: "b"}.keys())'),
    ('{3: "c", 1: "a", 2: "b"}.values()',
     '[v for _, v in sorted({3: "c", 1: "a", 2: "b"}.items())]'),
    ('{3: "c", 1: "a"}.items()', '[list(p) for p in sorted({3: "c", 1: "a"}.items())]'),
    # Methods take the same key set.
    '{1: "a"}.get(1)',
    '{1: "a"}.get(2, "default")',
    '{1: "a", 2: "b"}.pop(1)',
    '{1: "a"}.setdefault(2, "new")',
    '{1: "a"}.copy()',
    # Comprehensions can key on anything hashable.
    '{x: x * x for x in range(4)}',
    '{(x, x): x for x in range(2)}',
]


def to_blaze(src):
    """Python source as Blaze source.

    The two agree on everything used here except the boolean literals, which
    Blaze spells in lower case. Whole-word only, so a `True` inside a string
    literal would be left alone.
    """
    word = lambda name: r"\b" + name + r"\b"
    src = re.sub(word("True"), "true", src)
    return re.sub(word("False"), "false", src)


def main():
    bl, expected = [], []
    for entry in EXPRS:
        blaze_src, py_src = entry if isinstance(entry, tuple) else (entry, entry)
        bl.append("print(%s)" % to_blaze(blaze_src))
        try:
            expected.append(fmt(eval(py_src)))
        except Exception as exc:
            raise SystemExit("python failed on %s: %s" % (py_src, exc))
    open("keys_corpus.bl", "w", encoding="utf-8").write("\n".join(bl) + "\n")
    open("keys_expected.txt", "w", encoding="utf-8").write("\n".join(expected) + "\n")
    print("%d expressions" % len(EXPRS))


main()
