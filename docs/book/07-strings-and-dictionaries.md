# 7. Strings and dictionaries

## Text is a sequence

A **string** (`str`) is text stored as a sequence of characters. You can
count it, read a position, select a slice, change its letter case, and split
or join pieces. A dictionary is a different kind of collection: it connects
keys to values, like labeled cards in a small filing cabinet.

Write text between matching single or double quotes:

```blaze
message = "Good morning"
print(message)
print(len(message))
```

Expected output:

```text
Good morning
12
```

`len` counts the characters in this string. The spaces count as characters
too. A string is immutable: methods such as `lower` and `strip` return a new
string rather than changing the original one.

## Count, index, and slice text

String indexes start at zero, like list indexes. A slice selects from its
start index up to, but not including, its stop index:

```blaze
word = "Blaze"
print(word[0])
print(word[1:4])
print(word[-1])
```

Expected output:

```text
B
laz
e
```

Index 0 reads the first character. The slice `word[1:4]` includes positions
1, 2, and 3. Negative index `-1` reads the last character.

Use the `in` operator to ask whether a smaller string appears inside a larger
one:

```blaze
sentence = "A blue bird"
print("blue" in sentence)
print("green" in sentence)
```

Expected output:

```text
true
false
```

The comparison is case-sensitive: `"Blue" in sentence` is false because the
sentence contains lowercase `"blue"`.

## Change case and trim edges

`.lower()` makes a lowercase copy; `.upper()` makes an uppercase copy.
`.strip()` removes whitespace at the start and end:

```blaze
name = "  Ada Lovelace  "
print(name.lower())
print(name.upper())
print(name.strip())
```

Visible-space guide (`<space>` marks one space; the markers are not printed):

```text
<space><space>ada lovelace<space><space>
<space><space>ADA LOVELACE<space><space>
Ada Lovelace
```

The first two calls keep the leading and trailing spaces, changing only
letters. `strip` removes those edge spaces. It does not remove spaces between
words.

## Split and join text

`.split()` divides a string into a list. With no separator it splits at
whitespace; with a separator such as `","`, it splits at that exact text.
`.join()` joins a list of strings with the string before the method as the
separator:

```blaze
line = "red,green,blue"
colors = line.split(",")
print(colors)
print(" / ".join(colors))
print(" ".join("one two".split()))
```

Expected output:

```text
["red", "green", "blue"]
red / green / blue
one two
```

The first `split` uses commas, so they do not appear in the resulting list.
The first `join` puts `" / "` between the words. The last line splits on
whitespace and joins the words with one space.

String methods can be chained. Each method returns a value that the next
method can use:

```blaze
raw = "  Blue SKY  "
clean = raw.strip().lower()
print(clean)
```

Expected output:

```text
blue sky
```

`strip` first removes the outside spaces. Then `lower` changes the remaining
letters to lowercase. The original `raw` string remains unchanged.

## Dictionaries: keys point to values

A dictionary maps each key to a value. Keys are often strings that name the
facts they identify:

```blaze
person = {"name": "Leah", "city": "Lima"}
person["visits"] = 4
print(person["name"])
print(person["visits"])
```

Expected output:

```text
Leah
4
```

The first line creates two key/value pairs. The next line adds a third pair.
Square brackets read a value by key. Assigning to a new key adds it; assigning
to an existing key replaces its value.

Use `.get(key, default)` when the key might not exist:

```blaze
person = {"name": "Leah"}
print(person.get("name", "unknown"))
print(person.get("city", "unknown"))
```

Expected output:

```text
Leah
unknown
```

The first lookup finds `"name"`. The second lookup finds no `"city"` key, so
`get` returns its default value instead of raising an error.

## Check keys and visit a dictionary

`"name" in person` asks whether `"name"` is a **key** in the dictionary.
Iterating with `for key in person` visits its keys in insertion order:

```blaze
person = {"name": "Leah", "city": "Lima", "visits": 4}
print("name" in person)
print("age" in person)

for key in person {
    print(key, person[key])
}
```

Expected output:

```text
true
false
name Leah
city Lima
visits 4
```

The membership test looks at keys, not at values. The loop receives one key
at a time; `person[key]` looks up its value. This is a useful pattern when
you want to display or process every fact.

## Mini-program: make a tidy contact card

The program cleans a person's name and uses a dictionary to keep related
details together:

```blaze
raw_name = "  LeAH Chen  "
name = raw_name.strip()
email = "leah@example.test"
contact = {"name": name, "email": email, "city": "Lima"}

print(f"Contact: {contact['name']}")
print(f"Email: {contact['email'].lower()}")
print(f"Has city: {'city' in contact}")
print("Fields:")
for key in contact {
    print(" ", key, "=", contact[key])
}
```

Expected output:

```text
Contact: LeAH Chen
Email: leah@example.test
Has city: true
Fields:
  name = LeAH Chen
  email = leah@example.test
  city = Lima
```

Read through the data flow:

1. `raw_name` keeps the original text, including its extra spaces.
2. `strip` returns a cleaned name; `raw_name` itself is not changed.
3. The dictionary groups the name, email, and city under descriptive keys.
4. Bracket lookups select the values needed for the first two lines.
5. The membership check asks whether the dictionary has a `"city"` key.
6. The loop prints each key and the value stored under that key.

In real programs, avoid printing private contact details without permission.
The example uses a reserved `.test` address so it cannot be mistaken for a
real person's inbox.

## Format values for people

An f-string places an expression inside text. Use a format specifier when a
number needs a particular display:

```blaze
price = 3.5
count = 2
print(f"{count} items cost ${price * count:.2f}")
```

Expected output:

```text
2 items cost $7.00
```

The expression `price * count` is evaluated first. `:.2f` displays the result
with two digits after the decimal point. It changes how the number is shown,
not the number's stored value.

## Common mistakes

**Using a character index outside the string.** `word[8]` fails if `word`
contains only five characters. Check `len(word)` first or use a slice when
the length may vary.

**Expecting a method to change a string in place.** `name.lower()` returns a
new value. Save it if you need it later: `name = name.lower()`.

**Calling `join` on the list.** The separator is the string receiver:
`", ".join(words)`. The items must be strings. Convert numbers with `str`
before joining them.

**Assuming `in` checks dictionary values.** For a dictionary, `key in
record` checks its keys. To test a value, iterate over values or look up a
specific key.

**Indexing a missing dictionary key.** `record["age"]` raises `KeyError` if
the key is absent. Use `"age" in record` or `record.get("age", default)` when
the key is optional.

## Try it yourself 1

Clean the outside spaces from a phrase, lowercase it, and split it into words.

**Solution program:**

```blaze
phrase = "  RED blue  "
words = phrase.strip().lower().split()
print(words)
print("-".join(words))
```

Expected output:

```text
["red", "blue"]
red-blue
```

The chain removes the edge spaces, changes case, and splits on the remaining
space. `join` then places a hyphen between the two words.

## Try it yourself 2

Create a dictionary of two game scores. Check for the `"Mira"` key, then print
each player's score.

**Solution program:**

```blaze
scores = {"Mira": 8, "Noah": 11}
print("Mira recorded a score:", "Mira" in scores)
for player in scores {
    print(player, scores[player])
}
```

Expected output:

```text
Mira recorded a score: true
Mira 8
Noah 11
```

The membership test checks a key. The loop retrieves each score with the key
it is currently visiting.
