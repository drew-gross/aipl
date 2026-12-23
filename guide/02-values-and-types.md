# Values and types

Every expression has a type, and the compiler works every one of them out before the program runs. A mismatch is an error at the line that caused it.

## The basic types

- Integers: `i8 i16 i32 i64` and `u8 u16 u32 u64`, signed and unsigned, by width. An integer literal takes the type its context asks for, so `let small: u8 = 200;` is a `u8`, and it is an `i64` when nothing asks.
- `bool`: `true` and `false`.
- `char`: one character, written in single quotes, like `'x'`.
- `str`: text, written in double quotes or backticks. See [Strings](guide-strings.html).
- Floating point numbers, a separate family that never mixes with integers. See [Math](guide-math.html).
- `()`: the unit type, the type of "nothing to return".

## Optionals and results

Two more types are everywhere, so they have their own spelling:

- `T?`: a `T`, or nothing. A value is `some(x)` or `none`.
- `T!E`: a `T`, or an error of type `E`. A value is `ok(x)` or `err(e)`.

See [Optionals and results](guide-optionals-and-results.html) for more.

## Collections

| type | what it holds | written |
|---|---|---|
| `T[]` | an array of `T` | `[1, 2, 3]` |
| `(A, B)` | a tuple, a fixed group of mixed types | `(1, "one")` |
| `#{T}` | a set | `#{1, 2, 3}` |
| `#{K: V}` | a dictionary | `#{"a": 1, "b": 2}` |
| `T[,]` | a two-dimensional grid | built with `grid_of` |
| `(A) -> B` | a function | `\|n\| n + 1` |

An array's length is part of the value, not the type, and `xs.len()` is a `u64`. Arrays keep the order they were built in.

```aipl
fn sizes() -> u64[] {
    let numbers = [10, 20, 30];
    let (count, label) = (3, "three");
    let seen = #{3, 1, 2};
    let ages = #{"ann": 31, "bo": 28};
    [numbers.len(), count, label.len(), seen.to_array().len(), ages.len()]
}.test({
    assert(sizes() == [3, 3, 5, 3, 2]);
})
```

## Variables

`let` binds a name once. `mut` makes a binding that can change, and `set` changes it:

```aipl
fn total(xs: i64[]) -> i64 {
    mut sum = 0;
    for (let x : xs) {
        set sum += x;
    }
    sum
}.test({
    assert(total([1, 2, 3]) == 6);
})
```

Only a `mut` binding can be assigned to. `set` also reaches inside one: `set point.x = 3;` changes a field, and `set count++;` adds one.

### Methods that change their receiver

Some methods change the value they are called on: `push` adds an element to an array, and `insert` adds one to a set. Such a method is declared with `mut self`, and a call to it is a statement written with `set`, on a `mut` binding:

```aipl
fn running_totals(xs: i64[]) -> i64[] {
    mut totals: i64[] = [];
    mut sum = 0;
    for (let x : xs) {
        set sum += x;
        set totals.push(sum);
    }
    totals
}.test({
    assert(running_totals([1, 2, 3]) == [1, 3, 6]);
})
```

A `mut self` method returns nothing, and what it changes is the variable it was called on. You can write your own:

```aipl
struct Counter { n: i64 }

fn bump(mut self: Counter, by: i64) {
    set self.n += by;
}.test({
    mut counter = Counter { n: 0 };
    set counter.bump(5);
    set counter.bump(10);
    assert(counter.n == 15);

    let original = Counter { n: 1 };
    assert(bump(original, 7).n == 8);
    assert(original.n == 1);
})
```

Called as a plain function, as in `bump(original, 7)` at the end of the test, nothing is changed: the argument is copied, the copy is changed, and the copy is the value of the call. That form works on a `let` binding.

### Values are values

Assigning a value to another name never makes the two share anything. Changing one afterwards leaves the other as it was:

```aipl
fn copy_and_extend() -> i64[] {
    let original = [1, 2];
    mut copy = original;
    set copy.push(3);
    original
}.test({
    assert(copy_and_extend() == [1, 2]);
})
```

That holds for every type, arrays and structs included, and it is why a function you call can never change a variable you passed it. Copies are elided by the compiler when possible.

## Type annotations

Types are written where information would otherwise be missing: on function parameters and return values, and wherever a literal could be one of several types. Everything inside a function body is inferred.

```aipl
fn plausible_age(text: str) -> bool {
    let age: i64? = text.int_parse();
    age.is_some_and(|n| n >= 0 && n <= 150)
}.test({
    assert(plausible_age("42"));
    assert(!plausible_age("-3"));
    assert(!plausible_age("forty"));
})
```
