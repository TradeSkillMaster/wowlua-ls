use super::*;

/// Compare two globals on the fields that affect analysis results (excludes
/// positional fields like source_path, def_start, def_end which only affect
/// go-to-definition, and the display text [`global_display_eq`] compares).
//
// `source_path` also feeds the deferred `@class`-field harvest index (a `TableField`
// global's assigning file, see `build_on_stubs::finish`), but ignoring it here stays
// correct: adding/removing such a global changes `len` (→ rebuild), and the funcall
// callee lives in `kind` (→ rebuild on a callee change), so two globals equal on every
// field below but differing only in `source_path` harvest the identical field type.
// IMPORTANT: Update this function when adding semantic fields to ExternalGlobal.
// assigned_call_offset: positional (RHS call byte offset) — the call harvest only
// accepts a call there that still assigns the global or field, so a stale offset
// misses and falls back to the coarse type until the next real rebuild. Whether a
// call is recorded, and how many (`extra_call_offsets`), is compared: a self-field
// gaining a second call or a value of another kind changes what the harvest takes.
pub(super) fn global_semantic_eq(x: &ExternalGlobal, y: &ExternalGlobal) -> bool {
    x.name == y.name
        && x.kind == y.kind
        && params_semantic_eq(&x.params, &y.params)
        && match (&x.self_param, &y.self_param) {
            (Some(a), Some(b)) => param_semantic_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        }
        && x.returns == y.returns
        && x.overloads == y.overloads
        && x.deprecated == y.deprecated
        && x.deprecated_message == y.deprecated_message
        && x.nodiscard == y.nodiscard
        && x.noreturn == y.noreturn
        && x.constructor == y.constructor
        && x.visibility == y.visibility
        && x.flavor_guard == y.flavor_guard
        && x.generics == y.generics
        && x.defclass == y.defclass
        && x.defclass_parent == y.defclass_parent
        && x.builds_field == y.builds_field
        && x.built_name == y.built_name
        && x.built_extends == y.built_extends
        && x.string_value == y.string_value
        && x.number_value == y.number_value
        && x.requires == y.requires
        && x.creates_global == y.creates_global
        && x.generates_events == y.generates_events
        && x.callback_event_arg == y.callback_event_arg
        && x.mixin_parents == y.mixin_parents
        && x.returns_class_name == y.returns_class_name
        && x.returns_enum == y.returns_enum
        && x.stores_into == y.stores_into
        && x.type_narrows == y.type_narrows
        && x.type_narrows_class == y.type_narrows_class
        && x.narrows_arg == y.narrows_arg
        && x.secret == y.secret
        && x.inferred_guard == y.inferred_guard
        && x.filled_params == y.filled_params
        && x.declares_class == y.declares_class
        && x.declared_type == y.declared_type
        && x.annotated == y.annotated
        && x.ctor_method == y.ctor_method
        && x.export_method == y.export_method
        && x.assigned_call_offset.is_some() == y.assigned_call_offset.is_some()
        && x.extra_call_offsets.len() == y.extra_call_offsets.len()
        && x.assigned_call_local == y.assigned_call_local
        && x.through_local == y.through_local
        && x.through_callee == y.through_callee
        && x.through_alias == y.through_alias
        && x.in_function == y.in_function
        // Constructor entries, ignoring their positional key ranges.
        && x.ctor_fields.len() == y.ctor_fields.len()
        && x.ctor_fields.iter().zip(&y.ctor_fields).all(|(a, b)| a.name == b.name && a.kind == b.kind)
        // `@meta` status gates stub overriding (build_on_stubs), so toggling
        // `---@meta` on a file must re-run the cross-file build. Unlike
        // path-derived `is_override`, `is_meta` is content-derived and can change
        // on an edit.
        && x.is_meta == y.is_meta
}

/// Not of element stores, which every call given a field looks like
/// ([`element_stores_changed`]).
pub(super) fn globals_match(a: &[ExternalGlobal], b: &[ExternalGlobal]) -> bool {
    let (a, b) = (declaring_globals(a), declaring_globals(b));
    a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| global_semantic_eq(x, y))
}

/// The entries that declare something: all but the element stores.
fn declaring_globals(globals: &[ExternalGlobal]) -> Vec<&ExternalGlobal> {
    globals.iter().filter(|g| !matches!(g.kind, ExternalGlobalKind::ElementStore { .. })).collect()
}

/// The names of the fields a file started or stopped storing elements into, by
/// assignment or through a function known to store (`PreResolvedGlobals::stores_elements`).
/// An edit to any other call given a field (`Update(self.label, text)`) changes nothing.
pub(super) fn element_stores_changed(old: &[ExternalGlobal], new: &[ExternalGlobal], known: &PreResolvedGlobals) -> HashSet<String> {
    fn stored<'g>(globals: &'g [ExternalGlobal], known: &PreResolvedGlobals) -> HashSet<(&'g String, &'g Option<String>)> {
        globals.iter()
            .filter_map(|g| match &g.kind {
                ExternalGlobalKind::ElementStore { field, callee, owner } if known.stores_elements(callee) => Some((field, owner)),
                _ => None,
            })
            .collect()
    }
    stored(old, known).symmetric_difference(&stored(new, known)).map(|(field, _)| (*field).clone()).collect()
}

/// A `@param` apart from its description, which only hover and signature help show.
fn param_semantic_eq(x: &crate::annotations::ParamInfo, y: &crate::annotations::ParamInfo) -> bool {
    x.name == y.name && x.typ == y.typ && x.optional == y.optional
}

fn params_semantic_eq(x: &[crate::annotations::ParamInfo], y: &[crate::annotations::ParamInfo]) -> bool {
    x.len() == y.len() && x.iter().zip(y).all(|(a, b)| param_semantic_eq(a, b))
}

/// Compare two globals on the text other files show for them in hover, signature
/// help and completion, and nothing else reads: the doc comment, `@param` and
/// `@return` descriptions, `@return` names, `@see`. Globals equal on
/// [`global_semantic_eq`] that differ here need no rebuild, only a display refresh.
// IMPORTANT: Update this function when adding display-only fields to ExternalGlobal.
// `deprecated_message` isn't one: other files' `deprecated` diagnostics show it.
pub(super) fn global_display_eq(x: &ExternalGlobal, y: &ExternalGlobal) -> bool {
    let descriptions = |g: &ExternalGlobal| -> Vec<Option<String>> {
        g.self_param.iter().chain(&g.params).map(|p| p.description.clone()).collect()
    };
    x.doc == y.doc
        && x.see == y.see
        && x.return_names == y.return_names
        && x.return_descriptions == y.return_descriptions
        && descriptions(x) == descriptions(y)
}

pub(super) fn globals_display_match(a: &[ExternalGlobal], b: &[ExternalGlobal]) -> bool {
    let (a, b) = (declaring_globals(a), declaring_globals(b));
    a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| global_display_eq(x, y))
}

/// Compare two class declarations on the fields that affect analysis results,
/// ignoring positional fields (def_range, def_path, field_ranges, field_paths,
/// deferred_field_call_ranges) and display-only fields (field_literals, and the
/// text [`class_display_eq`] compares).
/// `declared_field_names`, `typed_ctor_entries`, `ctor_function_entries` and
/// `untyped_ctor_entries` decide which fields are scan-inferred placeholders —
/// editing `{}` into `---@type table` + `{}` leaves `fields` unchanged — so they
/// are compared too.
// IMPORTANT: Update this function when adding semantic fields to ClassDecl.
// bare_inferred_field_names: always empty in per-file classes; tracked via self_fields_match.
// deferred_field_call_ranges: positional (RHS call byte offsets) — a stale offset
// just makes the deferred type-arg harvest miss and fall back to the conservative
// "incomplete context" suppression until the next real rebuild; not a semantic diff.
pub(super) fn class_semantic_eq(x: &ClassDecl, y: &ClassDecl) -> bool {
    x.name == y.name
        && x.type_params == y.type_params
        && x.type_param_constraints == y.type_param_constraints
        && x.parents == y.parents
        && x.fields == y.fields
        && x.accessors == y.accessors
        && x.overloads == y.overloads
        && x.generics == y.generics
        && x.constructor_methods == y.constructor_methods
        && x.constraint_type_arg_subs == y.constraint_type_arg_subs
        && x.field_built_names == y.field_built_names
        && x.built == y.built
        && x.is_enum == y.is_enum
        && x.is_key_enum == y.is_key_enum
        && x.correlated_groups == y.correlated_groups
        && x.secret_when == y.secret_when
        && x.declared_field_names == y.declared_field_names
        && x.typed_ctor_entries == y.typed_ctor_entries
        && x.ctor_function_entries == y.ctor_function_entries
        && x.untyped_ctor_entries == y.untyped_ctor_entries
        && x.inferred_ctor_entries == y.inferred_ctor_entries
        && x.onload == y.onload
        // The call's argument *values* are the members; their ranges are positional.
        && x.enum_call.as_ref().map(|c| (&c.callee, c.args.iter().map(|(v, _)| v).collect::<Vec<_>>()))
            == y.enum_call.as_ref().map(|c| (&c.callee, c.args.iter().map(|(v, _)| v).collect::<Vec<_>>()))
}

pub(super) fn classes_match(a: &[ClassDecl], b: &[ClassDecl]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| class_semantic_eq(x, y))
}

/// Compare two class declarations on the text other files' hovers show for them:
/// the doc comment above `@class`, `@see`, and `@field` descriptions. Classes equal
/// on [`class_semantic_eq`] that differ here need only a display refresh.
// IMPORTANT: Update this function when adding display-only fields to ClassDecl.
pub(super) fn class_display_eq(x: &ClassDecl, y: &ClassDecl) -> bool {
    x.doc == y.doc && x.see == y.see && x.field_descriptions == y.field_descriptions
}

pub(super) fn classes_display_match(a: &[ClassDecl], b: &[ClassDecl]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| class_display_eq(x, y))
}

/// Compare two alias declarations ignoring positional fields (def_range, def_path).
// IMPORTANT: Update this function when adding semantic fields to AliasDecl.
pub(super) fn alias_semantic_eq(x: &AliasDecl, y: &AliasDecl) -> bool {
    x.name == y.name
        && x.type_params == y.type_params
        && x.type_param_constraints == y.type_param_constraints
        && x.typ == y.typ
        && x.is_opaque == y.is_opaque
        && x.is_case_insensitive == y.is_case_insensitive
}

pub(super) fn aliases_match(a: &[AliasDecl], b: &[AliasDecl]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| alias_semantic_eq(x, y))
}

/// Collect declaration names that differ between the old and new slice, keyed by
/// `name` (not positional index, since edits can reorder/insert/remove entries).
/// A name is "changed" if it is added, removed, or any of its same-named entries
/// differ semantically. Over-approximation is safe — these names seed the
/// reverse-dependency closure that decides which files to re-analyze.
pub(super) fn diff_changed_names<T, F>(old: &[T], new: &[T], name_of: impl Fn(&T) -> &str, eq: F) -> HashSet<String>
where
    F: Fn(&T, &T) -> bool,
{
    use crate::collections::HashMap;
    let group = |items: &[T]| -> HashMap<String, Vec<usize>> {
        let mut m: HashMap<String, Vec<usize>> = HashMap::default();
        for (i, it) in items.iter().enumerate() {
            m.entry(name_of(it).to_string()).or_default().push(i);
        }
        m
    };
    let old_groups = group(old);
    let new_groups = group(new);
    let mut changed = HashSet::default();
    // Collect the union of keys once to avoid visiting names present in both
    // groups twice (the old chain approach relied on a `changed.contains`
    // guard to skip the duplicate).
    let all_names: HashSet<&String> = old_groups.keys().chain(new_groups.keys()).collect();
    for name in all_names {
        let o = old_groups.get(name);
        let n = new_groups.get(name);
        let differs = match (o, n) {
            (Some(oi), Some(ni)) => {
                oi.len() != ni.len()
                    || oi.iter().zip(ni.iter()).any(|(&a, &b)| !eq(&old[a], &new[b]))
            }
            _ => true, // present on only one side: added or removed
        };
        if differs {
            changed.insert(name.clone());
        }
    }
    changed
}

pub(super) fn globals_changed_names(old: &[ExternalGlobal], new: &[ExternalGlobal]) -> HashSet<String> {
    diff_changed_names(&declaring_globals(old), &declaring_globals(new), |g| g.name.as_str(), |x, y| global_semantic_eq(x, y))
}

pub(super) fn classes_changed_names(old: &[ClassDecl], new: &[ClassDecl]) -> HashSet<String> {
    diff_changed_names(old, new, |c| c.name.as_str(), class_semantic_eq)
}

pub(super) fn aliases_changed_names(old: &[AliasDecl], new: &[AliasDecl]) -> HashSet<String> {
    diff_changed_names(old, new, |a| a.name.as_str(), alias_semantic_eq)
}

/// Transitive closure of `seed` over the reverse-dependency graph — the
/// workspace's (`rev`, from [`crate::annotations::reverse_dependencies`]) joined
/// with the stubs' (`stubs`): every name that is reachable from a changed name by
/// following "is referenced by" edges. The result is the full set of declaration
/// names whose diagnostics could change.
pub(super) fn expand_affected_names(
    seed: HashSet<String>,
    rev: &HashMap<String, HashSet<String>>,
    stubs: &crate::annotations::Referrers,
) -> HashSet<String> {
    let mut result: HashSet<String> = HashSet::default();
    let mut stack: Vec<String> = seed.into_iter().collect();
    while let Some(name) = stack.pop() {
        if !result.insert(name.clone()) {
            continue;
        }
        let deps = rev.get(&name).into_iter().flatten().map(String::as_str).chain(stubs.of(&name));
        for d in deps {
            if !result.contains(d) {
                stack.push(d.to_string());
            }
        }
    }
    result
}

/// Compare event declarations ignoring positional fields (def_range, def_path)
/// and display-only fields (documentation).
// IMPORTANT: Update this function when adding semantic fields to EventDecl.
pub(super) fn events_match(a: &[EventDecl], b: &[EventDecl]) -> bool {
    if a.len() != b.len() { return false; }
    a.iter().zip(b.iter()).all(|(x, y)| {
        x.event_type == y.event_type
            && x.event_name == y.event_name
            && x.params == y.params
            && x.secret_when == y.secret_when
    })
}

/// Compare two files' events on the doc comment above each `@event`, which only
/// event-string hover and completion show (see [`global_display_eq`]).
pub(super) fn events_display_match(a: &[EventDecl], b: &[EventDecl]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.documentation == y.documentation)
}

/// Compare self-field declarations ignoring positional field (byte_range).
// IMPORTANT: Update this function when adding semantic fields to TypedSelfField.
pub(super) fn self_fields_match(a: &[TypedSelfField], b: &[TypedSelfField]) -> bool {
    if a.len() != b.len() { return false; }
    a.iter().zip(b.iter()).all(|(x, y)| {
        x.class_name == y.class_name
            && x.field_name == y.field_name
            && x.annotation_type == y.annotation_type
            && x.visibility == y.visibility
            && x.inferred == y.inferred
    })
}

impl RebuildScope {
    pub(super) fn is_rebuild(&self) -> bool {
        !matches!(self, RebuildScope::None)
    }

    /// Merge another scope into this one, taking the more conservative of the two.
    /// Precedence: `None` < `Incremental` < `Full`; two `Incremental`s union their
    /// name sets.
    pub(super) fn merge(self, other: RebuildScope) -> RebuildScope {
        match (self, other) {
            (RebuildScope::Full, _) | (_, RebuildScope::Full) => RebuildScope::Full,
            (RebuildScope::Incremental(mut a), RebuildScope::Incremental(b)) => {
                a.extend(b);
                RebuildScope::Incremental(a)
            }
            (RebuildScope::Incremental(a), RebuildScope::None)
            | (RebuildScope::None, RebuildScope::Incremental(a)) => RebuildScope::Incremental(a),
            (RebuildScope::None, RebuildScope::None) => RebuildScope::None,
        }
    }
}

pub(super) fn maybe_rebuild_workspace(uri: &lsp_types::Uri, root: crate::syntax::SyntaxNode<'_>, ws: &mut WorkspaceState) -> RebuildScope {
    let scope = update_file_scan(uri, root, ws);
    if scope.is_rebuild() {
        ws.rebuild();
    }
    scope
}

/// Re-scan `uri`'s declarations from `root` into the `ws_file_*` maps and report
/// how the workspace must be rebuilt, without rebuilding it, so several files can
/// share one rebuild.
pub(super) fn update_file_scan(uri: &lsp_types::Uri, root: crate::syntax::SyntaxNode<'_>, ws: &mut WorkspaceState) -> RebuildScope {
    use crate::annotations::scan_defclass_calls;

    let Some(file_path) = uri_to_abs_path(uri).filter(|path| is_workspace_source(path, ws)) else {
        return RebuildScope::None;
    };

    let synth = ws.configs.correlated_return_overloads_for(&file_path);
    let ipp = ws.configs.implicit_protected_prefix_for(&file_path);
    // Scan before changing anything, so a scan that panics leaves the workspace
    // with what the file was last scanned as.
    let Some((mut new_globals, addon_ns_class, new_prefixes, mut scan)) = contain(Some(&file_path), Task::Scan, || {
        let (globals, addon_ns_class) = crate::annotations::scan_file_globals_with_synth(root, Some(&file_path), crate::annotations::CorrelatedReturns::from_enabled(synth), crate::annotations::ProtectedPrefix::from_enabled(ipp), ws.stub_pre_globals.creates_global_specs());
        (globals, addon_ns_class, crate::annotations::scan_dynamic_global_prefixes(root), scan_all_annotations(root))
    }) else {
        return RebuildScope::None;
    };
    if let Some(name) = addon_ns_class {
        ws.ws_file_addon_ns_class.insert(file_path.clone(), name);
    } else {
        ws.ws_file_addon_ns_class.remove(&file_path);
    }

    // Re-scan dynamic global prefixes for this file and update configs if changed.
    let old_prefixes = ws.ws_file_dynamic_prefixes.get(&file_path);
    let prefixes_changed = old_prefixes.map_or(!new_prefixes.is_empty(), |old| *old != new_prefixes);
    if prefixes_changed {
        if new_prefixes.is_empty() {
            ws.ws_file_dynamic_prefixes.remove(&file_path);
        } else {
            ws.ws_file_dynamic_prefixes.insert(file_path.clone(), new_prefixes);
        }
        let all_prefixes = super::scan::collect_all_dynamic_prefixes(&ws.ws_file_dynamic_prefixes);
        Arc::make_mut(&mut ws.configs).set_dynamic_global_prefixes(all_prefixes);
    }

    // Mark `@meta`-declaration globals (matches what scan_lua_file does) so an
    // annotated method in an edited `@meta` file keeps overriding the built-in stub.
    super::scan::mark_meta_globals(&mut new_globals, scan.has_meta);
    // Attach file path to classes/aliases so class_locations/alias_locations
    // are populated during rebuild (matches what scan_lua_file does).
    for class in &mut scan.classes {
        if class.def_range.is_some() {
            class.def_path = Some(file_path.clone());
        }
    }
    for alias in &mut scan.aliases {
        if alias.def_range.is_some() {
            alias.def_path = Some(file_path.clone());
        }
    }
    for event in &mut scan.events {
        if event.def_range.is_some() {
            event.def_path = Some(file_path.clone());
        }
    }

    let stores_changed = ws.ws_file_globals.get(&file_path)
        .map(|old| element_stores_changed(old, &new_globals, &ws.pre_globals))
        .unwrap_or_default();
    let globals_changed = !stores_changed.is_empty() || ws.ws_file_globals.get(&file_path)
        .is_none_or(|old| !globals_match(old, &new_globals));
    let classes_changed = ws.ws_file_classes.get(&file_path)
        .is_none_or(|old| !classes_match(old, &scan.classes));
    let aliases_changed = ws.ws_file_aliases.get(&file_path)
        .is_none_or(|old| !aliases_match(old, &scan.aliases));
    // Events are removed from ws_file_events when empty, so None + empty = unchanged.
    let events_changed = ws.ws_file_events.get(&file_path)
        .map_or(!scan.events.is_empty(), |old| !events_match(old, &scan.events));

    // Text only hover shows (doc comments, descriptions) is refreshed in the cross-
    // file index without a rebuild. A rebuild, which has it too, cancels the refresh.
    let display_changed = (!globals_changed && ws.ws_file_globals.get(&file_path)
            .is_some_and(|old| !globals_display_match(old, &new_globals)))
        || (!classes_changed && ws.ws_file_classes.get(&file_path)
            .is_some_and(|old| !classes_display_match(old, &scan.classes)))
        || (!events_changed && ws.ws_file_events.get(&file_path)
            .is_some_and(|old| !events_display_match(old, &scan.events)));
    if display_changed {
        ws.display_refresh_wanted = true;
    }

    // Compute the set of declaration names that changed (added/removed/modified),
    // for the incremental warm scope. For a brand-new file (no prior entry) every
    // declared name counts as changed. Must run before the inserts below move the
    // new values. These drive *which files* are re-analyzed, not *whether* we
    // rebuild — that is still decided by the `*_changed` booleans above.
    let changed_decl_names: HashSet<String> = {
        // A store changes what the files naming the field read.
        let mut names = stores_changed;
        if globals_changed {
            match ws.ws_file_globals.get(&file_path) {
                Some(old) => names.extend(globals_changed_names(old, &new_globals)),
                None => names.extend(new_globals.iter().map(|g| match &g.kind {
                    ExternalGlobalKind::ElementStore { field, .. } => field.clone(),
                    _ => g.name.clone(),
                })),
            }
        }
        if classes_changed {
            match ws.ws_file_classes.get(&file_path) {
                Some(old) => names.extend(classes_changed_names(old, &scan.classes)),
                None => names.extend(scan.classes.iter().map(|c| c.name.clone())),
            }
        }
        if aliases_changed {
            match ws.ws_file_aliases.get(&file_path) {
                Some(old) => names.extend(aliases_changed_names(old, &scan.aliases)),
                None => names.extend(scan.aliases.iter().map(|a| a.name.clone())),
            }
        }
        names
    };

    // Always store fresh values so positions stay current for hover/go-to-def.
    // Only rebuild when semantic content (types, names, fields) actually changed.
    ws.ws_file_globals.insert(file_path.clone(), new_globals);
    // What the positions are offsets into: an open document's buffer, which can
    // differ from the file on disk.
    let is_open = ws.document_overrides.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(&file_path);
    if is_open {
        ws.ws_file_scanned_buffers.insert(file_path.clone(), Arc::from(root.tree.source()));
    } else {
        ws.ws_file_scanned_buffers.remove(&file_path);
    }
    ws.ws_file_classes.insert(file_path.clone(), scan.classes);
    ws.ws_file_aliases.insert(file_path.clone(), scan.aliases);
    if scan.callable_classes.is_empty() {
        ws.ws_file_callable_classes.remove(&file_path);
    } else {
        ws.ws_file_callable_classes.insert(file_path.clone(), scan.callable_classes);
    }
    if scan.events.is_empty() {
        ws.ws_file_events.remove(&file_path);
    } else {
        ws.ws_file_events.insert(file_path.clone(), scan.events);
    }
    if globals_changed || classes_changed || aliases_changed || events_changed {
        ws.rebuild_caches();
    }

    // The scans of calls and method bodies read the declarations just stored. Each
    // stores its own results once it has them, so if one panics the workspace keeps
    // what the file was last scanned as for it and those after it. `late_changed`
    // records whether one stored before it changed anything.
    let mut late_changed = false;
    let late = contain(Some(&file_path), Task::Scan, || {
        // Re-scan for defclass/built-name discoveries. Builder chain changes
        // (e.g. AddOptionalClassField → AddDeferredClassField) change the discovered
        // fields without changing any exported globals/classes/aliases. Without this,
        // stale built class fields persist in PreResolvedGlobals until full reload.
        // Use cached merged vectors instead of cloning ~100K items per keystroke.
        //
        // Optimizations to avoid the ~25ms defclass scan cost on every keystroke:
        // 1. Quick text check: skip if the file doesn't contain any defclass/built-name
        //    function names as substrings. This eliminates the scan for ~90% of files.
        // 2. Skip if the file has syntax errors and declarations didn't change
        //    (prevents phantom rebuilds from broken ASTs).
        let declarations_changed = globals_changed || classes_changed || aliases_changed;
        // Code nested past the parser's depth limit is no syntax error: it never
        // goes away by typing on, and the tree around it is whole.
        let has_syntax_errors = root.tree.errors.iter().any(|e| e.kind == crate::syntax::tree::ParseErrorKind::Syntax);

        // Quick substring check: does the file text contain any defclass/built-name func names?
        let source = root.tree.source();
        let text_has_defclass = ws.cached_needs_defclass
            && ws.cached_defclass_func_names.iter().any(|name| source.contains(name.as_str()));
        let text_has_built_name = ws.cached_needs_built_name
            && ws.cached_built_name_func_names.iter().any(|name| source.contains(name.as_str()));
        let might_have_calls = text_has_defclass || text_has_built_name;

        // Skip the expensive scan when:
        // - File text doesn't contain any relevant function names, OR
        // - Declarations didn't change AND file has syntax errors (prevents phantom rebuilds)
        let skip_scan = !might_have_calls
            || (!declarations_changed && has_syntax_errors);

        let defclasses_changed = if skip_scan {
            // If we previously had results but the file no longer contains relevant calls,
            // clear the cache and trigger a rebuild.
            let had_results = ws.ws_file_defclasses.get(&file_path)
                .is_some_and(|old| !old.is_empty());
            if had_results && !might_have_calls {
                ws.ws_file_defclasses.insert(file_path.clone(), Vec::new());
                true
            } else {
                false
            }
        } else {
            let mut discovered = Vec::new();
            let decls = ws.scan_decls();
            if text_has_defclass {
                let addon_name = ws.configs.addon_name_for(&file_path);
                discovered.extend(scan_defclass_calls(root, &decls, ipp, addon_name.as_deref()));
            }
            if text_has_built_name {
                discovered.extend(scan_built_name_calls(root, &decls, ipp));
            }
            for decl in &mut discovered {
                if decl.def_range.is_some() || !decl.field_ranges.is_empty() {
                    decl.def_path = Some(file_path.clone());
                }
            }
            let changed = ws.ws_file_defclasses.get(&file_path)
                .map_or(!discovered.is_empty(), |old| !classes_match(old, &discovered));
            ws.ws_file_defclasses.insert(file_path.clone(), discovered);
            changed
        };
        late_changed |= defclasses_changed;

        // Re-scan for instance-field assignments (self.field = expr in methods, writes
        // on `setmetatable` instances). Quick text check: only scan a file that has either.
        let self_fields_changed = if !has_syntax_errors && (source.contains("self.") || source.contains("setmetatable")) {
            use crate::annotations::{scan_method_typed_self_fields, scan_method_funcall_self_fields, scan_method_bare_self_fields};
            let decls = ws.scan_decls();
            let known_classes: HashSet<String> = decls.class_names();
            if known_classes.is_empty() {
                false
            } else {
                let typed_field_names = collect_typed_field_names(decls.classes());
                let typed = scan_method_typed_self_fields(root, &known_classes, ipp);
                let funcall = scan_method_funcall_self_fields(
                    root, &known_classes, ipp, &typed_field_names, Some(file_path.clone()),
                );
                let bare = scan_method_bare_self_fields(root, &known_classes, ipp, &typed_field_names);

                let new_self_fields = merge_self_field_results(typed, &funcall, bare);

                let sf_changed = ws.ws_file_self_fields.get(&file_path)
                    .map_or(!new_self_fields.is_empty(), |old| !self_fields_match(old, &new_self_fields));
                let sfg_changed = ws.ws_file_self_field_globals.get(&file_path)
                    .map_or(!funcall.is_empty(), |old| !globals_match(old, &funcall));
                if new_self_fields.is_empty() {
                    ws.ws_file_self_fields.remove(&file_path);
                } else {
                    ws.ws_file_self_fields.insert(file_path.clone(), new_self_fields);
                }
                if funcall.is_empty() {
                    ws.ws_file_self_field_globals.remove(&file_path);
                } else {
                    ws.ws_file_self_field_globals.insert(file_path.clone(), funcall);
                }
                sf_changed || sfg_changed
            }
        } else {
            // If the file no longer has either, clear any previous results
            let had_sf = ws.ws_file_self_fields.remove(&file_path).is_some();
            let had_sfg = ws.ws_file_self_field_globals.remove(&file_path).is_some();
            had_sf || had_sfg
        };
        late_changed |= self_fields_changed;

        // Re-scan callback registries + string-array event constants (annotation-driven
        // via @generates-events). Gate on the file containing a generates-events method
        // name OR previously contributing registries/constants (so editing a constants
        // file with no GenerateCallbackEvents call still refreshes its array).

        let callbacks_changed = if has_syntax_errors || ws.cached_generates_events_methods.is_empty() {
            false
        } else {
            let text_has_cb = ws.cached_generates_events_methods.keys().any(|m| source.contains(m.as_str()));
            let had_cb = ws.ws_file_callback_registries.contains_key(&file_path)
                || ws.ws_file_string_consts.contains_key(&file_path);
            if !text_has_cb && !had_cb {
                false
            } else {
                let scope = ws.configs.addon_name_for(&file_path);
                let (regs, consts) = crate::annotations::scan_callback_registries(
                    root, &ws.cached_generates_events_methods, scope.as_deref());
                let r_changed = ws.ws_file_callback_registries.get(&file_path)
                    .map_or(!regs.is_empty(), |old| old != &regs);
                let c_changed = ws.ws_file_string_consts.get(&file_path)
                    .map_or(!consts.is_empty(), |old| old != &consts);
                if regs.is_empty() { ws.ws_file_callback_registries.remove(&file_path); }
                else { ws.ws_file_callback_registries.insert(file_path.clone(), regs); }
                if consts.is_empty() { ws.ws_file_string_consts.remove(&file_path); }
                else { ws.ws_file_string_consts.insert(file_path.clone(), consts); }
                r_changed || c_changed
            }
        };
        (defclasses_changed, self_fields_changed, callbacks_changed)
    });
    // A change stored before the panic is rebuilt in full, as a defclass change is.
    let (defclasses_changed, self_fields_changed, callbacks_changed) = late.unwrap_or((late_changed, false, false));

    if globals_changed || classes_changed || aliases_changed || defclasses_changed || self_fields_changed || events_changed || callbacks_changed {
        log::info!(
            "Workspace rebuild triggered by {} (globals={} classes={} aliases={} defclasses={} self_fields={} events={})",
            file_path.display(),
            globals_changed,
            classes_changed,
            aliases_changed,
            defclasses_changed,
            self_fields_changed,
            events_changed,
        );
        // defclass/self-field/event changes are hard to express as a precise set
        // of changed declaration names (they flow through builder chains and
        // method bodies), so fall back to a Full warm in those cases. When only
        // class/global/alias declarations changed, the reverse-dependency closure
        // over `changed_decl_names` is sufficient and we can warm incrementally.
        if defclasses_changed || self_fields_changed || events_changed || callbacks_changed {
            RebuildScope::Full
        } else {
            RebuildScope::Incremental(changed_decl_names)
        }
    } else {
        RebuildScope::None
    }
}

/// `path`'s text on disk as the workspace scan sees it: empty when the file is
/// gone or unreadable, or has a shebang (the scan skips both).
pub(super) fn saved_text(path: &Path) -> String {
    scanned_text(crate::syntax::read_source_file(path))
}

/// [`saved_text`], for the cross-file state to take the closed file from: whether
/// it could be read is noted in `unreadable` (`WorkspaceState::unreadable`), which
/// the user is told about.
pub(super) fn saved_text_noting(path: &Path, unreadable: &mut HashMap<PathBuf, String>) -> String {
    let read = crate::syntax::read_source_file(path);
    match read.as_ref().err().and_then(|e| crate::syntax::UnreadableFile::from_error(path, e)) {
        Some(file) => unreadable.insert(file.path, file.reason),
        None => unreadable.remove(path),
    };
    scanned_text(read)
}

fn scanned_text(read: std::io::Result<String>) -> String {
    read.ok().filter(|text| !crate::has_shebang(text)).unwrap_or_default()
}

/// Line-ending-insensitive hash of a file's text. An editor buffer may hold a CRLF
/// file with LF line breaks (IntelliJ's always does), which changes nothing.
pub(super) fn content_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    for line in text.lines() {
        line.hash(&mut hasher);
    }
    hasher.finish()
}

/// Make the cross-file state reflect `files` — workspace `.lua` files no editor has
/// open, each with its tree parsed from [`saved_text`] — since what other files see
/// of a closed file is its content on disk. Open documents that may have read the
/// old content are re-dirtied, and closed files' cached diagnostics retired.
pub(super) fn reconcile_closed_files(
    files: &[(lsp_types::Uri, PathBuf, SyntaxTree)],
    documents: &mut HashMap<String, Document>,
    ws: &mut WorkspaceState,
    client: &ClientSupport,
) {
    let mut scope = RebuildScope::None;
    for (uri, path, tree) in files {
        scope = scope.merge(update_file_scan(uri, crate::syntax::SyntaxNode::new_root(tree), ws));
        ws.closed_file_hashes.insert(path.clone(), content_hash(tree.source()));
    }
    if scope.is_rebuild() {
        rebuild_and_redirty(documents, ws, client);
    } else {
        let paths: Vec<&Path> = files.iter().map(|(_, path, _)| path.as_path()).collect();
        drop_harvests_from(&paths, documents, ws, client);
    }
}

/// Rebuild the cross-file index outside Phase 4: re-dirty the open documents, which
/// read the old one, and have closed files' diagnostics re-warmed.
pub(super) fn rebuild_and_redirty(
    documents: &mut HashMap<String, Document>,
    ws: &mut WorkspaceState,
    client: &ClientSupport,
) {
    ws.rebuild();
    for doc in documents.values_mut() {
        if doc.analysis.is_some() {
            doc.dirty = true;
        }
    }
    if client.diagnostic_refresh {
        ws.pending_lazy_warm = true;
    }
}

/// A cross-file index a display refresh built on a background thread.
pub(super) struct DisplayRefreshResult {
    /// The index it was built to replace: one a rebuild has since replaced
    /// already has the new display text.
    pub(super) base: std::sync::Weak<PreResolvedGlobals>,
    /// `None` when the build panicked.
    pub(super) pre_globals: Option<PreResolvedGlobals>,
    /// `WorkspaceState::changed_since_build` when it was built: the files whose
    /// positions it refreshes.
    pub(super) changed_files: HashSet<PathBuf>,
    /// The files the index it replaces had recorded the text of when the build
    /// started (`PreResolvedGlobals::source_texts`).
    pub(super) recorded: HashSet<PathBuf>,
}

/// Build the cross-file index for a display refresh (see
/// `WorkspaceState::display_refresh_wanted`) on a background thread, sending it
/// over `tx`, then waking the main loop over `wake_tx`, to install it.
pub(super) fn spawn_display_refresh(
    ws: &mut WorkspaceState,
    tx: crossbeam_channel::Sender<DisplayRefreshResult>,
    wake_tx: crossbeam_channel::Sender<()>,
) {
    ws.display_refresh_wanted = false;
    ws.display_refresh_in_flight = true;
    let started = Instant::now();
    let inputs = ws.pre_globals_inputs();
    let snapshot = started.elapsed();
    let base = Arc::downgrade(&ws.pre_globals);
    let recorded = ws.pre_globals.source_texts.paths();
    let changed_files = std::mem::take(&mut ws.changed_since_build);
    std::thread::spawn(move || {
        let started = Instant::now();
        let pre_globals = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inputs.build()))
            .inspect_err(|_| log::error!("Display refresh: building the cross-file index panicked"))
            .ok();
        log::debug!("Display refresh: inputs snapshotted in {snapshot:.1?}, cross-file index built in {:.1?}", started.elapsed());
        let _ = tx.send(DisplayRefreshResult { base, pre_globals, changed_files, recorded });
        let _ = wake_tx.send(());
    });
}

/// Take a display refresh's index in place of the one it was built to replace,
/// unless a rebuild has replaced that already. The two differ only in display text
/// and positions, so the open documents' analyses are pointed at the new one rather
/// than redone, and its deferred harvests carry over — except those from files whose
/// positions it refreshes, harvested against stale ones: they are dropped, and the
/// open documents that read them redone. An index of another shape differs in more
/// than that — a declaration the comparators miss — so it is rebuilt for real.
pub(super) fn install_display_refresh(
    result: DisplayRefreshResult,
    documents: &mut HashMap<String, Document>,
    ws: &mut WorkspaceState,
    client: &ClientSupport,
) {
    ws.display_refresh_in_flight = false;
    let Some(mut pg) = result.pre_globals else {
        ws.changed_since_build.extend(result.changed_files);
        return;
    };
    let old = Arc::clone(&ws.pre_globals);
    if !std::ptr::eq(result.base.as_ptr(), Arc::as_ptr(&old)) {
        log::debug!("Display refresh: discarded, a rebuild replaced its index");
        return;
    }
    if pg.arena_lens() != old.arena_lens() {
        log::warn!(
            "Display refresh: rebuilt index differs from the current one beyond display text ({:?} vs {:?} entries); rebuilding",
            pg.arena_lens(), old.arena_lens(),
        );
        rebuild_and_redirty(documents, ws, client);
        return;
    }
    pg.share_harvests_from(&old);
    // A file opened since the build started was scanned for it from disk, as for
    // the index it replaces, which recorded that content when the file was opened —
    // unless it already had a record, the buffer of a file closed since.
    for path in ws.ws_file_scanned_buffers.keys() {
        pg.source_texts.record(path, || if result.recorded.contains(path) {
            opened_content(ws, path)
        } else {
            old.source_texts.get(path)
        });
    }
    let new = Arc::new(pg);
    for doc in documents.values_mut() {
        if let Some(analysis) = doc.analysis.as_mut()
            && Arc::ptr_eq(&analysis.ir.ext, &old)
        {
            analysis.ir.replace_ext(&new);
        }
    }
    let mut redone = false;
    for path in &result.changed_files {
        new.invalidate_deferred_for_file(path);
    }
    for doc in documents.values_mut() {
        if doc.analysis.as_ref().is_some_and(|a| a.deferred_dep_files().iter().any(|p| result.changed_files.contains(p))) {
            doc.dirty = true;
            redone = true;
        }
    }
    ws.pre_globals = new;
    // The functions' locations are the new index's.
    ws.crossfile.stale = true;
    // As after an edit (Phase 4): the redone documents re-run only for a new generation.
    if redone {
        ws.bump_generation();
    }
}

/// Other files' view of `paths` changed without a rebuild: drop the types harvested
/// from their old text (returns, `@class` fields, ..., which the scan doesn't show),
/// re-dirty the open documents that read them, and retire closed files' cached
/// diagnostics, which may have read them too.
pub(super) fn drop_harvests_from(
    paths: &[&Path],
    documents: &mut HashMap<String, Document>,
    ws: &mut WorkspaceState,
    client: &ClientSupport,
) {
    for path in paths {
        ws.pre_globals.invalidate_deferred_for_file(path);
        ws.changed_since_build.insert(path.to_path_buf());
    }
    for doc in documents.values_mut() {
        if doc.analysis.as_ref().is_some_and(|a| paths.iter().any(|p| a.deferred_dep_files().contains(*p))) {
            doc.dirty = true;
        }
    }
    ws.bump_generation();
    if client.diagnostic_refresh {
        ws.pending_lazy_warm = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::FieldValueKind;

    /// Turning `ns.isRetail = true` into `ns.isRetail = WOW_PROJECT_ID == …`
    /// changes only the (inferred) flavor guard; dependents must still rebuild.
    #[test]
    fn global_semantic_eq_compares_flavor_guard() {
        let plain = ExternalGlobal::for_test("IS_RETAIL", ExternalGlobalKind::Variable(FieldValueKind::Boolean));
        let guarded = ExternalGlobal { flavor_guard: crate::flavor::FLAVOR_RETAIL, ..plain.clone() };
        assert!(global_semantic_eq(&plain, &plain.clone()));
        assert!(!global_semantic_eq(&plain, &guarded));
    }

    /// Editing a guard function's `return` condition changes only what it
    /// proves; the files calling it must still rebuild.
    #[test]
    fn global_semantic_eq_compares_inferred_guard() {
        use crate::types::{GuardFact, GuardFactKind, InferredGuard};
        let guard = |field: &str| ExternalGlobal {
            inferred_guard: Some(Box::new(InferredGuard {
                when_true: vec![GuardFact { param: "self".to_string(), chain: vec![field.to_string()], kind: GuardFactKind::NonNil }],
                when_false: Vec::new(),
            })),
            ..ExternalGlobal::for_test("HasTarget", ExternalGlobalKind::Function)
        };
        assert!(global_semantic_eq(&guard("target"), &guard("target")));
        assert!(!global_semantic_eq(&guard("target"), &guard("label")));
    }

    /// A function body starting to fill a table it is given changes only which
    /// parameters it fills; the files passing it one must still rebuild.
    #[test]
    fn global_semantic_eq_compares_filled_params() {
        let plain = ExternalGlobal::for_test("Fill", ExternalGlobalKind::Function);
        let fills = ExternalGlobal { filled_params: vec![0], ..plain.clone() };
        assert!(global_semantic_eq(&fills, &fills.clone()));
        assert!(!global_semantic_eq(&plain, &fills));
    }

    /// Adding a `---@type` above a function body's `self.db = SavedDB` changes
    /// only whether the write is annotated, which makes the field a slot of the
    /// declared type; the files reading it must still rebuild.
    #[test]
    fn global_semantic_eq_compares_annotated() {
        let plain = ExternalGlobal::for_test("__addon_ns__", ExternalGlobalKind::TableField(Vec::new(), "db".to_string(), FieldValueKind::Unknown));
        let annotated = ExternalGlobal { annotated: true, ..plain.clone() };
        assert!(global_semantic_eq(&plain, &plain.clone()));
        assert!(!global_semantic_eq(&plain, &annotated));
    }
}
