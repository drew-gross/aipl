# Programs and files

AIPL is a small, statically typed language with value semantics: every value is its own, and passing one around never lets two names change the same thing behind each other's back. A program is one or more files, and a file is a list of items: imports, functions, structs, variants and constants.

This chapter is the shape of a file. The ones after it are what goes inside.

## A first program

```aipl
import { print, wrapping_add as + } from builtins;

fn main() !prints {
    print(`{1 + 2}`);
}
```

`fn main()` is where a program starts, and `aipl run` builds it and runs it. The `!prints` after the parameters is an *effect*: `main` says up front that it writes to the terminal. A function that prints, reads a file or reads the clock has to say so, and so does everything that calls it ([Tests and effects](guide-tests-and-effects.html) says how a test stands in for one). The backticks make a template string, where `{1 + 2}` is replaced by what it computes.

Most files have no `main` at all. A library is functions, and a function carries its tests with it:

```aipl
pub fn succ(n: i64) -> i64 { n + 1 }.test({
    assert(succ(1) == 2);
    assert(succ(-1) == 0);
})
```

`aipl check` finds every `.test` block in a file or a directory, runs it, and reports what failed. It is the test runner, the type checker and the formatter's gatekeeper at once: a file that is not in canonical format is a `check` failure too, and `aipl check --fix` rewrites it.

## Names come from imports

Nothing is in scope unless the file imported it. That includes the standard library, which is one of three places a name can come from:

```aipl
import { print, map } from builtins;
import { helper } from "./other.aipl";
import { parse } from json;
```

- `from builtins` is the compiler's own library of functions on text, arrays, optionals and the rest.
- `from "./other.aipl"` is another file of the project, named by a path relative to this one.
- `from json` (a bare word, not a quoted path) is a library: a group of related names that ship with the compiler.

An unused import is an error, and `aipl check --fix` removes it for you.

### Operators are imported too

Operators are ordinary functions with a spelling, and a file has to import the spelling it uses, *aliased*: `wrapping_add as +`. There is no bare `import { + }`.

```aipl
import { equal as ==, wrapping_add as + } from builtins;

fn is_three(a: i64, b: i64) -> bool { a + b == 3 }.test({
    assert(is_three(1, 2));
})
```

The alias is where a choice lives. Addition can wrap around on overflow (`wrapping_add`) or stop at the largest value (`saturating_add`), and the file says which it means by what it imports. A reader never has to know a default. [Expressions](guide-expressions.html) lists them all.

The functions behind the operators can also be called by name once imported, so `equal(a, b)` and `a == b` are the same program.

The example blocks in the rest of this guide leave their `import` lines out, so that the code is the part you read. Every name in them is one a real file would import.

## Items

A file's top level holds:

- `fn`: a function (see [Functions](guide-functions.html)).
- `struct` and `variant`: new types (see [Structs and variants](guide-structs-and-variants.html)).
- `let NAME = value;`: a constant, computed once.
- `import`: as above.

Items are private to their file unless marked `pub`, and only a `pub` item can be imported by another file. That includes types and constants: `pub struct Point { .. }` and `pub let LIMIT = 100;`.

```aipl
let LIMIT = 100;

fn clamped(n: i64) -> i64 {
    if (n > LIMIT) { LIMIT } else { n }
}.test({
    assert(clamped(250) == 100);
    assert(clamped(7) == 7);
})
```

## Comments and documentation

`//` starts an ordinary comment, which runs to the end of the line.

`#` starts a *documentation* comment. A run of `#` lines directly above an item documents it, and the docs site you are reading is built from them. A blank line under the block detaches it, and a detached block at the very top of a file documents the *file*:

```aipl
# What this file is for. It is the first thing the docs page for the file shows.

import { print } from builtins;

# Prints a greeting. The blank line above is what keeps this block attached
# to `greet` rather than to the file.
pub fn greet(name: str) !prints { print(`hello {name}`); }
```

Doc text is prose with a few habits the docs site understands: blank-line paragraphs, `` `code spans` ``, `- ` lists and `**bold**` text.

## Formatting

There is one canonical layout. The formatter decides line breaks, so there is nothing to configure and nothing to argue about in review: `aipl check --fix` rewrites a file into it, and a file in any other layout fails `check`. Editors can run it on save.
