//! Removal of the functions nothing reaches, on the pinned tree.

use std::collections::{HashMap, HashSet};

use aipl_syntax::typed::{TItem, TProgram};

use crate::typed_util::count_uses;

/// `program` less every function that none of its roots reaches. A root is `main`, the `check`
/// driver `__test_main`, or one of the `entries` the host calls by name. A function is reached
/// when a root, or a function reached, calls it or names it as a value (a shim's binding
/// included), and an AIPL-implemented builtin is always kept. A program with no root is returned as it is: any function of it may be called by
/// name from outside.
pub fn remove_unreachable_pinned(program: &TProgram, entries: &HashSet<String>) -> TProgram {
    let bodies: HashMap<&str, &aipl_syntax::typed::TFunction> = program
        .items
        .iter()
        .filter_map(|item| match item {
            TItem::Fn(f) => Some((f.name.text.as_str(), f)),
            _ => None,
        })
        .collect();
    let mut reached: HashSet<&str> = HashSet::new();
    let mut pending: Vec<&str> = bodies
        .keys()
        .copied()
        .filter(|name| *name == "main" || *name == "__test_main" || entries.contains(*name))
        .collect();
    if pending.is_empty() {
        return program.clone();
    }
    // An AIPL-implemented builtin is reached by calls a later pass writes (a fusion's target is
    // named by no source), so it stays for monomorphization to prune.
    pending.extend(bodies.keys().filter(|name| name.starts_with("__builtin_")));
    while let Some(name) = pending.pop() {
        if !reached.insert(name) {
            continue;
        }
        let f = bodies[name];
        let mut bound: HashSet<&str> = f.sig.params.iter().map(|p| p.name.as_str()).collect();
        let mut uses: HashMap<&str, usize> = HashMap::new();
        count_uses(&f.body, &mut bound, &mut uses);
        pending.extend(uses.keys().filter(|used| bodies.contains_key(**used)));
    }
    TProgram {
        items: program
            .items
            .iter()
            .filter(|item| match item {
                TItem::Fn(f) => reached.contains(f.name.text.as_str()),
                _ => true,
            })
            .cloned()
            .collect(),
        ..program.clone()
    }
}
