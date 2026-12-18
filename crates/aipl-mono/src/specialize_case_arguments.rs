//! A call that names a case is a call to a copy of the function made for that case.
//!
//! A function with an arm parameter (`fn f<V: variant, A: arm of V>(..)`) takes the case it is
//! about as a parameter of type `Case<V>`, and a call writes it as a type argument
//! (`x.f::<Circle>()`), which monomorphization has turned into the tag of that case, an integer
//! literal of type `Case<V>`. The function then compares a tag it is handed with a tag it reads.
//!
//! That comparison is against a constant at every call: a case written in source never is anything
//! else. So each distinct case a function is called with makes a copy of it that takes no such
//! parameter and has the tag in its body, the way a type argument makes a copy for its type. The
//! copy is a plain function with a comparison against a literal, which the inlining and folding
//! after this pass take apart; the call that forwarded its own arm parameter to another function
//! now has a literal to forward, and the next copy follows from it.
//!
//! Only a literal of type `Case<V>` handed to a parameter of type `Case<V>` is a case written in
//! source. A tag that arrives some other way (a `Case<V>` read out of a struct, a parameter the
//! caller was itself handed at run time) is not constant here, and its call keeps the parameter.

use std::collections::{HashMap, HashSet};

use aipl_syntax::ast::{Callee, ConcreteType};
use aipl_syntax::typed::{TExpr, TExprKind};

use crate::typed_util::{collect_body_binders, each_child_mut, references_name, Typed};
use crate::{ConcreteFn, MonoProgram};

/// `program` with every call that hands a function a constant case calling a copy of the function
/// for that case instead, and the functions nothing calls any more dropped.
pub fn specialize_case_arguments_post_mono(
    program: &MonoProgram,
    entries: &HashSet<String>,
) -> MonoProgram {
    let mut specializer = Specializer {
        fns: program.fns.clone(),
        index: HashMap::new(),
        specialized: HashSet::new(),
        queue: Vec::new(),
    };
    for (i, f) in specializer.fns.iter().enumerate() {
        specializer.index.insert(f.name.clone(), i);
        specializer.queue.push(i);
    }
    while let Some(i) = specializer.queue.pop() {
        let mut body = (*specializer.fns[i].body).clone();
        if specializer.rewrite(&mut body) {
            specializer.fns[i].body = std::sync::Arc::new(body);
        }
    }
    if specializer.specialized.is_empty() {
        return program.clone();
    }
    // A function every one of whose calls named a case has no caller left, and neither has what
    // only it called: drop them until nothing more goes. An entry stays, since something outside
    // the program calls it, and so does a function that was uncalled before this pass.
    let mut fns = std::mem::take(&mut specializer.fns);
    let mut candidates = specializer.specialized.clone();
    while let Some(name) = candidates.iter().next().cloned() {
        candidates.remove(&name);
        let called = fns
            .iter()
            .any(|g| g.name != name && references_name(&g.body, &name));
        let Some(at) = fns.iter().position(|f| f.name == name) else {
            continue;
        };
        if called || entries.contains(&name) {
            continue;
        }
        let dropped = fns.remove(at);
        candidates.extend(
            fns.iter()
                .filter(|g| references_name(&dropped.body, &g.name))
                .map(|g| g.name.clone()),
        );
    }
    MonoProgram {
        fns,
        ..program.clone()
    }
}

struct Specializer {
    fns: Vec<ConcreteFn>,
    index: HashMap<String, usize>,
    /// The functions some copy was made from.
    specialized: HashSet<String>,
    /// The functions whose bodies are still to be read for calls naming a case.
    queue: Vec<usize>,
}

/// The tag a literal case argument names, when `arg` is one.
fn case_literal(arg: &Typed) -> Option<i64> {
    match (&arg.kind, &arg.ty) {
        (TExprKind::Int(tag), ConcreteType::Case(_)) => Some(*tag),
        _ => None,
    }
}

impl Specializer {
    /// Point each call in `e` that names a case at the copy of its callee for that case, making the
    /// copy if it is new. Whether anything changed.
    fn rewrite(&mut self, e: &mut Typed) -> bool {
        let mut changed = false;
        each_child_mut(e, &mut |child| changed |= self.rewrite(child));
        let TExprKind::Call {
            callee: callee @ Callee::User(_),
            args,
            ..
        } = &mut e.kind
        else {
            return changed;
        };
        let Some(&at) = self.index.get(callee.name()) else {
            return changed;
        };
        let special = self.named_cases(at, args);
        if special.is_empty() {
            return changed;
        }
        let name = format!(
            "{}$c{}",
            self.fns[at].name,
            special
                .iter()
                .map(|(i, tag)| format!("{i}_{tag}"))
                .collect::<Vec<_>>()
                .join("_")
        );
        if !self.index.contains_key(&name) {
            self.copy_for(at, &special, name.clone());
        }
        for (i, _) in special.iter().rev() {
            args.remove(*i);
        }
        *callee = Callee::User(name);
        true
    }

    /// The parameters of function `at` that `args` hand a literal case: their positions and tags.
    /// None for a parameter the body gives another meaning to by binding its name again.
    fn named_cases(&self, at: usize, args: &[Typed]) -> Vec<(usize, i64)> {
        let f = &self.fns[at];
        if f.params.len() != args.len() {
            return Vec::new();
        }
        let mut bound: HashSet<&str> = HashSet::new();
        collect_body_binders(&f.body, &mut |n| {
            bound.insert(n);
        });
        f.params
            .iter()
            .zip(args)
            .enumerate()
            .filter(|(_, (p, _))| {
                matches!(p.ty, ConcreteType::Case(_)) && !bound.contains(p.name.as_str())
            })
            .filter_map(|(i, (_, a))| Some((i, case_literal(a)?)))
            .collect()
    }

    /// The function `name`: function `at` without the parameters at `special`, which its body reads
    /// as the tags they were handed.
    fn copy_for(&mut self, at: usize, special: &[(usize, i64)], name: String) {
        let from = self.fns[at].clone();
        let mut body = (*from.body).clone();
        for (i, tag) in special {
            read_as_tag(&mut body, &from.params[*i].name, *tag);
        }
        let params = from
            .params
            .iter()
            .enumerate()
            .filter(|(i, _)| !special.iter().any(|(j, _)| j == i))
            .map(|(_, p)| p.clone())
            .collect();
        self.specialized.insert(from.name.clone());
        let copy = ConcreteFn {
            name: name.clone(),
            params,
            body: std::sync::Arc::new(body),
            ..from
        };
        self.index.insert(name, self.fns.len());
        self.queue.push(self.fns.len());
        self.fns.push(copy);
    }
}

/// `e` with each read of the name `parameter` the literal tag `tag`, keeping the type the read had.
fn read_as_tag(e: &mut Typed, parameter: &str, tag: i64) {
    if matches!(&e.kind, TExprKind::Ident(n) if n == parameter) {
        e.kind = TExprKind::Int(tag);
        return;
    }
    each_child_mut(e, &mut |child| read_as_tag(child, parameter, tag));
}

#[allow(dead_code)]
fn _assert_typed(_: &TExpr<ConcreteType>) {}
