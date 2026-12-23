# Control flow

`if` and `match` are covered in [Expressions](guide-expressions.html). This chapter is repetition and early exit.

## Loops

`for` goes through the elements of an array, a string's characters, or a range. A range and a position count in `u64`, so the total below is annotated: a bare `0` would be an `i64`.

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

`continue;` skips to the next turn of the loop, and `return value;` leaves the whole function.

## Leaving early

When the failing case should leave the function, `let .. else` says so without nesting everything after it. The `else` block must end the function, usually with `return`:

```aipl
fn double_first(xs: i64[]) -> i64 {
    let some(x) = xs.first() else { return 0; };
    x * 2
}.test({
    assert(double_first([21, 1]) == 42);
    assert(double_first([]) == 0);
})
```

The commonest early exit has its own mark. Putting `?` after an expression whose type is an optional or a result *unwraps* it, and if it was `none` or an error, returns that from the function on the spot:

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

See [Optionals and results](guide-optionals-and-results.html) for more.
