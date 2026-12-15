# 5. Functions

## Name a reusable recipe

A **function** is a named group of instructions. It is like a small machine:
you provide inputs, it performs its steps, and it may hand back an answer.
Functions let you give a useful name to work you need more than once.

Define a function with `def`, followed by its name, parentheses, and a block.
The names inside the parentheses are **parameters**—labels for the input
values. Call the function by writing its name and giving it values:

```blaze
def double(number) {
    return number * 2
}

answer = double(6)
print(answer)
```

Expected output:

```text
12
```

The definition describes the machine but does not run its body yet. The call
`double(6)` starts the body with `number` set to 6. `return` sends 12 back to
the caller, where the assignment stores it in `answer`.

## `print` is not `return`

`print` displays something for a person. `return` hands a value back to the
part of the program that called the function. They are different actions:

```blaze
def print_square(number) {
    print(number * number)
}

def square(number) {
    return number * number
}

print_square(3)
result = square(3)
print("Saved result:", result)
```

Expected output:

```text
9
Saved result: 9
```

`print_square` displays a value but does not return it. `square` returns its
calculation; the caller saves it in `result` and prints it later. If a
function reaches the end without `return`, it returns `nil`.

## Parameters, results, and annotations

Annotations can document what kind of value a function expects and returns.
They are especially important for strict and native-target code. Ordinary VM
programs can often begin without them:

```blaze
def rectangle_area(width: int, height: int) -> int {
    return width * height
}

print(rectangle_area(4, 3))
```

Expected output:

```text
12
```

The annotation `width: int` says the parameter should be a whole number. The
arrow `-> int` documents that the function returns a whole number. A type
annotation is a promise about values, not a command that prints anything.

Functions can receive more than one parameter:

```blaze
def describe(name: str, score: int) -> str {
    return f"{name} scored {score}"
}

print(describe("Ravi", 9))
```

Expected output:

```text
Ravi scored 9
```

The first argument fills `name`; the second fills `score`. The function
builds and returns a string using both values.

## Local names and module names

A name created inside a function is **local** to that function call. It is
like a note on that machine's workbench: it is not automatically visible
outside the function.

```blaze
def make_label() {
    label = "packed"
    return label
}

result = make_label()
print(result)
```

Expected output:

```text
packed
```

`label` exists while `make_label` runs. The function returns its value, so the
caller can keep it under the name `result`.

To change a module-level name from inside a function, declare it with `global`:

```blaze
visits = 0

def record_visit() {
    global visits
    visits += 1
}

record_visit()
record_visit()
print(visits)
```

Expected output:

```text
2
```

The declaration tells Blaze that `visits` means the name at the top level.
Without `global visits`, an assignment inside the function would create or
update a local name instead.

## Recursion: a function calling itself

**Recursion** happens when a function calls itself to solve a smaller version
of a problem. It is like opening a set of nested boxes: each box must get
smaller until the final box is simple enough to answer directly.

Every recursive function needs a **base case**, the condition where it stops
calling itself:

```blaze
def factorial(number: int) -> int {
    if number <= 1 {
        return 1
    }
    return number * factorial(number - 1)
}

print(factorial(4))
```

Expected output:

```text
24
```

Trace `factorial(4)`:

1. 4 is greater than 1, so compute `4 * factorial(3)`.
2. 3 is greater than 1, so compute `3 * factorial(2)`.
3. 2 is greater than 1, so compute `2 * factorial(1)`.
4. 1 reaches the base case and returns 1.
5. The waiting calls multiply back outward: 2, then 6, then 24.

Recursion is powerful, but each call uses memory for its parameters and local
work. For a very long sequence, a loop may use less memory and be easier to
trace.

## Mini-program: calculate a simple invoice

This program separates the three calculations into named functions:

```blaze
def subtotal(price: float, quantity: int) -> float {
    return price * quantity
}

def tax_for(amount: float) -> float {
    return amount * 0.1
}

def invoice_total(price: float, quantity: int) -> float {
    before_tax = subtotal(price, quantity)
    return before_tax + tax_for(before_tax)
}

amount = invoice_total(2.5, 4)
print("Invoice total:", amount)
```

Expected output:

```text
Invoice total: 11.0
```

The main work is easy to read because the function names explain each step:

1. `invoice_total(2.5, 4)` calls `subtotal` and saves 10.0.
2. It passes 10.0 to `tax_for`, which returns 1.0.
3. It adds 10.0 and 1.0, then returns 11.0.
4. The top-level code prints the returned amount.

When a function performs one clearly named job, you can test it and reuse it
without copying its instructions.

## Common mistakes

**Forgetting an argument.** If `greet(name)` is called as `greet()`, Blaze
reports a runtime error such as `TypeError: Missing argument name to greet`.
Supply the required value: `greet("Mina")`.

**Expecting a local name outside its function.** If `inside` is assigned only
inside `sample`, then `print(inside)` after `sample()` raises
`NameError: Var inside not found`. Return the value or intentionally use a
module-level name.

**Printing when the caller needs a result.** A caller cannot add the output
of `print`. Use `return calculation` in the function, then call `print` at
the point where you want the human-readable output.

**Writing recursion without a base case.** A function that calls itself
without ever reaching a stopping condition keeps making calls until the
runtime limit or stack is exhausted. Check that each call moves closer to
the base case.

## Try it yourself 1

Write a function that converts minutes to seconds and call it with 4.

**Solution program:**

```blaze
def seconds(minutes: int) -> int {
    return minutes * 60
}

print(seconds(4))
```

Expected output:

```text
240
```

The call supplies 4 as `minutes`. The function multiplies it by 60 and
returns the result.

## Try it yourself 2

Write a function that returns the larger of two whole numbers.

**Solution program:**

```blaze
def larger(left: int, right: int) -> int {
    if left > right {
        return left
    }
    return right
}

print(larger(7, 11))
```

Expected output:

```text
11
```

If `left` is larger, the function returns it immediately. Otherwise the final
return sends back `right`.
