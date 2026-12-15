# 13. Memory and reference counting

![Stack frames hold references to heap objects, and shared references keep an object alive.](assets/ch13-stack-heap-arc.svg)

## A workbench and a storage room

Programs need memory to keep values while they work. Imagine two places:

- The **call stack** is a workbench for active function calls. A call puts
  its parameters and local names there; when the function returns, that
  temporary workspace can be cleared.
- The **heap** is a larger storage room for values that may be shared or live
  beyond one function call, such as a list.

Blaze manages ordinary values for you. You do not call `free()` for a normal
list or string. The implementation differs by target, though, so it is
important not to assume every Blaze program has exactly the same memory
strategy.

## Names can share one object

A variable name is not the container itself. It is a reference—a way to find
the container. Assigning one list name to another creates a second reference
to the same mutable list:

```blaze
first = [2, 4]
second = first
second.append(6)

print(first)
print(second)
```

Expected output:

```text
[2, 4, 6]
[2, 4, 6]
```

`second = first` does not copy the list. Both names reach the same object.
Appending through `second` is therefore visible through `first`.

If you need an independent shallow copy, use the list's `copy()` method:

```blaze
original = [1, 2]
copy = original.copy()
copy.append(3)

print(original)
print(copy)
```

Expected output:

```text
[1, 2]
[1, 2, 3]
```

The two list containers are now separate. The append changes only `copy`.
For nested lists, `copy()` is shallow: nested objects inside may still be
shared.

## Reference counts in Native AOT

In the Native C runtime, heap values have reference counts. Creating another
reference increases the count; releasing a reference decreases it. When the
count reaches zero, the value and the values it owns can be freed. The
compiler emits the retain/release operations.

Reference counting is a form of automatic memory management (often called
ARC, automatic reference counting). It frees values promptly when nothing
references them, but it has a limitation: a cycle can keep its own counts
above zero.

For example, if a list holds a reference to itself, there is still an
incoming reference after the program drops its last outside name. A pure
reference-counting scheme cannot tell that the cycle is unreachable just by
counting references.

Do not create long-lived ownership cycles in Native AOT programs. Prefer
tree-shaped ownership—a clear owner with child values—or explicitly break
links when a cycle is no longer needed.

## The VM uses a different cycle strategy

The hosted VM stores containers with reference-counted Rust values and
periodically runs a mark-and-clear collector to break unreachable reference
cycles. It begins from values the VM can still reach, marks those values, and
clears containers that are unreachable.

The distinction matters:

| Target | Ordinary container management | Cycle note |
|---|---|---|
| Hosted VM | Rust reference-counted values plus periodic cycle collection | The collector breaks unreachable cycles |
| Native AOT | Generated C runtime with retain/release counts | A cycle can keep counts above zero |
| Freestanding RP2040 | Restricted no-hosted-heap mode | Dynamic heap containers are not available |

This book does not promise that every target uses a stop-the-world garbage
collector or that every target behaves identically. Choose the target before
making assumptions about memory.

## Mini-program: decide whether to share or copy

This program demonstrates both choices:

```blaze
shared = ["red", "blue"]
alias = shared
separate = shared.copy()

alias.append("green")
separate.append("gold")

print("Shared name:", shared)
print("Alias:", alias)
print("Separate copy:", separate)
```

Expected output:

```text
Shared name: ["red", "blue", "green"]
Alias: ["red", "blue", "green"]
Separate copy: ["red", "blue", "gold"]
```

Step by step:

1. `shared` refers to one list with two items.
2. `alias = shared` creates another name for that same list.
3. `shared.copy()` creates a second list, which `separate` names.
4. Appending through `alias` changes the shared list.
5. Appending through `separate` changes only the copied list.

This mental model is useful when an unexpected mutation appears. Ask whether
two names point to the same container before assuming one is an independent
copy.

## Common mistakes

**Assuming assignment copies a list.** `second = first` shares the list.
Use `first.copy()` when a separate shallow list is needed.

**Assuming a shallow copy duplicates everything inside.** If the list
contains other lists, both outer lists may still refer to the same inner
lists. Copy nested structures deliberately when independent nested values
are required.

**Assuming a cycle is automatically reclaimed on every target.** The VM has
cycle collection; the Native AOT reference-counted runtime can retain cycles.
Avoid cycles in native programs or break the links explicitly.

**Calling `free()` on ordinary Blaze data.** The runtime manages language
values. Manual deallocation is for low-level FFI resources, not ordinary
lists.

**Treating pointers and references as identical.** A list name is a
language-level reference. A raw pointer in low-level code is an address and
can become invalid; it needs the target-specific safety rules in Chapters 16
and 18.

## Try it yourself 1

Make a copy of a list of tools, add one tool to the copy, and show both lists.

**Solution program:**

```blaze
tools = ["hammer", "brush"]
extra_tools = tools.copy()
extra_tools.append("saw")

print(tools)
print(extra_tools)
```

Expected output:

```text
["hammer", "brush"]
["hammer", "brush", "saw"]
```

The original and copy are different list containers, so adding the saw does
not change the original.

## Try it yourself 2

Create two names for one list, mutate it through the second name, and print
the first name.

**Solution program:**

```blaze
first = [10, 20]
second = first
second.append(30)
print(first)
```

Expected output:

```text
[10, 20, 30]
```

The assignment creates an alias, not a copy. Both names refer to the list
that now contains 30.
