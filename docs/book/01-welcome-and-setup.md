# 1. Welcome and setup

![Blaze source passes through a front end before reaching the VM, Native AOT, WebAssembly, or RP2040 target.](assets/ch01-pipeline.svg)

## What is programming?

A computer is a quick worker, but it does not guess what you meant. It follows
exact instructions, in order. A **program** is a set of those instructions:
show a message, remember a value, compare two things, and choose what to do
next. A **programming language** is a set of rules for writing instructions
that a computer can translate.

Think of Blaze as a recipe and the `blaze` command as the cook. You write the
recipe in a text file. Blaze checks whether the instructions follow the
language rules, translates them into steps its virtual machine understands,
then runs them. If a word or symbol is not in the language, Blaze reports the
place it got confused instead of guessing.

Blaze source files normally end in `.bl`. Blocks use curly braces, `{` and
`}`, to show which instructions belong together. Indentation makes a program
easier for people to read, but indentation does not create a block.

## Install Blaze

### Quick install (prebuilt releases)

Install `blaze` and its Core standard library (`~/.blaze/stdlib/`) in one command (SHA-256 verified before extraction, no manual `BLAZE_PATH` setup needed):

```console
curl -fsSL https://raw.githubusercontent.com/MysticMoods/Blaze/master/installer/install.sh | bash
```

On Windows (PowerShell):

```console
irm https://raw.githubusercontent.com/MysticMoods/Blaze/master/installer/install.ps1 | iex
```

Optional components can be selected interactively or via flags (`--minimal`, `--full`, `--with-native`, `--with-editor`, `--with-book`). Manage projects and updates later with `blaze init`, `blaze install <module>`, `blaze list`, `blaze remove <module>`, and `blaze upgrade`.

### Build from source

If you are building from source, you need Git, Rust and Cargo, and a C
compiler for the default library features. Install Rust and Cargo with the
[official Rust toolchain installer](https://rustup.rs/). Then download the
tagged source this book describes and install its command:

```console
git clone --branch v1.5.0 --depth 1 https://github.com/MysticMoods/Blaze.git
cd Blaze
cargo install --path .
```

Cargo usually installs the command into `~/.cargo/bin` on Linux and macOS.
Make sure that directory is on your terminal's `PATH`—the list of places the
operating system searches for commands. On Windows, add Cargo's `bin` folder
to `PATH` if the installer did not do that automatically. If you have a
prebuilt release instead, follow its operating-system instructions and put
the release's folder on `PATH`.

Check that the command can be found:

```console
blaze version
```

Expected output:

```text
Blaze Version 1.5.0
```

## A first program

Save this complete program in a file named `hello.bl`:

```blaze
print("Hello, Ada!")
print("This is my first Blaze program.")
```

Run the file from the terminal:

```console
blaze run hello.bl
```

Expected output:

```text
Hello, Ada!
This is my first Blaze program.
```

Read the program from top to bottom:

1. `print("Hello, Ada!")` asks Blaze to display the words between the quotes.
2. The second `print` displays another line after the first one.
3. Each pair of parentheses gives `print` the value it should display.
4. The terminal prints the results; the `.bl` file is the saved recipe.

`blaze run` finds the file, checks it, translates it for the bytecode
interpreter, and executes it. If the file contains a mistake, the program
stops and Blaze reports the location. A line of output is not the same thing
as a line of code: `print` is an instruction, and the words it displays are
the result of that instruction.

## Terminal, file, and REPL

These are three different places:

- The **terminal** runs commands such as `blaze run hello.bl`.
- A **source file** keeps a program so you can run it again later.
- The **REPL** (read, evaluate, print loop) is an interactive Blaze prompt.

Start the REPL by running `blaze` with no subcommand:

```console
blaze
```

At its prompt, enter one Blaze statement or expression and press Enter. The
REPL runs that entry immediately, so it is useful for short experiments. It is
not the same as typing Blaze code directly into the terminal.

For example, at the REPL you can type:

```blaze
print("A quick experiment")
```

The REPL displays the line right away. Type Ctrl-D on Linux or macOS to leave;
on Windows, use Ctrl-Z and then Enter. If an entry has an opening brace
without its closing brace, the REPL waits for the rest instead of running an
unfinished block.

Use the REPL to ask a small question, then put a longer answer in a `.bl` file.
If you close the terminal, the saved file remains; statements entered only in
the REPL do not become a file unless you copy them there.

## A tiny program's journey

Here is the same idea written as a reusable greeting card:

```blaze
print("==============================")
print("Welcome to the Garden Club")
print("Meeting: Saturday at 10:00")
print("==============================")
```

Expected output:

```text
==============================
Welcome to the Garden Club
Meeting: Saturday at 10:00
==============================
```

The program's journey is:

1. You save the lines as `club.bl`.
2. The terminal starts Blaze with `blaze run club.bl`.
3. Blaze checks tokens such as `print`, quotes, and parentheses.
4. The compiler turns the valid program into VM instructions.
5. The virtual machine follows those instructions in order.
6. The terminal shows the four lines the program printed.

A virtual machine is a software-made computer with a small instruction set.
It gives Blaze a consistent way to run programs on different operating
systems. You do not need to understand its internals to write a first
program; it is enough to know that `blaze run` checks before it executes.

## Editing in VS Code

The repository includes the `vscode-blaze` extension. It is not published to
the Marketplace. From the repository root on Linux, link it into the
VS Code extensions folder:

```console
mkdir -p ~/.vscode/extensions
ln -s "$PWD/vscode-blaze" ~/.vscode/extensions/blaze-lang
```

Reload VS Code and open a `.bl` file. The extension adds syntax coloring,
snippets, diagnostics, completion, run/build actions, and target-aware
inspection. Antigravity can use the same extension if its editor supports VS
Code extensions; the documented installation and tests are for VS Code.

You can still learn without an editor extension. A plain text editor is enough
to save `hello.bl`; the terminal command is the part that runs it.

## Common mistakes

**Running a shell command at the REPL.** If the prompt is waiting for Blaze
code, typing `blaze run hello.bl` is not a shell command there. Exit the REPL
first, then run that command in the terminal.

**Saving with the wrong extension.** A file named `hello.bl.txt` is a text
file, but it is not named `hello.bl`. Check the full filename and run
`blaze run hello.bl`.

**Leaving a quote open.** For example, `print("hello)` produces a real lexer
diagnostic like:

```text
error[E0001] Invalid input: unterminated string literal
```

Put the closing quote before the final parenthesis:
`print("hello")`. A string's two quote marks are like the two ends of a
container; both are required.

**Expecting indentation to create a block.** Indentation helps people see
structure, but braces define Blaze blocks. Chapter 3 shows the full `if`
shape. When in doubt, copy the braces from a working example and change one
part at a time.

## Try it yourself 1

Make the greeting show a different person and a different event.

**Solution program:**

```blaze
print("Hello, Sam!")
print("Welcome to the science fair.")
```

Expected output:

```text
Hello, Sam!
Welcome to the science fair.
```

The first instruction prints a greeting; the second prints the event. Save
both lines in a `.bl` file and run the file with `blaze run`.

## Try it yourself 2

Make a three-line reminder for a club meeting. Use a title, a day, and a time.

**Solution program:**

```blaze
print("Book Club")
print("Day: Thursday")
print("Time: 6:30")
```

Expected output:

```text
Book Club
Day: Thursday
Time: 6:30
```

Each `print` is a separate instruction, so the three messages appear in the
same order as the three source lines. Once the program runs, try changing only
the day and run it again.
