//! Rebuild an [`aipl_syntax::ast::Program`] from the [`FfiValue`] the AIPL
//! parser hands back.
//!
//! This is the far side of the parser library's bridge: `grammar_aipl.aipl`
//! lowers a parse to the AST declared in `ast.aipl` and the files beside it,
//! that value crosses the FFI, and this reconstructs the `Program` the
//! compiler's passes actually run on.
//!
//! **It is a mapping, not a translation.** Every name here is the one the AIPL
//! declaration uses, and the AIPL declaration's names are the Rust ones, bare —
//! `Type::Optional` is `Optional`, `ExprKind::Call` is `Call`; the families
//! that reuse a name live in separate files (`ty.aipl`, `expr.aipl`, ...) and
//! the marshalled value carries the case name only, so `Str` the primitive,
//! `Str` the expression and `Str` the pattern never meet here. A case this
//! file does not know about is a case the two declarations disagree about, and
//! it is reported as exactly that rather than guessed at.
//!
//! What crosses, by shape: a struct as `Struct` with its field names, a variant
//! as `Variant` with its constructor name and positional payload, an optional as
//! `Opt`, an array as `Array`, a `bool` as `Int` 0/1, a `char` as its codepoint,
//! and a tuple as a `Struct` whose fields are `_0`, `_1`, … .

use crate::FfiValue;
use aipl_syntax::ast;
use aipl_syntax::Span;

type R<T> = Result<T, String>;

/// The `Program` behind a `Res(Ok(..))` returned by `aipl_program`.
///
/// A parse failure arrives as the `Err` side and is handed back as its message,
/// so a caller sees "did not parse" and "did not marshal" as the same kind of
/// answer.
pub fn program_from_ffi(v: &FfiValue) -> R<ast::Program> {
    match v {
        FfiValue::Res(Ok(inner)) => program(inner),
        FfiValue::Res(Err(e)) => Err(parse_error_message(e)),
        other => Err(format!("expected a result, got {}", shape(other))),
    }
}

/// The `Program` and the lint errors behind a `Res(Ok(..))` returned by
/// `parse_and_partial_load` — the whole of what `aipl_parser::parse_and_lint`
/// returns, which is what the parser hook hands back.
///
/// A parse failure comes back as every `ParseError` it found, each its message at
/// its span, as [`aipl_syntax::Error`]s the caller renders like any others — in
/// source order, and never empty: a file with several syntax errors reports
/// them all. A value that does not have the declared shape is one spanless
/// error naming the mismatch, since that is a bug in the two declarations
/// rather than in the source.
pub fn parse_file_from_ffi(v: &FfiValue) -> Result<aipl_parser::Parsed, Vec<aipl_syntax::Error>> {
    let mismatch = |m: String| vec![aipl_syntax::Error::msg(m)];
    match v {
        FfiValue::Res(Ok(inner)) => parsed_file(inner).map_err(mismatch),
        FfiValue::Res(Err(failure)) => Err(parse_failure(failure)),
        other => Err(mismatch(format!("expected a result, got {}", shape(other)))),
    }
}

/// A `ParseFailure` struct — the `errors` array of `ParseError`s — as the errors
/// the compiler reports. One that cannot be read is the one error saying so.
fn parse_failure(v: &FfiValue) -> Vec<aipl_syntax::Error> {
    match field(v, "errors").and_then(|errs| each(errs, |e| Ok(parse_error(e)))) {
        Ok(errors) if !errors.is_empty() => errors,
        Ok(_) => vec![aipl_syntax::Error::msg("a parse failed without saying why")],
        Err(e) => vec![aipl_syntax::Error::msg(e)],
    }
}

fn parsed_file(v: &FfiValue) -> R<aipl_parser::Parsed> {
    Ok(aipl_parser::Parsed {
        program: program(field(v, "program")?)?,
        lints: each(field(v, "lints")?, |hit| Ok(parse_error(hit)))?,
        // Not marshaled by an artifact built before it existed.
        type_uses: match v_field(v, "type_uses") {
            Some(uses) => each(uses, span)?,
            None => Vec::new(),
        },
    })
}

/// A `ParseError` struct as the error the compiler reports: its message at its
/// span.
fn parse_error(v: &FfiValue) -> aipl_syntax::Error {
    match (
        field(v, "message").and_then(text),
        field(v, "span").and_then(span),
    ) {
        (Ok(message), Ok(at)) => aipl_syntax::Error::at(message, at),
        (Ok(message), Err(_)) => aipl_syntax::Error::msg(message),
        (Err(e), _) => aipl_syntax::Error::msg(e),
    }
}

/// A `ParseError` struct as its message, with the span left out — a caller that
/// wants the span has the value.
fn parse_error_message(v: &FfiValue) -> String {
    match field(v, "message").and_then(text) {
        Ok(m) => m,
        Err(e) => e,
    }
}

/// What the dogfooded `load_program` returned: the files it loaded in load order with their items
/// put together, or the load's failure — every problem found, each in the file it names.
///
/// The outer `Err` is a value that does not have the declared shape, which is a bug in the two
/// declarations rather than in the source being loaded.
pub fn loaded_program_from_ffi(
    v: &FfiValue,
    entry: &str,
) -> R<Result<aipl_loader::LoadedProgram, aipl_syntax::Diagnostics>> {
    match v {
        FfiValue::Res(Ok(program)) => Ok(Ok(aipl_loader::LoadedProgram {
            items: each(field(program, "items")?, item)?,
            sources: each(field(program, "sources")?, program_source)?,
            root_index: int(field(program, "root_index")?)? as u32,
            builtin_items: each(field(program, "builtin_items")?, item)?,
        })),
        FfiValue::Res(Err(failure)) => Ok(Err(load_failure(failure, entry)?)),
        other => Err(format!("expected a result, got {}", shape(other))),
    }
}

/// One file of the source map a load makes (`ProgramSource` in `program_sources.aipl`).
fn program_source(v: &FfiValue) -> R<ast::FileSource> {
    let sites = |name: &str| {
        each(field(v, name)?, |site| {
            Ok(ast::ImportSite {
                span: span(field(site, "span")?)?,
                target: text(field(site, "target")?)?,
            })
        })
    };
    Ok(ast::FileSource {
        id: int(field(v, "id")?)? as u64,
        label: text(field(v, "label")?)?,
        source: text(field(v, "source")?)?,
        path: text(field(v, "path")?)?,
        imports: sites("imports")?,
        type_uses: sites("type_uses")?,
        type_var_uses: each(field(v, "type_var_uses")?, span)?,
        exclusion_uses: sites("exclusion_uses")?,
        refinements: sites("refinements")?,
        constants: sites("constants")?,
        private_constants: each(field(v, "private_constants")?, span)?,
        constant_uses: sites("constant_uses")?,
        keyword_uses: each(field(v, "keyword_uses")?, |site| {
            Ok(ast::KeywordUse {
                span: span(field(site, "span")?)?,
                callee: text(field(site, "callee")?)?,
                param: text(field(site, "param")?)?,
            })
        })?,
    })
}

/// The problems of a failed load, each in the file it names (a `FileSource`) or in none, as the
/// [`aipl_syntax::Diagnostics`] they are: an error holds the position of its file in the table,
/// and the table has `entry`, the first root, at 0 whether or not a problem is in it.
fn load_failure(v: &FfiValue, entry: &str) -> R<aipl_syntax::Diagnostics> {
    let source_of = |file: &FfiValue| -> R<ast::FileSource> {
        Ok(ast::FileSource {
            label: text(field(file, "label")?)?,
            path: text(field(file, "path")?)?,
            source: text(field(file, "source")?)?,
            ..Default::default()
        })
    };
    let found = each(v, |error| {
        let mut out = aipl_syntax::Error::msg(text(field(error, "message")?)?);
        out.span = maybe(field(error, "span")?, span)?;
        if let Some((message, at)) = maybe(field(error, "note")?, |note| {
            Ok((text(field(note, "message")?)?, span(field(note, "span")?)?))
        })? {
            out = out.with_note(message, at);
        }
        Ok((out, maybe(field(error, "file")?, source_of)?))
    })?;
    let mut files = vec![ast::FileSource {
        path: entry.to_string(),
        ..Default::default()
    }];
    let errors = found
        .into_iter()
        .map(|(mut error, file)| {
            error.file = file.map(|file| {
                let index = files
                    .iter()
                    .position(|known| known.path == file.path)
                    .unwrap_or_else(|| {
                        files.push(ast::FileSource::default());
                        files.len() - 1
                    });
                files[index] = file;
                index as u32
            });
            error
        })
        .collect();
    Ok(aipl_syntax::Diagnostics::new(errors, files))
}

// ---------- the readers ----------

fn program(v: &FfiValue) -> R<ast::Program> {
    let FfiValue::Array(elems) = field(v, "items")? else {
        return Err("expected `items` to be an array".to_string());
    };
    let mut items = Vec::with_capacity(elems.len());
    for e in elems {
        items.push(item(e)?);
    }
    Ok(ast::Program {
        items,
        // A single parsed file has no merged-source map; the loader fills one
        // in when it flattens several files together.
        sources: Vec::new(),
        doc: maybe(field(v, "doc")?, text)?,
        builtin_items: Vec::new(),
    })
}

/// One parsed item. A function's `.test` block, its helpers and its `.benchmark` attribute have
/// already become functions of their own: `parse_and_partial_load` runs `hoist_test_fns` before
/// the value crosses, so the `test_body`, `test_fns` and `benchmark` fields the AIPL function
/// carries are empty here, and the Rust function has none.
fn item(v: &FfiValue) -> R<ast::Item> {
    let (case, payload) = variant(v)?;
    Ok(match case {
        "LoweredFn" => ast::Item::Fn(function(at(payload, 0, case)?)?),
        "Struct" => ast::Item::Struct(struct_decl(at(payload, 0, case)?)?),
        "Variant" => ast::Item::Variant(variant_decl(at(payload, 0, case)?)?),
        "Refinement" => ast::Item::Refinement(refinement_decl(at(payload, 0, case)?)?),
        "Import" => ast::Item::Import(import_decl(at(payload, 0, case)?)?),
        "Const" => ast::Item::Const(const_decl(at(payload, 0, case)?)?),
        other => return Err(unknown("Item", other)),
    })
}

fn const_decl(v: &FfiValue) -> R<ast::ConstDecl> {
    Ok(ast::ConstDecl {
        name: span_str(field(v, "name")?)?,
        is_pub: flag(field(v, "is_pub")?)?,
        ty: maybe(field(v, "ty")?, ty)?,
        value: expr(field(v, "value")?)?,
        doc: maybe(field(v, "doc")?, text)?,
    })
}

/// A function's `Visibility`, as the AIPL side says it (`item.aipl`).
fn function_visibility(v: &FfiValue) -> R<ast::Visibility> {
    let (case, payload) = variant(field(v, "visibility")?)?;
    let name = |i: usize| text(at(payload, i, case)?);
    Ok(match case {
        "Public" => ast::Visibility::Public,
        "Private" => ast::Visibility::Private,
        "EntryPoint" => ast::Visibility::EntryPoint,
        "Test" => ast::Visibility::Test { owner: name(0)? },
        "BenchmarkBody" => ast::Visibility::BenchmarkBody { source: name(0)? },
        "Helper" => ast::Visibility::Helper {
            helper: name(0)?,
            owner: name(1)?,
        },
        "BenchmarkStandIn" => ast::Visibility::BenchmarkStandIn { source: name(0)? },
        "BlockCarrier" => ast::Visibility::BlockCarrier,
        other => return Err(format!("unknown visibility {other:?}")),
    })
}

fn function(v: &FfiValue) -> R<ast::Function> {
    let sig = field(v, "sig")?;
    // A refinement parameter (`<X: cases>`) is not a type variable: it is kept apart. So is an
    // arm parameter (`<A: arm of V>`), which is one that stands for every case of `V` but one.
    let mut arms: Vec<(String, String)> = Vec::new();
    // A collection parameter (`<C: collection of T>`) is a type variable, and the parameter naming
    // its elements is kept beside it.
    let mut collections: Vec<(String, String)> = Vec::new();
    let mut declared = Vec::new();
    let FfiValue::Array(written) = field(sig, "type_vars")? else {
        return Err("expected an array of type parameters".to_string());
    };
    // What each arm parameter's `of` names: a type parameter of the list, or else a declared variant.
    let mut type_param_names: Vec<String> = Vec::new();
    for tp in written {
        if variant(field(tp, "bound")?)?.0 != "Arm" {
            type_param_names.push(text(field(tp, "name")?)?);
        }
    }
    let variant_of = |of: &str| -> ast::Type {
        if type_param_names.iter().any(|n| n == of) {
            ast::Type::TypeVar(of.to_string())
        } else {
            ast::Type::Named(of.to_string())
        }
    };
    for tp in written {
        match variant(field(tp, "bound")?)? {
            ("Arm", payload) => {
                arms.push((text(field(tp, "name")?)?, text(at(payload, 0, "Arm")?)?))
            }
            ("Collection", payload) => {
                collections.push((
                    text(field(tp, "name")?)?,
                    text(at(payload, 0, "Collection")?)?,
                ));
                declared.push(type_param(tp)?);
            }
            _ => declared.push(type_param(tp)?),
        }
    }
    let (effect_vars, declared): (Vec<_>, Vec<_>) = declared
        .into_iter()
        .partition(|p| p.bound == ast::Bound::Effects);
    let effect_params: Vec<String> = effect_vars.into_iter().map(|p| p.name).collect();
    let (case_vars, type_vars): (Vec<_>, Vec<_>) = declared
        .into_iter()
        .partition(|p| p.bound == ast::Bound::Cases);
    let mut case_params: Vec<String> = case_vars.into_iter().map(|p| p.name).collect();
    case_params.extend(arms.iter().map(|(arm, _)| arm.clone()));
    // The cases a refinement parameter may not stand for (`<X: cases without Match>`). The AIPL
    // struct's slot after the name span; an older artifact has none.
    let mut case_lacking: Vec<(String, String)> = Vec::new();
    for tp in written {
        if let Some(lacking) = v_field(tp, "lacking") {
            let name = text(field(tp, "name")?)?;
            for case in each(lacking, text)? {
                case_lacking.push((name.clone(), case));
            }
        }
    }
    // The AIPL `Params` holds the positional parameters and then the keyword ones; the Rust
    // signature keeps them in one list, declaration order, which is that order.
    let declared = field(sig, "params")?;
    let mut params: Vec<ast::Param> = each(field(declared, "positional")?, param)?;
    params.extend(each(field(declared, "keywords")?, param)?);
    let mut return_ty = maybe(field(sig, "return_ty")?, ty)?;
    for (arm, of) in &arms {
        // `V without A` written in the signature leaves out the one case `A` stands for, which is
        // not what the bare `A` below stands for (every other case).
        for p in &mut params {
            written_exclusion_is_the_case(&mut p.ty, arm);
        }
        if let Some(r) = &mut return_ty {
            written_exclusion_is_the_case(r, arm);
        }
        let stands_for = ast::Type::Without(
            Box::new(variant_of(of)),
            ast::Exclusion::NamedCase(arm.clone()),
        );
        for p in &mut params {
            replace_type_var(&mut p.ty, arm, &stands_for);
        }
        if let Some(r) = &mut return_ty {
            replace_type_var(r, arm, &stands_for);
        }
    }
    let mut body = expr(field(v, "body")?)?;
    // An arm parameter the body uses as a value (`x.as_case::<A>()`, `A` itself) reads the case the
    // call was made for, which the checker gives it as a type argument.
    for (arm, _) in &arms {
        arm_matches(&mut body, arm, &mut 0);
    }
    for (arm, of) in &arms {
        // A bare `A` in an annotation inside the body is the arm type, as it is in the signature.
        let stands_for = ast::Type::Without(
            Box::new(variant_of(of)),
            ast::Exclusion::NamedCase(arm.clone()),
        );
        arm_type_in_annotations(&mut body, arm, &stands_for);
    }
    Ok(ast::Function {
        name: span_str(field(v, "name")?)?,
        visibility: function_visibility(v)?,
        sig: ast::Signature {
            type_vars,
            case_params,
            case_lacking,
            effect_params,
            arm_params: arms,
            collection_params: collections,
            params,
            effects: each(field(sig, "effects")?, text)?,
            return_ty,
        },
        body,
        doc: maybe(field(v, "doc")?, text)?,
        attribute: maybe(field(v, "attribute")?, span)?,
    })
}

/// `e` with the arm parameter `arm` written as the type of a `let` or a lambda parameter read as
/// the arm type `stands_for`. A type argument (`x.as_case::<A>()`) names the case, and is left.
fn arm_type_in_annotations(e: &mut ast::Expr, arm: &str, stands_for: &ast::Type) {
    match &mut e.kind {
        ast::ExprKind::Let(_, Some(t), _, _, _) => {
            written_exclusion_is_the_case(t, arm);
            replace_type_var(t, arm, stands_for)
        }
        ast::ExprKind::Lambda(params, _, _) => {
            for p in params {
                if let Some(t) = &mut p.ty {
                    written_exclusion_is_the_case(t, arm);
                    replace_type_var(t, arm, stands_for);
                }
            }
        }
        _ => {}
    }
    for child in e.children_mut() {
        arm_type_in_annotations(child, arm, stands_for);
    }
}

/// `match (value) { A(matched) => then, rest => otherwise }`, `A` an arm parameter, as the test of
/// the case `A` stands for: `then` sees the value as that case, and `otherwise` sees it as every
/// other. The value is read once, and a binder (or the scrutinee itself, when it is a plain name)
/// is the value less the case in `otherwise`. Any other match on `A` is left for the checker to
/// refuse as an unknown constructor.
fn arm_matches(e: &mut ast::Expr, arm: &str, counter: &mut usize) {
    for child in e.children_mut() {
        arm_matches(child, arm, counter);
    }
    let ast::ExprKind::Match(scrutinee, arms) = &mut e.kind else {
        return;
    };
    let [first, second] = arms.as_mut_slice() else {
        return;
    };
    let ast::Pattern::Ctor {
        name,
        bindings,
        ignore_payload,
    } = &first.pattern
    else {
        return;
    };
    if name != arm || bindings.len() > 1 || (*ignore_payload && !bindings.is_empty()) {
        return;
    }
    let rest = match &second.pattern {
        ast::Pattern::Wildcard => None,
        ast::Pattern::Bind(name) => Some(name.clone()),
        // A bare name is a nullary constructor until the checker finds it names none.
        ast::Pattern::Ctor {
            name,
            bindings,
            ignore_payload: false,
        } if bindings.is_empty()
            && name.starts_with(|c: char| c.is_lowercase() || c == '_')
            && name != "none" =>
        {
            Some(name.clone())
        }
        _ => return,
    };
    let matched = bindings.first().cloned();
    let span = e.span.clone();
    let at = |kind| ast::Expr::new(kind, span.clone());
    let ident = |name: &str| at(ast::ExprKind::Ident(name.to_string()));
    let call = |callee, args| at(ast::ExprKind::Call(callee, args, false));
    let subject = format!("$arm_subject{}", *counter);
    *counter += 1;
    let test = call(
        ast::Callee::Equal,
        vec![call(ast::Callee::CaseOf, vec![ident(&subject)]), ident(arm)],
    );
    let bind = |name: &str, callee, body: ast::Expr| {
        at(ast::ExprKind::Let(
            name.to_string(),
            None,
            Box::new(call(callee, vec![ident(&subject), ident(arm)])),
            Box::new(body),
            false,
        ))
    };
    let then = match matched {
        Some(name) => bind(&name, ast::Callee::AssumeCase, first.body.clone()),
        None => first.body.clone(),
    };
    let mut otherwise = second.body.clone();
    let narrowed = match (&rest, &scrutinee.kind) {
        (Some(name), _) => Some(name.clone()),
        (None, ast::ExprKind::Ident(name)) => Some(name.clone()),
        (None, _) => None,
    };
    if let Some(name) = narrowed {
        otherwise = bind(&name, ast::Callee::AssumeNotCase, otherwise);
    }
    let value = std::mem::replace(&mut **scrutinee, ident(&subject));
    e.kind = ast::ExprKind::Let(
        subject,
        None,
        Box::new(value),
        Box::new(at(ast::ExprKind::If(
            Box::new(test),
            Box::new(then),
            Box::new(otherwise),
        ))),
        false,
    );
}

/// `t` with every `without A` written on it, `A` being the arm parameter `arm`, read as leaving out
/// the case `A` stands for.
fn written_exclusion_is_the_case(t: &mut ast::Type, arm: &str) {
    use ast::Type as T;
    match t {
        T::Without(i, x) => {
            if matches!(x, ast::Exclusion::NamedCase(n) if n == arm) {
                *x = ast::Exclusion::ArmCase(arm.to_string());
            }
            written_exclusion_is_the_case(i, arm)
        }
        T::Case(i) | T::Optional(i) | T::Array(i) | T::Set(i, _) => {
            written_exclusion_is_the_case(i, arm)
        }
        T::Dict(a, b) | T::Result(a, b) => {
            written_exclusion_is_the_case(a, arm);
            written_exclusion_is_the_case(b, arm);
        }
        T::Fn(ps, r, _, _) => {
            ps.iter_mut()
                .for_each(|p| written_exclusion_is_the_case(p, arm));
            written_exclusion_is_the_case(r, arm);
        }
        T::Tuple(es) | T::Generic(_, es) => es
            .iter_mut()
            .for_each(|e| written_exclusion_is_the_case(e, arm)),
        _ => {}
    }
}

/// `t` with every use of the type variable `name` written as `with`.
fn replace_type_var(t: &mut ast::Type, name: &str, with: &ast::Type) {
    use ast::Type as T;
    match t {
        T::TypeVar(n) if n == name => *t = with.clone(),
        T::Case(i) | T::Optional(i) | T::Array(i) | T::Set(i, _) | T::Without(i, _) => {
            replace_type_var(i, name, with)
        }
        T::Dict(a, b) | T::Result(a, b) => {
            replace_type_var(a, name, with);
            replace_type_var(b, name, with);
        }
        T::Fn(ps, r, _, _) => {
            ps.iter_mut().for_each(|p| replace_type_var(p, name, with));
            replace_type_var(r, name, with);
        }
        T::Tuple(es) | T::Generic(_, es) => {
            es.iter_mut().for_each(|e| replace_type_var(e, name, with))
        }
        T::Unit | T::Primitive(_) | T::Named(_) | T::TypeVar(_) | T::Any => {}
        _ => {}
    }
}

fn param(v: &FfiValue) -> R<ast::Param> {
    Ok(ast::Param {
        // The AIPL struct's last slot; an older artifact has none.
        name_span: ast::NameSpan(match v_field(v, "name_span") {
            Some(name_span) => span(name_span)?,
            None => 0..0,
        }),
        // Destructuring is lowered away before the tree reaches Rust, so a parameter's
        // binding is a plain name.
        name: match variant(field(v, "binding")?)? {
            ("Name", payload) => text(at(payload, 0, "Name")?)?,
            (other, _) => return Err(unknown("Binding", other)),
        },
        ty: ty(field(v, "ty")?)?,
        mutable: flag(field(v, "mutable")?)?,
        arity: arity(field(v, "arity")?)?,
        default: maybe(field(v, "default")?, expr)?,
        implicit_some: flag(field(v, "implicit_some")?)?,
        // The AIPL struct's last slot; an older artifact has none.
        doc: match v_field(v, "doc") {
            Some(doc) => maybe(doc, text)?,
            None => None,
        },
    })
}

fn type_param(v: &FfiValue) -> R<ast::TypeParam> {
    Ok(ast::TypeParam {
        name: text(field(v, "name")?)?,
        bound: bound(field(v, "bound")?)?,
        default: maybe(field(v, "default")?, ty)?,
        // The AIPL struct's last slot; an older artifact has none.
        name_span: ast::NameSpan(match v_field(v, "name_span") {
            Some(name_span) => span(name_span)?,
            None => 0..0,
        }),
    })
}

fn arity(v: &FfiValue) -> R<ast::Arity> {
    let (case, _) = variant(v)?;
    Ok(match case {
        "One" => ast::Arity::One,
        "ZeroOrMore" => ast::Arity::ZeroOrMore,
        "OneOrMore" => ast::Arity::OneOrMore,
        "ReturnsMany" => ast::Arity::ReturnsMany,
        other => return Err(unknown("Arity", other)),
    })
}

fn bound(v: &FfiValue) -> R<ast::Bound> {
    let (case, _) = variant(v)?;
    Ok(match case {
        "Any" => ast::Bound::Any,
        "Ord" => ast::Bound::Ord,
        "Int" => ast::Bound::Int,
        "Variant" => ast::Bound::Variant,
        "Cases" => ast::Bound::Cases,
        "Effects" => ast::Bound::Effects,
        "Collection" => ast::Bound::Collection,
        other => return Err(unknown("Bound", other)),
    })
}

fn set_order(v: &FfiValue) -> R<ast::SetOrder> {
    let (case, _) = variant(v)?;
    Ok(match case {
        "Unordered" => ast::SetOrder::Unordered,
        "Desc" => ast::SetOrder::Desc,
        "Asc" => ast::SetOrder::Asc,
        other => return Err(unknown("SetOrder", other)),
    })
}

fn struct_decl(v: &FfiValue) -> R<ast::StructDecl> {
    Ok(ast::StructDecl {
        name: span_str(field(v, "name")?)?,
        is_pub: flag(field(v, "is_pub")?)?,
        doc: maybe(field(v, "doc")?, text)?,
        type_vars: each(field(v, "type_vars")?, type_param)?,
        fields: each(field(v, "fields")?, field_decl)?,
    })
}

fn field_decl(v: &FfiValue) -> R<ast::FieldDecl> {
    let name = field(v, "name")?;
    Ok(ast::FieldDecl {
        // A `SpanStr` in the AIPL declaration; an artifact built before it was
        // one marshals the bare name, which decodes as a name with no position.
        name: match name {
            FfiValue::Struct(_) => span_str(name)?,
            _ => ast::SpanStr::synthetic(text(name)?),
        },
        ty: ty(field(v, "ty")?)?,
        default: maybe(field(v, "default")?, expr)?,
        doc: maybe(field(v, "doc")?, text)?,
    })
}

fn variant_decl(v: &FfiValue) -> R<ast::VariantDecl> {
    Ok(ast::VariantDecl {
        name: span_str(field(v, "name")?)?,
        is_pub: flag(field(v, "is_pub")?)?,
        doc: maybe(field(v, "doc")?, text)?,
        type_vars: each(field(v, "type_vars")?, type_param)?,
        cases: each(field(v, "cases")?, variant_case)?,
    })
}

fn refinement_decl(v: &FfiValue) -> R<ast::RefinementDecl> {
    Ok(ast::RefinementDecl {
        name: span_str(field(v, "name")?)?,
        is_pub: flag(field(v, "is_pub")?)?,
        doc: maybe(field(v, "doc")?, text)?,
        type_vars: each(field(v, "type_vars")?, type_param)?,
        target: ty(field(v, "target")?)?,
    })
}

fn variant_case(v: &FfiValue) -> R<ast::VariantCase> {
    Ok(ast::VariantCase {
        name: span_str(field(v, "name")?)?,
        doc: maybe(field(v, "doc")?, text)?,
        payload: each(field(v, "payload")?, case_param)?,
    })
}

fn case_param(v: &FfiValue) -> R<ast::CaseParam> {
    Ok(ast::CaseParam {
        name: maybe(field(v, "name")?, text)?,
        ty: ty(field(v, "ty")?)?,
        default: maybe(field(v, "default")?, expr)?,
        implicit_some: flag(field(v, "implicit_some")?)?,
        returns_many: match v_field(v, "returns_many") {
            Some(at) => flag(at)?,
            None => false,
        },
        doc: maybe(field(v, "doc")?, text)?,
        name_span: ast::NameSpan(match v_field(v, "name_span") {
            Some(at) => span(at)?,
            None => 0..0,
        }),
    })
}

fn import_decl(v: &FfiValue) -> R<ast::ImportDecl> {
    Ok(ast::ImportDecl {
        names: each(field(v, "names")?, import_name)?,
        source: import_source(field(v, "source")?)?,
        source_span: span(field(v, "source_span")?)?,
    })
}

fn import_name(v: &FfiValue) -> R<ast::ImportName> {
    // An entry holds its name and its alias as located text, `{ text, span }`; the span the AST
    // keeps is the name's.
    let name = field(v, "name")?;
    Ok(ast::ImportName {
        name: text(field(name, "text")?)?,
        alias: maybe(field(v, "alias")?, |alias| text(field(alias, "text")?))?,
        span: span(field(name, "span")?)?,
    })
}

fn import_source(v: &FfiValue) -> R<ast::ImportSource> {
    let (case, payload) = variant(v)?;
    Ok(match case {
        "Path" => ast::ImportSource::Path(text(at(payload, 0, case)?)?),
        "Builtins" => ast::ImportSource::Builtins,
        "Library" => ast::ImportSource::Library(text(at(payload, 0, case)?)?),
        other => return Err(unknown("ImportSource", other)),
    })
}

// A float is a builtin type a file imports, so the loader's rewrite names it by its canonical name
// and the checker is given the primitive it stands for.
fn named(v: &FfiValue) -> R<ast::Type> {
    let name = text(v)?;
    Ok(match aipl_syntax::float_primitive_of_canonical(&name) {
        Some(float) => ast::Type::Primitive(float),
        None => ast::Type::Named(name),
    })
}

fn ty(v: &FfiValue) -> R<ast::Type> {
    use ast::Type as T;
    let (case, payload) = variant(v)?;
    let one = |i: usize| -> R<Box<T>> { Ok(Box::new(ty(at(payload, i, case)?)?)) };
    Ok(match case {
        "Unit" => T::Unit,
        "Primitive" => T::Primitive(primitive(at(payload, 0, case)?)?),
        "Named" => named(at(payload, 0, case)?)?,
        "Case" => T::Case(one(0)?),
        "TypeVar" => T::TypeVar(text(at(payload, 0, case)?)?),
        "Optional" => T::Optional(one(0)?),
        "Array" => T::Array(one(0)?),
        "Set" => T::Set(one(0)?, set_order(at(payload, 1, case)?)?),
        "Dict" => T::Dict(one(0)?, one(1)?),
        "Result" => T::Result(one(0)?, one(1)?),
        "Fn" => T::Fn(
            each(at(payload, 0, case)?, ty)?,
            one(1)?,
            effect_set(at(payload, 2, case)?)?,
            flag(at(payload, 3, case)?)?,
        ),
        "Tuple" => T::Tuple(each(at(payload, 0, case)?, ty)?),
        // A name applied to no arguments is a written name, a float or a plain struct or variant.
        "Generic" => match each(at(payload, 1, case)?, ty)? {
            arguments if arguments.is_empty() => named(at(payload, 0, case)?)?,
            arguments => T::Generic(text(at(payload, 0, case)?)?, arguments),
        },
        "Any" => T::Any,
        "Without" => T::Without(one(0)?, exclusion(at(payload, 1, case)?)?),
        other => return Err(unknown("SuperType", other)),
    })
}

/// `types` as the nodes of one tuple holding them, the form the dogfooded naming functions take
/// (`TypeNode` in `instance_names.aipl`): the FFI cannot build the recursive `SuperType`, so a type
/// crosses as its nodes in prefix order, each carrying how many of the nodes after it are its
/// parts. A primitive goes as the name it is spelled by; the compiler's pseudo-types `ConcatStr`
/// and `Any` are both `Any`, and `Unknown` is the name the old sentinel spelled. What a name does
/// not read (a function's effects, what a refinement excludes) is not sent.
pub(crate) fn encode_type_nodes(types: &[ast::Type]) -> FfiValue {
    fn node(nodes: &mut Vec<FfiValue>, shape: &str, text: &str, parts: usize) {
        nodes.push(FfiValue::Struct(vec![
            ("shape".to_string(), FfiValue::Str(shape.to_string())),
            ("text".to_string(), FfiValue::Str(text.to_string())),
            ("parts".to_string(), FfiValue::Int(parts as i64)),
        ]));
    }
    fn push(nodes: &mut Vec<FfiValue>, t: &ast::Type) {
        use ast::Type as T;
        match t {
            T::Unit => node(nodes, "Unit", "", 0),
            T::Primitive(p) => node(nodes, "Named", p.name(), 0),
            T::Named(name) => node(nodes, "Named", name, 0),
            T::TypeVar(name) => node(nodes, "TypeVar", name, 0),
            T::Any | T::ConcatStr => node(nodes, "Any", "", 0),
            T::Unknown => node(nodes, "Named", "__unknown__", 0),
            T::Case(inner) => {
                node(nodes, "Case", "", 1);
                push(nodes, inner);
            }
            T::Optional(inner) => {
                node(nodes, "Optional", "", 1);
                push(nodes, inner);
            }
            T::Array(inner) => {
                node(nodes, "Array", "", 1);
                push(nodes, inner);
            }
            T::Without(inner, _) => {
                node(nodes, "Without", "", 1);
                push(nodes, inner);
            }
            T::Set(inner, order) => {
                let order = match order {
                    ast::SetOrder::Desc => "Desc",
                    ast::SetOrder::Asc => "Asc",
                    // A placeholder order names the unordered set when nothing decides it.
                    ast::SetOrder::Unordered | ast::SetOrder::Context => "Unordered",
                };
                node(nodes, "Set", order, 1);
                push(nodes, inner);
            }
            T::Dict(key, value) => {
                node(nodes, "Dict", "", 2);
                push(nodes, key);
                push(nodes, value);
            }
            T::Result(ok, error) => {
                node(nodes, "Result", "", 2);
                push(nodes, ok);
                push(nodes, error);
            }
            T::Fn(params, returned, _, _) => {
                node(nodes, "Fn", "", params.len() + 1);
                params.iter().for_each(|param| push(nodes, param));
                push(nodes, returned);
            }
            T::Tuple(elements) => {
                node(nodes, "Tuple", "", elements.len());
                elements.iter().for_each(|element| push(nodes, element));
            }
            T::Generic(base, arguments) => {
                node(nodes, "Generic", base, arguments.len());
                arguments.iter().for_each(|argument| push(nodes, argument));
            }
        }
    }
    let mut nodes = Vec::new();
    node(&mut nodes, "Tuple", "", types.len());
    types.iter().for_each(|t| push(&mut nodes, t));
    FfiValue::Array(nodes)
}

fn exclusion(v: &FfiValue) -> R<ast::Exclusion> {
    let (case, payload) = variant(v)?;
    Ok(match case {
        "EmptyArray" => ast::Exclusion::EmptyArray,
        "NamedCase" => ast::Exclusion::NamedCase(text(at(payload, 0, case)?)?),
        "Throughout" => ast::Exclusion::Throughout(text(at(payload, 0, case)?)?),
        other => return Err(unknown("Exclusion", other)),
    })
}

fn primitive(v: &FfiValue) -> R<ast::Primitive> {
    use ast::Primitive as P;
    let (case, _) = variant(v)?;
    Ok(match case {
        "I8" => P::I8,
        "I16" => P::I16,
        "I32" => P::I32,
        "I64" => P::I64,
        "U8" => P::U8,
        "U16" => P::U16,
        "U32" => P::U32,
        "U64" => P::U64,
        "Bool" => P::Bool,
        "Char" => P::Char,
        "Str" => P::Str,
        other => return Err(unknown("Prim", other)),
    })
}

fn pattern(v: &FfiValue) -> R<ast::Pattern> {
    let (case, payload) = variant(v)?;
    Ok(match case {
        "Ctor" => ast::Pattern::Ctor {
            name: text(at(payload, 0, case)?)?,
            bindings: each(at(payload, 1, case)?, text)?,
            ignore_payload: flag(at(payload, 2, case)?)?,
        },
        "Str" => ast::Pattern::Str(text(at(payload, 0, case)?)?),
        "Char" => ast::Pattern::Char(byte(at(payload, 0, case)?)?),
        "Array" => ast::Pattern::Array(each(at(payload, 0, case)?, pattern_element)?),
        "ArrayRest" => {
            // A `..rest` is bound by desugaring, which leaves the bare `..` (`_`) behind; a name
            // here would be dropped without its binding, so it is refused.
            if let Some(rest) = payload.get(1) {
                let rest = text(rest)?;
                if rest != "_" {
                    return Err(format!("the array pattern's `..{rest}` was not desugared"));
                }
            }
            ast::Pattern::ArrayRest(each(at(payload, 0, case)?, pattern_element)?)
        }
        "ArrayNested" => ast::Pattern::ArrayNested(each(at(payload, 0, case)?, pattern)?),
        "Wildcard" => ast::Pattern::Wildcard,
        "Tuple" => ast::Pattern::Tuple(each(at(payload, 0, case)?, pattern)?),
        "Nested" => ast::Pattern::Nested {
            name: text(at(payload, 0, case)?)?,
            args: each(at(payload, 1, case)?, pattern)?,
            ignore_payload: flag(at(payload, 2, case)?)?,
        },
        "Int" => ast::Pattern::Int(int(at(payload, 0, case)?)?),
        other => return Err(unknown("Pat", other)),
    })
}

/// An arm's pattern, in its canonical shape: a name in a nested slot becomes
/// the `Bind` the AIPL declaration has no case for, and a constructor over
/// plain binders the simple `Ctor` — see `Pattern::normalized`.
fn match_arm(v: &FfiValue) -> R<ast::MatchArm> {
    Ok(ast::MatchArm {
        pattern: pattern(field(v, "pattern")?)?.normalized(true),
        body: expr(field(v, "body")?)?,
        span: span(field(v, "span")?)?,
        // The AIPL struct's last slot; an older artifact has none.
        written: match v_field(v, "written") {
            Some(written) => maybe(written, written_names)?.unwrap_or_default(),
            None => Default::default(),
        },
    })
}

/// Where a pattern writes its names. The AIPL side also lists each struct
/// pattern's fields; those are bound to `let`s before anything here sees them.
fn written_names(v: &FfiValue) -> R<ast::WrittenNames> {
    let names = |v: &FfiValue| -> R<Vec<aipl_syntax::SpanStr>> {
        each(v, |name| {
            Ok(aipl_syntax::SpanStr::new(
                text(field(name, "text")?)?,
                span(field(name, "span")?)?,
            ))
        })
    };
    Ok(ast::WrittenNames {
        cases: names(field(v, "cases")?)?,
        binders: names(field(v, "binders")?)?,
    })
}

fn lambda_param(v: &FfiValue) -> R<ast::LambdaParam> {
    // Destructuring is lowered away before the tree reaches Rust, so a parameter's
    // binding is a plain name.
    let name = match variant(field(v, "binding")?)? {
        ("Name", payload) => text(at(payload, 0, "Name")?)?,
        (other, _) => return Err(unknown("Binding", other)),
    };
    Ok(ast::LambdaParam {
        name,
        ty: maybe(field(v, "ty")?, ty)?,
        span: span(field(v, "span")?)?,
    })
}

fn capture(v: &FfiValue) -> R<ast::Capture> {
    Ok(ast::Capture {
        name: text(field(v, "name")?)?,
        init: maybe(field(v, "init")?, expr)?,
        span: span(field(v, "span")?)?,
    })
}

fn field_init(v: &FfiValue) -> R<ast::FieldInit> {
    Ok(ast::FieldInit {
        name: ast::SpanStr {
            text: text(field(v, "name")?)?,
            // The AIPL struct's last slot; an older artifact has none.
            span: match v_field(v, "name_span") {
                Some(name_span) => span(name_span)?,
                None => 0..0,
            },
        },
        value: expr(field(v, "value")?)?,
    })
}

/// The type arguments a call was written with, the last slot of a `Call` or a `PositionalCall`.
/// An artifact built before the slot existed marshals none, and wrapped such a call in a
/// `TypeArgs` node of its own, which `expr_kind` decodes as it always did.
fn call_type_args(kind: &FfiValue) -> R<Vec<ast::Type>> {
    let (case, payload) = variant(kind)?;
    let slot = match case {
        "Call" => 5,
        "PositionalCall" => 4,
        _ => return Ok(Vec::new()),
    };
    match payload.get(slot) {
        Some(types) => each(types, ty),
        None => Ok(Vec::new()),
    }
}

fn expr(v: &FfiValue) -> R<ast::Expr> {
    let kind = field(v, "kind")?;
    let node_span = span(field(v, "span")?)?;
    let built = ast::Expr::new(expr_kind(kind)?, node_span.clone());
    // The AIPL side spells `Option<Span>` as a plain `Span` whose *empty* value
    // means "none" — the convention `join_spans` already uses for a location
    // that does not exist, and the only one a struct field can hold. A recorded
    // value span is never empty, so the two spellings say the same thing.
    let value_span = span(field(v, "value_span")?)?;
    let built = if value_span.is_empty() {
        built
    } else {
        built.with_value_span(value_span)
    };
    // `name_span` is the AIPL struct's last slot, so an artifact built before it
    // existed marshals an `Expr` without one and decodes as a node with no name.
    let built = match v_field(v, "name_span") {
        Some(name_span) => {
            let name_span = span(name_span)?;
            if name_span.is_empty() {
                built
            } else {
                built.with_name_span(name_span)
            }
        }
        None => built,
    };
    // The Rust tree writes a call's type arguments as a node around the call.
    let types = call_type_args(kind)?;
    Ok(if types.is_empty() {
        built
    } else {
        ast::Expr::new(ast::ExprKind::TypeArgs(Box::new(built), types), node_span)
    })
}

/// An element of a simple array pattern: a binder or a literal, and where it was written,
/// read as the identifier or literal expression codegen compiles.
fn pattern_element(v: &FfiValue) -> R<ast::Expr> {
    let (case, payload) = variant(field(v, "kind")?)?;
    let kind = match case {
        "Binder" => ast::ExprKind::Ident(text(at(payload, 0, case)?)?),
        "Text" => ast::ExprKind::Str(text(at(payload, 0, case)?)?),
        "Letter" => ast::ExprKind::Char(byte(at(payload, 0, case)?)?),
        "Number" => ast::ExprKind::Num(int(at(payload, 0, case)?)?),
        other => return Err(unknown("ElementKind", other)),
    };
    Ok(ast::Expr::new(kind, span(field(v, "span")?)?))
}

/// What a call is to, as its callee case says: a builtin, a function by the name it has in the
/// program, a local that holds one, or one of the names the language reserves.
fn call_callee(callee: &FfiValue) -> R<ast::Callee> {
    match variant(callee)? {
        ("User", payload) => Ok(ast::Callee::User(text(at(payload, 0, "User")?)?)),
        ("Local", payload) => Ok(ast::Callee::Local(text(at(payload, 0, "Local")?)?)),
        _ => {
            let case = callee_case(callee)?;
            ast::Callee::from_case_name(case)
                .ok_or_else(|| format!("a call to {case}, which is no function"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(name: &str, payload: Vec<FfiValue>) -> FfiValue {
        FfiValue::Variant(name.to_string(), payload)
    }

    #[test]
    fn a_call_is_to_the_function_its_callee_names() {
        let user = case(
            "User",
            vec![FfiValue::Str("__m3__f".into()), FfiValue::Int(1)],
        );
        assert_eq!(
            call_callee(&user).unwrap(),
            ast::Callee::User("__m3__f".into())
        );
        let local = case("Local", vec![FfiValue::Str("f".into())]);
        assert_eq!(call_callee(&local).unwrap(), ast::Callee::Local("f".into()));
        let builtin = case("Builtin", vec![case("Len", vec![])]);
        assert_eq!(call_callee(&builtin).unwrap(), ast::Callee::Len);
        assert_eq!(
            call_callee(&case("Some", vec![])).unwrap(),
            ast::Callee::Some
        );
    }
}

/// A `Call`'s slots as `(args, method_style, callee)`; the AIPL case holds them as
/// `(callee, args, name, method_style)`, and the name it was written with is not read here.
fn call_slots(payload: &[FfiValue]) -> R<(&FfiValue, &FfiValue, &FfiValue)> {
    Ok((
        at(payload, 1, "Call")?,
        at(payload, 3, "Call")?,
        at(payload, 0, "Call")?,
    ))
}

fn expr_kind(v: &FfiValue) -> R<ast::ExprKind> {
    use ast::ExprKind as K;
    let (case, payload) = variant(v)?;
    let sub = |i: usize| -> R<Box<ast::Expr>> { Ok(Box::new(expr(at(payload, i, case)?)?)) };
    let name = |i: usize| -> R<String> { text(at(payload, i, case)?) };
    Ok(match case {
        "Num" => K::Num(int(at(payload, 0, case)?)?),
        "FloatLit" => K::Float(name(0)?),
        "Bool" => K::Bool(flag(at(payload, 0, case)?)?),
        "Str" => K::Str(name(0)?),
        "Char" => K::Char(byte(at(payload, 0, case)?)?),
        "Ident" | "UnresolvedName" => K::Ident(name(0)?),
        "Call" | "PositionalCall" => {
            let (args, method_style, callee) = call_slots(payload)?;
            K::Call(call_callee(callee)?, each(args, expr)?, flag(method_style)?)
        }
        "If" => K::If(sub(0)?, sub(1)?, sub(2)?),
        "Construct" => K::Construct(name(0)?, each(at(payload, 1, case)?, field_init)?),
        "Field" => K::Field(sub(0)?, name(1)?),
        "Let" => K::Let(
            name(0)?,
            maybe(at(payload, 1, case)?, ty)?,
            sub(2)?,
            sub(3)?,
            flag(at(payload, 4, case)?)?,
        ),
        "Assign" => K::Assign(sub(0)?, sub(1)?, sub(2)?),
        // The index binder is the AIPL variant's last slot (see `expr.aipl`),
        // so an artifact built before it existed has three slots and decodes as
        // the plain loop it was — which is what lets that artifact compile the
        // one that has four.
        "For" => K::For(
            name(0)?,
            match payload.get(3) {
                Some(v) => maybe(v, text)?,
                None => None,
            },
            sub(1)?,
            sub(2)?,
        ),
        "While" => K::While(sub(0)?, sub(1)?),
        "Shim" => K::Shim(name(0)?, each(at(payload, 1, case)?, name_pair)?, sub(2)?),
        "None" => K::None,
        "Match" => K::Match(sub(0)?, each(at(payload, 1, case)?, match_arm)?),
        "IfLet" => K::IfLet(
            Box::new(match_arm(at(payload, 0, case)?)?),
            sub(1)?,
            sub(2)?,
        ),
        "ArrayLit" => K::ArrayLit(each(at(payload, 0, case)?, expr)?),
        "Spread" => K::Spread(sub(0)?),
        "SetLit" => K::SetLit(
            each(at(payload, 0, case)?, expr)?,
            set_order(at(payload, 1, case)?)?,
        ),
        "DictLit" => K::DictLit(each(at(payload, 0, case)?, expr_pair)?),
        "Index" => K::Index(sub(0)?, sub(1)?),
        "Slice" => K::Slice(
            sub(0)?,
            slice_start(at(payload, 1, case)?)?,
            maybe(at(payload, 2, case)?, expr)?.map(Box::new),
        ),
        "Try" => K::Try(sub(0)?),
        "Unit" => K::Unit,
        "Seq" => K::Seq(sub(0)?, sub(1)?),
        "Return" => K::Return(sub(0)?),
        "Lambda" => K::Lambda(
            each(at(payload, 0, case)?, lambda_param)?,
            sub(1)?,
            each(at(payload, 2, case)?, capture)?,
        ),
        "TupleLit" => K::TupleLit(each(at(payload, 0, case)?, expr)?),
        "TypeArgs" => K::TypeArgs(sub(0)?, each(at(payload, 1, case)?, ty)?),
        other => return Err(unknown("ExprKind", other)),
    })
}

/// A slice's start bound. The Rust AST always has one, so an omitted start
/// (`s[..end]`) is the number `0` with an empty span.
fn slice_start(v: &FfiValue) -> R<Box<ast::Expr>> {
    Ok(Box::new(match maybe(v, expr)? {
        Some(start) => start,
        None => ast::Expr::new(ast::ExprKind::Num(0), 0..0),
    }))
}

/// A `(str, str)` tuple — a shim's `operation = function` binding.
fn name_pair(v: &FfiValue) -> R<(String, String)> {
    Ok((text(field(v, "_0")?)?, text(field(v, "_1")?)?))
}

/// An `(Expr, Expr)` tuple — one `key: value` of a dict literal.
fn expr_pair(v: &FfiValue) -> R<(ast::Expr, ast::Expr)> {
    Ok((expr(field(v, "_0")?)?, expr(field(v, "_1")?)?))
}

// ---------- the shape helpers ----------

/// A struct's field when it has one — for a slot an older artifact does not
/// marshal yet. Every other read is `field`, which refuses a missing one.
fn v_field<'a>(v: &'a FfiValue, name: &str) -> Option<&'a FfiValue> {
    let FfiValue::Struct(fields) = v else {
        return None;
    };
    fields
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value)
}

fn field<'a>(v: &'a FfiValue, name: &str) -> R<&'a FfiValue> {
    let FfiValue::Struct(fields) = v else {
        return Err(format!("expected a struct, got {}", shape(v)));
    };
    fields
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value)
        .ok_or_else(|| format!("no field {name:?} on this struct"))
}

/// The case name of the Rust `Callee` an AIPL `Callee` stands for: an importable builtin is
/// `Builtin(tag)`, and the tag is named as its arm is; every other case is named as it is.
fn callee_case(v: &FfiValue) -> R<&str> {
    match variant(v)? {
        ("Builtin", payload) => Ok(variant(at(payload, 0, "Builtin")?)?.0),
        (case, _) => Ok(case),
    }
}

fn variant(v: &FfiValue) -> R<(&str, &[FfiValue])> {
    match v {
        FfiValue::Variant(case, payload) => Ok((case.as_str(), payload.as_slice())),
        other => Err(format!("expected a variant, got {}", shape(other))),
    }
}

fn at<'a>(payload: &'a [FfiValue], i: usize, case: &str) -> R<&'a FfiValue> {
    payload
        .get(i)
        .ok_or_else(|| format!("{case} has no payload slot {i}"))
}

/// The effects of a function type: each once, in sorted order, however they were written.
fn effect_set(v: &FfiValue) -> R<Vec<String>> {
    let mut effects = each(v, text)?;
    effects.sort();
    effects.dedup();
    Ok(effects)
}

fn each<T>(v: &FfiValue, f: impl Fn(&FfiValue) -> R<T>) -> R<Vec<T>> {
    let FfiValue::Array(elems) = v else {
        return Err(format!("expected an array, got {}", shape(v)));
    };
    elems.iter().map(f).collect()
}

fn maybe<T>(v: &FfiValue, f: impl Fn(&FfiValue) -> R<T>) -> R<Option<T>> {
    match v {
        FfiValue::Opt(None) => Ok(None),
        FfiValue::Opt(Some(inner)) => Ok(Some(f(inner)?)),
        other => Err(format!("expected an optional, got {}", shape(other))),
    }
}

fn text(v: &FfiValue) -> R<String> {
    match v {
        FfiValue::Str(s) => Ok(s.clone()),
        other => Err(format!("expected a string, got {}", shape(other))),
    }
}

fn int(v: &FfiValue) -> R<i64> {
    match v {
        FfiValue::Int(n) => Ok(*n),
        other => Err(format!("expected an integer, got {}", shape(other))),
    }
}

/// A `bool`, which crosses at its `i64` ABI.
fn flag(v: &FfiValue) -> R<bool> {
    Ok(int(v)? != 0)
}

/// A `char`, which crosses as its codepoint. AIPL rejects anything above 0x7F
/// at lex time, so the narrowing cannot lose a character — but it is checked
/// rather than assumed, since a silent truncation here would be a wrong AST.
fn byte(v: &FfiValue) -> R<u8> {
    let n = int(v)?;
    u8::try_from(n).map_err(|_| format!("char literal {n} is not a byte"))
}

/// The AIPL `SpanStr { text, span }` a declaration carries for its name — the
/// text and where it was written.
fn span_str(v: &FfiValue) -> R<ast::SpanStr> {
    Ok(ast::SpanStr {
        text: text(field(v, "text")?)?,
        span: span(field(v, "span")?)?,
    })
}

fn span(v: &FfiValue) -> R<Span> {
    let start = int(field(v, "start")?)?;
    let end = int(field(v, "end")?)?;
    Ok(start as usize..end as usize)
}

fn unknown(ty_name: &str, case: &str) -> String {
    format!(
        "{ty_name} case {case:?} has no counterpart in `aipl_syntax::ast` — the two \
         declarations have drifted"
    )
}

/// What a value is, for a message about what was expected instead.
fn shape(v: &FfiValue) -> &'static str {
    match v {
        FfiValue::Int(_) => "an integer",
        FfiValue::Str(_) => "a string",
        FfiValue::Opt(_) => "an optional",
        FfiValue::Res(_) => "a result",
        FfiValue::Struct(_) => "a struct",
        FfiValue::Variant(..) => "a variant",
        FfiValue::Array(_) => "an array",
        FfiValue::Dict(_) => "a dict",
    }
}
