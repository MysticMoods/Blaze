# 2. Variables and basic types

## A computer's labeled boxes

Imagine a desk with labeled boxes. A variable is a label that lets a program
refer to a value, such as a person's age or a greeting. `=` puts a value under
the label. Blaze decides the value's ordinary type from what is stored there;
you can also write a type annotation when a boundary needs to be explicit.

The basic types in this chapter are:

- `int`: whole numbers, including negative numbers.
- `float`: numbers with a fractional part.
- `str`: text inside quotes.
- `bool`: the truth values `true` and `false`.

`print()` displays values. `+`, `-`, `*`, `/`, `//`, and `%` are arithmetic
operators; `/` performs true division, while `//` gives a floor-divided result.

```blaze
name = "Mira"
visits = 3
temperature = 21.5
is_open = true

print(name)
print(visits + 2)
print(temperature * 2)
print(is_open)
print(7 / 2)
print(7 // 2)
```

Expected output:

```text
Mira
5
43.0
true
3.5
3
```

`name` stores text, `visits` stores a whole number, `temperature` stores a
decimal number, and `is_open` stores a yes/no value. Each arithmetic line reads
numbers, calculates a result, and passes it to `print`. The final two lines
show that `/` and `//` are different operations.

Use an f-string when text needs values inserted into it:

```blaze
item = "tea"
price = 2.5
count = 3
print(f"{count} cups of {item} cost {price * count:.2f}")
```

Expected output:

```text
3 cups of tea cost 7.50
```

The `f` before the opening quote marks an interpolated string. Braces evaluate
their contents, and `:.2f` displays a number with two digits after the decimal
point.

## Try it yourself

Store a distance of 12.5 and a speed of 2.0, then print the time as distance
divided by speed.

**Solution program:**

```blaze
distance: f64 = 12.5
speed: f64 = 2.0
hours = distance / speed
print(hours)
```

Expected output:

```text
6.25
```

The annotations say these values are 64-bit floating-point numbers. The
division is stored in `hours` before it is printed.
