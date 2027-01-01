//! A position a `for` names, read off the loop's own counter: `for (let i, x : xs)`.
//!
//! The loop over an array or a string already counts the elements it has visited, so a position
//! kept in a counter of its own is a second copy of that number, bumped once per iteration. The
//! lowering spells the position out as that counter (`Mono::desugar_for`), because the loops
//! that reshape loops need it written down: a loop merged into the loop that walks its output
//! numbers what it *produces*, which is not what the merged loop counts. So this pass runs once
//! they are done, and gives a loop whose counter is still the lowering's the position back:
//!
//! ```text
//! mut $idx = 0; for x : xs { rest; $idx = $idx + 1 }   →   for ($idx, x) : xs { rest }
//! ```
//!
//! Everything in `rest` that read the counter reads the position instead, wherever the passes
//! between moved those reads to; a counter nothing reads is dropped. Code generation binds the
//! position to the counter it steps. That counter is the position only for a forward walk of an
//! array or a string: a reversed walk counts down, a split has a cursor and no counter, and a
//! set is walked in an order the counter does not name. Those keep the counter the lowering
//! made.

use aipl_syntax::ast::{Callee, ConcreteType, Primitive};
use aipl_syntax::typed::{TExpr, TExprKind};

use std::collections::HashSet;

use crate::typed_util::{assigned_names, each_child_mut, mentions_free, Typed};
use crate::MonoProgram;

/// `program` with every position that a loop's own counter can stand for taken from it.
pub fn native_positions_post_mono(program: &MonoProgram) -> MonoProgram {
    crate::typed_util::map_bodies(program, |_| true, |_, body| visit(body))
}

fn visit(e: &mut Typed) {
    each_child_mut(e, &mut |child| visit(child));
    if let Some(looped) = with_own_counter(e) {
        *e = looped;
    }
}

/// The loop `e` is, with its position taken from the loop's own counter, when `e` is the
/// lowering's counter declared around a forward walk whose body ends in the counter's step.
fn with_own_counter(e: &Typed) -> Option<Typed> {
    let TExprKind::Let(counter, start, looped, true) = &e.kind else {
        return None;
    };
    // `$` cannot be written in source, so this is the lowering's counter and no one else's; an
    // inlined copy of it has the inliner's prefixes in front.
    if !counter.contains("$idx") || start.kind != TExprKind::Int(0) {
        return None;
    }
    let TExprKind::For(element, None, iterable, body) = &looped.kind else {
        return None;
    };
    let TExprKind::Seq(rest, step) = &body.kind else {
        return None;
    };
    let mut assigned = HashSet::new();
    assigned_names(rest, &mut assigned);
    if !walks_forward(iterable)
        || !steps_by_one(step, counter)
        || assigned.contains(counter)
        || mentions_free(iterable, counter)
    {
        return None;
    }
    let position = mentions_free(rest, counter).then(|| counter.clone());
    Some(TExpr::rebuilt(
        TExprKind::For(element.clone(), position, iterable.clone(), rest.clone()),
        e.ty.clone(),
        e,
    ))
}

/// Whether a loop over `iterable` counts the elements it visits in order: an array or a string
/// that is not walked from its far end or cut by a separator as it goes.
fn walks_forward(iterable: &Typed) -> bool {
    matches!(
        iterable.ty,
        ConcreteType::Array(_) | ConcreteType::Primitive(Primitive::Str)
    ) && !matches!(
        &iterable.kind,
        TExprKind::Call {
            callee: Callee::ReverseIter | Callee::SplitIter,
            ..
        }
    )
}

/// Whether `e` is `set counter = counter + 1;`.
fn steps_by_one(e: &Typed, counter: &str) -> bool {
    let TExprKind::Assign(target, value, _) = &e.kind else {
        return false;
    };
    let TExprKind::Call {
        callee: Callee::WrappingAdd,
        args,
        ..
    } = &value.kind
    else {
        return false;
    };
    let [read, one] = args.as_slice() else {
        return false;
    };
    target.kind == TExprKind::Ident(counter.to_string())
        && read.kind == TExprKind::Ident(counter.to_string())
        && one.kind == TExprKind::Int(1)
}
