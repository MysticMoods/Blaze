# 7. Strings and dictionaries

## Text and lookup cards

A string is a sequence of text characters. A dictionary is like a set of
lookup cards: each key names a value. A dictionary is written with `{}` and
key/value pairs separated by `:`. `get(key, default)` safely supplies a value
when the key is absent.

```blaze
person = {"name": "Leah", "city": "Lima"}
person["visits"] = 4

name = person["name"]
city = person.get("city", "unknown")
print(f"{name} lives in {city}.")
print(f"Visits: {person['visits']}")
print("Missing note:", person.get("note", "none"))
```

Expected output:

```text
Leah lives in Lima.
Visits: 4
Missing note: none
```

The first line creates two cards. The next line inserts a new key. Bracket
lookup reads a value that is expected to exist; `get` handles an optional key.
An f-string puts a value into a larger sentence. A format specifier can control
how numbers appear:

```blaze
price = 3.5
print(f"Price: ${price:.2f}")
```

Expected output:

```text
Price: $3.50
```

`.2f` requests two digits after the decimal point. It changes the displayed
text, not the number stored in `price`.

## Try it yourself

Create a dictionary with a book title and page count. Print a sentence using an
f-string.

**Solution program:**

```blaze
book = {"title": "Small Worlds", "pages": 120}
print(f"{book['title']} has {book['pages']} pages.")
```

Expected output:

```text
Small Worlds has 120 pages.
```

The dictionary holds related facts under descriptive keys, and the f-string
reads both values into the sentence.
