# 6. Lists, slices, and arrays

![A list uses zero-based indexes, negative indexes from the end, and half-open slices.](assets/ch06-list-indexes.svg)

## Keep several values together

A **list** is one value that holds an ordered group of other values. Imagine a
row of labeled spaces: each position has a number, and you can read or replace
the value at that position. A Blaze list can grow or shrink while a program
runs.

Write a list with square brackets and commas:

```blaze
scores = [8, 9, 10]
print(scores)
print(len(scores))
```

Expected output:

```text
[8, 9, 10]
3
```

The first line creates a list with three items. `len(scores)` asks how many
items it contains. The answer is 3, not the last index.

## Read and change positions

List positions, called **indexes**, start at zero:

| Index | 0 | 1 | 2 |
|---:|---|---|---|
| Value in `["red", "green", "blue"]` | `"red"` | `"green"` | `"blue"` |

Use square brackets after the list name to read or replace an item:

```blaze
colors = ["red", "green", "blue"]
print(colors[0])
colors[1] = "gold"
print(colors)
```

Expected output:

```text
red
["red", "gold", "blue"]
```

`colors[0]` reads the first item. The assignment `colors[1] = "gold"`
replaces the second item.

Negative indexes count back (`-1` last, `-2` before); slices select ranges:

```blaze
scores = [8, 9, 10, 7]
print(scores[-1])
print(scores[1:3])
```

Expected output:

```text
7
[9, 10]
```

The slice starts at index 1 and stops before index 3, so it contains indexes
1 and 2. A slice expression makes a selected sequence; it is not the same
thing as the typed `[]T` view introduced later in this chapter.

## Visit every item with `for`

Use `for item in list` to do something once for each item:

```blaze
animals = ["cat", "dog", "owl"]
for animal in animals {
    print(animal)
}
```

Expected output:

```text
cat
dog
owl
```

Blaze takes the first item and stores it in `animal`, runs the block, then
does the same for the next item. After the last item, the loop ends.
`animal` is the loop variable; choose a name that tells the reader what one
item represents.

The `in` operator asks whether a value is present in a list:

```blaze
animals = ["cat", "dog", "owl"]
print("dog" in animals)
print("fox" in animals)
```

Expected output:

```text
true
false
```

The first question has the answer `true` because `"dog"` is one of the list's
items. `"fox"` is absent, so its answer is `false`.

## Add and remove items

`append(value)` adds one item at the end. `pop()` removes and returns the last
item. `pop(index)` removes and returns the item at a chosen position:

```blaze
tasks = ["wash", "read"]
tasks.append("walk")
print(tasks)

finished = tasks.pop()
print("Finished:", finished)
print("Remaining:", tasks)

first = tasks.pop(0)
print("Also finished:", first)
print("Remaining:", tasks)
```

Expected output:

```text
["wash", "read", "walk"]
Finished: walk
Remaining: ["wash", "read"]
Also finished: wash
Remaining: ["read"]
```

`append` changes the existing list. The first `pop` removes `"walk"`, the
last item. The second `pop(0)` removes `"wash"`, the item at index zero.
Both popped values are saved in names so the program can use them afterward.

This is different from reading with an index: `tasks[0]` leaves the list
unchanged, while `tasks.pop(0)` both returns the value and removes it.

## Mini-program: a small shopping list

The program counts what is in a bag, checks for milk, and removes one item
after it is bought:

```blaze
bag = ["apples", "bread", "milk"]
print("Items in the bag:", len(bag))

for item in bag {
    print("Packed:", item)
}

if "milk" in bag {
    print("Remember to keep the milk cold.")
} else {
    print("No milk today.")
}

bought = bag.pop()
print("Used:", bought)
print("Still in the bag:", bag)
```

Expected output:

```text
Items in the bag: 3
Packed: apples
Packed: bread
Packed: milk
Remember to keep the milk cold.
Used: milk
Still in the bag: ["apples", "bread"]
```

Trace it in order:

1. `bag` starts with three strings, so `len(bag)` is 3.
2. The `for` loop prints each string without changing the list.
3. `"milk" in bag` is true, so the first `if` block runs.
4. `pop()` removes the final item and saves it in `bought`.
5. The final print shows the two values that remain.

To remove a particular item, find its index first; `pop` removes by position,
not by value.

## List comprehensions come after loops

A **list comprehension** is a compact way to make a new list by transforming
or filtering the items in another list. Learn the ordinary loop first; a
comprehension describes the same repeated work in one expression:

```blaze
scores = [8, 9, 10, 7]
strong = [score * 2 for score in scores if score >= 9]
print(strong)
```

Expected output:

```text
[18, 20]
```

Read the comprehension from its `for` clause: take each `score` from
`scores`; keep it only if it is at least 9; multiply each kept score by 2;
collect those results into a new list.

The comprehension leaves `scores` unchanged and produces a separate
`strong` list. Use a regular loop when the work needs several statements or
is easier to understand one step at a time.

## Advanced: fixed arrays and typed slices

Most beginner programs use dynamic lists. Strict and freestanding programs
can also use these lower-level sequence types:

- `[i64; 3]` is an array of exactly three signed 64-bit integers.
- `[]i64` is a typed slice: a view containing an address and a length for
  typed values. It is not a resizable list.

A slice is like looking through a window at a stretch of a row of values.
The window describes where the values are and how many there are; it is not
the same as copying part of an ordinary list with `items[1:3]`. These types
are for strict/native or freestanding code, not a replacement for beginner
lists.

This strict program uses a fixed-size array:

<!-- test: check -->
```blaze
# @strict
def sum_three(values: [i64; 3]) -> i64 {
    return values[0] + values[1] + values[2]
}

numbers: [i64; 3] = [4, 5, 6]
print(sum_three(numbers))
```

Expected output:

```text
15
```

The type states both the element type and the fixed length. The strict
checker checks the declaration and function signature before accepting the
program.

Here a function takes a typed slice instead:

<!-- test: native -->
```blaze
# @strict
def sum_slice(values: []i64) -> i64 {
    return values[0] + values[1] + values[2]
}

values: []i64 = [4, 5, 6]
print(sum_slice(values))
```

Expected output:

```text
15
```

`sum_slice` receives a view of three typed values. Native AOT builds and runs
this example. Keep the ordinary list model in mind for the rest of the
chapter; an array or slice annotation is an explicit advanced choice.

## Common mistakes

**Starting at index 1.** The first item is `items[0]`, not `items[1]`.
Remember the index row: 0, 1, 2 for three items.

**Using `len(items)` as the last index.** Length counts items; indexes start
one lower. A three-item list has length 3, but its last index is 2.

**Changing a list while iterating over it.** If the loop both walks a list
and removes items from it, later items may be skipped. Build a new list or
remove items in a separate pass.

**Popping an empty list or a missing index.** `pop()` needs an item to remove.
Check `len(items) > 0` first. An out-of-range index raises `IndexError`, such
as `List index 4 out of range (length 3)`.

**Mixing list and array annotations.** A list can change size. `[i64; 3]`
has a fixed length. Use the type that matches the operation rather than
assuming the compiler will convert one representation into the other.

## Try it yourself 1

Keep three temperatures, print their count, and print each temperature.

**Solution program:**

```blaze
temperatures = [12, 15, 18]
print("Count:", len(temperatures))
for temperature in temperatures {
    print(temperature)
}
```

Expected output:

```text
Count: 3
12
15
18
```

`len` counts the items once. The loop then visits and prints each one.

## Try it yourself 2

Make a new list containing only numbers at least 10, then print it.

**Solution program:**

```blaze
numbers = [4, 10, 13, 7, 18]
large = [number for number in numbers if number >= 10]
print(large)
```

Expected output:

```text
[10, 13, 18]
```

The `for` clause visits every number, the `if` keeps values at least 10, and
the expression before `for` copies each kept value into the new list.
