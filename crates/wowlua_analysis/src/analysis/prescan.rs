use crate::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::annotations::{AnnotationType, scan_all_annotations};
use crate::syntax::SyntaxKind;
use crate::syntax::{SyntaxNode, NodeOrToken};
use crate::types::*;
use super::Analysis;
use crate::syntax::stack::ensure_sufficient_stack;

// ── Annotation Pre-scan (Phase 0) ─────────────────────────────────────────────

/// Return type and parameter types extracted from a function argument,
/// for generic inference in the `Fun` arm of `infer_generics_from_annotation`.
pub(super) struct ArgFunctionTypeInfo {
    pub(super) ret: Option<ValueType>,
    pub(super) params: Option<Vec<ValueType>>,
}

impl ArgFunctionTypeInfo {
    const EMPTY: Self = Self { ret: None, params: None };
}

#[derive(Debug)]
struct DefclassFuncInfo {
    generic_name: String,
    constraint_table: Option<TableIndex>,
    parent_param_idx: Option<usize>,
    constraint_raw: Option<String>,
    parent_generic_name: Option<String>,
    param_annotations: Option<Vec<crate::annotations::AnnotationType>>,
    /// Call-argument positions (0-based, self excluded) where the backtick
    /// class-name string may appear — covers the primary signature and all overloads.
    backtick_param_positions: Vec<usize>,
}

/// Collect the call-argument positions (0-based, self excluded) at which the
/// backtick class-name string may appear for a `@defclass`-annotated function.
/// Covers the primary signature (`func.param_annotations`) and, `with_overloads`,
/// all overloads (`func.overloads`).
///
/// # Self-offset accounting
///
/// For colon-syntax functions, `pre_globals::build_function` prepends a synthetic
/// self entry at `param_annotations[0]`:
/// - `Simple("")` for non-generic class methods
/// - `Parameterized(class_name, type_params)` for methods on generic classes
///
/// Neither pattern appears naturally as a non-self first parameter, so when
/// `is_method_call` is true and the first annotation matches either pattern we
/// subtract 1 from annotation indices to obtain call-argument indices.
///
/// Overload params already carry an explicit `"self"` name when self is present,
/// so the overload offset is detected via `p.name == "self"`.
///
/// Positions are returned sorted in ascending call-argument index order.
fn collect_defclass_backtick_positions(
    func: &Function,
    is_method_call: bool,
    generic_name: &str,
    with_overloads: bool,
) -> Vec<usize> {
    // Determine whether param_annotations[0] is the synthetic self entry.
    let pa_self_offset = usize::from(
        is_method_call
        && func.param_annotations.first().map(|a|
            matches!(a, crate::annotations::AnnotationType::Simple(s) if s.is_empty())
            || matches!(a, crate::annotations::AnnotationType::Parameterized(..))
        ).unwrap_or(false)
    );
    let mut seen = std::collections::BTreeSet::new();
    // Primary signature: check param_annotations[pa_self_offset..].
    for (i, ann) in func.param_annotations.iter().enumerate() {
        if i < pa_self_offset { continue; }
        if crate::annotations::annotation_contains_backtick(ann) {
            seen.insert(i - pa_self_offset);
        }
    }
    // Overloads: params are resolved ValueType; backtick resolves to TypeVariable.
    // We check for TypeVariable(generic_name) rather than AnnotationType::Backtick
    // because ResolvedOverloadParam.typ is already a resolved ValueType.
    for ov in func.overloads.iter().filter(|_| with_overloads) {
        if ov.is_return_only { continue; }
        let ov_self_offset = usize::from(
            is_method_call
            && ov.params.first().map(|p| p.name == "self").unwrap_or(false)
        );
        for (i, param) in ov.params.iter().skip(ov_self_offset)
            .filter(|p| p.name != "...")
            .enumerate()
        {
            let is_bt = match &param.typ {
                Some(ValueType::TypeVariable(n)) => n == generic_name,
                Some(ValueType::Union(types)) => types.iter().any(|t|
                    matches!(t, ValueType::TypeVariable(n) if n == generic_name)
                ),
                _ => false,
            };
            if is_bt { seen.insert(i); }
        }
    }
    seen.into_iter().collect()
}

impl<'a> Analysis<'a> {
    pub(super) fn prescan_classes_and_aliases(&mut self) {
        // External classes/aliases are visible through the layered `ir.classes` /
        // `ir.aliases` / `ir.alias_string_literals`; only local declarations follow.
        let ext = Arc::clone(&self.ir.ext);
        // Process file-local declarations only
        let mut scan = scan_all_annotations(self.root());
        for class in &mut scan.classes {
            class.apply_enum_call(&ext.returns_enum_paths);
        }
        self.is_meta = scan.has_meta;

        // Pass 1: Register local class names with empty tables (local indices).
        // Build a parallel Vec mapping scan.classes index → TableIndex so that
        // subsequent passes can look up the correct table for each declaration,
        // even when multiple @class declarations share the same name (which causes
        // ir.classes to overwrite with the last one).
        let mut class_table_indices: Vec<TableIndex> = Vec::with_capacity(scan.classes.len());
        for class in &scan.classes {
            let table_idx = self.ir.tables.len();
            // Inherit constructors from external class if the local annotation doesn't declare any.
            // This preserves @constructor registrations from the workspace scan (e.g. __init from
            // @constructor __init on a base class) that would otherwise be lost when the local
            // @class shadows the external one.
            let mut constructors: crate::collections::HashSet<String> = class.constructor_methods.iter().cloned().collect();
            if constructors.is_empty()
                && let Some(&ext_idx) = self.ir.classes.get(&class.name)
            {
                for ctor in &self.ir.table(ext_idx).constructors {
                    constructors.insert(ctor.clone());
                }
            }
            // The `@correlated` groups other declarations of the class gave it
            // apply here too.
            let mut correlated_groups = class.correlated_groups.clone();
            if let Some(&prev_idx) = self.ir.classes.get(&class.name) {
                for group in &self.ir.table(prev_idx).correlated_groups {
                    if !correlated_groups.contains(group) {
                        correlated_groups.push(group.clone());
                    }
                }
            }
            // The doc comment another declaration of the class in this file gave
            // it, when this one has none. One in another file is read where it is
            // shown (`format_class_doc`), not copied: a display refresh replaces
            // the cross-file index under this analysis without redoing it.
            let doc = class.doc.clone().or_else(|| self.ir.classes.get(&class.name)
                .filter(|prev| !prev.is_external())
                .and_then(|&prev| self.ir.table(prev).doc.clone()));
            self.ir.tables.push(TableInfo {
                class_name: Some(class.name.clone()),
                class_type_params: class.type_params.clone(),
                class_type_param_constraints: class.type_param_constraints.clone(),
                map_signature: class.map_signature().map(Box::new),
                accessors: class.accessors.iter().cloned().collect(),
                constructors,
                enum_kind: class.initial_enum_kind(),
                is_key_enum: class.is_key_enum,
                correlated_groups,
                see: class.see.clone(),
                doc,
                secret_when: class.secret_when.clone(),
                ..Default::default()
            });
            let ti = TableIndex(table_idx);
            class_table_indices.push(ti);
            self.ir.classes.insert(class.name.clone(), ti);
            // Track definition range for local classes
            if let Some((start, end)) = class.def_range {
                self.ir.class_def_ranges.insert(class.name.clone(), (start, end));
                // Positional map for disambiguation when multiple @class share the same name
                self.ir.class_table_by_offset.insert(start, ti);
            }
        }

        for (class, &table_idx) in scan.classes.iter().zip(&class_table_indices) {
            if let Some((_, (arg_start, _))) = class.enum_call.as_ref().and_then(|call| call.args.first()) {
                self.ir.pending_enum_classes.insert(*arg_start, table_idx);
            }
        }

        // Register local aliases before populating fields so alias types
        // are available during field type resolution.
        for i in crate::annotations::alias_registration_order(&scan.aliases) {
            let alias = &scan.aliases[i];
            // A file-local alias shadows any imported/stub alias of the same name
            // (unless it extends it, see `AliasDecl::registered_type`).
            // Hide the ext entry's string-enum completion literals up front (the
            // `remove` writes a tombstone into the layered map); only a genuine open
            // string-enum redefinition re-inserts them below. Doing this
            // unconditionally handles every redefinition form (non-string,
            // parameterized, tuple, function).
            let previous_literals = self.ir.alias_string_literals.get(&alias.name).cloned();
            self.ir.alias_string_literals.remove(&alias.name);
            if !alias.type_params.is_empty() {
                // Parameterized alias: store raw template for later instantiation
                self.ir.parameterized_aliases.insert(
                    alias.name.clone(),
                    (alias.type_params.clone(), alias.typ.clone()),
                );
                if alias.type_param_constraints.iter().any(Option::is_some) {
                    let parsed = alias.type_param_constraints.iter().map(|c| {
                        c.as_ref().map(|s| (s.clone(), crate::annotations::parse_type(s)))
                    }).collect();
                    self.ir.parameterized_alias_constraints.insert(
                        alias.name.clone(),
                        parsed,
                    );
                }
            } else if crate::annotations::annotation_is_tuple_form(&alias.typ) {
                // Tuple / tuple-union alias — stored raw for use-site expansion in
                // `@return Name` / `fun(): Name` positions. Not registered in the
                // regular aliases map because tuples don't have a single ValueType.
                self.ir.tuple_form_aliases.insert(alias.name.clone(), alias.typ.clone());
            } else if let Some(vt) = self.resolve_declared_annotation(&alias.typ) {
                if matches!(&vt, ValueType::Function(_)) {
                    self.ir.alias_fun_types.insert(alias.name.clone(), alias.typ.clone());
                }
                let registered = alias.registered_type(
                    vt, self.ir.aliases.get(&alias.name), previous_literals.as_ref());
                if !registered.literals.is_empty() {
                    self.ir.alias_string_literals.insert(alias.name.clone(), registered.literals);
                }
                self.ir.aliases.insert(alias.name.clone(), registered.typ);
            }
            if let Some((start, end)) = alias.def_range {
                self.ir.alias_def_ranges.insert(alias.name.clone(), (start, end));
            }
        }

        // Local aliases whose resolved type is a function, so that @field
        // declarations using function aliases display the alias's `fun(...)`.
        let fun_alias_types: HashMap<&str, &AnnotationType> = scan.aliases.iter()
            .filter(|a| matches!(self.ir.aliases.get(&a.name), Some(ValueType::Function(_))))
            .map(|a| (a.name.as_str(), &a.typ))
            .collect();

        // Pass 2: Populate local class fields
        for (class_i, class) in scan.classes.iter().enumerate() {
            let table_idx = class_table_indices[class_i];
            for (field_name, annotation_type, visibility) in &class.fields {
                // A field the scan typed from its constructor value isn't declared.
                let declared = class.declared_field_names.contains(field_name)
                    || class.typed_ctor_entries.contains(field_name);
                // Handle index signatures: @field [string] Type, @field [number] Type,
                // or @field [K] V where K is a class type param
                if field_name.starts_with('[') && field_name.ends_with(']') {
                    let inner = &field_name[1..field_name.len()-1];
                    let is_string = inner == "string";
                    let is_number = inner == "number";
                    let class_tps = &self.ir.tables[table_idx.val()].class_type_params;
                    let is_type_param = class_tps.iter().any(|tp| tp == inner);
                    if is_string || is_number || is_type_param {
                        let gen_context: Vec<(String, Option<String>)> = self.ir.tables[table_idx.val()].class_type_params.iter()
                            .map(|tp: &String| (tp.clone(), None)).collect();
                        if let Some(vt) = self.with_declared_shapes(declared, |a| a.resolve_annotation_type_mut_gen(annotation_type, &gen_context)) {
                            if is_string {
                                self.ir.tables[table_idx.val()].key_type = Some(ValueType::String(None));
                            } else if is_number {
                                self.ir.tables[table_idx.val()].key_type = Some(ValueType::Number);
                            } else {
                                self.ir.tables[table_idx.val()].key_type = Some(ValueType::TypeVariable(inner.to_string()));
                            }
                            self.ir.tables[table_idx.val()].value_type = Some(vt);
                        }
                        continue;
                    }
                }
                let is_lateinit = matches!(annotation_type, AnnotationType::NonNil(_));
                // The class's type params are type variables in its fields, as in
                // the workspace build (`shared::populate_class_fields`).
                let gen_context: Vec<(String, Option<String>)> = self.ir.tables[table_idx.val()].class_type_params.iter()
                    .map(|tp| (tp.clone(), None)).collect();
                if let Some(vt) = self.with_declared_shapes(declared, |a| a.resolve_annotation_type_mut_gen(annotation_type, &gen_context)) {
                    let annotation_text = match (&vt, annotation_type) {
                        (ValueType::Function(_), AnnotationType::Simple(s)) if s.starts_with("fun(") => Some(s.clone()),
                        (ValueType::Function(_), AnnotationType::Fun(..)) => Some(crate::annotations::format_annotation_type(annotation_type)),
                        // Preserve T! text for lateinit fields so hover shows the name, not expanded class
                        (_, AnnotationType::NonNil(_)) => Some(crate::annotations::format_annotation_type(annotation_type)),
                        _ => None,
                    };
                    // Otherwise a function alias's text is the `fun(...)` it names.
                    let annotation_text = annotation_text.or_else(|| {
                        Self::resolve_fun_text_from_alias(annotation_type, &fun_alias_types, &self.ir.ext.alias_fun_types)
                    });
                    let def_range = class.field_ranges.get(field_name.as_str()).copied();
                    if let Some((start, _)) = def_range
                        && class.declared_field_names.contains(field_name)
                    {
                        self.ir.field_annotation_owner.insert(start, table_idx);
                    }
                    let expr_id = self.ir.push_expr(Expr::Literal(vt.clone()));
                    // Store literal from enriched constructor fields for enum hover display
                    if let Some(val) = class.field_literals.get(field_name) {
                        if val.starts_with('"') || val.starts_with('\'') {
                            self.ir.string_literals.insert(expr_id, val.trim_matches(|c| c == '"' || c == '\'').to_string());
                        } else {
                            self.ir.number_literals.insert(expr_id, val.clone());
                        }
                    }
                    // A placeholder `Any` / bare `table` field that the user did
                    // NOT declare (via `@field`, or a type on the constructor entry
                    // itself) was synthesized from a table-constructor value the
                    // scan could only type coarsely, as was a function entry's bare
                    // `function`; mark it so the merge may upgrade it to the runtime
                    // constructor's real value. An explicit `@field x any` is left
                    // out, preserving the escape hatch.
                    if (matches!(vt, ValueType::Any | ValueType::Table(None))
                        && !class.declared_field_names.contains(field_name)
                        && !class.typed_ctor_entries.contains(field_name))
                        || class.ctor_function_entries.contains(field_name)
                    {
                        self.ir.ctor_placeholder_fields.insert((table_idx, field_name.clone()));
                    }
                    self.ir.tables[table_idx.val()].fields.insert(field_name.clone(), FieldInfo {
                        expr: expr_id,
                        visibility: *visibility,
                        annotation: Some(vt),
                        annotation_text,
                        extra_exprs: Vec::new(),
                        annotation_type_raw: Some(annotation_type.clone()),
                        lateinit: is_lateinit,
                        def_range,
                        flavor_guard: 0,
                        description: class.field_descriptions.get(field_name).cloned(),
                        from_scan: false,
                    });
                } else {
                    let class_tps = &self.ir.tables[table_idx.val()].class_type_params;
                    if !class_tps.is_empty() && crate::pre_globals::annotation_type_references_type_params(annotation_type, class_tps) {
                        let def_range = class.field_ranges.get(field_name.as_str()).copied();
                        if let Some((start, _)) = def_range
                            && class.declared_field_names.contains(field_name)
                        {
                            self.ir.field_annotation_owner.insert(start, table_idx);
                        }
                        let expr_id = self.ir.push_expr(Expr::Literal(ValueType::Nil));
                        self.ir.tables[table_idx.val()].fields.insert(field_name.clone(), FieldInfo {
                            expr: expr_id,
                            visibility: *visibility,
                            annotation: None,
                            annotation_text: None,
                            extra_exprs: Vec::new(),
                            annotation_type_raw: Some(annotation_type.clone()),
                            lateinit: is_lateinit,
                            def_range,
                            flavor_guard: 0,
                            description: class.field_descriptions.get(field_name).cloned(),
                            from_scan: false,
                        });
                    }
                }
            }
        }

        // Mark classes that have explicit @field annotations in the source file.
        // Used by inject-field to distinguish classes with author-declared field
        // contracts from those where fields are inferred from runtime assignments.
        for (class_i, class) in scan.classes.iter().enumerate() {
            if !class.fields.is_empty() {
                let table_idx = class_table_indices[class_i];
                if !table_idx.is_external() {
                    self.ir.tables[table_idx.val()].has_source_fields = true;
                }
            }
        }

        // Each class name's declarations in file order, and the field names they
        // declare with `@field`.
        let mut decls_by_name: HashMap<&str, (Vec<usize>, HashSet<&str>)> = HashMap::default();
        for (i, class) in scan.classes.iter().enumerate() {
            let (decls, declared) = decls_by_name.entry(class.name.as_str()).or_default();
            decls.push(i);
            declared.extend(class.declared_field_names.iter().map(String::as_str));
        }

        // A field typed by a class type parameter (`@field value T`) stays with its
        // declaration: a redeclaration declares no type parameters to bind it. Pass 2
        // stores one without an annotation; the workspace build resolves it to the
        // type variable.
        let binds_type_param = |fi: &FieldInfo, type_params: &[String]| fi.annotation.is_none()
            || fi.annotation_type_raw.as_ref()
                .is_some_and(|raw| crate::pre_globals::annotation_type_references_type_params(raw, type_params));

        // Propagate field annotations to duplicate @class tables.
        // Same-name declarations each get their own table but describe one class:
        // each table takes the `@field`s the others declare, over a constructor
        // entry its own declaration inferred (as a declaration's own `@field` wins
        // over its constructor's entry), so missing-fields and inject-field work
        // correctly. A table with no fields of its own also takes the other
        // annotated fields of the first one that has some.
        for i in 0..class_table_indices.len() {
            let idx = class_table_indices[i];
            if idx.is_external() { continue; }
            let class = &scan.classes[i];
            let decls = &decls_by_name[class.name.as_str()].0;
            if decls.len() < 2 { continue; }
            let mut taken: HashSet<&str> = HashSet::default();
            for &j in decls.iter().filter(|&&j| j != i) {
                let sibling_idx = class_table_indices[j];
                for name in &scan.classes[j].declared_field_names {
                    if class.declared_field_names.contains(name) || taken.contains(name.as_str()) { continue; }
                    let sibling = self.ir.table(sibling_idx);
                    let Some(fi) = sibling.fields.get(name)
                        .filter(|fi| !binds_type_param(fi, &sibling.class_type_params))
                        .cloned() else { continue };
                    taken.insert(name.as_str());
                    self.ir.tables[idx.val()].fields.insert(name.clone(), fi);
                    self.ir.ctor_placeholder_fields.remove(&(idx, name.clone()));
                }
            }
            if self.ir.tables[idx.val()].has_source_fields { continue; }
            // Find the canonical table (first one with source fields) for this class name
            let canonical = decls.iter().copied()
                .find(|&j| j != i && self.ir.tables[class_table_indices[j].val()].has_source_fields);
            if let Some(j) = canonical {
                let canonical_idx = class_table_indices[j];
                let annotated_fields: Vec<(String, FieldInfo)> = self.ir.tables[canonical_idx.val()].fields.iter()
                    .filter(|(_, fi)| fi.annotation.is_some())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                for (fname, fi) in annotated_fields {
                    self.ir.tables[idx.val()].fields.entry(fname).or_insert(fi);
                }
                self.ir.tables[idx.val()].has_source_fields = true;
                // Also inherit constructors and parent classes
                let ctors: HashSet<String> = self.ir.tables[canonical_idx.val()].constructors.clone();
                self.ir.tables[idx.val()].constructors.extend(ctors);
                let parents: Vec<TableIndex> = self.ir.tables[canonical_idx.val()].parent_classes.clone();
                for &p in &parents {
                    if !self.ir.tables[idx.val()].parent_classes.contains(&p) {
                        self.ir.tables[idx.val()].parent_classes.push(p);
                    }
                }
            }
        }

        // Build call_func from @overload on local @class declarations
        for (class_i, class) in scan.classes.iter().enumerate() {
            if class.overloads.is_empty() { continue; }
            let table_idx = class_table_indices[class_i];
            if table_idx.is_external() { continue; }
            let overload = &class.overloads[0];
            let mut generics: Vec<(String, Option<String>)> = class.generics.clone();
            for tp in &class.type_params {
                if !generics.iter().any(|(n, _)| n == tp) {
                    generics.push((tp.clone(), None));
                }
            }
            let func_vt = self.materialize_fun_type(
                &overload.params, &overload.returns, overload.is_vararg, &generics,
            );
            if let ValueType::Function(Some(func_idx)) = func_vt {
                let resolved_generics: Vec<(String, Option<ValueType>)> = generics.iter()
                    .map(|(name, _)| (name.clone(), None))
                    .collect();
                self.ir.functions[func_idx.val()].generics = resolved_generics;
                self.ir.functions[func_idx.val()].generic_constraints_raw = generics.clone();
                let generic_names: Vec<String> = generics.iter().map(|(n, _)| n.clone()).collect();
                for (i, ret_ann) in overload.returns.iter().enumerate() {
                    if let Some(proj @ crate::types::ProjectionKind::Return(..)) =
                        crate::annotations::match_projection(ret_ann, &generic_names)
                    {
                        self.ir.functions[func_idx.val()].return_projections.insert(i, proj);
                    }
                }
                self.ir.tables[table_idx.val()].call_func = Some(func_idx);
            }
        }

        // Import fields and parents from external classes for @class overlays.
        // When a local @class re-declares a name that exists externally (e.g. from
        // @built-name), merge in the external fields not overridden by local @field,
        // and import parent_classes (e.g. BaseState from @return built : BaseState).
        //
        // Exception: when a local @class reuses a built-in STUB class name AND
        // declares its own explicit `@field` contract, it is a fresh record type
        // that happens to collide with a built-in — do not import the stub's
        // fields, so its constructors are checked against the local shape only
        // (avoids false `missing-fields`). A stub-name reuse with NO explicit
        // `@field`s is instead an *augmentation* (e.g. `@class ScrollBoxListMixin :
        // CallbackRegistryMixin` whose `.Event` enum is synthesized onto the stub
        // overlay, or a namespace table whose members are inferred from its
        // constructor) and must still import the external fields.
        for (class_i, class) in scan.classes.iter().enumerate() {
            let local_idx = class_table_indices[class_i];
            if local_idx.is_external() { continue; }
            if ext.stub_class_names.contains(&class.name)
                && !class.declared_field_names.is_empty()
            {
                continue;
            }
            if let Some(&ext_idx) = ext.classes.get(&class.name) {
                let ext_fields: Vec<(String, FieldInfo)> = self.ir.table(ext_idx).fields.iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let local_has_field_contract = self.ir.tables[local_idx.val()].has_source_fields;
                // Two complementary filters control which external fields are imported:
                //
                // Filter 1 (unconditional): Skips unannotated table-typed fields —
                // speculative table placeholders from workspace scanning. These would
                // suppress inject-field checks if imported. Applies to all classes,
                // but for a placeholder standing only for other files' calls, which
                // the call-field harvest types here.
                //
                // Filter 2 (conditional on @field contract): When the local class has
                // explicit @field annotations, skips fields marked `from_scan` —
                // bare-inferred self-field assignments and typed/bare self-field
                // merging discoveries — preserving inject-field diagnostics for
                // undeclared fields. Authored fields (annotations, function
                // definitions) are always imported.
                for (fname, fi) in ext_fields {
                    if fi.annotation.is_none()
                        && fi.annotation_type_raw.is_none()
                        && matches!(self.ir.expr(fi.expr), Expr::Literal(ValueType::Table(..)))
                        && !self.ir.placeholder_calls_only_in_other_files(&fi)
                    {
                        continue;
                    }
                    if local_has_field_contract && fi.from_scan {
                        continue;
                    }
                    if let std::collections::hash_map::Entry::Vacant(e) = self.ir.tables[local_idx.val()].fields.entry(fname) {
                        e.insert(fi);
                    }
                }
                // Import parent_classes from the external class, with the type args they
                // are inherited with
                for (parent_idx, bindings) in self.ir.table(ext_idx).parent_type_bindings.clone() {
                    let table = &mut self.ir.tables[local_idx.val()];
                    if !table.parent_type_bindings.iter().any(|(p, _)| *p == parent_idx) {
                        table.parent_type_bindings.push((parent_idx, bindings));
                    }
                }
                let ext_parents = self.ir.table(ext_idx).parent_classes.clone();
                for parent_idx in ext_parents {
                    if !self.ir.tables[local_idx.val()].parent_classes.contains(&parent_idx) {
                        self.ir.tables[local_idx.val()].parent_classes.push(parent_idx);
                    }
                }
            }
        }

        // Likewise a `@field` another file declares for a constructor entry's
        // field types it (see the same-file sharing above). The workspace class
        // keeps the entry another declaration registered when the `@field` didn't
        // resolve (a class type parameter it lost), so a declared `any` or bare
        // `table` is taken for that placeholder and left to this file's entry.
        for (class_i, class) in scan.classes.iter().enumerate() {
            let local_idx = class_table_indices[class_i];
            if local_idx.is_external() { continue; }
            let Some(&ext_idx) = ext.classes.get(&class.name) else { continue };
            let Some(ext_declared) = ext.declared_class_fields.get(&class.name) else { continue };
            let declared_in_file = &decls_by_name[class.name.as_str()].1;
            for (field_name, _, _) in &class.fields {
                if declared_in_file.contains(field_name.as_str()) || !ext_declared.contains(field_name) { continue; }
                let ext_table = self.ir.table(ext_idx);
                let Some(fi) = ext_table.fields.get(field_name)
                    .filter(|fi| !binds_type_param(fi, &ext_table.class_type_params)
                        && !matches!(fi.annotation, Some(ValueType::Any | ValueType::Table(None))))
                    .cloned() else { continue };
                self.ir.tables[local_idx.val()].fields.insert(field_name.clone(), fi);
                self.ir.ctor_placeholder_fields.remove(&(local_idx, field_name.clone()));
            }
        }

        // Resolve direct `table<K,V>` parents before the fixpoint loop so
        // transitive inheritance can propagate key_type/value_type to children.
        for (class_i, class) in scan.classes.iter().enumerate() {
            let child_idx = class_table_indices[class_i];
            if child_idx.is_external() { continue; }
            let generics: Vec<(String, Option<String>)> = class.type_params.iter()
                .map(|tp| (tp.clone(), None)).collect();
            for parent_name in &class.parents {
                if let Some((key_type, value_type)) = self.resolve_parent_map_types(parent_name, &generics) {
                    self.ir.tables[child_idx.val()].key_type = Some(key_type);
                    self.ir.tables[child_idx.val()].value_type = Some(value_type);
                }
            }
        }

        // Pass 3: Resolve inheritance (transitive via fixpoint loop).
        // Parent may be external (>= EXT_BASE, already fully resolved) or local.
        loop {
            let mut changed = false;
            for (class_i, class) in scan.classes.iter().enumerate() {
                if class.parents.is_empty() { continue; }
                let child_idx = class_table_indices[class_i];
                for parent_name in &class.parents {
                    let Some((lookup, _)) = crate::annotations::parent_link_with_bindings(parent_name) else { continue };
                    if let Some(&parent_idx) = self.ir.classes.get(lookup.as_str()) {
                        let parent_fields: Vec<(String, FieldInfo)> =
                            self.ir.table(parent_idx).fields.iter()
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect();
                        for (fname, field_info) in parent_fields {
                            if let std::collections::hash_map::Entry::Vacant(e) = self.ir.tables[child_idx.val()].fields.entry(fname) {
                                e.insert(field_info);
                                changed = true;
                            }
                        }
                        let parent_accessors: Vec<(String, crate::annotations::Visibility)> =
                            self.ir.table(parent_idx).accessors.iter()
                                .map(|(k, v)| (k.clone(), *v))
                                .collect();
                        for (aname, vis) in parent_accessors {
                            if !child_idx.is_external()
                                && let std::collections::hash_map::Entry::Vacant(e) = self.ir.tables[child_idx.val()].accessors.entry(aname) {
                                    e.insert(vis);
                                    changed = true;
                                }
                        }
                        if !child_idx.is_external() {
                            let parent_constructors: Vec<String> =
                                self.ir.table(parent_idx).constructors.iter().cloned().collect();
                            for cname in parent_constructors {
                                if self.ir.tables[child_idx.val()].constructors.insert(cname) {
                                    changed = true;
                                }
                            }
                        }
                        // Inherit @correlated groups from parent
                        if !child_idx.is_external() {
                            let parent_groups: Vec<Vec<String>> =
                                self.ir.table(parent_idx).correlated_groups.clone();
                            for group in parent_groups {
                                if !self.ir.tables[child_idx.val()].correlated_groups.contains(&group) {
                                    self.ir.tables[child_idx.val()].correlated_groups.push(group);
                                    changed = true;
                                }
                            }
                        }
                        // Inherit key_type/value_type from parent class
                        if !child_idx.is_external() {
                            let parent_kv = (
                                self.ir.table(parent_idx).key_type.clone(),
                                self.ir.table(parent_idx).value_type.clone(),
                            );
                            if let (Some(kt), Some(vt)) = parent_kv {
                                let child = &mut self.ir.tables[child_idx.val()];
                                if child.key_type.is_none() {
                                    child.key_type = Some(kt);
                                    child.value_type = Some(vt);
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }
            if !changed { break; }
        }

        // Merge annotation parents into local class tables, preserving any
        // parents already imported from external data (e.g. defclass constraint
        // parents like Class<P>).
        for (class_i, class) in scan.classes.iter().enumerate() {
            if class.parents.is_empty() { continue; }
            let child_idx = class_table_indices[class_i];
            if child_idx.is_external() { continue; }
            let parent_indices: Vec<TableIndex> = class.parents.iter()
                .filter_map(|p| crate::annotations::parent_link_with_bindings(p))
                .filter_map(|(p, _)| self.ir.classes.get(p.as_str()).copied())
                .collect();
            // Record direct-parent type-arg bindings for ANY parameterized parent
            // (including renamed/non-identity ones like `Child<TCur,TShared> :
            // Parent<TCur>`), resolving each arg with the child's params as type
            // variables. This is independent of `parent_classes` linkage — method
            // resolution still relies on `parent_classes`/flattened fields (which
            // may come from defclass), while `parent_type_bindings` only drives
            // ancestor type-param translation at call resolution.
            let bindings = crate::annotations::collect_parent_type_bindings(
                &class.parents, &class.type_params, &self.ir.classes,
                |a, g| self.resolve_annotation_type_gen(a, g),
            );
            let table = &mut self.ir.tables[child_idx.val()];
            for parent_idx in parent_indices {
                if !table.parent_classes.contains(&parent_idx) {
                    table.parent_classes.push(parent_idx);
                }
            }
            for (parent_idx, b) in bindings {
                if !table.parent_type_bindings.iter().any(|(p, _)| *p == parent_idx) {
                    table.parent_type_bindings.push((parent_idx, b));
                }
            }
        }

    }


    /// Same-name `@class` declarations in one file each get their own table (see
    /// `class_table_by_offset`), but they describe one class, so a field written
    /// through any of them belongs to all — otherwise the name resolves to a table
    /// missing the fields written through the other declarations. A table holding
    /// the workspace's `any` for a field, which its writes refine, takes the writes
    /// made through the others too. Runs after `build_ir` has recorded the writes;
    /// annotated `@field`s are shared in `prescan_classes_and_aliases`.
    pub(super) fn share_duplicate_class_fields(&mut self) {
        let mut by_name: HashMap<String, Vec<TableIndex>> = HashMap::default();
        for &idx in self.ir.class_table_by_offset.values() {
            if let Some(name) = self.ir.table(idx).class_name.clone()
                && !idx.is_external()
            {
                by_name.entry(name).or_default().push(idx);
            }
        }
        for mut tables in by_name.into_values() {
            if tables.len() < 2 { continue; }
            tables.sort_unstable_by_key(|t| t.val());
            let mut written: Vec<(String, FieldInfo)> = Vec::new();
            let mut writes: Vec<(String, Vec<ExprId>)> = Vec::new();
            for &t in &tables {
                let mut fields: Vec<(&String, &FieldInfo)> = self.ir.tables[t.val()].fields.iter().collect();
                fields.sort_unstable_by_key(|(name, _)| *name);
                for (name, fi) in fields {
                    if fi.annotation.is_none() && !written.iter().any(|(n, _)| n == name) {
                        written.push((name.clone(), fi.clone()));
                    }
                    let exprs = match writes.iter_mut().position(|(n, _)| n == name) {
                        Some(i) => &mut writes[i].1,
                        None => {
                            writes.push((name.clone(), Vec::new()));
                            &mut writes.last_mut().expect("just pushed").1
                        }
                    };
                    for e in std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()) {
                        if !e.is_external() && !exprs.contains(&e) {
                            exprs.push(e);
                        }
                    }
                }
            }
            for &t in &tables {
                for (name, fi) in &written {
                    self.ir.tables[t.val()].fields.entry(name.clone()).or_insert_with(|| fi.clone());
                }
                for (name, exprs) in &writes {
                    let Some(fi) = self.ir.tables[t.val()].fields.get_mut(name)
                        .filter(|fi| fi.expr.is_external() && matches!(fi.annotation, Some(ValueType::Any)))
                    else { continue };
                    for &e in exprs {
                        if fi.expr != e && !fi.extra_exprs.contains(&e) {
                            fi.extra_exprs.push(e);
                        }
                    }
                }
            }
        }
    }

    /// A field the workspace scan typed no more than "a table" (`self.items =
    /// {}`, `ns.list = {}`; `Ir::is_shapeless_scan_table`) or registered with no
    /// type (`field_is_coarse_placeholder`: written in a function) is typed by
    /// this file's own writes instead when it writes a table it builds there
    /// (`Ir::writes_built_table`), as with no scan, so what the file builds in
    /// it (`tinsert(self.items, v)`) reads back. A placeholder standing for calls
    /// this file makes (`Ir::other_files_placeholder_calls`) becomes a placeholder
    /// `any` annotation, which reads take from the field's writes when they resolve,
    /// beside the type other files' calls of it resolve to (harvested), standing in
    /// for those. Runs after `build_ir` has recorded the writes.
    pub(super) fn type_scanned_fields_by_own_writes(&mut self) {
        for t in 0..self.ir.tables.len() {
            let scanned = |fi: &FieldInfo| fi.from_scan && fi.annotation_text.is_none() && fi.expr.is_external();
            let mut own_calls: Vec<(String, Vec<crate::analysis::deferred::DeferredCallField>)> = self.ir.tables[t].fields.iter()
                .filter(|(_, fi)| {
                    scanned(fi)
                        && fi.annotation.is_none()
                        && fi.extra_exprs.iter().any(|e| !e.is_external())
                        && crate::analysis::deferred::field_is_coarse_placeholder(fi, &self.ir.ext)
                })
                .filter_map(|(name, fi)| Some((name.clone(), self.ir.other_files_placeholder_calls(fi)?)))
                .collect();
            own_calls.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            for (name, others) in own_calls {
                let stand_in = if others.is_empty() {
                    None
                } else {
                    self.ir.deferred_dep_files.extend(others.iter().map(|call| call.path.clone()));
                    let ext = Arc::clone(&self.ir.ext);
                    let Some(ty) = crate::analysis::deferred::resolve_deferred_calls_type(&ext, &others) else { continue };
                    Some(self.ir.push_expr(Expr::Literal(ty)))
                };
                if let Some(fi) = self.ir.tables[t].fields.get_mut(&name) {
                    if let Some(expr) = stand_in {
                        fi.expr = expr;
                    }
                    fi.annotation = Some(ValueType::Any);
                }
            }
            let taken: Vec<String> = self.ir.tables[t].fields.iter()
                .filter(|(name, fi)| {
                    scanned(fi)
                        && (crate::analysis::deferred::field_is_coarse_placeholder(fi, &self.ir.ext)
                            || fi.annotation.as_ref().is_some_and(|a| self.ir.is_shapeless_scan_table(a)))
                        && fi.extra_exprs.iter().any(|&w| self.ir.writes_built_table(w, TableIndex(t), name))
                })
                .map(|(name, _)| name.clone())
                .collect();
            for name in taken {
                // Navigation keeps the scanned field's definition.
                let Some(fi) = self.ir.tables[t].fields.get_mut(&name) else { continue };
                let mut writes = std::mem::take(&mut fi.extra_exprs).into_iter();
                let Some(first) = writes.next() else { continue };
                self.ir.scan_field_takeovers.entry(fi.expr).or_insert_with(|| (TableIndex(t), name.clone()));
                fi.expr = first;
                fi.extra_exprs = writes.collect();
                fi.annotation = None;
                fi.annotation_type_raw = None;
                fi.from_scan = false;
                let writes: Vec<ExprId> = std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()).collect();
                self.ir.mark_unknown_element_tables(writes);
            }
        }
    }

    /// Marks the `[k] = v` maps this file writes to a field other files read through
    /// the table-field harvest (`deferred_table_fields`) — of a global table it
    /// defines, or its overlay of an external table's — as written over the scan's
    /// type (`Ir::mark_unknown_element_tables`): one whose entries differ reads
    /// `table` here, as the harvest leaves it there (`Ir::writes_mixed_map`).
    pub(super) fn mark_harvested_field_maps(&mut self) {
        let ext = Arc::clone(&self.ir.ext);
        if ext.deferred_table_fields.is_empty() {
            return;
        }
        let ext_table_of = |fi: &FieldInfo| match &fi.annotation {
            Some(ValueType::Table(Some(idx))) => Some(*idx),
            _ => match ext.try_expr(fi.expr)? {
                Expr::Literal(ValueType::Table(Some(idx))) => Some(*idx),
                _ => None,
            },
        }.filter(|idx| idx.is_external());
        let mut owners: Vec<(TableIndex, TableIndex, usize)> = Vec::new();
        for (id, sym_idx) in self.ir.scope0_local_symbols() {
            let Some(&ext_sym) = ext.scope0_symbols.get(id) else { continue };
            let Some(&ValueType::Table(Some(ext_idx))) = ext.sym(ext_sym).versions.last().and_then(|v| v.resolved_type.as_ref()) else { continue };
            let sym = self.ir.sym(sym_idx);
            if sym.versions.first().is_none_or(|v| super::queries::local_declaration_site(self.tree, v.def_node.start)) {
                continue;
            }
            owners.extend(sym.versions.iter()
                .filter_map(|v| self.ir.find_table_index(v.type_source?))
                .filter(|idx| !idx.is_external())
                .map(|idx| (idx, ext_idx, 0)));
        }
        let mut fields: Vec<(&FieldInfo, &FieldInfo)> = Vec::new();
        let mut visited: HashSet<TableIndex> = HashSet::default();
        while let Some((local_idx, ext_idx, depth)) = owners.pop() {
            let Some(ext_table) = ext.try_table(ext_idx).filter(|_| visited.insert(local_idx)) else { continue };
            for (name, fi) in &self.ir.table(local_idx).fields {
                let Some(ext_fi) = ext_table.fields.get(name) else { continue };
                fields.push((fi, ext_fi));
                if depth < crate::analysis::deferred::GLOBAL_TABLE_MAX_DEPTH
                    && let Some(ext_sub) = ext_table_of(ext_fi)
                    && let Some(sub) = self.ir.find_table_index(fi.expr).filter(|idx| !idx.is_external())
                {
                    owners.push((sub, ext_sub, depth + 1));
                }
            }
        }
        for (&ext_idx, overlay) in &self.ir.overlay_fields {
            let Some(ext_table) = ext.try_table(ext_idx) else { continue };
            fields.extend(overlay.iter().filter_map(|(name, fi)| Some((fi, ext_table.fields.get(name)?))));
        }
        let maps: Vec<ExprId> = fields.into_iter()
            .filter(|(fi, ext_fi)| fi.annotation.is_none() && ext.deferred_table_fields.contains_key(&ext_fi.expr))
            .flat_map(|(fi, _)| std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()))
            .filter(|&write| self.ir.find_table_index(write)
                .is_some_and(|idx| !idx.is_external() && self.ir.table(idx).constructor_bracket_count > 0))
            .collect();
        self.ir.mark_unknown_element_tables(maps);
    }

    /// Pre-scan for `local X = defclassFunc("ClassName")` patterns.
    /// When a call to a `@defclass` function is found with a string literal argument,
    /// auto-create the class table before Phase 1 so methods can be defined on it.
    pub(super) fn prescan_defclass_calls(&mut self) {
        use crate::ast::*;
        use crate::annotations::extract_annotations;
        let ext = std::sync::Arc::clone(&self.ir.ext);

        // Pass 0: Find local function definitions with @defclass annotations
        let mut local_defclass_funcs: HashMap<String, DefclassFuncInfo> = HashMap::default();
        {
            let Some(block) = Block::cast(self.root()) else { return };
            for stmt in block.statements() {
                let Statement::FunctionDefinition(func) = &stmt else { continue };
                if !func.is_local() { continue; }
                let Some(func_name) = func.name() else { continue };
                let annotations = extract_annotations(func.syntax());
                let Some(defclass_name) = annotations.defclass else { continue };
                // Find constraint from generics (handle parameterized: "BaseClass<P>" → "BaseClass")
                let constraint_entry = annotations.generics.iter()
                    .find(|(n, _)| *n == defclass_name);
                let constraint_raw = constraint_entry
                    .and_then(|(_, c)| c.clone());
                let constraint_table = constraint_raw.as_ref()
                    .and_then(|c| {
                        let base = c.split('<').next().unwrap_or(c);
                        self.ir.classes.get(base)
                    })
                    .copied();
                // Find which param index holds the parent class generic
                let parent_param_idx = annotations.defclass_parent.as_ref().and_then(|parent_name| {
                    annotations.params.iter()
                        .filter(|p| p.name != "...")
                        .position(|p| match &p.typ {
                            crate::annotations::AnnotationType::Simple(name) => name == parent_name,
                            crate::annotations::AnnotationType::Backtick(inner) => matches!(inner.as_ref(), crate::annotations::AnnotationType::Simple(name) if name == parent_name),
                            _ => false,
                        })
                });
                let parent_generic_name = annotations.defclass_parent.clone();
                let param_annotations: Vec<crate::annotations::AnnotationType> = annotations.params.iter()
                    .filter(|p| p.name != "...")
                    .map(|p| p.typ.clone())
                    .collect();
                // Collect positions where the backtick class-name string may appear.
                // For local functions, annotations.params never includes self, so
                // index i in param_annotations equals call-arg index i directly.
                let backtick_param_positions: Vec<usize> = param_annotations.iter().enumerate()
                    .filter_map(|(i, ann)| {
                        if crate::annotations::annotation_contains_backtick(ann) { Some(i) } else { None }
                    })
                    .collect();
                local_defclass_funcs.insert(func_name, DefclassFuncInfo {
                    generic_name: defclass_name, constraint_table, parent_param_idx,
                    constraint_raw, parent_generic_name,
                    param_annotations: Some(param_annotations),
                    backtick_param_positions,
                });
            }
        }
        let Some(block) = Block::cast(self.root()) else { return };
        for stmt in block.statements() {
            // Match: local X = func("ClassName"), ADDON.X = func("ClassName"):method(),
            // or bare func("ClassName") statement.
            let (var_name, call) = match &stmt {
                Statement::LocalAssign(la) => {
                    let Some(name_list) = la.name_list() else { continue };
                    let Some(expr_list) = la.expression_list() else { continue };
                    let names = name_list.names();
                    let exprs = expr_list.expressions();
                    if names.len() != 1 || exprs.len() != 1 { continue; }
                    let Expression::FunctionCall(c) = &exprs[0] else { continue };
                    (Some(names[0].clone()), *c)
                }
                Statement::Assign(a) => {
                    let Some(expr_list) = a.expression_list() else { continue };
                    let exprs = expr_list.expressions();
                    if exprs.len() != 1 { continue; }
                    let Expression::FunctionCall(c) = &exprs[0] else { continue };
                    (Self::single_global_target(a), *c)
                }
                // Bare function-call statement: `addon:NewAddon("Name")` — no LHS variable.
                // @defclass still fires; the class is registered but not bound to a local.
                Statement::FunctionCall(fc) => (None, *fc),
                _ => continue,
            };

            // Walk through method chains to find the innermost defclass call
            let (call, chained) = Self::find_defclass_call_in_chain(&call);
            let Some(ident) = call.identifier() else { continue };
            let func_names = ident.names();
            if func_names.is_empty() { continue; }

            // Collect the call arguments; class-name extraction is deferred until after
            // we know the backtick positions from the function's annotation and overloads.
            let Some(arg_list) = call.arguments() else { continue };
            let call_args = arg_list.expressions();

            // Resolve the function to get constraint_table, parent_param_idx, and constraint_raw
            // (needed for both existing and new classes)
            let is_method_call = call.syntax().kind() == crate::syntax::syntax_kind::SyntaxKind::MethodCall;
            let dc_info = if func_names.len() == 1 {
                if let Some(info) = local_defclass_funcs.get(&func_names[0]) {
                    DefclassFuncInfo {
                        generic_name: info.generic_name.clone(),
                        constraint_table: info.constraint_table,
                        parent_param_idx: info.parent_param_idx,
                        constraint_raw: info.constraint_raw.clone(),
                        parent_generic_name: info.parent_generic_name.clone(),
                        param_annotations: info.param_annotations.clone(),
                        backtick_param_positions: info.backtick_param_positions.clone(),
                    }
                } else {
                    let func_sym_id = SymbolIdentifier::Name(func_names[0].clone());
                    let func_idx = if let Some(&sym_idx) = ext.scope0_symbols.get(&func_sym_id) {
                        match &ext.sym(sym_idx).versions.last() {
                            Some(ver) => match &ver.resolved_type {
                                Some(ValueType::Function(Some(idx))) => Some(*idx),
                                Some(ValueType::Table(Some(table_idx))) => {
                                    self.ir.table(*table_idx).call_func
                                }
                                _ => None,
                            },
                            None => None,
                        }
                    } else { None };
                    let Some(func_idx) = func_idx else { continue };
                    let func = self.ir.func(func_idx);
                    let Some(ref dc_name) = func.defclass else { continue };
                    let ct = func.generics.iter()
                        .find(|(n, _)| n == dc_name)
                        .and_then(|(_, c)| match c {
                            Some(ValueType::Table(Some(idx))) => Some(*idx),
                            _ => None,
                        });
                    let cr = func.generic_constraints_raw.iter()
                        .find(|(n, _)| n == dc_name)
                        .and_then(|(_, c)| c.clone());
                    let ppi = func.defclass_parent.as_ref().and_then(|parent_name| {
                        func.param_annotations.iter().position(|ann| {
                            match ann {
                                crate::annotations::AnnotationType::Simple(name) => name == parent_name,
                                crate::annotations::AnnotationType::Backtick(inner) => matches!(inner.as_ref(), crate::annotations::AnnotationType::Simple(name) if name == parent_name),
                                _ => false,
                            }
                        })
                    });
                    let backtick_param_positions =
                        collect_defclass_backtick_positions(func, is_method_call, dc_name, true);
                    DefclassFuncInfo {
                        generic_name: dc_name.clone(),
                        constraint_table: ct,
                        parent_param_idx: ppi,
                        constraint_raw: cr,
                        parent_generic_name: func.defclass_parent.clone(),
                        param_annotations: Some(func.param_annotations.clone()),
                        backtick_param_positions,
                    }
                }
            } else {
                continue; // For dotted paths, handled in the second loop below
            };

            // Extract the class name from whichever call-argument position carries
            // the backtick class-name string (primary or overload position).
            let class_name = dc_info.backtick_param_positions.iter().find_map(|&pos| {
                if let Some(Expression::Literal(lit)) = call_args.get(pos) {
                    lit.get_string()
                        .map(|s| s.trim_matches(|c: char| c == '"' || c == '\'').to_string())
                } else {
                    None
                }
            });
            let Some(class_name) = class_name else { continue };

            // Resolve specific parent from the call argument (if @defclass T : P)
            let specific_parent = dc_info.parent_param_idx.and_then(|idx| {
                call_args.get(idx).and_then(|arg| self.resolve_defclass_parent_arg(arg))
            });

            // If class already exists (from external data), create a local copy so
            // field injections (e.g. in __init) accumulate on a mutable local table.
            if let Some(&ext_table_idx) = self.ir.classes.get(&class_name) {
                let mut ext_table = self.ir.table(ext_table_idx).clone();
                // Remove placeholder fields (unresolved FunctionCall results registered as
                // Table(None)) so they don't block per-file builder chain resolution,
                // unless they stand for other files' calls only.
                ext_table.fields.retain(|_, fi| {
                    !(fi.annotation.is_none()
                      && fi.annotation_type_raw.is_none()
                      && matches!(self.ir.expr(fi.expr), Expr::Literal(ValueType::Table(None)))
                      && !self.ir.placeholder_calls_only_in_other_files(fi))
                });
                let local_idx = TableIndex(self.ir.tables.len());
                self.ir.tables.push(ext_table);
                self.ir.tables[local_idx.val()].class_name = Some(class_name.clone());
                // Inherit from specific parent and narrow constraint-typed fields
                if let Some(parent_idx) = specific_parent {
                    if !self.ir.tables[local_idx.val()].parent_classes.contains(&parent_idx) {
                        self.ir.tables[local_idx.val()].parent_classes.push(parent_idx);
                    }
                    for (k, v) in &self.ir.table(parent_idx).fields.clone() {
                        self.ir.tables[local_idx.val()].fields.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                    for (k, v) in &self.ir.table(parent_idx).accessors.clone() {
                        self.ir.tables[local_idx.val()].accessors.entry(k.clone()).or_insert(*v);
                    }
                    if let Some(ct) = dc_info.constraint_table {
                        let mut func_generic_subs = HashMap::default();
                        if let Some(ref pgn) = dc_info.parent_generic_name {
                            func_generic_subs.insert(pgn.clone(), parent_idx);
                        }
                        self.substitute_class_type_params(local_idx, dc_info.constraint_raw.as_deref(), ct, &func_generic_subs);
                    }
                }
                // Absorb fields from table literal argument
                let literal_field_entries = Self::extract_defclass_table_literal_field_names(&dc_info.generic_name, dc_info.param_annotations.as_deref(), &call_args);
                let index_sig_type = dc_info.constraint_table.and_then(|idx| self.ir.table(idx).value_type.clone());
                let default_type = index_sig_type.as_ref().cloned().unwrap_or(ValueType::Any);
                for entry in &literal_field_entries {
                    if self.ir.tables[local_idx.val()].fields.contains_key(&entry.name) { continue; }
                    if !entry.children.is_empty() {
                        let sub_table_idx = Self::create_nested_placeholder_table(&entry.children, &mut self.ir, index_sig_type.as_ref(), self.implicit_protected_prefix);
                        let sub_type = ValueType::Table(Some(sub_table_idx));
                        let expr_id = self.ir.push_expr(Expr::Literal(sub_type.clone()));
                        self.ir.tables[local_idx.val()].fields.insert(entry.name.clone(), FieldInfo {
                            expr: expr_id,
                            extra_exprs: Vec::new(),
                            visibility: crate::annotations::default_visibility_for_name(&entry.name, self.implicit_protected_prefix),
                            annotation: Some(sub_type),
                            annotation_text: None,
                            annotation_type_raw: None,
                            lateinit: false,
                            def_range: None,
                            flavor_guard: 0,
                            description: None,
                            from_scan: false,
                        });
                    } else {
                        let expr_id = self.ir.push_expr(Expr::Literal(default_type.clone()));
                        let annotation = if index_sig_type.is_some() { Some(default_type.clone()) } else { None };
                        self.ir.tables[local_idx.val()].fields.insert(entry.name.clone(), FieldInfo {
                            expr: expr_id,
                            extra_exprs: Vec::new(),
                            visibility: crate::annotations::default_visibility_for_name(&entry.name, self.implicit_protected_prefix),
                            annotation,
                            annotation_text: None,
                            annotation_type_raw: None,
                            lateinit: false,
                            def_range: None,
                            flavor_guard: 0,
                            description: None,
                            from_scan: false,
                        });
                    }
                }
                self.ir.classes.insert(class_name, local_idx);
                if !chained
                    && let Some(ref vn) = var_name {
                        self.defclass_vars.insert(vn.clone(), local_idx);
                    }
                continue;
            }

            // Inherit fields and accessors from constraint parent
            let mut fields = HashMap::default();
            let mut accessors = HashMap::default();
            let mut parent_classes = Vec::new();
            if let Some(parent_idx) = dc_info.constraint_table {
                parent_classes.push(parent_idx);
                for (k, v) in &self.ir.table(parent_idx).fields {
                    fields.entry(k.clone()).or_insert_with(|| v.clone());
                }
                for (k, v) in &self.ir.table(parent_idx).accessors {
                    accessors.entry(k.clone()).or_insert(*v);
                }
            }
            // Inherit from specific parent (overrides constraint parent fields)
            if let Some(parent_idx) = specific_parent {
                if !parent_classes.contains(&parent_idx) {
                    parent_classes.push(parent_idx);
                }
                for (k, v) in &self.ir.table(parent_idx).fields {
                    fields.insert(k.clone(), v.clone());
                }
                for (k, v) in &self.ir.table(parent_idx).accessors {
                    accessors.insert(k.clone(), *v);
                }
            }

            // Absorb fields from table literal argument matching the defclass generic param
            let literal_field_names = Self::extract_defclass_table_literal_field_names(&dc_info.generic_name, dc_info.param_annotations.as_deref(), &call_args);
            let index_sig_type = dc_info.constraint_table.and_then(|idx| self.ir.table(idx).value_type.clone());
            Self::insert_placeholder_fields(&literal_field_names, &mut fields, &mut self.ir, index_sig_type.as_ref(), self.implicit_protected_prefix);

            let table_idx = TableIndex(self.ir.tables.len());
            self.ir.tables.push(TableInfo {
                fields, class_name: Some(class_name.clone()),
                parent_classes, accessors, ..Default::default()
            });
            // Substitute class type params using the specific parent
            if let Some(parent_idx) = specific_parent
                && let Some(ct) = dc_info.constraint_table {
                    let mut func_generic_subs = HashMap::default();
                    if let Some(ref pgn) = dc_info.parent_generic_name {
                        func_generic_subs.insert(pgn.clone(), parent_idx);
                    }
                    self.substitute_class_type_params(table_idx, dc_info.constraint_raw.as_deref(), ct, &func_generic_subs);
                }
            self.ir.classes.insert(class_name, table_idx);
            if !chained
                && let Some(ref vn) = var_name {
                    self.defclass_vars.insert(vn.clone(), table_idx);
                }
        }

        let Some(block) = Block::cast(self.root()) else { return };

        // Map local variables whose outermost call has a string arg matching a known class.
        // Enables the dotted-path loop below to resolve roots through local aliases.
        let mut local_class_vars: HashMap<String, TableIndex> = HashMap::default();
        for stmt in block.statements() {
            let Statement::LocalAssign(la) = &stmt else { continue };
            let Some(name_list) = la.name_list() else { continue };
            let Some(expr_list) = la.expression_list() else { continue };
            let var_names = name_list.names();
            let var_exprs = expr_list.expressions();
            if var_names.len() != 1 || var_exprs.len() != 1 { continue; }
            let Expression::FunctionCall(call) = &var_exprs[0] else { continue };
            let Some(arg_list) = call.arguments() else { continue };
            let call_args = arg_list.expressions();
            if call_args.is_empty() { continue; }
            let str_arg = match &call_args[0] {
                Expression::Literal(lit) => lit.get_string()
                    .map(|s| s.trim_matches(|c| c == '"' || c == '\'').to_string()),
                _ => None,
            };
            let Some(str_arg) = str_arg else { continue };
            if let Some(&table_idx) = self.ir.classes.get(str_arg.as_str()) {
                local_class_vars.insert(var_names[0].clone(), table_idx);
            }
        }

        // Also handle dotted paths: local X = tbl.func("ClassName"), ADDON.X = tbl.func("ClassName"):method(),
        // or bare tbl.func("ClassName") / tbl:func("ClassName") statements.
        let addon_name_local = crate::annotations::scan_defclass::file_addon_name_local(&block);
        let addon_name = self.ir.addon_folder_name.clone();
        let addon_name_arg = crate::annotations::scan_defclass::ClassNameArgs {
            local: addon_name_local.as_deref(),
            name: addon_name.as_deref(),
            strings: crate::annotations::scan_defclass::file_string_locals(&block),
        };
        for stmt in block.statements() {
            let (var_name, call) = match &stmt {
                Statement::LocalAssign(la) => {
                    let Some(name_list) = la.name_list() else { continue };
                    let Some(expr_list) = la.expression_list() else { continue };
                    let names = name_list.names();
                    let exprs = expr_list.expressions();
                    if names.len() != 1 || exprs.len() != 1 { continue; }
                    let Expression::FunctionCall(c) = &exprs[0] else { continue };
                    (Some(names[0].clone()), *c)
                }
                Statement::Assign(a) => {
                    let Some(expr_list) = a.expression_list() else { continue };
                    let exprs = expr_list.expressions();
                    if exprs.len() != 1 { continue; }
                    let Expression::FunctionCall(c) = &exprs[0] else { continue };
                    (Self::single_global_target(a), *c)
                }
                // Bare function-call statement — @defclass still fires.
                Statement::FunctionCall(fc) => (None, *fc),
                _ => continue,
            };

            // `Lib("Name"):Method(...)` calls the library class `Name`'s method
            // (Ace's `LibStub("AceAddon-3.0"):NewAddon("X")`); otherwise walk
            // through method chains to find the innermost defclass call.
            let lib_method = crate::annotations::scan_globals::string_keyed_receiver_method(&call);
            let (call, chained) = if lib_method.is_some() {
                (call, false)
            } else {
                Self::find_defclass_call_in_chain(&call)
            };
            let Some(ident) = call.identifier() else { continue };
            let func_names = ident.names();
            let (root_name, method_name) = match &lib_method {
                Some((class, method)) => (class, method),
                None if func_names.len() >= 2 => (&func_names[0], &func_names[func_names.len() - 1]),
                None => continue,
            };

            let Some(arg_list) = call.arguments() else { continue };
            let call_args = arg_list.expressions();

            // Resolve root to a table — check external globals, local_class_vars, and local classes
            let root_sym_id = SymbolIdentifier::Name(root_name.clone());
            let table_idx = if lib_method.is_some() {
                self.ir.classes.get(root_name.as_str()).copied()
            } else if let Some(&sym_idx) = ext.scope0_symbols.get(&root_sym_id) {
                match &ext.sym(sym_idx).versions.last() {
                    Some(ver) => match &ver.resolved_type {
                        Some(ValueType::Table(Some(idx))) => Some(*idx),
                        _ => None,
                    },
                    None => None,
                }
            } else if let Some(&idx) = local_class_vars.get(root_name.as_str()) {
                Some(idx)
            } else {
                self.ir.classes.get(root_name.as_str()).copied()
            };
            let Some(table_idx) = table_idx else { continue };
            let field_expr = self.ir.get_field(table_idx, method_name).map(|f| f.expr);
            let Some(field_expr) = field_expr else {
                continue;
            };
            let func_idx = match &self.ir.expr(field_expr) {
                Expr::FunctionDef(idx) => Some(*idx),
                _ => None,
            };
            let Some(func_idx) = func_idx else { continue };
            let func = self.ir.func(func_idx);
            let Some(ref defclass_name) = func.defclass else {
                continue;
            };

            let is_method_call = call.syntax().kind() == crate::syntax::syntax_kind::SyntaxKind::MethodCall;
            // A library method's overload can put the class name where the
            // primary signature takes a mixin name (`NewAddon(object, name)` vs
            // `NewAddon(name, "AceEvent-3.0")`), which only resolution tells apart.
            let backtick_positions =
                collect_defclass_backtick_positions(func, is_method_call, defclass_name, lib_method.is_none());

            let Some((class_name, _)) = addon_name_arg.class_name_at(&call_args, &backtick_positions) else { continue };

            let constraint_table = func.generics.iter()
                .find(|(n, _)| n == defclass_name)
                .and_then(|(_, c)| match c {
                    Some(ValueType::Table(Some(idx))) => Some(*idx),
                    _ => None,
                });

            // If the class already exists, just register defclass_vars for access checks
            if let Some(&existing_idx) = self.ir.classes.get(&class_name) {
                // A library method's name argument can share its backtick type
                // with the mixins after it (`NewAddon(name, "AceEvent-3.0")`), so
                // the class must satisfy the generic's constraint to be the one
                // the call creates.
                let creates_it = lib_method.is_none() || constraint_table.is_none_or(|ct| {
                    existing_idx == ct || self.ir.is_subclass_of(existing_idx, ct)
                });
                if !chained
                    && creates_it
                    && let Some(ref vn) = var_name {
                        self.defclass_vars.entry(vn.clone()).or_insert(existing_idx);
                    }
                continue;
            }

            let constraint_raw = func.generic_constraints_raw.iter()
                .find(|(n, _)| n == defclass_name)
                .and_then(|(_, c)| c.clone());
            let parent_generic_name = func.defclass_parent.clone();

            // Find parent param index from the function's param_annotations
            let parent_param_idx = func.defclass_parent.as_ref().and_then(|parent_name| {
                func.param_annotations.iter().position(|ann| {
                    match ann {
                        crate::annotations::AnnotationType::Simple(name) => name == parent_name,
                        crate::annotations::AnnotationType::Backtick(inner) => matches!(inner.as_ref(), crate::annotations::AnnotationType::Simple(name) if name == parent_name),
                        _ => false,
                    }
                })
            });
            let specific_parent = parent_param_idx.and_then(|idx| {
                call_args.get(idx).and_then(|arg| self.resolve_defclass_parent_arg(arg))
            });

            let mut fields = HashMap::default();
            let mut accessors = HashMap::default();
            let mut parent_classes = Vec::new();
            if let Some(parent_idx) = constraint_table {
                parent_classes.push(parent_idx);
                for (k, v) in &self.ir.table(parent_idx).fields {
                    fields.entry(k.clone()).or_insert_with(|| v.clone());
                }
                for (k, v) in &self.ir.table(parent_idx).accessors {
                    accessors.entry(k.clone()).or_insert(*v);
                }
            }
            // Inherit from specific parent (overrides constraint parent fields)
            if let Some(parent_idx) = specific_parent {
                if !parent_classes.contains(&parent_idx) {
                    parent_classes.push(parent_idx);
                }
                for (k, v) in &self.ir.table(parent_idx).fields {
                    fields.insert(k.clone(), v.clone());
                }
                for (k, v) in &self.ir.table(parent_idx).accessors {
                    accessors.insert(k.clone(), *v);
                }
            }

            // Absorb fields from table literal argument matching the defclass generic param
            let defclass_pa: Vec<crate::annotations::AnnotationType> = self.ir.func(func_idx).param_annotations.clone();
            let literal_field_names = Self::extract_defclass_table_literal_field_names(defclass_name, Some(&defclass_pa), &call_args);
            // Use parent class index signature type for placeholder fields if available
            let index_sig_type = constraint_table.and_then(|idx| self.ir.table(idx).value_type.clone());
            Self::insert_placeholder_fields(&literal_field_names, &mut fields, &mut self.ir, index_sig_type.as_ref(), self.implicit_protected_prefix);

            let new_table_idx = TableIndex(self.ir.tables.len());
            self.ir.tables.push(TableInfo {
                fields, class_name: Some(class_name.clone()),
                parent_classes, accessors, ..Default::default()
            });
            // Substitute class type params using the specific parent
            if let Some(parent_idx) = specific_parent
                && let Some(ct) = constraint_table {
                    let mut func_generic_subs = HashMap::default();
                    if let Some(ref pgn) = parent_generic_name {
                        func_generic_subs.insert(pgn.clone(), parent_idx);
                    }
                    self.substitute_class_type_params(new_table_idx, constraint_raw.as_deref(), ct, &func_generic_subs);
                }
            self.ir.classes.insert(class_name, new_table_idx);
            if !chained
                && let Some(ref vn) = var_name {
                    self.defclass_vars.insert(vn.clone(), new_table_idx);
                }
        }
    }

    /// The global a `Name = call(...)` statement assigns: its only target, a bare name.
    fn single_global_target(assign: &crate::ast::Assign<'_>) -> Option<String> {
        use crate::ast::AstNode;
        let [ident] = assign.variable_list()?.identifiers()[..] else { return None };
        let names = ident.names();
        (names.len() == 1 && ident.syntax().kind() == crate::syntax::syntax_kind::SyntaxKind::NameRef)
            .then(|| names[0].clone())
    }

    /// Extract named field keys from a table literal argument that matches the defclass generic param.
    ///
    /// When `@defclass T` is used with `@param values T`, and the call site passes a table
    /// literal like `{ RESET = EnumType.NewValue(), STARTED = EnumType.NewValue() }`, this
    /// returns the field names with recursive nested sub-field entries (for nested table constructors).
    fn extract_defclass_table_literal_field_names(
        defclass_generic_name: &str,
        param_annotations: Option<&[crate::annotations::AnnotationType]>,
        call_args: &[crate::ast::Expression],
    ) -> Vec<crate::annotations::DefclassFieldEntry> {
        use crate::ast::Expression;

        let Some(annotations) = param_annotations else { return Vec::new() };

        // Find the param index whose annotation type is Simple(defclass_generic_name)
        // (not the Backtick variant — that's the name param)
        let values_param_idx = annotations.iter().position(|ann| {
            matches!(ann, AnnotationType::Simple(name) if name == defclass_generic_name)
        });
        let Some(values_param_idx) = values_param_idx else { return Vec::new() };
        let Some(arg_expr) = call_args.get(values_param_idx) else { return Vec::new() };

        // Check if the argument is a table constructor
        let Expression::TableConstructor(tc) = arg_expr else { return Vec::new() };

        // Extract named field keys recursively
        crate::annotations::extract_table_literal_fields(tc)
    }

    /// Insert placeholder fields from table literal field entries into a fields map.
    /// If `index_sig_type` is provided (from parent class `@field [string] Type`),
    /// use that type instead of `Any` for the placeholder fields.
    /// For nested entries (sub-table constructors), creates intermediate tables whose
    /// fields are typed with the index signature type (recursively for deep nesting).
    fn insert_placeholder_fields(
        field_entries: &[crate::annotations::DefclassFieldEntry],
        fields: &mut HashMap<String, FieldInfo>,
        ir: &mut super::Ir,
        index_sig_type: Option<&ValueType>,
        implicit_protected_prefix: bool,
    ) {
        let default_type = index_sig_type.cloned().unwrap_or(ValueType::Any);
        for entry in field_entries {
            if fields.contains_key(&entry.name) { continue; }
            if !entry.children.is_empty() {
                // Nested table constructor: create a sub-table with the sub-fields (recursively)
                let sub_table_idx = Self::create_nested_placeholder_table(&entry.children, ir, index_sig_type, implicit_protected_prefix);
                let sub_type = ValueType::Table(Some(sub_table_idx));
                let expr_id = ir.push_expr(Expr::Literal(sub_type.clone()));
                fields.insert(entry.name.clone(), FieldInfo {
                    expr: expr_id,
                    extra_exprs: Vec::new(),
                    visibility: crate::annotations::default_visibility_for_name(&entry.name, implicit_protected_prefix),
                    annotation: Some(sub_type),
                    annotation_text: None,
                    annotation_type_raw: None,
                    lateinit: false,
                    def_range: None,
                    flavor_guard: 0,
                    description: None,
                    from_scan: false,
                });
            } else {
                let expr_id = ir.push_expr(Expr::Literal(default_type.clone()));
                let annotation = if index_sig_type.is_some() { Some(default_type.clone()) } else { None };
                fields.insert(entry.name.clone(), FieldInfo {
                    expr: expr_id,
                    extra_exprs: Vec::new(),
                    visibility: crate::annotations::default_visibility_for_name(&entry.name, implicit_protected_prefix),
                    annotation,
                    annotation_text: None,
                    annotation_type_raw: None,
                    lateinit: false,
                    def_range: None,
                    flavor_guard: 0,
                    description: None,
                    from_scan: false,
                });
            }
        }
    }

    /// Create a sub-table for nested defclass fields (e.g. nested enum groups).
    /// The sub-table inherits from the index signature value type so that it can
    /// also be used as that type (e.g. a nested enum group is both a container
    /// for sub-values AND an EnumValue itself).
    /// Handles recursive nesting: children with their own children get sub-tables too.
    fn create_nested_placeholder_table(
        children: &[crate::annotations::DefclassFieldEntry],
        ir: &mut super::Ir,
        index_sig_type: Option<&ValueType>,
        implicit_protected_prefix: bool,
    ) -> TableIndex {
        let default_type = index_sig_type.cloned().unwrap_or(ValueType::Any);
        let mut sub_fields = HashMap::default();
        for child in children {
            if !child.children.is_empty() {
                // Recursively create sub-table for deeper nesting
                let nested_idx = ensure_sufficient_stack(|| Self::create_nested_placeholder_table(&child.children, ir, index_sig_type, implicit_protected_prefix));
                let nested_type = ValueType::Table(Some(nested_idx));
                let expr_id = ir.push_expr(Expr::Literal(nested_type.clone()));
                sub_fields.insert(child.name.clone(), FieldInfo {
                    expr: expr_id,
                    extra_exprs: Vec::new(),
                    visibility: crate::annotations::default_visibility_for_name(&child.name, implicit_protected_prefix),
                    annotation: Some(nested_type),
                    annotation_text: None,
                    annotation_type_raw: None,
                    lateinit: false,
                    def_range: None,
                    flavor_guard: 0,
                    description: None,
                    from_scan: false,
                });
            } else {
                let expr_id = ir.push_expr(Expr::Literal(default_type.clone()));
                let annotation = if index_sig_type.is_some() { Some(default_type.clone()) } else { None };
                sub_fields.insert(child.name.clone(), FieldInfo {
                    expr: expr_id,
                    extra_exprs: Vec::new(),
                    visibility: crate::annotations::default_visibility_for_name(&child.name, implicit_protected_prefix),
                    annotation,
                    annotation_text: None,
                    annotation_type_raw: None,
                    lateinit: false,
                    def_range: None,
                    flavor_guard: 0,
                    description: None,
                    from_scan: false,
                });
            }
        }
        // Inherit from the index signature value type (e.g. EnumValue) so the
        // sub-table can be used wherever that type is expected.
        let mut parent_classes = Vec::new();
        if let Some(ValueType::Table(Some(parent_idx))) = index_sig_type {
            // Copy parent's fields into the sub-table so they're directly accessible
            for (k, v) in &ir.table(*parent_idx).fields.clone() {
                sub_fields.entry(k.clone()).or_insert_with(|| v.clone());
            }
            parent_classes.push(*parent_idx);
        }
        let sub_table_idx = TableIndex(ir.tables.len());
        ir.tables.push(TableInfo {
            fields: sub_fields, parent_classes,
            key_type: index_sig_type.as_ref().map(|_| ValueType::String(None)),
            value_type: index_sig_type.cloned(),
            ..Default::default()
        });
        sub_table_idx
    }

    /// Walk a FunctionCall chain to find the innermost call.
    /// For `DefineClass("X"):AddDep("y")`, returns the `DefineClass("X")` call.
    fn find_defclass_call_in_chain<'b>(call: &crate::ast::FunctionCall<'b>) -> (crate::ast::FunctionCall<'b>, bool) {
        use crate::ast::{AstNode, FunctionCall};
        let Some(ident) = call.identifier() else { return (*call, false) };
        if let Some(nested) = ident.syntax().children().find_map(FunctionCall::cast) {
            let (inner, _) = ensure_sufficient_stack(|| Self::find_defclass_call_in_chain(&nested));
            (inner, true)
        } else {
            (*call, false)
        }
    }

    /// Substitute class type parameters on inherited fields of a defclass-created table.
    ///
    /// Given: `@class BaseClass<S>` with `@field __super S?`
    ///        `@generic T: BaseClass<P>`, `@defclass T : P`
    ///        Call: `DefineClass("Dog", Animal)` → P=Animal
    ///
    /// Builds substitution {S → Animal} and re-resolves fields whose `annotation_type_raw`
    /// references class type params.
    ///
    /// `constraint_raw`: raw constraint string like `"BaseClass<P>"` (from generic_constraints_raw)
    /// `constraint_table`: table index of the constraint class (BaseClass)
    /// `func_generic_subs`: map from function generic names to concrete table indices (P → Animal)
    fn substitute_class_type_params(
        &mut self,
        table_idx: TableIndex,
        constraint_raw: Option<&str>,
        constraint_table: TableIndex,
        func_generic_subs: &HashMap<String, TableIndex>,
    ) {
        let Some(constraint_raw) = constraint_raw else { return };
        // Parse constraint type args: "BaseClass<P>" → ["P"]
        let constraint_type_args: Vec<String> = if let Some(open) = constraint_raw.find('<') {
            let args_str = constraint_raw[open+1..].trim_end_matches('>');
            args_str.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
        } else {
            return; // No type args on constraint — nothing to substitute
        };
        // Get class type params from constraint table: ["S"]
        let class_type_params = self.ir.table(constraint_table).class_type_params.clone();
        if class_type_params.len() != constraint_type_args.len() { return; }
        // Build substitution: class_type_param → concrete table index
        // e.g. S → P → Animal (chain through func_generic_subs)
        let mut type_param_subs: HashMap<String, TableIndex> = HashMap::default();
        for (class_param, func_generic) in class_type_params.iter().zip(constraint_type_args.iter()) {
            if let Some(&concrete_idx) = func_generic_subs.get(func_generic) {
                type_param_subs.insert(class_param.clone(), concrete_idx);
            }
        }
        if type_param_subs.is_empty() { return; }
        // Collect fields whose raw annotation references any class type param
        let type_param_names: Vec<String> = type_param_subs.keys().cloned().collect();
        let fields_to_update: Vec<(String, crate::annotations::AnnotationType)> = self.ir.tables[table_idx.val()].fields.iter()
            .filter(|(_, fi)| fi.annotation_type_raw.as_ref()
                .is_some_and(|raw| crate::pre_globals::annotation_type_references_type_params(raw, &type_param_names)))
            .map(|(name, fi)| (name.clone(), fi.annotation_type_raw.clone().unwrap()))
            .collect();
        for (field_name, raw_type) in fields_to_update {
            let substituted = self.substitute_annotation_type(&raw_type, &type_param_subs);
            if let Some(vt) = self.resolve_annotation_type_mut(&substituted) {
                let expr_id = self.ir.push_expr(Expr::Literal(vt.clone()));
                if let Some(fi) = self.ir.tables[table_idx.val()].fields.get_mut(&field_name) {
                    fi.expr = expr_id;
                    fi.annotation = Some(vt);
                }
            }
        }
    }

    /// Substitute type parameter names in an AnnotationType with concrete class names.
    fn substitute_annotation_type(
        &self,
        at: &crate::annotations::AnnotationType,
        subs: &HashMap<String, TableIndex>,
    ) -> crate::annotations::AnnotationType {
        use crate::annotations::AnnotationType;
        match at {
            AnnotationType::Simple(name) => {
                if let Some(&table_idx) = subs.get(name) {
                    if let Some(class_name) = &self.ir.table(table_idx).class_name {
                        AnnotationType::Simple(class_name.clone())
                    } else {
                        at.clone()
                    }
                } else {
                    at.clone()
                }
            }
            AnnotationType::Union(parts) => {
                AnnotationType::Union(parts.iter().map(|p| self.substitute_annotation_type(p, subs)).collect())
            }
            AnnotationType::Array(inner) => {
                AnnotationType::Array(Box::new(self.substitute_annotation_type(inner, subs)))
            }
            AnnotationType::Parameterized(base, args) => {
                AnnotationType::Parameterized(
                    base.clone(),
                    args.iter().map(|a| self.substitute_annotation_type(a, subs)).collect(),
                )
            }
            AnnotationType::Backtick(inner) => {
                AnnotationType::Backtick(Box::new(self.substitute_annotation_type(inner, subs)))
            }
            AnnotationType::NonNil(inner) => {
                AnnotationType::NonNil(Box::new(self.substitute_annotation_type(inner, subs)))
            }
            AnnotationType::Intersection(parts) => {
                AnnotationType::Intersection(parts.iter().map(|p| self.substitute_annotation_type(p, subs)).collect())
            }
            AnnotationType::Fun(params, returns, is_vararg) => {
                let new_params: Vec<_> = params.iter().map(|p| crate::annotations::ParamInfo {
                    name: p.name.clone(),
                    typ: self.substitute_annotation_type(&p.typ, subs),
                    optional: p.optional,
                    description: p.description.clone(),
                }).collect();
                let new_returns: Vec<_> = returns.iter().map(|r| self.substitute_annotation_type(r, subs)).collect();
                AnnotationType::Fun(new_params, new_returns, *is_vararg)
            }
            AnnotationType::TableLiteral(fields) => {
                AnnotationType::TableLiteral(fields.iter().map(|(name, ft)| {
                    (name.clone(), self.substitute_annotation_type(ft, subs))
                }).collect())
            }
            AnnotationType::VarArgs(inner) => {
                AnnotationType::VarArgs(Box::new(self.substitute_annotation_type(inner, subs)))
            }
            AnnotationType::IndexedAccess(base, key) => {
                let substituted_base = if let Some(&table_idx) = subs.get(base) {
                    self.ir.table(table_idx).class_name.clone().unwrap_or_else(|| base.clone())
                } else {
                    base.clone()
                };
                AnnotationType::IndexedAccess(
                    substituted_base,
                    Box::new(self.substitute_annotation_type(key, subs)),
                )
            }
            AnnotationType::Tuple(positions, description) => {
                AnnotationType::Tuple(
                    positions.iter().map(|p| crate::annotations::TuplePosition {
                        typ: self.substitute_annotation_type(&p.typ, subs),
                        name: p.name.clone(),
                    }).collect(),
                    description.clone(),
                )
            }
            AnnotationType::KeyOf(target) => {
                if let Some(&table_idx) = subs.get(target)
                    && let Some(class_name) = &self.ir.table(table_idx).class_name
                {
                    AnnotationType::KeyOf(class_name.clone())
                } else {
                    at.clone()
                }
            }
        }
    }

    /// Resolve a defclass parent argument expression to a table index.
    /// Handles: Identifier expressions (local vars, defclass vars, classes, external symbols)
    /// and string literals (class name lookup).
    fn resolve_defclass_parent_arg(&self, arg: &crate::ast::Expression) -> Option<TableIndex> {
        use crate::ast::Expression;
        match arg {
            Expression::Identifier(ident) => {
                let names = ident.names();
                if names.len() != 1 { return None; }
                let name = &names[0];
                // Check defclass_vars first (local class variables from earlier DefineClass calls)
                if let Some(&idx) = self.defclass_vars.get(name) {
                    return Some(idx);
                }
                // Check ir.classes (known class names used as variable names)
                if let Some(&idx) = self.ir.classes.get(name) {
                    return Some(idx);
                }
                // Check external symbols
                let ext = &self.ir.ext;
                let sym_id = SymbolIdentifier::Name(name.clone());
                if let Some(&sym_idx) = ext.scope0_symbols.get(&sym_id)
                    && let Some(ver) = ext.sym(sym_idx).versions.last()
                        && let Some(ValueType::Table(Some(idx))) = &ver.resolved_type {
                            return Some(*idx);
                        }
                None
            }
            Expression::Literal(lit) => {
                // String literal → look up as class name
                let s = lit.get_string()?;
                let name = s.trim_matches(|c| c == '"' || c == '\'');
                self.ir.classes.get(name).copied()
            }
            _ => None,
        }
    }

    /// Recursively expand an annotation type through aliases to find a `Fun(...)` type,
    /// then format it as text for display. Handles `Simple("AliasName")`,
    /// `Union([AliasName, nil])` (optional aliases), and nested unions; an alias
    /// chain that comes back to itself (`---@alias A A`) has none.
    fn resolve_fun_text_from_alias(
        at: &AnnotationType,
        local_aliases: &HashMap<&str, &AnnotationType>,
        ext_aliases: &HashMap<String, AnnotationType>,
    ) -> Option<String> {
        fn walk(
            at: &AnnotationType,
            local_aliases: &HashMap<&str, &AnnotationType>,
            ext_aliases: &HashMap<String, AnnotationType>,
            seen: &mut HashSet<String>,
        ) -> Option<String> {
            match at {
                AnnotationType::Fun(..) => Some(crate::annotations::format_annotation_type(at)),
                AnnotationType::Simple(name) => {
                    if !seen.insert(name.clone()) { return None; }
                    let alias_at = local_aliases.get(name.as_str()).copied()
                        .or_else(|| ext_aliases.get(name.as_str()))?;
                    walk(alias_at, local_aliases, ext_aliases, seen)
                }
                AnnotationType::Union(parts) => {
                    parts.iter().find_map(|p| walk(p, local_aliases, ext_aliases, seen))
                }
                _ => None,
            }
        }
        walk(at, local_aliases, ext_aliases, &mut HashSet::default())
    }

    /// Minimal per-file injection: only non-class global tables (a few dozen).
    /// Class tables and scope0 functions are handled via two-tier lookups.
    pub(super) fn inject_preresolved(&mut self) {
        // Non-class tables (math, string, table, etc.) are now fully built
        // in PreResolvedGlobals and accessible via scope0_symbols / EXT_BASE tables.
        // Nothing to inject per-file.
    }

    /// The key and value types a class with the type params `generics` gets from
    /// its parent `parent_name`: a `table<K, V>`'s, or an instantiated map
    /// class's (`---@class Scores : Dict<string, number>`).
    fn resolve_parent_map_types(&mut self, parent_name: &str, generics: &[(String, Option<String>)]) -> Option<(ValueType, ValueType)> {
        if !parent_name.contains('<') { return None; }
        let AnnotationType::Parameterized(base, args) = crate::annotations::parse_type(parent_name) else { return None };
        if base == "table" && args.len() == 2 {
            let key_vt = self.resolve_nested_annotation(&args[0], generics)?;
            let value_vt = self.resolve_nested_annotation(&args[1], generics)?;
            return Some((key_vt, value_vt));
        }
        let (_, key_vt, value_vt) = self.instantiate_map_signature(&base, &args, generics)?;
        Some((key_vt?, value_vt?))
    }

    /// The class an annotation names `name`, looked up as
    /// [`Self::resolve_annotation_type_gen`] does.
    fn annotation_class(&self, name: &str) -> Option<TableIndex> {
        if self.annotation_names_ext_first {
            return self.ir.ext.classes.get(name).or_else(|| self.ir.classes.get(name)).copied();
        }
        self.ir.classes.get(name).copied()
    }

    /// For a generic class with a map signature (`TableInfo::map_signature`),
    /// the class and the key and value types of its instantiation `base<args>`.
    fn instantiate_map_signature(
        &mut self,
        base: &str,
        args: &[AnnotationType],
        generics: &[(String, Option<String>)],
    ) -> Option<(TableIndex, Option<ValueType>, Option<ValueType>)> {
        let class_idx = self.annotation_class(base)?;
        let class = self.ir.table(class_idx);
        let (key, value) = class.map_signature.as_deref()?;
        if class.class_type_params.len() != args.len() { return None; }
        let key = crate::annotations::substitute_alias_type_params(key, &class.class_type_params, args);
        let value = crate::annotations::substitute_alias_type_params(value, &class.class_type_params, args);
        if !self.instantiations.enter(base, args) {
            return Some((class_idx, None, None));
        }
        let key_vt = self.resolve_nested_annotation(&key, generics);
        let value_vt = self.resolve_nested_annotation(&value, generics);
        self.instantiations.exit();
        Some((class_idx, key_vt, value_vt))
    }

    /// `base<args>` for a generic class with a map signature: a table of the
    /// class (its members are the class's) keyed and valued by the signature
    /// with `args` substituted.
    fn instantiate_map_class(&mut self, base: &str, args: &[AnnotationType], generics: &[(String, Option<String>)]) -> Option<ValueType> {
        let (class_idx, key_type, value_type) = self.instantiate_map_signature(base, args, generics)?;
        if key_type.is_none() && value_type.is_none() {
            return Some(ValueType::Table(Some(class_idx)));
        }
        let type_args = if self.instantiations.enter(base, args) {
            let type_args = args.iter()
                .map(|arg| self.resolve_nested_annotation(arg, generics).unwrap_or(ValueType::Any))
                .collect();
            self.instantiations.exit();
            type_args
        } else {
            vec![ValueType::Any; args.len()]
        };
        let instance = TableInfo {
            value_type_annotated: value_type.is_some(),
            key_type,
            value_type,
            ..self.ir.table(class_idx).instance(class_idx, type_args)
        };
        let table_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(instance);
        Some(ValueType::Table(Some(table_idx)))
    }

    /// The type of an annotation that is part of another's (an element, a parameter, a
    /// type argument): there `Class<args>` keeps its args (`TableInfo::instance_of`).
    pub(super) fn resolve_nested_annotation(&mut self, at: &AnnotationType, generics: &[(String, Option<String>)]) -> Option<ValueType> {
        self.instantiations.nesting += 1;
        let vt = self.resolve_annotation_type_mut_gen(at, generics);
        self.instantiations.nesting -= 1;
        vt
    }

    /// `base<args>` for a generic class inside another type.
    fn instantiate_nested_class(&mut self, base: &str, args: &[AnnotationType], generics: &[(String, Option<String>)]) -> Option<ValueType> {
        if self.instantiations.nesting == 0 {
            return None;
        }
        let class = self.annotation_class(base)?;
        let params = self.ir.table(class).class_type_params.len();
        if params == 0 || params != args.len() {
            return None;
        }
        let args = args.iter()
            .map(|arg| self.resolve_nested_annotation(arg, generics).unwrap_or(ValueType::Any))
            .collect();
        Some(self.class_instance(class, args))
    }

    /// The table standing for `class<args>` inside another type.
    pub(super) fn class_instance(&mut self, class: TableIndex, args: Vec<ValueType>) -> ValueType {
        if let Some(idx) = self.instantiations.instance(class, &args) {
            return ValueType::Table(Some(idx));
        }
        let idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(self.ir.table(class).instance(class, args.clone()));
        self.instantiations.instances.entry(class).or_default().push((args, idx));
        ValueType::Table(Some(idx))
    }

    /// `ty`, the type of the value `expr`, as part of another type (what a list holds, a
    /// generic is bound to), with the type args the value has for its class.
    pub(super) fn with_type_args(&mut self, expr: ExprId, ty: ValueType) -> ValueType {
        if !self.ir.holds_generic_class(&ty) {
            return ty;
        }
        let args = self.get_expr_type_args(expr);
        if args.is_empty() || args.iter().any(|arg| self.ir.names_type_variable(arg, &|_| true) || matches!(arg, ValueType::Nil)) {
            return ty;
        }
        let instance = |a: &mut Self, ty: ValueType| match ty {
            ValueType::Table(Some(idx)) if {
                let table = a.ir.table(idx);
                table.instance_of.is_none() && table.value_type.is_none() && table.metatable.is_none()
                    && table.class_type_params.len() == args.len()
            } => a.class_instance(idx, args.clone()),
            other => other,
        };
        match ty {
            // The args are of the one generic class among them.
            ValueType::Union(members) if members.iter().filter(|m| self.ir.holds_generic_class(m)).count() == 1 => {
                ValueType::Union(members.into_iter().map(|m| instance(self, m)).collect())
            }
            ty => instance(self, ty),
        }
    }

    pub(super) fn resolve_annotation_type(&self, at: &AnnotationType) -> Option<ValueType> {
        crate::annotations::resolve_annotation_type(at, &[], &self.ir.classes, &self.ir.aliases)
    }

    /// [`Self::resolve_annotation_type_mut_gen`] with no generics in scope.
    pub(super) fn resolve_annotation_type_mut(&mut self, at: &AnnotationType) -> Option<ValueType> {
        self.resolve_annotation_type_mut_gen(at, &[])
    }

    pub(super) fn resolve_annotation_type_gen(&self, at: &AnnotationType, generics: &[(String, Option<String>)]) -> Option<ValueType> {
        if self.annotation_names_ext_first {
            return crate::annotations::resolve_annotation_type(at, generics, &self.ir.ext.classes, &self.ir.ext.aliases)
                .or_else(|| crate::annotations::resolve_annotation_type(at, generics, &self.ir.classes, &self.ir.aliases));
        }
        crate::annotations::resolve_annotation_type(at, generics, &self.ir.classes, &self.ir.aliases)
    }

    /// [`Self::resolve_annotation_type_mut`] for an annotation the file's author
    /// wrote: a `{field: type}` literal in it lists its table's whole field set, as
    /// a `@class` does (`TableInfo::declared_shape`). Not for a type a scan
    /// synthesized from a constructor, which lists only the fields it saw.
    fn resolve_declared_annotation(&mut self, at: &AnnotationType) -> Option<ValueType> {
        self.with_declared_shapes(true, |a| a.resolve_annotation_type_mut(at))
    }

    /// [`Self::resolve_declared_annotation`] with generic type parameters.
    pub(super) fn resolve_declared_annotation_gen(&mut self, at: &AnnotationType, generics: &[(String, Option<String>)]) -> Option<ValueType> {
        self.with_declared_shapes(true, |a| a.resolve_annotation_type_mut_gen(at, generics))
    }

    /// Run `resolve` with the `{field: type}` literals it materializes declared or
    /// not (see [`Self::resolve_declared_annotation`]).
    pub(super) fn with_declared_shapes<T>(&mut self, declared: bool, resolve: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.declaring_shapes, declared);
        let out = resolve(self);
        self.declaring_shapes = outer;
        out
    }

    /// The type an annotation gives a value in this file, wherever it is written
    /// (`@type`, `@param`, `@return`, `@field`, a `table<K, V>` class parent, an
    /// `@alias` body, …): creates the `TableInfo`/`Function` entries the structure
    /// needs (`T[]`, `table<K, V>`, `{a: T}`, `fun(...)`) at any depth. A name
    /// resolves to its class or to the alias's registered type, which is its body
    /// resolved here (`prescan_classes_and_aliases`), so an alias means its body.
    pub(super) fn resolve_annotation_type_mut_gen(&mut self, at: &AnnotationType, generics: &[(String, Option<String>)]) -> Option<ValueType> {
        if let AnnotationType::Array(inner) = at {
            if let Some(elem_vt) = self.resolve_nested_annotation(inner, generics) {
                let table_idx = TableIndex(self.ir.tables.len());
                self.ir.tables.push(TableInfo {
                    key_type: Some(ValueType::Number),
                    value_type: Some(elem_vt),
                    value_type_annotated: true,
                    ..Default::default()
                });
                return Some(ValueType::Table(Some(table_idx)));
            }
            return Some(ValueType::Table(None));
        }
        if let AnnotationType::Fun(params, returns, is_vararg) = at {
            return Some(self.materialize_fun_type(params, returns, *is_vararg, generics));
        }
        if let AnnotationType::Parameterized(base, _) = at
            && base == "expression"
        {
            return Some(ValueType::String(None));
        }
        if let Some(inner) = at.secret_arg() {
            return self.resolve_annotation_type_mut_gen(inner, generics).map(ValueType::secret_of);
        }
        if let AnnotationType::Parameterized(base, args) = at {
            // Gap 4 utility-type projections. At declaration time (F unbound)
            // these have no resolvable ValueType — return Any as a placeholder
            // so the return/vararg slot exists and downstream substitution at
            // call-sites can replace it with the bound F's actual types.
            if crate::annotations::is_generic_projection(at, generics) {
                return Some(ValueType::Any);
            }
            // Check parameterized aliases (local then external)
            if let Some(substituted) = self.expand_parameterized_alias(base, args) {
                if !self.instantiations.enter(base, args) {
                    return self.resolve_annotation_type_gen(&substituted, generics);
                }
                let vt = self.resolve_annotation_type_mut_gen(&substituted, generics);
                self.instantiations.exit();
                return vt;
            }
            if let Some(vt) = self.instantiate_map_class(base, args, generics)
                .or_else(|| self.instantiate_nested_class(base, args, generics))
            {
                return Some(vt);
            }
            if base == "table" && args.len() == 2 {
                let key_vt = self.resolve_nested_annotation(&args[0], generics);
                let val_vt = self.resolve_nested_annotation(&args[1], generics);
                if key_vt.is_some() || val_vt.is_some() {
                    let vt_annotated = val_vt.is_some();
                    let table_idx = TableIndex(self.ir.tables.len());
                    self.ir.tables.push(TableInfo {
                        key_type: key_vt, value_type: val_vt,
                        is_explicit_map: true, value_type_annotated: vt_annotated,
                        ..Default::default()
                    });
                    return Some(ValueType::Table(Some(table_idx)));
                }
            }
        }
        if let AnnotationType::Union(parts) = at {
            let drop_projections = crate::annotations::union_drops_projections(parts, generics);
            let considered: Vec<&AnnotationType> = parts.iter()
                .filter(|p| !drop_projections || !crate::annotations::is_generic_projection(p, generics))
                .collect();
            let converted: Vec<ValueType> = considered.iter()
                .filter_map(|p| self.resolve_annotation_type_mut_gen(p, generics))
                .collect();
            return crate::annotations::union_of_resolved(considered.len(), converted);
        }
        if let AnnotationType::NonNil(inner) = at {
            return self.resolve_annotation_type_mut_gen(inner, generics);
        }
        // A bare name may be a variadic generic (`...M`).
        if let AnnotationType::VarArgs(inner) = at && !matches!(**inner, AnnotationType::Simple(_)) {
            return self.resolve_annotation_type_mut_gen(inner, generics);
        }
        if let AnnotationType::TableLiteral(fields) = at {
            return Some(self.materialize_table_literal(fields, generics));
        }
        if let AnnotationType::Intersection(parts) = at {
            let converted: Vec<ValueType> = parts.iter()
                .filter_map(|p| self.resolve_annotation_type_mut_gen(p, generics)).collect();
            return match converted.len() {
                0 => None, 1 => converted.into_iter().next(),
                _ => Some(ValueType::Intersection(converted)),
            };
        }
        self.resolve_annotation_type_gen(at, generics)
    }

    /// Create a TableInfo IR entry from an anonymous table literal annotation type.
    /// Returns `ValueType::Table(Some(table_idx))` with fields populated.
    fn materialize_table_literal(
        &mut self,
        fields: &[(String, AnnotationType)],
        generics: &[(String, Option<String>)],
    ) -> ValueType {
        let table_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(TableInfo { declared_shape: self.declaring_shapes, ..TableInfo::default() });
        for (name, field_ann) in fields {
            if let Some(vt) = self.resolve_nested_annotation(field_ann, generics) {
                if crate::annotations::is_index_entry(name) {
                    crate::annotations::apply_index_entry(&mut self.ir.tables[table_idx.val()], name, vt);
                    continue;
                }
                let expr_id = self.ir.push_expr(Expr::Literal(vt.clone()));
                self.ir.tables[table_idx.val()].fields.insert(name.clone(), FieldInfo {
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
        }
        ValueType::Table(Some(table_idx))
    }

    /// Create a Function IR entry from inline fun() annotation type components.
    /// Returns `ValueType::Function(Some(func_idx))` with proper param/return symbols.
    pub(super) fn materialize_fun_type(
        &mut self,
        params: &[crate::annotations::ParamInfo],
        returns: &[AnnotationType],
        is_vararg: bool,
        generics: &[(String, Option<String>)],
    ) -> ValueType {
        let dummy_node = DefNode::DUMMY;
        let func_scope = self.ir.insert_scope(None);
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
            let resolved = self.resolve_nested_annotation(&p.typ, generics);
            let resolved = if p.optional {
                resolved.map(|vt| ValueType::union(vt, ValueType::Nil))
            } else {
                resolved
            };
            let sym_idx = SymbolIndex(self.ir.symbols.len());
            self.ir.symbols.push(Symbol {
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
            self.ir.scopes[func_scope.val()].symbols.insert(
                SymbolIdentifier::Name(p.name.clone()), sym_idx,
            );
            arg_symbols.push(sym_idx);
            param_annotations.push(p.typ.clone());
            param_optional.push(p.optional);
        }
        // `params<EventType>`, or `params<T>` with `T: EventType`, on the vararg.
        let event_params_info = match (&vararg_proj, &vararg_ann) {
            (Some(proj), _) => crate::annotations::detect_event_params_from_generic(proj, generics, &param_annotations, &self.ir.ext.event_types),
            (None, Some(typ)) => crate::annotations::detect_event_params(typ, &param_annotations, &generic_names_owned),
            (None, None) => None,
        };

        // Detect tuple-union / single-tuple return form. `fun(): (A, B) | (C, D)`
        // parses as `returns == [Union([Tuple([A,B]), Tuple([C,D])])]` (one entry,
        // a union of tuples). `fun(): (A, B)` parses as `[Tuple([A, B])]`.
        let is_tuple_form = returns.len() == 1
            && crate::annotations::annotation_is_tuple_form(&returns[0]);

        let mut tuple_has_vararg_tail = false;
        let (return_annotations, return_annotations_raw, return_labels, overloads) = if is_tuple_form {
            let cases = crate::annotations::tuple_form_cases(&returns[0]);
            tuple_has_vararg_tail = cases.iter().any(|(p, _)| {
                matches!(p.last().map(|tp| &tp.typ), Some(AnnotationType::VarArgs(_)))
            });
            crate::annotations::lower_tuple_form_cases(&cases, |at| {
                self.resolve_nested_annotation(at, generics)
            })
        } else {
            // An unresolvable slot stays an `any` one, as an `@return` does
            // (`build_ir`): dropping it would undercount the return arity.
            let vts = returns.iter()
                .map(|rt| self.resolve_nested_annotation(rt, generics).unwrap_or(ValueType::Any))
                .collect();
            (vts, returns.to_vec(), Vec::new(), Vec::new())
        };

        // Taken after the returns resolve: a `fun(...)` among them is pushed first.
        let func_idx = FunctionIndex(self.ir.functions.len());
        let mut ret_symbols = Vec::with_capacity(return_annotations.len());
        for (i, vt) in return_annotations.iter().enumerate() {
            let sym_idx = SymbolIndex(self.ir.symbols.len());
            self.ir.symbols.push(Symbol {
                id: SymbolIdentifier::FunctionRet(func_idx, i),
                scope_idx: func_scope,
                versions: vec![SymbolVersion {
                    def_node: dummy_node,
                    type_source: None,
                    resolved_type: Some(vt.clone()),
                    type_args: Vec::new(),
                    created_in_scope: func_scope,
                    creation_order: 0,
                    original_type_source: None,
                }],
                flavor_guard: 0,
                flavors: 0,
            });
            self.ir.scopes[func_scope.val()].symbols.insert(
                SymbolIdentifier::FunctionRet(func_idx, i), sym_idx,
            );
            ret_symbols.push(sym_idx);
        }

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

        let non_tuple_vararg_return = !is_tuple_form
            && returns.last().is_some_and(|r| matches!(r, AnnotationType::VarArgs(_)));

        // If we have a vararg projection, the fun() is effectively vararg
        let effective_is_vararg = is_vararg || vararg_proj.is_some();

        self.ir.functions.push(Function {
            def_node: dummy_node,
            scope: func_scope,
            args: arg_symbols,
            rets: ret_symbols,
            return_annotations,
            return_annotations_raw,
            return_labels,
            return_descriptions: Vec::new(),
            overloads,
            doc: None,
            deprecated: false,
            deprecated_message: None,
            nodiscard: false,
            noreturn: false,
            generics: Vec::new(),
            generic_constraints_raw: Vec::new(),
            param_annotations,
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
            has_vararg_return: tuple_has_vararg_tail || non_tuple_vararg_return,
            see: Vec::new(),
            flavors: 0,
            flavor_guard: 0, return_projections: ret_projections, vararg_projection: vararg_proj, event_params: event_params_info,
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

    /// Infer generic type variables from structured param annotations.
    /// E.g. for `T[]`, extract element types from the arg's table to infer T.
    #[allow(clippy::too_many_arguments)] // mirrors the call-resolution binding state threaded from resolve_call.rs
    pub(super) fn infer_generics_from_annotation(
        &mut self,
        annotation: &AnnotationType,
        generic_names: &[String],
        generics: &[(String, Option<ValueType>)],
        defclass: &Option<String>,
        arg_expr_id: ExprId,
        subs: &mut HashMap<String, ValueType>,
        array_bound: &mut HashSet<String>,
    ) {
        match annotation {
            AnnotationType::Array(inner) => {
                // T[] — infer T from array element types
                if let AnnotationType::Simple(name) = inner.as_ref()
                    && generic_names.contains(name) && !subs.contains_key(name)
                        && let Some(elem_type) = self.infer_array_element_type(arg_expr_id) {
                            subs.insert(name.clone(), elem_type);
                            array_bound.insert(name.clone());
                        }
            }
            AnnotationType::Parameterized(base, args) => {
                // `Alias<K, V>` — bind through the alias body with the callee's
                // type-variable names substituted for the alias's own.
                if let Some(substituted) = self.expand_parameterized_alias(base, args) {
                    if self.instantiations.enter(base, args) {
                        self.infer_generics_from_annotation(&substituted, generic_names, generics, defclass, arg_expr_id, subs, array_bound);
                        self.instantiations.exit();
                    }
                    return;
                }
                // A value of the class binds through its type args
                // (`class_argument_bindings`), not what it holds.
                if base != "table" && self.type_args_as_class(arg_expr_id, base).is_some() {
                    return;
                }
                // table<K, V> — infer K and V from table field types
                if args.len() == 2
                    && let (AnnotationType::Simple(k_name), AnnotationType::Simple(v_name)) = (&args[0], &args[1]) {
                        let k_is_generic = generic_names.contains(k_name) && !subs.contains_key(k_name);
                        let v_is_generic = generic_names.contains(v_name) && !subs.contains_key(v_name);
                        if k_is_generic || v_is_generic {
                            if let Some(table_idx) = self.ir.find_table_index(arg_expr_id) {
                                // Prefer explicit key_type/value_type (from table<K,V> inheritance)
                                if self.awaits_elements(table_idx) {
                                    self.binding_awaits_elements = true;
                                    return;
                                }
                                let (explicit_key, explicit_val) = self.iterated_types(table_idx);
                                if k_is_generic {
                                    if let Some(kt) = explicit_key {
                                        subs.insert(k_name.clone(), kt);
                                    } else if !self.ir.table(table_idx).fields.is_empty() {
                                        subs.insert(k_name.clone(), ValueType::String(None));
                                    }
                                }
                                if v_is_generic {
                                    if let Some(vt) = explicit_val {
                                        subs.insert(v_name.clone(), vt);
                                    } else {
                                        let field_types = self.record_field_types(table_idx);
                                        if let Some(union_type) = Self::union_of(field_types) {
                                            subs.insert(v_name.clone(), union_type);
                                        }
                                    }
                                }
                            } else if let Some(arg_type) = self.resolve_expr(arg_expr_id) {
                                // Fallback for union-typed args (e.g. BranchMerge across if/else).
                                // Collect K/V types from all table members of the union. An
                                // intersection arg (`V[] & {[K]: V}`) binds from its map facets
                                // only — the array facet belongs to a sibling `V[]` part.
                                let table_indices = self.map_facet_table_indices(&arg_type);
                                if table_indices.iter().any(|&idx| self.awaits_elements(idx)) {
                                    self.binding_awaits_elements = true;
                                    return;
                                }
                                let shape_types = Self::map_facet_shape_types(&arg_type);
                                if !table_indices.is_empty() || !shape_types.is_empty() {
                                    if k_is_generic {
                                        // For each table: use its explicit key_type if present;
                                        // for field-only tables (struct-like) approximate with
                                        // String since field keys are always string literals.
                                        // Both contributions are unioned so a mix of typed maps
                                        // and struct-like tables in the same union is handled.
                                        let key_types: Vec<ValueType> = table_indices.iter()
                                            .filter_map(|&ti| {
                                                let key = self.iterated_types(ti).0;
                                                let tbl = self.ir.table(ti);
                                                if key.is_some() {
                                                    key
                                                } else if !tbl.fields.is_empty() {
                                                    // Field keys are string literals; use String as approximation
                                                    Some(ValueType::String(None))
                                                } else {
                                                    None
                                                }
                                            })
                                            .chain(shape_types.iter().map(|(k, _)| k.clone()))
                                            .collect();
                                        if !key_types.is_empty() {
                                            subs.insert(k_name.clone(), ValueType::make_union(key_types));
                                        }
                                    }
                                    if v_is_generic {
                                        // V asymmetry vs K: field values can be any expression
                                        // type, so we resolve each field's expr when value_type
                                        // isn't set (unlike K where we approximate with String).
                                        let val_types: Vec<ValueType> = table_indices.iter()
                                            .filter_map(|&ti| self.iterated_types(ti).1)
                                            .chain(shape_types.into_iter().map(|(_, v)| v))
                                            .collect();
                                        if !val_types.is_empty() {
                                            subs.insert(v_name.clone(), self.ir.dedupe_union_tables(ValueType::make_union(val_types)));
                                        } else {
                                            let field_types: Vec<ValueType> = table_indices.iter()
                                                .flat_map(|&ti| self.record_field_types(ti))
                                                .collect();
                                            if let Some(union_type) = Self::union_of(field_types) {
                                                subs.insert(v_name.clone(), self.ir.dedupe_union_tables(union_type));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
            }
            AnnotationType::Backtick(inner) => {
                // `T` — infer T from string literal value as a type name
                if let AnnotationType::Simple(name) = inner.as_ref()
                    && generic_names.contains(name)
                        && let Some(str_val) = self.ir.string_literals.get(&arg_expr_id).cloned() {
                            // Check primitives first so "string"→String, not stringlib class
                            if let Some(prim) = crate::annotations::resolve_primitive_type_name(&str_val) {
                                subs.insert(name.clone(), prim);
                            } else if let Some(&table_idx) = self.ir.classes.get(str_val.as_str()) {
                                subs.insert(name.clone(), ValueType::Table(Some(table_idx)));
                            } else if defclass.as_deref() == Some(name) {
                                // @defclass T: auto-create class from string literal
                                let parent_indices: Vec<TableIndex> = generics.iter()
                                    .filter(|(n, _)| n == name)
                                    .filter_map(|(_, c)| match c {
                                        Some(ValueType::Table(Some(idx))) => Some(*idx),
                                        _ => None,
                                    })
                                    .collect();
                                // Inherit fields and accessors from parent classes
                                let mut fields = HashMap::default();
                                let mut accessors = HashMap::default();
                                for &parent_idx in &parent_indices {
                                    for (k, v) in &self.ir.table(parent_idx).fields {
                                        fields.entry(k.clone()).or_insert_with(|| v.clone());
                                    }
                                    for (k, v) in &self.ir.table(parent_idx).accessors {
                                        accessors.entry(k.clone()).or_insert(*v);
                                    }
                                }
                                let table_idx = TableIndex(self.ir.tables.len());
                                self.ir.tables.push(TableInfo {
                                    fields, class_name: Some(str_val.clone()),
                                    parent_classes: parent_indices, accessors,
                                    ..Default::default()
                                });
                                self.ir.classes.insert(str_val, table_idx);
                                subs.insert(name.clone(), ValueType::Table(Some(table_idx)));
                            }
                        }
            }
            AnnotationType::NonNil(inner) => {
                self.infer_generics_from_annotation(inner, generic_names, generics, defclass, arg_expr_id, subs, array_bound);
            }
            AnnotationType::Fun(params, returns, _) => {
                let type_info = self.arg_function_type_info(arg_expr_id);
                // fun(...): T — infer T from the argument's return type, or from
                // the argument itself if it's a value that matches T directly
                // (the union case `(fun(): T) | T` falls through to here via the
                // Union arm below).
                if let Some(ref arg_ret) = type_info.ret {
                    'ret_loop: for ret_ann in returns {
                        if let AnnotationType::Simple(name) = ret_ann
                            && generic_names.contains(name) && !subs.contains_key(name) {
                                subs.insert(name.clone(), arg_ret.clone());
                                break;
                            }
                        // Handle T? = Union([Simple("T"), Simple("nil")]): strip
                        // nil from the argument's return type and bind T.
                        if let AnnotationType::Union(members) = ret_ann
                            && members.iter().any(|m| matches!(m, AnnotationType::Simple(s) if s == "nil"))
                        {
                            for m in members {
                                if let AnnotationType::Simple(name) = m
                                    && generic_names.contains(name) && !subs.contains_key(name)
                                {
                                    let stripped = arg_ret.strip_nil();
                                    if !matches!(stripped, ValueType::Nil) {
                                        subs.insert(name.clone(), stripped);
                                    }
                                    break 'ret_loop;
                                }
                            }
                        }
                    }
                }
                // fun(x: T, y: A): ... — infer generics from the argument
                // function's parameter types. E.g. if the annotation says
                // `fun(value: T, arg: A): any` and the actual function has
                // `@param value number, @param sig? number`, bind A = number.
                //
                // Only `Simple(name)` annotation types are matched here — generics
                // in complex positions (e.g. `T[]`, `table<K, A>`) are not inferred
                // from function param types. This is consistent with the return-type
                // path above which also only handles `Simple(name)`.
                if let Some(ref param_types) = type_info.params {
                    for (i, param_info) in params.iter().enumerate() {
                        if let AnnotationType::Simple(name) = &param_info.typ
                            && generic_names.contains(name) && !subs.contains_key(name)
                            && let Some(pt) = param_types.get(i)
                        {
                            let stripped = pt.strip_nil();
                            if !matches!(&stripped, ValueType::Nil)
                                && !matches!(&stripped, ValueType::Union(t) if t.is_empty())
                            {
                                subs.insert(name.clone(), stripped);
                            }
                        }
                    }
                }
            }
            AnnotationType::Union(members) => {
                // Try every union alternative. Each member may bind a different
                // generic (e.g. `(fun(): T) | U` binds T from a function arg, U
                // from a non-function arg), so we don't short-circuit.
                for member in members {
                    self.infer_generics_from_annotation(member, generic_names, generics, defclass, arg_expr_id, subs, array_bound);
                }
            }
            AnnotationType::Intersection(parts) => {
                // Each facet describes the same arg (`V[]&{[K]: V}`), so bind
                // from all of them.
                for part in parts {
                    self.infer_generics_from_annotation(part, generic_names, generics, defclass, arg_expr_id, subs, array_bound);
                }
            }
            AnnotationType::Simple(name) => {
                // Bare `T` parameter — bind to arg's type. The direct-TypeVariable
                // path in resolve.rs handles this when param_type is a TypeVariable,
                // but this fallback covers cases where the structural path is used.
                if generic_names.contains(name) && !subs.contains_key(name)
                    && let Some(arg_type) = self.resolve_expr(arg_expr_id) {
                        let stripped = arg_type.strip_nil();
                        let is_nil_like = matches!(&stripped, ValueType::Nil)
                            || matches!(&stripped, ValueType::Union(t) if t.is_empty());
                        if !is_nil_like {
                            subs.insert(name.clone(), stripped);
                        }
                    }
            }
            _ => {}
        }
    }

    /// Extract return type and parameter types from a function argument in one
    /// `resolve_expr` call, for use by the `Fun` arm of `infer_generics_from_annotation`.
    ///
    /// Return type (`ret`):
    ///   - Function args: first return annotation (or FunctionRet symbol fallback).
    ///   - Named `@class` tables: the class type itself (constructor return).
    ///   - Plain non-class tables: None (prevents empty `{}` from silently binding T).
    ///
    /// Parameter types (`params`):
    ///   - Function args with `@param` annotations: resolved types per position.
    ///     Unresolvable annotations use `Any` as a positional placeholder — this
    ///     preserves index alignment but cannot leak into generic bindings because
    ///     the caller only matches `AnnotationType::Simple(name)` against these.
    ///   - Functions without annotations or non-function args: None.
    pub(super) fn arg_function_type_info(&mut self, arg_expr_id: ExprId) -> ArgFunctionTypeInfo {
        let Some(arg_type) = self.resolve_expr(arg_expr_id) else {
            return ArgFunctionTypeInfo::EMPTY;
        };
        match &arg_type {
            ValueType::Function(Some(fn_idx)) => {
                let fn_idx = *fn_idx;

                // Return type: prefer annotation, fall back to FunctionRet symbol.
                // Skip TypeVariable (unresolved generic placeholder) so we use
                // the actual body-inferred return type instead.
                let ret = {
                    let ann_ret = self.func(fn_idx).return_annotations.first().cloned();
                    if let Some(ref vt) = ann_ret
                        && !matches!(vt, ValueType::TypeVariable(_))
                    {
                        // When the annotation is Any (e.g. from contextual typing
                        // `@param map fun(): any`), prefer the FunctionRet symbol's
                        // body-inferred type if available, since `any` adds no info.
                        if matches!(vt, ValueType::Any) {
                            let func_scope = self.func(fn_idx).scope;
                            let ret_id = SymbolIdentifier::FunctionRet(fn_idx, 0);
                            let body_ret = self.get_symbol(&ret_id, func_scope).and_then(|ret_sym_idx| {
                                let ver = self.sym(ret_sym_idx).versions.first()?;
                                if ver.resolved_type.is_some() {
                                    return ver.resolved_type.clone();
                                }
                                ver.type_source.and_then(|src| self.resolve_expr(src))
                            });
                            body_ret.or(ann_ret)
                        } else {
                            ann_ret
                        }
                    } else {
                        let func_scope = self.func(fn_idx).scope;
                        let ret_id = SymbolIdentifier::FunctionRet(fn_idx, 0);
                        self.get_symbol(&ret_id, func_scope).and_then(|ret_sym_idx| {
                            let ver = self.sym(ret_sym_idx).versions.first()?;
                            if ver.resolved_type.is_some() {
                                return ver.resolved_type.clone();
                            }
                            ver.type_source.and_then(|src| self.resolve_expr(src))
                        })
                    }
                };

                // Parameter types
                let param_annotations = self.func(fn_idx).param_annotations.clone();
                let params = if param_annotations.is_empty() {
                    None
                } else {
                    let mut types = Vec::new();
                    for ann in &param_annotations {
                        types.push(self.resolve_annotation_type(ann).unwrap_or(ValueType::Any));
                    }
                    Some(types)
                };

                ArgFunctionTypeInfo { ret, params }
            }
            ValueType::Table(Some(idx)) => {
                let ret = if self.table(*idx).class_name.is_some() {
                    Some(arg_type)
                } else {
                    None
                };
                ArgFunctionTypeInfo { ret, params: None }
            }
            _ => ArgFunctionTypeInfo::EMPTY,
        }
    }

    /// The union of a constructor's positional elements, once each table among them has
    /// its own elements typed: until then two different lists look alike.
    fn positional_element_type(&mut self, table: TableIndex, array_fields: &[ExprId]) -> Option<ValueType> {
        if array_fields.len() > 1
            && array_fields.iter().any(|&e| matches!(self.resolve_expr(e), Some(ValueType::Table(Some(idx))) if self.awaits_elements(idx)))
        {
            return None;
        }
        let ty = Self::union_of(self.collect_unique_element_types(array_fields))?;
        Some(self.with_agreed_type_args(table, ty))
    }

    /// Compute the element type of an array-like table from its positional fields.
    /// Resolve each expression in `fields` and collect unique types using structural
    /// deduplication (so two anonymous tables with identical shapes collapse to one).
    fn collect_unique_element_types(&mut self, fields: &[ExprId]) -> Vec<ValueType> {
        let mut types: Vec<ValueType> = Vec::new();
        for &field_expr in fields {
            if let Some(vt) = self.resolve_expr(field_expr).map(|vt| self.with_type_args(field_expr, vt))
                && !self.is_structurally_duplicate_type(&types, &vt) {
                    types.push(vt);
                }
        }
        types
    }

    pub(super) fn infer_array_element_type(&mut self, expr_id: ExprId) -> Option<ValueType> {
        // A call storing into a list whose element type comes from such calls
        // (`table.insert(list, v)`) binds `T` from the value it stores: binding it
        // from the list would check the value against itself, and reading every
        // other stored value here would make each insert cost as much as all of them.
        if self.call_stores_into(expr_id) {
            return None;
        }
        // Try direct table index first (needed for table constructors with literal elements)
        if let Some(table_idx) = self.ir.find_table_index(expr_id) {
            let array_fields: Vec<ExprId> = self.ir.table(table_idx).array_fields.clone();
            if !array_fields.is_empty() {
                return self.positional_element_type(table_idx, &array_fields);
            }
            // Fall back to annotated value_type (e.g. ---@type string[])
            if self.ir.table(table_idx).value_type.is_some() {
                return self.ir.element_under(table_idx, KeyKinds::LIST);
            }
            // Table found but no element info — fall through to resolve_expr
            // so annotated types (e.g. @type (string|number)[]) are used
        }
        // Resolve expression type for annotated variables and field accesses
        match self.resolve_expr(expr_id)? {
            ValueType::Table(Some(idx)) => {
                let array_fields: Vec<ExprId> = self.ir.table(idx).array_fields.clone();
                if !array_fields.is_empty() {
                    return self.positional_element_type(idx, &array_fields);
                }
                if let Some(vt) = self.ir.element_under(idx, KeyKinds::LIST) {
                    return Some(vt);
                }
                // Table written by bracket assignments or element-storing calls
                // whose value_type hasn't been set yet (infer_bracket_field_types
                // runs later in the fixpoint loop): read the written values now,
                // so generic binding (e.g. table<T,R> overload params) can extract
                // the value type. Bracket values keep their exact type — generic
                // binding benefits from exact types rather than broadened categories.
                self.written_element_type(idx, true, KeyKinds::LIST)?
            }
            // A list carried across files inline (`TableShape` container).
            ValueType::TableShape(shape) => shape.element_under(KeyKinds::LIST),
            // Union of array types: e.g. string[] | ItemKey[] → string | ItemKey.
            // An intersection contributes its array facet (`V[] & {[K]: V}`).
            ValueType::Union(members) | ValueType::Intersection(members) => {
                let mut elem_types: Vec<ValueType> = Vec::new();
                for member in &members {
                    let vt = match member {
                        ValueType::Table(Some(idx)) if !self.table(*idx).is_explicit_map => self.ir.element_under(*idx, KeyKinds::LIST),
                        ValueType::TableShape(shape) if !shape.is_map() || shape.elements_by_key.is_some() => shape.element_under(KeyKinds::LIST),
                        _ => None,
                    };
                    if let Some(vt) = vt
                        && !self.is_structurally_duplicate_type(&elem_types, &vt) {
                            elem_types.push(vt);
                        }
                }
                if !elem_types.is_empty() {
                    Self::union_of(elem_types)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// The body of the parameterized `@alias` `base` (local first, then external,
    /// unless `annotation_names_ext_first`) with `args` substituted for its type
    /// params, when the arity matches.
    pub(super) fn expand_parameterized_alias(&self, base: &str, args: &[AnnotationType]) -> Option<AnnotationType> {
        let (local, ext) = (&self.ir.parameterized_aliases, &self.ir.ext.parameterized_aliases);
        let (first, second) = if self.annotation_names_ext_first { (ext, local) } else { (local, ext) };
        let (type_params, body) = first.get(base).or_else(|| second.get(base))?;
        (type_params.len() == args.len())
            .then(|| crate::annotations::substitute_alias_type_params(body, type_params, args))
    }

    /// Table indices a `table<K, V>`-shaped param binds from: every table member
    /// of a union, but only the explicit-map facets of an intersection when it
    /// has any — its array facet (also keyed, by `number`) is a sibling `V[]`
    /// part's.
    fn map_facet_table_indices(&self, arg_type: &ValueType) -> Vec<TableIndex> {
        let ValueType::Intersection(members) = arg_type else {
            return super::table_indices_from_type(arg_type);
        };
        let all: Vec<TableIndex> = members.iter().flat_map(super::table_indices_from_type).collect();
        let maps: Vec<TableIndex> = all.iter().copied()
            .filter(|&ti| self.table(ti).is_explicit_map)
            .collect();
        if maps.is_empty() { all } else { maps }
    }

    /// The key and element types a loop over table `idx` meets (`pairs`): its elements',
    /// and those of its named fields when it has both (`Ir::holds_fields_and_elements`).
    pub(super) fn iterated_types(&mut self, idx: TableIndex) -> (Option<ValueType>, Option<ValueType>) {
        let t = self.ir.table(idx);
        let (key, value) = (t.key_type.clone(), t.value_type.clone());
        if !self.ir.holds_fields_and_elements(idx) {
            return (key, value);
        }
        let fields = self.record_field_types(idx);
        (
            key.map(|key| ValueType::make_union(vec![key, ValueType::String(None)])),
            value.map(|value| ValueType::make_union(std::iter::once(value).chain(fields).collect())),
        )
    }

    /// [`Self::iterated_types`] for a loop whose iterator was called before the table, or
    /// that the writes into it type nothing (`for _, v in pairs(t) do t[v] = v end`), was
    /// known: a record's fields' then, which a loop over its list elements (`list_only`)
    /// doesn't meet.
    pub(super) fn settled_loop_types(&mut self, idx: TableIndex, list_only: bool) -> (Option<ValueType>, Option<ValueType>) {
        if list_only {
            return (self.ir.table(idx).key_type.clone(), self.ir.element_under(idx, KeyKinds::LIST));
        }
        let types = self.iterated_types(idx);
        if types.0.is_some() || types.1.is_some()
            || !self.elements_settled
            || self.ir.table(idx).fields.is_empty()
        {
            return types;
        }
        (Some(ValueType::String(None)), Self::union_of(self.record_field_types(idx)))
    }

    /// [`Self::map_facet_table_indices`] for the containers carried across
    /// files inline (`TableShape`): their (key, value) types.
    fn map_facet_shape_types(arg_type: &ValueType) -> Vec<(ValueType, ValueType)> {
        let mut shapes = Vec::new();
        arg_type.collect_shape_containers(&mut shapes);
        if matches!(arg_type, ValueType::Intersection(_)) && shapes.iter().any(|s| s.is_map()) {
            shapes.retain(|s| s.is_map());
        }
        // A container holding named fields as well iterates those too.
        let mut out: Vec<(ValueType, ValueType)> = shapes.iter()
            .filter_map(|s| {
                let (k, v) = s.container_types()?;
                if s.fields.is_empty() {
                    return Some((k, v.clone()));
                }
                let values = s.fields.iter().map(|(_, ty)| ty.clone()).chain(std::iter::once(v.clone())).collect();
                Some((ValueType::make_union(vec![k, ValueType::String(None)]), ValueType::make_union(values)))
            })
            .collect();
        // A record, as a struct-like table: string keys, its fields' values.
        if out.is_empty() {
            fn records<'a>(ty: &'a ValueType, out: &mut Vec<&'a crate::types::TableShape>) {
                match ty {
                    ValueType::TableShape(shape) if shape.value_type.is_none() && !shape.fields.is_empty() => out.push(shape),
                    ValueType::Union(members) => members.iter().for_each(|m| records(m, out)),
                    _ => {}
                }
            }
            let mut found = Vec::new();
            records(arg_type, &mut found);
            out.extend(found.into_iter().map(|shape| (
                ValueType::String(None),
                ValueType::make_union(shape.fields.iter().map(|(_, ty)| ty.clone()).collect()),
            )));
        }
        out
    }

    /// A named field's contribution to a struct-like table's value type: its
    /// annotation (`---@type T` on a constructor entry, a class `@field`), else its
    /// value's type. A placeholder `any` annotation defers to the value, which
    /// refines it (`ctor_placeholder_fields`).
    pub(super) fn field_value_type(&mut self, expr: ExprId, annotation: Option<ValueType>) -> Option<ValueType> {
        annotation.filter(|a| !matches!(a, ValueType::Any)).or_else(|| self.resolve_expr(expr))
    }

    pub(super) fn union_of(types: Vec<ValueType>) -> Option<ValueType> {
        match types.len() {
            0 => None,
            1 => types.into_iter().next(),
            _ => {
                let mut iter = types.into_iter();
                let mut result = iter.next().unwrap();
                for vt in iter {
                    result = ValueType::union(result, vt);
                }
                Some(result)
            }
        }
    }

    /// Check all type names in an AnnotationType against known classes/aliases.
    /// Find the byte range of the Nth `---@annotation` comment token containing a specific substring.
    pub fn find_nth_annotation_comment_range(root: SyntaxNode<'_>, annotation_prefix: &str, name_hint: &str, n: u32) -> Option<(u32, u32)> {
        let mut count = 0u32;
        for event in root.descendants_with_tokens() {
            let NodeOrToken::Token(tok) = event else { continue };
            if tok.kind() != SyntaxKind::Comment { continue; }
            let text = tok.text();
            if Self::comment_is_tag(text, annotation_prefix) && Self::contains_word(text, name_hint) {
                count += 1;
                if count == n {
                    let r = tok.text_range();
                    return Some((u32::from(r.start()), u32::from(r.end())));
                }
            }
        }
        None
    }

    /// Check if a comment starts with a given `---@tag` prefix, also matching
    /// the `--- @tag` (space after `---`) variant that
    /// `collect_preceding_annotation_ranges` and `extract_annotations` both accept.
    /// Works for both bare tags (`"---@param"`) and full annotation prefixes
    /// (`"---@class ClassName"`). Zero-allocation.
    pub fn comment_is_tag(text: &str, tag: &str) -> bool {
        text.starts_with(tag)
            || (text.starts_with("--- @") && text[5..].starts_with(&tag[4..]))
    }

    /// Check whether `word` appears in `text` as a whole word (not as a substring
    /// of a longer identifier).  Boundaries are any non-alphanumeric, non-`_` char,
    /// or start/end of string. Alphanumeric is Unicode-aware, as annotation names
    /// are: `Окно` is not a whole word inside `БОкно`.
    pub fn contains_word(text: &str, word: &str) -> bool {
        let Some(first) = word.chars().next() else { return false };
        let is_word_char = |c: char| c.is_alphanumeric() || c == '_';
        let mut start = 0;
        while let Some(pos) = text[start..].find(word) {
            let abs = start + pos;
            let before_ok = !text[..abs].chars().next_back().is_some_and(is_word_char);
            let after_ok = !text[abs + word.len()..].chars().next().is_some_and(is_word_char);
            if before_ok && after_ok {
                return true;
            }
            // Step past the match's first character, not its first byte: a
            // multi-byte first character would leave `start` mid-character.
            start = abs + first.len_utf8();
        }
        false
    }

    pub fn find_field_comment_range(root: SyntaxNode<'_>, class_name: &str, field_name: &str, second: bool) -> Option<(u32, u32)> {
        let target = format!("---@field {}", field_name);
        let target_vis = [
            format!("---@field private {}", field_name),
            format!("---@field protected {}", field_name),
            format!("---@field public {}", field_name),
        ];
        let mut in_class = false;
        let mut count = 0u32;
        for event in root.descendants_with_tokens() {
            let NodeOrToken::Token(tok) = event else { continue };
            if tok.kind() != SyntaxKind::Comment { continue; }
            let text = tok.text();
            if let Some(after) = text.strip_prefix("---@class ")
                .or_else(|| text.strip_prefix("--- @class "))
            {
                let after = crate::annotations::strip_class_modifier(after);
                let parsed_name = after.split(|c: char| c.is_whitespace() || c == '<' || c == ':')
                    .next().unwrap_or("");
                in_class = parsed_name == class_name;
                continue;
            }
            if in_class && Self::comment_is_tag(text, "---@class") {
                in_class = false; // different class
                continue;
            }
            if in_class {
                let matches = Self::comment_is_tag(text, &target) || target_vis.iter().any(|t| Self::comment_is_tag(text, t.as_str()));
                if matches {
                    count += 1;
                    if (second && count >= 2) || (!second && count >= 1) {
                        let r = tok.text_range();
                        return Some((u32::from(r.start()), u32::from(r.end())));
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::AnalysisConfig;
    use crate::pre_globals::PreResolvedGlobals;

    /// A failed match whose first character is multi-byte steps over the whole
    /// character: `Окно` inside `Frame_Окно` fails the boundary check, and the
    /// search resumes after `О`, not inside it.
    #[test]
    fn contains_word_steps_over_multibyte_characters() {
        assert!(Analysis::contains_word("---@class Frame_Окно : Окно", "Окно"));
        assert!(!Analysis::contains_word("---@class Frame_Окно", "Окно"));
        assert!(Analysis::contains_word("---@generic T日本, 日本", "日本"));
        assert!(!Analysis::contains_word("---@generic 𝔸𝔸", "𝔸"));
        assert!(Analysis::contains_word("---@param 𝔸 𝔸𝔸", "𝔸"));
        // A match overlapping a failed one is still found.
        assert!(Analysis::contains_word("ba.a.a", "a.a"));
        assert!(Analysis::contains_word("БЖ.Ж.Ж", "Ж.Ж"));
        assert!(!Analysis::contains_word("anything", ""));
    }

    /// Word boundaries are Unicode-aware, as annotation names are.
    #[test]
    fn contains_word_boundaries_are_unicode_aware() {
        assert!(!Analysis::contains_word("---@param БОкно string", "Окно"));
        assert!(!Analysis::contains_word("---@param Окноы string", "Окно"));
        assert!(Analysis::contains_word("---@param Окно string", "Окно"));
        assert!(Analysis::contains_word("---@param Окно—string", "Окно"));
        assert!(!Analysis::contains_word("---@param éx string", "x"));
        assert!(!Analysis::contains_word("---@param xé string", "x"));
    }

    fn diagnostics(src: &str) -> Vec<crate::diagnostics::WowDiagnostic> {
        let tree = crate::syntax::parser::Parser::new(src).parse();
        let mut analysis = Analysis::new_with_tree(&tree, Arc::new(PreResolvedGlobals::empty()), AnalysisConfig::default());
        analysis.resolve_types();
        analysis.into_result().run_diagnostics(&tree)
    }

    /// A class with a non-ASCII name inheriting an undefined non-ASCII parent
    /// reports the parent on its `@class` line.
    #[test]
    fn non_ascii_class_parent_is_reported() {
        let diags = diagnostics("---@class Frame_Окно : Окно\nlocal x = 1\n");
        let d = diags.iter().find(|d| d.code == "undefined-doc-class").expect("undefined-doc-class");
        assert_eq!(d.start, 0);
    }

    /// An undefined `@param` type is reported on its own parameter's line, not on
    /// an earlier one whose name merely ends with the same letters.
    #[test]
    fn non_ascii_param_diagnostic_anchors_on_its_own_line() {
        let src = "---@param БОкно string\n---@param Окно НетТакогоТипа\nlocal function f(БОкно, Окно) return БОкно, Окно end\nf()\n";
        let diags = diagnostics(src);
        let d = diags.iter().find(|d| d.code == "undefined-doc-name").expect("undefined-doc-name");
        assert_eq!(d.start, src.find("---@param Окно").unwrap());
    }
}
