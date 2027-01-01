//! Linking a checked-in AIPL **dogfood artifact** — CLIF text plus a
//! `;`-comment manifest — into any cranelift [`Module`].
//!
//! The compiler dogfoods AIPL: some `.aipl` sources under `crates/*/src/` are
//! compiled ahead of time into checked-in `.clif` artifacts that the compiler
//! then calls through the FFI. Those artifacts get linked in two places, and
//! this crate is the single implementation both use:
//!
//! * **At build time**, `aipl-codegen`'s `build.rs` links them into an
//!   [`cranelift_object::ObjectModule`], producing machine code that ships
//!   inside the `aipl` binary — so a normal run pays no Cranelift cost at all.
//! * **At run time**, `Compilation::from_artifact` links them into a
//!   `JITModule`. The regeneration helpers use it to check IR they have
//!   generated before writing it out.
//!
//! The `AIPL_DOGFOOD_IR` staging override, which validates candidate IR across
//! the corpus before it is promoted, does not JIT: it lowers the candidate with
//! [`emit_object`], as promotion does, into a shared library that every process
//! loads, so the cost of compiling it is paid once and not once per process.
//!
//! Keeping one implementation is the point. The declaration order below is not
//! incidental — it reproduces the exact id↔name mapping the artifact's
//! `u0:<id>` references were emitted against — and two copies of that rule
//! would drift into a linker error nobody could read.
//!
//! This crate deliberately knows nothing about AIPL types: the manifest's
//! `; struct` / `; variant` lines and the FFI type tags on `; entry` lines are
//! handed back as raw text for `aipl-codegen` to interpret, because only the
//! runtime side needs them and pulling `aipl-syntax` in here would put it in
//! every build-script dependency graph.

use std::collections::{BTreeMap, HashMap};

use cranelift::codegen::ir::UserFuncName;
use cranelift::codegen::settings::{self, Configurable};
use cranelift::prelude::{types, AbiParam, Signature};
use cranelift_module::{DataDescription, FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

/// A `; struct` or `; variant` manifest line, handed back unparsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeLine {
    /// Body of a `; struct <body>` line.
    Struct(String),
    /// Body of a `; variant <body>` line.
    Variant(String),
}

/// One FFI-callable function the artifact exposes (a `; entry` line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub id: u32,
    /// The raw FFI type tags of the parameters; this crate never interprets them.
    pub params: Vec<String>,
    /// The raw FFI type tag of the result, likewise uninterpreted.
    pub ret: String,
}

/// A static data object (`; data`) — string literals that outgrew the inline
/// small-string threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataObject {
    pub id: u32,
    pub name: String,
    pub bytes: Vec<u8>,
}

/// The artifact's `;`-comment header, parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Runtime builtin imports, by the `FuncId` the CLIF refers to them by.
    pub imports: BTreeMap<u32, String>,
    /// FFI-callable functions, in manifest order.
    pub entries: Vec<Entry>,
    /// Static data objects, sorted by id.
    pub data: Vec<DataObject>,
    /// `; struct` / `; variant` lines, in manifest order, unparsed.
    pub types: Vec<TypeLine>,
    /// The `; array-abi` line's value — which array representation the
    /// artifact's code was compiled for — or `None` for an artifact that
    /// predates the line.
    ///
    /// Kept as the text rather than a type, because this crate does not know
    /// codegen's representations and should not have to: `aipl-codegen`'s
    /// `abi_of_manifest` checks it against the one it speaks, and refuses an
    /// artifact that names another.
    pub array_abi: Option<String>,
    /// The `; set-abi` line's value — which representation a **set** or **dict**
    /// has in the artifact's code — or `None` for one that predates the line.
    /// Kept as text for the reason `array_abi` is.
    pub set_abi: Option<String>,
}

/// The `; array-abi <repr>` header line. Written by the artifact generator for
/// the representation it emitted, and read back by an engine loaded from the
/// artifact, so that it marshals with the ABI the artifact's code actually
/// speaks rather than the one the running compiler would emit: without it,
/// changing the compiler's array representation would also relabel every
/// artifact compiled before the change.
pub const ARRAY_ABI_PREFIX: &str = "array-abi ";

/// The `; set-abi <repr>` header line: [`ARRAY_ABI_PREFIX`]'s counterpart for
/// sets and dicts, which switched representation on their own.
pub const SET_ABI_PREFIX: &str = "set-abi ";

/// Parse the `;`-comment manifest at the head of an artifact.
///
/// Scanning stops at the first `function ` line: everything the manifest
/// carries precedes the CLIF bodies, and the bodies themselves contain `;`
/// comments (Cranelift annotates each function with its mangled name) that
/// would otherwise be re-examined for no reason. On the prebuilt path this is
/// the *only* work done to the artifact text, so it stays proportional to the
/// header rather than to the megabytes of IR behind it.
pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let mut m = Manifest::default();
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with("function ") {
            break;
        }
        let Some(body) = line.strip_prefix(';') else {
            continue;
        };
        let body = body.trim();
        if let Some(rest) = body.strip_prefix(ARRAY_ABI_PREFIX) {
            m.array_abi = Some(rest.trim().to_string());
        } else if let Some(rest) = body.strip_prefix(SET_ABI_PREFIX) {
            m.set_abi = Some(rest.trim().to_string());
        } else if let Some(rest) = body.strip_prefix("struct ") {
            m.types.push(TypeLine::Struct(rest.to_string()));
        } else if let Some(rest) = body.strip_prefix("variant ") {
            m.types.push(TypeLine::Variant(rest.to_string()));
        } else if let Some(rest) = body.strip_prefix("import ") {
            let mut it = rest.split_whitespace();
            let id = parse_id(it.next(), "import")?;
            let sym = it
                .next()
                .ok_or_else(|| "`; import` line missing symbol".to_string())?;
            m.imports.insert(id, sym.to_string());
        } else if let Some(rest) = body.strip_prefix("entry ") {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            let name = toks
                .first()
                .ok_or_else(|| "`; entry` line missing name".to_string())?;
            let id = parse_id(toks.get(1).copied(), "entry")?;
            let arrow = toks
                .iter()
                .position(|t| *t == "->")
                .ok_or_else(|| "`; entry` line missing `->`".to_string())?;
            let ret = toks
                .get(arrow + 1)
                .ok_or_else(|| "`; entry` line missing return type".to_string())?;
            m.entries.push(Entry {
                name: name.to_string(),
                id,
                params: toks[2..arrow].iter().map(|t| t.to_string()).collect(),
                ret: ret.to_string(),
            });
        } else if let Some(rest) = body.strip_prefix("data ") {
            // `data <id> <name> <hex-bytes>`
            let mut it = rest.splitn(3, ' ');
            let id = parse_id(it.next(), "data")?;
            let name = it
                .next()
                .ok_or_else(|| "`; data` line missing name".to_string())?
                .to_string();
            let hex = it
                .next()
                .ok_or_else(|| "`; data` line missing bytes".to_string())?;
            if hex.len() % 2 != 0 {
                return Err("`; data` hex string has odd length".to_string());
            }
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| {
                    u8::from_str_radix(&hex[i..i + 2], 16)
                        .map_err(|_| format!("`; data` invalid hex at byte {i}"))
                })
                .collect::<Result<Vec<u8>, _>>()?;
            m.data.push(DataObject { id, name, bytes });
        }
    }
    m.data.sort_by_key(|d| d.id);
    Ok(m)
}

fn parse_id(tok: Option<&str>, kind: &str) -> Result<u32, String> {
    tok.and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("malformed `; {kind}` line: missing/invalid id"))
}

/// How to name the functions an artifact defines when declaring them on a
/// module.
///
/// The JIT does not care — nothing outside the module ever names those symbols,
/// so everything is [`Linkage::Local`] under a generated name. A prebuilt object
/// does care: the handful of `; entry` functions have to survive as real,
/// stably-named symbols for the Rust side to declare `extern` and call, while
/// the several hundred others stay local so they neither collide between
/// artifacts nor clutter the binary's symbol table.
pub struct LinkNames<'a> {
    /// Symbol prefix for locally-defined functions; the id is appended.
    pub local_prefix: &'a str,
    /// Ids to export instead, and the symbol name to export each under.
    pub exports: HashMap<u32, String>,
}

impl LinkNames<'_> {
    /// Everything local — the JIT case.
    pub fn local(prefix: &str) -> LinkNames<'_> {
        LinkNames {
            local_prefix: prefix,
            exports: HashMap::new(),
        }
    }
}

/// Declare and define every function and data object the artifact carries,
/// returning the resulting [`FuncId`]s indexed by artifact id.
///
/// Every function carries its real id in its `function u0:<id>` header, and the
/// bodies refer to each other by that id — so correctness here rests entirely on
/// declaring ids in ascending order, defined functions and runtime imports
/// interleaved exactly as the artifact numbered them. Each declaration is
/// checked against the id it was supposed to get, so a numbering break is a
/// clear error rather than a call landing on the wrong function.
///
/// The caller finalizes: `finalize_definitions` for a JIT module, `finish` for
/// an object one.
pub fn link_artifact<M: Module>(
    text: &str,
    manifest: &Manifest,
    module: &mut M,
    names: &LinkNames<'_>,
) -> Result<Vec<FuncId>, String> {
    // Re-declare static data objects in id order, so the `u1:<id>` references in
    // the function bodies resolve to the right bytes.
    for d in &manifest.data {
        let got = module
            .declare_data(&d.name, Linkage::Local, false, false)
            .map_err(|e| format!("declare artifact data {}: {e}", d.name))?;
        if got.as_u32() != d.id {
            return Err(format!(
                "artifact data id mismatch: expected {}, got {} (declaration order broke)",
                d.id,
                got.as_u32()
            ));
        }
        let mut desc = DataDescription::new();
        desc.set_align(8);
        desc.define(d.bytes.clone().into_boxed_slice());
        module
            .define_data(got, &desc)
            .map_err(|e| format!("define artifact data {}: {e}", d.name))?;
    }

    let parsed =
        cranelift_reader::parse_functions(text).map_err(|e| format!("parse artifact IR: {e}"))?;

    // Each parsed function's id is encoded in its `function u0:<id>` header.
    let mut defined: HashMap<u32, usize> = HashMap::new();
    for (i, f) in parsed.iter().enumerate() {
        let id = match &f.name {
            UserFuncName::User(u) if u.namespace == 0 => u.index,
            other => return Err(format!("artifact function has unexpected name {other:?}")),
        };
        if defined.insert(id, i).is_some() {
            return Err(format!("artifact defines function id {id} twice"));
        }
    }

    let max_id = defined
        .keys()
        .chain(manifest.imports.keys())
        .copied()
        .max()
        .ok_or_else(|| "artifact has no functions".to_string())?;

    let mut ids: Vec<FuncId> = Vec::with_capacity(max_id as usize + 1);
    for id in 0..=max_id {
        let got = match (manifest.imports.get(&id), defined.get(&id)) {
            (Some(sym), None) => {
                let sig = builtin_import_sig(module, sym);
                module
                    .declare_function(sym, Linkage::Import, &sig)
                    .map_err(|e| format!("declare artifact import {sym}: {e}"))?
            }
            (None, Some(&i)) => {
                let sig = parsed[i].signature.clone();
                let (name, linkage) = match names.exports.get(&id) {
                    Some(sym) => (sym.clone(), Linkage::Export),
                    None => (format!("{}{id}", names.local_prefix), Linkage::Local),
                };
                module
                    .declare_function(&name, linkage, &sig)
                    .map_err(|e| format!("declare artifact fn {id}: {e}"))?
            }
            (None, None) => {
                return Err(format!(
                    "artifact has neither a function nor an import for id {id}"
                ))
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "artifact id {id} is both a defined function and an import"
                ))
            }
        };
        if got.as_u32() != id {
            return Err(format!(
                "artifact id mismatch: expected {id}, declaration produced {} \
                 (declaration order broke)",
                got.as_u32()
            ));
        }
        ids.push(got);
    }

    let mut ctx = module.make_context();
    for f in &parsed {
        let id = match &f.name {
            UserFuncName::User(u) => u.index,
            _ => unreachable!("validated above"),
        };
        ctx.func = f.clone();
        module
            .define_function(ids[id as usize], &mut ctx)
            .map_err(|e| format!("define artifact fn {id}: {e:?}"))?;
        module.clear_context(&mut ctx);
    }
    Ok(ids)
}

/// Signature of a runtime import `sym`. All take/return i64 (pointers, ints, and
/// `bool`/`char` as i64); they differ only in arity and whether they return.
pub fn builtin_import_sig<M: Module>(module: &mut M, sym: &str) -> Signature {
    let sig = |params: usize, ret: bool| {
        let mut s = module.make_signature();
        for _ in 0..params {
            s.params.push(AbiParam::new(types::I64));
        }
        if ret {
            s.returns.push(AbiParam::new(types::I64));
        }
        s
    };
    match sym {
        "aipl_array_dec"
        | "aipl_arr_inc"
        | "aipl_rec_inc_strong"
        | "aipl_rec_dec_strong"
        | "aipl_rec_inc_weak"
        | "aipl_rec_dec_weak"
        | "aipl_count_insns"
        | "aipl_random_seed"
        | "aipl_count_call" => sig(1, false),
        // Test-runner hooks: `__test_end()` returns nothing; `__test_summary()`
        // returns the exit code.
        "aipl_test_end"
        | "aipl_test_fail_none"
        | "aipl_measure_begin"
        | "aipl_measure_end"
        | "aipl_clear_terminal"
        | "aipl_enter_alternate_screen"
        | "aipl_leave_alternate_screen"
        | "aipl_close_window"
        | "aipl_random_unshimmed" => sig(0, false),
        // Takes nothing, returns the reading.
        "aipl_test_summary"
        | "aipl_now_nanos"
        | "aipl_read_byte"
        | "aipl_monotonic_now"
        | "aipl_random_next"
        | "aipl_random_state"
        | "aipl_str_inline_capacity" => sig(0, true),
        // Shim slots: read one, or write one (returns nothing).
        "aipl_shim_get" | "aipl_measure_read" | "aipl_const_peek" => sig(1, true),
        // A constant's cache slot (index, byte size), and the registration of the
        // function that releases the cache at exit.
        "aipl_const_slot" => sig(2, true),
        "aipl_const_on_exit" => sig(1, false),
        "aipl_shim_set" | "aipl_move_to" | "aipl_show_window" | "aipl_show_view" => sig(2, false),
        "aipl_arr_drop_warr"
        | "aipl_arr_retain_warr"
        | "aipl_arr_drop_opt_warr"
        | "aipl_arr_retain_opt_warr" => sig(2, false),
        "aipl_arr_elem_ptr" => sig(3, true),
        "aipl_i64_len" | "aipl_u64_len" => sig(1, true),
        "aipl_float_len" => sig(2, true),
        "aipl_write_float" | "aipl_float_fixed_len" => sig(3, true),
        "aipl_write_float_fixed" => sig(4, true),
        "aipl_rec_alloc" | "aipl_write_i64" | "aipl_write_u64" => sig(2, true),
        "aipl_write_bytes" | "aipl_array_new" | "aipl_array_with_cap" => sig(3, true),
        // The bridge array value's entries (`arr24`): a window (the out value,
        // the source value, the bounds and the element type's three
        // descriptors); the block lent a window or an inline value; a slot
        // settled in place; a narrow set copied into an array; and a push onto
        // an integer array that may be inline.
        "aipl_arr_window" => sig(7, false),
        "aipl_arr_window_block" => sig(4, true),
        "aipl_arr_from_set_words" | "aipl_str_split" => sig(3, false),
        "aipl_arr_new" | "aipl_arr_with_cap" => sig(4, false),
        "aipl_arr_truncate" | "aipl_arr_set_drop" => sig(2, false),
        "aipl_arr_push_small" => sig(3, true),
        "aipl_arr_reversed" => sig(5, false),
        "aipl_arr_sort" => sig(6, false),
        "aipl_arr_push" => sig(7, false),
        "aipl_arr_push_from"
        | "aipl_arr_reserve_from"
        | "aipl_arr_extend_from"
        | "aipl_arr_splice_from" => {
            sig(6, false)
        }
        "aipl_arr_writable" => sig(5, false),
        "aipl_set_contains" | "aipl_dict_get" | "aipl_dict_contains_key" => sig(4, true),
        "aipl_set_contains_by" => sig(5, true),
        "aipl_set_insert" => sig(7, false),
        "aipl_set_insert_by" => sig(8, false),
        "aipl_set_union" => sig(9, false),
        "aipl_set_union_by" => sig(10, false),
        "aipl_dict_insert" | "aipl_dict_remove" | "aipl_dict_set" => sig(6, false),
        "aipl_arr_join" => sig(8, false),
        "aipl_arr_join_edged" => sig(9, false),
        "aipl_arr_settle" => sig(4, false),
        // The parts, `join`'s three separators, and the element type's three
        // descriptors; the joined array comes back in a register.
        // The `str` entry points, mirroring `builtin_import_sig` in
        // `aipl-codegen`. A `str` argument is a `*const Str`, so it is one word
        // like any other; a `str` *result* is written through a leading out
        // pointer, which is why the producers below take one more argument than
        // their arity suggests and return nothing.
        "aipl_inc" | "aipl_dec" | "aipl_print" | "aipl_put" | "aipl_print_error"
        | "aipl_test_begin" | "aipl_test_fail" => sig(1, false),
        "aipl_assert" => sig(2, false),
        "aipl_str_len"
        | "aipl_str_hash"
        | "aipl_str_write_ptr"
        | "aipl_str_iter_next" => sig(1, true),
        "aipl_str_iter_init"
        | "aipl_arr_drop_str"
        | "aipl_arr_retain_str"
        | "aipl_arr_drop_opt_str"
        | "aipl_arr_retain_opt_str"
        | "aipl_str_grew"
        | "aipl_str_push_byte"
        | "aipl_str_append"
        | "aipl_str_reserve"
        // ...and the producers of exactly one `str` from none or one:
        | "aipl_next_event"
        | "aipl_trim"
        | "aipl_str_reverse"
        | "aipl_str_sort"
        | "aipl_str_heap"
        | "aipl_str_pack_inline"
        | "aipl_str_alloc" => sig(2, false),
        "aipl_str_eq"
        | "aipl_str_cmp"
        | "aipl_str_starts_with"
        | "aipl_str_ends_with"
        | "aipl_str_ends_with_char"
        | "aipl_str_contains"
        | "aipl_char_at"
        // The next or previous member of a char set after a position (the set, the position),
        // which is how a `for` over a `#{char}` steps.
        | "aipl_charset_next"
        | "aipl_charset_prev"
        | "aipl_str_data" => sig(2, true),
        "aipl_concat" | "aipl_str_rope" => sig(3, false),
        // The out pointer, the parts, and `join`'s three separators.
        "aipl_str_join" => sig(5, false),
        "aipl_str_join_edged" => sig(6, false),
        // The out pointer, the addresses of the pieces, how many, the three separators and the edges.
        "aipl_str_join_addresses" => sig(7, false),
        "aipl_str_split_len"
        | "aipl_read_file_to_string"
        | "aipl_write_string_to_file"
        // The part out pointer and the split cursor; the flag comes back in a
        // register.
        | "aipl_str_split_iter_next" => sig(2, true),
        // The cursor, the source, and the separator.
        "aipl_str_split_iter_init" => sig(3, false),
        "aipl_list_files" => sig(2, true),
        // The out pointer for the line; the flag comes back in a register.
        "aipl_read_line" | "aipl_get_homedir" => sig(1, true),
        "aipl_char_to_str" => sig(2, false),
        "aipl_execute_program" | "aipl_http_get" => sig(3, false),
        "aipl_str_starts_with_at" | "aipl_str_starts_with_char" => sig(3, true),
        "aipl_str_slice" => sig(4, false),
        other => panic!("unknown builtin import symbol {other:?}"),
    }
}

/// A cheap, stable fingerprint of an artifact's text (FNV-1a).
///
/// It exists so a *test* can catch a prebuilt object that has drifted from the
/// `.clif` it was supposed to be built from. Cargo normally prevents that on its
/// own — `build.rs` declares the artifacts as `rerun-if-changed` inputs — but
/// the consequence if it ever didn't is a compiler silently parsing with last
/// week's dogfood code, which is exactly the kind of quiet wrongness the
/// artifacts are not allowed to have. Hand-rolled rather than `DefaultHasher`
/// because the two sides hash in different processes (build script, test), and
/// this one is specified rather than merely currently-stable.
pub fn fingerprint(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The artifact's leading `;`-comment block: everything up to the first CLIF
/// `function` line.
///
/// This is the half of an artifact the *runtime* needs — FFI signatures, struct
/// and variant layouts, the entry list — as against the megabytes of IR bodies,
/// which become machine code and are never read again. Splitting them is what
/// lets the compiled object be the checked-in artifact while the part a human
/// reviews stays diffable text.
pub fn manifest_header(text: &str) -> Result<String, String> {
    let end = text
        .lines()
        .position(|l| l.trim_start().starts_with("function "))
        .ok_or_else(|| "artifact has no `function` lines".to_string())?;
    let mut out: String = text.lines().take(end).collect::<Vec<_>>().join("\n");
    out.push('\n');
    Ok(out)
}

/// The `;` line recording which CLIF text an object was compiled from — see
/// [`fingerprint`]. Written into the checked-in manifest by the regeneration
/// helpers and read back by the test that asks whether the artifact is current
/// with its AIPL sources.
pub const SOURCE_FINGERPRINT_PREFIX: &str = "; source-fingerprint ";

/// The fingerprint [`SOURCE_FINGERPRINT_PREFIX`] records, or `None` when the
/// manifest carries no such line.
pub fn source_fingerprint(manifest_text: &str) -> Option<u64> {
    manifest_text
        .lines()
        .find_map(|l| l.trim().strip_prefix(SOURCE_FINGERPRINT_PREFIX))
        .and_then(|v| v.trim().parse().ok())
}

/// Compile artifact `text` to a native object, plus the manifest header that
/// goes with it.
///
/// The one place CLIF becomes machine code for the *checked-in* artifact. It
/// used to live in `aipl-codegen`'s `build.rs`, which ran it on every build that
/// touched the artifact; now the object is checked in and this runs only when
/// the artifact is regenerated, so the cost moved from every developer's build
/// to the one command that rewrites it.
///
/// `name` namespaces the object; `prefix` is prepended to each entry's exported
/// symbol. Non-entry functions are emitted `Local`, so the several hundred of
/// them neither collide nor reach the final binary's symbol table.
pub fn emit_object(text: &str, name: &str, prefix: &str) -> Result<(Vec<u8>, String), String> {
    let manifest = parse_manifest(text)?;
    let header = manifest_header(text)?;
    let exports: HashMap<u32, String> = manifest
        .entries
        .iter()
        .map(|e| (e.id, format!("{prefix}{}", e.name)))
        .collect();
    let mut module = object_module(name)?;
    link_artifact(
        text,
        &manifest,
        &mut module,
        &LinkNames {
            local_prefix: "__aipl_pre_fn",
            exports,
        },
    )?;
    let bytes = module
        .finish()
        .emit()
        .map_err(|e| format!("emit {name} object: {e}"))?;
    Ok((bytes, header))
}

/// The [`ObjectModule`] [`emit_object`] lowers into.
///
/// Matches the JIT's ISA except for PIC: this object is linked into a
/// position-independent executable, so its calls into the runtime go through
/// the usual indirection rather than assuming a fixed address. Host-only —
/// the artifact's signatures already name host calling conventions, so an
/// object lowered for anything else would be full of wrong-ABI calls.
fn object_module(name: &str) -> Result<ObjectModule, String> {
    let mut flags = settings::builder();
    flags
        .set("use_colocated_libcalls", "false")
        .map_err(|e| format!("flag: {e}"))?;
    flags
        .set("is_pic", "true")
        .map_err(|e| format!("flag: {e}"))?;
    let isa = cranelift_native::builder()
        .map_err(|msg| format!("host machine not supported: {msg}"))?
        .finish(settings::Flags::new(flags))
        .map_err(|e| format!("isa: {e}"))?;
    let builder = ObjectBuilder::new(
        isa,
        format!("aipl_pre_{name}"),
        cranelift_module::default_libcall_names(),
    )
    .map_err(|e| format!("object builder: {e}"))?;
    Ok(ObjectModule::new(builder))
}

/// A checked-in compiled artifact: the two files it lives in, and the symbol
/// namespace its entries are exported under.
///
/// Named here, in the crate the build script and the regeneration helpers both
/// depend on, because the two sides have to agree exactly: the object is
/// emitted with `prefix`-ed export symbols by one and declared `extern` under
/// the same names by the other, and a mismatch is a link error rather than
/// anything a reader could diagnose.
pub struct ArtifactFiles {
    /// Names the object module, and the `<name>.manifest` the build emits.
    pub name: &'static str,
    /// Prepended to each entry's exported symbol.
    pub prefix: &'static str,
    /// The compiled object, checked in.
    pub object: &'static str,
    /// The `;`-comment header, checked in beside it — the reviewable half.
    pub manifest: &'static str,
}

/// The one artifact today: the dogfooded parser, formatter and helpers.
pub const DOGFOOD: ArtifactFiles = ArtifactFiles {
    name: "dogfood",
    prefix: "__aipl_pre_dogfood__",
    object: "dogfood.o",
    manifest: "dogfood.manifest",
};

/// The manifest to check in beside an object: the artifact's header plus the
/// [`SOURCE_FINGERPRINT_PREFIX`] line recording which CLIF text it was compiled
/// from.
///
/// That line is what lets the artifact still be checked against its AIPL
/// sources once the IR itself is no longer stored: the test regenerates the
/// CLIF in memory, fingerprints it, and compares — the same invariant as
/// comparing the text, without keeping 40 MB of it in the repository.
pub fn manifest_with_fingerprint(header: &str, clif_text: &str) -> String {
    format!(
        "{header}{SOURCE_FINGERPRINT_PREFIX}{}\n",
        fingerprint(clif_text)
    )
}
