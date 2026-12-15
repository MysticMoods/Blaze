# 🔥 Blaze

A scripting language with Python's syntax, implemented in Rust.

Blaze compiles to bytecode and runs on a stack VM, with a second backend that
transpiles to C. It ships with a thirty-six module standard library —
regex, collections, itertools, heapq, fractions, datetime, csv, argparse,
logging, filesystem, JSON, HTTP, sockets, SQLite, crypto, threads, and C FFI —
plus a small GUI editor. Most of those modules are written in Blaze itself.

> **v1.5.0:** Blaze ships a bytecode VM, Native AOT C backend (`--target native`
> with `# @strict` unboxed execution and zero-leak ARC), WASM32 emitter
> (`--target wasm32`), bare-metal RP2040 ARMv6-M UF2 compiler (`--target rp2040`),
> and a full 18-chapter textbook ([`blaze/docs/book/`](blaze/docs/book/README.md)).
> See [Known limitations](#known-limitations) for remaining edges.

## Quick start

Requires a recent stable Rust toolchain.

```console
$ cd blaze
$ cargo build --release
$ ./target/release/blaze run hello.bl
```

```python
# hello.bl
name = "Blaze"
print("Hello from", name)
```

Then try the [examples](blaze/examples/): a small language implemented in
Blaze, a CSV-to-report pipeline, a concurrent build runner on the event loop,
and the Game of Life — each a complete program whose output `cargo test` checks.
`blaze` with no arguments starts a REPL.

## Platform support

The interpreter builds and runs on **Windows, Linux, and macOS**. A plain
`cargo build` does the right thing on each — no feature flags required.

| | Windows | Linux / macOS |
| --- | --- | --- |
| Interpreter, REPL, stdlib | ✅ | ✅ |
| `tkinter` GUI module | ✅ | ❌ not built |
| `blaze idle` editor, `blazew` launcher | ✅ | ❌ not built |

The GUI depends on `native-windows-gui`, which is declared as a Windows-only
dependency, so other platforms simply build the interpreter without it. Importing
`tkinter` elsewhere reports that rather than failing obscurely.

### Optional features

Both are enabled by default; disable them to build without a C toolchain and to cut
build time substantially (the bundled SQLite dominates a release build).

| Feature | Provides | Cost when enabled |
| --- | --- | --- |
| `sqlite` | the `sqlite` module | compiles a bundled SQLite |
| `http` | `net.http_get`, `blaze install` | pulls in `ureq` + `ring` (TLS) |

```console
$ cargo build --no-default-features   # ~3.5 MB binary, pure Rust
$ cargo build                         # ~5.8 MB binary, everything
```

TCP sockets stay available either way — only HTTP needs `ureq`.

## CLI

| Command | Description |
| --- | --- |
| `blaze run <file>` | Compile and execute a script. `app` finds `app.bl`; a native executable with no `.bl` beside it is launched instead |
| `blaze` | Start the interactive REPL: definitions, multi-line blocks, imports, and Python-style echo (`_` holds the last value) |
| `blaze test` | Run every `tests/test_*.bl` (must be run from `blaze/`) |
| `blaze fmt [--check] <path>...` | Format `.bl` files in place; `--check` only reports |
| `blaze compile [target] <file>` | Build. Default target is C source — see below |
| `blaze install <user/repo>` | Fetch a `.bl` file into `./blaze_packages/` |
| `blaze idle [file]` | Launch the GUI editor, optionally on a file (Windows only) |
| `blaze lsp` | Run the language server on stdin/stdout, for an editor to start |
| `blaze version` | Print the version |

All commands exit non-zero on failure.

### Compile targets

A positional `<file>` resolves like this:

1. A name ending in `.bl` is that file, and it is always run as Blaze source.
2. If `app` is a native executable and `app.bl` also exists, the source wins —
   so `blaze run app` still runs your script after `blaze compile host app`
   has built a binary of the same name next to it.
3. Otherwise the exact name if it exists on disk, then `<file>.bl`. So
   `blaze run app` and `blaze run app.bl` both work, and a script genuinely
   called `app` is still reachable.

When the file it finds is a native executable — ELF, Windows PE, or Mach-O
(including universal binaries), recognised by their real headers — `blaze run`
launches it with the remaining arguments and exits with its exit code. It is
always the file that was found: `blaze run tool` runs `./tool`, never a `tool`
somewhere on `PATH`. A bundle made by `blaze compile bundle` runs its embedded
script. Anything else is read as source; a text file that merely starts with
`MZ` or contains a NUL byte is not mistaken for a binary.

| Command | Produces |
| --- | --- |
| `blaze compile app` | `app.c` — the default; no C compiler is invoked |
| `blaze compile c app` | the same thing, spelled explicitly |
| `blaze compile host app` | a native binary for this machine (`gcc`/`clang`/`cl`) |
| `blaze compile exe app` | `app.exe`; cross-compiles via `x86_64-w64-mingw32-gcc` off Windows |
| `blaze compile asm app` | `app.s` (or `app.asm` under MSVC), via the compiler's `-S` |
| `blaze compile apk app` | **stub** — reports what the Android NDK path still needs |
| `blaze compile dmg app` | **stub** — reports what the macOS packaging path still needs |
| `blaze compile bundle app` | one self-contained executable that runs the **whole** language |

One argument is always the filename, so a script called `host.bl` still builds
with `blaze compile host`.

**`bundle` is the one target not limited to the C subset.** It does not translate
anything: it copies the interpreter and appends your script, so the result runs
everything `blaze run` runs — classes, generators, `match`, async, threads, the
full standard library — and needs nothing installed on the target machine. The
output is ~10 MB and is still interpreted, not native code. The script is stored
as source inside the binary, so this bundles rather than obfuscates.

Every *other* target transpiles to C first, so all of them are limited to the
backend's subset and refuse anything outside it before a toolchain runs.

The two stubs write the C and then stop, naming the tool that is missing. They
exit non-zero: an unfinished target must not look like a success.

## Language tour

Every example below is executable as written.

```python
# Comments start with #
name = "Blaze"
print("Hello from", name)

# Destructuring: one sequence spread across several names
first, second = [1, 2]
x, y, z = (10, 20, 30)

# Multiple assignment, evaluated before binding — so this swaps
a, b = 1, 2
a, b = b, a          # a = 2, b = 1

# Functions, with optional defaults
def square(n) {
    return n * n
}
def greet(who, greeting = "Hello") {
    return f"{greeting}, {who}!"        # string interpolation
}

# Arguments can be passed by name, in any order, and mixed with positional ones
print(greet("World", greeting="Hi"))
print(greet(greeting="Hey", who="Blaze"))

# Type annotations. `x: int` and the older `x (int)` both work, and functions
# can declare a return type. The checker infers the rest and reports what does
# not line up -- as warnings, so it never blocks a working script.
def shout(who: str) -> str {
    return upper(who)
}
counts: dict[str, int] = {"a": 1}
names: list[str] = ["blaze"]

# `int?` is a value that may be nil, and `A | B` is either. The checker tracks
# where a nil has been ruled out, so the guard below is what makes `len(text)`
# legitimate -- without it, the call is reported.
def length_of(text: str?) -> int {
    if text == nil { return 0 }
    return len(text)
}
print(length_of(nil), length_of("hello"))

# Bytes are a separate type from text, written b"...". Indexing one gives an
# integer where indexing a string gives a character -- which is what keeps a
# length in bytes from being confused with a length in characters.
raw = "héllo".encode()
print(raw, len(raw), len("héllo"))        # b"h\xc3\xa9llo" 6 5
print(raw[0], raw[0:1], raw.decode())     # 104 b"h" héllo

# Tuples and conditional expressions
point = (3, 4)
print(point, len(point), point[-1])
print("big" if square(9) > 50 else "small")

# Control flow — blocks are braces; the colon is optional.
# `range` is lazy, so looping over a huge one costs no memory.
for i in range(5) {
    if i == 0 {
        print(i, "is zero")
    } elif i % 2 == 0 {                  # `elif` is exactly `else if`
        print(i, "is even")
    } else {
        print(i, "is odd")
    }
}

n = 3
while n > 0 {
    print("countdown", n)
    n -= 1                    # compound assignment
}

for i in range(10) {
    if i == 3 { break }
    if i % 2 == 0 { continue }
    print(i)
}

# A loop (or a comprehension) can destructure each element, at any depth
prices = {"apple": 3, "fig": 2}
for name, price in sorted(prices.items()) {
    print(f"{name:<8}{price:>6.2f}")     # format specs, as in Python
}
print([f"{i}:{c!r}" for i, c in enumerate("ab")])   # ["0:\"a\"", "1:\"b\""]
print(sum(x * x for x in range(10)))   # generator expressions are lazy

# `lambda` for a one-expression function; it closes over its surroundings
by_price = sorted(prices.items(), key=lambda kv: kv[1])

# Borrowed from other languages, where they earned their place:
#   ?? (C#, Swift, Kotlin) -- the left side unless it is nil
#   ?. (JavaScript, Swift) -- nil if the receiver is, for the whole chain
#   |> (Elixir)            -- the left side becomes the first argument
#   .. and ..= (Rust, Kotlin) -- ranges that exclude or include their end
name = user?.profile?.name ?? "anonymous"
report = rows |> filter_valid |> summarize(by="month") |> render
for day in 1..=31 { print(day) }

# Pasted Python mostly just runs: True/False/None, `;`, "%d" % n,
# str.lower as a key, dict(a=1), first, *rest = xs

# Membership
print(2 in [1, 2, 3], "ell" in "hello", "k" not in {"a": 1})

# Classes: fields, constructors, single inheritance
class Counter {
    n = 0                             # class fields initialize every instance
    history = []                      # ...and mutable ones are per-instance
    def bump(self) {
        self.n += 1
        self.history.append(self.n)
        return self.n
    }
}
# Properties: reading the attribute calls the method.
class Rect {
    def init(self, w, h) { self.w = w  self.h = h }

    @property
    def area(self) { return self.w * self.h }

    @property
    def width(self) { return self.w }

    @width.setter
    def width(self, value) {
        if value <= 0 { throw "width must be positive" }
        self.w = value
    }

    @staticmethod
    def describe() { return "a rectangle" }

    @classmethod
    def square(cls, side) { return cls(side, side) }
}
r = new Rect(3, 4)
print(r.area)              # 12
r.width = 10
print(r.area)              # 40
print(Rect.square(5).area) # 25 -- `cls(...)` builds the right class
print(Rect(2, 5).area)     # 10 -- a class is callable, as well as `new`

# Attributes by computed name, by the same rules as the dotted form
print(getattr(r, "area"))         # 40 -- the property runs
setattr(r, "width", 2)            # through the setter
print(hasattr(r, "depth"), getattr(r, "depth", 0))   # false 0

# Multiple inheritance uses a C3 linearization, like Python
class Timestamped { stamped = true }
class Fancy extends Counter, Timestamped {
    label = "fancy"
    def describe(self) { return f"{self.label}:{self.n}" }
    def bump(self) { return super.bump() * 10 }   # super calls the parent
}

# `__str__` controls how a value prints
class Money {
    def init(self, amt, cur) { self.amt = amt  self.cur = cur }
    def __str__(self) { return f"{self.amt} {self.cur}" }
}
print(new Money(10, "USD"))          # 10 USD

# Your own types participate in the language's operators.
class Vec {
    def init(self, x, y) { self.x = x  self.y = y }
    def __add__(self, o) { return new Vec(self.x + o.x, self.y + o.y) }
    def __eq__(self, o) { return self.x == o.x and self.y == o.y }
    def __lt__(self, o) { return self.x < o.x }
    def __len__(self) { return 2 }
    def __getitem__(self, i) { return self.x if i == 0 else self.y }
    def __contains__(self, v) { return v == self.x or v == self.y }
}
v = new Vec(1, 2) + new Vec(3, 4)
print(v[0], len(v), 4 in v, v == new Vec(4, 6))

# Comprehensions build lists, sets, and dicts
print([x * x for x in range(6)])              # [0, 1, 4, 9, 16, 25]
print([x for x in range(10) if x % 3 == 0])   # [0, 3, 6, 9]
print({x % 3 for x in range(10)})             # {0, 1, 2}
print({x: x * x for x in range(3)})           # {0: 0, 1: 1, 2: 4}

# Sets. `{}` is the empty dict, so `set()` is the empty set and a set literal
# needs an element. Membership is hashed, and iteration order is sorted.
print({1, 2, 2, 3}, set(), len({1, 2, 2, 3}))  # {1, 2, 3} set() 3
a = {1, 2, 3}
b = {3, 4}
print(a | b, a & b, a - b, a ^ b)              # union, intersection, difference
print(a >= {1, 2}, {1, 2} < a, a.isdisjoint({9}))
a.add(4)
a.discard(1)
print(a, a.union([7]), sorted(a))

# Dict keys can be anything hashable: numbers, bools, nil, strings, or tuples
# of those. Mutable values are refused, since mutating one after insertion
# would strand the entry under a hash that no longer matches it.
grid = {}
grid[(0, 0)] = "origin"
grid[1] = "one"
grid["1"] = "string one"
print(grid[(0, 0)], grid[1], grid["1"])

# As in Python, 1, 1.0 and true index the same entry
print(len({1: "a", 1.0: "b", true: "c"}))     # 1

# Collections. Lists are mutable and have reference semantics, as in Python.
# Builtins can be called as methods or as free functions — same implementation.
nums = [10, 20, 30]
nums[0] = 99
nums.append(40)
print(nums, nums.len(), nums[-1])     # negative indices count from the end
print(nums.sorted(), nums.sum(), nums.max())
print("  padded  ".strip().upper())

# `str`, `list`, and `dict` carry CPython's full method set — 46 of str's 47
# (no `encode`, which returns bytes), and all 11 each on list and dict.
print("hello world".title().replace("o", "0"))   # Hell0 W0rld
print("a,b,,c".split(","), "-".join(["x", "y"])) # [a, b, , c] x-y
print("42".isdigit(), "x".center(5, "."), "7".zfill(3))
print("{1} before {0}".format("b", "a"))         # a before b
words = ["pear", "fig", "apple"]
words.sort()
words.insert(0, "kiwi")
print(words, words.index("fig"), words.count("fig"))
counts = {"a": 1}
counts.update({"b": 2})
print(counts.setdefault("c", 3), counts.pop("a"), counts)

# Slices work on lists, tuples, and strings. Bounds clamp instead of raising,
# and a negative step walks backwards.
letters = ["a", "b", "c", "d", "e"]
print(letters[1:3])       # [b, c]
print(letters[:2])        # [a, b]
print(letters[-2:])       # [d, e]
print(letters[::2])       # [a, c, e]
print(letters[::-1])      # [e, d, c, b, a]
print(letters[:])         # a copy, not an alias
print("hello"[1:4])       # ell

# Slices assign and delete too. A contiguous slice may resize the list.
letters[1:3] = ["B", "C", "X"]
del letters[0:1]
print(letters)            # [B, C, X, d, e]

config = {"host": "localhost", "port": 8080}
config["port"] = 9090
for pair in config.items() {
    print(pair[0], "=", pair[1])
}

# Assigning inside a function is local unless declared global
total = 0
def add(n) {
    global total
    total += n
}

# `with` releases a resource however the block is left — including on return
with open("notes.txt", "w") as fh {
    write(fh, "saved")
}
# Your own types join in by defining __enter__ / __exit__

# Errors. `throw` raises any value; runtime errors carry a kind and message.
try {
    print(nums[99])
} catch e {
    print(e.kind, e.message)          # IndexError | List index 99 out of range...
} finally {
    print("always runs")
}

# Your own error types extend a built-in one, and are caught by either
class PortError extends ValueError {}
def parse_port(s) {
    n = int(s)
    if not (0 < n < 65536) { throw PortError(f"{n} is out of range") }
    return n
}
try {
    parse_port("70000")
} catch e (ValueError) {
    print(e.kind, e.message)          # PortError 70000 is out of range
}

# Modules
import math
print(math.sqrt(16))
```

Operators: `+ - * / // % **` (and their `+=` compound forms), unary `-` and `~`,
bitwise `& | ^ << >>`, `== != < > <= >=`, `and or not`, `in` / `not in`,
`is` / `is not`, `a ?? b`, `a?.b`, `x |> f`, `a..b` / `a..=b`, and `a if cond else b`. Precedence matches Python. Ints widen to
floats in mixed arithmetic, `and`/`or` short-circuit, `//` and `%` follow Python's
sign rules, and integers promote to arbitrary precision rather than overflowing.
Comparisons chain — `0 <= i < len(xs)` means `0 <= i and i < len(xs)`, with `i`
evaluated once.

Integer literals accept `0xff`, `0b1010`, `0o17`, and `_` separators; floats accept
exponents (`1.5e3`, `1e-2`). `assert cond, "message"` and `del d["k"]` are statements.

Strings are written as in Python: `"..."` or `'...'`, `"""..."""` or `'''...'''`
across lines, `r"\d+"` raw (every backslash kept), and `b"..."` for bytes. They
support escapes (`\n`, `\t`, `\"`, `\'`, `\\`, and a backslash ending a line
joins it to the next) and interpolation with `f"..."`; inside a hole any
expression is allowed — `f"{d['key']}"` — and `{{`/`}}` are literal braces. A
hole takes Python's conversions and format specs — `{x!r}`, `{price:>10,.2f}`,
`{n:#x}`, `{name:{width}}` — and `format(value, spec)` is the same thing as a
function.

Closures capture by reference, so `nonlocal` (like `global`) is needed to rebind an
enclosing variable rather than shadow it.

Functions are values with their own type — `type(f)` is `"function"`, and a string
is never callable however its text reads. They are hashable, so a dispatch table
can be keyed by one. The higher-order builtins take them:

```
words = ["pear", "fig", "banana"]
print(sorted(words, key=len))          # ["fig", "pear", "banana"]
print(sorted(words, key=len, reverse=true))
words.sort(key=len)                    # in place

def double(n) { return n * 2 }
def odd(n) { return n % 2 == 1 }
def plus(a, b) { return a + b }
print(map(double, [1, 2, 3]))          # [2, 4, 6]
print(filter(odd, range(6)))           # [1, 3, 5]
print(reduce(plus, [1, 2, 3, 4]))      # 10

# A dict iterates as its keys, so `key` can look values up.
scores = {"ada": 3, "bob": 9}
def score_of(who) { return scores[who] }
print(max(scores, key=score_of))       # bob

print(any([0, 1]), all([1, 1]))
print(enumerate(["a", "b"]))           # [(0, "a"), (1, "b")]
print(zip([1, 2], ["a", "b"]))         # [(1, "a"), (2, "b")]
```

Generators are lazy sequences written with `yield`:

```
def naturals() {
    i = 0
    while true {
        yield i
        i = i + 1
    }
}

for n in naturals() {
    if n > 4 { break }
    print(n)
}

def squares(n) {
    for i in range(n) { yield i * i }
}
print(list(squares(5)))            # [0, 1, 4, 9, 16]
print(sum(squares(5)))             # 30

# `yield` is an expression, so a generator can receive values too.
def running_total() {
    total = 0
    while true { total = total + (yield total) }
}
t = running_total()
next(t)
print(send(t, 5), send(t, 3))      # 5 8
```

`map`, `filter`, `enumerate`, and `zip` are lazy, so they compose with an infinite
generator and only do work when something pulls from them. `print(map(...))` shows
`<iterator>`; wrap it in `list()` to see the elements.

`yield` needs an operand — Blaze ignores newlines, so a bare `yield` would swallow
whatever followed it; write `yield nil`.

The rest of the protocol is there too:

```blaze
def inner() { x = yield 1  return f"got {x}" }
def outer() {
    result = yield from inner()     # delegates, and binds what inner returned
    print(result)
    yield 2
}
g = outer()
print(next(g))                      # 1
print(g.send("hi"))                 # got hi / 2

def cleanly() { try { yield 1  yield 2 } finally { print("cleaning up") } }
c = cleanly()
print(next(c))                      # 1
c.close()                           # raises GeneratorExit inside, so `finally` runs

def catcher() { try { yield 1 } catch e { print("caught", e)  yield 99 } }
k = catcher()
print(next(k))                      # 1
print(k.throw("boom"))              # caught boom / 99
```

`yield from` is not sugar for `for v in inner { yield v }`: a loop cannot route a
sent value into the inner generator, nor see what it returned. `throw` is reachable
only as a method, since it is also a statement keyword.

A closure or a bound method works as well as a plain function. `map`, `filter`, `zip`,
and `enumerate` are **lazy**, so they compose with an infinite generator; `map` and
`zip` accept several iterables, and the shortest one ends the run. `reduce` is a plain
builtin, since there is no `functools` module.

Two parts of the library are **complete against CPython**, verified by diffing
against it rather than by inspection:

- **`math`** — all 61 names, to a relative error under 1e-13.
- **The methods on `str`, `list`, `dict`, and `set`** — all 47 of `str`'s, all 11
  each on `list` and `dict`, and all 17 on `set`.

```
str    capitalize casefold center count endswith expandtabs find format
       format_map index isalnum isalpha isascii isdecimal isdigit isidentifier
       islower isnumeric isprintable isspace istitle isupper join ljust lower
       lstrip maketrans partition removeprefix removesuffix replace rfind
       rindex rjust rpartition rsplit rstrip split splitlines startswith strip
       swapcase title translate upper zfill
list   append clear copy count extend index insert pop remove reverse sort
dict   clear copy fromkeys get has items keys pop popitem setdefault update
       values
set    add clear copy difference difference_update discard intersection
       intersection_update isdisjoint issubset issuperset pop remove
       symmetric_difference symmetric_difference_update union update
       (plus the operators | & - ^ and <= < >= >)
```

A few knowingly differ, and say so where they are defined: `maketrans` builds a
string-keyed table rather than CPython's ordinal one (Blaze has no character
type), `format` takes positional fields only because a builtin cannot receive
keyword arguments — use `format_map` with a dict for named ones — and `popitem`
removes the greatest key, there being no insertion order to honour.

Free functions: `print` (with `sep=`, `end=`, `flush=`), `input`, `len`, `range`,
`str`, `repr`, `format`, `int`, `float`, `bool`, `list`, `tuple`, `set`, `dict`,
`sum`, `min`, `max`, `abs`, `round`, `pow` (with a modulus), `divmod`, `sorted`,
`reversed`, `map`, `filter`, `reduce`, `any`, `all`, `enumerate`, `zip`,
`isinstance`, `issubclass`, `callable`, `hasattr`/`getattr`/`setattr`, `hash`,
`id`, `dir`, `vars`, `globals`, `open`, `read`, `write`, `close`. Every method
above is also available in this form, so `count(xs, 1)` and `xs.count(1)` are
the same function.

### Standard library

Thirty-six modules, in two kinds. **Native** ones are Rust, for anything that
touches the OS; **embedded** ones are written in Blaze and compiled into the
binary, for anything that is pure logic. Both are imported the same way and you
cannot tell them apart from a script.

| Module | What it gives you |
| --- | --- |
| `math` | complete — all 61 CPython names |
| `regex` | test, find, find_all, captures, replace, split, count, escape, named groups |
| `fs` | read/write/append, bytes, copy/move/rename/touch, walk, **glob**, temp paths, path arithmetic |
| `collections` | Deque, Counter, DefaultDict, OrderedDict, namedtuple, group_by |
| `itertools` | count, cycle, chain, islice, takewhile, accumulate, product, permutations, combinations, groupby, batched |
| `functools` | partial, cache, lru_cache, compose, pipe, complement, fixpoint |
| `datetime` | calendar arithmetic, month/year addition, strftime subset, ISO parsing, durations |
| `statistics` | mean, median, mode, variance, stdev, quantiles, correlation, linear_regression |
| `csv` | RFC 4180 parsing and writing, including quoted newlines; dict rows |
| `urllib` | quote/unquote, urlencode, parse_qs, urlparse, urljoin |
| `textwrap` | wrap, fill, shorten, indent, dedent, aligned tables |
| `argparse` | flags, options, positionals, types, choices, generated `--help` |
| `logging` | levels to stderr or a file, capture for tests |
| `crypto` | sha1/224/256/384/512, md5, HMAC, base64, hex, uuid4, random tokens |
| `thread` | spawn with arguments, join, locks, queues |
| `net` | HTTP with methods/headers/status, TCP client **and server** |
| `enum`, `io`, `copy` | named constants and bit flags; StringIO; deepcopy |
| `heapq` | a binary min-heap in a plain list: push/pop/replace, heapify, merge, nlargest/nsmallest |
| `bisect` | binary search and sorted insertion, with `lo`/`hi` bounds |
| `fractions` | exact rationals over arbitrary-precision integers; best approximation of a float |
| `operator` | the operators as functions, plus `itemgetter` |
| `string` | the ASCII character classes, `capwords` |
| `shlex` | shell-style splitting and quoting — quotes group where `split` does not |
| `pprint` | nested data across lines, broken only where it does not fit |
| `unittest` | assertions and a suite that keeps going after a failure and reports a count |
| `sys`, `time`, `random`, `json` | argv/env/exit; UTC clock; seedable RNG; parse/stringify |
| `sqlite`, `ffi`, `process`, `aio`, `tkinter` | database, C calls, subprocesses, event loop, Windows GUI |
| `lang` | Blaze's own lexer, parser, and checker: `lang.check(source)` returns every diagnostic `blaze run` would report, with editor-ready positions |

Still missing: `struct` (binary packing), `dataclasses`, and TLS for raw
sockets. `time` and `datetime` are UTC-only.

Modules written in Blaze live in [blaze/src/bl/](blaze/src/bl/) and are worth
reading if you want to see what the language looks like in anger.

Scripts receive their own arguments, so command-line tools are writable:

```python
# greet.bl — run as: blaze run greet.bl World --loud
import sys
if sys.argv.len() < 2 {
    sys.eprint("usage:", sys.argv[0], "<name> [--loud]")
    sys.exit(2)
}
name = sys.argv[1]
msg = f"Hello, {name}!"
print(msg.upper() if "--loud" in sys.argv else msg)
print(sys.getenv("HOME", "(unset)"), sys.platform, sys.cwd())
```

`sys` provides `argv`, `platform`, `version`, `getenv`, `setenv`, `environ`,
`cwd`, `exit`, and `eprint` — plus raw stdio for programs that speak a protocol
over standard streams: `read_line()` (keeps the newline, and returns `""` only at
end of input), `read_bytes(n)`, `write(...)` (adds no newline), and `flush()`.

```python
import process
res = process.run("cmd.exe", ["/c", "echo hi"])
print(res["exit_code"], res["stdout"])

import ffi
lib = ffi.open("kernel32.dll")
print(ffi.call(lib, "GetTickCount", [], "int"))
```

Imports resolve in this order: built-in module → the directory of the **importing
file** (`<dir>/<name>.bl`, then its `blaze_packages/`) → the current directory
(`./<name>.bl` → `./blaze_packages/<name>.bl` → `./blaze_packages/<name>/<name>.bl`)
→ each entry of the `BLAZE_PATH` environment variable (`;`-separated on Windows,
`:` elsewhere). The importing file's directory comes first, so a module's own
siblings are found whichever directory you run it from.

### async/await

`async def` makes a coroutine; `await` suspends it until whatever it is waiting
for has a value. The `aio` module is the event loop that drives them.

```python
import aio

async def fetch(name, secs) {
    await aio.sleep(secs)
    return name + " done"
}

async def main() {
    # Concurrently: this takes as long as the slowest, not the sum.
    both = await aio.gather(fetch("a", 0.2), fetch("b", 0.1))
    print(both)                       # ["a done", "b done"]

    # Or start something and collect it later.
    task = aio.spawn(fetch("c", 0.1))
    print("meanwhile...")
    print(await task)
}
aio.run(main())
```

`aio.run` drives a coroutine to completion and returns its value; `aio.sleep(0)`
yields control without waiting. A task's failure is raised at the `await` waiting
for it, so an ordinary `try`/`catch` around an `await` works.

Concurrency is cooperative and single-threaded, as it is in Python: a task runs
until it awaits, so nothing needs locking — and a task that never awaits starves
the rest. Use `thread.spawn` for another core.

`await` is only allowed inside an `async def`, and `yield` is not allowed inside
one; both are compile-time errors. There are no async generators.

### Numbers

`/` is true division, as in Python 3: `7 / 2` is `3.5` and `6 / 3` is `2.0`,
correctly rounded even for integers too large for a float to hold. `//` is
floor division and `%` takes the divisor's sign, both exactly as CPython's,
and a zero divisor raises `ZeroDivisionError` from all three. (Blaze's `/`
used to truncate on integers. The checker flags the places that change would
break — a `/` result used as an index, slice bound, or `range()` argument —
and suggests `//`.)

Integers are **arbitrary-precision**: an `i64` that overflows promotes instead of
raising, so `2 ** 1000` and a factorial of 500 are ordinary values.

```python
print(2 ** 100)                 # 1267650600228229401496703205376
print(9223372036854775807 + 1)  # 9223372036854775808
f = 1
for i in range(1, 101) { f = f * i }
print(len(str(f)))              # 158
print(type(2 ** 100))           # int
```

There is one integer type; the promotion is invisible. A value that grows past an
`i64` and comes back is indistinguishable from one that never grew, so it compares
and hashes as the same dict key.

Three things are deliberately refused rather than promoted, each with an error
saying why: `range` bounds must fit in 64 bits (that is what keeps
`range(10_000_000)` from allocating), a `**` exponent must fit in 32 bits (the
result would exhaust memory), and `math` is float-only, so it rounds — and errors
past about 1.8e308.

Floats print as Python prints them, exponent notation included: `1e+30`, `1e-07`,
`3.0`.

### Pattern matching

`match` takes a subject apart by shape. The first `case` that matches — and whose
guard holds — runs, and no other.

```python
def describe(v) {
    match v {
        case 0                  { return "zero" }
        case 1 | 2 | 3          { return "small" }
        case []                 { return "empty" }
        case [x]                { return f"one: {x}" }
        case [a, b] if a > b    { return "descending pair" }
        case [first, ...rest]   { return f"{first} then {len(rest)} more" }
        case {"kind": k}        { return f"a {k}" }
        case Point(x=0, y=0)    { return "the origin" }
        case Point(x=a, y=b)    { return f"({a}, {b})" }
        case other              { return f"something else: {other}" }
    }
}
```

A pattern is *matched*, not evaluated: `case n` binds `n`, it does not compare
against a variable called `n`. Use a guard, or a class pattern, to test against a
value you already have.

That also makes a bare capture **greedy**: `case n if n < 0` matches every
subject and then runs its guard, so putting it above the list cases would compare
a list with `0` and raise. Guard a shape you have already matched — as
`case [a, b] if a > b` does — or put the capture last. Python behaves identically
here.

Sequence patterns match a list or a tuple — a pattern is about shape — but not a
string. `...rest` may appear once, anywhere, and always binds a list. `_` matches
without binding, `p as name` binds the whole value alongside, and `|` needs every
alternative to bind the same names.

Class patterns are **keyword-only**: `Point(x=a)` rather than Python's positional
`Point(a)`, since Blaze has no `__match_args__` to define a field order. A subclass
matches its base's pattern.

`match` and `case` are keywords, so they cannot be used as variable names. A match
with no matching arm does nothing; there is no exhaustiveness checking.

## Performance

A bytecode VM, measured against CPython 3 on the programs in
[blaze/bench/](blaze/bench/) — each a `.bl`/`.py` pair whose outputs are
compared before anything is timed:

| benchmark | what it stresses | time vs CPython |
| --- | --- | --- |
| loop | module-level integer arithmetic | 1.7× |
| lists | list build, index, append | 2.6× |
| dicts | dict build and lookup | 2.8× |
| forsum | `for` over a range, bitwise ops | 3.1× |
| fib | recursive function calls | 3.2× |
| strings | string building and methods | 3.5× |
| objects | instances, fields, method calls | 4.1× |
| **geomean** | | **2.9×** |

(Lower is better; 1.0 would be CPython's speed. The geomean was 7.9× before
the current round of work.) Run them with `python3 bench/run.py` after
`cargo build --release`.

### Benchmarks (`v1.5.0`)

Measured as median wall-clock time and Peak RSS (`/usr/bin/time -v`) over **5 runs** (after 1 warm-up) using [`blaze/bench/v150_suite.py`](blaze/bench/v150_suite.py):

- **Machine:** 13th Gen Intel Core i5-13420H (12 logical CPUs), 14 GiB RAM
- **OS:** Ubuntu 26.04.1 LTS (`Linux 7.0.0-48-generic x86_64`)
- **Toolchains:** `blaze 1.5.0`, `gcc 15.2.0 (-O3)`, `rustc 1.98.1 (-O)`, `python3 3.14.4`

| Workload | Blaze Native (`# @strict` / `--target native`) | Blaze VM (`blaze run`) | C (`gcc -O3`) | Rust (`rustc -O`) | Python 3.14 |
| --- | ---: | ---: | ---: | ---: | ---: |
| **`fib(35)`** (time / RSS) | **12.31 ms** / 2.08 MB | 1,171.91 ms / 9.00 MB | 12.33 ms / 1.64 MB | 23.94 ms / 2.07 MB | 576.56 ms / 11.75 MB |
| **Sieve 1M** (time / RSS) | **4.60 ms** / 2.69 MB | 229.98 ms / 39.46 MB | 3.93 ms / 2.38 MB | 4.38 ms / 3.07 MB | 20.30 ms / 13.30 MB |
| **10k CSV + SHA-256** (`csv` + `hash`) | **219.60 ms** / 7.12 MB | 8,481.39 ms / 15.29 MB | 6.57 ms / 1.91 MB | 11.50 ms / 5.54 MB | 31.06 ms / 20.68 MB |

**Native `aio` Async HTTP Throughput (2,000 loopback requests @ concurrency 32):**

| Server | Median Throughput | Peak RSS |
| --- | ---: | ---: |
| **Blaze Native AOT `aio`** (`--target native`) | **16,876.6 req/s** | **2.55 MB** |
| **Python 3.14 `asyncio`** | 15,472.6 req/s | 20.83 MB |

*Notes:* Blaze's `# @strict` / `@strict` Native AOT emitter lowers `fib(35)`, `sieve(1M)`, and the `stdlib/hash.bl` SHA-256 block scheduler/compressor (`[u32; 64]`, `[u32; 8]`, `[]u8`) to unboxed C, cutting `10k CSV + SHA-256` from `874.30 ms` down to `219.60 ms` (**38.6× faster** than the Blaze VM, alongside substring-sliced unquoted CSV cell parsing in `stdlib/csv.bl`; remaining time vs C/Rust is dynamic `list`/`str` boxing in `csv.parse` and `format` calls across 10k rows).

## Known limitations

Blaze is early and these are real. They are being worked on in roughly this order:

- **A thrown string has no type.** `throw "text"` still works and is still
  caught by a bare `catch e`, but a typed clause cannot match it — there is
  nothing to match against. Throw `ValueError("text")` if you want it caught by
  type.
- **Both spread forms work: `f(*xs)` and `f(**d)`.** Either can go into any call,
  including constructors and methods, mixed with ordinary and keyword arguments.
  A `**d` must be written last. (`apply(f, args)` predates the syntax and still
  works.)
- **A thread sees none of the caller's state.** `thread.spawn` re-compiles the
  program in the new thread and skips the top-level statements, so pass what it
  needs as arguments. Those and queued values travel as JSON, so the receiver
  gets a copy, and a function or object cannot be sent at all.
- **No way to add a method to an existing type.** You can overload operators on your
  own classes, but not on builtins.
- **A decorator that *wraps* a method is refused.** `@property`,
  `@<name>.setter`, `@staticmethod`, and `@classmethod` all work, but `@memoize` on
  a method is a compile-time error: classes are built at compile time, so there is
  no point at which a wrapper could run. It is reported rather than ignored.
- **Some builtins take positional arguments only.** `f(x=1)` and `def f(**kw)`
  work for everything you define, and the builtins that declare parameter names
  take keywords (`sorted(xs, key=f, reverse=true)`, `print(..., end="")`,
  `min`/`max`). The rest — `len`, `xs.append`, `"...".format` — are Rust functions
  with no names to match, and refuse a keyword; `"{name}".format_map(d)` is the
  named form of `format`.
- **Parameter defaults and class fields must be constants.** Both are evaluated once
  at compile time then deep-copied per use, so a mutable one cannot accumulate.
  Anything depending on runtime state belongs in `init`.
- **No async generators**, and no `async for`/`async with`. A function is a
  generator or a coroutine, not both.
- **`math` and `range` do not accept arbitrary-precision integers.** `math` is
  float-only and `range` keeps 64-bit bounds; both say so rather than rounding.
- **`match` is not checked for exhaustiveness**, and does not warn about an
  unreachable `case`. A subject that matches nothing falls through silently.
- **Set order is sorted, not arbitrary.** Python leaves a set's iteration order
  unspecified; Blaze sorts, so output is reproducible, and `set.pop` removes the
  smallest element. Dicts keep insertion order, exactly as Python's do.
- **`blaze compile` is a subset**, and says so. The C backend covers assignment,
  `if`/`while`/`for`, `return`, `def`, arithmetic, comparison, and `print`/`len`/`range`
  — no classes, collections, try/catch, or imports. Anything outside that is reported
  with a line and column and the compile fails; it will not quietly emit a program that
  does the wrong thing. It writes a `.c` file and does not invoke a C compiler.
- **The typechecker is advisory.** It infers types strictly and reports mismatches as
  warnings, never errors, so it cannot block a working script. It now models classes
  — fields, methods, properties, and inheritance — so `obj.typo`, a wrong argument
  count, and writing to a read-only property are all reported. It also understands
  unions and optionals (`int | str`, `int?`) and narrows them: after
  `if x == nil { return }`, or inside `if x != nil { ... }`, or on the right of
  `x != nil and ...`, the value is known to be there. Still missing: generics and
  ADTs, and narrowing only reads conditions it recognises — a helper such as
  `is_present(x)` proves nothing.

## Development

```console
$ cd blaze
$ cargo build
$ cargo clippy --all-targets
$ cargo test                 # unit tests + golden-output tests
$ cargo run -- test          # runs tests/test_*.bl against the host OS
$ cargo run -- run tests/test_math.bl
```

There are two test layers:

- **`cargo test`** is the real suite. `tests/cases/*.bl` each have a committed
  `.out` file, and the harness in [`tests/golden.rs`](blaze/tests/golden.rs) compares
  stdout byte-for-byte, so a wrong *answer* fails — not just a crash. Unit tests live
  beside the code in `src/lexer.rs` and `src/vm.rs`.
- **`blaze test`** runs the seven `tests/test_*.bl` scripts, which exercise FFI and subprocesses against
  the host OS. These are not hermetic and only assert that nothing errored.

After an intentional behaviour change, regenerate the goldens and review the diff:

```console
$ BLESS=1 cargo test --test golden
```

CI ([`.github/workflows/ci.yml`](../.github/workflows/ci.yml), at the repository root) runs the build and
`cargo test` on Windows, Linux, and macOS, plus a `--no-default-features` build.

To sanity-check portability locally without a second machine:

```console
$ rustup target add x86_64-unknown-linux-gnu
$ cargo check --no-default-features --target x86_64-unknown-linux-gnu
```

Note this only works with `--no-default-features`: `rusqlite`, `ureq`'s TLS, and
`chumsky`'s stack-spilling all compile C or assembly and would need a cross
toolchain. CI on a real runner is the authoritative check.

> **Building under OneDrive:** this repository lives in a synced folder, where
> OneDrive can lock files in `target/` mid-build and cause spurious
> `failed to remove ... (os error 32)` errors. Set `CARGO_TARGET_DIR` to a path
> outside the synced folder to avoid it.

### Architecture

```
source.bl
   │
   ├─ lexer.rs        logos    → tokens (whitespace-insensitive, # comments)
   ├─ parser.rs       chumsky  → AST (ast.rs)
   ├─ typechecker.rs  (stub)
   ├─ compiler.rs              → bytecode (instructions.rs)
   └─ vm.rs                    → stack machine
                               
       codegen.rs              → C source  (`blaze compile`, subset only)
```

Other modules: `stdlib.rs` (native functions), `ffi.rs` (dynamic library loading),
`bpm.rs` (package installer), `idle.rs` (GUI editor), `fmt.rs` (`blaze fmt`).

`fmt.rs` deliberately branches off after the *lexer* rather than the parser: it
reformats the token stream, so comments survive (the parser drops them) and the
output is guaranteed to tokenize identically to the input. It normalizes spacing,
indentation, and blank lines, and leaves the author's line breaks alone — a
newline carries no meaning in Blaze, so where they go is a choice the formatter
has no basis to overrule.

## Editor support

`vscode-blaze/` contains a VS Code extension: syntax highlighting, snippets, and
the language server — diagnostics as you type, the outline, and Go to Definition.
It is not published and needs no `npm install`; see
[its README](blaze/vscode-blaze/README.md) to install it.

### Language server

`blaze lsp` runs a Language Server Protocol server written in Blaze
([`blaze/lsp/server.bl`](blaze/lsp/server.bl), compiled into the binary). It
publishes diagnostics — invalid input, syntax errors, undefined names, and type
warnings — as each document changes, answers for the outline, and for Go to
Definition. Any LSP-capable editor can start it; the VS Code extension does. [`lsp/GAPS.md`](blaze/lsp/GAPS.md) logs
every language gap building it has turned up.

### IDLE

`blaze idle [file]` opens the bundled editor (Windows only). It is deliberately
small, but it shares the front of the pipeline rather than approximating it:
highlighting runs the interpreter's own lexer, and **Format Document** runs
`blaze fmt`, so neither can disagree with the language.

| | |
| --- | --- |
| Run / Stop | `F5` / `Shift+F5`. The script runs on a worker thread, so the editor stays responsive and an infinite loop can be stopped |
| Format Document | `Shift+Alt+F` |
| Check Syntax | `Ctrl+Shift+F` — parses without running and puts the caret on the first error |
| Files | `Ctrl+N`, `Ctrl+O`, `Ctrl+S`, `Ctrl+Shift+S`; unsaved changes are confirmed before being discarded |
| View | Dark and light themes, `Ctrl+=` / `Ctrl+-` / `Ctrl+0` to zoom, `Ctrl+L` to clear output |

Output is coloured by stream — stderr stands out — and each run ends with its exit
code and elapsed time. Enter carries the previous line's indentation, adding a
level after `{`.

## License

MIT — see [LICENSE](LICENSE).
