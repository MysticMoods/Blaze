# 9. Handling errors

## Plan for a problem

Programs can meet unexpected situations: a number may be zero when it is used
as a divisor, or input may not have the form we expect. An error is a signal
that normal work cannot continue as requested. `try` marks work to watch,
`catch` handles a matching error, and `finally` performs cleanup on either
success or failure. Blaze uses `throw` to raise an error; `str(e)` turns the
caught value into printable text.

```blaze
def divide(top: int, bottom: int) -> int {
    try {
        return top // bottom
    } catch e (ZeroDivisionError) {
        print("Problem: " + str(e))
        return 0
    } finally {
        print("Finished the division attempt.")
    }
}

print("answer:", divide(12, 3))
print("fallback:", divide(12, 0))
```

Expected output:

```text
Finished the division attempt.
answer: 4
Problem: Division by zero
Finished the division attempt.
fallback: 0
```

The first call returns 4, but `finally` still runs before the function returns.
The second call throws `ZeroDivisionError`; the typed catch prints its text and
chooses the fallback value 0. `finally` then runs on this path too. A bare
`catch e` catches any thrown value, including a string; a typed catch matches
named error kinds.

## Try it yourself

Raise and catch a simple message, print it, and always print `"cleanup"`.

**Solution program:**

```blaze
try {
    throw "the door is closed"
} catch e {
    print(str(e))
} finally {
    print("cleanup")
}
```

Expected output:

```text
the door is closed
cleanup
```

The untyped catch handles the thrown string. The finally block runs after the
catch body.
