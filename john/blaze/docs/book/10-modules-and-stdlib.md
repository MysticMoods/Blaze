# 10. Modules and the standard library

## Open a toolbox instead of rebuilding a tool

A **module** is a named group of related functions and values. Think of it as
a toolbox: instead of building a CSV reader yourself, you import the module
that already contains one and call its functions.

The line `import csv` asks Blaze to load the module named `csv`. A call such
as `csv.parse(...)` then means "find the `parse` function inside `csv` and
call it." The dot separates the module name from the function name.

The tagged source checks for built-in modules, embedded modules, a `.bl` file
beside the importing program, and files in `BLAZE_PATH`. Native AOT also
resolves the repository's `stdlib/` modules during compilation. Run commands
from the crate root with `BLAZE_PATH="$PWD/stdlib"` when working from this
checkout.

## A first import

Here is a tiny complete program using the CSV module:

```blaze
import csv

rows = csv.parse("tool,price\nhammer,8\n")
print(rows)
```

Expected output:

```text
[["tool", "price"], ["hammer", "8"]]
```

The first row contains the headings and the second row contains the data.
CSV fields are text, even when they look like numbers. `csv.parse` returns a
list of rows, and each row is a list of strings.

The call has three parts: `csv` names the module, `parse` names a function
inside it, and the text in parentheses is the input. If you need a whole
number later, convert a field with `int(...)`.

## A tour of the requested Core modules

The standard-library source calls its general-purpose modules "Core 10".
This chapter tours those ten—`cli`, `path`, `fs`, `datetime`, `csv`, `toml`,
`log`, `hash`, `uuid`, and `math`—plus the `testing` helper.
`fs` and several other modules use C interfaces in the Native AOT
environment; they are not interchangeable with every hosted VM module.
The `hash` module provides checksum helpers such as CRC-32, FNV-1a, and
SHA-256.

This hosted-VM program samples standard-library modules and uses `cli`
helpers to parse arguments and format help. The Native AOT subset cannot
compile several dynamic containers used in this tour:

<!-- test: vm -->
```blaze
import csv
import datetime
import math
import path
import cli
import toml
import uuid
import log
import testing

rows = csv.parse_dicts("item,count\napples,3\npears,2\n")
date = datetime.parse("2024-02-29")
settings = toml.parse_str_map("[shop]\nname = 'Market'\n")

testing.assert_true(math.sqrt(16.0) == 4.0, "square root")
testing.assert_eq_str(path.basename("data/sales.csv"), "sales.csv", "basename")
testing.assert_eq_str(settings["shop.name"], "Market", "TOML table")
testing.assert_true(uuid.is_valid(uuid.v4_from_seed(1 as u64, 2 as u64)), "UUID shape")

flags = []
options = []
positionals = []
cli.add_flag(flags, "h", "help", "Show this message.")
cli.add_option(options, "n", "name", "str", "friend", "Name to greet.")
show_help = cli.parse_flag_value(["--help"], "h", "help")
name = cli.parse_option_str(["--name", "Ada"], "n", "name", "friend")
help_text = cli.format_help("greet", "Say hello.", flags, options, positionals)

print(f"{rows[0]['item']}: {rows[0]['count']}")
print(date.iso())
print(log.format_record("shop", log.INFO, "loaded", {"rows": str(len(rows))}))
print("Hello, " + name)
print("Help requested:", show_help)
print(help_text)
print("All standard-library checks passed.")
```

Expected output:

```text
apples: 3
2024-02-29T00:00:00Z
[INFO] shop: loaded rows=2
Hello, Ada
Help requested: true
Usage: greet
Say hello.
Options:
  -h, --help  Show this message.
  -n, --name <str>  Name to greet. (default: friend)
All standard-library checks passed.
```

Follow the values:

1. `csv.parse_dicts` uses the first row as headings, then returns dictionaries
   for the data rows.
2. `datetime.parse` creates a `DateTime`; its `.iso()` method prints the
   value in ISO date style.
3. `toml.parse_str_map` reads a table and represents its key as
   `"shop.name"`.
4. `math.sqrt` computes a square root. `testing.assert_true` stops the
   program if the result is not 4.
5. `path.basename` selects the last path component. The other `testing`
   assertions check the TOML value and UUID format.
6. `cli.add_flag` and `cli.add_option` describe command-line choices.
   `parse_flag_value` and `parse_option_str` read values from the supplied
   argument list.
7. `format_help` builds a help message from those descriptions.
8. `log.format_record` creates a readable log line. The `hash` module
   provides checksum functions for data that needs a digest.
9. The last line is an explicit final report, printed only after every
   assertion has passed.

The `cli` module is part of this tour, not an extra omitted module. The `fs`
module handles files and directories and is shown separately below.

## Read and write a file safely

The Native AOT `fs` module uses C stdio and POSIX file helpers. This example
uses the requested temporary path `/tmp/blaze_book_note.txt`:

<!-- test: native -->
```blaze
import fs

note_path = "/tmp/blaze_book_note.txt"
fs.write_text(note_path, "A line of text for the lesson.\n")
contents = fs.read_text(note_path)
print(contents.strip())
fs.remove_file(note_path)
print("Temporary note removed.")
```

Expected output:

```text
A line of text for the lesson.
Temporary note removed.
```

`write_text` creates or truncates the named file, `read_text` reads it back,
and `remove_file` deletes it after use. This example is for a POSIX host such
as Linux or macOS. Before running it, make sure that exact path does not hold
anything you want to keep; writing to an existing path replaces its contents.

Do not silently remove files you did not create in a real program. Here the
fixed name is a teaching convenience and the program removes the file it just
wrote.

`path` performs path-string operations such as `join`, `basename`, `dirname`,
and `extension`; those operations do not require a file to exist. `fs`
operations such as `read_text` and `write_text` interact with the operating
system.

## Mini-program: put helpers in a second file

A module is most useful when one program can reuse work stored in another
file. We will make a small greeting app with two files:

```text
greeting_app/
|-- helpers.bl
`-- main.bl
```

From a terminal, create the folder and move into it:

```console
mkdir greeting_app
cd greeting_app
```

Create `helpers.bl` in that folder with this complete module:

<!-- project: chapter10-helpers -->
<!-- file: helpers.bl -->
<!-- test: vm -->
```blaze
def greet(name: str) -> str {
    return "Hello, " + name + "!"
}

def add(left: int, right: int) -> int {
    return left + right
}
```

`helpers.bl` defines two reusable functions. Defining them does not print
anything; it makes the functions available to a program that imports the
module.

Now create `main.bl` beside it:

<!-- project: chapter10-helpers -->
<!-- file: main.bl -->
<!-- entry: main.bl -->
<!-- test: vm -->
```blaze
import helpers

message = helpers.greet("Mina")
sum = helpers.add(2, 3)
print(message)
print("2 + 3 =", sum)
```

Expected output:

```text
Hello, Mina!
2 + 3 = 5
```

Run the entry file from inside `greeting_app`:

```console
blaze run main.bl
```

The name in `import helpers` comes from `helpers.bl`. Blaze looks beside
`main.bl`, loads the module, and makes its functions available through the
`helpers` name. The call `helpers.greet(...)` uses the dot to select a
function from that module. The verifier groups these two marked files and
checks the import as one project.

If you change only the helper's greeting, you do not need to rewrite the
entry-point code. That separation makes a project easier to grow and makes
the helper function reusable in another program.

## Common mistakes

**Importing a filename instead of the module name.** Write `import helpers`
for `helpers.bl`; do not include `.bl` in the import statement.

**Putting the module in the wrong folder.** Blaze searches beside the
importing file and in configured module paths. Keep `helpers.bl` beside
`main.bl` for this example, or add its parent folder to `BLAZE_PATH`.

**Forgetting to qualify a module function.** After `import helpers`, call
`helpers.greet("Mina")`. A bare `greet("Mina")` asks for a function in the
current module instead.

**Treating CSV numbers as numbers.** CSV fields are strings. Convert a field
explicitly with `int(row["count"])` or `float(...)` before doing arithmetic.

**Using Native-only file modules in the VM.** `fs`, `regex`, and
`http_client` use Native AOT C interfaces in this source. Mark and build those
examples for Native AOT on a compatible host.

**Ignoring a failed file operation.** `read_text` can fail if the path does
not exist or cannot be opened. Check the path and permissions, or catch the
reported error where the program can recover.

## Try it yourself 1

Parse a CSV table and print the tool name and price from its second row.

**Solution program:**

```blaze
import csv

rows = csv.parse("tool,price\nhammer,8\n")
print(rows[1][0], rows[1][1])
```

Expected output:

```text
hammer 8
```

The first row is the heading. The second row is at index 1, and its two
fields are text.

## Try it yourself 2

Use the path module to print the filename and extension for a data path.

**Solution program:**

```blaze
import path

file_name = path.basename("reports/weekly.csv")
extension = path.ext("reports/weekly.csv")
print(file_name)
print(extension)
```

Expected output:

```text
weekly.csv
.csv
```

`basename` returns the last path component. `ext` returns the extension,
including its leading dot, without requiring the file to exist.
