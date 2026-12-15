# 3. Making decisions

![An if and elif decision tree chooses a matching path or falls back to else.](assets/ch03-decision-tree.svg)

## A program can follow different paths

A decision is like a signpost. It reads a condition and chooses which road to
take. In Blaze, a condition normally produces a boolean: `true` or `false`.
Comparisons make these answers:

| Operator | Question | Example |
|---|---|---|
| `==` | Are the values equal? | `score == 10` |
| `!=` | Are they different? | `name != "Ada"` |
| `<` | Is the left value smaller? | `age < 18` |
| `<=` | Is it smaller or equal? | `amount <= 20` |
| `>` | Is it larger? | `temperature > 25` |
| `>=` | Is it larger or equal? | `count >= 1` |

The equals sign `=` stores a value. The double equals `==` asks a question.
They look similar, but they do different jobs.

## Combine yes/no facts

Logical operators combine conditions:

- `and` is true only when both sides are true.
- `or` is true when at least one side is true.
- `not` reverses a boolean: `not true` is `false`.

Imagine deciding whether to water a plant. It should be watered when the soil
is dry **and** the gardener is home. It can wait if it is raining **or** the
soil is already wet. `and` and `or` join complete conditions, just as a spoken
sentence joins complete ideas.

```blaze
print(true and true)
print(true and false)
print(false or true)
print(not false)
```

Expected output:

```text
true
false
true
true
```

Evaluate each line left to right at the logical level. Both operands of the
first `and` are true, so the result is true. The second has a false operand.
The `or` has a true operand, and `not` flips false into true.

Blaze evaluates `and` and `or` from left to right, and they short-circuit. If
the left side already decides the answer, Blaze does not evaluate the right
side. This is useful when the second test is only safe after the first one:

```blaze
items = [5, 8]
has_items = len(items) > 0
first_is_large = has_items and items[0] > 6
print(first_is_large)
```

Expected output:

```text
false
```

`has_items` is true, so Blaze safely checks `items[0] > 6`. The first item is
5, so the answer is false. If the list were empty, the left side would be
false and the indexing expression on the right would not run.

## Choose with `if`, `elif`, and `else`

Use braces to mark the instructions for each path:

```blaze
temperature = 28
if temperature > 25 {
    print("hot")
} else {
    print("not hot")
}
```

Expected output:

```text
hot
```

The condition is checked once. If it is true, the first block runs; otherwise
the `else` block runs. The indentation is for people. The opening and closing
braces tell Blaze where each block starts and ends.

Use `elif` to check another condition after the first one is false:

```blaze
temperature = 12
if temperature < 0 {
    print("freezing")
} elif temperature < 20 {
    print("cool")
} else {
    print("warm")
}
```

Expected output:

```text
cool
```

Blaze tests the conditions in order. It finds that 12 is not below 0, then
finds that 12 is below 20, and runs that block. It skips the final `else`
because one earlier branch already ran.

## Mini-program: decide how to care for a garden

The program below uses two facts to choose a simple action:

```blaze
soil_is_dry = true
is_raining = false
temperature = 22

if not soil_is_dry {
    print("Check again tomorrow.")
} elif is_raining {
    print("Let the rain water the garden.")
} elif temperature > 30 {
    print("Water early in the morning.")
} else {
    print("Water the garden today.")
}
```

Expected output:

```text
Water the garden today.
```

Trace the conditions:

1. `not soil_is_dry` is false because `soil_is_dry` is true.
2. `is_raining` is false.
3. `temperature > 30` is false because 22 is not above 30.
4. None of those earlier blocks runs, so the final `else` prints the action.

Changing the input names changes the path. Set `is_raining = true`, run the
program again, and the second branch runs. The program still follows the
conditions in their written order.

## Make conditions readable

Long conditions can be hard to scan. Store a meaningful result in a name:

```blaze
age = 16
has_permission = true
can_enter = age >= 16 and has_permission

if can_enter {
    print("Welcome")
} else {
    print("Ask an adult for permission")
}
```

Expected output:

```text
Welcome
```

`can_enter` names the combined decision. The condition `age >= 16` is true,
and `has_permission` is true, so their `and` result is true.

When two conditions need to be evaluated together with another operator, use
parentheses to show the intended grouping. Parentheses are not decoration:
they make the order visible to both the reader and Blaze.

## Common mistakes

**Using `=` instead of `==`.** `score = 10` stores 10 in `score`; it does not
ask a question. Write `score == 10` in a condition when you want to compare.

**Writing `&&` or `||`.** Blaze uses the words `and` and `or`. The symbols
`&` and `|` are bitwise/set operators, so a condition such as
`true && false` can produce a confusing type warning and then a runtime
message like `Bitwise operations require integers`. Replace `&&` with `and`.

**Putting the `else` before the last `elif`.** The `else` is the final path,
so no `elif` can follow it. Put all specific conditions first.

**Forgetting a closing brace.** Each opening `{` must have a matching `}`.
Use indentation to help count them, but remember that indentation itself does
not close a block.

## Try it yourself 1

A purchase receives a discount when its value is at least 50. Otherwise, it
gets the regular price.

**Solution program:**

```blaze
purchase = 42
if purchase >= 50 {
    print("discount")
} else {
    print("regular")
}
```

Expected output:

```text
regular
```

The `>=` comparison includes 50. Change `purchase` to 50 and run the program
again to see the other branch.

## Try it yourself 2

Print `"ready"` only when a person has both a ticket and a reservation.

**Solution program:**

```blaze
has_ticket = true
has_reservation = false

if has_ticket and has_reservation {
    print("ready")
} else {
    print("check the ticket and reservation")
}
```

Expected output:

```text
check the ticket and reservation
```

`and` needs both inputs to be true. Here the reservation is false, so Blaze
chooses the `else` path.
