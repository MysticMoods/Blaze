# 8. Structs, enums, and match

## Make a small model

A struct is a record with named fields, like a paper form with a box for each
fact. An enum describes a value that must be one of a named set of choices.
Pattern matching uses `match` to select an action based on a value's shape or
variant.

```blaze
struct Point {
    x: i32
    y: i32
}

enum Signal {
    Stop,
    Go,
}

def instruction(signal: Signal) -> str {
    match signal {
        case 0 {
            return "wait"
        }
        case 1 {
            return "move"
        }
    }
}

point = Point(3, 4)
print(f"Point: ({point.x}, {point.y})")
print(instruction(Signal.Go))
```

Expected output:

```text
Point: (3, 4)
move
```

`Point` defines the record shape, and `Point(3, 4)` fills its two fields.
`Signal` gives its two choices stable integer values: `Signal.Stop` is 0 and
`Signal.Go` is 1. In VM code, simple unit enums are dictionaries from variant
names to integer tags, so the `match` arms compare those numbers. The RP2040
freestanding target also supports tagged enum variants with payloads, such as
`BootStatus.Ready(code)`; see Chapter 18 for that target-specific pattern.

## Try it yourself

Add a third `Signal` variant called `Caution`, then make the function return
`"slow"` for it.

**Solution program:**

```blaze
enum Signal {
    Stop,
    Caution,
    Go,
}

def instruction(signal: Signal) -> str {
    match signal {
        case 0 {
            return "wait"
        }
        case 1 {
            return "slow"
        }
        case 2 {
            return "move"
        }
    }
}

print(instruction(Signal.Caution))
```

Expected output:

```text
slow
```

An enum variant is selected with `Signal.Caution`. Each arm returns exactly one
instruction for its choice.
