//! What it means for a function to be *a loop over an array*.
//!
//! The pass that inlines such functions and the one that merges the loops they leave behind both
//! need the same description of one: which parameter is walked, what is set up before the walk,
//! what runs for each element, and what the function answers when the walk is over. This reads it
//! off a body (pinned or monomorphized), or says the body is not that shape.
//!
//! A body has the shape when it is, in order:
//!
//! 1. any number of `let` / `mut` bindings that set up state, none of which walk anything or read
//!    the array about to be walked;
//! 2. one `for` over a parameter of array type, which is not `mut` and is not read anywhere else;
//! 3. optionally, the expression the function answers with once the walk is over.
//!
//! The loop's body may read the element, the index, the other parameters and the setup bindings,
//! and may assign only to the setup bindings declared `mut`. It may `return`, which is how a
//! search leaves early ([`LoopShape::exits_early`]), and it may use `?`, which leaves the whole
//! function ([`LoopShape::tries`]); it may not hold a nested loop or build a closure. Those would
//! make the body something other than a function of the element and the state, which is what lets
//! a producer's step be dropped into a consumer's. The setup and the result may not use `?`.
//!
//! This only recognizes the shape; the inliner carries an early exit out of the loop.

use std::collections::HashSet;

use aipl_syntax::ast::Callee;
use aipl_syntax::typed::{TExpr, TExprKind, TyRepr};

use crate::typed_util::{any_child, assigned_names, mentions_free};

/// What the shape asks of a parameter, which is the same for a pinned function's and a
/// monomorphized one's.
#[derive(Clone, Copy)]
pub struct LoopParam<'a> {
    pub name: &'a str,
    pub mutable: bool,
    pub is_array: bool,
}

/// A binding made before the walk starts.
#[derive(Debug, PartialEq)]
pub struct Setup<'a, T: TyRepr> {
    pub name: &'a str,
    pub value: &'a TExpr<T>,
    pub mutable: bool,
}

/// A body that is a loop over one of its parameters; see the module documentation.
#[derive(Debug, PartialEq)]
pub struct LoopShape<'a, T: TyRepr> {
    /// The index, among the function's parameters, of the array walked.
    pub param: usize,
    /// The bindings made before the walk, outermost first.
    pub setup: Vec<Setup<'a, T>>,
    /// The name the loop gives each element.
    pub element: &'a str,
    /// The name the loop gives each position, for the two-binder form.
    pub index: Option<&'a str>,
    /// What runs for each element.
    pub body: &'a TExpr<T>,
    /// What the function answers when the walk is over, or `None` when the loop is the whole body.
    pub result: Option<&'a TExpr<T>>,
    /// Whether the loop body can `return`, leaving before the array is exhausted.
    pub exits_early: bool,
    /// Whether the loop body uses `?`, which leaves the function with the error it carries.
    pub tries: bool,
}

/// The shape of `body`, a function over `params`, or `None` when it is not a loop over one.
pub fn loop_shape<'a, T: TyRepr>(
    params: &[LoopParam<'_>],
    body: &'a TExpr<T>,
) -> Option<LoopShape<'a, T>> {
    let mut setup = Vec::new();
    let mut rest = body;
    while let TExprKind::Let(name, value, next, mutable) = &rest.kind {
        if walks(value) || has_exit(value) || has_try(value) {
            return None;
        }
        setup.push(Setup {
            name,
            value,
            mutable: *mutable,
        });
        rest = next;
    }
    let (mut walk, result) = match &rest.kind {
        TExprKind::Seq(first, after) => (&**first, Some(&**after)),
        _ => (rest, None),
    };
    // Bindings that wrap only the loop (the counter an indexed loop is lowered to) are setup too,
    // as long as the result does not read them.
    while let (TExprKind::Let(name, value, next, mutable), Some(after)) = (&walk.kind, result) {
        if walks(value) || has_exit(value) || has_try(value) || mentions_free(after, name) {
            return None;
        }
        setup.push(Setup {
            name,
            value,
            mutable: *mutable,
        });
        walk = next;
    }
    let TExprKind::For(element, index, iterable, loop_body) = &walk.kind else {
        return None;
    };
    let TExprKind::Ident(walked) = &iterable.kind else {
        return None;
    };
    let param = params.iter().position(|p| p.name == walked)?;
    if params[param].mutable || !params[param].is_array {
        return None;
    }
    // The array is only ever walked, so a loop merged into another can drop it.
    if setup
        .iter()
        .any(|s| reads_beyond_size_hint(s.value, walked))
        || mentions_free(loop_body, walked)
        || result.is_some_and(|r| mentions_free(r, walked))
    {
        return None;
    }
    if walks(loop_body)
        || has_closure(loop_body)
        || result.is_some_and(|r| walks(r) || has_exit(r) || has_try(r) || has_closure(r))
    {
        return None;
    }
    // The body changes only the state the setup made, never a parameter or the element.
    let state: HashSet<&str> = setup.iter().filter(|s| s.mutable).map(|s| s.name).collect();
    let mut assigned = HashSet::new();
    assigned_names(loop_body, &mut assigned);
    if assigned.iter().any(|name| !state.contains(name.as_str())) {
        return None;
    }
    Some(LoopShape {
        param,
        setup,
        element,
        index: index.as_deref(),
        body: loop_body,
        result,
        exits_early: has_exit(loop_body),
        tries: has_try(loop_body),
    })
}

/// Whether `e` reads the array `walked` other than to size what it builds: `with_capacity(len(walked))`
/// is a hint a merge drops or re-aims, so it does not make the array something the setup uses.
fn reads_beyond_size_hint<T: TyRepr>(e: &TExpr<T>, walked: &str) -> bool {
    if let TExprKind::Call {
        callee: Callee::WithCapacity,
        args,
        ..
    } = &e.kind
    {
        if let [TExpr {
            kind:
                TExprKind::Call {
                    callee: Callee::Len,
                    args,
                    ..
                },
            ..
        }] = args.as_slice()
        {
            if matches!(args.as_slice(), [a] if a.kind == TExprKind::Ident(walked.into())) {
                return false;
            }
        }
    }
    matches!(&e.kind, TExprKind::Ident(n) if n == walked)
        || any_child(e, |c| reads_beyond_size_hint(c, walked))
}

/// Whether `e` holds a loop of its own.
fn walks<T: TyRepr>(e: &TExpr<T>) -> bool {
    matches!(e.kind, TExprKind::For(..) | TExprKind::While(..)) || any_child(e, walks)
}

/// Whether `e` holds a `return`.
fn has_exit<T: TyRepr>(e: &TExpr<T>) -> bool {
    matches!(e.kind, TExprKind::Return(_)) || any_child(e, has_exit)
}

/// Whether `e` holds a `?`.
fn has_try<T: TyRepr>(e: &TExpr<T>) -> bool {
    matches!(e.kind, TExprKind::Try(_)) || any_child(e, has_try)
}

/// Whether `e` holds a closure.
fn has_closure<T: TyRepr>(e: &TExpr<T>) -> bool {
    matches!(e.kind, TExprKind::Lambda(..)) || any_child(e, has_closure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aipl_syntax::ast::{Callee, Primitive};
    use aipl_syntax::typed::Ty;

    type P = TExpr<Ty>;

    fn e(kind: TExprKind<Ty>) -> P {
        TExpr::new(kind, Ty::Unit, 0..0)
    }

    fn id(name: &str) -> P {
        e(TExprKind::Ident(name.into()))
    }

    fn int(n: i64) -> P {
        e(TExprKind::Int(n))
    }

    fn call(callee: &str, args: Vec<P>) -> P {
        e(TExprKind::Call {
            callee: Callee::User(callee.into()),
            type_args: Vec::new(),
            args,
            method_style: false,
        })
    }

    fn seq(first: P, rest: P) -> P {
        e(TExprKind::Seq(Box::new(first), Box::new(rest)))
    }

    fn bind(name: &str, value: P, rest: P, mutable: bool) -> P {
        e(TExprKind::Let(
            name.into(),
            Box::new(value),
            Box::new(rest),
            mutable,
        ))
    }

    fn set(name: &str, value: P, rest: P) -> P {
        e(TExprKind::Assign(
            Box::new(id(name)),
            Box::new(value),
            Box::new(rest),
        ))
    }

    fn walk(over: &str, body: P) -> P {
        e(TExprKind::For(
            "x".into(),
            None,
            Box::new(id(over)),
            Box::new(body),
        ))
    }

    fn param(name: &str, ty: Ty, mutable: bool) -> LoopParam<'_> {
        LoopParam {
            name,
            mutable,
            is_array: matches!(ty, Ty::Array(_)),
        }
    }

    fn ints() -> Ty {
        Ty::Array(Box::new(Ty::Primitive(Primitive::I64)))
    }

    fn xs() -> Vec<LoopParam<'static>> {
        vec![param("xs", ints(), false)]
    }

    fn counting() -> P {
        bind(
            "n",
            int(0),
            seq(
                walk(
                    "xs",
                    set("n", call("add", vec![id("n"), id("x")]), e(TExprKind::Unit)),
                ),
                id("n"),
            ),
            true,
        )
    }

    #[test]
    fn a_counting_loop_is_a_shape() {
        let body = counting();
        let shape = loop_shape(&xs(), &body).expect("a loop");
        assert_eq!(shape.param, 0);
        assert_eq!(shape.element, "x");
        assert_eq!(shape.setup.len(), 1);
        assert_eq!(shape.setup[0].name, "n");
        assert!(shape.setup[0].mutable);
        assert!(shape.result.is_some());
        assert!(!shape.exits_early);
    }

    #[test]
    fn a_loop_that_is_the_whole_body_has_no_result() {
        let body = walk("xs", call("each", vec![id("x")]));
        let shape = loop_shape(&xs(), &body).expect("a loop");
        assert!(shape.setup.is_empty());
        assert!(shape.result.is_none());
    }

    #[test]
    fn a_search_that_returns_exits_early() {
        let found = e(TExprKind::Return(Box::new(id("x"))));
        let body = seq(walk("xs", found), e(TExprKind::None));
        assert!(loop_shape(&xs(), &body).expect("a loop").exits_early);
    }

    #[test]
    fn the_walked_parameter_may_come_anywhere_in_the_list() {
        let params = vec![
            param("bound", Ty::Primitive(Primitive::I64), false),
            xs()[0].clone(),
        ];
        let body = walk("xs", call("each", vec![id("x"), id("bound")]));
        assert_eq!(loop_shape(&params, &body).expect("a loop").param, 1);
    }

    #[test]
    fn a_body_that_does_not_end_in_a_loop_is_not_a_shape() {
        assert!(loop_shape(&xs(), &call("f", vec![id("xs")])).is_none());
        // Work before the loop that is not a binding.
        let body = seq(
            call("warm", vec![]),
            walk("xs", call("each", vec![id("x")])),
        );
        assert!(loop_shape(&xs(), &body).is_none());
    }

    #[test]
    fn what_is_walked_must_be_a_parameter_only_walked() {
        // A local array.
        let local = bind("ys", call("make", vec![]), walk("ys", id("x")), false);
        assert!(loop_shape(&xs(), &local).is_none());
        // Read again after the walk, so the array cannot be dropped.
        let reread = seq(walk("xs", id("x")), call("len", vec![id("xs")]));
        assert!(loop_shape(&xs(), &reread).is_none());
        // A parameter that is changed, or that is not an array.
        assert!(loop_shape(&[param("xs", ints(), true)], &walk("xs", id("x"))).is_none());
        let not_array = [param("xs", Ty::Primitive(Primitive::I64), false)];
        assert!(loop_shape(&not_array, &walk("xs", id("x"))).is_none());
    }

    #[test]
    fn the_body_changes_only_the_state_the_setup_made() {
        // An accumulator not declared `mut`, and a parameter.
        let frozen = bind(
            "n",
            int(0),
            seq(walk("xs", set("n", id("x"), e(TExprKind::Unit))), id("n")),
            false,
        );
        assert!(loop_shape(&xs(), &frozen).is_none());
        let params = vec![
            xs()[0].clone(),
            param("total", Ty::Primitive(Primitive::I64), true),
        ];
        let body = walk("xs", set("total", id("x"), e(TExprKind::Unit)));
        assert!(loop_shape(&params, &body).is_none());
    }

    #[test]
    fn a_try_in_the_loop_body_is_a_shape_that_tries() {
        let tried = walk("xs", e(TExprKind::Try(Box::new(id("x")))));
        let shape = loop_shape(&xs(), &tried).expect("a `?` in the loop body is a shape");
        assert!(shape.tries);
        assert!(!shape.exits_early);
        let plain = walk("xs", id("x"));
        assert!(!loop_shape(&xs(), &plain).expect("a plain loop").tries);
    }

    #[test]
    fn a_try_outside_the_loop_body_is_not_a_shape() {
        let tried = || e(TExprKind::Try(Box::new(id("x"))));
        let in_setup = bind("n", tried(), walk("xs", id("x")), false);
        assert!(loop_shape(&xs(), &in_setup).is_none());
        let in_result = seq(walk("xs", id("x")), tried());
        assert!(loop_shape(&xs(), &in_result).is_none());
    }

    #[test]
    fn nested_loops_and_closures_are_not_a_shape() {
        let nested = walk(
            "xs",
            e(TExprKind::While(Box::new(id("x")), Box::new(id("x")))),
        );
        assert!(loop_shape(&xs(), &nested).is_none());
        let closure = walk("xs", e(TExprKind::Lambda(Vec::new(), Box::new(id("x")))));
        assert!(loop_shape(&xs(), &closure).is_none());
        // A setup binding that itself walks.
        let setup_walks = bind("n", walk("xs", id("x")), walk("xs", id("x")), false);
        assert!(loop_shape(&xs(), &setup_walks).is_none());
    }
}
