//! Renaming the parameters an expression refers to.
//!
//! A name is a spelling, and moving code under other binders can change what a
//! spelling means. [`rename_params`] retargets references to chosen names, which is how a pass
//! puts a body somewhere new without that happening.

use std::collections::HashMap;

use crate::ast::{Callee, Capture, Expr, ExprKind, FieldInit, MatchArm};

/// Rebuild `e` (a function body) substituting parameter references per `map`
/// (original → fresh name), respecting shadowing: a `let`/`for`/`match`/lambda
/// binder of a mapped name removes it from the map within that scope (there the
/// name is the local, not the parameter). Body-internal binders are left as-is —
/// only the substituted *parameter* references are renamed.
pub fn rename_params(e: &Expr, map: &HashMap<String, String>) -> Expr {
    Renamer.go(e, map)
}

/// What renames: the parameters `map` names.
struct Renamer;

impl Renamer {
    /// The map inside a scope that binds `names`: they are the locals there, not the parameters.
    fn scope(&self, map: &HashMap<String, String>, names: &[String]) -> HashMap<String, String> {
        let mut inner = map.clone();
        for n in names {
            inner.remove(n);
        }
        inner
    }

    /// `e` with the parameters `map` names renamed.
    fn go(&self, e: &Expr, map: &HashMap<String, String>) -> Expr {
        let sub = |n: &String| map.get(n).cloned().unwrap_or_else(|| n.clone());
        let kind = match &e.kind {
            ExprKind::KwArg(k, x, forwarded) => {
                ExprKind::KwArg(k.clone(), Box::new(self.go(x, map)), *forwarded)
            }
            ExprKind::TypeArgs(x, tys) => {
                ExprKind::TypeArgs(Box::new(self.go(x, map)), tys.clone())
            }
            ExprKind::Spread(x) => ExprKind::Spread(Box::new(self.go(x, map))),
            // A shim binds a function by name: a global, which renaming never touches,
            // or a closure `let` the parser put just outside it, which it does.
            ExprKind::Shim(effect, bindings, body) => ExprKind::Shim(
                effect.clone(),
                bindings
                    .iter()
                    .map(|(op, f)| (op.clone(), sub(f)))
                    .collect(),
                Box::new(self.go(body, map)),
            ),
            ExprKind::Ident(n) => ExprKind::Ident(sub(n)),
            // Only a name can be a renamed parameter: a call through one is a
            // `User` callee, and every other arm names a function the compiler
            // knows, which no parameter can shadow.
            ExprKind::Call(name, args, m) => ExprKind::Call(
                match name {
                    Callee::Local(n) => Callee::Local(sub(n)),
                    known => known.clone(),
                },
                args.iter().map(|a| self.go(a, map)).collect(),
                *m,
            ),
            ExprKind::Num(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::None
            | ExprKind::Unit => e.kind.clone(),
            ExprKind::Neg(x) => ExprKind::Neg(Box::new(self.go(x, map))),
            ExprKind::Try(x) => ExprKind::Try(Box::new(self.go(x, map))),
            ExprKind::Return(x) => ExprKind::Return(Box::new(self.go(x, map))),
            ExprKind::Field(x, fld) => ExprKind::Field(Box::new(self.go(x, map)), fld.clone()),
            ExprKind::Seq(a, b) => {
                ExprKind::Seq(Box::new(self.go(a, map)), Box::new(self.go(b, map)))
            }
            ExprKind::Index(a, b) => {
                ExprKind::Index(Box::new(self.go(a, map)), Box::new(self.go(b, map)))
            }
            ExprKind::While(a, b) => {
                ExprKind::While(Box::new(self.go(a, map)), Box::new(self.go(b, map)))
            }
            ExprKind::If(a, b, c) => ExprKind::If(
                Box::new(self.go(a, map)),
                Box::new(self.go(b, map)),
                Box::new(self.go(c, map)),
            ),
            ExprKind::Slice(a, b, c) => ExprKind::Slice(
                Box::new(self.go(a, map)),
                Box::new(self.go(b, map)),
                c.as_ref().map(|c| Box::new(self.go(c, map))),
            ),
            ExprKind::ArrayLit(xs) => {
                ExprKind::ArrayLit(xs.iter().map(|x| self.go(x, map)).collect())
            }
            ExprKind::SetLit(xs, o) => {
                ExprKind::SetLit(xs.iter().map(|x| self.go(x, map)).collect(), *o)
            }
            ExprKind::TupleLit(xs) => {
                ExprKind::TupleLit(xs.iter().map(|x| self.go(x, map)).collect())
            }
            ExprKind::DictLit(pairs) => ExprKind::DictLit(
                pairs
                    .iter()
                    .map(|(k, v)| (self.go(k, map), self.go(v, map)))
                    .collect(),
            ),
            ExprKind::Construct(name, inits) => ExprKind::Construct(
                name.clone(),
                inits
                    .iter()
                    .map(|i| FieldInit {
                        name: i.name.clone(),
                        value: self.go(&i.value, map),
                    })
                    .collect(),
            ),
            // The LHS is a place expression — a bare ident, or a field chain rooted
            // at one. It used to be left alone on the grounds that it is rooted at a
            // `mut` local and parameters are immutable, but a mutating method's
            // `mut self` *is* a parameter: its body is a run of `set self... `, and
            // leaving those unrenamed would assign to a binding the inlined
            // expression never introduced. Renaming it is right either way — a
            // caller-side local is simply absent from the map.
            ExprKind::Assign(lhs, a, b) => ExprKind::Assign(
                Box::new(self.go(lhs, map)),
                Box::new(self.go(a, map)),
                Box::new(self.go(b, map)),
            ),
            ExprKind::Let(n, ty, a, b) => {
                let inner = self.scope(map, std::slice::from_ref(n));
                ExprKind::Let(
                    n.clone(),
                    ty.clone(),
                    Box::new(self.go(a, map)),
                    Box::new(self.go(b, &inner)),
                )
            }
            ExprKind::LetMut(n, ty, a, b) => {
                let inner = self.scope(map, std::slice::from_ref(n));
                ExprKind::LetMut(
                    n.clone(),
                    ty.clone(),
                    Box::new(self.go(a, map)),
                    Box::new(self.go(b, &inner)),
                )
            }
            ExprKind::For(v, index, iter, b) => {
                // Both binders shadow a parameter of the same name.
                let inner = self.scope(map, &crate::loop_binders(v, index));
                ExprKind::For(
                    v.clone(),
                    index.clone(),
                    Box::new(self.go(iter, map)),
                    Box::new(self.go(b, &inner)),
                )
            }
            ExprKind::Match(s, arms) => ExprKind::Match(
                Box::new(self.go(s, map)),
                arms.iter().map(|a| self.arm(a, map)).collect(),
            ),
            ExprKind::IfLet(arm, s, else_b) => ExprKind::IfLet(
                Box::new(self.arm(arm, map)),
                Box::new(self.go(s, map)),
                Box::new(self.go(else_b, map)),
            ),
            ExprKind::Lambda(ps, b, captures) => {
                // A captured variable is the enclosing function's, so it is retargeted with it; the
                // state a capture starts with is the closure's own, a binder like a parameter.
                let mut names: Vec<String> = ps.iter().map(|p| p.name.clone()).collect();
                names.extend(
                    captures
                        .iter()
                        .filter(|c| c.init.is_some())
                        .map(|c| c.name.clone()),
                );
                let inner = self.scope(map, &names);
                let captures = captures
                    .iter()
                    .map(|c| Capture {
                        name: if c.init.is_some() {
                            c.name.clone()
                        } else {
                            map.get(&c.name).cloned().unwrap_or_else(|| c.name.clone())
                        },
                        init: c.init.as_ref().map(|i| self.go(i, map)),
                        span: c.span.clone(),
                    })
                    .collect();
                ExprKind::Lambda(ps.clone(), Box::new(self.go(b, &inner)), captures)
            }
        };
        Expr::rebuilt(kind, e)
    }

    /// A match arm: its pattern's binders open a scope over the body.
    fn arm(&self, arm: &MatchArm, map: &HashMap<String, String>) -> MatchArm {
        let inner = self.scope(map, &arm.pattern.bindings());
        MatchArm {
            pattern: arm.pattern.clone(),
            body: self.go(&arm.body, &inner),
            span: arm.span.clone(),
            written: arm.written.clone(),
        }
    }
}
