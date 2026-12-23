# Strings and characters

A `str` is text, and a `char` is one character of it. A string is a value like any other: you never change one in place, you make another.

## Writing a string

`"text"` is a string and `'x'` is a character. A string in backticks is a *template*: `{expr}` inside it is replaced by the value of the expression.

```aipl
fn describe(name: str, scores: i64[]) -> str {
    `{name} scored {scores.len()} times, first {scores.first()}: {scores}`
}.test({
    assert(describe("bo", [3, 9, 4]) == "bo scored 3 times, first some(3): [3, 9, 4]");
})
```

A string or a character goes in as it is, without quotes, and anything else goes in as its text form. An interpolation can hold any expression, including another template. Templates are how strings are built: no operator joins two strings. For a list of pieces there is `join`, and arrays are joined with spreads, `[..a, ..b]`.

## Looking inside a string

A string goes wherever a list of characters can, so you can loop over one, take a slice and ask how long it is:

```aipl
fn count_vowels(text: str) -> i64 {
    mut count = 0;
    for (let c : text) {
        if (c == 'a' || c == 'e' || c == 'i' || c == 'o' || c == 'u') { set count++; };
    }
    count
}.test({
    assert(count_vowels("education") == 5);
})
```

A position in a string gives a `char?`, `none` past the end, and a slice gives a `str`: `text[0..3]` is the first three characters and `text[3..]` is the rest.

## What there is to call

- `len()`, `is_empty()`, `trim()`, `starts_with(s)`, `ends_with(s)`, `contains(s)`.
- `split(sep)` makes a `str[]`, and `words()` splits on whitespace and drops the empty pieces.
- `join(sep=", ")` makes one string of an array of them. It also takes `final_sep=" and "` and `only_sep=" and "` for writing lists in English.
- `int_parse()` makes an `i64?`.
- `to_str()` is the text form of anything, and it is what `{expr}` uses.

```aipl
fn tidy_list(line: str) -> str {
    line.split(",")$trim().join(sep=", ", final_sep=" and ")
}.test({
    assert(tidy_list("a ,b,  c") == "a, b and c");
})
```

## Escapes and the other literal forms

There are four forms for a string, because text sometimes needs to hold quotes, backslashes or braces, and no single form is good at all three.

| written | escapes | `{expr}` inside | dedented |
|---|---|---|---|
| `"text"` | yes | no | no |
| `"""text"""` | none, taken as written | no | yes |
| `` `text` `` | yes | yes | no |
| ```` ```text``` ```` | only `\{` and `\}` | yes | yes |

An escape is a backslash and one more character: `\n` is a newline, `\t` a tab, `\\` a backslash, and `\"` a quote in `"text"`, or `` \` `` in a backtick string. In a template a literal brace is `\{` or `\}`, since a bare `{` starts an interpolation. A backslash before a character the form does not know is a compile error, not a literal backslash. A character is written `'x'`, takes the same escapes as `"text"` plus `\'`, and has to be exactly one character.

The triple forms are for text full of the characters the other forms would make you escape (JSON, patterns, expected output). A blank first line and a blank last line are dropped, and the indentation the lines have in common is stripped, so the text can be indented along with the code around it. A single-line `""" x """` is `"x "`: the leading space is indentation and the trailing one is content. In a raw template a backslash before any character but a brace is content, so ```` ```C:\new``` ```` is `C:\new`.


```aipl
fn config() -> str {
    """
    {"name": "demo", "retries": 3}
    """
}.test({
    assert(config() == `\{"name": "demo", "retries": 3\}`);
})
```
