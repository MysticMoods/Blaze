# 13. Memory and reference counting

## Where a value lives

Think of the call stack as a small workbench: each active function has a
temporary space for its inputs and local names. The heap is a larger storage
room for values that can outlive one function call, such as a list that two
names share.

Blaze manages ordinary values for you. In the Native C runtime, heap values
have reference counts: creating another reference increases a count, and
releasing a reference decreases it. When a count reaches zero, the value and
the values it owns can be freed. The compiler emits these retain/release
operations; a normal Blaze program does not call `free()` for its own lists.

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

`second = first` makes another reference to the same mutable list, not a
separate copy. Appending through either name changes the shared object.

There is an important target distinction: the VM stores containers with
reference-counted Rust values and periodically runs a mark-and-clear collector
to break unreachable reference cycles. Native AOT emits its own reference
counted C runtime; a cycle can keep counts above zero there. Prefer tree-shaped
ownership (one clear owner, children below it) or explicitly break links in
long-lived native programs. This chapter is about managed memory, not a promise
that every target uses one identical memory strategy.

## Try it yourself

Make a separate list copy, change the copy, and show that the original stays
unchanged.

**Solution program:**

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

`copy()` creates a new list container. The append changes that new container,
not the original one.
