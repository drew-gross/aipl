//! [`crate::fuse_operations`] on the pinned tree. Every shape is the one the `Expr` families in
//! `fuse/` rewrite; what differs is that each node the rewrite builds says its type. A fused call
//! answers what the expression it replaces answered, so it takes that expression's type; the
//! helper values it introduces take the type of what they stand for (an element's, a function's
//! result).

use std::collections::HashSet;

use aipl_syntax::ast::{Callee, Item, Primitive, SeqShape};
use aipl_syntax::typed::{TExpr, TExprKind, TMatchArm, TPattern, TProgram, Ty};
use aipl_syntax::Names;

use crate::passes::Scope;
use crate::typed_util::{any_child, assigned_names, each_child_mut, read_names};

type P = TExpr<Ty>;

/// [`crate::fuse_operations`] on the pinned program.
pub fn fuse_operations_pinned(
    program: &TProgram,
    effectful: &HashSet<String>,
    scope: &Scope,
) -> TProgram {
    let blocked = crate::sink::undeferrable_fns_pinned(program, effectful);
    let guards = Guards {
        effectful,
        blocked: &blocked,
    };
    crate::typed_util::map_pinned_bodies_named(
        program,
        |name| scope.covers(name),
        |_, body, names| fuse_expr(body, None, &guards, names),
    )
}

struct Guards<'a> {
    effectful: &'a HashSet<String>,
    blocked: &'a HashSet<String>,
}

fn fuse_expr(e: &mut P, outer: Option<Callee>, guards: &Guards, names: &mut Names) {
    match &mut e.kind {
        TExprKind::Call { callee, args, .. } => {
            let name = callee.clone();
            for (i, arg) in args.iter_mut().enumerate() {
                fuse_expr(arg, (i == 0).then(|| name.clone()), guards, names);
            }
        }
        TExprKind::Let(_, value, body, false) => {
            fuse_expr(value, None, guards, names);
            fuse_expr(body, outer.clone(), guards, names);
        }
        _ => each_child_mut(e, &mut |c| fuse_expr(c, None, guards, names)),
    }
    if let Some(fused) = try_fuse(e, outer.as_ref(), guards, names) {
        *e = fused;
    }
}

fn try_fuse(e: &P, outer: Option<&Callee>, guards: &Guards, names: &mut Names) -> Option<P> {
    let fused = match &e.kind {
        TExprKind::Call { callee, args, .. } => {
            match (aipl_syntax::binop_for_builtin(callee), args.as_slice()) {
                (Some(_), [_, _]) => None,
                _ => slice(e).or_else(|| chain(e, outer)),
            }
        }
        TExprKind::For(..) => return loops(e, names),
        TExprKind::Index(..) => return index(e, guards.blocked),
        _ => None,
    }?;
    (!has_effect(e, guards.effectful)).then_some(fused)
}

fn has_effect(e: &P, effectful: &HashSet<String>) -> bool {
    let here = match &e.kind {
        TExprKind::Call {
            callee, type_args, ..
        } => {
            effectful.contains(callee.name())
                || crate::sink::calls_effectful_function_value(type_args)
        }
        TExprKind::Ident(name) => effectful.contains(name),
        TExprKind::Shim(..) => true,
        _ => false,
    };
    here || any_child(e, |c| has_effect(c, effectful))
}

// ---- helpers ----

struct Binding<'a> {
    name: &'a str,
    annotation: &'a Option<Ty>,
    value: &'a P,
}

fn through_bindings(e: &P) -> (Vec<Binding<'_>>, &P) {
    let mut bindings = Vec::new();
    let mut e = e;
    while let TExprKind::Let(name, value, body, false) = &e.kind {
        bindings.push(Binding {
            name,
            annotation: &e.annotation,
            value,
        });
        e = body;
    }
    (bindings, e)
}

fn under_bindings(bindings: Vec<Binding<'_>>, whole: &P, body: P) -> P {
    bindings.into_iter().rev().fold(body, |body, b| {
        let mut out = TExpr::rebuilt(
            TExprKind::Let(
                b.name.to_string(),
                Box::new(b.value.clone()),
                Box::new(body.clone()),
                false,
            ),
            body.ty.clone(),
            whole,
        );
        out.annotation = b.annotation.clone();
        out
    })
}

fn mentions_free(e: &P, name: &str) -> bool {
    crate::typed_util::mentions_free(e, name)
}

/// The element a `for` over a value of type `ty` binds.
fn element_of(ty: &Ty) -> Option<Ty> {
    match ty {
        Ty::Array(e) | Ty::Set(e, _) => Some((**e).clone()),
        Ty::Dict(_, v) => Some((**v).clone()),
        Ty::Primitive(Primitive::Str) => Some(Ty::Primitive(Primitive::Char)),
        Ty::Named(n) if n == aipl_syntax::SPAN_TYPE => Some(Ty::Primitive(Primitive::U64)),
        _ => None,
    }
}

fn call(
    callee: Callee,
    type_args: Vec<Ty>,
    args: Vec<P>,
    method_style: bool,
    ty: Ty,
    like: &P,
) -> P {
    TExpr::rebuilt(
        TExprKind::Call {
            callee,
            type_args,
            args,
            method_style,
        },
        ty,
        like,
    )
}

fn is_pure(func: &P, blocked: &HashSet<String>) -> bool {
    match &func.kind {
        TExprKind::Lambda(_, body) => crate::sink::can_defer_typed(body, blocked),
        TExprKind::Ident(g) => !blocked.contains(g),
        _ => false,
    }
}

// ---- slices ----

fn slice(whole: &P) -> Option<P> {
    let TExprKind::Call {
        callee,
        type_args,
        args,
        method_style,
    } = &whole.kind
    else {
        return None;
    };
    if *callee != Callee::StartsWith(SeqShape::Seq) {
        return None;
    }
    let (recv, rest) = args.split_first()?;
    // `text[start..]`: an index by a `Span` whose end is the largest position, which is no end.
    let TExprKind::Index(obj, span) = &recv.kind else {
        return None;
    };
    let TExprKind::Construct(name, inits) = &span.kind else {
        return None;
    };
    if name != "__builtin_Span" {
        return None;
    }
    let field = |field: &str| inits.iter().find(|init| init.name.text == field);
    if field("end")?.value.kind != TExprKind::Int(i64::MAX) {
        return None;
    }
    let mut fused = vec![(**obj).clone()];
    fused.extend(rest.iter().cloned());
    fused.push(field("start")?.value.clone());
    Some(call(
        Callee::StartsWithAt(SeqShape::Seq),
        type_args.clone(),
        fused,
        *method_style,
        whole.ty.clone(),
        whole,
    ))
}

// ---- index ----

// ---- index ----

/// `xs.map(f)[i]` as `xs[i].map(f)` for a receiver that is not an array. The loop merge does the
/// same for an array (`indexed_producer`); a text receiver is not a loop the later passes can
/// lower, so only this rewrite can type `map` of it.
fn index(whole: &P, blocked: &HashSet<String>) -> Option<P> {
    let TExprKind::Index(recv, idx) = &whole.kind else {
        return None;
    };
    let (bindings, inner) = through_bindings(recv);
    let TExprKind::Call {
        callee: Callee::Map,
        type_args,
        args,
        method_style,
    } = &inner.kind
    else {
        return None;
    };
    let [xs, f] = args.as_slice() else {
        return None;
    };
    if matches!(xs.ty, Ty::Array(_)) || !is_pure(f, blocked) {
        return None;
    }
    if bindings.iter().any(|b| mentions_free(idx, b.name)) {
        return None;
    }
    let element = element_of(&xs.ty)?;
    // A span picks a sub-range of the array, which is an array again; any other index is a position
    // that may be out of range.
    let indexed_ty = if matches!(&idx.ty, Ty::Named(n) if n == aipl_syntax::SPAN_TYPE) {
        xs.ty.clone()
    } else {
        Ty::Optional(Box::new(element))
    };
    let indexed = TExpr::rebuilt(
        TExprKind::Index(Box::new(xs.clone()), idx.clone()),
        indexed_ty,
        whole,
    );
    let mapped = call(
        Callee::Map,
        type_args.clone(),
        vec![indexed, f.clone()],
        *method_style,
        whole.ty.clone(),
        whole,
    );
    Some(under_bindings(bindings, whole, mapped))
}

// ---- chains ----

const CHAINS: &[(Callee, Callee, Callee)] = &[
    (Callee::Split, Callee::Len, Callee::SplitLen),
    (Callee::ToStr, Callee::Len, Callee::ToStrLen),
    (Callee::Sort, Callee::First, Callee::Minimum),
    (Callee::Sort, Callee::Last, Callee::Maximum),
];

pub(crate) fn chain_row(inner: &Callee, outer: &Callee) -> Option<&'static Callee> {
    CHAINS
        .iter()
        .find(|(i, o, _)| i == inner && o == outer)
        .map(|(_, _, into)| into)
}

/// Whether `callee` is one half of a row of the chain table.
pub(crate) fn in_chain_table(callee: &Callee) -> bool {
    CHAINS.iter().any(|(i, o, _)| i == callee || o == callee)
}

fn chain(whole: &P, outer: Option<&Callee>) -> Option<P> {
    let TExprKind::Call {
        callee: name,
        args,
        method_style,
        ..
    } = &whole.kind
    else {
        return None;
    };
    // The inner pair stands aside for the pair above it. A `map` under a `join` is left for the
    // loop merge, which appends each mapped piece to the joined buffer.
    if outer.is_some_and(|o| {
        chain_row(name, o).is_some() || (*name == Callee::Map && *o == Callee::Join)
    }) {
        return None;
    }
    let (recv, rest) = args.split_first()?;
    let (bindings, inner) = through_bindings(recv);
    let TExprKind::Call {
        callee: inner_name,
        type_args: inner_type_args,
        args: inner_args,
        ..
    } = &inner.kind
    else {
        return None;
    };
    let into = match (inner_name, name) {
        // A `map` over an array is the loop merge's to join (`join_as_walk`). One over text is
        // not a loop the later passes can lower: only this fusion can type it.
        (Callee::Map, Callee::Join) => match inner_args.first().map(|source| &source.ty) {
            Some(Ty::Array(_)) | None => return None,
            Some(_) => Callee::MapJoin,
        },
        _ => chain_row(inner_name, name)?.clone(),
    };
    if bindings
        .iter()
        .any(|b| rest.iter().any(|a| mentions_free(a, b.name)))
    {
        return None;
    }
    let mut fused = inner_args.clone();
    fused.extend(rest.iter().cloned());
    let fused = call(
        into,
        inner_type_args.clone(),
        fused,
        *method_style,
        whole.ty.clone(),
        whole,
    );
    Some(under_bindings(bindings, whole, fused))
}

// ---- loops ----

fn loops(whole: &P, names: &mut Names) -> Option<P> {
    let TExprKind::For(var, index, iterable, body) = &whole.kind else {
        return None;
    };
    let (bindings, iterable) = through_bindings(iterable);
    if bindings
        .iter()
        .any(|b| b.name != var && mentions_free(body, b.name))
    {
        return None;
    }
    let rebuild = |fused: P| under_bindings(bindings, whole, fused);
    let TExprKind::Call {
        callee: name, args, ..
    } = &iterable.kind
    else {
        return None;
    };
    let for_over = |wrapped: P| {
        TExpr::rebuilt(
            TExprKind::For(var.clone(), index.clone(), Box::new(wrapped), body.clone()),
            whole.ty.clone(),
            whole,
        )
    };
    if *name == Callee::TupleWindows {
        let [recv] = args.as_slice() else {
            return None;
        };
        let fused = windows(whole, var, index, recv, iterable, body, names)?;
        return Some(rebuild(fused));
    }
    if *name == Callee::Split {
        let [recv, sep] = args.as_slice() else {
            return None;
        };
        let mut written = HashSet::new();
        assigned_names(body, &mut written);
        let mut read = HashSet::new();
        read_names(recv, &mut read);
        read_names(sep, &mut read);
        if read.iter().any(|n| written.contains(n)) {
            return None;
        }
        let wrapped = call(
            Callee::SplitIter,
            Vec::new(),
            vec![recv.clone(), sep.clone()],
            false,
            iterable.ty.clone(),
            iterable,
        );
        return Some(rebuild(for_over(wrapped)));
    }
    if *name == Callee::Reverse {
        let [recv] = args.as_slice() else {
            return None;
        };
        let wrapped = call(
            Callee::ReverseIter,
            Vec::new(),
            vec![recv.clone()],
            false,
            iterable.ty.clone(),
            iterable,
        );
        return Some(rebuild(for_over(wrapped)));
    }
    if *name == Callee::CartesianProduct {
        let [recv, other] = args.as_slice() else {
            return None;
        };
        if index.is_some() {
            return None;
        }
        let fused = product(whole, var, recv, other, iterable, body, names)?;
        return Some(rebuild(fused));
    }
    None
}

fn windows(
    whole: &P,
    var: &str,
    index: &Option<String>,
    recv: &P,
    iterable: &P,
    body: &P,
    names: &mut Names,
) -> Option<P> {
    let group = names.group("fuse");
    let element = element_of(&recv.ty)?;
    let pair_ty = element_of(&iterable.ty)?;
    let bool_ty = Ty::Primitive(Primitive::Bool);
    let u64_ty = Ty::Primitive(Primitive::U64);
    let sp = || recv.span.clone();
    let name = |what: &str| format!("{group}_{what}");
    let at = |n: &str, ty: &Ty| TExpr::new(TExprKind::Ident(n.to_string()), ty.clone(), sp());
    let unit = || TExpr::new(TExprKind::Unit, Ty::Unit, sp());
    let node = |kind: TExprKind<Ty>, ty: Ty| TExpr::new(kind, ty, sp());
    let (src, first, prev, skip, cur, widx) = (
        name("src"),
        name("first"),
        name("prev"),
        name("skip"),
        name("cur"),
        name("widx"),
    );
    let unskip = node(
        TExprKind::Assign(
            Box::new(at(&skip, &bool_ty)),
            Box::new(node(TExprKind::Bool(false), bool_ty.clone())),
            Box::new(unit()),
        ),
        Ty::Unit,
    );
    let pair = node(
        TExprKind::TupleLit(vec![at(&prev, &element), at(&cur, &element)]),
        pair_ty,
    );
    let bump = match index {
        None => unit(),
        Some(_) => node(
            TExprKind::Assign(
                Box::new(at(&widx, &u64_ty)),
                Box::new(node(
                    TExprKind::Call {
                        callee: Callee::WrappingAdd,
                        type_args: Vec::new(),
                        args: vec![at(&widx, &u64_ty), node(TExprKind::Int(1), u64_ty.clone())],
                        method_style: false,
                    },
                    u64_ty.clone(),
                )),
                Box::new(unit()),
            ),
            Ty::Unit,
        ),
    };
    let advance = node(
        TExprKind::Assign(
            Box::new(at(&prev, &element)),
            Box::new(at(&cur, &element)),
            Box::new(bump),
        ),
        Ty::Unit,
    );
    let run_ty = advance.ty.clone();
    let run = node(
        TExprKind::Seq(Box::new(body.clone()), Box::new(advance)),
        run_ty,
    );
    let run = match index {
        None => run,
        Some(i) => {
            let ty = run.ty.clone();
            node(
                TExprKind::Let(
                    i.clone(),
                    Box::new(at(&widx, &u64_ty)),
                    Box::new(run),
                    false,
                ),
                ty,
            )
        }
    };
    let ty = run.ty.clone();
    let paired = node(
        TExprKind::Let(var.to_string(), Box::new(pair), Box::new(run), false),
        ty,
    );
    let ty = paired.ty.clone();
    let step = node(
        TExprKind::If(
            Box::new(at(&skip, &bool_ty)),
            Box::new(unskip),
            Box::new(paired),
        ),
        ty,
    );
    let loop_ = node(
        TExprKind::Seq(
            Box::new(TExpr::rebuilt(
                TExprKind::For(cur, None, Box::new(at(&src, &recv.ty)), Box::new(step)),
                whole.ty.clone(),
                whole,
            )),
            Box::new(unit()),
        ),
        Ty::Unit,
    );
    let ty = loop_.ty.clone();
    let skip_binding = node(
        TExprKind::Let(
            skip,
            Box::new(node(TExprKind::Bool(true), bool_ty.clone())),
            Box::new(loop_),
            true,
        ),
        ty.clone(),
    );
    let carried = node(
        TExprKind::Let(
            prev,
            Box::new(at(&first, &element)),
            Box::new(skip_binding),
            true,
        ),
        ty,
    );
    let ty = carried.ty.clone();
    let peeled = node(
        TExprKind::IfLet(
            Box::new(TMatchArm {
                pattern: TPattern::Ctor {
                    name: "some".to_string(),
                    bindings: vec![first],
                    ignore_payload: false,
                },
                body: carried,
                span: sp(),
            }),
            Box::new(node(
                TExprKind::Index(
                    Box::new(at(&src, &recv.ty)),
                    Box::new(node(TExprKind::Int(0), u64_ty.clone())),
                ),
                Ty::Optional(Box::new(element.clone())),
            )),
            Box::new(unit()),
        ),
        ty,
    );
    let counted = match index {
        None => peeled,
        Some(_) => {
            let ty = peeled.ty.clone();
            let mut counter = node(
                TExprKind::Let(
                    widx,
                    Box::new(node(TExprKind::Int(0), u64_ty.clone())),
                    Box::new(peeled),
                    true,
                ),
                ty,
            );
            counter.annotation = Some(u64_ty);
            counter
        }
    };
    let ty = counted.ty.clone();
    Some(TExpr::rebuilt(
        TExprKind::Let(src, Box::new(recv.clone()), Box::new(counted), false),
        ty,
        whole,
    ))
}

fn product(
    whole: &P,
    var: &str,
    recv: &P,
    other: &P,
    iterable: &P,
    body: &P,
    names: &mut Names,
) -> Option<P> {
    let group = names.group("fuse");
    let left_ty = element_of(&recv.ty)?;
    let right_ty = element_of(&other.ty)?;
    let pair_ty = element_of(&iterable.ty)?;
    let sp = || recv.span.clone();
    let name = |what: &str| format!("{group}_{what}");
    let at = |n: &str, ty: &Ty| TExpr::new(TExprKind::Ident(n.to_string()), ty.clone(), sp());
    let node = |kind: TExprKind<Ty>, ty: Ty| TExpr::new(kind, ty, sp());
    let (left, right, a, b) = (name("left"), name("right"), name("a"), name("b"));
    let pair = node(
        TExprKind::TupleLit(vec![at(&a, &left_ty), at(&b, &right_ty)]),
        pair_ty,
    );
    let paired = node(
        TExprKind::Let(
            var.to_string(),
            Box::new(pair),
            Box::new(body.clone()),
            false,
        ),
        body.ty.clone(),
    );
    let inner = node(
        TExprKind::For(b, None, Box::new(at(&right, &other.ty)), Box::new(paired)),
        whole.ty.clone(),
    );
    let outer_body = node(
        TExprKind::Seq(Box::new(inner), Box::new(node(TExprKind::Unit, Ty::Unit))),
        Ty::Unit,
    );
    let outer = TExpr::rebuilt(
        TExprKind::For(a, None, Box::new(at(&left, &recv.ty)), Box::new(outer_body)),
        whole.ty.clone(),
        whole,
    );
    let ty = outer.ty.clone();
    let right_bound = node(
        TExprKind::Let(right, Box::new(other.clone()), Box::new(outer), false),
        ty.clone(),
    );
    Some(node(
        TExprKind::Let(left, Box::new(recv.clone()), Box::new(right_bound), false),
        ty,
    ))
}

/// The functions in `items` whose signature declares an effect — what
/// [`fuse_operations_pinned`] wants for its `effectful` argument. Pass the declarations
/// the checker saw, so builtin signatures (`print` is `!prints`) are included.
pub fn effectful_fns(items: &[Item]) -> HashSet<String> {
    items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) if !f.sig.effects.is_empty() => Some(f.name.text.clone()),
            _ => None,
        })
        .collect()
}
