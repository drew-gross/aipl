# Math

## Integers have an edge

An integer has a largest and a smallest value, and what `+` does beyond them is a choice. AIPL does not pick one for you: the operator a file imports says which it means.

| operator | import | what it does at the edge |
|---|---|---|
| `+` | `wrapping_add` or `saturating_add` | wraps around, or stops at the largest value |
| `-` | `wrapping_sub` or `saturating_sub` | the same, downward |
| `*` | `wrapping_mul` | wraps around |
| `/` | `saturating_divide` | truncates toward zero |
| `%` | `saturating_remainder` | the remainder of that division |

Every operator is a function with a name, so the other flavour is one call away, and both can be used side by side:

```aipl
fn at_the_edge() -> u8[] {
    let top: u8 = 250;
    [wrapping_add(top, 10), saturating_add(top, 10)]
}.test({
    assert(at_the_edge() == [4, 255]);
})
```

None of these abort the program. Dividing by zero gives the largest value, and the remainder by zero gives the dividend back. See [Optionals and results](guide-optionals-and-results.html) for asking about such cases instead of taking the default.

```aipl
fn edge_cases(n: i64) -> i64[] { [7 / n, 7 % n, -7 / 2, -7 % 2] }.test({
    assert(edge_cases(0) == [9223372036854775807, 7, -3, -1]);
})
```

## Comparison and logic

- Comparison: `==`, `!=`, `<`, `>`, `<=`, `>=`. Equality compares by value all the way down, so arrays, tuples, structs and variants compare as the things they contain.
- Logic: `&&`, `||` and `!`.

## Negation and changing a variable

- Unary minus is `wrapping_negate` or `saturating_negate`, imported as `-`. A file has only one `-`, so a file that subtracts writes `0 - x` or `x.wrapping_negate()` for the other. A minus written against a digit is not an operator: `-5` is one number.
- `set n += 1;` changes a `mut` variable, and `set n++;` adds one. Each is a statement, imported under its own spelling.

## min and max

`a.min(b)` and `a.max(b)` give the smaller and the larger of two values of any ordered type:

```aipl
fn clamp(n: i64, low: i64, high: i64) -> i64 { n.max(low).min(high) }.test({
    assert(clamp(15, 0, 10) == 10);
    assert(clamp(-5, 0, 10) == 0);
    assert(clamp(4, 0, 10) == 4);
})
```

## Precedence

`*`, `/` and `%` bind tighter than `+` and `-`, which bind tighter than comparison, and comparison binds tighter than `&&` and `||`. Parentheses group.

```aipl
fn precedence() -> bool { 1 + 2 * 3 == 7 && !(4 < 3) }.test({
    assert(precedence());
})
```

## Floating point

Floating point numbers are their own family, and never mix with integers. A file imports the type and the operators for it, which have their own names:

```aipl
import { IEEE754Float64 as Float, float_mul as *, float_equal as ==, to_float } from builtins;

fn area(width: Float, height: Float) -> Float { width * height }.test({
    assert(area(1.5, 4.0) == 6.0);
    assert(3.to_float() * 2.0 == 6.0);
})
```

`render` turns a float into text with a chosen number of digits: `x.render(digits=2)`.
