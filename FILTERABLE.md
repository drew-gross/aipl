# The `filterable` bound

## Context

`filter` is a native builtin on arrays only: `__builtin_filter<T: any>(self: T[], pred) -> T[]`
(`BUILTIN_SIGNATURES` in `crates/aipl-syntax/src/lib.rs`), lowered by `lower_filter`
(`crates/aipl-mono/src/typed_higher_order.rs`). `collect_arms`
(`crates/aipl-mono/src/builtin_collect_arms.aipl`) is a `filter` over a `T[]`, and the checker types
a call of it more precisely than its signature (`refine_collected_arms` in `pin.rs`). A set, a
dict's values and an optional can have elements dropped too, and no signature can say "any of
these, and the same one back".

What exists to build on:

- `C<T>` with `C` a type parameter already parses; the checker does not give it a meaning.
- A generic body is checked with its type parameters opaque, whether or not it is called.
- Bounds are `Bound` in `aipl-syntax`, named by `bound_from_name`
  (`crates/aipl-codegen/src/bound.aipl`).
- `map` already takes an optional receiver as well as an array, dispatched on the receiver's type.
- Several passes take a `Callee::Filter` argument to be an array: `fuse_pinned`,
  `fold_lengths_pinned`, `fold_extends_pinned`, `typed_function_calls`, `typed_infer`, and
  `kwargs` in the loader.

- A function call whose type argument misses its bound is reported at the call
  (`Pinner::settle` in `pin.rs`): `fn "f": type parameter "T" requires "ord", but was inferred as
  bool`. It names neither the argument at fault nor what the bound accepts.
- A struct's bounds are not checked: with `struct P<T: ord>`, both `P { a: true }` and the
  annotation `P<bool>` are accepted.
- A requirement that no bound expresses is not reported at the call: `contains` on functions says
  `equality is not supported for type () -> i64`, with no location.

## Committed decisions

- **A bound not met is an error where the type is chosen** (the call, the literal, the annotation),
  saying which bound, what it accepts and what it was given.

- **The syntax is a bound on a constructor parameter:**
  `fn filter<C: filterable, T: any>(self: C<T>, pred: (T) -> bool) -> C<T>`.
- **Filterable types** are `T[]`, `#{T}` (each ordering), `#{K: T}` as a `C<T>` of its values, and
  `T?`. `str` is not.
- **A dict keeps the keys** of the values kept, and the predicate sees only the value.
- **Order:** an array keeps its order; a set's visit order is unspecified.
- **The only things a body can do with a `C<T>`** are to pass it on to what accepts a filterable
  `C`, and to return it. Opaque checking gives this without a rule of its own.
- **There is an `eq` bound**, for what compares values (`contains`, `distinct`, set elements, dict
  keys), declared by builtins and user generics alike, so that a miss is reported where the type is
  chosen. Whatever meets `ord` meets `eq`.
- **`mappable` is not part of this plan.**

## Stages

1 to 3 each depend on the one before. 4 comes before 2, so that `filterable` is reported by it,
and before 5, for the same reason.

### 1. `filter` on sets, dicts and optionals

Goal: `x.filter(p)` works for each filterable type, with no new syntax.

- [ ] The checker accepts each receiver and types the result as the receiver.
- [ ] Lowering for set, dict and optional receivers.
- [ ] Each pass listed above acts only on an array `filter`.
- [ ] A case per receiver type, heap elements and keys included.

Watch: `filter` is fused with `map`, `first` and `extend`; a set or dict receiver must not be.

### 2. `C: filterable` in a user's signature

Goal: a user can write a function over any filterable type.

- [ ] `filterable` is a bound in `bound.aipl` and `Bound`.
- [ ] The checker unifies `C<T>` with each filterable type, and monomorphization substitutes it.
- [ ] Errors for a `C<T>` given a type that is not filterable, and for `C` without arguments.
- [ ] `filter` accepts an opaque `C<T>` in a generic body.

Watch: the compiler's own sources cannot use the bound until a handoff has put a parser that knows it
into the artifact.

### 3. The builtins say it

Goal: `filter` and `collect_arms` are declared with the new syntax.

- [ ] `__builtin_filter`'s signature in `BUILTIN_SIGNATURES`.
- [ ] `collect_arms` is `<C: filterable, T: variant>(self: C<T>, arm: Case<T>) -> C<T>`, with tests
      on a set, a dict and an optional.
- [ ] `refine_collected_arms` narrows the element of every filterable type.
- [ ] The `write-aipl` skill and the docs say what is filterable.

Watch: a narrowed set or dict keeps the same values, so no entries can merge.

### 4. Bound errors

Goal: every bound is checked, and a miss is explained where the type is chosen.

- [ ] The message names the argument at fault, with its span, and what the bound accepts.
- [ ] Struct and variant bounds are checked at literals, constructor calls and annotations.
- [ ] A case for each bound, met and missed, for functions, structs and variants.

Watch: existing sources may hold struct bound violations that nothing has reported.

### 5. The `eq` bound

Goal: a signature says when it needs `==`, and a type without it is refused where it is chosen.

- [ ] `eq` is a bound in `bound.aipl` and `Bound`, accepting exactly the types the checker allows
      `==` on, composites judged by their parts.
- [ ] A generic body may use `==` and `!=` on a `T: eq`, and not on a `T: any`.
- [ ] Every builtin that compares its values declares `eq`: the AIPL ones and `BUILTIN_SIGNATURES`.
- [ ] Generic functions in the repository's `.aipl` sources that compare values declare it.
- [ ] Generic struct and variant parameters that must be comparable declare it.
- [ ] Cases for a type that misses it: a function, a float inside a struct, and each builtin family.

Watch: the compiler's own sources cannot write `eq` until a handoff has put a parser that knows it
into the artifact. `bound.aipl`'s test says `eq` names no bound. Today `==` on a `T: any` is judged
per instance or refused as a number comparison; which, in each case, decides how many sources need
the bound.

## Done when

Stages 1 to 5 are in.
