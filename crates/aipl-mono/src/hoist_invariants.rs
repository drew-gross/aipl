//! Loop-invariant code motion: compute a call once, ahead of the loop that repeats it.
//!
//! A call inside a loop whose arguments the loop never changes returns the same value on every
//! iteration, so the loop can read it from a binding made before the first one:
//!
//! ```text
//! for (let x : xs) { g(x, f(a)) }      →      let h = f(a); for (let x : xs) { g(x, h) }
//! ```
//!
//! Loop fusion is what makes this common. A lambda's body is its own function until inlining puts
//! it inside the loop that calls it, and an argument written once in the source (`xs$f(costly)`)
//! is then evaluated once per element.
//!
//! # What makes this safe
//!
//! The value is computed once, before the loop, even when the loop would have run zero times or
//! reached the expression only on some iterations. So it has to be one whose evaluation nobody can
//! observe: no effects (the signature says so), no `assert` anywhere in its call graph
//! ([`crate::sink::reaches_blocked_typed`], which the sinking pass asks the same question with),
//! and nothing that leaves or writes beyond itself. It may hold loops and assign to what it binds
//! itself, which is what an inlined function body looks like, but a `?` or `return` would leave the
//! function from the wrong place, a `break` must find its block inside the expression, and a `set`
//! of a binding declared outside would be a write the loop could see. Every other operation is
//! total, so what passes cannot fail.
//!
//! An expression is invariant when none of the names it mentions is one the loop changes: a
//! binding the loop assigns (`set x = ..`, `set x.f = ..` and `set xs.push(..)` all assign `x` or
//! `xs`), or a name the loop binds itself (its variable, a `let` or a pattern inside it, a lambda's
//! parameter).
//!
//! # Which expressions
//!
//! Only ones that hold a loop or call a function that has a body in the program, not primitive
//! operations: a hoisted value stays alive across the loop, and reading it each iteration costs a
//! retain, which a comparison or an addition would never win back. A call is often already inlined
//! by the time this runs, and then what is left to hoist is the loop it contained.
//!
//! Only expressions that run on every iteration are candidates. One under an `if` or `match` arm,
//! or in a nested loop's body, is left where it is, so a loop whose expensive branch is rarely
//! taken does not start paying for it on every entry. The condition of a branch, the scrutinee of a
//! `match`, and a nested loop's iterable are on the path, and an inner loop's own hoisting has
//! already moved its invariants to just ahead of it, which puts them on the outer loop's path.

use std::collections::{HashMap, HashSet};

use aipl_syntax::typed::TExprKind;

use crate::passes::Scope;
use crate::sink::{reaches_blocked_typed, undeferrable_fns_post_mono};
use crate::typed_util::{
    any_child, assigned_names, collect_body_binders, each_child, each_child_mut, mentions_free,
    Typed,
};
use crate::MonoProgram;
use aipl_syntax::Names;

/// [`hoist_invariants`] over a monomorphized program. `builtin_effects` is what the sinking pass
/// takes: the effect declarations under their pre-mono names.
pub fn hoist_invariants_post_mono(
    program: &MonoProgram,
    builtin_effects: &HashSet<String>,
    scope: &Scope,
) -> MonoProgram {
    let facts = Facts {
        known: program.fns.iter().map(|f| f.name.clone()).collect(),
        blocked: undeferrable_fns_post_mono(program, builtin_effects),
    };
    crate::typed_util::map_bodies_named(
        program,
        |name| scope.covers(name),
        |_, body, names| hoist_invariants(body, &facts, names),
    )
}

struct Facts {
    /// The functions with a body in the program.
    known: HashSet<String>,
    /// The functions that cannot be called ahead of where they are written.
    blocked: HashSet<String>,
}

/// Move the invariant calls of every loop in `e` to just ahead of it, innermost loops first.
fn hoist_invariants(e: &mut Typed, facts: &Facts, names: &mut Names) {
    each_child_mut(e, &mut |child| hoist_invariants(child, facts, names));
    if !matches!(e.kind, TExprKind::For(..) | TExprKind::While(..))
        || !worth_a_binding(e, &facts.known)
    {
        return;
    }
    let mut changed = HashSet::new();
    assigned_names(e, &mut changed);
    let mut binder_counts: HashMap<String, usize> = HashMap::new();
    collect_body_binders(e, &mut |name| {
        changed.insert(name.to_string());
        *binder_counts.entry(name.to_string()).or_default() += 1;
    });
    let original = e.clone();
    let mut hoisted: Vec<Hoisted> = Vec::new();
    let mut hoister = Hoister {
        facts,
        changed,
        binder_counts,
        names,
        hoisted: &mut hoisted,
        original: &original,
    };
    match &mut e.kind {
        // The iterable runs once, ahead of the loop already; only the body repeats.
        TExprKind::For(_, _, _, body) => hoister.on_path(body),
        TExprKind::While(condition, body) => {
            hoister.on_path(condition);
            hoister.on_path(body);
        }
        _ => unreachable!("checked above"),
    }
    // A loop that hands back nothing worth keeping stays as it was: the bindings that were only
    // moved to make a later one possible would be moved for nothing.
    if !hoisted.iter().any(|h| h.worth) {
        *e = original;
        return;
    }
    // The first one hoisted is bound outermost, so it is computed first.
    let (ty, span, derived) = (e.ty.clone(), e.span.clone(), e.derived);
    while let Some(Hoisted {
        name,
        value,
        annotation,
        ..
    }) = hoisted.pop()
    {
        let looped = std::mem::replace(e, Typed::new(TExprKind::Unit, ty.clone(), span.clone()));
        *e = Typed::new(
            TExprKind::Let(name, Box::new(value), Box::new(looped), false),
            ty.clone(),
            span.clone(),
        );
        e.derived = derived;
        e.annotation = annotation;
    }
}

/// A binding made ahead of a loop.
struct Hoisted {
    name: String,
    value: Typed,
    /// Whether the value holds a loop or a call, as opposed to being moved so that one can follow.
    worth: bool,
    /// The type the binding was written with, which a literal's type is fitted to.
    annotation: Option<aipl_syntax::ast::ConcreteType>,
}

struct Hoister<'a> {
    facts: &'a Facts,
    /// What the loop changes: an expression mentioning any of these is not invariant. A `let` the
    /// loop makes starts here and leaves once it is hoisted.
    changed: HashSet<String>,
    /// How many times the loop binds each name, so that a name bound twice is never taken for one.
    binder_counts: HashMap<String, usize>,
    names: &'a mut Names,
    hoisted: &'a mut Vec<Hoisted>,
    /// The loop as it was written, to tell a name it binds from one it reads from outside.
    original: &'a Typed,
}

impl Hoister<'_> {
    /// Whether `e` can be computed ahead of the loop and read from there: it changes nothing and
    /// nothing changes it.
    fn movable(&self, e: &Typed) -> bool {
        !reaches_blocked_typed(e, &self.facts.blocked)
            && stays_within(e)
            && self.changed.iter().all(|name| !mentions_free(e, name))
    }

    /// Hoist what runs on every iteration and does not change, replacing each expression with a
    /// read of the binding that will hold it.
    fn on_path(&mut self, e: &mut Typed) {
        if let TExprKind::Let(name, value, _, false) = &e.kind {
            // Bound once in the loop, and read nowhere in it from outside: moving the binding
            // out must not put a same-named variable of the surrounding code in its scope.
            if self.binder_counts.get(name) == Some(&1)
                && !mentions_free(self.original, name)
                && self.movable(value)
            {
                let annotation = e.annotation.clone();
                let TExprKind::Let(name, value, body, _) =
                    std::mem::replace(&mut e.kind, TExprKind::Unit)
                else {
                    unreachable!("matched above")
                };
                self.changed.remove(&name);
                let worth = worth_a_binding(&value, &self.facts.known);
                self.hoisted.push(Hoisted {
                    name,
                    value: *value,
                    worth,
                    annotation,
                });
                *e = *body;
                return self.on_path(e);
            }
        }
        if worth_a_binding(e, &self.facts.known) && self.movable(e) {
            let name = self.names.temp("hoisted");
            let read = Typed::rebuilt(TExprKind::Ident(name.clone()), e.ty.clone(), e);
            let value = std::mem::replace(e, read);
            let annotation = Some(value.ty.clone());
            self.hoisted.push(Hoisted {
                name,
                value,
                worth: true,
                annotation,
            });
            return;
        }
        match &mut e.kind {
            // Only the part of a branch that always runs is on the path.
            TExprKind::If(condition, ..) => self.on_path(condition),
            TExprKind::Match(scrutinee, _) => self.on_path(scrutinee),
            TExprKind::IfLet(_, scrutinee, _) => self.on_path(scrutinee),
            TExprKind::For(_, _, iterable, _) => self.on_path(iterable),
            TExprKind::While(condition, _) => self.on_path(condition),
            // A closure's body runs when it is called, not where it is written.
            TExprKind::Lambda(..) | TExprKind::Shim(..) => {}
            _ => return each_child_mut(e, &mut |child| self.on_path(child)),
        }
    }
}

/// Whether `e` holds a loop or calls a function that has a body: work worth keeping instead of
/// repeating.
fn worth_a_binding(e: &Typed, known: &HashSet<String>) -> bool {
    match &e.kind {
        TExprKind::For(..) | TExprKind::While(..) => true,
        TExprKind::Call { callee, .. } if known.contains(callee.name()) => true,
        _ => any_child(e, |child| worth_a_binding(child, known)),
    }
}

/// Whether nothing in `e` leaves it or writes beyond it: no `?` or `return`, every `break` finds
/// a block inside `e`, and every `set` is of a binding `e` declares.
fn stays_within(e: &Typed) -> bool {
    fn exits(e: &Typed) -> bool {
        matches!(e.kind, TExprKind::Try(_) | TExprKind::Return(_)) || any_child(e, exits)
    }
    fn labels<'a>(e: &'a Typed, blocks: &mut HashSet<&'a str>, breaks: &mut HashSet<&'a str>) {
        match &e.kind {
            TExprKind::Block(label, _) => {
                blocks.insert(label);
            }
            TExprKind::Break(label, _) => {
                breaks.insert(label);
            }
            _ => {}
        }
        each_child(e, &mut |child| labels(child, blocks, breaks));
    }
    if exits(e) {
        return false;
    }
    let (mut blocks, mut breaks) = (HashSet::new(), HashSet::new());
    labels(e, &mut blocks, &mut breaks);
    if !breaks.is_subset(&blocks) {
        return false;
    }
    let mut written = HashSet::new();
    assigned_names(e, &mut written);
    if written.is_empty() {
        return true;
    }
    let mut declared = HashSet::new();
    collect_body_binders(e, &mut |name| {
        declared.insert(name.to_string());
    });
    written.is_subset(&declared)
}
