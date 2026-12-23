# Control flow

The condition of an `if` and the subject of a `match` are written in parentheses, and the blocks they choose between always have braces. There is no way to write a one-line branch without them.

## if

`if` is an expression: both branches are blocks, and the one that runs gives the value.

```aipl
fn sign(n: i64) -> i64 {
    if (n > 0) { 1 } else if (n < 0) { -1 } else { 0 }
}.test({
    assert(sign(9) == 1);
    assert(sign(-4) == -1);
    assert(sign(0) == 0);
})
```

An `if` with no `else` has no value, so it is written as a statement, ending in `;`. The branch it runs is free to change variables, which an `if` whose value is used may not.

### if let

`if (let pattern = value)` runs its block only when the value has the shape the pattern describes, and the names the pattern introduces are there inside it. This is how an optional is opened:

```aipl
fn first_or_zero(xs: i64[]) -> i64 {
    if (let some(x) = xs.first()) { x } else { 0 }
}.test({
    assert(first_or_zero([7, 8]) == 7);
    assert(first_or_zero([]) == 0);
})
```

### let else

When the failing case should leave the function, `let .. else` says that without nesting everything after it. The `else` block must end the function (usually with `return`):

```aipl
fn double_first(xs: i64[]) -> i64 {
    let some(x) = xs.first() else { return 0; };
    x * 2
}.test({
    assert(double_first([21, 1]) == 42);
    assert(double_first([]) == 0);
})
```

## match

`match` compares a value against patterns from top to bottom and runs the first arm that fits. Patterns are the subject of the [next chapter](guide-pattern-matching.html), and one thing about them matters here: **a match must cover every possibility.** A missing case is a compile error that names the case you forgot.

```aipl
variant Light = Red | Yellow | Green

fn seconds(light: Light) -> i64 {
    match (light) {
        Red => 30,
        Yellow => 3,
        Green => 25,
    }
}.test({
    assert(seconds(Yellow) == 3);
})
```

## Loops

`for` goes through the elements of an array, a string's characters, or a range. A range and a position count in `u64`, so the totals below are annotated: a bare `0` would make an `i64`, and a variable keeps the type it was given.

```aipl
fn sum_of_squares(n: u64) -> u64 {
    mut total: u64 = 0;
    for (let i : 1..n + 1) {
        set total += i * i;
    }
    total
}.test({
    assert(sum_of_squares(3) == 14);
})
```

Give `for` two names to get the position along with the element:

```aipl
fn weighted(xs: u64[]) -> u64 {
    mut total: u64 = 0;
    for (let i, x : xs) {
        set total += i * x;
    }
    total
}.test({
    assert(weighted([5, 5, 5]) == 15);
})
```

`while` repeats a block while its condition holds, and `while (let ..)` keeps going while a pattern keeps matching:

```aipl
fn countdown(start: i64) -> i64[] {
    mut out = [];
    mut n = start;
    while (n > 0) {
        set out.push(n);
        set n--;
    }
    out
}.test({
    assert(countdown(3) == [3, 2, 1]);
})
```

```aipl
fn drain(xs: i64[]) -> i64 {
    mut rest = xs;
    mut total = 0;
    while (let some(x) = rest.last()) {
        set total += x;
        set rest = rest.drop_last();
    }
    total
}.test({
    assert(drain([1, 2, 3]) == 6);
})
```

`continue;` skips to the next turn of the loop, and `return value;` leaves the whole function. Most loops that build up an array or search for something are better as `map`, `filter`, `find_if` and the like, and `aipl check` says so when it sees one written out by hand.

## Early returns, and the `?` shortcut

`return x;` returns from anywhere in a function, but the commonest early exit has its own mark. Putting `?` after an expression whose type is an optional or a result *unwraps* it, and if it was `none` or an error, returns that from the function on the spot:

```aipl
fn sum_of_two(a: str, b: str) -> i64? {
    let x = a.int_parse()?;
    let y = b.int_parse()?;
    some(x + y)
}.test({
    assert(sum_of_two("4", "5")? == 9);
    assert(sum_of_two("4", "five") == none);
})
```

[Optionals and results](guide-optionals-and-results.html) is the chapter about it. One restriction: `?` is for a function whose own return type can hold the failure.
