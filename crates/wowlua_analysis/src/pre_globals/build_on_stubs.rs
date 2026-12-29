use crate::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::types::*;
use crate::annotations::{AnnotationType, ClassDecl, AliasDecl};

use super::layered_vec::LayeredVec;
use super::SharedMap;
use super::{
    PreResolvedGlobals,
    record_field_location, walk_deep_path, ClassFieldPaths,
    resolve_funcall_function, resolve_field_ref_chain_from, GlobalLookupCtx,
    populate_table_fields, merge_table_fields, merge_ctor_fields, CtorFieldsCtx,
    FnBuildCtx, FnMeta, DeepPathCtx,
    apply_mixin_parent_inheritance, mark_scripted_frames_open,
    call_field_writes, call_field_method_table, keep_call_field_methods, settle_instance_tables, shadows_instance_member, lookup_field_with_parents,
    ctor_function_fields, method_replaces_placeholder, merge_walked_fields,
};

/// What [`BuildOnStubsContext::build_methods`] carries between its two runs in
/// `build_methods_and_table_fields`: before the field writes, and after them for
/// the methods of exported local tables (`ExternalGlobal::export_method`).
struct MethodPass<'g> {
    /// The workspace globals' indices, in the order their methods are built.
    order: Vec<usize>,
    /// Method names that are constructors wherever defined (`@constructor __init`).
    constructor_method_names: HashSet<&'g str>,
    call_fields: HashSet<(&'g str, &'g str)>,
    ctor_functions: HashSet<(&'g str, &'g str)>,
    /// The `(table, method)` keys built so far: a later definition is a duplicate.
    seen_methods: HashSet<(String, String)>,
    /// The function built for each exported local table's method, by definition.
    exported_functions: HashMap<(PathBuf, u32, u32), FunctionIndex>,
    /// (table, method) pairs claimed by a `@meta` override (processed first via
    /// `order`). A `@meta` override is authoritative, so a later duplicate of the
    /// same method is *dropped* rather than added as an overload — an overload
    /// would let call resolution pick the displaced signature and defeat the
    /// override at call sites.
    meta_overridden_methods: HashSet<(TableIndex, String)>,
}

/// A scanned field write's target: its root (`ExternalGlobal::name`), the path of
/// fields under it, and the field.
type TableFieldPath = (String, Vec<String>, String);

/// A [`TableFieldPath`], borrowed.
type TableFieldPathRef<'a> = (&'a str, &'a [String], &'a str);

struct BuildOnStubsContext<'a> {
    stubs_base: &'a PreResolvedGlobals,

    // Core IR (layered on stubs_base, extended with workspace data)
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
    parameterized_alias_constraints: HashMap<String, Vec<Option<(String, crate::annotations::AnnotationType)>>>,
    tuple_form_aliases: HashMap<String, AnnotationType>,
    scope0_symbols: HashMap<SymbolIdentifier, SymbolIndex>,
    framexml_scope0_symbols: HashMap<SymbolIdentifier, SymbolIndex>,

    // Location maps
    symbol_locations: SharedMap<SymbolIndex, ExternalLocation>,
    function_locations: SharedMap<FunctionIndex, ExternalLocation>,
    function_names: HashMap<FunctionIndex, String>,
    function_to_field: HashMap<FunctionIndex, (TableIndex, String)>,
    field_locations: SharedMap<TableIndex, HashMap<String, ExternalLocation>>,
    alias_locations: HashMap<String, ExternalLocation>,

    // Values
    string_values: HashMap<SymbolIndex, String>,
    number_values: HashMap<SymbolIndex, String>,
    number_literals: HashMap<ExprId, String>,
    string_literals: HashMap<ExprId, String>,
    addon_table_idx: Option<TableIndex>,

    // Build-specific state
    non_class_tables: HashMap<String, TableIndex>,
    table_source_locations: HashMap<String, ExternalLocation>,
    class_globals: HashSet<String>,
    /// The classes a workspace `ClassDecl` declares and the globals the workspace
    /// assigns: a built-in class among them is the workspace's own, no slot root
    /// (`SlotTables::slot_table`).
    workspace_classes: HashSet<String>,
    /// The classes a workspace `ClassDecl` declares, whose fields the class harvest
    /// types (`harvest_covers`).
    declared_classes: HashSet<String>,
    sub_tables: HashMap<(String, String), TableIndex>,
    /// `(table, field)` entries created from a global table constructor. A typed
    /// write to one (a literal, a resolved call, a reference) replaces it; an
    /// untyped write keeps it.
    ctor_entries: HashSet<(TableIndex, String)>,
    /// Call-valued constructor entries the shared table population logs, which
    /// only the stub blob's build types (their files' harvests type a workspace's).
    nested_ctor_calls: Vec<super::NestedCtorCall>,
    /// `(table, field)` call-assigned fields methods were defined or fields written
    /// through; see `call_field_writes`.
    call_field_methods: HashSet<(TableIndex, String)>,
    /// The tables of the fields written on globals a call creates, by name
    /// (`PreResolvedGlobals::call_global_instances`).
    call_instances: HashMap<String, TableIndex>,
    /// The `---@type` of each table global that has one (`---@type Foo` on
    /// `Bar = {}`); see `annotated_table_global_type`.
    table_global_types: HashMap<String, ValueType>,

    // Doc generation
    declared_class_fields: HashMap<String, HashSet<String>>,

    // Lazy cross-file return resolution: workspace functions whose returns were
    // inferred from the body (coarse) and should be resolved precisely on demand.
    deferred_returns: HashSet<FunctionIndex>,
    deferred_params: HashSet<FunctionIndex>,
    addon_ns_methods: Vec<FunctionIndex>,
    // `PreResolvedGlobals::addon_ns_field_tables`.
    addon_ns_field_tables: HashMap<String, Vec<TableIndex>>,
    // Functions with multiple cross-file definitions disagreeing on arity (e.g.
    // flavor-split namespaced functions). `call_arity` skips arity checks for these.
    conflicting_arity_funcs: HashSet<FunctionIndex>,
    // `@creates-global` side-effect globals: scope0 symbol → creating-call location.
    deferred_call_globals: HashMap<SymbolIndex, crate::analysis::deferred::DeferredCallGlobal>,
    // Class-typed fields written calls: the field's coarse expr → the calls.
    deferred_call_fields: HashMap<ExprId, Vec<crate::analysis::deferred::DeferredCallField>>,
    // Fields written `{}`: the field's coarse expr → its path from the write's root.
    deferred_table_fields: HashMap<ExprId, TableFieldPath>,
    // Fields only an existence-only write registered (`any`, `function & table`):
    // a call the build types replaces one.
    existence_fields: HashSet<(TableIndex, String)>,
    // Workspace methods that override a built-in stub method of the same name:
    // (workspace `FunctionIndex`, displaced stub definition location). Recorded as
    // alternate go-to-definition sites in `build_on_stubs` after `finish`, so
    // navigation offers both the workspace override and the original stub.
    method_stub_overrides: Vec<(FunctionIndex, ExternalLocation)>,

    // Config
    implicit_protected_prefix: bool,
    /// The `@class`es declared on the addon namespace, whose fields no class harvest
    /// reaches from the namespace's views (`Ir::class_tables` leaves them out).
    addon_ns_classes: HashSet<String>,
}

impl<'a> BuildOnStubsContext<'a> {
    fn new(stubs_base: &'a PreResolvedGlobals, implicit_protected_prefix: bool) -> Self {
        // The arenas and location maps share the stub entries (cheap clones); the
        // remaining maps are copied, the larger ones in parallel.
        let ((classes, aliases), (scope0_symbols, framexml_scope0_symbols)) = rayon::join(
            || rayon::join(|| stubs_base.classes.clone(), || stubs_base.aliases.clone()),
            || rayon::join(|| stubs_base.scope0_symbols.clone(), || stubs_base.framexml_scope0_symbols.clone()),
        );
        BuildOnStubsContext {
            stubs_base,
            scopes: stubs_base.scopes.clone(),
            symbols: stubs_base.symbols.clone(),
            functions: stubs_base.functions.clone(),
            exprs: stubs_base.exprs.clone(),
            tables: stubs_base.tables.clone(),
            classes,
            aliases,
            alias_string_literals: stubs_base.alias_string_literals.clone(),
            alias_fun_types: stubs_base.alias_fun_types.clone(),
            parameterized_aliases: stubs_base.parameterized_aliases.clone(),
            parameterized_alias_constraints: stubs_base.parameterized_alias_constraints.clone(),
            tuple_form_aliases: stubs_base.tuple_form_aliases.clone(),
            scope0_symbols,
            framexml_scope0_symbols,
            symbol_locations: stubs_base.symbol_locations.clone(),
            function_locations: stubs_base.function_locations.clone(),
            function_names: HashMap::default(),
            function_to_field: HashMap::default(),
            field_locations: stubs_base.field_locations.clone(),
            alias_locations: stubs_base.alias_locations.clone(),
            string_values: stubs_base.string_values.clone(),
            number_values: stubs_base.number_values.clone(),
            number_literals: stubs_base.number_literals.clone(),
            string_literals: stubs_base.string_literals.clone(),
            addon_table_idx: stubs_base.addon_table_idx,
            non_class_tables: HashMap::default(),
            table_source_locations: HashMap::default(),
            class_globals: HashSet::default(),
            workspace_classes: HashSet::default(),
            declared_classes: HashSet::default(),
            sub_tables: HashMap::default(),
            ctor_entries: HashSet::default(),
            nested_ctor_calls: Vec::new(),
            call_field_methods: HashSet::default(),
            call_instances: HashMap::default(),
            table_global_types: HashMap::default(),
            declared_class_fields: HashMap::default(),
            deferred_returns: HashSet::default(),
            deferred_params: HashSet::default(),
            addon_ns_methods: Vec::new(),
            addon_ns_field_tables: HashMap::default(),
            conflicting_arity_funcs: HashSet::default(),
            deferred_call_globals: HashMap::default(),
            deferred_call_fields: HashMap::default(),
            deferred_table_fields: HashMap::default(),
            existence_fields: HashSet::default(),
            method_stub_overrides: Vec::new(),
            implicit_protected_prefix,
            addon_ns_classes: HashSet::default(),
        }
    }

    fn register_global(&mut self, name: &str, resolved_type: Option<ValueType>) -> SymbolIndex {
        super::shared::register_global(&mut self.symbols, &mut self.scope0_symbols, name, resolved_type)
    }

    /// True when the built-in stubs already define the global `name`.
    fn is_stub_global(&self, name: &str) -> bool {
        let id = SymbolIdentifier::Name(name.to_string());
        self.stubs_base.scope0_symbols.contains_key(&id) || self.stubs_base.framexml_scope0_symbols.contains_key(&id)
    }

    /// The resolved type of the scope-0 global `name` (`scope0_symbols`, then the
    /// FrameXML-only `framexml_scope0_symbols`).
    fn scope0_global_type(&self, name: &str) -> Option<&ValueType> {
        let id = SymbolIdentifier::Name(name.to_string());
        let &sym_idx = self.scope0_symbols.get(&id)
            .or_else(|| self.framexml_scope0_symbols.get(&id))?;
        self.symbols[sym_idx.ext_offset()].versions.last()?.resolved_type.as_ref()
    }

    /// Resolve `name` to the table it names via the built-in stub scope-0 symbols
    /// (`scope0_symbols`, then the FrameXML-only `framexml_scope0_symbols`): the
    /// symbol's resolved type when it is `Table(Some(idx))`, else `None`. Covers
    /// stub namespace tables (`Settings`, `C_Timer`) and stub globals typed as a
    /// class instance alike — callers needing to exclude the latter check `class_name`.
    fn scope0_table_idx(&self, name: &str) -> Option<TableIndex> {
        match self.scope0_global_type(name)? {
            ValueType::Table(Some(idx)) => Some(*idx),
            _ => None,
        }
    }

    /// If `name` is a built-in stub scope-0 global whose resolved type is a plain
    /// *namespace* table (`Settings`, `C_Timer`, …) — not a `@class` (those live in
    /// `self.classes`) and not a class instance — return that stub table's index.
    ///
    /// Workspace/library `function Name.Method()` and `Name.Field = …` definitions
    /// on a stub namespace must merge onto the real stub table. Fabricating a fresh
    /// shadow table instead leaves it orphaned (the name still resolves to the stub
    /// table), so hover/completion never see the library members and go-to-definition
    /// can't offer the library site alongside the stub one.
    fn stub_namespace_table(&self, name: &str) -> Option<TableIndex> {
        self.scope0_table_idx(name)
            .filter(|idx| self.tables[idx.ext_offset()].class_name.is_none())
    }

    /// True when `name`'s existing scope-0 symbol already resolves to exactly
    /// `table_idx` — i.e. it is a reused stub namespace table (see
    /// [`Self::stub_namespace_table`]), not a freshly created workspace one that
    /// still needs a scope-0 symbol.
    fn scope0_resolves_to(&self, name: &str, table_idx: TableIndex) -> bool {
        self.scope0_table_idx(name) == Some(table_idx)
    }

    /// A declaration's `---@type`, with a structured type (`table<K,V>`, `T[]`,
    /// `{field: type}`, `fun(...)`) materialized.
    fn resolve_write_annotation(&mut self, at: &AnnotationType) -> Option<ValueType> {
        PreResolvedGlobals::resolve_annotation_gen(at, &[], &mut self.fn_build_ctx())
    }

    /// Register the field `field_name` the write `g` typed `vt` (its literal `expr`)
    /// for the call-field harvest when `vt` is a class and `g` recorded the calls its
    /// value comes from (`calls_of`).
    fn defer_call_field(&mut self, expr: ExprId, vt: &ValueType, g: &crate::annotations::ExternalGlobal, field_name: &str) {
        if !matches!(vt, ValueType::Table(Some(idx)) if self.tables[idx.ext_offset()].class_name.is_some()) {
            return;
        }
        let calls = Self::calls_of(g, field_name);
        if !calls.is_empty() {
            self.deferred_call_fields.insert(expr, calls);
        }
    }

    /// Register the field the write `g` typed as the table it writes (its literal
    /// `expr`) for the table-field harvest when `g` is an unannotated `t.f = {}`, whose
    /// file types the field by the list it builds there. The files writing the field
    /// are collected in `finish`.
    fn defer_table_field(&mut self, expr: ExprId, g: &crate::annotations::ExternalGlobal) {
        if let crate::annotations::ExternalGlobalKind::TableField(path, field, crate::annotations::FieldValueKind::Table(_)) = &g.kind
            && g.returns.is_empty()
        {
            self.deferred_table_fields.insert(expr, (g.name.clone(), path.clone(), field.clone()));
        }
    }

    /// The registry of the tables slots live on (`shared::SlotTables`).
    fn slot_tables(&self) -> super::shared::SlotTables<'_> {
        super::shared::SlotTables {
            tables: &self.tables,
            exprs: &self.exprs,
            symbols: &self.symbols,
            non_class_tables: &self.non_class_tables,
            stub_globals: Some(&self.stubs_base.scope0_symbols),
            sub_tables: &self.sub_tables,
            ctor_entries: &self.ctor_entries,
            call_field_methods: &self.call_field_methods,
            addon_table_idx: self.addon_table_idx,
            scope0_symbols: &self.scope0_symbols,
            stub_symbols_end: self.stubs_base.stub_symbols_end,
            stub_exprs_end: self.stubs_base.exprs.len(),
            workspace_classes: Some(&self.workspace_classes),
            classes: Some(&self.classes),
            declared_classes: Some(&self.declared_classes),
            deferred_call_globals: &self.deferred_call_globals,
            call_instances: &self.call_instances,
        }
    }

    /// Whether a harvest types the field the write `g` writes at `path` under its
    /// root: a slot's (a field of the addon namespace, of a workspace or built-in
    /// global's table, of a table a workspace class's field holds) or the class
    /// harvest's (a workspace class's own field). A literal written anywhere else (a
    /// field a typed local adds to a built-in class, a member written through a local
    /// and moved to a field the local is assigned to) keeps the type its value gives
    /// it, as do the members an `@returns-enum` call builds (the callee's declaration).
    fn harvest_covers(&self, g: &crate::annotations::ExternalGlobal, path: &[String]) -> bool {
        !g.moved_from_local && !g.enum_members && (g.name == crate::annotations::ADDON_NS_NAME
            || self.slot_tables().slot_container(&g.name, path).is_some()
            || (path.is_empty() && self.declared_classes.contains(&g.name) && self.classes.contains_key(&g.name)))
    }

    /// Whether the unannotated literal write `g` (`Enum.X = nil`, `T.Flag = true`, a
    /// stored function value) leaves the field `field_name` of the table at
    /// `local_idx` as a built-in stub declares it, as a `nil` written to a stub global
    /// does: the stub's declaration is what every file reads, the literal only what
    /// this file wrote there.
    fn keeps_stub_field(&self, local_idx: usize, field_name: &str, value_kind: &crate::annotations::FieldValueKind, g: &crate::annotations::ExternalGlobal) -> bool {
        use crate::annotations::FieldValueKind;
        g.returns.is_empty()
            && matches!(value_kind, FieldValueKind::String(_) | FieldValueKind::Number(_) | FieldValueKind::Boolean | FieldValueKind::Nil | FieldValueKind::Function)
            && self.tables[local_idx].fields.get(field_name).is_some_and(|fi| {
                fi.expr.is_external()
                    && fi.expr.ext_offset() < self.stubs_base.exprs.len()
                    && !crate::analysis::deferred::field_is_coarse_placeholder(fi, self.stubs_base)
            })
    }

    /// Account for a write `g` of the field `field_name` of `table_idx` that another
    /// write typed first: when the field is registered for the call-field harvest, it
    /// may hold this write's value too. A call joins the harvest, which refines the
    /// field only when all its calls agree; any other write ends it.
    fn note_field_write(&mut self, table_idx: TableIndex, field_name: &str, g: &crate::annotations::ExternalGlobal) {
        let Some(expr) = self.tables[table_idx.ext_offset()].fields.get(field_name).map(|fi| fi.expr) else { return };
        let calls = Self::calls_of(g, field_name);
        let Some(registered) = self.deferred_call_fields.get_mut(&expr) else { return };
        if calls.is_empty() {
            self.deferred_call_fields.remove(&expr);
            return;
        }
        for call in calls {
            if !registered.iter().any(|c| c.path == call.path && c.call_offset == call.call_offset) {
                registered.push(call);
            }
        }
    }

    /// The calls the write `g` of `field_name` records its value comes from
    /// (`ExternalGlobal::assigned_call_offset`, `extra_call_offsets`): its own
    /// right-hand side, or the call initializing the local it assigns
    /// (`assigned_call_local`).
    fn calls_of(g: &crate::annotations::ExternalGlobal, field_name: &str) -> Vec<crate::analysis::deferred::DeferredCallField> {
        use crate::analysis::deferred::{CallTarget, DeferredCallField};
        use crate::annotations::{ExternalGlobalKind, FieldValueKind};
        let (Some(call_offset), Some(path)) = (g.assigned_call_offset, &g.source_path) else { return Vec::new() };
        let target = match (&g.assigned_call_local, &g.kind) {
            (Some(local), ExternalGlobalKind::TableField(..)) => {
                CallTarget::Local(crate::annotations::function_locals::call_local_name(local).to_string())
            }
            (None, ExternalGlobalKind::TableField(_, _, FieldValueKind::FunctionCall { .. })) => CallTarget::Field(field_name.to_string()),
            _ => return Vec::new(),
        };
        std::iter::once(call_offset).chain(g.extra_call_offsets.iter().copied())
            .map(|call_offset| DeferredCallField { path: path.clone(), call_offset, target: target.clone() })
            .collect()
    }

    /// Bundle the IR arenas and class/alias registries into a [`FnBuildCtx`] for
    /// `build_function`/`materialize_fun_type` (mirrors `BuildContext::fn_build_ctx`).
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
            implicit_protected_prefix: self.implicit_protected_prefix,
        }
    }

    /// Bundle the arenas and logs `merge_ctor_fields` writes into (mirrors
    /// `BuildContext::ctor_fields_ctx`).
    fn ctor_fields_ctx(&mut self) -> CtorFieldsCtx<'_> {
        CtorFieldsCtx {
            tables: &mut self.tables,
            exprs: &mut self.exprs,
            number_literals: &mut self.number_literals,
            string_literals: &mut self.string_literals,
            field_locations: &mut self.field_locations,
            ctor_entries: &mut self.ctor_entries,
            nested_calls: &mut self.nested_ctor_calls,
            type_literals: false,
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

    /// Returns the stub aliases the workspace only extended; see
    /// [`Self::retype_stub_params_for_extended_aliases`].
    fn register_classes_and_aliases(&mut self, ws_classes: &[ClassDecl], ws_aliases: &[AliasDecl]) -> HashSet<String> {
        self.declared_classes = ws_classes.iter().map(|c| c.name.clone()).collect();
        self.workspace_classes = self.declared_classes.clone();
        // Register new class names with `skip_existing = true`, leaving any
        // collision with a *stub* class name ADDITIVE: its fields merge onto the
        // existing slot via `populate_class_fields`, exactly as a
        // workspace-to-workspace partial `@class` augmentation does. We
        // deliberately do NOT replace the stub table, because reuse of a stub name
        // is frequently a legitimate *augmentation* (e.g.
        // `@class ScrollBoxListMixin : CallbackRegistryMixin` that adds a
        // synthesized `.Event` enum via `@generates-events`, or a library adding a
        // field) — replacing would strip the stub's (and any synthesized) fields
        // workspace-wide. The "fresh record reused a builtin name" case (the
        // motivating `missing-fields` false positive) is handled without touching
        // the stub table: per-file `prescan` skips importing stub fields into a
        // local `@class` that declares its own `@field` contract, and
        // `diagnostics::missing_fields` scopes the required-field set to the
        // workspace's declared fields for such classes. `class-shadows-builtin`
        // warns at the declaration.
        //
        // The cold-path-only class_locations/constructor_method_names side maps
        // are not kept here (the warm path derives them from stubs_base in
        // finish()).
        super::shared::register_classes_and_aliases(
            ws_classes, ws_aliases,
            &mut super::shared::ClassAliasRegistry {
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
            true,
            true,
        )
    }

    /// Re-resolve the parameters of stub functions declared with a stub alias the
    /// workspace extended (`---@alias AceGUIWidgetType` + `---|"MyWidget"`): the
    /// blob resolved them against the stub's alias. An alias the workspace
    /// replaces leaves them as the blob has them — that is usually an addon type
    /// that merely shares a stub alias's name (`ItemInfo`).
    fn retype_stub_params_for_extended_aliases(&mut self, extended: &HashSet<String>) {
        fn names_alias(at: &AnnotationType, names: &HashSet<String>) -> bool {
            match at {
                AnnotationType::Simple(name) => names.contains(name.as_str()),
                AnnotationType::Union(parts) | AnnotationType::Intersection(parts) => {
                    parts.iter().any(|p| names_alias(p, names))
                }
                AnnotationType::NonNil(inner) => names_alias(inner, names),
                _ => false,
            }
        }
        if extended.is_empty() { return; }
        for f in 0..self.stubs_base.functions_len() {
            let func = &self.functions[f];
            if !func.param_annotations.iter().any(|at| names_alias(at, extended)) { continue; }
            let params: Vec<(SymbolIndex, AnnotationType, bool)> = func.param_annotations.iter()
                .zip(&func.args)
                .zip(&func.param_optional)
                .filter(|((at, _), _)| names_alias(at, extended))
                .map(|((at, &sym), &optional)| (sym, at.clone(), optional))
                .collect();
            let generics = func.generic_constraints_raw.clone();
            for (sym, at, optional) in params {
                let vt = PreResolvedGlobals::resolve_annotation_gen(&at, &generics, &mut self.fn_build_ctx())
                    .map(|vt| if optional { ValueType::union(vt, ValueType::Nil) } else { vt });
                if let Some(version) = self.symbols[sym.ext_offset()].versions.first()
                    && version.resolved_type != vt
                {
                    self.symbols[sym.ext_offset()].versions[0].resolved_type = vt;
                }
            }
        }
    }

    fn populate_class_fields(&mut self, ws_classes: &[ClassDecl]) {
        super::shared::populate_class_fields(
            ws_classes,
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


    fn build_methods_and_table_fields(&mut self, ws_globals: &[crate::annotations::ExternalGlobal], ws_classes: &[ClassDecl], class_field_paths: &mut ClassFieldPaths) {
        use crate::annotations::{ExternalGlobalKind, FieldValueKind};
        // A built-in class the workspace defines as well (a FrameXML mixin whose
        // source is in the workspace: `M = {}`, `M = CreateFromMixins(...)`) is its
        // class, typed by the class harvest: no slot root.
        self.workspace_classes.extend(ws_globals.iter()
            .filter(|g| matches!(g.kind, ExternalGlobalKind::Table | ExternalGlobalKind::Variable(_) | ExternalGlobalKind::FieldRef(..)))
            .map(|g| g.name.clone()));

        // A `---@type` on any write of a global types the table its other writes
        // build (`X = nil ---@type T`, `X = X or {}` in a handler).
        for (name, at) in super::shared::variable_type_annotations(ws_globals) {
            if !self.table_global_types.contains_key(name)
                && let Some(vt) = self.resolve_write_annotation(at)
            {
                self.table_global_types.insert(name.to_string(), vt);
            }
        }
        for g in ws_globals {
            if let ExternalGlobalKind::Table = &g.kind {
                if !g.declares_class && let Some(at) = g.returns.first()
                    && !self.table_global_types.contains_key(&g.name)
                    && let Some(vt) = self.resolve_write_annotation(at)
                {
                    self.table_global_types.insert(g.name.clone(), vt);
                }
                if self.classes.contains_key(&g.name) {
                    self.class_globals.insert(g.name.clone());
                    if let Some(path) = &g.source_path {
                        self.table_source_locations.insert(g.name.clone(), ExternalLocation {
                            path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                        });
                    }
                } else if !self.non_class_tables.contains_key(&g.name) {
                    if self.is_stub_global(&g.name) { continue; }
                    if let Some(class_idx) = super::shared::table_global_class_alias(g, &self.classes, false) {
                        // Declared as a differently-named class (`---@class Foo` on
                        // `Bar = {}`): the global is that class, so its members land there.
                        self.classes.insert(g.name.clone(), class_idx);
                        self.class_globals.insert(g.name.clone());
                    } else {
                        let table_idx = TableIndex(EXT_BASE + self.tables.len());
                        self.tables.push(TableInfo::default());
                        self.non_class_tables.insert(g.name.clone(), table_idx);
                    }
                    if let Some(path) = &g.source_path {
                        self.table_source_locations.insert(g.name.clone(), ExternalLocation {
                            path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                        });
                    }
                }
            }
            // Variable assigned from a function call that matches a known class name
            // (e.g. `BaseFrame = DefineClass("BaseFrame", "Container")`) — treat as a
            // class global so the class registration path sets the correct Table type.
            if let ExternalGlobalKind::Variable(FieldValueKind::FunctionCall { .. }) = &g.kind
                && self.classes.contains_key(&g.name)
                && !super::shared::declares_other_class(g) {
                self.class_globals.insert(g.name.clone());
                if let Some(path) = &g.source_path {
                    self.table_source_locations.insert(g.name.clone(), ExternalLocation {
                        path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                    });
                }
            }
        }

        // Create/extend addon namespace table for workspace globals
        if ws_globals.iter().any(|g| g.name == crate::annotations::ADDON_NS_NAME) {
            if let Some(idx) = self.addon_table_idx {
                self.non_class_tables.insert(crate::annotations::ADDON_NS_NAME.to_string(), idx);
            } else {
                let table_idx = TableIndex(EXT_BASE + self.tables.len());
                self.tables.push(TableInfo::default());
                self.non_class_tables.insert(crate::annotations::ADDON_NS_NAME.to_string(), table_idx);
                self.addon_table_idx = Some(table_idx);
            }
        }

        // Auto-create tables for workspace method/field targets
        let call_objects = super::shared::call_object_globals(ws_globals);
        let table_globals = super::shared::table_global_names(ws_globals);
        for g in ws_globals {
            let target_name = match &g.kind {
                ExternalGlobalKind::Method(_, _, _) | ExternalGlobalKind::TableField(_, _, _) => &g.name,
                _ => continue,
            };
            if self.classes.contains_key(target_name) || self.non_class_tables.contains_key(target_name) {
                continue;
            }
            // Prefer merging onto an existing stub namespace table (e.g. library
            // methods/fields on `Settings`) over a fresh shadow table nothing
            // resolves the name to. Registering it as a non-class table routes the
            // Method/TableField handlers (and the go-to-def alt-location bridge in
            // `build_on_stubs`) at the real stub table.
            if let Some(stub_idx) = self.stub_namespace_table(target_name) {
                self.non_class_tables.insert(target_name.clone(), stub_idx);
                continue;
            }
            // The object of the call assigned to it holds them, its type the call's
            // (`PreResolvedGlobals::call_global_instances`); named after the global,
            // which it is alone where the call says no more than "a table".
            if call_objects.contains(target_name.as_str()) && !self.is_stub_global(target_name) {
                let idx = super::shared::call_instance_table(&mut self.call_instances, &mut self.tables, target_name);
                self.tables[idx.ext_offset()].class_name = Some(target_name.clone());
                self.non_class_tables.insert(target_name.clone(), idx);
                continue;
            }
            // One no file assigns a table (another addon's, `X = ns`, `_G["Lib"] = lib`)
            // has more than what these files define on it by its name, and keeps the type
            // of its value where they only define it through a local holding the global.
            let is_table = table_globals.contains(target_name.as_str());
            if g.through_alias && !is_table {
                continue;
            }
            let table_idx = TableIndex(EXT_BASE + self.tables.len());
            self.tables.push(TableInfo {
                class_name: Some(target_name.clone()),
                open_mixin: !is_table,
                ..Default::default()
            });
            self.classes.insert(target_name.clone(), table_idx);
        }

        // Re-check variable globals against the now-populated class map.
        // The first pass (above) only catches names that were already in self.classes
        // from @class declarations or stubs. This pass catches names whose class tables
        // were auto-created from method/field definitions (e.g. `Derived =
        // CreateFromMixins(Base)` followed by `function Derived:Method()`).
        for g in ws_globals {
            if let ExternalGlobalKind::Variable(_) = &g.kind
                && self.classes.contains_key(&g.name)
                && !self.class_globals.contains(&g.name)
                && !super::shared::declares_other_class(g)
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
                merge_table_fields(sub_idx, entries, &mut self.tables, &mut self.exprs, &mut self.number_literals, &mut self.string_literals, &mut self.ctor_entries, &mut self.nested_ctor_calls, false);
            }
        }

        // Build workspace method entries (unified — see `build` for semantics).
        // Collect all known constructor method names so methods matching these names
        // are auto-registered as constructors (e.g. __init from @constructor __init on Class).
        let mut constructor_method_names: HashSet<&str> = HashSet::default();
        for name in &self.stubs_base.constructor_method_names {
            constructor_method_names.insert(name.as_str());
        }
        for class in ws_classes {
            for cname in &class.constructor_methods {
                constructor_method_names.insert(cname.as_str());
            }
        }
        // Invariant: a name must not appear in both classes and non_class_tables.
        // The Method handler relies on this to decide whether to use deep paths.
        debug_assert!(
            self.non_class_tables.keys().all(|n| !self.classes.contains_key(n)),
            "name in both classes and non_class_tables"
        );

        // Process `@meta`-annotated method overrides before any other declaration
        // of the same (class, method) key. The `seen_methods` dedup of
        // `build_methods` routes every occurrence after the first into overload
        // synthesis, and only the first reaches the stub-override path — so without
        // this, whether a `@meta` override displaces the built-in stub would depend
        // on scan/file order: a non-`@meta` declaration iterated first (e.g. a
        // vendored `Libs/AceDB-3.0/…` ahead of an alphabetically-later `types.lua`)
        // would claim the field and demote the override to a plain overload. Stable
        // sort, gated on presence, so the common no-override case keeps its
        // original order exactly.
        fn is_meta_method_override(g: &crate::annotations::ExternalGlobal) -> bool {
            matches!(&g.kind, crate::annotations::ExternalGlobalKind::Method(..))
                && g.is_meta
                && super::global_has_type_annotations(g)
        }
        let mut method_order: Vec<usize> = (0..ws_globals.len()).collect();
        if ws_globals.iter().any(is_meta_method_override) {
            method_order.sort_by_key(|&i| !is_meta_method_override(&ws_globals[i]));
        }

        let mut pass = MethodPass {
            order: method_order,
            constructor_method_names,
            call_fields: call_field_writes(ws_globals),
            ctor_functions: ctor_function_fields(ws_classes),
            seen_methods: HashSet::default(),
            exported_functions: HashMap::default(),
            meta_overridden_methods: HashSet::default(),
        };
        self.build_methods(ws_globals, ws_classes, class_field_paths, &mut pass, false);

        // Materialize each global table's constructor entries (`X = { a = 1 }`), but
        // not onto a built-in namespace table: `X = X or { ... }` keeps the stub's.
        for g in ws_globals {
            if !matches!(g.kind, ExternalGlobalKind::Table) || g.ctor_fields.is_empty() { continue; }
            if self.is_stub_global(&g.name) { continue; }
            let Some(&table_idx) = self.non_class_tables.get(&g.name) else { continue };
            merge_ctor_fields(g, table_idx, self.ctor_fields_ctx());
        }

        // Build workspace table field entries (unified — see `build` for semantics).
        for g in ws_globals {
            if let ExternalGlobalKind::TableField(path, field_name, value_kind) = &g.kind {
                if matches!(value_kind, FieldValueKind::Unknown) && g.returns.is_empty() { continue; }
                if class_field_paths.skips(&self.class_globals, g, path) { continue; }
                let Some(&root_idx) = self.non_class_tables.get(&g.name).or_else(|| self.classes.get(&g.name)) else { continue };
                let Some((leaf_idx, leaf_parent_name)) = walk_deep_path(
                    root_idx, &g.name, path,
                    &mut self.deep_path_ctx(), g,
                ) else { continue };
                let local_idx = leaf_idx.ext_offset();
                if self.keeps_stub_field(local_idx, field_name, value_kind, g) {
                    record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
                    continue;
                }
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS)
                // and None-annotated fields (auto-created by walk_deep_path during method processing).
                // Even when skipping, record the source location for go-to-definition.
                if self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| fi.annotation.as_ref()
                        .is_some_and(|a| !matches!(a, ValueType::Any | ValueType::Table(None))
                            && !super::shared::shape_yields_to_class(Some(a), &g.returns, &self.classes, &self.tables))) {
                    if self.tables[local_idx].fields.get(field_name).is_some_and(|fi| super::shared::takes_declared_type_text(fi, g))
                        && let Some(fi) = self.tables[local_idx].fields.get_mut(field_name)
                    {
                        fi.annotation_text = super::shared::declared_type_text(g);
                    }
                    // A constructor written where another file's built an anonymous
                    // table (two flavor files' `X.Events = { ... }`): its entries are
                    // that table's fields too, which their files' writes type (slots).
                    if let FieldValueKind::Table(sub_fields) = value_kind
                        && super::shared::declared_type_text(g).is_none()
                        && let Some(existing) = self.tables[local_idx].fields.get(field_name).filter(|fi| fi.annotation_text.is_none())
                        && let Some(ValueType::Table(Some(sub_idx))) = existing.annotation.clone()
                        && self.tables[sub_idx.ext_offset()].class_name.is_none()
                        && self.tables[sub_idx.ext_offset()].value_type.is_none()
                    {
                        let type_literals = !self.harvest_covers(g, path);
                        merge_table_fields(sub_idx, sub_fields, &mut self.tables, &mut self.exprs, &mut self.number_literals, &mut self.string_literals, &mut self.ctor_entries, &mut self.nested_ctor_calls, type_literals);
                    }
                    record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
                    self.note_field_write(leaf_idx, field_name, g);
                    continue;
                }
                let covered = self.harvest_covers(g, path);
                let value_type = if !g.returns.is_empty() {
                    self.resolve_write_annotation(&g.returns[0])
                } else {
                    match value_kind {
                        // A literal is its file's where a harvest types the field (the
                        // slot's, the class harvest's): the build says only that the
                        // field exists. A `nil` declares it, which no harvest says (a
                        // write discovery misses may give it a value).
                        FieldValueKind::String(_) | FieldValueKind::Number(_) | FieldValueKind::Boolean | FieldValueKind::Function if covered => Some(ValueType::Any),
                        FieldValueKind::String(_) => Some(ValueType::String(None)),
                        FieldValueKind::Number(_) => Some(ValueType::Number),
                        FieldValueKind::Boolean => Some(ValueType::Boolean(None)),
                        FieldValueKind::Function => Some(ValueType::Function(None)),
                        FieldValueKind::Nil => Some(ValueType::Nil),
                        FieldValueKind::Table(sub_fields) => {
                            let sub_idx = TableIndex(EXT_BASE + self.tables.len());
                            self.tables.push(TableInfo::default());
                            let sub_local = sub_idx.ext_offset();
                            populate_table_fields(sub_local, sub_fields, &mut self.tables, &mut self.exprs, &mut self.number_literals, &mut self.string_literals, &mut self.nested_ctor_calls, !covered);
                            self.sub_tables.insert((leaf_parent_name.clone(), field_name.clone()), sub_idx);
                            Some(ValueType::Table(Some(sub_idx)))
                        }
                        FieldValueKind::FunctionCall { .. } => None,
                        FieldValueKind::FieldRef(_) => None,
                        // Both handled in the second pass (gated out above when returns is empty).
                        FieldValueKind::Unknown => unreachable!(),
                    }
                };
                if let Some(vt) = value_type {
                    // When overriding a field auto-created by walk_deep_path (annotation=None),
                    // merge the definitions walked into it (`merge_walked_fields`) into the
                    // written table so they remain accessible through its type: class-declared
                    // fields (@field annotations) take precedence, and a constructor's function
                    // entry takes the method defined there. A constructor entry — a global
                    // constructor's (`ctor_entries`), or one `ClassFieldPaths` opened (still
                    // its placeholder annotation) — moves only into an anonymous table: copied
                    // into a class's own table, its contents would reach every instance.
                    let anonymous_value = matches!(vt, ValueType::Table(Some(idx)) if self.tables[idx.ext_offset()].class_name.is_none());
                    if let ValueType::Table(Some(class_idx)) = &vt
                        && let Some(existing_fi) = self.tables[local_idx].fields.get(field_name)
                        && match &existing_fi.annotation {
                            None => anonymous_value || !self.ctor_entries.contains(&(leaf_idx, field_name.clone())),
                            Some(ValueType::Table(None)) => anonymous_value,
                            _ => false,
                        }
                        && existing_fi.expr.is_external()
                        && let Expr::Literal(ValueType::Table(Some(sub_idx))) = &self.exprs[existing_fi.expr.ext_offset()]
                    {
                        let sub_idx = *sub_idx;
                        let class_idx = *class_idx;
                        if sub_idx != class_idx {
                            // What was defined through a top-level namespace field, kept
                            // as it was for its addon: a class takes only what it lacks.
                            if g.name == crate::annotations::ADDON_NS_NAME && path.is_empty() {
                                self.addon_ns_field_tables.entry(field_name.clone()).or_default().push(sub_idx);
                            }
                            let path = format!("{leaf_parent_name}.{field_name}");
                            merge_walked_fields(sub_idx, class_idx, &path, &mut self.tables, &self.exprs, &mut self.sub_tables, 0);
                            // The methods defined through the field (`function T.Field:M()`)
                            // are the class's when the write declares one (`---@class C`
                            // on `T.Field = { … }`): their receiver is the class too. The
                            // cold build keeps the walked table as the field (it merges no
                            // walked table into a class), so its methods and receivers stay
                            // that table's.
                            if self.tables[class_idx.ext_offset()].class_name.is_some() {
                                self.retype_moved_receivers(sub_idx, class_idx);
                            }
                            // Update sub_tables so deeper paths resolve against the class table.
                            self.sub_tables.insert((leaf_parent_name.clone(), field_name.clone()), class_idx);
                        }
                    }
                    let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                    self.exprs.push(Expr::Literal(vt.clone()));
                    if let FieldValueKind::Number(Some(val)) = value_kind && !covered {
                        self.number_literals.insert(expr_idx, val.clone());
                    }
                    self.defer_call_field(expr_idx, &vt, g, field_name);
                    self.defer_table_field(expr_idx, g);
                    // An explicit table constructor (`X.field = { ... }`) is a real,
                    // author-written `table`-typed field even when its shape came out
                    // empty — positional/bracket keys aren't captured by the value-kind
                    // scan, so `{ "a", "b" }` / `{ [1] = x }` / `{}` all yield an empty
                    // `Table`. Give it an annotation so the prescan overlay-import keeps
                    // it cross-file: annotation-less table fields are dropped there as
                    // speculative `self.x = call()` placeholders, which would
                    // false-positive a cross-file read as `undefined-field`. The
                    // sub-table index in `vt` is preserved, so later deep-path writes
                    // (`X.field.k = v`) still resolve against it.
                    let annotation = if !g.returns.is_empty() || matches!(value_kind, FieldValueKind::Table(_)) {
                        Some(vt)
                    } else {
                        None
                    };
                    // A constructor's table at a top-level namespace field, kept for
                    // its addon should a sibling's write replace it here.
                    if g.name == crate::annotations::ADDON_NS_NAME && path.is_empty()
                        && matches!(value_kind, FieldValueKind::Table(_))
                        && let Some(ValueType::Table(Some(t))) = &annotation
                        && self.tables[t.ext_offset()].class_name.is_none()
                    {
                        self.addon_ns_field_tables.entry(field_name.clone()).or_default().push(*t);
                    }
                    let mut field = super::shared::scan_literal_field(expr_idx, field_name, annotation, g.flavor_guard, self.implicit_protected_prefix, g.visibility);
                    field.annotation_text = super::shared::declared_type_text(g);
                    self.tables[local_idx].fields.insert(field_name.clone(), field);
                    self.ctor_entries.remove(&(leaf_idx, field_name.clone()));
                    record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
                }
            }
        }
        // The methods of exported local tables, onto the tables the writes above
        // export them as (see `ExternalGlobal::export_method`).
        self.build_methods(ws_globals, ws_classes, class_field_paths, &mut pass, true);
        // Second pass: the fields only known to exist (`Unknown`)
        for g in ws_globals {
            if let ExternalGlobalKind::TableField(path, field_name, value_kind) = &g.kind {
                if !matches!(value_kind, FieldValueKind::Unknown) || !g.returns.is_empty() { continue; }
                if class_field_paths.skips(&self.class_globals, g, path) { continue; }
                let Some(&root_idx) = self.non_class_tables.get(&g.name).or_else(|| self.classes.get(&g.name)) else { continue };
                let Some((leaf_idx, _)) = walk_deep_path(
                    root_idx, &g.name, path,
                    &mut self.deep_path_ctx(), g,
                ) else { continue };
                let local_idx = leaf_idx.ext_offset();
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS),
                // but not one the class declares (`---@field items table`).
                // Even when skipping, record the source location for go-to-definition.
                let declared = self.tables[local_idx].class_name.as_ref()
                    .and_then(|class| self.declared_class_fields.get(class))
                    .is_some_and(|fields| fields.contains(field_name));
                if self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| declared || !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))) {
                    record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
                    self.note_field_write(leaf_idx, field_name, g);
                    continue;
                }
                // Existence only: what files write there types it (`any` until then).
                self.existence_fields.insert((leaf_idx, field_name.clone()));
                let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                self.exprs.push(Expr::Literal(ValueType::Any));
                self.tables[local_idx].fields.insert(field_name.clone(),
                    super::shared::scan_literal_field(expr_idx, field_name, None, g.flavor_guard, self.implicit_protected_prefix, g.visibility));
                record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
            }
        }
        // Fields written through another file's table global (`ForeignField`), and
        // functions defined through a local holding a global that is no table of its own
        // here: their existence, `any` until what their files write types them.
        let call_globals = super::shared::call_global_names(ws_globals);
        for g in ws_globals {
            let (path, field_name) = match &g.kind {
                ExternalGlobalKind::ForeignField(path, field_name) => (path, field_name),
                ExternalGlobalKind::Method(path, name, _)
                    if g.through_alias && !self.classes.contains_key(&g.name) && !self.non_class_tables.contains_key(&g.name) => (path, name),
                _ => continue,
            };
            if self.is_stub_global(&g.name) { continue; }
            // A field of a global holding a workspace class is the class's.
            let class = super::shared::foreign_class_table(&self.class_globals, &self.classes, &self.tables, &g.name)
                .filter(|_| path.is_empty());
            // A global a call creates holds what files write on it on a table of its own.
            if class.is_none() && call_globals.contains(g.name.as_str()) && self.slot_tables().slot_table(&g.name, &[]).is_none() {
                super::shared::call_instance_table(&mut self.call_instances, &mut self.tables, &g.name);
            }
            let Some(leaf_idx) = class.or_else(|| self.slot_tables().slot_table(&g.name, path)).or_else(|| {
                let root = self.slot_tables().slot_table(&g.name, &[])?;
                super::shared::materialize_slot_path(&mut self.tables, &mut self.exprs, &mut self.existence_fields, &mut self.sub_tables, root, &g.name, path)
            }) else { continue };
            if super::shared::add_existence_field(&mut self.tables, &mut self.exprs, leaf_idx, field_name, g, self.implicit_protected_prefix) {
                self.existence_fields.insert((leaf_idx, field_name.clone()));
            }
            record_field_location(&mut self.field_locations, leaf_idx, field_name, g);
        }
    }

    /// Retype the implicit `self` of the methods `from`'s fields hold, typed as
    /// `from` (`shared::type_method_receiver`), as `to`, the table they moved into.
    fn retype_moved_receivers(&mut self, from: TableIndex, to: TableIndex) {
        let funcs: Vec<FunctionIndex> = self.tables[from.ext_offset()].fields.values()
            .filter(|fi| fi.expr.is_external())
            .filter_map(|fi| match &self.exprs[fi.expr.ext_offset()] {
                Expr::FunctionDef(f) if f.is_external() => Some(*f),
                _ => None,
            })
            .collect();
        for func in funcs {
            let Some(&self_sym) = self.functions[func.ext_offset()].args.first() else { continue };
            if let Some(ver) = self.symbols[self_sym.ext_offset()].versions.first_mut()
                && ver.resolved_type == Some(ValueType::Table(Some(from)))
            {
                ver.resolved_type = Some(ValueType::Table(Some(to)));
            }
        }
    }

    /// Build the methods of `ws_globals`, in `pass.order`: those of exported local
    /// tables (`export_method`) when `exported`, which land on the tables the field
    /// writes exporting them create, the others before those writes.
    fn build_methods(&mut self, ws_globals: &[crate::annotations::ExternalGlobal], ws_classes: &[ClassDecl], class_field_paths: &mut ClassFieldPaths, pass: &mut MethodPass<'_>, exported: bool) {
        use crate::annotations::ExternalGlobalKind;
        let dummy_node = DefNode::DUMMY;
        for &gi in &pass.order {
            let g = &ws_globals[gi];
            if g.export_method != exported { continue; }
            if let ExternalGlobalKind::Method(path, method_name, is_colon) = &g.kind {
                let is_addon_ns = g.name == crate::annotations::ADDON_NS_NAME;
                let is_non_class_table = self.non_class_tables.contains_key(&g.name);
                let through_call = path.first().is_some_and(|first| pass.call_fields.contains(&(g.name.as_str(), first.as_str())));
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
                let dedupe_key = if use_deep_path {
                    (format!("{}.{}", g.name, path.join(".")), method_name.clone())
                } else {
                    (g.name.clone(), method_name.clone())
                };
                if !pass.seen_methods.insert(dedupe_key) && !g.is_override {
                    // Duplicate method definition — synthesize an overload from
                    // the duplicate so both signatures participate in resolution.
                    // Skip unannotated duplicates: they carry no additional type
                    // info and would just produce a spurious `-> any`/`-> nil` overload.
                    let local_idx = target_idx.ext_offset();
                    let existing_func_idx = self.tables[local_idx].fields.get(method_name)
                        .and_then(|field| {
                            if let Expr::FunctionDef(fi) = self.exprs[field.expr.ext_offset()] { Some(fi) } else { None }
                        });
                    if !super::global_has_type_annotations(g) {
                        // Unannotated duplicate — dropped (no extra type info). Before
                        // dropping it, record an arity disagreement so `call_arity`
                        // doesn't flag the other flavor's call sites against the one
                        // surviving definition (see `conflicting_arity_funcs`).
                        if let Some(existing_func_idx) = existing_func_idx {
                            let existing_local = existing_func_idx.ext_offset();
                            if super::duplicate_def_arity_conflicts(
                                &self.functions[existing_local], &self.symbols, &g.params,
                            ) {
                                self.conflicting_arity_funcs.insert(existing_func_idx);
                            }
                        }
                        continue;
                    }
                    // A `@meta` override owns this method (it was processed first):
                    // drop the duplicate instead of overloading, so the override's
                    // signature is the sole one at call sites.
                    if pass.meta_overridden_methods.contains(&(target_idx, method_name.clone())) {
                        continue;
                    }
                    if let Some(existing_func_idx) = existing_func_idx {
                        let ovl = super::overload_from_duplicate_def(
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
                let func_idx = match shared_key.as_ref().and_then(|key| pass.exported_functions.get(key)) {
                    Some(&func_idx) => func_idx,
                    None => {
                        let func_idx = PreResolvedGlobals::build_function(
                            FnMeta::from_global(
                                g, *is_colon, target_class_name.as_deref(), &target_class_type_params, dummy_node,
                            ),
                            &mut self.fn_build_ctx(),
                        );
                        if let Some(source_path) = &g.source_path {
                            self.function_locations.insert(func_idx, ExternalLocation {
                                path: source_path.clone(), start: g.def_start, end: g.def_end,
                                name_start: g.name_start, name_end: g.name_end, ..Default::default()
                            });
                            super::shared::register_deferred_sig(g, func_idx, &mut self.deferred_returns, &mut self.deferred_params);
                            // A method of a call's object has the receiver the call gives in
                            // its file (see the cold build): its file's harvest types it.
                            // So does one of a global a call creates, named after it here.
                            if *is_colon && (through_call || (path.is_empty() && self.call_instances.contains_key(&g.name))) {
                                self.deferred_params.insert(func_idx);
                            }
                            if *is_colon && !through_call
                                && super::shared::type_method_receiver(&mut self.fn_build_ctx(), func_idx, target_idx)
                                && is_addon_ns
                            {
                                self.addon_ns_methods.push(func_idx);
                            }
                            // Record display name for unused-function diagnostics.
                            if let Some(display_name) = g.method_display_name() {
                                self.function_names.insert(func_idx, display_name);
                            }
                            self.function_to_field.insert(func_idx, (target_idx, method_name.clone()));
                        }
                        if let Some(key) = shared_key {
                            pass.exported_functions.insert(key, func_idx);
                        }
                        func_idx
                    }
                };
                let expr_id = ExprId(EXT_BASE + self.exprs.len());
                self.exprs.push(Expr::FunctionDef(func_idx));

                let local_idx = target_local;
                let accessor_vis = if !path.is_empty() && !is_addon_ns {
                    let mut vis = None;
                    for iname in path {
                        if let Some(&v) = self.tables[local_idx].accessors.get(iname.as_str()) {
                            vis = Some(v);
                            break;
                        }
                    }
                    if vis.is_none()
                        && let Some(ref class_name) = self.tables[local_idx].class_name {
                            let parent_names = ws_classes.iter()
                                .find(|c| c.name == *class_name)
                                .map(|c| &c.parents);
                            if let Some(parent_names) = parent_names {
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
                        }
                    vis
                } else { None };
                let visibility = accessor_vis.unwrap_or(g.visibility);
                // An annotated method declared in a workspace `---@meta` file OVERRIDES a
                // colliding built-in *stub* method of the same name (the reported "let my
                // types.lua win over the vendored stub" case, e.g. redefining
                // `AceDB-3.0:New`). We replace the stub field so hover/signature/completion
                // use the workspace signature, and record the displaced stub site as an
                // alternate go-to-definition location (`finish` → `func_alt_locations`), so
                // navigation still offers both. The `@meta` gate scopes this to deliberate
                // type-declaration files: a vendored *real* library source (e.g. an addon's
                // own copy of Ace3) is not `@meta`, so it stays additive and never churns
                // the stub types. A bare (unannotated) method leaves the richer stub in
                // place (`or_insert`), and only a *stub*-owned `FunctionDef` field is
                // displaced — a prior workspace field (a same-file `@field`, an earlier
                // `@class` method) is never clobbered.
                let displaced_stub = if g.is_meta && super::global_has_type_annotations(g) {
                    self.tables[local_idx].fields.get(method_name)
                        .and_then(|fi| match self.exprs[fi.expr.ext_offset()] {
                            Expr::FunctionDef(existing)
                                if existing.ext_offset() < self.stubs_base.stub_functions_end => Some(existing),
                            _ => None,
                        })
                } else {
                    None
                };
                let new_field = FieldInfo {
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
                let claimed_field = if let Some(stub_func) = displaced_stub {
                    if let Some(stub_loc) = self.function_locations.get(&stub_func).cloned() {
                        self.method_stub_overrides.push((func_idx, stub_loc));
                    }
                    self.tables[local_idx].fields.insert(method_name.clone(), new_field);
                    true
                } else if method_replaces_placeholder(&self.tables, &self.exprs, &pass.ctor_functions, target_idx, method_name, g.ctor_method) {
                    self.tables[local_idx].fields.insert(method_name.clone(), new_field);
                    true
                } else {
                    // `or_insert` only writes when the field is absent; we own it iff
                    // there was nothing there before.
                    let was_absent = !self.tables[local_idx].fields.contains_key(method_name);
                    self.tables[local_idx].fields.entry(method_name.clone()).or_insert(new_field);
                    was_absent
                };
                if claimed_field {
                    record_field_location(&mut self.field_locations, target_idx, method_name, g);
                }
                // When a `@meta` override owns the method, later duplicates are dropped
                // (see the duplicate branch) so its signature stays authoritative.
                if claimed_field && g.is_meta && super::global_has_type_annotations(g) {
                    pass.meta_overridden_methods.insert((target_idx, method_name.clone()));
                }
                if g.constructor || pass.constructor_method_names.contains(method_name.as_str()) {
                    self.functions[func_idx.ext_offset()].constructor = true;
                    self.tables[local_idx].constructors.insert(method_name.clone());
                }
            }
        }
    }

    fn mark_callable_classes(&mut self, callable_classes: &HashSet<String>) {
        super::shared::mark_callable_classes(callable_classes, &mut self.fn_build_ctx());
    }

    fn resolve_inheritance(&mut self, ws_classes: &[ClassDecl]) {
        super::shared::resolve_inheritance(
            ws_classes, &mut self.fn_build_ctx(),
        );
    }

    fn build_global_entries(&mut self, ws_globals: &[crate::annotations::ExternalGlobal], class_field_paths: &ClassFieldPaths) {
        use crate::annotations::{ExternalGlobalKind, FieldValueKind};
        let dummy_node = DefNode::DUMMY;

        // Build workspace global function entries
        let mut seen_functions: HashSet<&str> = HashSet::default();
        for g in ws_globals {
            if let ExternalGlobalKind::Function = &g.kind {
                if !seen_functions.insert(&g.name) { continue; }
                // Skip if already in stubs
                if self.scope0_symbols.contains_key(&SymbolIdentifier::Name(g.name.clone()))
                    || self.framexml_scope0_symbols.contains_key(&SymbolIdentifier::Name(g.name.clone())) {
                    continue;
                }

                let func_idx = PreResolvedGlobals::build_function(
                    FnMeta::from_global(g, false, None, &[], dummy_node),
                    &mut self.fn_build_ctx(),
                );
                if let Some(path) = &g.source_path {
                    let loc = ExternalLocation {
                        path: path.clone(), start: g.def_start, end: g.def_end,
                        name_start: g.name_start, name_end: g.name_end, ..Default::default()
                    };
                    self.function_locations.insert(func_idx, loc.clone());
                    self.symbol_locations.insert(SymbolIndex(EXT_BASE + self.symbols.len()), loc);
                    super::shared::register_deferred_sig(g, func_idx, &mut self.deferred_returns, &mut self.deferred_params);
                }
                self.exprs.push(Expr::FunctionDef(func_idx));

                self.register_global(&g.name, Some(ValueType::Function(Some(func_idx))));
            }
        }

        // Register workspace simple global variables. `variable_syms` holds the
        // symbols registered here (for the call/reference pass below), and
        // `created_syms` the `@creates-global` ones among them.
        let mut variable_syms: HashSet<SymbolIndex> = HashSet::default();
        let mut created_syms: HashSet<SymbolIndex> = HashSet::default();
        // The globals written a value, and the ones written another besides.
        let mut assigned: HashSet<&str> = HashSet::default();
        let mut rewritten: HashSet<&str> = HashSet::default();
        for g in ws_globals {
            if let ExternalGlobalKind::Variable(vk) = &g.kind
                && !g.deferred_call_type && !matches!(vk, FieldValueKind::Nil) && !assigned.insert(&g.name)
            {
                rewritten.insert(&g.name);
            }
        }
        for g in ws_globals {
            if let ExternalGlobalKind::Variable(vk) = &g.kind {
                if self.scope0_symbols.contains_key(&SymbolIdentifier::Name(g.name.clone()))
                    || self.framexml_scope0_symbols.contains_key(&SymbolIdentifier::Name(g.name.clone())) {
                    continue;
                }
                if self.class_globals.contains(&g.name) { continue; }
                // An author's `---@type` types it; a literal is its file's (the
                // global's slot), a `nil` declares it.
                let resolved_type = if let Some(at) = g.returns.first() {
                    self.resolve_write_annotation(at)
                } else {
                    matches!(vk, FieldValueKind::Nil).then_some(ValueType::Nil)
                };
                let sym_idx = self.register_global(&g.name, resolved_type);
                variable_syms.insert(sym_idx);
                // A created global's def range is its creating call.
                let call_offset = if g.deferred_call_type {
                    created_syms.insert(sym_idx);
                    Some(g.def_start)
                } else {
                    g.assigned_call_offset
                };
                if let Some(call_offset) = call_offset
                    && let Some(path) = &g.source_path
                {
                    let assigned = !g.deferred_call_type
                        || self.deferred_call_globals.get(&sym_idx).is_some_and(|earlier| earlier.assigned);
                    self.deferred_call_globals.insert(sym_idx, crate::analysis::deferred::DeferredCallGlobal {
                        path: path.clone(), call_offset, global: g.name.clone(), created: g.deferred_call_type, assigned, rewritten: rewritten.contains(g.name.as_str()),
                        local: g.assigned_call_local.clone(),
                    });
                }
                if g.flavor_guard != 0 {
                    self.symbols[sym_idx.ext_offset()].flavor_guard = g.flavor_guard;
                }
                if let Some(ref sv) = g.string_value {
                    self.string_values.insert(sym_idx, sv.clone());
                }
                if let Some(ref nv) = g.number_value {
                    self.number_values.insert(sym_idx, nv.clone());
                }
                if let Some(path) = &g.source_path {
                    self.symbol_locations.insert(sym_idx, ExternalLocation {
                        path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                    });
                }
            }
        }

        // Register workspace non-class tables as scope0 symbols
        let nct_entries: Vec<(String, TableIndex)> = self.non_class_tables.iter()
            .map(|(name, &idx)| (name.clone(), idx)).collect();
        let mut annotated_table_syms: Vec<(String, TableIndex, SymbolIndex)> = Vec::new();
        for (name, table_idx) in nct_entries {
            // A reused stub namespace table already owns its scope-0 symbol (from the
            // stubs); re-registering would push a fresh symbol and orphan the stub's
            // location and flavor data. Only genuinely new workspace tables need one.
            // Nor does one of a call's object (`call_object_globals`): the global is
            // that object, registered above with its call.
            if self.scope0_resolves_to(&name, table_idx) || self.call_instances.get(&name) == Some(&table_idx) {
                continue;
            }
            let annotated = self.annotated_table_global_type(&name, table_idx);
            let sym_idx = self.register_global(&name, Some(annotated.clone().unwrap_or(ValueType::Table(Some(table_idx)))));
            if annotated.is_some() {
                annotated_table_syms.push((name.clone(), table_idx, sym_idx));
            }
            if let Some(loc) = self.table_source_locations.get(&name) {
                self.symbol_locations.insert(sym_idx, loc.clone());
            }
        }

        // Register workspace callable class tables and class globals
        let class_entries: Vec<(String, TableIndex)> = self.classes.iter()
            .filter(|(name, table_idx)| {
                if self.scope0_symbols.contains_key(&SymbolIdentifier::Name((*name).clone()))
                    || self.framexml_scope0_symbols.contains_key(&SymbolIdentifier::Name((*name).clone())) {
                    return false;
                }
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

        // Type the globals assigned a call or a reference: the variables registered
        // above (created globals are left to the harvest, as in the cold path) and
        // the `X = t.field` field-ref globals, registered here even when the field
        // can't be typed so the global still exists. Resolved now so the field
        // passes below see them (`ns.x = X`), and again at the end for references
        // to fields those passes type. A call's precise type is harvested lazily
        // (`deferred_call_globals`); this coarse type is its fallback.
        let mut pending: Vec<(FieldValueKind, SymbolIndex)> = Vec::new();
        for g in ws_globals {
            match &g.kind {
                ExternalGlobalKind::Variable(vk @ (FieldValueKind::FunctionCall { .. } | FieldValueKind::FieldRef(_))) => {
                    if let Some(&sym_idx) = self.scope0_symbols.get(&SymbolIdentifier::Name(g.name.clone()))
                        && variable_syms.contains(&sym_idx)
                        && !created_syms.contains(&sym_idx)
                    {
                        pending.push((vk.clone(), sym_idx));
                    }
                }
                ExternalGlobalKind::FieldRef(table_name, field_name) => {
                    let id = SymbolIdentifier::Name(g.name.clone());
                    let sym_idx = if let Some(&existing) = self.scope0_symbols.get(&id) {
                        // Already a variable: this assignment may still type it.
                        if !variable_syms.contains(&existing) || created_syms.contains(&existing) { continue; }
                        existing
                    } else if self.framexml_scope0_symbols.contains_key(&id) {
                        continue;
                    } else {
                        let sym_idx = self.register_global(&g.name, None);
                        variable_syms.insert(sym_idx);
                        if let Some(path) = &g.source_path {
                            self.symbol_locations.insert(sym_idx, ExternalLocation {
                                path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default()
                            });
                        }
                        sym_idx
                    };
                    pending.push((FieldValueKind::FieldRef(vec![table_name.clone(), field_name.clone()]), sym_idx));
                }
                _ => {}
            }
        }
        self.resolve_assigned_types(&mut pending);

        // Fields written a call: the call's type is its file's, read through the
        // call-field harvest, a slot's or the class's. The build only says the field
        // exists, holds what is defined or written through it, or is declared.
        for g in ws_globals {
            if let ExternalGlobalKind::TableField(path, field_name, FieldValueKind::FunctionCall { callee: callee_chain, .. }) = &g.kind {
                if class_field_paths.skips(&self.class_globals, g, path) { continue; }
                let Some(&root_idx) = self.non_class_tables.get(&g.name).or_else(|| self.classes.get(&g.name)) else { continue };
                let Some((table_idx, _leaf_parent_name)) = walk_deep_path(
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
                // (a constructor entry, `t.f = {}`) before a function body's call.
                let file_table = g.in_function
                    && (is_ctor_entry || self.tables[local_idx].fields.get(field_name).is_some_and(|fi| fi.annotation.is_some()));
                if class_field_paths.written_through.contains(&g.name, path, field_name) && !file_table {
                    self.call_field_methods.insert((table_idx, field_name.clone()));
                }
                if !file_table
                    && let Some(method_table) = call_field_method_table(&self.call_field_methods, &self.tables, &self.exprs, table_idx, field_name)
                {
                    let declared = g.returns.first().and_then(|at| self.resolve_write_annotation(at));
                    let workspace_build = true;
                    keep_call_field_methods(table_idx, field_name, method_table, declared.as_ref(), &mut self.tables, workspace_build);
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    if let Some(expr) = self.tables[local_idx].fields.get(field_name).map(|fi| fi.expr) {
                        match &declared {
                            Some(vt) => self.defer_call_field(expr, vt, g, field_name),
                            None => {
                                let calls = Self::calls_of(g, field_name);
                                if !calls.is_empty() {
                                    self.deferred_call_fields.entry(expr).or_default().extend(calls);
                                }
                            }
                        }
                    }
                    continue;
                }
                // An existence-only write's `any` stands for this call as well.
                let existence = self.existence_fields.contains(&ctor_entry);
                // A typed field keeps its type; this write joins its call harvest.
                if !is_ctor_entry && !existence && self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))) {
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    self.note_field_write(table_idx, field_name, g);
                    continue;
                }
                if !g.returns.is_empty() {
                    if let Some(vt) = self.resolve_write_annotation(&g.returns[0]) {
                        let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                        self.exprs.push(Expr::Literal(vt.clone()));
                        let mut field = super::shared::scan_literal_field(expr_idx, field_name, Some(vt), 0, self.implicit_protected_prefix, g.visibility);
                        field.annotation_text = super::shared::declared_type_text(g);
                        self.tables[local_idx].fields.insert(field_name.clone(), field);
                        self.ctor_entries.remove(&ctor_entry);
                        self.existence_fields.remove(&ctor_entry);
                        record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    }
                    continue;
                }
                // A workspace function whose return its body decides.
                let body_derived = resolve_funcall_function(callee_chain, &self.global_lookup_ctx())
                    .is_some_and(|func| self.deferred_returns.contains(&func));
                // A constructor's entry stays in place (in a function body, as the
                // existence pass does an untyped value, one typed beyond a bare
                // `table`), and an existence-only write's `any`.
                let kept_entry = is_ctor_entry
                    && (!g.in_function || self.tables[local_idx].fields.get(field_name)
                        .is_some_and(|fi| !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))));
                if kept_entry || (existence && !body_derived) {
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    continue;
                }
                let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                self.exprs.push(Expr::Literal(ValueType::Any));
                self.tables[local_idx].fields.insert(field_name.clone(),
                    super::shared::scan_literal_field(expr_idx, field_name, None, 0, self.implicit_protected_prefix, g.visibility));
                self.ctor_entries.remove(&ctor_entry);
                if g.in_function && !body_derived {
                    self.existence_fields.insert(ctor_entry);
                } else {
                    self.existence_fields.remove(&ctor_entry);
                }
                record_field_location(&mut self.field_locations, table_idx, field_name, g);
                // Other files take the call's type from its file, but for a field of
                // a `@class` the class harvest types (not the addon namespace's, whose
                // fields its views don't reach as the class's).
                let class_field = self.tables[local_idx].class_name.as_ref().is_some_and(|class| !self.addon_ns_classes.contains(class));
                if body_derived || !class_field {
                    let calls = Self::calls_of(g, field_name);
                    if !calls.is_empty() {
                        self.deferred_call_fields.insert(expr_idx, calls);
                    }
                }
            }
        }

        // A field written a reference to a table holds that table: the reference
        // is the table, not a type of it. Any other value is its file's (a slot's,
        // the class's harvest), and ends a call harvest of the field — but for an
        // XML `KeyValue` naming a global (`type="global"`), which declares the field
        // that global's type, and has no analysis to harvest.
        for g in ws_globals {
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
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS).
                // Even when skipping, record the source location for go-to-definition.
                if !self.ctor_entries.contains(&ctor_entry) && self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))) {
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    self.note_field_write(table_idx, field_name, g);
                    continue;
                }
                self.note_field_write(table_idx, field_name, g);

                // Only a reference to a table is typed here (the table it names), or
                // one an XML `KeyValue` declares; any other value a reference names
                // (`Debug.Stack = debugstack`) is its file's, through the slot or class
                // harvest. A single-element ref names a global (`X.LS = LibStub`).
                let declared = g.source_path.as_ref().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")));
                let held = |vt: &ValueType| declared || matches!(vt, ValueType::Table(Some(_)));
                if ref_chain.len() == 1 {
                    if let Some(vt) = self.scope0_global_type(&ref_chain[0]).cloned().filter(held) {
                        let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                        self.exprs.push(Expr::Literal(vt.clone()));
                        // A field aliasing a global table (`X.LS = LibStub`) is a real
                        // reference, not a speculative placeholder: annotated, so the
                        // prescan overlay-import keeps it cross-file — Filter 1 there
                        // drops annotation-less table-typed fields, which would
                        // false-positive a cross-file read as `undefined-field`.
                        let annotation = matches!(vt, ValueType::Table(_)).then_some(vt);
                        self.tables[local_idx].fields.insert(field_name.clone(),
                            super::shared::scan_literal_field(expr_idx, field_name, annotation, 0, self.implicit_protected_prefix, g.visibility));
                        self.ctor_entries.remove(&ctor_entry);
                        record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    }
                    continue;
                }

                let source_table_idx = self.non_class_tables.get(&ref_chain[0])
                    .or_else(|| self.classes.get(&ref_chain[0]))
                    .or_else(|| self.sub_tables.get(&(crate::annotations::ADDON_NS_NAME.to_string(), ref_chain[0].clone())))
                    .copied()
                    // Fall back to scope0 symbols (e.g. stub tables like C_Spell)
                    .or_else(|| self.scope0_table_idx(&ref_chain[0]));
                if let Some(mut_src_idx) = source_table_idx {
                    let mut current = mut_src_idx;
                    let mut resolved = None;
                    for (i, name) in ref_chain[1..].iter().enumerate() {
                        let src_local = current.ext_offset();
                        if let Some(fi) = lookup_field_with_parents(&self.tables, src_local, name) {
                            if i == ref_chain.len() - 2 {
                                if let Some(ref ann) = fi.annotation {
                                    resolved = Some(ann.clone());
                                } else {
                                    let expr = &self.exprs[fi.expr.ext_offset()];
                                    match expr {
                                        Expr::Literal(vt) => resolved = Some(vt.clone()),
                                        Expr::FunctionDef(func_idx) => resolved = Some(ValueType::Function(Some(*func_idx))),
                                        _ => {}
                                    }
                                }
                            } else {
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
                    if let Some(vt) = resolved.filter(held) {
                        let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                        self.exprs.push(Expr::Literal(vt.clone()));
                        self.tables[local_idx].fields.insert(field_name.clone(),
                            super::shared::scan_literal_field(expr_idx, field_name, None, 0, self.implicit_protected_prefix, g.visibility));
                        self.ctor_entries.remove(&ctor_entry);
                    }
                }
            }
        }

        // Register addon sub-tables and re-process
        for ((parent, field), &idx) in &self.sub_tables {
            if parent == crate::annotations::ADDON_NS_NAME {
                self.non_class_tables.entry(field.clone()).or_insert(idx);
            }
        }
        for g in ws_globals {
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
                if self.keeps_stub_field(local_idx, field_name, value_kind, g) {
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    continue;
                }
                // Allow overriding Any-typed fields (from defclass scan with unresolvable RHS),
                // but not an author's `---@type table`.
                // Even when skipping, record the source location for go-to-definition.
                if self.tables[local_idx].fields.get(field_name)
                    .is_some_and(|fi| fi.annotation_text.is_some() || !matches!(fi.annotation, Some(ValueType::Any) | Some(ValueType::Table(None)))) {
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                    continue;
                }
                let covered = self.harvest_covers(g, path);
                let value_type = if !g.returns.is_empty() {
                    self.resolve_write_annotation(&g.returns[0])
                } else {
                    match value_kind {
                        // A literal is its file's where a harvest types the field (the
                        // slot's, the class harvest's): the build says only that the
                        // field exists. A `nil` declares it, which no harvest says (a
                        // write discovery misses may give it a value).
                        FieldValueKind::String(_) | FieldValueKind::Number(_) | FieldValueKind::Boolean | FieldValueKind::Function if covered => Some(ValueType::Any),
                        FieldValueKind::String(_) => Some(ValueType::String(None)),
                        FieldValueKind::Number(_) => Some(ValueType::Number),
                        FieldValueKind::Boolean => Some(ValueType::Boolean(None)),
                        FieldValueKind::Function => Some(ValueType::Function(None)),
                        FieldValueKind::Nil => Some(ValueType::Nil),
                        FieldValueKind::Table(sub_fields) => {
                            let sub_idx = TableIndex(EXT_BASE + self.tables.len());
                            self.tables.push(TableInfo::default());
                            let sub_local = sub_idx.ext_offset();
                            populate_table_fields(sub_local, sub_fields, &mut self.tables, &mut self.exprs, &mut self.number_literals, &mut self.string_literals, &mut self.nested_ctor_calls, !covered);
                            self.sub_tables.insert((leaf_parent_name.clone(), field_name.clone()), sub_idx);
                            Some(ValueType::Table(Some(sub_idx)))
                        }
                        _ => None,
                    }
                };
                if let Some(vt) = value_type {
                    let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                    self.exprs.push(Expr::Literal(vt.clone()));
                    if let FieldValueKind::Number(Some(val)) = value_kind && !covered {
                        self.number_literals.insert(expr_idx, val.clone());
                    }
                    let annotation = if !g.returns.is_empty() { Some(vt) } else { None };
                    let mut field = super::shared::scan_literal_field(expr_idx, field_name, annotation, 0, self.implicit_protected_prefix, g.visibility);
                    field.annotation_text = super::shared::declared_type_text(g);
                    self.tables[local_idx].fields.insert(field_name.clone(), field);
                    record_field_location(&mut self.field_locations, table_idx, field_name, g);
                } else if !self.tables[local_idx].fields.contains_key(field_name) {
                    // Existence-only fallback. The field's value couldn't be typed
                    // cross-file: its RHS is a bare local that doesn't resolve to a
                    // global/known type (`FieldRef` to a local), or its inferred
                    // class/`@type` annotation names no real class — a defclass-style
                    // string-arg heuristic synthesizes such a name from
                    // `local x = LibStub("Lib-1.0")`-shaped calls, so `t.field = x`
                    // ends up with a bogus `returns` that resolves to nothing. The
                    // field is nonetheless genuinely assigned in source, so register
                    // its *existence* so cross-file reads don't false-positive as
                    // `undefined-field`. Guarded on the field being absent so a
                    // concrete type from an earlier pass is never downgraded.
                    //
                    // Typed `Any`, consistent with the Unknown fallback above.
                    // (The FunctionCall fallback's unresolvable-callee branch keeps a
                    // bare `Table(None)` instead — but that is an *overridable*
                    // placeholder that per-file/deferred re-resolution refines to the
                    // precise type; `Any` is authoritative and would block that, so the
                    // two paths legitimately differ.) This bare-local case has no such
                    // refinement to preserve, so `any` is correct: a value we can't type
                    // must NOT be guessed as a concrete `table` that leaks into reads.
                    // The `any`-vs-`table` choice is a genuine tradeoff: `table` is
                    // truthy (so `field and field.x` stays clean) but flags a *callable*
                    // field as `cannot-call` and a *string*/*number* field as
                    // `type-mismatch`; `any` is clean for those but `any and x` resolving
                    // to `x?` could in principle over-report `return-mismatch` in the
                    // guarded-access idiom. Empirically `any` wins: across 18 real addons
                    // it added zero new diagnostics, whereas `table` added
                    // `cannot-call`/`type-mismatch` on shipping code — the guarded idiom
                    // never lands on these existence-only fields in practice (the tradeoff
                    // is locked in by `tests/crossfile/bare_local_field_*`).
                    let expr_idx = ExprId(EXT_BASE + self.exprs.len());
                    self.exprs.push(Expr::Literal(ValueType::Any));
                    self.tables[local_idx].fields.insert(field_name.clone(),
                        super::shared::scan_literal_field(expr_idx, field_name, None, g.flavor_guard, self.implicit_protected_prefix, g.visibility));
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

        // Now that the field passes above have typed every table field, resolve the
        // references to them still pending (`X = ns.Foo` with `ns.Foo = f()`).
        self.resolve_assigned_types(&mut pending);
    }

    /// The type of the table global `name` whose own table is `own`
    /// ([`super::shared::annotated_table_global_type`]); `None` without a
    /// resolved `---@type`.
    fn annotated_table_global_type(&self, name: &str, own: TableIndex) -> Option<ValueType> {
        super::shared::annotated_table_global_type(self.table_global_types.get(name)?, own, &self.tables)
    }

    /// Give each pending `(value, symbol)` global assigned a reference to a global
    /// harvested from a call (`X = Y` with `Y = CreateFrame(...)`) that call's
    /// harvest, and drop it once it has one. Repeats until no progress so `X = Y`
    /// shares whichever was scanned first. The globals' types are their files'
    /// (`deferred_call_globals`, slots).
    fn resolve_assigned_types(&mut self, pending: &mut Vec<(crate::annotations::FieldValueKind, SymbolIndex)>) {
        use crate::annotations::FieldValueKind;
        let mut progressed = true;
        while progressed {
            progressed = false;
            pending.retain(|(vk, sym_idx)| {
                let sym_idx = *sym_idx;
                if self.symbols[sym_idx.ext_offset()].versions.last().is_some_and(|v| v.resolved_type.is_some()) {
                    return false;
                }
                // A reference to a table is that table.
                if let FieldValueKind::FieldRef(names) = vk
                    && let Some(table @ ValueType::Table(Some(_))) = self.field_ref_type(names)
                {
                    if let Some(ver) = self.symbols[sym_idx.ext_offset()].versions.last_mut() {
                        ver.resolved_type = Some(table);
                    }
                    progressed = true;
                    return false;
                }
                if let FieldValueKind::FieldRef(names) = vk
                    && let [name] = names.as_slice()
                    && !self.deferred_call_globals.contains_key(&sym_idx)
                    && let Some(dcg) = self.scope0_symbols.get(&SymbolIdentifier::Name(name.clone()))
                        .and_then(|referent| self.deferred_call_globals.get(referent))
                        .cloned()
                {
                    self.deferred_call_globals.insert(sym_idx, dcg);
                    // It is the same object, with what files write on that global.
                    if let Some(&instance) = self.call_instances.get(name)
                        && let SymbolIdentifier::Name(own) = &self.symbols[sym_idx.ext_offset()].id
                    {
                        self.call_instances.entry(own.clone()).or_insert(instance);
                    }
                    progressed = true;
                    return false;
                }
                true
            });
        }
    }

    /// The type of the global or field path `names`, rooted at a workspace table
    /// or a built-in stub one.
    fn field_ref_type(&self, names: &[String]) -> Option<ValueType> {
        match names {
            [] => None,
            [name] => self.scope0_global_type(name).cloned(),
            [root, ..] => {
                let root_idx = self.non_class_tables.get(root).or_else(|| self.classes.get(root)).copied()
                    .or_else(|| self.scope0_table_idx(root))?;
                resolve_field_ref_chain_from(root_idx, names, &self.global_lookup_ctx())
            }
        }
    }

    fn finish(self, ws_classes: &[ClassDecl], ws_globals: &[crate::annotations::ExternalGlobal]) -> PreResolvedGlobals {
        // Extend constructor method names with workspace classes
        let mut constructor_method_names = self.stubs_base.constructor_method_names.clone();
        for class in ws_classes {
            for cname in &class.constructor_methods {
                constructor_method_names.insert(cname.clone());
            }
        }

        // Extend class locations with workspace classes. `class_locations` keeps a
        // single primary per name (last write wins, as before); `class_locations_all`
        // accumulates every distinct workspace declaration so a partial `@class`
        // split across files reports all sites via go-to-definition.
        let mut class_locations = self.stubs_base.class_locations.clone();
        let mut class_locations_all: HashMap<String, Vec<ExternalLocation>> = HashMap::default();
        for class in ws_classes {
            if let Some((start, end)) = class.def_range
                && let Some(ref path) = class.def_path {
                    let loc = ExternalLocation {
                        path: path.clone(),
                        start,
                        end, ..Default::default()
                    };
                    push_distinct_location(class_locations_all.entry(class.name.clone()).or_default(), &loc);
                    class_locations.insert(class.name.clone(), loc);
                }
        }

        let deferred_sigs_by_path = super::shared::deferred_sigs_by_path(self.deferred_returns.union(&self.deferred_params), &self.function_locations);
        let stub_functions = self.stubs_base.functions.len();
        let workspace_functions: Vec<FunctionIndex> = self.function_locations.iter()
            .map(|(&f, _)| f)
            .filter(|f| f.ext_offset() >= stub_functions)
            .collect();
        let workspace_functions_by_path = super::shared::deferred_sigs_by_path(&workspace_functions, &self.function_locations);
        let deferred_call_globals_by_path = super::shared::deferred_call_globals_by_path(&self.deferred_call_globals);
        // Every file writing a field written `{}`, whichever write created the field:
        // one replaced by the `{}` (`ns.f = nil` in a file scanned first) holds those
        // values too. Only a field still holding the empty table it was written is a
        // list the writes build — other writes gave this one fields, methods, or a class.
        let mut table_field_writers: HashMap<TableFieldPathRef<'_>, Vec<Option<&PathBuf>>> = HashMap::default();
        for (name, path, field) in self.deferred_table_fields.values() {
            table_field_writers.insert((name, path, field), Vec::new());
        }
        for g in ws_globals {
            if let crate::annotations::ExternalGlobalKind::TableField(path, field, _) = &g.kind
                && let Some(writers) = table_field_writers.get_mut(&(g.name.as_str(), path.as_slice(), field.as_str()))
            {
                writers.push(g.source_path.as_ref());
            }
        }
        let deferred_table_fields: HashMap<ExprId, Vec<PathBuf>> = self.deferred_table_fields.iter()
            .filter(|(expr, _)| matches!(&self.exprs[expr.ext_offset()], Expr::Literal(ValueType::Table(Some(sub)))
                if self.tables[sub.ext_offset()].is_shapeless()))
            .filter_map(|(&expr, (name, path, field))| {
                let writers = table_field_writers.get(&(name.as_str(), path.as_slice(), field.as_str()))?;
                let mut paths: Vec<PathBuf> = writers.iter().map(|w| w.cloned()).collect::<Option<_>>()?;
                paths.sort();
                paths.dedup();
                Some((expr, paths))
            })
            .collect();
        let (deferred_slot_fields, deferred_slot_globals) = self.slot_tables().deferred_slots(ws_globals);
        let call_global_instances = super::shared::call_global_instances(&self.call_instances, &self.scope0_symbols);
        let mut deferred_field_calls_by_path: HashMap<PathBuf, Vec<(u32, crate::analysis::deferred::CallTarget)>> = HashMap::default();
        for call in self.deferred_call_fields.values().flatten() {
            let calls = deferred_field_calls_by_path.entry(call.path.clone()).or_default();
            if !calls.iter().any(|(offset, _)| *offset == call.call_offset) {
                calls.push((call.call_offset, call.target.clone()));
            }
        }

        // Constructor self-fields whose coarse type is `any` — record where their
        // RHS call lives so the precise generic type args can be harvested lazily.
        let mut deferred_field_type_args: HashMap<(String, String), crate::analysis::deferred::DeferredFieldTypeArgs> = HashMap::default();
        let mut deferred_field_type_args_by_path: HashMap<PathBuf, Vec<(String, String)>> = HashMap::default();
        for class in ws_classes {
            let Some(ref path) = class.def_path else { continue };
            for (field_name, &call_range) in &class.deferred_field_call_ranges {
                let key = (class.name.clone(), field_name.clone());
                deferred_field_type_args.insert(key.clone(), crate::analysis::deferred::DeferredFieldTypeArgs {
                    path: path.clone(),
                    call_range,
                });
                deferred_field_type_args_by_path.entry(path.clone()).or_default().push(key);
            }
        }

        // Workspace `@class` name → *every* file the harvest must re-analyze to recover
        // the field's precise type when its coarse scan type decayed to `any` (see
        // `analysis/deferred.rs`). Three file sources, unioned per name:
        //   - every **declaring** file (`def_path`): a `@class` split across files
        //     (`(partial)`) contributes one `ClassDecl` per file (kept separate in
        //     `ws_classes`), so collecting every distinct `def_path` lets the harvest
        //     union a field assigned in one file with the same field cleared to nil in
        //     another;
        //   - every **assigning** file (`field_paths`): a *typed* or *bare* field
        //     (`self.x = param` / `self.x = literal ---@type T`) is recorded per field by
        //     the self-field scan, so those files are re-analyzed too — their
        //     `self.x = ...` writes target the *external* class table, matched by
        //     `accumulate_class_fields_in_file`'s external path;
        //   - every file writing a **funcall self-field or top-level static field**
        //     (`ws_globals`): a `self.x = SomeCall()` write — or a top-level
        //     `Class.x = <unresolvable call>` — becomes an `ExternalGlobalKind::TableField`
        //     *global* (on the class name), NOT a `field_paths` entry, because the coarse
        //     scan routes it through the funcall resolution chain. When that write's file
        //     neither declares the class nor has a typed/bare field for it, `field_paths`
        //     alone would leave the file out of the index and the coarse placeholder
        //     (`any` / bare `table`) would never be harvested. Add those assigning files
        //     too (below), so a funcall self-field written by a method in a non-declaring
        //     file is harvested like the typed/bare cases.
        // Workspace classes only — stub classes have no re-analyzable source.
        let mut deferred_class_field_paths: HashMap<String, Vec<PathBuf>> = HashMap::default();
        for class in ws_classes {
            let paths = deferred_class_field_paths.entry(class.name.clone()).or_default();
            if let Some(ref path) = class.def_path
                && !paths.contains(path)
            {
                paths.push(path.clone());
            }
            for path in class.field_paths.values() {
                if !paths.contains(path) {
                    paths.push(path.clone());
                }
            }
        }
        // Funcall self-fields / top-level static writes on a workspace class: a direct
        // `Class.field = ...` (`TableField` with an empty path chain) whose value the coarse
        // scan couldn't type parks a placeholder on the class but records only a *global*, so
        // its assigning file is not in `field_paths`. Union those files in too. `get_mut`
        // gates on the receiver being a workspace class (every one has an entry from the loop
        // above); namespace-subtable fields (`ADDON_NS_NAME`) and stub classes are not keys
        // and are skipped. A nested `Class.sub.field` (non-empty chain) targets the sub-table,
        // not the class, and would never match the harvest's direct-field path — skip it.
        for g in ws_globals {
            if let crate::annotations::ExternalGlobalKind::TableField(chain, _, _) = &g.kind
                && chain.is_empty()
                && let Some(path) = &g.source_path
                && let Some(paths) = deferred_class_field_paths.get_mut(&g.name)
                && !paths.contains(path)
            {
                paths.push(path.clone());
            }
        }
        for paths in deferred_class_field_paths.values_mut() {
            // Sort each class's file list so the harvest analyzes files — and unions each
            // field's RHS types — in a deterministic order. `field_paths` is a `HashMap`
            // (randomly seeded iteration order) and `ValueType::make_union` preserves
            // insertion order, so an unsorted Vec would give a flaky union member order
            // (`A | B` vs `B | A`) for a field assigned genuinely different types across
            // multiple assigning files — flaky hover text and `dump-types` baselines.
            paths.sort();
        }
        // Drop names that contributed no file at all, so `contains_key` stays a precise
        // "has a re-analyzable source" test (matching the old def_path-only behavior).
        deferred_class_field_paths.retain(|_, paths| !paths.is_empty());
        let mut inferred_ctor_entries: HashMap<String, HashSet<String>> = HashMap::default();
        for class in ws_classes.iter().filter(|c| !c.inferred_ctor_entries.is_empty()) {
            inferred_ctor_entries.entry(class.name.clone()).or_default().extend(class.inferred_ctor_entries.iter().cloned());
        }

        PreResolvedGlobals {
            scopes: self.scopes, symbols: self.symbols, functions: self.functions,
            exprs: self.exprs, tables: self.tables,
            classes: self.classes, aliases: self.aliases,
            alias_string_literals: self.alias_string_literals,
            alias_fun_types: self.alias_fun_types,
            parameterized_aliases: self.parameterized_aliases,
            parameterized_alias_constraints: self.parameterized_alias_constraints,
            tuple_form_aliases: self.tuple_form_aliases,
            creates_global_specs: self.stubs_base.creates_global_specs.clone(),
            returns_enum_paths: HashSet::default(),
            scope0_symbols: self.scope0_symbols, framexml_scope0_symbols: self.framexml_scope0_symbols,
            symbol_locations: self.symbol_locations, function_locations: self.function_locations,
            function_names: self.function_names, function_to_field: self.function_to_field,
            string_values: self.string_values, number_values: self.number_values,
            number_literals: self.number_literals, string_literals: self.string_literals,
            addon_table_idx: self.addon_table_idx, addon_tables: HashMap::default(),
            addon_ns_class_own_fields: HashMap::default(),
            addon_ns_class_peers: HashMap::default(),
            constructor_method_names, class_locations,
            alias_locations: self.alias_locations, field_locations: self.field_locations,
            // Populated by `build_on_stubs` after `finish` (it has ws_globals/aliases).
            symbol_locations_by_name: HashMap::default(),
            class_locations_all,
            alias_locations_all: HashMap::default(),
            func_alt_locations: HashMap::default(),
            setmetatable_func_idx: self.stubs_base.setmetatable_func_idx,
            getmetatable_func_idx: self.stubs_base.getmetatable_func_idx,
            stub_symbols_end: self.stubs_base.stub_symbols_end,
            stub_functions_end: self.stubs_base.stub_functions_end,
            stub_class_names: self.stubs_base.stub_class_names.clone(),
            event_types: self.stubs_base.event_types.clone(),
            event_locations: self.stubs_base.event_locations.clone(),
            callback_registries: HashMap::default(),
            callback_event_methods: HashMap::default(),
            declared_class_fields: self.declared_class_fields,
            deferred_sigs_by_path,
            workspace_functions_by_path,
            deferred_returns: self.deferred_returns,
            deferred_params: self.deferred_params,
            addon_ns_methods: self.addon_ns_methods,
            addon_ns_field_tables: self.addon_ns_field_tables,
            conflicting_arity_funcs: self.conflicting_arity_funcs,
            deferred_harvests: Default::default(),
            narrowing_methods: Default::default(),
            narrows_arg_names: Default::default(),
            deferred_call_globals: self.deferred_call_globals,
            deferred_call_globals_by_path,
            deferred_call_fields: self.deferred_call_fields,
            deferred_field_calls_by_path,
            deferred_field_type_args,
            deferred_field_type_args_by_path,
            deferred_class_field_paths,
            built_types: ws_classes.iter().filter(|class| class.built).map(|class| class.name.clone()).collect(),
            inferred_ctor_entries,
            deferred_table_fields,
            element_stores: HashMap::default(),
            storing_functions: HashSet::default(),
            deferred_slot_fields,
            deferred_slot_globals,
            call_global_instances,
            slot_table_paths: Default::default(),
            call_instance_tables: Default::default(),
            document_overrides: Default::default(),
            source_texts: Default::default(),
            project_configs: None,
        }
    }
}

impl PreResolvedGlobals {
    /// [`Self::element_stores`] of a workspace: its stores by a `@stores-into` callee, or
    /// by none.
    fn element_stores_of(&self, ws_globals: &[crate::annotations::ExternalGlobal]) -> HashMap<String, Vec<super::ElementStore>> {
        let mut stores: HashMap<String, Vec<super::ElementStore>> = HashMap::default();
        for g in ws_globals {
            let crate::annotations::ExternalGlobalKind::ElementStore { field, callee, owner } = &g.kind else { continue };
            if let Some(path) = &g.source_path
                && self.stores_elements(callee)
            {
                let store = super::ElementStore { file: path.clone(), owner: owner.clone() };
                let stores = stores.entry(field.clone()).or_default();
                if !stores.contains(&store) {
                    stores.push(store);
                }
            }
        }
        stores
    }

    /// Whether an `ExternalGlobalKind::ElementStore` through `callee` stores anything: it
    /// is an assignment (no callee), or names a global function storing into an argument
    /// (`tinsert`, `table.insert`; `Function::stores_into`), or has the name of such a
    /// function of the workspace, whose namespace each file may call otherwise.
    pub fn stores_elements(&self, callee: &[String]) -> bool {
        let [root, path @ ..] = callee else { return true };
        if callee.last().is_some_and(|name| self.storing_functions.contains(name)) { return true; }
        let Some(sym) = self.scope0_symbols.get(&SymbolIdentifier::Name(root.clone())) else { return false };
        let Some(version) = self.symbols[sym.ext_offset()].versions.last() else { return false };
        let value_of = |ty: Option<&ValueType>, expr: Option<ExprId>| match (ty, expr.map(|e| &self.exprs[e.ext_offset()])) {
            (Some(ty), _) | (None, Some(Expr::Literal(ty))) => Some(ty.clone()),
            (None, Some(Expr::FunctionDef(func))) => Some(ValueType::Function(Some(*func))),
            _ => None,
        };
        let mut value = value_of(version.resolved_type.as_ref(), version.type_source);
        for name in path {
            let Some(ValueType::Table(Some(table))) = value else { return false };
            let Some(field) = self.tables[table.ext_offset()].fields.get(name) else { return false };
            value = value_of(field.annotation.as_ref(), Some(field.expr));
        }
        matches!(value, Some(ValueType::Function(Some(func))) if self.functions[func.ext_offset()].stores_into.is_some())
    }

    pub fn build_on_stubs(
        stubs_base: &PreResolvedGlobals,
        ws_globals: &[crate::annotations::ExternalGlobal],
        ws_classes: &[ClassDecl],
        ws_aliases: &[AliasDecl],
        implicit_protected_prefix: bool,
        addon_ns_class_files: &HashMap<PathBuf, String>,
        callable_classes: &HashSet<String>,
    ) -> PreResolvedGlobals {
        let mut returns_enum_paths = stubs_base.returns_enum_paths.clone();
        returns_enum_paths.extend(crate::annotations::build_returns_enum_paths(ws_globals));
        // A call names its local's class when its callee's declaration says so —
        // but not a built-in class no workspace file declares: a call returning one
        // creates an instance of it, not the class.
        let ws_class_names: HashSet<&str> = ws_classes.iter().map(|c| c.name.as_str()).collect();
        let mut class_naming = stubs_base.class_naming_functions();
        class_naming.extend(crate::annotations::class_naming_functions(ws_globals, ws_classes));
        let ws_globals = &*crate::annotations::settle_call_classes(ws_globals, |name, callee| {
            (ws_class_names.contains(name) || !stubs_base.classes.contains_key(name))
                && callee.is_some_and(|callee| class_naming.contains(callee))
        });
        let ws_classes = &*crate::annotations::apply_enum_calls(ws_classes, &returns_enum_paths);
        let ws_globals = &*crate::annotations::apply_enum_call_globals(ws_globals, &returns_enum_paths);
        let mut ctx = BuildOnStubsContext::new(stubs_base, implicit_protected_prefix);
        ctx.addon_ns_classes = addon_ns_class_files.values().cloned().collect();
        let mut class_field_paths = ClassFieldPaths::new(ws_globals, ws_classes);
        let extended_aliases = ctx.register_classes_and_aliases(ws_classes, ws_aliases);
        ctx.retype_stub_params_for_extended_aliases(&extended_aliases);
        ctx.populate_class_fields(ws_classes);
        ctx.build_methods_and_table_fields(ws_globals, ws_classes, &mut class_field_paths);
        ctx.resolve_inheritance(ws_classes);
        apply_mixin_parent_inheritance(&mut ctx.tables, &ctx.classes, &ctx.non_class_tables, ws_globals);
        ctx.drop_scanned_fields_typed_by_ancestors(ws_classes);
        mark_scripted_frames_open(&mut ctx.tables, &ctx.classes, ws_classes);
        ctx.settle_instance_tables();
        ctx.mark_callable_classes(callable_classes);
        ctx.build_global_entries(ws_globals, &class_field_paths);
        ctx.drop_scanned_fields_typed_by_ancestors(ws_classes);
        ctx.settle_instance_tables();
        // Take the stub-override list out before `finish` consumes the context; its
        // alternate go-to-definition sites are recorded onto `pg` below.
        let method_stub_overrides = std::mem::take(&mut ctx.method_stub_overrides);
        let mut pg = ctx.finish(ws_classes, ws_globals);
        pg.returns_enum_paths = returns_enum_paths;
        pg.storing_functions = ws_globals.iter()
            .filter(|g| g.stores_into.is_some())
            .map(|g| match &g.kind {
                crate::annotations::ExternalGlobalKind::Method(_, name, _) => name.clone(),
                _ => g.name.clone(),
            })
            .collect();
        pg.element_stores = pg.element_stores_of(ws_globals);
        // Record every workspace definition site per global/alias name (independent
        // of the name-dedup that registration applies) so go-to-definition can
        // offer all of them when a name is defined in more than one file.
        // `class_locations_all` is built inside `finish` (it owns ws_classes).
        use crate::annotations::ExternalGlobalKind;
        for g in ws_globals {
            // Only kinds that register a top-level scope-0 symbol named `g.name`.
            match &g.kind {
                ExternalGlobalKind::Function
                | ExternalGlobalKind::Variable(_)
                | ExternalGlobalKind::Table
                | ExternalGlobalKind::FieldRef(..) => {
                    if let Some(path) = &g.source_path {
                        push_distinct_location(
                            pg.symbol_locations_by_name.entry(g.name.clone()).or_default(),
                            &ExternalLocation { path: path.clone(), start: g.def_start, end: g.def_end, ..Default::default() },
                        );
                    }
                }
                _ => {}
            }
        }
        for alias in ws_aliases {
            if let Some((start, end)) = alias.def_range
                && let Some(ref path) = alias.def_path {
                    push_distinct_location(
                        pg.alias_locations_all.entry(alias.name.clone()).or_default(),
                        &ExternalLocation { path: path.clone(), start, end, ..Default::default() },
                    );
                }
        }
        // Record extra definition sites for methods that a workspace `library`
        // redefines on top of a built-in stub. Additive stub reuse keeps the stub's
        // field (`.or_insert`), so the field's expr still points at the stub's
        // function while this workspace method's `func_idx` is orphaned in
        // `function_to_field` (workspace methods only). When the two differ, they are
        // two definitions of the same logical method — record both against the
        // winning (stub) function so go-to-definition on any receiver offers each site.
        let extra_sites: Vec<(FunctionIndex, ExternalLocation, ExternalLocation)> = pg.function_to_field.iter()
            .filter_map(|(&ws_func, (owner_idx, method_name))| {
                let ws_loc = pg.function_locations.get(&ws_func)?;
                let field = pg.tables[owner_idx.ext_offset()].fields.get(method_name)?;
                let Expr::FunctionDef(winner) = pg.exprs[field.expr.ext_offset()] else { return None };
                if winner == ws_func { return None; }
                let winner_loc = pg.function_locations.get(&winner)?;
                Some((winner, winner_loc.clone(), ws_loc.clone()))
            })
            .collect();
        for (winner, winner_loc, ws_loc) in extra_sites {
            let entry = pg.func_alt_locations.entry(winner).or_default();
            push_distinct_location(entry, &winner_loc);
            push_distinct_location(entry, &ws_loc);
        }
        // A workspace method that OVERRODE a built-in stub method (see
        // `build_methods_and_table_fields`) now owns the field, so the block above —
        // which keys alternates off the field's winning function — records nothing for
        // it. Record both sites against the winning (workspace) function directly so
        // go-to-definition still offers the displaced stub site alongside the override.
        for (ws_func, stub_loc) in method_stub_overrides {
            let Some(ws_loc) = pg.function_locations.get(&ws_func).cloned() else { continue };
            let entry = pg.func_alt_locations.entry(ws_func).or_default();
            push_distinct_location(entry, &ws_loc);
            push_distinct_location(entry, &stub_loc);
        }
        // Two merge passes: (1) sub-table methods → class tables, (2) top-level ns fields → ns-class
        pg.merge_addon_ns_subtable_methods();
        pg.merge_addon_ns_into_classes(addon_ns_class_files);
        pg
    }
}

/// Append `loc` to `locs` unless an entry with the same path and start offset is
/// already present. Definition sites are deduplicated by `(path, start)` so the
/// same declaration scanned through multiple passes isn't listed twice.
fn push_distinct_location(locs: &mut Vec<ExternalLocation>, loc: &ExternalLocation) {
    if !locs.iter().any(|l| l.path == loc.path && l.start == loc.start) {
        locs.push(loc.clone());
    }
}

impl BuildOnStubsContext<'_> {
    /// See [`settle_instance_tables`]; the stub tables were settled when the stub
    /// database was built.
    fn settle_instance_tables(&mut self) {
        let first = self.stubs_base.tables.len();
        settle_instance_tables(&mut self.tables, &self.exprs, &self.declared_class_fields, &mut self.field_locations, first);
    }

    fn drop_scanned_fields_typed_by_ancestors(&mut self, ws_classes: &[ClassDecl]) {
        super::shared::drop_scanned_fields_typed_by_ancestors(
            ws_classes, &self.classes, &mut self.tables, &self.declared_class_fields,
            Some(&self.stubs_base.declared_class_fields), &mut self.field_locations,
        );
    }

    fn shadows_instance_member(&self, table_idx: TableIndex, field: &str) -> bool {
        shadows_instance_member(&self.tables, &self.declared_class_fields, table_idx, field)
    }

}
