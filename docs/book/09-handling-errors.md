# 9. Handling errors

## A failure is information

A program can meet a situation it cannot complete normally: a divisor may be
zero, text may not represent a number, or a requested file may be missing.
An **error** is a signal that normal work cannot continue as requested.

Think of an error like a warning light on a dashboard. Ignoring the light
does not repair the problem. A good program either handles the case it
understands or lets the error reach the person who can fix it.

Blaze uses `try` to mark work that may fail, `catch` to handle an error, and
`finally` to run cleanup after either success or failure. `throw` deliberately
raises an error or another value.

## Catch a specific error

Divide-by-zero is a predictable failure, so the program can catch that
specific error kind:

```blaze
def divide(top: int, bottom: int) -> int {
    try {
        return top // bottom
    } catch e (ZeroDivisionError) {
        print("Problem:", str(e))
        return 0
    }
}

print(divide(12, 3))
print(divide(12, 0))
```

Expected output:

```text
4
Problem: Division by zero
0
```

The first call completes inside `try` and returns 4. The second call fails
when the divisor is zero. Its error has kind `ZeroDivisionError`, so the
matching catch block runs and returns the fallback value 0. `str(e)` turns
the caught error into printable text; here it contains the message without
the error-kind prefix.

The variable `e` is the caught value. In a typed catch,
`catch e (ZeroDivisionError)` handles that kind and errors in its hierarchy.
It does not handle every unrelated error.

## Catch all thrown values

A catch without a type handles any thrown value. This is useful when the
program deliberately throws a simple string:

```blaze
try {
    throw "the door is closed"
} catch e {
    print("Could not continue:", str(e))
}
```

Expected output:

```text
Could not continue: the door is closed
```

`throw` leaves the normal path and transfers control to the catch. The catch
stores the thrown string in `e`. `str(e)` makes the value printable.

Use a catch-all only when you can make a sensible decision for every possible
failure. A broad catch that prints "success" after an unrelated bug hides
useful information.

## Always perform cleanup with `finally`

`finally` runs after the `try` block whether it completes normally or an
error is caught:

```blaze
def divide(top: int, bottom: int) -> int {
    try {
        return top // bottom
    } catch e (ZeroDivisionError) {
        print("Problem:", str(e))
        return 0
    } finally {
        print("Finished the division attempt.")
    }
}

print("Answer:", divide(12, 3))
print("Fallback:", divide(12, 0))
```

Expected output:

```text
Finished the division attempt.
Answer: 4
Problem: Division by zero
Finished the division attempt.
Fallback: 0
```

For the first call, the function decides to return 4; `finally` prints before
the function actually returns to the caller. For the second call, the catch
prints the error and returns 0; `finally` prints on that path as well.

Use `finally` for cleanup that must happen on either path. For example, a
program might release a resource or print a completion message. Do not put
the only copy of an important result in `finally`: its main purpose is
cleanup, not choosing which error to hide.

## Mini-program: protect a small withdrawal

This example checks the requested amount and reports a declined transaction:

```blaze
def withdraw(balance: int, amount: int) -> int {
    if amount < 0 {
        throw ValueError("amount cannot be negative")
    }
    if amount > balance {
        throw ValueError("not enough money")
    }
    return balance - amount
}

try {
    remaining = withdraw(20, 25)
    print("Remaining:", remaining)
} catch e (ValueError) {
    print("Transaction declined:", str(e))
} finally {
    print("Transaction checked.")
}
```

Expected output:

```text
Transaction declined: not enough money
Transaction checked.
```

Trace the program:

1. `withdraw(20, 25)` compares the requested amount with the balance.
2. Since 25 is greater than 20, it throws a `ValueError`.
3. The assignment to `remaining` does not complete.
4. The matching catch reports the message.
5. The finally block always prints its cleanup line.

For this example the `ValueError` is a real error kind, so a typed catch is
more precise than a catch-all. The checks happen before the subtraction,
which prevents a negative balance from being produced.

## Multiple catch clauses

When a `try` can fail in several known ways, use one clause for each kind.
Put a catch-all last if one is needed:

```blaze
def show_item(items, index: int) {
    try {
        print(items[index])
    } catch e (IndexError) {
        print("That position does not exist.")
    } catch e (TypeError) {
        print("The position must be a whole number.")
    } finally {
        print("Lookup finished.")
    }
}

show_item(["map", "compass"], 4)
```

Expected output:

```text
That position does not exist.
Lookup finished.
```

The `IndexError` catch matches the problem from index 4. The `TypeError`
clause does not run. `finally` then runs once after the matching catch.

## Common mistakes

**Catching the wrong kind.** `catch e (ValueError)` does not catch
`ZeroDivisionError`. Choose the error kind that the operation actually
raises, or use a catch-all only if all failures have a safe shared response.

**Printing the error object without converting it.** Use `str(e)` when you
want a readable message. For an error object, the text is typically its
message; a thrown string stays that string.

**Assuming `finally` runs only after errors.** It runs after both success and
failure. Keep the cleanup behavior safe to run on both paths.

**Treating a warning as an exception.** Typechecker warnings do not stop the
program. A runtime error does. Read whether Blaze printed a `warning` or a
`Runtime Error` before deciding which one a catch can handle.

**Catching everything and continuing blindly.** A catch-all can hide a
programming mistake. Prefer a typed catch and a meaningful fallback.

## Try it yourself 1

Divide 15 by 3. If the divisor is zero, print a friendly message; always print
`"finished"` after the attempt.

**Solution program:**

```blaze
try {
    print(15 // 3)
} catch e (ZeroDivisionError) {
    print("Cannot divide by zero.")
} finally {
    print("finished")
}
```

Expected output:

```text
5
finished
```

The division succeeds, so the catch is skipped. `finally` still runs after
the result is printed.

## Try it yourself 2

Throw a message when a temperature is below zero and catch it.

**Solution program:**

```blaze
temperature = -3
try {
    if temperature < 0 {
        throw "temperature is below freezing"
    }
    print("Temperature is safe.")
} catch e {
    print("Check:", str(e))
}
```

Expected output:

```text
Check: temperature is below freezing
```

The condition is true, so `throw` skips the normal print and enters the
catch. The caught string is converted to text for the message.
