# Programs and files

AIPL is a statically typed language with value semantics and typed effects: a function's signature says what it does to the world outside the program, as well as what it takes and gives.

## Your first program

```aipl
import { print } from builtins;

fn main() !prints {
    print("Hello, world!");
}
```

`main` is where a program starts. The `!prints` after the parameters is an *effect*: `main` says up front that it writes to the terminal. A function that prints, reads a file or reads the clock has to list it, and so does everything that calls it. See [Effects](guide-effects.html) for more.

A project carries its own compiler: the `aipl` binary is checked in next to `main.aipl`, so everyone builds with the same version. In the project's directory:

```
$ ./aipl run
Hello, world!
```

`./aipl run` builds `main.aipl` and runs it. `./aipl build main.aipl` writes the executable instead.

## Your first library

A file with no `main` is a library: functions that other files can use. Mark what others may use `pub`.

**greeting.aipl**

```
pub fn greeting(name: str) -> str { `Hello, {name}!` }
```

**main.aipl**

```
import { print } from builtins;
import { greeting } from "./greeting.aipl";

fn main() !prints {
    print(greeting("world"));
}
```

The backticks make a template string: `{name}` is replaced by the value. See [Strings](guide-strings.html) for more.

## Names come from imports

Nothing is in scope unless the file imports it, and a name can come from three places:

```
import { print } from builtins;
import { map } from lists;
import { greeting } from "./greeting.aipl";
import { parse } from json;
```

- `from builtins` is the compiler's own library of functions on text, optionals and the rest, and `from lists` its functions that take an array (`map`, `filter`, `len`, `join`, `sort`, and more).
- `from "./greeting.aipl"` is another file of the project, named by a path relative to this one.
- `from json` (a bare word, not a quoted path) is a library that ships with the compiler.

Operators are imported too, under the spelling a file uses, as in `import { equal as == } from builtins;`. See [Math](guide-math.html) for more.

The examples in the rest of this guide leave their `import` lines out, so that the code is the part you read.

## What goes in a file

- `fn`: a function. See [Functions](guide-functions.html).
- `struct` and `variant`: new types. See [Structs and variants](guide-structs-and-variants.html).
- `let NAME = value;`: a constant, computed once.
- `import`, as above.

Items are private to their file unless marked `pub`, and only a `pub` item can be imported by another file. That includes types and constants.

```aipl
let LIMIT = 100;

pub fn clamped(n: i64) -> i64 {
    if (n > LIMIT) { LIMIT } else { n }
}
```

## Comments and documentation

`//` starts an ordinary comment, which runs to the end of the line.

`#` starts a *documentation* comment. A run of `#` lines directly above an item documents it, and the docs site is built from them. A blank line under the block detaches it, and a detached block at the very top of a file documents the *file*:

```aipl
# What this file is for. It is the first thing the docs page for the file shows.

import { print } from builtins;

# Prints a greeting. There is no blank line under this block, so it
# documents `greet` and not the file.
pub fn greet(name: str) !prints { print(`hello {name}`); }
```

Doc text understands blank-line paragraphs, `` `code spans` ``, `- ` lists and `**bold**`.

## Formatting

There is one canonical layout, decided by the formatter, so there is nothing to configure. `aipl check --fix` rewrites a file into it, and a file in any other layout fails `check`. See [Tests](guide-tests.html) for more on `check`.
