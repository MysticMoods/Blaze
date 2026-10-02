# Examples

Complete programs, each runnable as it stands:

```console
$ blaze run examples/calculator.bl
```

| Program | What it shows |
| --- | --- |
| [calculator.bl](calculator.bl) | A small language built in Blaze: a tokenizer, a recursive-descent parser producing a tree of classes, and an evaluator with variables, user-defined functions, and error messages that point at a column. Classes, `@property`, `match`, a user error type, spread calls. |
| [inventory.bl](inventory.bl) | A business report: CSV in (with a quoted field), validated records, rejected rows explained, a table, per-category statistics, and a JSON export read back to check it. `@classmethod`, typed `catch`, format specs, `csv`, `json`, `statistics`, `collections.Counter`. |
| [pipeline.bl](pipeline.bl) | A build pipeline: jobs with dependencies run concurrently on the `aio` event loop, a failure blocks only what depends on it, and the event log is replayed through a generator with pattern matching. |
| [life.bl](life.bl) | Conway's Game of Life on an unbounded board: a set of tuples, generators for the neighbours and for the generations, and an assertion that a glider really moves. |

Each one's expected output is committed beside it (`.out`), and
`tests/examples.rs` runs them all in `cargo test`: an example that stops
running, changes what it prints, or draws a warning from the checker fails the
build rather than surprising a reader.
