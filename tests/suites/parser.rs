//! Integration tests for the parser.

use aipl::ast::{
    Arity, BinOp, Bound, Callee, Expr, ExprKind, FieldDecl, FieldInit, ImportSource, Item,
    MatchArm, Param, Primitive, Program, SpanStr, StructDecl, Type, TypeParam,
};
/// Parse, first installing the (idempotent) parser hooks the dogfooded
/// section-header / raw-string helpers require — there's no native fallback.
fn parse(src: &str) -> Result<Program, aipl::Error> {
    aipl::install_parser_hooks();
    aipl::parse(src)
}

fn fn_item(p: &Program, idx: usize) -> &aipl::ast::Function {
    match &p.items[idx] {
        Item::Fn(f) => f,
        other => panic!("expected fn at index {idx}, got {other:?}"),
    }
}

fn struct_item(p: &Program, idx: usize) -> &StructDecl {
    match &p.items[idx] {
        Item::Struct(s) => s,
        other => panic!("expected struct at index {idx}, got {other:?}"),
    }
}

fn dummy(kind: ExprKind) -> Expr {
    Expr::new(kind, 0..0)
}

fn num(n: i64) -> Expr {
    dummy(ExprKind::Num(n))
}

fn bool_lit(b: bool) -> Expr {
    dummy(ExprKind::Bool(b))
}

fn ident(s: &str) -> Expr {
    dummy(ExprKind::Ident(s.into()))
}

/// An operator use, as the call the parser builds: the callee is the operator's
/// spelling, and the operands are the arguments.
fn binop(l: Expr, op: BinOp, r: Expr) -> Expr {
    dummy(ExprKind::Call(
        Callee::User(aipl_syntax::binop_spelling(op).into()),
        vec![l, r],
        false,
    ))
}

fn neg(e: Expr) -> Expr {
    dummy(ExprKind::Call(Callee::User("-".into()), vec![e], false))
}

fn not(e: Expr) -> Expr {
    dummy(ExprKind::Call(Callee::User("!".into()), vec![e], false))
}

/// A call as the parser builds it: every source-spelled callee is a `User`
/// until the loader resolves it (`some` and the template intrinsics are the
/// exceptions, and are resolved by `Callee::resolve` at decode).
fn call(name: &str, args: Vec<Expr>) -> Expr {
    dummy(ExprKind::Call(Callee::resolve(name.into()), args, false))
}

fn construct(name: &str, fields: Vec<FieldInit>) -> Expr {
    dummy(ExprKind::Construct(name.into(), fields))
}

fn field(obj: Expr, name: &str) -> Expr {
    dummy(ExprKind::Field(Box::new(obj), name.into()))
}

fn if_expr(cond: Expr, then_b: Expr, else_b: Expr) -> Expr {
    dummy(ExprKind::If(
        Box::new(cond),
        Box::new(then_b),
        Box::new(else_b),
    ))
}

fn i64_ty() -> Type {
    Type::Primitive(Primitive::I64)
}

#[test]
fn empty_program_parses() {
    let p = parse("").unwrap();
    assert!(p.items.is_empty());
}

#[test]
fn simplest_function() {
    let p = parse("fn main() { 0 }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.name, "main");
    assert!(f.sig.params.is_empty());
    assert_eq!(f.sig.return_ty, None);
    assert_eq!(f.body, num(0));
}

#[test]
fn function_with_return_type() {
    let p = parse("fn answer() -> i64 { 42 }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.sig.return_ty, Some(i64_ty()));
    assert_eq!(f.body, num(42));
}

#[test]
fn function_with_one_param() {
    let p = parse("fn id(x: i64) -> i64 { x }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(
        f.sig.params,
        vec![Param {
            doc: None,
            name_span: Default::default(),
            name: "x".into(),
            ty: i64_ty(),
            mutable: false,
            arity: Arity::One,
            default: None,
            implicit_some: false,
        }]
    );
    assert_eq!(f.body, ident("x"));
}

#[test]
fn function_with_multiple_params() {
    let p = parse("fn add(x: i64, y: i64) -> i64 { x + y }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.sig.params.len(), 2);
    assert_eq!(f.sig.params[0].name, "x");
    assert_eq!(f.sig.params[1].name, "y");
    assert_eq!(f.body, binop(ident("x"), BinOp::Add, ident("y")));
}

#[test]
fn multiple_functions_in_program() {
    let src = "fn a() { 1 } fn b() { 2 }";
    let p = parse(src).unwrap();
    assert_eq!(p.items.len(), 2);
    assert_eq!(fn_item(&p, 0).name, "a");
    assert_eq!(fn_item(&p, 1).name, "b");
}

#[test]
fn body_respects_operator_precedence() {
    let p = parse("fn f() { 1 + 2 * 3 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        binop(num(1), BinOp::Add, binop(num(2), BinOp::Mul, num(3)))
    );
}

#[test]
fn negative_literal_in_body() {
    // `-5` (a `-` glued to digits) is a single negative-literal token, so the body
    // is `num(-5)`, not unary minus applied to `5`.
    let p = parse("fn f() { -5 }").unwrap();
    assert_eq!(fn_item(&p, 0).body, num(-5));
}

#[test]
fn unary_minus_on_non_literal() {
    // A `-` before a non-digit is still the unary-minus operator (the negative-
    // literal rule only claims a `-` immediately followed by digits).
    let p = parse("fn f(x: i64) { -x }").unwrap();
    assert_eq!(fn_item(&p, 0).body, neg(ident("x")));
}

#[test]
fn whitespace_is_irrelevant() {
    let a = parse("fn   f  (  x  :  i64  )  ->  i64  {  x  }").unwrap();
    let b = parse("fn f(x: i64) -> i64 { x }").unwrap();
    assert_eq!(a, b);
}

#[test]
fn call_with_no_args() {
    let p = parse("fn f() { g() }").unwrap();
    assert_eq!(fn_item(&p, 0).body, call("g", vec![]));
}

#[test]
fn call_with_args() {
    let p = parse("fn f() { add(1, 2) }").unwrap();
    assert_eq!(fn_item(&p, 0).body, call("add", vec![num(1), num(2)]));
}

#[test]
fn nested_calls() {
    let p = parse("fn f() { a(b(1), 2) }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        call("a", vec![call("b", vec![num(1)]), num(2)])
    );
}

#[test]
fn call_in_expression() {
    let p = parse("fn f() { 1 + g(2) }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        binop(num(1), BinOp::Add, call("g", vec![num(2)]))
    );
}

#[test]
fn unary_minus_on_call() {
    let p = parse("fn f() { -g(1) }").unwrap();
    assert_eq!(fn_item(&p, 0).body, neg(call("g", vec![num(1)])));
}

#[test]
fn simple_if_else() {
    let p = parse("fn f() { if (1) { 2 } else { 3 } }").unwrap();
    assert_eq!(fn_item(&p, 0).body, if_expr(num(1), num(2), num(3)));
}

#[test]
fn if_with_comparison() {
    let p = parse("fn f(x: i64) { if (x < 10) { x } else { 0 } }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        if_expr(binop(ident("x"), BinOp::Lt, num(10)), ident("x"), num(0))
    );
}

#[test]
fn comparison_ops_parse() {
    for (src, code) in [
        ("a == b", BinOp::Eq),
        ("a != b", BinOp::Ne),
        ("a < b", BinOp::Lt),
        ("a > b", BinOp::Gt),
        ("a <= b", BinOp::Le),
        ("a >= b", BinOp::Ge),
    ] {
        let p = parse(&format!("fn f() {{ {src} }}")).unwrap();
        assert_eq!(
            fn_item(&p, 0).body,
            binop(ident("a"), code, ident("b")),
            "src: {src}"
        );
    }
}

#[test]
fn comparison_binds_tighter_than_eq() {
    let p = parse("fn f(x: i64, y: i64) { x < y == 0 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        binop(binop(ident("x"), BinOp::Lt, ident("y")), BinOp::Eq, num(0))
    );
}

#[test]
fn arithmetic_binds_tighter_than_comparison() {
    let p = parse("fn f(x: i64, y: i64) { x + 1 < y * 2 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        binop(
            binop(ident("x"), BinOp::Add, num(1)),
            BinOp::Lt,
            binop(ident("y"), BinOp::Mul, num(2))
        )
    );
}

#[test]
fn nested_if_via_else() {
    let p = parse("fn f(x: i64) { if (x) { 1 } else { if (x) { 2 } else { 3 } } }").unwrap();
    let inner = if_expr(ident("x"), num(2), num(3));
    assert_eq!(fn_item(&p, 0).body, if_expr(ident("x"), num(1), inner));
}

// ---------- struct tests ----------

#[test]
fn empty_struct_declaration() {
    let p = parse("struct Empty {}").unwrap();
    let s = struct_item(&p, 0);
    assert_eq!(s.name, "Empty");
    assert!(s.fields.is_empty());
}

#[test]
fn struct_with_fields() {
    let p = parse("struct Point { x: i64, y: i64 }").unwrap();
    let s = struct_item(&p, 0);
    assert_eq!(s.name, "Point");
    assert_eq!(
        s.fields,
        vec![
            FieldDecl {
                name: SpanStr::synthetic("x"),
                ty: i64_ty(),
                default: None,
                doc: None,
            },
            FieldDecl {
                name: SpanStr::synthetic("y"),
                ty: i64_ty(),
                default: None,
                doc: None,
            },
        ]
    );
}

#[test]
fn struct_and_fn_in_same_program() {
    let p = parse(
        "struct Point { x: i64, y: i64 }
         fn make() -> i64 { 0 }",
    )
    .unwrap();
    assert_eq!(p.items.len(), 2);
    assert_eq!(struct_item(&p, 0).name, "Point");
    assert_eq!(fn_item(&p, 1).name, "make");
}

#[test]
fn struct_construction_parses() {
    let p = parse("fn f() { Point { x: 1, y: 2 } }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        construct(
            "Point",
            vec![
                FieldInit {
                    name: SpanStr::synthetic("x"),
                    value: num(1)
                },
                FieldInit {
                    name: SpanStr::synthetic("y"),
                    value: num(2)
                },
            ]
        )
    );
}

#[test]
fn empty_struct_construction_parses() {
    let p = parse("fn f() { Empty {} }").unwrap();
    assert_eq!(fn_item(&p, 0).body, construct("Empty", vec![]));
}

#[test]
fn field_access_parses() {
    let p = parse("fn f(p: Point) { p.x }").unwrap();
    assert_eq!(fn_item(&p, 0).body, field(ident("p"), "x"));
}

#[test]
fn chained_field_access_left_associative() {
    let p = parse("fn f(p: Pair) { p.first.x }").unwrap();
    assert_eq!(fn_item(&p, 0).body, field(field(ident("p"), "first"), "x"));
}

#[test]
fn struct_as_param_type() {
    let p = parse("fn f(p: Point) -> i64 { p.x }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.sig.params[0].ty, Type::Named("Point".into()));
}

#[test]
fn construct_field_value_can_be_expr() {
    let p = parse("fn f(x: i64) { Point { x: x + 1, y: -x } }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        construct(
            "Point",
            vec![
                FieldInit {
                    name: SpanStr::synthetic("x"),
                    value: binop(ident("x"), BinOp::Add, num(1)),
                },
                FieldInit {
                    name: SpanStr::synthetic("y"),
                    value: neg(ident("x")),
                },
            ]
        )
    );
}

#[test]
fn struct_literal_in_if_condition_needs_parens() {
    let p = parse("fn f() { if (Empty {}) { 1 } else { 0 } }");
    assert!(p.is_ok(), "expected parse to succeed: {p:?}");
}

// ---------- bool tests ----------

#[test]
fn bool_literals() {
    let p = parse("fn f() { true }").unwrap();
    assert_eq!(fn_item(&p, 0).body, bool_lit(true));
    let p = parse("fn f() { false }").unwrap();
    assert_eq!(fn_item(&p, 0).body, bool_lit(false));
}

#[test]
fn bang_unary() {
    let p = parse("fn f() { !true }").unwrap();
    assert_eq!(fn_item(&p, 0).body, not(bool_lit(true)));
}

#[test]
fn double_bang() {
    let p = parse("fn f() { !!true }").unwrap();
    assert_eq!(fn_item(&p, 0).body, not(not(bool_lit(true))));
}

#[test]
fn logical_ops_parse() {
    let p = parse("fn f() { true && false }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        binop(bool_lit(true), BinOp::And, bool_lit(false))
    );
    let p = parse("fn f() { true || false }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        binop(bool_lit(true), BinOp::Or, bool_lit(false))
    );
}

#[test]
fn and_binds_tighter_than_or() {
    let p = parse("fn f() { true || false && true }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        binop(
            bool_lit(true),
            BinOp::Or,
            binop(bool_lit(false), BinOp::And, bool_lit(true))
        )
    );
}

#[test]
fn comparison_binds_tighter_than_and() {
    let p = parse("fn f(x: i64, y: i64, a: i64, b: i64) { x < y && a == b }").unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        binop(
            binop(ident("x"), BinOp::Lt, ident("y")),
            BinOp::And,
            binop(ident("a"), BinOp::Eq, ident("b"))
        )
    );
}

// ---------- effect tests ----------

#[test]
fn function_without_effects_has_empty_list() {
    let p = parse("fn f() -> i64 { 0 }").unwrap();
    assert!(fn_item(&p, 0).sig.effects.is_empty());
}

#[test]
fn single_effect_parses() {
    let p = parse("fn f() !prints -> i64 { 0 }").unwrap();
    assert_eq!(fn_item(&p, 0).sig.effects, vec!["prints".to_string()]);
}

#[test]
fn multiple_effects_parse() {
    let p = parse("fn f() !prints !reads -> i64 { 0 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).sig.effects,
        vec!["prints".to_string(), "reads".to_string()]
    );
}

#[test]
fn effects_parse_without_return_type() {
    let p = parse("fn f() !prints { 0 }").unwrap();
    assert_eq!(fn_item(&p, 0).sig.effects, vec!["prints".to_string()]);
    assert_eq!(fn_item(&p, 0).sig.return_ty, None);
}

#[test]
fn bool_as_param_type() {
    let p = parse("fn f(b: bool) -> bool { !b }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.sig.params[0].ty, Type::Primitive(Primitive::Bool));
    assert_eq!(f.sig.return_ty, Some(Type::Primitive(Primitive::Bool)));
}

// ---------- string tests ----------

#[test]
fn string_literal_parses() {
    let p = parse(r#"fn f() { "hello" }"#).unwrap();
    assert_eq!(fn_item(&p, 0).body, dummy(ExprKind::Str("hello".into())));
}

#[test]
fn empty_string_literal_parses() {
    let p = parse(r#"fn f() { "" }"#).unwrap();
    assert_eq!(fn_item(&p, 0).body, dummy(ExprKind::Str("".into())));
}

// Raw-string lexing/processing (trimming, de-denting, verbatim contents) is
// covered end-to-end by `tests/cases/strings/raw_string*.aipl`, where the
// source and resulting output are written the way a user would see them.

#[test]
fn string_in_call() {
    let p = parse(r#"fn f() { print("hi") }"#).unwrap();
    assert_eq!(
        fn_item(&p, 0).body,
        call("print", vec![dummy(ExprKind::Str("hi".into()))])
    );
}

#[test]
fn str_as_param_type() {
    let p = parse("fn f(s: str) -> i64 { 0 }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.sig.params[0].ty, Type::Primitive(Primitive::Str));
}

// ---------- span tests ----------

#[test]
fn num_literal_has_span() {
    let p = parse("fn f() { 42 }").unwrap();
    let body = &fn_item(&p, 0).body;
    // "fn f() { 42 }" — "42" is at bytes 9..11.
    assert_eq!(body.span, 9..11);
}

#[test]
fn binop_span_covers_both_operands() {
    let p = parse("fn f() { 1 + 2 }").unwrap();
    let body = &fn_item(&p, 0).body;
    // "1 + 2" spans 9..14.
    assert_eq!(body.span.start, 9);
    assert_eq!(body.span.end, 14);
}

// ---------- comments ----------

#[test]
fn line_comment_is_skipped() {
    let src = r#"
        // top-level comment
        fn f() -> i64 {
            // inside body
            42 // trailing
        }
"#;
    let p = parse(src).unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.body.kind, ExprKind::Num(42));
}

#[test]
fn block_comment_is_skipped() {
    let p = parse("/* hi */ fn f() -> i64 { /* mid */ 7 /* end */ }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.body.kind, ExprKind::Num(7));
}

#[test]
fn block_comments_nest() {
    let p = parse("fn f() -> i64 { /* outer /* inner */ still in outer */ 9 }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(f.body.kind, ExprKind::Num(9));
}

// ---------- trailing whitespace ----------

#[test]
fn trailing_whitespace_on_code_line_is_rejected() {
    // Spaces before the newline on a code line are an error, and the message
    // names the offense.
    let err = parse("fn main() {}   \nfn g() {}").unwrap_err();
    assert!(
        err.message.contains("trailing whitespace"),
        "unexpected error: {err:?}"
    );
}

#[test]
fn trailing_whitespace_at_end_of_file_is_rejected() {
    // The final line need not end in a newline to be flagged.
    assert!(parse("fn main() {}  ").is_err());
}

#[test]
fn whitespace_only_line_is_rejected() {
    // A line that is *only* spaces still ends in whitespace.
    assert!(parse("fn main() {}\n   \nfn g() {}").is_err());
}

#[test]
fn trailing_whitespace_inside_string_is_rejected() {
    // "even within a string": a line of a multi-line raw string that ends in
    // spaces is rejected just like a code line. (The `   ` is inside the raw
    // string, expressed mid-Rust-line so it survives formatting.)
    let src = "fn f() -> str {\n    \"\"\"\n    foo   \n    \"\"\"\n}";
    assert!(
        parse(src).is_err(),
        "trailing whitespace inside a string should be rejected"
    );
}

#[test]
fn clean_source_parses() {
    // Truly empty lines (no spaces) and a trailing newline are fine.
    assert!(parse("fn main() {}\n\nfn g() {}\n").is_ok());
}

// ---------- string escapes ----------

#[test]
fn escape_sequences_decoded() {
    let p = parse(r#"fn f() -> str { "a\nb\tc\\d\"e" }"#).unwrap();
    let f = fn_item(&p, 0);
    match &f.body.kind {
        ExprKind::Str(s) => assert_eq!(s, "a\nb\tc\\d\"e"),
        other => panic!("expected str literal, got {other:?}"),
    }
}

#[test]
fn escaped_quote_doesnt_close_string() {
    let p = parse(r#"fn f() -> str { "a\"b" }"#).unwrap();
    let f = fn_item(&p, 0);
    match &f.body.kind {
        ExprKind::Str(s) => assert_eq!(s, r#"a"b"#),
        other => panic!("expected str literal, got {other:?}"),
    }
}

#[test]
fn line_comment_does_not_steal_division_operator() {
    // A single `/` mid-expression is division, not the start of a comment.
    let p = parse("fn f(x: i64, y: i64) -> i64 { x / y }").unwrap();
    let f = fn_item(&p, 0);
    match &f.body.kind {
        ExprKind::Call(op, args, _) if args.len() == 2 => assert_eq!(op, "/"),
        other => panic!("expected a `/` call, got {other:?}"),
    }
}

// ---------- char literals ----------

#[test]
fn char_literal_basic() {
    let p = parse("fn f() -> char { 'A' }").unwrap();
    match &fn_item(&p, 0).body.kind {
        ExprKind::Char(b) => assert_eq!(*b, b'A'),
        other => panic!("expected char, got {other:?}"),
    }
}

#[test]
fn char_literal_escapes() {
    for (src, expected) in [
        (r"'\n'", b'\n'),
        (r"'\t'", b'\t'),
        (r"'\r'", b'\r'),
        (r"'\\'", b'\\'),
        (r"'\''", b'\''),
        (r#"'\"'"#, b'"'),
    ] {
        let p = parse(&format!("fn f() -> char {{ {src} }}")).unwrap();
        match &fn_item(&p, 0).body.kind {
            ExprKind::Char(b) => assert_eq!(*b, expected, "src: {src}"),
            other => panic!("expected char for {src}, got {other:?}"),
        }
    }
}

// ---------- for-each-char loop ----------

#[test]
fn for_loop_parses() {
    let _ = parse(
        "fn f() -> i64 {
            for (let c : \"abc\") { }
            0
        }",
    )
    .unwrap();
}

#[test]
fn for_body_is_statement_only() {
    // A for body is a statement list with no trailing expression: both a
    // statement-only body and an empty body parse. (Rejection of a trailing
    // expression is covered by the cases framework, which shows the rendered
    // parse error — see tests/cases/loops/err_for_body_*.aipl.)
    parse("fn f(s: str) -> i64 { mut n = 0; for (let c : s) { set n = n + 1; } n }").unwrap();
    parse("fn f(s: str) -> i64 { for (let c : s) {} 0 }").unwrap();
}

#[test]
fn for_loop_iterable_can_be_expr() {
    let _ = parse(
        "fn f(s: str) -> i64 {
            for (let c : s.trim()) { }
            0
        }",
    )
    .unwrap();
}

// ---------- match arms ----------

fn match_arms(p: &Program) -> &Vec<MatchArm> {
    match &fn_item(p, 0).body.kind {
        ExprKind::Match(_, arms) => arms,
        other => panic!("expected match expr, got {other:?}"),
    }
}

#[test]
fn match_trailing_comma_optional() {
    // The same arms parse identically with or without a trailing comma
    // after the last arm.
    let without = "fn f(x: i64?) -> i64 { match (x) { some(v) => v, none => 0 } }";
    let with = "fn f(x: i64?) -> i64 { match (x) { some(v) => v, none => 0, } }";
    let p_without = parse(without).unwrap();
    let p_with = parse(with).unwrap();
    assert_eq!(match_arms(&p_without).len(), 2);
    assert_eq!(match_arms(&p_with), match_arms(&p_without));
}

// ---------- trailing commas in comma-separated lists ----------

/// Each pair is (without trailing comma, with trailing comma). A
/// trailing comma after the last element is optional and parses to the
/// exact same AST. (Span-free AST nodes only — imports carry spans that
/// shift with the extra comma, so they're checked separately below.)
#[test]
fn trailing_commas_are_optional() {
    let pairs = [
        // function params
        (
            "fn f(x: i64, y: i64) -> i64 { x }",
            "fn f(x: i64, y: i64,) -> i64 { x }",
        ),
        // call args
        ("fn f() { g(1, 2) }", "fn f() { g(1, 2,) }"),
        // struct field declarations
        (
            "struct P { x: i64, y: i64 }",
            "struct P { x: i64, y: i64, }",
        ),
        // struct literal field inits
        (
            "fn f() { P { x: 1, y: 2 } }",
            "fn f() { P { x: 1, y: 2, } }",
        ),
        // single-element lists
        ("fn f(x: i64) { x }", "fn f(x: i64,) { x }"),
        ("fn f() { g(1) }", "fn f() { g(1,) }"),
    ];
    for (without, with) in pairs {
        let p_without = parse(without).unwrap_or_else(|e| panic!("parse {without:?}: {e:?}"));
        let p_with = parse(with).unwrap_or_else(|e| panic!("parse {with:?}: {e:?}"));
        assert_eq!(
            p_with.items, p_without.items,
            "trailing comma changed the AST:\n  {without}\n  {with}"
        );
    }
}

// ---------- arrays ----------

#[test]
fn array_type_parses() {
    let p = parse("fn f(xs: i64[]) -> i64 { 0 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).sig.params[0].ty,
        Type::Array(Box::new(Type::Primitive(Primitive::I64)))
    );
}

#[test]
fn array_type_of_char_and_bool() {
    let p = parse("fn f(a: char[], b: bool[]) -> i64 { 0 }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(
        f.sig.params[0].ty,
        Type::Array(Box::new(Type::Primitive(Primitive::Char)))
    );
    assert_eq!(
        f.sig.params[1].ty,
        Type::Array(Box::new(Type::Primitive(Primitive::Bool)))
    );
}

#[test]
fn array_literal_parses() {
    let p = parse("fn f() { [1, 2, 3] }").unwrap();
    match &fn_item(&p, 0).body.kind {
        ExprKind::ArrayLit(elems) => {
            assert_eq!(elems.len(), 3);
            assert_eq!(elems[0], num(1));
            assert_eq!(elems[2], num(3));
        }
        other => panic!("expected array literal, got {other:?}"),
    }
}

#[test]
fn empty_array_literal_parses() {
    let p = parse("fn f() { [] }").unwrap();
    match &fn_item(&p, 0).body.kind {
        ExprKind::ArrayLit(elems) => assert!(elems.is_empty()),
        other => panic!("expected empty array literal, got {other:?}"),
    }
}

#[test]
fn array_literal_allows_trailing_comma() {
    let with = parse("fn f() { [1, 2,] }").unwrap();
    let without = parse("fn f() { [1, 2] }").unwrap();
    assert_eq!(fn_item(&with, 0).body, fn_item(&without, 0).body);
}

#[test]
fn index_parses() {
    let p = parse("fn f(xs: i64[]) -> i64 { xs[0] }").unwrap();
    match &fn_item(&p, 0).body.kind {
        ExprKind::Index(obj, idx) => {
            assert_eq!(obj.kind, ExprKind::Ident("xs".into()));
            assert_eq!(**idx, num(0));
        }
        other => panic!("expected index, got {other:?}"),
    }
}

#[test]
fn index_accepts_expression_subscript() {
    // The subscript is a full expression, not just a literal.
    let p = parse("fn f(xs: i64[], i: i64) -> i64 { xs[i + 1] }").unwrap();
    match &fn_item(&p, 0).body.kind {
        ExprKind::Index(_, idx) => {
            assert_eq!(**idx, binop(ident("i"), BinOp::Add, num(1)));
        }
        other => panic!("expected index, got {other:?}"),
    }
}

// ---------- generic type parameters ----------

#[test]
fn generic_type_params_parse() {
    let p = parse("fn value_or<T: any>(x: T?, d: T) -> T { d }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(
        f.sig.type_vars,
        vec![TypeParam {
            name_span: Default::default(),
            name: "T".to_string(),
            bound: Bound::Any,
            default: None
        }]
    );
    // A declared parameter is a `TypeVar`, not a `Named` that happens to match
    // one — `promote_type_vars` settles that at the end of parsing, so no later
    // pass has to re-derive it from the signature.
    assert_eq!(
        f.sig.params[0].ty,
        Type::Optional(Box::new(Type::TypeVar("T".into())))
    );
    assert_eq!(f.sig.params[1].ty, Type::TypeVar("T".into()));
    assert_eq!(f.sig.return_ty, Some(Type::TypeVar("T".into())));
}

/// Promotion is scoped to the declaration that introduces the variable: a
/// *struct* named `T` stays an ordinary name. Substitutions used to be keyed by
/// name alone and so could not tell these two apart — a struct sharing a
/// template parameter's spelling was rewritten along with the parameter.
#[test]
fn type_param_promotion_is_scoped_to_its_declaration() {
    let p = parse(
        "struct T { x: i64 }\nfn takes(a: T) -> T { a }\nfn generic<T: any>(a: T) -> T { a }",
    )
    .unwrap();
    assert_eq!(fn_item(&p, 1).sig.params[0].ty, Type::Named("T".into()));
    assert_eq!(fn_item(&p, 2).sig.params[0].ty, Type::TypeVar("T".into()));
}

/// Annotations *inside* a generic body are promoted too — they mention the
/// signature's variables just as its parameter list does.
#[test]
fn type_params_in_body_annotations_are_promoted() {
    let p = parse("fn f<T: any>(xs: T[]) -> T[] { let ys: T[] = xs; ys }").unwrap();
    let ExprKind::Let(_, Some(ty), _, _, false) = &fn_item(&p, 0).body.kind else {
        panic!("expected the body to be a `let`");
    };
    assert_eq!(*ty, Type::Array(Box::new(Type::TypeVar("T".into()))));
}

#[test]
fn ord_bound_parses() {
    let p = parse("fn smallest<T: ord>(self: T[]) -> T? { none }").unwrap();
    assert_eq!(
        fn_item(&p, 0).sig.type_vars,
        vec![TypeParam {
            name_span: Default::default(),
            name: "T".to_string(),
            bound: Bound::Ord,
            default: None
        }]
    );
}

#[test]
fn type_param_defaults_parse() {
    let p = parse("fn f<T: any = i64, U = str>(a: T, b: U) -> i64 { 0 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).sig.type_vars,
        vec![
            TypeParam {
                name_span: Default::default(),
                name: "T".to_string(),
                bound: Bound::Any,
                default: Some(Type::Primitive(Primitive::I64))
            },
            TypeParam {
                name_span: Default::default(),
                name: "U".to_string(),
                bound: Bound::Any,
                default: Some(Type::Primitive(Primitive::Str))
            }
        ]
    );
}

#[test]
fn unknown_type_param_bound_is_a_parse_error() {
    let err = parse("fn f<T: whatever>(x: T) -> T { x }").unwrap_err();
    assert!(err.message.contains("whatever"), "{}", err.message);
}

#[test]
fn multiple_type_params_parse() {
    let p = parse("fn f<T: any, U: any>(a: T, b: U) -> i64 { 0 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).sig.type_vars,
        vec![
            TypeParam {
                name_span: Default::default(),
                name: "T".to_string(),
                bound: Bound::Any,
                default: None
            },
            TypeParam {
                name_span: Default::default(),
                name: "U".to_string(),
                bound: Bound::Any,
                default: None
            }
        ]
    );
}

#[test]
fn function_without_type_params_has_none() {
    // The `<..>` list is optional and `<`/`>` still parse as comparisons.
    let p = parse("fn f(x: i64) -> bool { x < 3 }").unwrap();
    assert!(fn_item(&p, 0).sig.type_vars.is_empty());
    assert_eq!(fn_item(&p, 0).body, binop(ident("x"), BinOp::Lt, num(3)));
}

// ---------- builtin imports ----------

fn import_at(p: &Program, idx: usize) -> &aipl::ast::ImportDecl {
    match &p.items[idx] {
        Item::Import(i) => i,
        other => panic!("expected import at {idx}, got {other:?}"),
    }
}

#[test]
fn path_import_parses_as_path_source() {
    let p = parse("import { a, b } from \"m\"; fn f() { 0 }").unwrap();
    let imp = import_at(&p, 0);
    assert_eq!(
        imp.names
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    match &imp.source {
        ImportSource::Path(path) => assert_eq!(path, "m"),
        other => panic!("expected path source, got {other:?}"),
    }
}

#[test]
fn builtins_import_parses_as_builtins_source() {
    let p = parse("import { len, push } from builtins; fn f() { 0 }").unwrap();
    let imp = import_at(&p, 0);
    assert_eq!(
        imp.names
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["len", "push"]
    );
    assert!(matches!(imp.source, ImportSource::Builtins));
}

#[test]
fn builtins_import_allows_trailing_comma() {
    let p = parse("import { len, } from builtins; fn f() { 0 }").unwrap();
    assert!(matches!(import_at(&p, 0).source, ImportSource::Builtins));
}

#[test]
fn import_trailing_comma_optional() {
    // ImportDecl carries source spans that shift with the extra comma,
    // so compare the imported names rather than the whole node.
    let names = |src: &str| -> Vec<String> {
        let p = parse(src).unwrap_or_else(|e| panic!("parse {src:?}: {e:?}"));
        match &p.items[0] {
            Item::Import(i) => i.names.iter().map(|n| n.name.clone()).collect(),
            other => panic!("expected import, got {other:?}"),
        }
    };
    assert_eq!(
        names("import { a, b, } from \"m\"; fn f() { 0 }"),
        vec!["a".to_string(), "b".to_string()],
    );
    assert_eq!(
        names("import { a, } from \"m\"; fn f() { 0 }"),
        vec!["a".to_string()],
    );
}

#[test]
fn parses_function_type_parameter() {
    let p = parse("fn apply(f: (i64) -> i64, x: i64) -> i64 { f(x) }").unwrap();
    let f = fn_item(&p, 0);
    assert_eq!(
        f.sig.params[0].ty,
        Type::Fn(
            vec![Type::Primitive(Primitive::I64)],
            Box::new(Type::Primitive(Primitive::I64)),
            Vec::new(),
            false
        )
    );
    // Zero-arg and multi-arg function types parse too.
    parse("fn g(h: () -> i64) -> i64 { h() }").unwrap();

    // The effects of a call come between the parameters and the arrow, sorted and each once.
    let p = parse("fn apply(f: (i64) !reads_files !prints !prints -> i64) -> i64 { 0 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).sig.params[0].ty,
        Type::Fn(
            vec![Type::Primitive(Primitive::I64)],
            Box::new(Type::Primitive(Primitive::I64)),
            vec!["prints".to_string(), "reads_files".to_string()],
            false
        )
    );

    parse("fn g(h: (i64, bool) -> str) -> i64 { 0 }").unwrap();
}

#[test]
fn parses_lambda_argument() {
    let p = parse("fn main() -> i64 { apply(|x| x + 1, 5) }").unwrap();
    let f = fn_item(&p, 0);
    let ExprKind::Call(name, args, _) = &f.body.kind else {
        panic!("expected call, got {:?}", f.body.kind)
    };
    assert_eq!(name, "apply");
    let ExprKind::Lambda(params, body, _) = &args[0].kind else {
        panic!("expected lambda, got {:?}", args[0].kind)
    };
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].name, "x");
    assert!(params[0].ty.is_none());
    assert!(matches!(&body.kind, ExprKind::Call(op, args, _) if op == "+" && args.len() == 2));
    assert!(matches!(&args[1].kind, ExprKind::Num(5)));
}

#[test]
fn parses_lambda_forms() {
    // No params, multiple params, an explicit param type, and a block body.
    parse("fn main() -> i64 { f(|| 0) }").unwrap();
    parse("fn main() -> i64 { f(|x, y| x + y) }").unwrap();
    parse("fn main() -> i64 { f(|x: i64| x) }").unwrap();
    parse("fn main() -> i64 { f(|x| { let d = x * 2; d + 1 }) }").unwrap();
}

#[test]
fn parses_a_capture_list_before_a_lambda() {
    let p = parse("fn main() -> i64 { apply([mut total, mut n = 0] |x| { x }, 5) }").unwrap();
    let f = fn_item(&p, 0);
    let ExprKind::Call(_, args, _) = &f.body.kind else {
        panic!("expected call, got {:?}", f.body.kind)
    };
    let ExprKind::Lambda(params, _, captures) = &args[0].kind else {
        panic!("expected lambda, got {:?}", args[0].kind)
    };
    assert_eq!(params.len(), 1);
    let named: Vec<(&str, bool)> = captures
        .iter()
        .map(|c| (c.name.as_str(), c.init.is_some()))
        .collect();
    assert_eq!(named, vec![("total", false), ("n", true)]);

    // A closure with no parameters is a value too, and an array literal is still one.
    let p = parse("fn counter() -> i64 { let f = [mut x] || { 1 }; 0 }").unwrap();
    let ExprKind::Let(_, _, value, _, false) = &fn_item(&p, 0).body.kind else {
        panic!("expected let")
    };
    assert!(
        matches!(&value.kind, ExprKind::Lambda(params, _, captures) if params.is_empty() && captures.len() == 1)
    );
    parse("fn main() -> i64 { let xs = [a, b]; 0 }").unwrap();
}

#[test]
fn parses_a_function_type_that_mutates() {
    let p = parse("fn apply(f: (i64) mut !prints -> ()) -> i64 { 0 }").unwrap();
    assert_eq!(
        fn_item(&p, 0).sig.params[0].ty,
        Type::Fn(
            vec![Type::Primitive(Primitive::I64)],
            Box::new(Type::Unit),
            vec!["prints".to_string()],
            true
        )
    );
}

#[test]
fn or_token_serves_both_roles() {
    // `||` is still infix logical-or inside an expression...
    let p = parse("fn main() -> bool { a || b }").unwrap();
    let f = fn_item(&p, 0);
    assert!(
        matches!(&f.body.kind, ExprKind::Call(op, args, _) if op == "||" && args.len() == 2),
        "expected a logical-or call, got {:?}",
        f.body.kind
    );
    // ...and the lead of a no-arg lambda in argument position.
    let p = parse("fn main() -> i64 { f(|| a || b) }").unwrap();
    let f = fn_item(&p, 0);
    let ExprKind::Call(_, args, _) = &f.body.kind else {
        panic!("expected call")
    };
    let ExprKind::Lambda(params, body, _) = &args[0].kind else {
        panic!("expected lambda, got {:?}", args[0].kind)
    };
    assert!(params.is_empty());
    // The body is the `a || b` logical-or.
    assert!(matches!(&body.kind, ExprKind::Call(op, args, _) if op == "||" && args.len() == 2));
}

/// A reduction's declaration is not written in `BUILTIN_SIGNATURES`: it follows from
/// its step's signature. These are the declarations `minimum` and `maximum` used to
/// have by hand, so the synthesized ones are held to exactly what they said —
/// including the `ord` bound, which is what makes `[some_struct].minimum()` an
/// error — and to the step they came from.
#[test]
fn a_reductions_signature_is_synthesized_from_its_steps() {
    let by_hand = parse(
        "fn __builtin_minimum<T: ord>(self: T[]) -> T? { none }\n\
         fn __builtin_maximum<T: ord>(self: T[]) -> T? { none }\n",
    )
    .expect("the former declarations parse");
    let declared = parse(aipl_syntax::BUILTIN_SIGNATURES).expect("builtin signatures parse");
    assert!(
        !declared.items.iter().any(
            |i| matches!(i, Item::Fn(f) if f.name.text == "__builtin_minimum" || f.name.text == "__builtin_maximum")
        ),
        "the reductions are not declared in the signature text"
    );
    let all = aipl_syntax::with_reduction_signatures(declared.items);
    for item in &by_hand.items {
        let Item::Fn(want) = item else { unreachable!() };
        let got = all
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if f.name.text == want.name.text => Some(f),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{} was not synthesized", want.name.text));
        assert_eq!(got.sig, want.sig, "{}", want.name.text);
    }
}

/// A `file:` companion cannot contain a section marker: the marker ends the
/// companion's body and starts a section of the *main* file, with no error. Here
/// `second` is never part of `util.aipl`, and the `stdout` it would have been
/// next to belongs to the case.
#[test]
fn a_section_marker_inside_a_companion_ends_it_and_belongs_to_the_main_file() {
    aipl::install_parser_hooks();
    let src = "fn main() { }\n\
               --- file: util.aipl ---\n\
               pub fn first() -> i64 { 1 }\n\
               --- stdout ---\n\
               pub fn second() -> i64 { 2 }\n";
    let spec = aipl::parse_spec(src).expect("the sections parse");
    assert_eq!(
        spec.extra_files,
        vec![(
            "util.aipl".to_string(),
            "pub fn first() -> i64 { 1 }".to_string()
        )]
    );
    assert_eq!(spec.stdout.as_deref(), Some("pub fn second() -> i64 { 2 }"));
    assert_eq!(
        aipl::companion_files(src),
        Ok(vec![(
            "util.aipl".to_string(),
            "pub fn first() -> i64 { 1 }".to_string()
        )])
    );
}

/// `check` with flags names a projection of `aipl check`'s output, in file order. `errors` is the
/// `--compile` one.
#[test]
fn check_sections_are_one_list_in_file_order() {
    aipl::install_parser_hooks();
    let spec =
        aipl::parse_spec("fn f() {}\n--- check --compile ---\nerrs\n--- check --tests ---\nrows\n")
            .expect("the sections parse");
    assert_eq!(spec.errors.as_deref(), Some("errs"));
    assert_eq!(spec.source, "fn f() {}");
    assert_eq!(
        spec.checks,
        vec![
            ("--compile".to_string(), "errs".to_string()),
            ("--tests".to_string(), "rows".to_string()),
        ]
    );
}

/// A header is the file's to get right: an unknown flag, a repeated one, a different order, and two
/// sections for one projection are each an error that says what to write.
#[test]
fn a_malformed_check_header_is_the_files_error() {
    aipl::install_parser_hooks();
    for (src, wants) in [
        ("x\n--- check --run ---\n", "unknown flag \"--run\""),
        ("x\n--- check --tests --tests ---\n", "given twice"),
        (
            "x\n--- check --tests --compile ---\n",
            "as \"--- check --compile --tests ---\"",
        ),
        (
            "x\n--- check --tests ---\na\n--- check --tests ---\nb\n",
            "two sections pin the same part",
        ),
        ("x\n--- stdout --tests ---\n", "unknown section name"),
    ] {
        let err = aipl::parse_spec(src).expect_err(src);
        assert!(err.contains(wants), "{src:?}: {err}");
    }
}
