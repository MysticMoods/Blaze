# The Blaze Book

A practical, source-grounded guide to Blaze, from a first program through
native code, browser WebAssembly, and Raspberry Pi Pico firmware.

> **Version note:** This book tracks Blaze `v1.5.0` (matching Cargo metadata and
> `blaze version` output). Examples are verified directly against the compiler
> built from this repository. Download the print-ready
> `Blaze-v1.5.0-Textbook.pdf` edition from
> [GitHub Releases (`v1.5.0`)](https://github.com/MysticMoods/Blaze/releases/tag/v1.5.0)
> or build it locally with `python3 tools/build_book_pdf.py`.

Blaze uses braces for blocks, `nil`/`true`/`false` for built-in values, and
`.bl` files for source. The safest way to learn is to save each complete
`blaze` example to a file and run the command shown in its chapter.

## Learning paths

- **First programs:** Chapters [1–5](#part-i--absolute-foundations)—setup,
  values, decisions, loops, and functions.
- **Everyday programs:** Chapters [6–10](#part-ii--organizing-data-and-using-the-standard-library)—collections,
  text, records, errors, modules, and the library.
- **How Blaze runs:** Chapters [11–13](#part-iii--under-the-hood)—the VM,
  native compilation, strict types, and memory.
- **Connected applications:** Chapters [14–15](#part-iv--concurrency-networking-and-real-world-apps)—async
  work, channels, networking, and stored data.
- **Special targets:** Chapters [16–18](#part-v--multi-target-superpowers)—C
  interfaces, browser WASM, and RP2040 firmware.
- **Build something:** [Capstone](appendix-a-capstone-project.md) and
  [quick reference](appendix-b-errors-and-cheatsheet.md).

Each `blaze` code fence is a complete `.bl` source file. The capstone marks
related files as one project so its imports are checked together. A nearby
`<!-- test: ... -->` comment tells `tools/verify_book_examples.py` which
compiler target to check; examples without a comment run on the VM.

## How to use this book

Start at Chapter 1 if programming is new to you. Each chapter builds on
earlier ideas, so the first five chapters introduce the core building blocks
before the book moves to collections and modules. Read a chapter in order:
first understand the analogy, then type or copy the example, compare the
output, and finally try the exercises without looking at their solutions.

You do not need to memorize every keyword. Keep the error appendix nearby
and return to the relevant chapter when a term is unfamiliar. “Try it
yourself” solutions are included so you can compare a working approach after
you have made an attempt.

The later target chapters assume you have already written ordinary Blaze
programs. Read Chapter 11 before choosing Native AOT; read Chapter 12 before
writing fixed-width signatures; and read Chapter 13 before reasoning about
sharing mutable containers. Chapters 16–18 are target-specific and should be
used only when you have the matching toolchain or hardware.

## What this book promises

Examples follow the language implementation in this repository and are
checked by `tools/verify_book_examples.py`. A passing compile check does not
prove that a web page renders in a browser, a network endpoint is secure, or
a firmware image works on a physical board. Those environments have
additional behavior that a command-line verifier cannot test.

The Native, WASM, and RP2040 backends intentionally support smaller language
subsets than the hosted VM. When a chapter explains a difference, treat the
compiler's diagnostic as authoritative for the current target.

## Part I — Absolute foundations

1. [Welcome and setup](01-welcome-and-setup.md)
2. [Variables and basic types](02-variables-and-basic-types.md)
3. [Making decisions](03-making-decisions.md)
4. [Repeating work](04-repeating-work.md)
5. [Functions](05-functions.md)

## Part II — Organizing data and using the standard library

6. [Lists, slices, and arrays](06-lists-slices-and-arrays.md)
7. [Strings and dictionaries](07-strings-and-dictionaries.md)
8. [Structs, enums, and match](08-structs-enums-and-match.md)
9. [Handling errors](09-handling-errors.md)
10. [Modules and the standard library](10-modules-and-stdlib.md)

## Part III — Under the hood

11. [VM versus native AOT](11-vm-vs-native-aot.md)
12. [Strict mode and fixed types](12-strict-mode-and-fixed-types.md)
13. [Memory and reference counting](13-memory-and-arc.md)

## Part IV — Concurrency, networking, and real-world apps

14. [Async and channels](14-async-and-channels.md)
15. [Networking and data](15-networking-and-data.md)

## Part V — Multi-target programs

16. [C FFI and unsafe code](16-c-ffi-and-unsafe.md)
17. [WebAssembly in the browser](17-webassembly-in-the-browser.md)
18. [Bare-metal RP2040](18-bare-metal-rp2040.md)

## Appendices

- [A. Capstone: a data-processing CLI](appendix-a-capstone-project.md)
- [B. Errors and quick reference](appendix-b-errors-and-cheatsheet.md)

## Run the examples

From the repository root, run a saved program with:

```console
blaze run path/to/program.bl
```

Verify every Blaze fence in this book with:

```console
BLAZE_PATH="$PWD/stdlib" python3 tools/verify_book_examples.py
```

The checker builds native, wasm32, and RP2040 examples as well as running VM
examples. Native AOT examples are executed after building; WebAssembly and
firmware artifacts are compile-checked but need a browser or physical board to
run.
