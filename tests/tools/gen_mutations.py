"""CPython's expectations for tests/cases/methods_collections.bl.

The statements below must stay in step with that .bl file, statement for
statement -- these are the mutating methods, so they cannot be expressed as
standalone expressions the way gen_methods.py does it.
"""
import io, sys

sys.path.insert(0, ".")
from gen_methods import fmt

out = []
def p(v):
    out.append(fmt(v))

xs = [3, 1, 2]
xs.append(4)
p(xs)
xs.insert(0, 0)
p(xs)
xs.insert(99, 9)
p(xs)
xs.insert(-1, 8)
p(xs)
xs.remove(9)
p(xs)
p(xs.pop())
p(xs.pop(0))
p(xs)
xs.reverse()
p(xs)
xs.sort()
p(xs)
xs.extend([7, 6])
p(xs)
xs.clear()
p(xs)

ys = ["b", "a", "c"]
ys.sort()
p(ys)
ys.reverse()
p(ys)
p(ys.index("b"))
p(ys.count("a"))

zs = [1, 2]
copy = zs.copy()
copy.append(3)
p(zs)
p(copy)

d = {"a": 1}
d.update({"b": 2, "a": 9})
p(d)
p(d.setdefault("c", 3))
p(d.setdefault("a", 99))
p(d)
p(d.pop("a"))
p(d.pop("zz", "fallback"))
p(d)
e = d.copy()
e.clear()
p(d)
p(e)
p(dict.fromkeys(["x", "y"], 0))
p(dict.fromkeys(["x"]))

s = "a-b-c"
p(s.split("-"))
p("+".join(s.split("-")))
p("+".join(s.split("-")))

io.open("mut_expected.txt", "w", encoding="utf-8").write("\n".join(out) + "\n")
print("%d lines" % len(out))
