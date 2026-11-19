# Corpus generators for the CPython-verified golden cases

`tests/cases/methods_str.out` and `methods_collections.out` are not simply what
Blaze printed the day the case was added -- they are **CPython's output** for the
same operations, rendered in Blaze's display format. That is what makes "the
method set is complete and correct" a checkable claim rather than an assertion.

These two scripts are how those files are produced. Run them with a CPython 3.12
on PATH, from this directory:

```
python gen_methods.py        # -> methods_corpus.bl, methods_expected.txt
python gen_mutations.py      # -> mut_expected.txt  (pairs with methods_collections.bl)
python gen_keys.py           # -> keys_corpus.bl,   keys_expected.txt
python gen_sets.py           # -> sets_corpus.bl,   sets_expected.txt
python gen_phase2_struct.py  # -> phase2_struct.bl, phase2_struct.out, test_net_binary.bl
```

Then copy the results over the corresponding files in `tests/cases/`. Only the
`.py` files and this README are tracked — everything these scripts emit is
scratch, and `.gitignore` allowlists accordingly.

`gen_methods.fmt` is the shared renderer: it prints a Python value the way
Blaze's `format_value` would, which is what makes a byte-for-byte diff possible.
`key_order` in the same file mirrors Blaze's `Key` ordering, because Blaze sorts
set elements (its output has to be reproducible) while Python leaves their order
unspecified — and Python's own `sorted` cannot even compare a `str` with an
`int`. Dicts need no such help: both languages keep insertion order.

**`BLESS=1 cargo test --test golden` is the wrong tool for these two cases.** It
would overwrite CPython's answers with Blaze's own, which is exactly the
comparison the cases exist to make -- a real divergence would erase itself. If
one of them fails, either Blaze regressed or CPython changed its behaviour;
find out which before touching the .out file.
