# Functions

A function has a name, typed parameters, a return type and a body. The body is a block, and the value of its last expression is what the function returns.

```aipl
fn area(width: i64, height: i64) -> i64 { width * height }.test({
    assert(area(3, 4) == 12);
})
```

`return value;` leaves early from anywhere. A function with no `->` returns nothing, and its body is statements.

Both the parameters and the return type are always written. A signature is the documentation of what a function takes and gives, so it is never left for the compiler to guess.

## Effects

A function that touches the world outside the program lists what it touches after its parameters: `!prints`, `!read_files`, `!write_files` and so on. The list goes in front of the `->`.

```aipl
fn announce(count: i64) !prints -> i64 {
    print(`{count} items`);
    count
}
```

Whatever calls `announce` has to list `!prints` as well, all the way up to `main`. The signature therefore tells you everything a call might do, and a function with no effects is one that can be called anywhere and any number of times. Every effect can be replaced in a test with a stand-in, which is how a test checks what a function prints without printing it. The last chapter, [Tests and effects](guide-tests-and-effects.html), shows how.

## Methods

A function whose first parameter is called `self` can be called with that argument in front, `value.f(args)`, as well as `f(value, args)`. There is no separate idea of a method: the two spellings are one call. A function that answers yes or no about its subject is named `is_something`, which reads well as a method:

```aipl
fn is_even(self: i64) -> bool { self % 2 == 0 }

fn evens(xs: i64[]) -> i64[] { xs.filter(is_even) }.test({
    assert(is_even(4));
    assert(!7.is_even());
    assert(evens([1, 2, 3, 4]) == [2, 4]);
})
```

## Default and keyword arguments

A parameter can have a default. It then becomes a *keyword* parameter: the caller can leave it out, and when it is passed it is passed by name, after the positional arguments.

```aipl
fn pad_with(text: str, width: u64 = 6, fill: str = ".") -> str {
    mut out = text;
    while (out.len() < width) {
        set out = `{out}{fill}`;
    }
    out
}.test({
    assert(pad_with("ab") == "ab....");
    assert(pad_with("ab", width=3) == "ab.");
    assert(pad_with("ab", fill="-", width=4) == "ab--");
})
```

A keyword argument may appear in any order, and a positional argument after a keyword one is an error. A default is evaluated when the call is made, and it can read the parameters before it.

## Generic functions

A function over many types names a *type parameter* in angle brackets and says what it needs from it. `T: any` needs nothing, `T: ord` needs ordering (`<`, `>`), and `T: variant` needs a variant.

```aipl
fn larger<T: ord>(a: T, b: T) -> T { if (a > b) { a } else { b } }.test({
    assert(larger(3, 9) == 9);
    assert(larger("pear", "apple") == "pear");
})
```

The type is worked out from the arguments, and a `T[]` parameter takes an array of whatever there is. When nothing could tell the compiler (a call that passes no value of the type), you name it yourself: `f::<i64>()`.

## Functions are values

A function's name is a value, with a type written `(A, B) -> C`. A parameter of that type takes a function by name or a lambda, which is a function written where it is used:

```aipl
fn twice(f: (i64) -> i64, x: i64) -> i64 { f(f(x)) }

fn add_three(n: i64) -> i64 { n + 3 }.test({
    assert(twice(add_three, 1) == 7);
    assert(twice(|n| n * n, 3) == 81);
})
```

A lambda sees the variables around it, and can change a `mut` one of them.

## Taking a value apart in the parameter list

A parameter can be a pattern in place of a name, for a struct or a variant case. It saves a line, and it says which fields the function reads:

```aipl
struct Size { width: i64, height: i64 }

fn perimeter(Size { width, height }) -> i64 { 2 * (width + height) }.test({
    assert(perimeter(Size { width: 3, height: 4 }) == 14);
})
```

## Recursion

A function may call itself, and so may two that call each other. A call in tail position is run as a loop, so a function that counts down a million times does not run out of stack:

```aipl
fn sum_to(n: i64, acc: i64) -> i64 {
    if (n == 0) { acc } else { sum_to(n - 1, acc + n) }
}.test({
    assert(sum_to(10, 0) == 55);
})
```
