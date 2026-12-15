# 8. Structs, enums, and match

## Give related facts a shape

A **struct** is a record with named fields, like a paper form with a labeled
box for each fact. It is useful when several values describe one thing. A
point on a map, for example, has an `x` coordinate and a `y` coordinate:

```blaze
struct Point {
    x: i32
    y: i32
}

point = Point(3, 4)
print(point.x)
print(point.y)
```

Expected output:

```text
3
4
```

The struct definition names the fields and their types. `Point(3, 4)` makes
a point whose `x` is 3 and whose `y` is 4. Dot access such as `point.x`
reads the field named `x`.

Structs help readers understand what a group of values means. A bare pair
`(3, 4)` could be a point, a size, or two unrelated numbers; `Point(3, 4)`
names the record's purpose.

## Represent one choice from a small set

An **enum** describes a fixed set of named choices. It is like a sign with a
small list of possible states: a traffic signal can be stopped or moving.

```blaze
enum Signal {
    Stop,
    Go,
}

print(Signal.Stop)
print(Signal.Go)
```

Expected output:

```text
0
1
```

In the hosted VM, these simple unit enum variants are represented by integer
tags in a name-to-number table. The first variant receives 0, the next
receives 1, and so on. The expressions `Signal.Stop` and `Signal.Go` look up
those numbers. Print the value before matching it so this representation is
visible: `Signal.Stop` prints `0`.

Do not confuse an enum declaration with a dynamically constructed class.
These particular VM enum choices are integer tags. The freestanding target
also has typed tagged enums with payloads; Chapter 18 demonstrates one there.

## Choose a path with `match`

`match` compares one value against several patterns and executes the first
pattern that fits. The underscore `_` is a wildcard: it matches anything not
matched earlier and does not create a variable.

```blaze
def signal_message(signal: int) -> str {
    match signal {
        case 0 {
            return "wait"
        }
        case 1 {
            return "move"
        }
        case _ {
            return "unknown signal"
        }
    }
}

print(signal_message(0))
print(signal_message(1))
print(signal_message(8))
```

Expected output:

```text
wait
move
unknown signal
```

Read each arm as "if the value matches this pattern, run this block." The
first call matches `case 0`. The second matches `case 1`. The last call does
not match either number, so it reaches `case _`. The wildcard acts as a
default branch.

Enums and `match` work together like this in VM code:

```blaze
enum Signal {
    Stop,
    Go,
}

print(Signal.Stop)
match Signal.Stop {
    case 0 {
        print("Stop before crossing.")
    }
    case 1 {
        print("Cross when clear.")
    }
    case _ {
        print("Unknown signal.")
    }
}
```

Expected output:

```text
0
Stop before crossing.
```

The first output confirms `Signal.Stop` has tag 0. The match then compares
that number with its cases and runs the first arm. The default arm protects
the program if a future value is added or an unexpected tag is received.

## Mini-program: a point and a signal

This program models a location with a struct and a state with an enum:

```blaze
struct Point {
    x: i32
    y: i32
}

enum Signal {
    Stop,
    Go,
}

def instruction(signal) -> str {
    match signal {
        case 0 {
            return "wait"
        }
        case 1 {
            return "move"
        }
        case _ {
            return "ask for help"
        }
    }
}

corner = Point(3, 4)
print("Corner:", corner.x, corner.y)
print("Stop tag:", Signal.Stop)
print(instruction(Signal.Go))
print(instruction(99))
```

Expected output:

```text
Corner: 3 4
Stop tag: 0
move
ask for help
```

The point's coordinates stay together in one record. The enum gives stable
names to the signal values. `instruction` receives an integer tag and makes
the choice with `match`; the wildcard handles values the function does not
recognize.

Trace the final two calls: `Signal.Go` evaluates to 1, so it returns `"move"`.
The value 99 matches neither 0 nor 1, so it returns `"ask for help"`.

## More about patterns

The VM can also match literal values, lists, dictionaries, and classes using
patterns. For a beginner, the key rules are:

1. A pattern is a test or a binding, not an ordinary expression.
2. `case name` can bind a value to a name; it does not compare the value to a
   variable named `name`.
3. `_` matches a value without keeping it.
4. Cases are tested from top to bottom; put specific cases before a wildcard.

For example, `case 0` tests the literal integer zero. `case _` catches
everything that has not matched above. Advanced targets support variant
patterns such as `BootStatus.Ready(code)` when an enum variant carries data.

## Common mistakes

**Matching a VM enum as if it were a class.** In this VM representation,
`Signal.Stop` evaluates to the integer 0. Match it with `case 0`, not
`case Signal.Stop`. The enum expression names the value; the case pattern
tests the integer tag.

**Forgetting the default path.** Without `case _`, a value may match no arm.
If the code depends on handling every possible input, include a wildcard and
choose a safe response.

**Expecting `_` to save a value.** The underscore is a discard pattern. Use a
named capture when the block needs the matched value.

**Changing variant order without checking tags.** The VM assigns simple enum
tags in declaration order. Inserting a variant earlier can change the number
associated with later variants; compare by names in ordinary code when
possible, and update any numeric match cases together.

**Using a struct before defining it.** Put the `struct` definition before
code that constructs it. The fields are part of the type's shape.

## Try it yourself 1

Add a `Caution` state between `Stop` and `Go`. Print its integer tag, and use
`match` to print `"slow"` for that tag.

**Solution program:**

```blaze
enum Signal {
    Stop,
    Caution,
    Go,
}

print(Signal.Caution)
match Signal.Caution {
    case 0 {
        print("wait")
    }
    case 1 {
        print("slow")
    }
    case 2 {
        print("move")
    }
    case _ {
        print("unknown")
    }
}
```

Expected output:

```text
1
slow
```

`Caution` is the second variant, so its tag is 1. The second match arm
handles that value.

## Try it yourself 2

Make a `Point` with coordinates 6 and 2, then print its coordinates and their
sum.

**Solution program:**

```blaze
struct Point {
    x: i32
    y: i32
}

point = Point(6, 2)
print("x:", point.x)
print("y:", point.y)
print("sum:", point.x + point.y)
```

Expected output:

```text
x: 6
y: 2
sum: 8
```

The two named fields keep the coordinates together. The final expression
reads both fields and adds them.
