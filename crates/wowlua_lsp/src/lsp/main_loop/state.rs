use super::*;

impl PendingEditMap {
    /// Compose an existing `Single` map with a new edit (given in pending_text
    /// coordinates).  Returns an updated `Single` when the new edit is within
    /// or adjacent to the existing replacement region, otherwise falls back to
    /// `Prefix`.
    pub(super) fn compose_single(
        s: usize, oe: usize, d: isize,
        edit_start: usize, edit_end: usize, new_text_len: usize,
    ) -> PendingEditMap {
        // In pending_text the replacement region occupies [s, pt_end).
        debug_assert!(oe as isize + d >= 0, "edit map: pt_end underflow");
        let pt_end = (oe as isize + d) as usize;
        if edit_start >= s && edit_start <= pt_end {
            // New edit is within or adjacent to the existing replacement —
            // extend the Single map.
            let extra = edit_end.saturating_sub(pt_end);
            let new_oe = oe + extra;
            // Total replacement length in pending_text:
            //   kept prefix + new text + kept suffix
            let new_repl_len = (edit_start - s) + new_text_len + pt_end.saturating_sub(edit_end);
            let new_d = new_repl_len as isize - (new_oe - s) as isize;
            PendingEditMap::Single { start: s, old_end: new_oe, delta: new_d }
        } else {
            PendingEditMap::Prefix(s.min(edit_start))
        }
    }
}

/// Collect (class_name, field_name) pairs from all @field entries on the given classes.
/// Used to tell the self-field scan which fields are already declared. A
/// constructor's function entry isn't: a `self` write types it (see
/// [`add_self_field`]).
pub(super) fn collect_typed_field_names<'a>(classes: impl Iterator<Item = ClassView<'a>>) -> HashSet<(String, String)> {
    let mut names = HashSet::default();
    for class in classes {
        for (field_name, _, _) in class.fields {
            if !class.ctor_function_entries.contains(field_name) {
                names.insert((class.name.to_string(), field_name.clone()));
            }
        }
    }
    names
}

/// Every file's entries, in one vector of exactly their number.
fn flatten_cloned<T: Clone>(per_file: &HashMap<PathBuf, Vec<T>>) -> Vec<T> {
    let mut all = Vec::with_capacity(per_file.values().map(Vec::len).sum());
    all.extend(per_file.values().flatten().cloned());
    all
}

/// Add the self-field `tsf`, written in `path`, to its class `decl`: as a new
/// field, or over a constructor's function entry the class scan could only type
/// as a bare `function`, which the write types as it does a field a method is
/// defined at. Returns whether it landed.
pub(super) fn add_self_field(decl: &mut ClassDecl, tsf: TypedSelfField, path: &std::path::Path) -> bool {
    let field = (tsf.field_name.clone(), tsf.annotation_type, tsf.visibility);
    // The type the scan read off the write, which only the stub blob takes.
    match tsf.inferred_type {
        Some(ty) if decl.fields.iter().all(|(name, _, _)| *name != tsf.field_name) || decl.ctor_function_entries.contains(&tsf.field_name) => {
            decl.inferred_field_types.insert(tsf.field_name.clone(), ty);
        }
        _ => {}
    }
    match decl.fields.iter().position(|(name, _, _)| *name == tsf.field_name) {
        Some(i) if decl.ctor_function_entries.remove(&tsf.field_name) => decl.fields[i] = field,
        Some(_) => return false,
        None => {
            decl.fields.push(field);
            decl.field_ranges.entry(tsf.field_name.clone()).or_insert(tsf.byte_range);
            decl.field_paths.entry(tsf.field_name.clone()).or_insert_with(|| path.to_path_buf());
        }
    }
    if tsf.inferred {
        decl.bare_inferred_field_names.insert(tsf.field_name);
    }
    true
}

/// Merge typed + bare self-fields, skipping bare fields when a funcall field
/// covers the same (class, field) pair. Funcall fields take priority because
/// build_on_stubs resolves their return type through the normal call chain.
pub(super) fn merge_self_field_results(
    typed: Vec<TypedSelfField>,
    funcall: &[ExternalGlobal],
    bare: Vec<TypedSelfField>,
) -> Vec<TypedSelfField> {
    let funcall_field_names: HashSet<(String, String)> = funcall.iter()
        .filter_map(|g| {
            if let ExternalGlobalKind::TableField(_, fn_name, _) = &g.kind {
                Some((g.name.clone(), fn_name.clone()))
            } else {
                None
            }
        })
        .collect();
    let mut result = typed;
    for tsf in bare {
        if !funcall_field_names.contains(&(tsf.class_name.clone(), tsf.field_name.clone())) {
            result.push(tsf);
        }
    }
    result
}

/// Merge `@defclass` / `@built-name`-discovered `ClassDecl`s into an input set
/// of workspace `@class` overlays. When a defclass/built-name entry has the
/// same name as an existing overlay (or stub class), its data is merged into
/// the overlay; otherwise it becomes a new entry.
///
/// Must merge every field that affects `PreResolvedGlobals::build_on_stubs`
/// downstream — in particular `field_built_names`, which drives the Pass 3c
/// substitution that resolves per-subclass `@built-name` overrides on
/// inherited class-static fields (e.g. `_STATE_SCHEMA`). Dropping any of
/// these fields caused diagnostics to silently disappear in the LSP path.
/// `ClassDecl` fields not merged here (`accessors`, `overloads`, `generics`,
/// `type_params`, `constructor_methods`, `is_enum`, `correlated_groups`,
/// `def_range`, `def_path`) are never populated by `scan_defclass_calls` or
/// `scan_built_name_calls`, so there's nothing to merge.
pub(super) fn merge_defclass_into_overlays(
    mut ws_classes: Vec<ClassDecl>,
    stub_classes: &[StubClass],
    defclass_decls: Vec<&ClassDecl>,
) -> Vec<ClassDecl> {
    let class_names: HashSet<String> = stub_classes.iter().map(|c| c.name.clone())
        .chain(ws_classes.iter().map(|c| c.name.clone()))
        .collect();
    for decl in defclass_decls {
        if class_names.contains(&decl.name) {
            if let Some(existing) = ws_classes.iter_mut().find(|c| c.name == decl.name) {
                let overlay_names: HashSet<String> = existing.fields.iter()
                    .map(|(n, _, _)| n.clone()).collect();
                for field in &decl.fields {
                    if !overlay_names.contains(&field.0) {
                        existing.fields.push(field.clone());
                    }
                }
                for parent in &decl.parents {
                    if !existing.parents.contains(parent) {
                        existing.parents.push(parent.clone());
                    }
                }
                for sub in &decl.constraint_type_arg_subs {
                    if !existing.constraint_type_arg_subs.contains(sub) {
                        existing.constraint_type_arg_subs.push(sub.clone());
                    }
                }
                for (k, v) in &decl.field_built_names {
                    existing.field_built_names.entry(k.clone()).or_insert_with(|| v.clone());
                }
                existing.merge_field_sites(decl);
            }
        } else {
            ws_classes.push(decl.clone());
        }
    }
    ws_classes
}

/// What building the cross-file index (`PreResolvedGlobals`) reads, snapshotted
/// from the workspace state ([`WorkspaceState::pre_globals_inputs`]) as owned data,
/// so a display refresh can build on a background thread.
pub(super) struct PreGlobalsInputs {
    stub_pre_globals: Arc<PreResolvedGlobals>,
    globals: Vec<ExternalGlobal>,
    classes: Vec<ClassDecl>,
    aliases: Vec<AliasDecl>,
    events: Vec<crate::annotations::EventDecl>,
    implicit_protected: bool,
    addon_ns_class: HashMap<PathBuf, String>,
    callable_classes: HashSet<String>,
    callback_registries: Vec<crate::annotations::CallbackRegistryDecl>,
    string_consts: Vec<crate::annotations::StringArrayConstDecl>,
    /// The globals, stubs' included, that take a callback event name
    /// (`@callback-event-arg`).
    callback_consumers: Vec<ExternalGlobal>,
    /// Set when addon roots are configured.
    addon_tables: Option<AddonTableInputs>,
    configs: Arc<crate::config::ProjectConfigs>,
    document_overrides: Arc<std::sync::RwLock<HashMap<PathBuf, String>>>,
    /// The buffers the open files' scans read: what the index's positions in them
    /// are offsets into.
    scanned_buffers: HashMap<PathBuf, Arc<str>>,
}

/// What the per-addon namespace tables are built from.
struct AddonTableInputs {
    /// Each source file's addon root.
    file_roots: HashMap<PathBuf, PathBuf>,
    /// Each addon root's namespace classes.
    class_names: HashMap<PathBuf, HashSet<String>>,
}

impl PreGlobalsInputs {
    /// Build the cross-file index.
    pub(super) fn build(self) -> PreResolvedGlobals {
        let mut pg = PreResolvedGlobals::build_on_stubs(
            &self.stub_pre_globals, &self.globals, &self.classes, &self.aliases,
            self.implicit_protected, &self.addon_ns_class, &self.callable_classes,
        );
        pg.merge_events(&self.events);
        pg.merge_callback_registries(&self.callback_registries, &self.string_consts);
        pg.register_callback_consumer_methods(&self.callback_consumers);
        if let Some(addon) = &self.addon_tables {
            pg.build_per_addon_tables(&addon.file_roots, &addon.class_names, &self.globals);
        }
        // Inject project configs so the deferred harvester can build the
        // correct AnalysisConfig for each file it re-analyzes, and the open
        // documents' text it reads in preference to disk.
        pg.set_project_configs(self.configs);
        pg.set_document_overrides(self.document_overrides);
        pg.source_texts = crate::pre_globals::SourceTexts::new(self.scanned_buffers);
        pg
    }
}

impl WorkspaceState {
    /// The declarations the workspace scans read: the stubs' and every workspace
    /// file's, as of the last [`Self::rebuild_caches`].
    pub(super) fn scan_decls(&self) -> ScanDecls<'_> {
        ScanDecls::new(&self.stub_scan, &self.cached_ws_globals, &self.cached_ws_classes)
    }

    /// Changed declaration names expanded to every declaration whose resolved
    /// types could shift with them (see [`expand_affected_names`]).
    pub(super) fn affected_names(&self, changed: HashSet<String>) -> HashSet<String> {
        let rev = crate::annotations::reverse_dependencies(
            &self.cached_ws_classes,
            self.ws_file_aliases.values().flatten(),
            &self.cached_ws_globals,
        );
        expand_affected_names(changed, &rev, &self.stub_scan.referrers)
    }

    /// Rebuild the cached workspace globals/classes vectors and what's derived from
    /// them and the stubs. Call this whenever ws_file_globals or ws_file_classes change.
    pub(super) fn rebuild_caches(&mut self) {
        self.cached_ws_globals = flatten_cloned(&self.ws_file_globals);
        self.cached_ws_classes = flatten_cloned(&self.ws_file_classes);
        // By field, so the caches below can be stored while it's read.
        let decls = ScanDecls::new(&self.stub_scan, &self.cached_ws_globals, &self.cached_ws_classes);
        let mut needs_defclass = decls.annotated().any(|g| g.defclass.is_some());
        let needs_built_name = decls.annotated().any(|g| g.built_name.is_some());

        // Extract unique function names for quick text-contains checks.
        // Use just the leaf method name (e.g. "DefineClass" from "Environment.DefineClass").
        let leaf_name = |g: &ExternalGlobal| -> Option<String> {
            match &g.kind {
                ExternalGlobalKind::Function => Some(g.name.split('.').next_back().unwrap_or(&g.name).to_string()),
                ExternalGlobalKind::Method(_, method_name, _) => Some(method_name.clone()),
                _ => None,
            }
        };
        let mut defclass_names: HashSet<String> = crate::collections::HashSet::default();
        let mut built_name_names: HashSet<String> = crate::collections::HashSet::default();
        // Track class names whose methods have @built-name, so we can find wrapper functions.
        let mut class_with_built_name_method: HashSet<String> = crate::collections::HashSet::default();
        // `@generates-events` rides the defclass scan; its method leaf names go into
        // the defclass func-name set (for the rebuild text-contains gate) and force
        // `cached_needs_defclass` so the scan runs.
        let mut has_generates_events = false;
        for g in decls.annotated() {
            if g.defclass.is_some() && let Some(leaf) = leaf_name(g) {
                defclass_names.insert(leaf);
            }
            if g.generates_events.is_some() {
                has_generates_events = true;
                if let Some(leaf) = leaf_name(g) {
                    defclass_names.insert(leaf);
                }
            }
            if g.built_name.is_some() {
                if matches!(&g.kind, ExternalGlobalKind::Method(_, _, _)) {
                    class_with_built_name_method.insert(g.name.clone());
                }
                if let Some(leaf) = leaf_name(g) { built_name_names.insert(leaf); }
            }
        }
        // Propagate: include wrapper functions whose return type is a class that has
        // a @built-name method. This mirrors the propagation in scan_built_name_calls().
        if !class_with_built_name_method.is_empty() {
            for f in decls.returns().filter(|f| !f.built_name) {
                let is_wrapper = f.returns.first().is_some_and(|rt| {
                    if let AnnotationType::Simple(name) = rt {
                        class_with_built_name_method.contains(name)
                    } else {
                        false
                    }
                });
                if is_wrapper {
                    built_name_names.insert(f.leaf.to_string());
                }
            }
        }
        if has_generates_events {
            needs_defclass = true;
        }
        // Spec map for the incremental callback-registry re-scan (avoids rebuilding
        // it from all globals on every keystroke).
        self.cached_generates_events_methods =
            crate::annotations::build_generates_events_methods_iter(decls.annotated());
        self.cached_needs_defclass = needs_defclass;
        self.cached_needs_built_name = needs_built_name;
        self.cached_defclass_func_names = defclass_names.into_iter().collect();
        self.cached_built_name_func_names = built_name_names.into_iter().collect();
        self.cached_callable_classes = self.ws_file_callable_classes.values().flatten().cloned().collect();
    }

    /// Snapshot what building the cross-file index reads, as owned data a
    /// background thread can build from ([`PreGlobalsInputs::build`]).
    pub(super) fn pre_globals_inputs(&self) -> PreGlobalsInputs {
        // Collect only workspace data (stubs are already in stub_pre_globals)
        let mut ws_globals: Vec<ExternalGlobal> = self.ws_file_globals.values().flatten()
            .cloned()
            .collect();
        // Collect workspace classes. Lua @class annotations take precedence over
        // XML-generated classes with the same name: XML classes whose name already
        // appears in a Lua file are routed through the overlay merge path so that
        // user-defined @field types are preserved.
        let (ws_classes_input, xml_overlay_classes) = partition_xml_overlay_classes(&self.ws_file_classes);
        let mut ws_aliases: Vec<AliasDecl> = self.ws_file_aliases.values().flatten()
            .cloned()
            .collect();

        let ws_events: Vec<crate::annotations::EventDecl> = self.ws_file_events.values().flatten().cloned().collect();
        crate::annotations::register_event_type_aliases(&mut ws_aliases, &ws_events);

        let defclass_decls: Vec<&ClassDecl> = self.ws_file_defclasses.values().flatten()
            .chain(xml_overlay_classes.iter())
            .collect();
        let mut ws_classes = merge_defclass_into_overlays(ws_classes_input, &self.stub_scan.classes, defclass_decls);

        // Merge self-field scan results into classes and globals.
        // Typed + bare self-fields are added to ClassDecl.fields; funcall self-fields
        // become globals so build_on_stubs can resolve return types through the normal
        // funcall chain.
        if !self.ws_file_self_fields.is_empty() || !self.ws_file_self_field_globals.is_empty() {
            let class_index: HashMap<String, usize> = ws_classes.iter()
                .enumerate()
                .map(|(i, c)| (c.name.clone(), i))
                .collect();
            for (source_path, self_fields) in &self.ws_file_self_fields {
                for tsf in self_fields {
                    if let Some(&idx) = class_index.get(&tsf.class_name) {
                        add_self_field(&mut ws_classes[idx], tsf.clone(), source_path);
                    }
                }
            }
            ws_globals.extend(self.ws_file_self_field_globals.values().flatten().cloned());
        }

        let implicit_protected = self.root.as_ref()
            .map(|r| self.configs.implicit_protected_prefix_for(r))
            .unwrap_or(false);

        // Per-addon namespace tables, if addon roots are configured: each source
        // file's addon root, and each root's namespace classes.
        let addon_tables = (!self.configs.addon_roots().is_empty()).then(|| AddonTableInputs {
            file_roots: self.ws_file_globals.keys()
                .filter_map(|file_path| Some((file_path.clone(), self.configs.addon_root_for(file_path)?.to_path_buf())))
                .collect(),
            class_names: self.configs.group_addon_ns_classes_by_root(&self.ws_file_addon_ns_class),
        });

        PreGlobalsInputs {
            stub_pre_globals: Arc::clone(&self.stub_pre_globals),
            globals: ws_globals,
            classes: ws_classes,
            aliases: ws_aliases,
            events: ws_events,
            implicit_protected,
            addon_ns_class: self.ws_file_addon_ns_class.clone(),
            callable_classes: self.cached_callable_classes.clone(),
            callback_registries: self.ws_file_callback_registries.values().flatten().cloned().collect(),
            string_consts: self.ws_file_string_consts.values().flatten().cloned().collect(),
            callback_consumers: self.scan_decls().annotated()
                .filter(|g| g.callback_event_arg.is_some())
                .cloned()
                .collect(),
            addon_tables,
            configs: Arc::clone(&self.configs),
            document_overrides: Arc::clone(&self.document_overrides),
            scanned_buffers: self.ws_file_scanned_buffers.clone(),
        }
    }

    pub(super) fn rebuild(&mut self) {
        // A build that panics keeps the index from before; the next rebuild tries
        // again with whatever changed since.
        let inputs = self.pre_globals_inputs();
        let Some(pg) = contain(None, Task::Rebuild, || inputs.build()) else { return };
        log::debug!("Workspace globals built; {}", pg.arena_edit_summary());
        self.pre_globals = Arc::new(pg);
        self.rebuilt_since_refresh = true;
        // The rebuilt index has every file's current display text and positions.
        self.display_refresh_wanted = false;
        self.changed_since_build.clear();
        // Its functions, or where they are, may have changed.
        self.crossfile.stale = true;
        self.bump_generation();
        // Intentionally retain `cached_ws_diagnostics` (now stale: its stored
        // generation no longer matches `ws_generation`). The generation mismatch
        // already prevents it from being served as fresh, but keeping the entries
        // lets (1) the next incremental warm reuse them as the prior baseline and
        // (2) `handle_workspace_diagnostic` serve them while a background warm is
        // in flight (avoiding a blocking synchronous recompute / diagnostic
        // flicker). A fresh full warm overwrites them when no prior is reusable.
    }

    /// Advance `ws_generation` and publish it to `live_generation`, so any in-flight
    /// background warm (computed against the prior generation) sees the mismatch
    /// and aborts early instead of running to completion and being discarded. Bump
    /// only through here: a warm for the current generation cancels itself while the
    /// two differ, and its empty result would replace the closed-file diagnostics.
    pub(super) fn bump_generation(&mut self) {
        self.ws_generation += 1;
        self.live_generation.store(self.ws_generation, Ordering::Relaxed);
    }

    /// All workspace `.lua` paths (the set warmed for closed-file diagnostics).
    pub(super) fn ws_lua_paths(&self) -> Vec<PathBuf> {
        self.ws_file_globals
            .keys()
            .filter(|p| p.extension().is_some_and(|e| e == "lua"))
            .cloned()
            .collect()
    }

    /// The workspace's files as their latest scans read them (see [`WarmFiles`]).
    pub(super) fn warm_files(&self) -> WarmFiles {
        WarmFiles {
            paths: self.ws_lua_paths(),
            buffers: self.ws_file_scanned_buffers.clone(),
            own_functions: self.ws_file_globals.iter()
                .map(|(path, globals)| (path.clone(), crate::diagnostics::unused_function::scanned_function_keys(globals)))
                .filter(|(_, keys)| !keys.is_empty())
                .collect(),
        }
    }

    /// Snapshot everything a warm needs as owned/`Arc`-shared, `Send + 'static`
    /// data so the work can run on a background thread without borrowing `self`.
    /// Clones (rather than takes) the prior cache so untouched files reuse their
    /// diagnostics during an incremental warm AND the stale cache stays available
    /// to serve `workspace/diagnostic` pulls while the warm runs. `generation`
    /// lets the caller discard stale results.
    pub(super) fn warm_inputs(&self, affected: Option<HashSet<String>>) -> WarmInputs {
        let prior_entries = match (&affected, &self.cached_ws_diagnostics) {
            (Some(_), Some((_, entries))) => Some(entries.clone()),
            _ => None,
        };
        WarmInputs {
            generation: self.ws_generation,
            files: self.warm_files(),
            pre_globals: Arc::clone(&self.pre_globals),
            configs: Arc::clone(&self.configs),
            plugin_codes: self.plugin_codes(),
            affected,
            prior: prior_entries,
            live_generation: Arc::clone(&self.live_generation),
            is_initial: false,
        }
    }

    /// Run plugins against an analysis result and return diagnostics.
    /// Returns empty vec when no plugins are loaded.
    pub(super) fn run_plugins(&mut self, result: &AnalysisResult, text: &str, uri: &lsp_types::Uri, file_path: &Path) -> Vec<diagnostics::PluginDiag> {
        let allowed = self.configs.plugins_for(file_path);
        if let Some(ref mut engine) = self.plugin_engine {
            let uri_str = uri.to_string();
            let file_name = file_path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            return engine.run_plugins(result, text, &uri_str, &file_name, &allowed)
                .into_iter()
                .map(|d| diagnostics::PluginDiag {
                    code: d.code,
                    message: d.message,
                    severity: d.severity,
                    start: d.start,
                    end: d.end,
                })
                .collect();
        }
        Vec::new()
    }

    pub(super) fn plugin_codes(&self) -> Vec<String> {
        if let Some(ref engine) = self.plugin_engine {
            return engine.plugin_codes().iter().map(|s| s.to_string()).collect();
        }
        Vec::new()
    }

    #[cfg(test)]
    pub(super) fn for_test(root: Option<PathBuf>) -> Self {
        let roots: Vec<PathBuf> = root.iter().cloned().collect();
        Self {
            folders: roots.clone(),
            roots,
            root,
            configs: Arc::new(crate::config::ProjectConfigs::default()),
            stub_scan: StubScanIndex::default(),
            stub_pre_globals: Arc::new(PreResolvedGlobals::empty()),
            ws_file_globals: HashMap::default(),
            ws_file_classes: HashMap::default(),
            ws_file_aliases: HashMap::default(),
            ws_file_defclasses: HashMap::default(),
            ws_file_events: HashMap::default(),
            ws_file_callback_registries: HashMap::default(),
            ws_file_string_consts: HashMap::default(),
            ws_file_self_fields: HashMap::default(),
            ws_file_self_field_globals: HashMap::default(),
            ws_file_scanned_buffers: HashMap::default(),
            pre_globals: Arc::new(PreResolvedGlobals::empty()),
            document_overrides: Arc::default(),
            cached_ws_globals: Vec::new(),
            cached_ws_classes: Vec::new(),
            cached_needs_defclass: false,
            cached_needs_built_name: false,
            cached_defclass_func_names: Vec::new(),
            cached_built_name_func_names: Vec::new(),
            cached_generates_events_methods: HashMap::default(),
            ws_file_dynamic_prefixes: HashMap::default(),
            ws_file_addon_ns_class: HashMap::default(),
            ws_file_callable_classes: HashMap::default(),
            cached_callable_classes: HashSet::default(),
            plugin_engine: None,
            ws_generation: 0,
            cached_ws_diagnostics: None,
            workspace_reported: HashSet::default(),
            held_workspace_pull: None,
            workspace_resend: HashSet::default(),
            cached_crossfile_diagnostics: HashMap::default(),
            crossfile: CrossfileState::default(),
            warm_in_flight: false,
            pending_lazy_warm: false,
            live_generation: Arc::new(AtomicU64::new(0)),
            xfile_ref_cache: std::sync::Mutex::new(super::XfileRefCache::default()),
            edited_uris: HashSet::default(),
            rebuilt_since_refresh: false,
            display_refresh_wanted: false,
            display_refresh_in_flight: false,
            changed_since_build: HashSet::default(),
            closed_file_hashes: HashMap::default(),
            rescanned_input_hashes: HashMap::default(),
            unreadable: HashMap::default(),
            config_notices: ConfigNotices::default(),
            file_watcher: None,
        }
    }
}
