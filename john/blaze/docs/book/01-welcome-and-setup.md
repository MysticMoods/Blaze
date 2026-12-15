# 1. Welcome and setup

## What is programming?

A computer is a very quick worker that follows exact instructions. A program
is a written set of those instructions: display a message, remember a number,
compare it, and choose what to do next. Blaze is a language for writing those
instructions in readable text; the `blaze` tool checks and runs that text.

Blaze source files end in `.bl`. Blocks use `{` and `}` braces, rather than
Python-style indentation. Spaces still make code easier to read, but indentation
does not decide where a block begins or ends.

## Install and check the tool

If you are building from source, first install Git, Rust and Cargo with the
[official Rust toolchain installer](https://rustup.rs/), plus a C compiler for
the default library features. Then download the version this book follows and
install its command:

```console
git clone --branch v1.5.0 --depth 1 https://github.com/MysticMoods/Blaze.git
cd Blaze/john/blaze
cargo install --path .
```

Cargo places the `blaze` command in its binary directory (usually
`~/.cargo/bin` on Linux and macOS). If you use a prebuilt release instead,
follow that release's operating-system instructions and make sure its
directory is on `PATH`. Open a terminal and check the command:

```console
blaze version
blaze
```

The first command prints the compiler's internal version string. For the
repository tagged `v1.5.0`, this currently prints `1.3.0`; that stale label does
not change the source being documented here. The second command opens the
interactive REPL. Type Blaze expressions there and press Enter; type Ctrl-D
(Ctrl-Z then Enter on Windows) to leave.

Save this whole program as `hello.bl`:

```blaze
name = "Ada"
print("Hello, " + name + "!")
print("This is my first Blaze program.")
```

Run it:

```console
blaze run hello.bl
```

Expected output:

```text
Hello, Ada!
This is my first Blaze program.
```

The first line gives the name a label and stores text there. The next two lines
ask Blaze to print messages. `blaze run` reads the file, checks its syntax,
compiles it to VM instructions, then executes them.

## Editing in VS Code

The `vscode-blaze` extension is included in this repository and is not on the
Marketplace. Its README documents a zero-dependency install: put the compiler on
`PATH`, link the extension directory into VS Code's extensions folder, then
reload the editor. From the repository's `john/blaze` directory on Linux:

```console
mkdir -p ~/.vscode/extensions
ln -s "$PWD/vscode-blaze" ~/.vscode/extensions/blaze-lang
```

Open a `.bl` file. The extension provides highlighting, snippets, diagnostics,
completion, run/build actions, and target-aware inspection. Antigravity can use
this setup if it supports VS Code extensions; the documented installation and
tests are for VS Code.

## Try it yourself

Change Ada to your own name and add a third `print()` line.

**Solution program:**

```blaze
name = "Sam"
print("Hello, " + name + "!")
print("This is my first Blaze program.")
print("I can edit and run a program.")
```

Expected output:

```text
Hello, Sam!
This is my first Blaze program.
I can edit and run a program.
```

The program is complete and can be saved and run with `blaze run hello.bl`.
