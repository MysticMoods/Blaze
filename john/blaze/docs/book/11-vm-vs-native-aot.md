# 11. VM versus native AOT

## Two ways to turn instructions into action

An interpreter is like a guide reading a recipe one step at a time. Blaze's
bytecode VM does this when you run `blaze run`. Ahead-of-time (AOT) compilation
is like preparing a machine-specific instruction sheet before the program
starts. Blaze's Native target lowers a supported subset to C, then calls the
system C compiler to make an executable.

```blaze
# @strict
def square(n: i64) -> i64 {
    return n * n
}

print(square(7))
```

Expected output from either execution route:

```text
49
```

Save the program as `square.bl`. Run it in the VM with `blaze run square.bl`.
Build and run the Native executable with:

```console
blaze build --target native -o square square.bl
./square
blaze inspect --target vm square.bl
blaze inspect --target native square.bl
```

`# @strict` asks the compiler to require concrete types and can let Native AOT
lower scalar functions to unboxed C operations. The VM accepts the full
language; Native AOT deliberately rejects constructs it cannot translate.
`blaze inspect` displays what the selected backend generated. A different
backend is not automatically faster for every task: measure the real program.

## Try it yourself

Build a strict function that adds two signed 64-bit values.

**Solution program:**

```blaze
# @strict
def add(a: i64, b: i64) -> i64 {
    return a + b
}

print(add(20, 22))
```

Expected output:

```text
42
```

Use the VM to run the entire program, or `blaze build --target native` to
produce a native executable. The `i64` annotations state the input and result
width.
