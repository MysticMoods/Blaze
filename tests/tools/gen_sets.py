"""CPython's answers for set behaviour, in Blaze's display format.

Same method as gen_methods.py and gen_keys.py: each expression is valid in both
languages, so one text drives the Blaze script and the Python eval. Where the
two must be spelled differently, the entry is a (blaze, python) pair.
"""
import re
import sys

sys.path.insert(0, ".")
from gen_methods import fmt

A = '{1, 2, 3}'
B = '{3, 4}'

EXPRS = [
    # Construction, deduplication, and display.
    '{3, 1, 2, 1}',
    'len({3, 1, 2, 1})',
    'set()',
    'len(set())',
    ('set([2, 1, 2])', 'set([2, 1, 2])'),
    ('set("hello")', 'set("hello")'),
    # The numeric tower unifies inside a set too.
    '{1, 1.0, True}',
    'len({1, 1.0, True})',
    '{0, False}',
    '{1, "1"}',
    # Membership.
    '2 in ' + A,
    '9 in ' + A,
    '"2" in ' + A,
    '2 not in ' + A,
    # Equality does not depend on order.
    '{1, 2} == {2, 1}',
    '{1, 2} == {1, 3}',
    '{1, 2} == {1, 2, 3}',
    'set() == set()',
    # Operators.
    A + ' | ' + B,
    A + ' & ' + B,
    A + ' - ' + B,
    B + ' - ' + A,
    A + ' ^ ' + B,
    '{1} | set()',
    '{1} & set()',
    # Subset and superset, including the strict forms and incomparable pairs.
    '{1, 2} <= ' + A,
    A + ' <= {1, 2}',
    A + ' <= ' + A,
    A + ' < ' + A,
    '{1, 2} < ' + A,
    A + ' >= {1, 2}',
    A + ' > ' + A,
    '{1} <= {2}',
    '{1} >= {2}',
    'set() <= {1}',
    # Methods that return a new set.
    A + '.union(' + B + ')',
    A + '.union([9, 10])',
    A + '.union(' + B + ', {7})',
    A + '.intersection(' + B + ')',
    A + '.difference(' + B + ')',
    A + '.symmetric_difference(' + B + ')',
    A + '.copy()',
    # Predicates.
    A + '.isdisjoint({9})',
    A + '.isdisjoint(' + B + ')',
    '{1}.issubset(' + A + ')',
    A + '.issubset({1})',
    A + '.issuperset({1})',
    '{1}.issuperset(' + A + ')',
    # Comprehensions and conversions.
    '{x % 3 for x in range(10)}',
    '{x for x in range(4) if x % 2 == 0}',
    'sorted(' + A + ')',
    'len({x for x in "aabbcc"})',
]


def to_blaze(src):
    """Python source as Blaze source: only the boolean literals differ."""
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
    open("sets_corpus.bl", "w", encoding="utf-8").write("\n".join(bl) + "\n")
    open("sets_expected.txt", "w", encoding="utf-8").write("\n".join(expected) + "\n")
    print("%d expressions" % len(EXPRS))


main()
