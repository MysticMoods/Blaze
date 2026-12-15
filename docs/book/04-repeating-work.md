# 4. Repeating work

![A while loop checks a condition and a for loop visits values until its inputs are exhausted.](assets/ch04-loop-cycle.svg)

## Why repetition matters

Computers are good at doing the same small job many times. A person might
count ten boxes by looking at each one; a program can repeat one instruction
for every item in a much longer list. A **loop** is a set of instructions that
can run more than once.

Each loop needs an ending rule. Without one, the computer may keep repeating
forever. A `while` loop asks a yes/no question before every trip. A `for` loop
visits each value from a range or collection.

## Repeat while a condition is true

This countdown starts at 3 and subtracts one each time:

```blaze
count = 3
while count > 0 {
    print(count)
    count -= 1
}
print("Go!")
```

Expected output:

```text
3
2
1
Go!
```

The loop checks `count > 0`. If true, it prints the current count, subtracts
one, then returns to the condition. When `count` reaches 0, the condition is
false and the loop ends.

Trace the changing state:

| Trip | `count` at test | Test | Printed value | `count` after subtraction |
|---:|---:|---|---:|---:|
| 1 | 3 | true | 3 | 2 |
| 2 | 2 | true | 2 | 1 |
| 3 | 1 | true | 1 | 0 |
| 4 | 0 | false | none | 0 |

The update is essential. If the loop never changes `count`, the condition
stays true and the program never reaches `"Go!"`.

## Visit a range with `for`

`range(start, stop)` produces numbers beginning at `start` and ending just
before `stop`. The stop value is **exclusive**:

```blaze
for number in range(1, 5) {
    print(number)
}
```

Expected output:

```text
1
2
3
4
```

Read this as: take each number from the range 1 up to (but not including) 5,
name that number `number`, then run the block. The loop variable changes to
the next value automatically; you do not need to increment it yourself.

`range(start, stop, step)` can skip or count backward:

```blaze
for even in range(2, 10, 2) {
    print(even)
}
```

Expected output:

```text
2
4
6
8
```

The step of 2 means "add two each time." The stop remains exclusive, so 10
does not print.

## Skip or stop a loop

`continue` skips the rest of the current trip and begins the next one.
`break` leaves the nearest loop immediately:

```blaze
for number in range(1, 7) {
    if number == 2 {
        continue
    }
    if number == 5 {
        break
    }
    print(number)
}
print("loop finished")
```

Expected output:

```text
1
3
4
loop finished
```

The loop sees 1 and prints it. At 2, `continue` jumps to the next value
without printing. It prints 3 and 4. At 5, `break` exits, so 5 and 6 are
never printed. The statement after the loop still runs.

Use these controls sparingly. A loop with a clear range or condition is easier
to understand than one with many hidden exits.

## Mini-program: total a set of lap times

Suppose a runner records four lap times in seconds. The program reports each
lap and the combined time:

```blaze
total = 0
for lap in range(1, 5) {
    seconds = lap * 60 + 5
    total += seconds
    print(f"Lap {lap}: {seconds} seconds")
}
print(f"Total: {total} seconds")
```

Expected output:

```text
Lap 1: 65 seconds
Lap 2: 125 seconds
Lap 3: 185 seconds
Lap 4: 245 seconds
Total: 620 seconds
```

Walk through the first two trips:

1. `lap` is 1. `seconds` becomes `1 * 60 + 5`, or 65.
2. `total += seconds` changes the total from 0 to 65.
3. The next trip sets `lap` to 2 and `seconds` to 125.
4. The total becomes 65 + 125, or 190.
5. The same process repeats for laps 3 and 4.
6. After the range ends, the final line prints the total of all four laps.

The `total` variable is often called an **accumulator**: it collects a running
result while the loop works.

## Choose `while` or `for`

Use `for` when the number of items or trips is known, or when you want to
visit every item in a collection. Use `while` when the program should repeat
until a condition changes, such as a countdown or a waiting condition.

For example, these two loops both print 1, 2, and 3:

```blaze
for number in range(1, 4) {
    print(number)
}

number = 1
while number < 4 {
    print(number)
    number += 1
}
```

Expected output:

```text
1
2
3
1
2
3
```

The `for` loop handles the counter automatically. The `while` loop requires
the programmer to set and update `number`. If there is a clear `range`, the
`for` form is usually shorter and less likely to get stuck.

## Common mistakes

**Expecting `range(1, 5)` to include 5.** The stop is exclusive; use
`range(1, 6)` to include 5.

**Forgetting to update a `while` condition.** A loop such as
`while count > 0 { print(count) }` never changes `count`. Add an update such
as `count -= 1`, or use a `for` loop when the number of trips is known.

**Adding one too many when indexing.** With a three-item list,
`range(0, len(items) + 1)` includes index 3, which is outside the list. Blaze
reports an `IndexError` such as `List index 3 out of range (length 3)`. Use
`range(0, len(items))`.

**Putting `continue` after the print.** Statements after `continue` do not
run on that trip. Put the skip condition before the work you intend to skip.

## Try it yourself 1

Print the even numbers from 2 through 8.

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

The range begins at 2, steps by 2, and stops before 10.

## Try it yourself 2

Count down from 5 to 1 with a `while` loop, then print `"Done"`.

**Solution program:**

```blaze
count = 5
while count > 0 {
    print(count)
    count -= 1
}
print("Done")
```

Expected output:

```text
5
4
3
2
1
Done
```

Every trip subtracts one, so the loop condition eventually becomes false.
Only after that does the final print run.
