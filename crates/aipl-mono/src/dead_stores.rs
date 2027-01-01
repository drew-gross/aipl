//! Dead stores: a collection that is only ever added to is never built.
//!
//! A `mut` array that a body grows with `set xs.push(..)` and never reads back holds nothing
//! anyone sees, so the binding and every push to it go:
//!
//! ```text
//! mut kept = [];  mut dropped = [];           mut kept = [];
//! for (let x : xs) {                          for (let x : xs) {
//!     match (x) {                  →              match (x) {
//!         A(a) => set kept.push(a),                   A(a) => set kept.push(a),
//!         _ => set dropped.push(x),                   _ => (),
//!     }                                           }
//! }                                           }
//! kept
//! ```
//!
//! What leaves such a binding unread is usually an inlined function that built two results
//! (`partition_arms`) and a caller that wanted one: once the caller has picked its half out of
//! the pair, the other half is a collection only written to.
//!
//! # What makes this safe
//!
//! Every mention of the binding in its scope is the target and receiver of a self-push, so
//! nothing reads it, passes it on, returns it, or captures it. Dropping a push then drops its
//! value, which is evaluated for nothing, so the value has to be one whose evaluation nobody can
//! observe: the same test the sinking pass uses to defer one ([`crate::sink::can_defer_typed`]),
//! no effects, no `assert` reachable and no control flow of its own. So is the binding's own
//! initial value. Functions are total, so what passes cannot fail.
//!
//! A `for` that this leaves with an empty body goes too, when its iterable is as unobservable.

use std::collections::HashSet;

use aipl_syntax::ast::{Callee, ConcreteType};
use aipl_syntax::typed::TExprKind;
use aipl_syntax::Span;

use crate::passes::Scope;
use crate::sink::{can_defer_typed, undeferrable_fns_post_mono};
use crate::typed_util::{collect_body_binders, each_child_mut, mentions_free, uses_of, Typed};
use crate::MonoProgram;

/// [`eliminate_dead_stores`] over a monomorphized program. `builtin_effects` is what the sinking
/// pass takes: the effect declarations under their pre-mono names.
pub fn eliminate_dead_stores_post_mono(
    program: &MonoProgram,
    builtin_effects: &HashSet<String>,
    scope: &Scope,
) -> MonoProgram {
    let blocked = undeferrable_fns_post_mono(program, builtin_effects);
    crate::typed_util::map_bodies(
        program,
        |name| scope.covers(name),
        |_, body| eliminate_dead_stores(body, &blocked),
    )
}

/// Drop every binding in `e` that is only added to, innermost first, and the pushes to it.
fn eliminate_dead_stores(e: &mut Typed, blocked: &HashSet<String>) {
    each_child_mut(e, &mut |child| eliminate_dead_stores(child, blocked));
    let TExprKind::Let(name, init, body, true) = &e.kind else {
        return;
    };
    if !only_added_to(name, body, blocked) || !can_defer_typed(init, blocked) {
        return;
    }
    let name = name.clone();
    let TExprKind::Let(_, _, mut body, _) = std::mem::replace(&mut e.kind, TExprKind::Unit) else {
        unreachable!("checked above")
    };
    drop_pushes(&mut body, &name, blocked);
    *e = *body;
}

/// A `()` standing where a node with `span` stood.
fn unit(span: &Span) -> Typed {
    Typed::new(TExprKind::Unit, ConcreteType::Unit, span.clone())
}

/// Whether every mention of `name` in `body` is a self-push of a value that can be dropped.
fn only_added_to(name: &str, body: &Typed, blocked: &HashSet<String>) -> bool {
    // A push's target is a place being written, which a walk of the expressions does not visit;
    // its receiver is the one read of the binding that a push makes, and it is the one write
    // to it. Any other read, or any other write, is a use.
    let mut pushes = 0;
    let mut rebound = false;
    collect_body_binders(body, &mut |binder| rebound |= binder == name);
    if rebound {
        return false;
    }
    if !count_pushes(name, body, blocked, &mut pushes) {
        return false;
    }
    uses_of(body, name).count == pushes && writes_to(name, body) == pushes
}

/// Count the self-pushes of `name` in `e`, and say whether each pushes a value that can be
/// dropped.
fn count_pushes(name: &str, e: &Typed, blocked: &HashSet<String>, pushes: &mut usize) -> bool {
    if let Some(pushed) = self_push(name, e) {
        *pushes += 1;
        return !mentions_free(pushed, name) && can_defer_typed(pushed, blocked);
    }
    let mut all = true;
    crate::typed_util::each_child(e, &mut |child| {
        all &= count_pushes(name, child, blocked, pushes);
    });
    all
}

/// The value `e` pushes onto `name`, when `e` is `set name = name.push(value)`.
fn self_push<'a>(name: &str, e: &'a Typed) -> Option<&'a Typed> {
    let TExprKind::Assign(target, value, _) = &e.kind else {
        return None;
    };
    if target.kind != TExprKind::Ident(name.into()) {
        return None;
    }
    let TExprKind::Call {
        callee: Callee::Push,
        args,
        ..
    } = &value.kind
    else {
        return None;
    };
    match args.as_slice() {
        [receiver, pushed] if receiver.kind == TExprKind::Ident(name.into()) => Some(pushed),
        _ => None,
    }
}

/// `e` without its pushes to `name`, and without what they leave empty.
fn drop_pushes(e: &mut Typed, name: &str, blocked: &HashSet<String>) {
    if self_push(name, e).is_some() {
        *e = unit(&e.span);
        return;
    }
    each_child_mut(e, &mut |child| drop_pushes(child, name, blocked));
    if matches!(&e.kind, TExprKind::Seq(first, _) if first.kind == TExprKind::Unit) {
        let TExprKind::Seq(_, rest) = std::mem::replace(&mut e.kind, TExprKind::Unit) else {
            unreachable!("checked above")
        };
        *e = *rest;
    } else if matches!(&e.kind, TExprKind::For(_, _, iterable, body)
        if body.kind == TExprKind::Unit && can_defer_typed(iterable, blocked))
    {
        *e = unit(&e.span);
    }
}

/// How many assignments in `e` write to `name`, whatever they assign: `set name = ..`,
/// `set name.f = ..` and `set name[i] = ..` each do.
fn writes_to(name: &str, e: &Typed) -> usize {
    fn root<'a>(e: &'a Typed) -> Option<&'a str> {
        match &e.kind {
            TExprKind::Ident(n) => Some(n),
            TExprKind::Field(x, _) | TExprKind::Index(x, _) => root(x),
            _ => None,
        }
    }
    let here = match &e.kind {
        TExprKind::Assign(target, ..) => usize::from(root(target) == Some(name)),
        _ => 0,
    };
    let mut total = here;
    crate::typed_util::each_child(e, &mut |child| total += writes_to(name, child));
    total
}
