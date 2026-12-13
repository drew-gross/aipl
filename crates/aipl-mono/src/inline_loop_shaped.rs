//! Inlining the loops a pipeline is made of (`LOOP_FUSION.md`).
//!
//! A call to a function that is a loop over an array ([`crate::loop_shape`]) is replaced by its
//! body when it sits in a pipeline: the array it walks is the result of another such call, so the
//! two loops end up in one function, one after the other, where the pass that merges them can see
//! both. Size does not bound this, unlike [`crate::inline_small_post_mono`]: a loop inlined once
//! into the one pipeline that needs it costs the code it removes a call and an intermediate array
//! for.
//!
//! A call that stands alone, with nothing feeding it a loop and nothing it feeds, is left to the
//! other inliners.

use std::collections::{HashMap, HashSet};

use aipl_syntax::ast::ConcreteType;
use aipl_syntax::typed::TExprKind;
use aipl_syntax::Names;

use crate::loop_shape::{loop_shape, LoopParam};
use crate::typed_util::{each_child_mut, Typed};
use crate::{
    collect_binders_mono, inline_typed, is_inline_shape_typed, use_counts_mono, ConcreteFn,
    InlineParam, MonoProgram,
};

/// A function a pipeline may take a loop from: what [`inline_typed::build_inlined`] needs of it,
/// and which of its parameters is walked.
struct Loop {
    function: ConcreteFn,
    params: Vec<InlineParam>,
    walked: usize,
}

/// Inline every call to a loop-shaped function that is in a pipeline, and drop the functions
/// nothing names any more (except `entries`).
pub fn inline_loop_shaped_post_mono(
    program: &MonoProgram,
    entries: &HashSet<String>,
) -> MonoProgram {
    let mut program = program.clone();
    let loops = loops_of(&program);
    if loops.is_empty() {
        return program;
    }
    let mut inlined: HashSet<String> = HashSet::new();
    for g in &mut program.fns {
        let mut names = Names::of_typed(&g.body);
        for p in &g.params {
            names.reserve(&p.name);
        }
        let mut used = HashSet::new();
        let mut body = (*g.body).clone();
        rewrite(
            &mut body,
            false,
            &mut HashSet::new(),
            &loops,
            &g.name,
            &mut names,
            &mut used,
        );
        if !used.is_empty() {
            g.body = std::sync::Arc::new(body);
            inlined.extend(used);
        }
    }
    let counts = use_counts_mono(&program)
        .into_iter()
        .map(|(name, n)| (name.to_string(), n))
        .collect::<HashMap<_, _>>();
    program
        .fns
        .retain(|g| !inlined.contains(&g.name) || entries.contains(&g.name) || counts[&g.name] > 0);
    program
}

fn loops_of(program: &MonoProgram) -> HashMap<String, Loop> {
    let binders = collect_binders_mono(program);
    program
        .fns
        .iter()
        .filter(|f| {
            f.name != "main"
                && f.name != "__test_main"
                && !f.visibility.is_test_body()
                && !aipl_syntax::is_constant_initializer(&f.name)
                && !binders.contains(f.name.as_str())
                && !f.is_directly_recursive()
                && f.params.iter().all(|p| !p.mutable)
                && is_inline_shape_typed(
                    f.params
                        .iter()
                        .any(|p| matches!(p.ty, ConcreteType::Fn(_, _, _, _))),
                    &f.body,
                )
        })
        .filter_map(|f| {
            let params: Vec<LoopParam> = f
                .params
                .iter()
                .map(|p| LoopParam {
                    name: &p.name,
                    mutable: p.mutable,
                    is_array: matches!(p.ty, ConcreteType::Array(_)),
                })
                .collect();
            let walked = loop_shape(&params, &f.body)?.param;
            let inline_params = f
                .params
                .iter()
                .map(|p| InlineParam {
                    name: p.name.clone(),
                    ty: p.ty.widen(),
                    mutable: p.mutable,
                })
                .collect();
            Some((
                f.name.clone(),
                Loop {
                    function: f.clone(),
                    params: inline_params,
                    walked,
                },
            ))
        })
        .collect()
}

/// The loop `e` is a call to, when it is one of `loops`.
fn loop_call<'a>(e: &Typed, loops: &'a HashMap<String, Loop>) -> Option<&'a Loop> {
    let TExprKind::Call { callee, args, .. } = &e.kind else {
        return None;
    };
    let found = loops.get(callee.name())?;
    (args.len() == found.params.len()).then_some(found)
}

/// How often `e` mentions the local `name`.
fn mentions_of(e: &Typed, name: &str) -> usize {
    let here = usize::from(matches!(&e.kind, TExprKind::Ident(n) if n == name));
    let mut below = 0;
    let _ = crate::typed_util::any_child(e, |c| {
        below += mentions_of(c, name);
        false
    });
    here + below
}

/// Whether `e` holds a call to a loop that walks the local `name`, which nothing else mentions.
fn walked_once<'a>(e: &Typed, name: &str, loops: &'a HashMap<String, Loop>) -> bool {
    fn finds(e: &Typed, name: &str, loops: &HashMap<String, Loop>) -> bool {
        if let Some(found) = loop_call(e, loops) {
            if let TExprKind::Call { args, .. } = &e.kind {
                if matches!(&args[found.walked].kind, TExprKind::Ident(n) if n == name) {
                    return true;
                }
            }
        }
        crate::typed_util::any_child(e, |c| finds(c, name, loops))
    }
    mentions_of(e, name) == 1 && finds(e, name, loops)
}

/// Inline the loops in pipelines under `e`. `feeds` says `e` is the array another loop, itself
/// being inlined, walks; `fed` holds the locals bound to a loop's call that a loop below walks.
fn rewrite(
    e: &mut Typed,
    feeds: bool,
    fed: &mut HashSet<String>,
    loops: &HashMap<String, Loop>,
    within: &str,
    names: &mut Names,
    used: &mut HashSet<String>,
) {
    // A local bound to a loop's result that a loop below walks, and only walks.
    if let TExprKind::Let(name, value, body, false) = &mut e.kind {
        if loop_call(value, loops).is_some() && walked_once(body, name, loops) {
            rewrite(value, true, fed, loops, within, names, used);
            fed.insert(name.clone());
            rewrite(body, false, fed, loops, within, names, used);
            return;
        }
    }
    if let Some(found) = loop_call(e, loops) {
        let walked_by_a_loop = match &e.kind {
            TExprKind::Call { args, .. } => match &args[found.walked].kind {
                TExprKind::Ident(n) => fed.contains(n),
                _ => loop_call(&args[found.walked], loops).is_some(),
            },
            _ => false,
        };
        // Not into itself: its own body is the one being copied.
        if (feeds || walked_by_a_loop) && found.function.name != within {
            if let TExprKind::Call { args, .. } = &mut e.kind {
                for (i, arg) in args.iter_mut().enumerate() {
                    rewrite(arg, i == found.walked, fed, loops, within, names, used);
                }
            }
            let TExprKind::Call { args, .. } = &e.kind else {
                unreachable!("checked to be a call above");
            };
            *e = inline_typed::build_inlined(&found.params, &found.function.body, args, e, names);
            used.insert(found.function.name.clone());
            return;
        }
    }
    each_child_mut(e, &mut |child| {
        rewrite(child, false, fed, loops, within, names, used)
    });
}
