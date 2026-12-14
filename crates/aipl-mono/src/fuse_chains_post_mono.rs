//! The element-level pairs of [`crate::fuse_pinned`]'s chain table, over the monomorphized program.
//!
//! A pair such as `len(to_str(x))` is fused to one call before monomorphization when the two are
//! written next to each other. Merging loops (`LOOP_FUSION.md`) puts the two next to each other
//! where they were not: the `map` that renders each element and the `map` that measures it become
//! one loop whose body, once the sinker has moved the rendered string to where it is read, is that
//! very pair. This applies the table to them there.

use std::collections::HashSet;

use aipl_syntax::ast::Callee;
use aipl_syntax::typed::TExprKind;

use crate::passes::Scope;
use crate::sink::{reaches_blocked_typed, undeferrable_fns_post_mono};
use crate::typed_util::{each_child_mut, Typed};
use crate::MonoProgram;

/// Fuse each call whose receiver is a call it forms a row of the chain table with, in the
/// functions `scope` covers.
pub fn fuse_chains_post_mono(
    program: &MonoProgram,
    builtin_effects: &HashSet<String>,
    scope: &Scope,
) -> MonoProgram {
    let blocked = undeferrable_fns_post_mono(program, builtin_effects);
    crate::typed_util::map_bodies(
        program,
        |name| scope.covers(name),
        |_, body| {
            let mut elements = HashSet::new();
            loop_variables(body, &mut elements);
            let mut reads = HashSet::new();
            read_once(body, &mut reads);
            fuse(body, &blocked, &elements, &reads)
        },
    )
}

fn fuse(
    e: &mut Typed,
    blocked: &HashSet<String>,
    elements: &HashSet<String>,
    reads: &HashSet<String>,
) {
    each_child_mut(e, &mut |child| fuse(child, blocked, elements, reads));
    drop_alias(e, elements, reads);
    forward_projection(e);
    into_its_use(e, blocked);
    fuse_pair(e, blocked);
}

/// Whether `e` calls the local function value `name`: such a call names it as its callee, which a
/// substitution of one expression for another's reads does not reach.
fn calls_local(e: &Typed, name: &str) -> bool {
    matches!(&e.kind, TExprKind::Call { callee, .. } if callee.name() == name)
        || crate::typed_util::any_child(e, |c| calls_local(c, name))
}

/// `let a = q; body` with `a` renamed to `q` in `body`, for a `q` a loop binds to each element or that nothing else reads:
/// what inlining a call leaves for its argument, which would otherwise stand between a call and
/// the call that reads its result. Any other `q` keeps the alias, since dropping it changes who
/// owns the value and can turn a move into a copy. Not when `body` assigns `q`, since `a` would
/// then no longer be what `q` was.
fn drop_alias(e: &mut Typed, elements: &HashSet<String>, reads: &HashSet<String>) {
    fn rename(e: &mut Typed, from: &str, to: &str) {
        if let TExprKind::Ident(n) = &mut e.kind {
            if n == from {
                *n = to.to_string();
            }
        }
        each_child_mut(e, &mut |c| rename(c, from, to));
    }
    let TExprKind::Let(alias, value, body, false) = &mut e.kind else {
        return;
    };
    let TExprKind::Ident(original) = &value.kind else {
        return;
    };
    // Only for the sake of a fusion, or of a field read that can then be chained: any other alias
    // is left as it is.
    let used_by_a_chain = matches!(&body.kind, TExprKind::Call { callee, .. } if crate::fuse_pinned::in_chain_table(callee));
    let projected = matches!(&body.kind, TExprKind::Field(object, _) if object.kind == TExprKind::Ident(alias.clone()));
    if !used_by_a_chain && !projected {
        return;
    }
    if (!elements.contains(original.as_str()) && !reads.contains(original.as_str()))
        || calls_local(body, alias)
    {
        return;
    }
    let mut assigned = HashSet::new();
    crate::typed_util::assigned_names(body, &mut assigned);
    if assigned.contains(original.as_str()) {
        return;
    }
    let original = original.clone();
    rename(body, alias, &original);
    let body = std::mem::replace(
        &mut **body,
        Typed::new(TExprKind::Unit, aipl_syntax::ast::ConcreteType::Unit, 0..0),
    );
    *e = body;
}

/// `let n = a.f; .. n ..` as `.. a.f ..` when `n` is read once and `a` is not assigned meanwhile: a
/// field read bound to a name makes a copy of the field that owns what it holds, where the read in
/// place only looks (and a function that only inspects its argument is passed it without a
/// retain).
fn forward_projection(e: &mut Typed) {
    fn root_of(e: &Typed) -> Option<&str> {
        match &e.kind {
            TExprKind::Ident(n) => Some(n),
            TExprKind::Field(object, _) => root_of(object),
            _ => None,
        }
    }
    fn substitute(e: &mut Typed, name: &str, value: &Typed) {
        if matches!(&e.kind, TExprKind::Ident(n) if n == name) {
            *e = value.clone();
            return;
        }
        each_child_mut(e, &mut |c| substitute(c, name, value));
    }
    let TExprKind::Let(name, value, body, false) = &e.kind else {
        return;
    };
    if !matches!(&value.kind, TExprKind::Field(..))
        || mentions(body, name) != 1
        || calls_local(body, name)
    {
        return;
    }
    let Some(root) = root_of(value) else {
        return;
    };
    let mut assigned = HashSet::new();
    crate::typed_util::assigned_names(body, &mut assigned);
    if assigned.contains(root) {
        return;
    }
    let (name, value) = (name.clone(), (**value).clone());
    let mut body = (**body).clone();
    substitute(&mut body, &name, &value);
    *e = body;
}

/// `let n = inner(..); .. outer(n, ..) ..` as `.. into(.., ..) ..` when `inner` and `outer` are a
/// row of the chain table and nothing else reads `n`: the binding is where the sinker left the
/// call, which it does not move into the argument of another call.
fn into_its_use(e: &mut Typed, blocked: &HashSet<String>) {
    let TExprKind::Let(name, value, body, false) = &e.kind else {
        return;
    };
    let TExprKind::Call { callee: inner, .. } = &value.kind else {
        return;
    };
    if !crate::sink::can_defer_typed(value, blocked)
        || mentions(body, name) != 1
        || calls_local(body, name)
        || walks(body)
    {
        return;
    }
    // What the call reads must be what it read where it was bound.
    let mut assigned = HashSet::new();
    crate::typed_util::assigned_names(body, &mut assigned);
    if assigned
        .iter()
        .any(|n| crate::typed_util::mentions_free(value, n))
    {
        return;
    }
    let (name, value, inner) = (name.clone(), (**value).clone(), inner.clone());
    let mut body = (**body).clone();
    if replace_use(&mut body, &name, &inner, &value) {
        *e = body;
    }
}

fn mentions(e: &Typed, name: &str) -> usize {
    let here = usize::from(matches!(&e.kind, TExprKind::Ident(n) if n == name));
    let mut below = 0;
    let _ = crate::typed_util::any_child(e, |c| {
        below += mentions(c, name);
        false
    });
    here + below
}

fn walks(e: &Typed) -> bool {
    matches!(e.kind, TExprKind::For(..) | TExprKind::While(..))
        || crate::typed_util::any_child(e, walks)
}

/// Replace the call that reads `name` first, when it forms a chain row with `inner`, by the
/// fused call over `value`'s arguments.
fn replace_use(e: &mut Typed, name: &str, inner: &Callee, value: &Typed) -> bool {
    if let TExprKind::Call {
        callee: outer,
        args,
        method_style,
        ..
    } = &e.kind
    {
        if matches!(args.first().map(|a| &a.kind), Some(TExprKind::Ident(n)) if n == name) {
            let Some(into) = crate::fuse_pinned::chain_row(inner, outer) else {
                return false;
            };
            let TExprKind::Call {
                type_args,
                args: inner_args,
                ..
            } = &value.kind
            else {
                return false;
            };
            let mut fused = inner_args.clone();
            fused.extend(args[1..].iter().cloned());
            let kind = TExprKind::Call {
                callee: into.clone(),
                type_args: type_args.clone(),
                args: fused,
                method_style: *method_style,
            };
            *e = aipl_syntax::typed::TExpr::rebuilt(kind, e.ty.clone(), e);
            return true;
        }
    }
    let mut done = false;
    each_child_mut(e, &mut |c| {
        if !done {
            done = replace_use(c, name, inner, value);
        }
    });
    done
}

/// A call whose receiver is the call it forms a row of the chain table with.
fn fuse_pair(e: &mut Typed, blocked: &HashSet<String>) {
    let TExprKind::Call {
        callee: outer,
        args,
        method_style,
        ..
    } = &e.kind
    else {
        return;
    };
    let Some((receiver, rest)) = args.split_first() else {
        return;
    };
    let TExprKind::Call {
        callee: inner,
        type_args,
        args: inner_args,
        ..
    } = &receiver.kind
    else {
        return;
    };
    let Some(into) = crate::fuse_pinned::chain_row(inner, outer) else {
        return;
    };
    if reaches_blocked_typed(e, blocked) {
        return;
    }
    let mut fused = inner_args.clone();
    fused.extend(rest.iter().cloned());
    let kind = TExprKind::Call {
        callee: into.clone(),
        type_args: type_args.clone(),
        args: fused,
        method_style: *method_style,
    };
    *e = aipl_syntax::typed::TExpr::rebuilt(kind, e.ty.clone(), e);
}

/// Every name a `for` in `e` binds to its element.
fn loop_variables(e: &Typed, found: &mut HashSet<String>) {
    if let TExprKind::For(element, ..) = &e.kind {
        found.insert(element.clone());
    }
    let _ = crate::typed_util::any_child(e, |c| {
        loop_variables(c, found);
        false
    });
}

/// Every name `e` reads exactly once.
fn read_once(e: &Typed, found: &mut HashSet<String>) {
    fn count(e: &Typed, seen: &mut std::collections::HashMap<String, usize>) {
        if let TExprKind::Ident(n) = &e.kind {
            *seen.entry(n.clone()).or_default() += 1;
        }
        let _ = crate::typed_util::any_child(e, |c| {
            count(c, seen);
            false
        });
    }
    let mut seen = std::collections::HashMap::new();
    count(e, &mut seen);
    found.extend(seen.into_iter().filter(|(_, n)| *n == 1).map(|(n, _)| n));
}
