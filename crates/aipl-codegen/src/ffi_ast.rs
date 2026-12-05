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

/// What the dogfooded `load_files` returned: the files it loaded in load order, or the load's
/// failure — every problem found, each in the file it names.
///
/// The outer `Err` is a value that does not have the declared shape, which is a bug in the two
/// declarations rather than in the source being loaded.
pub fn loaded_files_from_ffi(
    v: &FfiValue,
    entry: &str,
) -> R<Result<Vec<aipl_loader::LoadedFile>, aipl_syntax::Diagnostics>> {
    match v {
        FfiValue::Res(Ok(files)) => Ok(Ok(each(files, loaded_file)?)),
        FfiValue::Res(Err(failure)) => Ok(Err(load_failure(failure, entry)?)),
        other => Err(format!("expected a result, got {}", shape(other))),
    }
}

fn loaded_file(v: &FfiValue) -> R<aipl_loader::LoadedFile> {
    Ok(aipl_loader::LoadedFile {
        path: text(field(v, "path")?)?.into(),
        index: int(field(v, "index")?)? as u32,
        source: text(field(v, "source")?)?,
        items: each(field(v, "items")?, item)?,
        imports: each(field(v, "imports")?, resolved_import)?,
        syntax_builtins: each(field(v, "syntax_builtins")?, |callee| {
            let (case, _) = variant(callee)?;
            ast::Callee::from_case_name(case)
                .ok_or_else(|| format!("a syntax builtin {case}, which is no function"))
        })?,
        type_uses: each(field(v, "type_uses")?, span)?,
        builtin: flag(field(v, "builtin")?)?,
        embeds: has_embed(field(v, "items")?)?,
        declarations: each(field(v, "declarations")?, declaration)?,
        view: each(field(v, "view")?, |binding| {
            Ok((
                text(field(binding, "name")?)?,
                target(field(binding, "target")?)?,
            ))
        })?
        .into_iter()
        .collect(),
        import_sites: each(field(v, "import_sites")?, |site| {
            Ok(ast::ImportSite {
                span: span(field(site, "span")?)?,
                target: target(field(site, "target")?)?,
            })
        })?,
        variants: each(field(v, "variants")?, |declared| {
            Ok(aipl_loader::VariantCases {
                global: text(field(declared, "global")?)?,
                cases: each(field(declared, "cases")?, text)?,
            })
        })?,
    })
}

/// The global name an AIPL `Target` stands for.
fn target(v: &FfiValue) -> R<String> {
    let (case, payload) = variant(v)?;
    let value = at(payload, 0, case)?;
    Ok(match case {
        "Named" => text(value)?,
        "OfBuiltin" => {
            let (callee, _) = variant(value)?;
            ast::Callee::from_case_name(callee)
                .ok_or_else(|| format!("an import of {callee}, which is no function"))?
                .name()
                .to_string()
        }
        "OfOperator" => {
            let name = text(value)?;
            let (_, callee) = aipl_syntax::operator_builtin(&name)
                .ok_or_else(|| format!("an import of {name}, which provides no operator"))?;
            callee.name().to_string()
        }
        other => return Err(format!("no Target case {other}")),
    })
}

fn declaration(v: &FfiValue) -> R<aipl_loader::Declaration> {
    Ok(aipl_loader::Declaration {
        name: span_str(field(v, "name")?)?,
        public: flag(field(v, "public")?)?,
        function: flag(field(v, "function")?)?,
        cases: each(field(v, "cases")?, span_str)?,
    })
}

fn has_embed(items: &FfiValue) -> R<bool> {
    let found = each(items, |item| {
        let (case, payload) = variant(item)?;
        Ok(case == "Const"
            && maybe(field(at(payload, 0, case)?, "embedded")?, |_| Ok(()))?.is_some())
    })?;
    Ok(found.contains(&true))
}

/// A file parsed before, as the AIPL `LoadedFile` that `load_files` takes it as:
/// without its `items` and `type_uses`.
pub fn cached_file(path: &std::path::Path, file: &aipl_loader::ParsedFile) -> FfiValue {
    let text = |s: &str| FfiValue::Str(s.to_string());
    let array = |values: Vec<FfiValue>| FfiValue::Array(values);
    let case = |name: &str, payload| FfiValue::Variant(name.to_string(), payload);
    let span = |span: &Span| {
        FfiValue::Struct(vec![
            ("start".to_string(), FfiValue::Int(span.start as i64)),
            ("end".to_string(), FfiValue::Int(span.end as i64)),
        ])
    };
    let names = |names: &[ast::ImportName]| {
        array(
            names
                .iter()
                .map(|name| {
                    let alias = name.alias.as_deref().map(|alias| Box::new(text(alias)));
                    FfiValue::Struct(vec![
                        ("name".to_string(), text(&name.name)),
                        ("alias".to_string(), FfiValue::Opt(alias)),
                        ("span".to_string(), span(&name.span)),
                    ])
                })
                .collect(),
        )
    };
    let imports = file.imports.iter().map(|import| match import {
        aipl_loader::ResolvedImport::FromFile {
            names: imported,
            from,
            written,
            span: at,
        } => case(
            "FromFile",
            vec![
                names(imported),
                text(&from.to_string_lossy()),
                text(written),
                span(at),
            ],
        ),
        aipl_loader::ResolvedImport::FromLibrary {
            names: imported,
            library,
            span: at,
        } => case(
            "FromLibrary",
            vec![names(imported), text(library), span(at)],
        ),
    });
    let name = |name: &ast::SpanStr| {
        FfiValue::Struct(vec![
            ("text".to_string(), text(&name.text)),
            ("span".to_string(), span(&name.span)),
        ])
    };
    let declarations = file.declarations.iter().map(|declared| {
        FfiValue::Struct(vec![
            ("name".to_string(), name(&declared.name)),
            ("public".to_string(), FfiValue::Int(declared.public.into())),
            (
                "function".to_string(),
                FfiValue::Int(declared.function.into()),
            ),
            (
                "cases".to_string(),
                array(declared.cases.iter().map(name).collect()),
            ),
        ])
    });
    // An AIPL `Callee` case is named as the arm that stands for it is.
    let callees = file
        .syntax_builtins
        .iter()
        .map(|callee| case(&format!("{callee:?}"), Vec::new()));
    let field = |name: &str, value| (name.to_string(), value);
    FfiValue::Struct(vec![
        field("path", text(&path.to_string_lossy())),
        field("index", FfiValue::Int(0)),
        field("source", text(&file.source)),
        field("items", array(Vec::new())),
        field("imports", array(imports.collect())),
        field("syntax_builtins", array(callees.collect())),
        field("type_uses", array(Vec::new())),
        field("builtin", FfiValue::Int(0)),
        field("declarations", array(declarations.collect())),
        // Worked out afresh by each load.
        field("variants", array(Vec::new())),
        field("view", array(Vec::new())),
        field("import_sites", array(Vec::new())),
    ])
}

fn resolved_import(v: &FfiValue) -> R<aipl_loader::ResolvedImport> {
    let (case, payload) = variant(v)?;
    let names = each(at(payload, 0, case)?, import_name)?;
    Ok(match case {
        "FromFile" => aipl_loader::ResolvedImport::FromFile {
            names,
            from: text(at(payload, 1, case)?)?.into(),
            written: text(at(payload, 2, case)?)?,
            span: span(at(payload, 3, case)?)?,
        },
        "FromLibrary" => aipl_loader::ResolvedImport::FromLibrary {
            names,
            library: text(at(payload, 1, case)?)?,
            span: span(at(payload, 2, case)?)?,
        },
        other => return Err(unknown("ResolvedImport", other)),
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
    let mut declared = Vec::new();
    let FfiValue::Array(written) = field(sig, "type_vars")? else {
        return Err("expected an array of type parameters".to_string());
    };
    for tp in written {
        match variant(field(tp, "bound")?)? {
            ("Arm", payload) => {
                arms.push((text(field(tp, "name")?)?, text(at(payload, 0, "Arm")?)?))
            }
            _ => declared.push(type_param(tp)?),
        }
    }
    let (case_vars, type_vars): (Vec<_>, Vec<_>) = declared
        .into_iter()
        .partition(|p| p.bound == ast::Bound::Cases);
    let mut case_params: Vec<String> = case_vars.into_iter().map(|p| p.name).collect();
    case_params.extend(arms.iter().map(|(arm, _)| arm.clone()));
    let mut params: Vec<ast::Param> = each(field(sig, "params")?, param)?;
    let mut return_ty = maybe(field(sig, "return_ty")?, ty)?;
    for (arm, of) in &arms {
        let stands_for = ast::Type::Without(
            Box::new(ast::Type::TypeVar(of.clone())),
            ast::Exclusion::NamedCase(arm.clone()),
        );
        for p in &mut params {
            replace_type_var(&mut p.ty, arm, &stands_for);
        }
        if let Some(r) = &mut return_ty {
            replace_type_var(r, arm, &stands_for);
        }
    }
    Ok(ast::Function {
        name: span_str(field(v, "name")?)?,
        visibility: function_visibility(v)?,
        sig: ast::Signature {
            type_vars,
            case_params,
            arm_params: arms,
            params,
            effects: each(field(sig, "effects")?, text)?,
            return_ty,
        },
        body: expr(field(v, "body")?)?,
        doc: maybe(field(v, "doc")?, text)?,
    })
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
    Ok(ast::ImportName {
        name: text(field(v, "name")?)?,
        alias: maybe(field(v, "alias")?, text)?,
        span: span(field(v, "span")?)?,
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

fn ty(v: &FfiValue) -> R<ast::Type> {
    use ast::Type as T;
    let (case, payload) = variant(v)?;
    let one = |i: usize| -> R<Box<T>> { Ok(Box::new(ty(at(payload, i, case)?)?)) };
    Ok(match case {
        "Unit" => T::Unit,
        "Primitive" => T::Primitive(primitive(at(payload, 0, case)?)?),
        "Named" => T::Named(text(at(payload, 0, case)?)?),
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
        "Generic" => T::Generic(
            text(at(payload, 0, case)?)?,
            each(at(payload, 1, case)?, ty)?,
        ),
        "Any" => T::Any,
        "Without" => T::Without(one(0)?, exclusion(at(payload, 1, case)?)?),
        other => return Err(unknown("Ty", other)),
    })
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
        "ArrayRest" => ast::Pattern::ArrayRest(each(at(payload, 0, case)?, pattern_element)?),
        "ArrayNested" => ast::Pattern::ArrayNested(each(at(payload, 0, case)?, pattern)?),
        "Wildcard" => ast::Pattern::Wildcard,
        "Tuple" => ast::Pattern::Tuple(each(at(payload, 0, case)?, pattern)?),
        "Nested" => ast::Pattern::Nested {
            name: text(at(payload, 0, case)?)?,
            args: each(at(payload, 1, case)?, pattern)?,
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

fn expr(v: &FfiValue) -> R<ast::Expr> {
    let built = ast::Expr::new(expr_kind(field(v, "kind")?)?, span(field(v, "span")?)?);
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
    Ok(match v_field(v, "name_span") {
        Some(name_span) => {
            let name_span = span(name_span)?;
            if name_span.is_empty() {
                built
            } else {
                built.with_name_span(name_span)
            }
        }
        None => built,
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

/// What a call is to. A call a file wrote has the name it wrote, which is resolved here (an
/// artifact built before `CallName` holds the bare text); one the compiler made of another form has
/// no name, and is to the function its callee case says.
fn call_callee(name: &FfiValue, callee: &FfiValue) -> R<ast::Callee> {
    if let FfiValue::Str(written) = name {
        return Ok(ast::Callee::resolve(written.clone()));
    }
    match variant(name)? {
        ("Spelled", payload) => Ok(ast::Callee::resolve(text(at(payload, 0, "Spelled")?)?)),
        ("Synthesized", _) => {
            let (case, _) = variant(callee)?;
            ast::Callee::from_case_name(case)
                .ok_or_else(|| format!("a synthesized call to {case}, which is no function"))
        }
        (other, _) => Err(unknown("CallName", other)),
    }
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
        "Ident" => K::Ident(name(0)?),
        "Call" => K::Call(
            call_callee(at(payload, 0, case)?, at(payload, 3, case)?)?,
            each(at(payload, 1, case)?, expr)?,
            flag(at(payload, 2, case)?)?,
        ),
        "Neg" => K::Neg(sub(0)?),
        "If" => K::If(sub(0)?, sub(1)?, sub(2)?),
        "Construct" => K::Construct(name(0)?, each(at(payload, 1, case)?, field_init)?),
        "Field" => K::Field(sub(0)?, name(1)?),
        "Let" => K::Let(
            name(0)?,
            maybe(at(payload, 1, case)?, ty)?,
            sub(2)?,
            sub(3)?,
        ),
        "LetMut" => K::LetMut(
            name(0)?,
            maybe(at(payload, 1, case)?, ty)?,
            sub(2)?,
            sub(3)?,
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
        "KwArg" => K::KwArg(name(0)?, sub(1)?, flag(at(payload, 2, case)?)?),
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
