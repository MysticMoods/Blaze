import math
def fact(n):
    return 1 if n <= 1 else n * fact(n - 1)
def fib(n):
    a, b = 0, 1
    for _ in range(n): a, b = b, a + b
    return a
def is_prime(n):
    if n < 2: return False
    i = 2
    while i * i <= n:
        if n % i == 0: return False
        i += 1
    return True
def gcd(a, b):
    while b != 0: a, b = b, a % b
    return a
def quicksort(xs):
    if len(xs) <= 1: return xs
    p = xs[len(xs) // 2]
    return quicksort([x for x in xs if x < p]) + [x for x in xs if x == p] + quicksort([x for x in xs if x > p])
def merge_sort(xs):
    if len(xs) <= 1: return xs
    mid = len(xs) // 2
    l = merge_sort(xs[:mid]); r = merge_sort(xs[mid:])
    out = []; i = j = 0
    while i < len(l) and j < len(r):
        if l[i] <= r[j]: out.append(l[i]); i += 1
        else: out.append(r[j]); j += 1
    return out + l[i:] + r[j:]
def bsearch(xs, t):
    lo, hi = 0, len(xs) - 1
    while lo <= hi:
        m = (lo + hi) // 2
        if xs[m] == t: return m
        if xs[m] < t: lo = m + 1
        else: hi = m - 1
    return -1
def matmul(a, b):
    return [[sum(a[i][t] * b[t][j] for t in range(len(b))) for j in range(len(b[0]))] for i in range(len(a))]
print(fact(30)); print(fact(100))
print([fib(i) for i in range(15)], fib(200))
print([p for p in range(100) if is_prime(p)])
print(gcd(1071, 462), gcd(2 ** 64, 2 ** 40 * 3))
data = [5, 3, 9, -1, 0, 3, 22, 7, -8, 14]
print(quicksort(data), merge_sort(data), sorted(data, reverse=True))
s = sorted(data)
print(bsearch(s, 7), bsearch(s, 100))
print(matmul([[1, 2], [3, 4]], [[5, 6], [7, 8]]))
print(math.sqrt(2), math.pi, math.factorial(20), math.gcd(12, 18), math.isclose(0.1 + 0.2, 0.3))
print(math.floor(-2.5), math.ceil(-2.5), math.log(1000, 10), math.sin(math.pi / 6))
print(divmod(-17, 5), pow(3, 200, 7), 10 ** 20 // 3, (2 ** 70) % 1000007)
print(1e308 * 10, -1e308 * 10, float("nan") == float("nan"))
print(0.1 * 3, 1 / 7, 2 / 3 * 3, 123456789.123456789)
print(7 & 3, 7 | 8, 7 ^ 2, ~5, 1 << 70, -1 >> 3)
