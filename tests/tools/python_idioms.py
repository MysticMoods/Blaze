"""The CPython twin of tests/cases/python_idioms.bl, line for line.

Run it and compare with the .out after normalizing spelling:

    python3 tests/tools/python_idioms.py | sed "s/'/\"/g; s/True/true/g; s/False/false/g; s/None/nil/g" | diff - tests/cases/python_idioms.out
"""
from collections import Counter, defaultdict
words = "the quick brown fox jumps over the lazy dog the end".split()
counts = Counter(words)
print(counts.most_common(2))
by_len = defaultdict(list)
for w in words: by_len[len(w)].append(w)
print(sorted(by_len.items())[:2])
print(sorted(set(words)), len(set(words)))
print({w: len(w) for w in words if len(w) > 4})
print(max(words, key=len), min(words, key=lambda w: (len(w), w)))
print(sorted(words, key=lambda w: (-len(w), w))[:3])
print(list(enumerate("abc", start=1)))
print(list(zip([1, 2, 3], "ab")))
print(dict(zip("abc", range(3))))
pairs = [(1, "b"), (2, "a"), (1, "a")]
print(sorted(pairs), sorted(pairs, key=lambda p: p[1]))
print(sum(x * x for x in range(10) if x % 2 == 0))
print(any(w.startswith("q") for w in words), all(len(w) > 1 for w in words))
first, *rest = [1, 2, 3, 4]
print(first, rest)
a, b = 1, 2
a, b = b, a
print(a, b)
print(" | ".join(f"{k}={v}" for k, v in {"x": 1, "y": 2}.items()))
print(f"{3.14159:.2f} {42:>5} {7:03d} {'hi':^6}|")
print("%s has %d items (%.1f%%)" % ("cart", 3, 12.5))
print("a,b,,c".split(","), "  pad  ".strip(), "Hello".lower().replace("l", "L"))
print("abc"[::-1], "x" * 3, "-".join(["a", "b"]))
print([i for i in range(20) if i % 3 == 0][1:4])
print([[0] * 3 for _ in range(2)])
matrix = [[1, 2, 3], [4, 5, 6]]
print([list(row) for row in zip(*matrix)])
print([x for row in matrix for x in row])
d = {"a": 1}
d.setdefault("b", []).append(2)
print(d, d.get("z", "missing"), "a" in d)
print({**d, "c": 3})
stack = [1, 2, 3]
stack.append(4)
print(stack.pop(), stack)
print(divmod(17, 5), 17 // 5, 17 % 5, -17 // 5, -17 % 5, 2 ** 10, 7 / 2)
print(round(2.675, 2), round(3.5), round(4.5), abs(-3), int("42"), float("1.5"), int(3.9))
print(str(10), repr("q"), bool(""), bool([0]), len({}), type(1).__name__)
print(isinstance(3, int), isinstance("x", (int, str)), isinstance(True, int))
def fib(n):
    a, b = 0, 1
    for _ in range(n): a, b = b, a + b
    return a
print([fib(i) for i in range(10)], fib(90))
def gen(n):
    for i in range(n): yield i * i
print(list(gen(5)), sum(gen(4)), next(gen(3)))
class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y
    def __repr__(self): return f"Point({self.x}, {self.y})"
    def __eq__(self, other): return self.x == other.x and self.y == other.y
    def __add__(self, other): return Point(self.x + other.x, self.y + other.y)
p = Point(1, 2) + Point(3, 4)
print(p, p == Point(4, 6), [Point(0, 0)])
try:
    {}["missing"]
except KeyError as e:
    print("KeyError caught")
finally:
    print("cleanup")
try: int("abc")
except ValueError: print("bad int")
x = None
print(x is None, x == None, (x or "default"))
print(sorted([3, 1, 2], reverse=True), list(reversed([1, 2, 3])))
print(list(map(str, [1, 2])), list(filter(None, [0, 1, "", "a"])))
import json
print(json.dumps({"b": [1, 2.5, None, True]}), json.loads('{"k": [1, null]}'))
import math
print(math.floor(-2.5), math.ceil(2.1), math.gcd(12, 18), math.isclose(0.1 + 0.2, 0.3))
print(0.1 + 0.2, 1e20, 1 / 3, 10 ** 20, 2 ** 64 + 1)
s = "hello world"
print(s.title(), s.count("o"), s.find("w"), s.index("o"), s.split(), s.partition(" "))
print("{} and {}".format("a", "b"), "{0}{0}".format("x"), "{name}".format(name="n"))
print([1, 2, 3].index(2), [1, 2, 2].count(2), sorted("bca"), "".join(sorted("bca")))
print(list(range(10, 0, -3)), list(range(0)), 5 in range(10), range(10)[2])
total = 0
for i, w in enumerate(words):
    if i > 3: break
    if w == "quick": continue
    total += len(w)
print(total)
n = 0
while n < 5: n += 1
else: print("while-else", n)
for c in "ab": pass
else: print("for-else")
print(min(3, 1, 2), max([4, 9, 2]), sum([0.1] * 10), sum([[1], [2]], []))
print(chr(65), ord("a"), hex(255), bin(5), oct(8))
print([w.upper() for w in words if "o" in w])
