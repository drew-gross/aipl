//! The embedding FFI: JIT-compile AIPL from a Rust host and call its functions.
//! (A Rust-only surface the `.aipl` cases framework can't exercise.)

use aipl::Engine;
use std::path::{Path, PathBuf};

#[test]
fn calls_a_scalar_function() {
    let e = Engine::compile(
        "import { wrapping_add as + } from builtins; pub fn add(a: i64, b: i64) -> i64 { a + b }",
        &["add"],
    )
    .unwrap();
    assert_eq!(e.call("add", &[2, 3]).unwrap(), 5);
    assert_eq!(e.call("add", &[-10, 4]).unwrap(), -6);
}

#[test]
fn bool_and_char_marshal_as_i64() {
    let src = "\
import { saturating_remainder as %, equal as ==} from builtins;
pub fn is_even(n: i64) -> bool { n % 2 == 0 }
pub fn echo_char(c: char) -> char { c }";
    let e = Engine::compile(src, &["is_even", "echo_char"]).unwrap();
    assert_eq!(e.call("is_even", &[4]).unwrap(), 1); // true
    assert_eq!(e.call("is_even", &[7]).unwrap(), 0); // false
    assert_eq!(e.call("echo_char", &['Z' as i64]).unwrap(), 'Z' as i64);
}

#[test]
fn supports_higher_arity_than_the_cli_runner() {
    // The CLI's `run` path only wires up arity 0–2; the FFI goes further.
    let e = Engine::compile(
        "import { wrapping_add as + } from builtins; pub fn sum4(a: i64, b: i64, c: i64, d: i64) -> i64 { a + b + c + d }",
        &["sum4"],
    )
    .unwrap();
    assert_eq!(e.call("sum4", &[1, 2, 3, 4]).unwrap(), 10);
}

#[test]
fn calls_reach_private_helpers_within_the_program() {
    // `pub` gates cross-file *imports*, not host FFI calls — the host compiled
    // the whole program, so it can call any function, and callees resolve.
    let src = "\
import { wrapping_mul as *, wrapping_add as + } from builtins;
fn helper(n: i64) -> i64 { n * 10 }
pub fn entry(n: i64) -> i64 { helper(n) + 1 }";
    let e = Engine::compile(src, &["entry", "helper"]).unwrap();
    assert_eq!(e.call("entry", &[5]).unwrap(), 51);
    assert_eq!(e.call("helper", &[4]).unwrap(), 40);
}

#[test]
fn rejects_unknown_function() {
    let e = Engine::compile("pub fn one() -> i64 { 1 }", &["missing"]).unwrap();
    assert!(e.call("missing", &[]).is_err());
}

#[test]
fn rejects_wrong_arity() {
    let e = Engine::compile("pub fn one() -> i64 { 1 }", &["one"]).unwrap();
    assert!(e.call("one", &[7]).is_err());
}

#[test]
fn rejects_non_scalar_parameter() {
    // The `i64`-only `call` can't marshal `str` — use `call_values` for that.
    let e = Engine::compile("pub fn id(s: str) -> str { s }", &["id"]).unwrap();
    assert!(e.call("id", &[0]).is_err());
}

#[test]
fn call_values_marshals_str_args_with_int_return() {
    // str args + i64 return — the shape the compiler will use for
    // `common_space_prefix`: a char-walk counting the shared leading spaces.
    let src = "\
import { wrapping_add as +, equal as ==, logical_and as &&, value_or } from builtins;\nimport { map } from lists;
fn both_spaces(a: str, b: str, i: i64) -> bool {
    a[i].map(|x| b[i].map(|y| x == ' ' && y == ' ').value_or(false)).value_or(false)
}
fn go(a: str, b: str, i: i64) -> i64 { if (both_spaces(a, b, i)) { go(a, b, i + 1) } else { i } }
pub fn common_space_prefix(a: str, b: str) -> i64 { go(a, b, 0) }";
    let e = Engine::compile(src, &["common_space_prefix"]).unwrap();
    use aipl::FfiValue::{Int, Str};
    // Inline (<= 22-byte) arguments.
    assert_eq!(
        e.call_values(
            "common_space_prefix",
            &[Str("    x".into()), Str("  y".into())]
        )
        .unwrap(),
        Int(2)
    );
    // Past the 22-byte inline capacity, so these are *buffer* arguments — the path
    // where the host's ownership of an argument it allocated actually matters. An
    // inline value owns nothing, so a shorter run exercises none of it.
    assert_eq!(
        e.call_values(
            "common_space_prefix",
            &[
                Str("                         a".into()),
                Str("                        b".into())
            ]
        )
        .unwrap(),
        Int(24)
    );
    // A tab vs a space shares no leading-space prefix.
    assert_eq!(
        e.call_values(
            "common_space_prefix",
            &[Str(" a".into()), Str("\tb".into())]
        )
        .unwrap(),
        Int(0)
    );
}

#[test]
fn call_values_marshals_str_return() {
    // Identity hands one of the argument values straight back; concat builds a
    // fresh one. Both must round-trip and free cleanly.
    //
    // The long arguments below are the regression test for a double free. A `str`
    // argument past the 22-byte inline capacity is a real allocation, and the host
    // owns it for the length of the call — but an AIPL function's `str` parameter
    // may have been compiled to *consume* it (`ParamInfo::owned`, which is what
    // `go` in `call_values_marshals_str_args_with_int_return` does), in which case
    // the callee freed the host's only reference and `ArgBufs::drop` then freed it
    // again. `str24::host_buffer` is the fix: a static refcount, so no retain or
    // release inside the callee can count it down, whichever protocol it got.
    //
    // These strings have to stay past 22 bytes to cover it. While every value here
    // was inline — which they all were, under comments claiming "heap arg" and
    // "> 7 bytes" against a threshold that had become 22 — the bug was invisible,
    // because an inline argument owns no allocation to free twice.
    let src = "\
pub fn id(s: str) -> str { s }
pub fn shout(s: str) -> str { `{s} is loud!` }";
    let e = Engine::compile(src, &["id", "shout"]).unwrap();
    use aipl::FfiValue::Str;
    // Inline arg, inline return.
    assert_eq!(
        e.call_values("id", &[Str("hi".into())]).unwrap(),
        Str("hi".into())
    );
    // A longer arg; identity's return aliases that very value, copied out before
    // it is freed.
    assert_eq!(
        e.call_values(
            "id",
            &[Str("a string longer than the inline capacity".into())]
        )
        .unwrap(),
        Str("a string longer than the inline capacity".into())
    );
    // A freshly built return, released after the bytes are copied.
    assert_eq!(
        e.call_values("shout", &[Str("the alarm in the east wing".into())])
            .unwrap(),
        Str("the alarm in the east wing is loud!".into())
    );
    // Empty argument.
    assert_eq!(
        e.call_values("shout", &[Str("".into())]).unwrap(),
        Str(" is loud!".into())
    );
}

#[test]
fn call_values_marshals_optional_return() {
    // `T?` over a scalar/str core is returned through a hidden sret pointer and
    // marshaled back as `FfiValue::Opt`. (Bool params take `Int` 0/1.)
    let src = "\
pub fn maybe_int(present: bool) -> i64? { if (present) { Some(42) } else { None } }
pub fn maybe_str(present: bool) -> str? { if (present) { Some(\"a long present string\") } else { None } }
pub fn nested(outer: bool, inner: bool) -> str?? {
    if (outer) { if (inner) { Some(Some(\"deep\")) } else { Some(None) } } else { None }
}";
    let e = Engine::compile(src, &["maybe_int", "maybe_str", "nested"]).unwrap();
    use aipl::FfiValue::{Int, Opt, Str};
    let some = |v| Opt(Some(Box::new(v)));

    // i64?: some(value) / none.
    assert_eq!(
        e.call_values("maybe_int", &[Int(1)]).unwrap(),
        some(Int(42))
    );
    assert_eq!(e.call_values("maybe_int", &[Int(0)]).unwrap(), Opt(None));

    // str?: a present heap string is copied out (and its retained reference
    // released); absent is none.
    assert_eq!(
        e.call_values("maybe_str", &[Int(1)]).unwrap(),
        some(Str("a long present string".into()))
    );
    assert_eq!(e.call_values("maybe_str", &[Int(0)]).unwrap(), Opt(None));

    // str??: the flattened tag (0 / 1 / 2) reconstructs as nested Opts.
    assert_eq!(
        e.call_values("nested", &[Int(0), Int(0)]).unwrap(),
        Opt(None)
    );
    assert_eq!(
        e.call_values("nested", &[Int(1), Int(0)]).unwrap(),
        some(Opt(None))
    );
    assert_eq!(
        e.call_values("nested", &[Int(1), Int(1)]).unwrap(),
        some(some(Str("deep".into())))
    );
}

#[test]
fn call_values_marshals_struct_return() {
    // A struct of scalar/str fields is returned through a hidden sret pointer and
    // marshaled back as `FfiValue::Struct` — the shape the compiler uses for
    // `find_trailing_whitespace` to report a `Span`. Fields come back in
    // declaration order, each tagged with its name.
    let src = "\
struct Span { start: i64, end: i64 }
struct Tagged { name: str, ok: bool, code: char }
pub fn span(a: i64, b: i64) -> Span { start: a, end: b }
pub fn tagged(suffix: str, present: bool) -> Tagged {
    name: `item-{suffix}`, ok: present, code: 'Z'
}";
    let e = Engine::compile(src, &["span", "tagged"]).unwrap();
    use aipl::FfiValue::{Int, Str, Struct};

    // Two-i64 struct (Span): both fields ride the sret buffer back.
    assert_eq!(
        e.call_values("span", &[Int(3), Int(7)]).unwrap(),
        Struct(vec![("start".into(), Int(3)), ("end".into(), Int(7))])
    );

    // Mixed fields: a freshly-built heap `str` (copied out, its retained
    // reference released), a `bool` (Int 0/1), and a `char` (codepoint).
    assert_eq!(
        e.call_values("tagged", &[Str("longvalue".into()), Int(1)])
            .unwrap(),
        Struct(vec![
            ("name".into(), Str("item-longvalue".into())),
            ("ok".into(), Int(1)),
            ("code".into(), Int('Z' as i64)),
        ])
    );
    // `false` comes back as Int(0).
    assert_eq!(
        e.call_values("tagged", &[Str("x".into()), Int(0)]).unwrap(),
        Struct(vec![
            ("name".into(), Str("item-x".into())),
            ("ok".into(), Int(0)),
            ("code".into(), Int('Z' as i64)),
        ])
    );
}

#[test]
fn call_values_marshals_optional_struct_return() {
    // `Span?` — an optional whose core is a struct — rides the sret pointer as a
    // flattened `{ tag, Span }`, marshaled back as `Opt(Some(Struct))` / `Opt(None)`.
    // This is the shape `find_trailing_whitespace` uses (no sentinel value).
    let src = "\
struct Span { start: i64, end: i64 }
pub fn span(present: bool, a: i64, b: i64) -> Span? {
    if (present) { Some(Span { start: a, end: b }) } else { None }
}";
    let e = Engine::compile(src, &["span"]).unwrap();
    use aipl::FfiValue::{Int, Opt, Struct};
    let some_span = |a, b| {
        Opt(Some(Box::new(Struct(vec![
            ("start".into(), Int(a)),
            ("end".into(), Int(b)),
        ]))))
    };
    assert_eq!(
        e.call_values("span", &[Int(1), Int(3), Int(7)]).unwrap(),
        some_span(3, 7)
    );
    assert_eq!(
        e.call_values("span", &[Int(0), Int(3), Int(7)]).unwrap(),
        Opt(None)
    );
}

#[test]
fn call_values_marshals_struct_param() {
    // A struct of scalar fields passed as `FfiValue::Struct` is written into a
    // caller-allocated buffer; the callee receives a pointer to it — the same
    // ABI used for struct locals and returns, but on the input side. This is
    // the shape `caret_block` uses for its `Span` parameter.
    //
    // The `#[allow]`s keep the named parameters that `destructure` would
    // otherwise turn into patterns: a *struct parameter* is what these fixtures
    // marshal, and a pattern still passes one, so writing it that way would
    // hide the thing under test behind a desugaring.
    let src = "\
import { wrapping_add as +, wrapping_sub as - } from builtins;
struct Span { start: i64, end: i64 }
pub fn span_len(span: Span) -> i64 { span.end - span.start } #[allow]
pub fn span_sum(a: Span, b: Span) -> i64 { a.start + a.end + b.start + b.end }";
    let e = Engine::compile(src, &["span_len", "span_sum", "id"]).unwrap();
    use aipl::FfiValue::{Int, Struct};
    let span = |start, end| Struct(vec![("start".into(), Int(start)), ("end".into(), Int(end))]);

    assert_eq!(e.call_values("span_len", &[span(3, 10)]).unwrap(), Int(7));
    assert_eq!(e.call_values("span_len", &[span(0, 0)]).unwrap(), Int(0));
    // Two struct params.
    assert_eq!(
        e.call_values("span_sum", &[span(1, 2), span(3, 4)])
            .unwrap(),
        Int(10)
    );
    // Wrong field name is rejected.
    let bad = Struct(vec![("begin".into(), Int(0)), ("end".into(), Int(5))]);
    assert!(e.call_values("span_len", &[bad]).is_err());
    // Wrong field count is rejected.
    let short = Struct(vec![("start".into(), Int(0))]);
    assert!(e.call_values("span_len", &[short]).is_err());
    // FfiValue::Struct for a non-struct param is rejected.
    let src2 = "pub fn id(x: i64) -> i64 { x }";
    let e2 = Engine::compile(src2, &["span_len", "span_sum", "id"]).unwrap();
    assert!(e2.call_values("id", &[span(1, 2)]).is_err());
}

#[test]
fn call_values_marshals_nested_composite_struct() {
    // A struct field may itself be a composite — a nested struct, a variant, or an
    // array — read inline/recursively. This is the `Token<K>`-shaped case the AIPL
    // lexer needs: `{ kind: <variant>, span: <struct>, tags: <array> }`.
    let src = "\
struct Span { start: i64, end: i64 }
variant Kind = Word(str) | Punct
struct Tok { kind: Kind, span: Span, tags: i64[] }
pub fn tok(a: i64, b: i64) -> Tok {
    kind: Word(\"a heap identifier\"), span: Span { start: a, end: b }, tags: [7, 8]
}
pub fn toks() -> Tok[] {
    [Tok { kind: Word(\"first\"), span: Span { start: 0, end: 5 }, tags: [] },
     Tok { kind: Punct, span: Span { start: 5, end: 6 }, tags: [1] }]
}";
    let e = Engine::compile(src, &["tok", "toks"]).unwrap();
    use aipl::FfiValue::{Array, Int, Str, Struct, Variant};

    let span = |a, b| Struct(vec![("start".into(), Int(a)), ("end".into(), Int(b))]);
    let tok = |kind, a, b, tags| {
        Struct(vec![
            ("kind".into(), kind),
            ("span".into(), span(a, b)),
            ("tags".into(), Array(tags)),
        ])
    };

    // A single nested struct with a variant field (str payload), a struct field,
    // and an array field.
    assert_eq!(
        e.call_values("tok", &[Int(3), Int(9)]).unwrap(),
        tok(
            Variant("Word".into(), vec![Str("a heap identifier".into())]),
            3,
            9,
            vec![Int(7), Int(8)]
        )
    );

    // An array of such structs — the token-stream shape.
    assert_eq!(
        e.call_values("toks", &[]).unwrap(),
        Array(vec![
            tok(
                Variant("Word".into(), vec![Str("first".into())]),
                0,
                5,
                vec![]
            ),
            tok(Variant("Punct".into(), vec![]), 5, 6, vec![Int(1)]),
        ])
    );
}

#[test]
fn call_values_marshals_a_dict_inside_a_struct_return() {
    // A dict comes back as its entries, in the order the runtime holds them, when it is a
    // field of a struct (as the keyword arguments of a call are in the compiler's own tree).
    // Insertion order is what the runtime keeps, and the host reads the entries as a sequence.
    let src = "\
import { insert_key } from builtins;
struct Bag { label: str, counts: #{str: i64} }
pub fn bag() -> Bag {
    mut counts: #{str: i64} = #{};
    set counts.insert_key(\"zeta\", 3);
    set counts.insert_key(\"alpha\", 1);
    Bag { label: \"letters\", counts }
}
pub fn empty_bag() -> Bag { label: \"none\", counts: #{} }";
    let e = Engine::compile(src, &["bag", "empty_bag"]).unwrap();
    use aipl::FfiValue::{Dict, Int, Str, Struct};

    assert_eq!(
        e.call_values("bag", &[]).unwrap(),
        Struct(vec![
            ("label".into(), Str("letters".into())),
            (
                "counts".into(),
                Dict(vec![
                    (Str("zeta".into()), Int(3)),
                    (Str("alpha".into()), Int(1))
                ])
            ),
        ])
    );
    assert_eq!(
        e.call_values("empty_bag", &[]).unwrap(),
        Struct(vec![
            ("label".into(), Str("none".into())),
            ("counts".into(), Dict(vec![])),
        ])
    );
}

#[test]
fn call_values_rejects_a_dict_returned_by_itself() {
    // A dict is read only as a part of a larger value, so a function that returns one is told so.
    let src = "pub fn counts() -> #{str: i64} { #{\"a\": 1} }";
    let e = Engine::compile(src, &["counts"]).unwrap();
    let message = e.call_values("counts", &[]).unwrap_err().to_string();
    assert!(
        message.contains("inside a struct, a variant or an array"),
        "{message}"
    );
}

#[test]
fn call_values_rejects_unmarshalable_return() {
    // A type the FFI still can't marshal (a set) is rejected with a clear error.
    let src = "pub fn make_set() -> #{i64} { #{1, 2, 3} }";
    let e = Engine::compile(src, &["make_set"]).unwrap();
    assert!(e.call_values("make_set", &[]).is_err());
}

/// A variant whose cases span a nullary case and scalar/`str`/`char` payloads —
/// the shape the AIPL lexer's token type (`AiplTok`) uses.
const VARIANT_SRC: &str = "\
import { equal as == } from builtins;
variant Token = Eof | Ident(str) | Count(i64) | Mark(char)
pub fn classify(n: i64) -> Token {
    if (n == 0) { Eof }
    else { if (n == 1) { Ident(\"a long ident value!\") }
    else { if (n == 2) { Count(42) }
    else { Mark('Z') } } }
}
pub fn describe(t: Token) -> str {
    match (t) {
        Eof => \"eof\",
        Ident(s) => s,
        Count(n) => \"count\",
        Mark(c) => \"mark\",
    }
}
pub fn count_of(t: Token) -> i64 {
    match (t) {
        Count(n) => n,
        Eof => 0,
        Ident(s) => 0,
        Mark(c) => 0,
    }
}
pub fn maybe_tok(present: bool) -> Token? {
    if (present) { Some(Count(7)) } else { None }
}";

#[test]
fn call_values_marshals_variant_return() {
    // A variant is returned through a hidden sret pointer and marshaled back as
    // `FfiValue::Variant(case_name, payload)` — the active case's constructor name
    // plus its payload values in positional order (empty for a nullary case).
    let e = Engine::compile(VARIANT_SRC, &["classify"]).unwrap();
    use aipl::FfiValue::{Int, Str, Variant};

    // Nullary case: empty payload.
    assert_eq!(
        e.call_values("classify", &[Int(0)]).unwrap(),
        Variant("Eof".into(), vec![])
    );
    // `str` payload: a freshly-built heap string, copied out with its retained
    // reference released.
    assert_eq!(
        e.call_values("classify", &[Int(1)]).unwrap(),
        Variant("Ident".into(), vec![Str("a long ident value!".into())])
    );
    // Scalar (i64) payload.
    assert_eq!(
        e.call_values("classify", &[Int(2)]).unwrap(),
        Variant("Count".into(), vec![Int(42)])
    );
    // `char` payload rides its codepoint as an `Int`.
    assert_eq!(
        e.call_values("classify", &[Int(9)]).unwrap(),
        Variant("Mark".into(), vec![Int('Z' as i64)])
    );
}

#[test]
fn call_values_marshals_variant_param() {
    // A variant passed as `FfiValue::Variant` is written into a caller-allocated
    // buffer (tag at offset 0, payload at each field's offset); the callee gets a
    // pointer to it — the same ABI as a struct param, on the input side.
    let e = Engine::compile(VARIANT_SRC, &["describe", "count_of", "id"]).unwrap();
    use aipl::FfiValue::{Int, Str, Variant};

    // Nullary case round-trips through `describe`.
    assert_eq!(
        e.call_values("describe", &[Variant("Eof".into(), vec![])])
            .unwrap(),
        Str("eof".into())
    );
    // A `str` payload (long enough to be heap, exercising the borrowed-str path).
    assert_eq!(
        e.call_values(
            "describe",
            &[Variant(
                "Ident".into(),
                vec![Str("the identifier text".into())]
            )]
        )
        .unwrap(),
        Str("the identifier text".into())
    );
    // A scalar payload survives the round trip: `count_of(Count(n)) == n`.
    assert_eq!(
        e.call_values("count_of", &[Variant("Count".into(), vec![Int(99)])])
            .unwrap(),
        Int(99)
    );

    // Unknown case name is rejected.
    assert!(e
        .call_values("describe", &[Variant("Nope".into(), vec![])])
        .is_err());
    // Wrong payload arity is rejected.
    assert!(e
        .call_values("describe", &[Variant("Ident".into(), vec![])])
        .is_err());
    // FfiValue::Variant for a non-variant param is rejected.
    let e2 = Engine::compile(
        "pub fn id(x: i64) -> i64 { x }",
        &["describe", "count_of", "id"],
    )
    .unwrap();
    assert!(e2
        .call_values("id", &[Variant("Eof".into(), vec![])])
        .is_err());
}

#[test]
fn call_values_marshals_optional_variant_return() {
    // `Token?` — an optional whose core is a variant — rides the sret pointer as a
    // flattened `{ tag, Token }`, marshaled back as `Opt(Some(Variant))` / `Opt(None)`.
    let e = Engine::compile(VARIANT_SRC, &["maybe_tok"]).unwrap();
    use aipl::FfiValue::{Int, Opt, Variant};
    assert_eq!(
        e.call_values("maybe_tok", &[Int(1)]).unwrap(),
        Opt(Some(Box::new(Variant("Count".into(), vec![Int(7)]))))
    );
    assert_eq!(e.call_values("maybe_tok", &[Int(0)]).unwrap(), Opt(None));
}

#[test]
fn call_values_marshals_variant_with_composite_payload() {
    // A variant payload may itself be a composite (here an array), read
    // recursively — the active case's payload comes back nested.
    let src = "\
variant Bag = Full(i64[]) | Empty
pub fn full() -> Bag { Full([1, 2]) }
pub fn empty() -> Bag { Empty }";
    let e = Engine::compile(src, &["full", "empty"]).unwrap();
    use aipl::FfiValue::{Array, Int, Variant};
    assert_eq!(
        e.call_values("full", &[]).unwrap(),
        Variant("Full".into(), vec![Array(vec![Int(1), Int(2)])])
    );
    assert_eq!(
        e.call_values("empty", &[]).unwrap(),
        Variant("Empty".into(), vec![])
    );
}

#[test]
fn call_values_marshals_a_recursive_variant() {
    // A variant whose payload is an array of itself — the shape every syntax
    // tree is, and the one the AIPL-side AST rests on. `check_ffi_return` walks
    // a variant's case payloads to decide marshalability, so a case that
    // mentions its own type is where that walk would recurse forever if nothing
    // stopped it; and the reader has to follow the same cycle at run time
    // without a static depth to work from.
    let src = "\
variant Tree = Leaf(i64) | Node(Tree[])
pub fn leaf() -> Tree { Leaf(7) }
pub fn deep() -> Tree { Node([Leaf(1), Node([Leaf(2), Leaf(3)]), Node([])]) }";
    let e = Engine::compile(src, &["leaf", "deep"]).unwrap();
    use aipl::FfiValue::{Array, Int, Variant};
    let leaf = |n| Variant("Leaf".into(), vec![Int(n)]);
    assert_eq!(e.call_values("leaf", &[]).unwrap(), leaf(7));
    assert_eq!(
        e.call_values("deep", &[]).unwrap(),
        Variant(
            "Node".into(),
            vec![Array(vec![
                leaf(1),
                Variant("Node".into(), vec![Array(vec![leaf(2), leaf(3)])]),
                Variant("Node".into(), vec![Array(vec![])]),
            ])]
        )
    );
}

#[test]
fn call_values_marshals_a_mutually_recursive_ast() {
    // The shape an AST actually is, and the one the "lower in AIPL, marshal the
    // result" bridge stands or falls on: a struct and a variant that reach each
    // other, so *both* are boxed, carrying a non-boxed struct (`Span`) inline,
    // an optional boxed field, and an array of boxed values. Every edge here is
    // one the reader has to follow differently.
    let src = "\
struct Span { start: i64, end: i64 }
struct Expr { kind: Kind, span: Span }
variant Kind = Num(i64) | Neg(Expr) | Call(str, Expr[]) | Tail(Expr?)

fn at(k: Kind, s: i64, e: i64) -> Expr { kind: k, span: Span { start: s, end: e } }
pub fn tree() -> Expr {
    at(Call(\"f\", [at(Num(1), 2, 3), at(Neg(at(Num(4), 5, 6)), 7, 8)]), 0, 9)
}
pub fn empty_tail() -> Expr { at(Tail(None), 0, 1) }
pub fn some_tail() -> Expr { at(Tail(Some(at(Num(2), 3, 4))), 0, 5) }";
    let e = Engine::compile(src, &["tree", "empty_tail", "some_tail"]).unwrap();
    use aipl::FfiValue::{Array, Int, Opt, Str, Struct, Variant};

    let span = |s, t| Struct(vec![("start".into(), Int(s)), ("end".into(), Int(t))]);
    let expr = |k, s, t| Struct(vec![("kind".into(), k), ("span".into(), span(s, t))]);
    let num = |n, s, t| expr(Variant("Num".into(), vec![Int(n)]), s, t);

    assert_eq!(
        e.call_values("tree", &[]).unwrap(),
        expr(
            Variant(
                "Call".into(),
                vec![
                    Str("f".into()),
                    Array(vec![
                        num(1, 2, 3),
                        expr(Variant("Neg".into(), vec![num(4, 5, 6)]), 7, 8),
                    ]),
                ]
            ),
            0,
            9
        )
    );

    // An optional boxed field, both ways — `none` must not be dereferenced.
    assert_eq!(
        e.call_values("empty_tail", &[]).unwrap(),
        expr(Variant("Tail".into(), vec![Opt(None)]), 0, 1)
    );
    assert_eq!(
        e.call_values("some_tail", &[]).unwrap(),
        expr(
            Variant("Tail".into(), vec![Opt(Some(Box::new(num(2, 3, 4))))]),
            0,
            5
        )
    );
}

#[test]
fn reading_a_boxed_return_balances_its_refcount() {
    // The reader takes the one strong reference the callee returned and releases
    // it after reading, letting the drop cascade reclaim the children. Getting
    // that wrong is silent in a single call — a leak grows nothing visible, and a
    // double-release usually survives once — so call it enough times that neither
    // does. A corrupt heap aborts here; a leak shows as RSS growth.
    let src = "\
variant Tree = Leaf(str) | Node(Tree[])
pub fn tree() -> Tree { Node([Leaf(\"a heap string, not an inline one\"), Node([Leaf(\"b\")])]) }";
    let e = Engine::compile(src, &["tree"]).unwrap();
    let first = e.call_values("tree", &[]).unwrap();
    for _ in 0..10_000 {
        assert_eq!(e.call_values("tree", &[]).unwrap(), first);
    }
}

#[test]
fn call_values_still_refuses_a_boxed_argument() {
    // Reading a boxed value back is now supported; *building* one from the host
    // is not, and the refusal must stay pointed rather than becoming a crash —
    // the host has no way to construct the refcounted block the callee expects.
    let src = "\
variant Tree = Leaf(i64) | Node(Tree[])
pub fn depth(t: Tree) -> i64 { 0 }";
    let e = Engine::compile(src, &["depth"]).unwrap();
    let err = e
        .call_values(
            "depth",
            &[aipl::FfiValue::Variant(
                "Leaf".into(),
                vec![aipl::FfiValue::Int(1)],
            )],
        )
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("recursive type"),
        "expected a pointed refusal, got {err:?}"
    );
}

/// Array returns over a spread of element types: scalars, `str`, `bool`
/// (bit-packed), `char` (str-shaped), nested arrays, structs, and variants — the
/// last being the shape the AIPL lexer needs (a `Token[]` token stream).
const ARRAY_SRC: &str = "\
import { equal as ==} from builtins;
struct Span { start: i64, end: i64 }
variant Token = Eof | Ident(str) | Count(i64)
pub fn ints(n: i64) -> i64[] { if (n == 0) { [] } else { [10, 20, 30] } }
pub fn strs() -> str[] { [\"alpha\", \"beta is a longer word\", \"gamma\"] }
pub fn bools() -> bool[] { [true, false, true, true] }
pub fn chars() -> char[] { ['a', 'b', 'c'] }
pub fn nested() -> i64[][] { [[1, 2], [], [3]] }
pub fn spans() -> Span[] { [Span { start: 1, end: 2 }, Span { start: 3, end: 4 }] }
pub fn tokens() -> Token[] { [Eof, Ident(\"a heap identifier\"), Count(7)] }
pub fn maybe(present: bool) -> i64[]? { if (present) { Some([1, 2]) } else { None } }";

#[test]
fn call_values_marshals_array_return() {
    let e = Engine::compile(
        ARRAY_SRC,
        &[
            "ints", "strs", "bools", "chars", "nested", "spans", "tokens",
        ],
    )
    .unwrap();
    use aipl::FfiValue::{Array, Int, Str, Struct, Variant};

    // Scalars, plus the empty-array case (an empty `Array`).
    assert_eq!(
        e.call_values("ints", &[Int(1)]).unwrap(),
        Array(vec![Int(10), Int(20), Int(30)])
    );
    assert_eq!(e.call_values("ints", &[Int(0)]).unwrap(), Array(vec![]));

    // `str[]`: each element's bytes copied out (a mix of inline and heap strings);
    // the block's single reference releases them.
    assert_eq!(
        e.call_values("strs", &[]).unwrap(),
        Array(vec![
            Str("alpha".into()),
            Str("beta is a longer word".into()),
            Str("gamma".into()),
        ])
    );

    // `bool[]` is bit-packed; each bit comes back as Int 0/1.
    assert_eq!(
        e.call_values("bools", &[]).unwrap(),
        Array(vec![Int(1), Int(0), Int(1), Int(1)])
    );

    // `char[]` is str-shaped: decoded to codepoints.
    assert_eq!(
        e.call_values("chars", &[]).unwrap(),
        Array(vec![Int('a' as i64), Int('b' as i64), Int('c' as i64)])
    );

    // Nested arrays, including an empty inner array.
    assert_eq!(
        e.call_values("nested", &[]).unwrap(),
        Array(vec![
            Array(vec![Int(1), Int(2)]),
            Array(vec![]),
            Array(vec![Int(3)]),
        ])
    );

    // Array of structs: each element read inline, field by field.
    assert_eq!(
        e.call_values("spans", &[]).unwrap(),
        Array(vec![
            Struct(vec![("start".into(), Int(1)), ("end".into(), Int(2))]),
            Struct(vec![("start".into(), Int(3)), ("end".into(), Int(4))]),
        ])
    );

    // Array of variants — the lexer's token-stream shape. The `str` payload is
    // borrowed from the block (copied out, released with the block).
    assert_eq!(
        e.call_values("tokens", &[]).unwrap(),
        Array(vec![
            Variant("Eof".into(), vec![]),
            Variant("Ident".into(), vec![Str("a heap identifier".into())]),
            Variant("Count".into(), vec![Int(7)]),
        ])
    );
}

#[test]
fn call_values_marshals_optional_array_return() {
    // `i64[]?` — an optional whose core is an array — rides the sret pointer, its
    // present core array read (and released) like a bare array return.
    let e = Engine::compile(ARRAY_SRC, &["maybe"]).unwrap();
    use aipl::FfiValue::{Array, Int, Opt};
    assert_eq!(
        e.call_values("maybe", &[Int(1)]).unwrap(),
        Opt(Some(Box::new(Array(vec![Int(1), Int(2)]))))
    );
    assert_eq!(e.call_values("maybe", &[Int(0)]).unwrap(), Opt(None));
}

/// Array *parameters* over the same spread of element types `ARRAY_SRC` returns:
/// scalars, `str`, `bool` (bit-packed), `char` (str-shaped), nested arrays,
/// optionals, structs, and variants. Each function consumes the array in a way
/// that reads every element, so a mis-sized stride or a wrong tag shows up as a
/// wrong answer rather than passing unnoticed.
const ARRAY_PARAM_SRC: &str = "\
import { value_or, wrapping_add_assign as +=, wrapping_sub as -, wrapping_increment as ++ } from builtins;\nimport { extend, len, push } from lists;
struct Span { start: i64, end: i64 }
variant Token = Eof | Ident(str) | Count(i64)

pub fn total(xs: i64[]) -> i64 {
    mut sum = 0;
    for (let x : xs) {
        set sum += x;
    }
    sum
}
pub fn count(xs: i64[]) -> u64 { len(xs) }
pub fn concat_all(parts: str[]) -> str {
    mut out = \"\";
    for (let p : parts) {
        set out.extend(p);
    }
    out
}
pub fn echo(parts: str[]) -> str[] { parts }
pub fn trues(bs: bool[]) -> i64 {
    mut n = 0;
    for (let b : bs) {
        if (b) {
            set n++;
        };
    }
    n
}
pub fn echo_chars(cs: char[]) -> char[] { cs }
pub fn char_count(cs: char[]) -> u64 { len(cs) }
pub fn grid_total(grid: i64[][]) -> i64 {
    mut sum = 0;
    for (let row : grid) {
        set sum += total(row);
    }
    sum
}
pub fn somes(xs: i64?[]) -> i64 {
    mut n = 0;
    for (let x : xs) {
        let add = x.value_or(100);
        set n += add;
    }
    n
}
pub fn span_total(ss: Span[]) -> i64 {
    mut n = 0;
    for (let Span { start, end } : ss) {
        set n += end - start;
    }
    n
}
pub fn describe_all(ts: Token[]) -> str {
    mut out = \"\";
    for (let t : ts) {
        let piece = match (t) {
            Eof => \"<eof>\",
            Ident(s) => s,
            Count(n) => \"<count>\",
        };
        set out.extend(piece);
    }
    out
}
pub fn appended(xs: i64[], v: i64) -> i64[] {
    mut ys = xs; #[allow]
    set ys.push(v);
    ys
}";

/// A narrow integer is packed at its own width in an array, so the FFI has to
/// write and read it at that width both ways — a word apiece would overrun a
/// one-byte-per-element block and read its neighbours as the high bytes.
#[test]
fn call_values_marshals_narrow_integer_arrays() {
    let e = Engine::compile(
        "\
import { value_or } from builtins;
fn third(xs: u8[]) -> u8 { xs[2].value_or(0) }
fn swings() -> i16[] { [-32768, 5, 32767] }
fn echo(xs: i8[]) -> i8[] { xs }",
        &["third", "swings", "echo"],
    )
    .unwrap();
    use aipl::FfiValue::{Array, Int};
    assert_eq!(
        e.call_values("third", &[Array(vec![Int(255), Int(1), Int(7)])])
            .unwrap(),
        Int(7)
    );
    assert_eq!(
        e.call_values("swings", &[]).unwrap(),
        Array(vec![Int(-32768), Int(5), Int(32767)])
    );
    assert_eq!(
        e.call_values("echo", &[Array(vec![Int(-128), Int(0), Int(127)])])
            .unwrap(),
        Array(vec![Int(-128), Int(0), Int(127)])
    );
}

#[test]
fn call_values_marshals_array_params() {
    // An array argument is a host-built block the callee borrows: `STATIC_REFCOUNT`
    // so its retains/releases no-op, elements written in the callee's own inline
    // representation. Every element type the FFI marshals *out* also goes in.
    let e = Engine::compile(
        ARRAY_PARAM_SRC,
        &[
            "total",
            "count",
            "concat_all",
            "echo",
            "trues",
            "echo_chars",
            "char_count",
            "grid_total",
            "somes",
        ],
    )
    .unwrap();
    use aipl::FfiValue::{Array, Int, Opt, Str};

    // Scalars, and the empty array (a real zero-length block, so `len` is 0).
    assert_eq!(
        e.call_values("total", &[Array(vec![Int(10), Int(20), Int(30)])])
            .unwrap(),
        Int(60)
    );
    assert_eq!(e.call_values("count", &[Array(vec![])]).unwrap(), Int(0));
    assert_eq!(
        e.call_values("count", &[Array(vec![Int(1), Int(2)])])
            .unwrap(),
        Int(2)
    );

    // `str[]`: a mix of inline (<= 7 bytes) and borrowed-heap element strings.
    assert_eq!(
        e.call_values(
            "concat_all",
            &[Array(vec![
                Str("alpha".into()),
                Str("-beta is a longer word-".into()),
                Str("gamma".into()),
            ])]
        )
        .unwrap(),
        Str("alpha-beta is a longer word-gamma".into())
    );

    // Handing the argument straight back: the returned block is ours, so the
    // bytes have to be copied out before the argument buffers are freed.
    assert_eq!(
        e.call_values(
            "echo",
            &[Array(vec![
                Str("first element".into()),
                Str("second".into())
            ])]
        )
        .unwrap(),
        Array(vec![Str("first element".into()), Str("second".into())])
    );

    // `bool[]` is bit-packed — 9 elements spill into a second byte.
    assert_eq!(
        e.call_values(
            "trues",
            &[Array(vec![
                Int(1),
                Int(0),
                Int(1),
                Int(1),
                Int(0),
                Int(1),
                Int(0),
                Int(1),
                Int(1),
            ])]
        )
        .unwrap(),
        Int(6)
    );

    // `char[]` shares `str`'s representation: codepoints in, packed UTF-8 bytes
    // in the block, decoded back to codepoints on the way out (`é` is two bytes,
    // so a byte/codepoint mixup wouldn't survive the round trip).
    let chars = Array(vec![Int('a' as i64), Int('b' as i64), Int('é' as i64)]);
    assert_eq!(
        e.call_values("echo_chars", &[chars.clone()]).unwrap(),
        chars
    );
    // `len` on a `char[]` is `str`'s byte length, representation and all — `é`
    // is two of the four bytes here.
    assert_eq!(e.call_values("char_count", &[chars]).unwrap(), Int(4));

    // Nested arrays: each element is itself a block, built the same way.
    assert_eq!(
        e.call_values(
            "grid_total",
            &[Array(vec![
                Array(vec![Int(1), Int(2)]),
                Array(vec![]),
                Array(vec![Int(3)]),
            ])]
        )
        .unwrap(),
        Int(6)
    );

    // `i64?[]`: each element is an inline `{ tag, core }` (a `none` counts 100,
    // so a mis-tagged element can't pass unnoticed).
    let some = |v: i64| Opt(Some(Box::new(Int(v))));
    assert_eq!(
        e.call_values("somes", &[Array(vec![some(1), Opt(None), some(3)])])
            .unwrap(),
        Int(104)
    );
}

#[test]
fn call_values_marshals_composite_array_params() {
    // Struct and variant elements: written inline at the element stride, field
    // by field (a `str` payload becomes a borrowed value word inside the block).
    let e = Engine::compile(ARRAY_PARAM_SRC, &["span_total", "describe_all"]).unwrap();
    use aipl::FfiValue::{Array, Int, Str, Struct, Variant};

    let span = |a, b| Struct(vec![("start".into(), Int(a)), ("end".into(), Int(b))]);
    assert_eq!(
        e.call_values("span_total", &[Array(vec![span(1, 4), span(10, 12)])])
            .unwrap(),
        Int(5)
    );

    // The token-stream shape: nullary, `str`-payload, and scalar-payload cases.
    assert_eq!(
        e.call_values(
            "describe_all",
            &[Array(vec![
                Variant("Eof".into(), vec![]),
                Variant("Ident".into(), vec![Str("a heap identifier".into())]),
                Variant("Count".into(), vec![Int(7)]),
            ])]
        )
        .unwrap(),
        Str("<eof>a heap identifier<count>".into())
    );
}

#[test]
fn array_param_grows_into_a_copy() {
    // `mut ys = xs; set ys.push(v)` — the callee grows the array it was handed.
    // The host's block is exactly `len` elements with no spare capacity, so a
    // push that mistook it for its own would write past the end or `realloc` it
    // out from under the host's own free. (Codegen sends this through the
    // *copying* `aipl_array_push`: an FFI entry is the borrow form of the
    // function, whose parameter isn't moved in and so isn't exclusive.)
    let e = Engine::compile(ARRAY_PARAM_SRC, &["appended", "total"]).unwrap();
    use aipl::FfiValue::{Array, Int};

    let xs = Array(vec![Int(1), Int(2), Int(3)]);
    assert_eq!(
        e.call_values("appended", &[xs.clone(), Int(4)]).unwrap(),
        Array(vec![Int(1), Int(2), Int(3), Int(4)])
    );
    // The same elements passed again still read back as themselves.
    assert_eq!(e.call_values("total", &[xs]).unwrap(), Int(6));
}

#[test]
fn call_values_marshals_composite_params() {
    // The input side takes whatever the output side does, to any depth: a struct
    // field may be a `str`, a nested struct, or an array; and an optional or a
    // result is passed by pointer as its flattened `{ tag, core }`, the same
    // buffer shape the sret path reads a return value out of.
    let src = "\
import { wrapping_add as +, wrapping_sub as - } from builtins;\nimport { len } from lists;
struct Span { start: i64, end: i64 }
struct Note { message: str, span: Span, tags: i64[] }
pub fn note_size(n: Note) -> u64 { len(n.message) + len(n.tags) } #[allow]
pub fn note_width(n: Note) -> i64 { n.span.end - n.span.start } #[allow]
pub fn note_text(n: Note) -> str { n.message } #[allow]
pub fn span_end(s: Span?) -> i64 {
    match (s) {
        Some(v) => v.end,
        None => -1, #[allow]
    }
}
pub fn depth(n: i64??) -> i64 {
    match (n) {
        Some(inner) => match (inner) {
            Some(v) => v, #[allow]
            None => -1,
        },
        None => -2, #[allow]
    }
}
pub fn or_zero(r: i64!str) -> i64 {
    match (r) {
        Ok(v) => v,
        Err(e) => 0,
    }
}
pub fn why(r: i64!str) -> str {
    match (r) {
        Ok(v) => \"\",
        Err(e) => e,
    }
}";
    let e = Engine::compile(
        src,
        &[
            "note_size",
            "note_width",
            "note_text",
            "span_end",
            "depth",
            "or_zero",
            "why",
        ],
    )
    .unwrap();
    use aipl::FfiValue::{Array, Int, Opt, Res, Str, Struct};

    // A struct whose fields are a buffer-backed `str`, a nested struct, and an
    // array. `message` is past the 22-byte inline capacity on purpose: it used to
    // read "a heap message" at 14 bytes, which is inline and owns no allocation at
    // all, so the nested-`str` field was never written or freed as one. (None of
    // these parameters *consumes* its argument, so this is the allocation path
    // rather than the ownership one `call_values_marshals_str_return` covers.)
    let note = Struct(vec![
        (
            "message".into(),
            Str("a message past the inline capacity".into()),
        ),
        (
            "span".into(),
            Struct(vec![("start".into(), Int(2)), ("end".into(), Int(5))]),
        ),
        ("tags".into(), Array(vec![Int(1), Int(2)])),
    ]);
    assert_eq!(
        e.call_values("note_size", &[note.clone()]).unwrap(),
        Int(34 + 2)
    );
    assert_eq!(
        e.call_values("note_width", &[note.clone()]).unwrap(),
        Int(3)
    );
    assert_eq!(
        e.call_values("note_text", &[note]).unwrap(),
        Str("a message past the inline capacity".into())
    );

    // Optionals: `some(struct)` / `none`, and a nested `i64??` whose tag counts
    // the `some` layers (2 / 1 / 0).
    let some = |v| Opt(Some(Box::new(v)));
    assert_eq!(
        e.call_values(
            "span_end",
            &[some(Struct(vec![
                ("start".into(), Int(1)),
                ("end".into(), Int(9))
            ]))]
        )
        .unwrap(),
        Int(9)
    );
    assert_eq!(e.call_values("span_end", &[Opt(None)]).unwrap(), Int(-1));
    assert_eq!(
        e.call_values("depth", &[some(some(Int(7)))]).unwrap(),
        Int(7)
    );
    assert_eq!(e.call_values("depth", &[some(Opt(None))]).unwrap(), Int(-1));
    assert_eq!(e.call_values("depth", &[Opt(None)]).unwrap(), Int(-2));

    // Results: each side written at the shared value offset, tagged 1 / 0.
    assert_eq!(
        e.call_values("or_zero", &[Res(Ok(Box::new(Int(42))))])
            .unwrap(),
        Int(42)
    );
    assert_eq!(
        e.call_values("or_zero", &[Res(Err(Box::new(Str("nope".into()))))])
            .unwrap(),
        Int(0)
    );
    assert_eq!(
        e.call_values(
            "why",
            &[Res(Err(Box::new(Str("a long failure reason".into()))))]
        )
        .unwrap(),
        Str("a long failure reason".into())
    );
}

#[test]
fn call_values_validates_array_params() {
    let e = Engine::compile(
        ARRAY_PARAM_SRC,
        &["count", "total", "span_total", "grid_total"],
    )
    .unwrap();
    use aipl::FfiValue::{Array, Int, Str};

    // An `Array` for a non-array param, and a non-`Array` for an array param.
    assert!(e.call_values("count", &[Int(3)]).is_err());
    assert!(e
        .call_values("total", &[Array(vec![Str("not an int".into())])])
        .is_err());
    // An element of the wrong shape is caught before the call, not written as a
    // misread word.
    assert!(e.call_values("span_total", &[Array(vec![Int(1)])]).is_err());
    assert!(e.call_values("grid_total", &[Array(vec![Int(1)])]).is_err());
}

#[test]
fn call_values_validates_variant_against_param_type() {
    let src = "\
import { wrapping_add as + } from builtins;
pub fn add(a: i64, b: i64) -> i64 { a + b }
pub fn id(s: str) -> str { s }";
    let e = Engine::compile(src, &["add", "id"]).unwrap();
    use aipl::FfiValue::{Int, Str};
    // Scalars still marshal via `Int`.
    assert_eq!(e.call_values("add", &[Int(2), Int(3)]).unwrap(), Int(5));
    // A `Str` for an `i64` param, or an `Int` for a `str` param, is rejected.
    assert!(e.call_values("add", &[Str("x".into()), Int(1)]).is_err());
    assert!(e.call_values("id", &[Int(0)]).is_err());
}

// ---------------------------------------------------------------------------
// The examples in `aipl`'s public docs, executed.
//
// These were `no_run` doctests, which compiled the example but never ran it —
// and being doctests, `cargo nextest` skipped them entirely, so the handoff
// needed a separate `cargo test --doc` step to keep the coverage. As ordinary
// tests they run with everything else and actually *execute*, which is what
// makes a documented example trustworthy. Each mirrors the doc block it is
// named for; keep the two in step when either changes.
// ---------------------------------------------------------------------------

/// The `Engine` type's own example: compile a one-function program and call it.
#[test]
fn doc_example_engine() {
    let src =
        "import { wrapping_add as + } from builtins; pub fn add(a: i64, b: i64) -> i64 { a + b }";
    let engine = Engine::compile(src, &["add"]).unwrap();
    assert_eq!(engine.call("add", &[2, 3]).unwrap(), 5);
}

/// [`Engine::compile_sources`]'s example: two in-memory files, one importing the
/// other by name. Distinct from `compile_sources_embeds_separate_files_via_include_str`
/// in that the sources are written inline rather than `include_str!`d.
///
/// The names carry their `./` here because the loader requires it — matching the
/// doc block, which said `"calc.aipl"` and so panicked on `non-relative path`.
/// Being `no_run`, the doctest compiled that example without ever running it.
#[test]
fn doc_example_compile_sources() {
    let engine = Engine::compile_sources(&[
        (
            "./calc.aipl",
            "import { square } from \"./mathlib.aipl\";\n\
             import { wrapping_add as + } from builtins;\n\
             pub fn sum_of_squares(a: i64, b: i64) -> i64 { square(a) + square(b) }",
        ),
        (
            "./mathlib.aipl",
            "import { wrapping_mul as * } from builtins; pub fn square(n: i64) -> i64 { n * n }",
        ),
    ], &["sum_of_squares"])
    .unwrap();
    assert_eq!(engine.call("sum_of_squares", &[3, 4]).unwrap(), 25);
}

/// [`Engine::call_values`]'s example: `str` arguments marshaled in, an `i64` out.
#[test]
fn doc_example_call_values() {
    let src = "import { wrapping_add as +, equal as ==, logical_and as &&, value_or } from builtins;\nimport { map } from lists;\n\
               fn both_spaces(a: str, b: str, i: i64) -> bool {\n\
                 a[i].map(|x| b[i].map(|y| x == ' ' && y == ' ').value_or(false)).value_or(false) }\n\
               fn go(a: str, b: str, i: i64) -> i64 {\n\
                 if (both_spaces(a, b, i)) { go(a, b, i + 1) } else { i } }\n\
               pub fn common_space_prefix(a: str, b: str) -> i64 { go(a, b, 0) }";
    let engine = Engine::compile(src, &["common_space_prefix"]).unwrap();
    use aipl::FfiValue;
    let n = engine
        .call_values(
            "common_space_prefix",
            &[FfiValue::Str("    x".into()), FfiValue::Str("  y".into())],
        )
        .unwrap();
    assert_eq!(n, FfiValue::Int(2));
}

#[test]
fn compile_file_loads_functions_from_separate_files() {
    // The compiler-in-AIPL direction: helpers live in their own `.aipl` files,
    // a root file imports them, and the FFI loads the root and calls its
    // functions by name — the imported helper is reached transitively.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ffi_fixtures/calc.aipl");
    let e = Engine::compile_file(&root, &["sum_of_squares"]).unwrap();
    assert_eq!(e.call("sum_of_squares", &[3, 4]).unwrap(), 25); // 9 + 16
}

#[test]
fn compile_sources_embeds_separate_files_via_include_str() {
    // The same fixtures `compile_file` loads from disk, compiled instead from
    // in-memory sources (as a host would `include_str!` them). `calc.aipl`
    // imports `from "./mathlib.aipl"`, which resolves by name to the supplied
    // "mathlib.aipl" entry — nothing is read from disk.
    let e = Engine::compile_sources(
        &[
            ("./calc.aipl", include_str!("../ffi_fixtures/calc.aipl")), // root (first)
            (
                "./mathlib.aipl",
                include_str!("../ffi_fixtures/mathlib.aipl"),
            ),
        ],
        &["sum_of_squares"],
    )
    .unwrap();
    assert_eq!(e.call("sum_of_squares", &[3, 4]).unwrap(), 25);
}

#[test]
fn compile_sources_rejects_a_missing_module() {
    // calc.aipl imports "mathlib.aipl", which we don't supply.
    let err = Engine::compile_sources(
        &[(
            "./ffi_fixtures/calc.aipl",
            include_str!("../ffi_fixtures/calc.aipl"),
        )],
        &[],
    );
    let errs = err.err().expect("Should err");
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].message, "imported module \"mathlib.aipl\" was not provided to compile_sources. Sources: {\"./ffi_fixtures/calc.aipl\"}");
}

#[test]
fn compile_sources_requires_relative_names() {
    // Source names are matched verbatim against the `from "./..."` clauses that
    // reach them, so a bare `"calc.aipl"` names nothing. It reports that rather
    // than panicking: the names come from the host, so a wrong one is a caller
    // error to explain, not an invariant to assert.
    let errs = Engine::compile_sources(&[("calc.aipl", "pub fn f() -> i64 { 1 }")], &[])
        .err()
        .expect("a name without `./` is rejected");
    assert_eq!(errs.len(), 1);
    assert_eq!(
        errs[0].message,
        "source name \"calc.aipl\" must be a relative path starting with \"./\" (e.g. \"./calc.aipl\"); imports resolve against these names by exact match"
    );
}

/// Recursively collect `.aipl` files under `dir` — walked by the dogfooded AIPL
/// `find_files` (see [`aipl::codegen::find_files`]), not `std::fs`.
fn collect_aipl(dir: &Path, out: &mut Vec<PathBuf>) {
    let dir = dir.to_str().expect("utf-8 directory path");
    let found = aipl::codegen::find_files(dir, ".aipl")
        .unwrap_or_else(|e| panic!("find_files({dir:?}): {e}"));
    out.extend(found.into_iter().map(PathBuf::from));
}

/// Every `.aipl` file embedded in a compiler crate (used via the FFI) must carry
/// `.test` blocks — the CLAUDE.md rule that an AIPL function the compiler calls
/// is tested like any other.
///
/// Only the *presence* of the blocks, which is the one thing nothing else
/// checks. Whether they **pass** is checked once per file, by the case each
/// `crates/**/*.aipl` already is: `collect_all_cases` discovers them with this
/// same `find_files` walk, and a case whose source holds `.test` spawns
/// `aipl check` on it and requires success (see `tests/cases.rs`). This test
/// used to re-run all of them as one `aipl check crates`, which cost **123
/// seconds** — a serial long pole the runner cannot parallelize away, for an
/// answer the per-case tests had already given. Breaking an assert in
/// `trim_prefix.aipl` fails `cases_aipl_codegen_src_trim_prefix` in under a
/// second, naming the file and line.
///
/// Formatting is covered too, and also not here: `all_aipl_files_stay_formatted`
/// enforces canonical format over `crates/` among its roots, which is the other
/// half of what `aipl check` over a directory reports.
#[test]
fn compiler_aipl_files_are_tested() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("crates");
    let mut files = Vec::new();
    collect_aipl(&crates, &mut files);
    assert!(
        !files.is_empty(),
        "no compiler .aipl files found under {} — did discovery break?",
        crates.display()
    );
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap();
        // A test hangs from the function it covers (`.test(`); a file with no function to cover,
        // such as one of declarations alone, has a top-level `test({ .. })`.
        assert!(
            src.contains(".test(") || src.contains("\ntest({"),
            "{} has no `.test` block — aipl functions used in the compiler must be tested",
            f.display()
        );
    }
}

#[test]
fn surfaces_compile_errors() {
    // Body type doesn't match the declared return — a checker error.
    let err = Engine::compile("pub fn f() -> i64 { \"oops\" }", &[]);
    assert!(err.is_err());
}

/// The importable builtins are the AIPL table's, and `Callee` has an arm for each, in the table's order.
#[test]
fn the_builtins_table_lists_the_importable_callees() {
    aipl::codegen::install_parser_hooks();
    use aipl_syntax::ast::Callee;
    use aipl_syntax::builtin::Builtin;
    let listed: Vec<&Callee> = Builtin::all().iter().map(|b| &b.callee).collect();
    let arms: Vec<&Callee> = Callee::IMPORTABLE.iter().collect();
    assert_eq!(listed, arms);
    // The AIPL `Callee` case of each row is the Rust arm of the same name.
    for (row, arm) in aipl::codegen::builtin_table().iter().zip(arms) {
        let debug = format!("{arm:?}");
        assert_eq!(
            row.arm,
            debug.split('(').next().unwrap(),
            "{}",
            row.import_name
        );
    }
}

/// The operator builtins the AIPL table lists, each with the operator and implementation it names, in
/// the order a diagnostic suggests them.
#[test]
fn the_builtins_table_lists_the_operator_builtins() {
    aipl::codegen::install_parser_hooks();
    use aipl_syntax::ast::Callee;
    let rows = aipl::codegen::operator_table();
    let mut operators: Vec<&str> = rows.iter().map(|(_, op, _)| op.as_str()).collect();
    operators.sort();
    operators.dedup();
    let declared: usize = operators
        .iter()
        .map(|op| aipl_syntax::operator_named_forms(op).len())
        .sum();
    assert_eq!(rows.len(), declared);
    assert_eq!(rows.len(), 39);
    for (name, operator, implementation) in &rows {
        let (declared_operator, declared_impl) =
            aipl_syntax::operator_builtin(name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(operator, declared_operator, "{name}");
        assert_eq!(
            Callee::from_case_name(implementation).as_ref(),
            Some(declared_impl),
            "{name}"
        );
    }
    // The order a diagnostic suggests them in.
    for op in operators {
        let table: Vec<&str> = rows
            .iter()
            .filter(|(_, o, _)| o == op)
            .map(|(n, _, _)| n.as_str())
            .collect();
        assert_eq!(table, aipl_syntax::operator_named_forms(op), "{op}");
    }
}

#[test]
fn a_builtin_is_found_by_callee_and_by_name() {
    aipl::codegen::install_parser_hooks();
    use aipl_syntax::ast::Callee;
    use aipl_syntax::ast::SeqShape;
    use aipl_syntax::builtin::Builtin;
    let len = Builtin::named_in("lists", "len").expect("`len` is a builtin of lists");
    assert_eq!(len.callee, Callee::Len);
    assert_eq!(Builtin::of(&Callee::Len), Some(len));
    assert_eq!(Builtin::named_in("lists", "__builtin_len"), None);
    // `len` is imported from `lists`, not from `builtins`.
    assert_eq!(Builtin::named("len"), None);
    assert_eq!(Builtin::of(&Callee::User("len".into())), None);
    assert_eq!(Builtin::of(&Callee::SomeConstructor), None);
    // A shape-variadic builtin is found whatever shape was decided.
    let decided = Callee::StartsWith(SeqShape::Elem);
    assert_eq!(Builtin::of(&decided).map(|b| b.name()), Some("starts_with"));
    // An import spelling, not a canonical name.
    assert_eq!(Callee::importable("len"), None);
    assert_eq!(Callee::importable("__builtin_len"), None);
    assert_eq!(
        Callee::importable("wrapping_add"),
        Some(Callee::WrappingAdd)
    );
    assert_eq!(Callee::Len.display_name(), "len");
}

#[test]
fn a_description_declares_the_function_it_describes() {
    aipl::codegen::install_parser_hooks();
    use aipl_syntax::builtin::{Builtin, Definition};
    for b in Builtin::all() {
        if let Definition::Described { signature, doc } = b.definition {
            assert!(
                signature.starts_with(&format!("fn {}", b.name())),
                "`{}`: signature `{signature}`",
                b.name()
            );
            assert!(!doc.is_empty(), "`{}` has no documentation", b.name());
        }
    }
}

/// The kind a builtin is filed under has to be the kind it is: a "declared" one with no declaration
/// would show nothing, and a "described" one with a declaration would say something the declaration
/// does not.
#[test]
fn declared_builtins_are_exactly_those_with_a_declaration() {
    aipl::codegen::install_parser_hooks();
    use aipl_syntax::builtin::{Builtin, Definition};
    for b in Builtin::all() {
        let declaration = format!("\nfn __builtin_{}", b.name());
        let has_one =
            aipl_syntax::BUILTIN_SIGNATURES.contains(&declaration) && !b.is_aipl_implemented();
        assert_eq!(
            has_one,
            b.definition == Definition::Declared,
            "`{}` is filed as {:?}",
            b.name(),
            b.definition
        );
    }
}

#[test]
fn an_aipl_source_is_named_for_its_builtin_and_the_table_carries_it() {
    aipl::codegen::install_parser_hooks();
    use aipl_syntax::builtin::Builtin;
    for b in Builtin::all() {
        let Some(path) = b.source_path(std::path::Path::new("/r")) else {
            continue;
        };
        assert!(
            b.source.is_some_and(|text| !text.is_empty()),
            "`{}`: the table carries no text for {path:?}",
            b.name()
        );
        assert_eq!(
            Builtin::implemented_at(&path).map(|found| &found.callee),
            Some(&b.callee)
        );
    }
}
