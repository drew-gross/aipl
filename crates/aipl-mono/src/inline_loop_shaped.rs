//! Inlining the loops a pipeline is made of.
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

use aipl_syntax::ast::Callee;
use aipl_syntax::ast::{ConcreteType, Primitive};
use aipl_syntax::typed::{TExpr, TExprKind};
use aipl_syntax::Names;

use crate::loop_shape::{loop_shape, LoopParam};
use crate::typed_util::{each_child_mut, Typed};
use crate::{
    collect_binders_mono, inline_typed, use_counts_mono, ConcreteFn, InlineParam, MonoProgram,
};

/// A function a pipeline may take a loop from: what [`inline_typed::build_inlined`] needs of it,
/// and which of its parameters is walked.
struct Loop {
    /// Whether the function is an in-place `map`, which reuses the array it is given: written as a
    /// push loop it builds a new array instead, which is only worth it when its input is one a
    /// merge removes anyway.
    in_place: bool,
    function: ConcreteFn,
    params: Vec<InlineParam>,
    walked: usize,
    /// Whether the loop's body uses `?`. Such a loop is only ever a producer, and only where its
    /// call is itself the operand of a `?`: the body's `?` then leaves the caller with the same
    /// error the call's would.
    fallible: bool,
}

/// What [`rewrite`] reads, the same for every node of one function.
struct Context<'a> {
    loops: &'a HashMap<String, Loop>,
    blocked: &'a HashSet<String>,
    /// The function being rewritten: a loop's body is not copied into itself.
    within: &'a str,
    /// Whether a `?` may be moved into this function. A test body is not one: a `?` there fails
    /// the test instead of leaving with its error.
    carries_tries: bool,
}

/// Inline every call to a loop-shaped function that is in a pipeline, and drop the functions
/// nothing names any more (except `entries`).
pub fn inline_loop_shaped_post_mono(
    program: &MonoProgram,
    entries: &HashSet<String>,
    builtin_effects: &HashSet<String>,
) -> MonoProgram {
    let blocked = crate::sink::undeferrable_fns_post_mono(program, builtin_effects);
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
        let cx = Context {
            loops: &loops,
            blocked: &blocked,
            within: &g.name,
            carries_tries: !g.visibility.is_test_body() && g.name != "__test_main",
        };
        rewrite(
            &mut body,
            false,
            false,
            &mut HashSet::new(),
            &cx,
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

/// The push loop an in-place `map` instance stands for: the same elements, written to an array
/// built by pushes instead of over the receiver's own buffer. The in-place body cannot be copied
/// into another function (`MapResult` gives the buffer the type of the function it ends), and a
/// merge has no buffer to write into, so a pipeline takes the loop and not the reuse.
///
/// `None` when `body` is not exactly what the monomorphizer writes for an in-place `map`.
fn map_in_place_as_pushes(body: &Typed) -> Option<Typed> {
    let TExprKind::Let(buffer, writable, rest, true) = &body.kind else {
        return None;
    };
    let TExprKind::Call {
        callee: Callee::ArrWritable,
        args,
        ..
    } = &writable.kind
    else {
        return None;
    };
    let [receiver] = args.as_slice() else {
        return None;
    };
    let TExprKind::Let(counter, _, rest, true) = &rest.kind else {
        return None;
    };
    let TExprKind::Seq(walk, finished) = &rest.kind else {
        return None;
    };
    let TExprKind::Call {
        callee: Callee::MapResult,
        ..
    } = &finished.kind
    else {
        return None;
    };
    let TExprKind::For(element, None, walked, step) = &walk.kind else {
        return None;
    };
    if walked.kind != TExprKind::Ident(buffer.clone()) {
        return None;
    }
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
    let [_, _, applied, _] = args.as_slice() else {
        return None;
    };
    // The mapped value is a function of the element alone: it neither reads the position nor the
    // buffer it would have been written to.
    if crate::typed_util::mentions_free(applied, counter)
        || crate::typed_util::mentions_free(applied, buffer)
    {
        return None;
    }
    let result = finished.ty.clone();
    let node = |kind: TExprKind<ConcreteType>, ty: ConcreteType| {
        let mut out = TExpr::new(kind, ty, body.span.clone());
        out.derived = true;
        out
    };
    let built = || node(TExprKind::Ident(buffer.clone()), result.clone());
    let pushed = node(
        TExprKind::Call {
            callee: Callee::Push,
            type_args: Vec::new(),
            args: vec![built(), applied.clone()],
            method_style: true,
        },
        result.clone(),
    );
    let step = node(
        TExprKind::Assign(
            Box::new(built()),
            Box::new(pushed),
            Box::new(node(TExprKind::Unit, ConcreteType::Unit)),
        ),
        ConcreteType::Unit,
    );
    let walk = node(
        TExprKind::For(
            element.clone(),
            None,
            Box::new(receiver.clone()),
            Box::new(step),
        ),
        ConcreteType::Unit,
    );
    let whole = node(
        TExprKind::Seq(Box::new(walk), Box::new(built())),
        result.clone(),
    );
    Some(node(
        TExprKind::Let(
            buffer.clone(),
            Box::new(node(
                TExprKind::Call {
                    callee: Callee::WithCapacity,
                    type_args: Vec::new(),
                    args: vec![node(
                        TExprKind::Call {
                            callee: Callee::Len,
                            type_args: Vec::new(),
                            args: vec![receiver.clone()],
                            method_style: false,
                        },
                        ConcreteType::Primitive(Primitive::U64),
                    )],
                    method_style: false,
                },
                result.clone(),
            )),
            Box::new(whole),
            true,
        ),
        result,
    ))
}

/// The push loop an in-place `filter` instance stands for: the kept elements pushed onto a new
/// array instead of compacted over the receiver's own buffer.
///
/// `None` when `body` is not exactly what the monomorphizer writes for an in-place `filter`.
fn filter_in_place_as_pushes(body: &Typed) -> Option<Typed> {
    let TExprKind::Let(buffer, writable, rest, true) = &body.kind else {
        return None;
    };
    let TExprKind::Call {
        callee: Callee::ArrWritable,
        args,
        ..
    } = &writable.kind
    else {
        return None;
    };
    let [receiver] = args.as_slice() else {
        return None;
    };
    let TExprKind::Let(_, _, rest, true) = &rest.kind else {
        return None;
    };
    let TExprKind::Seq(walk, after) = &rest.kind else {
        return None;
    };
    let TExprKind::Seq(truncate, _) = &after.kind else {
        return None;
    };
    if !matches!(
        &truncate.kind,
        TExprKind::Call {
            callee: Callee::FilterTruncate,
            ..
        }
    ) {
        return None;
    }
    let TExprKind::For(element, None, walked, step) = &walk.kind else {
        return None;
    };
    if walked.kind != TExprKind::Ident(buffer.clone()) {
        return None;
    }
    let TExprKind::If(keep, kept, _) = &step.kind else {
        return None;
    };
    let TExprKind::Seq(keep_call, _) = &kept.kind else {
        return None;
    };
    // What is written for a kept element: itself, or (an in-place `filter_map`, the `filter`
    // composed with a `map`) the mapped value.
    let TExprKind::Call {
        callee: Callee::FilterKeep | Callee::MapSet,
        args,
        ..
    } = &keep_call.kind
    else {
        return None;
    };
    let [_, _, kept_element, ..] = args.as_slice() else {
        return None;
    };
    let result = body.ty.clone();
    let node = |kind: TExprKind<ConcreteType>, ty: ConcreteType| {
        let mut out = TExpr::new(kind, ty, body.span.clone());
        out.derived = true;
        out
    };
    let built = || node(TExprKind::Ident(buffer.clone()), result.clone());
    let pushed = node(
        TExprKind::Call {
            callee: Callee::Push,
            type_args: Vec::new(),
            args: vec![built(), kept_element.clone()],
            method_style: true,
        },
        result.clone(),
    );
    let push_step = node(
        TExprKind::Assign(
            Box::new(built()),
            Box::new(pushed),
            Box::new(node(TExprKind::Unit, ConcreteType::Unit)),
        ),
        ConcreteType::Unit,
    );
    let step = node(
        TExprKind::If(
            keep.clone(),
            Box::new(push_step),
            Box::new(node(TExprKind::Unit, ConcreteType::Unit)),
        ),
        ConcreteType::Unit,
    );
    let walk = node(
        TExprKind::For(
            element.clone(),
            None,
            Box::new(receiver.clone()),
            Box::new(step),
        ),
        ConcreteType::Unit,
    );
    let whole = node(
        TExprKind::Seq(Box::new(walk), Box::new(built())),
        result.clone(),
    );
    Some(node(
        TExprKind::Let(
            buffer.clone(),
            Box::new(node(
                TExprKind::Call {
                    callee: Callee::WithCapacity,
                    type_args: Vec::new(),
                    args: vec![node(
                        TExprKind::Call {
                            callee: Callee::Len,
                            type_args: Vec::new(),
                            args: vec![receiver.clone()],
                            method_style: false,
                        },
                        ConcreteType::Primitive(Primitive::U64),
                    )],
                    method_style: false,
                },
                result.clone(),
            )),
            Box::new(whole),
            true,
        ),
        result,
    ))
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
                && !crate::keeps_its_cache(f)
                && !binders.contains(f.name.as_str())
                && !f.is_directly_recursive()
                && f.params.iter().all(|p| !p.mutable)
        })
        .filter_map(|f| {
            // What would be copied into a caller: an in-place `map` as the loop it stands for.
            let body = match crate::typed_util::contains_inplace_hof_intrinsic(&f.body) {
                true => map_in_place_as_pushes(&f.body)
                    .or_else(|| filter_in_place_as_pushes(&f.body))?,
                false => (*f.body).clone(),
            };
            let higher_order = f
                .params
                .iter()
                .any(|p| matches!(p.ty, ConcreteType::Fn(_, _, _, _)));
            // A `?` is the shape's to judge: it is carried only from the loop's body.
            if higher_order || crate::typed_util::contains_inplace_hof_intrinsic(&body) {
                return None;
            }
            let params: Vec<LoopParam> = f
                .params
                .iter()
                .map(|p| LoopParam {
                    name: &p.name,
                    mutable: p.mutable,
                    is_array: matches!(p.ty, ConcreteType::Array(_)),
                })
                .collect();
            let shape = loop_shape(&params, &body)?;
            let (walked, fallible) = (shape.param, shape.tries);
            let inline_params = f
                .params
                .iter()
                .map(|p| InlineParam {
                    name: p.name.clone(),
                    ty: p.ty.widen(),
                    mutable: p.mutable,
                })
                .collect();
            let mut function = f.clone();
            function.body = std::sync::Arc::new(body);
            Some((
                f.name.clone(),
                Loop {
                    in_place: crate::typed_util::contains_inplace_hof_intrinsic(&f.body),
                    function,
                    params: inline_params,
                    walked,
                    fallible,
                },
            ))
        })
        .collect()
}

/// The loop `e` is a call to, when it is one of `loops` and its body does not use `?`.
fn loop_call<'a>(e: &Typed, loops: &'a HashMap<String, Loop>) -> Option<&'a Loop> {
    let TExprKind::Call { callee, args, .. } = &e.kind else {
        return None;
    };
    let found = loops.get(callee.name())?;
    (args.len() == found.params.len() && !found.fallible).then_some(found)
}

/// The loop whose body uses `?` that `e`, a `?`, is applied to the call of, when the function
/// being rewritten can carry that `?` of the body.
fn fallible_call<'a>(e: &Typed, cx: &Context<'a>) -> Option<&'a Loop> {
    let TExprKind::Try(operand) = &e.kind else {
        return None;
    };
    let TExprKind::Call { callee, args, .. } = &operand.kind else {
        return None;
    };
    let found = cx.loops.get(callee.name())?;
    (found.fallible && args.len() == found.params.len() && cx.carries_tries).then_some(found)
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

/// Whether the local `name`, which nothing else in `e` mentions, is walked by a `for` of `e`.
fn walked_once_by_for(e: &Typed, name: &str) -> bool {
    fn finds(e: &Typed, name: &str) -> bool {
        if let TExprKind::For(_, None, walked, _) = &e.kind {
            if matches!(&walked.kind, TExprKind::Ident(n) if n == name) {
                return true;
            }
        }
        crate::typed_util::any_child(e, |c| finds(c, name))
    }
    // The one walk, and any number of reads of its length: the output's size hint.
    fn reads(e: &Typed, name: &str) -> usize {
        if let TExprKind::Call {
            callee: Callee::Len,
            args,
            ..
        } = &e.kind
        {
            if matches!(args.as_slice(), [a] if matches!(&a.kind, TExprKind::Ident(n) if n == name))
            {
                return 0;
            }
        }
        let mut total = usize::from(matches!(&e.kind, TExprKind::Ident(n) if n == name));
        crate::typed_util::each_child(e, &mut |c| total += reads(c, name));
        total
    }
    reads(e, name) == 1 && finds(e, name)
}

/// Whether the local `name` is read once in `e`, by a walk: a `for`, a loop's call, or an operation
/// the merge makes a walk of its array. Locals that are only another name for `name` do not count as
/// reading it.
fn walked_through_aliases(e: &Typed, name: &str, cx: &Context) -> bool {
    let dealiased = crate::merge_loops::without_aliases(e, name);
    mentions_of(&dealiased, name) == 1
        && (walked_once(&dealiased, name, cx.loops)
            || walked_once_by_for(&dealiased, name)
            || array_walked_by(&dealiased, name))
}

/// Whether `e` holds an operation the merge makes a walk of its array (see [`is_array_walk`]) on
/// the local `name`.
fn array_walked_by(e: &Typed, name: &str) -> bool {
    let array = match &e.kind {
        TExprKind::Index(array, _) => Some(&**array),
        TExprKind::Call { args, .. } => args.first(),
        _ => None,
    };
    (is_array_walk(e) && array.is_some_and(|a| a.kind == TExprKind::Ident(name.into())))
        || crate::typed_util::any_child(e, |c| array_walked_by(c, name))
}

/// Whether `e` asks of its array what a walk answers: whether it has an element is a walk that
/// leaves at the first one, a `join` of it is a walk that appends each part to a buffer, its
/// length is a walk that counts, and its `reverse` is the same loop run from the far end. The
/// merge joins each to the loop that builds the array, so such a call is a plain consumer of it.
fn is_array_walk(e: &Typed) -> bool {
    matches!(&e.kind, TExprKind::Index(_, position) if position.kind == TExprKind::Int(0) || is_length_minus_one(position))
        || matches!(
            &e.kind,
            TExprKind::Call {
                callee: Callee::IsEmpty
                    | Callee::IsNonempty
                    | Callee::Join
                    | Callee::Len
                    | Callee::Reverse,
                ..
            }
        )
}

/// Inline the loops in pipelines under `e`. `feeds` says `e` is the array another loop, itself
/// being inlined, walks, and `plain_consumer` that this other loop is not an in-place one; `fed` holds the locals bound to a loop's call that a loop below walks.
fn rewrite(
    e: &mut Typed,
    feeds: bool,
    plain_consumer: bool,
    fed: &mut HashSet<String>,
    cx: &Context,
    names: &mut Names,
    used: &mut HashSet<String>,
) {
    // A `for` over a loop's call walks an array nothing else holds: bound to a name, it is the
    // local a loop below walks, which the case after this one inlines.
    if let TExprKind::For(_, None, iterable, _) = &e.kind {
        if !matches!(iterable.kind, TExprKind::Ident(_))
            && (loop_call(iterable, cx.loops).is_some() || fallible_call(iterable, cx).is_some())
        {
            let ty = e.ty.clone();
            let TExprKind::For(var, index, iterable, body) =
                std::mem::replace(&mut e.kind, TExprKind::Unit)
            else {
                unreachable!("matched above");
            };
            let name = names.fresh("loop", "walked");
            let walked_ty = iterable.ty.clone();
            let walked = TExpr::rebuilt(TExprKind::Ident(name.clone()), walked_ty, &iterable);
            let walk = TExpr::rebuilt(
                TExprKind::For(var, index, Box::new(walked), body),
                ty.clone(),
                e,
            );
            e.kind = TExprKind::Let(name, iterable, Box::new(walk), false);
        }
    }
    // A local bound to a loop's result that a loop below walks, and only walks.
    if let TExprKind::Let(name, value, body, false) = &mut e.kind {
        // An in-place producer is also taken when what walks it is a loop already in the body: a
        // consumer that was inlined earlier, which has no buffer of its own to write over.
        // `first` is that loop's element at 0, which a walk that leaves at the first element reads
        // (`first_as_walk`), so the producer is a loop already when it is asked for.
        let first_of = matches!(&body.kind, TExprKind::Index(indexed, position)
            if indexed.kind == TExprKind::Ident(name.clone()) && position.kind == TExprKind::Int(0));
        let plain_walk =
            || loop_call(value, cx.loops).is_some() && (walked_once_by_for(body, name) || first_of);
        // A `?`'s operand is bound before the `?` is applied, and nothing moves a `?` into where it is read, so
        // the walk that reads it is looked for through the bindings the call's arguments pass it by.
        let fallible_walk =
            || fallible_call(value, cx).is_some() && walked_through_aliases(body, name, cx);
        if (loop_call(value, cx.loops).is_some_and(|l| !l.in_place)
            || crate::merge_loops::builds_by_pushes(value, cx.blocked))
            && walked_once(body, name, cx.loops)
            || plain_walk()
            || fallible_walk()
        {
            rewrite(value, true, true, fed, cx, names, used);
            fed.insert(name.clone());
            rewrite(body, false, false, fed, cx, names, used);
            return;
        }
    }
    // A loop whose body uses `?`, under the `?` of its call, as the array another loop walks: its
    // body goes where the call is, and its `?` leaves this function with the error the call's
    // `?` would have. Its own array is not fed by a producer: the merge does not take a step that
    // leaves the function as the consumer of one.
    if let Some(found) = fallible_call(e, cx) {
        if feeds && found.function.name != cx.within {
            let TExprKind::Try(operand) = &mut e.kind else {
                unreachable!("a fallible call is a `?` of a call");
            };
            let TExprKind::Call { args, .. } = &mut operand.kind else {
                unreachable!("a fallible call is a `?` of a call");
            };
            for arg in args.iter_mut() {
                rewrite(arg, false, false, fed, cx, names, used);
            }
            let TExprKind::Call { args, .. } = &operand.kind else {
                unreachable!("a fallible call is a `?` of a call");
            };
            let inlined = inline_typed::build_inlined(
                &found.params,
                &found.function.body,
                args,
                operand,
                names,
            );
            **operand = inlined;
            used.insert(found.function.name.clone());
            return;
        }
    }
    if let Some(found) = loop_call(e, cx.loops) {
        let walked_by_a_loop = match &e.kind {
            TExprKind::Call { args, .. } => match &args[found.walked].kind {
                TExprKind::Ident(n) => fed.contains(n),
                // An in-place producer is one a plain consumer takes the loop of: the pair is one
                // loop with no array between, where the producer alone compacts the array it is given.
                _ => {
                    loop_call(&args[found.walked], cx.loops)
                        .is_some_and(|l| !l.in_place || !found.in_place)
                        || fallible_call(&args[found.walked], cx).is_some()
                        || crate::merge_loops::builds_by_pushes(&args[found.walked], cx.blocked)
                        || crate::merge_loops::is_cursor_walkable_split(&args[found.walked])
                }
            },
            _ => false,
        };
        // Not into itself: its own body is the one being copied.
        let wanted = match found.in_place {
            true => walked_by_a_loop || (feeds && plain_consumer),
            false => feeds || walked_by_a_loop,
        };
        if wanted && found.function.name != cx.within {
            if let TExprKind::Call { args, .. } = &mut e.kind {
                for (i, arg) in args.iter_mut().enumerate() {
                    rewrite(
                        arg,
                        i == found.walked,
                        !found.in_place,
                        fed,
                        cx,
                        names,
                        used,
                    );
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
    let walks_the_array = is_array_walk(e);
    each_child_mut(e, &mut |child| {
        rewrite(
            child,
            walks_the_array,
            walks_the_array,
            fed,
            cx,
            names,
            used,
        )
    });
}

/// `len(..) - 1`, the position `last` reads.
fn is_length_minus_one(position: &Typed) -> bool {
    matches!(
        &position.kind,
        TExprKind::Call { callee: Callee::WrappingSub, args, .. }
            if matches!(args.as_slice(), [length, one]
                if one.kind == TExprKind::Int(1)
                    && matches!(&length.kind, TExprKind::Call { callee: Callee::Len, .. }))
    )
}
