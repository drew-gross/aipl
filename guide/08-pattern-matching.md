# Pattern matching

A *pattern* describes the shape of a value and names the parts of it you want. Patterns are how a variant is taken apart, how an optional is opened and how a tuple is split, and they appear in `match`, in `if (let ..)`, in `let .. else`, in `while (let ..)` and in function parameters.

## match

`match` tries its arms from top to bottom. The first whose pattern fits runs, and its expression is the value of the `match`:

```aipl
variant Shape = Circle(r: i64) | Rect(w: i64, h: i64) | Dot

fn sides(shape: Shape) -> i64 {
    match (shape) {
        Circle(..) => 0,
        Rect(..) => 4,
        Dot => 0,
    }
}.test({
    assert(sides(Rect(2, 3)) == 4);
})
```

A match must cover every possibility, and an arm that could never be reached is an error too. This is what makes adding a case to a variant safe: every `match` over it that needs updating is reported.

## What a pattern can be

- A name binds the whole value: `n => n + 1`.
- `_` matches anything and binds nothing.
- A literal (a number, string or character) matches that value, and needs a final `_` or name arm to cover the rest.
- A case name matches that case: `Dot`, `none`. With a payload, the slots are patterns themselves: `Rect(w, h)`, `some(x)`, `ok(value)`.
- `(p, q)` splits a tuple into patterns.
- `[a, b]` matches an array of exactly two elements, and `[first, ..]` one with at least one. `[first, ..rest]` names what the `..` covers: `rest` is an array, or a `str` when the value is one.
- `Point { x, y }` takes a struct's fields.

A name beginning with a capital letter, and `none`, is read as a case, so `Dot` is the case and `dot` is a binder.

### Ignoring parts of a case

`Rect(..)` means "a `Rect`, whatever it carries". When only the first few slots matter, a trailing `..` stands for the rest:

```aipl
variant Shape = Circle(r: i64) | Rect(w: i64, h: i64) | Dot

fn width(shape: Shape) -> i64 {
    match (shape) {
        Circle(r) => r * 2,
        Rect(w, ..) => w,
        Dot => 0,
    }
}.test({
    assert(width(Rect(5, 9)) == 5);
})
```

The `..` comes last, and it has to ignore something.

### Several cases, one arm

`|` joins patterns that share an arm. If they bind names, each alternative has to bind the same ones:

```aipl
variant Shape = Circle(r: i64) | Ring(r: i64) | Dot

fn round_radius(shape: Shape) -> i64 {
    match (shape) {
        Circle(r) | Ring(r) => r,
        Dot => 0,
    }
}.test({
    assert(round_radius(Ring(7)) == 7);
})
```

Two arms with the same body are a `match` with a `|` missing.

### Matching on more than one value

`match` can take several values at once, and an arm is then a tuple of patterns, one for each. The arms still have to cover every combination:

```aipl
fn describe(count: i64, name: str?) -> str {
    match (count, name) {
        (0, none) => "nothing",
        (n, some(label)) => `{n} {label}`,
        (n, none) => `{n}`,
    }
}.test({
    assert(describe(0, none) == "nothing");
    assert(describe(3, some("cats")) == "3 cats");
    assert(describe(3, none) == "3");
})
```

### Arrays

```aipl
fn describe_list(xs: i64[]) -> str {
    match (xs) {
        [] => "empty",
        [only] => `just {only}`,
        [first, ..] => `starts with {first}`,
        _ => "unreachable",
    }
}.test({
    assert(describe_list([]) == "empty");
    assert(describe_list([4]) == "just 4");
    assert(describe_list([4, 5]) == "starts with 4");
})
```

`..rest` binds what follows the elements written before it, so a function can take a list apart one element at a time:

```aipl
fn sum(xs: i64[]) -> i64 {
    match (xs) {
        [first, ..rest] => first + sum(rest),
        _ => 0,
    }
}.test({
    assert(sum([1, 2, 3]) == 6);
    assert(sum([]) == 0);
})
```

`..rest` ends the elements, and only names, `_` and literals may stand before it. A constructor's `..` takes no name.

An array has no fixed number of shapes for the compiler to count, so a match on one always ends with a `_` arm.

## Patterns outside match

The same patterns work wherever a value is bound.

```aipl
variant Shape = Circle(r: i64) | Dot

fn radius_or_zero(shape: Shape) -> i64 {
    if (let Circle(r) = shape) { r } else { 0 }
}

fn radius_or_leave(shape: Shape) -> i64 {
    let Circle(r) = shape else { return -1; };
    r
}.test({
    assert(radius_or_zero(Circle(3)) == 3);
    assert(radius_or_leave(Dot) == -1);
})
```

`if (let ..)` runs its block when the pattern fits. `let .. else` binds the names for the rest of the function, and its `else` block has to leave. A name in a pattern is only in scope where the pattern matched.

### Asking whether, without taking apart

When all that matters is *which* case something is, `matches` gives a `bool`:

```aipl
variant Shape = Circle(r: i64) | Dot

fn is_circle(shape: Shape) -> bool { matches (shape) { Circle(..) } }.test({
    assert(is_circle(Circle(1)));
    assert(!is_circle(Dot));
})
```
