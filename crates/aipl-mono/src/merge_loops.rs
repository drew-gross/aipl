//! Merging a loop that builds an array into the loop that walks it.
//!
//! After [`crate::inline_loop_shaped_post_mono`] a pipeline's loops sit in one body:
//!
//! ```text
//! let p = (<producer setup>; let acc = []; for x in src { .. acc.push(v) ..; }; acc);
//! <consumer setup>; for e in p { body }; <result>
//! ```
//!
//! which is rewritten, when the array `p` is only that one walk, to
//!
//! ```text
//! <producer setup>; <consumer setup>; for x in src { .. let e = v; body ..; }; <result>
//! ```
//!
//! so `p` is never built: each element goes from the producer's push straight into the consumer's
//! body. The merged expression has the producer's shape again when the consumer is itself a
//! producer, so a chain of any length merges from its first stage onward.
//!
//! Merging changes when each stage's code runs relative to the other's: the producer's step for
//! element `i + 1` now runs after the consumer's for element `i`, and not at all when the consumer
//! leaves early. That is unobservable when neither stage has an effect, and when the producer is
//! sure to finish (so a consumer that leaves early does not skip a step that would not have
//! returned).

use std::collections::{HashMap, HashSet};

use aipl_syntax::ast::{Callee, ConcreteType, Primitive};
use aipl_syntax::typed::{TExpr, TExprKind, TMatchArm, TPattern};
use aipl_syntax::Names;

use crate::passes::Scope;
use crate::sink::{reaches_blocked_typed, undeferrable_fns_post_mono};
use crate::typed_util::{
    any_child, assigned_names, body_size, collect_body_binders, distinct_binders, each_child_mut,
    mentions_free, rename_scoped, Typed,
};
use crate::MonoProgram;

/// The most code a merge may copy to run the consumer's step at each of a producer's push sites,
/// counted in nodes of the consumer's step for every site after the first.
const MULTI_SITE_GROWTH: usize = 40;

/// What a merge asks of the program as a whole.
struct Program {
    /// Functions and builtins whose call is an effect, or reads or writes state a merge could
    /// reorder.
    blocked: HashSet<String>,
    /// Instance names, to tell a call of the program's own function from a builtin.
    known: HashSet<String>,
    /// The instances that return whenever they are called: no `while`, and no call of one that
    /// might not.
    terminating: HashSet<String>,
}

/// Merge each loop that builds an array into the loop that walks it, in the functions `scope`
/// covers.
pub fn merge_loops_post_mono(
    program: &MonoProgram,
    builtin_effects: &HashSet<String>,
    scope: &Scope,
) -> MonoProgram {
    let known: HashSet<String> = program.fns.iter().map(|f| f.name.clone()).collect();
    let mut terminating = HashSet::new();
    loop {
        let before = terminating.len();
        for f in &program.fns {
            if !terminating.contains(&f.name) && !may_not_return(&f.body, &known, &terminating) {
                terminating.insert(f.name.clone());
            }
        }
        if terminating.len() == before {
            break;
        }
    }
    let program_facts = Program {
        blocked: undeferrable_fns_post_mono(program, builtin_effects),
        known,
        terminating,
    };
    crate::typed_util::map_bodies_named(
        program,
        |name| scope.covers(name),
        |_, body, names| {
            merge_in(body, &program_facts, names);
            walk_views_in_place(body);
        },
    )
}

fn may_not_return(e: &Typed, known: &HashSet<String>, terminating: &HashSet<String>) -> bool {
    if matches!(e.kind, TExprKind::While(..)) {
        return true;
    }
    if let TExprKind::Call { callee, .. } = &e.kind {
        if known.contains(callee.name()) && !terminating.contains(callee.name()) {
            return true;
        }
    }
    any_child(e, |c| may_not_return(c, known, terminating))
}

fn merge_in(e: &mut Typed, facts: &Program, names: &mut Names) {
    // Ahead of the children: the `join` under the question must still be a `join`, not the buffer
    // a merge would have made of it.
    join_emptiness_as_walk(e);
    each_child_mut(e, &mut |child| merge_in(child, facts, names));
    reverse_producer(e, facts);
    if let Some(indexed) = indexed_producer(e, facts) {
        *e = indexed;
        return;
    }
    bind_walked_producer(e);
    if let Some(merged) = merged(e, facts, names) {
        *e = merged;
        return;
    }
    // Kept only when the merge happens: unmerged, the native question is cheaper.
    let last_as_walk = |walk: &mut Typed| {
        last_as_reversed_first(walk);
        if let TExprKind::Let(_, value, _, _) = &mut walk.kind {
            reverse_producer(value, facts);
        }
        first_as_walk(walk);
    };
    let first_of_index = |walk: &mut Typed| {
        bind_indexed_producer(walk);
        first_as_walk(walk);
    };
    let as_walks: [&dyn Fn(&mut Typed); 6] = [
        &length_as_walk,
        &emptiness_as_walk,
        &join_as_walk,
        &first_as_walk,
        &first_of_index,
        &last_as_walk,
    ];
    for as_walk in as_walks {
        let mut walk = e.clone();
        as_walk(&mut walk);
        if let Some(merged) = merged(&walk, facts, names) {
            *e = merged;
            return;
        }
    }
}

/// `is_nonempty(join(parts, ..))` / `is_empty(..)` as a walk of `parts` that leaves at the first
/// piece with something in it, counting the pieces it passes:
/// `let p = parts; let mut n = 0; block { for x in p { if x.is_nonempty() { break true }; n++ };
/// <whether a separator `join` would write has something in it, given n> }`.
/// Which separator `join` writes is its own rule: the ends when asked for (if there is a piece),
/// the sole gap of two pieces, otherwise the gaps and the last one. Nothing is built, and a
/// producer as `parts` is a loop the merge can join to the walk.
fn join_emptiness_as_walk(e: &mut Typed) {
    let TExprKind::Call {
        callee: asked @ (Callee::IsEmpty | Callee::IsNonempty),
        args,
        ..
    } = &e.kind
    else {
        return;
    };
    let [joined] = args.as_slice() else {
        return;
    };
    let mut joined = joined;
    // The bindings a call's keyword defaults are passed through.
    let mut bindings = Vec::new();
    while let TExprKind::Let(name, value, body, false) = &joined.kind {
        bindings.push((name.clone(), (**value).clone()));
        joined = body;
    }
    let TExprKind::Call {
        callee: Callee::Join,
        args: join_args,
        ..
    } = &joined.kind
    else {
        return;
    };
    let [parts, sep, final_sep, only_sep, leading, trailing] = join_args.as_slice() else {
        return;
    };
    let flag = |flag: &Typed| match flag.kind {
        TExprKind::Bool(value) => Some(value),
        _ => None,
    };
    let (Some(leading), Some(trailing), ConcreteType::Array(part_ty)) =
        (flag(leading), flag(trailing), &parts.ty)
    else {
        return;
    };
    if ![sep, final_sep, only_sep].into_iter().all(is_atom) {
        return;
    }
    let part_ty = (**part_ty).clone();
    let asked_nonempty = *asked == Callee::IsNonempty;
    let span = e.span.clone();
    let node = |kind, ty: &ConcreteType| TExpr::new(kind, ty.clone(), span.clone());
    let bool_ty = ConcreteType::Primitive(Primitive::Bool);
    let count_ty = ConcreteType::Primitive(Primitive::U64);
    let (parts_name, count, element, label) = (
        format!("$joined_{}", span.start),
        format!("$join_count_{}", span.start),
        format!("$join_part_{}", span.start),
        format!("$join_exit_{}", span.start),
    );
    let truth = |value: bool| node(TExprKind::Bool(value), &bool_ty);
    let unit = || node(TExprKind::Unit, &ConcreteType::Unit);
    let whether = |condition: Typed, then: Typed, otherwise: Typed| {
        node(
            TExprKind::If(Box::new(condition), Box::new(then), Box::new(otherwise)),
            &bool_ty,
        )
    };
    let either = |a: Typed, b: Typed| whether(a, truth(true), b);
    // Whether `text` has anything in it, when that is known without running anything.
    let has_text = |text: &Typed| match &text.kind {
        TExprKind::Str(value) => truth(!value.is_empty()),
        TExprKind::ArrayLit(items) => truth(!items.is_empty()),
        _ => node(
            TExprKind::Call {
                callee: Callee::IsNonempty,
                type_args: Vec::new(),
                args: vec![text.clone()],
                method_style: true,
            },
            &bool_ty,
        ),
    };
    let counted = |at: i64, callee: Callee| {
        node(
            TExprKind::Call {
                callee,
                type_args: Vec::new(),
                args: vec![
                    node(TExprKind::Ident(count.clone()), &count_ty),
                    node(TExprKind::Int(at), &count_ty),
                ],
                method_style: false,
            },
            &bool_ty,
        )
    };
    let ends = match leading || trailing {
        true => has_text(sep),
        false => truth(false),
    };
    let gaps = whether(
        counted(2, Callee::Equal),
        has_text(only_sep),
        whether(
            counted(2, Callee::GreaterThan),
            either(has_text(sep), has_text(final_sep)),
            truth(false),
        ),
    );
    let separator = whether(
        counted(0, Callee::GreaterThan),
        either(ends, gaps),
        truth(false),
    );
    let answer = match asked_nonempty {
        true => separator,
        false => whether(separator, truth(false), truth(true)),
    };
    let leave = node(
        TExprKind::Break(label.clone(), Box::new(truth(asked_nonempty))),
        &ConcreteType::Unit,
    );
    let counted_up = node(
        TExprKind::Assign(
            Box::new(node(TExprKind::Ident(count.clone()), &count_ty)),
            Box::new(node(
                TExprKind::Call {
                    callee: Callee::WrappingAdd,
                    type_args: Vec::new(),
                    args: vec![
                        node(TExprKind::Ident(count.clone()), &count_ty),
                        node(TExprKind::Int(1), &count_ty),
                    ],
                    method_style: false,
                },
                &count_ty,
            )),
            Box::new(unit()),
        ),
        &ConcreteType::Unit,
    );
    let piece = node(TExprKind::Ident(element.clone()), &part_ty);
    let step = node(
        TExprKind::Seq(
            Box::new(node(
                TExprKind::If(
                    Box::new(has_text(&piece)),
                    Box::new(leave),
                    Box::new(unit()),
                ),
                &ConcreteType::Unit,
            )),
            Box::new(counted_up),
        ),
        &ConcreteType::Unit,
    );
    let walk = node(
        TExprKind::For(
            element,
            None,
            Box::new(node(TExprKind::Ident(parts_name.clone()), &parts.ty)),
            Box::new(step),
        ),
        &ConcreteType::Unit,
    );
    let walked = node(TExprKind::Seq(Box::new(walk), Box::new(answer)), &bool_ty);
    let block = node(TExprKind::Block(label, Box::new(walked)), &bool_ty);
    let counting = node(
        TExprKind::Let(
            count,
            Box::new(node(TExprKind::Int(0), &count_ty)),
            Box::new(block),
            true,
        ),
        &bool_ty,
    );
    let (parts, ty) = (parts.clone(), e.ty.clone());
    let mut walked = node(
        TExprKind::Let(parts_name, Box::new(parts), Box::new(counting), false),
        &ty,
    );
    for (name, value) in bindings.into_iter().rev() {
        walked = node(
            TExprKind::Let(name, Box::new(value), Box::new(walked), false),
            &ty,
        );
    }
    *e = walked;
}

/// Whether `e` is a name or a literal: what may be read again without repeating any work.
/// An atom, or one handed over by `move`: what an inlined parameter is bound to.
fn is_bound_atom(e: &Typed) -> bool {
    match &e.kind {
        TExprKind::Call {
            callee: Callee::Move,
            args,
            ..
        } => matches!(args.as_slice(), [only] if is_atom(only)),
        _ => is_atom(e),
    }
}

fn is_atom(e: &Typed) -> bool {
    matches!(e.kind, TExprKind::Ident(_) | TExprKind::Str(_))
        || matches!(&e.kind, TExprKind::ArrayLit(elems) if elems.is_empty())
}

/// An index of the array a loop builds, `<producer>[i]`, as the loop's step run on the one element it
/// would make position `i` from. (`first` and `last` of a loop are walks that leave at the first
/// element, which `first_as_walk` makes.)
///
/// Only for a loop that pushes once for each element of its source, in order, and whose steps do
/// not depend on one another: position `i` of what it builds comes from position `i` of what it
/// walks. An integer index becomes
/// `let mut found = none; match source[i] { some(x) => <step, its push setting found>, none => () }; found`;
/// a `Span` index becomes the loop over `source[span]`, so the steps run for those elements only.
fn indexed_producer(e: &Typed, facts: &Program) -> Option<Typed> {
    let TExprKind::Index(producer_expr, index) = &e.kind else {
        return None;
    };
    let (producer_expr, index) = (&**producer_expr, &**index);
    let producer = producer_of(producer_expr)?;
    let TExprKind::For(element, None, source, body) = &producer.walk.kind else {
        return None;
    };
    let TExprKind::Ident(source_name) = &source.kind else {
        return None;
    };
    let ConcreteType::Array(source_element) = &source.ty else {
        return None;
    };
    if pushes_exactly_once_per_step(body, producer.name).is_none()
        || pushes_inside_a_loop(body, producer.name, false)
        || uses_try_or_closure(body)
        || leaves_its_body(body, &mut Vec::new())
        || reaches_blocked_typed(producer_expr, &facts.blocked)
        || mentions_outside_length(producer_expr, source_name) != 1
        || producer
            .setup
            .iter()
            .enumerate()
            .any(|(i, l)| i != producer.built && mentions_free(l, producer.name))
    {
        return None;
    }
    let mut declared: HashSet<&str> = HashSet::new();
    collect_body_binders(body, &mut |n| {
        declared.insert(n);
    });
    let mut assigned = HashSet::new();
    assigned_names(body, &mut assigned);
    if assigned
        .iter()
        .any(|n| n != producer.name && !declared.contains(n.as_str()))
    {
        return None;
    }
    let is_span = matches!(&index.ty, ConcreteType::Named(n) if n == aipl_syntax::SPAN_TYPE);
    if is_span {
        // The loop over the slice of what it walked.
        let mut sliced = producer_expr.clone();
        let slice = |source: &Typed| {
            TExpr::rebuilt(
                TExprKind::Index(Box::new(source.clone()), Box::new(index.clone())),
                source.ty.clone(),
                source,
            )
        };
        return rewrite_binding(&mut sliced, source_name, &slice).then_some(sliced);
    }
    let found_ty = e.ty.clone();
    let ConcreteType::Optional(_) = &found_ty else {
        return None;
    };
    let span = e.span.clone();
    let node = |kind, ty: &ConcreteType| TExpr::new(kind, ty.clone(), span.clone());
    let read = node(
        TExprKind::Index(
            Box::new(node(TExprKind::Ident(source_name.clone()), &source.ty)),
            Box::new(index.clone()),
        ),
        &ConcreteType::Optional(source_element.clone()),
    );
    let arm = |name: &str, bindings: Vec<String>, body: Typed| TMatchArm {
        pattern: TPattern::Ctor {
            name: name.to_string(),
            bindings,
            ignore_payload: false,
        },
        body,
        span: span.clone(),
    };
    // A step that is only the push answers with what it pushes.
    let mut only_push = &**body;
    while let TExprKind::Seq(first, last) = &only_push.kind {
        if last.kind != TExprKind::Unit {
            break;
        }
        only_push = first;
    }
    let pushed = match &only_push.kind {
        TExprKind::Assign(target, value, _)
            if target.kind == TExprKind::Ident(producer.name.into()) =>
        {
            match &value.kind {
                TExprKind::Call {
                    callee: Callee::Push,
                    args,
                    ..
                } => match args.as_slice() {
                    [array, pushed]
                        if array.kind == TExprKind::Ident(producer.name.into())
                            && !mentions_free(pushed, producer.name) =>
                    {
                        Some(pushed)
                    }
                    _ => None,
                },
                _ => None,
            }
        }
        _ => None,
    };
    let mut merged = match pushed {
        Some(pushed) => node(
            TExprKind::Match(
                Box::new(read),
                vec![
                    arm(
                        "some",
                        vec![element.clone()],
                        node(
                            TExprKind::Call {
                                callee: Callee::SomeConstructor,
                                type_args: vec![pushed.ty.clone()],
                                args: vec![pushed.clone()],
                                method_style: false,
                            },
                            &found_ty,
                        ),
                    ),
                    arm("none", Vec::new(), node(TExprKind::None, &found_ty)),
                ],
            ),
            &found_ty,
        ),
        None => {
            let found = format!("$indexed_{}", span.start);
            let mut step = (**body).clone();
            let mut make = {
                let (found, found_ty, span) = (found.clone(), found_ty.clone(), span.clone());
                move |pushed: Typed| {
                    let node = |kind, ty: &ConcreteType| TExpr::new(kind, ty.clone(), span.clone());
                    let element_ty = pushed.ty.clone();
                    node(
                        TExprKind::Assign(
                            Box::new(node(TExprKind::Ident(found.clone()), &found_ty)),
                            Box::new(node(
                                TExprKind::Call {
                                    callee: Callee::SomeConstructor,
                                    type_args: vec![element_ty],
                                    args: vec![pushed],
                                    method_style: false,
                                },
                                &found_ty,
                            )),
                            Box::new(node(TExprKind::Unit, &ConcreteType::Unit)),
                        ),
                        &ConcreteType::Unit,
                    )
                }
            };
            if replace_pushes(&mut step, producer.name, &mut make) != Some(1) {
                return None;
            }
            if mentions_free(&step, producer.name) {
                return None;
            }
            let at_index = node(
                TExprKind::Match(
                    Box::new(read),
                    vec![
                        arm("some", vec![element.clone()], step),
                        arm(
                            "none",
                            Vec::new(),
                            node(TExprKind::Unit, &ConcreteType::Unit),
                        ),
                    ],
                ),
                &ConcreteType::Unit,
            );
            let answer = node(
                TExprKind::Seq(
                    Box::new(at_index),
                    Box::new(node(TExprKind::Ident(found.clone()), &found_ty)),
                ),
                &found_ty,
            );
            node(
                TExprKind::Let(
                    found,
                    Box::new(node(TExprKind::None, &found_ty)),
                    Box::new(answer),
                    true,
                ),
                &found_ty,
            )
        }
    };
    for (i, l) in producer.setup.iter().enumerate().rev() {
        if i == producer.built {
            continue;
        }
        let TExprKind::Let(name, value, _, mutable) = &l.kind else {
            return None;
        };
        let mut around = (*l).clone();
        around.ty = found_ty.clone();
        around.kind = TExprKind::Let(name.clone(), value.clone(), Box::new(merged), *mutable);
        merged = around;
    }
    Some(merged)
}

/// Whether `e` pushes onto `acc` exactly once whatever path it takes, with nothing in it that
/// loops or leaves.
fn pushes_exactly_once_per_step(e: &Typed, acc: &str) -> Option<()> {
    let once = match &e.kind {
        TExprKind::Assign(target, value, _) => {
            target.kind == TExprKind::Ident(acc.into())
                && matches!(
                    &value.kind,
                    TExprKind::Call {
                        callee: Callee::Push,
                        ..
                    }
                )
        }
        TExprKind::Let(_, _, body, _) => pushes_exactly_once_per_step(body, acc).is_some(),
        TExprKind::Seq(first, second) => {
            (pushes_exactly_once_per_step(first, acc).is_some() && !mentions_free(second, acc))
                || (pushes_exactly_once_per_step(second, acc).is_some()
                    && !mentions_free(first, acc))
        }
        TExprKind::If(_, then, els) => {
            pushes_exactly_once_per_step(then, acc).is_some()
                && pushes_exactly_once_per_step(els, acc).is_some()
        }
        _ => false,
    };
    once.then_some(())
}

/// `reverse(<producer>)` as the producer over the reversed array it walks: the elements it makes
/// come out in the order `reverse` would give them without the array of them being built, and the
/// result is itself a producer, so a consumer can merge with it.
///
/// Only a producer whose steps do not depend on one another (no state carried from one step to the
/// next, no effect, one push at most) makes the same elements in the same pairing when walked from
/// the far end.
fn reverse_producer(e: &mut Typed, facts: &Program) {
    let TExprKind::Call {
        callee: Callee::Reverse,
        args,
        ..
    } = &e.kind
    else {
        return;
    };
    let [producer_expr] = args.as_slice() else {
        return;
    };
    let Some(producer) = producer_of(producer_expr) else {
        return;
    };
    let TExprKind::For(_, None, source, body) = &producer.walk.kind else {
        return;
    };
    let TExprKind::Ident(source_name) = &source.kind else {
        return;
    };
    if !matches!(source.ty, ConcreteType::Array(_))
        || !pushes_at_most_once_per_step(body, producer.name)
        || pushes_inside_a_loop(body, producer.name, false)
        || uses_try_or_closure(body)
        || leaves_its_body(body, &mut Vec::new())
        || reaches_blocked_typed(producer_expr, &facts.blocked)
    {
        return;
    }
    // Nothing the body assigns outlives its step, except the array being built.
    let mut declared: HashSet<&str> = HashSet::new();
    collect_body_binders(body, &mut |n| {
        declared.insert(n);
    });
    let mut assigned = HashSet::new();
    assigned_names(body, &mut assigned);
    if assigned
        .iter()
        .any(|n| n != producer.name && !declared.contains(n.as_str()))
    {
        return;
    }
    // The source is read only to be walked (and sized: reversing does not change a length), so
    // walking it from the far end is all that changes.
    let source_name = source_name.clone();
    if mentions_outside_length(producer_expr, &source_name) != 1 {
        return;
    }
    let TExprKind::Call {
        type_args,
        method_style,
        ..
    } = &e.kind
    else {
        return;
    };
    let (type_args, method_style) = (type_args.clone(), *method_style);
    let TExprKind::Call { args, .. } = &mut e.kind else {
        return;
    };
    let mut producer_expr = args.remove(0);
    if !reverse_binding(&mut producer_expr, &source_name, &type_args, method_style) {
        // Put back what was taken: the source is bound outside the producer.
        *args = vec![producer_expr];
        return;
    }
    *e = producer_expr;
}

/// Bind `name` to `change` of its value, in the `let` that binds it along the spine of `e`;
/// whether there is one (an immutable binding is the only kind a view of it can stand in for).
fn rewrite_binding(e: &mut Typed, name: &str, change: &dyn Fn(&Typed) -> Typed) -> bool {
    let TExprKind::Let(bound, value, body, mutable) = &mut e.kind else {
        return false;
    };
    if bound != name {
        return rewrite_binding(body, name, change);
    }
    if *mutable {
        return false;
    }
    **value = change(value);
    true
}

/// Bind `name` to its value reversed, in the `let` that binds it along the spine of `e`; whether
/// there is one (an immutable binding is the only kind a reversed view can stand in for).
fn reverse_binding(
    e: &mut Typed,
    name: &str,
    type_args: &[ConcreteType],
    method_style: bool,
) -> bool {
    let TExprKind::Let(bound, value, body, mutable) = &mut e.kind else {
        return false;
    };
    if bound != name {
        return reverse_binding(body, name, type_args, method_style);
    }
    if *mutable {
        return false;
    }
    let reversed = TExpr::rebuilt(
        TExprKind::Call {
            callee: Callee::Reverse,
            type_args: type_args.to_vec(),
            args: vec![(**value).clone()],
            method_style,
        },
        value.ty.clone(),
        value,
    );
    **value = reversed;
    true
}

/// How many times `e` mentions `name`, not counting where it is only asked its length.
fn mentions_outside_length(e: &Typed, name: &str) -> usize {
    if let TExprKind::Call {
        callee: Callee::Len,
        args,
        ..
    } = &e.kind
    {
        if matches!(args.as_slice(), [only] if only.kind == TExprKind::Ident(name.into())) {
            return 0;
        }
    }
    if matches!(&e.kind, TExprKind::Ident(n) if n == name) {
        return 1;
    }
    let mut below = 0;
    let _ = any_child(e, |c| {
        below += mentions_outside_length(c, name);
        false
    });
    below
}

/// `let n = reverse(xs); .. for x in n { .. } ..` with that one walk the only use of `n`, as a walk
/// of `xs` from the far end, and `let n = split(s, sep)` as a walk of a cursor that cuts `s` as it
/// goes: no reversed copy and no block of parts is made, and the loop reads the elements in place.
fn walk_views_in_place(e: &mut Typed) {
    each_child_mut(e, &mut |child| walk_views_in_place(child));
    float_atom_lets(e);
    let TExprKind::Let(name, value, scope, false) = &e.kind else {
        return;
    };
    let TExprKind::Call { callee, args, .. } = &value.kind else {
        return;
    };
    // What walks instead, what it is given, and what the walk reads that the loop must leave alone.
    let (cursor, given): (Callee, Vec<Typed>) = match (callee, args.as_slice()) {
        (Callee::Reverse, [array]) if matches!(array.kind, TExprKind::Ident(_)) => {
            (Callee::ReverseIter, vec![array.clone()])
        }
        (Callee::Split, [text, separator])
            if [text, separator]
                .into_iter()
                .all(|a| matches!(a.kind, TExprKind::Ident(_) | TExprKind::Str(_))) =>
        {
            (Callee::SplitIter, vec![text.clone(), separator.clone()])
        }
        _ => return,
    };
    // The walk happens later than the `let`, so what it reads must be the same then, and the
    // names it reads must mean the same thing where the walk stands.
    let mut assigned = HashSet::new();
    assigned_names(scope, &mut assigned);
    let mut declared: HashSet<&str> = HashSet::new();
    collect_body_binders(scope, &mut |n| {
        declared.insert(n);
    });
    let reads_what_changes = given.iter().any(|g| {
        matches!(&g.kind, TExprKind::Ident(n) if assigned.contains(n) || declared.contains(n.as_str()))
    });
    if mentions_outside_length(scope, name) != 1 || reads_what_changes {
        return;
    }
    // A length asked of the view is the length of what it views; of a split, the count its own
    // counting pass gives, which builds nothing.
    let length_of = match cursor {
        Callee::ReverseIter => TExpr::rebuilt(
            TExprKind::Call {
                callee: Callee::Len,
                type_args: Vec::new(),
                args: given.clone(),
                method_style: false,
            },
            ConcreteType::Primitive(Primitive::U64),
            value,
        ),
        _ => TExpr::rebuilt(
            TExprKind::Call {
                callee: Callee::SplitLen,
                type_args: Vec::new(),
                args: given.clone(),
                method_style: false,
            },
            ConcreteType::Primitive(Primitive::U64),
            value,
        ),
    };
    let (name, cursor_call) = (name.clone(), (cursor, given));
    let TExprKind::Let(_, _, scope, _) = &mut e.kind else {
        return;
    };
    let mut scope = std::mem::replace(
        &mut **scope,
        TExpr::new(TExprKind::Unit, ConcreteType::Unit, 0..0),
    );
    if !walk_with_cursor(&mut scope, &name, &cursor_call) {
        // Not walked by a plain `for` after all: the binding stays as it was.
        let TExprKind::Let(_, _, slot, _) = &mut e.kind else {
            return;
        };
        **slot = scope;
        return;
    }
    length_of_original(&mut scope, &name, &length_of);
    *e = scope;
}

/// `let p = (let n = <atom>; split(..)); body` as `let n = <atom>; let p = split(..); body`, where
/// `body` never mentions `n`, so the value is the call itself.
fn float_atom_lets(e: &mut Typed) {
    let TExprKind::Let(_, value, scope, false) = &e.kind else {
        return;
    };
    let TExprKind::Let(inner, bound, _, false) = &value.kind else {
        return;
    };
    if !is_cursor_walkable_split(value)
        || !is_bound_atom(bound)
        || mentions_outside_length(scope, inner) != 0
    {
        return;
    }
    let TExprKind::Let(name, value, scope, _) = std::mem::replace(&mut e.kind, TExprKind::Unit)
    else {
        return;
    };
    let TExprKind::Let(inner, bound, rest, _) = value.kind else {
        return;
    };
    // Each binding keeps the type it was written with.
    let mut rebound = TExpr::new(
        TExprKind::Let(name, rest, scope, false),
        e.ty.clone(),
        e.span.clone(),
    );
    rebound.annotation = std::mem::replace(&mut e.annotation, value.annotation);
    e.kind = TExprKind::Let(inner, bound, Box::new(rebound), false);
}

/// Whether `e` is a `split` of two atoms, possibly under `let`s that bind an atom (an inlined
/// parameter), which `walk_views_in_place` can walk with a cursor.
pub(crate) fn is_cursor_walkable_split(e: &Typed) -> bool {
    match &e.kind {
        TExprKind::Let(_, bound, body, false) if is_bound_atom(bound) => {
            is_cursor_walkable_split(body)
        }
        TExprKind::Call {
            callee: Callee::Split,
            args,
            ..
        } => args.iter().all(is_atom),
        _ => false,
    }
}

/// Make the iterable of the `for` over `name` the `cursor` over its arguments, wherever the loop is
/// under `e`; whether there was one.
fn walk_with_cursor(e: &mut Typed, name: &str, cursor: &(Callee, Vec<Typed>)) -> bool {
    if let TExprKind::For(_, _, iterable, _) = &mut e.kind {
        if iterable.kind == TExprKind::Ident(name.into()) {
            **iterable = TExpr::rebuilt(
                TExprKind::Call {
                    callee: cursor.0.clone(),
                    type_args: Vec::new(),
                    args: cursor.1.clone(),
                    method_style: false,
                },
                iterable.ty.clone(),
                iterable,
            );
            return true;
        }
    }
    let mut found = false;
    each_child_mut(e, &mut |child| {
        if !found {
            found = walk_with_cursor(child, name, cursor);
        }
    });
    found
}

/// The length of `name`, a view, as `length`: the whole call asking it replaced.
fn length_of_original(e: &mut Typed, name: &str, length: &Typed) {
    if let TExprKind::Call {
        callee: Callee::Len,
        args,
        ..
    } = &e.kind
    {
        if matches!(args.as_slice(), [only] if only.kind == TExprKind::Ident(name.into())) {
            *e = length.clone();
            return;
        }
    }
    each_child_mut(e, &mut |child| length_of_original(child, name, length));
}

/// `len(<producer>)` as a walk that counts the elements: `let p = <producer>; let mut n = 0;
/// for x in p { n++ }; n`, a consumer the merge can join to the producer, so the array is never
/// built.
fn length_as_walk(e: &mut Typed) {
    let TExprKind::Call {
        callee: Callee::Len,
        args,
        ..
    } = &e.kind
    else {
        return;
    };
    let [array] = args.as_slice() else {
        return;
    };
    if matches!(array.kind, TExprKind::Ident(_)) || producer_of(array).is_none() {
        return;
    }
    let array = array.clone();
    let count_ty = ConcreteType::Primitive(Primitive::U64);
    let span = e.span.clone();
    let node = |kind, ty: &ConcreteType| TExpr::new(kind, ty.clone(), span.clone());
    let (parts_name, count, element) = (
        format!("$counted_{}", span.start),
        format!("$count_{}", span.start),
        format!("$count_part_{}", span.start),
    );
    let step = node(
        TExprKind::Assign(
            Box::new(node(TExprKind::Ident(count.clone()), &count_ty)),
            Box::new(node(
                TExprKind::Call {
                    callee: Callee::WrappingAdd,
                    type_args: Vec::new(),
                    args: vec![
                        node(TExprKind::Ident(count.clone()), &count_ty),
                        node(TExprKind::Int(1), &count_ty),
                    ],
                    method_style: false,
                },
                &count_ty,
            )),
            Box::new(node(TExprKind::Unit, &ConcreteType::Unit)),
        ),
        &ConcreteType::Unit,
    );
    let walk = node(
        TExprKind::For(
            element,
            None,
            Box::new(node(TExprKind::Ident(parts_name.clone()), &array.ty)),
            Box::new(step),
        ),
        &ConcreteType::Unit,
    );
    let counted = node(
        TExprKind::Seq(
            Box::new(walk),
            Box::new(node(TExprKind::Ident(count.clone()), &count_ty)),
        ),
        &count_ty,
    );
    let mut counting = node(
        TExprKind::Let(
            count,
            Box::new(node(TExprKind::Int(0), &count_ty)),
            Box::new(counted),
            true,
        ),
        &count_ty,
    ); // Unannotated, the binding takes the literal's type, which codegen reads as `i64`.
    counting.annotation = Some(count_ty.clone());

    e.kind = TExprKind::Let(parts_name, Box::new(array), Box::new(counting), false);
}

/// `is_nonempty(<producer>)` / `is_empty(<producer>)` as a walk that leaves at the first element:
/// `let p = <producer>; block { for x in p { break true }; false }`, a consumer the merge can
/// join to the producer, so the question is answered by the first element the producer makes.
fn emptiness_as_walk(e: &mut Typed) {
    let TExprKind::Call {
        callee: asked @ (Callee::IsEmpty | Callee::IsNonempty),
        args,
        ..
    } = &e.kind
    else {
        return;
    };
    let [array] = args.as_slice() else {
        return;
    };
    if matches!(array.kind, TExprKind::Ident(_)) || producer_of(array).is_none() {
        return;
    }
    let nonempty = *asked == Callee::IsNonempty;
    let array = array.clone();
    let span = e.span.clone();
    let bool_ty = e.ty.clone();
    let node = |kind, ty: &ConcreteType| TExpr::new(kind, ty.clone(), span.clone());
    let name = format!("$emptiness_{}", span.start);
    let label = format!("$emptiness_exit_{}", span.start);
    let walked = node(TExprKind::Ident(name.clone()), &array.ty);
    let leave = node(
        TExprKind::Break(
            label.clone(),
            Box::new(node(TExprKind::Bool(nonempty), &bool_ty)),
        ),
        &ConcreteType::Unit,
    );
    let walk = node(
        TExprKind::For(
            format!("$emptiness_element_{}", span.start),
            None,
            Box::new(walked),
            Box::new(leave),
        ),
        &ConcreteType::Unit,
    );
    let body = node(
        TExprKind::Seq(
            Box::new(walk),
            Box::new(node(TExprKind::Bool(!nonempty), &bool_ty)),
        ),
        &bool_ty,
    );
    let block = node(TExprKind::Block(label, Box::new(body)), &bool_ty);
    e.kind = TExprKind::Let(name, Box::new(array), Box::new(block), false);
}

/// `<producer>[0]` as `let p = <producer>; p[0]`, the shape `first_as_walk` reads.
fn bind_indexed_producer(e: &mut Typed) {
    let TExprKind::Index(array, position) = &e.kind else {
        return;
    };
    if position.kind != TExprKind::Int(0) || producer_of(array).is_none() {
        return;
    }
    let name = format!("$indexed_{}", e.span.start);
    let ty = e.ty.clone();
    let like = e.clone();
    let TExprKind::Index(array, position) = std::mem::replace(&mut e.kind, TExprKind::Unit) else {
        unreachable!("matched above");
    };
    let bound = TExpr::rebuilt(TExprKind::Ident(name.clone()), array.ty.clone(), &array);
    let read = TExpr::rebuilt(
        TExprKind::Index(Box::new(bound), position),
        ty.clone(),
        &like,
    );
    e.kind = TExprKind::Let(name, array, Box::new(read), false);
}

/// `let p = <producer>; p[len(p) - 1]` (what `last` is once inlined) as the first element of the
/// reversed array: `let p = reverse(<producer>); p[0]`, which `reverse_producer` turns into the
/// producer run from the far end and `first_as_walk` into a walk that leaves at its first element.
fn last_as_reversed_first(e: &mut Typed) {
    let TExprKind::Let(name, array, body, false) = &mut e.kind else {
        return;
    };
    let TExprKind::Index(indexed, position) = &mut body.kind else {
        return;
    };
    let TExprKind::Call {
        callee: Callee::WrappingSub,
        args,
        ..
    } = &position.kind
    else {
        return;
    };
    let [length, one] = args.as_slice() else {
        return;
    };
    let TExprKind::Call {
        callee: Callee::Len,
        args: measured,
        ..
    } = &length.kind
    else {
        return;
    };
    if indexed.kind != TExprKind::Ident(name.clone())
        || measured.as_slice().iter().any(|m| m.kind != indexed.kind)
        || measured.len() != 1
        || one.kind != TExprKind::Int(1)
        || producer_of(array).is_none()
    {
        return;
    }
    **position = TExpr::rebuilt(TExprKind::Int(0), position.ty.clone(), position);
    let element_ty = array.ty.clone();
    let reversed = TExpr::rebuilt(
        TExprKind::Call {
            callee: Callee::Reverse,
            type_args: match &element_ty {
                ConcreteType::Array(element) => vec![(**element).clone()],
                _ => Vec::new(),
            },
            args: vec![(**array).clone()],
            method_style: false,
        },
        element_ty,
        array,
    );
    **array = reversed;
}

/// `let p = <producer>; p[0]` (what `first` is once inlined) as a walk that leaves with the first
/// element: `let p = <producer>; block { for x in p { break some(x) }; none }`, a consumer the
/// merge can join to the producer, so the producer stops at the element it makes first.
fn first_as_walk(e: &mut Typed) {
    let TExprKind::Let(name, array, body, false) = &e.kind else {
        return;
    };
    let TExprKind::Index(indexed, position) = &body.kind else {
        return;
    };
    if indexed.kind != TExprKind::Ident(name.clone())
        || position.kind != TExprKind::Int(0)
        || producer_of(array).is_none()
    {
        return;
    }
    let ConcreteType::Array(element_ty) = &array.ty else {
        return;
    };
    let element_ty = (**element_ty).clone();
    let (name, array_ty) = (name.clone(), array.ty.clone());
    let span = body.span.clone();
    let found_ty = body.ty.clone();
    let node = |kind, ty: &ConcreteType| TExpr::new(kind, ty.clone(), span.clone());
    let label = format!("$first_exit_{}", span.start);
    let element = format!("$first_element_{}", span.start);
    let found = node(
        TExprKind::Call {
            callee: Callee::SomeConstructor,
            type_args: vec![element_ty.clone()],
            args: vec![node(TExprKind::Ident(element.clone()), &element_ty)],
            method_style: false,
        },
        &found_ty,
    );
    let leave = node(
        TExprKind::Break(label.clone(), Box::new(found)),
        &ConcreteType::Unit,
    );
    let walk = node(
        TExprKind::For(
            element,
            None,
            Box::new(node(TExprKind::Ident(name), &array_ty)),
            Box::new(leave),
        ),
        &ConcreteType::Unit,
    );
    let walked = node(
        TExprKind::Seq(Box::new(walk), Box::new(node(TExprKind::None, &found_ty))),
        &found_ty,
    );
    let TExprKind::Let(_, _, body, _) = &mut e.kind else {
        return;
    };
    **body = node(TExprKind::Block(label, Box::new(walked)), &found_ty);
}

/// `join(<producer>, sep)` as a walk that appends each part to one buffer:
/// `let p = <producer>; let mut out = <empty>; let mut first = true;
/// for x in p { if first { first = false } else { out.extend(sep) }; out.extend(x) }; out`,
/// a consumer the merge can join to the producer, so no array of parts exists.
///
/// Only a join whose separator is the same in every gap: the walk does not know which part is the
/// last. A separator at either end is written beside the first and after the last part, and only
/// when there is a part.
fn join_as_walk(e: &mut Typed) {
    let TExprKind::Call {
        callee: Callee::Join,
        type_args,
        args,
        ..
    } = &e.kind
    else {
        return;
    };
    let [parts, sep, final_sep, only_sep, leading, trailing] = args.as_slice() else {
        return;
    };
    let asked = |flag: &Typed| match flag.kind {
        TExprKind::Bool(value) => Some(value),
        _ => None,
    };
    let repeated = |gap: &Typed| gap.kind == sep.kind;
    if matches!(parts.kind, TExprKind::Ident(_))
        || producer_of(parts).is_none()
        || asked(leading).is_none()
        || asked(trailing).is_none()
        || !repeated(final_sep)
        || !repeated(only_sep)
        || !is_atom(sep)
    {
        return;
    }
    let (leading, trailing) = (asked(leading) == Some(true), asked(trailing) == Some(true));
    let (type_args, parts, sep) = (type_args.clone(), parts.clone(), sep.clone());
    let span = e.span.clone();
    let result_ty = e.ty.clone();
    let node = |kind, ty: &ConcreteType| TExpr::new(kind, ty.clone(), span.clone());
    let at = |name: &str, ty: &ConcreteType| node(TExprKind::Ident(name.to_string()), ty);
    let append = |out: &str, piece: Typed| {
        node(
            TExprKind::Assign(
                Box::new(at(out, &result_ty)),
                Box::new(node(
                    TExprKind::Call {
                        callee: Callee::Extend,
                        type_args: type_args.clone(),
                        args: vec![at(out, &result_ty), piece],
                        method_style: true,
                    },
                    &result_ty,
                )),
                Box::new(node(TExprKind::Unit, &ConcreteType::Unit)),
            ),
            &ConcreteType::Unit,
        )
    };
    let (parts_name, out, first, element) = (
        format!("$joined_{}", span.start),
        format!("$join_out_{}", span.start),
        format!("$join_first_{}", span.start),
        format!("$join_part_{}", span.start),
    );
    let bool_ty = ConcreteType::Primitive(Primitive::Bool);
    let part_ty = match &parts.ty {
        ConcreteType::Array(inner) => (**inner).clone(),
        _ => return,
    };
    let empty = match &result_ty {
        ConcreteType::Primitive(Primitive::Str) => TExprKind::Str(String::new()),
        _ => TExprKind::ArrayLit(Vec::new()),
    };
    let unit = || node(TExprKind::Unit, &ConcreteType::Unit);
    let step = |a: Typed, b: Typed| {
        node(
            TExprKind::Seq(Box::new(a), Box::new(b)),
            &ConcreteType::Unit,
        )
    };
    let sepless = sep.kind == TExprKind::Str(String::new())
        || matches!(&sep.kind, TExprKind::ArrayLit(elems) if elems.is_empty());
    let separate = match sepless {
        true => append(&out, at(&element, &part_ty)),
        false => {
            let began = node(
                TExprKind::Assign(
                    Box::new(at(&first, &bool_ty)),
                    Box::new(node(TExprKind::Bool(false), &bool_ty)),
                    Box::new(unit()),
                ),
                &ConcreteType::Unit,
            );
            let at_start = match leading {
                true => step(began, append(&out, sep.clone())),
                false => began,
            };
            step(
                node(
                    TExprKind::If(
                        Box::new(at(&first, &bool_ty)),
                        Box::new(at_start),
                        Box::new(append(&out, sep.clone())),
                    ),
                    &ConcreteType::Unit,
                ),
                append(&out, at(&element, &part_ty)),
            )
        }
    };
    let walk = node(
        TExprKind::For(
            element.clone(),
            None,
            Box::new(at(&parts_name, &parts.ty)),
            Box::new(separate),
        ),
        &ConcreteType::Unit,
    );
    let ended = match trailing && !sepless {
        true => step(
            walk,
            node(
                TExprKind::If(
                    Box::new(at(&first, &bool_ty)),
                    Box::new(unit()),
                    Box::new(append(&out, sep.clone())),
                ),
                &ConcreteType::Unit,
            ),
        ),
        false => walk,
    };
    let body = node(
        TExprKind::Seq(Box::new(ended), Box::new(at(&out, &result_ty))),
        &result_ty,
    );
    let with_first = node(
        TExprKind::Let(
            first,
            Box::new(node(TExprKind::Bool(true), &bool_ty)),
            Box::new(body),
            true,
        ),
        &result_ty,
    );
    let with_out = node(
        TExprKind::Let(
            out,
            Box::new(node(empty, &result_ty)),
            Box::new(with_first),
            true,
        ),
        &result_ty,
    );
    e.kind = TExprKind::Let(parts_name, Box::new(parts), Box::new(with_out), false);
}

/// `for x in <producer> { body }` as `let p = <producer>; for x in p { body }`, the shape a merge
/// reads: the array a producer builds, and the one loop that walks it.
fn bind_walked_producer(e: &mut Typed) {
    let TExprKind::For(var, None, iterable, _) = &e.kind else {
        return;
    };
    if matches!(iterable.kind, TExprKind::Ident(_)) || producer_of(iterable).is_none() {
        return;
    }
    let name = format!("$walked_{var}");
    let ty = e.ty.clone();
    let TExprKind::For(var, index, iterable, body) =
        std::mem::replace(&mut e.kind, TExprKind::Unit)
    else {
        unreachable!("matched above");
    };
    let walked = TExpr::rebuilt(
        TExprKind::Ident(name.clone()),
        iterable.ty.clone(),
        &iterable,
    );
    let walk = TExpr::rebuilt(TExprKind::For(var, index, Box::new(walked), body), ty, e);
    e.kind = TExprKind::Let(name, iterable, Box::new(walk), false);
}

/// A loop that builds an array: the bindings made before it, and the `for` whose body pushes.
struct Producer<'a> {
    /// The `let` nodes ahead of the loop, outermost first, the array being built among them.
    setup: Vec<&'a Typed>,
    /// Where in `setup` the array being built is bound.
    built: usize,
    /// The name of the array being built.
    name: &'a str,
    /// The `for` that fills it.
    walk: &'a Typed,
}

impl Producer<'_> {
    /// Whether the array is started with room reserved for it, as opposed to empty.
    fn is_presized(&self) -> bool {
        matches!(
            &self.setup[self.built].kind,
            TExprKind::Let(_, start, _, _)
                if matches!(&start.kind, TExprKind::Call { callee: Callee::WithCapacity, .. })
        )
    }
}

fn is_empty_start(e: &Typed) -> bool {
    match &e.kind {
        TExprKind::ArrayLit(items) => items.is_empty(),
        TExprKind::Call { callee, .. } => *callee == Callee::WithCapacity,
        _ => false,
    }
}

/// Whether `e` is a loop that builds an array by pushes and could be merged into the loop that
/// walks it: its loop holds no other loop and nothing in it is an effect.
pub(crate) fn builds_by_pushes(e: &Typed, blocked: &HashSet<String>) -> bool {
    producer_of(e).is_some_and(|p| {
        matches!(&p.walk.kind, TExprKind::For(_, _, _, body)
            if !pushes_inside_a_loop(body, p.name, false) && !leaves_its_body(body, &mut Vec::new()))
    }) && !reaches_blocked_typed(e, blocked)
}

fn producer_of(e: &Typed) -> Option<Producer<'_>> {
    let mut setup = Vec::new();
    let mut rest = e;
    while let TExprKind::Let(_, _, body, _) = &rest.kind {
        setup.push(rest);
        rest = body;
    }
    let TExprKind::Seq(walk, result) = &rest.kind else {
        return None;
    };
    let TExprKind::Ident(name) = &result.kind else {
        return None;
    };
    let built = setup.iter().position(
        |l| matches!(&l.kind, TExprKind::Let(n, v, _, true) if n == name && is_empty_start(v)),
    )?;
    let TExprKind::For(_, None, source, _) = &walk.kind else {
        return None;
    };
    if !matches!(source.kind, TExprKind::Ident(_)) {
        return None;
    }
    Some(Producer {
        setup,
        built,
        name,
        walk,
    })
}

/// The `for` over `walked` along the spine of `e` (through `let`s, blocks and the first half of a
/// sequence), with the `mut` bindings made on the way down.
fn walk_of<'a>(e: &'a Typed, walked: &str, state: &mut Vec<&'a str>) -> Option<&'a Typed> {
    match &e.kind {
        TExprKind::For(_, _, iterable, _) if iterable.kind == TExprKind::Ident(walked.into()) => {
            Some(e)
        }
        TExprKind::Let(name, _, body, mutable) => {
            if *mutable {
                state.push(name);
            }
            walk_of(body, walked, state)
        }
        TExprKind::Block(_, body) => walk_of(body, walked, state),
        TExprKind::Seq(first, _) => walk_of(first, walked, state),
        _ => None,
    }
}

fn replace_walk(e: &mut Typed, walked: &str, with: Typed) -> bool {
    match &mut e.kind {
        TExprKind::For(_, _, iterable, _) if iterable.kind == TExprKind::Ident(walked.into()) => {
            *e = with;
            true
        }
        TExprKind::Let(_, _, body, _) => replace_walk(body, walked, with),
        TExprKind::Block(_, body) => replace_walk(body, walked, with),
        TExprKind::Seq(first, _) => replace_walk(first, walked, with),
        _ => false,
    }
}

fn count_mentions(e: &Typed, name: &str) -> usize {
    let here = usize::from(matches!(&e.kind, TExprKind::Ident(n) if n == name));
    let mut below = 0;
    let _ = any_child(e, |c| {
        below += count_mentions(c, name);
        false
    });
    here + below
}

/// `e` with every local that is only another name for `walked` replaced by it, however long the
/// chain of such bindings (see [`drop_aliases`]).
pub(crate) fn without_aliases(e: &Typed, walked: &str) -> Typed {
    let mut out = e.clone();
    loop {
        let before = out.clone();
        drop_aliases(&mut out, walked);
        if out == before {
            return out;
        }
    }
}

/// A local that is just another name for `walked` (`let self = walked;`, what inlining a call
/// leaves for each argument), replaced by `walked` itself, so the loop's iterable is the name the
/// producer's result was bound to. The names are fresh per inlined call, so no other binding
/// can be captured.
fn drop_aliases(e: &mut Typed, walked: &str) {
    fn rename(e: &mut Typed, from: &str, to: &str) {
        if let TExprKind::Ident(n) = &mut e.kind {
            if n == from {
                *n = to.to_string();
            }
        }
        each_child_mut(e, &mut |c| rename(c, from, to));
    }
    each_child_mut(e, &mut |c| drop_aliases(c, walked));
    if let TExprKind::Let(alias, value, body, false) = &mut e.kind {
        if value.kind == TExprKind::Ident(walked.into()) {
            rename(body, alias, walked);
            let body = std::mem::replace(
                &mut **body,
                TExpr::new(TExprKind::Unit, ConcreteType::Unit, 0..0),
            );
            *e = body;
        }
    }
}

/// Sizing a consumer's output by the length of the array it walks asks the array to exist; the
/// size is a hint, so the merged loop sizes it by what the producer walks (`size_from`, when the
/// producer pushes once for each element of it) or starts empty.
fn drop_size_hint(e: &mut Typed, walked: &str, size_from: Option<&Typed>) {
    if let TExprKind::Call { callee, args, .. } = &mut e.kind {
        if *callee == Callee::WithCapacity {
            if let [TExpr {
                kind: TExprKind::Call { callee, args, .. },
                ..
            }] = args.as_mut_slice()
            {
                if *callee == Callee::Len
                    && matches!(&args[..], [a] if a.kind == TExprKind::Ident(walked.into()))
                {
                    match size_from {
                        Some(source) => args[0] = source.clone(),
                        None => e.kind = TExprKind::ArrayLit(Vec::new()),
                    }
                    return;
                }
            }
        }
    }
    each_child_mut(e, &mut |c| drop_size_hint(c, walked, size_from));
}

/// Whether `e` pushes onto `acc` at most once whatever path it takes, with nothing in it that loops
/// or leaves: the array it builds is no longer than the number of steps.
fn pushes_at_most_once_per_step(e: &Typed, acc: &str) -> bool {
    match &e.kind {
        TExprKind::Assign(target, value, _) => {
            target.kind == TExprKind::Ident(acc.into())
                && matches!(
                    &value.kind,
                    TExprKind::Call {
                        callee: Callee::Push,
                        ..
                    }
                )
        }
        TExprKind::Let(_, _, body, _) => pushes_at_most_once_per_step(body, acc),
        TExprKind::Seq(first, second) => {
            // The push is in one half and the other does not touch `acc`.
            (pushes_at_most_once_per_step(first, acc) && !mentions_free(second, acc))
                || (pushes_at_most_once_per_step(second, acc) && !mentions_free(first, acc))
        }
        TExprKind::If(_, then, els) => {
            (pushes_at_most_once_per_step(then, acc) || !mentions_free(then, acc))
                && (pushes_at_most_once_per_step(els, acc) || !mentions_free(els, acc))
                && (mentions_free(then, acc) || mentions_free(els, acc))
        }
        _ => false,
    }
}

/// Swap each `acc.push(v)` under `e` for `with(v)`, and say how many there were; `None` when `acc` is
/// used in any other way. The statements that follow a push (an `Assign`'s last slot holds the rest
/// of the step) stay after what stands in its place.
fn replace_pushes(e: &mut Typed, acc: &str, with: &mut dyn FnMut(Typed) -> Typed) -> Option<usize> {
    if let TExprKind::Assign(target, value, tail) = &mut e.kind {
        if target.kind == TExprKind::Ident(acc.into()) {
            let TExprKind::Call {
                callee: Callee::Push,
                args,
                ..
            } = &value.kind
            else {
                return None;
            };
            let [array, pushed] = args.as_slice() else {
                return None;
            };
            if array.kind != TExprKind::Ident(acc.into()) || mentions_free(pushed, acc) {
                return None;
            }
            let pushed = pushed.clone();
            let following = replace_pushes(tail, acc, with)?;
            let replaced = with(pushed);
            let rest = std::mem::replace(
                &mut **tail,
                TExpr::new(TExprKind::Unit, ConcreteType::Unit, 0..0),
            );
            *e = match rest.kind {
                TExprKind::Unit => replaced,
                _ => {
                    let (ty, span) = (e.ty.clone(), e.span.clone());
                    TExpr::new(TExprKind::Seq(Box::new(replaced), Box::new(rest)), ty, span)
                }
            };
            return Some(1 + following);
        }
    }
    let mut total = Some(0);
    each_child_mut(e, &mut |c| {
        let found = replace_pushes(c, acc, with);
        total = total.zip(found).map(|(a, b)| a + b);
    });
    total
}

/// A constant standing in the last slot of an assignment, where nothing reads it.
fn is_placeholder(e: &Typed) -> bool {
    matches!(e.kind, TExprKind::Int(_) | TExprKind::Bool(_))
}

/// The `()` that ends the last step of a loop body, when the body's value is discarded: the constant
/// is only an instruction per element. `keep_type` is set where the value is not discarded after all
/// (an `if` arm must still agree with the other), so only a step that is already `()` loses its tail.
fn drop_discarded_unit(e: &mut Typed, keep_type: bool) {
    // What stands first is run for its effect, so its own tail value is never read.
    if let TExprKind::Seq(first, _) = &mut e.kind {
        drop_discarded_unit(first, false);
    }
    // An assignment followed by the rest of the step is one whose last slot holds the rest.
    if let TExprKind::Seq(first, _) = &e.kind {
        if matches!(&first.kind, TExprKind::Assign(_, _, tail) if tail.kind == TExprKind::Unit) {
            let ty = e.ty.clone();
            let TExprKind::Seq(first, rest) = std::mem::replace(&mut e.kind, TExprKind::Unit)
            else {
                unreachable!("matched above");
            };
            let TExprKind::Assign(target, value, _) = first.kind else {
                unreachable!("matched above");
            };
            e.kind = TExprKind::Assign(target, value, rest);
            e.ty = ty;
        }
    }
    match &mut e.kind {
        TExprKind::Seq(first, last)
            if last.kind == TExprKind::Unit
                && (!keep_type
                    // An assignment or a sequence of them is `()` whatever it assigns; any other
                    // step is typed by what it holds, which need not be `()`.
                    || (matches!(&first.kind, TExprKind::Assign(_, _, tail)
                            if tail.kind == TExprKind::Unit || is_placeholder(tail))
                    || (first.ty == ConcreteType::Unit
                        && matches!(&first.kind, TExprKind::Seq(_, tail)
                            if tail.kind == TExprKind::Unit)))) =>
        {
            let mut first = std::mem::replace(
                &mut **first,
                TExpr::new(TExprKind::Unit, ConcreteType::Unit, 0..0),
            );
            // The step's value is `()`, which its last statement now is.
            if let TExprKind::Assign(_, _, tail) = &mut first.kind {
                if is_placeholder(tail) {
                    tail.kind = TExprKind::Unit;
                    tail.ty = ConcreteType::Unit;
                }
                first.ty = ConcreteType::Unit;
            }
            *e = first;
            drop_discarded_unit(e, keep_type);
        }
        TExprKind::Seq(_, last) => drop_discarded_unit(last, keep_type),
        TExprKind::Let(_, _, body, _) | TExprKind::Block(_, body) => {
            drop_discarded_unit(body, keep_type)
        }
        TExprKind::If(_, then, els) => {
            for arm in [then, els] {
                drop_discarded_unit(arm, true);
            }
        }
        // The last slot of an assignment holds the rest of the step. At the end of a step whose value
        // is never read it can be a constant, which costs an instruction each time the step runs.
        TExprKind::Assign(_, _, tail) => {
            if !keep_type && is_placeholder(tail) {
                tail.kind = TExprKind::Unit;
                tail.ty = ConcreteType::Unit;
            } else {
                drop_discarded_unit(tail, keep_type);
            }
        }
        _ => {}
    }
}

/// Whether the push onto `acc` in `e` is under a loop of `e`'s own: a step that pushes any number of
/// times is not one a consumer's step can take the place of.
fn pushes_inside_a_loop(e: &Typed, acc: &str, in_loop: bool) -> bool {
    if let TExprKind::Assign(target, ..) = &e.kind {
        if target.kind == TExprKind::Ident(acc.into()) {
            return in_loop;
        }
    }
    let inside = in_loop || matches!(e.kind, TExprKind::For(..) | TExprKind::While(..));
    any_child(e, |c| pushes_inside_a_loop(c, acc, inside))
}

/// Whether `e` returns, or breaks out of a block that `e` does not hold.
fn leaves_its_body(e: &Typed, blocks: &mut Vec<String>) -> bool {
    match &e.kind {
        TExprKind::Return(_) => true,
        TExprKind::Break(label, _) => !blocks.contains(label),
        TExprKind::Block(label, body) => {
            blocks.push(label.clone());
            let leaves = leaves_its_body(body, blocks);
            blocks.pop();
            leaves
        }
        _ => any_child(e, |c| leaves_its_body(c, blocks)),
    }
}

fn uses_try(e: &Typed) -> bool {
    matches!(e.kind, TExprKind::Try(_)) || any_child(e, uses_try)
}

fn uses_closure(e: &Typed) -> bool {
    matches!(e.kind, TExprKind::Lambda(..)) || any_child(e, uses_closure)
}

fn uses_try_or_closure(e: &Typed) -> bool {
    uses_try(e) || uses_closure(e)
}

/// `e`, `let p = <producer> in <consumer>`, as one loop, when it is one.
fn merged(e: &Typed, facts: &Program, names: &mut Names) -> Option<Typed> {
    let TExprKind::Let(p, producer_expr, consumer, false) = &e.kind else {
        return None;
    };
    let producer = producer_of(producer_expr)?;

    // The consumer is a walk of `p` and nothing else reads `p`. Its output is no longer sized by
    // `p`, which will not exist.
    let mut consumer = (**consumer).clone();
    let size_from = match &producer.walk.kind {
        TExprKind::For(_, None, source, body)
            if pushes_at_most_once_per_step(body, producer.name) && producer.is_presized() =>
        {
            Some(&**source)
        }
        _ => None,
    };
    drop_size_hint(&mut consumer, p, size_from);
    consumer = without_aliases(&consumer, p);
    if count_mentions(&consumer, p) != 1 {
        return None;
    }
    let mut state = Vec::new();
    let consumer_walk = walk_of(&consumer, p, &mut state)?.clone();
    let TExprKind::For(element, None, _, consumer_body) = &consumer_walk.kind else {
        return None;
    };
    let TExprKind::For(producer_element, None, source, producer_body) = &producer.walk.kind else {
        return None;
    };

    // What the two loops may contain.
    let mut consumer_assigns = HashSet::new();
    assigned_names(consumer_body, &mut consumer_assigns);
    let mut consumer_declared: HashSet<&str> = HashSet::new();
    collect_body_binders(consumer_body, &mut |n| {
        consumer_declared.insert(n);
    });
    // What the consumer assigns that neither it nor the pipeline declares is state of the code
    // around both, which the producer may not read: its steps now run between the consumer's.
    if uses_try_or_closure(consumer_body)
        || consumer_assigns.iter().any(|n| {
            !state.contains(&n.as_str())
                && !consumer_declared.contains(n.as_str())
                && mentions_free(producer_expr, n)
        })
    {
        return None;
    }
    let mut producer_state: HashSet<&str> = HashSet::new();
    for l in &producer.setup {
        if let TExprKind::Let(n, _, _, true) = &l.kind {
            producer_state.insert(n);
        }
    }
    let mut producer_declared: HashSet<&str> = HashSet::new();
    collect_body_binders(producer_body, &mut |n| {
        producer_declared.insert(n);
    });
    let mut producer_assigns = HashSet::new();
    assigned_names(producer_body, &mut producer_assigns);
    if pushes_inside_a_loop(producer_body, producer.name, false)
        || uses_closure(producer_body)
        || leaves_its_body(producer_body, &mut Vec::new())
        || producer_assigns.iter().any(|n| {
            !producer_state.contains(n.as_str()) && !producer_declared.contains(n.as_str())
        })
        || producer
            .setup
            .iter()
            .enumerate()
            .any(|(i, l)| i != producer.built && mentions_free(l, producer.name))
    {
        return None;
    }
    let exits_early = leaves_its_body(consumer_body, &mut Vec::new());

    // A producer step that uses `?` leaves the function at the first element it fails on. Run
    // apart, the producer reaches that element before the consumer has started; merged, the
    // consumer has run for each element ahead of it. That is not observable when the consumer has
    // no effect, does not leave early itself (which would skip the failing step), and returns
    // whenever it is run. What it assigns is not a question: a `?` leaves the whole function, so
    // a binding that is not the merged code's own is gone with it.
    if uses_try(producer_body)
        && (exits_early
            || reaches_blocked_typed(&consumer, &facts.blocked)
            || may_not_return(&consumer, &facts.known, &facts.terminating))
    {
        return None;
    }

    // Effects and termination, over both loops whole: the order of their steps changes.
    // The consumer may have effects: a producer with none cannot tell when they happen.
    if reaches_blocked_typed(producer_expr, &facts.blocked)
        // Only the loop's steps can be skipped by a walk that leaves early: the producer's setup runs
        // ahead of the loop either way.
        || (exits_early && may_not_return(producer.walk, &facts.known, &facts.terminating))
    {
        return None;
    }

    // The consumer's names must not be captured by what the producer binds around its push.
    let mut binders: HashSet<&str> = HashSet::new();
    collect_body_binders(producer_body, &mut |n| {
        binders.insert(n);
    });
    binders.insert(producer_element);
    if binders
        .iter()
        .any(|n| *n != element && mentions_free(consumer_body, n))
    {
        return None;
    }

    // The merged loop. The consumer's step takes the place of each push, a copy of it (its own
    // binders renamed) at every site after the first.
    let consumer_element = element.clone();
    let consumer_body = (**consumer_body).clone();
    let mut new_body = (**producer_body).clone();
    let mut copies = 0;
    let mut make = |pushed: Typed| {
        let span = pushed.span.clone();
        let (element, body) = match copies {
            0 => (consumer_element.clone(), consumer_body.clone()),
            _ => {
                let step = TExpr::new(
                    TExprKind::Let(
                        consumer_element.clone(),
                        Box::new(pushed.clone()),
                        Box::new(consumer_body.clone()),
                        false,
                    ),
                    ConcreteType::Unit,
                    span.clone(),
                );
                let TExpr {
                    kind: TExprKind::Let(element, _, body, _),
                    ..
                } = distinct_binders(&step, names)
                else {
                    unreachable!("a `let` renames to a `let`");
                };
                (element, *body)
            }
        };
        copies += 1;
        // The push was a statement, so what stands in its place is one: the consumer's body is
        // run for its effect, whatever it evaluates to.
        let done = TExpr::new(TExprKind::Unit, ConcreteType::Unit, span.clone());
        // A name that is pushed is read where the consumer reads its element: nothing runs in
        // between, so it needs no binding of its own.
        if let TExprKind::Ident(pushed_name) = &pushed.kind {
            let renamed = rename_scoped(
                &body,
                &HashMap::from([(element, pushed_name.clone())]),
                None,
            );
            return TExpr::new(
                TExprKind::Seq(Box::new(renamed), Box::new(done)),
                ConcreteType::Unit,
                span,
            );
        }
        let step = TExpr::new(
            TExprKind::Seq(Box::new(body), Box::new(done)),
            ConcreteType::Unit,
            span.clone(),
        );
        TExpr::new(
            TExprKind::Let(element, Box::new(pushed), Box::new(step), false),
            ConcreteType::Unit,
            span,
        )
    };
    let Some(sites) = replace_pushes(&mut new_body, producer.name, &mut make) else {
        return None;
    };
    // A step that makes several elements runs the consumer's step at each, so the code is copied: not
    // when that would make the loop much larger than the two it replaces.
    if sites == 0 || (sites > 1 && (sites - 1) * body_size(&consumer_body) > MULTI_SITE_GROWTH) {
        return None;
    }
    if mentions_free(&new_body, producer.name) {
        return None;
    }
    drop_discarded_unit(&mut new_body, false);
    let mut new_walk = producer.walk.clone();
    new_walk.kind = TExprKind::For(
        producer_element.clone(),
        None,
        source.clone(),
        Box::new(new_body),
    );
    let mut merged = consumer;
    if !replace_walk(&mut merged, p, new_walk) {
        return None;
    }

    // The producer's own bindings go around the whole, the array it built excepted.
    for (i, l) in producer.setup.iter().enumerate().rev() {
        if i == producer.built {
            continue;
        }
        let TExprKind::Let(name, value, _, mutable) = &l.kind else {
            return None;
        };
        let mut node = (*l).clone();
        node.ty = merged.ty.clone();
        node.kind = TExprKind::Let(name.clone(), value.clone(), Box::new(merged), *mutable);
        merged = node;
    }
    merged.ty = e.ty.clone();
    Some(merged)
}
