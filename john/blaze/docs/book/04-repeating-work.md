# 4. Repeating work

## A loop is a repeated instruction

Computers are useful when the same small job must be done many times. A loop is
like a checklist that returns to the top until its stopping condition is met.
In a `while` loop, the condition is checked before each trip. In a `for` loop,
Blaze takes one item at a time from a collection or range.

`range(start, stop)` counts from `start` up to—but not including—`stop`.
`break` leaves the nearest loop. `continue` skips the rest of the current trip
and starts the next one.

```blaze
total = 0
i = 1
while i <= 3 {
    total += i
    print(f"while: i={i}, total={total}")
    i += 1
}

for n in range(1, 5) {
    if n == 2 {
        continue
    }
    if n == 4 {
        break
    }
    print(f"for: n={n}")
}
print(f"final total={total}")
```

Expected output:

```text
while: i=1, total=1
while: i=2, total=3
while: i=3, total=6
for: n=1
for: n=3
final total=6
```

Trace the `while` loop one line at a time: `i` begins at 1 and `total` at 0.
Each trip adds `i`, prints the new total, then increments `i`. Once `i` becomes
4, the condition is false and the loop ends. The `for` loop visits 1, 2, 3,
then 4; `continue` hides 2 and `break` stops before printing 4.

## Try it yourself

Print the even numbers from 2 through 8 using a `for` loop and `range`.

**Solution program:**

```blaze
for number in range(2, 10, 2) {
    print(number)
}
```

Expected output:

```text
2
4
6
8
```

The third `range` argument is the step size. Starting at 2 and adding 2 each
time reaches 8 before the exclusive stop value 10.
