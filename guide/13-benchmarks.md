# Benchmarks

A function can say what it *costs*, and have `check` hold it to that. A `.benchmark` block, written beside the `.test` block or in place of it, runs code inside a counting window with `measure`:

```aipl
fn total(xs: i64[]) -> i64 {
    mut sum = 0;
    for (let x : xs) {
        set sum += x;
    }
    sum
}.benchmark({
    assert(measure("ten", [1, 2, 3, 4, 5, 6, 7, 8, 9, 10], total).allocations == 0);
})
```

`measure(label, input, f)` calls `f(input)` once and returns a `Measurement` with four counts: `allocations`, `bytes_allocated`, `peak_live_bytes` and `instructions`. The counts are exact and repeatable, so a claim is an ordinary `assert`. Build the input *outside* the call, since only `f` is measured.

## What to claim

For small code, say the number: `allocations == 0` says more than `allocations < 5`, and few changes touch small code, so the claim seldom needs updating. For code that many changes touch, or when the property is about a comparison, compare two measurements instead, which does not move with the churn:

```aipl
fn starts_big(xs: i64[]) -> bool { xs.first().value_or(0) > 100 }.benchmark({
    let short = measure("three", [500, 1, 2], starts_big);
    let long = measure("seven", [500, 1, 2, 3, 4, 5, 6], starts_big);
    assert(short.instructions == long.instructions);
})
```

That claim says the function looks only at the first element, however long the array is.

## Where benchmarks run

`aipl check` runs benchmarks apart from tests, in a build instrumented to count, and reports a failure the way it reports a test's. A benchmark block cannot use effects, and `aipl run` and `aipl build` leave it out of what they produce. A benchmark with no function to belong to is a top-level `benchmark({ .. })`.

## Looking at a whole program

`aipl report file.aipl` runs the file's `main` once in the same instrumented build and prints its counts, the size of the program, and every function's call count and code size. `--machine` prints them as `key: value` lines, and `-- args` passes the program arguments. It is the quickest way to see what a change did to a program.
