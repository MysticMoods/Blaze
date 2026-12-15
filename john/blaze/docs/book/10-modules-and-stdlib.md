# 10. Modules and the standard library

## Reuse a tool instead of rebuilding it

A module is a named collection of related functions. Importing one is like
opening a toolbox: the program can call the module's functions rather than
copying their implementation. Blaze loads modules by name from built-in
modules, embedded modules, the importing directory, and paths in `BLAZE_PATH`.

The repository's `stdlib/` directory describes these modules with signatures
and implementations. Its headers call the set "Core 10", though the requested
tour names eleven modules. Here are representative, source-backed uses:

<!-- test: native -->
```blaze
import csv
import datetime
import hash
import math
import path
import cli
import toml
import uuid
import log
import testing

rows = csv.parse_dicts("item,count\napples,3\npears,2\n")
date = datetime.parse_iso("2024-02-29")
settings = toml.parse_str_map("[shop]\nname = 'Market'\n")

testing.assert_eq_int(math.mean([2.0, 4.0, 6.0]) as int, 4, "mean")
testing.assert_eq_str(path.basename("data/sales.csv"), "sales.csv", "basename")
testing.assert_eq_str(settings["shop.name"], "Market", "TOML table")
testing.assert_true(uuid.is_valid(uuid.v4_from_seed(1 as u64, 2 as u64)), "UUID shape")
show_help = cli.parse_flag_value(["--help"], "h", "help")

print(f"{rows[0]['item']}: {rows[0]['count']}")
print(datetime.format_iso(date))
print(hash.sha256_hex("hello"))
print(log.format_record("shop", log.INFO, "loaded", {"rows": str(len(rows))}))
print("Help requested:", show_help)
```

Expected output:

```text
apples: 3
2024-02-29T00:00:00Z
2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824
[INFO] shop: loaded rows=2
Help requested: true
```

`csv` parses rows into dictionaries. `datetime` parses and formats an ISO date.
`toml` produces flattened keys such as `"shop.name"`. `math.mean` calculates
an average, `path.basename` reads a path component, `uuid` creates and checks
UUID-shaped text, `hash` computes a SHA-256 digest, `log` formats a record,
and `testing` assertions stop the program if an expectation is false; `cli` parses
the sample `--help` flag. No assertion failed, so the final report is printed.

The other modules in the tour are `cli` (argument parsing helpers) and `fs`
(file helpers). `fs`, `regex`, and `http_client` use C interfaces in the Native
AOT environment; they are not ordinary VM-only `.bl` modules. This small file
example uses the Native target and removes its temporary file before exiting:

<!-- test: native -->
```blaze
import fs

fs.write_text("note.txt", "a line of text")
print(fs.read_text("note.txt"))
fs.remove_file("note.txt")
```

Expected output:

```text
a line of text
```

`write_text` creates the file; `read_text` returns its contents; and
`remove_file` cleans it up. `cli` can build a command description, add flags
and options, then parse a list of argument strings. Check each module's source
for the exact available functions rather than assuming it is identical to a
library in another language.

## Try it yourself

Parse a CSV table and print the value from its second row.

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

The first row contains the headings. The second row is at index 1, and its
first and second cells contain the tool name and price.
