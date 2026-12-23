# Tests

A function carries its tests in a `.test` block after its body. A block is a list of statements, and `assert(condition)` is the statement that checks something:

```aipl
fn clamp(n: i64, low: i64, high: i64) -> i64 {
    if (n < low) { low } else if (n > high) { high } else { n }
}.test({
    assert(clamp(5, 0, 10) == 5);
    assert(clamp(-3, 0, 10) == 0);
    assert(clamp(99, 0, 10) == 10);
})
```

`aipl check` runs every block in the file or the directory you give it and reports each failed `assert` with its line and the text of the condition. It also type-checks the files and reports any that are not in canonical format. A test that fails, or a file that does not compile, makes `check` exit non-zero.

A block can declare variables, call other functions and define small helper functions of its own. `assert` only does anything in test code.

A test with no single function to belong to, such as one about a language feature, is a top-level `test({ .. })`. It is rare, since a test on a function says what it covers.

## When the answer is an optional

To check that something has a value, and what the value is, unwrap it with `?` inside the `assert`. The test fails when the value is `none` or an error:

```aipl
fn first_even(xs: i64[]) -> i64? { xs.find_if(|x| x % 2 == 0) }.test({
    assert(first_even([1, 4, 6])? == 4);
    assert(first_even([1, 3]) == none);
})
```

## Testing a function with effects

A test block cannot declare an effect, so a function that prints or reads a file is tested against a stand-in for it. See [Effects](guide-effects.html) for more.

## Debugging with `trace`

`trace(expr)` prints the file and line, the text of the expression and its value, and evaluates to that value, so it goes around any subexpression without rearranging anything:

```
fn area(w: i64, h: i64) -> i64 { trace(w) * trace(h) }

shapes.aipl:4 w = 3
shapes.aipl:4 h = 4
```

It needs no import and has no effect, so adding one never changes a signature. The name is reserved: a function, constant or import cannot be called `trace`. `aipl run` allows it, since watching a program run is what it is for. `aipl check` and `aipl build` refuse a file that still calls it, so a `trace` is never left behind. The optimizer may drop one that is not on a path the program takes, so a `trace` that does not print is moved, not reported as a bug.
