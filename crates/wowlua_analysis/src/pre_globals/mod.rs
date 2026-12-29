mod build_on_stubs;
mod layered_vec;
mod shared;
mod shared_map;

use crate::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::types::*;
use crate::annotations::{AnnotationType, ClassDecl, AliasDecl};
use crate::types::DefNode;
use layered_vec::LayeredVec;
pub use shared_map::SharedMap;

#[derive(Debug)]
struct TupleFormReturnData {
    return_annotations: Vec<ValueType>,
    labels: Vec<Option<String>>,
    /// Per-position `@return` descriptions, kept in step with `labels`.
    descriptions: Vec<Option<String>>,
    overloads: Vec<ResolvedOverload>,
    raw_override: Option<Vec<AnnotationType>>,
    has_vararg_tail: bool,
}

/// Check if an annotation type references any of the given type parameter names.
pub fn annotation_type_references_type_params(at: &AnnotationType, type_params: &[String]) -> bool {
    if type_params.is_empty() { return false; }
    match at {
        AnnotationType::Simple(name) => type_params.iter().any(|p| p == name),
        AnnotationType::Union(parts) => parts.iter().any(|p| annotation_type_references_type_params(p, type_params)),
        AnnotationType::Array(inner) => annotation_type_references_type_params(inner, type_params),
        AnnotationType::Parameterized(_, args) => args.iter().any(|a| annotation_type_references_type_params(a, type_params)),
        AnnotationType::Backtick(inner) => annotation_type_references_type_params(inner, type_params),
        AnnotationType::NonNil(inner) => annotation_type_references_type_params(inner, type_params),
        AnnotationType::Intersection(parts) => parts.iter().any(|p| annotation_type_references_type_params(p, type_params)),
        AnnotationType::Fun(params, returns, _) => {
            params.iter().any(|p| annotation_type_references_type_params(&p.typ, type_params))
            || returns.iter().any(|r| annotation_type_references_type_params(r, type_params))
        }
        AnnotationType::TableLiteral(fields) => {
            fields.iter().any(|(_, ft)| annotation_type_references_type_params(ft, type_params))
        }
        AnnotationType::VarArgs(inner) => annotation_type_references_type_params(inner, type_params),
        AnnotationType::IndexedAccess(base, key) => {
            type_params.iter().any(|p| p == base)
                || annotation_type_references_type_params(key, type_params)
        }
        AnnotationType::Tuple(positions, _) => positions.iter().any(|p| annotation_type_references_type_params(&p.typ, type_params)),
        AnnotationType::KeyOf(target) => type_params.iter().any(|p| p == target),
    }
}

/// Finalize `enum_kind` for a single `@enum` class table after its fields have been populated.
///
/// `initial_enum_kind()` returns `Number` as a placeholder. Once fields are inserted,
/// this function inspects their resolved types and sets `EnumKind::String` when all
/// values are strings, keeping `Number` otherwise.  Both `BuildContext` and
/// `BuildOnStubsContext` call this after populating each class's fields.
pub fn finalize_enum_kind_for_class(tables: &mut LayeredVec<TableInfo>, local_idx: usize) {
    let field_anns: Vec<Option<&ValueType>> = tables[local_idx].fields.values()
        .map(|f| f.annotation.as_ref())
        .collect();
    let classification = EnumFieldClassification::from_types(field_anns.into_iter());
    tables[local_idx].enum_kind = classification.to_enum_kind();
}


/// Substitute type parameter references in an annotation type with resolved class names.
/// `subs` maps type param name → table index; `classes` maps class name → table index (reverse lookup).
fn substitute_annotation_type(
    at: &AnnotationType,
    subs: &HashMap<String, TableIndex>,
    classes: &HashMap<String, TableIndex>,
) -> AnnotationType {
    // Build reverse map: table_idx → class_name for substitution
    let reverse: HashMap<TableIndex, &String> = classes.iter().map(|(n, &i)| (i, n)).collect();
    substitute_annotation_type_inner(at, subs, &reverse)
}

fn substitute_annotation_type_inner(
    at: &AnnotationType,
    subs: &HashMap<String, TableIndex>,
    reverse: &HashMap<TableIndex, &String>,
) -> AnnotationType {
    match at {
        AnnotationType::Simple(name) => {
            if let Some(&table_idx) = subs.get(name) {
                if let Some(class_name) = reverse.get(&table_idx) {
                    AnnotationType::Simple((*class_name).clone())
                } else {
                    at.clone()
                }
            } else {
                at.clone()
            }
        }
        AnnotationType::Union(parts) => {
            AnnotationType::Union(parts.iter().map(|p| substitute_annotation_type_inner(p, subs, reverse)).collect())
        }
        AnnotationType::Array(inner) => {
            AnnotationType::Array(Box::new(substitute_annotation_type_inner(inner, subs, reverse)))
        }
        AnnotationType::Parameterized(base, args) => {
            AnnotationType::Parameterized(
                base.clone(),
                args.iter().map(|a| substitute_annotation_type_inner(a, subs, reverse)).collect(),
            )
        }
        AnnotationType::Backtick(inner) => {
            AnnotationType::Backtick(Box::new(substitute_annotation_type_inner(inner, subs, reverse)))
        }
        AnnotationType::NonNil(inner) => {
            AnnotationType::NonNil(Box::new(substitute_annotation_type_inner(inner, subs, reverse)))
        }
        AnnotationType::Intersection(parts) => {
            AnnotationType::Intersection(parts.iter().map(|p| substitute_annotation_type_inner(p, subs, reverse)).collect())
        }
        AnnotationType::Fun(params, returns, is_vararg) => {
            let new_params: Vec<_> = params.iter().map(|p| crate::annotations::ParamInfo {
                name: p.name.clone(),
                typ: substitute_annotation_type_inner(&p.typ, subs, reverse),
                optional: p.optional,
                description: p.description.clone(),
            }).collect();
            let new_returns: Vec<_> = returns.iter().map(|r| substitute_annotation_type_inner(r, subs, reverse)).collect();
            AnnotationType::Fun(new_params, new_returns, *is_vararg)
        }
        AnnotationType::TableLiteral(fields) => {
            AnnotationType::TableLiteral(fields.iter().map(|(name, ft)| {
                (name.clone(), substitute_annotation_type_inner(ft, subs, reverse))
            }).collect())
        }
        AnnotationType::VarArgs(inner) => {
            AnnotationType::VarArgs(Box::new(substitute_annotation_type_inner(inner, subs, reverse)))
        }
        AnnotationType::IndexedAccess(base, key) => {
            let substituted_base = if let Some(&table_idx) = subs.get(base) {
                reverse.get(&table_idx).map(|n| (*n).clone()).unwrap_or_else(|| base.clone())
            } else {
                base.clone()
            };
            AnnotationType::IndexedAccess(
                substituted_base,
                Box::new(substitute_annotation_type_inner(key, subs, reverse)),
            )
        }
        AnnotationType::Tuple(positions, description) => {
            AnnotationType::Tuple(
                positions.iter().map(|p| crate::annotations::TuplePosition {
                    typ: substitute_annotation_type_inner(&p.typ, subs, reverse),
                    name: p.name.clone(),
                }).collect(),
                description.clone(),
            )
        }
        AnnotationType::KeyOf(target) => {
            let substituted = if let Some(&table_idx) = subs.get(target) {
                reverse.get(&table_idx).map(|n| (*n).clone()).unwrap_or_else(|| target.clone())
            } else {
                target.clone()
            };
            AnnotationType::KeyOf(substituted)
        }
    }
}

// ── Precomputed stubs blob ────────────────────────────────────────────────────

/// Magic number + version for the precomputed stubs blob.
/// Increment BLOB_VERSION when PreResolvedGlobals, StubScanIndex, ExternalGlobal,
/// or any serialized type changes shape — or when serialized data changes
/// meaning, like a new flavor bit in the `flavors` masks.
pub const BLOB_MAGIC: u32 = 0x574F575F; // "WOW_"
pub const BLOB_VERSION: u32 = 52;

/// Wrapper for the precomputed stubs blob: the PreResolvedGlobals, plus what the
/// workspace scans read of the stub declarations it was built from.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct PrecomputedStubs {
    pub pre_globals: PreResolvedGlobals,
    pub scan_index: crate::annotations::StubScanIndex,
}

impl PrecomputedStubs {
    /// Visit every source-file path the blob serializes. The stub generator
    /// rewrites each one to its key in the embedded file-contents blob
    /// (`vendor/…`, `overrides/…`, `generated/…`), so a new path-carrying field
    /// on a serialized type must be added here.
    pub fn for_each_path_mut(&mut self, mut f: impl FnMut(&mut PathBuf)) {
        let pg = &mut self.pre_globals;
        let locations = pg.symbol_locations.values_mut()
            .chain(pg.function_locations.values_mut())
            .chain(pg.class_locations.values_mut())
            .chain(pg.alias_locations.values_mut())
            .chain(pg.field_locations.values_mut().flat_map(|m| m.values_mut()))
            .chain(pg.event_locations.values_mut().flat_map(|m| m.values_mut()));
        for loc in locations {
            f(&mut loc.path);
        }
        self.scan_index.for_each_path_mut(f);
    }
}

// ── Event payload metadata ───────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EventPayloadParam {
    pub name: String,
    pub type_name: String,
    pub nilable: bool,
    pub description: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EventPayload {
    pub params: Vec<EventPayloadParam>,
    pub documentation: Option<String>,
    /// `@secret-when` predicates under which the payload may be secret.
    #[serde(default)]
    pub secret_when: Vec<crate::secrets::SecretPredicate>,
}

/// The resolved event-name set for a callback registry (see
/// [`PreResolvedGlobals::callback_registries`]). `complete` is false when the
/// declaring `GenerateCallbackEvents(...)` couldn't be fully resolved (dynamic
/// entries, an unresolved table reference, or conflicting declarations for the same
/// receiver path) — in which case the `unknown-callback-event` diagnostic is
/// suppressed for that receiver to avoid false positives, though completion still
/// offers whatever names are known.
#[derive(Debug, Clone, Default)]
pub struct CallbackEventSet {
    pub events: HashSet<String>,
    pub complete: bool,
}

/// Elements a file stores into the table a field holds (`PreResolvedGlobals::element_stores`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementStore {
    pub file: PathBuf,
    /// The class whose method stores into its own field, if known.
    pub owner: Option<String>,
}

// ── Pre-resolved External Globals ─────────────────────────────────────────────
//
// Built once at startup from workspace scan results. Contains pre-built
// Function/Symbol/Scope/Expr entries with 0-based internal indices.
// Injected into each file's Analysis with index offsets (~0.1ms vs ~35ms).

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct PreResolvedGlobals {
    // Arena fields are private to the `pre_globals` module: the 5-phase builder and
    // `build_on_stubs` (a descendant module) mutate them during construction, but
    // every *post-build* read must go through the routing accessors below
    // (`sym`/`func`/`expr`/`table`/`try_*`/`iter_symbols`/`*_len`) so the `EXT_BASE`
    // offset math stays encapsulated. Keep these fields private; do not widen them.
    scopes: LayeredVec<Scope>,
    symbols: LayeredVec<Symbol>,
    functions: LayeredVec<Function>,
    exprs: LayeredVec<Expr>,
    tables: LayeredVec<TableInfo>,
    pub classes: HashMap<String, TableIndex>,
    pub aliases: HashMap<String, ValueType>,
    /// String-literal completion suggestions for "open" string-enum aliases —
    /// `@alias UnitToken string` followed by `---|"player"` continuation lines.
    /// The resolved alias type in `aliases` collapses `string | "literal"` to
    /// bare `string` (see `ValueType::make_union`), which is correct for
    /// assignability but loses the completion values, so they are kept here
    /// keyed by alias name. Consumed by string-argument completion.
    #[serde(default)]
    pub alias_string_literals: HashMap<String, Vec<String>>,
    /// The raw `fun(...)` of each function alias, for the consumers that read a
    /// signature from an annotation (`extract_fun_sig`).
    pub alias_fun_types: HashMap<String, AnnotationType>,
    /// Raw annotation types and type params for parameterized aliases (e.g. @alias Foo<K,V> V[]).
    pub parameterized_aliases: HashMap<String, (Vec<String>, AnnotationType)>,
    /// Per-param constraints for parameterized aliases (parallel to the type params
    /// in `parameterized_aliases`), e.g. `@alias Box<T: Frame>` →
    /// `[Some(("Frame", parsed_type))]`. Pre-parsed at registration time.
    /// `#[serde(skip)]` — populated at runtime during workspace scanning, not from
    /// the stub blob (stub aliases carry no constraints), so it needs no BLOB_VERSION
    /// bump. Used by `generic-constraint-mismatch` to enforce alias type-arg bounds.
    #[serde(skip)]
    pub parameterized_alias_constraints: HashMap<String, Vec<Option<(String, AnnotationType)>>>,
    /// Raw annotation types for external aliases whose body is a tuple or
    /// union-of-tuples (new-style multi-return aliases).
    #[serde(default)]
    pub tuple_form_aliases: HashMap<String, AnnotationType>,
    /// `@creates-global` specs by function name (the 1-based `name_param`). Lets
    /// workspace scanning detect functions whose calls implicitly create named
    /// globals (e.g. `CreateFrame`) without hard-coding any function names.
    /// Computed at runtime from stub globals via `build_creates_global_map()`; read
    /// via [`PreResolvedGlobals::creates_global_specs`].
    #[serde(skip)]
    pub creates_global_specs: crate::annotations::CreatesGlobalMap,
    /// Name chains of the `@returns-enum` functions, as call sites spell them
    /// (see [`crate::annotations::build_returns_enum_paths`]). Confirms the
    /// string-literal calls the annotation scan records for `@class`/`@enum`
    /// declarations. Computed at runtime from stub and workspace globals.
    #[serde(skip)]
    pub returns_enum_paths: HashSet<Vec<String>>,
    pub scope0_symbols: HashMap<SymbolIdentifier, SymbolIndex>,
    pub framexml_scope0_symbols: HashMap<SymbolIdentifier, SymbolIndex>,
    pub symbol_locations: SharedMap<SymbolIndex, ExternalLocation>,
    pub function_locations: SharedMap<FunctionIndex, ExternalLocation>,
    /// Display names for workspace method functions (e.g. "Auctioning.DoFoo").
    /// Used by the unused-function diagnostic to produce readable messages.
    #[serde(skip)]
    pub function_names: HashMap<FunctionIndex, String>,
    /// Reverse map: FunctionIndex → (owning TableIndex, field_name).
    /// Used by the unused-function diagnostic to translate call_resolutions into
    /// field-identity references (aligned with "find references" / code lens logic).
    #[serde(skip)]
    pub function_to_field: HashMap<FunctionIndex, (TableIndex, String)>,
    /// String literal values for global symbols (SymbolIndex → string value)
    pub string_values: HashMap<SymbolIndex, String>,
    /// Number literal values for global symbols (SymbolIndex → number text)
    pub number_values: HashMap<SymbolIndex, String>,
    /// Number literal values for external field expressions (ExprId → number text).
    /// Used to display actual values in enum field hover tooltips.
    #[serde(default)]
    pub number_literals: HashMap<ExprId, String>,
    /// String literal values for external field expressions (ExprId → quoted string text).
    /// Used to display actual values in string enum field hover tooltips.
    #[serde(default)]
    pub string_literals: HashMap<ExprId, String>,
    pub addon_table_idx: Option<TableIndex>,
    /// Per-addon-root addon namespace tables for multi-addon workspaces.
    /// When `addon_root: true` is set in per-directory `.wowluarc.json`,
    /// each addon root gets its own isolated namespace table.
    #[serde(skip)]
    pub addon_tables: HashMap<PathBuf, TableIndex>,
    /// Genuine field names each addon-ns `@class` declares (its own `@field`s and
    /// class-name methods), snapshotted *before* `merge_addon_ns_into_classes`
    /// folds runtime writes in. `build_per_addon_tables` consults this so its
    /// cross-addon-leak strip never removes a legitimately-declared field whose
    /// name happens to collide with another addon's runtime write. Runtime only —
    /// populated per build, never serialized.
    #[serde(skip)]
    pub addon_ns_class_own_fields: HashMap<String, HashSet<String>>,
    /// For each addon root, the other roots whose namespace declares a `@class` of a
    /// name its own does (one shared, partial class): a namespace slot's writers in
    /// those roots are the reader's too. Runtime only — set by
    /// `build_per_addon_tables`.
    #[serde(skip)]
    pub addon_ns_class_peers: HashMap<PathBuf, Vec<PathBuf>>,
    /// Global set of constructor method names from all @constructor annotations
    pub constructor_method_names: HashSet<String>,
    /// Source locations for external class definitions (class name → location)
    pub class_locations: HashMap<String, ExternalLocation>,
    /// Source locations for external alias definitions (alias name → location)
    pub alias_locations: HashMap<String, ExternalLocation>,
    /// Source locations for external class field definitions (table_idx → field_name → location)
    #[serde(default)]
    pub field_locations: SharedMap<TableIndex, HashMap<String, ExternalLocation>>,
    /// All workspace source locations for each global name, including definitions
    /// dropped by name-dedup during registration. Powers multi-result
    /// go-to-definition when a global is defined in more than one file. Keyed by
    /// the global's name (the resolved symbol's `SymbolIdentifier::Name`). Runtime
    /// only — populated by `build_on_stubs`, never serialized into the stub blob.
    #[serde(skip)]
    pub symbol_locations_by_name: HashMap<String, Vec<ExternalLocation>>,
    /// All workspace source locations for each `@class` name (partial classes
    /// declared across multiple files). Runtime only — see `symbol_locations_by_name`.
    #[serde(skip)]
    pub class_locations_all: HashMap<String, Vec<ExternalLocation>>,
    /// All workspace source locations for each `@alias` name. Runtime only —
    /// see `symbol_locations_by_name`.
    #[serde(skip)]
    pub alias_locations_all: HashMap<String, Vec<ExternalLocation>>,
    /// Extra definition sites for a method/function field, keyed by the
    /// `FunctionIndex` its field expr points to (the "winning" definition kept by
    /// additive stub reuse). When a workspace `library` redefines a method that
    /// also exists in the built-in stubs, both the stub site and the workspace
    /// site are recorded here so go-to-definition offers every site — the field
    /// analogue of `symbol_locations_by_name`. Keyed by function index (stable
    /// across every receiver the field is reached through). Runtime only —
    /// populated by `build_on_stubs`, never serialized into the stub blob.
    #[serde(skip)]
    pub func_alt_locations: HashMap<FunctionIndex, Vec<ExternalLocation>>,
    /// Function index for the built-in `setmetatable()` — used for metatable type inference.
    pub setmetatable_func_idx: Option<FunctionIndex>,
    /// Function index for the built-in `getmetatable()` — used for metatable type inference.
    pub getmetatable_func_idx: Option<FunctionIndex>,
    /// Number of `symbols` entries that came from the precomputed WoW API stubs.
    /// `serde(default)` (not `skip`) because this field was already present in the
    /// serialized blob when it was introduced. Changing to `skip` would require
    /// regenerating the blob, while `default` lets old blobs deserialize with 0
    /// (harmless: `is_stub_symbol` just won't fire the `defaultLibrary` modifier
    /// until the blob is regenerated). Contrast with `stub_functions_end` below,
    /// which was added later as `skip` + load-time initialization to avoid a regen.
    #[serde(default)]
    pub stub_symbols_end: usize,
    /// Number of `functions` entries that came from the precomputed WoW API
    /// stubs. Functions added later by `build_on_stubs` (cross-file workspace
    /// globals) have a higher external offset. Used to tell a generated stub
    /// declaration (empty placeholder body) from real cross-file user code.
    /// Computed at load time (`load_precomputed_stubs`), so it is skipped by
    /// the (non-self-describing) bincode blob to avoid forcing a regeneration.
    #[serde(skip)]
    pub stub_functions_end: usize,
    /// Class names that originated from precomputed WoW API stubs (not workspace).
    /// Used by the `class-shadows-builtin` diagnostic to detect workspace `@class`
    /// declarations that collide with built-in WoW API class names. Runtime only —
    /// populated from `PrecomputedStubs.scan_index` at load time.
    #[serde(skip)]
    pub stub_class_names: HashSet<String>,
    /// Event types: event_type_name → event_name → payload.
    /// Populated from `@event TypeName "EVENT_NAME"` annotations.
    #[serde(default)]
    pub event_types: HashMap<String, HashMap<String, EventPayload>>,
    /// Source locations for event definitions: event_type → event_name → location.
    #[serde(default)]
    pub event_locations: HashMap<String, HashMap<String, ExternalLocation>>,
    /// Callback registries: canonical receiver path → its event-name set. Built from
    /// `Receiver:GenerateCallbackEvents(...)` calls (the `@generates-events` producer)
    /// for event-name completion and the `unknown-callback-event` diagnostic at the
    /// matching `:RegisterCallback("…")` / `:TriggerEvent("…")` consumer sites.
    /// Workspace-only (built from the scan, never the stub blob) — `#[serde(skip)]`.
    #[serde(skip)]
    pub callback_registries: HashMap<String, CallbackEventSet>,
    /// Callback-registry consumer methods: leaf method name → 1-based event-name
    /// argument index, from `@callback-event-arg N` (e.g. `RegisterCallback` → 1).
    /// Rebuilt at construction from the input globals (stub + workspace), so
    /// `#[serde(skip)]` — no blob dependency.
    #[serde(skip)]
    pub callback_event_methods: HashMap<String, usize>,
    /// Field names explicitly declared via `@field` annotations per class.
    /// Used by doc generation to exclude inferred constructor self-fields.
    #[serde(default)]
    pub declared_class_fields: HashMap<String, HashSet<String>>,
    /// Workspace function indices whose `return_annotations` were inferred from the
    /// body (no explicit `@return`) and are therefore coarse (field/bracket/method
    /// access → `any`). The precise return type is computed lazily cross-file by
    /// running the real whole-file engine on the defining file (see `deferred.rs`).
    /// Runtime only — `#[serde(skip)]` so the stub blob is unaffected.
    #[serde(skip)]
    pub deferred_returns: HashSet<FunctionIndex>,
    /// Workspace function indices with a parameter no `@param` types, whose type
    /// readers take from the defining file's analysis (backward inference) through
    /// the same signature harvest. Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub deferred_params: HashSet<FunctionIndex>,
    /// The workspace methods defined with `:` through the addon namespace whose
    /// implicit `self` the build typed as their receiver table
    /// (`shared::type_method_receiver`): retyped to the class their file declares on
    /// the namespace (`merge_addon_ns_into_classes`), else to their addon's own copy
    /// of the table (`build_per_addon_tables`). Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub addon_ns_methods: Vec<FunctionIndex>,
    /// Top-level addon namespace field → the anonymous tables the constructors
    /// written there built (`ns.Util = {}`, with what is defined through the field
    /// merged in) and the tables walked through it that a class write absorbed,
    /// each kept although a later write replaces it in the combined table: an
    /// addon whose field a sibling types reads its own members from them
    /// (`build_per_addon_tables`). Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub addon_ns_field_tables: HashMap<String, Vec<TableIndex>>,
    /// Reverse index: path → the `deferred_returns` and `deferred_params` functions
    /// defined in that file, so each harvest only visits its own.
    #[serde(skip)]
    pub deferred_sigs_by_path: HashMap<PathBuf, Vec<FunctionIndex>>,
    /// Reverse index: path → the workspace functions defined in that file, so a
    /// harvest lifts a value holding one of them as that function.
    #[serde(skip)]
    pub workspace_functions_by_path: HashMap<PathBuf, Vec<FunctionIndex>>,
    /// Workspace function indices that have *multiple* cross-file definitions
    /// disagreeing on arity — e.g. a namespaced function (`ns.A.B`) or class
    /// method defined with different parameter counts in mutually-exclusive
    /// flavor source dirs (`Source_Classic/...` vs `Source_Mainline/...`), all
    /// merged into one workspace. The merge keeps only the first definition's
    /// signature (unannotated duplicates are dropped), so the `call_arity`
    /// diagnostic would otherwise check every call against one arbitrary
    /// definition's arity and flag the other flavor's call sites. Membership
    /// here tells `call_arity` to skip arity checks for the function (its valid
    /// arity is genuinely ambiguous without per-flavor file-set isolation).
    /// Recomputed per-workspace at build time — `#[serde(skip)]`, no blob impact.
    #[serde(skip)]
    pub conflicting_arity_funcs: HashSet<FunctionIndex>,
    /// The deferred harvests (see `analysis/deferred.rs`): for each defining file, the
    /// precise signature bundle (returns + correlated overloads) of every deferred
    /// function, the type of every call-typed global, and the type args of every deferred
    /// constructor self-field; for each workspace class, its harvested fields — all in
    /// ext-index space. Filled lazily on first read; each build starts its own, so a
    /// rebuild invalidates it, unless the new index takes over the old one's with
    /// [`Self::share_harvests_from`] (a display refresh, whose index holds the same
    /// entries). `#[serde(skip)]` (interior-mutable, runtime only).
    #[serde(skip)]
    pub deferred_harvests: std::sync::Arc<crate::analysis::deferred::DeferredHarvests>,
    /// Method name → the class method of that name annotated `@type-narrows` or
    /// `@returns-class-name` (`None` when classes define different ones), indexed
    /// over every class on first use by [`Self::narrowing_method`]. Runtime only —
    /// `#[serde(skip)]`.
    #[serde(skip)]
    narrowing_methods: std::sync::OnceLock<HashMap<String, Option<FunctionIndex>>>,
    /// Function name → the argument its `@narrows-arg` functions of that name
    /// narrow (`None` when they narrow different ones), over every class's methods
    /// and every global function, indexed on first use by
    /// [`Self::narrows_arg_by_name`]. Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    narrows_arg_names: std::sync::OnceLock<HashMap<String, Option<usize>>>,
    /// Globals whose type is harvested lazily from a call's resolved return type
    /// (keyed by the global's scope0 symbol): `@creates-global` side-effect
    /// globals (`deferred_call_type`) and, in `build_on_stubs`, unannotated
    /// `X = f(...)` globals (`assigned_call_offset`). The type is filled on first
    /// read via the deferred-call-global harvest in `analysis/deferred.rs`.
    /// Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub deferred_call_globals:
        HashMap<SymbolIndex, crate::analysis::deferred::DeferredCallGlobal>,
    /// Reverse index: path → created-global symbols defined in that file, so one
    /// whole-file harvest warms every created global in the file at once.
    #[serde(skip)]
    pub deferred_call_globals_by_path: HashMap<PathBuf, Vec<SymbolIndex>>,
    /// Class-typed table fields written calls (`ns.f = CreateFrame(...)`, in
    /// `build_on_stubs`) → those calls, whose agreed resolved type a cross-file read
    /// takes when it refines the class (`analysis/deferred.rs`, `DeferredCallField`).
    /// Keyed by the field's coarse expr, which the per-file copies of a namespace
    /// field share; a per-addon copy registers its own (`build_per_addon_tables`).
    /// Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub deferred_call_fields: HashMap<ExprId, Vec<crate::analysis::deferred::DeferredCallField>>,
    /// Reverse index: path → the calls in that file writing deferred call fields, by
    /// start offset, each with what it must still assign.
    #[serde(skip)]
    pub deferred_field_calls_by_path: HashMap<PathBuf, Vec<(u32, crate::analysis::deferred::CallTarget)>>,
    /// Constructor self-fields whose coarse type is `any` (the RHS is an
    /// unresolvable function call), keyed by `(class_name, field_name)`. The
    /// per-file engine *can* resolve the call — including generic type args — so
    /// the precise type arguments are harvested lazily from the defining file.
    /// Populated at build time from `ClassDecl::deferred_field_call_ranges`.
    /// Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub deferred_field_type_args:
        HashMap<crate::analysis::deferred::DeferredFieldKey, crate::analysis::deferred::DeferredFieldTypeArgs>,
    /// Reverse index: path → `(class_name, field_name)` deferred fields defined in
    /// that file, so one whole-file harvest warms every deferred field at once.
    #[serde(skip)]
    pub deferred_field_type_args_by_path:
        HashMap<PathBuf, Vec<crate::analysis::deferred::DeferredFieldKey>>,
    /// Workspace `@class` name → **every** file that declares it. Populated at build
    /// time (build_on_stubs) for workspace classes only, so it is inherently empty
    /// for a stub-only build — a cross-file `@class` *field* whose coarse scan type
    /// is `any` has its precise type harvested lazily by re-running the real engine
    /// on these files (see `analysis/deferred.rs::resolve_deferred_class_field_type`).
    /// A **partial** class split across files (`@class (partial) Foo` in several) lists
    /// every declaring file, so a field assigned in one partial-decl file and cleared
    /// to nil in another is unioned across all of them (nilability preserved) rather
    /// than harvested from a single first-seen file. Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub deferred_class_field_paths: HashMap<String, Vec<PathBuf>>,
    /// The workspace classes builder chains name and fill (`ClassDecl::built`). A field
    /// one of them lacks may be one the scan couldn't follow the chain to, which the
    /// class harvest knows (`Ir::ensure_built_field_overlay`). Runtime only —
    /// `#[serde(skip)]`.
    #[serde(skip)]
    pub built_types: HashSet<String>,
    /// The fields of each workspace `@class` a constructor of it typed from the
    /// entry's value alone (`ClassDecl::inferred_ctor_entries`): a scan inference
    /// the class harvest replaces (`deferred::class_field_scan_typed`). Runtime only
    /// — `#[serde(skip)]`.
    #[serde(skip)]
    pub inferred_ctor_entries: HashMap<String, HashSet<String>>,
    /// Fields the workspace scan typed as an empty table (`ns.list = {}`,
    /// `Global.list = {}`, in `build_on_stubs`) → every file writing them, sorted.
    /// A file writing a list there types the field by its own writes; a read in
    /// another file takes the type those files give it (`analysis/deferred.rs`,
    /// `Ir::ensure_table_field_overlay`). Keyed by the field's coarse expr, like
    /// `deferred_call_fields`; a per-addon copy registers its own
    /// (`build_per_addon_tables`). Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub deferred_table_fields: HashMap<ExprId, Vec<PathBuf>>,
    /// The names of the fields whose tables files store elements into (`t.f[k] = v`,
    /// `tinsert(t.f, v)`; `ExternalGlobalKind::ElementStore`) → the files doing so. What
    /// a file stores into a table another one builds isn't part of its type, so the type
    /// args of its elements, which may differ there, aren't known
    /// (`Analysis::with_agreed_type_args`). Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub element_stores: HashMap<String, Vec<ElementStore>>,
    /// The names of the workspace's functions storing into an argument
    /// (`---@stores-into`), without what they are defined on.
    #[serde(skip)]
    pub storing_functions: HashSet<String>,
    /// Fields of the addon namespace and of workspace global tables, at any depth,
    /// keyed by the field's coarse expr like `deferred_table_fields`: the files
    /// writing each. A read in another file takes the union of the values those
    /// files write there (`analysis/deferred.rs`, `Ir::ensure_slot_overlay`).
    /// Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub deferred_slot_fields: HashMap<ExprId, crate::analysis::deferred::DeferredSlot>,
    /// Workspace globals assigned in files, likewise by their scope-0 symbol
    /// (`Ir::ensure_symbol_overlay`). Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub deferred_slot_globals: HashMap<SymbolIndex, crate::analysis::deferred::DeferredSlot>,
    /// The table holding the fields files write on a global a call creates
    /// (`CreateFrame("Frame", "MyFrame")`, then `MyFrame.x = v` in other files),
    /// slots the call's type is read with (`Ir::ensure_symbol_overlay`), by the
    /// global's scope-0 symbol. Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub call_global_instances: HashMap<SymbolIndex, TableIndex>,
    /// The paths of the workspace's cross-file tables (`ext_table_paths`), computed
    /// on the first slot harvest. Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    slot_table_paths: std::sync::OnceLock<crate::analysis::queries::TablePaths>,
    /// The tables of [`Self::call_global_instances`], computed on first use.
    /// Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    call_instance_tables: std::sync::OnceLock<HashSet<TableIndex>>,
    /// In-memory document content for files the editor has open. When set,
    /// the deferred harvester reads from here instead of disk, so unsaved
    /// edits are picked up immediately. The LSP layer owns the map (updated on
    /// didOpen/didChange/didClose) and shares it with every rebuilt instance.
    /// `#[serde(skip)]` (runtime only).
    #[serde(skip)]
    pub document_overrides: std::sync::Arc<std::sync::RwLock<HashMap<PathBuf, String>>>,
    /// The text this index's positions in a workspace file are byte offsets into,
    /// for the files an editor has had open since it was built (see
    /// [`SourceTexts`]). Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub source_texts: SourceTexts,
    /// Per-file project configuration, used by the deferred harvester to
    /// construct the correct `AnalysisConfig` for the defining file (respecting
    /// `correlated_return_overloads`, `backward_param_types`, etc.).
    /// `None` in CLI mode (falls back to `AnalysisConfig::default()`).
    #[serde(skip)]
    pub project_configs: Option<std::sync::Arc<crate::config::ProjectConfigs>>,
    // Stub file contents are loaded lazily from a separate blob
    // (`precomputed-files.bin.zst`) via `stub_file_contents()` in main_loop.rs.
}

/// The text an index's positions in each workspace file are byte offsets into,
/// where that isn't the file's content on disk: a file open in an editor was
/// scanned from its buffer. Positions in a file scanned from disk and opened since
/// index the content it had when it was opened, recorded then — later saves change
/// the disk but not the index. Any other file's positions index its content on
/// disk. Interior-mutable, so opening a file records it in the index already built.
#[derive(Default)]
pub struct SourceTexts(std::sync::RwLock<HashMap<PathBuf, std::sync::Arc<str>>>);

impl SourceTexts {
    /// The buffers the index's open files were scanned from.
    pub fn new(buffers: HashMap<PathBuf, std::sync::Arc<str>>) -> Self {
        Self(std::sync::RwLock::new(buffers))
    }

    /// The files a text is recorded for.
    pub fn paths(&self) -> HashSet<PathBuf> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).keys().cloned().collect()
    }

    /// The text `path`'s positions index, unless that's its content on disk.
    pub fn get(&self, path: &Path) -> Option<std::sync::Arc<str>> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(path).cloned()
    }

    /// Record `text` as what `path`'s positions index, unless something is already
    /// recorded for it.
    pub fn record(&self, path: &Path, text: impl FnOnce() -> Option<std::sync::Arc<str>>) {
        let mut texts = self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !texts.contains_key(path)
            && let Some(text) = text()
        {
            texts.insert(path.to_path_buf(), text);
        }
    }
}

impl std::fmt::Debug for SourceTexts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let texts = self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        f.debug_set().entries(texts.keys()).finish()
    }
}

/// The type an addon gives a top-level namespace field (`build_per_addon_tables`):
/// `text` the declared type as written, `materialized` when `vt` was built for this
/// addon's copy alone rather than naming a shared table (a class).
struct AddonFieldType {
    vt: ValueType,
    text: Option<String>,
    materialized: bool,
}

/// The top-level field name an addon-namespace global contributes to the ns
/// table. For deep writes (`ns.A.x = v`, `function ns.A.B:M()`) the direct field
/// on the ns table is the first path segment (`A`); for shallow ones it is the
/// field/method name itself. Non-field kinds (the `ns` variable, plain
/// functions/tables/field-refs) contribute no ns field and yield `None`.
fn addon_ns_top_field(kind: &crate::annotations::ExternalGlobalKind) -> Option<&str> {
    use crate::annotations::ExternalGlobalKind::{Method, TableField};
    match kind {
        Method(path, name, _) | TableField(path, name, _) => {
            Some(path.first().map_or(name.as_str(), String::as_str))
        }
        _ => None,
    }
}

/// Record a global's source location in the field_locations map for go-to-definition.
fn record_field_location(
    field_locations: &mut SharedMap<TableIndex, HashMap<String, ExternalLocation>>,
    table_idx: TableIndex,
    field_name: &str,
    g: &crate::annotations::ExternalGlobal,
) {
    if let Some(ref path) = g.source_path
        && (g.def_start != 0 || g.def_end != 0) {
            field_locations.entry_or_default(table_idx)
                .insert(field_name.to_string(), ExternalLocation {
                    path: path.clone(),
                    start: g.def_start,
                    end: g.def_end, ..Default::default()
                });
        }
}

/// A call-valued constructor entry (`ns.T = { A = MakeThing() }`) populated as an
/// `any` placeholder, typed from the callee's return once every global is
/// registered (each build's `resolve_nested_ctor_calls`) — provided the field
/// still holds that placeholder: a later typed write replaces it and wins.
struct NestedCtorCall {
    /// Local index of the table holding the entry.
    table: usize,
    field: String,
    callee: Vec<String>,
    arg_refs: crate::annotations::CallArgRefs,
    /// The placeholder `expr` the entry was populated with.
    placeholder: ExprId,
}

impl NestedCtorCall {
    /// Whether the entry still holds its placeholder.
    fn is_pending(&self, tables: &LayeredVec<TableInfo>) -> bool {
        tables[self.table].fields.get(&self.field).is_some_and(|fi| fi.expr == self.placeholder)
    }

    /// Type the entry as `vt`, the callee's return. As for a top-level call field,
    /// a class instance stays annotated so it survives the per-file `@class`
    /// overlay import; any other type resolves through the literal `expr`.
    fn resolve_to(&self, vt: ValueType, tables: &mut LayeredVec<TableInfo>, exprs: &mut LayeredVec<Expr>) {
        let annotation = matches!(vt, ValueType::Table(Some(_))).then(|| vt.clone());
        let expr_idx = ExprId(EXT_BASE + exprs.len());
        exprs.push(Expr::Literal(vt));
        if let Some(fi) = tables[self.table].fields.get_mut(&self.field) {
            fi.expr = expr_idx;
            fi.annotation = annotation;
            fi.annotation_type_raw = None;
        }
    }
}

/// The fields a top-level write assigns a call (`R.f = Call()`), as `(R, f)`. A
/// method defined through one (`function R.f:m()`) belongs to the object the call
/// returns, not to `R`: the method pass places it in an anonymous table under the
/// field, which the call's write then keeps (`keep_call_field_methods`).
fn call_field_writes(globals: &[crate::annotations::ExternalGlobal]) -> HashSet<(&str, &str)> {
    use crate::annotations::{ExternalGlobalKind, FieldValueKind};
    globals.iter()
        .filter_map(|g| match &g.kind {
            ExternalGlobalKind::TableField(path, field, FieldValueKind::FunctionCall { .. }) if path.is_empty() => {
                Some((g.name.as_str(), field.as_str()))
            }
            _ => None,
        })
        .collect()
}

/// Every field a field write or method definition reaches through (`R.a.b.x = v`
/// reaches `R.a` and `R.a.b`), by root and the path to the field's table.
/// Assigned a call (`R.a.b = Call()`), such a field holds the object the call
/// returns, the table walked into, which the call's write keeps
/// (`keep_call_field_methods`).
struct WrittenThrough<'a>(HashMap<(&'a str, &'a [String]), HashSet<&'a str>>);

impl<'a> WrittenThrough<'a> {
    fn new(globals: &'a [crate::annotations::ExternalGlobal]) -> Self {
        use crate::annotations::ExternalGlobalKind;
        let mut fields: HashMap<(&str, &[String]), HashSet<&str>> = HashMap::default();
        for g in globals {
            if let ExternalGlobalKind::TableField(path, _, _) | ExternalGlobalKind::Method(path, _, _) = &g.kind {
                for (i, field) in path.iter().enumerate() {
                    fields.entry((g.name.as_str(), &path[..i])).or_default().insert(field.as_str());
                }
            }
        }
        Self(fields)
    }

    /// Whether the field `field` under `path` of the root `root` is written through.
    fn contains(&self, root: &str, path: &[String], field: &str) -> bool {
        self.0.get(&(root, path)).is_some_and(|fields| fields.contains(field))
    }
}

/// The anonymous table the field `field` of `owner` holds when methods were
/// defined or fields written through it as a call-assigned field
/// (`call_field_methods`, see [`call_field_writes`]).
fn call_field_method_table(
    call_field_methods: &HashSet<(TableIndex, String)>,
    tables: &LayeredVec<TableInfo>,
    exprs: &LayeredVec<Expr>,
    owner: TableIndex,
    field: &str,
) -> Option<TableIndex> {
    if !call_field_methods.contains(&(owner, field.to_string())) {
        return None;
    }
    let fi = tables[owner.ext_offset()].fields.get(field)?;
    match exprs[fi.expr.ext_offset()] {
        Expr::Literal(ValueType::Table(Some(t))) if tables[t.ext_offset()].class_name.is_none() => Some(t),
        _ => None,
    }
}

/// Keep `method_table`, the anonymous table the methods defined through the
/// call-assigned field `field` of `owner` were placed in, as the field's value,
/// typed as the call's object (`call_type`): an instance of the call's class, or
/// of each class of an intersection, the way a method defined through a
/// class-typed field gets one (`walk_deep_path`); an anonymous table's entries
/// are copied in.
///
/// Only an instance is annotated, as the instance or nil when the call may return
/// nil, so the call's own writes, typed per file, match it and a file re-declaring
/// the class still imports the field. An anonymous table stays unannotated, as the
/// call's placeholder would be: those writes would mismatch it. For a call the build
/// can't type, in the workspace build (`workspace_build`: `build_on_stubs`, not the
/// stub blob's), it is that placeholder (`TableInfo::placeholder`), which the class
/// harvest types from the call's file (`deferred::class_field_scan_typed`).
fn keep_call_field_methods(
    owner: TableIndex,
    field: &str,
    method_table: TableIndex,
    call_type: Option<&ValueType>,
    tables: &mut LayeredVec<TableInfo>,
    workspace_build: bool,
) {
    let call_tables: Vec<TableIndex> = match call_type.map(ValueType::strip_nil) {
        Some(ValueType::Table(Some(idx))) => vec![idx],
        Some(ValueType::Intersection(members)) => members.iter()
            .filter_map(|m| match m {
                ValueType::Table(Some(idx)) => Some(*idx),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let mut class_name = None;
    let mut parents: Vec<TableIndex> = Vec::new();
    for src in call_tables.into_iter().filter(|&src| src != method_table) {
        if let Some(name) = tables[src.ext_offset()].class_name.clone() {
            class_name.get_or_insert(name);
            for parent in instance_parents(tables, src) {
                if !parents.contains(&parent) {
                    parents.push(parent);
                }
            }
        } else {
            let entries: Vec<(String, FieldInfo)> = tables[src.ext_offset()].fields.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let t = &mut tables[method_table.ext_offset()];
            for (name, fi) in entries {
                t.fields.entry(name).or_insert(fi);
            }
        }
    }
    let instance = class_name.is_some();
    if instance {
        let t = &mut tables[method_table.ext_offset()];
        t.class_name = class_name;
        t.parent_classes = parents;
    }
    let untyped = workspace_build && call_type.is_none();
    if untyped {
        tables[method_table.ext_offset()].placeholder = true;
    }
    if let Some(fi) = tables[owner.ext_offset()].fields.get_mut(field) {
        fi.annotation = instance.then(|| {
            let ty = ValueType::Table(Some(method_table));
            if call_type.is_some_and(ValueType::contains_nil) {
                ValueType::make_union(vec![ty, ValueType::Nil])
            } else {
                ty
            }
        });
        fi.annotation_type_raw = None;
        // The build's type for it, no author's: the field's writes type it in their
        // files, as other files read the calls' (`Ir::ensure_call_field_overlay`).
        fi.from_scan = instance || untyped;
    }
}

/// Populate a newly-created sub-table with fields extracted from a table constructor.
/// Converts each `(name, FieldValueKind)` entry into a `FieldInfo` with a literal expression,
/// recursively creating nested sub-tables for `FieldValueKind::Table` entries. Call-valued
/// entries are logged in `nested_calls` for later resolution. An index entry types
/// the table's dynamic reads instead (`annotations::apply_index_entry`). A string,
/// number or boolean entry is typed by its literal only with `type_literals` (the
/// stub blob's build); the workspace's are the entry's file's (slots), so it leaves
/// them the existence `any`.
#[allow(clippy::too_many_arguments)] // threads the builder's arenas and logs; bundling adds indirection
fn populate_table_fields(
    table_local_idx: usize,
    fields: &[(String, crate::annotations::FieldValueKind)],
    tables: &mut LayeredVec<TableInfo>,
    exprs: &mut LayeredVec<Expr>,
    number_literals: &mut HashMap<ExprId, String>,
    string_literals: &mut HashMap<ExprId, String>,
    nested_calls: &mut Vec<NestedCtorCall>,
    type_literals: bool,
) {
    use crate::annotations::FieldValueKind;
    for (name, kind) in fields {
        // An index entry's value types the table's elements, which no harvest
        // types: it keeps the literals in it.
        let type_literals = type_literals || crate::annotations::is_index_entry(name);
        let num_val = if let FieldValueKind::Number(Some(v)) = kind && type_literals { Some(v.clone()) } else { None };
        let str_val = if let FieldValueKind::String(Some(v)) = kind && type_literals { Some(v.clone()) } else { None };
        let vt = match kind {
            FieldValueKind::String(_) | FieldValueKind::Number(_) | FieldValueKind::Boolean if !type_literals => ValueType::Any,
            FieldValueKind::String(_) => ValueType::String(None),
            FieldValueKind::Number(_) => ValueType::Number,
            FieldValueKind::Boolean => ValueType::Boolean(None),
            FieldValueKind::Nil => ValueType::Nil,
            FieldValueKind::Function => ValueType::Function(None),
            FieldValueKind::Table(sub_fields) => {
                let sub_idx = TableIndex(EXT_BASE + tables.len());
                tables.push(TableInfo::default());
                let sub_local = sub_idx.ext_offset();
                populate_table_fields(sub_local, sub_fields, tables, exprs, number_literals, string_literals, nested_calls, type_literals);
                ValueType::Table(Some(sub_idx))
            }
            // Create field with Any type so it exists for field-chain resolution
            FieldValueKind::Unknown | FieldValueKind::FunctionCall { .. } | FieldValueKind::FieldRef(_) => ValueType::Any,
        };
        if crate::annotations::is_index_entry(name) {
            crate::annotations::apply_index_entry(&mut tables[table_local_idx], name, vt);
            continue;
        }
        let expr_idx = ExprId(EXT_BASE + exprs.len());
        exprs.push(Expr::Literal(vt.clone()));
        if let Some(val) = num_val {
            number_literals.insert(expr_idx, val);
        }
        if let Some(val) = str_val {
            string_literals.insert(expr_idx, val);
        }
        if let FieldValueKind::FunctionCall { callee, arg_refs, .. } = kind {
            nested_calls.push(NestedCtorCall {
                table: table_local_idx,
                field: name.clone(),
                callee: callee.clone(),
                arg_refs: arg_refs.clone(),
                placeholder: expr_idx,
            });
        }
        tables[table_local_idx].fields.insert(name.clone(), FieldInfo {
            expr: expr_idx,
            visibility: crate::annotations::Visibility::Public,
            annotation: None,
            annotation_text: None,
            annotation_type_raw: None,
            lateinit: false,
            def_range: None,
            extra_exprs: Vec::new(),
            flavor_guard: 0,
            description: None,
            from_scan: false,
        });
    }
}

/// [`populate_table_fields`] onto a table that may already have fields: a field
/// already present is kept (e.g. a method defined on the table), except that a
/// nested constructor merges into an existing anonymous sub-table (e.g. one a deep
/// `function X.sub.f()` definition created). Every `(table, field)` it adds, at
/// any depth, goes into `added`.
#[allow(clippy::too_many_arguments)] // threads the builder's arenas and logs like `populate_table_fields`; bundling adds indirection
fn merge_table_fields(
    table_idx: TableIndex,
    fields: &[(String, crate::annotations::FieldValueKind)],
    tables: &mut LayeredVec<TableInfo>,
    exprs: &mut LayeredVec<Expr>,
    number_literals: &mut HashMap<ExprId, String>,
    string_literals: &mut HashMap<ExprId, String>,
    added: &mut HashSet<(TableIndex, String)>,
    nested_calls: &mut Vec<NestedCtorCall>,
    type_literals: bool,
) {
    use crate::annotations::FieldValueKind;
    let mut missing = Vec::new();
    for (name, kind) in fields {
        let Some(fi) = tables[table_idx.ext_offset()].fields.get(name) else {
            missing.push((name.clone(), kind.clone()));
            continue;
        };
        if let FieldValueKind::Table(sub_fields) = kind
            && fi.expr.is_external()
            && let Expr::Literal(ValueType::Table(Some(sub_idx))) = exprs[fi.expr.ext_offset()]
            && tables[sub_idx.ext_offset()].class_name.is_none()
        {
            merge_table_fields(sub_idx, sub_fields, tables, exprs, number_literals, string_literals, added, nested_calls, type_literals);
        }
    }
    populate_table_fields(table_idx.ext_offset(), &missing, tables, exprs, number_literals, string_literals, nested_calls, type_literals);
    record_added_fields(table_idx, &missing, tables, exprs, added);
}

/// Insert `(table_idx, name)` for each of `fields`, and for a nested constructor
/// the fields [`populate_table_fields`] created in its sub-table.
fn record_added_fields(
    table_idx: TableIndex,
    fields: &[(String, crate::annotations::FieldValueKind)],
    tables: &LayeredVec<TableInfo>,
    exprs: &LayeredVec<Expr>,
    added: &mut HashSet<(TableIndex, String)>,
) {
    use crate::annotations::FieldValueKind;
    for (name, kind) in fields {
        if crate::annotations::is_index_entry(name) {
            continue;
        }
        added.insert((table_idx, name.clone()));
        if let FieldValueKind::Table(sub_fields) = kind
            && let Some(fi) = tables[table_idx.ext_offset()].fields.get(name)
            && let Expr::Literal(ValueType::Table(Some(sub_idx))) = exprs[fi.expr.ext_offset()]
        {
            record_added_fields(sub_idx, sub_fields, tables, exprs, added);
        }
    }
}

/// Whether `fi` is the placeholder the scan stands in for a constructor entry
/// holding a function with: the signature-less `function` of a function entry,
/// from its value kind ([`populate_table_fields`]) or a `TableLiteral` entry on
/// an anonymous table (`anonymous_owner`), or the latter's `any` for a reference
/// to a local function. The method defined at the entry replaces it.
fn is_function_placeholder(fi: &FieldInfo, exprs: &LayeredVec<Expr>, anonymous_owner: bool) -> bool {
    fi.expr.is_external()
        && match (&exprs[fi.expr.ext_offset()], &fi.annotation) {
            (Expr::Literal(ValueType::Function(None)), None) => true,
            (Expr::Literal(ValueType::Function(None)), Some(ValueType::Function(None)))
            | (Expr::Literal(ValueType::Any), Some(ValueType::Any)) => anonymous_owner,
            _ => false,
        }
}

/// The `(class, field)` pairs only `---@class` constructors' function entries
/// give a class, as a bare `function` (`ClassDecl::ctor_function_entries`): no
/// declaration of the class has the field otherwise (a `@field`, a typed entry, a
/// `self` write). A method defined at one replaces it.
fn ctor_function_fields(class_decls: &[ClassDecl]) -> HashSet<(&str, &str)> {
    let typed: HashSet<(&str, &str)> = class_decls.iter()
        .flat_map(|c| c.fields.iter()
            .filter(|(name, _, _)| !c.ctor_function_entries.contains(name))
            .map(|(name, _, _)| (c.name.as_str(), name.as_str())))
        .collect();
    class_decls.iter()
        .flat_map(|c| c.ctor_function_entries.iter().map(|f| (c.name.as_str(), f.as_str())))
        .filter(|key| !typed.contains(key))
        .collect()
}

/// Whether the method `method_name` defined on `target` replaces the field
/// there: a scan placeholder for the same function entry (see
/// [`is_function_placeholder`] and [`ctor_function_fields`]), or the `any` an
/// instance write the scan couldn't type gives a class (`self.OnClick = cb`, a
/// constructor's `OnClick = cb` entry).
fn method_replaces_placeholder(
    tables: &LayeredVec<TableInfo>,
    exprs: &LayeredVec<Expr>,
    ctor_functions: &HashSet<(&str, &str)>,
    target: TableIndex,
    method_name: &str,
    ctor_method: bool,
) -> bool {
    let table = &tables[target.ext_offset()];
    let Some(fi) = table.fields.get(method_name) else { return false };
    let literal = |vt: ValueType| fi.expr.is_external() && matches!(&exprs[fi.expr.ext_offset()], Expr::Literal(lit) if *lit == vt);
    match &table.class_name {
        None => is_function_placeholder(fi, exprs, true),
        Some(class) => is_function_placeholder(fi, exprs, false)
            || (ctor_functions.contains(&(class.as_str(), method_name)) && literal(ValueType::Function(None)))
            // A constructor's function entry a `self` write replaced
            // (`ClassDecl::ctor_function_entries`) is the field's writes', which the
            // class harvest types: the default and what replaces it.
            || (fi.from_scan && fi.annotation == Some(ValueType::Any) && literal(ValueType::Any) && !ctor_method),
    }
}

/// The anonymous table `fi`'s value is.
fn anonymous_table_of(fi: &FieldInfo, tables: &LayeredVec<TableInfo>, exprs: &LayeredVec<Expr>) -> Option<TableIndex> {
    if !fi.expr.is_external() {
        return None;
    }
    match exprs[fi.expr.ext_offset()] {
        Expr::Literal(ValueType::Table(Some(t))) if tables[t.ext_offset()].class_name.is_none() => Some(t),
        _ => None,
    }
}

/// Merge into `dst`, the table a field's write assigns, the fields of `src`, the
/// anonymous table definitions under the field (the dotted `path`) walked into
/// before the write landed: a field `dst` lacks is added, a placeholder for a
/// constructor's function entry takes the method defined there, and an anonymous
/// table both hold merges the same way, deeper paths then resolving to `dst`'s.
/// Any other field of `dst` wins.
fn merge_walked_fields(
    src: TableIndex,
    dst: TableIndex,
    path: &str,
    tables: &mut LayeredVec<TableInfo>,
    exprs: &LayeredVec<Expr>,
    sub_tables: &mut HashMap<(String, String), TableIndex>,
    depth: usize,
) {
    if src == dst || depth > 16 {
        return;
    }
    let anonymous_dst = tables[dst.ext_offset()].class_name.is_none();
    let entries: Vec<(String, FieldInfo)> = tables[src.ext_offset()].fields.iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (name, fi) in entries {
        let Some(existing) = tables[dst.ext_offset()].fields.get(&name) else {
            tables[dst.ext_offset()].fields.insert(name, fi);
            continue;
        };
        let is_method = fi.expr.is_external() && matches!(exprs[fi.expr.ext_offset()], Expr::FunctionDef(_));
        if is_method && is_function_placeholder(existing, exprs, anonymous_dst) {
            tables[dst.ext_offset()].fields.insert(name, fi);
        } else if anonymous_dst
            && let (Some(from), Some(into)) = (anonymous_table_of(&fi, tables, exprs), anonymous_table_of(existing, tables, exprs))
        {
            let key = (path.to_string(), name);
            if sub_tables.get(&key) == Some(&from) {
                sub_tables.insert(key.clone(), into);
            }
            merge_walked_fields(from, into, &format!("{path}.{}", key.1), tables, exprs, sub_tables, depth + 1);
        }
    }
}

/// The arenas, logs and location map a global's constructor entries are merged
/// into, borrowed off a build context (see [`merge_ctor_fields`]).
struct CtorFieldsCtx<'a> {
    tables: &'a mut LayeredVec<TableInfo>,
    exprs: &'a mut LayeredVec<Expr>,
    number_literals: &'a mut HashMap<ExprId, String>,
    string_literals: &'a mut HashMap<ExprId, String>,
    field_locations: &'a mut SharedMap<TableIndex, HashMap<String, ExternalLocation>>,
    ctor_entries: &'a mut HashSet<(TableIndex, String)>,
    nested_calls: &'a mut Vec<NestedCtorCall>,
    /// Whether literal entries are typed by their value (`populate_table_fields`).
    type_literals: bool,
}

/// Materialize the table global `g`'s constructor entries (`X = { a = 1 }`,
/// `ExternalGlobal::ctor_fields`) onto its table `table_idx`. Both builds run this
/// after their method pass, so a same-named `function X.a()` keeps its signature,
/// and before the field-write passes, so other fields can refer to the entries
/// and a deep `X.sub.b = v` extends the constructor's `sub`; those passes let a
/// typed write replace an entry (`ctor_entries`).
fn merge_ctor_fields(g: &crate::annotations::ExternalGlobal, table_idx: TableIndex, ctx: CtorFieldsCtx) {
    use crate::annotations::FieldValueKind;
    let local_idx = table_idx.ext_offset();
    if let Some(path) = &g.source_path {
        for f in g.ctor_fields.iter().filter(|f| !crate::annotations::is_index_entry(&f.name)) {
            if !ctx.tables[local_idx].fields.contains_key(&f.name) {
                ctx.field_locations.entry_or_default(table_idx)
                    .entry(f.name.clone())
                    .or_insert_with(|| ExternalLocation {
                        path: path.clone(), start: f.range.0, end: f.range.1, ..Default::default()
                    });
            }
        }
    }
    let fields: Vec<(String, FieldValueKind)> = g.ctor_fields.iter()
        .map(|f| (f.name.clone(), f.kind.clone()))
        .collect();
    merge_table_fields(table_idx, &fields, ctx.tables, ctx.exprs, ctx.number_literals, ctx.string_literals, ctx.ctor_entries, ctx.nested_calls, ctx.type_literals);
}

/// Flag the class of an XML frame whose `<OnLoad>` runs a global function
/// (`ClassDecl::onload`) `open_mixin`: the build can't follow the function to the
/// members it assigns on the frame, so `undefined-field` stays permissive about
/// them, as for a `CreateFromMixins` class. Shared by both build paths.
fn mark_scripted_frames_open(
    tables: &mut LayeredVec<TableInfo>,
    classes: &HashMap<String, TableIndex>,
    class_decls: &[ClassDecl],
) {
    for decl in class_decls {
        if decl.onload.functions.is_empty() { continue; }
        let Some(&idx) = classes.get(&decl.name) else { continue };
        if !tables[idx.ext_offset()].open_mixin {
            tables[idx.ext_offset()].open_mixin = true;
        }
    }
}

/// Link `Derived = CreateFromMixins(Base, …)` globals into the class inheritance
/// graph. Shared by both build paths — `BuildContext::build` (from-scratch stub
/// compile) and `BuildOnStubsContext::build_on_stubs` (workspace-incremental) —
/// which hold the same `tables`/`classes`/`non_class_tables` shape; taking them
/// by reference keeps the two paths from drifting.
///
/// Runs *after* `resolve_inheritance` so each class parent's transitive closure
/// is already computed. Unlike `@class` inheritance, a mixin parent may be a
/// **non-class table** (`Base = {}` with methods, never used as an XML `mixin=`),
/// so parent names resolve via both `classes` and `non_class_tables`. Every
/// derived class is flagged `open_mixin`. The fixpoint loop propagates ancestors
/// across mixin chains (`Derived → Mid → Base`).
fn apply_mixin_parent_inheritance(
    tables: &mut LayeredVec<TableInfo>,
    classes: &HashMap<String, TableIndex>,
    non_class_tables: &HashMap<String, TableIndex>,
    globals: &[crate::annotations::ExternalGlobal],
) {
    let mut links: Vec<(usize, Vec<TableIndex>)> = Vec::new();
    for g in globals {
        if g.mixin_parents.is_empty() { continue; }
        let Some(&child_idx) = classes.get(&g.name) else { continue };
        // Mark every CreateFromMixins-derived class as an open mixin so
        // `undefined-field` stays permissive about untracked runtime fields.
        // Done regardless of whether the bases resolve — the class is dynamic
        // either way.
        tables[child_idx.ext_offset()].open_mixin = true;
        // Reverse order so the last-declared mixin wins on field collisions,
        // matching `CreateFromMixins(A, B)` runtime semantics (B overwrites A) and
        // the reversed parent walk in `shared::resolve_inheritance`.
        let parents: Vec<TableIndex> = g.mixin_parents.iter().rev()
            .filter_map(|p| classes.get(p.as_str())
                .or_else(|| non_class_tables.get(p.as_str()))
                .copied())
            // A class is never its own parent.
            .filter(|&pidx| pidx != child_idx)
            .collect();
        if parents.is_empty() { continue; }
        links.push((child_idx.ext_offset(), parents));
    }
    if links.is_empty() { return; }
    // Iterate to a fixpoint so derived-of-derived chains accumulate the full
    // transitive closure regardless of `links` order. Bounded by chain depth.
    let mut guard = 0;
    let max_iters = links.len() + 2;
    let mut changed = true;
    while changed && guard < max_iters {
        changed = false;
        guard += 1;
        for (child_local, parents) in &links {
            for &parent_idx in parents {
                if !tables[*child_local].parent_classes.contains(&parent_idx) {
                    tables[*child_local].parent_classes.push(parent_idx);
                    changed = true;
                }
                let ancestors = tables[parent_idx.ext_offset()].parent_classes.clone();
                for anc in ancestors {
                    if anc.ext_offset() != *child_local
                        && !tables[*child_local].parent_classes.contains(&anc) {
                        tables[*child_local].parent_classes.push(anc);
                        changed = true;
                    }
                }
            }
        }
    }

    // Last-wins reorder: `CreateFromMixins(A, B)` copies B's fields over A's, so B
    // wins on collision. `get_field_direct` returns the first matching parent, and
    // `parents` is already in reverse declaration order (last-declared mixin first),
    // so move the direct mixin parents to the front of `parent_classes` — making the
    // first match the last-declared mixin (e.g. ScrollBoxLinearViewMixin's 5-arg
    // SetPadding from ScrollBoxLinearBaseViewMixin beats ScrollBoxViewMixin's 1-arg
    // one). Ancestors and any non-mixin parents keep their order behind them. Scoped
    // to CreateFromMixins classes (those in `links`), so a plain `@class : A, B` —
    // e.g. an XML FontString template inheriting FontInstance/Font — keeps
    // declaration order and its method resolution is unchanged.
    for (child_local, parents) in &links {
        let pc = std::mem::take(&mut tables[*child_local].parent_classes);
        // The mixin parents first (deduped: `parents` mirrors the raw
        // `CreateFromMixins` arg list, so `CreateFromMixins(A, A)` or two vars
        // aliasing one class yield a repeated TableIndex — keep the dup-free
        // invariant the fixpoint loop above maintains), then the rest in order.
        let mut reordered: Vec<TableIndex> = Vec::with_capacity(pc.len());
        for &p in parents {
            if pc.contains(&p) && !reordered.contains(&p) {
                reordered.push(p);
            }
        }
        for p in pc {
            if !reordered.contains(&p) {
                reordered.push(p);
            }
        }
        tables[*child_local].parent_classes = reordered;
    }
}

/// Walk a sub-table path under `root_idx`, auto-creating empty sub-tables for any
/// missing segment. Returns `Some((innermost_table_idx, innermost_parent_name))`
/// on success, where `innermost_parent_name` is the key used for recording
/// sub-tables in `sub_tables`: the dotted path from the root, so `A.API.v1` and
/// `B.API.v1` get their own `v1`. Returns `None` if a path segment collides with an
/// existing non-table field — the caller should skip the global to avoid
/// overwriting the conflicting field (e.g. `ns.X = "hello"` then `ns.X.y = 1`
/// is nonsense; don't promote `X` to a table just because a later write pretends
/// it is one).
///
/// Each newly created sub-table is registered as a field on its parent and in
/// `sub_tables`. First-time intermediate creations record a field_locations
/// entry so that go-to-definition on an intermediate resolves to the originating
/// assignment.
fn walk_deep_path(
    root_idx: TableIndex,
    root_name: &str,
    path: &[String],
    ctx: &mut DeepPathCtx,
    g: &crate::annotations::ExternalGlobal,
) -> Option<(TableIndex, String)> {
    let mut current_idx = root_idx;
    let mut current_name = root_name.to_string();
    for seg in path {
        let key = (current_name.clone(), seg.clone());
        let next_idx = if let Some(&idx) = ctx.sub_tables.get(&key) {
            idx
        } else {
            let local = current_idx.ext_offset();
            // Inspect the existing field (if any) at this segment: reuse when it
            // already points at a Table literal; bail when it holds a non-table
            // value; otherwise fall through and create a fresh sub-table.
            let existing_status = ctx.tables[local].fields.get(seg).map(|fi| {
                if fi.expr.is_external()
                    && let Expr::Literal(ValueType::Table(Some(idx))) = &ctx.exprs[fi.expr.ext_offset()] {
                        return Some(*idx);
                    }
                None
            });
            match existing_status {
                Some(Some(idx)) => {
                    let shared_class_name = ctx.tables[idx.ext_offset()].class_name.clone();
                    if shared_class_name.is_some() {
                        let new_idx = TableIndex(EXT_BASE + ctx.tables.len());
                        let parents = instance_parents(ctx.tables, idx);
                        ctx.tables.push(TableInfo {
                            class_name: shared_class_name,
                            parent_classes: parents,
                            ..Default::default()
                        });
                        let expr_idx = ExprId(EXT_BASE + ctx.exprs.len());
                        ctx.exprs.push(Expr::Literal(ValueType::Table(Some(new_idx))));
                        if let Some(fi) = ctx.tables[local].fields.get_mut(seg) {
                            fi.expr = expr_idx;
                            fi.annotation = Some(ValueType::Table(Some(new_idx)));
                        }
                        ctx.sub_tables.insert(key.clone(), new_idx);
                        new_idx
                    } else {
                        ctx.sub_tables.insert(key.clone(), idx);
                        idx
                    }
                }
                Some(None) => {
                    // Field exists but isn't a table — refuse to overwrite.
                    return None;
                }
                None => {
                    let new_idx = TableIndex(EXT_BASE + ctx.tables.len());
                    ctx.tables.push(TableInfo::default());
                    let expr_idx = ExprId(EXT_BASE + ctx.exprs.len());
                    ctx.exprs.push(Expr::Literal(ValueType::Table(Some(new_idx))));
                    let visibility = crate::annotations::default_visibility_for_name(seg, ctx.implicit_protected_prefix);
                    ctx.tables[local].fields.insert(seg.clone(), FieldInfo {
                        expr: expr_idx,
                        visibility,
                        annotation: None,
                        annotation_text: None,
                        annotation_type_raw: None,
                        lateinit: false,
                        def_range: None,
                        extra_exprs: Vec::new(),
                        flavor_guard: 0,
                        description: None,
                        from_scan: false,
                    });
                    record_field_location(ctx.field_locations, current_idx, seg, g);
                    ctx.sub_tables.insert(key.clone(), new_idx);
                    new_idx
                }
            }
        };
        current_idx = next_idx;
        current_name = format!("{current_name}.{seg}");
    }
    Some((current_idx, current_name))
}

/// The `parent_classes` of a table of its own for one instance of the class
/// `class_idx` (methods defined on that instance alone): the class, then its
/// ancestors.
fn instance_parents(tables: &LayeredVec<TableInfo>, class_idx: TableIndex) -> Vec<TableIndex> {
    let mut parents = vec![class_idx];
    for &ancestor in &tables[class_idx.ext_offset()].parent_classes {
        if !parents.contains(&ancestor) {
            parents.push(ancestor);
        }
    }
    parents
}

/// The classes of an instance table of its own (see [`instance_parents`]): its
/// `parent_classes`, led by the class whose name it carries. `None` for any
/// other table.
fn instance_classes(tables: &LayeredVec<TableInfo>, table_idx: TableIndex) -> Option<&[TableIndex]> {
    let t = &tables[table_idx.ext_offset()];
    let &class = t.parent_classes.first()?;
    (t.class_name.is_some() && tables[class.ext_offset()].class_name == t.class_name).then_some(&t.parent_classes[..])
}

/// The declaration of `field` on the first of `classes` that has it, when it types
/// the field: a concrete annotation, or an `@field` (a bare `table` too). Unlike
/// the field-write passes' guard for a table's own field, a field stored with no
/// annotation doesn't count: a class's untyped field (`self.x = param`) shouldn't
/// win over what one instance is written.
fn class_member_decl<'t>(
    tables: &'t LayeredVec<TableInfo>,
    declared_class_fields: &HashMap<String, HashSet<String>>,
    classes: &[TableIndex],
    field: &str,
) -> Option<&'t FieldInfo> {
    let (class, fi) = classes.iter().find_map(|&class| {
        let class = &tables[class.ext_offset()];
        Some((class, class.fields.get(field)?))
    })?;
    let declared = class.class_name.as_ref()
        .and_then(|name| declared_class_fields.get(name))
        .is_some_and(|declared| declared.contains(field));
    (declared || !matches!(fi.annotation, None | Some(ValueType::Any) | Some(ValueType::Table(None)))).then_some(fi)
}

/// Whether writing `field` onto `table_idx`, an instance table of its own that
/// doesn't hold the member, would shadow what one of its classes types it as (see
/// [`settle_instance_tables`]). The passes after inheritance is linked skip such a
/// write, so a reference to the member (`ns.alias = ns.foo.items`) they resolve
/// sees the declaration.
fn shadows_instance_member(
    tables: &LayeredVec<TableInfo>,
    declared_class_fields: &HashMap<String, HashSet<String>>,
    table_idx: TableIndex,
    field: &str,
) -> bool {
    !tables[table_idx.ext_offset()].fields.contains_key(field)
        && instance_classes(tables, table_idx)
            .is_some_and(|classes| class_member_decl(tables, declared_class_fields, classes, field).is_some())
}

/// How many fields hold each anonymous table from `first` on, as their value or
/// annotation (with or without `nil`).
fn table_holders(tables: &LayeredVec<TableInfo>, exprs: &LayeredVec<Expr>, first: usize) -> HashMap<TableIndex, usize> {
    let held = |vt: &ValueType| match vt.strip_nil() {
        ValueType::Table(Some(t)) if t.ext_offset() >= first && tables[t.ext_offset()].class_name.is_none() => Some(t),
        _ => None,
    };
    let mut holders: HashMap<TableIndex, usize> = HashMap::default();
    for t in tables.iter() {
        for fi in t.fields.values() {
            let value = match fi.expr.is_external().then(|| &exprs[fi.expr.ext_offset()]) {
                Some(Expr::Literal(vt)) => held(vt),
                _ => None,
            };
            let annotation = fi.annotation.as_ref().and_then(held).filter(|&t| Some(t) != value);
            for t in value.into_iter().chain(annotation) {
                *holders.entry(t).or_default() += 1;
            }
        }
    }
    holders
}

/// Settle the instance tables of their own (see [`instance_parents`]), once
/// inheritance is linked and again at the end of the build. One made before
/// linking holds only the ancestors its classes had then; it takes the rest,
/// which the per-file lookups (a flat walk of `parent_classes`) need to find an
/// inherited member. And a member one of its classes types (see
/// [`class_member_decl`]) has the declaration's type, not the write's:
/// `---@type Foo` on `ns.foo` makes `Foo` the authority, so a write through the
/// field (`ns.foo.items = {}`, or one in a function body that only registers the
/// field exists) mustn't shadow `Foo`'s `items` with its coarser type. Such a
/// member is dropped, unless `Foo` declares it as a class and it holds a table the
/// walk or a table constructor made for it, which no other field holds: that table
/// becomes an instance of the class, settled in turn, so what was written through
/// it stays beside the class's members (`ns.foo.inner.extra = true`). The member's
/// annotation is left alone, but for keeping a `nil` the declaration allows:
/// pointing it at the instance would make the member required of `ns.foo`'s
/// constructor (`missing-fields`). Methods defined on an instance stay.
/// Go-to-definition on a member a class types reaches the declaration. Tables
/// before `first` are left alone.
fn settle_instance_tables(
    tables: &mut LayeredVec<TableInfo>,
    exprs: &LayeredVec<Expr>,
    declared_class_fields: &HashMap<String, HashSet<String>>,
    field_locations: &mut SharedMap<TableIndex, HashMap<String, ExternalLocation>>,
    first: usize,
) {
    let mut queue: Vec<TableIndex> = (first..tables.len())
        .map(|local| TableIndex(EXT_BASE + local))
        .filter(|&idx| instance_classes(tables, idx).is_some())
        .collect();
    // How many fields hold each table, counted when a member's table is first
    // up for conversion.
    let mut holders: Option<HashMap<TableIndex, usize>> = None;
    let mut next = 0;
    while let Some(&idx) = queue.get(next) {
        next += 1;
        let local = idx.ext_offset();
        let t = &tables[local];
        let mut parents = t.parent_classes.clone();
        for &class in &t.parent_classes {
            for &ancestor in &tables[class.ext_offset()].parent_classes {
                if !parents.contains(&ancestor) {
                    parents.push(ancestor);
                }
            }
        }
        // Each member a class types loses its write's location, and is dropped or
        // keeps its table as an instance of the class.
        let mut typed: Vec<String> = Vec::new();
        let mut dropped: Vec<String> = Vec::new();
        let mut instances: Vec<(String, TableIndex, TableIndex, bool)> = Vec::new();
        for (name, fi) in &t.fields {
            let value = fi.expr.is_external().then(|| &exprs[fi.expr.ext_offset()]);
            if matches!(value, Some(Expr::FunctionDef(_))) { continue; }
            let Some(decl) = class_member_decl(tables, declared_class_fields, &parents, name) else { continue };
            let class = match decl.annotation.as_ref().map(ValueType::strip_nil) {
                Some(ValueType::Table(Some(class))) if tables[class.ext_offset()].class_name.is_some() => Some(class),
                _ => None,
            };
            let own = match value {
                Some(Expr::Literal(ValueType::Table(Some(own)))) if own.ext_offset() >= first => Some(*own),
                _ => None,
            };
            typed.push(name.clone());
            match (class, own) {
                // Settled already (the end of the build sees what linking did).
                (Some(class), Some(own)) if instance_classes(tables, own).is_some_and(|c| c[0] == class) => {}
                (Some(class), Some(own)) if tables[own.ext_offset()].class_name.is_none()
                    && holders.get_or_insert_with(|| table_holders(tables, exprs, first)).get(&own) == Some(&1) =>
                {
                    let nilable = decl.annotation.as_ref().is_some_and(ValueType::contains_nil);
                    instances.push((name.clone(), own, class, nilable));
                }
                _ => dropped.push(name.clone()),
            }
        }
        if parents.len() > t.parent_classes.len() {
            tables[local].parent_classes = parents;
        }
        for name in &dropped {
            tables[local].fields.remove(name);
        }
        for name in &typed {
            if field_locations.get(&idx).is_some_and(|locs| locs.contains_key(name)) {
                field_locations.entry_or_default(idx).remove(name);
            }
        }
        for (name, own, class, nilable) in instances {
            let class_name = tables[class.ext_offset()].class_name.clone();
            let parents = instance_parents(tables, class);
            let t = &mut tables[own.ext_offset()];
            t.class_name = class_name;
            t.parent_classes = parents;
            if nilable && let Some(fi) = tables[local].fields.get_mut(&name) {
                fi.annotation = Some(ValueType::make_union(vec![ValueType::Table(Some(own)), ValueType::Nil]));
            }
            queue.push(own);
        }
    }
}

/// How deep paths rooted at a `@class` table walk into the class's fields,
/// gathered once per build.
///
/// A deep *field write* rooted at a `@class` global (`C.sub.x = v`) applies only
/// when it carries a type and its first segment holds an anonymous table the
/// workspace builds on the class (`walkable`): a nested constructor entry
/// (`C = { sub = {} }`) or a table constructor assigned to the field
/// (`C.sub = {}`). A field that a `@field`, the write's own annotation or the
/// class declaration types otherwise is never walked, nor is one only a call or
/// reference assigns — walking into it would shadow that type with a sub-table —
/// except a call's object written through (`C.f = Call()` + `C.f.x = v`,
/// [`WrittenThrough`]), which the call's write keeps; a segment that is none of
/// these would be invented on the class. An
/// existence-only write (`Unknown`, e.g. one inside a function)
/// is skipped too: it would put a guessed type on the class's sub-table.
///
/// A deep *method definition* (`function C.sub.f()`) walks into a field the class
/// has, or one the workspace assigns a table constructor or writes through a local
/// holding the class's global (`table_writes`); any
/// other first segment is taken for an `@accessor` (see [`Self::enter_field_path`]).
///
/// `walked_ctor_tables` holds the constructor entries such a write or definition
/// walks into, with every class-declaring constructor's entries for each. The
/// class declaration types such an entry as a bare `table`; it is opened into a
/// table holding them (`open_walked_ctor_tables`) before any write lands, and
/// typed as that table once every write is in (`type_opened_ctor_tables`). An
/// inferred entry no constructor fills (a local `@class`'s, in `inferred_tables`)
/// is opened empty by the definition walking it, into `opened`.
struct ClassFieldPaths<'a> {
    walkable: HashSet<(&'a str, &'a str)>,
    walked_ctor_tables: Vec<CtorTable<'a>>,
    table_writes: HashSet<(&'a str, &'a str)>,
    inferred_tables: HashSet<(&'a str, &'a str)>,
    opened: Vec<(TableIndex, String)>,
    written_through: WrittenThrough<'a>,
}

/// A class constructor entry a deep write or method definition walks into:
/// `(class, entry)` and every class-declaring constructor's entries for it.
type CtorTable<'a> = ((&'a str, &'a str), Vec<CtorEntries<'a>>);

/// The entries of a nested table constructor.
type CtorEntries<'a> = &'a [(String, crate::annotations::FieldValueKind)];

impl<'a> ClassFieldPaths<'a> {
    fn new(globals: &'a [crate::annotations::ExternalGlobal], class_decls: &'a [ClassDecl]) -> Self {
        use crate::annotations::{ExternalGlobalKind, FieldValueKind};
        // Fields a class declaration gives a type other than the bare `table` it
        // infers for a nested constructor entry, including one the entry declares
        // itself (`---@type table`). A partial class's field counts if any of its
        // declarations types it.
        let typed: HashSet<(&str, &str)> = class_decls.iter()
            .flat_map(|c| {
                let inferred = c.fields.iter()
                    .filter(|(_, typ, _)| !matches!(typ, AnnotationType::Simple(s) if s == "table"))
                    .map(|(name, _, _)| name);
                inferred.chain(&c.declared_field_names).chain(&c.typed_ctor_entries)
                    .map(|f| (c.name.as_str(), f.as_str()))
            })
            .collect();
        let mut walkable = HashSet::default();
        let mut table_writes = HashSet::default();
        let mut ctor_tables: HashMap<(&str, &str), Vec<CtorEntries>> = HashMap::default();
        let written_through = WrittenThrough::new(globals);
        for g in globals {
            match &g.kind {
                // A call's object the workspace writes through, which the call keeps.
                ExternalGlobalKind::TableField(path, field, FieldValueKind::FunctionCall { .. })
                    if path.is_empty() && g.returns.is_empty() =>
                {
                    let key = (g.name.as_str(), field.as_str());
                    if !typed.contains(&key) && written_through.contains(key.0, path, key.1) {
                        walkable.insert(key);
                    }
                }
                ExternalGlobalKind::TableField(path, field, FieldValueKind::Table(_)) if path.is_empty() => {
                    let key = (g.name.as_str(), field.as_str());
                    table_writes.insert(key);
                    // A shape annotation leaves the table anonymous; a class one types it.
                    if g.returns.first().is_none_or(|t| matches!(t, AnnotationType::TableLiteral(_)))
                        && !typed.contains(&key)
                    {
                        walkable.insert(key);
                    }
                }
                // Written through a local holding the global (`A.Sub = {}`): the scan
                // doesn't say what, but a function defined in it says it is a table.
                ExternalGlobalKind::ForeignField(path, field) if path.is_empty() => {
                    table_writes.insert((g.name.as_str(), field.as_str()));
                }
                ExternalGlobalKind::Table if g.declares_class => {
                    let Some(AnnotationType::Simple(class)) = g.returns.first() else { continue };
                    for f in &g.ctor_fields {
                        let key = (class.as_str(), f.name.as_str());
                        if let FieldValueKind::Table(entries) = &f.kind && !typed.contains(&key) {
                            walkable.insert(key);
                            ctor_tables.entry(key).or_default().push(entries);
                        }
                    }
                }
                _ => {}
            }
        }
        let mut walked_ctor_tables = Vec::new();
        for g in globals {
            let first = match &g.kind {
                ExternalGlobalKind::TableField(path, _, _) if is_typed_field_write(g) => path.first(),
                ExternalGlobalKind::Method(path, _, _) => path.first(),
                _ => None,
            };
            if let Some(first) = first
                && let Some(entries) = ctor_tables.remove(&(g.name.as_str(), first.as_str()))
            {
                walked_ctor_tables.push(((g.name.as_str(), first.as_str()), entries));
            }
        }
        let inferred_tables = class_decls.iter()
            .flat_map(|c| c.fields.iter()
                .filter(|(_, typ, _)| matches!(typ, AnnotationType::Simple(s) if s == "table"))
                .map(|(name, _, _)| (c.name.as_str(), name.as_str())))
            .filter(|key| !typed.contains(key))
            .collect();
        Self { walkable, walked_ctor_tables, table_writes, inferred_tables, opened: Vec::new(), written_through }
    }

    /// Whether `g`, a field write through `path`, is a deep write rooted at one of
    /// `class_globals` that may not walk the class table.
    fn skips(&self, class_globals: &HashSet<String>, g: &crate::annotations::ExternalGlobal, path: &[String]) -> bool {
        path.first().is_some_and(|first| {
            class_globals.contains(&g.name)
                && !(is_typed_field_write(g) && self.walkable.contains(&(g.name.as_str(), first.as_str())))
        })
    }

    /// Open each walked constructor entry on its class table while it is still
    /// the bare-`table` placeholder the declaration gives it: the field takes an
    /// empty anonymous table as its value, returned with the constructor entries
    /// to fill it from. The placeholder annotation stays until
    /// `type_opened_ctor_tables`, so a write of the field replaces the entry
    /// exactly as it would the placeholder.
    fn open_walked_ctor_tables(&self, classes: &HashMap<String, TableIndex>, tables: &mut LayeredVec<TableInfo>, exprs: &mut LayeredVec<Expr>) -> Vec<(TableIndex, &[CtorEntries<'a>])> {
        let mut opened = Vec::new();
        for ((class, entry), ctors) in &self.walked_ctor_tables {
            let Some(&class_idx) = classes.get(*class) else { continue };
            let sub_idx = TableIndex(EXT_BASE + tables.len());
            let Some(fi) = tables[class_idx.ext_offset()].fields.get_mut(*entry)
                .filter(|fi| matches!(fi.annotation, Some(ValueType::Table(None))))
            else { continue };
            fi.expr = ExprId(EXT_BASE + exprs.len());
            exprs.push(Expr::Literal(ValueType::Table(Some(sub_idx))));
            tables.push(TableInfo::default());
            opened.push((sub_idx, ctors.as_slice()));
        }
        opened
    }

    /// The table to walk a deep method definition's `path` from when it is rooted
    /// at the class table `class_idx`: the class itself when the first segment is
    /// a field of the class — one it has, or one the workspace assigns a table
    /// constructor. `None` otherwise: the segment is then taken for an `@accessor`
    /// (`C.__private:f()`), which is transparent, so the method lands on the class.
    ///
    /// Entering an inferred entry `open_walked_ctor_tables` left unopened opens it
    /// as that does, but empty, for `walk_deep_path` to extend.
    fn enter_field_path(&mut self, class_idx: TableIndex, class_name: &str, path: &[String], ctx: &mut DeepPathCtx) -> Option<TableIndex> {
        let first = path.first()?;
        let local = class_idx.ext_offset();
        let Some(fi) = ctx.tables[local].fields.get(first) else {
            return self.table_writes.contains(&(class_name, first.as_str())).then_some(class_idx);
        };
        let unopened_placeholder = matches!(fi.annotation, Some(ValueType::Table(None)))
            && fi.expr.is_external()
            && matches!(ctx.exprs[fi.expr.ext_offset()], Expr::Literal(ValueType::Table(None)))
            && self.inferred_tables.contains(&(class_name, first.as_str()));
        if unopened_placeholder {
            let sub_idx = TableIndex(EXT_BASE + ctx.tables.len());
            ctx.tables.push(TableInfo::default());
            let expr = ExprId(EXT_BASE + ctx.exprs.len());
            ctx.exprs.push(Expr::Literal(ValueType::Table(Some(sub_idx))));
            if let Some(fi) = ctx.tables[local].fields.get_mut(first) {
                fi.expr = expr;
            }
            self.opened.push((class_idx, first.clone()));
        }
        Some(class_idx)
    }

    /// Type each opened constructor entry that no write of the field replaced as
    /// its table, which keeps it when a file re-declaring the class imports the
    /// class's fields (`prescan`'s overlay import drops annotation-less table
    /// fields as speculative placeholders).
    fn type_opened_ctor_tables(&self, classes: &HashMap<String, TableIndex>, tables: &mut LayeredVec<TableInfo>, exprs: &LayeredVec<Expr>) {
        let walked = self.walked_ctor_tables.iter()
            .filter_map(|((class, entry), _)| classes.get(*class).map(|&idx| (idx, *entry)));
        let lazily = self.opened.iter().map(|(idx, entry)| (*idx, entry.as_str()));
        for (class_idx, entry) in walked.chain(lazily) {
            let local = class_idx.ext_offset();
            let Some(fi) = tables[local].fields.get(entry) else { continue };
            // Only write a change: a write copies a shared stub table (`LayeredVec`).
            if matches!(fi.annotation, Some(ValueType::Table(None)))
                && let Expr::Literal(ValueType::Table(Some(sub_idx))) = exprs[fi.expr.ext_offset()]
                && let Some(fi) = tables[local].fields.get_mut(entry)
            {
                fi.annotation = Some(ValueType::Table(Some(sub_idx)));
                fi.annotation_type_raw = None;
            }
        }
    }
}

/// Whether the field write `g` carries a type, rather than only registering that
/// the field exists (`Unknown`).
fn is_typed_field_write(g: &crate::annotations::ExternalGlobal) -> bool {
    use crate::annotations::{ExternalGlobalKind, FieldValueKind};
    !g.returns.is_empty()
        || !matches!(g.kind, ExternalGlobalKind::TableField(_, _, FieldValueKind::Unknown))
}

fn is_framexml_path(path: &Option<std::path::PathBuf>) -> bool {
    // By components: a path has `\\` between them on Windows.
    path.as_ref().is_some_and(|p| {
        p.components().zip(p.components().skip(1)).any(|(a, b)| a.as_os_str() == "Annotations" && b.as_os_str() == "FrameXML")
    })
}

#[cfg(test)]
mod framexml_path_tests {
    use super::is_framexml_path;
    use std::path::Path;

    #[test]
    fn framexml_stubs_are_told_by_their_directory_on_every_system() {
        let clone = Path::new("clones").join("vscode-wow-api").join("Annotations");
        assert!(is_framexml_path(&Some(clone.join("FrameXML").join("A.lua"))));
        assert!(!is_framexml_path(&Some(clone.join("Core").join("A.lua"))));
        assert!(!is_framexml_path(&Some(clone.join("Core").join("FrameXML").join("A.lua"))));
        assert!(!is_framexml_path(&None));
    }
}

struct GlobalLookupCtx<'a> {
    tables: &'a LayeredVec<TableInfo>,
    exprs: &'a LayeredVec<Expr>,
    functions: &'a LayeredVec<Function>,
    non_class_tables: &'a HashMap<String, TableIndex>,
    classes: &'a HashMap<String, TableIndex>,
    scope0_symbols: &'a HashMap<SymbolIdentifier, SymbolIndex>,
    symbols: &'a LayeredVec<Symbol>,
}

/// The mutable arenas and build-state maps `walk_deep_path` writes into while
/// materializing intermediate sub-tables for a deep namespace path.
pub struct DeepPathCtx<'a> {
    pub tables: &'a mut LayeredVec<TableInfo>,
    pub exprs: &'a mut LayeredVec<Expr>,
    pub sub_tables: &'a mut HashMap<(String, String), TableIndex>,
    pub field_locations: &'a mut SharedMap<TableIndex, HashMap<String, ExternalLocation>>,
    pub implicit_protected_prefix: bool,
}

/// The IR arenas plus class/alias registries that function-building threads
/// through `build_function`/`materialize_fun_type`. Bundling them keeps those
/// call sites self-documenting and lets the arenas be borrowed mutably while the
/// registries are read immutably (a split borrow off the owning context).
pub struct FnBuildCtx<'a> {
    pub scopes: &'a mut LayeredVec<Scope>,
    pub symbols: &'a mut LayeredVec<Symbol>,
    pub functions: &'a mut LayeredVec<Function>,
    pub tables: &'a mut LayeredVec<TableInfo>,
    pub exprs: &'a mut LayeredVec<Expr>,
    pub classes: &'a HashMap<String, TableIndex>,
    pub aliases: &'a HashMap<String, ValueType>,
    pub parameterized_aliases: &'a HashMap<String, (Vec<String>, AnnotationType)>,
    /// The parameterized aliases and map classes being instantiated, so a
    /// recursive one terminates.
    pub instantiations: crate::annotations::Instantiations,
}

/// Annotation-derived metadata describing the function `build_function` should
/// create. Groups every per-function input (signature, doc, modifiers, class
/// context, flavor masks) so the arena/registry context stays a separate concern.
pub struct FnMeta<'a> {
    pub params: &'a [crate::annotations::ParamInfo],
    pub returns: &'a [AnnotationType],
    pub return_names: &'a [Option<String>],
    pub return_descriptions: &'a [Option<String>],
    pub overload_sigs: &'a [crate::annotations::OverloadSig],
    pub doc: Option<String>,
    pub see: Vec<String>,
    pub deprecated: bool,
    pub deprecated_message: Option<String>,
    pub nodiscard: bool,
    pub noreturn: bool,
    pub defclass: Option<String>,
    pub defclass_parent: Option<String>,
    pub generic_annotations: &'a [(String, Option<String>)],
    pub builds_field_raw: Option<&'a (usize, AnnotationType)>,
    pub built_name_raw: Option<usize>,
    pub built_extends: bool,
    pub type_narrows_raw: Option<(usize, usize)>,
    pub type_narrows_class_raw: Option<String>,
    pub returns_class_name_raw: bool,
    pub returns_enum_raw: bool,
    pub secret_raw: Option<Box<crate::secrets::SecretMeta>>,
    pub narrows_arg_raw: Option<usize>,
    pub stores_into_raw: Option<usize>,
    pub requires_raw: Vec<(String, String)>,
    pub is_colon: bool,
    /// The `@param self` typing a `:` method's implicit `self`.
    pub self_param: Option<&'a crate::annotations::ParamInfo>,
    pub owner_class_name: Option<&'a str>,
    pub class_type_params: &'a [String],
    pub implicit_nil_return: bool,
    pub flavors_mask: u8,
    pub flavor_guard_mask: u8,
    pub inferred_guard: Option<Box<crate::types::InferredGuard>>,
    /// `Function::filled_params`.
    pub filled_params: Vec<usize>,
    pub dummy_node: DefNode,
}

impl<'a> FnMeta<'a> {
    /// Metadata for a function with no doc-annotation extras — used for the
    /// synthesized signatures (`parse_overload` results, minimal vararg call
    /// functions) where only the parameter/return shape matters.
    pub fn minimal(
        params: &'a [crate::annotations::ParamInfo],
        returns: &'a [AnnotationType],
        dummy_node: DefNode,
    ) -> Self {
        FnMeta {
            params,
            returns,
            return_names: &[],
            return_descriptions: &[],
            overload_sigs: &[],
            doc: None,
            see: Vec::new(),
            deprecated: false,
            deprecated_message: None,
            nodiscard: false,
            noreturn: false,
            defclass: None,
            defclass_parent: None,
            generic_annotations: &[],
            builds_field_raw: None,
            built_name_raw: None,
            built_extends: false,
            type_narrows_raw: None,
            type_narrows_class_raw: None,
            returns_class_name_raw: false,
            returns_enum_raw: false,
            secret_raw: None,
            narrows_arg_raw: None,
            stores_into_raw: None,
            requires_raw: Vec::new(),
            is_colon: false,
            self_param: None,
            owner_class_name: None,
            class_type_params: &[],
            implicit_nil_return: false,
            flavors_mask: 0,
            flavor_guard_mask: 0,
            inferred_guard: None,
            filled_params: Vec::new(),
            dummy_node,
        }
    }

    /// Metadata harvested from a scanned global function/method declaration.
    pub fn from_global(
        g: &'a crate::annotations::ExternalGlobal,
        is_colon: bool,
        owner_class_name: Option<&'a str>,
        class_type_params: &'a [String],
        dummy_node: DefNode,
    ) -> Self {
        FnMeta {
            params: &g.params,
            returns: &g.returns,
            return_names: &g.return_names,
            return_descriptions: &g.return_descriptions,
            overload_sigs: &g.overloads,
            doc: g.doc.clone(),
            see: g.see.clone(),
            deprecated: g.deprecated,
            deprecated_message: g.deprecated_message.clone(),
            nodiscard: g.nodiscard,
            noreturn: g.noreturn,
            defclass: g.defclass.clone(),
            defclass_parent: g.defclass_parent.clone(),
            generic_annotations: &g.generics,
            builds_field_raw: g.builds_field.as_ref(),
            built_name_raw: g.built_name,
            built_extends: g.built_extends,
            type_narrows_raw: g.type_narrows,
            type_narrows_class_raw: g.type_narrows_class.clone(),
            returns_class_name_raw: g.returns_class_name,
            returns_enum_raw: g.returns_enum,
            secret_raw: g.secret.clone(),
            narrows_arg_raw: g.narrows_arg,
            stores_into_raw: g.stores_into,
            requires_raw: g.requires.clone(),
            is_colon,
            self_param: g.self_param.as_ref().filter(|_| is_colon),
            owner_class_name,
            class_type_params,
            implicit_nil_return: g.implicit_nil_return,
            flavors_mask: g.flavors,
            flavor_guard_mask: g.flavor_guard,
            inferred_guard: g.inferred_guard.clone(),
            filled_params: g.filled_params.clone(),
            dummy_node,
        }
    }
}

/// Look up a field on a table, falling back to parent classes if not found directly.
/// `parent_classes` is a transitive closure (all ancestors), so a single-level walk suffices.
fn lookup_field_with_parents<'a>(tables: &'a LayeredVec<TableInfo>, table_local_idx: usize, name: &str) -> Option<&'a FieldInfo> {
    if let Some(fi) = tables[table_local_idx].fields.get(name) {
        return Some(fi);
    }
    for &parent_idx in &tables[table_local_idx].parent_classes {
        if let Some(fi) = tables[parent_idx.ext_offset()].fields.get(name) {
            return Some(fi);
        }
    }
    None
}

/// Extract the `TableIndex` from a field's expression or annotation.
fn table_idx_from_field(exprs: &LayeredVec<Expr>, field: &FieldInfo) -> Option<TableIndex> {
    match &exprs[field.expr.ext_offset()] {
        Expr::Literal(ValueType::Table(Some(idx))) => Some(*idx),
        _ => {
            if let Some(ValueType::Table(Some(idx))) = &field.annotation {
                Some(*idx)
            } else {
                None
            }
        }
    }
}

/// Walk a name chain (e.g. ["Enum", "BagIndex", "Backpack"] or ["ChatFrame1"]) through
/// scope0 symbols and tables to find the resolved type of the target.
fn resolve_field_ref_chain(
    chain: &[String],
    ctx: &GlobalLookupCtx,
) -> Option<ValueType> {
    if chain.is_empty() { return None; }

    // Single name: look up directly in scope0 symbols
    if chain.len() == 1 {
        let sym_id = SymbolIdentifier::Name(chain[0].clone());
        let sym_idx = ctx.scope0_symbols.get(&sym_id)?;
        return ctx.symbols[sym_idx.ext_offset()].versions.last()?.resolved_type.clone();
    }

    let root = *ctx.non_class_tables.get(&chain[0]).or_else(|| ctx.classes.get(&chain[0]))?;
    resolve_field_ref_chain_from(root, chain, ctx)
}

/// The multi-name case of [`resolve_field_ref_chain`], with the table `chain[0]`
/// names already resolved to `root`.
fn resolve_field_ref_chain_from(
    root: TableIndex,
    chain: &[String],
    ctx: &GlobalLookupCtx,
) -> Option<ValueType> {
    // Walk tables to find the field value.
    // At each step, if a field's table index is missing (Table(None)), fall back
    // to looking up the dotted class name (e.g. "Enum.BagIndex") in the class map.
    let mut current_table = root.ext_offset();
    let mut dotted_name = chain[0].clone();

    // Walk intermediate names (all but last)
    for name in &chain[1..chain.len()-1] {
        // If the current table is an @enum, any field access produces the enum value type
        let table = &ctx.tables[current_table];
        if table.enum_kind.is_enum() {
            return Some(table.enum_kind.value_type());
        }
        dotted_name.push('.');
        dotted_name.push_str(name);
        if let Some(field) = lookup_field_with_parents(ctx.tables, current_table, name)
            && let Some(idx) = table_idx_from_field(ctx.exprs, field)
        {
            let inner = &ctx.tables[idx.ext_offset()];
            // Prefer the class table when the field points to an anonymous empty
            // table (e.g. Enum.BagIndex field → empty table, but the class
            // `Enum.BagIndex` has the actual enum fields and enum_kind).
            if inner.class_name.is_none() && inner.fields.is_empty()
                && let Some(&class_idx) = ctx.classes.get(&dotted_name)
            {
                current_table = class_idx.ext_offset();
                continue;
            }
            current_table = idx.ext_offset();
            continue;
        }
        // Field not found or has no inner table — try as a dotted class name
        if let Some(&idx) = ctx.classes.get(&dotted_name) {
            current_table = idx.ext_offset();
        } else {
            return None;
        }
    }

    // Check if the final table is an @enum — field access on an enum produces its value type
    let table = &ctx.tables[current_table];
    if table.enum_kind.is_enum() {
        return Some(match table.enum_kind {
            EnumKind::String => ValueType::String(None),
            _ => ValueType::Number,
        });
    }

    // Resolve the final field's type
    let field_name = &chain[chain.len()-1];
    if let Some(field) = lookup_field_with_parents(ctx.tables, current_table, field_name) {
        if let Some(vt) = &field.annotation {
            return Some(vt.clone());
        }
        return match &ctx.exprs[field.expr.ext_offset()] {
            Expr::Literal(vt) => Some(vt.clone()),
            Expr::FunctionDef(func_idx) => Some(ValueType::Function(Some(*func_idx))),
            _ => None,
        };
    }
    // Final field not found — try the full dotted name as a class (e.g. "Constants.Foo.Bar")
    dotted_name.push('.');
    dotted_name.push_str(field_name);
    let class_idx = ctx.classes.get(&dotted_name)?;
    let table = &ctx.tables[class_idx.ext_offset()];
    if table.enum_kind.is_enum() {
        return Some(match table.enum_kind {
            EnumKind::String => ValueType::String(None),
            _ => ValueType::Number,
        });
    }
    Some(ValueType::Table(Some(*class_idx)))
}

/// Walk a callee chain (e.g. ["__addon_ns__", "Bar", "NewComponent"]) through
/// the built tables/functions to find the return type of the function at the end.
fn resolve_funcall_chain(
    chain: &[String],
    ctx: &GlobalLookupCtx,
) -> Option<ValueType> {
    let func_idx = resolve_funcall_function(chain, ctx)?;
    ctx.functions[func_idx.ext_offset()].return_annotations.first().cloned()
}

/// The function a callee chain (see [`resolve_funcall_chain`]) names.
fn resolve_funcall_function(
    chain: &[String],
    ctx: &GlobalLookupCtx,
) -> Option<FunctionIndex> {
    if chain.is_empty() { return None; }

    // Single-name chain: global function call like CreateFrame()
    if chain.len() == 1 {
        let sym_id = SymbolIdentifier::Name(chain[0].clone());
        let sym_idx = ctx.scope0_symbols.get(&sym_id)?;
        let sym = &ctx.symbols[sym_idx.ext_offset()];
        let vt = sym.versions.last()?.resolved_type.as_ref()?;
        if let ValueType::Function(Some(func_idx)) = vt {
            return Some(*func_idx);
        }
        return None;
    }

    // Multi-name chain: walk tables to find the function
    // Start from the root table
    let root = &chain[0];
    let mut current_table = if let Some(&idx) = ctx.non_class_tables.get(root).or_else(|| ctx.classes.get(root)) {
        idx
    } else {
        // Fallback: try as addon namespace field.  Handles the common pattern
        // `local API = ns.API; ... API:Method()` where the callee chain root is
        // a local alias for an addon namespace field.
        let addon_idx = ctx.non_class_tables.get(crate::annotations::ADDON_NS_NAME)?;
        let field = lookup_field_with_parents(ctx.tables, addon_idx.ext_offset(), root)?;
        table_idx_from_field(ctx.exprs, field)?
    };

    // Walk intermediate names (all but last) as table fields
    for name in &chain[1..chain.len()-1] {
        let local_idx = current_table.ext_offset();
        let field = lookup_field_with_parents(ctx.tables, local_idx, name)?;
        current_table = table_idx_from_field(ctx.exprs, field)?;
    }

    // Last name should be a function on the current table (or inherited from parents)
    let func_name = &chain[chain.len()-1];
    let local_idx = current_table.ext_offset();
    let field = lookup_field_with_parents(ctx.tables, local_idx, func_name)?;
    match ctx.exprs[field.expr.ext_offset()] {
        Expr::FunctionDef(func_idx) => Some(func_idx),
        _ => None,
    }
}

/// [`bind_call_return`] for a call of `callee` with the arguments `arg_refs`
/// names, each resolved by `name_type`. One resolving to an anonymous table binds
/// nothing: a field typed by it would alias that table, so a write through the
/// field would land on the argument.
fn bound_call_return(
    callee: &[String],
    arg_refs: &crate::annotations::CallArgRefs,
    ctx: &GlobalLookupCtx,
    name_type: impl Fn(&[String]) -> Option<ValueType>,
) -> Option<ValueType> {
    if arg_refs.is_empty() {
        return None;
    }
    let func_idx = resolve_funcall_function(callee, ctx)?;
    let anonymous = |t: &ValueType| matches!(t, ValueType::Table(Some(idx)) if ctx.tables[idx.ext_offset()].class_name.is_none());
    let arg_types: Vec<Option<ValueType>> = arg_refs.iter()
        .map(|names| names.as_deref().and_then(&name_type).filter(|vt| match vt {
            ValueType::Intersection(members) | ValueType::Union(members) => !members.iter().any(anonymous),
            other => !anonymous(other),
        }))
        .collect();
    bind_call_return(func_idx, &arg_types, ctx)
}

/// The return type of a call to `func_idx` with its generics bound from
/// `arg_types`, the types of its arguments in parameter order (the receiver first
/// for a method call), as the per-file engine binds them: a parameter typed by a
/// generic binds it, and the arguments past the positional parameters bind a
/// variadic one (`CreateFromMixins(M)`'s `& ...M` is `M`) — here only when all of
/// them are known, since an intersection missing one would lack its members.
/// `None` unless the return uses a generic and all it uses are bound, so a
/// partially bound return never stands in for the call.
fn bind_call_return(func_idx: FunctionIndex, arg_types: &[Option<ValueType>], ctx: &GlobalLookupCtx) -> Option<ValueType> {
    let func = &ctx.functions[func_idx.ext_offset()];
    let ret = func.return_annotations.first().filter(|ret| ret.contains_type_variable())?;
    let is_generic = |name: &str| func.generics.iter().any(|(n, _)| n == name);
    let mut subs: HashMap<&str, ValueType> = HashMap::default();
    for (i, &param) in func.args.iter().enumerate() {
        let Some(Some(arg)) = arg_types.get(i) else { continue };
        // A backtick parameter takes a class name, not a value of the class.
        if func.param_annotations.get(i).is_some_and(crate::annotations::annotation_contains_backtick) {
            continue;
        }
        let bound = match ctx.symbols[param.ext_offset()].versions.first().and_then(|v| v.resolved_type.as_ref()) {
            Some(ValueType::TypeVariable(name)) => Some((name, arg.clone())),
            // An optional parameter, `T?`.
            Some(ValueType::Union(members)) => members.iter().find_map(|m| match m {
                ValueType::TypeVariable(name) => Some((name, arg.strip_nil())),
                _ => None,
            }),
            _ => None,
        };
        if let Some((name, ty)) = bound.filter(|(name, _)| is_generic(name)) {
            subs.entry(name.as_str()).or_insert(ty);
        }
    }
    if func.is_vararg
        && let Some((variadic, _)) = func.generics.iter().find(|(n, _)| n.starts_with("..."))
        && let Some(mut rest) = arg_types.get(func.args.len()..).and_then(|rest| rest.iter().cloned().collect::<Option<Vec<_>>>())
        && !rest.is_empty()
    {
        let bound = if rest.len() == 1 { rest.remove(0) } else { ValueType::Intersection(rest) };
        subs.insert(variadic.as_str(), bound);
    }
    let bound = substitute_type_vars(ret, &subs);
    (!bound.contains_type_variable()).then_some(bound)
}

/// `vt` with each type variable `subs` binds replaced, nested intersections
/// flattened.
fn substitute_type_vars(vt: &ValueType, subs: &HashMap<&str, ValueType>) -> ValueType {
    match vt {
        ValueType::TypeVariable(name) => subs.get(name.as_str()).cloned().unwrap_or_else(|| vt.clone()),
        ValueType::Union(members) => {
            ValueType::make_union(members.iter().map(|m| substitute_type_vars(m, subs)).collect())
        }
        ValueType::Intersection(members) => {
            let mut flat: Vec<ValueType> = Vec::new();
            for m in members {
                let inner = match substitute_type_vars(m, subs) {
                    ValueType::Intersection(inner) => inner,
                    other => vec![other],
                };
                for t in inner {
                    if !flat.contains(&t) {
                        flat.push(t);
                    }
                }
            }
            if flat.len() == 1 { flat.remove(0) } else { ValueType::Intersection(flat) }
        }
        _ => vt.clone(),
    }
}

/// Build a [`ResolvedOverload`] from a duplicate method definition's `@param`/`@return`
/// annotations.  Used by both the stub-build and workspace-build dedup paths when a
/// second `function Foo:Bar()` definition is encountered for the same class method.
fn overload_from_duplicate_def(
    params: &[crate::annotations::ParamInfo],
    returns: &[AnnotationType],
    is_colon: bool,
    mut resolve: impl FnMut(&AnnotationType) -> Option<ValueType>,
) -> ResolvedOverload {
    let mut ovl_params: Vec<ResolvedOverloadParam> = Vec::new();
    if is_colon {
        ovl_params.push(ResolvedOverloadParam {
            name: "self".to_string(), typ: None, optional: false,
        });
    }
    let mut is_vararg = false;
    for p in params {
        if p.name == "..." { is_vararg = true; continue; }
        let vt = resolve(&p.typ);
        let vt = if p.optional { vt.map(|v| ValueType::union(v, ValueType::Nil)) } else { vt };
        ovl_params.push(ResolvedOverloadParam {
            name: p.name.clone(), typ: vt, optional: p.optional,
        });
    }
    // Build `returns` and `returns_raw` under ONE filter so they stay
    // index-aligned (the consumer reads both by the same ret_index): a
    // `to_vec` returns_raw would keep entries that `returns` dropped when
    // `resolve` returned None, desyncing the vectors.
    let (ovl_returns, ovl_returns_raw): (Vec<ValueType>, Vec<AnnotationType>) = returns.iter()
        .filter_map(|at| resolve(at).map(|vt| (vt, at.clone())))
        .unzip();
    ResolvedOverload {
        params: ovl_params, returns: ovl_returns,
        returns_raw: ovl_returns_raw,
        is_return_only: false, description: None,
        has_vararg_tail: false, is_vararg,
        returns_self_type_args: None,
    }
}

/// True when an unannotated duplicate method definition (`dup_params`)
/// disagrees on arity with the already-registered `existing` function — a
/// different count of non-self, non-vararg parameters, or a mismatch in
/// vararg-ness. This is the signature of a flavor-split function (`ns.A.B`
/// defined with different param counts in mutually-exclusive `Source_*` dirs,
/// all merged into one workspace). The duplicate carries no type info and is
/// dropped, so the caller records the function in `conflicting_arity_funcs`;
/// `call_arity` then skips arity checks for it rather than flagging the other
/// flavor's call sites against the one surviving definition.
///
/// Both sides exclude a leading `self` so the comparison is apples-to-apples.
/// The scanner only strips `self` from a *colon* method's param list
/// (`scan_globals.rs`), so a dot-defined method with an explicit `self`
/// (`function ns.Foo.Bar(self, x)`) keeps it in `dup_params` — strip it here
/// too (a no-op when self was already stripped or absent), else two identical
/// dot-with-self definitions would look like an arity conflict.
fn duplicate_def_arity_conflicts(
    existing: &Function,
    symbols: &LayeredVec<Symbol>,
    dup_params: &[crate::annotations::ParamInfo],
) -> bool {
    let existing_self = existing.args.first().copied().is_some_and(|s| {
        matches!(&symbols[s.ext_offset()].id, SymbolIdentifier::Name(n) if n == "self")
    });
    let existing_arity = existing.args.len() - existing_self as usize;
    let dup_self = dup_params.first().is_some_and(|p| p.name == "self");
    let dup_arity = dup_params.iter().filter(|p| p.name != "...").count() - dup_self as usize;
    let dup_vararg = dup_params.iter().any(|p| p.name == "...");
    dup_arity != existing_arity || dup_vararg != existing.is_vararg
}

/// True when a workspace method/function global carries explicit type
/// information — at least one non-empty parameter type or a concrete
/// (non-`any`/`nil`) return. A bare definition (`function X:M() end` with no
/// annotations) adds no type info, so it neither synthesizes an overload from a
/// duplicate nor overrides a colliding built-in stub field.
fn global_has_type_annotations(g: &crate::annotations::ExternalGlobal) -> bool {
    let has_typed_params = g.params.iter().any(|p| {
        !matches!(&p.typ, AnnotationType::Simple(s) if s.is_empty())
    });
    let has_typed_returns = g.returns.iter().any(|r| match r {
        AnnotationType::Simple(s) if s == "any" || s == "nil" => false,
        AnnotationType::VarArgs(inner) => !matches!(inner.as_ref(), AnnotationType::Simple(s) if s == "any" || s == "nil"),
        _ => true,
    });
    has_typed_params || has_typed_returns
}

struct BuildContext {
    // Core IR (becomes PreResolvedGlobals fields)
    scopes: LayeredVec<Scope>,
    symbols: LayeredVec<Symbol>,
    functions: LayeredVec<Function>,
    exprs: LayeredVec<Expr>,
    tables: LayeredVec<TableInfo>,
    classes: HashMap<String, TableIndex>,
    aliases: HashMap<String, ValueType>,
    alias_string_literals: HashMap<String, Vec<String>>,
    alias_fun_types: HashMap<String, AnnotationType>,
    parameterized_aliases: HashMap<String, (Vec<String>, AnnotationType)>,
    parameterized_alias_constraints: HashMap<String, Vec<Option<(String, AnnotationType)>>>,
    tuple_form_aliases: HashMap<String, AnnotationType>,
    scope0_symbols: HashMap<SymbolIdentifier, SymbolIndex>,

    // Location maps
    symbol_locations: SharedMap<SymbolIndex, ExternalLocation>,
    function_locations: SharedMap<FunctionIndex, ExternalLocation>,
    function_names: HashMap<FunctionIndex, String>,
    function_to_field: HashMap<FunctionIndex, (TableIndex, String)>,
    class_locations: HashMap<String, ExternalLocation>,
    alias_locations: HashMap<String, ExternalLocation>,
    field_locations: SharedMap<TableIndex, HashMap<String, ExternalLocation>>,

    // Intermediate build state (not in final PreResolvedGlobals)
    non_class_tables: HashMap<String, TableIndex>,
    /// The `---@type` of each non-class table global that has one (`---@type
    /// string[]` on `arg = {}`); see `annotated_table_global_type`.
    table_global_types: HashMap<String, ValueType>,
    table_source_locations: HashMap<String, ExternalLocation>,
    class_globals: HashSet<String>,
    sub_tables: HashMap<(String, String), TableIndex>,
    // `(table, field)` entries created from a global table constructor; a typed
    // write replaces one (see `BuildOnStubsContext::ctor_entries`).
    ctor_entries: HashSet<(TableIndex, String)>,
    // Fields only an existence-only write registered (`any`, `function & table`):
    // a call the build types replaces one.
    existence_fields: HashSet<(TableIndex, String)>,
    // Call-valued constructor entries populated as placeholders; see
    // `resolve_nested_ctor_calls`.
    nested_ctor_calls: Vec<NestedCtorCall>,
    // `(table, field)` call-assigned fields methods were defined or fields written
    // through; see `call_field_writes`.
    call_field_methods: HashSet<(TableIndex, String)>,
    /// The tables of the fields written on globals a call creates, by name
    /// (`PreResolvedGlobals::call_global_instances`).
    call_instances: HashMap<String, TableIndex>,
    // Methods defined by a `stubs/overrides/` file (see `propagate_override_overloads`).
    override_methods: HashSet<FunctionIndex>,

    // Result state
    addon_table_idx: Option<TableIndex>,
    setmetatable_func_idx: Option<FunctionIndex>,
    getmetatable_func_idx: Option<FunctionIndex>,
    string_values: HashMap<SymbolIndex, String>,
    number_values: HashMap<SymbolIndex, String>,
    number_literals: HashMap<ExprId, String>,
    string_literals: HashMap<ExprId, String>,
    framexml_names: HashSet<String>,
    constructor_method_names: HashSet<String>,
    declared_class_fields: HashMap<String, HashSet<String>>,

    // Lazy cross-file return resolution: workspace functions whose returns were
    // inferred from the body (coarse) and should be resolved precisely on demand.
    deferred_returns: HashSet<FunctionIndex>,
    deferred_params: HashSet<FunctionIndex>,
    addon_ns_methods: Vec<FunctionIndex>,
    // Functions with multiple cross-file definitions disagreeing on arity (e.g.
    // flavor-split namespaced functions). `call_arity` skips arity checks for these.
    conflicting_arity_funcs: HashSet<FunctionIndex>,
    // `@creates-global` side-effect globals: scope0 symbol → creating-call location.
    // Their type is harvested lazily from the call's resolved return type.
    deferred_call_globals: HashMap<SymbolIndex, crate::analysis::deferred::DeferredCallGlobal>,

}

impl BuildContext {
    fn new() -> Self {
        BuildContext {
            scopes: LayeredVec::new(),
            symbols: LayeredVec::new(),
            functions: LayeredVec::new(),
            exprs: LayeredVec::new(),
            tables: LayeredVec::new(),
            classes: HashMap::default(),
            aliases: HashMap::default(),
            alias_string_literals: HashMap::default(),
            alias_fun_types: HashMap::default(),
            parameterized_aliases: HashMap::default(),
            parameterized_alias_constraints: HashMap::default(),
            tuple_form_aliases: HashMap::default(),
            scope0_symbols: HashMap::default(),
            symbol_locations: SharedMap::default(),
            function_locations: SharedMap::default(),
            function_names: HashMap::default(),
            function_to_field: HashMap::default(),
            class_locations: HashMap::default(),
            alias_locations: HashMap::default(),
            field_locations: SharedMap::default(),
            non_class_tables: HashMap::default(),
            table_global_types: HashMap::default(),
            table_source_locations: HashMap::default(),
            class_globals: HashSet::default(),
            sub_tables: HashMap::default(),
            ctor_entries: HashSet::default(),
            existence_fields: HashSet::default(),
            nested_ctor_calls: Vec::new(),
            call_field_methods: HashSet::default(),
            call_instances: HashMap::default(),
            override_methods: HashSet::default(),
            addon_table_idx: None,
            setmetatable_func_idx: None,
            getmetatable_func_idx: None,
            string_values: HashMap::default(),
            number_values: HashMap::default(),
            number_literals: HashMap::default(),
            string_literals: HashMap::default(),
            framexml_names: HashSet::default(),
            constructor_method_names: HashSet::default(),
            declared_class_fields: HashMap::default(),
            deferred_returns: HashSet::default(),
            deferred_params: HashSet::default(),
            addon_ns_methods: Vec::new(),
            conflicting_arity_funcs: HashSet::default(),
            deferred_call_globals: HashMap::default(),
        }
    }

    fn register_global(&mut self, name: &str, resolved_type: Option<ValueType>) -> SymbolIndex {
        shared::register_global(&mut self.symbols, &mut self.scope0_symbols, name, resolved_type)
    }

    /// A declaration's `---@type`, with a structured type (`table<K,V>`, `T[]`,
    /// `{field: type}`, `fun(...)`) materialized (mirrors `BuildOnStubsContext`'s).
    fn resolve_write_annotation(&mut self, at: &AnnotationType) -> Option<ValueType> {
        PreResolvedGlobals::resolve_annotation_gen(at, &[], &mut self.fn_build_ctx())
    }

    /// The type of the table global `name` whose own table is `own`
    /// ([`shared::annotated_table_global_type`]); `None` without a resolved
    /// `---@type` (mirrors `BuildOnStubsContext`'s).
    fn annotated_table_global_type(&self, name: &str, own: TableIndex) -> Option<ValueType> {
        shared::annotated_table_global_type(self.table_global_types.get(name)?, own, &self.tables)
    }

    /// Bundle the IR arenas and class/alias registries into a [`FnBuildCtx`] for
    /// `build_function`/`materialize_fun_type`. The mutable arena borrows and the
    /// shared registry borrows are disjoint fields, so this is a single split borrow.
    fn fn_build_ctx(&mut self) -> FnBuildCtx<'_> {
        FnBuildCtx {
            scopes: &mut self.scopes,
            symbols: &mut self.symbols,
            functions: &mut self.functions,
            tables: &mut self.tables,
            exprs: &mut self.exprs,
            classes: &self.classes,
            aliases: &self.aliases,
            parameterized_aliases: &self.parameterized_aliases,
            instantiations: Default::default(),
        }
    }

    /// Bundle the arenas and build-state maps that `walk_deep_path` writes into.
    fn deep_path_ctx(&mut self) -> DeepPathCtx<'_> {
        DeepPathCtx {
            tables: &mut self.tables,
            exprs: &mut self.exprs,
            sub_tables: &mut self.sub_tables,
            field_locations: &mut self.field_locations,
            implicit_protected_prefix: false,
        }
    }

    /// Bundle the arenas and logs `merge_ctor_fields` writes into.
    fn ctor_fields_ctx(&mut self) -> CtorFieldsCtx<'_> {
        CtorFieldsCtx {
            tables: &mut self.tables,
            exprs: &mut self.exprs,
            number_literals: &mut self.number_literals,
            string_literals: &mut self.string_literals,
            field_locations: &mut self.field_locations,
            ctor_entries: &mut self.ctor_entries,
            nested_calls: &mut self.nested_ctor_calls,
            type_literals: true,
        }
    }

    fn global_lookup_ctx(&self) -> GlobalLookupCtx<'_> {
        GlobalLookupCtx {
            tables: &self.tables,
            exprs: &self.exprs,
            functions: &self.functions,
            non_class_tables: &self.non_class_tables,
            classes: &self.classes,
            scope0_symbols: &self.scope0_symbols,
            symbols: &self.symbols,
        }
    }

    /// The type of the call a field is assigned (`X.f = Call(args)`): the callee's
    /// return, its generics bound from `args`, else the class its first string
    /// argument or the field names.
    fn call_return_type(
        &self,
        callee_chain: &[String],
        first_string_arg: Option<&str>,
        arg_refs: &crate::annotations::CallArgRefs,
        field_name: &str,
    ) -> Option<ValueType> {
        self.call_type(callee_chain, arg_refs)
            // A string literal argument naming a known class (e.g.
            // `EnumType.New("BANKING_FRAME", ...)` creates class BANKING_FRAME).
            .or_else(|| first_string_arg.and_then(|name| self.classes.get(name)).map(|&idx| ValueType::Table(Some(idx))))
            .or_else(|| self.classes.get(field_name).map(|&idx| ValueType::Table(Some(idx))))
    }

    /// The type of a call of `callee` with the arguments `arg_refs` names: its
    /// return with its generics bound from them, else its declared return.
    fn call_type(&self, callee: &[String], arg_refs: &crate::annotations::CallArgRefs) -> Option<ValueType> {
        let ctx = self.global_lookup_ctx();
        bound_call_return(callee, arg_refs, &ctx, |names| self.name_ref_type(names))
            // Filter out TypeVariable — unresolved generics are not useful as field types
            .or_else(|| resolve_funcall_chain(callee, &ctx).filter(|vt| !vt.contains_type_variable()))
    }

    /// The type of the global or field path `names` (a call argument), or the
    /// class a lone name is — a `@class` local's, renamed by the scan.
    fn name_ref_type(&self, names: &[String]) -> Option<ValueType> {
        resolve_field_ref_chain(names, &self.global_lookup_ctx()).or_else(|| match names {
            [name] => self.classes.get(name).map(|&idx| ValueType::Table(Some(idx))),
            _ => None,
        })
    }

    /// Type the call-valued constructor entries logged during the build from the
    /// callee's return, now that every global is registered (see
    /// `BuildOnStubsContext::resolve_nested_ctor_calls`).
    fn resolve_nested_ctor_calls(&mut self) {
        for call in std::mem::take(&mut self.nested_ctor_calls) {
            if !call.is_pending(&self.tables) {
                continue;
            }
            let Some(vt) = self.call_type(&call.callee, &call.arg_refs) else { continue };
            call.resolve_to(vt, &mut self.tables, &mut self.exprs);
        }
    }

    fn settle_instance_tables(&mut self) {
        settle_instance_tables(&mut self.tables, &self.exprs, &self.declared_class_fields, &mut self.field_locations, 0);
    }

    fn drop_scanned_fields_typed_by_ancestors(&mut self, classes: &[ClassDecl]) {
        shared::drop_scanned_fields_typed_by_ancestors(
            classes, &self.classes, &mut self.tables, &self.declared_class_fields, None, &mut self.field_locations,
        );
    }

    fn shadows_instance_member(&self, table_idx: TableIndex, field: &str) -> bool {
        shadows_instance_member(&self.tables, &self.declared_class_fields, table_idx, field)
    }

    fn register_classes_and_aliases(&mut self, external_classes: &[ClassDecl], external_aliases: &[AliasDecl]) {
        shared::register_classes_and_aliases(
            external_classes, external_aliases,
            &mut shared::ClassAliasRegistry {
                classes: &mut self.classes,
                scopes: &mut self.scopes,
                symbols: &mut self.symbols,
                functions: &mut self.functions,
                tables: &mut self.tables,
                exprs: &mut self.exprs,
                aliases: &mut self.aliases,
                alias_string_literals: &mut self.alias_string_literals,
                alias_fun_types: &mut self.alias_fun_types,
                parameterized_aliases: &mut self.parameterized_aliases,
                parameterized_alias_constraints: &mut self.parameterized_alias_constraints,
                tuple_form_aliases: &mut self.tuple_form_aliases,
                alias_locations: &mut self.alias_locations,
            },
            false,
            false,
        );
        // The cold path additionally records per-class source locations and
        // constructor method names. The warm path derives both from stubs_base
        // (extended with workspace classes) in finish().
        for class in external_classes {
            for cname in &class.constructor_methods {
                self.constructor_method_names.insert(cname.clone());
            }
            if let Some((start, end)) = class.def_range
                && let Some(ref path) = class.def_path {
                    self.class_locations.insert(class.name.clone(), ExternalLocation {
                        path: path.clone(),
                        start,
                        end, ..Default::default()
                    });
                }
        }
    }

    fn populate_class_fields(&mut self, external_classes: &[ClassDecl]) {
        shared::populate_class_fields(
            external_classes,
            &mut FnBuildCtx {
                scopes: &mut self.scopes,
                symbols: &mut self.symbols,
                functions: &mut self.functions,
                tables: &mut self.tables,
                exprs: &mut self.exprs,
                classes: &self.classes,
                aliases: &self.aliases,
                parameterized_aliases: &self.parameterized_aliases,
                instantiations: Default::default(),
            },
            &mut self.declared_class_fields,
            &mut self.field_locations,
            &mut self.string_literals,
            &mut self.number_literals,
        );
    }

    fn build_methods_and_table_fields(&mut self, globals: &[crate::annotations::ExternalGlobal], external_classes: &[ClassDecl], class_field_paths: &mut ClassFieldPaths) {
        use crate::annotations::{ExternalGlobalKind, FieldValueKind};

        // A `---@type` on any write of a global types the table its other writes
        // build (`X = nil ---@type T`, `X = X or {}` in a handler).
        for (name, at) in shared::variable_type_annotations(globals) {
            if !self.table_global_types.contains_key(name)
                && let Some(vt) = self.resolve_write_annotation(at)
            {
                self.table_global_types.insert(name.to_string(), vt);
            }
        }
        // Create non-class tables in shared data (e.g. math, string, table)
        // Track class names that have a global `= {}` assignment (e.g. UIParent)
        for g in globals {
            if let ExternalGlobalKind::Table = &g.kind {
                if self.classes.contains_key(&g.name) {
                    self.class_globals.insert(g.name.clone());
                    if let Some(path) = &g.source_path {
                        self.table_source_locations.entry(g.name.clone()).or_insert_with(|| ExternalLocation {
                            path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                        });
                    }
                } else if let Some(class_idx) = shared::table_global_class_alias(g, &self.classes, true) {
                    // Global variable name differs from its class name
                    // (e.g. `---@class tablelib\ntable = {}`). Alias the
                    // global name into self.classes so the global symbol
                    // points to the class table (which holds the methods).
                    self.classes.insert(g.name.clone(), class_idx);
                    self.class_globals.insert(g.name.clone());
                    if let Some(path) = &g.source_path {
                        self.table_source_locations.entry(g.name.clone()).or_insert_with(|| ExternalLocation {
                            path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                        });
                    }
                } else if !self.non_class_tables.contains_key(&g.name) {
                    let table_idx = TableIndex(EXT_BASE + self.tables.len());
                    self.tables.push(TableInfo::default());
                    self.non_class_tables.insert(g.name.clone(), table_idx);
                    if !g.declares_class && let Some(at) = g.returns.first()
                        && !self.table_global_types.contains_key(&g.name)
                        && let Some(vt) = self.resolve_write_annotation(at)
                    {
                        self.table_global_types.insert(g.name.clone(), vt);
                    }
                    if let Some(path) = &g.source_path {
                        self.table_source_locations.entry(g.name.clone()).or_insert_with(|| ExternalLocation {
                            path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                        });
                    }
                }
            }
            // Variable assigned from a function call that matches a known class name
            // (e.g. `BaseFrame = DefineClass("BaseFrame", Container)`) — treat as a
            // class global so the class registration path sets the correct Table type
            // instead of Variable with resolved_type None.
            if let ExternalGlobalKind::Variable(FieldValueKind::FunctionCall { .. }) = &g.kind
                && self.classes.contains_key(&g.name)
                && !shared::declares_other_class(g) {
                self.class_globals.insert(g.name.clone());
                if let Some(path) = &g.source_path {
                    self.table_source_locations.entry(g.name.clone()).or_insert_with(|| ExternalLocation {
                        path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                    });
                }
            }
        }

        // Invariant: a name must not appear in both classes and non_class_tables.
        // The Method handler relies on this to decide whether to use deep paths.
        debug_assert!(
            self.non_class_tables.keys().all(|n| !self.classes.contains_key(n)),
            "name in both classes and non_class_tables"
        );

        // Create shared addon namespace table if any files contribute to it
        self.addon_table_idx = if globals.iter().any(|g| g.name == crate::annotations::ADDON_NS_NAME) {
            let table_idx = TableIndex(EXT_BASE + self.tables.len());
            self.tables.push(TableInfo::default());
            self.non_class_tables.insert(crate::annotations::ADDON_NS_NAME.to_string(), table_idx);
            Some(table_idx)
        } else {
            None
        };

        // Auto-create tables for method/field targets that aren't already known
        // (e.g. classes created via @defclass in user code that have methods scanned by workspace)
        for g in globals {
            let target_name = match &g.kind {
                ExternalGlobalKind::Method(_, _, _) | ExternalGlobalKind::TableField(_, _, _) => &g.name,
                _ => continue,
            };
            if self.classes.contains_key(target_name) || self.non_class_tables.contains_key(target_name) {
                continue;
            }
            let table_idx = TableIndex(EXT_BASE + self.tables.len());
            self.tables.push(TableInfo {
                class_name: Some(target_name.clone()),
                ..Default::default()
            });
            self.classes.insert(target_name.clone(), table_idx);
        }

        // Re-check variable globals against the now-populated class map.
        // The first pass (above) only catches names that were already in self.classes
        // from @class declarations. This second pass catches names whose class tables
        // were auto-created from method/field definitions (e.g. `EventRegistry =
        // CreateFromMixins(...)` followed by `function EventRegistry:Method()`).
        for g in globals {
            if let ExternalGlobalKind::Variable(_) = &g.kind
                && self.classes.contains_key(&g.name)
                && !self.class_globals.contains(&g.name)
                && !shared::declares_other_class(g)
            {
                self.class_globals.insert(g.name.clone());
                if let Some(path) = &g.source_path {
                    self.table_source_locations.entry(g.name.clone()).or_insert_with(|| ExternalLocation {
                        path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                    });
                }
            }
        }

        // Open the class constructor entries deep writes and method definitions walk
        // into (see `ClassFieldPaths`).
        for (sub_idx, ctors) in class_field_paths.open_walked_ctor_tables(&self.classes, &mut self.tables, &mut self.exprs) {
            for entries in ctors {
                merge_table_fields(sub_idx, entries, &mut self.tables, &mut self.exprs, &mut self.number_literals, &mut self.string_literals, &mut self.ctor_entries, &mut self.nested_ctor_calls, true);
            }
        }

        // Build method function entries. Handles all depths uniformly:
        //   - Empty path: method on root table (e.g. `Class:Method`, `ns:Init`).
        //   - Non-empty path, name=ADDON_NS_NAME: walk sub-table chain (auto-creating
        //     intermediates) and place method on the leaf sub-table.
        //   - Non-empty path, class root: a path through a field of the class
        //     (`ClassFieldPaths::enter_field_path`) or a call-assigned one
        //     (`call_field_writes`) is walked the same way; otherwise the segments
        //     are accessor names on the root class, used only for visibility lookup,
        //     and the method lands on the root.
        // Done BEFORE inheritance so methods are inherited by child classes.
        let call_fields = call_field_writes(globals);
        let ctor_functions = ctor_function_fields(external_classes);
        let mut seen_methods: HashSet<(String, String)> = HashSet::default();
        let mut exported_functions: HashMap<(PathBuf, u32, u32), FunctionIndex> = HashMap::default();
        for g in globals {
            if let ExternalGlobalKind::Method(path, method_name, is_colon) = &g.kind {
                let is_addon_ns = g.name == crate::annotations::ADDON_NS_NAME;
                let is_non_class_table = self.non_class_tables.contains_key(&g.name);
                let through_call = path.first().is_some_and(|first| call_fields.contains(&(g.name.as_str(), first.as_str())));
                let class_field_root = self.classes.get(&g.name).copied().and_then(|class_idx| {
                    class_field_paths.enter_field_path(class_idx, &g.name, path, &mut self.deep_path_ctx())
                        .or(through_call.then_some(class_idx))
                });
                let use_deep_path = !path.is_empty() && (is_addon_ns || is_non_class_table || class_field_root.is_some());
                // A constructor's entry, or a method of an exported local table, is never an
                // `@accessor` method of the root.
                if (g.ctor_method || g.export_method) && !path.is_empty() && !use_deep_path { continue; }
                let target_idx = if use_deep_path {
                    let Some(&root_idx) = self.non_class_tables.get(&g.name).or(class_field_root.as_ref()) else { continue };
                    let Some((leaf_idx, _)) = walk_deep_path(
                        root_idx, &g.name, path,
                        &mut self.deep_path_ctx(), g,
                    ) else { continue };
                    if through_call {
                        self.call_field_methods.insert((root_idx, path[0].clone()));
                    }
                    leaf_idx
                } else {
                    let target_table = self.classes.get(&g.name).or_else(|| self.non_class_tables.get(&g.name));
                    let Some(&idx) = target_table else { continue };
                    idx
                };
                // Dedupe by (target table name, method name). For addon sub-tables we
                // key on the dotted path to avoid collisions between same-named methods
                // on different sub-tables (e.g. ns.A:Foo vs ns.B:Foo).
                let dedupe_key = if use_deep_path {
                    (format!("{}.{}", g.name, path.join(".")), method_name.clone())
                } else {
                    (g.name.clone(), method_name.clone())
                };
                if !seen_methods.insert(dedupe_key) && !g.is_override {
                    // Duplicate method definition — synthesize an overload from
                    // the duplicate so both signatures participate in resolution.
                    // Skip unannotated duplicates: they carry no additional type
                    // info and would just produce a spurious `-> any`/`-> nil` overload
                    // (common when FrameXML source stubs overlap Ketho stubs).
                    // Params auto-extracted from the function signature have empty
                    // type strings; body-derived returns are "any" or "nil".
                    let has_typed_params = g.params.iter().any(|p| {
                        !matches!(&p.typ, AnnotationType::Simple(s) if s.is_empty())
                    });
                    let has_typed_returns = g.returns.iter().any(|r| match r {
                        AnnotationType::Simple(s) if s == "any" || s == "nil" => false,
                        AnnotationType::VarArgs(inner) => !matches!(inner.as_ref(), AnnotationType::Simple(s) if s == "any" || s == "nil"),
                        _ => true,
                    });
                    let local_idx = target_idx.ext_offset();
                    let existing_func_idx = self.tables[local_idx].fields.get(method_name)
                        .and_then(|field| {
                            if let Expr::FunctionDef(fi) = self.exprs[field.expr.ext_offset()] { Some(fi) } else { None }
                        });
                    if !has_typed_params && !has_typed_returns {
                        // Unannotated duplicate — dropped (no extra type info). Before
                        // dropping it, record an arity disagreement so `call_arity`
                        // doesn't flag the other flavor's call sites against the one
                        // surviving definition (see `conflicting_arity_funcs`).
                        if let Some(existing_func_idx) = existing_func_idx {
                            let existing_local = existing_func_idx.ext_offset();
                            if duplicate_def_arity_conflicts(
                                &self.functions[existing_local], &self.symbols, &g.params,
                            ) {
                                self.conflicting_arity_funcs.insert(existing_func_idx);
                            }
                        }
                        continue;
                    }
                    if let Some(existing_func_idx) = existing_func_idx {
                        let ovl = overload_from_duplicate_def(
                            &g.params, &g.returns, *is_colon,
                            |at| self.resolve_write_annotation(at),
                        );
                        self.functions[existing_func_idx.ext_offset()].overloads.push(ovl);
                    }
                    continue;
                }

                let target_local = target_idx.ext_offset();
                let target_class_name = self.tables[target_local].class_name.clone();
                let target_class_type_params = self.tables[target_local].class_type_params.clone();
                // A method of a local table exported to several fields is one function
                // on each of their tables: built once, so a reference to any of them
                // is a reference to it (`unused-function`).
                let shared_key = g.source_path.as_ref()
                    .filter(|_| g.export_method)
                    .map(|path| (path.clone(), g.def_start, g.def_end));
                let func_idx = match shared_key.as_ref().and_then(|key| exported_functions.get(key)) {
                    Some(&func_idx) => func_idx,
                    None => {
                        let func_idx = PreResolvedGlobals::build_function(
                            FnMeta::from_global(
                                g, *is_colon, target_class_name.as_deref(), &target_class_type_params, DefNode::DUMMY,
                            ),
                            &mut self.fn_build_ctx(),
                        );
                        if let Some(source_path) = &g.source_path {
                            self.function_locations.insert(func_idx, ExternalLocation {
                                path: source_path.clone(), start: g.def_start, end: g.def_end,
                                name_start: g.name_start, name_end: g.name_end, ..Default::default()
                            });
                            shared::register_deferred_sig(g, func_idx, &mut self.deferred_returns, &mut self.deferred_params);
                            // The stub blob's methods keep an untyped `self`
                            // (`shared::type_method_receiver` is the workspace build's).
                            // Record display name for unused-function diagnostics.
                            if let Some(display_name) = g.method_display_name() {
                                self.function_names.insert(func_idx, display_name);
                            }
                            self.function_to_field.insert(func_idx, (target_idx, method_name.clone()));
                        }
                        if let Some(key) = shared_key {
                            exported_functions.insert(key, func_idx);
                        }
                        func_idx
                    }
                };
                let expr_id = ExprId(EXT_BASE + self.exprs.len());
                self.exprs.push(Expr::FunctionDef(func_idx));

                let local_idx = target_local;
                // Accessor visibility (non-addon-ns, non-empty path): look up each
                // segment in the class's (and ancestor classes') accessors map.
                let accessor_vis = if !path.is_empty() && !is_addon_ns {
                    let mut vis = None;
                    for iname in path {
                        if let Some(&v) = self.tables[local_idx].accessors.get(iname.as_str()) {
                            vis = Some(v);
                            break;
                        }
                    }
                    if vis.is_none()
                        && let Some(ref class_name) = self.tables[local_idx].class_name
                            && let Some(parent_names) = external_classes.iter()
                                .find(|c| c.name == *class_name)
                                .map(|c| &c.parents) {
                                for pname in parent_names {
                                    if let Some(&pidx) = self.classes.get(pname.as_str()) {
                                        let plocal = pidx.ext_offset();
                                        for iname in path {
                                            if let Some(&v) = self.tables[plocal].accessors.get(iname.as_str()) {
                                                vis = Some(v);
                                                break;
                                            }
                                        }
                                        if vis.is_some() { break; }
                                    }
                                }
                            }
                    vis
                } else { None };
                let visibility = accessor_vis.unwrap_or(g.visibility);
                let field_info = FieldInfo {
                    expr: expr_id,
                    visibility,
                    annotation: None,
                    annotation_text: None,
                    annotation_type_raw: None,
                    lateinit: false,
                    def_range: None,
                    extra_exprs: Vec::new(),
                    flavor_guard: 0,
                    description: None,
                    from_scan: false,
                };
                if g.is_override {
                    self.tables[local_idx].fields.insert(method_name.clone(), field_info);
                    self.override_methods.insert(func_idx);
                } else if method_replaces_placeholder(&self.tables, &self.exprs, &ctor_functions, target_idx, method_name, g.ctor_method) {
                    self.tables[local_idx].fields.insert(method_name.clone(), field_info);
                } else {
                    self.tables[local_idx].fields.entry(method_name.clone()).or_insert(field_info);
                }
                let target_idx = TableIndex(EXT_BASE + local_idx);
                record_field_location(&mut self.field_locations, target_idx, method_name, g);
                if g.constructor {
                    self.functions[func_idx.ext_offset()].constructor = true;
                    self.tables[local_idx].constructors.insert(method_name.clone());
                }
            }
        }

        // Materialize each global table's constructor entries (`X = { a = 1 }`).
        for g in globals {
            if !matches!(g.kind, ExternalGlobalKind::Table) || g.ctor_fields.is_empty() { continue; }
            let Some(&table_idx) = self.non_class_tables.get(&g.name) else { continue };
            merge_ctor_fields(g, table_idx, self.ctor_fields_ctx());
        }

        // Build table field entries (non-function fields like ns.version = 1, ns.A.B.x = "deep", etc).
        // Handles all depths uniformly via walk_deep_path (empty path is a no-op).
        // Two passes: typed first (sub-table creation), then Unknown (reuse of sub-tables).
        // The tables written below: a later write of the same field leaves the first.
        let mut written_tables: HashSet<TableIndex> = HashSet::default();
        for g in globals {
            if let ExternalGlobalKind::TableField(path, field_name, value_kind) = &g.kind {
                if matches!(value_kind, FieldValueKind::Unknown) && g.returns.is_empty() { continue; }
                if class_field_paths.skips(&self.class_globals, g, path) { continue; }
                let Some(&root_idx) = self.non_class_tables.get(&g.name).or_else(|| self.classes.get(&g.name)) else { continue };
                let Some((leaf_idx, leaf_parent_name)) = walk_deep_path(
                    root_idx, &g.name, path,
                    &mut self.deep_path_ctx(), g,
                ) else { continue };
                let local_idx = leaf_idx.ext_offset();
                let ctor_entry = (leaf_idx, field_name.clone());
                let is_ctor_entry = self.ctor_entries.contains(&ctor_entry);
                // A table's shape written over the untyped table the field already holds
                // (walked into by its methods or a deeper write) fills that table, which
                // keeps what was defined on it, as `merge_walked_fields` does in the
                // workspace build.
                if let FieldValueKind::Table(sub_fields) = value_kind
                    && g.returns.is_empty()
                    && !is_ctor_entry
                    && let Some(existing_fi) = self.tables[local_idx].fields.get(field_name)
                    && existing_fi.annotation.is_none()
                    && existing_fi.expr.is_external()
                    && let Expr::Literal(ValueType::Table(Some(sub_idx))) = self.exprs[existing_fi.expr.ext_offset()]
                    && self.tables[sub_idx.ext_offset()].class_name.is_none()
                    && !written_tables.contains(&sub_idx)
                {
                    merge_table_fields(sub_idx, sub_fields, &mut self.tables, &mut self.exprs, &mut self.number_literals, &mut self.string_literals, &mut HashSet::default(), &mut self.nested_ctor_calls, true);
                    written_tables.insert(sub_idx);
                    record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
                    continue;
                }
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS)
                // so that globals with better type info can upgrade them.
                if let Some(existing_fi) = self.tables[local_idx].fields.get(field_name)
                    .filter(|fi| !is_ctor_entry && !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))
                        && !shared::shape_yields_to_class(fi.annotation.as_ref(), &g.returns, &self.classes, &self.tables)) {
                        // Field already has a typed annotation (from @field), but the
                        // constructor may carry a literal value — copy it so hover can
                        // show enum values like `= 0` or `= "value"`.
                        match value_kind {
                            FieldValueKind::Number(Some(val)) => {
                                self.number_literals.insert(existing_fi.expr, val.clone());
                            }
                            FieldValueKind::String(Some(val)) => {
                                self.string_literals.insert(existing_fi.expr, val.clone());
                            }
                            _ => {}
                        }
                        if shared::takes_declared_type_text(existing_fi, g)
                            && let Some(fi) = self.tables[local_idx].fields.get_mut(field_name)
                        {
                            fi.annotation_text = shared::declared_type_text(g);
                        }
                        continue;
                    }
                let value_type = if !g.returns.is_empty() {
                    self.resolve_write_annotation(&g.returns[0])
                } else {
                    match value_kind {
                        FieldValueKind::String(_) => Some(ValueType::String(None)),
                        FieldValueKind::Number(_) => Some(ValueType::Number),
                        FieldValueKind::Boolean => Some(ValueType::Boolean(None)),
                        FieldValueKind::Nil => Some(ValueType::Nil),
                        FieldValueKind::Table(sub_fields) => {
                            let sub_idx = TableIndex(EXT_BASE + self.tables.len());
                            self.tables.push(TableInfo::default());
                            let sub_local = sub_idx.ext_offset();
                            populate_table_fields(sub_local, sub_fields, &mut self.tables, &mut self.exprs, &mut self.number_literals, &mut self.string_literals, &mut self.nested_ctor_calls, true);
                            self.sub_tables.insert((leaf_parent_name.clone(), field_name.clone()), sub_idx);
                            written_tables.insert(sub_idx);
                            Some(ValueType::Table(Some(sub_idx)))
                        }
                        FieldValueKind::Function => Some(ValueType::Function(None)),
                        FieldValueKind::FunctionCall { .. } => None, // deferred below
                        FieldValueKind::FieldRef(_) => None, // deferred below
                        // Both handled in the second pass (gated out above when returns is empty).
                        FieldValueKind::Unknown => unreachable!(),
                    }
                };
                if let Some(vt) = value_type {
                    let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                    self.exprs.push(Expr::Literal(vt.clone()));
                    if let FieldValueKind::Number(Some(val)) = value_kind {
                        self.number_literals.insert(expr_idx, val.clone());
                    }
                    let annotation = if !g.returns.is_empty() { Some(vt) } else { None };
                    let mut field = shared::scan_literal_field(expr_idx, field_name, annotation, g.flavor_guard, false, g.visibility);
                    field.annotation_text = shared::declared_type_text(g);
                    self.tables[local_idx].fields.insert(field_name.clone(), field);
                    self.ctor_entries.remove(&ctor_entry);
                    record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
                }
            }
        }
        // Second pass: resolve Unknown fields now that all sub-tables exist
        for g in globals {
            if let ExternalGlobalKind::TableField(path, field_name, value_kind) = &g.kind {
                if !matches!(value_kind, FieldValueKind::Unknown) || !g.returns.is_empty() { continue; }
                if class_field_paths.skips(&self.class_globals, g, path) { continue; }
                let Some(&root_idx) = self.non_class_tables.get(&g.name).or_else(|| self.classes.get(&g.name)) else { continue };
                let Some((leaf_idx, _leaf_parent_name)) = walk_deep_path(
                    root_idx, &g.name, path,
                    &mut self.deep_path_ctx(), g,
                ) else { continue };
                let local_idx = leaf_idx.ext_offset();
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS)
                if self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))) { continue; }
                let value_type = if let Some(&idx) = self.classes.get(field_name) {
                    ValueType::Table(Some(idx))
                } else if let Some(&sub_idx) = self.sub_tables.get(&(crate::annotations::ADDON_NS_NAME.to_string(), field_name.clone())) {
                    // Reuse addon sub-table (e.g. LibTSMApp.Locale shares ns.Locale's sub-table)
                    ValueType::Table(Some(sub_idx))
                } else {
                    // Register existence-only as `any` (the honest "unknown") so the
                    // field is at least visible without asserting a shape. NOT a bare
                    // `table`: that concrete type leaks into reads — a non-table value
                    // (a number from a chained call, a string) passed to a typed
                    // parameter then false-positives as `type-mismatch` (`got table`),
                    // and calling the field false-positives as `cannot-call`. The skip
                    // guard above already lets a concretely-typed definition win, so
                    // this placeholder only fires when no better type exists.
                    ValueType::Any
                };
                if !matches!(value_type, ValueType::Table(Some(_))) {
                    self.existence_fields.insert((leaf_idx, field_name.clone()));
                }
                let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                self.exprs.push(Expr::Literal(value_type.clone()));
                self.tables[local_idx].fields.insert(field_name.clone(),
                    shared::scan_literal_field(expr_idx, field_name, None, g.flavor_guard, false, g.visibility));
                record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
            }
        }
        // Fields written through another file's table global (`ForeignField`): their
        // existence, `any` until what their files write types them.
        let call_globals = shared::call_global_names(globals);
        for g in globals {
            let ExternalGlobalKind::ForeignField(path, field_name) = &g.kind else { continue };
            // A field of a global holding a workspace class is the class's.
            let class = shared::foreign_class_table(&self.class_globals, &self.classes, &self.tables, &g.name)
                .filter(|_| path.is_empty());
            // A global a call creates holds what files write on it on a table of its own.
            if class.is_none() && call_globals.contains(g.name.as_str()) && self.slot_tables().slot_table(&g.name, &[]).is_none() {
                shared::call_instance_table(&mut self.call_instances, &mut self.tables, &g.name);
            }
            let Some(leaf_idx) = class.or_else(|| self.slot_tables().slot_table(&g.name, path)).or_else(|| {
                let root = self.slot_tables().slot_table(&g.name, &[])?;
                shared::materialize_slot_path(&mut self.tables, &mut self.exprs, &mut self.existence_fields, &mut self.sub_tables, root, &g.name, path)
            }) else { continue };
            if shared::add_existence_field(&mut self.tables, &mut self.exprs, leaf_idx, field_name, g, false) {
                self.existence_fields.insert((leaf_idx, field_name.clone()));
            }
            record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
        }
    }

    /// The registry of the tables slots live on (`shared::SlotTables`).
    fn slot_tables(&self) -> shared::SlotTables<'_> {
        shared::SlotTables {
            tables: &self.tables,
            exprs: &self.exprs,
            symbols: &self.symbols,
            non_class_tables: &self.non_class_tables,
            stub_globals: None,
            sub_tables: &self.sub_tables,
            ctor_entries: &self.ctor_entries,
            call_field_methods: &self.call_field_methods,
            addon_table_idx: self.addon_table_idx,
            scope0_symbols: &self.scope0_symbols,
            stub_symbols_end: 0,
            stub_exprs_end: 0,
            workspace_classes: None,
            classes: None,
            declared_classes: None,
            deferred_call_globals: &self.deferred_call_globals,
            call_instances: &self.call_instances,
        }
    }

    fn resolve_inheritance(&mut self, external_classes: &[ClassDecl]) {
        shared::resolve_inheritance(
            external_classes, &mut self.fn_build_ctx(),
        );
    }

    /// Extend each override method's `@overload`s to the vendor's redeclarations
    /// of it on descendant classes. Ketho redeclares `SetScript`/`HookScript` on
    /// every widget type just to narrow the script-name alias, which would hide
    /// the typed handler overloads `overrides/SetScript.lua` puts on `Frame` from
    /// `Button`, `EditBox`, …. A redeclaration has the same parameter list and
    /// keeps its own base signature (and with it the narrowed alias).
    fn propagate_override_overloads(&mut self) {
        if self.override_methods.is_empty() { return; }
        let method_func = |table: TableIndex, name: &str| -> Option<FunctionIndex> {
            let field = self.tables.get(table.ext_offset())?.fields.get(name)?;
            match self.exprs.get(field.expr.ext_offset())? {
                Expr::FunctionDef(f) => Some(*f),
                _ => None,
            }
        };
        let same_params = |a: FunctionIndex, b: FunctionIndex| {
            let (a, b) = (&self.functions[a.ext_offset()], &self.functions[b.ext_offset()]);
            a.is_vararg == b.is_vararg
                && a.args.len() == b.args.len()
                && a.args.iter().zip(&b.args)
                    .all(|(x, y)| self.symbols[x.ext_offset()].id == self.symbols[y.ext_offset()].id)
        };
        let mut additions: Vec<(FunctionIndex, FunctionIndex)> = Vec::new();
        for (&func_idx, (owner, method_name)) in &self.function_to_field {
            if self.override_methods.contains(&func_idx) || method_func(*owner, method_name) != Some(func_idx) {
                continue;
            }
            // Nearest override up the chain, walking past other vendor copies
            // (`DressUpModel` → `Model` → `Frame`); a different method stops it.
            for &ancestor in &self.tables[owner.ext_offset()].parent_classes {
                let Some(ancestor_func) = method_func(ancestor, method_name) else { continue };
                if ancestor_func == func_idx { continue; }
                if !same_params(ancestor_func, func_idx) { break; }
                if self.override_methods.contains(&ancestor_func) {
                    additions.push((func_idx, ancestor_func));
                    break;
                }
            }
        }
        for (func_idx, override_idx) in additions {
            let inherited: Vec<ResolvedOverload> = self.functions[override_idx.ext_offset()].overloads.iter()
                .filter(|o| !o.is_return_only)
                .cloned()
                .collect();
            let overloads = &mut self.functions[func_idx.ext_offset()].overloads;
            for o in inherited {
                if !overloads.contains(&o) { overloads.push(o); }
            }
        }
    }

    fn build_global_entries(&mut self, globals: &[crate::annotations::ExternalGlobal], class_field_paths: &ClassFieldPaths) {
        use crate::annotations::{ExternalGlobalKind, FieldValueKind};

        // Build global function entries
        let mut seen_functions: HashSet<&str> = HashSet::default();
        for g in globals {
            if let ExternalGlobalKind::Function = &g.kind {
                if !seen_functions.insert(&g.name) && !g.is_override { continue; }
                let func_idx = PreResolvedGlobals::build_function(
                    FnMeta::from_global(g, false, None, &[], DefNode::DUMMY),
                    &mut self.fn_build_ctx(),
                );
                if let Some(path) = &g.source_path {
                    let loc = ExternalLocation {
                        path: path.clone(), start: g.def_start, end: g.def_end,
                        name_start: g.name_start, name_end: g.name_end, ..Default::default()
                    };
                    self.function_locations.insert(func_idx, loc.clone());
                    self.symbol_locations.insert(SymbolIndex(EXT_BASE + self.symbols.len()), loc);
                    shared::register_deferred_sig(g, func_idx, &mut self.deferred_returns, &mut self.deferred_params);
                }
                self.exprs.push(Expr::FunctionDef(func_idx));

                if g.name == "setmetatable" {
                    self.setmetatable_func_idx = Some(func_idx);
                } else if g.name == "getmetatable" {
                    self.getmetatable_func_idx = Some(func_idx);
                }
                let sym_idx = self.register_global(&g.name, Some(ValueType::Function(Some(func_idx))));
                if g.flavors != 0 {
                    self.symbols[sym_idx.ext_offset()].flavors = g.flavors;
                }
                if is_framexml_path(&g.source_path) { self.framexml_names.insert(g.name.clone()); }
            }
        }

        // Register simple global variables (e.g. WOW_PROJECT_ID = 0)
        for g in globals {
            if let ExternalGlobalKind::Variable(vk) = &g.kind {
                // If already registered, backfill string/number literal values
                // from a duplicate entry when the previous one didn't have them.
                // This handles the case where two stub files emit the same
                // global (e.g. `= nil` in one, `= 0` in the other) and the
                // first-registered one lost the literal value.
                if let Some(&existing_sym) = self.scope0_symbols.get(&SymbolIdentifier::Name(g.name.clone())) {
                    if let Some(ref nv) = g.number_value {
                        self.number_values.entry(existing_sym).or_insert_with(|| nv.clone());
                    }
                    if let Some(ref sv) = g.string_value {
                        self.string_values.entry(existing_sym).or_insert_with(|| sv.clone());
                    }
                    continue;
                }
                // Skip variable stubs when a @class with the same name has a
                // global `= {}` assignment (e.g. MailFrame = nil in GlobalVariables
                // vs @class MailFrame : Frame in FrameXML stubs).
                if self.class_globals.contains(&g.name) { continue; }
                // Use @type annotation if present (e.g. `---@type Button\nCraftCreateButton = nil`),
                // otherwise fall back to literal value kind.
                let resolved_type = if let Some(at) = g.returns.first() {
                    self.resolve_write_annotation(at)
                } else {
                    match vk {
                        FieldValueKind::Number(_) => Some(ValueType::Number),
                        FieldValueKind::String(_) => Some(ValueType::String(None)),
                        FieldValueKind::Boolean => Some(ValueType::Boolean(None)),
                        FieldValueKind::Nil => Some(ValueType::Nil),
                        _ => None,
                    }
                };
                let sym_idx = self.register_global(&g.name, resolved_type);
                if g.deferred_call_type
                    && let Some(path) = &g.source_path
                {
                    self.deferred_call_globals.insert(sym_idx, crate::analysis::deferred::DeferredCallGlobal {
                        path: path.clone(), call_offset: g.def_start, global: g.name.clone(), created: true, assigned: false, rewritten: false, local: None,
                    });
                }
                if g.flavor_guard != 0 {
                    self.symbols[sym_idx.ext_offset()].flavor_guard = g.flavor_guard;
                }
                if g.flavors != 0 {
                    self.symbols[sym_idx.ext_offset()].flavors = g.flavors;
                }
                if let Some(ref sv) = g.string_value {
                    self.string_values.insert(sym_idx, sv.clone());
                }
                if let Some(ref nv) = g.number_value {
                    self.number_values.insert(sym_idx, nv.clone());
                }
                if is_framexml_path(&g.source_path) { self.framexml_names.insert(g.name.clone()); }
                if let Some(path) = &g.source_path {
                    self.symbol_locations.insert(sym_idx, ExternalLocation {
                        path: path.clone(), start: g.def_start, end: g.def_end,
                        name_start: g.name_start, name_end: g.name_end, ..Default::default()
                    });
                }
            }
        }

        // Register non-class tables as scope0 symbols.
        // Collect into Vec first: iterating self.non_class_tables borrows self
        // immutably, but register_global() needs &mut self.
        let nct_entries: Vec<(String, TableIndex)> = self.non_class_tables.iter()
            .map(|(name, &idx)| (name.clone(), idx)).collect();
        let mut annotated_table_syms: Vec<(String, TableIndex, SymbolIndex)> = Vec::new();
        for (name, table_idx) in nct_entries {
            let annotated = self.annotated_table_global_type(&name, table_idx);
            let sym_idx = self.register_global(&name, Some(annotated.clone().unwrap_or(ValueType::Table(Some(table_idx)))));
            if annotated.is_some() {
                annotated_table_syms.push((name.clone(), table_idx, sym_idx));
            }
            if let Some(loc) = self.table_source_locations.get(&name) {
                self.symbol_locations.insert(sym_idx, loc.clone());
            }
        }

        // Register callable class tables and class globals as scope0 symbols
        // (e.g. LibStub with @overload, UIParent with global `= {}` assignment).
        // Collect first for the same borrow reason as non_class_tables above.
        let class_entries: Vec<(String, TableIndex)> = self.classes.iter()
            .filter(|(name, table_idx)| {
                if self.scope0_symbols.contains_key(&SymbolIdentifier::Name((*name).clone())) { return false; }
                let local_idx = table_idx.ext_offset();
                self.tables[local_idx].call_func.is_some() || self.class_globals.contains(*name)
            })
            .map(|(name, &idx)| (name.clone(), idx)).collect();
        for (name, table_idx) in class_entries {
            let sym_idx = self.register_global(&name, Some(ValueType::Table(Some(table_idx))));
            if let Some(loc) = self.table_source_locations.get(&name) {
                self.symbol_locations.insert(sym_idx, loc.clone());
            }
        }

        // Register field-ref globals (e.g. `strmatch = str.match` → string.match)
        for g in globals {
            if let ExternalGlobalKind::FieldRef(table_name, field_name) = &g.kind {
                let sym_id = SymbolIdentifier::Name(g.name.clone());
                // Skip if already registered with a typed (non-Any) definition.
                // Allow upgrading an Any-typed placeholder (e.g. from GlobalVariables.lua)
                // with a properly resolved FieldRef type (e.g. strlen = str.len → string.len).
                let existing_sym = self.scope0_symbols.get(&sym_id).copied();
                if let Some(eidx) = existing_sym {
                    let has_typed = self.symbols[eidx.ext_offset()].versions.last()
                        .is_some_and(|v| !matches!(v.resolved_type, Some(ValueType::Any) | None));
                    if has_typed { continue; }
                }
                let table_local_idx = self.non_class_tables.get(table_name)
                    .or_else(|| self.classes.get(table_name))
                    .map(|idx| idx.ext_offset());
                if let Some(local_idx) = table_local_idx
                    && let Some(field) = self.tables[local_idx].fields.get(field_name) {
                        let resolved_type = match &self.exprs[field.expr.ext_offset()] {
                            Expr::FunctionDef(func_idx) => Some(ValueType::Function(Some(*func_idx))),
                            _ => None,
                        };
                        if let Some(resolved_type) = resolved_type {
                            if let Some(eidx) = existing_sym {
                                // Upgrade the existing Any-typed symbol with the resolved type
                                if let Some(ver) = self.symbols[eidx.ext_offset()].versions.last_mut() {
                                    ver.resolved_type = Some(resolved_type);
                                }
                                if is_framexml_path(&g.source_path) { self.framexml_names.insert(g.name.clone()); }
                                if let Some(path) = &g.source_path {
                                    self.symbol_locations.insert(eidx, ExternalLocation {
                                        path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                                    });
                                }
                            } else {
                                let sym_idx = self.register_global(&g.name, Some(resolved_type));
                                if is_framexml_path(&g.source_path) { self.framexml_names.insert(g.name.clone()); }
                                if let Some(path) = &g.source_path {
                                    self.symbol_locations.insert(sym_idx, ExternalLocation {
                                        path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                                    });
                                }
                            }
                        }
                    }
            }
        }

        // Deferred: resolve Variable globals whose RHS is a function call or field
        // reference, now that all functions, tables, and classes are registered.
        // E.g. `GameFontNormal = CreateFont(...)` → look up CreateFont's return type (Font),
        //      `BACKPACK_CONTAINER = Enum.BagIndex.Backpack` → walk Enum table to find number,
        //      `DEFAULT_CHAT_FRAME = ChatFrame1` → look up ChatFrame1's type (Frame).
        for g in globals {
            let resolved_type = match &g.kind {
                ExternalGlobalKind::Variable(FieldValueKind::FunctionCall { callee, .. }) => {
                    resolve_funcall_chain(callee, &self.global_lookup_ctx())
                }
                ExternalGlobalKind::Variable(FieldValueKind::FieldRef(names)) => {
                    resolve_field_ref_chain(names, &self.global_lookup_ctx())
                }
                _ => continue,
            };
            let sym_id = SymbolIdentifier::Name(g.name.clone());
            let Some(&sym_idx) = self.scope0_symbols.get(&sym_id) else { continue };
            // Created globals (`@creates-global`) get their type from the harvest of
            // the creating call's resolved return — not the coarse primary `@return`
            // that `resolve_funcall_chain` reads. Leave them untyped here.
            if self.deferred_call_globals.contains_key(&sym_idx) { continue; }
            // Skip globals that already have a resolved type from the initial pass,
            // unless they are class_globals (e.g. `GameFontNormal = CreateFont(...)`)
            // where the function return type should override the class table type.
            let has_type = self.symbols[sym_idx.ext_offset()].versions.last()
                .is_some_and(|v| v.resolved_type.is_some());
            if has_type && !self.class_globals.contains(&g.name) { continue; }
            // Filter out TypeVariable — unresolved generics are not useful
            let resolved_type = resolved_type.filter(|vt| !vt.contains_type_variable());
            if let Some(vt) = resolved_type
                && let Some(ver) = self.symbols[sym_idx.ext_offset()].versions.last_mut()
            {
                ver.resolved_type = Some(vt);
            }
        }

        // Deferred: resolve FunctionCall table fields now that all functions/tables are built
        for g in globals {
            if let ExternalGlobalKind::TableField(path, field_name, FieldValueKind::FunctionCall { callee: callee_chain, first_string_arg, arg_refs, .. }) = &g.kind {
                if class_field_paths.skips(&self.class_globals, g, path) { continue; }
                let Some(&root_idx) = self.non_class_tables.get(&g.name).or_else(|| self.classes.get(&g.name)) else { continue };
                let Some((table_idx, _)) = walk_deep_path(
                    root_idx, &g.name, path,
                    &mut self.deep_path_ctx(), g,
                ) else { continue };
                // Not onto a member the instance's classes type.
                if self.shadows_instance_member(table_idx, field_name) { continue; }
                let local_idx = table_idx.ext_offset();
                let ctor_entry = (table_idx, field_name.clone());
                let is_ctor_entry = self.ctor_entries.contains(&ctor_entry);
                // The call's object holds the methods defined and fields written
                // through the field — unless a file-level write put a table there
                // (see `BuildOnStubsContext`'s call pass).
                let file_table = g.in_function
                    && (is_ctor_entry || self.tables[local_idx].fields.get(field_name).is_some_and(|fi| fi.annotation.is_some()));
                if class_field_paths.written_through.contains(&g.name, path, field_name) && !file_table {
                    self.call_field_methods.insert((table_idx, field_name.clone()));
                }
                if !file_table
                    && let Some(method_table) = call_field_method_table(&self.call_field_methods, &self.tables, &self.exprs, table_idx, field_name)
                {
                    let call_type = if g.returns.is_empty() {
                        self.call_return_type(callee_chain, first_string_arg.as_deref(), arg_refs, field_name)
                    } else {
                        self.resolve_write_annotation(&g.returns[0])
                    };
                    let workspace_build = false;
                    keep_call_field_methods(table_idx, field_name, method_table, call_type.as_ref(), &mut self.tables, workspace_build);
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    continue;
                }
                // An existence-only write's `any` yields to a call typed here.
                let existence = self.existence_fields.contains(&ctor_entry);
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS)
                if !is_ctor_entry && !existence && self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))) { continue; }
                if !g.returns.is_empty() {
                    // Has explicit @type annotation — use it directly
                    if let Some(vt) = self.resolve_write_annotation(&g.returns[0]) {
                        let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                        self.exprs.push(Expr::Literal(vt.clone()));
                        let mut field = shared::scan_literal_field(expr_idx, field_name, Some(vt), 0, false, g.visibility);
                        field.annotation_text = shared::declared_type_text(g);
                        self.tables[local_idx].fields.insert(field_name.clone(), field);
                        self.ctor_entries.remove(&ctor_entry);
                        self.existence_fields.remove(&ctor_entry);
                        record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    }
                    continue;
                }

                let resolved = self.call_return_type(callee_chain, first_string_arg.as_deref(), arg_refs, field_name);
                // A call the scan can't type leaves a constructor entry in place (in a
                // function body, one typed beyond a bare `table`), and an existence-only
                // write's `any`.
                let kept_entry = is_ctor_entry
                    && (!g.in_function || self.tables[local_idx].fields.get(field_name)
                        .is_some_and(|fi| !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))));
                if resolved.is_none() && (kept_entry || existence) {
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    continue;
                }
                let untyped = resolved.is_none();
                let vt = resolved.or_else(|| {
                    if g.in_function {
                        Some(ValueType::Any)
                    } else if g.name == crate::annotations::ADDON_NS_NAME {
                        let sub_idx = TableIndex(EXT_BASE + self.tables.len());
                        self.tables.push(TableInfo { placeholder: true, ..TableInfo::default() });
                        self.sub_tables.insert((g.name.clone(), field_name.clone()), sub_idx);
                        Some(ValueType::Table(Some(sub_idx)))
                    } else {
                        // Assume-table *heuristic* for an unresolvable named call (not a
                        // known table — can fire for a scalar-returning call). Kept as an
                        // overridable `Table(None)` placeholder, NOT `any`: the deferred
                        // resolver (resolve.rs) refines a `Table(None)` field from a
                        // same-file assignment the scan couldn't follow (e.g.
                        // `select(3, UnitClass(...))` -> number, a defclass static field),
                        // which `any` (authoritative) would block. The workspace build
                        // (`build_on_stubs`) no longer guesses: its placeholder is `any`,
                        // typed by the harvests.
                        Some(ValueType::Table(None))
                    }
                });
                if let Some(vt) = vt {
                    let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                    self.exprs.push(Expr::Literal(vt.clone()));
                    self.tables[local_idx].fields.insert(field_name.clone(),
                        shared::scan_literal_field(expr_idx, field_name, None, 0, false, g.visibility));
                    self.ctor_entries.remove(&ctor_entry);
                    if g.in_function && untyped {
                        self.existence_fields.insert(ctor_entry);
                    } else {
                        self.existence_fields.remove(&ctor_entry);
                    }
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                }
            }
        }

        // Deferred: resolve FieldRef table fields by looking up the source table's field type
        for g in globals {
            if let ExternalGlobalKind::TableField(path, field_name, FieldValueKind::FieldRef(ref_chain)) = &g.kind {
                if !g.returns.is_empty() { continue; }
                if class_field_paths.skips(&self.class_globals, g, path) { continue; }
                let Some(&root_idx) = self.non_class_tables.get(&g.name).or_else(|| self.classes.get(&g.name)) else { continue };
                let Some((table_idx, _)) = walk_deep_path(
                    root_idx, &g.name, path,
                    &mut self.deep_path_ctx(), g,
                ) else { continue };
                // Not onto a member the instance's classes type.
                if self.shadows_instance_member(table_idx, field_name) { continue; }
                let local_idx = table_idx.ext_offset();
                let ctor_entry = (table_idx, field_name.clone());
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS)
                if !self.ctor_entries.contains(&ctor_entry) && self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))) { continue; }
                // Walk the ref chain: ref_chain[0] is the source table, ref_chain[1..] are field names
                let source_table_idx = self.non_class_tables.get(&ref_chain[0])
                    .or_else(|| self.classes.get(&ref_chain[0]))
                    .or_else(|| self.sub_tables.get(&(crate::annotations::ADDON_NS_NAME.to_string(), ref_chain[0].clone())));
                if let Some(&mut_src_idx) = source_table_idx {
                    let mut current = mut_src_idx;
                    let mut resolved = None;
                    for (i, name) in ref_chain[1..].iter().enumerate() {
                        let src_local = current.ext_offset();
                        if let Some(fi) = lookup_field_with_parents(&self.tables, src_local, name) {
                            if i == ref_chain.len() - 2 {
                                // Last field — grab its type
                                if let Some(ref ann) = fi.annotation {
                                    resolved = Some(ann.clone());
                                } else {
                                    let expr = &self.exprs[fi.expr.ext_offset()];
                                    if let Expr::Literal(vt) = expr {
                                        resolved = Some(vt.clone());
                                    }
                                }
                            } else {
                                // Intermediate field — follow to next table
                                if let Some(ref ann) = fi.annotation
                                    && let ValueType::Table(Some(idx)) = ann {
                                        current = *idx;
                                        continue;
                                    }
                                let expr = &self.exprs[fi.expr.ext_offset()];
                                if let Expr::Literal(ValueType::Table(Some(idx))) = expr {
                                    current = *idx;
                                } else {
                                    break;
                                }
                            }
                        } else {
                            break;
                        }
                    }
                    if let Some(vt) = resolved {
                        let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                        self.exprs.push(Expr::Literal(vt.clone()));
                        self.tables[local_idx].fields.insert(field_name.clone(),
                            shared::scan_literal_field(expr_idx, field_name, None, 0, false, g.visibility));
                        self.ctor_entries.remove(&ctor_entry);
                        record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    }
                }
            }
        }

        // Register addon sub-tables in non_class_tables so fields on them can be resolved
        // (e.g. ns.App created from a method chain, then ns.App.Locale = Locale)
        for ((parent, field), &idx) in &self.sub_tables {
            if parent == crate::annotations::ADDON_NS_NAME {
                self.non_class_tables.entry(field.clone()).or_insert(idx);
            }
        }
        // Re-process table field globals whose parent table was just created as a sub-table
        for g in globals {
            if let ExternalGlobalKind::TableField(path, field_name, value_kind) = &g.kind {
                if class_field_paths.skips(&self.class_globals, g, path) { continue; }
                let Some(&root_idx) = self.non_class_tables.get(&g.name).or_else(|| self.classes.get(&g.name)) else { continue };
                let Some((table_idx, leaf_parent_name)) = walk_deep_path(
                    root_idx, &g.name, path,
                    &mut self.deep_path_ctx(), g,
                ) else { continue };
                // Not onto a member the instance's classes type.
                if self.shadows_instance_member(table_idx, field_name) { continue; }
                let local_idx = table_idx.ext_offset();
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS),
                // but not an author's `---@type table`.
                if self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| fi.annotation_text.is_some() || !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))) { continue; }
                let value_type = if !g.returns.is_empty() {
                    self.resolve_write_annotation(&g.returns[0])
                } else {
                    match value_kind {
                        FieldValueKind::String(_) => Some(ValueType::String(None)),
                        FieldValueKind::Number(_) => Some(ValueType::Number),
                        FieldValueKind::Boolean => Some(ValueType::Boolean(None)),
                        FieldValueKind::Nil => Some(ValueType::Nil),
                        FieldValueKind::Table(sub_fields) => {
                            let sub_idx = TableIndex(EXT_BASE + self.tables.len());
                            self.tables.push(TableInfo::default());
                            let sub_local = sub_idx.ext_offset();
                            populate_table_fields(sub_local, sub_fields, &mut self.tables, &mut self.exprs, &mut self.number_literals, &mut self.string_literals, &mut self.nested_ctor_calls, true);
                            self.sub_tables.insert((leaf_parent_name.clone(), field_name.clone()), sub_idx);
                            Some(ValueType::Table(Some(sub_idx)))
                        }
                        FieldValueKind::Function => Some(ValueType::Function(None)),
                        _ => None,
                    }
                };
                if let Some(vt) = value_type {
                    let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                    self.exprs.push(Expr::Literal(vt.clone()));
                    if let FieldValueKind::Number(Some(val)) = value_kind {
                        self.number_literals.insert(expr_idx, val.clone());
                    }
                    let annotation = if !g.returns.is_empty() { Some(vt) } else { None };
                    let mut field = shared::scan_literal_field(expr_idx, field_name, annotation, 0, false, g.visibility);
                    field.annotation_text = shared::declared_type_text(g);
                    self.tables[local_idx].fields.insert(field_name.clone(), field);
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                }
            }
        }
        class_field_paths.type_opened_ctor_tables(&self.classes, &mut self.tables, &self.exprs);

        // The field passes above may have given a `---@type` table global members
        // its class lacks; retype it with the final set.
        for (name, own, sym_idx) in &annotated_table_syms {
            if let Some(ty) = self.annotated_table_global_type(name, *own)
                && let Some(ver) = self.symbols[sym_idx.ext_offset()].versions.last_mut()
            {
                ver.resolved_type = Some(ty);
            }
        }

        // Register _G (the global environment table) as a built-in global.
        // Create a real TableInfo so that field access on _G (or locals aliasing _G)
        // can detect the table and redirect to scope0 symbol lookup.
        if !self.scope0_symbols.contains_key(&SymbolIdentifier::Name("_G".to_string())) {
            let g_table_idx = TableIndex(EXT_BASE + self.tables.len());
            self.tables.push(TableInfo::default());
            self.register_global("_G", Some(ValueType::Table(Some(g_table_idx))));
        }
    }

    fn finish(mut self) -> PreResolvedGlobals {
        // Partition scope0_symbols: move FrameXML-only globals to a separate map
        let mut framexml_scope0_symbols: HashMap<SymbolIdentifier, SymbolIndex> = HashMap::default();
        for name in &self.framexml_names {
            let key = SymbolIdentifier::Name(name.clone());
            if let Some(idx) = self.scope0_symbols.remove(&key) {
                framexml_scope0_symbols.insert(key, idx);
            }
        }

        let deferred_sigs_by_path = shared::deferred_sigs_by_path(self.deferred_returns.union(&self.deferred_params), &self.function_locations);
        let deferred_call_globals_by_path = shared::deferred_call_globals_by_path(&self.deferred_call_globals);

        PreResolvedGlobals {
            scopes: self.scopes, symbols: self.symbols, functions: self.functions,
            exprs: self.exprs, tables: self.tables,
            classes: self.classes, aliases: self.aliases,
            alias_string_literals: self.alias_string_literals,
            alias_fun_types: self.alias_fun_types,
            parameterized_aliases: self.parameterized_aliases,
            parameterized_alias_constraints: self.parameterized_alias_constraints,
            tuple_form_aliases: self.tuple_form_aliases,
            creates_global_specs: HashMap::default(),
            returns_enum_paths: HashSet::default(),
            scope0_symbols: self.scope0_symbols, framexml_scope0_symbols,
            symbol_locations: self.symbol_locations, function_locations: self.function_locations,
            function_names: self.function_names, function_to_field: self.function_to_field,
            string_values: self.string_values, number_values: self.number_values,
            number_literals: self.number_literals, string_literals: self.string_literals,
            addon_table_idx: self.addon_table_idx, addon_tables: HashMap::default(),
            addon_ns_class_own_fields: HashMap::default(),
            addon_ns_class_peers: HashMap::default(),
            constructor_method_names: self.constructor_method_names,
            class_locations: self.class_locations,
            alias_locations: self.alias_locations,
            field_locations: self.field_locations,
            // Multiplicity of stub-defined globals/types is not tracked (these
            // are runtime-only and the workspace path populates them).
            symbol_locations_by_name: HashMap::default(),
            class_locations_all: HashMap::default(),
            alias_locations_all: HashMap::default(),
            func_alt_locations: HashMap::default(),
            setmetatable_func_idx: self.setmetatable_func_idx,
            getmetatable_func_idx: self.getmetatable_func_idx,
            stub_symbols_end: 0,
            stub_functions_end: 0,
            stub_class_names: HashSet::default(),
            event_types: HashMap::default(),
            event_locations: HashMap::default(),
            callback_registries: HashMap::default(),
            callback_event_methods: HashMap::default(),
            declared_class_fields: self.declared_class_fields,
            deferred_sigs_by_path,
            workspace_functions_by_path: HashMap::default(),
            deferred_returns: self.deferred_returns,
            deferred_params: self.deferred_params,
            addon_ns_methods: self.addon_ns_methods,
            addon_ns_field_tables: HashMap::default(),
            conflicting_arity_funcs: self.conflicting_arity_funcs,
            deferred_harvests: Default::default(),
            narrowing_methods: Default::default(),
            narrows_arg_names: Default::default(),
            deferred_call_globals: self.deferred_call_globals,
            deferred_call_globals_by_path,
            // Stubs carry no defclass constructor self-fields or call fields needing
            // harvest, and these maps are #[serde(skip)] anyway; the workspace path
            // (build_on_stubs) populates them at runtime.
            deferred_call_fields: HashMap::default(),
            deferred_field_calls_by_path: HashMap::default(),
            deferred_field_type_args: HashMap::default(),
            deferred_field_type_args_by_path: HashMap::default(),
            deferred_class_field_paths: HashMap::default(),
            built_types: HashSet::default(),
            inferred_ctor_entries: HashMap::default(),
            deferred_table_fields: HashMap::default(),
            element_stores: HashMap::default(),
            storing_functions: HashSet::default(),
            deferred_slot_fields: HashMap::default(),
            deferred_slot_globals: HashMap::default(),
            call_global_instances: HashMap::default(),
            slot_table_paths: Default::default(),
            call_instance_tables: Default::default(),
            document_overrides: Default::default(),
            source_texts: Default::default(),
            project_configs: None,
        }
    }
}

impl PreResolvedGlobals {
    /// Attach per-file project configuration so the deferred harvester can
    /// construct the correct `AnalysisConfig` for each defining file. Set by
    /// the LSP server and CLI entry points; `None` falls back to defaults.
    pub fn set_project_configs(&mut self, configs: std::sync::Arc<crate::config::ProjectConfigs>) {
        self.project_configs = Some(configs);
    }

    /// Share the LSP's open-document map (see `document_overrides`) so the
    /// deferred harvester reads unsaved edits instead of disk.
    pub fn set_document_overrides(&mut self, overrides: std::sync::Arc<std::sync::RwLock<HashMap<PathBuf, String>>>) {
        self.document_overrides = overrides;
    }

    pub fn symbols_len(&self) -> usize { self.symbols.len() }
    pub fn functions_len(&self) -> usize { self.functions.len() }
    pub fn tables_len(&self) -> usize { self.tables.len() }

    /// All workspace definition locations for a global name (multi-result
    /// go-to-definition). Empty slice when the name has no recorded workspace
    /// definitions (e.g. pure-stub globals, whose multiplicity is not tracked).
    pub fn symbol_locations_for_name(&self, name: &str) -> &[ExternalLocation] {
        self.symbol_locations_by_name.get(name).map_or(&[], Vec::as_slice)
    }
    /// All workspace definition locations for a `@class` name.
    pub fn class_locations_for_name(&self, name: &str) -> &[ExternalLocation] {
        self.class_locations_all.get(name).map_or(&[], Vec::as_slice)
    }
    /// All workspace definition locations for an `@alias` name.
    pub fn alias_locations_for_name(&self, name: &str) -> &[ExternalLocation] {
        self.alias_locations_all.get(name).map_or(&[], Vec::as_slice)
    }
    /// Extra definition sites for the method/function field pointing at `func_idx`
    /// (stub + workspace `library` redefinitions). Empty slice for a function with
    /// only one recorded site. See [`Self::func_alt_locations`].
    pub fn func_alt_locations_for(&self, func_idx: FunctionIndex) -> &[ExternalLocation] {
        self.func_alt_locations.get(&func_idx).map_or(&[], Vec::as_slice)
    }

    // ── Read-only routing accessors (post-build consumers) ──────────────────────
    // Every index into the precomputed arenas is external (>= `EXT_BASE`). These
    // accessors encapsulate the `ext_offset()` (`idx - EXT_BASE`) math so consumers
    // outside `pre_globals` — `doc_gen`, the LSP hierarchy queries, the
    // unused-function diagnostic, and the `Ir` routing layer in `analysis` that
    // reads through its `ext` field — never hand-roll it. They panic on a missing
    // or local index, mirroring `Ir::sym`/`func`/`expr`/`table`/`scope`; use the
    // `try_*` variants where a miss must degrade gracefully.
    #[inline] pub fn sym(&self, idx: SymbolIndex) -> &Symbol { &self.symbols[idx.ext_offset()] }
    #[inline] pub fn func(&self, idx: FunctionIndex) -> &Function { &self.functions[idx.ext_offset()] }
    #[inline] pub fn expr(&self, idx: ExprId) -> &Expr { &self.exprs[idx.ext_offset()] }
    #[inline] pub fn table(&self, idx: TableIndex) -> &TableInfo { &self.tables[idx.ext_offset()] }
    #[inline] pub fn scope(&self, idx: ScopeIndex) -> &Scope { &self.scopes[idx.ext_offset()] }

    /// Fallible expr lookup (external index) for callers that tolerate a miss.
    #[inline] pub fn try_expr(&self, idx: ExprId) -> Option<&Expr> {
        if !idx.is_external() { return None; }
        self.exprs.get(idx.ext_offset())
    }
    /// Fallible scope lookup (external index), mirroring `Ir::try_scope`.
    #[inline] pub fn try_scope(&self, idx: ScopeIndex) -> Option<&Scope> {
        if !idx.is_external() { return None; }
        self.scopes.get(idx.ext_offset())
    }
    /// Fallible table lookup (external index) for structural-matching scans that
    /// tolerate a class entry pointing past the table arena.
    #[inline] pub fn try_table(&self, idx: TableIndex) -> Option<&TableInfo> {
        if !idx.is_external() { return None; }
        self.tables.get(idx.ext_offset())
    }

    /// The names this database's functions are called by whose declarations name a
    /// class by an argument (`annotations::signature_names_class`) or define one
    /// (`@defclass`): its global functions, its methods, and its callable tables'
    /// calls.
    pub fn class_naming_functions(&self) -> HashSet<String> {
        let names_class = |f: &Function| {
            let generics: Vec<&str> = f.generics.iter().map(|(n, _)| n.as_str()).collect();
            f.defclass.is_some()
                || crate::annotations::signature_names_class(&generics, &f.param_annotations, &f.return_annotations_raw)
        };
        let mut names: HashSet<String> = HashSet::default();
        for (id, &sym) in &self.scope0_symbols {
            let SymbolIdentifier::Name(name) = id else { continue };
            let func = match self.sym(sym).versions.last().and_then(|v| v.resolved_type.as_ref()) {
                Some(ValueType::Function(Some(f))) => Some(*f),
                Some(ValueType::Table(Some(t))) => self.try_table(*t).and_then(|t| t.call_func),
                _ => None,
            };
            if func.is_some_and(|f| names_class(self.func(f))) {
                names.insert(name.clone());
            }
        }
        for table in self.tables.iter() {
            for (name, fi) in &table.fields {
                if let Some(Expr::FunctionDef(f)) = self.try_expr(fi.expr)
                    && names_class(self.func(*f))
                {
                    names.insert(name.clone());
                }
            }
        }
        names
    }

    /// The paths of the workspace's cross-file tables (`ext_table_paths`), which a
    /// slot harvest keys a file's writes by.
    pub fn slot_table_paths(&self) -> &crate::analysis::queries::TablePaths {
        self.slot_table_paths.get_or_init(|| crate::analysis::queries::ext_table_paths(self))
    }

    /// The class method named `name` that is annotated `@type-narrows` or
    /// `@returns-class-name`, searched across every class: `Some(None)` when classes
    /// define different such methods by that name.
    pub fn narrowing_method(&self, name: &str) -> Option<Option<FunctionIndex>> {
        self.narrowing_methods.get_or_init(|| {
            let mut methods: HashMap<String, Option<FunctionIndex>> = HashMap::default();
            for &table_idx in self.classes.values() {
                let Some(table) = self.try_table(table_idx) else { continue };
                for (field, fi) in &table.fields {
                    let Some(Expr::FunctionDef(func_idx) | Expr::Literal(ValueType::Function(Some(func_idx)))) = self.try_expr(fi.expr) else { continue };
                    let func = self.func(*func_idx);
                    if func.type_narrows.is_some() || func.type_narrows_class.is_some() || func.returns_class_name {
                        methods.entry(field.clone())
                            .and_modify(|found| if *found != Some(*func_idx) { *found = None })
                            .or_insert(Some(*func_idx));
                    }
                }
            }
            methods
        }).get(name).copied()
    }

    /// The 1-based argument that the `@narrows-arg` functions named `name` — class
    /// methods and global functions — narrow: `Some(None)` when they narrow
    /// different arguments. Lets the per-file build give a call whose callee only
    /// resolution can tell (`LibStub("X"):Embed(t)`, `local Mixin = Mixin`) the
    /// narrowing version, which resolution then keeps only where the call reaches
    /// such a function (`Analysis::narrowing_call_applies`).
    pub fn narrows_arg_by_name(&self, name: &str) -> Option<Option<usize>> {
        self.narrows_arg_names.get_or_init(|| {
            let mut names: HashMap<String, Option<usize>> = HashMap::default();
            let mut record = |name: &str, arg: usize| {
                names.entry(name.to_string())
                    .and_modify(|found| if *found != Some(arg) { *found = None })
                    .or_insert(Some(arg));
            };
            for &table_idx in self.classes.values() {
                let Some(table) = self.try_table(table_idx) else { continue };
                for (field, fi) in &table.fields {
                    let Some(Expr::FunctionDef(func_idx) | Expr::Literal(ValueType::Function(Some(func_idx)))) = self.try_expr(fi.expr) else { continue };
                    if let Some(arg) = self.func(*func_idx).narrows_arg {
                        record(field, arg);
                    }
                }
            }
            for (id, &sym) in &self.scope0_symbols {
                let SymbolIdentifier::Name(name) = id else { continue };
                if let Some(ValueType::Function(Some(func_idx))) = self.sym(sym).versions.last().and_then(|v| v.resolved_type.as_ref())
                    && let Some(arg) = self.func(*func_idx).narrows_arg
                {
                    record(name, arg);
                }
            }
            names
        }).get(name).copied()
    }

    /// Drop every lazily-harvested deferred memo entry whose *defining* file is
    /// `path`, so the next cross-file read re-harvests that file's current content.
    /// The LSP calls this when `path` is edited in a way the coarse workspace scan
    /// can't see (so no full `build_on_stubs` rebuild — which would drop the whole
    /// memo — fires): a body-derived return type, a `@creates-global`, a `@class`
    /// field, or a constructor generic type-arg whose precise type changed while
    /// the coarse scan stayed identical. Cheap — the caches hold only entries
    /// actually read cross-file, and each `retain` walks its map once.
    pub fn invalidate_deferred_for_file(&self, path: &Path) {
        self.deferred_harvests.invalidate(path);
    }

    /// Drop untyped own class fields that shadow a concretely-typed field inherited
    /// from a **data-only** (method-less) ancestor, so the ancestor's authored type
    /// resolves instead of a shadowing `any`.
    ///
    /// Ketho ships full-source `.annotated.lua` stubs whose real method bodies
    /// contain assignments like `Vector2DMixin:SetXY(x, y)` → `self.x = x`.
    /// Scanning those registers an untyped `x: any` directly on the mixin, which
    /// shadows the `x: number` it inherits from its data parent
    /// (`Vector2DMixin : Vector2DType`). Removing the untyped own copy lets the
    /// parent's authored type win.
    ///
    /// Guards keep this surgical and non-destructive:
    /// * "untyped" means no concrete annotation (`None`/`Any`) **and** an expr that
    ///   carries no type either — so methods (`Expr::FunctionDef`, whose `annotation`
    ///   is `None`) and inline table/literal fields are never removed.
    /// * the shadowed field must come from a *data-only* ancestor — one with no
    ///   method fields — which restricts this to the clean data/mixin split
    ///   (`Vector2DType`) and leaves rich frame/widget hierarchies untouched.
    ///
    /// Returns the removed `(class, field)` pairs (sorted) for logging. Meant to run
    /// once at stub-gen build time, before serialization — `parent_classes` must
    /// already be the transitive closure (as produced by `build`).
    pub fn strip_untyped_fields_shadowing_typed_ancestors(&mut self) -> Vec<(String, String)> {
        // Effective field type mirrors hover resolution: the annotation wins;
        // otherwise it is derived from the field's expr — a `Literal` carries its own
        // type (including `Literal(Any)` for an untyped `self.x = param` write), a
        // `FunctionDef` is a method, a table constructor is a table. A bare reference
        // that resolved to nothing yields `None`.
        let effective_type = |fi: &FieldInfo| -> Option<ValueType> {
            fi.annotation.clone().or_else(|| match self.try_expr(fi.expr) {
                Some(Expr::Literal(vt)) => Some(vt.clone()),
                Some(Expr::FunctionDef(idx)) => Some(ValueType::Function(Some(*idx))),
                Some(Expr::TableConstructor(idx)) => Some(ValueType::Table(Some(*idx))),
                _ => None,
            })
        };
        let is_untyped = |fi: &FieldInfo| matches!(effective_type(fi), None | Some(ValueType::Any));
        let is_method = |fi: &FieldInfo| {
            matches!(effective_type(fi), Some(ValueType::Function(_)) | Some(ValueType::FunctionSig(_)))
        };
        // "Data-only" (method-less) is a property of the table alone, so compute it
        // once per table rather than rescanning each ancestor's field map for every
        // untyped candidate field. Indexed by local table offset.
        let data_only: Vec<bool> = self.tables.iter().map(|t| !t.fields.values().any(&is_method)).collect();
        let mut removed: Vec<(usize, String)> = Vec::new();
        for (local_idx, table) in self.tables.iter().enumerate() {
            for (fname, fi) in &table.fields {
                if !is_untyped(fi) {
                    continue;
                }
                let shadows_data_only_ancestor = table.parent_classes.iter().any(|&pidx| {
                    let po = pidx.ext_offset();
                    data_only.get(po).copied().unwrap_or(false)
                        && self.tables[po]
                            .fields
                            .get(fname)
                            .is_some_and(|pf| pf.annotation.as_ref().is_some_and(|a| !matches!(a, ValueType::Any)))
                });
                if shadows_data_only_ancestor {
                    removed.push((local_idx, fname.clone()));
                }
            }
        }
        let idx_to_name: crate::collections::HashMap<usize, &str> = self
            .classes
            .iter()
            .map(|(name, tidx)| (tidx.ext_offset(), name.as_str()))
            .collect();
        let mut labeled: Vec<(String, String)> = removed
            .iter()
            .map(|(idx, fname)| (idx_to_name.get(idx).map_or_else(String::new, |s| (*s).to_string()), fname.clone()))
            .collect();
        for (idx, fname) in &removed {
            self.tables[*idx].fields.remove(fname);
        }
        labeled.sort();
        labeled
    }

    /// Give each class the field one of its parents declares where an earlier
    /// parent only holds the field untyped, as the stub sources' code says it
    /// exists (`self.canInterpolateScroll = canInterpolateScroll` in a mixin's
    /// method, a write no harvest could type): a class takes a field from the
    /// first parent holding it, and an author's declaration of a member (`@field`,
    /// an XML template's `KeyValue` or child) is authoritative over a write the
    /// scan only registers. A frame ranks its own mixins first, as the game
    /// applies them over its templates, so without this an untyped instance field
    /// of its mixin hides the type its template declares the field.
    ///
    /// Only a declaration is taken (an annotation the scan didn't infer, other than
    /// `any`), copied onto the class with its location; a method a parent defines
    /// isn't, since a mixin writing that member replaces the parent's value. A
    /// field the class holds itself is left alone
    /// ([`Self::strip_untyped_fields_shadowing_typed_ancestors`] covers those).
    ///
    /// Returns the `(class, field)` pairs given a declaration (sorted). Meant to run
    /// once at stub-gen build time, before serialization, once `parent_classes` is
    /// the transitive closure, which the first parent holding a field wins in.
    pub fn adopt_declared_fields_over_untyped_parents(&mut self) -> Vec<(String, String)> {
        // Untyped as `strip_untyped_fields_shadowing_typed_ancestors` reads a field:
        // its annotation, else what its expr carries, is nothing or `any`.
        let is_untyped = |fi: &FieldInfo| match (&fi.annotation, self.try_expr(fi.expr)) {
            (Some(annotation), _) => matches!(annotation, ValueType::Any),
            (None, Some(Expr::Literal(ty))) => matches!(ty, ValueType::Any),
            (None, Some(Expr::FunctionDef(_) | Expr::TableConstructor(_))) => false,
            (None, _) => true,
        };
        let is_declared = |fi: &FieldInfo| !fi.from_scan && fi.annotation.as_ref().is_some_and(|a| !matches!(a, ValueType::Any));
        let mut adopted: Vec<(String, TableIndex, String, FieldInfo, Option<ExternalLocation>)> = Vec::new();
        for (class_name, &class_idx) in &self.classes {
            let Some(table) = self.try_table(class_idx) else { continue };
            // Per field, whether the first parent holding it holds it untyped.
            let mut first_untyped: HashMap<&str, bool> = HashMap::default();
            for &parent in &table.parent_classes {
                let Some(parent_table) = self.try_table(parent) else { continue };
                for (name, fi) in &parent_table.fields {
                    if table.fields.contains_key(name) {
                        continue;
                    }
                    match first_untyped.get(name.as_str()) {
                        None => {
                            first_untyped.insert(name, is_untyped(fi));
                        }
                        Some(true) if is_declared(fi) => {
                            let location = self.field_locations.get(&parent).and_then(|fields| fields.get(name)).cloned();
                            adopted.push((class_name.clone(), class_idx, name.clone(), fi.clone(), location));
                            first_untyped.insert(name, false);
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        let mut labeled: Vec<(String, String)> = Vec::with_capacity(adopted.len());
        for (class_name, class_idx, name, fi, location) in adopted {
            self.tables[class_idx.ext_offset()].fields.insert(name.clone(), fi);
            if let Some(location) = location {
                self.field_locations.entry_or_default(class_idx).insert(name.clone(), location);
            }
            labeled.push((class_name, name));
        }
        labeled.sort();
        labeled
    }

    /// Iterate every precomputed (external) symbol.
    #[inline] pub fn iter_symbols(&self) -> impl Iterator<Item = &Symbol> { self.symbols.iter() }

    // ── Test-only synthetic construction ────────────────────────────────────────
    // `doc_gen`'s unit tests build a `PreResolvedGlobals` by hand; these helpers let
    // them push entries and recover the `EXT_BASE`-offset index without reaching
    // into the (private) arena fields. `doc_gen` lives in a higher crate, so these
    // are exposed via the `test-util` feature (a bare `#[cfg(test)]` wouldn't cross
    // the crate boundary).
    #[cfg(any(test, feature = "test-util"))]
    pub fn push_ext_symbol(&mut self, s: Symbol) -> SymbolIndex {
        self.symbols.push(s);
        SymbolIndex(EXT_BASE + self.symbols.len() - 1)
    }
    #[cfg(any(test, feature = "test-util"))]
    pub fn push_ext_function(&mut self, f: Function) -> FunctionIndex {
        self.functions.push(f);
        FunctionIndex(EXT_BASE + self.functions.len() - 1)
    }
    #[cfg(any(test, feature = "test-util"))]
    pub fn push_ext_expr(&mut self, e: Expr) -> ExprId {
        self.exprs.push(e);
        ExprId(EXT_BASE + self.exprs.len() - 1)
    }
    #[cfg(any(test, feature = "test-util"))]
    pub fn push_ext_table(&mut self, t: TableInfo) -> TableIndex {
        self.tables.push(t);
        TableIndex(EXT_BASE + self.tables.len() - 1)
    }

    pub fn merge_events(&mut self, events: &[crate::annotations::EventDecl]) {
        for ev in events {
            let payload = EventPayload {
                params: ev.params.clone(),
                documentation: ev.documentation.clone(),
                secret_when: ev.secret_when.clone(),
            };
            self.event_types
                .entry(ev.event_type.clone())
                .or_default()
                .insert(ev.event_name.clone(), payload);
            if let Some((start, end)) = ev.def_range
                && let Some(ref path) = ev.def_path {
                    self.event_locations
                        .entry(ev.event_type.clone())
                        .or_default()
                        .insert(ev.event_name.clone(), ExternalLocation { path: path.clone(), start, end, ..Default::default() });
                }
        }
        for type_name in self.event_types.keys() {
            self.aliases.entry(type_name.clone()).or_insert(ValueType::String(None));
        }
    }

    /// Merge scanned callback registries into [`Self::callback_registries`], keyed by
    /// canonical receiver path. A registry's event set is its inline events plus, when
    /// the `GenerateCallbackEvents` argument was a reference, the values of the matching
    /// string-array constant. Declarations are grouped by path: their events are unioned
    /// (powering completion), but the path is only `complete` — i.e. eligible for the
    /// `unknown-callback-event` diagnostic — when every declaration resolved completely
    /// AND they all agree on the event set. An unresolved reference, or two *conflicting*
    /// declarations colliding on one canonical path (e.g. unrelated bare-local registries),
    /// degrades to incomplete so validation is suppressed rather than emitting a false
    /// positive. (`self`-rooted receivers are dropped entirely at scan time, since a method
    /// receiver is never a stable cross-file key.)
    pub fn merge_callback_registries(
        &mut self,
        registries: &[crate::annotations::CallbackRegistryDecl],
        consts: &[crate::annotations::StringArrayConstDecl],
    ) {
        if registries.is_empty() {
            return;
        }
        let mut const_map: HashMap<&str, (&[String], bool)> = HashMap::default();
        for c in consts {
            const_map.entry(c.path.as_str()).or_insert((c.values.as_slice(), c.complete));
        }
        // Resolve each declaration to (event-set, complete), grouped by receiver path.
        let mut by_path: HashMap<&str, Vec<(HashSet<String>, bool)>> = HashMap::default();
        for reg in registries {
            let mut events: HashSet<String> = reg.inline_events.iter().cloned().collect();
            let mut complete = reg.complete;
            if let Some(ref_path) = &reg.events_ref {
                match const_map.get(ref_path.as_str()) {
                    Some((values, c_complete)) => {
                        events.extend(values.iter().cloned());
                        complete = complete && *c_complete;
                    }
                    None => complete = false,
                }
            }
            if events.is_empty() {
                complete = false;
            }
            by_path.entry(reg.receiver_path.as_str()).or_default().push((events, complete));
        }
        for (path, decls) in by_path {
            // The union powers completion; the path is `complete` (validated by the
            // `unknown-callback-event` diagnostic) only when every declaration is
            // itself complete AND they all agree on the event set. Conflicting
            // declarations for one canonical path — e.g. two unrelated bare-local
            // registries that collide — degrade to incomplete, suppressing validation.
            let first = &decls[0].0;
            let mut complete = decls.iter().all(|(events, c)| *c && events == first);
            let mut union: HashSet<String> = HashSet::default();
            for (events, _) in &decls {
                union.extend(events.iter().cloned());
            }
            if union.is_empty() {
                complete = false;
            }
            self.callback_registries
                .insert(path.to_string(), CallbackEventSet { events: union, complete });
        }
    }

    /// Register callback-registry consumer methods (`@callback-event-arg N`) into
    /// [`Self::callback_event_methods`], keyed by leaf method name → 1-based event-arg
    /// index. Additive across calls so stub and workspace globals can both contribute.
    pub fn register_callback_consumer_methods(&mut self, globals: &[crate::annotations::ExternalGlobal]) {
        for g in globals.iter().filter(|g| g.callback_event_arg.is_some()) {
            let leaf = match &g.kind {
                crate::annotations::ExternalGlobalKind::Method(_, method_name, _) => method_name.clone(),
                _ => g.name.split('.').next_back().unwrap_or(&g.name).to_string(),
            };
            self.callback_event_methods.insert(leaf, g.callback_event_arg.unwrap());
        }
    }

    pub fn fixup_enum_tables(&mut self) {
        for i in 0..self.tables.len() {
            let table = &self.tables[i];
            if !table.enum_kind.is_enum()
                && table.class_name.as_ref().is_some_and(|name| name.starts_with("Enum."))
            {
                self.tables[i].enum_kind = EnumKind::Number;
            }
        }
    }

    pub fn empty() -> PreResolvedGlobals {
        // Register _G (the global environment table) — a fundamental Lua built-in
        let g_table = TableInfo::default();
        let g_table_idx = EXT_BASE; // first (and only) table in empty globals
        let g_sym_idx = EXT_BASE;   // first (and only) symbol
        let g_sym = Symbol {
            id: SymbolIdentifier::Name("_G".to_string()),
            scope_idx: ScopeIndex(0),
            versions: vec![SymbolVersion {
                def_node: DefNode::DUMMY,
                type_source: None,
                resolved_type: Some(ValueType::Table(Some(TableIndex(g_table_idx)))),
                type_args: Vec::new(),
                created_in_scope: ScopeIndex(0),
                creation_order: 0,
                original_type_source: None,
            }],
            flavor_guard: 0,
            flavors: 0,
        };
        let mut scope0_symbols = HashMap::default();
        scope0_symbols.insert(SymbolIdentifier::Name("_G".to_string()), SymbolIndex(g_sym_idx));

        PreResolvedGlobals {
            scopes: LayeredVec::new(),
            symbols: vec![g_sym].into(),
            functions: LayeredVec::new(),
            exprs: LayeredVec::new(),
            tables: vec![g_table].into(),
            classes: HashMap::default(),
            aliases: HashMap::default(),
            alias_string_literals: HashMap::default(),
            alias_fun_types: HashMap::default(),
            parameterized_aliases: HashMap::default(),
            parameterized_alias_constraints: HashMap::default(),
            tuple_form_aliases: HashMap::default(),
            creates_global_specs: HashMap::default(),
            returns_enum_paths: HashSet::default(),
            scope0_symbols,
            framexml_scope0_symbols: HashMap::default(),
            symbol_locations: SharedMap::default(),
            function_locations: SharedMap::default(),
            function_names: HashMap::default(),
            function_to_field: HashMap::default(),
            string_values: HashMap::default(),
            number_values: HashMap::default(),
            number_literals: HashMap::default(),
            string_literals: HashMap::default(),
            addon_table_idx: None, addon_tables: HashMap::default(),
            addon_ns_class_own_fields: HashMap::default(),
            addon_ns_class_peers: HashMap::default(),
            constructor_method_names: HashSet::default(),
            class_locations: HashMap::default(),
            alias_locations: HashMap::default(),
            field_locations: SharedMap::default(),
            symbol_locations_by_name: HashMap::default(),
            class_locations_all: HashMap::default(),
            alias_locations_all: HashMap::default(),
            func_alt_locations: HashMap::default(),
            setmetatable_func_idx: None,
            getmetatable_func_idx: None,
            stub_symbols_end: 0,
            stub_functions_end: 0,
            stub_class_names: HashSet::default(),
            event_types: HashMap::default(),
            event_locations: HashMap::default(),
            callback_registries: HashMap::default(),
            callback_event_methods: HashMap::default(),
            declared_class_fields: HashMap::default(),
            deferred_returns: HashSet::default(),
            deferred_params: HashSet::default(),
            addon_ns_methods: Vec::new(),
            addon_ns_field_tables: HashMap::default(),
            deferred_sigs_by_path: HashMap::default(),
            workspace_functions_by_path: HashMap::default(),
            conflicting_arity_funcs: HashSet::default(),
            deferred_harvests: Default::default(),
            narrowing_methods: Default::default(),
            narrows_arg_names: Default::default(),
            deferred_call_globals: HashMap::default(),
            deferred_call_globals_by_path: HashMap::default(),
            deferred_call_fields: HashMap::default(),
            deferred_field_calls_by_path: HashMap::default(),
            deferred_field_type_args: HashMap::default(),
            deferred_field_type_args_by_path: HashMap::default(),
            deferred_class_field_paths: HashMap::default(),
            built_types: HashSet::default(),
            inferred_ctor_entries: HashMap::default(),
            deferred_table_fields: HashMap::default(),
            element_stores: HashMap::default(),
            storing_functions: HashSet::default(),
            deferred_slot_fields: HashMap::default(),
            deferred_slot_globals: HashMap::default(),
            call_global_instances: HashMap::default(),
            slot_table_paths: Default::default(),
            call_instance_tables: Default::default(),
            document_overrides: Default::default(),
            source_texts: Default::default(),
            project_configs: None,
        }
    }

    /// Check whether a function location is recorded for the given index.
    /// Used by the call hierarchy handler to verify workspace-scanned globals
    /// have location data for outgoing call resolution.
    pub fn has_function_location(&self, idx: FunctionIndex) -> bool {
        self.function_locations.contains_key(&idx)
    }

    /// `@creates-global` specs by function name. Workspace scanning uses these to
    /// detect functions whose calls implicitly create named globals (e.g.
    /// `CreateFrame`). Exposed so callers holding only the stub `PreResolvedGlobals`
    /// (e.g. the test harness) can obtain the spec map for the scan.
    pub fn creates_global_specs(&self) -> &crate::annotations::CreatesGlobalMap {
        &self.creates_global_specs
    }

    /// Whether `idx` holds what files write on a global a call creates
    /// ([`Self::call_global_instances`]).
    pub fn is_call_global_instance(&self, idx: TableIndex) -> bool {
        !self.call_global_instances.is_empty()
            && self.call_instance_tables.get_or_init(|| self.call_global_instances.values().copied().collect()).contains(&idx)
    }

    pub fn build(
        globals: &[crate::annotations::ExternalGlobal],
        external_classes: &[ClassDecl],
        external_aliases: &[AliasDecl],
        implicit_protected_prefix: bool,
        addon_ns_class_files: &HashMap<PathBuf, String>,
        callable_classes: &HashSet<String>,
    ) -> PreResolvedGlobals {
        // A workspace without the stub database is built as one with it: its types
        // are its files' (the harvests), which only that build registers.
        Self::build_on_stubs(&Self::empty(), globals, external_classes, external_aliases, implicit_protected_prefix, addon_ns_class_files, callable_classes)
    }

    /// Build the stub blob from the stub sources' declarations: the cold build,
    /// which no workspace build runs (a workspace's is [`Self::build_on_stubs`]).
    /// Its own duplicate aliases stay last-wins, as the shipped blob was built,
    /// instead of extending each other; its methods keep an untyped `self`; it has
    /// no slots and no addon namespace classes, and the declarations type what the
    /// workspace build leaves to the harvests (calls, references, the locals a
    /// write assigns: `ExternalGlobal::inferred_type`), none of which runs there.
    pub fn build_stub_blob(
        globals: &[crate::annotations::ExternalGlobal],
        external_classes: &[ClassDecl],
        external_aliases: &[AliasDecl],
    ) -> PreResolvedGlobals {
        let returns_enum_paths = crate::annotations::build_returns_enum_paths(globals);
        // No harvest types the stub sources' fields: those the scan only registers
        // are typed as it reads them off their values (`ClassDecl::inferred_field_types`).
        let external_classes = &*crate::annotations::type_inferred_class_fields(external_classes);
        let external_classes = &*crate::annotations::apply_enum_calls(external_classes, &returns_enum_paths);
        let globals = &*crate::annotations::apply_enum_call_globals(globals, &returns_enum_paths);
        // The stub sources have no harvest: a write the scan reads a type off the
        // local it assigns is typed by it (`ExternalGlobal::inferred_type`).
        let inferred: Vec<crate::annotations::ExternalGlobal>;
        let globals = if globals.iter().any(|g| g.returns.is_empty() && g.inferred_type.is_some()) {
            inferred = globals.iter()
                .map(|g| match &g.inferred_type {
                    Some(ty) if g.returns.is_empty() => crate::annotations::ExternalGlobal { returns: vec![ty.clone()], ..g.clone() },
                    _ => g.clone(),
                })
                .collect();
            &inferred[..]
        } else {
            globals
        };
        let mut ctx = BuildContext::new();
        let mut class_field_paths = ClassFieldPaths::new(globals, external_classes);
        ctx.register_classes_and_aliases(external_classes, external_aliases);
        ctx.populate_class_fields(external_classes);
        ctx.build_methods_and_table_fields(globals, external_classes, &mut class_field_paths);
        ctx.resolve_inheritance(external_classes);
        apply_mixin_parent_inheritance(&mut ctx.tables, &ctx.classes, &ctx.non_class_tables, globals);
        ctx.drop_scanned_fields_typed_by_ancestors(external_classes);
        mark_scripted_frames_open(&mut ctx.tables, &ctx.classes, external_classes);
        ctx.settle_instance_tables();
        ctx.propagate_override_overloads();
        ctx.build_global_entries(globals, &class_field_paths);
        ctx.drop_scanned_fields_typed_by_ancestors(external_classes);
        // Every callee is registered by now (global functions land in
        // `build_global_entries`).
        ctx.resolve_nested_ctor_calls();
        ctx.settle_instance_tables();
        let call_global_instances = shared::call_global_instances(&ctx.call_instances, &ctx.scope0_symbols);
        let mut pg = ctx.finish();
        pg.call_global_instances = call_global_instances;
        pg.call_instance_tables = Default::default();
        pg.creates_global_specs = crate::annotations::build_creates_global_map(globals);
        pg.returns_enum_paths = returns_enum_paths;
        // Two merge passes: (1) copy methods from addon ns sub-tables (ns.Foo fields)
        // into @class Foo tables, then (2) copy top-level addon ns fields into classes
        // declared on the ns variable itself (---@class MyAddon on `local _, ns = ...`).
        pg.merge_addon_ns_subtable_methods();
        pg.merge_addon_ns_into_classes(&HashMap::default());
        pg.share_layers();
        pg
    }

    // build_on_stubs() is implemented in the build_on_stubs submodule.

    /// Freeze the arenas and location maps into their shared base, so every
    /// `build_on_stubs` layered on this database shares them instead of copying.
    fn share_layers(&mut self) {
        self.scopes.share();
        self.symbols.share();
        self.functions.share();
        self.exprs.share();
        self.tables.share();
        self.symbol_locations.share();
        self.function_locations.share();
        self.field_locations.share();
    }

    /// The length of each arena. Two builds of the same declarations, differing only
    /// in display text (doc comments, descriptions), are entry-for-entry the same, so
    /// equal lengths are what a display refresh checks before taking one for the other.
    pub fn arena_lens(&self) -> [usize; 5] {
        [self.scopes.len(), self.symbols.len(), self.functions.len(), self.exprs.len(), self.tables.len()]
    }

    /// Take `other`'s deferred harvests as this index's own, for an index rebuilt from
    /// the declarations `other` was, display text aside: the harvests are types in
    /// index space, which the two share.
    pub fn share_harvests_from(&mut self, other: &PreResolvedGlobals) {
        self.deferred_harvests = std::sync::Arc::clone(&other.deferred_harvests);
    }

    /// How many built-in entries this database copied to edit them, per arena — the
    /// part of the stub IR a workspace build does not share with its base.
    pub fn arena_edit_summary(&self) -> String {
        format!(
            "edited stub entries: {} scopes, {} symbols, {} functions, {} exprs, {} tables",
            self.scopes.edited_len(), self.symbols.edited_len(), self.functions.edited_len(),
            self.exprs.edited_len(), self.tables.edited_len(),
        )
    }

    /// Merge methods from addon namespace sub-tables into corresponding class tables.
    ///
    /// When methods are defined on addon namespace fields (e.g. `function ns.Foo:Bar()`),
    /// they land on a sub-table created by `walk_deep_path`. If `@class Foo` also exists,
    /// the class table is separate and doesn't receive those methods. This merge copies
    /// sub-table fields (methods) into the class table so that generic returns like
    /// `From("Foo")` resolve to a class with methods intact.
    fn merge_addon_ns_subtable_methods(&mut self) {
        let Some(addon_idx) = self.addon_table_idx else { return; };
        let addon_local = addon_idx.ext_offset();
        let field_names: Vec<String> = self.tables[addon_local].fields.keys().cloned().collect();
        for field_name in &field_names {
            let Some(&class_idx) = self.classes.get(field_name.as_str()) else { continue };
            let class_local = class_idx.ext_offset();
            // Get the sub-table that this addon namespace field points to
            let fi = self.tables[addon_local].fields[field_name].clone();
            let sub_idx = if fi.expr.is_external() {
                if let Expr::Literal(ValueType::Table(Some(idx))) = self.exprs[fi.expr.ext_offset()] {
                    idx
                } else { continue }
            } else { continue };
            if !sub_idx.is_external() { continue; }
            let sub_local = sub_idx.ext_offset();
            if sub_local == class_local { continue; }
            let sub_fields: Vec<(String, FieldInfo)> = self.tables[sub_local]
                .fields.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (name, sub_fi) in sub_fields {
                self.tables[class_local].fields.entry(name).or_insert(sub_fi);
            }
            // Redirect the addon namespace field to point to the class table
            // so that `select(2, ...).Foo` resolves to class `Foo` with its
            // methods, not just the sub-table created by walk_deep_path.
            let class_expr_id = ExprId(EXT_BASE + self.exprs.len());
            self.exprs.push(Expr::Literal(ValueType::Table(Some(class_idx))));
            self.tables[addon_local].fields.get_mut(field_name.as_str()).unwrap().expr = class_expr_id;
        }
    }

    fn merge_addon_ns_into_classes(&mut self, addon_ns_class_files: &HashMap<PathBuf, String>) {
        let mut addon_ns_class_names: Vec<&str> = addon_ns_class_files.values().map(|s| s.as_str()).collect();
        addon_ns_class_names.sort_unstable();
        addon_ns_class_names.dedup();
        if addon_ns_class_names.is_empty() { return; }
        let Some(addon_idx) = self.addon_table_idx else { return; };
        // A method a file declaring the namespace's class defines through it has
        // that class as its `self`, as there.
        for i in 0..self.addon_ns_methods.len() {
            let func = self.addon_ns_methods[i];
            let Some(&class_idx) = self.function_locations.get(&func)
                .and_then(|loc| addon_ns_class_files.get(&loc.path))
                .and_then(|name| self.classes.get(name))
            else { continue };
            self.retype_method_receiver(func, addon_idx, class_idx);
        }
        let addon_local = addon_idx.ext_offset();
        // Single-class case: no filtering needed — all addon-ns fields belong to the one class.
        let multiple_classes = addon_ns_class_names.len() > 1;
        // Snapshot field locations BEFORE the reverse merge loop — reverse-merged
        // @field entries won't have location entries, which the forward merge
        // uses to detect and skip them (preventing cross-addon leaking).
        let combined_field_locs = self.field_locations.get(&addon_idx).cloned().unwrap_or_default();

        for class_name in &addon_ns_class_names {
            let Some(&class_idx) = self.classes.get(*class_name) else { continue };
            let class_local = class_idx.ext_offset();
            if class_local == addon_local { continue; }
            // Snapshot the class's genuinely-declared fields (its own `@field`s and
            // class-name methods) before the forward merge below folds runtime ns
            // writes in, so `build_per_addon_tables` can protect them from its
            // cross-addon-leak strip even when a name collides with another addon's
            // runtime write.
            let own_fields: HashSet<String> = self.tables[class_local].fields.keys().cloned().collect();
            self.addon_ns_class_own_fields.entry((*class_name).to_string()).or_default().extend(own_fields);
            // Reverse: class @field annotations → namespace table, so bare
            // `local _, ns = ...` access sees declared fields. or_insert means
            // runtime-assigned fields (already on the namespace) take priority.
            let class_fields: Vec<(String, FieldInfo)> = self.tables[class_local].fields.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (name, fi) in class_fields {
                self.tables[addon_local].fields.entry(name).or_insert(fi);
            }
            // Forward: namespace fields → class table, so @type access sees
            // runtime-assigned fields. or_insert means @field annotations
            // (already on the class) take priority.
            //
            // When multiple addon-ns classes exist (multi-addon workspace), filter
            // so each class only receives fields from its own addon — not from all
            // addons in the workspace. Fields from files that declared a different
            // @class are excluded. Fields from unannotated files are routed to the
            // "closest" class by path proximity (longest common prefix).
            let addon_fields: Vec<(String, FieldInfo)> = self.tables[addon_local].fields.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (name, fi) in addon_fields {
                if multiple_classes {
                    if let Some(field_loc) = combined_field_locs.get(&name) {
                        // Check if this field's source file declared this class
                        let field_class = addon_ns_class_files.get(&field_loc.path);
                        if let Some(fc) = field_class {
                            // File has a @class annotation — only merge if it matches
                            if fc.as_str() != *class_name { continue; }
                        } else {
                            // File has no @class on its ns variable — route to the
                            // closest class by longest common path prefix, so fields
                            // from unannotated files within the same addon tree still
                            // appear on that addon's class; to each of the closest,
                            // when several classes are declared on one addon's
                            // namespace in files as close as each other.
                            let shared = |p: &Path| field_loc.path.components()
                                .zip(p.components())
                                .take_while(|(a, b)| a == b)
                                .count();
                            let closest = addon_ns_class_files.keys().map(|p| shared(p)).max();
                            if !addon_ns_class_files.iter().any(|(p, cn)| cn.as_str() == *class_name && Some(shared(p)) == closest) { continue; }
                        }
                    } else {
                        // No field location — field came from a reverse merge (@field
                        // declaration → addon ns). Skip to avoid leaking fields from
                        // one class to another; the originating class already has it.
                        continue;
                    }
                }
                // The class's own field its methods' `self` writes only register (the
                // scan's existence placeholder) is the namespace's field, a slot of the
                // files writing it.
                let slot = self.deferred_slot_fields.contains_key(&fi.expr);
                match self.tables[class_local].fields.entry(name) {
                    std::collections::hash_map::Entry::Occupied(mut own)
                        if slot && own.get().from_scan && own.get().annotation_text.is_none() && matches!(own.get().annotation, Some(ValueType::Any)) =>
                    {
                        own.insert(fi);
                    }
                    std::collections::hash_map::Entry::Occupied(_) => {}
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(fi);
                    }
                }
            }
        }
    }

    /// Build per-addon namespace tables for multi-addon workspaces.
    ///
    /// When `addon_root: true` is set in per-directory `.wowluarc.json`, each
    /// addon root gets its own isolated copy of the addon namespace table,
    /// containing only the fields that addon actually contributes.
    ///
    /// Membership is computed from each addon's **own** source, not by reverse-
    /// engineering the merged combined table (which is lossy):
    ///   - runtime writes / methods — every `ADDON_NS_NAME` global whose
    ///     `source_path` is under the root contributes its top-level field name;
    ///   - `@field` declarations — the field names of that root's addon-ns
    ///     `@class` (which have no runtime write, hence no global/location).
    ///
    /// This avoids two failure modes of the previous name-keyed `field_locations`
    /// filter: a field name written by several addons collapsed to a single
    /// recorded location and was dropped in all-but-one addon (missing fields),
    /// and a location-less field (a reverse-merged `@field`) fell through to an
    /// "include everywhere" fallback and leaked into every addon that lacked its
    /// own `@class` (cross-addon pollution).
    ///
    /// `file_addon_roots` maps each file path to its addon root directory.
    /// `per_addon_class_names` maps addon root → set of `@class` names declared
    /// on addon namespace variables in that root's files. `all_globals` is the
    /// full workspace global set (filtered to addon-ns entries internally).
    pub fn build_per_addon_tables(
        &mut self,
        file_addon_roots: &HashMap<PathBuf, PathBuf>,
        per_addon_class_names: &HashMap<PathBuf, HashSet<String>>,
        all_globals: &[crate::annotations::ExternalGlobal],
    ) {
        let Some(combined_idx) = self.addon_table_idx else { return; };
        if file_addon_roots.is_empty() && per_addon_class_names.is_empty() { return; }
        self.addon_ns_class_peers = HashMap::default();
        for (root, names) in per_addon_class_names {
            let mut peers: Vec<PathBuf> = per_addon_class_names.iter()
                .filter(|(other, other_names)| *other != root && !other_names.is_disjoint(names))
                .map(|(other, _)| other.clone())
                .collect();
            if !peers.is_empty() {
                peers.sort();
                self.addon_ns_class_peers.insert(root.clone(), peers);
            }
        }

        // Collect unique addon roots — from files that emitted globals *and* from
        // roots that declared a `@class` on their ns. An addon whose namespace is
        // pure `@class`/`@field` (no runtime `ns.x = ...` write anywhere) emits no
        // global, so it would otherwise be absent here, get no per-addon table, and
        // fall back to the combined table — re-leaking every addon's fields into it.
        let addon_roots: HashSet<&Path> = file_addon_roots.values()
            .map(|p| p.as_path())
            .chain(per_addon_class_names.keys().map(|p| p.as_path()))
            .collect();
        // A file's addon root: the deepest one holding it
        // (`ProjectConfigs::addon_root_for`), never the root a nested one sits in.
        let root_of = |src: &Path| file_addon_roots.get(src).map(PathBuf::as_path);

        // (a) Runtime writes / methods each addon contributes — the clean,
        // authoritative signal. `runtime_owned[root]` = top-level ns field names
        // written by an `ADDON_NS_NAME` global whose source file is under `root`.
        let mut runtime_owned: HashMap<&Path, HashSet<String>> = addon_roots.iter()
            .map(|r| (*r, HashSet::default()))
            .collect();
        for g in all_globals {
            if g.name != crate::annotations::ADDON_NS_NAME { continue; }
            let (Some(field), Some(src)) = (addon_ns_top_field(&g.kind), &g.source_path) else { continue };
            if let Some(owned) = root_of(src).and_then(|root| runtime_owned.get_mut(root)) {
                owned.insert(field.to_string());
            }
        }

        // Authoritative per-addon namespace field *types*. The combined
        // `__addon_ns__` table holds one `FieldInfo` per field name and
        // `field_locations` records one source location per name, so a standard
        // namespace field (`ns.Util`, `ns.Main`, …) written as a differently-typed
        // `@class` local in each addon collapses to a single type — which then
        // leaks onto every *other* addon's `XXX_NS` class (via the copy below and
        // `merge_addon_ns_into_classes`' single-location routing). Recover each
        // addon's own field type from its own ns-field global's explicit annotation
        // (`@class`/`@type`/class-typed RHS → `g.returns[0]`), resolved here —
        // before the mutable arena borrows below — into owned `ValueType`s keyed by
        // (addon root, field name), with the text of a declared type as written and
        // whether the type was materialized for this addon alone (its own table).
        // `addon_typed_fields` holds every field an addon types: these, and the
        // declared structured types the combined table holds as this addon wrote them.
        let mut addon_field_types: HashMap<&Path, HashMap<String, AddonFieldType>> = HashMap::default();
        let mut addon_typed_fields: HashMap<&Path, HashSet<String>> = HashMap::default();
        // The types each addon declares on its writes of each field, as written.
        let mut addon_declared_texts: HashMap<(&Path, &str), HashSet<String>> = HashMap::default();
        for g in all_globals {
            use crate::annotations::ExternalGlobalKind::TableField;
            if g.name != crate::annotations::ADDON_NS_NAME { continue; }
            let (Some(src), TableField(path, field, _)) = (&g.source_path, &g.kind) else { continue };
            if let (true, Some(root), Some(text)) = (path.is_empty(), root_of(src), shared::declared_type_text(g)) {
                addon_declared_texts.entry((root, field.as_str())).or_default().insert(text);
            }
        }
        // A bare `table`/`any` is what an inferred `{}`/unknown RHS resolves to —
        // not a meaningful *explicit* per-addon type. Capturing it would override
        // the combined table's richer `@type`/`@class` annotation with a
        // less-specific one (e.g. an `@type Foo[]` field written `ns.x = {}`
        // degrading to bare `table`). Leave such fields to the combined-annotation
        // copy in the else-branch below.
        let bare = |vt: &ValueType| match vt {
            ValueType::Table(None) | ValueType::Any => true,
            ValueType::Union(members) => members.iter().any(|m| matches!(m, ValueType::Table(None) | ValueType::Any)),
            _ => false,
        };
        for g in all_globals {
            use crate::annotations::ExternalGlobalKind::TableField;
            if g.name != crate::annotations::ADDON_NS_NAME || g.returns.is_empty() { continue; }
            let Some(root) = g.source_path.as_deref().and_then(root_of) else { continue };
            // Only whole-field data writes (`ns.Field = <typed>`); a deep
            // `ns.A.Field = …` types the leaf, not the top-level field. A `Method`
            // kind (`function ns:Foo()` / `ns.foo = function() end`) is excluded:
            // its `returns` holds the method's RETURN type, not the field type, so
            // treating it here would re-type the field to its return type.
            let field = match &g.kind {
                TableField(path, name, _) if path.is_empty() => name,
                _ => continue,
            };
            let text = shared::declared_type_text(g);
            let named = Self::resolve_annotation(&g.returns[0], &self.classes, &self.aliases, &self.parameterized_aliases)
                .filter(|vt| !bare(vt));
            let (vt, materialized) = match named {
                Some(vt) => (vt, false),
                // A declared structured type (`string[]`, `table<K, V>`, `{a: T}`,
                // `T[]?`), which only the whole resolver types. A combined table
                // holding one this addon declares holds its own (that copy keeps what
                // other writes add to it); else it holds a sibling's, and this
                // addon's own is materialized for its copy.
                None if g.declared_type => {
                    let combined = self.tables[combined_idx.ext_offset()].fields.get(field);
                    let own_text = combined.and_then(|fi| fi.annotation_text.as_ref())
                        .is_some_and(|t| addon_declared_texts.get(&(root, field.as_str())).is_some_and(|texts| texts.contains(t)));
                    if own_text {
                        if combined.and_then(|fi| fi.annotation.as_ref()).is_some_and(|vt| !bare(vt)) {
                            addon_typed_fields.entry(root).or_default().insert(field.clone());
                        }
                        continue;
                    }
                    let Some(vt) = self.resolve_declared_type(&g.returns[0]).filter(|vt| !bare(vt)) else { continue };
                    (vt, true)
                }
                None => continue,
            };
            addon_typed_fields.entry(root).or_default().insert(field.clone());
            addon_field_types.entry(root).or_default()
                .entry(field.clone()).or_insert(AddonFieldType { vt, text, materialized });
        }

        // The files of each addon writing a top-level namespace field whole
        // (`ns.Field = …`), sorted. A field another addon types (`addon_typed_fields`)
        // while this one has no type of its own for it (`ns.data = { … }` beside a
        // sibling's `---@class SiblingData` write) holds the sibling's type in the
        // combined table, which this addon's write would be checked against: this
        // addon's copy is instead its own (a slot of these files' writes, or the
        // table its files fill; see the copy below).
        let mut addon_field_writers: HashMap<&Path, HashMap<String, Vec<PathBuf>>> = HashMap::default();
        for g in all_globals {
            use crate::annotations::ExternalGlobalKind::TableField;
            if g.name != crate::annotations::ADDON_NS_NAME { continue; }
            let Some(src) = &g.source_path else { continue };
            let TableField(path, field, _) = &g.kind else { continue };
            let (true, Some(root)) = (path.is_empty(), root_of(src)) else { continue };
            let writers = addon_field_writers.entry(root).or_default().entry(field.clone()).or_default();
            if !writers.contains(src) {
                writers.push(src.clone());
            }
        }
        for writers in addon_field_writers.values_mut().flat_map(|m| m.values_mut()) {
            writers.sort();
        }
        let foreign_typed = |root: &Path, field: &str| {
            !addon_typed_fields.get(root).is_some_and(|fields| fields.contains(field))
                && addon_typed_fields.iter().any(|(other, fields)| *other != root && fields.contains(field))
        };

        // Per-addon go-to-definition location for each top-level namespace field,
        // taken from that addon's OWN whole-field write (`ns.Field = ...`). The
        // combined table records one shared location per field name, so without this
        // an addon's `self.Field` navigates into whichever addon's write happened to
        // be recorded (a sibling's file). Only empty-path writes qualify — a deep
        // `ns.Field.sub = …` locates the sub-field, not `Field` itself.
        let mut addon_field_locs: HashMap<&Path, HashMap<String, ExternalLocation>> = HashMap::default();
        for g in all_globals {
            use crate::annotations::ExternalGlobalKind::{Method, TableField};
            if g.name != crate::annotations::ADDON_NS_NAME { continue; }
            let Some(src) = &g.source_path else { continue };
            if g.def_start == 0 && g.def_end == 0 { continue; }
            let field = match &g.kind {
                TableField(path, name, _) | Method(path, name, _) if path.is_empty() => name,
                _ => continue,
            };
            if let Some(root) = root_of(src) {
                addon_field_locs.entry(root).or_default()
                    .entry(field.clone())
                    .or_insert_with(|| ExternalLocation {
                        path: src.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                    });
            }
        }

        // A `@class` on the `ns` local retypes `ns` to the class table itself, so
        // that table must also be free of cross-addon leaks. When only one addon
        // in the workspace annotates its ns with a `@class`, the build-time
        // `merge_addon_ns_into_classes` folds *every* addon's unannotated runtime
        // fields into that lone class (its single-class path can't tell addons
        // apart). Strip fields written only by a *foreign* addon at runtime,
        // leaving each claiming addon's own writes and genuine `@field`s intact.
        //
        // The class table is keyed by name and thus shared: if two isolated roots
        // pick the same class name, we must process it once against the *union* of
        // its claiming roots' runtime fields — stripping per-root would erase each
        // addon's exclusive fields (each root's pass removing the other's).
        let mut class_claim_roots: HashMap<&str, Vec<&Path>> = HashMap::default();
        for root in &addon_roots {
            if let Some(class_names) = per_addon_class_names.get(*root) {
                for cn in class_names {
                    class_claim_roots.entry(cn.as_str()).or_default().push(*root);
                }
            }
        }
        for (cn, roots) in &class_claim_roots {
            let Some(&cidx) = self.classes.get(*cn) else { continue };
            // Never strip a field the class genuinely declares, even if its name
            // collides with another addon's runtime write.
            let genuine = self.addon_ns_class_own_fields.get(*cn);
            let leaked: Vec<String> = self.tables[cidx.ext_offset()].fields.keys()
                .filter(|f| {
                    !roots.iter().any(|r| runtime_owned[*r].contains(*f))
                        && !genuine.is_some_and(|g| g.contains(*f))
                        && runtime_owned.iter().any(|(other, set)| !roots.contains(other) && set.contains(*f))
                })
                .cloned()
                .collect();
            for f in leaked {
                self.tables[cidx.ext_offset()].fields.remove(&f);
            }
        }

        // (b) Genuine `@field` declarations: names on the root's own (now de-leaked)
        // addon-ns `@class(es)`. These carry no runtime write and so no global, so
        // runtime scanning alone would miss them.
        let mut owned = runtime_owned.clone();
        for root in &addon_roots {
            let Some(class_names) = per_addon_class_names.get(*root) else { continue };
            let field_names: Vec<String> = class_names.iter()
                .filter_map(|cn| self.classes.get(cn))
                .flat_map(|&cidx| self.tables[cidx.ext_offset()].fields.keys().cloned())
                .collect();
            owned.get_mut(root).unwrap().extend(field_names);
        }

        // Full owned field-path chains per addon root (`ns.<a>.<b>...` → `[a, b, …]`
        // incl. the leaf). The combined table shares one sub-table per top-level
        // field name across every addon (`sub_tables` is keyed only by field name),
        // so `ns.db.*` writes from all addons pile into one `db` sub-table. To give
        // each addon its own `db`, a per-addon copy must keep only the sub-paths that
        // addon actually wrote — these chains drive that recursive filtering below.
        let mut owned_paths: HashMap<&Path, HashSet<Vec<String>>> = addon_roots.iter()
            .map(|r| (*r, HashSet::default()))
            .collect();
        for g in all_globals {
            use crate::annotations::ExternalGlobalKind::{Method, TableField};
            if g.name != crate::annotations::ADDON_NS_NAME { continue; }
            let Some(src) = &g.source_path else { continue };
            let chain: Vec<String> = match &g.kind {
                TableField(path, name, _) | Method(path, name, _) => {
                    let mut c = path.clone();
                    c.push(name.clone());
                    c
                }
                _ => continue,
            };
            if let Some(paths) = root_of(src).and_then(|root| owned_paths.get_mut(root)) {
                paths.insert(chain);
            }
        }
        // Union across all addons — a sub-field is *foreign* (safe to strip from an
        // addon that didn't write it) only when some OTHER addon wrote it. Children
        // no addon wrote at runtime (stub/`@field` shapes) are in neither set and are
        // kept, never stripped.
        let owned_all: HashSet<Vec<String>> = owned_paths.values().flatten().cloned().collect();

        let combined_local = combined_idx.ext_offset();
        let combined_fields: Vec<(String, FieldInfo)> = self.tables[combined_local]
            .fields.iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let combined_field_locs = self.field_locations
            .get(&combined_idx)
            .cloned()
            .unwrap_or_default();

        // Each addon's copy of the combined tables, for the methods defined through them.
        let mut copies_by_root: HashMap<&Path, HashMap<TableIndex, TableIndex>> = HashMap::default();
        for addon_root in &addon_roots {
            let owned_set = &owned[*addon_root];
            // The fields this addon's copy types by its own writes instead of the
            // combined table's (a sibling's) type: its explicit types and its slots.
            let mut own_typed: HashSet<String> = addon_field_types.get(*addon_root)
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            let mut copies: HashMap<TableIndex, TableIndex> = HashMap::default();
            let table_idx = TableIndex(EXT_BASE + self.tables.len());
            copies.insert(combined_idx, table_idx);
            // Reserve this addon's table slot up front: `rebuild_owned_subtable`
            // below pushes freshly-filtered sub-tables, which must land *after*
            // `table_idx` so it stays the index we record. Filled in at the end.
            self.tables.push(TableInfo::default());
            let mut table = TableInfo::default();
            let paths_this = owned_paths.get(*addon_root);

            // The fields this addon's namespace class declares (`@field`) that it
            // doesn't write: the class's declaration is this addon's field, not
            // what a sibling writes there (the reverse merge below adds it).
            let declared_only: HashSet<String> = per_addon_class_names.get(*addon_root).into_iter().flatten()
                .filter_map(|cn| self.addon_ns_class_own_fields.get(cn.as_str()))
                .flatten()
                .filter(|f| !runtime_owned.get(*addon_root).is_some_and(|own| own.contains(*f)))
                .cloned()
                .collect();
            for (field_name, field_info) in &combined_fields {
                if !owned_set.contains(field_name) || declared_only.contains(field_name) { continue; }
                // Prefer this addon's own explicit write type over the combined
                // table's cross-addon-merged type (see `addon_field_types`).
                let fi = if let Some(own) = addon_field_types.get(*addon_root).and_then(|m| m.get(field_name)) {
                    // A table materialized for this addon holds what its files write
                    // through the field, which the combined build put on the table
                    // there (a sibling's).
                    if own.materialized
                        && let (ValueType::Table(Some(t)), Some(paths_this)) = (&own.vt, paths_this)
                        && self.tables[t.ext_offset()].class_name.is_none()
                    {
                        let sources: Vec<TableIndex> = self.field_subtable(field_info).into_iter().collect();
                        self.copy_owned_children(*t, field_name, &sources, paths_this);
                    }
                    let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                    self.exprs.push(Expr::Literal(own.vt.clone()));
                    self.rekey_call_field(field_info.expr, expr_idx);
                    let mut fi = field_info.clone();
                    fi.expr = expr_idx;
                    fi.annotation = Some(own.vt.clone());
                    // The type as this addon writes it, not a sibling's declared text.
                    fi.annotation_text = own.text.clone();
                    fi
                } else if foreign_typed(addon_root, field_name)
                    && let Some(writers) = addon_field_writers.get(*addon_root).and_then(|m| m.get(field_name))
                {
                    // A sibling addon's type: this addon's copy is its own, a slot
                    // its writes there type, or — when its files write members
                    // through the field (`function ns.Util.Clamp()`) — the table
                    // holding them, as the field of an addon alone would be.
                    own_typed.insert(field_name.clone());
                    let fills = paths_this.is_some_and(|paths| paths.iter().any(|p| p.len() > 1 && p[0] == *field_name));
                    let (expr_value, annotation) = match paths_this.filter(|_| fills) {
                        Some(paths_this) => {
                            let ctors: Vec<&[(String, crate::annotations::FieldValueKind)]> = all_globals.iter()
                                .filter(|g| g.name == crate::annotations::ADDON_NS_NAME
                                    && g.source_path.as_deref().and_then(root_of) == Some(*addon_root))
                                .filter_map(|g| match &g.kind {
                                    crate::annotations::ExternalGlobalKind::TableField(path, name, crate::annotations::FieldValueKind::Table(entries))
                                        if path.is_empty() && name == field_name => Some(entries.as_slice()),
                                    _ => None,
                                })
                                .collect();
                            let sources: Vec<TableIndex> = self.addon_ns_field_tables.get(field_name).into_iter().flatten().copied()
                                .chain(self.field_subtable(field_info))
                                .collect();
                            let own = self.own_field_table(field_name, &ctors, &sources, addon_root, paths_this, &owned_all, &mut copies);
                            (ValueType::Table(Some(own)), Some(ValueType::Table(Some(own))))
                        }
                        None => (ValueType::Any, None),
                    };
                    let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                    self.exprs.push(Expr::Literal(expr_value));
                    if annotation.is_none() {
                        self.deferred_slot_fields.insert(expr_idx, crate::analysis::deferred::DeferredSlot {
                            writers: writers.clone(),
                            in_namespace: true,
                            declared_only: false,
                        });
                    }
                    FieldInfo {
                        expr: expr_idx,
                        extra_exprs: Vec::new(),
                        from_scan: annotation.is_some(),
                        annotation,
                        annotation_text: None,
                        annotation_type_raw: None,
                        lateinit: false,
                        description: None,
                        ..field_info.clone()
                    }
                } else {
                    let mut fi = field_info.clone();
                    // If the field's value is a sub-table (`ns.db = {...}` accreted
                    // from `ns.db.*` writes), rebuild a per-addon copy holding only
                    // the sub-paths this addon wrote — otherwise a sibling addon's
                    // `ns.db.foo` leaks into this addon's `self.db.` completion.
                    let sub = self.field_subtable(&fi).filter(|&sub| !self.shares_call_field_class(&fi, sub));
                    if let (Some(paths_this), Some(sub)) = (paths_this, sub) {
                        let new_sub = self.rebuild_owned_subtable(
                            sub, std::slice::from_ref(field_name), addon_root, paths_this, &owned_all, 0, &mut copies,
                        );
                        self.repoint_field_subtable(&mut fi, new_sub, addon_root);
                    }
                    fi
                };
                table.fields.insert(field_name.clone(), fi);
                // Copy the field location to the per-addon table, preferring this
                // addon's own write over the shared combined one.
                let loc = addon_field_locs.get(*addon_root).and_then(|m| m.get(field_name))
                    .or_else(|| combined_field_locs.get(field_name));
                if let Some(loc) = loc {
                    self.field_locations
                        .entry_or_default(table_idx)
                        .insert(field_name.clone(), loc.clone());
                }
            }

            self.tables[table_idx.ext_offset()] = table;
            self.addon_tables.insert(addon_root.to_path_buf(), table_idx);
            copies_by_root.insert(*addon_root, copies);

            // Merge per-addon fields into that addon's @class (like merge_addon_ns_into_classes
            // but scoped to this addon root's class names).
            if let Some(class_names) = per_addon_class_names.get(*addon_root) {
                let addon_local = table_idx.ext_offset();
                for class_name in class_names {
                    let Some(&class_idx) = self.classes.get(class_name) else { continue };
                    let class_local = class_idx.ext_offset();
                    if class_local == addon_local { continue; }
                    // Reverse: class @field → namespace (bare access sees declared fields)
                    let class_fields: Vec<(String, FieldInfo)> = self.tables[class_local]
                        .fields.iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    for (name, fi) in class_fields {
                        self.tables[addon_local].fields.entry(name).or_insert(fi);
                    }
                    // Forward: namespace fields → class (@type access sees runtime fields).
                    // For a field this addon types itself (`own_typed`),
                    // OVERWRITE any cross-addon-leaked type already folded onto this
                    // shared-by-name class table (a sibling addon's `XXX_Util` routed
                    // here by `merge_addon_ns_into_classes`' single-location match).
                    // A genuine `@field` of the class still wins (never overwritten).
                    let genuine = self.addon_ns_class_own_fields.get(class_name.as_str()).cloned().unwrap_or_default();
                    let addon_fields: Vec<(String, FieldInfo)> = self.tables[addon_local]
                        .fields.iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    for (name, fi) in addon_fields {
                        if !genuine.contains(&name) && own_typed.contains(&name) {
                            self.tables[class_local].fields.insert(name, fi);
                        } else {
                            self.tables[class_local].fields.entry(name).or_insert(fi);
                        }
                    }
                }
            }
        }

        // A class an addon types a namespace field with holds what other addons
        // write through their own same-named field (the combined build walks their
        // `ns.Util.count = 3` onto it): those members are theirs, not the class's,
        // which keeps its declared fields, what its own addons write there, and
        // what is defined in their files (`function Util.Bar()` through the class's
        // local, whose name another addon's field may share).
        let mut field_classes: HashMap<(&str, TableIndex), Vec<&Path>> = HashMap::default();
        for (root, types) in &addon_field_types {
            for (field, own) in types {
                if let ValueType::Table(Some(cls)) = own.vt
                    && !own.materialized
                    && self.tables[cls.ext_offset()].class_name.is_some()
                {
                    field_classes.entry((field.as_str(), cls)).or_default().push(*root);
                }
            }
        }
        // The members each addon defines or writes on a class directly (`function
        // Util.Bar()`, `Util.count = 1` through its local), by class name.
        let class_names: HashSet<&str> = field_classes.keys()
            .filter_map(|(_, cls)| self.tables[cls.ext_offset()].class_name.as_deref())
            .collect();
        let mut class_members: HashSet<(&str, &str, &Path)> = HashSet::default();
        for g in all_globals {
            use crate::annotations::ExternalGlobalKind::{Method, TableField};
            if !class_names.contains(g.name.as_str()) { continue; }
            let (TableField(path, name, _) | Method(path, name, _)) = &g.kind else { continue };
            if let (true, Some(root)) = (path.is_empty(), g.source_path.as_deref().and_then(root_of)) {
                class_members.insert((g.name.as_str(), name.as_str(), root));
            }
        }
        for ((field, cls), claimants) in field_classes {
            let Some(class_name) = self.tables[cls.ext_offset()].class_name.clone() else { continue };
            let foreign: Vec<String> = self.tables[cls.ext_offset()].fields.iter()
                .filter(|(child, fi)| {
                    let chain = [field.to_string(), (*child).clone()];
                    let written = |paths: &HashSet<Vec<String>>| paths.iter().any(|p| p.starts_with(&chain));
                    fi.annotation_text.is_none() && fi.annotation_type_raw.is_none()
                        && written(&owned_all)
                        && !claimants.iter().any(|root| owned_paths.get(root).is_some_and(written)
                            || class_members.contains(&(class_name.as_str(), child.as_str(), *root)))
                })
                .map(|(child, _)| child.clone())
                .collect();
            for child in foreign {
                self.tables[cls.ext_offset()].fields.remove(&child);
            }
        }

        // A method defined through the namespace has its addon's copy of its receiver
        // as its `self`, as that addon's files read the receiver: the combined table
        // holds every addon's fields.
        for i in 0..self.addon_ns_methods.len() {
            let func = self.addon_ns_methods[i];
            let self_sym = self.functions[func.ext_offset()].args[0];
            let Some(ValueType::Table(Some(receiver))) = self.symbols[self_sym.ext_offset()].versions[0].resolved_type else { continue };
            let copy = self.function_locations.get(&func)
                .and_then(|loc| file_addon_roots.get(&loc.path))
                .and_then(|root| copies_by_root.get(root.as_path()))
                .and_then(|copies| copies.get(&receiver))
                .copied();
            if let Some(copy) = copy {
                self.retype_method_receiver(func, receiver, copy);
            }
        }
    }

    /// The table an addon's namespace field `field` holds when a sibling addon types
    /// the field and this addon's files write members through it: the entries of
    /// its constructors there (`ctors`), and the members it writes, taken from the
    /// tables the combined build put them on (`sources`), sub-tables rebuilt as
    /// `rebuild_owned_subtable` does. Each source is this addon's copy's in
    /// `copies`, for the receivers of its methods.
    #[allow(clippy::too_many_arguments)] // the per-addon state `rebuild_owned_subtable` threads
    fn own_field_table(
        &mut self,
        field: &str,
        ctors: &[&[(String, crate::annotations::FieldValueKind)]],
        sources: &[TableIndex],
        addon_root: &Path,
        owned_this: &HashSet<Vec<String>>,
        owned_all: &HashSet<Vec<String>>,
        copies: &mut HashMap<TableIndex, TableIndex>,
    ) -> TableIndex {
        let raw = TableIndex(EXT_BASE + self.tables.len());
        self.tables.push(TableInfo::default());
        // Its constructors' entries are its own, though no path records them.
        let mut owned_this = owned_this.clone();
        for entries in ctors {
            populate_table_fields(
                raw.ext_offset(), entries, &mut self.tables, &mut self.exprs,
                &mut self.number_literals, &mut self.string_literals, &mut Vec::new(), false,
            );
            owned_this.extend(entries.iter().map(|(name, _)| vec![field.to_string(), name.clone()]));
        }
        self.copy_owned_children(raw, field, sources, &owned_this);
        let own = self.rebuild_owned_subtable(raw, &[field.to_string()], addon_root, &owned_this, owned_all, 0, copies);
        for &source in sources {
            copies.insert(source, own);
        }
        own
    }

    /// Put on `to` the members an addon writes through its namespace field `field`
    /// (`owned_this`), each from the first of `sources` holding it, with its location.
    fn copy_owned_children(&mut self, to: TableIndex, field: &str, sources: &[TableIndex], owned_this: &HashSet<Vec<String>>) {
        let children: HashSet<&String> = owned_this.iter()
            .filter(|p| p.len() > 1 && p[0] == field)
            .map(|p| &p[1])
            .collect();
        for child in children {
            let Some((source, fi)) = sources.iter()
                .find_map(|&source| Some((source, self.tables[source.ext_offset()].fields.get(child)?.clone())))
            else { continue };
            self.tables[to.ext_offset()].fields.insert(child.clone(), fi);
            if let Some(loc) = self.field_locations.get(&source).and_then(|locs| locs.get(child)).cloned() {
                self.field_locations.entry_or_default(to).insert(child.clone(), loc);
            }
        }
    }

    /// A write's declared type (`---@type`, `---@class`), its structure
    /// (`T[]`, `table<K, V>`, `{field: type}`, `fun(...)`) materialized.
    fn resolve_declared_type(&mut self, at: &AnnotationType) -> Option<ValueType> {
        Self::resolve_annotation_gen(at, &[], &mut FnBuildCtx {
            scopes: &mut self.scopes,
            symbols: &mut self.symbols,
            functions: &mut self.functions,
            tables: &mut self.tables,
            exprs: &mut self.exprs,
            classes: &self.classes,
            aliases: &self.aliases,
            parameterized_aliases: &self.parameterized_aliases,
            instantiations: Default::default(),
        })
    }

    /// Point a field at a freshly-rebuilt sub-table (the per-addon isolation copy),
    /// replacing its `expr` and keeping `annotation` in sync. An inferred table-literal
    /// field (`ns.db = {}`) carries the same `Table(Some(idx))` in both `expr` and
    /// `annotation`; type resolution reads the annotation, so leaving it pointed at the
    /// pre-filter combined sub-table would leak a sibling addon's `ns.db.*` children.
    fn repoint_field_subtable(&mut self, fi: &mut FieldInfo, new_sub: TableIndex, addon_root: &Path) {
        let new_expr = ExprId(EXT_BASE + self.exprs.len());
        self.exprs.push(Expr::Literal(ValueType::Table(Some(new_sub))));
        self.rekey_call_field(fi.expr, new_expr);
        self.rekey_table_field(fi.expr, new_expr, addon_root);
        self.rekey_slot_field(fi.expr, new_expr, addon_root);
        fi.expr = new_expr;
        if matches!(fi.annotation, Some(ValueType::Table(Some(_)))) {
            fi.annotation = Some(ValueType::Table(Some(new_sub)));
        }
    }

    /// Register `new`, a per-addon copy's expr, for the calls the field `old` is
    /// harvested from (`deferred_call_fields`).
    fn rekey_call_field(&mut self, old: ExprId, new: ExprId) {
        if let Some(calls) = self.deferred_call_fields.get(&old).cloned() {
            self.deferred_call_fields.insert(new, calls);
        }
    }

    /// Register `new`, the expr of `addon_root`'s copy of the field `old`, for the
    /// files of that addon writing it (`deferred_table_fields`).
    fn rekey_table_field(&mut self, old: ExprId, new: ExprId, addon_root: &Path) {
        let Some(paths) = self.deferred_table_fields.get(&old) else { return };
        let own: Vec<PathBuf> = paths.iter().filter(|p| p.starts_with(addon_root)).cloned().collect();
        if !own.is_empty() {
            self.deferred_table_fields.insert(new, own);
        }
    }

    /// Register `new`, the expr of `addon_root`'s copy of the slot field `old`, as
    /// that slot, written by the files of that addon writing it
    /// (`deferred_slot_fields`).
    fn rekey_slot_field(&mut self, old: ExprId, new: ExprId, addon_root: &Path) {
        let Some(slot) = self.deferred_slot_fields.get(&old) else { return };
        let writers: Vec<PathBuf> = slot.writers.iter().filter(|p| p.starts_with(addon_root)).cloned().collect();
        if !writers.is_empty() {
            let slot = crate::analysis::deferred::DeferredSlot { writers, ..slot.clone() };
            self.deferred_slot_fields.insert(new, slot);
        }
    }

    /// Whether the per-addon copy of `fi`, whose value is the table `sub`, keeps it:
    /// a field written calls whose value is a class's own table, which only the
    /// class itself matches in the harvested type (an instance table is copied — its
    /// `instance_class` still names the class).
    fn shares_call_field_class(&self, fi: &FieldInfo, sub: TableIndex) -> bool {
        self.deferred_call_fields.contains_key(&fi.expr)
            && self.tables[sub.ext_offset()].class_name.as_ref().is_some_and(|name| self.classes.get(name) == Some(&sub))
    }

    /// Resolve a field's value to a sub-table index, when its expr is an external
    /// `Table(Some(idx))` literal. Centralizes the direct `self.exprs` arena read
    /// shared by the per-addon table build and `rebuild_owned_subtable`.
    fn field_subtable(&self, fi: &FieldInfo) -> Option<TableIndex> {
        if !fi.expr.is_external() {
            return None;
        }
        match &self.exprs[fi.expr.ext_offset()] {
            Expr::Literal(ValueType::Table(Some(s))) => Some(*s),
            _ => None,
        }
    }

    /// Clone a shared namespace sub-table (`ns.db` and below), keeping only the
    /// sub-fields the current addon wrote and recursing into nested sub-tables.
    /// A child is dropped only when a *foreign* addon wrote it and this one did
    /// not; a child no addon wrote at runtime (a stub/`@field` shape) is kept
    /// (`owned_all` distinguishes the two). Returns the new sub-table's index.
    /// `prefix` is this sub-table's path under the namespace root (e.g. `["db"]`);
    /// recursion is depth-bounded so a cyclic `Table` reference can't loop forever.
    #[allow(clippy::too_many_arguments)] // threads the recursion's per-addon state; bundling adds indirection
    fn rebuild_owned_subtable(
        &mut self,
        combined_sub_idx: TableIndex,
        prefix: &[String],
        addon_root: &Path,
        owned_this: &HashSet<Vec<String>>,
        owned_all: &HashSet<Vec<String>>,
        depth: u32,
        copies: &mut HashMap<TableIndex, TableIndex>,
    ) -> TableIndex {
        const MAX_DEPTH: u32 = 8;
        let mut table = self.tables[combined_sub_idx.ext_offset()].clone();
        let child_names: Vec<String> = table.fields.keys().cloned().collect();
        for name in child_names {
            let mut child_path = prefix.to_vec();
            child_path.push(name.clone());
            let this_owns = owned_this.iter().any(|p| p.starts_with(child_path.as_slice()));
            if !this_owns {
                // Strip the child only if a sibling addon claims it; keep
                // otherwise (belongs to no addon → not cross-addon leakage).
                if owned_all.iter().any(|p| p.starts_with(child_path.as_slice())) {
                    table.fields.remove(&name);
                }
                continue;
            }
            if depth >= MAX_DEPTH { continue; }
            let child_sub = table.fields.get(&name)
                .and_then(|fi| self.field_subtable(fi).filter(|&sub| !self.shares_call_field_class(fi, sub)));
            if let Some(child_sub) = child_sub {
                let new_child = self.rebuild_owned_subtable(child_sub, &child_path, addon_root, owned_this, owned_all, depth + 1, copies);
                let mut fi = table.fields.remove(&name).unwrap();
                self.repoint_field_subtable(&mut fi, new_child, addon_root);
                table.fields.insert(name, fi);
            }
        }
        let new_idx = TableIndex(EXT_BASE + self.tables.len());
        // Carry over go-to-definition locations for the fields we kept.
        if let Some(locs) = self.field_locations.get(&combined_sub_idx).cloned() {
            let kept: HashMap<String, ExternalLocation> = locs.into_iter()
                .filter(|(k, _)| table.fields.contains_key(k))
                .collect();
            if !kept.is_empty() {
                self.field_locations.insert(new_idx, kept);
            }
        }
        self.tables.push(table);
        copies.insert(combined_sub_idx, new_idx);
        new_idx
    }

    /// Retype the implicit `self` of the method `func`, typed as table `from`, as `to`.
    fn retype_method_receiver(&mut self, func: FunctionIndex, from: TableIndex, to: TableIndex) {
        let self_sym = self.functions[func.ext_offset()].args[0];
        let ver = &mut self.symbols[self_sym.ext_offset()].versions[0];
        if ver.resolved_type == Some(ValueType::Table(Some(from))) {
            ver.resolved_type = Some(ValueType::Table(Some(to)));
        }
    }

    /// Look up the per-addon namespace table for a file, given its addon root.
    pub fn addon_table_for_root(&self, addon_root: Option<&Path>) -> Option<TableIndex> {
        addon_root.and_then(|root| self.addon_tables.get(root)).copied()
    }

    pub fn resolve_annotation(
        at: &AnnotationType,
        classes: &HashMap<String, TableIndex>,
        aliases: &HashMap<String, ValueType>,
        param_aliases: &HashMap<String, (Vec<String>, AnnotationType)>,
    ) -> Option<ValueType> {
        Self::resolve_annotation_expanding(at, classes, aliases, param_aliases, &mut Default::default())
    }

    fn resolve_annotation_expanding(
        at: &AnnotationType,
        classes: &HashMap<String, TableIndex>,
        aliases: &HashMap<String, ValueType>,
        param_aliases: &HashMap<String, (Vec<String>, AnnotationType)>,
        instantiations: &mut crate::annotations::Instantiations,
    ) -> Option<ValueType> {
        // Handle NonNil by recursing on inner type (so Parameterized etc. get proper handling)
        if let AnnotationType::NonNil(inner) = at {
            return Self::resolve_annotation_expanding(inner, classes, aliases, param_aliases, instantiations);
        }
        if let Some(inner) = at.secret_arg() {
            return Self::resolve_annotation_expanding(inner, classes, aliases, param_aliases, instantiations)
                .map(ValueType::secret_of);
        }
        // Handle parameterized alias instantiation (e.g. MyAlias<string, number>)
        if let AnnotationType::Parameterized(base, args) = at
            && let Some((type_params, body)) = param_aliases.get(base)
                && type_params.len() == args.len() {
                    let substituted = crate::annotations::substitute_alias_type_params(body, type_params, args);
                    if !instantiations.enter(base, args) {
                        return crate::annotations::resolve_annotation_type(&substituted, &[], classes, aliases);
                    }
                    let vt = Self::resolve_annotation_expanding(&substituted, classes, aliases, param_aliases, instantiations);
                    instantiations.exit();
                    return vt;
                }
        crate::annotations::resolve_annotation_type(at, &[], classes, aliases)
    }

    /// The type an annotation gives a workspace or stub declaration, wherever it
    /// is written (`@field`, a `table<K, V>` class parent, `@param`, `@return`,
    /// `@type`, an `@alias` body, …): creates the `TableInfo`/`Function` entries the
    /// structure needs (`T[]`, `table<K, V>`, `{a: T}`, `fun(...)`) at any depth. A
    /// name resolves to its class or to the alias's registered type, which is its
    /// body resolved here (`register_classes_and_aliases`). The ext counterpart of
    /// the per-file `Analysis::resolve_annotation_type_mut_gen`.
    fn resolve_annotation_gen(
        at: &AnnotationType,
        generics: &[(String, Option<String>)],
        ctx: &mut FnBuildCtx,
    ) -> Option<ValueType> {
        match at {
            AnnotationType::Fun(params, returns, is_vararg) => {
                return Some(Self::materialize_fun_type(params, returns, *is_vararg, generics, DefNode::DUMMY, ctx));
            }
            AnnotationType::Parameterized(base, args) => {
                // Parameterized alias instantiation (e.g. MyAlias<string, number>)
                if let Some((type_params, body)) = ctx.parameterized_aliases.get(base)
                    && type_params.len() == args.len() {
                        let substituted = crate::annotations::substitute_alias_type_params(body, type_params, args);
                        if !ctx.instantiations.enter(base, args) {
                            return crate::annotations::resolve_annotation_type(&substituted, generics, ctx.classes, ctx.aliases);
                        }
                        let vt = Self::resolve_annotation_gen(&substituted, generics, ctx);
                        ctx.instantiations.exit();
                        return vt;
                    }
                if let Some(inner) = at.secret_arg() {
                    return Self::resolve_annotation_gen(inner, generics, ctx).map(ValueType::secret_of);
                }
                if crate::annotations::is_generic_projection(at, generics) {
                    return Some(ValueType::Any);
                }
                if let Some(vt) = Self::instantiate_map_class(base, args, generics, ctx)
                    .or_else(|| Self::instantiate_nested_class(base, args, generics, ctx))
                {
                    return Some(vt);
                }
                if base == "table" && args.len() == 2 {
                    let key_vt = Self::resolve_nested_annotation(&args[0], generics, ctx);
                    let val_vt = Self::resolve_nested_annotation(&args[1], generics, ctx);
                    if key_vt.is_some() || val_vt.is_some() {
                        let table_idx = TableIndex(EXT_BASE + ctx.tables.len());
                        ctx.tables.push(TableInfo {
                            key_type: key_vt,
                            value_type_annotated: val_vt.is_some(),
                            value_type: val_vt,
                            is_explicit_map: true,
                            ..Default::default()
                        });
                        return Some(ValueType::Table(Some(table_idx)));
                    }
                }
            }
            AnnotationType::Array(inner) => {
                let Some(elem_vt) = Self::resolve_nested_annotation(inner, generics, ctx) else {
                    return Some(ValueType::Table(None));
                };
                let table_idx = TableIndex(EXT_BASE + ctx.tables.len());
                ctx.tables.push(TableInfo {
                    key_type: Some(ValueType::Number),
                    value_type: Some(elem_vt),
                    value_type_annotated: true,
                    ..Default::default()
                });
                return Some(ValueType::Table(Some(table_idx)));
            }
            AnnotationType::TableLiteral(fields) => {
                let table_idx = TableIndex(EXT_BASE + ctx.tables.len());
                ctx.tables.push(TableInfo::default());
                for (name, field_ann) in fields {
                    let Some(vt) = Self::resolve_nested_annotation(field_ann, generics, ctx) else { continue };
                    if crate::annotations::is_index_entry(name) {
                        crate::annotations::apply_index_entry(&mut ctx.tables[table_idx.ext_offset()], name, vt);
                        continue;
                    }
                    let expr_id = ExprId(EXT_BASE + ctx.exprs.len());
                    ctx.exprs.push(Expr::Literal(vt.clone()));
                    ctx.tables[table_idx.ext_offset()].fields.insert(name.clone(), FieldInfo {
                        expr: expr_id,
                        visibility: crate::annotations::Visibility::Public,
                        annotation: Some(vt),
                        annotation_text: None,
                        extra_exprs: Vec::new(),
                        annotation_type_raw: Some(field_ann.clone()),
                        lateinit: false,
                        def_range: None,
                        flavor_guard: 0,
                        description: None,
                        from_scan: false,
                    });
                }
                return Some(ValueType::Table(Some(table_idx)));
            }
            AnnotationType::NonNil(inner) => return Self::resolve_annotation_gen(inner, generics, ctx),
            // A bare name may be a variadic generic (`...M`).
            AnnotationType::VarArgs(inner) if !matches!(**inner, AnnotationType::Simple(_)) => {
                return Self::resolve_annotation_gen(inner, generics, ctx);
            }
            AnnotationType::Union(parts) => {
                let drop_projections = crate::annotations::union_drops_projections(parts, generics);
                let considered: Vec<&AnnotationType> = parts.iter()
                    .filter(|p| !drop_projections || !crate::annotations::is_generic_projection(p, generics))
                    .collect();
                let converted: Vec<ValueType> = considered.iter()
                    .filter_map(|p| Self::resolve_annotation_gen(p, generics, ctx)).collect();
                return crate::annotations::union_of_resolved(considered.len(), converted);
            }
            AnnotationType::Intersection(parts) => {
                let converted: Vec<ValueType> = parts.iter()
                    .filter_map(|p| Self::resolve_annotation_gen(p, generics, ctx)).collect();
                return match converted.len() {
                    0 => None,
                    1 => converted.into_iter().next(),
                    _ => Some(ValueType::Intersection(converted)),
                };
            }
            _ => {}
        }
        crate::annotations::resolve_annotation_type(at, generics, ctx.classes, ctx.aliases)
    }

    /// The key and value types a class with the type params `generics` gets from
    /// its parent `parent_name`: a `table<K, V>`'s, or an instantiated map
    /// class's (`---@class Scores : Dict<string, number>`).
    pub fn resolve_parent_map_types(
        parent_name: &str,
        generics: &[(String, Option<String>)],
        ctx: &mut FnBuildCtx,
    ) -> Option<(ValueType, ValueType)> {
        if !parent_name.contains('<') { return None; }
        let AnnotationType::Parameterized(base, args) = crate::annotations::parse_type(parent_name) else { return None };
        if base == "table" && args.len() == 2 {
            let key_vt = Self::resolve_nested_annotation(&args[0], generics, ctx)?;
            let value_vt = Self::resolve_nested_annotation(&args[1], generics, ctx)?;
            return Some((key_vt, value_vt));
        }
        let (_, key_vt, value_vt) = Self::instantiate_map_signature(&base, &args, generics, ctx)?;
        Some((key_vt?, value_vt?))
    }

    /// For a generic class with a map signature (`TableInfo::map_signature`),
    /// the class and the key and value types of its instantiation `base<args>`.
    fn instantiate_map_signature(
        base: &str,
        args: &[AnnotationType],
        generics: &[(String, Option<String>)],
        ctx: &mut FnBuildCtx,
    ) -> Option<(TableIndex, Option<ValueType>, Option<ValueType>)> {
        let &class_idx = ctx.classes.get(base)?;
        let class = &ctx.tables[class_idx.ext_offset()];
        let (key, value) = class.map_signature.as_deref()?;
        if class.class_type_params.len() != args.len() { return None; }
        let key = crate::annotations::substitute_alias_type_params(key, &class.class_type_params, args);
        let value = crate::annotations::substitute_alias_type_params(value, &class.class_type_params, args);
        if !ctx.instantiations.enter(base, args) {
            return Some((class_idx, None, None));
        }
        let key_vt = Self::resolve_nested_annotation(&key, generics, ctx);
        let value_vt = Self::resolve_nested_annotation(&value, generics, ctx);
        ctx.instantiations.exit();
        Some((class_idx, key_vt, value_vt))
    }

    /// `base<args>` for a generic class with a map signature: a table of the
    /// class (its members are the class's) keyed and valued by the signature
    /// with `args` substituted. The ext counterpart of
    /// `Analysis::instantiate_map_class`.
    fn instantiate_map_class(
        base: &str,
        args: &[AnnotationType],
        generics: &[(String, Option<String>)],
        ctx: &mut FnBuildCtx,
    ) -> Option<ValueType> {
        let (class_idx, key_type, value_type) = Self::instantiate_map_signature(base, args, generics, ctx)?;
        if key_type.is_none() && value_type.is_none() {
            return Some(ValueType::Table(Some(class_idx)));
        }
        let type_args = if ctx.instantiations.enter(base, args) {
            let type_args = args.iter()
                .map(|arg| Self::resolve_nested_annotation(arg, generics, ctx).unwrap_or(ValueType::Any))
                .collect();
            ctx.instantiations.exit();
            type_args
        } else {
            vec![ValueType::Any; args.len()]
        };
        let instance = TableInfo {
            value_type_annotated: value_type.is_some(),
            key_type,
            value_type,
            ..ctx.tables[class_idx.ext_offset()].instance(class_idx, type_args)
        };
        let table_idx = TableIndex(EXT_BASE + ctx.tables.len());
        ctx.tables.push(instance);
        Some(ValueType::Table(Some(table_idx)))
    }

    /// The type of an annotation that is part of another's. The ext counterpart of
    /// `Analysis::resolve_nested_annotation`.
    fn resolve_nested_annotation(
        at: &AnnotationType,
        generics: &[(String, Option<String>)],
        ctx: &mut FnBuildCtx,
    ) -> Option<ValueType> {
        ctx.instantiations.nesting += 1;
        let vt = Self::resolve_annotation_gen(at, generics, ctx);
        ctx.instantiations.nesting -= 1;
        vt
    }

    /// `base<args>` for a generic class inside another type. The ext counterpart of
    /// `Analysis::instantiate_nested_class`.
    fn instantiate_nested_class(
        base: &str,
        args: &[AnnotationType],
        generics: &[(String, Option<String>)],
        ctx: &mut FnBuildCtx,
    ) -> Option<ValueType> {
        if ctx.instantiations.nesting == 0 {
            return None;
        }
        let &class = ctx.classes.get(base)?;
        let params = ctx.tables[class.ext_offset()].class_type_params.len();
        if params == 0 || params != args.len() {
            return None;
        }
        let args: Vec<ValueType> = args.iter()
            .map(|arg| Self::resolve_nested_annotation(arg, generics, ctx).unwrap_or(ValueType::Any))
            .collect();
        if let Some(idx) = ctx.instantiations.instance(class, &args) {
            return Some(ValueType::Table(Some(idx)));
        }
        let idx = TableIndex(EXT_BASE + ctx.tables.len());
        let instance = ctx.tables[class.ext_offset()].instance(class, args.clone());
        ctx.tables.push(instance);
        ctx.instantiations.instances.entry(class).or_default().push((args, idx));
        Some(ValueType::Table(Some(idx)))
    }

    /// Create a Function entry from an inline fun() annotation type.
    fn materialize_fun_type(
        params: &[crate::annotations::ParamInfo],
        returns: &[AnnotationType],
        is_vararg: bool,
        generics: &[(String, Option<String>)],
        dummy_node: DefNode,
        ctx: &mut FnBuildCtx,
    ) -> ValueType {
        let func_scope_local = ctx.scopes.len();
        let func_scope = ScopeIndex(EXT_BASE + func_scope_local);
        ctx.scopes.push(Scope { parent: Some(ScopeIndex(0)), symbols: HashMap::default(), creation_order: 0, is_loop: false });

        let mut arg_symbols = Vec::new();
        let mut param_annotations = Vec::new();
        let mut param_optional = Vec::new();
        let mut vararg_proj: Option<crate::types::ProjectionKind> = None;
        let mut vararg_ann: Option<AnnotationType> = None;
        let generic_names_owned: Vec<String> = generics.iter().map(|(n, _)| n.clone()).collect();
        for p in params {
            if p.name == "..." {
                vararg_ann = Some(p.typ.clone());
                // Detect `params<F>` projection on vararg slot when F is a generic
                if let Some(proj) = crate::annotations::match_projection(&p.typ, &generic_names_owned) {
                    vararg_proj = Some(proj);
                }
                continue;
            }
            let resolved = Self::resolve_nested_annotation(&p.typ, generics, ctx)
                .map(|vt| if p.optional { ValueType::union(vt, ValueType::Nil) } else { vt });
            let sym_idx = SymbolIndex(EXT_BASE + ctx.symbols.len());
            ctx.symbols.push(Symbol {
                id: SymbolIdentifier::Name(p.name.clone()),
                scope_idx: func_scope,
                versions: vec![SymbolVersion { def_node: dummy_node, type_source: None, resolved_type: resolved, type_args: Vec::new(), created_in_scope: func_scope, creation_order: 0, original_type_source: None }],
                flavor_guard: 0,
                flavors: 0,
            });
            ctx.scopes[func_scope_local].symbols.insert(SymbolIdentifier::Name(p.name.clone()), sym_idx);
            arg_symbols.push(sym_idx);
            param_annotations.push(p.typ.clone());
            param_optional.push(p.optional);
        }
        let event_params_info = vararg_ann.as_ref()
            .and_then(|typ| crate::annotations::detect_event_params(typ, &param_annotations, &generic_names_owned));

        let mut has_vararg_return = returns.last().is_some_and(|r| matches!(r, AnnotationType::VarArgs(_)));

        // Handle tuple-union / single-tuple returns in `fun(): (A, B) | (C, D)`.
        let is_tuple_form = returns.len() == 1
            && crate::annotations::annotation_is_tuple_form(&returns[0]);
        let (return_annotations, return_annotations_raw, return_labels, synth_overloads) = if is_tuple_form {
            let cases = crate::annotations::tuple_form_cases(&returns[0]);
            if cases.iter().any(|(p, _)| {
                matches!(p.last().map(|tp| &tp.typ), Some(AnnotationType::VarArgs(_)))
            }) {
                has_vararg_return = true;
            }
            crate::annotations::lower_tuple_form_cases(&cases, |at| {
                Self::resolve_nested_annotation(at, generics, ctx)
            })
        } else {
            // An unresolvable slot stays an `any` one (see the per-file
            // `Analysis::materialize_fun_type`).
            let vts: Vec<ValueType> = returns.iter()
                .map(|rt| Self::resolve_nested_annotation(rt, generics, ctx).unwrap_or(ValueType::Any))
                .collect();
            (vts, returns.to_vec(), Vec::new(), Vec::new())
        };

        // Detect `returns<F>` projections in return annotations
        let mut ret_projections: crate::collections::HashMap<usize, crate::types::ProjectionKind> = crate::collections::HashMap::default();
        if !generic_names_owned.is_empty() {
            for (i, rt) in returns.iter().enumerate() {
                match crate::annotations::match_projection(rt, &generic_names_owned) {
                    Some(crate::types::ProjectionKind::Params(_)) => {}
                    Some(proj @ crate::types::ProjectionKind::Return(..)) => {
                        ret_projections.insert(i, proj);
                    }
                    None => {}
                }
            }
        }

        // If we have a vararg projection, the fun() is effectively vararg
        let effective_is_vararg = is_vararg || vararg_proj.is_some();

        // Taken after the params and returns resolve: a `fun(...)` among them is
        // pushed first.
        let func_idx = FunctionIndex(EXT_BASE + ctx.functions.len());
        ctx.functions.push(Function {
            def_node: dummy_node,
            scope: func_scope,
            args: arg_symbols,
            rets: Vec::new(),
            return_annotations,
            return_annotations_raw,
            return_labels,
            return_descriptions: Vec::new(),
            overloads: synth_overloads,
            doc: None,
            deprecated: false,
            deprecated_message: None,
            nodiscard: false,
            noreturn: false,
            generics: Vec::new(),
            generic_constraints_raw: Vec::new(),
            param_annotations: param_annotations.to_vec(),
            param_descriptions: Vec::new(),
            defclass: None,
            defclass_parent: None,
            is_vararg: effective_is_vararg,
            vararg_annotation: vararg_ann,

            vararg_description: None,
            param_optional,
            returns_self: false,
            explicit_void_return: returns.is_empty(),
            implicit_nil_return: false,

            constructor: false,
            builds_field: None,
            built_name: None,
            built_extends: false,
            returns_built: false,
            returns_built_parent: None,
            type_narrows: None,
            type_narrows_class: None,
            returns_class_name: false,
            returns_enum: false,
            secret: None,
            has_vararg_return,
            see: Vec::new(),
            flavors: 0,
            flavor_guard: 0,
            return_projections: ret_projections,
            vararg_projection: vararg_proj, event_params: event_params_info,
            narrows_arg: None,
            stores_into: None,
            element_returns: Vec::new(),
            requires_constraints: Vec::new(),
            returns_self_type_args: None,
            inferred_guard: None,
            filled_params: Vec::new(),
        });
        ValueType::Function(Some(func_idx))
    }

    /// Build a Function entry. All returned indices use EXT_BASE so they're
    /// directly usable in the global index space without per-file adjustment.
    ///
    /// `meta` carries the annotation-derived function metadata; `ctx` bundles the
    /// IR arenas and the class/alias registries the build writes into.
    fn build_function(meta: FnMeta, ctx: &mut FnBuildCtx) -> FunctionIndex {
        let FnMeta {
            params,
            returns,
            return_names,
            return_descriptions,
            overload_sigs,
            doc,
            see,
            deprecated,
            deprecated_message,
            nodiscard,
            noreturn,
            defclass,
            defclass_parent,
            generic_annotations,
            builds_field_raw,
            built_name_raw,
            built_extends,
            type_narrows_raw,
            type_narrows_class_raw,
            returns_class_name_raw,
            returns_enum_raw,
            secret_raw,
            narrows_arg_raw,
            stores_into_raw,
            requires_raw,
            is_colon,
            self_param,
            owner_class_name,
            class_type_params,
            implicit_nil_return,
            flavors_mask,
            flavor_guard_mask,
            inferred_guard,
            filled_params,
            dummy_node,
        } = meta;
        let func_scope_local = ctx.scopes.len();
        let func_scope = ScopeIndex(EXT_BASE + func_scope_local);
        ctx.scopes.push(Scope {
            parent: Some(ScopeIndex(0)),
            symbols: HashMap::default(),
            creation_order: 0,
            is_loop: false,
        });

        // Build effective generics early so param/return resolution sees class type params.
        let class_tp_constraints: Vec<Option<String>> = owner_class_name
            .and_then(|name| ctx.classes.get(name))
            .map(|&idx| {
                let local = idx.ext_offset();
                if local < ctx.tables.len() { ctx.tables[local].class_type_param_constraints.clone() } else { Vec::new() }
            })
            .unwrap_or_default();
        let mut effective_generic_annotations: Vec<(String, Option<String>)> = generic_annotations.to_vec();
        for (i, tp) in class_type_params.iter().enumerate() {
            if !effective_generic_annotations.iter().any(|(n, _)| n == tp) {
                let constraint = class_tp_constraints.get(i).cloned().flatten();
                effective_generic_annotations.push((tp.clone(), constraint));
            }
        }
        effective_generic_annotations.extend(crate::annotations::built_generic(returns));
        let generic_annotations = effective_generic_annotations.as_slice();
        let mut arg_symbols = Vec::new();
        // Inject implicit self param for colon-defined methods, matching
        // insert_function_definition in build_ir.rs.  Without this, dot-calls
        // to stub colon methods (e.g. GameTooltip.Show(frame)) would report a
        // false-positive redundant-parameter diagnostic.
        if is_colon {
            let self_type = self_param.and_then(|p| Self::resolve_annotation_gen(&p.typ, generic_annotations, ctx)
                .map(|vt| if p.optional { ValueType::union(vt, ValueType::Nil) } else { vt }));
            let sym_idx = SymbolIndex(EXT_BASE + ctx.symbols.len());
            ctx.symbols.push(Symbol {
                id: SymbolIdentifier::Name("self".to_string()),
                scope_idx: func_scope,
                versions: vec![SymbolVersion {
                    def_node: dummy_node,
                    type_source: None,
                    resolved_type: self_type,
                    type_args: Vec::new(),
                    created_in_scope: func_scope,
                    creation_order: 0,
                    original_type_source: None,
                }],
                flavor_guard: 0,
                flavors: 0,
            });
            ctx.scopes[func_scope_local].symbols.insert(
                SymbolIdentifier::Name("self".to_string()), sym_idx,
            );
            arg_symbols.push(sym_idx);
        }
        let mut has_vararg_param = false;
        for p in params {
            if p.name == "..." {
                has_vararg_param = true;
                continue;
            }
            let resolved = Self::resolve_annotation_gen(&p.typ, generic_annotations, ctx)
                .map(|vt| if p.optional { ValueType::union(vt, ValueType::Nil) } else { vt });
            let sym_idx = SymbolIndex(EXT_BASE + ctx.symbols.len());
            ctx.symbols.push(Symbol {
                id: SymbolIdentifier::Name(p.name.clone()),
                scope_idx: func_scope,
                versions: vec![SymbolVersion {
                    def_node: dummy_node,
                    type_source: None,
                    resolved_type: resolved,
                    type_args: Vec::new(),
                    created_in_scope: func_scope,
                    creation_order: 0,
                    original_type_source: None,
                }],
                flavor_guard: 0,
                flavors: 0,
            });
            ctx.scopes[func_scope_local].symbols.insert(
                SymbolIdentifier::Name(p.name.clone()), sym_idx,
            );
            arg_symbols.push(sym_idx);
        }

        let returns_self_type_args = returns.iter().find_map(|rt| {
            if let AnnotationType::Parameterized(name, args) = rt
                && name == "self"
            {
                return Some(args.clone());
            }
            None
        });
        // Only set returns_self when `self` is the sole return annotation.
        // When `self` appears alongside other returns, it should be resolved
        // as the class type and included in the normal return_annotations list.
        let has_non_self_returns = returns.iter().any(|rt| {
            !matches!(rt, AnnotationType::Simple(s) if s == "self" || s == "built" || s.starts_with("built:"))
            && !matches!(rt, AnnotationType::Parameterized(name, _) if name == "self")
        });
        let returns_self = !has_non_self_returns
            && (returns_self_type_args.is_some()
                || returns.iter().any(|rt| matches!(rt, AnnotationType::Simple(s) if s == "self")));
        let returns_built_entry = returns.iter().find(|rt| matches!(rt, AnnotationType::Simple(s) if s == "built" || s.starts_with("built:")));
        let returns_built = returns_built_entry.is_some();
        let returns_built_parent = returns_built_entry.and_then(|rt| {
            if let AnnotationType::Simple(s) = rt {
                s.strip_prefix("built:").map(|p| p.to_string())
            } else { None }
        });
        // When self is the sole return, filter it out (handled via returns_self flag).
        // When mixed with other returns, keep it and resolve as the class type name.
        let non_self_returns: Vec<&AnnotationType> = returns.iter()
            .filter(|rt| !matches!(rt, AnnotationType::Simple(s) if s == "built" || s.starts_with("built:")))
            .filter(|rt| {
                if !has_non_self_returns {
                    // self is the sole return, filter it out
                    !matches!(rt, AnnotationType::Simple(s) if s == "self")
                    && !matches!(rt, AnnotationType::Parameterized(name, _) if name == "self")
                } else {
                    true // keep self — it will be resolved as the class type
                }
            })
            .collect();

        // Detect tuple-union / single-tuple return form.
        let is_tuple_form = non_self_returns.len() == 1
            && crate::annotations::annotation_is_tuple_form(non_self_returns[0]);
        let tuple_ret = if is_tuple_form {
            let cases = crate::annotations::tuple_form_cases(non_self_returns[0]);
            let vararg_tail = cases.iter().any(|(p, _)| {
                matches!(p.last().map(|tp| &tp.typ), Some(AnnotationType::VarArgs(_)))
            });
            let (col_vts, col_raws, labels, overloads) =
                crate::annotations::lower_tuple_form_cases(&cases, |at| {
                    Self::resolve_annotation_gen(at, generic_annotations, ctx)
                });
            TupleFormReturnData {
                return_annotations: col_vts, labels, descriptions: Vec::new(), overloads,
                raw_override: Some(col_raws), has_vararg_tail: vararg_tail,
            }
        } else {
            let mut vts = Vec::new();
            let mut labels = Vec::new();
            let mut descriptions = Vec::new();
            for (i, rt) in returns.iter().enumerate() {
                if matches!(rt, AnnotationType::Simple(s) if s == "built" || s.starts_with("built:")) {
                    continue;
                }
                // When self/self<X> is the sole return, skip it (handled via returns_self flag).
                // When mixed with other returns, resolve as the class type.
                if matches!(rt, AnnotationType::Simple(s) if s == "self")
                    || matches!(rt, AnnotationType::Parameterized(name, _) if name == "self")
                {
                    if !has_non_self_returns {
                        continue;
                    }
                    // Resolve self as the owner class type
                    if let Some(class_name) = owner_class_name {
                        let class_type = AnnotationType::Simple(class_name.to_string());
                        if let Some(vt) = Self::resolve_annotation_gen(&class_type, generic_annotations, ctx) {
                            vts.push(vt);
                            labels.push(return_names.get(i).cloned().flatten());
                            descriptions.push(return_descriptions.get(i).cloned().flatten());
                        }
                    }
                    continue;
                }
                if let Some(vt) = Self::resolve_annotation_gen(rt, generic_annotations, ctx) {
                    vts.push(vt);
                    labels.push(return_names.get(i).cloned().flatten());
                    descriptions.push(return_descriptions.get(i).cloned().flatten());
                }
            }
            TupleFormReturnData {
                return_annotations: vts, labels, descriptions, overloads: Vec::new(),
                raw_override: None, has_vararg_tail: false,
            }
        };

        // Build overloads BEFORE computing func_idx, since materialize_fun_type
        // may push new Function entries that would shift the index.
        let overloads: Vec<ResolvedOverload> = overload_sigs.iter().map(|sig| {
            let params = sig.params.iter().map(|p| {
                crate::types::ResolvedOverloadParam {
                    name: p.name.clone(),
                    typ: Self::resolve_annotation_gen(&p.typ, generic_annotations, ctx),
                    optional: p.optional,
                }
            }).collect();
            let (non_self_returns, returns_self_type_args) =
                crate::annotations::extract_overload_self_return(&sig.returns);
            // Build `returns` and `returns_raw` under ONE filter so they stay
            // index-aligned (the consumer reads both by the same ret_index).
            // A `map`-only returns_raw would keep entries that `returns` dropped
            // when resolution returned None, desyncing the vectors.
            let (returns, returns_raw): (Vec<ValueType>, Vec<AnnotationType>) = non_self_returns.iter()
                .filter_map(|at| {
                    Self::resolve_annotation_gen(at, generic_annotations, ctx).map(|v| (v, (*at).clone()))
                })
                .unzip();
            let has_vararg_tail = matches!(
                sig.returns.last(), Some(AnnotationType::VarArgs(_))
            );
            ResolvedOverload { params, returns, returns_raw, is_return_only: sig.is_return_only, description: None, has_vararg_tail, is_vararg: sig.is_vararg, returns_self_type_args }
        }).collect();

        // Append synthesized return-only overloads from tuple-union @return.
        let mut overloads = overloads;
        overloads.extend(tuple_ret.overloads);

        // Resolve @builds-field before taking this function's index: a `fun(...)`
        // in it is pushed first.
        let resolved_builds_field = builds_field_raw.and_then(|(idx, at)| {
            let is_lateinit = matches!(at, crate::annotations::AnnotationType::NonNil(_));
            let inner = match at {
                crate::annotations::AnnotationType::NonNil(inner) => inner.as_ref(),
                other => other,
            };
            Self::resolve_annotation_gen(inner, generic_annotations, ctx)
                .map(|vt| (*idx, vt, is_lateinit))
        });

        let func_idx = FunctionIndex(EXT_BASE + ctx.functions.len());
        let mut ret_symbols = Vec::new();
        for i in 0..tuple_ret.return_annotations.len() {
            let resolved = tuple_ret.return_annotations.get(i).cloned();
            let sym_idx = SymbolIndex(EXT_BASE + ctx.symbols.len());
            ctx.symbols.push(Symbol {
                id: SymbolIdentifier::FunctionRet(func_idx, i),
                scope_idx: func_scope,
                versions: vec![SymbolVersion {
                    def_node: dummy_node,
                    type_source: None,
                    resolved_type: resolved,
                    type_args: Vec::new(),
                    created_in_scope: func_scope,
                    creation_order: 0,
                    original_type_source: None,
                }],
                flavor_guard: 0,
                flavors: 0,
            });
            ctx.scopes[func_scope_local].symbols.insert(
                SymbolIdentifier::FunctionRet(func_idx, i), sym_idx,
            );
            ret_symbols.push(sym_idx);
        }

        // Resolve generic constraints
        let resolved_generics: Vec<(String, Option<ValueType>)> = generic_annotations.iter().map(|(name, constraint)| {
            let resolved_constraint = constraint.as_ref().and_then(|c| {
                let parsed = crate::annotations::parse_type(c);
                Self::resolve_annotation(&parsed, ctx.classes, ctx.aliases, ctx.parameterized_aliases)
            });
            (name.clone(), resolved_constraint)
        }).collect();

        // Detect vararg from overloads or @param ...
        let is_vararg = has_vararg_param || overload_sigs.iter().any(|s| s.is_vararg);

        // Extract vararg annotation from @param ...
        let vararg_param = params.iter().find(|p| p.name == "...");
        // A bare `...` with no `@param` type carries the empty sentinel; treat it
        // as absent so the formatters render `...`, not `...: `.
        let vararg_annotation = vararg_param
            .map(|p| p.typ.clone())
            .filter(|t| !crate::annotations::annotation_type_is_empty(t));
        let vararg_description = vararg_param.and_then(|p| p.description.clone());

        // Detect projections (params<F>/returns<F>) on vararg and return slots.
        let generic_names: Vec<String> = generic_annotations.iter().map(|(n, _)| n.clone()).collect();
        let vararg_proj = vararg_param
            .and_then(|p| crate::annotations::match_projection(&p.typ, &generic_names));
        let mut ret_projections = crate::collections::HashMap::default();
        // For tuple-union returns, scan per-column raw annotations instead of
        // the outer union — the projection sits inside a specific column.
        let proj_source: Vec<&AnnotationType> = if let Some(ref raws) = tuple_ret.raw_override {
            raws.iter().collect()
        } else {
            non_self_returns.to_vec()
        };
        for (i, ret_ann) in proj_source.iter().enumerate() {
            if let Some(proj @ crate::types::ProjectionKind::Return(..)) =
                crate::annotations::match_projection(ret_ann, &generic_names)
            {
                ret_projections.insert(i, proj);
            }
        }

        // Build param_optional vec from ParamInfo (excluding vararg)
        let non_vararg_params = params.iter().filter(|p| p.name != "...");
        let mut param_optional_vec: Vec<bool> = non_vararg_params.clone().map(|p| p.optional).collect();
        let mut param_descriptions_vec: Vec<Option<String>> = non_vararg_params.clone().map(|p| p.description.clone()).collect();
        let mut param_annotations_vec: Vec<AnnotationType> = non_vararg_params.map(|p| p.typ.clone()).collect();
        // Prepend self entry for colon methods (matching the injected self in arg_symbols).
        if is_colon {
            param_optional_vec.insert(0, self_param.is_some_and(|p| p.optional));
            param_descriptions_vec.insert(0, self_param.and_then(|p| p.description.clone()));
            if let Some(p) = self_param {
                param_annotations_vec.insert(0, p.typ.clone());
            // Synthesize Parameterized self annotation for generic classes so
            // receiver-binding in resolve_function_call binds type params automatically.
            } else if !class_type_params.is_empty() && let Some(name) = owner_class_name {
                param_annotations_vec.insert(0, AnnotationType::Parameterized(
                    name.to_string(),
                    class_type_params.iter().map(|p| AnnotationType::Simple(p.clone())).collect(),
                ));
            } else {
                param_annotations_vec.insert(0, AnnotationType::Simple(String::new()));
            }
        }

        ctx.functions.push(Function {
            def_node: dummy_node,
            scope: func_scope,
            args: arg_symbols,
            rets: ret_symbols,
            return_annotations: tuple_ret.return_annotations,
            return_annotations_raw: tuple_ret.raw_override
                .unwrap_or_else(|| non_self_returns.iter().map(|r| (*r).clone()).collect()),
            return_labels: tuple_ret.labels,
            return_descriptions: tuple_ret.descriptions,
            overloads,
            doc,
            deprecated,
            deprecated_message,
            nodiscard,
            noreturn,
            generics: resolved_generics,
            generic_constraints_raw: generic_annotations.to_vec(),
            param_annotations: param_annotations_vec,
            param_descriptions: param_descriptions_vec,
            defclass,
            defclass_parent,
            is_vararg,
            vararg_annotation,

            vararg_description,
            param_optional: param_optional_vec,
            returns_self,
            explicit_void_return: false,
            implicit_nil_return,

            constructor: false,
            builds_field: resolved_builds_field,
            built_name: built_name_raw,
            built_extends,
            returns_built,
            returns_built_parent,
            type_narrows: type_narrows_raw,
            type_narrows_class: type_narrows_class_raw,
            returns_class_name: returns_class_name_raw,
            returns_enum: returns_enum_raw,
            secret: secret_raw,
            has_vararg_return: non_self_returns.last().is_some_and(|r| matches!(r, AnnotationType::VarArgs(_)))
                || tuple_ret.has_vararg_tail,
            see,
            flavors: flavors_mask,
            flavor_guard: flavor_guard_mask,
            return_projections: ret_projections,
            vararg_projection: vararg_proj,
            event_params: None,
            narrows_arg: narrows_arg_raw,
            stores_into: stores_into_raw,
            element_returns: Vec::new(),
            requires_constraints: requires_raw,
            returns_self_type_args,
            inferred_guard,
            filled_params,
        });

        func_idx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::{ClassDecl, AnnotationType};

    fn make_class(name: &str, parents: &[&str], fields: &[(&str, &str)]) -> ClassDecl {
        ClassDecl {
            name: name.to_string(),
            type_params: Vec::new(),
            type_param_constraints: Vec::new(),
            parents: parents.iter().map(|s| s.to_string()).collect(),
            fields: fields.iter().map(|(n, t)| {
                (n.to_string(), AnnotationType::Simple(t.to_string()), crate::annotations::default_visibility_for_name(n, false))
            }).collect(),
            accessors: Vec::new(),
            overloads: Vec::new(),
            generics: Vec::new(),
            constructor_methods: Vec::new(),
            constraint_type_arg_subs: Vec::new(),
            built: false,
            field_built_names: crate::collections::HashMap::default(),
            is_enum: false,
            is_key_enum: false,
            correlated_groups: Vec::new(),
            def_range: None,
            def_path: None,
            field_ranges: crate::collections::HashMap::default(),
            field_paths: crate::collections::HashMap::default(),
            see: Vec::new(),
            declared_field_names: crate::collections::HashSet::default(),
            field_literals: crate::collections::HashMap::default(),
            field_descriptions: crate::collections::HashMap::default(),
            doc: None,
            bare_inferred_field_names: crate::collections::HashSet::default(),
            typed_ctor_entries: crate::collections::HashSet::default(),
            ctor_function_entries: crate::collections::HashSet::default(),
            untyped_ctor_entries: crate::collections::HashSet::default(), inferred_ctor_entries: crate::collections::HashSet::default(), inferred_field_types: Default::default(),
            deferred_field_call_ranges: crate::collections::HashMap::default(),
            enum_call: None,
            secret_when: Vec::new(),
            onload: Default::default(),
        }
    }

    #[test]
    fn build_on_stubs_deep_workspace_inheritance() {
        // Regression test: in build_on_stubs a workspace class declared before its
        // parents must still get its transitive ancestors (e.g. D → C → B → A:
        // linking children before parents gave D only C).
        let stubs_base = PreResolvedGlobals::empty();

        // Deliberately order classes child-first to expose the bug
        let ws_classes = vec![
            make_class("D", &["C"], &[("dField", "string")]),
            make_class("C", &["B"], &[("cField", "string")]),
            make_class("B", &["A"], &[("bField", "string")]),
            make_class("A", &[], &[("aField", "string")]),
        ];

        let result = PreResolvedGlobals::build_on_stubs(
            &stubs_base, &[], &ws_classes, &[], false, &HashMap::default(), &HashSet::default(),
        );

        let d_idx = result.classes["D"];
        let c_idx = result.classes["C"];
        let b_idx = result.classes["B"];
        let a_idx = result.classes["A"];

        let d_parents = &result.tables[d_idx.ext_offset()].parent_classes;
        assert!(d_parents.contains(&c_idx), "D should have C as parent");
        assert!(d_parents.contains(&b_idx), "D should have B as ancestor");
        assert!(d_parents.contains(&a_idx), "D should have A as ancestor");

        let c_parents = &result.tables[c_idx.ext_offset()].parent_classes;
        assert!(c_parents.contains(&b_idx), "C should have B as parent");
        assert!(c_parents.contains(&a_idx), "C should have A as ancestor");
    }

    /// Class `name`'s `parent_classes`, by name.
    fn parent_names<'a>(result: &'a PreResolvedGlobals, name: &str) -> Vec<&'a str> {
        result.tables[result.classes[name].ext_offset()].parent_classes.iter()
            .map(|&p| result.tables[p.ext_offset()].class_name.as_deref().unwrap_or(""))
            .collect()
    }

    /// The ancestors a class declared more than once gets through its parented
    /// declaration reach its descendants, even when a parentless declaration of
    /// it (an override adding methods to `Frame`) has no ancestors to wait for.
    fn assert_duplicate_decl_ancestors_reach_descendants(result: &PreResolvedGlobals) {
        assert_eq!(parent_names(result, "Frame"), ["Region", "ScriptRegion"]);
        assert_eq!(parent_names(result, "Button"), ["Frame", "Region", "ScriptRegion"]);
        assert_eq!(parent_names(result, "CheckButton"), ["Button", "Frame", "Region", "ScriptRegion"]);
    }

    /// The stub blob's build and a workspace's (over an empty stub base) of the
    /// same declarations, for what both must agree on.
    fn both_builds(globals: &[crate::annotations::ExternalGlobal], classes: &[ClassDecl]) -> [PreResolvedGlobals; 2] {
        [
            PreResolvedGlobals::build_stub_blob(globals, classes, &[]),
            PreResolvedGlobals::build_on_stubs(
                &PreResolvedGlobals::empty(), globals, classes, &[], false, &HashMap::default(), &HashSet::default(),
            ),
        ]
    }

    #[test]
    fn duplicate_class_decl_ancestors_reach_descendants() {
        let classes = vec![
            make_class("ScriptRegion", &[], &[]),
            make_class("Region", &["ScriptRegion"], &[]),
            make_class("Frame", &["Region"], &[]),
            make_class("Button", &["Frame"], &[]),
            make_class("CheckButton", &["Button"], &[]),
            make_class("Frame", &[], &[]),
        ];
        for result in both_builds(&[], &classes) {
            assert_duplicate_decl_ancestors_reach_descendants(&result);
        }
    }

    #[test]
    fn inheritance_cycle_members_get_every_ancestor() {
        // `Tooltip : TooltipTemplate` and `TooltipTemplate : Tooltip` (as the
        // FrameXML annotations declare `GameTooltip`): each member of the cycle
        // inherits everything the other reaches, in its own declaration order.
        let classes = vec![
            make_class("Region", &[], &[]),
            make_class("Frame", &["Region"], &[]),
            make_class("Tooltip", &["Frame"], &[]),
            make_class("ArtTemplate", &[], &[]),
            make_class("SharedTemplate", &["Tooltip", "ArtTemplate"], &[]),
            make_class("TooltipTemplate", &["Tooltip", "SharedTemplate"], &[]),
            make_class("Tooltip", &["Tooltip", "TooltipTemplate"], &[]),
        ];
        for result in both_builds(&[], &classes) {
            assert_eq!(parent_names(&result, "Tooltip"), ["Frame", "Region", "TooltipTemplate", "SharedTemplate", "ArtTemplate"]);
            assert_eq!(parent_names(&result, "TooltipTemplate"), ["Tooltip", "Frame", "Region", "SharedTemplate", "ArtTemplate"]);
        }
    }

    #[test]
    fn class_below_inheritance_cycle_keeps_declaration_order() {
        // `D : C, E` where C's ancestors form a cycle (`A : B`, `B : A`): what C
        // reaches comes before E, as below any other parent, so D gets `x` and
        // its `table<K,V>` key type from A, not F — in either declaration order.
        let mut classes = vec![
            make_class("D", &["C", "E"], &[]),
            make_class("C", &["A"], &[]),
            make_class("A", &["B", "table<number, boolean>"], &[("x", "number")]),
            make_class("B", &["A"], &[]),
            make_class("E", &["F"], &[]),
            make_class("F", &["table<string, boolean>"], &[("x", "string")]),
        ];
        for _ in 0..2 {
            for result in both_builds(&[], &classes) {
                assert_eq!(parent_names(&result, "D"), ["C", "A", "B", "E", "F"]);
                let d = result.classes["D"].ext_offset();
                let x = lookup_field_with_parents(&result.tables, d, "x").expect("D inherits x");
                assert_eq!(x.annotation, Some(ValueType::Number));
                assert_eq!(result.tables[d].key_type, Some(ValueType::Number));
            }
            classes.reverse();
        }
    }

    #[test]
    fn build_on_stubs_meta_override_wins_regardless_of_scan_order() {
        // Regression: a `@meta` method override must win even when a non-`@meta`
        // declaration of the same (class, method) is scanned FIRST. Without the
        // `method_order` prioritization + duplicate-drop, the first-scanned decl
        // claims the field via `seen_methods` and the `@meta` one is demoted to a
        // mere overload, making the outcome depend on scan/file order.
        use crate::annotations::{ExternalGlobal, ExternalGlobalKind};
        let stubs_base = PreResolvedGlobals::empty();
        let ws_classes = vec![make_class("Widget", &[], &[])];

        let method = |ret: &str, is_meta: bool| {
            let mut g = ExternalGlobal::for_test(
                "Widget", ExternalGlobalKind::Method(vec![], "Render".to_string(), true));
            g.returns = vec![AnnotationType::Simple(ret.to_string())];
            g.is_meta = is_meta;
            g
        };
        // Non-`@meta` declaration deliberately FIRST — the previously order-dependent case.
        let ws_globals = vec![method("number", false), method("boolean", true)];
        let result = PreResolvedGlobals::build_on_stubs(
            &stubs_base, &ws_globals, &ws_classes, &[], false, &HashMap::default(), &HashSet::default(),
        );

        let widget_idx = result.classes["Widget"];
        let field = result.tables[widget_idx.ext_offset()].fields.get("Render")
            .expect("Widget should have a Render method");
        let Expr::FunctionDef(func_idx) = result.exprs[field.expr.ext_offset()] else {
            panic!("Render should resolve to a FunctionDef");
        };
        let func = &result.functions[func_idx.ext_offset()];
        assert!(matches!(func.return_annotations.first(), Some(ValueType::Boolean(_))),
            "the @meta override (boolean) must be the primary signature regardless of scan order, got {:?}",
            func.return_annotations);
        assert!(func.overloads.is_empty(),
            "the non-@meta duplicate must be dropped, not added as an overload (got {} overloads)",
            func.overloads.len());
    }

    #[test]
    fn build_on_stubs_field_built_names_substitution() {
        // Regression test: build_on_stubs must substitute inherited field types
        // based on field_built_names overrides (Pass 3c). When a child class
        // overrides a parent's @built-name for a field (e.g. _STATE_SCHEMA),
        // inherited constructor fields (e.g. _state) that reference the parent's
        // built class should be substituted with the child's.
        let stubs_base = PreResolvedGlobals::empty();

        let mut parent = make_class("Element", &[], &[("_state", "ElementState")]);
        parent.field_built_names.insert("_STATE_SCHEMA".to_string(), "ElementState".to_string());

        let mut child = make_class("ItemList", &["Element"], &[]);
        child.field_built_names.insert("_STATE_SCHEMA".to_string(), "ItemListState".to_string());

        let elem_state = make_class("ElementState", &[], &[("acquired", "boolean")]);
        let item_list_state = make_class("ItemListState", &["ElementState"], &[("moveText", "string")]);

        let ws_classes = vec![parent, child, elem_state, item_list_state];
        let result = PreResolvedGlobals::build_on_stubs(
            &stubs_base, &[], &ws_classes, &[], false, &HashMap::default(), &HashSet::default(),
        );

        let item_list_idx = result.classes["ItemList"];
        let item_list_local = item_list_idx.ext_offset();
        let state_field = result.tables[item_list_local].fields.get("_state")
            .expect("ItemList should have _state field from inheritance substitution");
        if let Some(ValueType::Table(Some(tidx))) = &state_field.annotation {
            let class_name = result.tables[tidx.ext_offset()].class_name.as_deref();
            assert_eq!(class_name, Some("ItemListState"),
                "_state should be substituted to ItemListState, got {:?}", class_name);
        } else {
            panic!("_state should have Table annotation, got {:?}", state_field.annotation);
        }
    }

    #[test]
    fn build_on_stubs_class_overlay_preserves_super() {
        // Regression test: when a @class overlay (with extra @field) is merged
        // with a defclass entry (which carries constraint_type_arg_subs), the
        // merged ClassDecl must retain constraint_type_arg_subs so that __super
        // gets its type resolved via type parameter substitution.
        //
        // This simulates the LSP rebuild() merge path where a standalone
        // `@class Child\n@field extra SubType` overlays a defclass-discovered class.
        let stubs_base = PreResolvedGlobals::empty();

        // Base class with type parameter S and __super field
        let mut base = make_class("ParentBase", &[], &[]);
        base.type_params = vec!["S".to_string()];
        base.fields.push((
            "__super".to_string(),
            AnnotationType::Simple("S".to_string()),
            crate::annotations::Visibility::Public,
        ));

        // A concrete parent class
        let parent = make_class("Grandparent", &[], &[("gpMethod", "fun(): string")]);

        // The child class as it would appear after LSP rebuild() merge:
        // - has @field from the overlay
        // - has parents from defclass merge (includes BOTH constraint base and specific parent)
        // - has constraint_type_arg_subs from defclass merge (this was the bug)
        let mut child = make_class("Child", &["ParentBase", "Grandparent"], &[("extra", "string")]);
        child.constraint_type_arg_subs = vec![
            ("ParentBase".to_string(), vec!["Grandparent".to_string()]),
        ];

        let ws_classes = vec![base, parent, child];
        let result = PreResolvedGlobals::build_on_stubs(
            &stubs_base, &[], &ws_classes, &[], false, &HashMap::default(), &HashSet::default(),
        );

        let child_idx = result.classes["Child"];
        let child_local = child_idx.ext_offset();
        let child_table = &result.tables[child_local];

        // The overlay field should be present
        assert!(child_table.fields.contains_key("extra"),
            "Child should have 'extra' field from @class overlay");

        // __super should be inherited and resolved to Grandparent
        let super_field = child_table.fields.get("__super")
            .expect("Child should have __super field from ParentBase inheritance");
        if let Some(ValueType::Table(Some(tidx))) = &super_field.annotation {
            let class_name = result.tables[tidx.ext_offset()].class_name.as_deref();
            assert_eq!(class_name, Some("Grandparent"),
                "__super should be typed as Grandparent, got {:?}", class_name);
        } else {
            panic!("__super should have Table annotation for Grandparent, got {:?}", super_field.annotation);
        }
    }

    #[test]
    fn build_links_parameterized_parent_and_records_bindings() {
        // Reconciled drift: the cold `build` path historically matched raw parent
        // strings against plain class-name keys, so a parameterized parent
        // (`Child<T> : Parent<T>`) never linked and Child silently failed to
        // inherit Parent. The shared `resolve_inheritance` resolves the parent
        // string to its base class via `parent_link_with_bindings` (matching the
        // build_on_stubs path) and records the direct-parent type-arg binding.
        let mut parent = make_class("Parent", &[], &[("val", "T")]);
        parent.type_params = vec!["T".to_string()];

        let mut child = make_class("Child", &["Parent<T>"], &[]);
        child.type_params = vec!["T".to_string()];

        let classes = vec![parent, child];
        for result in both_builds(&[], &classes) {
            let parent_idx = result.classes["Parent"];
            let child_idx = result.classes["Child"];
            let child_local = child_idx.ext_offset();

            assert!(
                result.tables[child_local].parent_classes.contains(&parent_idx),
                "Child should link Parent through the parameterized `Parent<T>` parent, got {:?}",
                result.tables[child_local].parent_classes,
            );
            // Direct-parent type-arg binding recorded: Parent's `T` ← Child's `T`
            // (a TypeVariable, since the arg forwards the child's own param).
            let bindings = &result.tables[child_local].parent_type_bindings;
            assert!(
                bindings.iter().any(|(pi, args)| *pi == parent_idx
                    && matches!(args.as_slice(), [ValueType::TypeVariable(t)] if t == "T")),
                "Child should record a parent_type_binding for Parent<T>, got {:?}", bindings,
            );
        }
    }

    #[test]
    fn override_overloads_reach_vendor_redeclarations_on_subclasses() {
        // The vendor redeclares `SetScript` on subclasses to narrow its script-name
        // param; the overloads an override adds to the base declaration must reach
        // those redeclarations (also past an intermediate copy), but not a
        // same-named method with a different parameter list.
        let vendor = r#"
---@class Frame
local Frame = {}
---@param scriptType string
---@param handler function|nil
function Frame:SetScript(scriptType, handler) end

---@class Button : Frame
local Button = {}
---@param scriptType "OnClick"|string
---@param handler function|nil
function Button:SetScript(scriptType, handler) end

---@class Model : Frame
local Model = {}
---@param scriptType string
---@param handler function|nil
function Model:SetScript(scriptType, handler) end

---@class PlayerModel : Model
local PlayerModel = {}

---@class DressUpModel : PlayerModel
local DressUpModel = {}
---@param scriptType string
---@param handler function|nil
function DressUpModel:SetScript(scriptType, handler) end

---@class Unrelated : Frame
local Unrelated = {}
---@param handler function
function Unrelated:SetScript(handler) end
"#;
        let overrides = r#"
---@class Frame
local Frame = {}
---@overload fun(self: Frame, script: "OnUpdate", handler: fun(self: Frame, elapsed: number))
---@param scriptType string
---@param handler function|nil
function Frame:SetScript(scriptType, handler) end
"#;
        let mut classes = Vec::new();
        let mut globals = Vec::new();
        for (src, path, is_override) in [(vendor, "vendor.lua", false), (overrides, "override.lua", true)] {
            let tree = crate::syntax::parser::parse(src);
            let root = crate::syntax::SyntaxNode::new_root(&tree);
            classes.extend(crate::annotations::scan_all_annotations(root).classes);
            let mut file_globals = crate::annotations::scan_file_globals(root, Some(Path::new(path)));
            for g in &mut file_globals { g.is_override = is_override; }
            globals.extend(file_globals);
        }
        let pg = PreResolvedGlobals::build_stub_blob(&globals, &classes, &[]);

        let set_script = |class: &str| {
            let field = &pg.table(pg.classes[class]).fields["SetScript"];
            let Expr::FunctionDef(f) = pg.expr(field.expr) else { panic!("{class}:SetScript is not a function") };
            pg.func(*f)
        };
        let has_on_update = |class: &str| set_script(class).overloads.iter().any(|o| {
            o.params.get(1).and_then(|p| p.typ.as_ref()) == Some(&ValueType::String(Some("OnUpdate".to_string())))
        });
        for class in ["Frame", "Button", "Model", "DressUpModel"] {
            assert!(has_on_update(class), "{class}:SetScript should carry the override's overload");
        }
        assert_eq!(set_script("Button").overloads.len(), 1, "the overload must not be duplicated");
        assert!(set_script("Unrelated").overloads.is_empty(), "a different parameter list is not a redeclaration");
    }

    #[test]
    fn narrowing_method_index() {
        let src = r#"
---@class Region
local Region = {}
---@returns-class-name
---@return string
function Region:GetObjectType() end

---@class Shape
local Shape = {}
---@type-narrows Shape
---@return boolean
function Shape:IsRound() end

---@class Coin
local Coin = {}
---@type-narrows Coin
---@return boolean
function Coin:IsRound() end

---@class Plain
local Plain = {}
---@return boolean
function Plain:IsShown() end
"#;
        let tree = crate::syntax::parser::parse(src);
        let root = crate::syntax::SyntaxNode::new_root(&tree);
        let classes = crate::annotations::scan_all_annotations(root).classes;
        let globals = crate::annotations::scan_file_globals(root, Some(Path::new("test.lua")));
        for pg in both_builds(&globals, &classes) {
            let get_object_type = &pg.table(pg.classes["Region"]).fields["GetObjectType"];
            let Expr::FunctionDef(func_idx) = pg.expr(get_object_type.expr) else { panic!("not a method") };
            assert_eq!(pg.narrowing_method("GetObjectType"), Some(Some(*func_idx)));
            // Two classes narrow by an `IsRound` of their own: which one a call means is unknown.
            assert_eq!(pg.narrowing_method("IsRound"), Some(None));
            assert_eq!(pg.narrowing_method("IsShown"), None);
        }
    }

    #[test]
    fn narrows_arg_name_index() {
        let src = r#"
---@generic T
---@narrows-arg 1
---@param object T
---@return T
function Blend(object, ...) end

---@class TimerLib
local TimerLib = {}
---@generic T
---@narrows-arg 1
---@param target T
---@return T & TimerLib
function TimerLib:Embed(target) end

---@class EventLib
local EventLib = {}
---@generic T
---@narrows-arg 1
---@param target T
---@return T & EventLib
function EventLib:Embed(target) end

---@class Odd
local Odd = {}
---@narrows-arg 2
---@return table
function Odd:Fold(a, b) end

---@class Even
local Even = {}
---@narrows-arg 1
---@return table
function Even:Fold(a) end

---@class Plain
local Plain = {}
function Plain:Show() end
"#;
        let tree = crate::syntax::parser::parse(src);
        let root = crate::syntax::SyntaxNode::new_root(&tree);
        let classes = crate::annotations::scan_all_annotations(root).classes;
        let globals = crate::annotations::scan_file_globals(root, Some(Path::new("test.lua")));
        for pg in both_builds(&globals, &classes) {
            // A global function and the methods of two classes narrowing the same argument.
            assert_eq!(pg.narrows_arg_by_name("Blend"), Some(Some(1)));
            assert_eq!(pg.narrows_arg_by_name("Embed"), Some(Some(1)));
            // Methods of one name narrowing different arguments: which a call means is unknown.
            assert_eq!(pg.narrows_arg_by_name("Fold"), Some(None));
            assert_eq!(pg.narrows_arg_by_name("Show"), None);
        }
    }

    #[test]
    fn build_on_stubs_alias_chain_shares_call_harvest() {
        // `A1 = A2`, `A2 = A3`, `A3 = A4` with `A4 = <call>` typed only by its
        // harvest: every alias shares A4's harvest, not one hop per resolve round.
        use crate::annotations::{ExternalGlobal, ExternalGlobalKind, FieldValueKind};
        let alias = |name: &str, target: &str| ExternalGlobal::for_test(
            name, ExternalGlobalKind::Variable(FieldValueKind::FieldRef(vec![target.to_string()])),
        );
        let mut call = ExternalGlobal::for_test(
            "A4", ExternalGlobalKind::Variable(FieldValueKind::FunctionCall {
                callee: vec!["MakeThing".to_string()], first_string_arg: None, literal_args: Vec::new(), arg_refs: Vec::new(),
            }),
        );
        call.source_path = Some(PathBuf::from("defs.lua"));
        call.assigned_call_offset = Some(40);
        let globals = vec![alias("A1", "A2"), alias("A2", "A3"), alias("A3", "A4"), call];

        let result = PreResolvedGlobals::build_on_stubs(
            &PreResolvedGlobals::empty(), &globals, &[], &[], false, &HashMap::default(), &HashSet::default(),
        );
        let a1 = result.scope0_symbols[&SymbolIdentifier::Name("A1".to_string())];
        let shared = result.deferred_call_globals.get(&a1).expect("A1 shares A4's call harvest");
        assert_eq!((shared.global.as_str(), shared.call_offset), ("A4", 40));
    }

    #[test]
    fn build_on_stubs_registers_all_class_overloads() {
        // Reconciled drift: the warm `build_on_stubs` populate_class_fields used to
        // drop every `@overload` past the first on a callable `@class` (it omitted
        // `overload_sigs: &class.overloads[1..]` that the cold path passed). The
        // shared `populate_class_fields` now registers them all.
        use crate::annotations::{OverloadSig, ParamInfo};
        let sig = |params: Vec<ParamInfo>, ret: &str| OverloadSig {
            params,
            returns: vec![AnnotationType::Simple(ret.to_string())],
            is_vararg: false,
            is_return_only: false,
        };
        let mut callable = make_class("Factory", &[], &[]);
        callable.overloads = vec![
            sig(Vec::new(), "number"),
            sig(vec![ParamInfo {
                name: "x".to_string(),
                typ: AnnotationType::Simple("string".to_string()),
                optional: false,
                description: None,
            }], "string"),
        ];

        let result = PreResolvedGlobals::build_on_stubs(
            &PreResolvedGlobals::empty(), &[], &[callable], &[], false, &HashMap::default(), &HashSet::default(),
        );
        let idx = result.classes["Factory"];
        let call_func = result.tables[idx.ext_offset()].call_func
            .expect("callable @class should have a call_func");
        // overloads[0] is the primary signature; overloads[1..] become the
        // function's secondary overloads — exactly one here.
        let secondary = result.functions[call_func.ext_offset()].overloads.len();
        assert_eq!(secondary, 1, "the second @overload must be registered, got {secondary}");
    }

    #[test]
    fn merge_callback_registries_collision_and_resolution() {
        use crate::annotations::{CallbackRegistryDecl, StringArrayConstDecl};
        let decl = |path: &str, events: &[&str]| CallbackRegistryDecl {
            receiver_path: path.to_string(),
            inline_events: events.iter().map(|s| s.to_string()).collect(),
            events_ref: None,
            complete: true,
        };

        // Single declaration → complete and validated.
        let mut pg = PreResolvedGlobals::empty();
        pg.merge_callback_registries(&[decl("Stable", &["A", "B"])], &[]);
        let set = pg.callback_registries.get("Stable").expect("recorded");
        assert!(set.complete && set.events.contains("A") && set.events.contains("B"));

        // Two *conflicting* declarations for one canonical path (e.g. unrelated bare
        // locals colliding) → incomplete, but events still unioned for completion.
        let mut pg = PreResolvedGlobals::empty();
        pg.merge_callback_registries(&[decl("cb", &["Alpha"]), decl("cb", &["Beta"])], &[]);
        let set = pg.callback_registries.get("cb").expect("recorded");
        assert!(!set.complete, "conflicting declarations must degrade to incomplete");
        assert!(set.events.contains("Alpha") && set.events.contains("Beta"), "union for completion");

        // Identical re-declarations agree → stay complete.
        let mut pg = PreResolvedGlobals::empty();
        pg.merge_callback_registries(&[decl("cb", &["X"]), decl("cb", &["X"])], &[]);
        assert!(pg.callback_registries.get("cb").unwrap().complete, "agreeing declarations stay complete");

        // Unresolved events reference → incomplete.
        let mut pg = PreResolvedGlobals::empty();
        let with_ref = CallbackRegistryDecl {
            receiver_path: "R".into(), inline_events: vec![], events_ref: Some("Missing".into()), complete: true,
        };
        pg.merge_callback_registries(&[with_ref], &[]);
        assert!(!pg.callback_registries.get("R").unwrap().complete, "unresolved reference is incomplete");

        // Reference resolved against a string-array constant → complete.
        let mut pg = PreResolvedGlobals::empty();
        let with_ref = CallbackRegistryDecl {
            receiver_path: "R".into(), inline_events: vec![], events_ref: Some("Consts".into()), complete: true,
        };
        let cst = StringArrayConstDecl { path: "Consts".into(), values: vec!["E1".into(), "E2".into()], complete: true };
        pg.merge_callback_registries(&[with_ref], &[cst]);
        let set = pg.callback_registries.get("R").unwrap();
        assert!(set.complete && set.events.contains("E1") && set.events.contains("E2"), "resolved reference is complete");
    }

    #[test]
    fn strip_untyped_fields_shadowing_typed_ancestors_guards() {
        use crate::collections::HashMap;
        let mut pg = PreResolvedGlobals::empty();

        // Minimal FieldInfo — only `expr` and `annotation` vary across the cases.
        let field = |expr: ExprId, annotation: Option<ValueType>| FieldInfo {
            expr,
            extra_exprs: Vec::new(),
            visibility: crate::annotations::Visibility::Public,
            annotation,
            annotation_text: None,
            annotation_type_raw: None,
            lateinit: false,
            def_range: None,
            flavor_guard: 0,
            description: None,
            from_scan: false,
        };
        // A scanned `self.x = <untyped param>` field is stored with no annotation and a
        // `Literal(Any)` expr; a method is an un-annotated `FunctionDef` expr. The
        // strip must treat the first as untyped and the second as a (typed) method.
        let lit_any = pg.push_ext_expr(Expr::Literal(ValueType::Any));
        let func_def = pg.push_ext_expr(Expr::FunctionDef(FunctionIndex(EXT_BASE)));
        let table = |fields: Vec<(&str, FieldInfo)>, parents: Vec<TableIndex>| TableInfo {
            fields: fields.into_iter().map(|(n, f)| (n.to_string(), f)).collect::<HashMap<_, _>>(),
            parent_classes: parents,
            ..Default::default()
        };

        // Data-only parent with an authored `x: number`.
        let data_parent = pg.push_ext_table(table(vec![("x", field(lit_any, Some(ValueType::Number)))], vec![]));
        // Non-data-only parent: authored `y: number` PLUS a method.
        let method_parent = pg.push_ext_table(table(
            vec![("y", field(lit_any, Some(ValueType::Number))), ("DoThing", field(func_def, None))],
            vec![],
        ));
        // Child mixin : data_parent — untyped `x` shadowing the parent's number, plus
        // its own method `GetX` (which must survive).
        let mixin = pg.push_ext_table(table(
            vec![("x", field(lit_any, None)), ("GetX", field(func_def, None))],
            vec![data_parent],
        ));
        // Control child : method_parent — untyped `y`, but the ancestor is not data-only.
        let control = pg.push_ext_table(table(vec![("y", field(lit_any, None))], vec![method_parent]));

        pg.classes.insert("Mixin".to_string(), mixin);
        pg.classes.insert("Control".to_string(), control);

        let removed = pg.strip_untyped_fields_shadowing_typed_ancestors();

        // Only the mixin's untyped data field is stripped — never the method, and never
        // a field whose only concretely-typed ancestor carries methods.
        assert_eq!(removed, vec![("Mixin".to_string(), "x".to_string())]);
        assert!(!pg.table(mixin).fields.contains_key("x"), "untyped x must be stripped (inherits number)");
        assert!(pg.table(mixin).fields.contains_key("GetX"), "method must be kept");
        assert!(pg.table(control).fields.contains_key("y"), "non-data-only ancestor must not strip");
        assert!(pg.table(data_parent).fields.contains_key("x"), "authored parent field is untouched");
    }

    #[test]
    fn adopt_declared_fields_over_untyped_parents_guards() {
        use crate::collections::HashMap;
        let mut pg = PreResolvedGlobals::empty();
        let field = |expr: ExprId, annotation: Option<ValueType>, from_scan: bool| FieldInfo {
            expr,
            extra_exprs: Vec::new(),
            visibility: crate::annotations::Visibility::Public,
            annotation,
            annotation_text: None,
            annotation_type_raw: None,
            lateinit: false,
            def_range: None,
            flavor_guard: 0,
            description: None,
            from_scan,
        };
        let lit_any = pg.push_ext_expr(Expr::Literal(ValueType::Any));
        let func_def = pg.push_ext_expr(Expr::FunctionDef(FunctionIndex(EXT_BASE)));
        let table = |fields: Vec<(&str, FieldInfo)>| TableInfo {
            fields: fields.into_iter().map(|(n, f)| (n.to_string(), f)).collect::<HashMap<_, _>>(),
            ..Default::default()
        };
        // A mixin whose methods write fields the scan only registers (`any`), one of
        // which (`typed`) the harvest typed, and one it holds as a method.
        let mixin = pg.push_ext_table(table(vec![
            ("declared", field(lit_any, Some(ValueType::Any), true)),
            ("inferred", field(lit_any, Some(ValueType::Any), true)),
            ("typed", field(lit_any, Some(ValueType::Number), true)),
            ("method", field(lit_any, Some(ValueType::Any), true)),
            ("own", field(lit_any, Some(ValueType::Any), true)),
            ("bare", field(lit_any, None, false)),
        ]));
        // A template declaring them (an XML `KeyValue`), but `inferred`, which a
        // write there types, and `method`, which a widget defines.
        let template = pg.push_ext_table(table(vec![
            ("declared", field(lit_any, Some(ValueType::Boolean(None)), false)),
            ("inferred", field(lit_any, Some(ValueType::Boolean(None)), true)),
            ("typed", field(lit_any, Some(ValueType::Boolean(None)), false)),
            ("method", field(func_def, None, false)),
            ("own", field(lit_any, Some(ValueType::Boolean(None)), false)),
            ("bare", field(lit_any, Some(ValueType::String(None)), false)),
        ]));
        let template_location = ExternalLocation {
            path: PathBuf::from("Template.xml.annotated.lua"), start: 10, end: 20, name_start: 10, name_end: 20, analyzed_in: None,
        };
        pg.field_locations.entry_or_default(template).insert("declared".to_string(), template_location.clone());
        // A frame ranking the mixin first, holding `own` itself; and the template
        // ranked first, which needs nothing.
        let frame = pg.push_ext_table(TableInfo {
            parent_classes: vec![mixin, template],
            ..table(vec![("own", field(lit_any, Some(ValueType::Any), true))])
        });
        let template_first = pg.push_ext_table(TableInfo { parent_classes: vec![template, mixin], ..TableInfo::default() });
        for (name, idx) in [("Mixin", mixin), ("Template", template), ("Frame", frame), ("TemplateFirst", template_first)] {
            pg.classes.insert(name.to_string(), idx);
        }

        let adopted = pg.adopt_declared_fields_over_untyped_parents();

        assert_eq!(adopted, vec![
            ("Frame".to_string(), "bare".to_string()),
            ("Frame".to_string(), "declared".to_string()),
        ]);
        let frame_fields = &pg.table(frame).fields;
        assert_eq!(frame_fields["declared"].annotation, Some(ValueType::Boolean(None)));
        assert_eq!(frame_fields["own"].annotation, Some(ValueType::Any), "the class's own field is left alone");
        for name in ["inferred", "typed", "method"] {
            assert!(!frame_fields.contains_key(name), "{name} keeps the mixin's field");
        }
        let location = pg.field_locations.get(&frame).and_then(|fields| fields.get("declared"));
        assert_eq!(location.map(|l| (&l.path, l.start, l.end)), Some((&template_location.path, 10, 20)));
        assert_eq!(pg.table(mixin).fields["declared"].annotation, Some(ValueType::Any), "the mixin keeps its own field");
        assert!(pg.table(template_first).fields.is_empty());
    }
}
