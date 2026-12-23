use super::*;

impl AnalysisResult {
    pub fn hover_at(&self, tree: &SyntaxTree, offset: u32) -> Option<HoverResult> {
        let _secrecy = self.secrecy_display_at(offset);
        // Compute enclosing class for visibility filtering in hover tooltips
        let enclosing_class = {
            let text_size = TextSize::from(offset);
            let node = SyntaxNode::new_root(tree).token_at_offset(text_size)
                .right_biased()
                .and_then(|t| t.parent());
            node.and_then(|n| self.find_enclosing_class(&n))
        };
        // A field an inline `TableShape` member of its receiver declares (the
        // shape of a generic's binding harvested from another file, `Defaults &
        // AceDBObject-3.0`) reads as the access resolves, which a class member's
        // bare `table` of the same name doesn't widen. A union receiver reads as
        // in the shapes' own file, through the field-chain path below.
        let shape_field = self.shape_field_hover_at(offset);
        if let Some((field_name, field_ty, true)) = &shape_field
            && !matches!(field_ty, ValueType::Function(_))
        {
            return Some(HoverResult {
                type_str: format!("(field) {}: {}", field_name, self.format_type(field_ty)),
                doc: self.doc_for_type(field_ty),
            });
        }
        // Try field access first (e.g. "GetText" in Inbox.GetText) so that
        // a same-named global doesn't shadow the field result.
        if let Some((table_idx, field_name, expr_id, access_kind, receiver_tables)) = self.resolve_field_chain_at(tree, offset) {
            let is_g_env = self.ir.is_global_env(table_idx);
            // A global `_G.X` reads (`_G` has no field of its own by that name) has
            // the type its reads do, not always its last value's: a `nil` written to
            // a global a stub declares leaves it the stub's.
            let g_global = (is_g_env && self.get_field(table_idx, &field_name).is_none())
                .then(|| self.resolve_global_symbol_type(&field_name))
                .flatten();
            // Try to resolve the field's type for function detection: a slot's
            // harvested function is the function its files write there.
            let resolved_type = g_global.or_else(|| self.resolve_expr_type(expr_id)).filter(|ty| !matches!(ty, ValueType::Any)).or_else(|| {
                self.get_field(table_idx, &field_name)
                    .and_then(|fi| fi.annotation.clone())
                    .filter(|ty| matches!(ty, ValueType::Function(Some(_))))
            }).or_else(|| self.resolve_expr_type(expr_id));
            let is_func = matches!(&resolved_type, Some(ValueType::Function(Some(_))));
            // A method on what files define through a call's object is the object's
            // class's (`keep_call_field_methods`).
            let table_name = self.table(table_idx).class_name.clone().or_else(|| {
                self.ir.is_call_object_members(table_idx).then(|| receiver_tables.iter()
                    .find_map(|&t| self.table(t).class_name.clone()))
                    .flatten()
            });
            let sep = match access_kind {
                FieldAccessKind::Colon => ":",
                FieldAccessKind::Dot => ".",
            };

            if is_func
                && let Some(ValueType::Function(Some(func_idx))) = &resolved_type {
                    let _call_secrecy = self.secrecy_display_for_function(*func_idx, self.call_expr_for_callee_at(tree, offset));
                    let skip_self = access_kind == FieldAccessKind::Colon;
                    let qualified_name = if is_g_env {
                        field_name.clone()
                    } else {
                        match &table_name {
                            Some(tname) => format!("{}{}{}", tname, sep, field_name),
                            None => field_name.clone(),
                        }
                    };
                    let kind_label = if is_g_env { "global" } else if access_kind == FieldAccessKind::Colon { "method" } else { "field" };
                    // For a method/field on a parameterized-class receiver, look up
                    // the class type-param substitution (e.g. `T → string`) recorded
                    // at call resolution, keyed by this method-name token's range,
                    // so the displayed signature shows concrete bound types.
                    let subs = self.method_name_range_at(tree, offset)
                        .and_then(|r| self.method_decl_subs.get(&r));
                    let mut type_str = format!("({}) {}", kind_label, self.format_function_decl(*func_idx, &qualified_name, skip_self, subs));
                    // A function-typed `@field` (`@field OnClick fun(self)`) keeps
                    // its description above the function's own doc.
                    let field_desc = self.get_field(table_idx, &field_name)
                        .and_then(|fi| fi.description.as_deref())
                        .or_else(|| self.field_description(table_idx, &field_name));
                    let mut doc = join_docs(field_desc.map(str::to_string), self.format_function_doc(*func_idx));
                    // When the receiver is a union type, collect additional function
                    // signatures from other union members for the hover display.
                    if !is_g_env && receiver_tables.len() > 1 {
                        // What each member resolves the method to — not each of its
                        // ancestors' own definitions, which include ones an override
                        // shadows (`Region:Hide` under `Frame:Hide`). Dedupe by
                        // resolved function: an inherited method (e.g. a widget
                        // method defined on `Frame`) is reachable through every
                        // union member that inherits it. Show each distinct
                        // signature only once.
                        let mut seen_funcs: HashSet<FunctionIndex> = HashSet::from_iter([*func_idx]);
                        let all_fields = receiver_tables.iter()
                            .filter_map(|&t| self.get_field(t, &field_name).map(|fi| (t, fi.expr)));
                        for (alt_table_idx, alt_expr_id) in all_fields {
                            if alt_table_idx == table_idx { continue; }
                            // The class of a global's call and what files define on
                            // that global are one object, already shown.
                            if self.ir.ext.is_call_global_instance(alt_table_idx)
                                && !self.ir.ext.is_call_global_instance(table_idx) { continue; }
                            let Some(ValueType::Function(Some(alt_func_idx))) = self.resolve_expr_type(alt_expr_id) else { continue };
                            if !seen_funcs.insert(alt_func_idx) { continue; }
                            let alt_name = self.table(alt_table_idx).class_name.as_ref()
                                .map(|n| format!("{}{}{}", n, sep, field_name))
                                .unwrap_or_else(|| field_name.clone());
                            type_str.push_str(&format!("\n({}) {}", kind_label,
                                self.format_function_decl(alt_func_idx, &alt_name, skip_self, None)));
                            if let Some(alt_doc) = self.format_function_doc(alt_func_idx) {
                                doc = HoverDoc::join(doc.into_iter().chain([alt_doc]), "\n\n---\n\n");
                            }
                        }
                    }
                    return Some(HoverResult { type_str, doc });
                }

            if self.get_field(table_idx, &field_name).is_some() {
                let _field_secrecy = self.secrecy_display_for_tables(&receiver_tables, Some(offset));
                return self.field_info_hover((table_idx, &field_name), expr_id, resolved_type, enclosing_class, Some((tree, offset)));
            }
            if let Some(resolved) = resolved_type {
                let type_args = self.get_type_args_for_expr(expr_id);
                let formatted = self.format_type(&resolved);
                let formatted = self.append_type_args_to_class(&formatted, &resolved, &type_args);
                let label = if is_g_env { "global" } else { "field" };
                let mut type_str = format!("({}) {}: {}", label, field_name, formatted);
                let doc = self.doc_for_type(&resolved);
                let doc = if let ValueType::Table(Some(table_idx)) = &resolved {
                    self.append_call_hover(*table_idx, &mut type_str, doc)
                } else {
                    doc
                };
                return Some(HoverResult { type_str, doc });
            }
        }
        // Fields the class-field chain above has no `FieldInfo` for: one carried
        // cross-file by an inline `TableShape` member (e.g. `dropdown.DropDown`
        // where `dropdown: Frame & { DropDown: ... }`, no arena `TableIndex`), or a
        // dot access on a typed map (`keys.realm` where `keys: table<K, V>`, which
        // reads the map's value type).
        if let Some((field_name, field_ty)) = shape_field.map(|(name, ty, _)| (name, ty)).or_else(|| self.map_value_hover_at(offset)) {
            let formatted = self.format_type(&field_ty);
            return Some(HoverResult {
                type_str: format!("(field) {}: {}", field_name, formatted),
                doc: self.doc_for_type(&field_ty),
            });
        }
        // Check for @accessor token hover (e.g. __private in Widget.__private:Method)
        if let Some(result) = self.accessor_hover_at(tree, offset, enclosing_class) {
            return Some(result);
        }
        if Self::is_field_position(tree, offset) && !self.is_g_dot_field(tree, offset) {
            return self.unresolved_field_hover_at(tree, offset);
        }
        // Try varargs hover (... in expressions or parameter lists)
        if let Some(result) = self.varargs_hover_at(tree, offset) {
            return Some(result);
        }
        // Try table constructor field before symbol lookup, so that a same-named
        // global doesn't shadow the field result (e.g. `{ ARMOR = expr }` where
        // ARMOR is also a global string).
        if let Some((field_name, field_info)) = self.find_constructor_field_at(tree, offset) {
            if let Some(ref text) = field_info.annotation_text {
                let expansion = field_info.annotation_type_raw.as_ref()
                    .and_then(|raw| self.expand_alias_fun_signature(raw));
                let type_str = match expansion {
                    Some(exp) => format!("(field) {}: {}\n  = {}", field_name, text, exp),
                    None => format!("(field) {}: {}", field_name, text),
                };
                return Some(HoverResult { type_str, doc: None });
            }
            let type_str = format!("(field) {}: {}", field_name, self.format_field_type(&field_info, 0));
            return Some(HoverResult { type_str, doc: None });
        }
        if let Some((symbol_idx, name, token_start)) = self.find_symbol_at(tree, offset) {
            let symbol = self.sym(symbol_idx);
            let is_param = self.is_param_symbol(symbol_idx);
            // Resolve the type at this reference using shared version-selection logic;
            // one nothing types, read where `type(x) == "T"` holds, is a `T`.
            let resolved = self.symbol_resolved_type_at(symbol_idx, token_start).or_else(|| {
                let scope_idx = self.scope_at_offset(offset)?;
                let read = symbol_idx.is_external() || self.symbol_version_at.contains_key(&token_start);
                (read && !self.is_narrowing_overridden_at(symbol_idx, scope_idx, offset))
                    .then(|| self.get_type_filtering_at(symbol_idx, scope_idx, offset))
                    .flatten()
            });
            // Determine kind prefix
            let kind = if symbol_idx.is_external() {
                "global"
            } else if symbol.scope_idx == ScopeIndex(0) {
                let def_start = symbol.versions.first().map(|v| v.def_node.start).unwrap_or(0);
                if self.is_local_declaration_site(tree, def_start) { "local" } else { "global" }
            } else if is_param {
                "param"
            } else {
                "local"
            };
            if let Some(resolved) = resolved {
                let ver_idx = self.symbol_version_at.get(&token_start)
                    .or_else(|| self.ir.repeated_param_versions.get(&token_start))
                    .copied().unwrap_or(0);
                // A token with no `symbol_version_at` entry is a declaration /
                // assignment target, not a use. Guard-based narrowing (e.g.
                // `if not x then return end`) is recorded scope-wide but textually
                // follows the declaration, so it must not apply at the declaration
                // site. Skipping `narrow_type_for_display` here keeps a guarded local
                // (or param) showing its declared, un-narrowed type at the line where
                // it is introduced — matching sibling multi-return values, which are
                // narrowed via position-aware versions and already show the
                // un-narrowed type there.
                let is_decl_site = !symbol_idx.is_external()
                    && !self.symbol_version_at.contains_key(&token_start);
                let display_type = if is_decl_site {
                    None
                } else {
                    self.narrow_type_for_display(resolved, symbol_idx, offset)
                };
                let display_ref = display_type.as_ref().unwrap_or(resolved);
                // A parameter's own `@param` description leads its doc.
                let param_desc = if kind == "param" { self.find_param_description(symbol_idx) } else { None };
                let doc = join_docs(param_desc.clone(), self.doc_for_type(display_ref));
                // A param whose annotation is a function-typed alias (e.g.
                // `@param cb MyFuncType` where `MyFuncType = fun(...)`) is
                // materialized to a concrete Function for type-checking, but its
                // hover should keep showing the alias name + expanded signature
                // (handled by the param-annotation block below), not the bare
                // `function name(...)` form. A direct `fun(...)` annotation is
                // excluded so it still renders as `function name(...)`.
                let is_fun_alias_param = kind == "param" && ver_idx == 0 && display_type.is_none()
                    && self.find_param_annotation_raw(symbol_idx).is_some_and(|raw| {
                        !matches!(raw, crate::annotations::AnnotationType::Fun(..))
                            && self.expand_alias_fun_signature(raw).is_some()
                    });
                // Declaration-style for functions
                if !is_fun_alias_param
                    && let ValueType::Function(Some(func_idx)) = display_ref {
                    let _call_secrecy = self.secrecy_display_for_function(*func_idx, self.call_expr_for_callee_at(tree, offset));
                    // Re-derived under the guard on purpose: `doc_for_type` reads
                    // the display context to drop predicates the surrounding
                    // context guards clear, so the copy above was built without it.
                    let doc = join_docs(param_desc, self.doc_for_type(display_ref));
                    let type_str = format!("({}) {}", kind, self.format_function_decl(*func_idx, &name, false, None));
                    return Some(HoverResult { type_str, doc });
                }
                // For params at declaration (not narrowed/reassigned), prefer annotation text
                if kind == "param" && ver_idx == 0 && display_type.is_none()
                    && let Some(ann_text) = self.find_param_annotation_text(symbol_idx) {
                        let optional = self.is_param_optional(symbol_idx) || display_ref.contains_nil();
                        let suffix = if optional { "?" } else { "" };
                        let value_suffix = self.get_string_value(symbol_idx, token_start)
                            .map(|s| format!(" = \"{}\"", s))
                            .or_else(|| self.get_number_value(symbol_idx, token_start)
                                .map(|n| format!(" = {}", n)))
                            .unwrap_or_default();
                        let expansion = self.find_param_annotation_raw(symbol_idx)
                            .and_then(|raw| self.expand_alias_fun_signature(raw));
                        let type_str = match expansion {
                            Some(exp) => format!("({}) {}: {}{}{}\n  = {}", kind, name, ann_text, suffix, value_suffix, exp),
                            None => format!("({}) {}: {}{}{}", kind, name, ann_text, suffix, value_suffix),
                        };
                        return Some(HoverResult { type_str, doc });
                    }
                // For locals assigned from event params (e.g. `local e = event`),
                // show the event type alias (e.g. "WowEvent") instead of "string".
                if !symbol_idx.is_external() && display_type.is_none()
                    && let Some(alias) = self.ir.event_type_display.get(&(symbol_idx, ver_idx))
                {
                    let type_str = format!("({}) {}: {}", kind, name, alias);
                    return Some(HoverResult { type_str, doc });
                }
                // For params that are optional or accept nil, strip nil and show ? suffix.
                // Only check contains_nil() — not is_param_optional() — so that
                // narrowed types (e.g. inside `x and abs(x)`) display without `?`.
                let (final_type, optional_suffix) = if kind == "param" && display_ref.contains_nil() {
                    let stripped = display_ref.strip_nil();
                    if matches!(stripped, ValueType::Nil)
                        || matches!(&stripped, ValueType::Union(v) if v.is_empty())
                    {
                        // Type was only nil (stripped result is nil or never) — don't strip, show as-is
                        (None, "")
                    } else {
                        (Some(stripped), "?")
                    }
                } else {
                    (None, "")
                };
                let type_to_format = final_type.as_ref().unwrap_or(display_ref);
                let value_suffix = self.get_string_value(symbol_idx, token_start)
                    .map(|s| format!(" = \"{}\"", s))
                    .or_else(|| self.get_number_value(symbol_idx, token_start)
                        .map(|n| format!(" = {}", n)))
                    .unwrap_or_default();
                // For tables mutated via bracket assignment, show the constructor's
                // initial element type rather than the post-mutation type.
                let formatted = self.initial_array_display(type_to_format)
                    .unwrap_or_else(|| {
                        // Also viewed from inside the variable's own class, as
                        // access.rs and `x.` completion judge it.
                        let own_class = self.variable_own_class(symbol_idx, &name);
                        let f = self.format_type_accessible(type_to_format, &[enclosing_class, own_class]);
                        let type_args = self.get_symbol_type_args(symbol_idx, token_start);
                        self.append_type_args_to_class(&f, type_to_format, &type_args)
                    });
                let mut type_str = format!("({}) {}: {}{}{}", kind, name, formatted, optional_suffix, value_suffix);
                let doc = if let ValueType::Table(Some(table_idx)) = type_to_format {
                    self.append_call_hover(*table_idx, &mut type_str, doc)
                } else {
                    doc
                };
                return Some(HoverResult { type_str, doc });
            }
            return Some(HoverResult { type_str: format!("({}) {}: ?", kind, name), doc: None });
        }
        // Try expression string hover (e.g. hovering over "scanProgress" in Publisher([[scanProgress == 1]]))
        if let Some(result) = self.expression_hover_at(tree, offset) {
            return Some(result);
        }
        // Try event string hover (e.g. hovering over "ENCOUNTER_END" in RegisterEvent("ENCOUNTER_END"))
        if let Some(result) = self.event_string_hover_at(tree, offset) {
            return Some(result);
        }
        // Try `keyof X` string hover (e.g. hovering over "doThing" in RegisterEvent("EVENT", "doThing"))
        if let Some(result) = self.keyof_string_hover_at(tree, offset) {
            return Some(result);
        }
        // What the name in a `---@see Name` refers to
        if let Some(result) = self.see_hover_at(tree, offset) {
            return Some(result);
        }
        // Try annotation class/alias name hover (e.g. hovering over "osdateparam" in ---@type osdateparam)
        if let Some(result) = self.annotation_name_hover_at(tree, offset) {
            return Some(result);
        }
        None
    }

    /// The hover of a table's field, whose value is `expr_id`, a `resolved_type`,
    /// seen from inside `enclosing_class`: at the `access` to it, or named outside
    /// of one.
    pub(super) fn field_info_hover(
        &self,
        (table_idx, field_name): (TableIndex, &str),
        expr_id: ExprId,
        resolved_type: Option<ValueType>,
        enclosing_class: Option<TableIndex>,
        access: Option<(&SyntaxTree, u32)>,
    ) -> Option<HoverResult> {
        let field_info = self.get_field(table_idx, field_name)?;
        let bound = access.and_then(|(_, offset)| self.bound_class_param_field_at(offset, field_info.annotation.as_ref()?));
        let (formatted, effective_type, has_annotation) = {
            if let Some(bound) = bound {
                // A generic class's field read through a receiver binding its
                // params (`box.value` on `Box<number>`) shows the bound type.
                (self.format_type_accessible(&bound, &[enclosing_class]), Some(bound), true)
            } else if let Some(ref text) = field_info.annotation_text {
                let expansion = field_info.annotation_type_raw.as_ref()
                    .and_then(|raw| self.expand_alias_fun_signature(raw));
                let s = match expansion {
                    Some(exp) => format!("{}\n  = {}", text, exp),
                    None => text.clone(),
                };
                (s, resolved_type.clone(), true)
            } else if field_info.lateinit {
                // Lateinit fields use compact format so "!" appears cleanly after the type name
                (self.format_field_type(field_info, 0), resolved_type.clone(), true)
            } else if let Some(ref ann) = field_info.annotation {
                // An `Any` field annotation is a placeholder (scan-injected
                // existence-only self-field, inherited-parent `Any`). Refine
                // it from the field's own assignment exprs — matching the
                // diagnostics engine — so hover shows the concrete assigned
                // type instead of a bare `any`. (Can't use `resolved_type`
                // here: resolve_field_chain_at reports the field's placeholder
                // definition expr, which is the `Any` itself.)
                if matches!(ann, ValueType::Any)
                    && let Some(refined) = self.refine_any_field_type(field_info)
                {
                    (self.format_type_accessible(&refined, &[enclosing_class]), Some(refined), false)
                } else if matches!(ann, ValueType::Any)
                    && let Some(listed) = self.ir.listed_field_type(table_idx, field_name)
                {
                    // What a read of the field gives, where nothing in this file read it.
                    (self.format_type_accessible(&listed, &[enclosing_class]), Some(listed), false)
                } else if let Some(enriched) = self.enrich_class_field(field_info, ann) {
                    // A class annotation the cross-file funcall scanner gave a
                    // `self.field = Lib("X"):New(...)` idiom field; in the
                    // defining file, enrich to the generic's bound intersection
                    // (typed default-section shapes) — see `enrich_class_field`.
                    (self.format_type_accessible(&enriched, &[enclosing_class]), Some(enriched), false)
                } else {
                    // A generic class read with its args (`Box<number>`), as a
                    // local of that type shows.
                    let formatted = self.format_type_accessible(ann, &[enclosing_class]);
                    let type_args = access.into_iter()
                        .flat_map(|(_, offset)| self.ir.field_access_exprs_at(offset))
                        .map(|(eid, _)| self.get_type_args_for_expr(eid))
                        .find(|args| !args.is_empty())
                        .unwrap_or_default();
                    (self.append_type_args_to_class(&formatted, ann, &type_args), Some(ann.clone()), true)
                }
            } else if let Some(written) = access
                    .and_then(|(tree, offset)| SyntaxNode::new_root(tree).token_at_offset(TextSize::from(offset)).right_biased())
                .and_then(|token| self.written_over_placeholder(u32::from(token.text_range().start()), field_info))
            {
                let s = self.format_type_accessible(&written, &[enclosing_class]);
                (s, Some(written), false)
            } else if let Some(listed) = self.ir.listed_field_type(table_idx, field_name) {
                // What a read of the field gives, where nothing in this file read it.
                (self.format_type_accessible(&listed, &[enclosing_class]), Some(listed), false)
            } else {
                let (exprs, skip_primary) = self.field_union_exprs(field_info);
                let mut types: Vec<ValueType> = Vec::new();
                let mut has_unresolvable = false;
                for eid in exprs {
                    if let Some(vt) = self.resolve_expr_type(eid).map(|vt| self.own_write_type(field_info, vt)) {
                        if !types.contains(&vt) {
                            types.push(vt);
                        }
                    } else {
                        has_unresolvable = true;
                    }
                }
                // If the primary was a nil placeholder (skipped) and
                // any reassignment couldn't be resolved, the field
                // could hold any type — widen to Any.
                if has_unresolvable && skip_primary
                    && !types.contains(&ValueType::Any)
                {
                    types.push(ValueType::Any);
                }
                if types.is_empty() {
                    ("?".to_string(), None, false)
                } else {
                    let unified = ValueType::make_union(self.ir.collapse_subset_tables(types));
                    let s = self.format_type_accessible(&unified, &[enclosing_class]);
                    (s, Some(unified), false)
                }
            }
        };
        let formatted = if !has_annotation {
            let mut type_args = self.get_type_args_for_expr(expr_id);
            if type_args.is_empty() {
                if let Some(args) = self.call_type_args.get(&field_info.expr) {
                    type_args = args.clone();
                }
                if type_args.is_empty() {
                    for &extra in &field_info.extra_exprs {
                        if let Some(args) = self.call_type_args.get(&extra) {
                            type_args = args.clone();
                            break;
                        }
                    }
                }
            }
            if let Some(ref rt) = effective_type {
                self.append_type_args_to_class(&formatted, rt, &type_args)
            } else {
                formatted
            }
        } else {
            formatted
        };
        let mut type_str = format!("(field) {}: {}", field_name, formatted);
        if self.table(table_idx).enum_kind.is_enum()
            && let Some(val) = self.get_field_literal_value(field_info)
        {
            type_str.push_str(&format!(" = {}", val));
        }
        // The field's own `@field` description first, then its type's doc.
        let field_desc = field_info.description.as_deref()
            .or_else(|| self.field_description(table_idx, field_name))
            .map(str::to_string);
        let doc = join_docs(field_desc, effective_type.as_ref().and_then(|r| self.doc_for_type(r)));
        let doc = if let Some(ValueType::Table(Some(table_idx))) = &effective_type {
            self.append_call_hover(*table_idx, &mut type_str, doc)
        } else {
            doc
        };
        Some(HoverResult { type_str, doc })
    }

    /// Hover on a class or alias name inside an annotation comment.
    pub(super) fn annotation_name_hover_at(&self, tree: &SyntaxTree, offset: u32) -> Option<HoverResult> {
        let word = self.annotation_word_at(tree, offset)?;
        self.type_name_hover(&word)
    }

    /// The hover for a class or alias name, as hovering it in an annotation
    /// (`---@type Name`) shows it. Serves the JetBrains plugin's clickable hover
    /// types (`wowlua/typeHover`), which open a type's hover from another's.
    pub fn type_name_hover(&self, word: &str) -> Option<HoverResult> {
        // Check classes (local + external)
        if let Some(&table_idx) = self.ir.classes.get(word) {
            let table = self.table(table_idx);
            let has_fields = !table.fields.is_empty() || !table.parent_classes.is_empty();
            let prefix = if table.is_key_enum { "(enum key)" } else if table.enum_kind.is_enum() { "(enum)" } else { "(class)" };
            let type_str = if has_fields {
                format!("{} {}", prefix, self.format_type_accessible(&ValueType::Table(Some(table_idx)), &[]))
            } else {
                format!("{} {}", prefix, word)
            };
            let doc = self.format_class_doc(table_idx);
            return Some(HoverResult { type_str, doc });
        }
        // Check aliases (local + external)
        if let Some(vt) = self.ir.aliases.get(word).or_else(|| self.ir.ext.aliases.get(word)) {
            // Prefer the raw `fun(...)` form from `alias_fun_types` over the resolved
            // `ValueType::Function(None)` which renders as the bare word "function".
            // `expand_alias_fun_signature` walks `alias A = B` chains for us.
            let body = self.ir.alias_fun_types.get(word)
                .or_else(|| self.ir.ext.alias_fun_types.get(word))
                .and_then(|raw| self.expand_alias_fun_signature(raw))
                .unwrap_or_else(|| self.format_type(vt));
            let type_str = format!("(alias) {} = {}", word, body);
            return Some(HoverResult { type_str, doc: None });
        }
        // Check parameterized aliases (local + external)
        if let Some((type_params, body)) = self.ir.parameterized_aliases.get(word)
            .or_else(|| self.ir.ext.parameterized_aliases.get(word))
        {
            let params_str = type_params.join(", ");
            let body_str = crate::annotations::format_annotation_type(body);
            let type_str = format!("(alias) {}<{}> = {}", word, params_str, body_str);
            return Some(HoverResult { type_str, doc: None });
        }
        None
    }

    /// The classes and aliases a hover's signature (`HoverResult::type_str`)
    /// names in type position, each once in order of first appearance, with
    /// where each is declared: the hover's clickable types. A type hover's own
    /// subject (`(class) Name {`) is left out. See [`signature_type_words`].
    pub fn hover_type_links(&self, signature: &str) -> Vec<HoverTypeLink> {
        let subject = hover_subject(signature);
        let mut seen: HashSet<&str> = HashSet::default();
        let mut links = Vec::new();
        for word in signature_type_words(signature) {
            if Some(word) == subject || !seen.insert(word) {
                continue;
            }
            if let Some(definition) = self.type_name_definition(word) {
                links.push(HoverTypeLink { name: word.to_string(), definition });
            }
        }
        links
    }

    /// Where the class or alias `name` is declared (its primary declaration),
    /// or `None` when it names neither (or a built-in Lua type).
    pub(super) fn type_name_definition(&self, name: &str) -> Option<DefinitionResult> {
        if BUILTIN_TYPE_NAMES.contains(&name) {
            return None;
        }
        if let Some(&table_idx) = self.ir.classes.get(name) {
            return self.main_class_declaration(table_idx, self.class_definitions_by_name(name));
        }
        let is_alias = self.ir.aliases.contains_key(name)
            || self.ir.ext.aliases.contains_key(name)
            || self.ir.parameterized_aliases.contains_key(name)
            || self.ir.ext.parameterized_aliases.contains_key(name);
        if is_alias {
            return self.alias_definitions_by_name(name).into_iter().next();
        }
        None
    }

    /// Which of a class's declarations [`Self::class_definitions_by_name`] found a
    /// link leads to: this file's own, else the one in the file declaring most of
    /// the class's members. The primary declaration is just the last one scanned,
    /// which for a stub class can be an override file redeclaring it to patch one
    /// method (`---@class Frame` above `SetScript`'s overloads), not where the
    /// class is.
    fn main_class_declaration(&self, table_idx: TableIndex, definitions: Vec<DefinitionResult>) -> Option<DefinitionResult> {
        if definitions.len() < 2 || matches!(definitions.first(), Some(DefinitionResult::Local(_))) {
            return definitions.into_iter().next();
        }
        let members = self.ir.ext.field_locations.get(&table_idx);
        let members_in = |path: &std::path::Path| members.map_or(0, |fields| fields.values().filter(|loc| loc.path == path).count());
        // The earliest of the declarations with the most members, so a tie keeps
        // the primary.
        let (_, main) = definitions.into_iter().enumerate().max_by_key(|(i, definition)| {
            let count = match definition {
                DefinitionResult::External(loc) => members_in(&loc.path),
                DefinitionResult::Local(_) => 0,
            };
            (count, std::cmp::Reverse(*i))
        })?;
        Some(main)
    }

    /// Find the CallResolution and argument index for a token inside a function/method call.
    /// Returns (arg_index, param_index, call_resolution) where param_index accounts for
    /// the implicit `self` parameter in colon calls.
    pub(super) fn call_resolution_for_arg<'a>(&'a self, token: &SyntaxToken) -> Option<(usize, usize, &'a crate::types::CallResolution)> {
        let call_node = token.ancestors()
            .find(|n| n.kind() == SyntaxKind::FunctionCall || n.kind() == SyntaxKind::MethodCall)?;

        let arg_list = call_node.children()
            .find(|n| n.kind() == SyntaxKind::ArgumentList)?;
        let tok_start = token.text_range().start();
        let mut arg_index = 0usize;
        for child in arg_list.children_with_tokens() {
            if child.text_range().start() >= tok_start {
                break;
            }
            if child.kind() == SyntaxKind::Comma {
                arg_index += 1;
            }
        }

        let call_range = (u32::from(call_node.text_range().start()), u32::from(call_node.text_range().end()));
        let call_res = self.ir.call_exprs_at_range(call_range)
            .find_map(|(eid, _)| self.ir.call_resolutions.get(&eid))?;

        let is_colon = call_node.kind() == SyntaxKind::MethodCall
            || FunctionCall::cast(call_node)
                .is_some_and(|c| c.identifier().is_some_and(|id| id.is_call_to_self()));
        let param_index = if is_colon { arg_index + 1 } else { arg_index };

        Some((arg_index, param_index, call_res))
    }

    /// Produce hover info when the cursor is on a transparent `@accessor` token
    /// (e.g. `__private` in `Widget.__private:Method()`).
    pub(super) fn accessor_hover_at(&self, tree: &SyntaxTree, offset: u32, enclosing_class: Option<TableIndex>) -> Option<HoverResult> {
        let text_size = TextSize::from(offset);
        let token = match SyntaxNode::new_root(tree).token_at_offset(text_size) {
            TokenAtOffset::Single(t) => t,
            TokenAtOffset::Between(left, right) => {
                if right.kind() == SyntaxKind::Name { right }
                else if left.kind() == SyntaxKind::Name { left }
                else { return None; }
            }
            TokenAtOffset::None => return None,
        };
        if token.kind() != SyntaxKind::Name {
            return None;
        }
        let parent = token.parent()?;
        if !parent.kind().is_identifier() {
            return None;
        }
        let names: Vec<_> = parent.children_with_tokens()
            .filter_map(|it| it.into_token())
            .filter(|t| t.kind() == SyntaxKind::Name)
            .collect();
        let our_index = names.iter().position(|n| n.text_range() == token.text_range())?;
        if our_index == 0 {
            return None;
        }

        // Resolve root symbol to a table
        let root_name = names[0].text().to_string();
        let scope_idx = self.scope_at_offset(text_size)?;
        let symbol_idx = self.get_symbol_at(&SymbolIdentifier::Name(root_name), scope_idx, u32::from(text_size))?;
        let ver = self.sym(symbol_idx).versions.last()?;
        let mut table_idx = Self::extract_table_idx(ver.resolved_type.as_ref()?)?;

        // Walk intermediate fields before our position
        for name_token in &names[1..our_index] {
            let name = name_token.text().to_string();
            if self.ir.has_accessor(table_idx, &name) {
                continue;
            }
            table_idx = self.resolve_field_or_g_env(table_idx, &name)?;
        }

        // Check if our token is an accessor on this table
        let vis = self.ir.get_accessor(table_idx, token.text())?;
        let kind = match vis {
            crate::annotations::Visibility::Public => "accessor",
            crate::annotations::Visibility::Private => "private accessor",
            crate::annotations::Visibility::Protected => "protected accessor",
        };
        // Format the class type the same way as hovering on the base class variable
        let table_type = ValueType::Table(Some(table_idx));
        let formatted = self.format_type_accessible(&table_type, &[enclosing_class]);
        let mut type_str = format!("({}) {}: {}", kind, token.text(), formatted);
        let doc = self.doc_for_type(&table_type);
        let doc = self.append_call_hover(table_idx, &mut type_str, doc);
        Some(HoverResult { type_str, doc })
    }

    pub(super) fn varargs_hover_at(&self, tree: &SyntaxTree, offset: u32) -> Option<HoverResult> {
        let text_size = TextSize::from(offset);
        let is_vararg = |k: SyntaxKind| k == SyntaxKind::TripleDot || k == SyntaxKind::ParameterVarArgs;
        let token = match SyntaxNode::new_root(tree).token_at_offset(text_size) {
            TokenAtOffset::Single(t) => t,
            TokenAtOffset::Between(left, right) => {
                if is_vararg(right.kind()) { right }
                else if is_vararg(left.kind()) { left }
                else { return None; }
            }
            TokenAtOffset::None => return None,
        };
        if !is_vararg(token.kind()) {
            return None;
        }

        let is_param_decl = token.kind() == SyntaxKind::ParameterVarArgs;
        let func_idx = self.enclosing_function_at(offset)?;
        let func = self.func(func_idx);

        if is_param_decl {
            if let Some(ref ann) = func.vararg_annotation {
                let vararg_text = format_vararg_param(ann);
                let type_str = format!("(param) {}", vararg_text);
                return Some(HoverResult { type_str, doc: func.vararg_description.clone().map(HoverDoc::from) });
            }
            return Some(HoverResult { type_str: "(param) ...".to_string(), doc: None });
        }

        // Expression site: check event vararg types first, then annotation
        let scope_idx = self.scope_at_offset(text_size)?;
        if let Some(types) = self.find_event_vararg_types_at_scope(scope_idx) {
            let formatted: Vec<String> = types.iter()
                .map(|vt| self.format_type(vt))
                .collect();
            let type_str = format!("(varargs) ...: {}", formatted.join(", "));
            return Some(HoverResult { type_str, doc: None });
        }

        if let Some(ref ann) = func.vararg_annotation {
            let vararg_text = format_vararg_param(ann);
            let type_str = format!("(varargs) {}", vararg_text);
            return Some(HoverResult { type_str, doc: func.vararg_description.clone().map(HoverDoc::from) });
        }

        Some(HoverResult { type_str: "(varargs) ...: ?".to_string(), doc: None })
    }

    /// Hover for a field access whose receiver type carries the field as an
    /// inline `TableShape` member (cross-file injected-field carrier). Finds the
    /// `Expr::FieldAccess` whose field name range covers `offset`, resolves the
    /// receiver type, and returns `(field_name, field_type, intersection)` when a
    /// shape member declares the field: the access's type, which narrows it with
    /// what the receiver's other members say, and whether the receiver (but its
    /// `nil`) is an intersection. `None` for ordinary class/record fields
    /// (handled by the table-index field-chain path).
    pub(super) fn shape_field_hover_at(&self, offset: u32) -> Option<(String, ValueType, bool)> {
        for (eid, expr) in self.ir.field_access_exprs_at(offset) {
            let Expr::FieldAccess { table, field, .. } = expr else { continue };
            let Some(recv) = self.resolve_expr_type(*table).map(|t| t.into_strip_opaque()) else { continue };
            let mut tys: Vec<ValueType> = Vec::new();
            recv.collect_shape_field_types(field, &mut tys);
            if !tys.is_empty() {
                let ty = self.resolve_expr_type(eid).unwrap_or_else(|| ValueType::make_union(tys));
                return Some((field.clone(), ty, matches!(recv.strip_nil(), ValueType::Intersection(_))));
            }
        }
        None
    }

    /// What a read at `offset` of a generic class's field declared `ann` binds the
    /// class's params to (`box.value` with `---@type Box<boolean>` and `---@field
    /// value T` reads `boolean`, `Analysis::bind_field_class_params`). `None`
    /// where `ann` has no class param or nothing binds it (`self.value` in the
    /// class's own methods).
    fn bound_class_param_field_at(&self, offset: u32, ann: &ValueType) -> Option<ValueType> {
        if !self.type_contains_type_variable_deep(ann) {
            return None;
        }
        let ty = self.ir.field_access_exprs_at(offset).find_map(|(eid, _)| self.resolve_expr_type(eid))?;
        (ty != *ann).then_some(ty)
    }

    /// The `(field, V)` of a dot access at `offset` whose receiver is a typed map
    /// (`table<K, V>`, explicit or inferred) declaring no field by that name.
    fn map_value_hover_at(&self, offset: u32) -> Option<(String, ValueType)> {
        for (_, expr) in self.ir.field_access_exprs_at(offset) {
            let Expr::FieldAccess { table, field, .. } = expr else { continue };
            let Some(recv) = self.resolve_expr_type(*table).map(|t| t.into_strip_opaque()) else { continue };
            let ValueType::Table(Some(idx)) = recv else { continue };
            let info = self.table(idx);
            if self.ir.get_field(idx, field).is_some() {
                continue;
            }
            if let Some(vt) = &info.value_type
                && super::table_is_map(info.key_type.as_ref(), info.is_explicit_map)
            {
                return Some((field.clone(), vt.clone()));
            }
        }
        None
    }

    /// Hover for a field name the member lookups above find nothing for (a key
    /// read through a map, a field of an untyped receiver, a member no file
    /// declares): the type the analysis gives the access, else `?`.
    fn unresolved_field_hover_at(&self, tree: &SyntaxTree, offset: u32) -> Option<HoverResult> {
        let token = match SyntaxNode::new_root(tree).token_at_offset(TextSize::from(offset)) {
            TokenAtOffset::Single(t) => t,
            TokenAtOffset::Between(_, right) => right,
            TokenAtOffset::None => return None,
        };
        let name = token.text();
        let colon = Self::detect_access_before_token(&token.parent()?, &token) == FieldAccessKind::Colon;
        let kind = if colon { "method" } else { "field" };
        let (type_str, doc) = match self.field_access_type_at(u32::from(token.text_range().start()))
            .or_else(|| self.shape_field_type_at(token))
        {
            Some(ValueType::Function(Some(func_idx))) => {
                let _call_secrecy = self.secrecy_display_for_function(func_idx, self.call_expr_for_callee_at(tree, offset));
                (format!("({kind}) {}", self.format_function_decl(func_idx, name, colon, None)), self.format_function_doc(func_idx))
            }
            Some(ty) => (format!("({kind}) {name}: {}", self.format_type(&ty)), self.doc_for_type(&ty)),
            None => (format!("({kind}) {name}: ?"), None),
        };
        Some(HoverResult { type_str, doc })
    }
}

/// A class or alias a hover's signature names, and its declaration: one of the
/// hover's clickable types (see [`AnalysisResult::hover_type_links`]).
#[derive(Debug, Clone)]
pub struct HoverTypeLink {
    pub name: String,
    pub definition: DefinitionResult,
}

/// Lua's own type names, which stubs may declare as classes (`string` for its
/// library methods) but a hover doesn't link.
const BUILTIN_TYPE_NAMES: &[&str] = &[
    "any", "boolean", "function", "integer", "lightuserdata", "nil", "number",
    "self", "string", "table", "thread", "unknown", "userdata",
];

/// The name a type hover is about: the word after its `(class)` / `(enum)` /
/// `(enum key)` / `(alias)` label.
fn hover_subject(signature: &str) -> Option<&str> {
    let rest = ["(class) ", "(enum) ", "(enum key) ", "(alias) "]
        .iter()
        .find_map(|label| signature.strip_prefix(label))?;
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// The words a hover signature uses where a type can stand, in order. A word
/// is an identifier, with `.` and `-` joining word characters
/// (`Lib-2.0.Column`); words in `--` comments and string literals don't count,
/// nor do a parameter list's names (`fun(self, frame)`, typed or not), field
/// labels (`name:` / `name?:` before a space or line end), a table's keys
/// (`Line = 3` inside `{}`, as an enum's members show), method names (right
/// after `:`, as in `Frame:SetPoint`) or function names (right before `(`).
/// Whether a word names a type is the caller's check.
///
/// The JetBrains plugin finds the words to make clickable in the rendered hover
/// by these same rules (`HoverTypeLinks.kt`); keep the two in sync.
pub fn signature_type_words(signature: &str) -> Vec<&str> {
    /// What [`open`] records for a parameter list's `(`: one right after a name
    /// (`fun(`, `Frame:SetPoint(`), unlike a grouping `(` or a `(local)` label.
    const PARAMS: u8 = 0;
    let b = signature.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut words = Vec::new();
    // The brackets open at `i`, innermost last.
    let mut open: Vec<u8> = Vec::new();
    // At the start of a parameter: after a parameter list's `(` or its `,`.
    let mut parameter_start = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'-' && b.get(i + 1) == Some(&b'>') {
            // A return arrow, whose `>` closes nothing.
            i += 2;
        } else if matches!(c, b'"' | b'\'' | b'`') {
            i += 1;
            while i < b.len() && b[i] != c && b[i] != b'\n' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
        } else if c.is_ascii_digit() {
            // A number literal (`0xFF`, `1.5`), whose letters aren't a word.
            while i < b.len() && (is_word(b[i]) || b[i] == b'.') {
                i += 1;
            }
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            loop {
                while i < b.len() && is_word(b[i]) {
                    i += 1;
                }
                if i + 1 < b.len() && matches!(b[i], b'.' | b'-') && is_word(b[i + 1]) {
                    i += 1;
                } else {
                    break;
                }
            }
            let parameter = std::mem::take(&mut parameter_start);
            let method_name = start > 0 && b[start - 1] == b':';
            let colon = if b.get(i) == Some(&b'?') { i + 1 } else { i };
            let label = b.get(colon) == Some(&b':')
                && b.get(colon + 1).is_none_or(|c| c.is_ascii_whitespace());
            let function_name = b.get(i) == Some(&b'(');
            let after = signature[i..].trim_start_matches([' ', '\t']).as_bytes();
            let key = open.last() == Some(&b'{') && after.first() == Some(&b'=') && after.get(1) != Some(&b'=');
            if !parameter && !method_name && !label && !function_name && !key {
                words.push(&signature[start..i]);
            }
        } else {
            match c {
                b'(' => {
                    let params = i > 0 && is_word(b[i - 1]);
                    open.push(if params { PARAMS } else { c });
                    parameter_start = params;
                }
                b'<' | b'{' | b'[' => {
                    open.push(c);
                    parameter_start = false;
                }
                b')' | b'>' | b'}' | b']' => {
                    open.pop();
                    parameter_start = false;
                }
                b',' => parameter_start = open.last() == Some(&PARAMS),
                _ if c.is_ascii_whitespace() => {}
                _ => parameter_start = false,
            }
            i += 1;
        }
    }
    words
}

/// A description over a type's doc, separated by a blank line when both are present.
pub(super) fn join_docs(description: Option<String>, doc: Option<HoverDoc>) -> Option<HoverDoc> {
    HoverDoc::join(description.map(HoverDoc::from).into_iter().chain(doc), "\n\n")
}

#[cfg(test)]
mod tests {
    use super::{hover_subject, signature_type_words};

    #[test]
    fn signature_type_words_skips_labels_names_comments_and_literals() {
        let sig = "(class) Record {\n  Range: Range[]?, -- Deprecated, use Other\n  cb: fun(r: Range, mode?: Mode): Record,\n  kind: \"Kind\" | 'Kind2' | `T`,\n  count: 0xFF | -1 | 1.5,\n  map: table<string, Lib-2.0.Column>\n}";
        assert_eq!(
            signature_type_words(sig),
            ["class", "Record", "Range", "Range", "Mode", "Record", "table", "string", "Lib-2.0.Column"],
        );
    }

    #[test]
    fn signature_type_words_skips_function_and_method_names() {
        let sig = "(method) function Frame:SetPoint(point: FramePoint)\n  -> ...Frame";
        assert_eq!(signature_type_words(sig), ["method", "function", "Frame", "FramePoint", "Frame"]);
        // A name followed by `:` and more name characters qualifies a method; one
        // followed by `:` and a space (or nothing) is a label.
        assert_eq!(signature_type_words("(field) x: Frame"), ["field", "Frame"]);
        assert_eq!(signature_type_words("Name:"), Vec::<&str>::new());
        assert_eq!(signature_type_words("(local) function Make(a: A)"), ["local", "function", "A"]);
    }

    #[test]
    fn signature_type_words_skips_parameter_names_typed_or_not() {
        assert_eq!(
            signature_type_words("(local) function Skin(frame, button: Frame, size)\n  -> Result, Other"),
            ["local", "function", "Frame", "Result", "Other"],
        );
        assert_eq!(
            signature_type_words("  Apply: fun(self: Helper, frame, map: table<string, Entry>): Result, Extra,"),
            ["Helper", "table", "string", "Entry", "Result", "Extra"],
        );
    }

    #[test]
    fn signature_type_words_skips_table_keys_but_not_a_typed_value() {
        assert_eq!(signature_type_words("(enum) Mode {\n  Line = 3,\n  Frame = 4\n}"), ["enum", "Mode"]);
        assert_eq!(signature_type_words("(local) mode: Mode = \"fast\""), ["local", "Mode"]);
        assert_eq!(signature_type_words("(alias) Mode = Kind"), ["alias", "Mode", "Kind"]);
    }

    #[test]
    fn signature_type_words_handles_escapes_and_unterminated_strings() {
        assert_eq!(signature_type_words(r#"x: "a\"Foo" | Bar"#), ["Bar"]);
        assert_eq!(signature_type_words("x: \"Foo"), Vec::<&str>::new());
        assert_eq!(signature_type_words("x: \"Foo\ny: Bar"), ["Bar"]);
    }

    #[test]
    fn hover_subject_is_the_name_a_type_hover_is_about() {
        assert_eq!(hover_subject("(class) Lib-2.0.Column {\n}"), Some("Lib-2.0.Column"));
        assert_eq!(hover_subject("(enum key) Mode"), Some("Mode"));
        assert_eq!(hover_subject("(alias) Map<K, V> = table<K, V>"), Some("Map"));
        assert_eq!(hover_subject("(local) x: Frame"), None);
    }
}
