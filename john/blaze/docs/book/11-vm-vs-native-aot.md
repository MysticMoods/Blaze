# 11. VM versus native AOT

## Two ways to run a recipe

An interpreter is like a guide reading a recipe one step at a time. Blaze's
bytecode virtual machine (VM) uses this approach when you run `blaze run`.
It translates the source into bytecode instructions and executes them with
the VM.

Ahead-of-time (AOT) compilation is like preparing a machine-specific
instruction sheet before work begins. Blaze's Native target lowers a
supported part of the language to C, then asks the system C compiler to
produce an executable file. You build first and run that executable later.

Both routes use the same Blaze source, but they do not support exactly the
same language features:

| Route | Command | What it does |
|---|---|---|
| VM | `blaze run program.bl` | Compiles and runs the full hosted language |
| Native AOT | `blaze build --target native program.bl` | Emits C and a native executable for a supported subset |

Native AOT is not an automatic speed guarantee. It may help for a supported
workload, but real programs need to be measured with the same inputs and
outputs.

## Run one program in the VM

This complete program has a typed function and a visible result:

<!-- test: vm -->
```blaze
# @strict
def square(number: i64) -> i64 {
    return number * number
}

print(square(7))
```

Expected output:

```text
49
```

Save it as `square.bl` and run:

```console
blaze run square.bl
```

The VM loads the program, checks its syntax, compiles bytecode, and executes
the print. The function returns 49; only the final `print` displays it.

## Build a native executable

The same source can be built ahead of time:

<!-- test: native -->
```blaze
# @strict
def square(number: i64) -> i64 {
    return number * number
}

print(square(7))
```

Expected output:

```text
49
```

From the folder containing `square.bl`, build and run it:

```console
blaze build --target native -o square square.bl
./square
```

The build command invokes the C compiler and writes an executable named
`square`. The second command runs that executable; it does not ask Blaze to
interpret the file again.

Inspect the generated form when comparing the backends:

```console
blaze inspect --target vm square.bl
blaze inspect --target native square.bl
```

The VM inspection shows bytecode instructions. The Native inspection shows
the native backend's generated representation. Inspection helps explain a
compiler decision; it is not a substitute for checking program behavior.

## Mini-program: a temperature converter

This small converter can be run in the VM or built for Native AOT:

<!-- test: native -->
```blaze
# @strict
def celsius_to_fahrenheit(celsius: f64) -> f64 {
    return celsius * 9.0 / 5.0 + 32.0
}

temperature: f64 = 20.0
result = celsius_to_fahrenheit(temperature)
print("Celsius:", temperature)
print("Fahrenheit:", result)
```

Expected output:

```text
Celsius: 20.0
Fahrenheit: 68.0
```

Read the formula in order:

1. The input is stored as a 64-bit floating-point value (`f64`).
2. The function multiplies by 9.0 and divides by 5.0.
3. It adds 32.0 and returns the result.
4. The caller saves the result and prints both temperatures.

Build this file with `blaze build --target native -o temperature temperature.bl`,
or run it with `blaze run temperature.bl`. The `# @strict` directive asks
the checker to require concrete types.

## Why targets differ

The VM carries dynamic values and supports language features that need
runtime objects. Native AOT deliberately refuses constructs it cannot lower
correctly. Refusing is safer than generating an executable that silently
does the wrong thing.

Strict annotations can let the Native backend use concrete representations
for supported scalar functions. An `i64` parameter tells the compiler that
the value is a signed 64-bit integer; it can choose a representation without
guessing from a runtime value.

The Native path also needs the system's C toolchain. A missing compiler is an
environment problem, not an error in the Blaze program. If a target reports
an unsupported construct, use the VM or rewrite the program using constructs
that backend supports.

## Common mistakes

**Trying to run the generated C file as if it were Blaze.** `blaze build`
creates an executable. Run that output directly; use `blaze run` only with a
`.bl` source file.

**Expecting every VM feature in Native AOT.** The Native backend has a
deliberate supported subset. Read the construct named in the diagnostic and
either choose the VM or simplify that part of the program.

**Assuming a successful build proves the output is right.** A program can
compile and still compute the wrong answer. Compare its output with the VM
and test representative inputs.

**Forgetting the C compiler.** Native AOT invokes a system C compiler. Install
the supported toolchain for the operating system before building; the VM
does not need that compiler to run an ordinary script.

**Using a relative output path from the wrong folder.** The `-o` path is
relative to the current terminal folder. Run the command from the project
directory or provide a path you can find.

## Try it yourself 1

Build a strict function that adds two signed 64-bit values.

**Solution program:**

<!-- test: native -->
```blaze
# @strict
def add(left: i64, right: i64) -> i64 {
    return left + right
}

print(add(20, 22))
```

Expected output:

```text
42
```

The two parameters and the return value are declared as `i64`. Native AOT
builds the function, and the verifier runs the resulting executable.

## Try it yourself 2

Write a strict function that converts kilometers to meters. One kilometer is
one thousand meters.

**Solution program:**

<!-- test: native -->
```blaze
# @strict
def meters(kilometers: f64) -> f64 {
    return kilometers * 1000.0
}

print(meters(2.5))
```

Expected output:

```text
2500.0
```

The function receives a floating-point distance, multiplies by 1000, and
returns the converted value.
