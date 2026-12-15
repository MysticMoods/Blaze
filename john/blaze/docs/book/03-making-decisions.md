# 3. Making decisions

## A signpost in the program

A decision is like a signpost: inspect a condition, then follow one path or
another. Comparisons such as `==`, `!=`, `<`, `<=`, `>`, and `>=` produce a
boolean. Combine booleans with `and`, `or`, and `not`.

Blaze writes each branch with braces. The braces—not the indentation—mark the
statements belonging to the branch.

```blaze
temperature = 28
has_water = true

if temperature > 25 and has_water {
    print("Water the garden.")
} else {
    print("The garden can wait.")
}

if temperature < 0 {
    print("Freezing")
} elif temperature < 20 {
    print("Cool")
} else {
    print("Warm")
}
```

Expected output:

```text
Water the garden.
Warm
```

The first condition requires both facts to be true. The second decision tests
the temperature in order: below zero, below twenty, or everything else. Only
the first matching branch runs.

## Try it yourself

Print `discount` when a purchase is at least 50; otherwise print `regular`.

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

Change `purchase` to `50` to follow the other branch. The comparison includes
50 because the operator is `>=`.
