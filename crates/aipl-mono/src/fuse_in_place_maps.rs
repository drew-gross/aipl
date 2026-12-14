//! Two in-place `map`s over one fresh array, as one in-place `map`.
//!
//! `xs.map(f).map(g)` over an array nothing else holds is two calls of synthesized functions that
//! each overwrite the slots of the buffer they are given (`lower_map`'s in-place form). Run one
//! after the other they walk the buffer twice. The function that does both in one walk writes
//! `g(f(x))` into each slot: it is the first function with the second's step applied to what it
//! writes, so no loop is merged and no array is built. Nothing is inlined either: the
//! intrinsics the in-place form is made of (`MapResult` takes its type from the function it
//! ends) have to stay in a function of their own.

use std::collections::HashMap;
use std::sync::Arc;

use aipl_syntax::ast::Callee;
use aipl_syntax::typed::TExprKind;

use crate::typed_util::{each_child_mut, Typed};
use crate::{ConcreteFn, MonoProgram};

/// Replace each call of an in-place `map` instance on the result of another by a call of one
/// instance that does both, and drop the instances nothing calls any more (except `entries`).
pub fn fuse_in_place_maps_post_mono(
    program: &MonoProgram,
    entries: &std::collections::HashSet<String>,
) -> MonoProgram {
    let mut program = program.clone();
    let in_place: HashMap<String, ConcreteFn> = program
        .fns
        .iter()
        .filter(|f| applied_of(&f.body).is_some() || filter_sites(&mut (*f.body).clone()).is_some())
        .map(|f| (f.name.clone(), f.clone()))
        .collect();
    if in_place.len() < 2 {
        return program;
    }
    let mut made: Vec<ConcreteFn> = Vec::new();
    let mut count = 0usize;
    for f in &mut program.fns {
        let mut body = (*f.body).clone();
        if fuse(&mut body, &in_place, &mut made, &mut count) {
            f.body = Arc::new(body);
        }
    }
    if made.is_empty() {
        return program;
    }
    let made_names: Vec<String> = made.iter().map(|m| m.name.clone()).collect();
    program.fns.extend(made);
    let counts = crate::use_counts_mono(&program)
        .into_iter()
        .map(|(name, n)| (name.to_string(), n))
        .collect::<HashMap<_, _>>();
    let mut composed_from: std::collections::HashSet<String> = in_place.keys().cloned().collect();
    composed_from.extend(made_names);
    program.fns.retain(|g| {
        !composed_from.contains(&g.name) || entries.contains(&g.name) || counts[&g.name] > 0
    });
    program
}

/// The expression an in-place `map` writes into each slot, over `$e`, when `body` is exactly the
/// body `lower_map` writes for one.
fn applied_of(body: &Typed) -> Option<&Typed> {
    applied_and_element(body).map(|(applied, _)| applied)
}

/// [`applied_of`], with the name the walk gives each element.
fn applied_and_element(body: &Typed) -> Option<(&Typed, &str)> {
    let TExprKind::Let(_, writable, rest, true) = &body.kind else {
        return None;
    };
    let TExprKind::Call {
        callee: Callee::ArrWritable,
        ..
    } = &writable.kind
    else {
        return None;
    };
    let TExprKind::Let(_, _, rest, true) = &rest.kind else {
        return None;
    };
    let TExprKind::Seq(walk, _) = &rest.kind else {
        return None;
    };
    let TExprKind::For(element, None, _, step) = &walk.kind else {
        return None;
    };
    let TExprKind::Seq(set, _) = &step.kind else {
        return None;
    };
    let TExprKind::Call {
        callee: Callee::MapSet,
        args,
        ..
    } = &set.kind
    else {
        return None;
    };
    Some((args.get(2)?, element))
}

/// [`applied_of`], to change.
fn applied_mut(body: &mut Typed) -> Option<&mut Typed> {
    let TExprKind::Let(_, _, rest, _) = &mut body.kind else {
        return None;
    };
    let TExprKind::Let(_, _, rest, _) = &mut rest.kind else {
        return None;
    };
    let TExprKind::Seq(walk, _) = &mut rest.kind else {
        return None;
    };
    let TExprKind::For(_, _, _, step) = &mut walk.kind else {
        return None;
    };
    let TExprKind::Seq(set, _) = &mut step.kind else {
        return None;
    };
    let TExprKind::Call { args, .. } = &mut set.kind else {
        return None;
    };
    args.get_mut(2)
}

/// The `MapResult` that ends an in-place `map`'s body, to change.
fn finished_mut(body: &mut Typed) -> Option<&mut Typed> {
    let TExprKind::Let(_, _, rest, _) = &mut body.kind else {
        return None;
    };
    let TExprKind::Let(_, _, rest, _) = &mut rest.kind else {
        return None;
    };
    let TExprKind::Seq(_, finished) = &mut rest.kind else {
        return None;
    };
    Some(finished)
}

fn rename(e: &mut Typed, names: &HashMap<String, String>) {
    if let TExprKind::Ident(n) = &mut e.kind {
        if let Some(to) = names.get(n.as_str()) {
            *n = to.clone();
        }
    }
    each_child_mut(e, &mut |c| rename(c, names));
}

/// Whether anything under `e` was fused.
fn fuse(
    e: &mut Typed,
    in_place: &HashMap<String, ConcreteFn>,
    made: &mut Vec<ConcreteFn>,
    count: &mut usize,
) -> bool {
    let mut changed = false;
    each_child_mut(e, &mut |c| changed |= fuse(c, in_place, made, count));
    let TExprKind::Call {
        callee: outer,
        args,
        ..
    } = &e.kind
    else {
        return changed;
    };
    let Some(second) = in_place
        .get(outer.name())
        .or_else(|| made.iter().find(|m| m.name == outer.name()).map(|m| m))
    else {
        return changed;
    };
    let Some(TExprKind::Call {
        callee: inner,
        args: inner_args,
        ..
    }) = args.first().map(|a| &a.kind)
    else {
        return changed;
    };
    let Some(first) = made
        .iter()
        .find(|m| m.name == inner.name())
        .or_else(|| in_place.get(inner.name()))
    else {
        return changed;
    };
    if first.params.iter().any(|p| p.mutable) || second.params.iter().any(|p| p.mutable) {
        return changed;
    }
    *count += 1;
    let suffix = format!("$c{count}");
    // The second reads nothing of the first but what it wrote.
    let fused = match applied_of(&first.body) {
        Some(_) => map_then_map(first, second, &suffix),
        None => filter_then_map(first, second, &suffix),
    };
    let Some(fused) = fused else {
        *count -= 1;
        return changed;
    };
    let name = fused.name.clone();
    // The call: what the first was called with, then what the second's step captures.
    let mut call_args = inner_args.clone();
    call_args.extend(args.iter().skip(1).cloned());
    let kind = TExprKind::Call {
        callee: Callee::resolve(name),
        type_args: Vec::new(),
        args: call_args,
        method_style: false,
    };
    *e = crate::typed_util::Typed::rebuilt(kind, e.ty.clone(), e);
    made.push(fused);
    true
}

/// The second function's own names, moved out of the first's way: its element is what the first
/// wrote, and its other parameters are the values its step captures. Returns the parameters of
/// the function that does both and the second's step under its new names.
fn second_step(
    first: &ConcreteFn,
    second: &ConcreteFn,
    element: &str,
    suffix: &str,
) -> Option<(Vec<crate::ConcreteParam>, Typed)> {
    let (applied, second_element) = applied_and_element(&second.body)?;
    let mut renames: HashMap<String, String> = HashMap::new();
    renames.insert(second_element.to_string(), element.to_string());
    let mut params = first.params.clone();
    for p in second.params.iter().skip(1) {
        let renamed = format!("{}{suffix}", p.name);
        renames.insert(p.name.clone(), renamed.clone());
        let mut moved = p.clone();
        moved.name = renamed;
        params.push(moved);
    }
    let mut step = applied.clone();
    rename(&mut step, &renames);
    Some((params, step))
}

fn with_effects_of(mut fused: ConcreteFn, second: &ConcreteFn) -> ConcreteFn {
    for effect in &second.effects {
        if !fused.effects.contains(effect) {
            fused.effects.push(effect.clone());
        }
    }
    fused
}

/// An in-place `map` then another: the first's slot write, with the second's step applied to what
/// it writes.
fn map_then_map(first: &ConcreteFn, second: &ConcreteFn, suffix: &str) -> Option<ConcreteFn> {
    let (params, step) = second_step(first, second, &format!("$e{suffix}"), suffix)?;
    let applied_first = applied_of(&first.body)?;
    let middle = format!("$middle{suffix}");
    let result_ty = second.return_ty.clone();
    let step_ty = step.ty.clone();
    let span = applied_first.span.clone();
    let element_ty = match &second.params[0].ty {
        aipl_syntax::ast::ConcreteType::Array(inner) => (**inner).clone(),
        _ => return None,
    };
    let mut body = (*first.body).clone();
    if let Some(finished) = finished_mut(&mut body) {
        finished.ty = result_ty.clone().unwrap_or(finished.ty.clone());
    }
    let slot = applied_mut(&mut body)?;
    let inner_step = slot.clone();
    let bind_element = typed(
        TExprKind::Let(
            format!("$e{suffix}"),
            Box::new(typed(
                TExprKind::Ident(middle.clone()),
                element_ty,
                span.clone(),
            )),
            Box::new(step),
            false,
        ),
        step_ty.clone(),
        span.clone(),
    );
    *slot = typed(
        TExprKind::Let(middle, Box::new(inner_step), Box::new(bind_element), false),
        step_ty,
        span,
    );
    Some(with_effects_of(
        ConcreteFn {
            name: format!("{}{suffix}", first.name),
            visibility: first.visibility.clone(),
            params,
            effects: first.effects.clone(),
            effects_by_type: first.effects_by_type,
            return_ty: result_ty,
            body: Arc::new(body),
        },
        second,
    ))
}

/// The pieces of an in-place `filter`'s body: the call that keeps an element, the array it ends
/// with, and the name the walk gives each element.
fn filter_sites(body: &mut Typed) -> Option<(&mut Typed, &mut Typed, String)> {
    let TExprKind::Let(_, _, rest, _) = &mut body.kind else {
        return None;
    };
    let TExprKind::Let(_, _, rest, _) = &mut rest.kind else {
        return None;
    };
    let TExprKind::Seq(each, after) = &mut rest.kind else {
        return None;
    };
    let TExprKind::For(element, None, _, step) = &mut each.kind else {
        return None;
    };
    let element = element.clone();
    let TExprKind::If(_, kept, _) = &mut step.kind else {
        return None;
    };
    let TExprKind::Seq(keep, _) = &mut kept.kind else {
        return None;
    };
    if !matches!(
        &keep.kind,
        TExprKind::Call {
            callee: Callee::FilterKeep,
            ..
        }
    ) {
        return None;
    }
    let TExprKind::Seq(_, last) = &mut after.kind else {
        return None;
    };
    Some((keep, last, element))
}

/// An in-place `filter` then an in-place `map`: the compaction of the first, writing the second's
/// step of each kept element into its slot, which is what an in-place `filter_map` is.
fn filter_then_map(first: &ConcreteFn, second: &ConcreteFn, suffix: &str) -> Option<ConcreteFn> {
    let mut body = (*first.body).clone();
    let (keep, last, element) = filter_sites(&mut body)?;
    let (params, step) = second_step(first, second, &element, suffix)?;
    let result_ty = second.return_ty.clone()?;
    let TExprKind::Call { callee, args, .. } = &mut keep.kind else {
        return None;
    };
    *callee = Callee::MapSet;
    let [array, position, old] = args.as_slice() else {
        return None;
    };
    let args_now = vec![array.clone(), position.clone(), step, old.clone()];
    *args = args_now;
    let span = last.span.clone();
    let array = last.clone();
    *last = typed(
        TExprKind::Call {
            callee: Callee::MapResult,
            type_args: Vec::new(),
            args: vec![array],
            method_style: false,
        },
        result_ty.clone(),
        span,
    );
    Some(with_effects_of(
        ConcreteFn {
            name: format!("{}{suffix}", first.name),
            visibility: first.visibility.clone(),
            params,
            effects: first.effects.clone(),
            effects_by_type: first.effects_by_type,
            return_ty: Some(result_ty),
            body: Arc::new(body),
        },
        second,
    ))
}

fn typed(
    kind: TExprKind<aipl_syntax::ast::ConcreteType>,
    ty: aipl_syntax::ast::ConcreteType,
    span: std::ops::Range<usize>,
) -> Typed {
    let mut node = Typed::new(kind, ty, span);
    node.derived = true;
    node
}
