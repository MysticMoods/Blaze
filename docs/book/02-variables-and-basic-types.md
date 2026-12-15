# 2. Variables and basic types

![Variables are labels associated with integer, float, text, and boolean values.](assets/ch02-variables-boxes.svg)

## Give information a name

A computer needs a way to remember facts while a program runs. A **variable**
is a name for a value, like a labeled box on a desk. If the box is labeled
`visits`, the program can ask for its value later without writing the number
again.

In Blaze, `=` stores the value on its right under the name on its left:

```blaze
visits = 3
print(visits)
```

Expected output:

```text
3
```

The first line creates or updates the name `visits`. The second line looks up
that name and sends its value to `print`. The equals sign here means
"associate this name with this value"; it is not a question asking whether
two values are equal.

## Four useful value kinds

The kind of a value is its **type**. A type tells the computer what operations
make sense for that value:

- `int` is a whole number, such as `0`, `-8`, or `240`.
- `float` is a number that can have a fractional part, such as `2.5`.
- `str` is text surrounded by matching single or double quotes.
- `bool` is one of the two answers `true` and `false`.

Think of these like different kinds of things in labeled boxes. A number box
can be added to another number box. A text box can be joined to another text
box. The computer does not silently treat every kind as every other kind.

`print(value)` displays a value. It is useful while learning because you can
see what a calculation produced:

```blaze
name = "Mira"
visits = 3
temperature = 21.5
is_open = true

print(name)
print(visits)
print(temperature)
print(is_open)
```

Expected output:

```text
Mira
3
21.5
true
```

Read each assignment first, then the four print instructions. The names are
not special words: `name`, `visits`, `temperature`, and `is_open` are chosen
by the programmer. The values determine their ordinary runtime types.

## Convert between types deliberately

Sometimes text contains a number, or a number needs to be included in a
sentence. Conversion functions ask Blaze to make that change:

- `int(value)` converts suitable input to a whole-number value.
- `float(value)` converts suitable input to a decimal-number value.
- `str(value)` makes text from a value.

For example:

```blaze
whole = int("42")
decimal = float("3.5")
label = str(whole)

print(whole + 1)
print(decimal + 0.5)
print("The answer is " + label)
```

Expected output:

```text
43
4.0
The answer is 42
```

The quoted `"42"` starts as text, and `int` converts it before addition.
`float` converts `"3.5"` so it can be added to `0.5`. `str` converts the
whole number back into text so the two strings can be joined.

Not every conversion is possible. `int("forty")` has no numeric answer, so it
raises a runtime error. Do the conversion near the place where untrusted text
enters a program, and handle conversion errors when the program needs to
continue.

## Arithmetic and the order of work

Blaze provides the ordinary arithmetic operators:

| Operator | Meaning | Example |
|---|---|---|
| `+` | add numbers or join strings | `2 + 3` |
| `-` | subtract | `7 - 2` |
| `*` | multiply | `4 * 3` |
| `/` | true division | `7 / 2` gives `3.5` |
| `//` | floor division | `7 // 2` gives `3` |
| `%` | remainder after division | `7 % 2` gives `1` |

When an expression contains more than one operation, Blaze follows operator
precedence, just as a calculator does. Multiplication and division happen
before addition and subtraction. Parentheses ask Blaze to evaluate a group
first:

```blaze
print(2 + 3 * 4)
print((2 + 3) * 4)
print(17 % 5)
```

Expected output:

```text
14
20
2
```

For the first line, calculate `3 * 4` to get 12, then add 2. For the second,
calculate `2 + 3` inside parentheses first, then multiply 5 by 4. The
remainder of 17 divided by 5 is 2 because `5 * 3` is 15, with 2 left over.

For negative values, `//` rounds down toward the next lower integer; do not
assume it simply drops the decimal digits. If you need a whole-number
conversion rather than floor division, use `int(...)` and test the behavior
you need.

## Mini-program: a small order total

This order receipt uses names so that each part of the calculation can be
checked:

```blaze
item = "tea"
price = 2.5
quantity = 4
subtotal = price * quantity
tax = subtotal * 0.1
total = subtotal + tax

print("Item:", item)
print("Quantity:", quantity)
print("Subtotal:", subtotal)
print("Tax:", tax)
print("Total:", total)
print("Receipt number:", str(100 + quantity))
```

Expected output:

```text
Item: tea
Quantity: 4
Subtotal: 10.0
Tax: 1.0
Total: 11.0
Receipt number: 104
```

Trace it in order:

1. The first three names store the product, its price, and how many were
   bought.
2. `subtotal` multiplies 2.5 by 4, producing 10.0.
3. `tax` takes ten percent of the subtotal, producing 1.0.
4. `total` adds subtotal and tax, producing 11.0.
5. The print statements display each saved result.
6. The final line computes 100 plus 4, then converts that number to text.

`print` accepts several values and places a space between them. For sentences
with values inserted at a chosen location, Blaze also supports f-strings:

```blaze
item = "tea"
quantity = 4
price = 2.5
print(f"{quantity} cups of {item} cost {price * quantity:.2f}")
```

Expected output:

```text
4 cups of tea cost 10.00
```

The `f` marks the text as an f-string. Braces evaluate their contents; the
format code `:.2f` displays exactly two digits after the decimal point. It
changes the displayed text, not the value stored in `price`.

## Common mistakes

**Adding text and a number directly.** `"age: " + 12` produces a type
warning and then a runtime `TypeError` because `+` cannot join a string and
an integer. Convert the number first: `"age: " + str(12)`.

**Converting words into a number.** `float("two")` raises:

```text
TypeError: Cannot convert "two" to float
```

Use numeric text such as `float("2.0")`, or catch the error if the text comes
from a person.

**Dividing by zero.** `4 / 0` raises `ZeroDivisionError: Division by zero`.
Check that the divisor is not zero before dividing, or catch that specific
error when zero is a possible input.

**Using `=` to compare.** An assignment such as `answer = 42` stores a value.
The comparison operator is `==`; it asks whether two values are equal.

## Try it yourself 1

Store a distance of 12.5 and a speed of 2.0. Print how many hours the trip
takes.

**Solution program:**

```blaze
distance = 12.5
speed = 2.0
hours = distance / speed
print(hours)
```

Expected output:

```text
6.25
```

Both inputs are `float` values because they contain decimal points. The
division result is saved in `hours` before it is printed.

## Try it yourself 2

Convert the text `"18"` to a number, add 4, then print a sentence containing
the result.

**Solution program:**

```blaze
text = "18"
number = int(text)
answer = number + 4
print("The answer is " + str(answer))
```

Expected output:

```text
The answer is 22
```

`int` changes the digit text into a whole number. Addition happens on the
numeric value. `str` changes the result back to text so it can be joined to
the sentence.
