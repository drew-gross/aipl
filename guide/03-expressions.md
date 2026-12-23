# Expressions

Almost everything in AIPL is an expression: it has a value, and it can sit wherever a value can.

## Calls

A call is `f(a, b)`. When the first parameter of a function is called `self`, the same call can be written with the first argument in front: `a.f(b)`. The two are one program, and the method form reads in the order things happen:

```aipl
fn dashed(text: str) -> str {
    text.trim().split(" ").join(sep="-")
}.test({
    assert(dashed("  four score ") == "four-score");
})
```

`join` takes its separator as a *keyword argument*, `sep="-"`: a parameter that has a default is passed by name. See [Functions](guide-functions.html) for more.

## Projection

Calling one method on every element of an array is so common that it has a short form. `xs$f()` means `xs.map(|x| x.f())`, and `xs$field` means `xs.map(|x| x.field)`:

```aipl
fn lengths(words: str[]) -> u64[] { words$len() }.test({
    assert(lengths(["a", "bcd", ""]) == [1, 3, 0]);
})
```

## Ranges and slices

`a..b` is the positions from `a` up to but not including `b`. An array or a string takes it as a slice, and leaving out an end means the start or the finish: `xs[..2]` is the first two elements and `xs[2..]` is the rest.

```aipl
fn middle(xs: i64[]) -> i64[] { xs[1..3] }.test({
    assert(middle([1, 2, 3, 4]) == [2, 3]);
})
```

A range is also a value you can loop over. See [Control flow](guide-control-flow.html) for more.

## Spreading into an array

`..` in front of a value inside `[ ]` places its elements there:

```aipl
fn surround(xs: i64[]) -> i64[] { [0, ..xs, 0] }.test({
    assert(surround([1, 2]) == [0, 1, 2, 0]);
})
```

## Lambdas

`|x| x + 1` is a function with no name. Its parameters go between bars, and its body is one expression or a block in braces. It can read the variables around it.

```aipl
fn add_to_all(xs: i64[], n: i64) -> i64[] { xs.map(|x| x + n) }.test({
    assert(add_to_all([1, 2, 3], 10) == [11, 12, 13]);
})
```

A function's own name is also a value, so `xs.map(double)` passes one without a lambda. The type of a function value is written `(A) -> B`.

## Blocks have a value

A block is statements followed by an optional last expression, written without a `;`, and that expression is the block's value. The body of a function is a block, and so are the branches of an `if` or a `match`. A `{ .. }` standing by itself is not a value.

## if

The condition is written in parentheses and each branch is a block with braces. The branch that runs gives the value of the `if`:

```aipl
fn sign(n: i64) -> i64 {
    if (n > 0) { 1 } else if (n < 0) { -1 } else { 0 }
}.test({
    assert(sign(9) == 1);
    assert(sign(-4) == -1);
    assert(sign(0) == 0);
})
```

An `if` with no `else` has no value, so it is a statement and ends in `;`.

`if (let pattern = value)` runs its block only when the value has the shape the pattern describes, and the names the pattern introduces are there inside it. This is how an optional is opened:

```aipl
fn first_or_zero(xs: i64[]) -> i64 {
    if (let some(x) = xs.first()) { x } else { 0 }
}.test({
    assert(first_or_zero([7, 8]) == 7);
    assert(first_or_zero([]) == 0);
})
```

## match

`match` compares a value against patterns from top to bottom and runs the first arm that fits. A match must cover every possibility, and the error for a missing one names it:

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

See [Pattern matching](guide-pattern-matching.html) for more.

## An expression that is used, and one that is not

A construct is either computed for its value or run for its effect, and which one is written in the code: a construct run for its effect ends in a `;`.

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

The rule underneath is that **an expression may not also change a variable**. The `if` above changes `evens`, so it is a statement, and says so with its `;`. An `if` or `match` whose value is used, as in `let v = match ..`, can compute what it likes but cannot assign to anything outside itself.
