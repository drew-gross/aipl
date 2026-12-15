//! A loop that counts, compared against a bound, leaves as soon as the comparison is settled.
//!
//! After inlining, `xs.count_if(p) < k` is a counting loop under a comparison:
//!
//! ```text
//! (let n = 0; for x in xs { if p(x) { n = n + 1 } }; n) < k
//! ```
//!
//! The count only grows, so `n < k` is false from the moment `n` reaches `k`, and the rest of the
//! loop cannot change that. [`decided`] hands the comparison to the loop:
//!
//! ```text
//! block { let n = 0; for x in xs { if p(x) { n = n + 1; if n >= k { break false } } }; n < k }
//! ```
//!
//! so the loop costs the same on a long array as on a short one when the bound is reached early.
//! It applies to a loop whose counter is only ever incremented by one and whose bound is an
//! identifier or a literal the loop does not assign. Anything the loop reaches that is an effect
//! leaves it alone, since the elements after the exit would no longer be visited.
//!
//! It is applied to `count` and `count_if` where they stand directly under a comparison, which is
//! before any other inlining can hide the call: [`decide_early_post_mono`] inlines those calls
//! when, and only when, the comparison can be settled early.
//!
//! A count compared with zero needs no loop at all: an unsigned count is never below it.

use std::collections::HashSet;

use aipl_syntax::ast::{Callee, ConcreteType, Primitive};
use aipl_syntax::typed::{TExpr, TExprKind};

use aipl_syntax::Names;

use crate::sink::{reaches_blocked_typed, undeferrable_fns_post_mono};
use crate::typed_util::{each_child_mut, mentions_free, Typed};
use crate::{inline_typed, ConcreteFn, InlineParam, MonoProgram};

/// How a comparison of a count against a bound is settled: the count `n` after an increment makes
/// the answer `value` when `n settles_when bound`.
struct Settled {
    settles_when: Callee,
    value: bool,
}

/// What `count <op> bound` is settled by, for a count that only grows.
fn settled_by(op: &Callee) -> Option<Settled> {
    let (settles_when, value) = match op {
        Callee::LessThan => (Callee::GreaterThanOrEqual, false),
        Callee::LessThanOrEqual | Callee::Equal => (Callee::GreaterThan, false),
        Callee::GreaterThan | Callee::NotEqual => (Callee::GreaterThan, true),
        Callee::GreaterThanOrEqual => (Callee::GreaterThanOrEqual, true),
        _ => return None,
    };
    Some(Settled {
        settles_when,
        value,
    })
}

/// The same comparison with its operands swapped.
fn mirrored(op: &Callee) -> Option<Callee> {
    Some(match op {
        Callee::LessThan => Callee::GreaterThan,
        Callee::GreaterThan => Callee::LessThan,
        Callee::LessThanOrEqual => Callee::GreaterThanOrEqual,
        Callee::GreaterThanOrEqual => Callee::LessThanOrEqual,
        Callee::Equal | Callee::NotEqual => op.clone(),
        _ => return None,
    })
}

pub(crate) fn decided(e: &Typed, blocked: &HashSet<String>) -> Option<Typed> {
    let TExprKind::Call {
        callee,
        type_args,
        args,
        method_style,
    } = &e.kind
    else {
        return None;
    };
    let [left, right] = args.as_slice() else {
        return None;
    };
    settled_by(callee)?;
    decided_one(e, callee, type_args, *method_style, left, right, blocked).or_else(|| {
        decided_one(
            e,
            &mirrored(callee)?,
            type_args,
            *method_style,
            right,
            left,
            blocked,
        )
    })
}

/// `counter <op> bound` with the exit built into the loop that makes `counter`.
fn decided_one(
    whole: &Typed,
    op: &Callee,
    type_args: &[ConcreteType],
    method_style: bool,
    counter: &Typed,
    bound: &Typed,
    blocked: &HashSet<String>,
) -> Option<Typed> {
    if !is_atom(bound) || reaches_blocked_typed(counter, blocked) {
        return None;
    }
    // An unsigned count is never below zero: nothing about the loop matters.
    if bound.kind == TExprKind::Int(0)
        && counter.ty == ConcreteType::Primitive(Primitive::U64)
        && matches!(op, Callee::LessThan | Callee::GreaterThanOrEqual)
    {
        return Some(TExpr::rebuilt(
            TExprKind::Bool(*op == Callee::GreaterThanOrEqual),
            whole.ty.clone(),
            whole,
        ));
    }
    let settled = settled_by(op)?;
    let depth = depth_of_counter(counter, bound)?;
    let mut out = counter.clone();
    let mut node = &mut out;
    for _ in 0..depth {
        node.ty = whole.ty.clone();
        let TExprKind::Let(_, _, body, _) = &mut node.kind else {
            return None;
        };
        node = body;
    }
    node.ty = whole.ty.clone();
    let TExprKind::Let(count, start, body, _) = &mut node.kind else {
        return None;
    };
    let count_ty = start.ty.clone();
    body.ty = whole.ty.clone();
    let TExprKind::Seq(walk, result) = &mut body.kind else {
        return None;
    };
    if mentions_assigned(walk, bound) {
        return None;
    }
    let TExprKind::For(_, _, _, loop_body) = &mut walk.kind else {
        return None;
    };
    let increments = increments_of(loop_body, count)?;
    if increments == 0 {
        return None;
    }
    let label = format!("$decided_{count}");
    let counted = |ty: &ConcreteType| {
        TExpr::new(
            TExprKind::Ident(count.clone()),
            ty.clone(),
            whole.span.clone(),
        )
    };
    let compare = |callee: &Callee| TExprKind::Call {
        callee: callee.clone(),
        type_args: type_args.to_vec(),
        args: vec![counted(&count_ty), bound.clone()],
        method_style,
    };
    let exit = TExpr::new(
        TExprKind::If(
            Box::new(TExpr::new(
                compare(&settled.settles_when),
                whole.ty.clone(),
                whole.span.clone(),
            )),
            Box::new(TExpr::new(
                TExprKind::Break(
                    label.clone(),
                    Box::new(TExpr::new(
                        TExprKind::Bool(settled.value),
                        whole.ty.clone(),
                        whole.span.clone(),
                    )),
                ),
                ConcreteType::Unit,
                whole.span.clone(),
            )),
            Box::new(TExpr::new(
                TExprKind::Unit,
                ConcreteType::Unit,
                whole.span.clone(),
            )),
        ),
        ConcreteType::Unit,
        whole.span.clone(),
    );
    exit_after_increments(loop_body, count, &exit);
    **result = TExpr::new(compare(op), whole.ty.clone(), whole.span.clone());
    Some(TExpr::rebuilt(
        TExprKind::Block(label, Box::new(out)),
        whole.ty.clone(),
        whole,
    ))
}

/// How many `let`s deep the counter's own binding sits under `e`, none of the bindings above it
/// shadowing something `bound` reads.
fn depth_of_counter(e: &Typed, bound: &Typed) -> Option<usize> {
    let mut depth = 0;
    let mut node = e;
    loop {
        let TExprKind::Let(name, start, body, _) = &node.kind else {
            return None;
        };
        if matches!(start.kind, TExprKind::Int(0))
            && matches!(&body.kind, TExprKind::Seq(walk, result)
                if matches!(walk.kind, TExprKind::For(..))
                    && result.kind == TExprKind::Ident(name.clone()))
        {
            return Some(depth);
        }
        if mentions_free(bound, name) {
            return None;
        }
        depth += 1;
        node = body;
    }
}

/// Whether `bound`, an identifier, is assigned anywhere under `e`.
fn mentions_assigned(e: &Typed, bound: &Typed) -> bool {
    let TExprKind::Ident(name) = &bound.kind else {
        return false;
    };
    let mut assigned = HashSet::new();
    crate::typed_util::assigned_names(e, &mut assigned);
    assigned.contains(name)
}

/// How many times `body` adds one to `count`, when that is everything it does with it: each add
/// is a statement of its own, and no other expression reads or writes `count`. (An assignment's
/// target is not a child of it, so the reads are the mentions beyond the targets.)
fn increments_of(body: &Typed, count: &str) -> Option<usize> {
    let mut mentions = 0;
    count_mentions(body, count, &mut mentions);
    let mut increments = 0;
    let mut sound = true;
    count_increments(body, count, &mut increments, &mut sound);
    let mut assigns = 0;
    count_assigns(body, count, &mut assigns);
    (sound && assigns == increments && mentions == increments).then_some(increments)
}

fn count_mentions(e: &Typed, count: &str, total: &mut usize) {
    if e.kind == TExprKind::Ident(count.to_string()) {
        *total += 1;
    }
    crate::typed_util::each_child(e, &mut |c| count_mentions(c, count, total));
}

fn count_assigns(e: &Typed, count: &str, total: &mut usize) {
    if matches!(&e.kind, TExprKind::Assign(target, ..) if target.kind == TExprKind::Ident(count.to_string()))
    {
        *total += 1;
    }
    crate::typed_util::each_child(e, &mut |c| count_assigns(c, count, total));
}

fn is_increment(e: &Typed, count: &str) -> bool {
    let TExprKind::Assign(target, value, tail) = &e.kind else {
        return false;
    };
    target.kind == TExprKind::Ident(count.to_string())
        && tail.kind == TExprKind::Unit
        && matches!(&value.kind, TExprKind::Call { callee: Callee::WrappingAdd | Callee::SaturatingAdd, args, .. }
            if matches!(args.as_slice(), [n, one]
                if n.kind == TExprKind::Ident(count.to_string()) && one.kind == TExprKind::Int(1)))
}

fn count_increments(e: &Typed, count: &str, total: &mut usize, sound: &mut bool) {
    if is_increment(e, count) {
        *total += 1;
        return;
    }
    if matches!(e.kind, TExprKind::Lambda(..)) {
        *sound &= !mentions_free(e, count);
        return;
    }
    crate::typed_util::each_child(e, &mut |c| count_increments(c, count, total, sound));
}

/// `exit` as the tail of each add of one to `count` under `e`.
fn exit_after_increments(e: &mut Typed, count: &str, exit: &Typed) {
    if is_increment(e, count) {
        if let TExprKind::Assign(_, _, tail) = &mut e.kind {
            **tail = exit.clone();
        }
        return;
    }
    each_child_mut(e, &mut |c| exit_after_increments(c, count, exit));
}

fn is_atom(e: &Typed) -> bool {
    matches!(e.kind, TExprKind::Ident(_) | TExprKind::Int(_))
}

/// Inline each call of `count` or `count_if` that sits directly under a comparison with a bound,
/// as the loop that ends once the comparison is settled.
pub fn decide_early_post_mono(
    program: &MonoProgram,
    builtin_effects: &HashSet<String>,
) -> MonoProgram {
    let blocked = undeferrable_fns_post_mono(program, builtin_effects);
    let counters: std::collections::HashMap<&str, &ConcreteFn> = program
        .fns
        .iter()
        .filter(|f| is_count_instance(&f.name) && !f.is_directly_recursive())
        .map(|f| (f.name.as_str(), f))
        .collect();
    if counters.is_empty() {
        return program.clone();
    }
    let mut out = program.clone();
    for f in &mut out.fns {
        let mut names = Names::of_typed(&f.body);
        for p in &f.params {
            names.reserve(&p.name);
        }
        let mut body = (*f.body).clone();
        let mut changed = false;
        inline_counts(&mut body, &counters, &blocked, &mut names, &mut changed);
        if changed {
            f.body = std::sync::Arc::new(body);
        }
    }
    out
}

fn inline_counts(
    e: &mut Typed,
    counters: &std::collections::HashMap<&str, &ConcreteFn>,
    blocked: &HashSet<String>,
    names: &mut Names,
    changed: &mut bool,
) {
    each_child_mut(e, &mut |child| {
        inline_counts(child, counters, blocked, names, changed)
    });
    let TExprKind::Call { args, .. } = &e.kind else {
        return;
    };
    for counted in 0..args.len().min(2) {
        let TExprKind::Call {
            callee,
            args: count_args,
            ..
        } = &args[counted].kind
        else {
            continue;
        };
        let Some(counter) = counters.get(callee.name()) else {
            continue;
        };
        if count_args.len() != counter.params.len() {
            continue;
        }
        let params: Vec<InlineParam> = counter
            .params
            .iter()
            .map(|p| InlineParam {
                name: p.name.clone(),
                ty: p.ty.widen(),
                mutable: p.mutable,
            })
            .collect();
        let inlined =
            inline_typed::build_inlined(&params, &counter.body, count_args, &args[counted], names);
        let mut trial = e.clone();
        if let TExprKind::Call { args, .. } = &mut trial.kind {
            args[counted] = inlined;
        }
        if let Some(decided) = decided(&trial, blocked) {
            *e = decided;
            *changed = true;
            return;
        }
    }
}

/// Whether `name` is an instance of `count` or `count_if`, the loops whose comparison with a bound
/// ends them early.
fn is_count_instance(name: &str) -> bool {
    [Callee::Count, Callee::CountIf].iter().any(|counting| {
        name.strip_prefix(counting.name())
            .is_some_and(|instance| instance.starts_with('$'))
    })
}
