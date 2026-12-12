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
    Program, SetOrder, Signature, SpanStr, Type, VariantCase, VariantDecl,
};
use aipl_syntax::{Error, Span};

/// Expand keyword arguments (and fill omitted keyword parameters from their
/// defaults) in every function body, `.test` body, and default expression of
/// `program`, returning the rewritten program. Errors on any misuse: a
/// positional parameter following a keyword parameter, keyword arguments to a
/// function without that keyword parameter, duplicate/positional-after-keyword
/// arguments, or a function with keyword parameters used as a value.
pub(crate) fn expand_keyword_args(program: &Program, root_index: u32) -> Result<Program, Error> {
    // Builtins with keyword parameters (currently just `execute_program`'s
    // `args`) participate too: their calls are already rewritten to canonical
    // `__builtin_*` names by this point, and the info comes straight from the
    // single source of truth, `BUILTIN_SIGNATURES`. Seed them first; a user
    // item can never shadow a reserved `__builtin_*` name.
    let mut fns: HashMap<String, FnKwInfo> = builtin_kw_infos()?;
    for item in &program.items {
        match item {
            Item::Fn(f) => {
                fns.insert(f.name.text.clone(), FnKwInfo::from_sig(&f.name, &f.sig)?);
            }
            // A variant case's constructor is a callee like any other: by now
            // every construction of it — bare `Circle(..)`, qualified
            // `Shape.Circle(..)`, or reached through an import — has been
            // rewritten to the variant-qualified `Case@Variant`, so that is the
            // name its keyword info is filed under.
            Item::Variant(v) => {
                for c in &v.cases {
                    let name = ctor_name(v, c);
                    let info = FnKwInfo::from_params(&name, &case_params(c))?;
                    fns.insert(name, info);
                }
            }
            _ => {}
        }
    }

    let struct_fields = program
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(s) => Some((
                s.name.text.clone(),
                (
                    s.fields.iter().map(|f| f.name.text.clone()).collect(),
                    s.is_generic(),
                ),
            )),
            _ => None,
        })
        .collect();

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
        spreads: 0,
        struct_fields,
        struct_spreads: 0,
        kw_tmps: 0,
        names: aipl_syntax::Names::new(),
        current_fn: String::new(),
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
    /// Split `sig`'s parameters into positional and keyword, enforcing the two
    /// declaration rules: once a parameter has a default, every later one must
    /// too (keyword parameters come last), and a default may only read
    /// parameters declared *before* it.
    fn from_sig(name: &str, sig: &Signature) -> Result<FnKwInfo, Error> {
        FnKwInfo::from_params(name, &sig.params)
    }

    /// [`FnKwInfo::from_sig`] over a bare parameter list — what a variant
    /// case's payload becomes (see [`case_params`]).
    fn from_params(name: &str, sig_params: &[Param]) -> Result<FnKwInfo, Error> {
        let mut kw: Vec<(String, Expr)> = Vec::new();
        let mut kw_implicit: Vec<bool> = Vec::new();
        let mut positional = Vec::new();
        for p in sig_params {
            match &p.default {
                Some(d) => {
                    kw.push((p.name.clone(), d.clone()));
                    kw_implicit.push(p.implicit_some);
                }
                None => {
                    if let Some((kw_name, kw_default)) = kw.last() {
                        return Err(Error::at(
                            format!(
                                "{}: parameter {:?} has no default but follows keyword \
                                 parameter {kw_name:?}; parameters with defaults must come last",
                                describe(name),
                                p.name
                            ),
                            kw_default.span.clone(),
                        ));
                    }
                    positional.push(p.name.clone());
                }
            }
        }
        // A `k?: T` parameter's default is not a free choice: the form's whole
        // meaning is "leaving the argument out yields `none`", so any other
        // default would be a value of `T?` no call site can spell — supplying
        // the parameter passes a bare `T`, and `?=` passes an optional the
        // caller already holds. Checked here rather than in the parser because
        // it is a rule about the declaration, not about its shape — the grammar
        // accepts the syntax and says nothing about which default is legal.
        for p in sig_params {
            if !p.implicit_some {
                continue;
            }
            let Some(d) = &p.default else { continue };
            if !matches!(d.kind, aipl_syntax::ast::ExprKind::None) {
                return Err(Error::at(
                    format!(
                        "{}: parameter {:?} is declared \"{}?: T\", so its default must be \
                         \"none\" — that is what leaving the argument out yields; write \
                         \"{}: T = <default>\" for a parameter whose default a caller can \
                         also pass",
                        describe(name),
                        p.name,
                        p.name,
                        p.name,
                    ),
                    d.span.clone(),
                ));
            }
        }
        // A default is filled in at the call site from the arguments that call
        // passes, so it can only read parameters already decided there: the
        // ones declared before it. A reference to itself or to a later
        // parameter has nothing to bind to — and left alone it would resolve to
        // whatever the *caller* happens to have in scope under that name — so
        // it is refused here, where the declaration is what the span points at.
        for (i, p) in sig_params.iter().enumerate() {
            let Some(d) = &p.default else { continue };
            let free = aipl_syntax::free_idents(d);
            let Some(later) = sig_params[i..].iter().find(|q| free.contains(&q.name)) else {
                continue;
            };
            let relation = if later.name == p.name {
                "itself".to_string()
            } else {
                format!("parameter {:?}, which is declared after it", later.name)
            };
            return Err(Error::at(
                format!(
                    "{}: the default for parameter {:?} reads {relation} — a default may \
                     only read parameters declared before it",
                    describe(name),
                    p.name
                ),
                d.span.clone(),
            ));
        }
        let params = sig_params
            .iter()
            .map(|p| {
                let ann = (!aipl_syntax::mentions_typevar(&p.ty)).then(|| p.ty.clone());
                (p.name.clone(), ann)
            })
            .collect();
        Ok(FnKwInfo {
            positional,
            kw,
            kw_implicit,
            params,
        })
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

fn takes_case(callee: &Callee) -> bool {
    matches!(
        callee,
        Callee::AsCase | Callee::CollectArms | Callee::PartitionArms | Callee::RejectArms
    )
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
fn builtin_kw_infos() -> Result<HashMap<String, FnKwInfo>, Error> {
    let program = aipl_parser::parse(aipl_syntax::BUILTIN_SIGNATURES)
        .expect("builtin signatures are valid AIPL");
    let mut map = HashMap::new();
    for item in &program.items {
        let Item::Fn(f) = item else { continue };
        if f.sig.params.iter().any(|p| p.default.is_some()) {
            map.insert(f.name.text.clone(), FnKwInfo::from_sig(&f.name, &f.sig)?);
        }
    }
    Ok(map)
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
    keyword_uses: Vec<(String, Span, String, String)>,
    fns: HashMap<String, FnKwInfo>,
    /// Memoized *expanded* default expressions per function (in keyword
    /// parameter order) — a default may itself call functions with keyword
    /// parameters.
    defaults: HashMap<String, Vec<Expr>>,
    /// Functions whose defaults are currently being expanded, for cycle
    /// detection (a stack, so the error can show the cycle).
    expanding: Vec<String>,
    /// Serial number for the synthetic bindings `desugar_spread` introduces, so
    /// nested array literals each get their own accumulator.
    spreads: usize,
    /// Per struct: its field names in declaration order — what a `..base` struct
    /// spread expands to — and whether it is a generic template. Only *names* are
    /// needed for the expansion, so a generic struct contributes its template's
    /// list: every instance of `Box<T>` has the same fields, and which instance
    /// this is isn't known until monomorphization. The generic flag decides
    /// whether the expansion can pin the operand's type (see
    /// `desugar_struct_spread`).
    struct_fields: HashMap<String, (Vec<String>, bool)>,
    /// Serial number for the binding `desugar_struct_spread` introduces when the
    /// spread operand isn't already a plain name.
    struct_spreads: usize,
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

/// `#{..a, x, y, ..b}` as `#{}.union(a).union(#{x, y}).union(b)`: the literal's
/// leading plain elements seed the set, which gives it the literal's order, and
/// each later spread operand — or run of plain elements, as a set of their own —
/// is unioned in. `union` takes any set of the element type on its right, so an
/// operand's own order does not matter; the receiver keeps the literal's.
///
/// Each operand appears once, and the unions nest left to right, so the operands
/// are evaluated in the order they are written.
fn desugar_set_spread(elems: Vec<Expr>, order: SetOrder, span: Span) -> ExprKind {
    let is_spread = |x: &Expr| matches!(x.kind, ExprKind::Spread(_));
    let lead = elems.iter().take_while(|x| !is_spread(x)).count();
    let mut elems = elems.into_iter();
    let seed: Vec<Expr> = elems.by_ref().take(lead).collect();
    let mut acc = Expr::new(ExprKind::SetLit(seed, order), span.clone());
    let mut rest = elems.peekable();
    while let Some(elem) = rest.next() {
        let operand = match elem.kind {
            ExprKind::Spread(inner) => *inner,
            _ => {
                let mut run = vec![elem];
                while let Some(next) = rest.next_if(|x| !is_spread(x)) {
                    run.push(next);
                }
                let run_span = run[0].span.clone();
                Expr::new(ExprKind::SetLit(run, SetOrder::Unordered), run_span)
            }
        };
        let operand_span = operand.span.clone();
        acc = Expr::new(
            ExprKind::Call(Callee::Union, vec![acc, operand], false),
            operand_span,
        );
    }
    acc.kind
}

/// Whether this init is a `..base` struct spread rather than a named field.
/// The `Spread` value is what identifies it (the name is empty and carries no
/// meaning) — see the `FieldInit` build action in `aipl-parser`.
fn is_spread(fi: &FieldInit) -> bool {
    matches!(fi.value.kind, ExprKind::Spread(_))
}

/// How long the sequence `e` produces is, as an expression that does **not**
/// evaluate `e` — or `None` when there is no such expression.
///
/// This is what lets an array literal's spread be sized and copied without
/// being evaluated twice (`desugar_spread`). The length is needed before the
/// allocation and the elements after it, so either the length can be had some
/// other way or the operand has to be evaluated into a binding first; this
/// decides which.
///
/// "Does not evaluate `e`" is the whole requirement, and it is met by reaching
/// a leaf that answers without running anything:
///
/// - a **name**, whose length is a read. Reading one twice is free and cannot
///   have an effect, and nothing in an array literal can write it — an
///   expression may not assign (see the statement/expression rule), so the
///   elements around it cannot change what it holds. A field chain rooted at a
///   name is the same read, one indirection further.
/// - an **array literal** with no spread of its own, whose length is how many
///   elements are written. It evaluates none of them: the copy still does that,
///   exactly once.
///
/// and from there through the calls whose result is as long as their receiver
/// ([`Callee::preserves_length`]), which is the row that matters in practice:
/// `[..xs.map(f)]` sizes itself from `len(xs)`, so `f` runs once per element
/// rather than twice.
///
/// Anything else — a call, a slice, an index — answers `None`, and the operand
/// is bound instead. Being wrong in that direction costs a binding; being wrong
/// in the other would evaluate something twice.
fn cheap_len(e: &Expr) -> Option<Expr> {
    let len = |x: &Expr| {
        Expr::new(
            ExprKind::Call(Callee::SpreadLen, vec![x.clone()], true),
            e.span.clone(),
        )
    };
    match &e.kind {
        ExprKind::Ident(_) => Some(len(e)),
        ExprKind::Field(..) if is_name_path(e) => Some(len(e)),
        ExprKind::ArrayLit(elems) => elems
            .iter()
            .all(|x| !matches!(x.kind, ExprKind::Spread(_)))
            .then(|| Expr::new(ExprKind::Num(elems.len() as i64), e.span.clone())),
        ExprKind::Call(callee, args, _) if callee.preserves_length() => cheap_len(args.first()?),
        _ => None,
    }
}

/// Whether `e` is a spread operand the folder (`fold_extends` in `aipl-mono`) walks rather than
/// builds: `xs.map(f)`, `xs.filter(p)`, `xs.filter_map(p, f)` and `xss.join()` (with `map(f)`
/// before it, once fused, the usual form).
///
/// A call with keyword parameters, which `join` has, arrives with the arguments it hoisted
/// bound by `let`s around it; those are looked through.
fn is_walked(e: &Expr) -> bool {
    let mut core = e;
    while let ExprKind::Let(name, _, _, body, false) = &core.kind {
        if !name.starts_with(aipl_syntax::KWARG_ARG_PREFIX) {
            return false;
        }
        core = body;
    }
    matches!(
        &core.kind,
        ExprKind::Call(
            Callee::Map | Callee::Filter | Callee::FilterMap | Callee::Join,
            ..
        )
    )
}

/// How many elements a spread operand adds at most, when that can be read off a name or a
/// literal without running anything: [`cheap_len`], and for `xs.filter(p)` / `xs.filter_map(p, f)`
/// the length of `xs`, which they can only shorten. What a literal reserves, so it only has
/// to be a bound; appending past it grows the array.
fn max_len(e: &Expr) -> Option<Expr> {
    match &e.kind {
        ExprKind::Call(Callee::Filter | Callee::FilterMap, args, _) => cheap_len(args.first()?),
        _ => cheap_len(e),
    }
}

/// Whether `e` is a name or a chain of field reads rooted at one — a *place*
/// that is read rather than computed, and so free to read again.
fn is_name_path(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Ident(_) => true,
        ExprKind::Field(base, _) => is_name_path(base),
        _ => false,
    }
}

impl Expander {
    /// Replace a struct spread — `T { ..base, a: 1 }` — with the fields it
    /// stands for: every field of `T` the literal does not give explicitly is
    /// read off `base`. So with `struct T { a: i64, b: i64, c: i64 }`,
    ///
    /// ```text
    /// T { ..base, a: 1 }  =>  T { a: 1, b: base.b, c: base.c }
    /// ```
    ///
    /// Done here, in the loader, for the same reason the array spread is: it
    /// runs before the checker, so nothing downstream — checker, monomorphizer,
    /// codegen — ever sees a spread, and the rule lives in exactly one place.
    /// Only field *names* are needed, which is why a generic struct can be
    /// expanded from its template (see `struct_fields`).
    ///
    /// **The operand is evaluated once.** A spread of anything but a plain name
    /// is bound to a synthetic `let` first, because the expansion mentions it
    /// once per field — `T { ..f() }` must not call `f` three times.
    ///
    /// Returns the rewritten init list plus the binding to wrap around the
    /// construct — `(name, operand, type annotation)` — or `None` when there was
    /// no spread.
    fn desugar_struct_spread(
        &mut self,
        name: &str,
        inits: &[FieldInit],
        span: &Span,
    ) -> Result<(Vec<FieldInit>, Option<(String, Expr, Option<Type>)>), Error> {
        let spreads = inits.iter().filter(|fi| is_spread(fi)).count();
        if spreads == 0 {
            return Ok((inits.to_vec(), None));
        }
        // One spread, written first. Both restrictions exist so the literal has
        // exactly one reading: two spreads would have to be ordered against each
        // other, and a trailing spread reads as "and the rest from base" while
        // this one means "start from base, then override" — the same text with
        // two plausible meanings. Requiring it first makes the override
        // direction unambiguous at a glance.
        if spreads > 1 {
            return Err(Error::at(
                "a struct literal takes at most one \"..\" spread".to_string(),
                span.clone(),
            ));
        }
        if !is_spread(&inits[0]) {
            return Err(Error::at(
                "a \"..\" spread must come first in a struct literal, before the fields \
                 that override it"
                    .to_string(),
                inits
                    .iter()
                    .find(|fi| is_spread(fi))
                    .map_or_else(|| span.clone(), |fi| fi.value.span.clone()),
            ));
        }
        let ExprKind::Spread(base) = &inits[0].value.kind else {
            unreachable!("is_spread matched")
        };
        let sspan = inits[0].value.span.clone();
        let Some((field_names, generic)) = self.struct_fields.get(name).cloned() else {
            return Err(Error::at(
                format!("cannot spread into {name:?}: no such struct"),
                sspan,
            ));
        };
        let given = &inits[1..];
        // The operand is always bound, for two reasons. It is evaluated *once*,
        // however many fields it stands for — the expansion mentions it per
        // field, so `T { ..f() }` must not call `f` three times. And the binding
        // carries the type annotation that makes the spread same-type: a spread
        // copies fields from another value of *this* struct, so `FmtError { ..e }`
        // where `e` is a `LexError` is rejected even though the fields line up.
        // Two structs that merely coincide in shape are not interchangeable, and
        // a spread that crossed between them would silently change meaning the
        // moment either one gained or renamed a field.
        //
        // A generic target can't be annotated — `Box` names a template, not a
        // type, and its instance isn't known until monomorphization — so those
        // are bound without one. Their field *types* are still checked against
        // the instance, which catches a mismatched instance (`Box<str>` into
        // `Box<i64>`); what it doesn't catch is a different struct that happens
        // to share the field names.
        let k = self.struct_spreads;
        self.struct_spreads += 1;
        let tmp = format!("{}{k}", aipl_syntax::SPREAD_BASE_PREFIX);
        let base_ref = Expr::new(ExprKind::Ident(tmp.clone()), sspan.clone());
        let ann = if generic {
            None
        } else {
            Some(Type::Named(name.to_string()))
        };
        let binding = Some((tmp, (**base).clone(), ann));
        // Definition order, explicit fields winning over the spread. A field the
        // struct doesn't declare is left in place for the checker to reject, so
        // the diagnostic for a typo'd field name is the usual one.
        let mut out: Vec<FieldInit> = Vec::with_capacity(field_names.len());
        for fname in &field_names {
            match given.iter().find(|fi| fi.name.as_str() == fname.as_str()) {
                Some(fi) => out.push(fi.clone()),
                None => out.push(FieldInit {
                    name: SpanStr::synthetic(fname.clone()),
                    value: Expr::new(
                        ExprKind::Field(Box::new(base_ref.clone()), fname.clone()),
                        sspan.clone(),
                    ),
                }),
            }
        }
        for fi in given {
            if !field_names.contains(&fi.name.text) {
                out.push(fi.clone());
            }
        }
        Ok((out, binding))
    }

    /// Rewrite an array literal containing one or more `..xs` elements into a
    /// block that builds the array in one pre-sized allocation:
    ///
    /// ```text
    /// [..a, b, ..c, d]
    ///   =>  mut $s = __aipl_arr_reserve(a, 2 + len(c));
    ///       set $s = __aipl_arr_append($s, b);
    ///       set $s = __aipl_arr_concat($s, c);
    ///       set $s = __aipl_arr_append($s, d);
    ///       $s
    /// ```
    ///
    /// The literal's final length is known here — a constant for the plain
    /// elements plus each spread operand's length — so `reserve` sizes the
    /// buffer exactly once instead of growing it.
    ///
    /// # Each element is evaluated once
    ///
    /// Which means a spread operand is *needed* twice: the size expression
    /// above wants its length and the `concat` wants its elements. Writing the
    /// operand into both is only correct when evaluating it twice is free, and
    /// this used to do it unconditionally — so `[..a(), ..b()]` called `b`
    /// twice, and a recursive producer like `builtin_grammar.aipl`'s `group_styles`
    /// paid for its whole subtree twice per level.
    ///
    /// So the length comes from [`cheap_len`] when it can, which is what the
    /// shape above shows: `len(c)` reads a name, and `..xs.map(f)` likewise
    /// sizes itself from `len(xs)` without running `f`. When it cannot — the
    /// operand is a call, a slice, anything computed — **every** element is
    /// evaluated into a binding first and the block is built from those:
    ///
    /// ```text
    /// [p(), ..q(), r()]
    ///   =>  let $s0 = p(); let $s1 = q(); let $s2 = r();
    ///       mut $s = __aipl_arr_reserve([$s0], 1 + len($s1));
    ///       set $s = __aipl_arr_concat($s, $s1);
    ///       set $s = __aipl_arr_append($s, $s2);
    ///       $s
    /// ```
    ///
    /// All of them or none, never a mix: binding an element moves its
    /// evaluation to the front of the block, so hoisting only the operands
    /// would reorder them against the plain elements left in place. Hoisting
    /// everything instead gives exactly the order the literal is written in,
    /// which is more than the old shape managed even when it was not
    /// duplicating anything. The bindings a single read makes redundant are
    /// substituted straight back out by `inline_single_use_bindings`, so a
    /// literal with no effects to order pays nothing for them. `reserve` also hands back a
    /// *uniquely owned* block (reusing the seed's allocation when its refcount
    /// is 1, else copying into a right-sized one), which is what lets the
    /// appends after it write in place without consulting the static
    /// exclusivity analysis — that analysis does not recognize this shape, so
    /// a push-based build copied the whole accumulator per element.
    ///
    /// The seed is the literal's leading run: the first spread's operand when
    /// the literal opens with `..`, otherwise an array literal of the plain
    /// elements before the first spread. Seeding from `[]` instead would leave
    /// the element type as the untyped-empty `__none__`, which codegen refuses
    /// to grow with a `char` (see `arrays/push/err_push_char_from_empty`).
    ///
    /// The intrinsics are emitted under canonical `__builtin_*` names, after
    /// import resolution — so spread syntax needs no `import { push }`. They
    /// are also emitted unconditionally: this pass runs before type checking,
    /// so it cannot know the element representation. Codegen does, and routes
    /// `char[]`/`bool[]` back to the ordinary push lowering.
    fn desugar_spread(&mut self, elems: Vec<Expr>, span: Span) -> ExprKind {
        let k = self.spreads;
        self.spreads += 1;
        let node = |kind| Expr::new(kind, span.clone());

        // A literal that opens with a plain element and spreads a `map`/`filter`/`filter_map`/`join`
        // is built in place instead: an array of the leading elements, room for the rest, and
        // each later element written into it as a mutating call. A walked operand is then one
        // call (`extend_map` and its siblings) that appends as it produces, where the
        // block below would build the operand's array and copy it in.
        //
        // Every operand stays where it is written, in order, because each call runs in turn on
        // the one array; nothing is hoisted, since no length is needed before the first
        // append. The room reserved is a bound (`max_len`), and appending past it grows.
        if !matches!(elems[0].kind, ExprKind::Spread(_))
            && elems
                .iter()
                .any(|e| matches!(&e.kind, ExprKind::Spread(inner) if is_walked(inner)))
        {
            return self.desugar_spread_in_place(&elems, span, k);
        }

        // Every spread operand is needed twice: once to size the one
        // allocation, once to copy from. Which of the two forms below is used
        // depends on whether that is free.
        //
        // It is all of one or all of the other, never a mix. Binding an element
        // moves its evaluation to the front of the block, so hoisting *some*
        // elements would reorder them against the ones left in place — and the
        // whole point of hoisting is the literal whose elements are worth
        // ordering.
        let measurable = elems.iter().all(|e| match &e.kind {
            ExprKind::Spread(inner) => cheap_len(inner).is_some(),
            _ => true,
        });
        let (bindings, elems) = match measurable {
            true => (Vec::new(), elems),
            false => {
                let bound: Vec<(String, Expr)> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| (format!("__spread${k}_{i}"), e.clone()))
                    .collect();
                // Each element reads as its binding — a spread of the binding
                // where the element was a spread, so the shape below is the one
                // it would have built anyway.
                let reads = bound
                    .iter()
                    .zip(&elems)
                    .map(|((name, _), e)| {
                        let read = Expr::new(ExprKind::Ident(name.clone()), e.span.clone());
                        match &e.kind {
                            ExprKind::Spread(_) => {
                                Expr::new(ExprKind::Spread(Box::new(read)), e.span.clone())
                            }
                            _ => read,
                        }
                    })
                    .collect();
                // The operand of a `Spread` is what gets bound, not the
                // `Spread` node, which is not an expression of its own.
                let bound = bound
                    .into_iter()
                    .map(|(name, e)| match e.kind {
                        ExprKind::Spread(inner) => (name, *inner),
                        _ => (name, e),
                    })
                    .collect::<Vec<_>>();
                (bound, reads)
            }
        };

        let acc = format!("__spread${k}");
        let acc_ref = || node(ExprKind::Ident(acc.clone()));

        // The seed, and the elements still to be appended after it.
        let (seed, rest) = match &elems[0].kind {
            ExprKind::Spread(inner) => ((**inner).clone(), &elems[1..]),
            _ => {
                let n = elems
                    .iter()
                    .position(|x| matches!(x.kind, ExprKind::Spread(_)))
                    .unwrap_or(elems.len());
                (node(ExprKind::ArrayLit(elems[..n].to_vec())), &elems[n..])
            }
        };

        // How much `rest` adds: one per plain element, the operand's length per
        // spread, summed left to right onto the constant.
        let plain = rest
            .iter()
            .filter(|x| !matches!(x.kind, ExprKind::Spread(_)))
            .count();
        // A bare literal, not a `u64(..)` conversion (that form is gone): this
        // desugaring only runs for a literal that *has* a spread, so the count is
        // always summed with at least one length below and flexes to its `u64`.
        let mut extra = node(ExprKind::Num(plain as i64));
        for elem in rest {
            let ExprKind::Spread(inner) = &elem.kind else {
                continue;
            };
            // `cheap_len` where it has an answer, which is every spread here
            // when nothing was hoisted; a plain `len` of the binding otherwise,
            // the binding being a bare name and so cheap by construction.
            let len = cheap_len(inner).unwrap_or_else(|| {
                Expr::new(
                    ExprKind::Call(Callee::SpreadLen, vec![(**inner).clone()], true),
                    elem.span.clone(),
                )
            });
            extra = Expr::new(
                ExprKind::Call(Callee::WrappingAdd, vec![extra, len], false),
                elem.span.clone(),
            );
        }

        // `set <acc> = <intrinsic>(<acc>, <arg>);` then `rest`.
        let step = |f: Callee, arg: Expr, rest: Expr, span: &Span| {
            let call = Expr::new(ExprKind::Call(f, vec![acc_ref(), arg], false), span.clone());
            Expr::new(
                ExprKind::Assign(Box::new(acc_ref()), Box::new(call), Box::new(rest)),
                span.clone(),
            )
        };

        // Fold the trailing elements in from the right onto the block's value.
        let body = rest.iter().rev().fold(acc_ref(), |rest, elem| {
            let espan = &elem.span;
            match &elem.kind {
                ExprKind::Spread(inner) => step(Callee::ArrConcat, (**inner).clone(), rest, espan),
                _ => step(Callee::ArrAppend, elem.clone(), rest, espan),
            }
        });
        let reserved = Expr::new(
            ExprKind::Call(Callee::ArrReserve, vec![seed, extra], false),
            span.clone(),
        );
        let block = node(ExprKind::Let(
            acc,
            None,
            Box::new(reserved),
            Box::new(body),
            true,
        ));
        // The hoists, outermost first, so the elements are evaluated in the
        // order they are written.
        let kind = bindings
            .into_iter()
            .rev()
            .fold(block, |body, (name, value)| {
                Expr::new(
                    ExprKind::Let(name, None, Box::new(value), Box::new(body), false),
                    span.clone(),
                )
            })
            .kind;
        kind
    }

    /// The in-place form of an array literal that spreads a walked operand (see
    /// [`Self::desugar_spread`]):
    ///
    /// ```text
    /// ["a", ..xs.map(f), "c", ..ys]
    ///   =>  mut $s = ["a"];
    ///       set $s.reserve(1 + len(xs) + len(ys));
    ///       set $s.extend_map(xs, f);
    ///       set $s.push("c");
    ///       set $s.extend(ys);
    ///       $s
    /// ```
    ///
    /// `$s` starts as an array literal, which is what makes it a binding that grows in
    /// place. The room is what can be read off cheaply (`max_len`); an operand with no cheap
    /// bound adds nothing to it and the array grows when its elements arrive.
    fn desugar_spread_in_place(&mut self, elems: &[Expr], span: Span, k: usize) -> ExprKind {
        let node = |kind| Expr::new(kind, span.clone());
        let acc = format!("__spread${k}");
        let acc_ref = || node(ExprKind::Ident(acc.clone()));
        let leading = elems
            .iter()
            .position(|x| matches!(x.kind, ExprKind::Spread(_)))
            .unwrap_or(elems.len());
        let rest = &elems[leading..];

        // `set $s.<callee>(args..); rest`, the mutating-call form every writeback takes.
        let step = |callee: Callee, args: Vec<Expr>, rest: Expr, at: &Span| {
            let mut call_args = vec![acc_ref()];
            call_args.extend(args);
            let call = Expr::new(ExprKind::Call(callee, call_args, true), at.clone());
            Expr::new(
                ExprKind::Assign(Box::new(acc_ref()), Box::new(call), Box::new(rest)),
                at.clone(),
            )
        };

        let plain = rest
            .iter()
            .filter(|x| !matches!(x.kind, ExprKind::Spread(_)))
            .count();
        let mut room = node(ExprKind::Num(plain as i64));
        for elem in rest {
            let ExprKind::Spread(inner) = &elem.kind else {
                continue;
            };
            if let Some(len) = max_len(inner) {
                room = Expr::new(
                    ExprKind::Call(Callee::WrappingAdd, vec![room, len], false),
                    elem.span.clone(),
                );
            }
        }

        let body = rest.iter().rev().fold(acc_ref(), |next, elem| {
            let at = &elem.span;
            match &elem.kind {
                ExprKind::Spread(inner) => match &inner.kind {
                    ExprKind::Call(
                        callee @ (Callee::Map | Callee::Filter | Callee::FilterMap),
                        args,
                        _,
                    ) if matches!(
                        (callee, args.len()),
                        (Callee::Map, 2) | (Callee::Filter, 2) | (Callee::FilterMap, 3)
                    ) =>
                    {
                        let walking = match callee {
                            Callee::Map => Callee::ExtendMap,
                            Callee::Filter => Callee::ExtendFilter,
                            _ => Callee::ExtendFilterMap,
                        };
                        step(walking, args.clone(), next, at)
                    }
                    _ => step(Callee::Extend, vec![(**inner).clone()], next, at),
                },
                _ => step(Callee::Push, vec![elem.clone()], next, at),
            }
        });
        let reserved = step(Callee::Reserve, vec![room], body, &span);
        ExprKind::Let(
            acc,
            None,
            Box::new(node(ExprKind::ArrayLit(elems[..leading].to_vec()))),
            Box::new(reserved),
            true,
        )
    }

    /// The type annotation to keep on a `let T { .. } = value;` scrutinee
    /// binding. `T` pins the pattern to one struct, which is the whole point of
    /// writing it — but a **generic** struct names a template rather than a type,
    /// and there is nothing to pin it to until monomorphization, so the
    /// annotation is dropped for those. The parser cannot make this call: it has
    /// no struct table, and only knows the name the user wrote.
    ///
    /// Every other binding keeps its annotation untouched, so a hand-written
    /// `let b: Box = ..` is still the error it always was.
    fn destructure_ann(&self, name: &str, ty: &Option<Type>) -> Option<Type> {
        if !name.starts_with(aipl_syntax::DESTRUCTURE_BASE_PREFIX) {
            return ty.clone();
        }
        match ty {
            // `Generic` is a bare generic name whose defaulted arguments the loader has filled in.
            Some(Type::Named(n) | Type::Generic(n, _))
                if self.struct_fields.get(n).is_some_and(|(_, g)| *g) =>
            {
                None
            }
            other => other.clone(),
        }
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
                // The constructor as an argument (`x.as_case::<Circle>()`) is what a case written as a
                // type argument becomes, and is not a spelling of its own. A variable in that
                // position (as in the builtins' own bodies) is left to the checker.
                if takes_case(name)
                    && !from_type_argument
                    && matches!(args.get(1).map(|a| &a.kind), Some(ExprKind::Ident(n)) if n.contains('@'))
                {
                    return Err(Error::at(
                        format!(
                            "write the case of {short} as a type argument, as in `{short}::<Circle>(..)`",
                            short = short_name(name)
                        ),
                        e.span.clone(),
                    ));
                }
                if takes_case(name) && args.len() == 1 {
                    return Err(Error::at(
                        format!(
                            "{short} needs the case as a type argument, as in `{short}::<Circle>(..)`",
                            short = short_name(name)
                        ),
                        e.span.clone(),
                    ));
                }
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
                // Expand any `..base` spread into the fields it stands for
                // *before* recursing, so the reads it introduces are expanded
                // like any other field value.
                let (inits, binding) = self.desugar_struct_spread(name, inits, &e.span)?;
                let built = ExprKind::Construct(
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
                );
                // A spread of a non-name operand evaluates it once, into a
                // binding wrapped around the construct.
                match binding {
                    None => built,
                    Some((tmp, base, ann)) => ExprKind::Let(
                        tmp,
                        ann,
                        Box::new(self.expand_expr(&base, locals)?),
                        // The literal keeps the spans the author wrote, the struct's name
                        // among them.
                        Box::new(Expr::rebuilt(built, e)),
                        false,
                    ),
                }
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
            ExprKind::Neg(x) => ExprKind::Neg(Box::new(self.expand_expr(x, locals)?)),
            ExprKind::If(c, t, f) => ExprKind::If(
                Box::new(self.expand_expr(c, locals)?),
                Box::new(self.expand_expr(t, locals)?),
                Box::new(self.expand_expr(f, locals)?),
            ),
            ExprKind::Let(name, ty, value, body, false) => ExprKind::Let(
                name.clone(),
                self.destructure_ann(name, ty),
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
            // A literal with no `..` element keeps its exact shape (and so its
            // exact codegen); one *with* a spread becomes a seed-and-append
            // block — see `desugar_spread`.
            ExprKind::ArrayLit(elems) => {
                let expanded = self.expand_all(elems, locals)?;
                if expanded
                    .iter()
                    .any(|x| matches!(x.kind, ExprKind::Spread(_)))
                {
                    self.desugar_spread(expanded, e.span.clone())
                } else {
                    ExprKind::ArrayLit(expanded)
                }
            }
            // A set literal with a `..` element becomes a chain of unions, in the
            // literal's order — see `desugar_set_spread`.
            ExprKind::SetLit(elems, o) => {
                let expanded = self.expand_all(elems, locals)?;
                if expanded
                    .iter()
                    .any(|x| matches!(x.kind, ExprKind::Spread(_)))
                {
                    desugar_set_spread(expanded, *o, e.span.clone())
                } else {
                    ExprKind::SetLit(expanded, *o)
                }
            }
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
