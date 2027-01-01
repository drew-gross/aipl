//! [`crate::fold_extends`] on the pinned tree. What the pass builds are statements, so each node
//! it builds is unit; an `extend` writeback assigns its receiver, whose type is the receiver's.

use aipl_syntax::ast::Callee;
use aipl_syntax::typed::{TExpr, TExprKind, TMatchArm, TParam, TPattern, TProgram, Ty};
use aipl_syntax::Names;

use crate::fold_lengths_pinned::spread_accumulator;
use crate::passes::Scope;
use crate::typed_util::{each_child_mut, mentions_free};

type P = TExpr<Ty>;

/// [`crate::fold_extends`] on the pinned program.
pub fn fold_extends_pinned(program: &TProgram, scope: &Scope) -> TProgram {
    use aipl_syntax::typed::TItem;
    let mut out = program.clone();
    for item in &mut out.items {
        if let TItem::Fn(f) = item {
            if scope.covers(&f.name.text) {
                let params = &f.sig.params;
                crate::typed_util::edit_shared(&mut f.body, |body| {
                    *body = fold_expr(body, &mut ArrayReceivers::from_params(params, body))
                });
            }
        }
    }
    out
}

/// What is known, while walking a body, about the names an `extend` may write back to, and the
/// supply of names for the binders the rewrite introduces.
#[derive(Default)]
pub(crate) struct ArrayReceivers {
    receivers: Vec<(String, bool)>,
    empty: Vec<String>,
    names: Names,
}

impl ArrayReceivers {
    fn from_params(params: &[TParam<Ty>], body: &P) -> ArrayReceivers {
        let mut names = Names::of_typed(body);
        for p in params {
            names.reserve(&p.name);
        }
        ArrayReceivers {
            names,
            receivers: params
                .iter()
                .filter(|p| p.mutable)
                .map(|p| (p.name.clone(), matches!(p.ty, Ty::Array(_))))
                .collect(),
            ..ArrayReceivers::default()
        }
    }

    fn holds_array(&self, name: &str) -> bool {
        self.receivers
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .is_some_and(|(_, yes)| *yes)
    }

    fn declare(&mut self, name: &str, annotation: &Option<Ty>, value: &P) {
        let holds = match annotation {
            Some(ty) => matches!(ty, Ty::Array(_)),
            None => matches!(
                value.kind,
                TExprKind::ArrayLit(_)
                    | TExprKind::Call {
                        callee: Callee::ArrReserve,
                        ..
                    }
            ),
        };
        self.receivers.push((name.to_string(), holds));
    }

    fn undeclare(&mut self) {
        self.receivers.pop();
    }

    fn is_empty_sequence(&self, e: &P) -> bool {
        match &e.kind {
            TExprKind::ArrayLit(elems) => elems.is_empty(),
            TExprKind::Ident(name) => self.empty.iter().any(|n| n == name),
            _ => false,
        }
    }

    fn note_empty(&mut self, name: &str, value: &P) -> bool {
        let push = name.starts_with(aipl_syntax::KWARG_ARG_PREFIX)
            && matches!(&value.kind, TExprKind::ArrayLit(e) if e.is_empty());
        if push {
            self.empty.push(name.to_string());
        }
        push
    }

    fn forget_empty(&mut self, noted: bool) {
        if noted {
            self.empty.pop();
        }
    }
}

fn fold_expr(e: &P, arrays: &mut ArrayReceivers) -> P {
    if let Some(extended) = join_extended(e, arrays) {
        return fold_expr(&extended, arrays);
    }
    if let Some(folded) = extend_statement(e).and_then(|stmt| appended(stmt, arrays)) {
        return fold_expr(&folded, arrays);
    }
    if let TExprKind::Let(name, value, body, true) = &e.kind {
        let value = fold_expr(value, arrays);
        arrays.declare(name, &e.annotation, &value);
        let body = fold_expr(body, arrays);
        arrays.undeclare();
        let mut out = TExpr::rebuilt(
            TExprKind::Let(name.clone(), Box::new(value), Box::new(body), true),
            e.ty.clone(),
            e,
        );
        out.annotation = e.annotation.clone();
        return out;
    }
    if let TExprKind::Let(name, value, body, false) = &e.kind {
        let value = fold_expr(value, arrays);
        let noted = arrays.note_empty(name, &value);
        let body = fold_expr(body, arrays);
        arrays.forget_empty(noted);
        let mut out = TExpr::rebuilt(
            TExprKind::Let(name.clone(), Box::new(value), Box::new(body), false),
            e.ty.clone(),
            e,
        );
        out.annotation = e.annotation.clone();
        return out;
    }
    let mut out = e.clone();
    each_child_mut(&mut out, &mut |child| *child = fold_expr(child, arrays));
    out
}

/// `v = [v, a, b].join()`, a join of parts that begin with the receiver and put nothing between
/// them, as the appends it is: `v.extend(a); v.extend(b);`, which write into `v` where they can
/// instead of copying all of `v` into a new value. The parts after the first are each bound before
/// anything is appended, as the join evaluates them all before it builds a value, and none may
/// read `v`, which the appends change.
fn join_extended(e: &P, arrays: &mut ArrayReceivers) -> Option<P> {
    let TExprKind::Assign(lhs, value, rest) = &e.kind else {
        return None;
    };
    let TExprKind::Ident(receiver) = &lhs.kind else {
        return None;
    };
    // The bindings a call's keyword defaults are passed through, around the call.
    let mut bindings: Vec<&P> = Vec::new();
    let mut call = rendered_text(value);
    while let TExprKind::Let(name, _, body, false) = &call.kind {
        if !name.starts_with(aipl_syntax::KWARG_ARG_PREFIX) {
            return None;
        }
        bindings.push(call);
        call = body;
    }
    let TExprKind::Call {
        callee: Callee::Join,
        args,
        ..
    } = &call.kind
    else {
        return None;
    };
    let [parts, separators @ .., leading, trailing] = args.as_slice() else {
        return None;
    };
    let TExprKind::ArrayLit(elements) = &parts.kind else {
        return None;
    };
    let [first, after @ ..] = elements.as_slice() else {
        return None;
    };
    let bound_empty = |e: &P| {
        matches!(&e.kind, TExprKind::Ident(n) if bindings.iter().any(|b| matches!(
            &b.kind,
            TExprKind::Let(name, bound, ..)
                if name == n && matches!(&bound.kind, TExprKind::ArrayLit(x) if x.is_empty())
        )))
    };
    let unasked = |e: &P| matches!(e.kind, TExprKind::Bool(false));
    if after.is_empty()
        || !is_receiver(rendered_text(first), receiver)
        || after.iter().any(|part| mentions_free(part, receiver))
        || !separators
            .iter()
            .all(|s| arrays.is_empty_sequence(s) || bound_empty(s))
        || !unasked(leading)
        || !unasked(trailing)
    {
        return None;
    }
    let append = |part: P, rest: P| {
        let target = || TExpr::rebuilt(TExprKind::Ident(receiver.clone()), lhs.ty.clone(), lhs);
        let extend = TExpr::rebuilt(
            TExprKind::Call {
                callee: Callee::Extend,
                type_args: Vec::new(),
                args: vec![target(), part],
                method_style: true,
            },
            lhs.ty.clone(),
            value,
        );
        TExpr::rebuilt(
            TExprKind::Assign(lhs.clone(), Box::new(extend), Box::new(rest)),
            e.ty.clone(),
            e,
        )
    };
    // One part is appended as it is. Several are each bound first, so every one is evaluated, and
    // may leave the function, before the first is appended.
    if let [only] = after {
        return Some(append(only.clone(), (**rest).clone()));
    }
    let names: Vec<String> = after
        .iter()
        .map(|_| arrays.names.fresh("ext", "x"))
        .collect();
    let appended = after
        .iter()
        .zip(&names)
        .rev()
        .fold((**rest).clone(), |rest, (part, name)| {
            let bound = TExpr::rebuilt(TExprKind::Ident(name.clone()), part.ty.clone(), part);
            append(bound, rest)
        });
    Some(
        after
            .iter()
            .zip(&names)
            .rev()
            .fold(appended, |body, (part, name)| {
                TExpr::rebuilt(
                    TExprKind::Let(name.clone(), Box::new(part.clone()), Box::new(body), false),
                    e.ty.clone(),
                    part,
                )
            }),
    )
}

pub(crate) fn folds_anything(e: &P) -> bool {
    fold_expr(e, &mut ArrayReceivers::from_params(&[], e)) != *e
}

struct ExtendStatement<'a> {
    receiver: &'a str,
    /// The type of the receiver: what the writeback call answers.
    receiver_ty: &'a Ty,
    source: &'a P,
    rest: &'a P,
    whole: &'a P,
}

fn is_receiver(e: &P, name: &str) -> bool {
    match &e.kind {
        TExprKind::Ident(n) => n == name,
        TExprKind::Call {
            callee: Callee::Move,
            args,
            ..
        } => matches!(args.as_slice(), [a] if matches!(&a.kind, TExprKind::Ident(n) if n == name)),
        _ => false,
    }
}

/// Whether `ty` is a `str`, or the `char[]` a join of texts is typed as.
fn is_text(ty: &Ty) -> bool {
    use aipl_syntax::ast::Primitive;
    match ty {
        Ty::Primitive(Primitive::Str) => true,
        Ty::Array(element) => matches!(**element, Ty::Primitive(Primitive::Char)),
        _ => false,
    }
}

/// The text `e` renders, when `e` is a template's rendering of a `str`: `__template_interp` of a
/// text is that text, so a template that starts with its own variable starts with the variable.
fn rendered_text(e: &P) -> &P {
    match &e.kind {
        TExprKind::Call {
            callee: Callee::TemplateInterp,
            args,
            ..
        } => match args.as_slice() {
            [inner] if is_text(&inner.ty) => inner,
            _ => e,
        },
        _ => e,
    }
}

fn extend_statement(e: &P) -> Option<ExtendStatement<'_>> {
    let TExprKind::Assign(lhs, value, rest) = &e.kind else {
        return None;
    };
    let TExprKind::Ident(receiver) = &lhs.kind else {
        return None;
    };
    let TExprKind::Call {
        callee,
        args,
        method_style,
        ..
    } = &value.kind
    else {
        return None;
    };
    if !(matches!(callee, Callee::Extend) && *method_style || matches!(callee, Callee::ArrConcat)) {
        return None;
    }
    let [target, source] = args.as_slice() else {
        return None;
    };
    if !is_receiver(target, receiver) {
        return None;
    }
    Some(ExtendStatement {
        receiver,
        receiver_ty: &lhs.ty,
        source,
        rest,
        whole: e,
    })
}

fn appended(stmt: ExtendStatement<'_>, arrays: &mut ArrayReceivers) -> Option<P> {
    if mentions_free(stmt.source, stmt.receiver) {
        return None;
    }
    let appends = appends(stmt.receiver, stmt.receiver_ty, stmt.source, arrays)?;
    Some(TExpr::rebuilt(
        TExprKind::Seq(Box::new(appends), Box::new(stmt.rest.clone())),
        stmt.whole.ty.clone(),
        stmt.whole,
    ))
}

/// `v = callee(v, arg)`, for `v` of type `receiver_ty`.
fn writeback(v: &str, receiver_ty: &Ty, callee: Callee, type_args: Vec<Ty>, arg: &P) -> P {
    let span = || arg.span.clone();
    let target = || TExpr::new(TExprKind::Ident(v.to_string()), receiver_ty.clone(), span());
    let call = TExpr::new(
        TExprKind::Call {
            callee,
            type_args,
            args: vec![target(), arg.clone()],
            method_style: true,
        },
        receiver_ty.clone(),
        span(),
    );
    TExpr::new(
        TExprKind::Assign(
            Box::new(target()),
            Box::new(call),
            Box::new(TExpr::new(TExprKind::Unit, Ty::Unit, span())),
        ),
        Ty::Unit,
        span(),
    )
}

fn appends(v: &str, receiver_ty: &Ty, src: &P, arrays: &mut ArrayReceivers) -> Option<P> {
    let span = || src.span.clone();
    let unit = || TExpr::new(TExprKind::Unit, Ty::Unit, span());
    let seq = |a: P, b: P| TExpr::new(TExprKind::Seq(Box::new(a), Box::new(b)), Ty::Unit, span());
    let like = |kind| TExpr::rebuilt(kind, Ty::Unit, src);
    let extend = |x: &P| writeback(v, receiver_ty, Callee::Extend, Vec::new(), x);
    let push = |x: &P| writeback(v, receiver_ty, Callee::Push, Vec::new(), x);
    match &src.kind {
        TExprKind::ArrayLit(elems) if elems.is_empty() => Some(unit()),
        TExprKind::ArrayLit(elems) => {
            if !arrays.holds_array(v) {
                return None;
            }
            Some(
                elems
                    .iter()
                    .rev()
                    .fold(unit(), |rest, x| seq(push(x), rest)),
            )
        }
        TExprKind::Let(.., true) => {
            let acc = spread_accumulator(src)?;
            let mut out = unit();
            for piece in acc.appended.iter().rev() {
                let step = match piece.spread {
                    true => extend(piece.value),
                    false if arrays.holds_array(v) => push(piece.value),
                    false => return None,
                };
                out = seq(step, out);
            }
            Some(seq(extend(acc.seed), out))
        }
        TExprKind::Call {
            callee: callee @ (Callee::MapJoin | Callee::Join),
            args,
            ..
        } => {
            let (xs, f, seps) = match (callee, args.as_slice()) {
                (Callee::MapJoin, [xs, f, seps @ ..]) => (xs, Some(f), seps),
                (Callee::Join, [xs, seps @ ..]) => (xs, None, seps),
                _ => return None,
            };
            // `xs.map(f).join(..)` is `xs.map_join(f, ..)`: the mapped array is never needed.
            let (xs, f) = match (f, &xs.kind) {
                (
                    None,
                    TExprKind::Call {
                        callee: Callee::Map,
                        args: mapped,
                        ..
                    },
                ) => match mapped.as_slice() {
                    [source, mapping] => (source, Some(mapping)),
                    _ => (xs, None),
                },
                _ => (xs, f),
            };
            // The three separators are empty, and the two ends are not asked for.
            let [empties @ .., leading, trailing] = seps else {
                return None;
            };
            let unasked = |e: &TExpr<Ty>| matches!(e.kind, TExprKind::Bool(false));
            if !empties.iter().all(|s| arrays.is_empty_sequence(s))
                || !unasked(leading)
                || !unasked(trailing)
            {
                return None;
            }
            let Ty::Array(element_ty) = &xs.ty else {
                return None;
            };
            let elem = arrays.names.fresh("ext", "x");
            let element = TExpr::new(
                TExprKind::Ident(elem.clone()),
                (**element_ty).clone(),
                span(),
            );
            let piece = match f {
                Some(f) => apply(f, element)?,
                None => element,
            };
            let walk = TExpr::new(
                TExprKind::For(elem, None, Box::new(xs.clone()), Box::new(extend(&piece))),
                Ty::Primitive(aipl_syntax::ast::Primitive::I64),
                span(),
            );
            Some(seq(walk, unit()))
        }
        TExprKind::Call {
            callee: callee @ (Callee::Map | Callee::Filter | Callee::FilterMap),
            args,
            ..
        } => {
            let (xs, keep, mapping) = match (callee, args.as_slice()) {
                (Callee::Map, [xs, f]) => (xs, None, Some(f)),
                (Callee::Filter, [xs, p]) => (xs, Some(p), None),
                (Callee::FilterMap, [xs, p, f]) => (xs, Some(p), Some(f)),
                _ => return None,
            };
            let Ty::Array(element_ty) = &xs.ty else {
                return None;
            };
            if !arrays.holds_array(v) {
                return None;
            }
            let elem = arrays.names.fresh("ext", "x");
            let element = TExpr::new(
                TExprKind::Ident(elem.clone()),
                (**element_ty).clone(),
                span(),
            );
            let piece = match mapping {
                Some(f) => apply(f, element.clone())?,
                None => element.clone(),
            };
            let step = match keep {
                Some(p) => TExpr::new(
                    TExprKind::If(
                        Box::new(apply(p, element)?),
                        Box::new(push(&piece)),
                        Box::new(unit()),
                    ),
                    Ty::Unit,
                    span(),
                ),
                None => push(&piece),
            };
            let walk = TExpr::new(
                TExprKind::For(elem, None, Box::new(xs.clone()), Box::new(step)),
                Ty::Unit,
                span(),
            );
            Some(seq(walk, unit()))
        }
        TExprKind::Call {
            callee: Callee::ValueOr,
            args,
            ..
        } => {
            let [mapped, default] = args.as_slice() else {
                return None;
            };
            if !arrays.is_empty_sequence(default) {
                return None;
            }
            let TExprKind::Call {
                callee: Callee::Map,
                args: map_args,
                ..
            } = &mapped.kind
            else {
                return None;
            };
            let [opt, f] = map_args.as_slice() else {
                return None;
            };
            let Ty::Optional(payload) = &opt.ty else {
                return None;
            };
            let bound = arrays.names.fresh("ext", "v");
            let piece = apply(
                f,
                TExpr::new(TExprKind::Ident(bound.clone()), (**payload).clone(), span()),
            )?;
            Some(like(TExprKind::Match(
                Box::new(opt.clone()),
                vec![
                    arm("some", vec![bound], extend(&piece), span()),
                    arm("none", Vec::new(), unit(), span()),
                ],
            )))
        }
        TExprKind::If(cond, then, els) => Some(like(TExprKind::If(
            cond.clone(),
            Box::new(extend(then)),
            Box::new(extend(els)),
        ))),
        TExprKind::Match(scrutinee, arms) => Some(like(TExprKind::Match(
            scrutinee.clone(),
            arms.iter()
                .map(|a| TMatchArm {
                    pattern: a.pattern.clone(),
                    body: extend(&a.body),
                    span: a.span.clone(),
                })
                .collect(),
        ))),
        TExprKind::IfLet(matched, scrutinee, els) => Some(like(TExprKind::IfLet(
            Box::new(TMatchArm {
                pattern: matched.pattern.clone(),
                body: extend(&matched.body),
                span: matched.span.clone(),
            }),
            scrutinee.clone(),
            Box::new(extend(els)),
        ))),
        TExprKind::Seq(first, rest) => {
            Some(like(TExprKind::Seq(first.clone(), Box::new(extend(rest)))))
        }
        TExprKind::Assign(lhs, value, rest) => Some(like(TExprKind::Assign(
            lhs.clone(),
            value.clone(),
            Box::new(extend(rest)),
        ))),
        TExprKind::Let(name, value, body, false) if name != v => {
            let mut out = like(TExprKind::Let(
                name.clone(),
                value.clone(),
                Box::new(extend(body)),
                false,
            ));
            out.annotation = src.annotation.clone();
            Some(out)
        }
        _ => None,
    }
}

fn arm(name: &str, bindings: Vec<String>, body: P, span: aipl_syntax::Span) -> TMatchArm<Ty> {
    TMatchArm {
        pattern: TPattern::Ctor {
            name: name.to_string(),
            bindings,
            ignore_payload: false,
        },
        body,
        span,
    }
}

/// `func` applied to the bare name `arg` (see `fuse::loop_fusions::apply`).
fn apply(func: &P, arg: P) -> Option<P> {
    let TExprKind::Ident(arg_name) = &arg.kind else {
        unreachable!("the applied name is always a bare identifier");
    };
    match &func.kind {
        TExprKind::Lambda(params, body) => {
            let [param] = params.as_slice() else {
                return None;
            };
            let map = std::collections::HashMap::from([(param.name.clone(), arg_name.clone())]);
            Some(crate::typed_util::rename_scoped(body, &map, None))
        }
        TExprKind::Ident(g) => {
            let Ty::Fn(_, result, _, _) = &func.ty else {
                return None;
            };
            Some(TExpr::new(
                TExprKind::Call {
                    callee: Callee::resolve(g.clone()),
                    type_args: Vec::new(),
                    args: vec![arg],
                    method_style: false,
                },
                (**result).clone(),
                func.span.clone(),
            ))
        }
        _ => None,
    }
}
