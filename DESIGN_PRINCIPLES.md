# Design principles

The rules that govern the design of AIPL. When making decisions about how to
design APIs, refer to this document.

Each section states the principle, and includes the API decisions that are
downstream of that principle.

---

## 1. It is safe to call an untrusted function

**The effects system exists so that a caller is never surprised by what a function
does, even when whoever wrote the function means harm.** A function's signature
lists every way it can reach outside itself, and nothing else is reachable. So in
AIPL one can call a function written by a stranger, knowing only its signature,
and know the worst it can do: what its effects allow, and nothing more.

That is a stronger claim than "effects document what a function does". A
documentation system can be vague, because an honest author fills in the rest. A
safety system cannot, because the author who is not honest will use every gap.
The test for any effect is therefore adversarial: *given only the name of this
effect, what is the most surprising thing a function holding it could do?* If the
answer is more than a reader of the signature would expect, the effect is too
coarse and has to be split.

### Downstream decisions

| Surprise a coarse effect would allow | Split into |
|---|---|
| `!prints` also redraws, clears or recolours the terminal, rewrites its title, or reads back from it | `!prints` writes text; `!terminal` controls the terminal (`clear_terminal`, `move_to`, `enter_alternate_screen`) |
| `!read_stdin` also puts the terminal into raw mode and consumes keystrokes as they are typed | `!read_stdin` reads lines; `!read_stdin_raw` reads bytes as typed |
| `!read_files` also writes or lists | `!read_files`, `!write_files`, `!list_files` |
| `!clock` also supplies randomness | `!random`, which only a `shim` can supply |
| any function can stop the program | no effect lets it: every operation is total (below), unless an `!aborts` effect is added |

The terminal row is why `str` and `char` cannot hold a control sequence. A string
that could carry `ESC [ 2 J` would let `!prints` do what only `!terminal` should,
so there is no `\e` escape, and the terminal operations are runtime builtins that
write the sequences themselves. A type that *can* hold escape sequences, if one is
ever added, is a decision about this principle and not only about strings: what
holds one has to be something only `!terminal` can write.

Every effect is also shimmable, which is the same principle from the other side:
a caller can run an untrusted function against stand-ins and observe, instead of
trusting, what it asks for.

### Aborting is escaping

**No expression in AIPL can terminate the program.** An abort is a way out of
the effect system: a function that can terminate the program can do it on a
condition only it knows, so it can end a program it was only supposed to read
from, and a runtime that must be able to abort has a channel from the function
to the host that no signature mentions. So every operation is total: for every
input it has an answer, and the answer is a value. There is no trapping, no
panicking, no `exit`, no undefined behaviour to be caught later.

This is not "errors are values" — that is a separate and weaker claim, about how
*failure* is represented. This is stronger: the operations that in most languages
are not failures at all, and so have no error channel to use, must still answer.
Integer division is the type case. `a / b` is not a fallible operation the way
opening a file is; it is arithmetic, and arithmetic returns numbers. So it
returns a number for `b == 0` too.

### Totality: the answers chosen

| Operation | Could have | Does |
|---|---|---|
| `a / 0`, `MIN / -1` | trap, or return `i64?` | `saturating_divide`: both answer `MAX` |
| `a % 0` | trap, or return `i64?` | `saturating_remainder`: answers `a` |
| `MIN % -1` | trap | answers `0`, the true remainder |
| `xs[i]` out of range | trap, or clamp | yields `none` — indexing is `T?` |
| `s[i]` | trap | yields `char?`, same rule |
| `s[a..b]` out of range | trap | clamps to the string |
| `int_parse` on garbage | trap, or return a sentinel | yields `i64?` |
| integer overflow | trap | the operator names the wrap: `wrapping_add` vs `saturating_add` |

The overflow row is the one that shows the principle is not merely "pick a
default and move on". Integer overflow has *two* defensible total answers, so rather than
choosing one silently, the user is given the opportunity (and oblication) to choose: `+` has
no meaning until a file imports `wrapping_add as +` or `saturating_add as +`.

### The arithmetic answers are chosen to stay coherent

Being total is necessary, but coherency is also desirable. `/` and `%` for example,  are
connected by an identity:

```
(a / b) * b + (a % b)  ==  a
```

With `a / 0 == MAX`, the only remainder that keeps that true is `a % 0 == a`:
`MAX * 0 + a` is `a`. That is why the pair is `saturating_divide` / `saturating_remainder`
rather than a saturating divide next to some unrelated modulus.

`MIN % -1` is where the identity runs out: it answers `0`, the true remainder,
and the identity does not hold, because the real quotient is not representable at
all. `MIN / -1` saturating to `MAX` had already conceded that. The rule is that
where coherence is available it decides the answer, and where it is not, totality
trumps coherence.

### What totality buys, beyond not dying

The payoff most worth knowing is that **totality is what lets the optimizer move
code**. If an expression can abort, its position in the program is observable:
hoisting it into a branch that does not run turns a program that dies into one
that returns, and sinking it out of one does the reverse. So an abortable
expression pins every binding that reaches it, transitively through calls.

### The holes, named

Each is a way for a function to end the program without an effect, so each is a
hole in the principle, not an accepted cost.

- **Out of memory panics the runtime.** `alloc_buffer` and its siblings in
  `str24.rs` do `assert!(!raw.is_null(), "out of memory")`. This is a genuine
  hole: an allocation failure is an input-dependent abort. It is unaddressed
  rather than justified — an OOM-returning-a-value design would have to thread a
  failure through every allocating operation, which is a much larger change than
  making division total. Worth writing down as debt, not as a decision.
- **Unbounded recursion overflows the stack.** No depth limit, no trampolining
  outside the tail-call path. Same status as OOM: a hole, not a decision.

### What totality does not mean

It does not mean programs cannot fail. A `main` returning `!Error` prints
`error: <msg>` to stderr and exits 1; a `main` returning `i64` sets the exit
code. Both are ordinary returns. The principle constrains how an *expression* behaves, not
whether a program can report that it did not work.

It also does not mean every operation returns an optional. Reaching for `T?`
everywhere would be unusable. The choice at each site is between a total answer
in the value domain (`a % 0 == a`, clamping a slice) and a total answer in the
type domain (`xs[i]` is `T?`), and it turns on whether the out-of-range case
is something a caller plausibly wants to *branch* on. An index out of bounds
usually is. A zero divisor usually is not — the caller who cares tests `b == 0`
themselves, and the one who does not should not pay an unwrap.

### What the principle does not mean

It does not mean a function with `!read_files` is harmless. Effects bound *which
kinds* of thing a function does, not which instances: it may read any file the
process can. Scoping an effect to a path or a host is a separate question.

It does not close what the signature cannot see. A function that never ends,
allocates without bound or recurses without limit costs its caller without using
an effect, and there is no effect for it yet. Data is the other gap: text read
from a file or from standard input may itself contain control bytes, and
`!prints` will write it as it was given. Neither is a decision. They are what is
left to close.

It does not mean every effect must be as fine as the smallest thing it could do.
The split is made where two actions under one name differ in a way a reader would
call surprising. `!write_files` covers writing any file, because a reader does
not expect that name to mean less; `!terminal` covers clearing and moving
together, because a reader of either would not be surprised by the other.

---

## 2. `check` is the whole gate, and it reports everything it can

Two halves, and they are the same idea from opposite ends.

**Bare `aipl check` runs every validation there is.** Not formatting *or* lints
*or* type checking *or* the tests — all of them, every time, from one command.
Flags that narrow the run to a subset are fine and useful; what is not fine is a
validation that only runs if you know to ask for it. A check you have to remember
is a check that will be forgotten, and the tree it was guarding breaks anyway.

**A failing validation must not suppress the others.** If formatting fails, type
checking still runs. If a lint fires, codegen still runs and the tests still run.
The output is everything wrong with the tree, found in one pass — not the first
thing wrong with it.

The reason is the round trip. A gate that stops at the first failure turns one
run into as many runs as you have distinct problems, each paying the full cost of
compiling the world, and each hiding whatever came after it. A developer who
fixes a lint and then discovers a type error, fixes that and then discovers a
failing test, has paid three times for information that was available the first
time. Worse, they have been making decisions with a partial picture: the right
fix for the lint is sometimes different once you know the type error exists.

### Downstream decisions

| Validation | Conforms | Behaviour |
|---|---|---|
| formatting | yes | an unformatted file is named in the report, its tests still run, and the summary ends `N files need formatting` |
| lints | **no** | a lint hit fails the load, so codegen and the file's tests never run |
| parse errors | **no** | a file that does not parse contributes nothing else |
| type errors | **no** | one bad function stops the whole file, including tests for unrelated ones |

The formatting row is the shape the rest should take: a real failure, reported
precisely, that costs the run its exit code and nothing else.

### The staged version of "as much as it can"

This is a direction, not a plan — nothing here is scheduled, and the rows above
are allowed to keep saying **no** for as long as they do. What the principle
settles is which way each of them should move when someone touches it, so that a
change that makes a failure *more* contagious is recognizable as going the wrong
way even if it is locally convenient.

The three non-conforming rows are not one piece of work, and they get harder in
order:

1. **Lints should be non-fatal to the rest of the run.** A lint is a style
   judgement about code that already parsed and type-checked, so nothing
   downstream of it actually depends on it. This is the cheap one, and it is
   pure sequencing.
2. **A parse error should cost only what it actually broke.** With a recovering
   parser, a file with one bad function still yields the others, and their tests
   still run. This is what the parser library makes possible: `NestedIn` gives
   the driver a place to hang error recovery.
3. **A type error should cost only the function it is in.** If `f` does not type
   check, `g`'s tests should still run. This needs failure to be per-definition
   rather than per-file, which reaches into how the checker reports and how
   codegen decides what to emit.

Each is worth doing on its own; none is a prerequisite for the next.

### What it does not mean

It does not mean a check never fails. `check` exits non-zero when anything is
wrong, and that is the whole point of it — the principle is about *how much it
learned* before it did, not about whether it is allowed to be unhappy.

It does not mean every validation belongs in the language. `cargo handoff` sits
above `check` and does things that are properties of *this repository* rather
than of an AIPL program — regenerating checked-in IR, refilling recorded metrics,
keeping a `#[test]` list in step with a directory. Those stay where they are. The
principle governs what it means to ask a program whether it is well-formed.

---

## 3. Imports

**An import is the one way a name crosses a file boundary, and it is the most powerful tool the
language has for the problems other languages solve with several.** Every name a file uses that it
does not define comes in through an `import` list, and any entry in that list may be renamed on the
way in: `import { Literal as Lit } from "./grammar.aipl";`. That one form does the whole job that
qualified paths, module prefixes, global registries and naming conventions do elsewhere, and it does
it at the only place where a clash is actually observable: the file that holds both names. Reach for
it before reaching for anything else; when a problem looks like it needs a new mechanism for names,
the answer is usually an import list that says it.

Four rules follow, each in its own section: what must be imported (3.1), that there is no other way to
organise names (3.2), what a definition is called (3.3), and where an import may come from (3.4).

### 3.1 Every name that is used is imported

**A file's import list is the complete list of what it takes from outside.** A name that is used
and not defined in the file is imported, whatever kind of name it is: a function, a type, a
constructor, a builtin, an operator. That is why no operator is ambient (`import { equal as == }` is
the *only* way to get one, and where a semantics must be chosen the alias records it,
`wrapping_add as +`; see §1's arithmetic), and why a constructor is imported by name even when its
variant is (`import { Color, A } from "./color.aipl"`; `Color` alone brings in `Color`, not `A`).

A pattern is a use like any other. `Circle(r) => ..` in a `match` arm, an `if let` or a `let .. else`
names the constructor `Circle`, so the file imports `Circle` or writes the arm `Shape.Circle(r)`, with
`Shape` imported. It does not matter that the type of the scrutinee says which cases the arm can
mean: a reader of the file is not the checker, and the import list is where they look for what the
file depends on.

The same rule is why an import nothing uses is an error. The list says what the file needs, and a
list that says more than that is as wrong as one that says less.

The names the language owns are not imported, because no file can define a rival: the reserved
calls (`assert`, `trace`), the builtin constructors (`some`, `none`, `ok`, `err`) and the keywords.

**What the rule is for.** A reader of any file can find where each name comes from by looking at its
top, and a tool can answer "who uses this" and "what does this depend on" from import lists alone.
An exception, such as a pattern that needs no import because its scrutinee gives it away, is a name
whose origin only the type checker can tell, and every reader pays for that to save the writer one
line.

### 3.2 There are no namespaces, and there will never be

**The importer names what it imports**, and so nothing else needs to. The language does not grow a
namespace feature: no qualified paths (`doc.print`, `doc::print`), no `import * as doc`, no nested
modules, no visibility scopes finer than "exported from this file or not". Each of those is a second
mechanism for a problem `as` already solves, and a second mechanism means every reader learns both
and every tool handles both. (A case qualified by its variant, `Shape.Circle`, is not a namespace:
`Shape` is a type that is imported like any other, and the dot picks one of its cases.)

A namespace feature is also the same cost an ugly name has, moved into the grammar: it lets the
definition stay plain, but only by making every use site spell the path. `as` puts the cost where the
clash is and nowhere else.

### 3.3 A public definition has the most obvious engineering name

**A `pub` definition is named, where it is defined, for what it is, in the plainest words an
engineer would use.** Not for who made it, which version it is, what it is marketed as, or which
platform it is for: no version suffixes (`requests2`), no product or brand prefixes (`django_load`),
no platform prefixes (`linux_epoll`; nothing here is platform-specific yet, because the project is
Mac-only, but it will be), no prefix saying which family of things it belongs to, and no suffix
saying which type it works on. `doc.aipl` exports `print`, not `print_doc`; `expr.aipl` exports
`Str`, not `EStr`; a file with the epoll-based implementation exports `poll`, and the file with
the kqueue-based one exports `poll` too.

The reason is that the importer can always rename, and the definition cannot. A qualifier chosen at
the definition is carried by every importer, including the overwhelming majority that import only
one of the things it disambiguates against, and it is carried for ever, since changing it is a
breaking change. A qualifier chosen at the import (`import { Str as PatStr }`, `import { poll as
epoll }`) is paid only where the ambiguity is real, and can say what the ambiguity *was*. So the
file the definition lives in is its namespace, and a caller who needs two `Str`s writes
`import { Str as PatStr }` for the one it has to tell apart.

Which implementation a project uses is likewise a question for the importing file: two files that
define the same plain name are two answers to it, and the one a project means is the one it
imports. Nothing in the name has to say which.

### A clash inside one file is resolved by making two files

`as` renames at the file boundary, so it cannot separate two names that are
declared in the *same* file — and a constructor that collides with another
top-level name in its own file is not even an error, it is silently shadowed.
So when two definitions in one file want the same name, the answer is not a
prefix and not a compromise name: **move one of them to a new file**, and let
whichever file needs both rename on import. `ast.aipl` was one file holding
`Ty`, `ExprKind`, `Pattern` and `Stmt`, each with a string case, and is now nine;
`Sexp` left `grammar_sexp.aipl` because its `Atom` and the token kind's `Atom`
are the same word at two levels.

This is the right direction on its own. A file that holds one idea is one a
reader can hold whole, and its import list is a complete statement of what the
idea depends on — where a file holding six has imports that serve any of them
and a reader who has to work out which. The prefix was doing that work at every
use site; the file does it once, at the top. So a split that a name clash
forces is a split that was worth making anyway, and the rule is worth applying
even where it feels like a lot of files: it is the *file count* that is the
readable unit, not the line count of any one of them.

The one thing the rule does not reach is a name that must serve as both a type
and a constructor in the same file — `Ast`'s `Ty(Ty)`. There the type is what
gets the alias (`import { Ty as TyNode }`), because the case is the file's own
and the type is a visitor.

### 3.4 An import comes from the project or from the compiler

**An `import` names a file of the project, or a library the compiler carries.** It never names
something on the machine: there are no installed libraries, and no absolute path in source (§7 gives
the reason, which is that the same text would name a different file in another checkout).

- **A file is named relative to the file that imports it** (`./util.aipl`, `../data.txt`). A path that
  starts with `/` is refused, even one that lies under the project root. A relative path may climb
  (`..`), but not out of the project root: a file outside it cannot be imported, so a checkout in any
  folder builds the same.
- **A library is a bare word** (`from builtins`, `from json`, `from sets`), carried by the compiler
  itself. The library is the namespace for the names in it, so a name in one is the plain name of
  what it is (`parse` in `json`, not `parse_json`; §3.3).
- **Nothing is found by searching.** There is no search path and no registry, so an import list is
  everything needed to know where a file's dependencies are.

### Downstream decisions

| Decision | Conforms | Shape |
|---|---|---|
| operators | yes | no operator is ambient; `import { equal as == }` is the *only* way to get one, and where a semantics must be chosen the alias records it: `wrapping_add as +` |
| unary and binary `-` | yes | each is its own builtin (`wrapping_negate as -`, `wrapping_sub as -`), and a file imports one of them as `-`; the other is written by its own name |
| constructors in patterns | yes | `Circle(r) => ..` needs `Circle` imported, or `Shape.Circle(r)` with `Shape` imported, exactly as the expression `Circle(5)` does |
| `Literal as Lit` in the grammar files | yes | a shortening, not a disambiguation — `as` is also how a file picks the name that reads best in *its* code |
| `doc.aipl`'s `print` | yes | a caller that also uses the builtin `print` imports it as `print_doc`; the definition stays plain |
| the AST case families | yes | `Str` is a primitive in `prim.aipl`, an expression in `expr.aipl` and a pattern in `pat.aipl`; `grammar_aipl.aipl`, which holds all three, imports `Str as StrPrim` and `Str as PatStr` and keeps the expression bare |
| `Ast`, the lowering's seam | yes | its cases wrap the node types by name — `Ty(Ty)`, `Expr(Expr)` — so `ast.aipl` imports the *types* as `TyNode`, `ExprNode`, and the grammar imports the *cases* as `ATy`, `AExpr` |
| `FmtError`/`ParseError`/`LexError` | **no** | each lives in its own file, so `Error` with an `as` at the one site that holds two would do |

The **no** row is inherited, not chosen, and the move is in the same direction
as §2's: an edit that touches it should leave the plain name behind it, not add
another prefix beside it.

### What it does not mean

It does not mean names should be short or generic for their own sake. `print`
is right for `doc.aipl` because printing is the file's one job; a file that
exports twenty things still gives each a name that says what it does. The rule
is about not encoding *which module* into the name — the module already says
that.

It does not mean a rename is free for the reader. A file that imports `Str as
PatStr` has made `PatStr` a name a reader must look up, exactly as they would
have had to look up `EStr`. The difference is that this lookup is in the import
list at the top of the file they are already reading, and only in the files
that needed it.

---

## 4. The signature is documentation, so the prose does not repeat it

**A `# ..` block says what the declaration cannot.** The signature already
states the types, the arity, the defaults, the effects, which parameters are
generic, and whether the function is callable as a method. A sentence that says
any of that again is not documentation — it is a second copy of the
declaration, written in a language nothing checks.

Here is the shape it takes, from `builtin_count_if.aipl`:

```
# Counts how many elements of `self` satisfy `pred`, examining every element.
# Generic over the element type and callable as a method: `xs.count_if(pred)`.
# A `str` receiver iterates its chars, since `str` and `char[]` share a
# representation.
pub fn count_if<T: any>(self: T[], pred: (T) -> bool) -> u64 {
```

The second line is the first line of the declaration with the punctuation taken
out. `<T: any>` is what "generic over the element type" means; `self:` is what
"callable as a method" means; `xs.count_if(pred)` is the parameter list with a
receiver moved to the front. Delete the sentence and nothing is lost, because
the thing it describes is on the next line, and a reader who needs it is
already looking at it.

Everything else in that block stays. "Examining every element" is a promise
about *work* that `-> u64` does not make, and it is the whole difference from
`count_while`, which stops at the first failure. "A `str` receiver iterates its
chars" is a consequence of two types sharing a representation, which `T[]` does
not mention. Those are the sentences the block exists for, and they are easier
to find once they are not behind a restatement.

The failure this avoids is drift. Two statements of one fact do not stay
agreed: rename a receiver and the signature still compiles while the sentence
becomes false, add a type parameter and the prose still claims one, make a
function take `self` and the prose still says it is a free function. The
compiler checks one of those statements on every build and the other never, so
when they disagree it is always the prose that is wrong — and a reader who
believed it has been misled by the half of the documentation that looked more
authoritative for being written in words.

### What the signature already answers

| Prose that restates it | What says it | Asked in code as |
|---|---|---|
| "callable as a method" | the first parameter is named `self` | `Signature::is_method` — `params.first().is_some_and(\|p\| p.name == "self")` |
| "generic over the element type" | `<T: any>`, or a bare `any` in a parameter | `Signature::is_generic` |
| "takes a predicate" | `pred: (T) -> bool` | the parameter's `Type::Fn` |
| "returns a count, never negative" | `-> u64` | the return type |
| "prints" | `!prints` | `Signature::effects` |
| "mutates its receiver in place" | `mut self` | `Signature::is_mutating` |
| "the second argument is optional" | `k: i64 = 0` | the parameter's default |

The method row is the one worth spelling out, because "callable as a method" can
read like a property a reader could not otherwise know. It is not: it is the
first parameter's *name*, the compiler enforces exactly that, and it says so in
the diagnostic — `fn "f" cannot be called as a method (its first parameter must
be named "self")`. There is nothing behind the sentence that the declaration
does not show.

### Downstream decisions

| Decision | Shape |
|---|---|
| what a `# ..` block opens with | what the declaration *does*, in terms its signature cannot give — not a description of its shape |
| "callable as a method", "generic over T" | deleted; `self` and `<T: any>` are already on the screen |
| a receiver's representation behaviour | kept — `str`/`char[]` sharing is not in `T[]` |
| complexity, short-circuiting, evaluation order | kept — `-> u64` promises a number, not how much work it took |
| which of several near-identical builtins to reach for | kept, and it is the most valuable thing in the block |
| a tool that renders a `# ..` block | renders the signature with it |

### A tool that hides the signature is what grows the repetition

The principle only holds if the signature is in front of the reader, so the
surfaces have to put it there. Two of the three do: `aipl docs` uses the
rendered declaration (`aipl_index::Symbol::detail`) as each entry's heading, and
the language server's hover puts it in a code block directly above the prose.

`aipl doc` does not. It prints the bare name and then the block:

```
count_if
    Counts how many elements of `self` satisfy `pred`, ...
```

which is a reader who can see "callable as a method" and cannot see `self`. That
is a tool problem wearing a documentation problem's clothes, and it is the most
likely reason 19 builtin sources grew the sentence in the first place. The
conforming fix is for `aipl doc` to print `detail` under the name; putting the
signature back into the prose fixes the symptom in the one place it is cheapest
to get wrong later.

### What it does not mean

It does not mean prose may not name a parameter. Saying what happens *to*
`self`, or what `pred` is called with and how often, is how behaviour gets
described — "examining every element" has to say which elements. What is banned
is restating a parameter's type, its existence, or its position.

It does not mean no examples. A call example earns its place when it shows
something the signature does not: an unobvious receiver, the shape of a lambda,
two arguments that are easy to swap. `xs.count_if(pred)` directly after
`(self: T[], pred: (T) -> bool)` shows none of those.

It does not mean write less. The clause that goes is a clause that was never
carrying anything; the space it frees is for the sentence about `str`
representation that a reader actually cannot derive. A block that loses its
restatement and gains nothing was under-documented before and still is.

It does not apply to the `# ..` block at the top of a file. That one documents
the *file*, which has no signature — there is nothing for it to repeat.

---

## 5. Just say what you want

**A name beats a recipe.** When a caller wants a particular result, the API's job
is to let them ask for *that result* — not to make them assemble an operation
whose side effect happens to produce it. An idiom or a trick is never as clear as
a function that names the thing, because a reader of the idiom has to re-derive
the intent from the mechanism, and they can be wrong.

The type case is the `str` representations. A `str` is stored one of three ways —
packed inline into the value's own words, in a refcounted buffer, or as a rope
node joining two values lazily — and a test that cares *which* used to say so by
arranging for an operation to produce it:

```
a join of two literals, for a rope      →   let r = rope_str("Hello, ", "rope world!");
a join of two literals, for a buffer            let name = heap_str("Ada");
let short = "hi";                               let short = inline_str("hi").value_or("");
```

The left column is three different tricks. A join is written not to join but
because joining *allocates*, so the result is a rope — or a buffer, depending
which you were after. The bare literal is
inline because it is short enough, which the reader has to know. None of the
three lines says what it is for, and the only way to find out is to read the
comment above it and trust it.

### Why the trick is worse than verbose

It reads as something it is not. A join of `"Ad"` and `"a"` is, on its face, a
pointless concatenation — the kind of line a reader simplifies to `"Ada"` on sight. That is
not a hypothetical: constant folding did exactly that, correctly, and voided the
subject of twenty-eight cases at once. Every one still passed, because what they
asserted was the content, and only the representation had changed — so the suite
reported nothing, and the only clue was a shifted allocation count in a
`--- performance ---` section (since retired) that a refill would have absorbed.

**That is the failure mode the principle is about.** A trick is a claim the
compiler does not check and the name does not state, so nothing defends it.
`heap_str("Ada")` cannot be folded away by an optimizer that does not know what
it is for, because the call *is* the request; there is nothing left to infer.

### Downstream decisions

| Want | Trick it replaces | Says it |
|---|---|---|
| a rope | a join of two literals | `rope_str(a, b)` |
| a heap buffer | a join of two literals, `reverse(reverse(s))` | `heap_str(s)` |
| an inline value | a literal short enough to fit | `inline_str(s)` |
| a run-time `str` an optimizer will not fold | a `let` with a type annotation | any of the three above |

`rope_str` earns its keep over a join twice over: a join hands the other operand
straight back when one side is empty, so it cannot promise a node at all, and it
is subject to constant folding, so it cannot promise a run-time anything.

### What it does not mean

It does not mean every composition deserves a name. `xs.filter(p).map(f)` is two
operations that each say what they do, and `filter_map` exists because *that*
pair is worth naming, not because composition is suspect. The principle bites
when the spelling and the intent come apart — when the operation on the page is
not the one the author cared about.

It does not mean naming a result excuses an unsound one. `inline_str` returns
`str?` rather than `str` precisely because the thing it names cannot always be
delivered: content past the inline capacity has no inline form. A name that
*might* deliver what it says is the trick again with better marketing — the
signature has to carry the limit.

It does not mean a named result must be a builtin. A function in the file that
needs it is the same answer at a smaller scale; what matters is that the call
site reads as the request. These three are builtins because the representations
are the runtime's, so no AIPL-level function could construct one.

---

## 6. A test says what it covers

**A `.test` block hangs from the function it tests.** The attachment is
information: it says which function the assertions are about, it is what lets a
test be found from the function and the function from the test, and it is what a
coverage measurement (which functions have tests, which lines their tests reach)
is built on. A test that belongs to nothing says none of that.

So a test is written beside the thing it covers:

```
pub fn clamp(self: i64, low: i64, high: i64) -> i64 { .. }.test({
    assert(5.clamp(0, 3) == 3);
})
```

### The one exception: a top-level `test({ .. })`

Some tests have no function to hang from. A case pinning that a loop form
parses, that an integer literal takes its width from context, that two lambdas
capture the same cell — the subject is a piece of the language, not a function
anyone defined. Giving it a function would mean inventing one: a `fn main()`
that nothing calls, or a `fn scenario()` that exists only to carry the block.
Dummy anything is worse than the honest form, which is a block that says it
belongs to the file:

```
test({
    assert(1 + 1 == 2);
})
```

It runs with the file's other tests and is reported by its position among the
file's such blocks (`test block 2 ... FAIL`; the failing assertion names its own line). It is for **rare** use, and the rarity is the point:
the more tests are unattached, the less an attachment-based measurement can say.
Before writing one, ask whether a function is the subject. If it is, attach the
test to it; if a *helper* would make the subject a function, define the helper.

### Downstream decisions

- **The same holds for benchmarks.** A `.benchmark({ .. })` hangs from the function it measures;
  a top-level `benchmark({ .. })` is the rare form for a claim about no function in particular
  (a representation, the cost of a language construct), reported as `benchmark block N`.
- **`main` is not a place to put tests.** `main` is the entry point of a program
  or the subject of a test of the un-shimmed builtins; a test that needs
  somewhere to live uses its function, or a top-level `test`.
- **A top-level `test` documents nothing.** A `# ..` block directly above one is
  refused, because there is no declaration for it to describe; a note about the
  test is a `//` comment.
- **It is not a function.** The parser lowers it to a private function with a
  name made for it (`__test_block_<n>`, n counting the file's blocks from 1, so a pinned `aipl report` does not change when other code moves) so that everything downstream
  treats it as test code already, but the function is never part of the program
  `run` and `build` compile, and no source name can spell it.

---

## 7. AIPL is project-oriented

**A project is a directory with an `aipl` compiler in it, and everything the toolchain knows is
located with respect to it.** The compiler is typically checked in beside the source, though nothing
requires that: where the compiler is, is the project root. Files are found relative to that root,
what the toolchain prints names them relative to it, and a build does not read anything outside it.
The point is that anyone can check a project out into any folder on their machine and have it build
and run, so nothing in the source may depend on where that folder is.

That does not make a project large. It is always possible to write one `.aipl` file, put a compiler
next to it, and build and run it. A project is the smallest thing that can be built: a compiler and
the source it builds.

What follows is a list of things that therefore do not exist, because each would be a fact about the
machine and not about the project:

- **There is no "the installed compiler".** Every project has the one beside it, so there is no
  version to resolve and no choice about which `aipl` is on a `PATH`.
- **There are no "installed libraries".** What a project imports comes from the project, or is
  built into its compiler; nothing is looked up in a place shared by every project on the machine.
- **There are no absolute paths in source.** An `import` or `embed` is written relative to the file
  that holds it (`./util.aipl`, `../data.txt`), and a path that starts with `/` is refused — even
  one that happens to lie under the project root, because the same text would name a different file,
  or none, in a checkout somewhere else. A relative path may climb (`..`), but not out of the root.
- **There is no global configuration of how `aipl` builds or runs.** A setting that changes what a
  program means or how it is checked belongs to a project, where it is visible in the repository and
  moves with it.
- **Editor configuration and integration are per project.** The language server is the compiler
  beside the source, so a person working on two projects with different versions of AIPL gets each
  one's own answers. An editor that must be told one global `aipl` has already got this wrong.
- **Caches may be shared, but must look like part of the project.** Nothing precludes keeping
  compiled results across projects that share dependencies, provided they reach each project by hard
  link (or something that acts like one), so that what the project sees is a file inside it.

### A project carries its own compiler

**The compiler that builds a project is part of it.** Not a version
number, not a constraint, not a lockfile naming one — the executable itself,
beside the source it compiles, and typically checked in with it.
`projects/word_count/` holds `main.aipl` and `aipl`, and building the
project is running the `aipl` that is sitting there.

The failure this avoids is the one every version-constrained toolchain has.
Python states the requirement (`requires-python = ">=3.11"`) and leaves
satisfying it to the developer, so a person working on two projects at once
needs a mechanism *outside* both of them — pyenv, conda, virtualenvs, a
container — whose job is to make the right interpreter be the one on `PATH` at
the right moment. That mechanism is where the time goes: it is per-machine, it
is stateful, it is invisible in the repository, and when it is wrong the error
surfaces as a type error or an import failure rather than as "wrong compiler".

Shipping the compiler collapses all of it. There is no version to resolve
because there is no choice to make; there is no environment to activate because
the path to the compiler is a path inside the project; and a checkout is
complete — clone it and the thing that builds it is already there, at exactly
the revision that was known to build it.

### Where the compiler lives

| Decision | Shape |
|---|---|
| where the compiler lives | `<project>/aipl`, beside the source — not in a `bin/`, `tools/` or `.aipl/` subdirectory, because the whole point is that it is not somewhere a person has to be told about |
| how a project is built | with that copy: `./aipl check`, `./aipl build main.aipl` |
| what pins the compiler | the executable itself — there is no version to resolve, and nothing that could claim one thing while the binary is another |
| upgrading a project | replacing that file; a project on an old compiler stays working, because nothing outside it changed |
| this repository's projects | held to the *current* compiler, by `projects::checked_in_compilers_are_current` — see below |

### In this repository, they are all current

A real project upgrades its compiler when it chooses to. The projects under
`projects/` here do not get that latitude: they are also the language's
worked examples, so a project pinned to a superseded compiler would be
demonstrating superseded AIPL. `checked_in_compilers_are_current` asserts that
each project's `aipl` was built from the compiler sources as they stand now, and
`cargo handoff` re-copies it when a compiler change makes it stale. What each
project records for that is a fingerprint of those sources, in an `aipl.build`
file beside the compiler — *not* the binary's own bytes, which cargo varies by
build mode and would make the check answer a question about cargo rather than
about the project. That file is part of the policy too: a project of your own
would not carry one.

That is a policy for this repository, not a property of the design. It is the
one place where the projects here are *unlike* the user projects they are
otherwise meant to be indistinguishable from.

### What it costs, and why that is the right trade

An `aipl` is 20–30 MB, and git keeps every revision of it forever, so a repository
that updates the compiler often pays real bytes for this. Two things make it the
right call anyway. The cost is storage, which is cheap and getting cheaper, where
the cost it replaces is a person's attention at the moment they are trying to do
something else. And it is bounded and visible — a number you can look up — where
environment drift is neither.

The honest limitation is that an executable is built for one platform. A project
checked in from a macOS arm64 machine carries a macOS arm64 compiler, and a
checkout on Linux has a file it cannot run. The answer is the same one the
principle already gives: the project holds what it needs, so a project that
wants two platforms holds two compilers. Nothing about that is resolved by
naming a version instead.

### Paths are relative to the project root

**Anything the toolchain prints or records that names a file names it relative to the project
root, never by a path on the machine it ran on, and always with the leading `./`.**
`./tests/cases/strings/slice.aipl:12`, not `tests/cases/strings/slice.aipl:12` and not
`/Users/someone/work/aipl/tests/cases/strings/slice.aipl:12`.

The `./` is part of the name, not decoration. It says "relative to the root" without a reader
having to know that, it makes every spelling of one file the same string whether `check` was pointed
at `a.aipl`, `./a.aipl`, an absolute path or found it by walking a directory (so a recorded
diagnostic can be compared at all), and a path with it is one a terminal can open.

Three things depend on it:

- **Reproducibility.** Output that is pinned in the repository (a `--- check --compile ---` or
  `--- check --tests ---` section, a `--- report ---`, a baked `assert` or `trace` location) is compared on
  every checkout. A pinned path from one person's home directory passes where it was recorded and
  fails everywhere else, and nothing about the failure says why.
- **Navigation.** A person at the project root can cmd+click a root-relative path in a terminal and
  land on the file. A path relative to some scratch directory, or an absolute one, only sometimes
  works.
- **Reading.** `./sub/lib.aipl` says which file of that name; the first half of an absolute path is
  noise to everyone who is not its owner.

### Downstream decisions of naming paths

- **A file is its root-relative name from the moment it enters the loader.** The loader's entry
  points turn the path they are given into `./sub/f.aipl` by removing the project root, and the
  loader itself (imports, ids, labels, `leaves`) only ever sees that name; there is no
  canonicalization, so a symlink is a directory like any other, and a file outside the root is
  refused. The absolute path is put back only on the way out, for a tool that opens the file.
- **One function names a file** (`aipl_loader::root_label`, for a path a tool holds), and every
  surface goes through it: the ` --> ` line of a caret block, the file a loader error opens with, the heading `aipl check` prints
  over a file's tests and the `test ./a.aipl::f ... FAIL` header, `fixed`/`formatted` lines, the
  `aipl doc` heading, the location baked into an `assert` or a `trace`, and the label an `errors`
  section is recorded against. A new place that names a file calls it; it does not format a path
  itself.
- **A tool that runs somewhere else is told the root.** `check` stages a file's companions in a
  scratch directory and runs the tests there; it passes the project root along so nothing it prints
  names the scratch directory (`load_program_rooted`, and `load_program_overlay`'s `project_root`).
- **A caller passes the root-relative path.** The cases harness runs `check` from the project root
  with the case named relative to it. An absolute path given on the command line is shown relative
  to the root when it lies under it.
- **It is a test, not a habit.** `fmt::no_pinned_file_names_a_path_on_one_machine` fails when a
  checked-in file holds a home or temporary directory, so a recorded section that leaked one is found
  by the next run, not by the next person to clone.

### The project root is not the repository root

"The project root" means the root of *the project being worked on*, which is the directory its
compiler is in and its tools run from. For the compiler's own corpus (`tests/cases/`, `crates/`, `examples/`) that is the
root of this repository, so a label reads `./tests/cases/strings/slice.aipl`.

Each directory under `projects/` is a different project. It is standalone (`projects/README.md`):
it carries its own compiler, is run from inside its own directory, and "can be copied out to its own
repository and will keep working, unchanged." So **its root is that directory, not the repository's.**
Inside `projects/word_count`, `./aipl check` labels its files `./main.aipl`, not
`./projects/word_count/main.aipl`, because that is the path a user of that project would see and
could cmd+click, and it is the path that stays true when the project is copied out. The harness
runs these checks with the project as the working directory for the same reason
(`projects::projects_pass_their_own_check`).

So the repository root appears in a path only when the thing being checked is the repository's own
corpus. Anything pinned inside a project, whether a section in one of its files or output a test
captures from running it, is relative to the project, and the repository around it is invisible.
Code that works out a root must not assume it is the repository's (the test that rejects paths
from one machine scans `projects/` as well, but a project-relative path is what belongs there).

### What it does not mean

A file outside the root keeps its full path, since nothing shorter identifies it, and a path that
climbs out of it (`../x.aipl`) is left as written. Those are the cases where the `./` does not apply,
and no pinned output should depend on either.

### What the root is

The directory the project's compiler is in, which is the directory its tools are run from
(`./aipl check`, `./aipl run`), for `check`, `report` and `run` alike: there is no marker file, so
the same file has one name however it was spelled on the command line, and a different one (a
shorter one) when the tool is run from another directory. The cases harness is run for the
repository, so it roots a case at the repository, and stages a case that has companions in a
directory that mirrors its place there. That makes a case's name the same in the harness, under
`check`, and in `aipl report`: `./tests/cases/structs/err_duplicate_struct.aipl` in the loader error
and in the caret block, and in a baked `assert`.


### Where the code falls short

The principle is the design; these are the places the implementation does not yet follow it.

- **The root is the working directory, not the compiler's location.** `check`, `report` and `run`
  take the directory they are run in. That is the compiler's directory when it is run as `./aipl`,
  and a different one when it is not.
- **The builtins are not project files.** The compiler carries the text of every builtin's `.aipl`
  source in its builtin table, and of the compiler sources the one that imports by path
  (`builtin_parse_json.aipl`) reaches, and reads none from a disk.
- **The import boundary is lexical.** An import that resolves outside the project root is refused
  where it is written, but the check reads the path, not the disk: a symlink inside the root that
  points outside is not seen. A file named on the command line is read wherever it is, and only the
  files it imports are held to the root.
- **A few environment variables change how a program is built.** `AIPL_OPT_ROUNDS` and
  `AIPL_INLINE_MAX_EXPRS` change the code generated, from outside the project.
- **Linking uses whatever `clang` is on `PATH`.** A build needs a tool the project does not carry.
- **Scratch files go to the system temporary directory**, not to somewhere under the project:
  the staging directories of `check` and `run`, and the linker's.
- **The editor extension is not purely per project.** It prefers `./aipl` in the workspace, but it
  honours a global `aipl.serverPath` setting, falls back to an `aipl` on `PATH`, and runs one server
  for a multi-root workspace.
