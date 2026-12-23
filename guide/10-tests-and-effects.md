# Tests and effects

Tests are written next to the code they test. Effects are how a function says what it does to the world outside it. This chapter is both, because they meet in one place: a test replaces an effect with a stand-in.

## Tests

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

`aipl check` runs every block in the file or the directory you give it and reports each failed `assert`, with the line and the text of the condition. A file that has a compile error, or tests that fail, is a failed `check`, and nothing else is.

Everything a test needs, it builds itself. A block can declare variables, call other functions and define small helper functions of its own. Because a test can hold anything, a helper that exists only for a test belongs in the test.

A test with no single function to belong to, such as one about a language feature, is a top-level `test({ .. })`. It is rare, since a test on a function says what it covers.

`assert` only does anything in test code.

### When the answer is an optional

To check that something has a value, and what the value is, unwrap it with `?` inside the `assert`. It fails the test when the value is `none` or an error:

```aipl
fn first_even(xs: i64[]) -> i64? { xs.find_if(|x| x % 2 == 0) }.test({
    assert(first_even([1, 4, 6])? == 4);
    assert(first_even([1, 3]) == none);
})
```

## Benchmarks

A function can also say what it *costs*. A `.benchmark` block runs code inside a counting window with `measure`, and what comes back is exact and repeatable: the allocations, the bytes allocated, the peak memory in use and the instructions executed.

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

The claim in a benchmark is held to like a test is, and it is the way to say "this does not allocate" or "this does the same work however big the input is" and have a change that breaks it show up. `aipl report file.aipl` prints the whole program's counts at once.

## Debugging with `trace`

`trace(expr)` prints the file and line, the text of the expression and its value, and evaluates to that value, so it goes around any subexpression without rearranging anything: `trace(width) * trace(height)`. It needs no import and has no effect. `aipl check` and `aipl build` refuse a file that still calls it, so a `trace` can never be left behind by accident.

## Effects

A function that reads a file, prints, reads the clock or the keyboard, or runs another program has to list what it does after its parameters, and so does every function that calls it:

| effect | for |
|---|---|
| `!prints` | writing to the terminal |
| `!read_files`, `!write_files`, `!list_files` | the file system |
| `!read_stdin` | reading input |
| `!clock` | the time |
| `!execute_program` | running another program |

There are a few more, for the terminal, for reading the keyboard a key at a time and for network requests. A function with none of them can be called from anywhere, any number of times, and a program is the sum of what its `main` lists.

A test block cannot declare an effect. That is what makes tests safe to run, and the next section is how a test checks a function that has one.

### Replacing an effect with a stand-in

A `shim` runs a block with the operations of an effect replaced by functions of your own. A shim that wants to remember what it was asked to do sets a variable outside it, and then is a statement, ending in `;`:

```aipl
fn greet(name: str) !prints {
    print(`hello, {name}`);
}.test({
    mut said: str[] = [];
    shim prints {
        print = |text| { set said.push(text); },
        put = |text| { set said.push(text); },
    } {
        greet("ann");
    };
    assert(said == ["hello, ann"]);
})
```

The shim lists every operation of the effect (`prints` has `print` and `put`), and inside its block the function runs as usual but its writes go to the stand-ins. The same is true of every effect: you can run a program against a fake file system, a fixed clock or scripted input, and check what it did without it touching anything.

Some effects have no real implementation at all. `random` is one: a program asks for a number and only a shim, which supplies the generator, can answer. A function that uses it is the same kind of function as any other, and the only way it can run is in a test that provides the shim.
