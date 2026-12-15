# 6. Lists, slices, and arrays

## A row of labeled spaces

A collection is a row of spaces that holds several related values. A Blaze
`list` can grow or shrink while a program runs. Its first position is numbered
zero, so `items[0]` means the first item. A slice such as `items[1:3]` selects
positions 1 and 2; the end position is excluded.

```blaze
scores = [8, 9, 10, 7]
scores.append(11)
print(scores)
print(scores[1:3])

strong = [score * 2 for score in scores if score >= 9]
print(strong)
```

Expected output:

```text
[8, 9, 10, 7, 11]
[9, 10]
[18, 20, 22]
```

`append` adds one value at the end. The slice takes the second and third
elements. The comprehension reads each `score`, keeps only scores at least 9,
and doubles the ones it keeps.

An array type such as `[i64; 3]` describes exactly three signed 64-bit values.
A typed slice such as `[]i64` is a window onto typed values: like a view through
a frame, it carries an address and a length rather than owning a growable list.
This is different from the `items[1:3]` expression above, which selects a
portion of a runtime sequence. These types are useful in strict and
freestanding code.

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

`[i64; 3]` says three signed 64-bit integers. The function reads each position
and returns their sum. Unlike the first example, this typed program is checked
with strict rules before it is accepted.

Here a function accepts a typed slice and sums its three values:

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

The annotation says the function receives a slice of signed 64-bit integers.
The typed `values` binding gives it three items, and the function reads their
positions. Native AOT builds and executes this example.

## Try it yourself

Keep the temperatures at 12, 15, and 18, then print the first and last values.

**Solution program:**

```blaze
temperatures = [12, 15, 18]
print(temperatures[0])
print(temperatures[-1])
```

Expected output:

```text
12
18
```

The index `-1` means the last item. The solution uses a growable list because
its size is not part of this exercise's type.
