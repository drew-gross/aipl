# Optionals and results

A function that might not have an answer says so in its type, and the caller has to deal with it. There are two types for that, and the difference between them is whether the *reason* matters.

## Optionals: there might be nothing

`T?` is either `some(x)`, holding a `T`, or `none`. Lookups that can come up empty return one:

```aipl
fn longest_word(text: str) -> str? {
    text.words().find_if(|word| word.len() > 5)
}.test({
    assert(longest_word("a remarkable day")? == "remarkable");
    assert(longest_word("a day") == none);
})
```

The ways to deal with one, from the most to the least common:

- Give it a default: `maybe.value_or(0)`.
- Test it: `maybe.is_some_and(|x| x > 3)`.
- Open it: `if (let some(x) = maybe) { .. } else { .. }`, or `match`.
- Pass the absence along: `maybe?`, below.
- Change what is inside it, if anything is: `maybe.map(|x| x + 1)`.

```aipl
fn describe(age: i64?) -> str {
    let next = age.map(|years| years + 1).value_or(0);
    `next year: {next}`
}.test({
    assert(describe(some(41)) == "next year: 42");
    assert(describe(none) == "next year: 0");
})
```

### Spreading an optional

In an array literal, an optional spreads as zero or one elements, which is how a list is built from parts that may be missing:

```aipl
fn tags(primary: str, secondary: str?) -> str[] { [primary, ..secondary] }.test({
    assert(tags("a", some("b")) == ["a", "b"]);
    assert(tags("a", none) == ["a"]);
})
```

## Results: there might be a reason

`T!E` is either `ok(x)`, holding a `T`, or `err(e)`, holding an `E` that says what went wrong. Use one when the caller can act on the reason, or at least show it:

```aipl
fn parse_port(text: str) -> i64!str {
    let some(port) = text.int_parse() else {
        return err(`{text} is not a number`);
    };
    if (port > 65535) { err(`{port} is out of range`) } else { ok(port) }
}.test({
    assert(parse_port("8080")? == 8080);
    assert(parse_port("80x") == err("80x is not a number"));
    assert(parse_port("99999") == err("99999 is out of range"));
})
```

`value_or_err` turns an optional into a result by saying what the missing value means, which is how the `else` branch above is often better written. A result is opened with `match`, with `if (let ok(x) = ..)`, or with the helpers `map_ok` and `map_err`, which change one side and leave the other alone:

```aipl
fn doubled(text: str) -> i64!str {
    let number = text.int_parse().value_or_err(`{text} is not a number`);
    number.map_ok(|n| n * 2)
}

fn doubled_for_users(text: str) -> i64!str {
    doubled(text).map_err(|reason| `cannot double: {reason}`)
}.test({
    assert(doubled_for_users("21")? == 42);
    assert(doubled_for_users("x") == err("cannot double: x is not a number"));
})
```

## The `?` operator

`?` after an expression whose type is `T?` or `T!E` *unwraps* it. If the value was `some(x)` or `ok(x)`, the expression is `x`. If it was `none` or `err(e)`, the function returns that straight away.

```aipl
fn sum_of_three(a: str, b: str, c: str) -> i64? {
    let x = a.int_parse()?;
    let y = b.int_parse()?;
    let z = c.int_parse()?;
    some(x + y + z)
}.test({
    assert(sum_of_three("1", "2", "3")? == 6);
    assert(sum_of_three("1", "two", "3") == none);
})
```

The function's own return type has to be able to hold the failure: `?` on an optional goes in a function that returns an optional, and `?` on a result goes in one that returns a result with the same error type. To change the error on the way out, use `map_err` first.

In a test, `?` has a use of its own. `assert(f()? == 3)` unwraps the value to compare it, and fails the test when `f` gave `none` or an error. It is how a test says "this has a value, and it is 3".

## Doing something to a list of things that might fail

When each element of an array is turned into an optional or a result, there are three things you might want, and each has a function:

- `collect_some` and `collect_ok` keep what worked and drop the rest.
- `try_map` stops at the first failure and gives it back, or gives the whole list of successes.

```aipl
fn present_numbers(words: str[]) -> i64[] { words$int_parse().collect_some() }

fn all_numbers(words: str[]) -> i64[]!str {
    words.try_map(|word| word.int_parse().value_or_err(`{word} is not a number`))
}.test({
    assert(present_numbers(["1", "x", "3"]) == [1, 3]);
    assert(all_numbers(["1", "2"])? == [1, 2]);
    assert(all_numbers(["1", "x", "3"]) == err("x is not a number"));
})
```
