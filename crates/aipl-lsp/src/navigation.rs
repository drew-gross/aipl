//! Go-to-definition and find-references, answered by the compiler's own
//! decisions.
//!
//! The type checker has to work out what every field read, call and struct
//! literal refers to in order to type a program ([`aipl_syntax::resolution`]).
//! A [`Navigation`] is that, turned into places in files: for every name the
//! checker resolved, where it is written and where its declaration is. Nothing
//! here looks at a name's spelling to decide what it means, so `p.name`, `name(p)`
//! and `T { name: v }` go where the compiler sends them and a field never
//! resolves to a function that happens to share its name.
//!
//! A navigation exists only for a program the checker accepted, and describes
//! exactly the text it was built from. A request made before that, or against a
//! document that does not compile, is answered with an error saying so rather
//! than with an empty result, so that "the server is still working" and "this
//! does not compile" are never mistaken for "nothing refers to this".

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use aipl_codegen::Frontend;
use aipl_syntax::ast::{Item, TypeParam, Visibility};
use aipl_syntax::resolution::Target;
use aipl_syntax::{mangled_file_id, source_position, Span};

use crate::server::resolved;

/// Where a name is written or declared: a file, resolved, and the span of the
/// name in it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Site {
    pub file: PathBuf,
    pub span: Span,
}

/// What the compiler sent a written name to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    /// A declaration written in a file.
    Declared(Site),
    /// A builtin with no source to jump to: the compiler expands it itself.
    Native(String),
}

/// What a navigation holds about one program. See the module docs.
#[derive(Debug, Default)]
pub(crate) struct Navigation {
    /// Each written name the checker resolved, and what it resolved to.
    uses: Vec<(Site, Found)>,
    /// Each declaration name written in the program, which is also the thing it
    /// resolves to: the cursor on a field's own declaration asks for its uses.
    declarations: Vec<Site>,
    /// The names that bind a local some use reads: a `let`, a `for`, a pattern's binder.
    binders: Vec<Site>,
    /// The names of keyword parameters: those with a default, which a call names.
    keyword_parameters: Vec<Site>,
    /// The names of the functions and constants not declared `pub`.
    private: Vec<Site>,
    /// The places standing for builtins, each with the builtin's name (`len`, `parse_json`).
    builtins: Vec<(Site, String)>,
    /// The text of every file the program was built from, as the checker saw it,
    /// because a span means nothing against any other version of its file.
    sources: HashMap<PathBuf, String>,
    /// The files loaded as builtins, whose names this may not all hold, as it
    /// would with the file as the root: its builtin function is not recorded, and
    /// its tests are not loaded.
    partial: HashSet<PathBuf>,
}

/// The answer to "what is under the cursor".
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Under {
    /// A name the compiler resolved to declarations written in files: one, or
    /// two when the name stands for a field and a local at once (`T { kind }`).
    Declared(Vec<Site>),
    /// A name the compiler resolved to a builtin that has no source.
    Native(String),
    /// Nothing the compiler resolved — neither a use nor a declaration it knows.
    Nothing,
}

impl Navigation {
    /// What the checker decided about `frontend`'s program, read as places.
    ///
    /// `root` is the file the program was loaded from. Its items keep their
    /// source names while every other file's are mangled with the file's id,
    /// which is how a name is traced back to a file (see
    /// [`aipl_syntax::source_position`]).
    pub fn new(frontend: &Frontend, root: &std::path::Path, root_text: &str) -> Navigation {
        let program = &frontend.program;
        let root = resolved(root);
        let mut sources: HashMap<PathBuf, String> = program
            .sources
            .iter()
            .filter(|source| !source.path.is_empty())
            .map(|source| (resolved(Path::new(&source.path)), source.source.clone()))
            .collect();
        // The root was read from the editor's buffer, which the loader's own
        // copy of it already is — but say so rather than rely on it.
        sources.insert(root.clone(), root_text.to_string());
        let files: Vec<Option<PathBuf>> = program
            .sources
            .iter()
            .map(|source| {
                (!source.path.is_empty()).then(|| resolved(PathBuf::from(&source.path).as_path()))
            })
            .collect();
        // The file an item's name was written in. A builtin's own sources are
        // not part of what a program's author wrote, so nothing in one is a
        // place to jump from or to.
        let file_of = |name: &str| -> Option<PathBuf> {
            if name.starts_with("__builtin_") {
                // The file of a builtin, opened on its own, is what its author writes: the
                // function it declares is named `__builtin_<file stem without builtin_>`.
                let own = root
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| name.strip_prefix("__") == Some(stem));
                return own.then(|| root.clone());
            }
            // A constant's initializer and a test body are functions named after what they are
            // made of (`__const$<name>`, `__test$<name>`), so the file's id is in the name inside.
            let written = name
                .strip_prefix(aipl_syntax::CONSTANT_INITIALIZER_PREFIX)
                .unwrap_or_else(|| aipl_syntax::without_test_prefix(name));
            match mangled_file_id(written) {
                Some(_) => files
                    .get(source_position(&program.sources, written)? as usize)?
                    .clone(),
                None => Some(root.clone()),
            }
        };

        // The file `builtin_x.aipl` declares `__builtin_x` when it is loaded as a builtin.
        let partial: HashSet<PathBuf> = files
            .iter()
            .flatten()
            .filter(|file| **file != root)
            .filter(|file| {
                let stem = file.file_stem().and_then(|stem| stem.to_str());
                stem.is_some_and(|stem| {
                    program.items.iter().any(
                        |item| matches!(item, Item::Fn(f) if f.name.strip_prefix("__") == Some(stem)),
                    )
                })
            })
            .cloned()
            .collect();
        let mut functions: HashMap<&str, Site> = HashMap::new();
        let mut parameters: HashMap<(&str, &str), Site> = HashMap::new();
        let mut structs: HashMap<&str, Site> = HashMap::new();
        let mut variants: HashMap<&str, Site> = HashMap::new();
        let mut fields: HashMap<(&str, &str), Site> = HashMap::new();
        let mut cases: HashMap<(&str, &str), Site> = HashMap::new();
        // The named payload slots of cases: by variant, case and slot, and by the constructor's
        // name (`Case@Variant`) and slot, which is how a keyword argument names its callee.
        let mut case_fields: HashMap<(&str, &str, &str), Site> = HashMap::new();
        let mut constructor_params: HashMap<(String, String), Site> = HashMap::new();
        let mut declarations: Vec<Site> = Vec::new();
        let mut binders: Vec<Site> = Vec::new();
        let mut keyword_parameters: Vec<Site> = Vec::new();
        let mut private: Vec<Site> = Vec::new();
        let mut builtins: Vec<(Site, String)> = Vec::new();
        // The items that declare type parameters, with where each starts in its
        // file: an item runs from its name to the next item's, so a type
        // parameter written in an annotation belongs to the item it sits in.
        let mut item_starts: HashMap<PathBuf, Vec<(usize, Vec<&TypeParam>)>> = HashMap::new();
        for item in &frontend.program.items {
            match item {
                // A block's body and the function standing for a `.benchmark` block are named for
                // what they hang from and written nowhere. A helper declared in a block is
                // written, so it is a declaration like any other, and a call to it from the
                // block goes to it.
                Item::Fn(f)
                    if matches!(
                        f.visibility,
                        Visibility::Test { .. }
                            | Visibility::BenchmarkBody { .. }
                            | Visibility::BenchmarkStandIn { .. }
                            | Visibility::BlockCarrier
                    ) => {}
                Item::Fn(f) => {
                    if let Some(file) = file_of(&f.name).filter(|_| written(&f.name.span)) {
                        item_starts
                            .entry(file)
                            .or_default()
                            .push((f.name.span.start, f.sig.type_vars.iter().collect()));
                    }
                    if let Some(file) = file_of(&f.name).filter(|_| written(&f.name.span)) {
                        let site = Site {
                            file,
                            span: f.name.span.clone(),
                        };
                        functions.insert(&f.name, site.clone());
                        if !f.visibility.is_pub() {
                            private.push(site.clone());
                        }
                        declarations.push(site);
                    }
                    // A parameter is a place to jump to whether or not the body
                    // reads it: a keyword parameter may only be supplied by a call.
                    if let Some(file) = file_of(&f.name) {
                        for param in f.sig.params.iter().filter(|p| written(&p.name_span.0)) {
                            let site = Site {
                                file: file.clone(),
                                span: param.name_span.0.clone(),
                            };
                            parameters.insert((&f.name, &param.name), site.clone());
                            if param.default.is_some() {
                                keyword_parameters.push(site.clone());
                            }
                            declarations.push(site);
                        }
                    }
                }
                Item::Struct(s) if builtin_type(&s.name).is_some() => {
                    // A builtin type's declaration is in the compiler's own source, which has no
                    // file to open: its text is written out as a place to go, like a builtin
                    // function's signature.
                    let Some((site, field_sites)) =
                        builtin_type_found(s, &program.sources, &mut sources)
                    else {
                        continue;
                    };
                    builtins.push((
                        site.clone(),
                        s.name.trim_start_matches("__builtin_").to_string(),
                    ));
                    structs.insert(&s.name, site);
                    for (field, site) in field_sites {
                        fields.insert((&s.name, field), site);
                    }
                }
                Item::Struct(s) => {
                    let Some(file) = file_of(&s.name) else {
                        continue;
                    };
                    if written(&s.name.span) {
                        item_starts
                            .entry(file.clone())
                            .or_default()
                            .push((s.name.span.start, s.type_vars.iter().collect()));
                    }
                    if written(&s.name.span) {
                        let site = Site {
                            file: file.clone(),
                            span: s.name.span.clone(),
                        };
                        structs.insert(&s.name, site.clone());
                        declarations.push(site);
                    }
                    for field in s.fields.iter().filter(|f| written(&f.name.span)) {
                        let site = Site {
                            file: file.clone(),
                            span: field.name.span.clone(),
                        };
                        fields.insert((&s.name, &field.name), site.clone());
                        declarations.push(site);
                    }
                }
                Item::Variant(v) => {
                    if let Some(file) = file_of(&v.name).filter(|_| written(&v.name.span)) {
                        item_starts
                            .entry(file)
                            .or_default()
                            .push((v.name.span.start, v.type_vars.iter().collect()));
                    }
                    if let Some(file) = file_of(&v.name).filter(|_| written(&v.name.span)) {
                        let site = Site {
                            file,
                            span: v.name.span.clone(),
                        };
                        variants.insert(&v.name, site.clone());
                        declarations.push(site);
                    }
                    if let Some(file) = file_of(&v.name) {
                        for case in v.cases.iter().filter(|c| written(&c.name.span)) {
                            let site = Site {
                                file: file.clone(),
                                span: case.name.span.clone(),
                            };
                            cases.insert((&v.name, &case.name), site.clone());
                            declarations.push(site);
                            for slot in case.payload.iter().filter(|p| written(&p.name_span.0)) {
                                let Some(name) = slot.name.as_deref() else {
                                    continue;
                                };
                                let site = Site {
                                    file: file.clone(),
                                    span: slot.name_span.0.clone(),
                                };
                                case_fields.insert((&v.name, &case.name, name), site.clone());
                                constructor_params.insert(
                                    (format!("{}@{}", case.name.text, v.name), name.to_string()),
                                    site.clone(),
                                );
                                declarations.push(site);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        for owners in item_starts.values_mut() {
            owners.sort_by_key(|(start, _)| *start);
            owners.dedup_by_key(|(start, _)| *start);
        }
        for (file, owners) in &item_starts {
            for (_, type_vars) in owners {
                for type_var in type_vars.iter().filter(|t| written(&t.name_span.0)) {
                    declarations.push(Site {
                        file: file.clone(),
                        span: type_var.name_span.0.clone(),
                    });
                }
            }
        }

        // A named refinement is expanded away before the checker, so its declaration is
        // known only from what the loader recorded of each file.
        let mut refinements: HashMap<&str, Site> = HashMap::new();
        for source in program.sources.iter().filter(|s| !s.path.is_empty()) {
            let file = resolved(Path::new(&source.path));
            for refinement in &source.refinements {
                let site = Site {
                    file: file.clone(),
                    span: refinement.span.clone(),
                };
                refinements.insert(&refinement.target, site.clone());
                declarations.push(site);
            }
        }

        // A constant is replaced by its value before the checker sees it, so its declaration and
        // its uses are known only from what the loader recorded of each file.
        let mut constants: HashMap<&str, Site> = HashMap::new();
        for source in program.sources.iter().filter(|s| !s.path.is_empty()) {
            let file = resolved(Path::new(&source.path));
            private.extend(source.private_constants.iter().map(|span| Site {
                file: file.clone(),
                span: span.clone(),
            }));
            for constant in &source.constants {
                let site = Site {
                    file: file.clone(),
                    span: constant.span.clone(),
                };
                constants.insert(&constant.target, site.clone());
                declarations.push(site);
            }
        }

        let mut uses: Vec<(Site, Found)> = Vec::new();
        // The names in each file's import lists, which the loader bound.
        for source in program.sources.iter().filter(|s| !s.path.is_empty()) {
            let file = resolved(Path::new(&source.path));
            // Names written in type annotations: a type, never a function.
            for written in &source.type_uses {
                let declared = structs
                    .get(written.target.as_str())
                    .or_else(|| variants.get(written.target.as_str()))
                    .or_else(|| refinements.get(written.target.as_str()))
                    // A case written as a type (`Circle`, or `xs.collect_arms::<Circle>()`) is
                    // named by its constructor's name, `Case@Variant`.
                    .or_else(|| {
                        let (case, variant) = written.target.split_once('@')?;
                        cases.get(&(variant, case))
                    })
                    .cloned()
                    .map(Found::Declared)
                    .or_else(|| builtin_type(&written.target).map(Found::Native));
                if let Some(found) = declared {
                    uses.push((
                        Site {
                            file: file.clone(),
                            span: written.span.clone(),
                        },
                        found,
                    ));
                }
            }
            // A type parameter written in an annotation is the one the item
            // holding it declares: the item that starts last before it.
            let owners = item_starts.get(&file).map(Vec::as_slice).unwrap_or(&[]);
            for at in &source.type_var_uses {
                let Some(name) = source.source.get(at.clone()) else {
                    continue;
                };
                let Some((_, type_vars)) =
                    owners.iter().rev().find(|(start, _)| *start <= at.start)
                else {
                    continue;
                };
                if let Some(declared) = type_vars.iter().find(|t| t.name == name) {
                    if written(&declared.name_span.0) {
                        uses.push((
                            Site {
                                file: file.clone(),
                                span: at.clone(),
                            },
                            Found::Declared(Site {
                                file: file.clone(),
                                span: declared.name_span.0.clone(),
                            }),
                        ));
                    }
                }
            }
            for constant_use in &source.constant_uses {
                if let Some(site) = constants.get(constant_use.target.as_str()) {
                    uses.push((
                        Site {
                            file: file.clone(),
                            span: constant_use.span.clone(),
                        },
                        Found::Declared(site.clone()),
                    ));
                }
            }
            // The case a `without` clause leaves out is that case of the variant
            // the clause refines.
            for exclusion in &source.exclusion_uses {
                let Some(name) = source.source.get(exclusion.span.clone()) else {
                    continue;
                };
                if let Some(site) = cases.get(&(exclusion.target.as_str(), name)) {
                    uses.push((
                        Site {
                            file: file.clone(),
                            span: exclusion.span.clone(),
                        },
                        Found::Declared(site.clone()),
                    ));
                }
            }
            // A keyword argument's name is the parameter it was passed for.
            for keyword in &source.keyword_uses {
                if let Some(site) = parameters
                    .get(&(keyword.callee.as_str(), keyword.param.as_str()))
                    .or_else(|| {
                        constructor_params.get(&(keyword.callee.clone(), keyword.param.clone()))
                    })
                {
                    uses.push((
                        Site {
                            file: file.clone(),
                            span: keyword.span.clone(),
                        },
                        Found::Declared(site.clone()),
                    ));
                }
            }
            for import in &source.imports {
                let found = match import.target.strip_prefix("__builtin_") {
                    Some(builtin) => builtin_found(builtin, &mut sources, &mut builtins)
                        .or_else(|| {
                            structs
                                .get(import.target.as_str())
                                .cloned()
                                .map(Found::Declared)
                        })
                        .or_else(|| builtin_type(&import.target).map(Found::Native)),
                    // A case is imported by its constructor's name, `Case@Variant`.
                    None => functions
                        .get(import.target.as_str())
                        .or_else(|| structs.get(import.target.as_str()))
                        .or_else(|| variants.get(import.target.as_str()))
                        .or_else(|| refinements.get(import.target.as_str()))
                        .or_else(|| constants.get(import.target.as_str()))
                        .or_else(|| {
                            let (case, variant) = import.target.split_once('@')?;
                            cases.get(&(variant, case))
                        })
                        .cloned()
                        .map(Found::Declared),
                };
                if let Some(found) = found {
                    uses.push((
                        Site {
                            file: file.clone(),
                            span: import.span.clone(),
                        },
                        found,
                    ));
                }
            }
        }
        for resolution in &frontend.resolutions {
            let Some(file) = file_of(&resolution.in_fn) else {
                continue;
            };
            let found = match &resolution.target {
                Target::Field { owner, field } => fields
                    .get(&(owner.as_str(), field.as_str()))
                    .cloned()
                    .map(Found::Declared)
                    .or_else(|| {
                        builtin_type(owner).map(|owner| Found::Native(format!("{owner}.{field}")))
                    }),
                Target::CaseField {
                    variant,
                    case,
                    field,
                } => case_fields
                    .get(&(variant.as_str(), case.as_str(), field.as_str()))
                    .cloned()
                    .map(Found::Declared),
                Target::Struct(name) => structs
                    .get(name.as_str())
                    .cloned()
                    .map(Found::Declared)
                    .or_else(|| builtin_type(name).map(Found::Native)),
                Target::Case { variant, case } => cases
                    .get(&(variant.as_str(), case.as_str()))
                    .cloned()
                    .map(Found::Declared),
                Target::Function(name) => match name.strip_prefix("__builtin_") {
                    Some(builtin) => builtin_found(builtin, &mut sources, &mut builtins),
                    None => functions.get(name.as_str()).cloned().map(Found::Declared),
                },
                Target::Local(span) => {
                    let site = Site {
                        file: file.clone(),
                        span: span.clone(),
                    };
                    declarations.push(site.clone());
                    binders.push(site.clone());
                    Some(Found::Declared(site))
                }
            };
            if let Some(found) = found {
                uses.push((
                    Site {
                        file,
                        span: resolution.at.clone(),
                    },
                    found,
                ));
            }
        }
        // The same finding can arrive more than once.
        uses.sort_by(|a, b| {
            (&a.0.file, a.0.span.start, a.0.span.end).cmp(&(
                &b.0.file,
                b.0.span.start,
                b.0.span.end,
            ))
        });
        uses.dedup();
        declarations.sort_by(|a, b| {
            (&a.file, a.span.start, a.span.end).cmp(&(&b.file, b.span.start, b.span.end))
        });
        declarations.dedup();
        binders.sort_by(|a, b| {
            (&a.file, a.span.start, a.span.end).cmp(&(&b.file, b.span.start, b.span.end))
        });
        binders.dedup();
        Navigation {
            uses,
            declarations,
            binders,
            keyword_parameters,
            private,
            builtins,
            sources,
            partial,
        }
    }

    /// What the compiler resolved the name at `offset` of `file` to.
    pub fn under(&self, file: &std::path::Path, offset: usize) -> Under {
        let file = resolved(file);
        let covers =
            |site: &Site| site.file == file && site.span.start <= offset && offset <= site.span.end;
        let covering: Vec<&(Site, Found)> =
            self.uses.iter().filter(|(site, _)| covers(site)).collect();
        // The narrowest name under the cursor: a name inside a longer one is the
        // one being pointed at.
        if let Some(narrowest) = covering.iter().map(|(site, _)| site.span.len()).min() {
            let mut declared: Vec<Site> = Vec::new();
            let mut native = None;
            for (_, found) in covering
                .iter()
                .filter(|(site, _)| site.span.len() == narrowest)
            {
                match found {
                    Found::Declared(site) if !declared.contains(site) => {
                        declared.push(site.clone())
                    }
                    Found::Declared(_) => {}
                    Found::Native(name) => native = Some(name.clone()),
                }
            }
            // A name that is also a declaration — a field read out into a binder, `Expr { span }`
            // in a pattern — stands for that binding too. Only a declaration written exactly where
            // the name is: a binder, not any declaration that happens to share the span.
            for (name, _) in covering
                .iter()
                .filter(|(site, _)| site.span.len() == narrowest)
            {
                for site in self
                    .binders
                    .iter()
                    .filter(|site| site.file == name.file && site.span == name.span)
                {
                    if !declared.contains(site) && !declared.is_empty() {
                        declared.push(site.clone());
                    }
                }
            }
            return match (declared.is_empty(), native) {
                (false, _) => Under::Declared(declared),
                (true, Some(name)) => Under::Native(name),
                (true, None) => Under::Nothing,
            };
        }
        match self.declarations.iter().find(|site| covers(site)) {
            Some(site) => Under::Declared(vec![site.clone()]),
            None => Under::Nothing,
        }
    }

    /// Whether the name `declaration` declares can only be written in its own
    /// file. That is so of a function or constant that is not `pub`, and of a
    /// binding: a `let`, a loop or pattern binder, or a parameter that is not a
    /// keyword parameter (one that is can be named by a call in another file).
    /// Only a binding some use reads is known to be one.
    pub fn is_file_local(&self, declaration: &Site) -> bool {
        let binding =
            self.binders.contains(declaration) && !self.keyword_parameters.contains(declaration);
        binding || self.private.contains(declaration)
    }

    /// The name of the builtin `declaration` is the place of, if it is one.
    pub fn builtin_named(&self, declaration: &Site) -> Option<&str> {
        let (_, name) = self.builtins.iter().find(|(site, _)| site == declaration)?;
        Some(name)
    }

    /// The source `file` had when the program was checked.
    pub fn source(&self, file: &Path) -> Option<&str> {
        self.sources.get(file).map(String::as_str)
    }

    /// Every file the program was built from.
    pub fn files(&self) -> impl Iterator<Item = &PathBuf> {
        self.sources.keys()
    }

    /// The files all of whose uses of names this holds.
    pub fn covered(&self) -> impl Iterator<Item = &PathBuf> {
        self.files().filter(|file| !self.partial.contains(*file))
    }

    /// Whether every file the program was built from still reads as it did,
    /// `read` giving a file's current text (`None` for one with no text to
    /// compare, such as a builtin's source).
    pub fn is_current(&self, read: &dyn Fn(&Path) -> Option<String>) -> bool {
        self.sources
            .iter()
            .all(|(file, text)| read(file).is_none_or(|now| now == *text))
    }

    /// Every written use of `declaration` this program has, in source order.
    pub fn uses_of(&self, declaration: &Site) -> Vec<Site> {
        let mut found: Vec<Site> = self
            .uses
            .iter()
            .filter(|(_, found)| matches!(found, Found::Declared(site) if site == declaration))
            .map(|(site, _)| site.clone())
            .collect();
        found.sort_by(|a, b| (&a.file, a.span.start).cmp(&(&b.file, b.span.start)));
        found
    }
}

/// A span that points at text: the empty one is the placeholder a synthesized
/// declaration carries.
fn written(span: &Span) -> bool {
    span.start < span.end
}

/// The name a builtin type is imported by (`Span`, `HttpResponse`), when `global` is the global
/// name of one. Such a type is declared in the compiler's own table, not in a file.
fn builtin_type(global: &str) -> Option<String> {
    let name = global.strip_prefix("__builtin_")?;
    aipl_syntax::IMPORTABLE_BUILTIN_TYPES
        .contains(&name)
        .then(|| name.to_string())
}

/// The place of the builtin struct `declared` and of each of its fields, in a file written out
/// for it: the struct as `builtin_types.aipl` spells it, with the `# ..` lines above. `None` when
/// that file is not among `program_sources`, the struct's name is not written in it, or the file
/// cannot be written. The file's text is added to `sources`.
fn builtin_type_found<'a>(
    declared: &'a aipl_syntax::ast::StructDecl,
    program_sources: &[aipl_syntax::ast::FileSource],
    sources: &mut HashMap<PathBuf, String>,
) -> Option<(Site, Vec<(&'a str, Site)>)> {
    let types_file = program_sources.iter().find(|source| {
        Path::new(&source.path).file_name() == Some(std::ffi::OsStr::new("builtin_types.aipl"))
    })?;
    let (text, name_at, braces_at) = struct_declaration(&types_file.source, &declared.name.span)?;
    let name = declared.name.trim_start_matches("__builtin_");
    let file = resolved(&crate::builtin_docs::document_type(name, &text)?);
    sources.entry(file.clone()).or_insert_with(|| text.clone());
    let site = Site {
        file: file.clone(),
        span: name_at..name_at + name.len(),
    };
    // Each field is found after the one before it, so a field named like part of a type is not
    // mistaken for it.
    let mut from = braces_at;
    let mut fields = Vec::new();
    for field in &declared.fields {
        let start = from + text[from..].find(&format!("{}:", field.name.text))?;
        from = start + field.name.text.len();
        fields.push((
            field.name.text.as_str(),
            Site {
                file: file.clone(),
                span: start..from,
            },
        ));
    }
    Some((site, fields))
}

/// The declaration of the struct whose name is at `name` in `source`, with the `# ..` lines
/// directly above it: its text, where the name starts in it, and where its braces open.
fn struct_declaration(source: &str, name: &Span) -> Option<(String, usize, usize)> {
    let mut start = source.get(..name.start)?.rfind('\n').map_or(0, |at| at + 1);
    while let Some(above) = source.get(..start.checked_sub(1)?) {
        let line_start = above.rfind('\n').map_or(0, |at| at + 1);
        if !source[line_start..start].starts_with('#') {
            break;
        }
        start = line_start;
    }
    let open = name.end + source.get(name.end..)?.find('{')?;
    let mut depth = 0usize;
    let mut end = None;
    for (at, c) in source[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(open + at + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let text = format!("{}\n", &source[start..end?]);
    Some((text, name.start - start, open - start))
}

/// A builtin written in AIPL is a place to jump to; a native one goes to a file of its
/// documentation.
/// The place found is added to `builtins` with the name.
fn builtin_found(
    name: &str,
    sources: &mut HashMap<PathBuf, String>,
    builtins: &mut Vec<(Site, String)>,
) -> Option<Found> {
    let builtin = aipl_index::builtin_canonical(name)?;
    let found = match builtin.file {
        // The compiler carries the file's text, so the place to open is a copy of it.
        Some((file, source)) => {
            let file = resolved(&crate::builtin_docs::source_file(
                file.file_name()?,
                &source,
            )?);
            sources.entry(file.clone()).or_insert(source);
            Found::Declared(Site {
                file,
                span: builtin.symbol.name_span,
            })
        }
        // No source to jump to, so the signature and docs are written out as a place to go.
        None => match crate::builtin_docs::document(&builtin.symbol) {
            Some((file, text, span)) => {
                let file = resolved(&file);
                sources.entry(file.clone()).or_insert(text);
                Found::Declared(Site { file, span })
            }
            None => Found::Native(name.to_string()),
        },
    };
    if let Found::Declared(site) = &found {
        builtins.push((site.clone(), name.to_string()));
    }
    Some(found)
}
