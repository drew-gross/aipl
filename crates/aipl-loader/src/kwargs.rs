//! Keyword-argument expansion: rewrite every call so that keyword arguments
//! (`f(1, k = 2)`) and omitted keyword parameters (filled from their declared
//! defaults) become plain positional arguments.
//!
//! A parameter declared with a default (`fn f(a: i64, k: i64 = 3)`) is a
//! *keyword* parameter: it must come after every positional parameter, may only
//! be supplied by keyword at a call site, and is not part of the function's
//! type. This pass runs at the end of [`flatten`] — after names are resolved
//! through each file's import view, so callees are looked up by their final
//! (mangled) names — and it removes every [`ExprKind::KwArg`] node, so no later
//! pass (checker, monomorphizer, codegen) ever sees one.
//!
//! A default expression may itself call a function with keyword parameters, so
//! defaults are expanded recursively (memoized per function, with cycle
//! detection — `fn a(x: i64 = b())` / `fn b(y: i64 = a())` is an error).
//!
//! A default may also read the parameters declared **before** it —
//! `fn f(a: T, b: T = a)`. Splicing happens at the call site, where those
//! parameters don't exist as names, so each read is materialized as a `let`
//! binding of the parameter's name to the argument that call passes for it:
//! `f(x)` becomes `f(x, { let a: T = x; a })`. Ordinary scoping then does the
//! rest — a `let` inside the default shadows the parameter exactly as it did in
//! the declaration, and a caller's own `a` is untouched. An argument a default
//! reads is evaluated **once**: anything but a name or literal is hoisted into
//! its own binding around the call, along with every argument before it so the
//! left-to-right evaluation order the call site had is preserved. Only earlier
//! parameters are in scope, so a forward or self reference is rejected here
//! rather than silently resolving to something in the caller's scope.
//!
//! A **variant case** declares its payload the same way (`Circle(r: i64,
//! color: str = "red")`) and gets the same treatment: its constructor is
//! registered under the loader's variant-qualified `Case@Variant` name, which
//! is exactly what every construction call carries by now, so one set of rules
//! covers `f(1, k = 2)` and `Circle(1, color = "blue")` alike.
//!
//! [`flatten`]: super::load_queue

use std::collections::{HashMap, HashSet};

use aipl_syntax::ast::{
    Arity, Callee, Expr, ExprKind, FieldInit, Function, Item, LambdaParam, MatchArm, Param,
    Program, Signature, Type, VariantCase, VariantDecl,
};
use aipl_syntax::{Error, Span};

/// Expand keyword arguments (and fill omitted keyword parameters from their
/// defaults) in every function body, `.test` body, and default expression of
/// `program`, returning the rewritten program. Errors on any misuse at a call:
/// keyword arguments to a function without that keyword parameter,
/// duplicate/positional-after-keyword arguments, or a function with keyword
/// parameters used as a value. The declarations themselves were checked by the
/// parser (`params_of`).
pub(crate) fn expand_keyword_args(program: &Program, root_index: u32) -> Result<Program, Error> {
    // Builtins with keyword parameters (currently just `execute_program`'s
    // `args`) participate too: their calls are already rewritten to canonical
    // `__builtin_*` names by this point, and the info comes straight from the
    // single source of truth, `BUILTIN_SIGNATURES`. Seed them first; a user
    // item can never shadow a reserved `__builtin_*` name.
    let mut fns: HashMap<String, FnKwInfo> = builtin_kw_infos();
    for item in &program.items {
        match item {
            Item::Fn(f) => {
                fns.insert(f.name.text.clone(), FnKwInfo::from_sig(&f.sig));
            }
            // A variant case's constructor is a callee like any other: by now
            // every construction of it — bare `Circle(..)`, qualified
            // `Shape.Circle(..)`, or reached through an import — has been
            // rewritten to the variant-qualified `Case@Variant`, so that is the
            // name its keyword info is filed under.
            Item::Variant(v) => {
                for c in &v.cases {
                    let name = ctor_name(v, c);
                    let info = FnKwInfo::from_params(&case_params(c));
                    fns.insert(name, info);
                }
            }
            _ => {}
        }
    }

    let variants = program
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Variant(v) => Some((v.name.text.clone(), v.clone())),
            _ => None,
        })
        .collect();
    let case_params = program
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => {
                let mut at = f
                    .sig
                    .params
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| matches!(p.ty, Type::Case(_)));
                match (at.next(), at.next()) {
                    (Some((i, _)), None) => Some((f.name.text.clone(), i)),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    let mut cx = Expander {
        case_params,
        case_from_type_argument: false,
        variants,
        fns,
        defaults: HashMap::new(),
        expanding: Vec::new(),
        kw_tmps: 0,
        names: aipl_syntax::Names::new(),
        current_fn: String::new(),
        current_arms: Vec::new(),
        keyword_uses: Vec::new(),
    };

    let items = program
        .items
        .iter()
        .map(|item| {
            // A case's defaults are expanded and stored back for the same
            // reason a keyword parameter's are: the declaration keeps a copy
            // the checker reads, and it must not hold an unexpanded call.
            if let Item::Variant(v) = item {
                let mut cases = v.cases.clone();
                for c in &mut cases {
                    let expanded = cx.expanded_defaults(&ctor_name(v, c))?;
                    for (slot, d) in c
                        .payload
                        .iter_mut()
                        .filter(|slot| slot.default.is_some())
                        .zip(expanded)
                    {
                        slot.default = Some(d);
                    }
                }
                return Ok(Item::Variant(VariantDecl { cases, ..v.clone() }));
            }
            let Item::Fn(f) = item else {
                return Ok(item.clone());
            };
            cx.current_fn = f.name.text.clone();
            cx.current_arms = f
                .sig
                .arm_params
                .iter()
                .map(|(arm, _)| arm.clone())
                .collect();
            // What the function holds, so the names expansion makes are unlike all of it.
            cx.names = aipl_syntax::Names::of_expr(&f.body);
            for p in &f.sig.params {
                cx.names.reserve(&p.name);
            }
            // Parameters are the body's locals: a function-typed parameter
            // named like a global function must not have that global's
            // keyword machinery applied to calls through it.
            let locals: HashSet<String> = f.sig.params.iter().map(|p| p.name.clone()).collect();
            let mut sig = f.sig.clone();
            // Store each keyword parameter's *expanded* default back into the
            // signature, so the checker never sees an unexpanded call inside
            // one.
            let expanded = cx.expanded_defaults(&f.name)?;
            for (p, d) in sig
                .params
                .iter_mut()
                .filter(|p| p.default.is_some())
                .zip(expanded)
            {
                p.default = Some(d);
            }
            Ok(Item::Fn(Function {
                name: f.name.clone(),
                visibility: f.visibility.clone(),
                sig,
                body: cx.expand_expr(&f.body, &locals)?,
                doc: f.doc.clone(),
            }))
        })
        .collect::<Result<_, _>>()?;
    // Expansion rewrites bodies only; the file map and the file's own
    // documentation are unchanged — but for the places keyword arguments were
    // written, which are gone from the tree once they are positional.
    let mut sources = program.sources.clone();
    for (in_fn, span, callee, param) in cx.keyword_uses {
        let index = aipl_syntax::source_position(&program.sources, &in_fn).unwrap_or(root_index);
        if let Some(source) = sources.get_mut(index as usize) {
            source.keyword_uses.push(aipl_syntax::ast::KeywordUse {
                span,
                callee,
                param,
            });
        }
    }
    Ok(Program {
        items,
        sources,
        doc: program.doc.clone(),
    })
}

/// What the expansion needs to know about one function: how many positional
/// parameters it declares, and its keyword parameters (name + declared
/// default), in declaration order.
struct FnKwInfo {
    /// The positional parameters' names (for the "passed a positional
    /// parameter by keyword" error); their count is the required positional
    /// argument count.
    positional: Vec<String>,
    kw: Vec<(String, Expr)>,
    /// Per keyword parameter, whether it was declared `k?: T = none` — see
    /// [`aipl_syntax::ast::Param::implicit_some`]. A supplied argument for one
    /// is wrapped in `some(..)` here, and an explicit `none` refused, so that by
    /// the time the call leaves this pass the two spellings are the same call.
    kw_implicit: Vec<bool>,
    /// Every parameter in declaration order, paired with the annotation to put
    /// on the call-site binding that stands in for it when a later default
    /// reads it — the parameter's declared type, so a bare literal argument
    /// flexes to a narrow width exactly as it would in argument position
    /// (`fn f(a: u8, b: u8 = a)`, called `f(5)`). `None` where the type isn't a
    /// runtime type yet — it mentions a type variable or `any`, and which type
    /// that is isn't known until monomorphization, so the binding is left to
    /// infer like the spread desugaring's generic case.
    params: Vec<(String, Option<Type>)>,
}

impl FnKwInfo {
    /// Split `sig`'s parameters into positional and keyword. The parser has already refused a
    /// declaration that does not fit (a positional parameter after a keyword one, a `k?: T`
    /// whose default is not `none`, a default reading a parameter declared after it), so what
    /// has a default is a keyword parameter and what has none is positional.
    fn from_sig(sig: &Signature) -> FnKwInfo {
        FnKwInfo::from_params(&sig.params)
    }

    /// [`FnKwInfo::from_sig`] over a bare parameter list — what a variant
    /// case's payload becomes (see [`case_params`]).
    fn from_params(sig_params: &[Param]) -> FnKwInfo {
        let mut kw: Vec<(String, Expr)> = Vec::new();
        let mut kw_implicit: Vec<bool> = Vec::new();
        let mut positional = Vec::new();
        for p in sig_params {
            match &p.default {
                Some(d) => {
                    kw.push((p.name.clone(), d.clone()));
                    kw_implicit.push(p.implicit_some);
                }
                None => positional.push(p.name.clone()),
            }
        }
        let params = sig_params
            .iter()
            .map(|p| {
                let ann = (!aipl_syntax::mentions_typevar(&p.ty)).then(|| p.ty.clone());
                (p.name.clone(), ann)
            })
            .collect();
        FnKwInfo {
            positional,
            kw,
            kw_implicit,
            params,
        }
    }
}

/// The name a variant case's constructor is called by after loader rewriting:
/// the variant-qualified `Case@Variant`. Shared so the registration and the
/// write-back agree on one spelling.
/// The builtins that take a case: `x.as_case::<Circle>()`, `xs.collect_arms::<Circle>()` and
/// `xs.partition_arms::<Circle>()` and `xs.reject_arms::<Circle>()`.
fn short_name(callee: &Callee) -> &str {
    callee.name().trim_start_matches("__builtin_")
}

fn ctor_name(v: &VariantDecl, c: &VariantCase) -> String {
    format!("{}@{}", c.name, v.name)
}

/// A variant case's payload slots as the parameter list its constructor takes,
/// so one set of rules — [`FnKwInfo::from_params`] and everything downstream of
/// it — covers a case and a function alike. An *unnamed* slot (`Circle(i64)`)
/// gets a synthetic name no source identifier can collide with: it exists only
/// so the slots line up positionally, and nothing can read it by name.
fn case_params(c: &VariantCase) -> Vec<Param> {
    c.payload
        .iter()
        .enumerate()
        .map(|(i, slot)| Param {
            doc: None,
            name_span: Default::default(),
            name: slot
                .name
                .clone()
                .unwrap_or_else(|| format!("{}{i}", aipl_syntax::CASE_SLOT_PREFIX)),
            ty: slot.ty.clone(),
            mutable: false,
            arity: if slot.returns_many {
                Arity::ReturnsMany
            } else {
                Arity::One
            },
            default: slot.default.clone(),
            implicit_some: slot.implicit_some,
        })
        .collect()
}

/// Keyword-parameter info for every builtin that declares one, keyed by the
/// canonical `__builtin_*` name its calls carry after loader rewriting. Parsed
/// from `BUILTIN_SIGNATURES` so a builtin gains a keyword parameter simply by
/// declaring a default there — no second list to keep in sync. Builtins with no
/// defaulted parameter are skipped (an all-positional call needs no info). The
/// AIPL-implemented builtins are not here: their files are files of the program,
/// so their functions are registered with its own.
fn builtin_kw_infos() -> HashMap<String, FnKwInfo> {
    let program = aipl_parser::parse(aipl_syntax::BUILTIN_SIGNATURES)
        .expect("builtin signatures are valid AIPL");
    let mut map = HashMap::new();
    for item in &program.items {
        let Item::Fn(f) = item else { continue };
        if f.sig.params.iter().any(|p| p.default.is_some()) {
            map.insert(f.name.text.clone(), FnKwInfo::from_sig(&f.sig));
        }
    }
    map
}

struct Expander {
    /// The position of the `Case<..>` parameter of each function that has one: the parameter
    /// a case written as a type argument stands for.
    case_params: HashMap<String, usize>,
    /// Set while the call a case written as a type argument became is expanded.
    case_from_type_argument: bool,
    /// Every declared variant, by name: which case a case written as a type argument is.
    variants: HashMap<String, VariantDecl>,
    /// The function whose body is being expanded, and the keyword arguments
    /// written in the program so far: in which function, where the name is
    /// written, which function it was passed to and for which parameter.
    current_fn: String,
    /// The arm parameters of that function: a case written as one of them is the parameter's own
    /// value, which the function was handed.
    current_arms: Vec<String>,
    keyword_uses: Vec<(String, Span, String, String)>,
    fns: HashMap<String, FnKwInfo>,
    /// Memoized *expanded* default expressions per function (in keyword
    /// parameter order) — a default may itself call functions with keyword
    /// parameters.
    defaults: HashMap<String, Vec<Expr>>,
    /// Functions whose defaults are currently being expanded, for cycle
    /// detection (a stack, so the error can show the cycle).
    expanding: Vec<String>,
    /// Serial number for the bindings `expand_call_args` hoists arguments into
    /// when a keyword parameter's default reads them.
    kw_tmps: usize,
    /// The supply of names for the bindings a default's reads are given, for the function being
    /// expanded.
    names: aipl_syntax::Names,
}

/// Whether `e` can be written into the call more than once for free: a name or
/// a literal has no side effect and no evaluation cost worth a binding, so a
/// default that reads it can mention it directly. Anything else is hoisted.
///
/// A lambda is a literal too — a value, with nothing to evaluate — and must
/// not be hoisted for a second reason: a `let`-bound lambda has no expected
/// type, so its untyped parameters have nothing to take a type from and the
/// checker rejects it, where the call position it was written in would have
/// typed them. (No default reads a function-typed parameter anyway.)
fn mentionable(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Ident(_)
            | ExprKind::Num(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Unit
            | ExprKind::None
            | ExprKind::Lambda(..)
    )
}

/// Whether this init is a `..base` struct spread rather than a named field.
fn is_spread(fi: &FieldInit) -> bool {
    matches!(fi.value.kind, ExprKind::Spread(_))
}

impl Expander {
    /// Refuse a struct literal whose `..base` spread the loader's spread pass (`spreads.aipl`)
    /// left as written. That pass expands every literal with exactly one spread, written first,
    /// into a declared struct, so what is left is the one with several spreads, one that is not
    /// first, or one into a struct that is not declared.
    fn refuse_struct_spread(name: &str, inits: &[FieldInit], span: &Span) -> Result<(), Error> {
        let Some(first_spread) = inits.iter().find(|fi| is_spread(fi)) else {
            return Ok(());
        };
        let message = if inits.iter().filter(|fi| is_spread(fi)).count() > 1 {
            return Err(Error::at(
                "a struct literal takes at most one \"..\" spread".to_string(),
                span.clone(),
            ));
        } else if !is_spread(&inits[0]) {
            "a \"..\" spread must come first in a struct literal, before the fields \
             that override it"
                .to_string()
        } else {
            format!("cannot spread into {name:?}: no such struct")
        };
        Err(Error::at(message, first_spread.value.span.clone()))
    }

    /// The keyword info of callee `name`, or `None` for a callee this pass
    /// knows nothing about (a Rust builtin with no defaults, a local binding).
    fn info(&mut self, callee: &Callee) -> Result<Option<&FnKwInfo>, Error> {
        Ok(self.fns.get(callee.name()))
    }

    /// The expanded default expressions of `name`'s keyword parameters, in
    /// declaration order. Memoized; errors on a cycle of defaults.
    fn expanded_defaults(&mut self, name: &str) -> Result<Vec<Expr>, Error> {
        if let Some(d) = self.defaults.get(name) {
            return Ok(d.clone());
        }
        if self.expanding.iter().any(|n| n == name) {
            let cycle: Vec<&str> = self
                .expanding
                .iter()
                .map(|n| display(n))
                .chain([display(name)])
                .collect();
            return Err(Error::msg(format!(
                "cycle in keyword-parameter defaults: {}",
                cycle.join(" -> ")
            )));
        }
        self.expanding.push(name.to_string());
        // The parameters declared before a default are its locals, exactly as
        // the whole parameter list is the body's: a name that is one refers to
        // the parameter, so a call through a function-typed parameter never
        // picks up the keyword machinery of a global of the same name.
        let (defaults, param_names): (Vec<Expr>, Vec<String>) = self
            .fns
            .get(name)
            .map(|info| {
                (
                    info.kw.iter().map(|(_, d)| d.clone()).collect(),
                    info.params.iter().map(|(n, _)| n.clone()).collect(),
                )
            })
            .unwrap_or_default();
        let npos = param_names.len() - defaults.len();
        let expanded: Result<Vec<Expr>, Error> = defaults
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let locals: HashSet<String> = param_names[..npos + i].iter().cloned().collect();
                self.expand_expr(d, &locals)
            })
            .collect();
        self.expanding.pop();
        let expanded = expanded?;
        self.defaults.insert(name.to_string(), expanded.clone());
        Ok(expanded)
    }

    /// Rewrite one call's argument list to plain positional form: validate the
    /// keyword arguments against `name`'s keyword parameters and fill each
    /// omitted one from its (expanded) default. `args` has already been
    /// expanded recursively; `span` is the call's, for errors.
    ///
    /// Returns the positional arguments plus the bindings to wrap around the
    /// call, outermost first — see [`Expander::fill_defaults`]. They are empty
    /// unless a spliced default reads a parameter.
    fn expand_call_args(
        &mut self,
        callee: &Callee,
        args: Vec<Expr>,
        span: &Span,
    ) -> Result<(Vec<Expr>, Vec<(String, Option<Type>, Expr)>), Error> {
        let name = callee.name();
        // Split the positional prefix from the keyword tail, rejecting a
        // positional argument after a keyword one.
        let mut positional: Vec<Expr> = Vec::new();
        let mut by_kw: Vec<(String, Expr, Span, bool, Option<Span>)> = Vec::new();
        for arg in args {
            match arg.kind {
                ExprKind::KwArg(k, v, fwd) => {
                    by_kw.push((k, *v, arg.span, fwd, arg.name_span.map(|written| *written)))
                }
                _ if by_kw.is_empty() => positional.push(arg),
                _ => {
                    return Err(Error::at(
                        "positional argument after a keyword argument".to_string(),
                        arg.span,
                    ));
                }
            }
        }

        // A callee without keyword parameters (including builtins, variant
        // constructors, and anything else not resolvable to a user function)
        // takes no keyword arguments; leave its (all-positional) call alone.
        let info = match self.info(callee)? {
            Some(info) if !info.kw.is_empty() => info,
            found => {
                if let Some((k, _, kspan, _, _)) = by_kw.first() {
                    // A known function whose parameter `k` exists but is
                    // positional gets the more specific message.
                    if found.is_some_and(|info| info.positional.iter().any(|p| p == k)) {
                        return Err(Error::at(
                            format!(
                                "parameter {k:?} of {} is positional (it has no default) \
                                 and cannot be passed by keyword",
                                describe(name),
                            ),
                            kspan.clone(),
                        ));
                    }
                    return Err(Error::at(
                        format!(
                            "{} has no keyword parameter {k:?} (a keyword parameter is one \
                             declared with a default, e.g. `k: i64 = 0`)",
                            describe(name)
                        ),
                        kspan.clone(),
                    ));
                }
                return Ok((positional, Vec::new()));
            }
        };

        if positional.len() != info.positional.len() {
            return Err(Error::at(
                format!(
                    "{} expects {} positional arg(s), got {} (its keyword parameter{} must \
                     be passed by keyword: {})",
                    describe(name),
                    info.positional.len(),
                    positional.len(),
                    if info.kw.len() == 1 { "" } else { "s" },
                    info.kw
                        .iter()
                        .map(|(k, _)| format!("{k:?}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                span.clone(),
            ));
        }

        // Match each keyword argument to a keyword parameter by name.
        let kw_names: Vec<&str> = info.kw.iter().map(|(k, _)| k.as_str()).collect();
        let mut supplied: Vec<Option<Expr>> = vec![None; kw_names.len()];
        let mut written_names: Vec<(Span, String)> = Vec::new();
        for (k, v, kspan, fwd, written) in by_kw {
            if let Some(written) = written.filter(|_| kw_names.contains(&k.as_str())) {
                written_names.push((written, k.clone()));
            }
            let Some(i) = kw_names.iter().position(|n| *n == k) else {
                // Naming a *positional* parameter gets its own message: only a
                // keyword parameter may be supplied by keyword.
                if info.positional.iter().any(|p| *p == k) {
                    return Err(Error::at(
                        format!(
                            "parameter {k:?} of {} is positional (it has no default) and \
                             cannot be passed by keyword",
                            describe(name),
                        ),
                        kspan,
                    ));
                }
                return Err(Error::at(
                    format!(
                        "{} has no keyword parameter {k:?}; its keyword parameter{} {}",
                        describe(name),
                        if kw_names.len() == 1 { " is" } else { "s are" },
                        kw_names
                            .iter()
                            .map(|k| format!("{k:?}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    kspan,
                ));
            };
            if supplied[i].is_some() {
                return Err(Error::at(
                    format!("duplicate keyword argument {k:?}"),
                    kspan,
                ));
            }
            // `k?=v` forwards an optional that the caller already holds. It is
            // the escape from the one thing the `k?: T` spelling cannot
            // otherwise say — a wrapper passing its own optional on — so it is
            // accepted only against such a parameter, where it means "this is
            // already the `T?`, do not wrap it".
            if fwd && !info.kw_implicit[i] {
                return Err(Error::at(
                    format!(
                        "{}: keyword parameter {k:?} is not declared \"{k}?: T\", so \"?=\" \
                         has nothing to forward — pass it as \"{k} = ..\"",
                        describe(name),
                    ),
                    kspan,
                ));
            }
            // A `k?: T = none` parameter is supplied as a bare `T`: the optional
            // is what *omitting* it yields, so the call site never spells one.
            // Wrapping here is the whole of the feature — after this pass the
            // call is indistinguishable from one written `k = some(v)` against a
            // `k: T? = none` parameter.
            supplied[i] = Some(if info.kw_implicit[i] && !fwd {
                if matches!(v.kind, ExprKind::None) {
                    return Err(Error::at(
                        format!(
                            "{}: keyword argument {k:?} cannot be \"none\" — leave it out \
                             instead, which is what yields none",
                            describe(name),
                        ),
                        v.span.clone(),
                    ));
                }
                // The mistake a reader of the old spelling makes. Left alone it
                // wraps to `T??` and reports a type nobody wrote.
                if matches!(&v.kind, ExprKind::Call(Callee::Some, a, _) if a.len() == 1) {
                    return Err(Error::at(
                        format!(
                            "{}: keyword argument {k:?} takes the value itself, not an \
                             optional — drop the \"some(..)\"",
                            describe(name),
                        ),
                        v.span.clone(),
                    ));
                }
                let span = v.span.clone();
                Expr::new(ExprKind::Call(Callee::Some, vec![v], false), span)
            } else {
                v
            });
        }

        let params = info.params.clone();
        for (written, param) in written_names {
            self.keyword_uses
                .push((self.current_fn.clone(), written, name.to_string(), param));
        }
        let defaults = self.expanded_defaults(name)?;
        Ok(self.fill_defaults(&params, positional, supplied, defaults, span))
    }

    /// Build the final positional argument list: each supplied argument in
    /// declaration order, with every omitted keyword parameter filled from its
    /// (expanded) default. The spliced expression keeps the default's own span,
    /// so an error inside it points at the declaration.
    ///
    /// A default may read the parameters declared before it. Those names don't
    /// exist at the call site, so each read becomes a `let` of the parameter's
    /// name around the default — `f(x)` with `fn f(a: T, b: T = a)` splices
    /// `{ let a: T = x; a }`. Scoping then behaves as it did in the
    /// declaration: a binder inside the default shadows the parameter, and the
    /// caller's own `a`, if it has one, is untouched.
    ///
    /// An argument that gets read is mentioned more than once, so it is
    /// evaluated **once**, into a binding wrapped around the call — as is every
    /// argument before it, since hoisting only some of them would reorder the
    /// side effects between them. A name or a literal needs no binding: it can
    /// be mentioned again for free.
    ///
    /// Returns the arguments and those bindings, outermost first.
    fn fill_defaults(
        &mut self,
        params: &[(String, Option<Type>)],
        positional: Vec<Expr>,
        supplied: Vec<Option<Expr>>,
        defaults: Vec<Expr>,
        span: &Span,
    ) -> (Vec<Expr>, Vec<(String, Option<Type>, Expr)>) {
        // Which parameters do the defaults actually spliced here read? A
        // supplied keyword argument replaces its default outright, so that
        // default's reads never happen and cost nothing.
        let mut reads: HashSet<String> = HashSet::new();
        for (s, d) in supplied.iter().zip(&defaults) {
            if s.is_none() {
                reads.extend(aipl_syntax::free_idents(d));
            }
        }
        let last_read = params
            .iter()
            .rposition(|(n, _)| reads.contains(n))
            .unwrap_or(0);
        let no_reads = reads.is_empty();

        let npos = positional.len();
        let mut bindings: Vec<(String, Option<Type>, Expr)> = Vec::new();
        // Parameter name -> the expression that reads its argument here.
        let mut arg_of: HashMap<&str, Expr> = HashMap::new();
        let mut out: Vec<Expr> = Vec::with_capacity(params.len());
        for (i, (pname, pty)) in params.iter().enumerate() {
            let arg = match positional.get(i) {
                Some(a) => a.clone(),
                None => match &supplied[i - npos] {
                    Some(v) => v.clone(),
                    None => {
                        let d = &defaults[i - npos];
                        let free = aipl_syntax::free_idents(d);
                        // The default is copied in as it is written, so what it holds is not
                        // free for the names made below.
                        self.names.reserve_expr(d);
                        // Each earlier parameter the default reads is bound to a
                        // name of its own, so neither the binding nor an argument
                        // a later binding evaluates can meet a caller's variable
                        // spelled like the parameter.
                        let read: Vec<(&String, &Option<Type>, &Expr, String)> = params[..i]
                            .iter()
                            .filter_map(|(n, ty)| {
                                let a = arg_of.get(n.as_str()).filter(|_| free.contains(n))?;
                                Some((n, ty, a, self.names.fresh("kw", n)))
                            })
                            .collect();
                        let renames = read
                            .iter()
                            .map(|(n, _, _, fresh)| ((*n).clone(), fresh.clone()))
                            .collect();
                        let body = aipl_syntax::rename_params(d, &renames);
                        read.into_iter()
                            .rev()
                            .fold(body, |body, (_, ty, a, fresh)| {
                                let bspan = body.span.clone();
                                Expr::new(
                                    ExprKind::Let(
                                        fresh,
                                        ty.clone(),
                                        Box::new(a.clone()),
                                        Box::new(body),
                                        false,
                                    ),
                                    bspan,
                                )
                            })
                    }
                },
            };
            let arg = if no_reads || i > last_read || mentionable(&arg) {
                arg
            } else {
                let tmp = format!("{}{}", aipl_syntax::KWARG_ARG_PREFIX, self.kw_tmps);
                self.kw_tmps += 1;
                bindings.push((tmp.clone(), pty.clone(), arg));
                Expr::new(ExprKind::Ident(tmp), span.clone())
            };
            if reads.contains(pname) {
                arg_of.insert(pname, arg.clone());
            }
            out.push(arg);
        }
        (out, bindings)
    }

    /// Structurally expand `e`: rewrite every call as [`expand_call_args`]
    /// describes, tracking `locals` so a call through (or a reference to) a
    /// local binding is never confused with a global function of the same name.
    /// The constructor a case written as a type argument names: `Circle` is the arm type of
    /// `Shape` (the variant less every other case), so what is left of the variant after the
    /// exclusions is the case, spelled as a constructor is.
    /// Where the `Case<..>` parameter of `callee` is, when it is a function that has exactly
    /// one: the builtins that take a case, and any function written with an `arm: Case<T>`.
    fn case_index(&self, callee: &Callee) -> Option<usize> {
        self.case_params.get(callee.name()).copied()
    }

    fn case_written_as_type(
        &self,
        callee: &Callee,
        ty: &Type,
        span: &Span,
    ) -> Result<String, Error> {
        // The arm parameter of the function being expanded: its case is the value it was handed,
        // which the function holds under the parameter's own name.
        if let Type::TypeVar(n) | Type::Named(n) = ty {
            if self.current_arms.contains(n) {
                return Ok(n.clone());
            }
        }
        // A case of a generic variant written without its arguments is left as its name.
        if let Type::Named(n) | Type::Generic(n, _) = ty {
            if n.contains('@') {
                return Ok(n.clone());
            }
        }
        let mut excluded: Vec<&str> = Vec::new();
        let mut base = ty;
        while let Type::Without(inner, aipl_syntax::ast::Exclusion::NamedCase(c)) = base {
            excluded.push(c);
            base = inner;
        }
        let variant = match base {
            Type::Named(n) | Type::Generic(n, _) => self.variants.get(n),
            _ => None,
        };
        let left: Vec<&VariantCase> = variant
            .map(|v| {
                v.cases
                    .iter()
                    .filter(|c| !excluded.contains(&&*c.name.text))
                    .collect()
            })
            .unwrap_or_default();
        match (variant, left.as_slice()) {
            (Some(v), [case]) => Ok(ctor_name(v, case)),
            _ => Err(Error::at(
                format!(
                    "{} takes one case of a variant as its type argument, as in `{}::<Circle>(..)`",
                    short_name(callee),
                    short_name(callee)
                ),
                span.clone(),
            )),
        }
    }

    fn expand_expr(&mut self, e: &Expr, locals: &HashSet<String>) -> Result<Expr, Error> {
        let with = |name: &str| -> HashSet<String> {
            let mut s = locals.clone();
            s.insert(name.to_string());
            s
        };
        // A loop binds its element and, in the two-binder form, its index; both
        // scope over the body.
        let with_loop = |name: &str, index: &Option<String>| -> HashSet<String> {
            let mut s = with(name);
            if let Some(i) = index {
                s.insert(i.clone());
            }
            s
        };
        let kind = match &e.kind {
            ExprKind::Num(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Unit
            | ExprKind::None => e.kind.clone(),
            // A shim binds functions by name (no call site to fill defaults at);
            // only its body can contain calls.
            ExprKind::Shim(effect, bindings, body) => ExprKind::Shim(
                effect.clone(),
                bindings.clone(),
                Box::new(self.expand_expr(body, locals)?),
            ),
            // A bare reference to a function with keyword parameters (passing
            // it as a value): there is no call site to fill defaults at, and a
            // function type has no keyword parameters, so reject it.
            ExprKind::Ident(name) => {
                if !locals.contains(name)
                    && self
                        .info(&Callee::resolve(name.clone()))?
                        .is_some_and(|info| !info.kw.is_empty())
                {
                    return Err(Error::at(
                        format!(
                            "{} has keyword parameters, so it cannot be passed as a \
                             function value",
                            describe(name)
                        ),
                        e.span.clone(),
                    ));
                }
                e.kind.clone()
            }
            // A keyword argument outside a call's argument list (the grammar
            // shares the argument list with array literals/patterns).
            ExprKind::KwArg(..) => {
                return Err(Error::at(
                    "a keyword argument is only valid in a function call's arguments".to_string(),
                    e.span.clone(),
                ));
            }
            ExprKind::Call(name, args, method_style) => {
                let from_type_argument = std::mem::take(&mut self.case_from_type_argument);
                // Expand within each argument first (a keyword argument's value
                // is expanded; the KwArg wrapper itself is handled below).
                //
                // The case a type argument wrote is a marker that picks one case, and nothing calls
                // it, so it is left as the constructor's name: expanding it would refuse a case with
                // keyword parameters as a function value, which it is not.
                let case_position = from_type_argument.then(|| self.case_index(name)).flatten();
                let args: Vec<Expr> = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| match &a.kind {
                        ExprKind::KwArg(k, v, fwd) => {
                            let v = self.expand_expr(v, locals)?;
                            Ok(Expr::rebuilt(
                                ExprKind::KwArg(k.clone(), Box::new(v), *fwd),
                                a,
                            ))
                        }
                        _ if case_position == Some(i) => Ok(a.clone()),
                        _ => self.expand_expr(a, locals),
                    })
                    .collect::<Result<_, _>>()?;
                if matches!(name, Callee::Local(_)) {
                    // A call through a function-typed local: function types
                    // have no keyword parameters.
                    if let Some(kw) = args.iter().find(|a| matches!(a.kind, ExprKind::KwArg(..))) {
                        return Err(Error::at(
                            format!(
                                "{:?} is a function value, and a function value takes no \
                                 keyword arguments",
                                name.name()
                            ),
                            kw.span.clone(),
                        ));
                    }
                    ExprKind::Call(name.clone(), args, *method_style)
                } else {
                    let (args, bindings) = self.expand_call_args(name, args, &e.span)?;
                    let call = ExprKind::Call(name.clone(), args, *method_style);
                    // An argument a spliced default reads is evaluated once,
                    // into a binding wrapped around the call.
                    bindings
                        .into_iter()
                        .rev()
                        .fold(Expr::new(call, e.span.clone()), |body, (n, ty, v)| {
                            Expr::new(
                                ExprKind::Let(n, ty, Box::new(v), Box::new(body), false),
                                e.span.clone(),
                            )
                        })
                        .kind
                }
            }
            ExprKind::Construct(name, inits) => {
                Self::refuse_struct_spread(name, inits, &e.span)?;
                ExprKind::Construct(
                    name.clone(),
                    inits
                        .iter()
                        .map(|fi| {
                            Ok(FieldInit {
                                name: fi.name.clone(),
                                value: self.expand_expr(&fi.value, locals)?,
                            })
                        })
                        .collect::<Result<_, Error>>()?,
                )
            }
            ExprKind::Field(obj, field) => {
                ExprKind::Field(Box::new(self.expand_expr(obj, locals)?), field.clone())
            }
            ExprKind::Match(scrutinee, arms) => {
                let new_arms = arms
                    .iter()
                    .map(|arm| {
                        let mut arm_locals = locals.clone();
                        for b in arm.pattern.bindings() {
                            arm_locals.insert(b.clone());
                        }
                        Ok(MatchArm {
                            written: arm.written.clone(),
                            pattern: arm.pattern.clone(),
                            body: self.expand_expr(&arm.body, &arm_locals)?,
                            span: arm.span.clone(),
                        })
                    })
                    .collect::<Result<_, Error>>()?;
                ExprKind::Match(Box::new(self.expand_expr(scrutinee, locals)?), new_arms)
            }
            // Same scoping as `Match`'s arms: the pattern's bindings are locals
            // for `arm.body` only, not `scrutinee` or `else_b`.
            ExprKind::IfLet(arm, scrutinee, else_b) => {
                let mut then_locals = locals.clone();
                for b in arm.pattern.bindings() {
                    then_locals.insert(b.clone());
                }
                let new_arm = MatchArm {
                    written: arm.written.clone(),
                    pattern: arm.pattern.clone(),
                    body: self.expand_expr(&arm.body, &then_locals)?,
                    span: arm.span.clone(),
                };
                ExprKind::IfLet(
                    Box::new(new_arm),
                    Box::new(self.expand_expr(scrutinee, locals)?),
                    Box::new(self.expand_expr(else_b, locals)?),
                )
            }
            ExprKind::If(c, t, f) => ExprKind::If(
                Box::new(self.expand_expr(c, locals)?),
                Box::new(self.expand_expr(t, locals)?),
                Box::new(self.expand_expr(f, locals)?),
            ),
            ExprKind::Let(name, ty, value, body, false) => ExprKind::Let(
                name.clone(),
                ty.clone(),
                Box::new(self.expand_expr(value, locals)?),
                Box::new(self.expand_expr(body, &with(name))?),
                false,
            ),
            ExprKind::Let(name, ty, value, body, true) => ExprKind::Let(
                name.clone(),
                ty.clone(),
                Box::new(self.expand_expr(value, locals)?),
                Box::new(self.expand_expr(body, &with(name))?),
                true,
            ),
            // The LHS is a place rooted at a local mut binding (idents/fields
            // only — no calls), so it needs no expansion.
            ExprKind::Assign(lhs, value, body) => ExprKind::Assign(
                lhs.clone(),
                Box::new(self.expand_expr(value, locals)?),
                Box::new(self.expand_expr(body, locals)?),
            ),
            ExprKind::For(var, index, iterable, body) => ExprKind::For(
                var.clone(),
                index.clone(),
                Box::new(self.expand_expr(iterable, locals)?),
                Box::new(self.expand_expr(body, &with_loop(var, index))?),
            ),
            ExprKind::While(cond, body) => ExprKind::While(
                Box::new(self.expand_expr(cond, locals)?),
                Box::new(self.expand_expr(body, locals)?),
            ),
            ExprKind::ArrayLit(elems) => ExprKind::ArrayLit(self.expand_all(elems, locals)?),
            ExprKind::SetLit(elems, o) => ExprKind::SetLit(self.expand_all(elems, locals)?, *o),
            ExprKind::TupleLit(elems) => ExprKind::TupleLit(self.expand_all(elems, locals)?),
            ExprKind::DictLit(pairs) => ExprKind::DictLit(
                pairs
                    .iter()
                    .map(|(k, v)| Ok((self.expand_expr(k, locals)?, self.expand_expr(v, locals)?)))
                    .collect::<Result<_, Error>>()?,
            ),
            ExprKind::Index(obj, index) => ExprKind::Index(
                Box::new(self.expand_expr(obj, locals)?),
                Box::new(self.expand_expr(index, locals)?),
            ),
            ExprKind::Slice(obj, start, end) => ExprKind::Slice(
                Box::new(self.expand_expr(obj, locals)?),
                Box::new(self.expand_expr(start, locals)?),
                end.as_ref()
                    .map(|x| Ok::<_, Error>(Box::new(self.expand_expr(x, locals)?)))
                    .transpose()?,
            ),
            ExprKind::Try(x) => ExprKind::Try(Box::new(self.expand_expr(x, locals)?)),
            // `x.as_case::<Circle>()`: the case written as a type argument is the constructor the
            // builtin has been taking as an argument.
            ExprKind::TypeArgs(x, tys) if matches!(&x.kind, ExprKind::Call(c, ..) if self.case_index(c).is_some()) =>
            {
                let ExprKind::Call(callee, args, method_style) = &x.kind else {
                    unreachable!("matched above")
                };
                let [ty] = tys.as_slice() else {
                    return Err(Error::at(
                        format!(
                            "{} takes the case as its one type argument, as in `{}::<Circle>(..)`",
                            short_name(callee),
                            short_name(callee)
                        ),
                        x.span.clone(),
                    ));
                };
                let case = self.case_written_as_type(callee, ty, &x.span)?;
                let mut with_case = args.clone();
                let at = self
                    .case_index(callee)
                    .unwrap_or(args.len())
                    .min(with_case.len());
                with_case.insert(at, Expr::new(ExprKind::Ident(case), x.span.clone()));
                let call = Expr {
                    kind: ExprKind::Call(callee.clone(), with_case, *method_style),
                    ..(**x).clone()
                };
                self.case_from_type_argument = true;
                return self.expand_expr(&call, locals);
            }
            // `is_case::<Square>` written as a value: a function named with its type arguments. A
            // function value is a single address, so the name becomes the lambda
            // `|a| is_case::<Square>(a)`, whose parameter types come from where it is passed and
            // whose call is instantiated with those arguments.
            ExprKind::TypeArgs(x, tys)
                if matches!(&x.kind, ExprKind::Ident(name)
                    if !locals.contains(name) && self.fns.contains_key(name.as_str())) =>
            {
                let ExprKind::Ident(name) = &x.kind else {
                    unreachable!("matched above")
                };
                let info = &self.fns[name.as_str()];
                if !info.kw.is_empty() {
                    return Err(Error::at(
                        format!(
                            "{} has keyword parameters, so it cannot be passed as a \
                             function value",
                            describe(name)
                        ),
                        e.span.clone(),
                    ));
                }
                let arity = info.positional.len();
                let params: Vec<LambdaParam> = (0..arity)
                    .map(|_| LambdaParam {
                        name: self.names.temp("argument"),
                        ty: None,
                        span: x.span.clone(),
                    })
                    .collect();
                let arguments = params
                    .iter()
                    .map(|p| Expr::new(ExprKind::Ident(p.name.clone()), x.span.clone()))
                    .collect();
                let call = Expr::new(
                    ExprKind::Call(Callee::resolve(name.clone()), arguments, false),
                    x.span.clone(),
                );
                let typed = Expr::new(
                    ExprKind::TypeArgs(Box::new(call), tys.clone()),
                    x.span.clone(),
                );
                let lambda = Expr {
                    kind: ExprKind::Lambda(params, Box::new(typed), Vec::new()),
                    ..e.clone()
                };
                return self.expand_expr(&lambda, locals);
            }
            ExprKind::TypeArgs(x, tys) => {
                ExprKind::TypeArgs(Box::new(self.expand_expr(x, locals)?), tys.clone())
            }
            ExprKind::Spread(x) => ExprKind::Spread(Box::new(self.expand_expr(x, locals)?)),
            ExprKind::Seq(a, b) => ExprKind::Seq(
                Box::new(self.expand_expr(a, locals)?),
                Box::new(self.expand_expr(b, locals)?),
            ),
            ExprKind::Return(x) => ExprKind::Return(Box::new(self.expand_expr(x, locals)?)),
            ExprKind::Lambda(params, body, captures) => {
                let mut inner = locals.clone();
                for p in params {
                    inner.insert(p.name.clone());
                }
                // The state a capture starts with is a name of the closure's own; what a
                // capture without one names belongs to the enclosing function.
                for c in captures.iter().filter(|c| c.init.is_some()) {
                    inner.insert(c.name.clone());
                }
                let captures = captures
                    .iter()
                    .map(|c| {
                        Ok(aipl_syntax::ast::Capture {
                            name: c.name.clone(),
                            init: c
                                .init
                                .as_ref()
                                .map(|i| self.expand_expr(i, locals))
                                .transpose()?,
                            span: c.span.clone(),
                        })
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                ExprKind::Lambda(
                    params.iter().map(LambdaParam::clone).collect(),
                    Box::new(self.expand_expr(body, &inner)?),
                    captures,
                )
            }
        };
        // `rebuilt`, not `new`: expanding keyword arguments rewrites the kind
        // in place and must keep the spans recorded on it.
        Ok(Expr::rebuilt(kind, e))
    }

    fn expand_all(&mut self, elems: &[Expr], locals: &HashSet<String>) -> Result<Vec<Expr>, Error> {
        elems.iter().map(|x| self.expand_expr(x, locals)).collect()
    }
}

/// A function's name as the user wrote it: the loader's cross-file mangling
/// (`__m3__foo` → `foo`) and the builtins' reserved prefix (`__builtin_len` →
/// `len`) both stripped, mirroring the checker's own `display`.
fn display(name: &str) -> &str {
    let name = super::unmangled_name(name);
    name.strip_prefix("__builtin_").unwrap_or(name)
}

/// How `name` is named in a diagnostic. A variant case's constructor carries
/// the loader's `Case@Variant` form (only constructors have an `@`), and is
/// described as the case it is rather than as a `fn` the source never declared.
fn describe(name: &str) -> String {
    match name.split_once('@') {
        Some((case, _)) => format!("variant case {case:?}"),
        None => format!("fn {:?}", display(name)),
    }
}
