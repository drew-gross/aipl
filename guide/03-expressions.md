# Expressions

Almost everything in AIPL is an expression: it has a value, and it can sit wherever a value can. This chapter is the small ones: operators, calls, ranges, lambdas. The larger ones, `if` and `match`, have a chapter of their own.

## Arithmetic says what happens at the edge

An integer has a largest and a smallest value, and what `+` does beyond them is a choice. AIPL does not pick one for you: the operator a file imports says which it means.

| operator | import | what it does at the edge |
|---|---|---|
| `+` | `wrapping_add` or `saturating_add` | wraps around, or stops at the largest value |
| `-` | `wrapping_sub` or `saturating_sub` | the same, downward |
| `*` | `wrapping_mul` | wraps around |
| `/` | `saturating_divide` | truncates toward zero; dividing by zero gives the largest value |
| `%` | `saturating_remainder` | the remainder of that division; by zero it gives the dividend back |

Every operator is a function with a name, so the other flavour is one call away, and the choices can sit side by side:

```aipl
fn at_the_edge() -> u8[] {
    let top: u8 = 250;
    [wrapping_add(top, 10), saturating_add(top, 10)]
}.test({
    assert(at_the_edge() == [4, 255]);
})
```

These operations never abort the program. Division by zero, overflow and an out-of-range index all have an answer of a defined type, so a function called with the worst input still returns. The chapter on [optionals and results](guide-optionals-and-results.html) is how a program asks about those cases instead of getting the default.

### The rest of the operators

- Comparison: `==`, `!=`, `<`, `>`, `<=`, `>=`. Equality compares by value all the way down, so arrays, tuples, structs and variants compare as the things they contain.
- Logic: `&&`, `||` and `!`.
- Unary minus is `wrapping_negate` or `saturating_negate`, imported as `-`. A file has only one `-`, so a file that subtracts writes `0 - x` or `x.wrapping_negate()` for the other. A minus written against a digit is not an operator at all: `-5` is one number.
- Changing a `mut` variable has shorter forms: `set n += 1;`, and `set n++;` for adding one. These are statements, and each is imported under its own spelling.

Precedence is the usual one: `*`, `/` and `%` bind tighter than `+` and `-`, which bind tighter than comparison, and comparison tighter than `&&` and `||`. Parentheses group.

```aipl
fn precedence() -> bool { 1 + 2 * 3 == 7 && !(4 < 3) }.test({
    assert(precedence());
})
```

## Calls

A call is `f(a, b)`. When the first parameter of a function is called `self`, the same call can be written with the first argument in front: `a.f(b)`. The two are one program, and the method form reads in the order things happen:

```aipl
fn dashed(text: str) -> str {
    text.trim().split(" ").join(sep="-")
}.test({
    assert(dashed("  four score ") == "four-score");
})
```

`join` takes its separator as a *keyword argument*, `sep="-"`: a parameter that has a default is passed by name. [Functions](guide-functions.html) has the rest.

### Doing a call to every element

Calling one method on every element of an array is so common that it has a short form. `xs$f()` means `xs.map(|x| x.f())`, and `xs$field` means `xs.map(|x| x.field)`:

```aipl
fn lengths(words: str[]) -> u64[] { words$len() }.test({
    assert(lengths(["a", "bcd", ""]) == [1, 3, 0]);
})
```

## Ranges and slices

`a..b` is the positions from `a` up to but not including `b`. It is a value you can loop over, and an array or a string takes it as a slice. Leaving out an end means the start or the finish: `xs[..2]` is the first two, `xs[2..]` is the rest.

```aipl
fn rotated(xs: i64[]) -> i64[] { [..xs[2..], ..xs[..2]] }.test({
    assert(rotated([1, 2, 3, 4]) == [3, 4, 1, 2]);
})
```

The `..` in front of a value inside `[ ]` *spreads* it: its elements are placed there. A spread works for an array, and for an optional, which is zero or one elements:

```aipl
fn with_extra(xs: i64[], extra: i64?) -> i64[] { [0, ..xs, ..extra] }.test({
    assert(with_extra([1, 2], some(3)) == [0, 1, 2, 3]);
    assert(with_extra([1, 2], none) == [0, 1, 2]);
})
```

## Lambdas

`|x| x + 1` is a function with no name. Its parameters go between bars, and its body is one expression or a block in braces. It can read the variables around it, and one that sets a `mut` variable from outside needs that variable to be `mut`.

```aipl
fn add_to_all(xs: i64[], n: i64) -> i64[] { xs.map(|x| x + n) }.test({
    assert(add_to_all([1, 2, 3], 10) == [11, 12, 13]);
})
```

A function's own name is also a value, so `xs.map(double)` passes one without a lambda. The type of a function value is written `(A) -> B`, with the parameter types in the parentheses.

## Blocks have a value

A block is statements followed by an optional last expression, written without a `;`, and that expression is the block's value. The body of a function is a block, and so are the arms of an `if` or a `match`:

```aipl
fn tidy(text: str) -> str {
    let trimmed = text.trim();
    if (trimmed.is_empty()) { "(blank)" } else { trimmed }
}.test({
    assert(tidy("  ") == "(blank)");
    assert(tidy(" x ") == "x");
})
```

There is no loose block expression: a `{ .. }` standing by itself is not a value. A block belongs to the `if`, `match`, `for`, function or lambda that holds it.

## An expression that is used, and one that is not

A construct is either computed for its value or run for its effect, and which is written in the code. The first has its value used; the second ends in a `;`.

```aipl
fn count_evens(xs: i64[]) -> i64 {
    mut evens = 0;
    for (let x : xs) {
        if (x % 2 == 0) { set evens++; };
    }
    evens
}.test({
    assert(count_evens([1, 2, 3, 4]) == 2);
})
```

The rule underneath: **an expression may not also change a variable**. The `if` above changes `evens`, so it is a statement, and it says so with its `;`. An `if` whose value is used, as in `let v = if (..) { .. } else { .. }`, can compute what it likes but can't assign to anything outside itself. When a line says `let v = match ..`, the whole effect of it is that it computed `v`.
