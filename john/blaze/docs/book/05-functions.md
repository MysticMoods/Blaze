# 5. Functions

## A reusable little machine

A function is a named recipe. It accepts inputs called parameters, performs
steps, and can send one result back with `return`. A function helps split a
large job into smaller pieces that can be named and reused.

```blaze
def factorial(n: int) -> int {
    if n <= 1 {
        return 1
    }
    return n * factorial(n - 1)
}

def describe(name: str, score: int) -> str {
    return f"{name} scored {score}"
}

print(factorial(5))
print(describe("Ravi", 9))
```

Expected output:

```text
120
Ravi scored 9
```

`factorial` handles the smallest cases first; this is its stopping rule. For
larger `n`, it multiplies `n` by a smaller factorial. This is recursion: the
function calls itself, and each call must get closer to its stopping case.
`describe` receives two named inputs and returns a string. The `->` annotation
documents the result type.

Names created inside a function are local to that function. To change a
module-level name from inside a function, declare it with `global`:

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

The `global` declaration tells Blaze that `visits` refers to the outer binding,
not a new local box.

## Try it yourself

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

The function receives 4, multiplies it by 60, and returns the result to
`print`.
