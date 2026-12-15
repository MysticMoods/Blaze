# Appendix A. Capstone: a data-processing CLI

## What we are building

This small command-line program reads CSV records, counts them, and adds their
`amount` values. It has two source files: `records.bl` owns the data-processing
function, while `main.bl` owns the command-line entry point. Keeping related
work in a module is like keeping the recipe card separate from the person
following it.

Create this directory layout:

```text
sales_cli/
└── src/
    ├── main.bl
    └── records.bl
```

### Step 1: write the reusable module

Save this as `src/records.bl`:

<!-- project: capstone -->
<!-- file: src/records.bl -->
<!-- test: vm -->
```blaze
import csv

def summarize(text: str) -> dict[str, int] {
    rows = csv.parse_dicts(text)
    total = 0
    for row in rows {
        total += int(row["amount"])
    }
    return {"count": len(rows), "total": total}
}
```

The function accepts CSV text and returns a dictionary with a count and sum.
`csv.parse_dicts` uses the first row as headings. Every cell starts as text, so
`int()` turns each amount into a whole number before it is added.

### Step 2: write the command-line entry point

Save this as `src/main.bl`:

<!-- project: capstone -->
<!-- file: src/main.bl -->
<!-- entry: src/main.bl -->
<!-- test: vm -->
```blaze
import records
import sys

sample = "name,amount\nbook,12\npen,3\n"
input_text = sample
if len(sys.argv) > 1 {
    input_text = sys.argv[1]
}

summary = records.summarize(input_text)
print(f"Rows: {summary['count']}")
print(f"Total amount: {summary['total']}")
```

Run the app from the project directory:

```console
blaze run src/main.bl
```

Expected output with the built-in sample:

```text
Rows: 2
Total amount: 15
```

`records` is found beside `main.bl`. `sys.argv` contains the script's command
line arguments; when a first extra argument exists, it replaces the sample.
The output is deliberately small so a person can check it by hand.

### Step 3: try another input

Quote the CSV argument so the shell passes its newlines and commas as one
argument:

```console
blaze run src/main.bl $'name,amount\nmug,8\n'
```

Expected output:

```text
Rows: 1
Total amount: 8
```

This little tool is a starting point, not a production CSV importer. A real
application should report malformed input clearly, decide how to handle
negative amounts, and avoid accepting a huge argument from the shell.

## Exercise

Change the sample data to include a third sale worth 5. The program should
report three rows and a total of 20.

**Solution program:**

<!-- project: capstone-solution -->
<!-- file: src/records.bl -->
<!-- test: vm -->
```blaze
import csv

def summarize(text: str) -> dict[str, int] {
    rows = csv.parse_dicts(text)
    total = 0
    for row in rows {
        total += int(row["amount"])
    }
    return {"count": len(rows), "total": total}
}
```

<!-- project: capstone-solution -->
<!-- file: src/main.bl -->
<!-- entry: src/main.bl -->
<!-- test: vm -->
```blaze
import records

sample = "name,amount\nbook,12\npen,3\npaper,5\n"
summary = records.summarize(sample)
print(f"Rows: {summary['count']}")
print(f"Total amount: {summary['total']}")
```

Expected output:

```text
Rows: 3
Total amount: 20
```

The data module is unchanged. The solution modifies only the sample in the
entry point, demonstrating the benefit of keeping the processing logic in one
reusable function.

## Walk through one complete run

Start with `blaze run src/main.bl`. The shell starts the Blaze command and
passes the path to the script. Blaze loads the entry point, finds the nearby
`records.bl` module, and runs its top-level import.

For the built-in sample, the data flow is:

1. `sample` contains one header row and two data rows.
2. `records.summarize(input_text)` passes the text to the helper module.
3. `csv.parse_dicts` uses `name` and `amount` as dictionary keys.
4. The loop visits each row; `int()` turns the amount text into an integer.
5. `len(rows)` counts the two records.
6. The helper returns `{"count": 2, "total": 15}`.
7. The f-strings insert those two values into the final report.

The program's output is short enough to verify by hand. This is a useful
habit for a first project: choose a sample whose expected result is obvious,
then test a second input before trusting a larger dataset.

## Common mistakes

**Running the command from the wrong folder.** The `src/main.bl` path is
relative to the current terminal directory. Run from `sales_cli/` or provide
the correct path.

**Renaming the helper but not the import.** `import records` must match
`records.bl`. The module is resolved beside the importing script.

**Passing a file path when the function expects CSV text.** This project
accepts the text as a command-line argument; it does not open a file. A file
reader would be a separate feature.

**Forgetting CSV cells start as text.** `row["amount"]` is text, so the
program converts it with `int()` before adding. A decimal amount would need a
different representation and rule.

**Using a header that does not contain `amount`.** The helper looks up that
exact key. Check spelling and capitalization in the first CSV row.

**Treating one shell's quoting as universal.** The `$'...'` form shown above
is supported by common Bash shells. On Windows, save the input to a file and
read it with a file API, or use quoting appropriate for PowerShell.

## Try it yourself 2

Extend the summary to report the average amount. The sample contains two
rows, so its average is 7.5.

**Solution files:**

<!-- project: capstone-average -->
<!-- file: src/records.bl -->
<!-- test: vm -->
```blaze
import csv

def summarize(text: str) -> dict[str, int] {
    rows = csv.parse_dicts(text)
    total = 0
    for row in rows {
        total += int(row["amount"])
    }
    return {"count": len(rows), "total": total}
}
```

<!-- project: capstone-average -->
<!-- file: src/main.bl -->
<!-- entry: src/main.bl -->
<!-- test: vm -->
```blaze
import records

sample = "name,amount\nbook,12\npen,3\n"
summary = records.summarize(sample)
print(f"Rows: {summary['count']}")
print(f"Total amount: {summary['total']}")
if summary["count"] > 0 {
    average = summary["total"] / summary["count"]
    print(f"Average amount: {average}")
}
```

Expected output:

```text
Rows: 2
Total amount: 15
Average amount: 7.5
```

The `if` prevents division by zero for an empty CSV. Integer division with
`/` produces a floating-point result, so the average can include a fraction.
