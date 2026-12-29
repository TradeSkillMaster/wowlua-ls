use crate::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::types::*;
use super::Analysis;
use crate::syntax::stack::ensure_sufficient_stack;
use super::build_ir::OverloadCheck;
use super::indexed_access::ReturnContext;

// ── Type Resolution (Phase 2) ──────────────────────────────────────────────────

/// Apply a strip operation (nil/falsy/truthy) to a base type, collapsing empty
/// unions to `None`. Shared between the `resolve_expr` fast path (for
/// `Strip*(SymbolRef)`) and `resolve_expr_inner` (for arbitrary inner exprs).
fn apply_strip(base: Option<ValueType>, strip_fn: fn(&ValueType) -> ValueType) -> Option<ValueType> {
    match base.map(|vt| strip_fn(&vt)) {
        Some(ValueType::Union(ref m)) if m.is_empty() => None,
        other => other,
    }
}

/// A field as `resolve_field_access` reads it, copied out of the `FieldInfo` so
/// the borrow ends before the branches that resolve its expressions.
struct FetchedField {
    /// A coarse cross-file placeholder (`field_is_coarse_placeholder`) that a
    /// deferred harvest or a constructor twin may replace.
    placeholder: bool,
    /// A field written a call whose resolved type may refine its class
    /// (`Ir::ensure_call_field_overlay`).
    deferred_call: bool,
    /// A field written `{}` whose files may type it by the list they build there
    /// (`Ir::ensure_table_field_overlay`).
    deferred_table: bool,
    /// A namespace or global-table field typed by what its files write there
    /// (`Ir::ensure_slot_overlay`).
    deferred_slot: bool,
    annotation: Option<ValueType>,
    primary: ExprId,
    extras: Vec<ExprId>,
    /// The field keeps its annotation's text: an inline `---@type`, or an `@field`
    /// function or `T!` type (a plain `@field x T` keeps none).
    has_author_text: bool,
    /// `FieldInfo::scan_inferred`.
    scan_inferred: bool,
}

impl FetchedField {
    fn of(fi: &FieldInfo, ext: &crate::pre_globals::PreResolvedGlobals) -> Self {
        Self {
            placeholder: crate::analysis::deferred::field_is_coarse_placeholder(fi, ext),
            deferred_call: fi.expr.is_external() && ext.deferred_call_fields.contains_key(&fi.expr),
            deferred_table: fi.expr.is_external() && ext.deferred_table_fields.contains_key(&fi.expr),
            deferred_slot: fi.expr.is_external() && ext.deferred_slot_fields.contains_key(&fi.expr),
            annotation: fi.annotation.clone(),
            primary: fi.expr,
            extras: fi.extra_exprs.clone(),
            has_author_text: fi.annotation_text.is_some(),
            scan_inferred: fi.scan_inferred(),
        }
    }
}

/// Check if a function's return annotation at `ret_idx` was declared with `!`
/// (non-nil assertion, e.g. `V!`). Used by for-in resolution to strip nil from
/// iteration variables when the iterator stub explicitly marks returns as non-nil.
fn is_forin_non_nil_return(func: &Function, ret_idx: usize) -> bool {
    func.return_annotations_raw
        .get(ret_idx)
        .is_some_and(|raw| matches!(raw, crate::annotations::AnnotationType::NonNil(_)))
}

/// `ty`, a value of the class `class`, as the table `object` standing for it: the
/// class itself, a member of an intersection (`Button & Template`), or either of
/// those beside `nil`.
fn with_object(ty: ValueType, class: TableIndex, object: TableIndex) -> ValueType {
    let swap = |m: ValueType| if m == ValueType::Table(Some(class)) { ValueType::Table(Some(object)) } else { m };
    match ty {
        ValueType::Intersection(members) => ValueType::Intersection(members.into_iter().map(swap).collect()),
        ValueType::Union(members) => ValueType::Union(members.into_iter().map(|m| match m {
            ValueType::Intersection(inner) => ValueType::Intersection(inner.into_iter().map(swap).collect()),
            m => swap(m),
        }).collect()),
        ty => swap(ty),
    }
}

impl<'a> Analysis<'a> {
    /// Table field write expressions the fixpoint must resolve explicitly: they
    /// aren't backed by any symbol's `type_source`, so nothing else pulls on them
    /// (`@builds-field` / `@built-name` / `@return self` / `@return built` chains,
    /// and a write no read reaches — the query-time resolver cannot break the
    /// self-cycle of `private.q = private.q or Create()`). Covers overlay fields
    /// (external table writes like `Element._STATE_SCHEMA = ...`) and every local
    /// table's fields, class tables and plain module tables alike.
    fn collect_pending_field_exprs(&self, symbol_exprs: &HashSet<ExprId>) -> Vec<ExprId> {
        let mut pending: Vec<ExprId> = self.ir.overlay_fields.values()
            .flat_map(|fields| fields.values())
            .flat_map(|fi| std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()))
            .filter(|id| !symbol_exprs.contains(id))
            .collect();
        for table in self.ir.tables.iter() {
            for fi in table.fields.values() {
                pending.extend(
                    std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied())
                        .filter(|id| !symbol_exprs.contains(id)),
                );
            }
        }
        pending
    }

    pub fn resolve_types(&mut self) {
        if super::deferred::harvesting() {
            self.ir.own_definitions = Some(self.ir.own_function_definitions());
        }
        self.fill_class_others();
        self.fill_slot_others();
        // Pre-size the expression cache and cycle-detection bitmap as dense Vecs.
        // Only local expressions (< EXT_BASE) are indexed; external ones resolve via fast paths.
        // Cache slots are initialized to None (= "not yet resolved"). Only Some(_) results
        // are ever stored, so None always means "no cached result" — never "resolved to nothing".
        self.resolved_expr_cache.resize(self.ir.exprs.len(), None);
        self.resolving_exprs.resize(self.ir.exprs.len(), false);
        self.type_overlay_element_fields();
        let field_maps = self.collect_deferred_element_writes();
        self.foreign_filled_tables = self.ir.foreign_filled_tables();
        self.collect_table_call_args(&field_maps);

        // Warm the per-file symbol overlay for any call-typed globals
        // (`@creates-global`, `X = f(...)`) this file references, so their
        // harvested call-return type is available throughout the fixpoint —
        // including for locals aliased from them (`local f = MyCreatedFrame`).
        // Gated on a non-empty registry so workspaces without them pay nothing.
        if !self.ir.ext.deferred_call_globals.is_empty() || !self.ir.ext.deferred_slot_globals.is_empty() {
            let mut created: HashSet<SymbolIndex> = HashSet::default();
            for expr in &self.ir.exprs {
                if let Expr::SymbolRef(s, _) = expr
                    && s.is_external()
                    && (self.ir.ext.deferred_call_globals.contains_key(s) || self.ir.ext.deferred_slot_globals.contains_key(s))
                {
                    created.insert(*s);
                }
            }
            for s in created {
                self.ir.ensure_symbol_overlay(s);
            }
        }

        // Pre-resolve annotated return symbols so they're available before
        // the main resolution loop tries to resolve callers
        for func_idx_raw in 0..self.ir.functions.len() {
            let func = &self.ir.functions[func_idx_raw];
            if func.return_annotations.is_empty() {
                continue;
            }
            let scope = func.scope;
            for (i, vt) in func.return_annotations.clone().iter().enumerate() {
                let ret_id = SymbolIdentifier::FunctionRet(FunctionIndex(func_idx_raw), i);
                if let Some(ret_sym_idx) = self.get_symbol(&ret_id, scope)
                    && let Some(ver) = self.ir.symbols[ret_sym_idx.val()].versions.first_mut()
                        && ver.resolved_type.is_none() {
                            ver.resolved_type = Some(vt.clone());
                        }
            }
        }

        let mut pending: Vec<(SymbolIndex, usize)> = Vec::new();
        for (si, sym) in self.ir.symbols.iter().enumerate() {
            for (vi, ver) in sym.versions.iter().enumerate() {
                if ver.type_source.is_some() && ver.resolved_type.is_none() {
                    pending.push((SymbolIndex(si), vi));
                }
            }
        }

        // Collect call expressions not already backing a symbol's type_source
        let symbol_exprs: crate::collections::HashSet<ExprId> = self.ir.symbols.iter()
            .flat_map(|s| s.versions.iter())
            .filter_map(|v| v.type_source)
            .collect();
        let mut pending_calls: Vec<ExprId> = self.ir.exprs.iter().enumerate()
            .filter(|(_, e)| matches!(e, Expr::FunctionCall { .. }))
            .map(|(i, _)| ExprId(i))
            .filter(|id| !symbol_exprs.contains(id))
            .collect();

        let mut pending_field_exprs = self.collect_pending_field_exprs(&symbol_exprs);

        // Unified fixpoint: resolve both symbol type sources and standalone call expressions.
        // Call expressions can propagate param types (e.g. fun() annotations on inline
        // callbacks) which unblock symbol resolution, and vice versa.
        const MAX_FIXPOINT_ITERATIONS: usize = 50;
        // The file's functions; the ones created during the fixpoint (a generic
        // call's substituted signature) take their param types from these.
        let declared_functions = self.ir.functions.len();
        let mut iteration = 0;
        loop {
            iteration += 1;
            if iteration > MAX_FIXPOINT_ITERATIONS {
                self.safety_limit_hit = Some(format!(
                    "type resolution did not converge after {MAX_FIXPOINT_ITERATIONS} iterations \
                     (tables={}, exprs={})", self.ir.tables.len(), self.ir.exprs.len()
                ));
                break;
            }
            if self.resolve_work_count >= Self::MAX_RESOLVE_WORK {
                break;
            }
            let prev_sym_len = pending.len();
            let prev_call_len = pending_calls.len();
            let prev_field_len = pending_field_exprs.len();

            // Calls whose callee resolved to `Any` on the previous outer
            // iteration. Re-injected into `pending_calls` once per outer
            // iteration so they get another chance as symbol types sharpen,
            // without being re-evaluated on every inner-loop pass.
            let mut deferred_any_calls: Vec<ExprId> = Vec::new();

            // Inner loop: repeat the three retain passes until no more progress
            // is made within this outer iteration. This collapses dependency chains
            // (where symbol A depends on symbol B later in the list) from O(N) outer
            // iterations into a single outer iteration.
            loop {
                let inner_total = pending.len() + pending_calls.len() + pending_field_exprs.len();

                // Check work limit before each inner iteration — the retain
                // passes call resolve_expr which increments the counter.
                if self.resolve_work_count >= Self::MAX_RESOLVE_WORK {
                    break;
                }

                pending.retain(|&(si, vi)| {
                    let expr_id = self.ir.symbols[si.val()].versions[vi].type_source.unwrap();
                    let expr = self.expr(expr_id);
                    let is_branch_merge = matches!(expr, Expr::BranchMerge(_));
                    // BinaryOp Or/And may resolve via a partial fallback when one
                    // operand hasn't resolved yet. Like BranchMerge, keep them in
                    // pending so they can improve once the operand resolves.
                    let is_volatile_binop = matches!(expr,
                        Expr::BinaryOp { op, .. } if *op == Operator::Or || *op == Operator::And);
                    // SymbolRef versions read their target's resolved_type
                    // live (no cache, no recursion). The target may still be
                    // partially resolved when the ref first resolves, so keep
                    // SymbolRefs volatile to track the target's improving type.
                    // This is critical for alias versions from push_alias_version
                    // but applies to any cross-symbol `local y = x` too — and to
                    // the narrowing versions wrapping one (`if x then`), which
                    // would otherwise keep a type derived from an early `any`.
                    let is_alias_ref = self.reads_version(expr_id);
                    // A narrowing call whose callee hasn't resolved reads as its
                    // argument until it does (`resolve_function_call`).
                    let is_narrowing = self.ir.narrowing_candidates.contains(&expr_id);
                    let is_volatile = is_branch_merge || is_volatile_binop || is_alias_ref || is_narrowing;
                    if is_volatile
                        && let Some(slot) = self.resolved_expr_cache.get_mut(expr_id.val()) {
                        *slot = None;
                    }
                    let waits = self.placeholder_waits;
                    if let Some(resolved) = self.resolve_expr(expr_id) {
                        let resolved = self.written_version_type(si, vi, resolved);
                        let prev = self.ir.symbols[si.val()].versions[vi].resolved_type.replace(resolved.clone());
                        // Propagate event type display alias through SymbolRef assignments
                        // so `local e = event` also shows the event type name.
                        if let Expr::SymbolRef(src_sym, src_ver) = self.ir.exprs[expr_id.val()]
                            && !src_sym.is_external()
                            && let Some(alias) = self.ir.event_type_display.get(&(src_sym, src_ver)).cloned()
                        {
                            self.ir.event_type_display.insert((si, vi), alias);
                        }
                        if is_volatile && prev.as_ref() != Some(&resolved) {
                            // Result changed — keep in pending for another
                            // iteration so that newly resolved operands can contribute.
                            true
                        } else {
                            // Read through a scan placeholder waiting on a local the
                            // fixpoint hasn't typed yet: pending until it is.
                            self.placeholder_waits != waits
                        }
                    } else {
                        true
                    }
                });

                pending_calls.retain(|&expr_id| {
                    // A call is "processed" once its function identity resolves,
                    // even if the call returns None (e.g. void-returning functions).
                    // Check function resolvability to avoid re-running side effects.
                    let func_type = match self.expr(expr_id) {
                        Expr::FunctionCall { func, .. } => {
                            let func = *func;
                            self.resolve_expr(func)
                        }
                        _ => None,
                    };
                    match &func_type {
                        Some(ValueType::Any) => {
                            // Callee is `Any` — defer to the next outer iteration
                            // rather than retrying on every inner-loop pass.
                            deferred_any_calls.push(expr_id);
                            false
                        }
                        Some(_) => {
                            self.resolve_expr(expr_id);
                            false
                        }
                        None => true,
                    }
                });

                // Resolve table field expressions (builder chains on class fields)
                pending_field_exprs.retain(|&expr_id| {
                    self.resolve_expr(expr_id).is_none()
                });

                // Infer key/value types for tables with bracket assignments.
                // Must run inside the fixpoint loop so that BracketIndex
                // expressions can resolve once value_type is set.
                let table_types_set = self.infer_bracket_field_types();

                // Process deferred sibling narrowings: resolve cross-file FieldAccess
                // callees and apply StripNil versions if the function has return-only overloads.
                self.resolve_deferred_sibling_narrowings(&mut pending);

                // Process deferred class-equality narrowings: resolve the RHS of
                // `x == EXPR` and, if EXPR is a class-typed value, narrow x to that class
                // and propagate through multi-return siblings. Not skipped when table
                // types were just set: until a narrowing applies, versions reading the
                // narrowed symbol resolve to its un-narrowed type and keep it.
                self.resolve_deferred_class_eq_narrowings(&mut pending);

                // Process deferred event-param narrowings: once event_params has been
                // propagated from overload contextual typing, resolve event payloads.
                // When table types were set, continue too, so BracketIndex
                // expressions get another chance to resolve.
                if self.resolve_deferred_event_narrowings() || table_types_set {
                    continue;
                }

                let new_total = pending.len() + pending_calls.len() + pending_field_exprs.len();
                if new_total == inner_total {
                    break;
                }
            }

            // Re-inject deferred `Any`-callee calls for the next outer iteration.
            // By this point symbol types may have improved, so the callee may
            // resolve to a concrete function type on the next pass.
            if !deferred_any_calls.is_empty() {
                pending_calls.append(&mut deferred_any_calls);
            }

            if pending.len() == prev_sym_len && pending_calls.len() == prev_call_len && pending_field_exprs.len() == prev_field_len {
                // Before giving up, try re-resolving param annotations that reference
                // @built-name classes discovered during this fixpoint loop.
                let mut new_resolution = false;
                for func_idx in (0..declared_functions).map(FunctionIndex) {
                    let param_annotations = self.ir.functions[func_idx.val()].param_annotations.clone();
                    for (i, ann) in param_annotations.iter().enumerate() {
                        let Some(decl) = self.ir.param_decl_version(self.ir.func(func_idx), i) else { continue };
                        let current_type = decl.resolved_type.clone();
                        // Re-resolve if unresolved
                        if current_type.is_none() {
                            if let Some(vt) = self.resolve_annotation_type(ann) {
                                if let Some(decl) = self.ir.param_decl_version_mut(func_idx, i) {
                                    decl.resolved_type = Some(vt);
                                }
                                // Store type args for parameterized annotations
                                if let Some(type_arg_anns) = self.ir.class_type_arg_anns(ann, self.annotation_names_ext_first) {
                                    let type_args: Vec<ValueType> = type_arg_anns.iter()
                                        .filter_map(|ta| self.resolve_annotation_type(ta))
                                        .collect();
                                    if !type_args.is_empty()
                                        && let Some(decl) = self.ir.param_decl_version_mut(func_idx, i)
                                    {
                                        decl.type_args = type_args;
                                    }
                                }
                                new_resolution = true;
                            }
                            continue;
                        }
                        // Update param pointers to the latest @built-name class table
                        // index. When the table moves (e.g. from a pre-registered empty
                        // ext class to a populated ir class), this counts as new progress
                        // so field accesses get re-evaluated. A table named after its
                        // metatable's class (a `setmetatable` instance or subclass)
                        // stays: it is no copy of the class, and holds the fields its
                        // methods write through `self`. So does a call's object
                        // (`Ir::call_objects`), holding what is defined through it.
                        if let Some(ValueType::Table(Some(old_idx))) = &current_type
                            && self.table(*old_idx).metatable.is_none()
                            && !self.ir.is_call_object(*old_idx)
                            && let Some(class_name) = self.table(*old_idx).class_name.clone()
                                && let Some(&new_idx) = self.ir.classes.get(&class_name)
                                    && new_idx != *old_idx {
                                        if let Some(decl) = self.ir.param_decl_version_mut(func_idx, i) {
                                            decl.resolved_type = Some(ValueType::Table(Some(new_idx)));
                                        }
                                        new_resolution = true;
                                    }
                    }
                }
                // Type the params of functions written where a type declares one
                // (`---@type X` above `local x = { handler = function(self, arg) end }`).
                self.note_expected_constructor_classes();
                if self.type_declared_function_params() {
                    new_resolution = true;
                }
                // Before giving up, try backward param-type inference
                // (sets resolved_type on unannotated local params based on how
                // they're used in the function body). Allowed to re-run on
                // each stall — once a param is inferred it's removed from the
                // candidate set, which guarantees termination while letting
                // newly-inferred types propagate as hints for dependent params
                // (e.g. caller's arg → callee's backward-inferred param type).
                if self.backward_param_types
                    && self.infer_backward_param_types() {
                        new_resolution = true;
                    }
                // Refine synthesized return-only overload slots whose source
                // expressions have now resolved. Runs alongside backward
                // inference so the main fixpoint gets a chance to populate
                // types before we try to read them back.
                if self.refine_synthesized_return_overloads() {
                    new_resolution = true;
                }
                // Expand single-return tail calls: create FunctionRet symbols at
                // higher slots once the callee's return arity is known.
                let tail_expanded = self.expand_resolved_tail_call_returns();
                if !tail_expanded.is_empty() {
                    for &(si, vi) in &tail_expanded {
                        pending.push((si, vi));
                    }
                    new_resolution = true;
                }
                // Detect destructure+re-return pass-throughs (e.g.
                // `local a, b = Callee(...); return a, b`) and propagate
                // callee's return-only overloads to the wrapper.
                if self.propagate_passthrough_return_overloads() {
                    new_resolution = true;
                }
                let retyped_calls = self.take_calls_of_typed_arguments();
                if !retyped_calls.is_empty() {
                    new_resolution = true;
                }
                if !new_resolution {
                    // Last, reads waiting on element types or field writes that
                    // never resolved settle; only those still pending need another
                    // pass.
                    if !self.elements_settled
                        && (!pending.is_empty() || self.has_untyped_elements() || self.reset_read_waited)
                    {
                        self.elements_settled = true;
                        // Before the reads waiting on them are tried again.
                        self.infer_bracket_field_types();
                        // What was resolved without the value of a waiting field read
                        // is cached without it: everything is resolved again.
                        if !self.reset_read_waited {
                            continue;
                        }
                    } else {
                        // Then the parameters nothing typed that a returned call's
                        // generic binds become generics of their function — only once
                        // backward inference has had every chance to type them.
                        let stale = self.infer_returned_generic_params(declared_functions);
                        if stale.is_empty() {
                            break;
                        }
                        pending.splice(0..0, stale);
                    }
                }
                // Clear expression cache so dependent expressions (e.g. field access
                // on re-resolved params) get re-evaluated in the next fixpoint iteration.
                // Builder chain call results are preserved via `builder_call_memo` so
                // re-resolution doesn't duplicate the built tables.
                self.resolved_expr_cache.fill(None);
                self.reset_read_waited = false;
                self.retype_calls_of_typed_arguments(&retyped_calls);
                // Repopulate pending_calls and symbol-backed FunctionCalls so call-site
                // diagnostics (type-mismatch, need-check-nil) re-emit against the refreshed
                // param types. Without this, calls drained on their first resolution
                // (when @built-name class args were still unresolved) would never have
                // their arg types checked again.
                let symbol_exprs: HashSet<ExprId> = self.ir.symbols.iter()
                    .flat_map(|s| s.versions.iter())
                    .filter_map(|v| v.type_source)
                    .collect();
                pending_calls = self.ir.exprs.iter().enumerate()
                    .filter(|(_, e)| matches!(e, Expr::FunctionCall { .. }))
                    .map(|(i, _)| ExprId(i))
                    .filter(|id| !symbol_exprs.contains(id))
                    .collect();
                // Field writes drained on their first resolution lost their cached
                // type with the clear above; nothing else re-resolves them.
                pending_field_exprs = self.collect_pending_field_exprs(&symbol_exprs);
                // One value of several a call gives, whose cases may only now be known, and
                // its narrowings: what reads them follows.
                let case_versions = self.ir.symbols.iter().enumerate()
                    .flat_map(|(si, sym)| (0..sym.versions.len()).map(move |vi| (SymbolIndex(si), vi)))
                    .filter(|&(si, vi)| self.ir.symbols[si.val()].versions[vi].type_source.is_some_and(|expr_id| {
                        match self.ir.exprs[expr_id.val()] {
                            Expr::OverloadNarrow { .. } => true,
                            Expr::FunctionCall { .. } => self.multi_return_siblings.contains_key(&si),
                            _ => false,
                        }
                    }))
                    .collect();
                let case_readers = self.version_readers(case_versions);
                for (si, sym) in self.ir.symbols.iter().enumerate() {
                    for (vi, ver) in sym.versions.iter().enumerate() {
                        if let Some(expr_id) = ver.type_source {
                            // Re-resolve call expressions (for call-site diagnostics) and
                            // OverloadNarrow expressions — plus StripNil/StripFalsy, which
                            // commonly wrap OverloadNarrow-backed SymbolRefs and would
                            // otherwise hold onto stale pre-refinement types. The other
                            // narrowings of a version, and the aliases restoring it after
                            // a narrowed `and` operand, go stale the same way once that
                            // version is re-resolved.
                            if matches!(self.ir.exprs[expr_id.val()],
                                Expr::FunctionCall { .. }
                                | Expr::OverloadNarrow { .. }
                                | Expr::StripNil(_)
                                | Expr::StripFalsy(_)
                                | Expr::AssignNarrow { .. }
                                | Expr::BinaryOp { .. }
                                | Expr::BranchMerge(_))
                                || self.narrows_own_version(SymbolIndex(si), expr_id)
                                || case_readers.contains(&(SymbolIndex(si), vi))
                                // A read of what a call resolved again gave.
                                || !retyped_calls.is_empty() && matches!(self.ir.exprs[expr_id.val()],
                                    Expr::FieldAccess { .. }
                                    | Expr::BracketIndex { .. }
                                    | Expr::ForInVar { .. }
                                    | Expr::SymbolRef(..)
                                    | Expr::Grouped(_))
                            {
                                pending.push((SymbolIndex(si), vi));
                            }
                        }
                    }
                }
            }
        }

        self.finalize_any_branch_merges();
        self.dedup_synthesized_return_overloads();
        // Order matters: deferred field assignments must run first so that
        // runtime fields (e.g. `self.display = CreateFrame(...)`) are visible
        // when deep field injections walk intermediate chains
        // (e.g. `self.display.wrapped = ...`).
        let had_deferred = !self.deferred_field_assignments.is_empty()
            || !self.deep_field_injections.is_empty()
            || !self.deferred_field_mixins.is_empty();
        self.resolve_deferred_field_assignments();
        self.resolve_deep_field_injections();
        // Once every write is on the file's view of its class: each object reads
        // its own writes of a field other objects of the class write too.
        self.split_shared_instance_fields();
        // Augment field types with `@narrows-arg` mixins (`Mixin(self.Child, M)`).
        // Runs after the field-assignment pass so the base field type exists.
        self.resolve_deferred_field_mixins();
        self.carry_own_sub_field_writes();
        // The two passes above can add fields that didn't exist during the
        // fixpoint. Any local that read such a field (e.g. `local Thing =
        // Enum.Thing`, where `Enum` aliases a namespace sub-table via
        // `local Enum = private.Enum` and `Enum.Thing` is set by a deferred
        // assignment) resolved to nothing during the loop and would otherwise
        // keep a stale unknown type. Re-resolve those leftovers now.
        if had_deferred {
            self.reresolve_unresolved_after_deferred();
        }
        // Calls that waited on a variadic generic's argument the fixpoint and the
        // deferred writes never typed take it as `any` (`Mixin(f, mixin)` →
        // `Frame & any`) — a call written to a field too, which no version holds —
        // and what reads them follows.
        if !self.variadic_waiting_calls.is_empty() {
            self.variadic_settled = true;
            let mut calls: Vec<ExprId> = std::mem::take(&mut self.variadic_waiting_calls).into_iter().collect();
            calls.sort_by_key(|call| call.val());
            self.reresolve_calls(&calls);
            self.reresolve_unresolved_after_deferred();
        }
        self.warm_unresolved_field_reads();
        self.warm_slot_write_targets();
        self.warm_class_ctor_entries();
        self.ir.refresh_class_field_copies();
        self.finalize_enum_kinds();
        self.populate_deferred_overlay();
        self.ir.stand_ins_settled = true;
    }

    /// Give the fields read where the fixpoint resolved no read — a condition (`if
    /// self.items then`), the base of a write (`self.items[k] = v`), a key
    /// (`t[self.key]`) — the type the files writing them give them in other files
    /// (`fetch_cross_file_field`), which hover and the diagnostics then read there
    /// as at the file's other reads. Only through a receiver whose type is known
    /// without resolving it (`known_receiver_type`): resolving more would type reads
    /// the diagnostics so far left alone.
    fn warm_unresolved_field_reads(&mut self) {
        let ext = &self.ir.ext;
        if ext.deferred_class_field_paths.is_empty() && ext.deferred_call_fields.is_empty() && ext.deferred_table_fields.is_empty()
            && ext.deferred_slot_fields.is_empty() && ext.deferred_returns.is_empty() && ext.deferred_params.is_empty()
        {
            return;
        }
        let reads: Vec<(ExprId, ExprId, String)> = self.ir.exprs.iter().enumerate()
            .filter(|(i, _)| self.resolved_expr_cache.get(*i).is_none_or(Option::is_none))
            .filter_map(|(i, expr)| match expr {
                Expr::FieldAccess { table, field, field_range: Some(_) } => Some((ExprId(i), *table, field.clone())),
                _ => None,
            })
            .collect();
        // A workspace function a value written to another table (`Other.f = ns.f`) or
        // compared (`f == ns.Remove`) holds shows its harvested signature, as where it
        // is called. Only those: warming every such read harvests files nothing else
        // reads.
        let shown: HashSet<ExprId> = if super::deferred::harvesting() {
            HashSet::default()
        } else {
            self.ir.target_values.values().copied()
                .chain(self.ir.binary_op_sites.iter().flat_map(|site| match self.ir.expr(site.expr_id) {
                    Expr::BinaryOp { op: Operator::Equals | Operator::NotEquals, lhs, rhs } => vec![*lhs, *rhs],
                    _ => Vec::new(),
                }))
                .collect()
        };
        let mut functions: Vec<FunctionIndex> = Vec::new();
        for (read, receiver, field) in reads {
            let Some(receiver_type) = self.known_receiver_type(receiver, 0) else { continue };
            for idx in self.field_receiver_tables(&receiver_type.into_strip_opaque()) {
                let Some(fetched) = self.fetch_cross_file_field(idx, &field) else { continue };
                let func = match (&fetched.annotation, self.ir.expr(fetched.primary)) {
                    (Some(ValueType::Function(Some(func))), _) | (None, Expr::FunctionDef(func)) => *func,
                    _ => continue,
                };
                if func.is_external() && shown.contains(&read) {
                    functions.push(func);
                }
            }
        }
        for func in functions {
            self.ir.ensure_overlay(func);
        }
    }

    /// Read the fields this file's class constructors write (`---@class C` on a
    /// constructor, a `setmetatable` instance whose metatable names `C`) through the
    /// class (`fetch_cross_file_field`), so this file's copies of the class show the
    /// type every file reads them as (`Ir::refresh_class_field_copies`), the
    /// constructor's keys included. Not for a class whose only Lua file this is,
    /// which would harvest itself.
    fn warm_class_ctor_entries(&mut self) {
        let ext = std::sync::Arc::clone(&self.ir.ext);
        if ext.deferred_class_field_paths.is_empty() || crate::analysis::deferred::harvesting() {
            return;
        }
        let Some(path) = self.ir.file_path.clone() else { return };
        let mut ctors: Vec<(TableIndex, TableIndex, String)> = Vec::new();
        for (&ctor, &decl) in &self.ir.ctor_merged_class {
            if self.ir.class_tables.contains_key(&ctor) {
                continue;
            }
            if let Some(class) = self.ir.table(decl).class_name.clone() {
                ctors.push((ctor, decl, class));
            }
        }
        for (_, expr) in self.ir.local_exprs() {
            let Expr::TableConstructor(ctor) = *expr else { continue };
            if self.ir.class_tables.contains_key(&ctor) || self.ir.ctor_merged_class.contains_key(&ctor) {
                continue;
            }
            let Some(class) = self.ir.table(ctor).class_name.clone() else { continue };
            if let Some(&class_idx) = ext.classes.get(&class) {
                ctors.push((ctor, class_idx, class));
            }
        }
        ctors.sort();
        ctors.dedup();
        let mut reads: Vec<(TableIndex, String)> = Vec::new();
        for (ctor, view, class) in ctors {
            if !ext.deferred_class_field_paths.contains_key(&class)
                || ext.addon_ns_class_own_fields.contains_key(&class)
                || crate::analysis::deferred::single_lua_file(&ext, &class) == Some(path.as_path())
            {
                continue;
            }
            for (name, fi) in &self.ir.table(ctor).fields {
                if !crate::annotations::is_index_entry(name) && !matches!(self.ir.expr(fi.expr), Expr::FunctionDef(_)) {
                    reads.push((view, name.clone()));
                }
            }
        }
        reads.sort();
        for (view, name) in reads {
            self.fetch_cross_file_field(view, &name);
        }
    }

    /// Give the fields this file writes on the addon namespace and global tables
    /// the type the files writing them give them (`Ir::ensure_slot_overlay`) where
    /// the field is read at the write — through a table the write may not land on
    /// (the namespace `@class`'s copy of one) — as at its reads, and the fields the
    /// write reads its receiver through (`App.Flags` in `App.Flags.ready = v`) any
    /// cross-file type (`fetch_cross_file_field`). Only through receivers known
    /// without resolving them, as `warm_unresolved_field_reads`.
    fn warm_slot_write_targets(&mut self) {
        if self.ir.ext.deferred_slot_fields.is_empty() && self.ir.ext.deferred_class_field_paths.is_empty() {
            return;
        }
        let targets = std::mem::take(&mut self.ir.field_write_targets);
        for (scope, names) in &targets {
            let Some((root, path)) = names.split_first() else { continue };
            let Some((field, intermediates)) = path.split_last() else { continue };
            let Some(sym) = self.ir.get_symbol(&SymbolIdentifier::Name(root.clone()), *scope) else { continue };
            let ver = self.ir.version_for_scope(sym, *scope);
            let Some(mut receiver) = self.sym(sym).versions.get(ver).and_then(|v| v.resolved_type.clone()) else { continue };
            for name in intermediates {
                // The fields the write reads its receiver through are read there too.
                let tables = self.field_receiver_tables(&receiver.into_strip_opaque());
                for &idx in &tables {
                    self.fetch_cross_file_field(idx, name);
                }
                let types: Vec<ValueType> = tables.into_iter()
                    .filter_map(|idx| self.ir.get_field(idx, name)?.annotation.clone())
                    .collect();
                if types.is_empty() {
                    receiver = ValueType::Any;
                    break;
                }
                receiver = ValueType::make_union(types);
            }
            for idx in self.field_receiver_tables(&receiver.into_strip_opaque()) {
                self.ir.ensure_slot_overlay(idx, field);
            }
        }
        self.ir.field_write_targets = targets;
    }

    /// The type of `expr` as known without resolving it: a symbol's, a resolved
    /// expression's, or through a receiver known so, the annotation of the field
    /// read (`ns.Constants` in `ns.Constants.Map`).
    fn known_receiver_type(&mut self, expr: ExprId, depth: usize) -> Option<ValueType> {
        if let Some(Some(vt)) = self.resolved_expr_cache.get(expr.val()) {
            return Some(vt.clone());
        }
        match self.ir.exprs.get(expr.val())? {
            Expr::SymbolRef(sym, ver) => self.sym(*sym).versions[*ver].resolved_type.clone(),
            // A receiver a condition narrowed (`mod and mod.x`).
            &Expr::Grouped(inner) if depth < 8 => self.known_receiver_type(inner, depth + 1),
            &Expr::StripNil(inner) if depth < 8 => apply_strip(self.known_receiver_type(inner, depth + 1), ValueType::strip_nil),
            &Expr::StripFalsy(inner) if depth < 8 => apply_strip(self.known_receiver_type(inner, depth + 1), ValueType::strip_falsy),
            Expr::FieldAccess { table, field, .. } if depth < 8 => {
                let (table, field) = (*table, field.clone());
                let receiver = self.known_receiver_type(table, depth + 1)?.into_strip_opaque();
                let types: Vec<ValueType> = self.field_receiver_tables(&receiver).into_iter()
                    .filter_map(|idx| self.fetch_cross_file_field(idx, &field)?.annotation)
                    .collect();
                (!types.is_empty()).then(|| ValueType::make_union(types))
            }
            _ => None,
        }
    }

    /// Re-resolve branch merges once the fixpoint has settled, now counting an
    /// `any` branch. During the fixpoint the BranchMerge arm skips `any` branches:
    /// they are usually transient (a loop-carried self-reference, a forward call
    /// still resolving), and keeping one would pin the merge at `any` for good. An
    /// `any` still there now is the assigned value's real type, and skipping it
    /// would leave `local x = nil; if c then x = anyValue end` typed `nil`. Versions
    /// reading those merges are brought along, including aliases of another symbol
    /// when this pass re-typed the version they read; merge branches and version
    /// reads are only symbol reads, so this resolves no calls.
    fn finalize_any_branch_merges(&mut self) {
        self.any_branches_settled = true;
        let mut retyped: HashSet<(SymbolIndex, usize)> = HashSet::default();
        for _ in 0..4 {
            let mut changed = false;
            for si in 0..self.ir.symbols.len() {
                for vi in 0..self.ir.symbols[si].versions.len() {
                    let Some(ts) = self.ir.symbols[si].versions[vi].type_source else { continue };
                    let refresh = match *self.expr(ts) {
                        Expr::BranchMerge(_) => true,
                        Expr::SymbolRef(s, v) if s.val() != si => retyped.contains(&(s, v)),
                        _ => self.narrows_own_version(SymbolIndex(si), ts),
                    };
                    if !refresh { continue; }
                    if let Some(slot) = self.resolved_expr_cache.get_mut(ts.val()) {
                        *slot = None;
                    }
                    let fresh = self.resolve_expr(ts).map(|t| self.written_version_type(SymbolIndex(si), vi, t));
                    if self.resolve_work_count >= Self::MAX_RESOLVE_WORK {
                        self.any_branches_settled = false;
                        return;
                    }
                    let ver = &mut self.ir.symbols[si].versions[vi];
                    if fresh.is_some() && ver.resolved_type != fresh {
                        ver.resolved_type = fresh;
                        changed = true;
                        retyped.insert((SymbolIndex(si), vi));
                    }
                }
            }
            if !changed { break; }
        }
        self.any_branches_settled = false;
    }

    /// The type version `vi` of `si` holds, its source having resolved to
    /// `resolved`: a write of `nil` to a global a built-in stub declares
    /// (`Ir::stub_global_write`) leaves it the stub's type, which every other file
    /// reads it as — a file restoring a saved original that only reads `nil` here
    /// doesn't make the global `nil` for the rest of it. Decided each time the
    /// source resolves, which keeps its value: one that reads `nil` only until the
    /// fixpoint settles (a merge waiting on an `any` branch) types it in the end.
    fn written_version_type(&self, si: SymbolIndex, vi: usize, resolved: ValueType) -> ValueType {
        if !matches!(resolved, ValueType::Nil) {
            return resolved;
        }
        self.ir.stub_global_write(si, vi)
            .and_then(|stub| self.sym(stub).versions.last()?.resolved_type.clone())
            .unwrap_or(resolved)
    }

    /// True when `expr_id` is a narrowing whose operand resolved but which left
    /// nothing (`strip_nil` of `nil`, a type guard stripping the whole type).
    fn narrowing_emptied(&mut self, expr_id: ExprId) -> bool {
        match *self.expr(expr_id) {
            Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::CastRemove(inner, _) => {
                self.resolve_expr(inner).is_some()
            }
            _ => false,
        }
    }

    /// Whether the value an `Expr::AssignNarrow` records is non-nil: its type
    /// resolves without nil. For the `BranchMerge` of the values an if-chain's
    /// paths leave a field (`build_ir::process_pending_field_merges`), every
    /// path's value must be, an unresolved one counting as nil as it does alone.
    fn assigned_non_nil(&mut self, rhs: ExprId) -> bool {
        if let Expr::BranchMerge(paths) = self.expr(rhs) {
            let paths = paths.clone();
            return paths.into_iter().all(|path| ensure_sufficient_stack(|| self.assigned_non_nil(path)));
        }
        self.resolve_expr(rhs).is_some_and(|t| !t.contains_nil())
    }

    /// `reads_version` minus aliases of another symbol: the versions that only
    /// re-type `sym`'s own value (a narrowing, or the alias restoring it after a
    /// narrowed `and` operand). A cross-symbol alias (`self` in `function f:m()`)
    /// is left to the volatile retain pass; `tests/overlay-param-reassign.lua`
    /// relies on it keeping its early class type.
    fn narrows_own_version(&self, sym: SymbolIndex, expr_id: ExprId) -> bool {
        self.reads_version(expr_id)
            && !matches!(self.expr(expr_id), Expr::SymbolRef(s, _) if *s != sym)
    }

    /// True when `expr_id` types a version purely from another version: an alias
    /// (`SymbolRef`) or a narrowing wrapper around one.
    fn reads_version(&self, expr_id: ExprId) -> bool {
        let inner = match self.expr(expr_id) {
            Expr::SymbolRef(..) => return true,
            Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::StripTruthy(inner)
            | Expr::CastAdd(inner, _) | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _) => *inner,
            _ => return false,
        };
        matches!(self.expr(inner), Expr::SymbolRef(..))
    }

    /// Re-resolve symbols whose type stayed unknown through the fixpoint because
    /// a field they depend on was only added afterward by
    /// `resolve_deferred_field_assignments` / `resolve_deep_field_injections`.
    ///
    /// Only symbols that still lack a `resolved_type` are touched, so this never
    /// downgrades an already-resolved type. A few passes collapse short alias
    /// chains (`local A = Enum.Thing; local B = A.x`); the loop exits as soon as
    /// a pass makes no progress.
    fn reresolve_unresolved_after_deferred(&mut self) {
        const MAX_PASSES: usize = 8;
        for _ in 0..MAX_PASSES {
            let pending: Vec<(SymbolIndex, usize)> = self.ir.symbols.iter().enumerate()
                .flat_map(|(si, sym)| {
                    sym.versions.iter().enumerate()
                        .filter(|(_, ver)| ver.type_source.is_some() && ver.resolved_type.is_none())
                        .map(move |(vi, _)| (SymbolIndex(si), vi))
                })
                .collect();
            if pending.is_empty() {
                break;
            }
            let mut progressed = false;
            for (si, vi) in pending {
                let expr_id = self.ir.symbols[si.val()].versions[vi].type_source.unwrap();
                // Clear stale cache entry so resolve_expr re-evaluates from scratch.
                if let Some(slot) = self.resolved_expr_cache.get_mut(expr_id.val()) {
                    *slot = None;
                }
                if let Some(resolved) = self.resolve_expr(expr_id) {
                    let resolved = self.written_version_type(si, vi, resolved);
                    self.ir.symbols[si.val()].versions[vi].resolved_type = Some(resolved);
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
    }

    /// After the fixpoint loop, determine each local `@enum` table's value kind
    /// from its resolved field types. If all fields resolve to `number` → `Number`;
    /// all `string` → `String`; otherwise leave as `Number` (the default from prescan)
    /// and let the `mixed-enum-values` diagnostic report the issue.
    fn finalize_enum_kinds(&mut self) {
        for table_idx in 0..self.ir.tables.len() {
            if !self.ir.tables[table_idx].enum_kind.is_enum() { continue; }
            // Skip external tables (stubs) — their enum kind is authoritative
            if table_idx >= EXT_BASE { continue; }
            // Key enums are always String — skip value-based reclassification
            if self.ir.tables[table_idx].is_key_enum { continue; }
            let fields: Vec<ExprId> = self.ir.tables[table_idx].fields.values()
                .map(|f| f.expr)
                .collect();
            if fields.is_empty() { continue; }

            let resolved: Vec<Option<ValueType>> = fields.iter()
                .map(|&expr_id| self.resolve_expr(expr_id))
                .collect();
            let classification = EnumFieldClassification::from_types(
                resolved.iter().map(|v| v.as_ref())
            );
            self.ir.tables[table_idx].enum_kind = classification.to_enum_kind();
        }
    }

    pub(super) fn is_structurally_duplicate_type(&mut self, types: &[ValueType], new: &ValueType) -> bool {
        types.iter().any(|existing| {
            if existing == new { return true; }
            self.types_structurally_match(existing, new, 0)
        })
    }

    /// Compare two event-handler payload type lists for equivalence, treating a
    /// param as equal to a structurally identical one that resolved to different
    /// arena entries (each event materializes its own `table<K,V>`, `T[]` and
    /// `fun(...)` — see `resolve_event_param_type_mut`), as `types_structurally_match`
    /// compares them. Used by `claim_event_handler_method` so registering one named
    /// method for two structurally-identical events isn't misread as a payload
    /// conflict (which would revert the handler's projected typing).
    pub(super) fn payload_types_equivalent(&mut self, a: &[ValueType], b: &[ValueType]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        for (x, y) in a.iter().zip(b) {
            if x != y && !self.types_structurally_match(x, y, 0) {
                return false;
            }
        }
        true
    }

    /// Recursively compare two `ValueType`s for structural equivalence,
    /// treating `Table(Some(idx_a))` and `Table(Some(idx_b))` as equal when
    /// their metadata (class_name, field count/names) matches and their
    /// key/value and resolved field types match recursively, two signatures
    /// this file materialized from annotations (no definition) as equal when
    /// their parameter and return types match, and two unions or intersections
    /// as equal when their members do (`fun(...)?`).
    /// `depth` guards against unbounded recursion (e.g. circular field refs).
    fn types_structurally_match(&mut self, a: &ValueType, b: &ValueType, depth: usize) -> bool {
        match (a, b) {
            (ValueType::Union(ma), ValueType::Union(mb))
            | (ValueType::Intersection(ma), ValueType::Intersection(mb)) => {
                if depth > 8 || ma.len() != mb.len() { return false; }
                ma.iter().all(|x| mb.iter().any(|y| x == y || self.types_structurally_match(x, y, depth + 1)))
                    && mb.iter().all(|y| ma.iter().any(|x| x == y || self.types_structurally_match(x, y, depth + 1)))
            }
            (ValueType::Table(Some(idx_a)), ValueType::Table(Some(idx_b))) => {
                if self.ir.same_type(a, b) { return true; }
                if depth > 8 { return false; }
                let ta = self.ir.table(*idx_a);
                let tb = self.ir.table(*idx_b);
                if ta.class_name.is_some() || tb.class_name.is_some()
                    || ta.fields.len() != tb.fields.len()
                    || !ta.fields.keys().all(|k| tb.fields.contains_key(k))
                {
                    return false;
                }
                let containers = [
                    (ta.key_type.clone(), tb.key_type.clone()),
                    (ta.value_type.clone(), tb.value_type.clone()),
                ];
                let field_pairs: Vec<_> = ta.fields.iter()
                    .map(|(k, fa)| (fa.expr, tb.fields[k].expr))
                    .collect();
                // Lists whose element type isn't set yet differ by the type args of what
                // they hold (`{ NewPool("Frame") }`, `{ NewPool("Button") }`).
                if containers[1] == (None, None) {
                    let (held_a, held_b) = (self.held_instances(*idx_a), self.held_instances(*idx_b));
                    let within = |a: &[ValueType], b: &[ValueType]| a.iter().all(|x| b.iter().any(|y| self.ir.same_type(x, y)));
                    if !within(&held_a, &held_b) || !within(&held_b, &held_a) {
                        return false;
                    }
                }
                // Resolve all field expressions first (needs &mut self),
                // then compare — recursing for nested table types.
                let mut resolved = Vec::with_capacity(field_pairs.len());
                for (ea, eb) in field_pairs {
                    let mut field = |e: ExprId| self.resolve_expr(e).map(|ty| self.with_type_args(e, ty));
                    resolved.push((field(ea), field(eb)));
                }
                containers.into_iter().chain(resolved).all(|(ra, rb)| match (ra, rb) {
                    (Some(a), Some(b)) => a == b || self.types_structurally_match(&a, &b, depth + 1),
                    (None, None) => true,
                    _ => false,
                })
            }
            (ValueType::Function(Some(idx_a)), ValueType::Function(Some(idx_b)))
                if !idx_a.is_external() && !idx_b.is_external() =>
            {
                if depth > 8 { return false; }
                let (fa, fb) = (self.ir.func(*idx_a), self.ir.func(*idx_b));
                if fa.def_node != DefNode::DUMMY || fb.def_node != DefNode::DUMMY
                    || fa.args.len() != fb.args.len()
                    || fa.return_annotations.len() != fb.return_annotations.len()
                    || fa.is_vararg != fb.is_vararg
                {
                    return false;
                }
                let params: Vec<_> = (0..fa.args.len())
                    .map(|i| (self.ir.param_decl_type(fa, i).cloned(), self.ir.param_decl_type(fb, i).cloned()))
                    .collect();
                let returns: Vec<_> = fa.return_annotations.iter().cloned().map(Some)
                    .zip(fb.return_annotations.iter().cloned().map(Some))
                    .collect();
                params.into_iter().chain(returns).all(|(ra, rb)| match (ra, rb) {
                    (Some(a), Some(b)) => a == b || self.types_structurally_match(&a, &b, depth + 1),
                    (None, None) => true,
                    _ => false,
                })
            }
            _ => false,
        }
    }

    /// The classes with type args among the positional elements of `table`.
    fn held_instances(&mut self, table: TableIndex) -> Vec<ValueType> {
        let mut held: Vec<ValueType> = Vec::new();
        for element in self.table(table).array_fields.clone() {
            if let Some(ty) = self.resolve_expr(element).map(|ty| self.with_type_args(element, ty))
                && self.ir.holds_instance(&ty) && !held.contains(&ty)
            {
                held.push(ty);
            }
        }
        held
    }

    /// After the fixpoint loop, infer `key_type`/`value_type` for table constructors
    /// that have bracket-keyed fields (or array fields) but couldn't be fully resolved
    /// at Phase 1 (literals only), or that calls store elements into
    /// (`call_element_writes`, integer-keyed).
    fn infer_bracket_field_types(&mut self) -> bool {
        let mut table_indices: Vec<TableIndex> = self.ir.bracket_key_fields.keys().copied().collect();
        table_indices.extend(self.table_call_args.keys().copied()
            .filter(|idx| !self.ir.bracket_key_fields.contains_key(idx)));
        table_indices.extend(self.table_fill_calls.keys().copied()
            .filter(|idx| !self.ir.bracket_key_fields.contains_key(idx) && !self.table_call_args.contains_key(idx)));
        let mut made_progress = false;
        for table_idx in table_indices {
            // A map written over the scan's type for a field (`Ir::scanned_field_maps`)
            // is typed as below only once every one of its writes resolves, to types
            // of one kind; one whose entries differ keeps no element type, for good.
            if self.ir.scanned_field_maps.contains(&table_idx) {
                match self.field_map_entries_agree(table_idx) {
                    Some(true) => {}
                    Some(false) => {
                        let t = &mut self.ir.tables[table_idx.val()];
                        made_progress |= t.key_type.is_some() || t.value_type.is_some();
                        t.key_type = None;
                        t.value_type = None;
                        continue;
                    }
                    None if !self.elements_settled => continue,
                    None => {}
                }
            }
            let already_resolved = self.ir.tables[table_idx.val()].key_type.is_some();

            // If value_type was set from an annotation (`@type T[]`, `table<K,V>`),
            // bracket assignments must not override it — the annotation is authoritative.
            if already_resolved && self.ir.tables[table_idx.val()].value_type_annotated {
                continue;
            }
            if self.ir.tables[table_idx.val()].array_fields.is_empty() {
                made_progress |= self.infer_written_elements(table_idx);
                continue;
            }

            // If key_type/value_type were already set (Phase 1 literals or earlier
            // fixpoint iteration), update value_type from bracket assignment types.
            // Bracket-indexed assignments overwrite elements, so the assigned type
            // replaces the original element type (e.g. `parts[i] = parseInt(parts[i])`
            // changes a string[] to number[]).
            // Nil assignments are excluded — writing nil clears a slot, it does not
            // change the element type of the list (`written_element`).
            if already_resolved {
                let bracket_fields = self.ir.bracket_key_fields.get(&table_idx).cloned().unwrap_or_default();
                let call_writes = self.call_element_writes(table_idx);
                let mut new_types: Vec<ValueType> = Vec::new();
                let mut all_resolved = true;
                for (_, val_expr) in &bracket_fields {
                    if let Some(vt) = self.resolve_element_type(table_idx, *val_expr) {
                        if let Some(vt) = Self::written_element(vt) && !self.is_structurally_duplicate_type(&new_types, &vt) { new_types.push(vt); }
                    } else {
                        all_resolved = false;
                    }
                }
                for val_expr in call_writes {
                    if let Some(vt) = self.resolve_element_type(table_idx, val_expr) {
                        if let Some(vt) = Self::written_element(vt) && !self.is_structurally_duplicate_type(&new_types, &vt) { new_types.push(vt); }
                    } else {
                        all_resolved = false;
                    }
                }
                if all_resolved && !new_types.is_empty() {
                    let new_vt = if new_types.len() == 1 { new_types.pop().unwrap() }
                                 else { ValueType::make_union(new_types) };
                    let new_vt = self.with_agreed_type_args(table_idx, new_vt);
                    if self.ir.tables[table_idx.val()].value_type.as_ref() != Some(&new_vt) {
                        self.ir.tables[table_idx.val()].value_type = Some(new_vt);
                        made_progress = true;
                    }
                }
                continue;
            }

            let bracket_fields = self.ir.bracket_key_fields.get(&table_idx).cloned().unwrap_or_default();
            let array_fields = self.ir.tables[table_idx.val()].array_fields.clone();
            let constructor_bracket_count = self.ir.tables[table_idx.val()].constructor_bracket_count;
            // When the table has array fields (e.g. `{strsplit(",", s)}`), only process
            // constructor bracket fields on the first pass. Post-construction bracket
            // assignments (entries beyond constructor_bracket_count) are deferred to the
            // `already_resolved` branch on the next fixpoint iteration. This prevents
            // self-referential widening: `tbl[i] = converted_val` would otherwise union
            // with the original array field types on the same pass, causing reads like
            // `local val = tbl[i]` to see both original and converted types.
            // When there are no array fields (e.g. `local t = {}; t[1] = val`), process
            // all bracket fields immediately since they are the only type source.
            //
            // ORDERING INVARIANT: This relies on BracketIndex expressions resolving in
            // the fixpoint iteration where value_type is first set (from array fields).
            // Once resolved, non-volatile expressions are removed from `pending` and
            // won't be re-resolved when the `already_resolved` branch later replaces
            // value_type with the post-construction assignment types.
            let defer_post_construction = !array_fields.is_empty()
                && bracket_fields.len() > constructor_bracket_count;
            let effective_bracket_fields = if defer_post_construction {
                &bracket_fields[..constructor_bracket_count]
            } else {
                &bracket_fields[..]
            };

            let mut key_types: Vec<ValueType> = Vec::new();
            let mut val_types: Vec<ValueType> = Vec::new();
            let mut all_resolved = true;
            let mut keyed_by_writes = false;

            for (i, (key_expr, val_expr)) in effective_bracket_fields.iter().enumerate() {
                if let Some(kt) = self.resolve_expr_to_broad_type(*key_expr) {
                    if !key_types.contains(&kt) { key_types.push(kt); }
                } else {
                    all_resolved = false;
                }
                keyed_by_writes |= i >= constructor_bracket_count && !self.is_append_key(table_idx, *key_expr);
                if let Some(vt) = self.resolve_element_type(table_idx, *val_expr) {
                    // Nil assignments clear a slot — don't include nil in the inferred element type
                    if let Some(vt) = Self::written_element(vt) && !self.is_structurally_duplicate_type(&val_types, &vt) { val_types.push(vt); }
                } else {
                    all_resolved = false;
                }
            }

            // Values calls store (`table.insert(t, v)`) are integer-keyed elements.
            let call_writes = self.call_element_writes(table_idx);
            if !call_writes.is_empty() && !key_types.contains(&ValueType::Number) {
                key_types.push(ValueType::Number);
            }
            for val_expr in call_writes {
                if let Some(vt) = self.resolve_element_type(table_idx, val_expr) {
                    if let Some(vt) = Self::written_element(vt) && !self.is_structurally_duplicate_type(&val_types, &vt) { val_types.push(vt); }
                } else {
                    all_resolved = false;
                }
            }

            // Also consider array (positional) fields.
            // Unlike bracket assignments, nil in a constructor (`{nil, 1}`) is kept
            // because it's an explicit positional element, not a slot-clearing write.
            if !array_fields.is_empty() {
                if !key_types.contains(&ValueType::Number) {
                    key_types.push(ValueType::Number);
                }
                for af in &array_fields {
                    if let Some(vt) = self.resolve_element_type(table_idx, *af) {
                        if !self.is_structurally_duplicate_type(&val_types, &vt) { val_types.push(vt); }
                    } else {
                        all_resolved = false;
                    }
                }
            }

            if !all_resolved || key_types.is_empty() || val_types.is_empty() {
                continue;
            }

            // When the table constructor has positional elements AND later bracket
            // assignments mutate elements, save the original array-only element type
            // for display purposes (hover/inlay hints). The resolved value_type
            // (union of both) is used for type checking; initial_value_type preserves
            // what the constructor produced so `{strsplit(","  , s)}` shows `string[]`.
            let has_post_construction = bracket_fields.len() > constructor_bracket_count;
            if !array_fields.is_empty() && has_post_construction {
                let mut initial_types: Vec<ValueType> = Vec::new();
                for af in &array_fields {
                    if let Some(vt) = self.resolve_element_type(table_idx, *af)
                        && !self.is_structurally_duplicate_type(&initial_types, &vt)
                    {
                        initial_types.push(vt);
                    }
                }
                if !initial_types.is_empty() {
                    let initial_vt = if initial_types.len() == 1 { initial_types.pop().unwrap() }
                                     else { ValueType::make_union(initial_types) };
                    let initial_vt = self.with_agreed_type_args(table_idx, initial_vt);
                    self.ir.tables[table_idx.val()].initial_value_type = Some(initial_vt);
                }
            }

            let key = if key_types.len() == 1 { key_types.pop().unwrap() }
                      else { ValueType::make_union(key_types) };
            // Strip nil from inferred key type — nil keys can't exist in a Lua table.
            let key = key.strip_nil();
            if matches!(&key, ValueType::Union(types) if types.is_empty()) { continue; }
            let val = if val_types.len() == 1 { val_types.pop().unwrap() }
                      else { ValueType::make_union(val_types) };
            let val = self.with_agreed_type_args(table_idx, val);
            self.ir.tables[table_idx.val()].key_type = Some(key);
            self.ir.tables[table_idx.val()].value_type = Some(val);
            if keyed_by_writes {
                self.ir.write_keyed_tables.insert(table_idx);
            }
            made_progress = true;
        }
        made_progress
    }

    /// Whether the writes into the field-held map `table_idx` — its constructor's
    /// entries, positional ones included, later bracket writes and stored values —
    /// give its elements types of one kind (`map_entries_differ`). `None` while one
    /// doesn't resolve.
    fn field_map_entries_agree(&mut self, table_idx: TableIndex) -> Option<bool> {
        let mut types = self.written_value_types(table_idx)?;
        for value in self.ir.tables[table_idx.val()].array_fields.clone() {
            let vt = self.resolve_element_type(table_idx, value)?;
            if !self.is_structurally_duplicate_type(&types, &vt) {
                types.push(vt);
            }
        }
        let mut distinct: Vec<ValueType> = Vec::new();
        for vt in types {
            let vt = vt.strip_nil();
            if !matches!(&vt, ValueType::Union(members) if members.is_empty())
                && !self.is_structurally_duplicate_type(&distinct, &vt)
            {
                distinct.push(vt);
            }
        }
        Some(!super::map_entries_differ(&distinct))
    }

    /// Resolve an expression to its broad type (stripping specific literal values).
    pub(super) fn resolve_expr_to_broad_type(&mut self, expr_id: ExprId) -> Option<ValueType> {
        let resolved = self.resolve_expr(expr_id)?;
        Some(Self::broaden_type(resolved))
    }

    /// The broad type of `expr_id` as an element of `table`, which it is written into,
    /// with the type args its value has.
    pub(super) fn resolve_element_type(&mut self, table: TableIndex, expr_id: ExprId) -> Option<ValueType> {
        self.resolve_expr_to_broad_type(expr_id).map(|ty| self.with_element_type_args(table, expr_id, ty))
    }

    /// [`Self::with_type_args`] for `value` written into `table`: one keeping the element
    /// already there (`t[k] = t[k] or New()`) has those of what it is otherwise.
    pub(super) fn with_element_type_args(&mut self, table: TableIndex, value: ExprId, ty: ValueType) -> ValueType {
        let mut own = value;
        if let Expr::BinaryOp { op: Operator::Or, lhs, rhs } = *self.expr(self.ir.ungrouped(value))
            && let Expr::BracketIndex { table: read, .. } | Expr::FieldAccess { table: read, .. } = *self.expr(self.ir.ungrouped(lhs))
            && self.ir.find_table_index(read) == Some(table)
        {
            own = rhs;
        }
        self.with_type_args(own, ty)
    }

    /// `ty`, what the elements of `table` read as from some of the writes into it, with
    /// its classes' type args only where every write has them: a list a constructor
    /// starts (`{ NewPool("Frame") }`) is read by its elements, whatever is added later.
    /// Without them where other files write into the table too.
    pub(super) fn with_agreed_type_args(&mut self, table: TableIndex, ty: ValueType) -> ValueType {
        if table.is_external() || !self.ir.holds_instance(&ty) {
            return ty;
        }
        if self.foreign_filled_tables.contains(&table) {
            return self.ir.split_instance(ty).0;
        }
        let mut writes = self.ir.tables[table.val()].array_fields.clone();
        writes.extend(self.ir.bracket_key_fields.get(&table).into_iter().flatten().map(|&(_, value)| value));
        writes.extend(self.call_element_writes(table));
        if let Some(super::AddedElements { values, calls }) = self.added_elements.get(&table).cloned() {
            writes.extend(values);
            for (call, pos) in calls {
                writes.extend(self.call_element_writes_at(call, pos));
            }
        }
        let agree = writes.into_iter().all(|write| {
            let Some(written) = self.resolve_element_type(table, write) else { return false };
            let known = Self::type_members(&ty);
            Self::type_members(&written).iter()
                .filter(|m| matches!(m, ValueType::Table(_)))
                .all(|m| known.iter().any(|k| self.ir.same_type(k, m)))
        });
        if agree { ty } else { self.ir.split_instance(ty).0 }
    }

    /// The members of a union, or the one type `ty` is.
    fn type_members(ty: &ValueType) -> &[ValueType] {
        match ty {
            ValueType::Union(members) => members,
            single => std::slice::from_ref(single),
        }
    }

    /// Strip specific literal values from a type, keeping only the broad category.
    fn broaden_type(vt: ValueType) -> ValueType {
        match vt {
            ValueType::String(_) | ValueType::CaseInsensitive(_) => ValueType::String(None),
            ValueType::Boolean(_) => ValueType::Boolean(None),
            // The `false` of `f(x) or false` marks a value known to be missing.
            ValueType::Union(types) => {
                let broad: Vec<ValueType> = types.into_iter()
                    .map(|ty| if ty == ValueType::Boolean(Some(false)) { ty } else { Self::broaden_type(ty) })
                    .collect();
                ValueType::make_union(broad)
            }
            other => other,
        }
    }

    /// The versions typed by reading one of `versions` (`local n = a`, `a.x`, `a + 1`, a
    /// call of a function returning it, and what reads those in turn), which may have
    /// settled on the type it had before: a narrowing added, or refined, after they
    /// resolved.
    fn version_readers(&self, versions: Vec<(SymbolIndex, usize)>) -> HashSet<(SymbolIndex, usize)> {
        let mut found = HashSet::default();
        if versions.is_empty() {
            return found;
        }
        let mut readers: HashMap<(SymbolIndex, usize), Vec<(SymbolIndex, usize)>> = HashMap::default();
        let mut callers: HashMap<SymbolIndex, Vec<(SymbolIndex, usize)>> = HashMap::default();
        for (si, sym) in self.ir.symbols.iter().enumerate() {
            for (vi, version) in sym.versions.iter().enumerate() {
                let reader = (SymbolIndex(si), vi);
                let mut exprs: Vec<ExprId> = version.type_source.into_iter().collect();
                let mut tables: HashSet<TableIndex> = HashSet::default();
                while let Some(expr) = exprs.pop() {
                    match self.expr(expr) {
                        Expr::SymbolRef(read, ver) => readers.entry((*read, *ver)).or_default().push(reader),
                        // Its own type is the table, but what reads that reads its fields.
                        Expr::TableConstructor(table) if !table.is_external() && tables.insert(*table) => {
                            let table = self.table(*table);
                            exprs.extend(table.fields.values().flat_map(|f| std::iter::once(f.expr).chain(f.extra_exprs.iter().copied())));
                            exprs.extend(&table.array_fields);
                        }
                        other => other.push_operands(&mut exprs),
                    }
                    if let Some(call) = self.ir.call_resolutions.get(&expr)
                        && !call.func_idx.is_external()
                    {
                        for &ret in &self.func(call.func_idx).rets {
                            callers.entry(ret).or_default().push(reader);
                        }
                    }
                }
            }
        }
        let mut queue = versions;
        while let Some(version) = queue.pop() {
            let reading = readers.get(&version).into_iter().chain(callers.get(&version.0)).flatten();
            for &reader in reading {
                if found.insert(reader) {
                    queue.push(reader);
                }
            }
        }
        found
    }

    /// Process deferred sibling narrowings from build_ir. These are multi-return siblings
    /// where the callee was a FieldAccess that couldn't be resolved at build time (cross-file).
    /// Now during the fixpoint loop, try to resolve the func_expr and check for return-only
    /// overloads. If found, create OverloadNarrow versions for the siblings.
    fn resolve_deferred_sibling_narrowings(&mut self, pending: &mut Vec<(SymbolIndex, usize)>) {
        if self.deferred_sibling_narrowings.is_empty() {
            return;
        }
        let mut entries = std::mem::take(&mut self.deferred_sibling_narrowings);
        // Process entries carrying more narrowing context last. `rewrite_sym_refs_in_subtree`
        // only advances a ref to a *newer* version (higher index), so the last-applied
        // narrowing for a given sibling+scope wins. When several early-exit guards in the
        // same scope produce overlapping deferred entries (e.g. `[(0,StripTruthy)]` then
        // `[(0,StripTruthy),(1,StripNil)]`), the most complete one must win so the
        // OverloadNarrow filters against every active guard.
        entries.sort_by_key(|e| e.narrowed.len());
        let mut remaining = Vec::new();
        let mut rewrote_any = false;
        let mut narrowed_versions: Vec<(SymbolIndex, usize)> = Vec::new();
        for entry in entries {
            // Try to resolve the func expression to get the function type
            let func_type = self.resolve_expr(entry.func_expr);
            let has_return_overloads = match func_type {
                Some(ValueType::Function(Some(func_idx))) => {
                    self.ir.func(func_idx).overloads.iter().any(|o| o.is_return_only)
                }
                Some(_) => false, // Resolved but not a function — no overloads
                None => {
                    // Still can't resolve — keep for next iteration
                    remaining.push(entry);
                    continue;
                }
            };
            if has_return_overloads {
                for &(ret_index, sibling_idx) in &entry.siblings {
                    // Skip the guard symbol(s) — they already have their own
                    // StripNil/StripFalsy version from the build_ir phase.
                    // Creating an OverloadNarrow for a guard and rewriting its
                    // refs would apply the narrowed type beyond the `and` RHS
                    // scope (e.g. to the LHS of the `and` expression), causing
                    // false-positive `redundant-or` diagnostics.
                    //
                    // This is the deferred-path equivalent of `narrow_siblings`'
                    // `sibling_idx == sym_idx` check — since the triggering
                    // symbol index is not stored in the deferred entry, we match
                    // by return position instead. This is slightly broader: when
                    // multiple positions are narrowed (e.g. `a and b and <expr>`),
                    // ALL siblings at narrowed positions are skipped, whereas the
                    // non-deferred path only skips the single `sym_idx` per call.
                    // The `sort_by_key(|e| e.narrowed.len())` ordering mitigates
                    // this: smaller (less-narrowed) entries run first, giving
                    // siblings their OverloadNarrow before a broader entry skips
                    // them.
                    if entry.narrowed.iter().any(|(pos, _)| *pos == ret_index) {
                        continue;
                    }
                    // Skip siblings reassigned since the multi-return assignment.
                    // `sibling_was_reassigned` sees through OverloadNarrow versions
                    // so a partial deferred entry (processed earlier by the
                    // narrowed.len() sort) doesn't block a fuller one from
                    // re-narrowing the same sibling with the complete guard set.
                    if self.sibling_was_reassigned(sibling_idx, entry.scope, ret_index, entry.call_range) {
                        continue;
                    }
                    // Do NOT add to narrowed_symbols — OverloadNarrow computes the correct type
                    if let Some(new_ver) = self.ir.push_overload_narrow_version(
                        sibling_idx, entry.scope, entry.func_expr, ret_index, entry.narrowed.clone(),
                    ) {
                        // Refs to `sibling_idx` in the scope subtree were lowered
                        // before this deferred narrowing ran and still point at the
                        // pre-narrow version. Redirect them to the OverloadNarrow
                        // version so downstream diagnostics see the narrowed type.
                        if self.rewrite_sym_refs_in_subtree(sibling_idx, entry.scope, new_ver, entry.guarded_from) {
                            rewrote_any = true;
                        }
                        // The post-block `BranchMerge` version was built in Phase 1
                        // (build_ir), before this deferred narrowing existed, so its
                        // branch contribution still points at the pre-narrow version.
                        // Redirect that contribution so the narrowed sibling type flows
                        // past the merge (cross-file siblings only reach here in Phase 2).
                        if self.redirect_branch_merge_for_sibling(sibling_idx, new_ver, entry.scope) {
                            rewrote_any = true;
                        }
                        pending.push((sibling_idx, new_ver));
                        narrowed_versions.push((sibling_idx, new_ver));
                    }
                }
            } else if let Some(ValueType::Function(Some(func_idx))) = &func_type {
                // Function resolved but has no overloads yet. If it also has no
                // return annotations, it might gain overloads from tail-call or
                // pass-through propagation during stall recovery. Retain the entry.
                if self.ir.func(*func_idx).return_annotations.is_empty() {
                    remaining.push(entry);
                    continue;
                }
            }
        }
        // A rewritten ref may be wrapped by parent expressions (e.g. a `StripNil`
        // applied to the argument by an earlier nil-guard) whose cached type is
        // now stale. Clearing the entire cache is broader than strictly necessary
        // (only transitively-dependent parents need invalidation), but deferred
        // sibling narrowings are rare and building a parent-expression dependency
        // graph isn't worth the complexity. A targeted approach would track
        // rewritten ExprIds and walk their parent chain, but there is no
        // parent-pointer map in the IR.
        if rewrote_any {
            self.resolved_expr_cache.fill(None);
            let stale = self.version_readers(narrowed_versions);
            pending.retain(|version| !stale.contains(version));
            // In the order they were declared, so mostly behind what they read.
            let mut stale: Vec<_> = stale.into_iter().collect();
            stale.sort_unstable();
            pending.extend(stale);
        }
        self.deferred_sibling_narrowings = remaining;
    }

    /// Expand single-return tail-call functions during Phase 2. When a function's
    /// only return is a tail call (FunctionRet at slot 0 backed by a FunctionCall
    /// expression) and the callee is now known to have more return slots, create
    /// additional FunctionRet symbols at higher slots so hover and call-site
    /// resolution see the full multi-return signature.
    ///
    /// Returns the newly created (SymbolIndex, version_index) pairs for the caller
    /// to add to the pending-resolution list.
    fn expand_resolved_tail_call_returns(&mut self) -> Vec<(SymbolIndex, usize)> {
        let mut new_pending: Vec<(SymbolIndex, usize)> = Vec::new();

        // Collect candidate functions: local functions with no return annotations,
        // no synthesized return-only overloads, and rets whose max slot is 0.
        // The `max_slot > 0` check makes already-expanded functions O(rets.len())
        // to skip — acceptable since this runs only on fixpoint stall (typically
        // 0–2 times per file).
        let mut candidates: Vec<FunctionIndex> = Vec::new();
        for (fi, func) in self.ir.functions.iter().enumerate() {
            if !func.return_annotations.is_empty() { continue; }
            if func.overloads.iter().any(|o| o.is_return_only) { continue; }
            if func.rets.is_empty() { continue; }

            // Check max slot across all rets — once expanded, max_slot > 0
            // and the function is skipped on all subsequent iterations.
            let max_slot = func.rets.iter()
                .filter_map(|&sym_idx| {
                    if sym_idx.is_external() { return None; }
                    match &self.ir.symbols[sym_idx.val()].id {
                        SymbolIdentifier::FunctionRet(_, slot) => Some(*slot),
                        _ => None,
                    }
                })
                .max()
                .unwrap_or(0);
            if max_slot > 0 { continue; }
            candidates.push(FunctionIndex(fi));
        }

        for func_id in candidates {
            let rets = self.ir.functions[func_id.val()].rets.clone();

            // Group by DefNode
            let mut groups: HashMap<(u32, u32), Vec<(usize, SymbolIndex)>> = HashMap::default();
            for &sym_idx in &rets {
                if sym_idx.is_external() { continue; }
                let sym = &self.ir.symbols[sym_idx.val()];
                let SymbolIdentifier::FunctionRet(_, slot) = sym.id else { continue };
                let Some(ver) = sym.versions.first() else { continue };
                let key = (ver.def_node.start, ver.def_node.end);
                groups.entry(key).or_default().push((slot, sym_idx));
            }

            // For each pure tail call at slot 0, check callee's arity
            for group in groups.values() {
                if group.len() != 1 { continue; }
                let &(slot, sym_idx) = &group[0];
                if slot != 0 { continue; }

                let sym = &self.ir.symbols[sym_idx.val()];
                let scope_idx = sym.scope_idx;
                let Some(ver) = sym.versions.first() else { continue };
                let def_node = ver.def_node;
                let Some(type_source) = ver.type_source else { continue };

                // Must be a FunctionCall at ret_index 0
                let expr = self.ir.expr(type_source).clone();
                let (callee_func_expr, args, arg_ranges, call_range, is_method_call) = match &expr {
                    Expr::FunctionCall { func, args, arg_ranges, ret_index: 0, call_range, is_method_call, .. } =>
                        (*func, args.clone(), arg_ranges.clone(), *call_range, *is_method_call),
                    _ => continue,
                };

                // Resolve the callee's function type
                let Some(callee_type) = self.resolve_expr(callee_func_expr) else { continue };
                let callee_type = callee_type.into_strip_opaque();
                let callee_func_idx = match callee_type {
                    ValueType::Function(Some(idx)) => idx,
                    ValueType::Union(ref types) | ValueType::Intersection(ref types) => {
                        match types.iter().find_map(|t| match t {
                            ValueType::Function(Some(idx)) => Some(*idx),
                            _ => None,
                        }) {
                            Some(idx) => idx,
                            None => continue,
                        }
                    }
                    _ => continue,
                };

                // Determine callee's return arity.
                // Mutual recursion is safe: if A tail-calls B and B tail-calls A,
                // both have max_slot == 0 and callee_arity == 1, so neither expands.
                // Only a callee with already-established arity > 1 (from annotations
                // or multi-expression returns) triggers expansion.
                let callee_func_idx = self.ir.own_definition(callee_func_idx).unwrap_or(callee_func_idx);
                let callee_arity = self.projected_call_arity(type_source, callee_func_idx)
                    .unwrap_or_else(|| self.declared_return_arity(callee_func_idx));

                if callee_arity <= 1 { continue; }

                // Expand: create FunctionRet symbols for slots 1..callee_arity
                for new_slot in 1..callee_arity {
                    let new_expr = Expr::FunctionCall {
                        func: callee_func_expr,
                        args: args.clone(),
                        arg_ranges: arg_ranges.clone(),
                        ret_index: new_slot,
                        call_range,
                        discarded: false,
                        is_method_call,
                    };
                    let new_expr_id = self.ir.push_expr(new_expr);
                    let symbol_idx = self.ir.insert_symbol(
                        SymbolIdentifier::FunctionRet(func_id, new_slot),
                        scope_idx,
                        def_node,
                    );
                    self.ir.set_type_source(symbol_idx, new_expr_id);
                    let func_def = self.ir.functions.get_mut(func_id.val()).unwrap();
                    if !func_def.rets.contains(&symbol_idx) {
                        func_def.rets.push(symbol_idx);
                    }
                    new_pending.push((symbol_idx, 0));
                }

                // Propagate callee's return-only overloads to the wrapper so
                // callers of the wrapper benefit from sibling narrowing.
                let callee_overloads = self.call_site_return_overloads(type_source, callee_func_idx);
                if !callee_overloads.is_empty() {
                    let func_def = self.ir.functions.get_mut(func_id.val()).unwrap();
                    for ovl in callee_overloads {
                        func_def.push_unique_overload(ovl);
                    }
                    self.ir.synthesized_overload_funcs.insert(func_id);
                }
            }
        }
        new_pending
    }

    /// How many values a function returns: its `@return` count, else one past the
    /// highest slot its `return` statements fill.
    fn declared_return_arity(&self, func_idx: FunctionIndex) -> usize {
        let func = self.func(func_idx);
        if !func.return_annotations.is_empty() {
            return func.return_annotations.len();
        }
        func.rets.iter()
            .filter_map(|&s| match &self.sym(s).id {
                SymbolIdentifier::FunctionRet(_, idx) => Some(*idx + 1),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            // `@return self` / `built` is no slot of either list.
            .max(usize::from(func.returns_self || func.returns_built))
    }

    /// The trailing `returns<F>` projection of `callee` and the function the
    /// resolved call `call` bound to its `F`, as `(projection slot, F)`. `None`
    /// when the projection isn't `callee`'s last `@return` (`returns<F>` then
    /// `@return string` is `return f(), "s"`, which keeps F's first value only),
    /// is offset (`returns<F, index>`, positioned by a literal argument), or the
    /// call bound no function to `F`.
    fn call_projected_function(&self, call: ExprId, callee: FunctionIndex) -> Option<(usize, FunctionIndex)> {
        let callee_func = self.func(callee);
        let (&slot, proj) = callee_func.return_projections.iter().max_by_key(|(slot, _)| **slot)?;
        if slot + 1 < callee_func.return_annotations.len() { return None; }
        let ProjectionKind::Return(name, None) = proj else { return None };
        let f_idx = self.ir.call_resolutions.get(&call)?.generic_subs.iter()
            .find_map(|(generic, bound, _)| match bound {
                ValueType::Function(Some(f)) if generic == name => Some(*f),
                _ => None,
            })?;
        Some((slot, f_idx))
    }

    /// The call `call`'s `returns<F>` stands for.
    fn projected_call(&self, call: ExprId) -> Option<&super::resolve_call::ProjectedCall> {
        match self.expr(call) {
            Expr::FunctionCall { func, .. } => self.projected_calls.get(func),
            _ => None,
        }
    }

    /// How many values the resolved call `call` returns when its callee ends in a
    /// `returns<F>` projection: the slots before the projection plus every value of
    /// the `F` this call bound. Likewise a value per key the call passes (`...T[K]`).
    /// The callee's `@return` list counts either as one slot, so a function that only
    /// tail-calls it (`return run(f)`) would otherwise keep just the first value.
    /// `None` for a callee ending in neither.
    fn projected_call_arity(&self, call: ExprId, callee: FunctionIndex) -> Option<usize> {
        if let Some((slot, f_idx)) = self.call_projected_function(call, callee) {
            let keyed = self.projected_call(call).and_then(|c| c.keyed_arity);
            return Some(slot + keyed.map_or_else(|| self.declared_return_arity(f_idx), |(arity, _)| arity));
        }
        let keys = self.ir.call_resolutions.get(&call)?.key_arguments.as_ref()?;
        self.ir.keyed_call_arity(self.func(callee), keys)
    }

    /// `callee`'s return-only overloads as the call `call` returns them, for a
    /// function that only tail-calls it and takes them on. The generics the call
    /// bound are substituted, and a case ending in the trailing `returns<F>` — its
    /// placeholder slot reads `any` — ends instead in every value of the function
    /// bound to `F`: `pcall(f)`'s `(true, returns<F>) | (false, string)` gives
    /// `(true, <f's returns>) | (false, string)`. One ending in a value per key ends in
    /// the call's (`call_cases`).
    fn call_site_return_overloads(&mut self, call: ExprId, callee: FunctionIndex) -> Vec<ResolvedOverload> {
        let mut overloads: Vec<ResolvedOverload> = self.func(callee).overloads.iter()
            .filter(|o| o.is_return_only)
            .cloned()
            .collect();
        if overloads.is_empty() { return overloads; }
        let resolution = self.ir.call_resolutions.get(&call);
        let subs: HashMap<String, ValueType> = resolution.map(CallResolution::generic_bindings).unwrap_or_default();
        let keys = resolution.and_then(|cr| cr.key_arguments.clone());
        let unbound = resolution.map(|cr| cr.unbound_generics.clone()).unwrap_or_default();
        let context = ReturnContext::new(keys.as_ref(), &unbound).nested();
        if keys.is_some() {
            return self.call_cases(callee, context, &subs);
        }
        let callee_expr = match self.expr(call) {
            Expr::FunctionCall { func, .. } => Some(*func),
            _ => None,
        };
        let keyed = self.projected_call(call).and_then(|c| c.keyed_arity);
        let projected = self.call_projected_function(call, callee).and_then(|(slot, f_idx)| {
            let arity = keyed.map_or_else(|| self.declared_return_arity(f_idx), |(arity, _)| arity);
            let returns = (0..arity).map(|k| {
                let of_call = callee_expr.and_then(|callee| self.projected_call_value(callee, f_idx, k, None)).flatten();
                let f = self.func(f_idx);
                of_call.or_else(|| match f.return_annotations.is_empty() {
                    true => super::queries::return_type_at_slot(&self.ir, &f.rets, k),
                    false => f.return_annotations.get(f.effective_return_index(k)).cloned(),
                })
            }).collect::<Option<Vec<_>>>()?;
            Some((slot, returns, keyed.map_or_else(|| self.func(f_idx).has_vararg_return, |(_, open)| open)))
        });
        for ovl in &mut overloads {
            if let Some((slot, f_returns, f_vararg)) = &projected
                && ovl.returns.len() == slot + 1
                && matches!(ovl.returns[*slot], ValueType::Any)
            {
                ovl.returns.truncate(*slot);
                ovl.returns.extend(f_returns.iter().cloned());
                ovl.has_vararg_tail |= *f_vararg;
                ovl.returns_raw.clear();
            }
            ovl.returns = ovl.returns.iter().map(|t| self.bind_return_type(t, &subs, context)).collect();
        }
        overloads
    }

    /// Detect functions whose single return statement re-returns values from a
    /// destructured multi-return call (with possible `@as` casts), and propagate
    /// the callee's return-only overloads to the wrapper using a nil-pattern
    /// split of the wrapper's resolved return types. Returns true if any
    /// overloads were propagated.
    ///
    /// Pattern: `local a, b = Callee(...); return a --[[@as T?]], b`
    /// Detection: trace each FunctionRet's type_source (or original_type_source
    /// for @as positions) back through SymbolRef → FunctionCall to identify the
    /// underlying callee. All positions must trace to the same call site.
    fn propagate_passthrough_return_overloads(&mut self) -> bool {
        let mut propagated = false;

        // Build the candidate set on first call; reuse on subsequent iterations.
        let candidates = self.passthrough_candidates.get_or_insert_with(|| {
            let mut cands = Vec::new();
            for (fi, func) in self.ir.functions.iter().enumerate() {
                if !func.return_annotations.is_empty() { continue; }
                if func.rets.is_empty() { continue; }
                cands.push(FunctionIndex(fi));
            }
            cands
        }).clone();

        let mut remaining: Vec<FunctionIndex> = Vec::new();

        for func_id in candidates {
            // Skip if this candidate already gained overloads in a prior iteration
            if self.ir.functions[func_id.val()].overloads.iter().any(|o| o.is_return_only) {
                continue;
            }
            let rets = self.ir.functions[func_id.val()].rets.clone();

            // Group by DefNode to find return statements
            let mut groups: HashMap<(u32, u32), Vec<(usize, SymbolIndex)>> = HashMap::default();
            for &sym_idx in &rets {
                if sym_idx.is_external() { continue; }
                let sym = &self.ir.symbols[sym_idx.val()];
                let SymbolIdentifier::FunctionRet(_, slot) = sym.id else { continue };
                let Some(ver) = sym.versions.first() else { continue };
                let key = (ver.def_node.start, ver.def_node.end);
                groups.entry(key).or_default().push((slot, sym_idx));
            }

            // Must be a single return statement with arity >= 2
            if groups.len() != 1 { continue; }
            let mut group = groups.into_values().next().unwrap();
            group.sort_by_key(|(slot, _)| *slot);
            if group.len() < 2 { continue; }

            // For each position, trace back to the underlying callee FunctionCall.
            // Use type_source first, then original_type_source (for @as positions).
            // Track which positions have @as (traced via original_type_source).
            let mut callee_call_range: Option<(u32, u32)> = None;
            let mut callee_func_idx: Option<FunctionIndex> = None;
            let mut all_traced = true;
            let mut has_as_cast: Vec<bool> = Vec::new();

            for &(_, sym_idx) in &group {
                let (ts, ots) = {
                    let sym = &self.ir.symbols[sym_idx.val()];
                    let Some(ver) = sym.versions.first() else { all_traced = false; break; };
                    (ver.type_source, ver.original_type_source)
                };

                // Try type_source first (direct SymbolRef), then original_type_source (@as)
                let (traced, is_as) = match self.trace_ret_to_callee_call(ts) {
                    Some(result) => (Some(result), false),
                    None => match self.trace_ret_to_callee_call(ots) {
                        Some(result) => (Some(result), true),
                        None => (None, false),
                    }
                };

                match traced {
                    Some((cr, fi)) => {
                        has_as_cast.push(is_as);
                        if let Some(existing_cr) = callee_call_range {
                            if existing_cr != cr {
                                all_traced = false;
                                break;
                            }
                        } else {
                            callee_call_range = Some(cr);
                            callee_func_idx = Some(fi);
                        }
                    }
                    None => {
                        all_traced = false;
                        break;
                    }
                }
            }

            if !all_traced { remaining.push(func_id); continue; }
            let Some(callee_func_idx) = callee_func_idx else { remaining.push(func_id); continue; };

            // Check if callee has return-only overloads
            let callee_overloads: Vec<ResolvedOverload> = self.func(callee_func_idx)
                .overloads.iter()
                .filter(|o| o.is_return_only)
                .cloned()
                .collect();
            if callee_overloads.is_empty() { remaining.push(func_id); continue; }

            let any_as_cast = has_as_cast.iter().any(|&x| x);

            // For positions with @as casts, resolve the wrapper's return type
            // so we can apply nil-pattern splitting on those positions.
            let mut resolved_types: Vec<Option<ValueType>> = Vec::new();
            if any_as_cast {
                for &(_, sym_idx) in &group {
                    let ver = &self.ir.symbols[sym_idx.val()].versions[0];
                    let rt = ver.type_source.and_then(|ts| self.resolve_expr(ts));
                    resolved_types.push(rt);
                }
            }

            // Generate propagated overloads:
            // - For direct positions (no @as): use callee's overload type directly
            // - For @as positions: nil-pattern split (nil → nil, non-nil → resolved.strip_nil())
            let mut new_overloads: Vec<ResolvedOverload> = Vec::new();
            for callee_ovl in &callee_overloads {
                let mut returns: Vec<ValueType> = Vec::new();
                let mut valid = true;

                for (i, &is_as) in has_as_cast.iter().enumerate() {
                    let callee_type = callee_ovl.return_type_at(i);
                    if !is_as {
                        // Direct pass-through: use callee's type exactly
                        returns.push(callee_type);
                    } else {
                        // @as position: nil-pattern split
                        if matches!(callee_type, ValueType::Nil) {
                            returns.push(ValueType::Nil);
                        } else if let Some(rt) = resolved_types.get(i).and_then(|r| r.as_ref()) {
                            returns.push(rt.strip_nil());
                        } else {
                            valid = false;
                            break;
                        }
                    }
                }
                if !valid { break; }
                new_overloads.push(ResolvedOverload {
                    params: Vec::new(),
                    returns,
                    returns_raw: Vec::new(),
                    is_return_only: true,
                    description: callee_ovl.description.clone(),
                    has_vararg_tail: callee_ovl.has_vararg_tail,
                    is_vararg: false,
                    returns_self_type_args: None,
                });
            }

            if new_overloads.len() == callee_overloads.len() {
                let func_def = self.ir.functions.get_mut(func_id.val()).unwrap();
                for ovl in new_overloads {
                    func_def.push_unique_overload(ovl);
                }
                self.ir.synthesized_overload_funcs.insert(func_id);
                propagated = true;
            } else {
                remaining.push(func_id);
            }
        }
        self.passthrough_candidates = Some(remaining);
        propagated
    }

    /// Trace a FunctionRet's type_source through SymbolRef → symbol's type_source
    /// → FunctionCall, returning the call_range and callee function index.
    fn trace_ret_to_callee_call(&mut self, type_source: Option<ExprId>) -> Option<((u32, u32), FunctionIndex)> {
        let ts = type_source?;
        let sym_ref = match self.ir.expr(ts) {
            Expr::SymbolRef(sym, ver) => (*sym, *ver),
            _ => return None,
        };
        // External symbols don't exist in per-file ir.symbols — bail out.
        if sym_ref.0.val() >= EXT_BASE {
            return None;
        }
        let sym = &self.ir.symbols[sym_ref.0.val()];
        let ver = sym.versions.get(sym_ref.1)?;
        let inner_ts = ver.type_source?;
        match self.ir.expr(inner_ts) {
            Expr::FunctionCall { func, call_range, .. } => {
                let func_expr = *func;
                let cr = *call_range;
                // Resolve the callee function
                let callee_type = self.resolve_expr(func_expr)?;
                let callee_type = callee_type.into_strip_opaque();
                let func_idx = match callee_type {
                    ValueType::Function(Some(idx)) => idx,
                    ValueType::Union(ref types) | ValueType::Intersection(ref types) => {
                        types.iter().find_map(|t| match t {
                            ValueType::Function(Some(idx)) => Some(*idx),
                            _ => None,
                        })?
                    }
                    _ => return None,
                };
                Some(((cr.0, cr.1), func_idx))
            }
            _ => None,
        }
    }

    /// Refine synthesized return-only overload slots whose source expressions
    /// were non-literal at build time (emitted as `ValueType::Any` placeholders).
    /// Resolves whatever candidates it can on each call and folds their types
    /// into the entry's `resolved` accumulator. The overload slot is rewritten
    /// as the union of resolved types plus a residual `Any` for any candidates
    /// still unresolved — so a permanently-unresolvable candidate doesn't block
    /// its siblings from contributing, while still communicating the imprecise
    /// position via the lingering `Any`. Returns true if any slot was updated.
    pub(super) fn refine_synthesized_return_overloads(&mut self) -> bool {
        if self.synth_return_overload_refinements.is_empty() { return false; }
        let entries = std::mem::take(&mut self.synth_return_overload_refinements);
        let mut remaining = Vec::new();
        let mut progress = false;
        for mut entry in entries {
            // Resolve all candidates. Candidates whose underlying expression
            // is a BranchMerge may return progressively wider types across
            // fixpoint iterations (as more branches resolve), so we always
            // re-resolve and keep candidates alive until fully settled.
            let mut any_unresolved = false;
            let mut resolved_this_round: Vec<ValueType> = Vec::new();
            for &eid in &entry.candidates {
                match self.resolve_expr(eid) {
                    Some(ValueType::Union(ref members)) if members.is_empty() => {
                        any_unresolved = true;
                    }
                    // Treat `Any` as unresolved — it typically means the
                    // underlying expression (OverloadNarrow, BranchMerge, etc.)
                    // hasn't settled yet and will refine to a concrete type
                    // on a later fixpoint iteration.
                    Some(ValueType::Any) => {
                        any_unresolved = true;
                    }
                    // Union containing Any: strip the Any member(s) and use
                    // only the concrete parts.  The Any portion indicates an
                    // unrefined sub-expression that will settle later.
                    Some(ValueType::Union(ref members)) if members.contains(&ValueType::Any) => {
                        any_unresolved = true;
                        let concrete: Vec<ValueType> = members.iter()
                            .filter(|m| !matches!(m, ValueType::Any))
                            .cloned().collect();
                        if !concrete.is_empty() {
                            let vt = ValueType::make_union(concrete);
                            if !resolved_this_round.contains(&vt) {
                                resolved_this_round.push(vt);
                            }
                        }
                    }
                    Some(vt) => {
                        if !resolved_this_round.contains(&vt) {
                            resolved_this_round.push(vt);
                        }
                    }
                    None => {
                        any_unresolved = true;
                    }
                }
            }
            // Merge new resolutions into the accumulated set.
            for vt in resolved_this_round {
                if !entry.resolved.contains(&vt) {
                    entry.resolved.push(vt);
                }
            }
            // Compute the new slot: resolved union, plus Any if anything is
            // still unresolved (preserving the placeholder until we know more).
            let mut members = entry.resolved.clone();
            if any_unresolved && !members.contains(&ValueType::Any) {
                members.push(ValueType::Any);
            }
            let new_type = if members.is_empty() {
                ValueType::Any
            } else {
                ValueType::make_union(members.clone())
            };
            let slot = &mut self.ir.functions[entry.function_idx.val()]
                .overloads[entry.overload_idx]
                .returns[entry.ret_pos];
            if *slot != new_type {
                *slot = new_type;
                progress = true;
            }
            // Always keep the entry for re-resolution on the next iteration,
            // since BranchMerge expressions may widen as dependent types settle.
            remaining.push(entry);
        }
        self.synth_return_overload_refinements = remaining;
        progress
    }

    /// After the fixpoint loop, deduplicate synthesized return-only overloads
    /// whose resolved return types have become identical (e.g. two branches both
    /// returning `(boolean, string?)` collapse to one). If fewer than 2 distinct
    /// overloads remain, remove them all — a single overload provides no sibling
    /// narrowing benefit over the plain return-type fallback.
    ///
    /// Also merges pairs of overloads that differ at exactly one position by
    /// unioning the differing types (e.g. `(false, T, nil)` + `(false, T, string)`
    /// → `(false, T, string | nil)`). This reduces display noise while preserving
    /// narrowing fidelity: the merged overload covers the same cases as the pair,
    /// so sibling narrowing produces identical results.
    fn dedup_synthesized_return_overloads(&mut self) {
        for func in &mut self.ir.functions {
            let synth_count = func.overloads.iter().filter(|o| o.is_return_only).count();
            if synth_count < 2 { continue; }

            // Exact dedup: remove overloads with identical return type tuples.
            let mut seen: Vec<Vec<ValueType>> = Vec::new();
            func.overloads.retain(|o| {
                if !o.is_return_only { return true; }
                if seen.iter().any(|s| s == &o.returns) { return false; }
                seen.push(o.returns.clone());
                true
            });

            // Single-position merge: repeatedly find pairs of synthesized overloads
            // that differ at exactly one position and collapse them by unioning that
            // position's type. Terminates because each merge reduces the overload count.
            // Note: with 3+ overloads, the greedy left-to-right scan may produce
            // different merge groupings depending on which pair is found first, but
            // this is purely cosmetic — sibling narrowing sees the same type space
            // regardless of merge order.
            loop {
                let n = func.overloads.len();
                let mut merged = false;
                'find: for i in 0..n {
                    if !func.overloads[i].is_return_only { continue; }
                    for j in (i + 1)..n {
                        if !func.overloads[j].is_return_only { continue; }
                        let a = &func.overloads[i].returns;
                        let b = &func.overloads[j].returns;
                        if a.len() != b.len() { continue; }
                        let diffs: Vec<usize> = (0..a.len())
                            .filter(|&k| a[k] != b[k])
                            .collect();
                        if diffs.len() != 1 { continue; }
                        let p = diffs[0];
                        // Don't merge when either side is Any — Any represents
                        // genuine uncertainty from an unresolved return expression.
                        // Merging would absorb it via make_union subsumption,
                        // collapsing the overloads and silently dropping the
                        // distinction between "returns concrete type" and "returns
                        // unknown type."
                        if a[p] == ValueType::Any || b[p] == ValueType::Any {
                            continue;
                        }
                        // Don't merge when either side is a TypeVariable —
                        // it represents a per-call-site generic type that
                        // gets substituted from the caller's argument.
                        if matches!(a[p], ValueType::TypeVariable(_)) || matches!(b[p], ValueType::TypeVariable(_)) {
                            continue;
                        }
                        let new_type = ValueType::make_union(vec![
                            func.overloads[i].returns[p].clone(),
                            func.overloads[j].returns[p].clone(),
                        ]);
                        func.overloads[i].returns[p] = new_type;
                        func.overloads.remove(j);
                        merged = true;
                        break 'find;
                    }
                }
                if !merged { break; }
            }

            // Subsumption absorption: when overload B is fully subsumed by overload A
            // (B[i] assignable to A[i] for all positions), absorb B into A. At positions
            // where A has T|nil and B has T (the "nil-only" difference), tighten A to T.
            // This handles the common pattern where branch-merged locals (errType: T?)
            // are returned alongside a concrete overload (FilterError.OVERFLOW: T),
            // collapsing the spurious nil from the BranchMerge.
            {
                // Extract synthesized overload returns for the shared absorption helper.
                let synth_indices: Vec<usize> = func.overloads.iter().enumerate()
                    .filter(|(_, o)| o.is_return_only)
                    .map(|(i, _)| i)
                    .collect();
                if synth_indices.len() >= 2 {
                    let mut returns: Vec<Vec<ValueType>> = synth_indices.iter()
                        .map(|&i| func.overloads[i].returns.clone())
                        .collect();
                    // Skip if any has unresolved Any slots; otherwise absorb
                    if !returns.iter().any(|r| r.contains(&ValueType::Any))
                        && Self::absorb_subsumed_overloads(&mut returns)
                    {
                        // Write back: rebuild overloads from non-synth + absorbed synth
                        let mut new_overloads: Vec<ResolvedOverload> = func.overloads.iter()
                            .filter(|o| !o.is_return_only)
                            .cloned()
                            .collect();
                        for ret in returns {
                            new_overloads.push(ResolvedOverload {
                                params: Vec::new(),
                                returns: ret,
                                returns_raw: Vec::new(),
                                is_return_only: true,
                                description: None,
                                has_vararg_tail: false,
                                is_vararg: false,
                                returns_self_type_args: None,
                            });
                        }
                        func.overloads = new_overloads;
                    }
                }
            }

            // If dedup+merge reduced to < 2, remove all — no narrowing benefit.
            let remaining = func.overloads.iter().filter(|o| o.is_return_only).count();
            if remaining < 2 {
                func.overloads.retain(|o| !o.is_return_only);
            }
        }
    }

    /// Process deferred class-equality narrowings from `x == EXPR`.
    /// Once `EXPR` resolves to a class-typed value, narrow `x` to that class (both for
    /// display via `type_filtered_symbols` and for sibling narrowing via
    /// `class_narrowed_symbols`), and push `OverloadNarrow` versions for any multi-return
    /// siblings of `x` so that return-only overloads can be filtered by the class match.
    /// When `EXPR` resolves to a non-class but statically non-nil type, strip nil from
    /// `x` instead (a positive `x == EXPR` proves `x` is non-nil in the branch).
    fn resolve_deferred_class_eq_narrowings(&mut self, pending: &mut Vec<(SymbolIndex, usize)>) {
        if self.deferred_class_eq_narrowings.is_empty() {
            return;
        }
        let entries = std::mem::take(&mut self.deferred_class_eq_narrowings);
        let mut remaining = Vec::new();
        for (sym_idx, expr_id, scope_idx) in entries {
            // External symbols (stubs) are immutable — skip narrowing.
            if sym_idx.is_external() { continue; }
            let Some(resolved) = self.resolve_expr(expr_id) else {
                remaining.push((sym_idx, expr_id, scope_idx));
                continue;
            };
            // If the resolved type is (or contains) a class table, narrow `x` to
            // that class (below). Otherwise, if `EXPR` is statically non-nil, the
            // positive equality `x == EXPR` reaching this branch proves `x` is
            // non-nil here — strip nil from `x`. `Any`/type-variable RHS aren't
            // known non-nil, so they don't qualify. The `narrowed`-set check keeps
            // this idempotent across fixpoint iterations.
            let Some((class_idx, class_name)) = self.first_class_table(&resolved) else {
                let already = self.narrowing.narrowed.get(&scope_idx)
                    .is_some_and(|s| s.contains(&super::NarrowTarget::Symbol(sym_idx)));
                if !already
                    && !resolved.contains_nil()
                    && !matches!(resolved, ValueType::Any)
                    && !resolved.contains_type_variable()
                {
                    self.narrowing.narrowed.entry(scope_idx).or_default()
                        .insert(super::NarrowTarget::Symbol(sym_idx));
                    if let Some(new_ver) = self.ir.push_strip_nil_version(sym_idx, scope_idx) {
                        self.rewrite_sym_refs_in_subtree(sym_idx, scope_idx, new_ver, ExprId(0));
                        pending.push((sym_idx, new_ver));
                    }
                }
                continue;
            };
            // Avoid re-applying the same narrowing repeatedly across fixpoint iterations.
            if self.narrowing.class_narrowed_symbols.get(&scope_idx)
                .and_then(|m| m.get(&sym_idx))
                .is_some_and(|n| n == &class_name)
            {
                continue;
            }
            self.narrowing.class_narrowed_symbols.entry(scope_idx).or_default()
                .insert(sym_idx, class_name.clone());
            // Symbol-level display narrowing: filter the resolved type to the class.
            let class_vt = ValueType::Table(Some(class_idx));
            self.narrowing.type_filtered_symbols.entry(scope_idx).or_default()
                .insert(sym_idx, class_vt.clone());
            // Push a TypeFilter version so references within this scope pick up the
            // narrowed type through `version_for_scope`.
            self.push_type_filter_version(sym_idx, class_vt, scope_idx, false);
            let trigger_ver = self.ir.symbols[sym_idx.val()].versions.len() - 1;
            // Feed the new version into the fixpoint queue so it gets resolved.
            pending.push((sym_idx, trigger_ver));

            // Update the directly-narrowed symbol's SymbolRef expressions in the subtree
            // (the TypeFilter version was just pushed — direct the refs there).
            // Cache invalidation not needed: this runs within the standard fixpoint
            // iteration which re-resolves dependent expressions naturally.
            self.rewrite_sym_refs_in_subtree(sym_idx, scope_idx, trigger_ver, ExprId(0));

            // Propagate to multi-return siblings.
            let Some((call_func, MultiReturnGroup { members: siblings, .. })) = self.live_multi_return_group(sym_idx, scope_idx) else { continue };
            // Only wire overload narrowing for functions with return-only overloads.
            let overload_check = self.check_return_only_overloads(call_func);
            let func_expr = match overload_check {
                OverloadCheck::HasOverloads(fe) => Some(fe),
                OverloadCheck::Deferred(fe) => Some(fe),
                OverloadCheck::NoOverloads => None,
            };
            if let Some(func_expr) = func_expr {
                let narrowed_info = self.collect_narrowed_sibling_info(&siblings, scope_idx);
                if !narrowed_info.is_empty() {
                    for &(ret_index, sibling_idx) in &siblings {
                        if sibling_idx == sym_idx { continue; }
                        if self.narrow_kind_for(sibling_idx, scope_idx).is_some() { continue; }
                        if let Some(new_ver) = self.ir.push_overload_narrow_version(
                            sibling_idx, scope_idx, func_expr, ret_index, narrowed_info.clone(),
                        ) {
                            self.rewrite_sym_refs_in_subtree(sibling_idx, scope_idx, new_ver, ExprId(0));
                            pending.push((sibling_idx, new_ver));
                        }
                    }
                }
            }
        }
        self.deferred_class_eq_narrowings = remaining;
    }

    /// Process deferred event-param narrowings. For each stored `(event_sym, literal, scope)`,
    /// check if `event_sym` is the event param of a function with `event_params`. If so,
    /// look up the event payload and set vararg types for the scope. Returns true if progress was made.
    fn resolve_deferred_event_narrowings(&mut self) -> bool {
        if self.deferred_event_narrowings.is_empty() {
            return false;
        }
        let entries = std::mem::take(&mut self.deferred_event_narrowings);
        let mut remaining = Vec::new();
        let mut made_progress = false;
        for (sym_idx, string_literal, target_scope) in entries {
            let func_info = self.find_event_params_function_info(sym_idx);
            let Some((event_type_name, func_idx)) = func_info else {
                remaining.push((sym_idx, string_literal, target_scope));
                continue;
            };

            let Some(events) = self.ir.ext.event_types.get(&event_type_name) else { continue; };
            let Some(payload) = events.get(&string_literal) else { continue; };
            let payload_params = payload.params.clone();

            let mut vararg_types = self.resolve_event_payload_types(&event_type_name, &string_literal, &payload_params);

            // An inline callback's params past the named ones of the signature typing it
            // take the payload first, and its `...` what they leave. A function with its
            // own `@param ... params<E>` has the whole payload in `...`.
            let func = &self.ir.functions[func_idx.val()];
            let named: Vec<(SymbolIndex, bool)> = self.event_payload_starts.get(&func_idx)
                .and_then(|&start| Some(func.args.get(start..)?.iter().enumerate()
                    .map(|(i, &arg)| {
                        let annotated = func.param_annotations.get(start + i)
                            .is_some_and(|a| !matches!(a, crate::annotations::AnnotationType::Simple(s) if s.is_empty()));
                        (arg, annotated)
                    })
                    .collect()))
                .unwrap_or_default();
            for (&(arg_sym_idx, annotated), vt) in named.iter().zip(&vararg_types) {
                if annotated { continue; }
                self.push_type_narrowed_version(arg_sym_idx, vt.clone(), target_scope);
                let new_ver = self.ir.symbols[arg_sym_idx.val()].versions.len() - 1;
                self.ir.mark_narrowing_only_version(arg_sym_idx, new_ver);
                self.rewrite_sym_refs_in_subtree(arg_sym_idx, target_scope, new_ver, ExprId(0));
            }
            vararg_types.drain(..named.len().min(vararg_types.len()));

            // Store vararg types for this scope
            if !vararg_types.is_empty() {
                self.event_vararg_types.insert(target_scope, vararg_types);
            }
            made_progress = true;
        }
        self.deferred_event_narrowings = remaining;
        made_progress
    }

    /// The function whose event param `sym_idx` is, and that param's event type.
    fn find_event_params_function_info(&self, sym_idx: SymbolIndex) -> Option<(String, FunctionIndex)> {
        if sym_idx.is_external() { return None; }
        for (func_idx, func) in self.ir.local_functions() {
            let Some((ref event_type_name, event_param_idx)) = func.event_params else { continue };
            if let Some(&arg_sym) = func.args.get(event_param_idx)
                && arg_sym == sym_idx
            {
                return Some((event_type_name.clone(), func_idx));
            }
        }
        None
    }

    /// Resolve (and cache) all of an event's payload param types into concrete
    /// `ValueType`s, keyed by `(event_type_name, event_name)`. The cache is what
    /// keeps the `table<K,V>`/`T[]` `TableInfo` arena entries STABLE across
    /// fixpoint iterations: without it every iteration would mint fresh table
    /// indices, and the by-value `claim_event_handler_method` idempotency check
    /// would read the re-resolved payload as a *conflicting* one and revert the
    /// handler's projected typing.
    pub(super) fn resolve_event_payload_types(
        &mut self,
        event_type_name: &str,
        event_name: &str,
        payload_params: &[crate::pre_globals::EventPayloadParam],
    ) -> Vec<ValueType> {
        let key = (event_type_name.to_string(), event_name.to_string());
        if let Some(cached) = self.event_payload_type_cache.get(&key) {
            return cached.clone();
        }
        let mut types = Vec::with_capacity(payload_params.len());
        for p in payload_params {
            if let Some(vt) = self.resolve_event_param_type_mut(p) {
                types.push(vt);
            }
        }
        self.event_payload_type_cache.insert(key, types.clone());
        types
    }

    /// Resolve an event payload param's declared type to a `ValueType` with the
    /// per-file annotation resolver, so its structure (`table<K,V>`, `T[]`,
    /// `fun(...)`) survives to hover and in-body narrowing (issue #60). The
    /// payload was declared in another file (an event registry, the stubs), so its
    /// names resolve against the workspace and stubs before this file's own
    /// declarations. Callers that resolve a whole payload should prefer the cached
    /// `resolve_event_payload_types`.
    pub(super) fn resolve_event_param_type_mut(&mut self, param: &crate::pre_globals::EventPayloadParam) -> Option<ValueType> {
        let at = crate::annotations::annotation_types::parse_type(&param.type_name);
        let outer = std::mem::replace(&mut self.annotation_names_ext_first, true);
        let base = self.resolve_annotation_type_mut(&at).unwrap_or(ValueType::Any);
        self.annotation_names_ext_first = outer;
        if param.nilable {
            Some(ValueType::union(base, ValueType::Nil))
        } else {
            Some(base)
        }
    }

    /// Retroactively redirect SymbolRef expressions for `sym_idx` that reside in `root_scope`
    /// or any of its descendant scopes to version `new_ver`. Also updates `symbol_version_at`,
    /// invalidates the resolved-expression cache for each rewritten site, and prunes stale
    /// diagnostics that were emitted based on the pre-narrowing type.
    ///
    /// Leaves the refs lowered before `from` as they are.
    ///
    /// Only rewrites sites whose current version is STRICTLY LESS than `new_ver` so that
    /// re-invoking this helper is idempotent and so that assignment-created reassignment
    /// versions (which are newer) aren't clobbered by a narrowing update.
    pub fn rewrite_sym_refs_in_subtree(&mut self, sym_idx: SymbolIndex, root_scope: ScopeIndex, new_ver: usize, from: ExprId) -> bool {
        let Some(sites) = self.sym_ref_sites.get(&sym_idx).cloned() else { return false };
        let mut rewrote = false;
        for (expr_id, offset) in sites {
            if expr_id < from { continue; }
            let Some(site_scope) = self.ir.scope_at_offset(offset) else { continue };
            if !self.is_scope_in_subtree(site_scope, root_scope) { continue; }
            let old_ver = if let Expr::SymbolRef(s, v) = self.ir.expr(expr_id) {
                if *s != sym_idx { continue; }
                *v
            } else {
                continue;
            };
            if old_ver >= new_ver { continue; }
            // Don't overwrite a version that was created for a more specific (inner)
            // child scope. This prevents a parent-scope deferred narrowing (e.g.
            // early-exit StripFalsy continuation) from clobbering a child-scope
            // narrowing (e.g. then-branch StripTruthy) that was already applied.
            let old_created_scope = self.ir.symbols[sym_idx.val()].versions[old_ver].created_in_scope;
            if old_created_scope != root_scope && self.is_scope_in_subtree(old_created_scope, root_scope) {
                continue;
            }
            // Don't rewrite past an intermediate reassignment. If any version
            // from old_ver to new_ver-1 (inclusive) was created by a real
            // assignment (its def_node.start differs from version 0's) and that
            // assignment is at or before the reference offset, the reference
            // correctly picked up the reassignment during Phase 1 lowering.
            // Overwriting it with a deferred narrowing would create a resolution
            // cycle (narrowing → assignment → narrowing → …).
            {
                let versions = &self.ir.symbols[sym_idx.val()].versions;
                let v0_start = versions[0].def_node.start;
                let is_post_reassignment = (old_ver..new_ver).any(|v| {
                    if versions[v].def_node.start == v0_start
                        || versions[v].def_node.start > offset
                    {
                        return false;
                    }
                    // A version produced by guard narrowing of the same symbol
                    // (StripNil/StripFalsy from a nil/truthy guard, OverloadNarrow
                    // from a sibling tuple-union narrowing, or a SymbolRef alias)
                    // is NOT a reassignment — it refines the same value. Only a
                    // genuine reassignment (FunctionCall, literal, different RHS)
                    // should block the deferred narrowing rewrite.
                    //
                    // Special case: a FunctionCall version in a multi-return sibling
                    // group is only "transparent" when the SymbolRef is already at
                    // that version (v == old_ver) — it's the base being refined by
                    // OverloadNarrow. When the ref is at an earlier version, the
                    // FunctionCall is a real assignment boundary (e.g. param `value`
                    // at version 0 should not be rewritten past the multi-return
                    // reassignment at version 1).
                    if v != old_ver && self.is_function_call_on_multi_return_symbol(sym_idx, v) {
                        return true;
                    }
                    !self.is_narrowing_version_of(sym_idx, v)
                });
                if is_post_reassignment {
                    continue;
                }
            }
            self.ir.exprs[expr_id.val()] = Expr::SymbolRef(sym_idx, new_ver);
            self.symbol_version_at.insert(offset, new_ver);
            if let Some(slot) = self.resolved_expr_cache.get_mut(expr_id.val()) {
                *slot = None;
            }
            rewrote = true;
        }
        rewrote
    }

    /// After a deferred sibling narrowing creates an `OverloadNarrow` version in a
    /// branch scope, redirect the post-block `BranchMerge` contribution that still
    /// references the pre-narrow branch version (captured by `version_for_scope` in
    /// `build_ir` before this narrowing existed) to the new narrowed version. This
    /// lets the refined sibling type flow past the merge into post-block uses.
    ///
    /// Guarded so it only fires when `narrow_scope` is a *direct* branch child of
    /// the merge's scope — i.e. the merge version's `created_in_scope` equals
    /// `narrow_scope`'s parent. That guarantees the narrowing (an early-exit guard
    /// at the branch's top level) covers the whole branch. Deeper or partial
    /// narrowings inside the branch are left untouched.
    fn redirect_branch_merge_for_sibling(
        &mut self,
        sibling_idx: SymbolIndex,
        new_ver: usize,
        narrow_scope: ScopeIndex,
    ) -> bool {
        // Only handle a narrowing whose scope is a direct branch child of the
        // merge's scope, so it covers the whole branch. `narrow_parent` is then
        // the scope the post-block `BranchMerge` version was created in.
        let Some(narrow_parent) = self.ir.scopes.get(narrow_scope.val()).and_then(|s| s.parent)
        else {
            return false;
        };
        // Find this sibling's BranchMerge versions created in the merge scope and
        // redirect the contribution that references the branch's own pre-narrow
        // assignment (its version lives inside `narrow_scope`'s subtree) to the
        // narrowed version. Other branches' contributions are left untouched.
        //
        // Collect contribution ExprIds and their parent merge ExprIds in one pass,
        // then mutate. We can't mutate during the scan because we borrow
        // `self.ir.symbols` and `self.ir.exprs` immutably for the match.
        let mut redirects: Vec<(ExprId, ExprId)> = Vec::new(); // (contrib, merge)
        for ver in &self.ir.symbols[sibling_idx.val()].versions {
            if ver.created_in_scope != narrow_parent {
                continue;
            }
            let Some(ts) = ver.type_source else { continue };
            if let Expr::BranchMerge(contribs) = self.ir.expr(ts) {
                for &c in contribs {
                    let contrib_ver = match self.ir.expr(c) {
                        Expr::SymbolRef(s, v) if *s == sibling_idx && *v < new_ver => *v,
                        _ => continue,
                    };
                    let contrib_scope =
                        self.ir.symbols[sibling_idx.val()].versions[contrib_ver].created_in_scope;
                    if self.is_scope_in_subtree(contrib_scope, narrow_scope) {
                        redirects.push((c, ts));
                    }
                }
            }
        }
        if redirects.is_empty() {
            return false;
        }
        for &(c, merge) in &redirects {
            self.ir.exprs[c.val()] = Expr::SymbolRef(sibling_idx, new_ver);
            if let Some(slot) = self.resolved_expr_cache.get_mut(c.val()) {
                *slot = None;
            }
            if let Some(slot) = self.resolved_expr_cache.get_mut(merge.val()) {
                *slot = None;
            }
        }
        true
    }

    /// Whether version `ver` of `sym_idx` was produced by narrowing the same
    /// symbol (a guard or sibling tuple-union refinement) rather than a genuine
    /// reassignment. Used by `rewrite_sym_refs_in_subtree` so a guard-narrowing
    /// version doesn't masquerade as a reassignment and block a later deferred
    /// OverloadNarrow rewrite.
    pub(super) fn is_narrowing_version_of(&self, sym_idx: SymbolIndex, ver: usize) -> bool {
        let Some(ts) = self.ir.symbols[sym_idx.val()].versions[ver].type_source else {
            return false;
        };
        match self.ir.expr(ts) {
            Expr::StripNil(_) | Expr::StripFalsy(_) | Expr::OverloadNarrow { .. }
            | Expr::AssignNarrow { .. }
            | Expr::TypeFilter(..) | Expr::CastRemove(..) => true,
            Expr::SymbolRef(s, _) => *s == sym_idx,
            // A FunctionCall version that is part of a multi-return sibling group
            // is the base value being refined by the OverloadNarrow, not an
            // unrelated reassignment that should block the rewrite.
            Expr::FunctionCall { .. } => self.is_function_call_on_multi_return_symbol(sym_idx, ver),
            _ => false,
        }
    }

    /// Whether version `ver` of `sym_idx` is a FunctionCall whose symbol is
    /// tracked in `multi_return_siblings`. Used by `rewrite_sym_refs_in_subtree`
    /// to block rewrites that jump over the multi-return assignment from a
    /// pre-assignment version.
    ///
    /// Note: uses `contains_key` rather than matching call_range because
    /// `multi_return_siblings` may have been overwritten by a later multi-return
    /// reassignment of the same symbol. This means the check can return true for
    /// a single-return FunctionCall if the symbol was later involved in a
    /// multi-return assignment. In practice this is correct — any non-`old_ver`
    /// FunctionCall should block the rewrite regardless of its return arity.
    fn is_function_call_on_multi_return_symbol(&self, sym_idx: SymbolIndex, ver: usize) -> bool {
        let Some(ts) = self.ir.symbols[sym_idx.val()].versions[ver].type_source else {
            return false;
        };
        matches!(self.ir.expr(ts), Expr::FunctionCall { .. })
            && self.multi_return_siblings.contains_key(&sym_idx)
    }

    /// Check if `candidate` is the same as `root` or a descendant scope of `root`.
    fn is_scope_in_subtree(&self, candidate: ScopeIndex, root: ScopeIndex) -> bool {
        if candidate == root { return true; }
        let mut current = self.ir.scopes.get(candidate.val()).and_then(|s| s.parent);
        while let Some(s) = current {
            if s == root { return true; }
            if s.is_external() { break; }
            current = self.ir.scopes[s.val()].parent;
        }
        false
    }

    /// Extract the first class-typed table (with a `class_name`) from a resolved value,
    /// scanning unions. Returns (table_idx, class_name) or None.
    fn first_class_table(&self, vt: &ValueType) -> Option<(TableIndex, String)> {
        match vt {
            ValueType::Table(Some(idx)) => {
                self.ir.table(*idx).class_name.clone().map(|n| (*idx, n))
            }
            ValueType::Union(ts) => ts.iter().find_map(|t| self.first_class_table(t)),
            _ => None,
        }
    }

    /// Resolve an OverloadNarrow expression: filter return-only overloads by narrowed
    /// siblings and compute the union of types at `ret_index` across compatible overloads.
    /// The type args the value carries for its class (`(true, Box<number>) | (false,
    /// string)`) become `expr_id`'s.
    fn resolve_overload_narrow(&mut self, expr_id: ExprId, inner: ExprId, func_expr: ExprId, ret_index: usize, narrowed: &[(usize, NarrowKind)]) -> Option<ValueType> {
        // Try to resolve the function to get its overloads
        let func_type = self.resolve_expr(func_expr);
        let func_idx = match &func_type {
            Some(ValueType::Function(Some(idx))) => Some(*idx),
            _ => None,
        };
        if let Some(func_idx) = func_idx {
            // For deferred (body-derived) cross-file functions, warm the per-file
            // overlay so the plain `func()` read below sees the precise correlated
            // overloads (the coarse external overloads are `any`). A no-op for
            // non-deferred functions and already-warm slots.
            self.ir.ensure_overlay(func_idx);
            // With a value per key, the cases are the call's own.
            let resolution = self.find_call_resolution_from_inner(inner, func_expr);
            let unbound = resolution.map(|cr| cr.unbound_generics.clone()).unwrap_or_default();
            let keyed = resolution.and_then(|cr| Some((cr.key_arguments.clone()?, cr.generic_bindings())));
            let overloads: Vec<_> = if let Some((keys, subs)) = &keyed {
                let context = ReturnContext::new(Some(keys), &unbound);
                let (cases, waits) = self.noting_indexed_waits(|this| this.call_cases(func_idx, context, subs));
                if waits {
                    return None;
                }
                cases
            } else {
                self.func(func_idx).overloads.iter()
                    .filter(|o| o.is_return_only)
                    .cloned()
                    .collect()
            };
            if !overloads.is_empty() {
                // Filter overloads compatible with all narrowed siblings.
                // `return_type_at` honors `has_vararg_tail` — positions past
                // a case's declared arity fall through to the vararg element
                // type (else implicit nil, matching Lua runtime semantics).
                let compatible: Vec<_> = overloads.iter().filter(|o| {
                    narrowed.iter().all(|(sibling_ret_idx, kind)| {
                        let ovl_type = o.return_type_at(*sibling_ret_idx);
                        self.overload_type_compatible_with(&ovl_type, kind)
                    })
                }).collect();
                if !compatible.is_empty() {
                    let mut types = Vec::new();
                    let mut has_any_synth = false;
                    let is_synth = self.ir.synthesized_overload_funcs.contains(&func_idx);
                    // For synthesized overloads with 2+ compatible cases, apply
                    // subsumption-based nil-tightening before collecting types.
                    // When overload B is subsumed by A and differs only by nil,
                    // use B's tighter types at those positions. This handles cases
                    // where the dedup couldn't run at synthesis time (types were
                    // still Any) but the overloads have since been refined.
                    let tightened_at_ret_index: Option<ValueType> = if is_synth && compatible.len() >= 2 {
                        Self::subsumption_tighten_for_position(&compatible, ret_index)
                    } else {
                        None
                    };
                    if let Some(t) = tightened_at_ret_index {
                        if !matches!(t, ValueType::Any) {
                            types.push(t);
                        } else {
                            has_any_synth = true;
                        }
                    } else {
                        for o in &compatible {
                            let t = o.return_type_at(ret_index);
                            // Skip `Any` from synthesized overloads — it's an
                            // unrefined placeholder that will settle later. For
                            // annotated overloads, `Any` is the intended type.
                            if matches!(t, ValueType::Any) && is_synth {
                                has_any_synth = true;
                                continue;
                            }
                            if !types.contains(&t) {
                                types.push(t);
                            }
                        }
                    }
                    if !types.is_empty() {
                        // We have concrete types from compatible overloads.
                        // Skip Any values — they represent unrefined slots that
                        // will settle on later fixpoint iterations.
                        let compatible_cases: Vec<bool> = overloads.iter()
                            .map(|o| compatible.iter().any(|c| std::ptr::eq(*c, o)))
                            .collect();
                        // Substitute implicit generics from the call site's
                        // argument types (cached during resolve_function_call).
                        // Try the func_expr cache first, then fall back to
                        // tracing the inner SymbolRef → FunctionCall → CallResolution.
                        let subs = if keyed.is_some() {
                            None
                        } else {
                            self.call_site_generic_subs.get(&func_expr).cloned().or_else(|| {
                                self.find_call_resolution_from_inner(inner, func_expr).map(CallResolution::generic_bindings)
                            })
                        };
                        if let Some(ref subs) = subs {
                            let context = ReturnContext::new(None, &unbound).nested();
                            types = types.into_iter()
                                .map(|t| self.bind_return_type(&t, subs, context))
                                .collect();
                        }
                        // Resolve return projections for tuple positions that
                        // resolved to Any or Nil.  Handles `@return (true,
                        // returns<F>) | (false, string)` where the success
                        // case's position 1+ needs F's projected return types.
                        let projs = self.func(func_idx).return_projections.clone();
                        if !projs.is_empty() && types.iter().any(|t| matches!(t, ValueType::Any | ValueType::Nil)) {
                            let projected = match self.resolve_projection_for_narrow(expr_id, func_expr, &projs, ret_index, subs.as_ref()) {
                                // The call `F` is made with has no type (yet).
                                Some(None) => return None,
                                projected => projected.flatten(),
                            };
                            if let Some(projected) = projected {
                                types = types.into_iter()
                                    .map(|t| if matches!(t, ValueType::Any | ValueType::Nil) { projected.clone() } else { t })
                                    .collect();
                            }
                        }
                        let subs = subs.or(keyed.map(|(_, subs)| subs)).unwrap_or_default();
                        self.cache_case_type_args(expr_id, func_idx, ret_index, &compatible_cases, &subs, ReturnContext::new(None, &unbound));
                        return Some(ValueType::make_union(types));
                    } else if has_any_synth {
                        // All compatible synthesized overloads have Any at this
                        // position (unrefined slots). Return None so the fixpoint
                        // loop retries once the overload slots are refined.
                        return None;
                    }
                }
            }
        }
        // Fallback: strip nil / falsy based on the narrowed kinds that carry a direction.
        // ClassEq and StripTruthy don't have a clean value-level fallback; leave the type alone.
        let any_strip_falsy = narrowed.iter().any(|(_, k)| matches!(k, NarrowKind::StripFalsy));
        let any_strip_nil = narrowed.iter().any(|(_, k)| matches!(k, NarrowKind::StripNil));
        self.resolve_expr(inner).map(|vt| {
            if any_strip_falsy { vt.strip_falsy() }
            else if any_strip_nil { vt.strip_nil() }
            else { vt }
        })
    }

    /// Apply subsumption-based nil-tightening on a set of compatible overloads and
    /// return the effective type at `ret_index`. Returns `Some(type)` if tightening
    /// was applicable (caller uses this instead of the normal union-of-all); returns
    /// `None` if no absorption happened (caller falls back to the normal logic).
    /// When `Some(Any)` is returned, it means all types were Any (unrefined) — the
    /// caller should treat it as a "retry later" signal.
    fn subsumption_tighten_for_position(compatible: &[&ResolvedOverload], ret_index: usize) -> Option<ValueType> {
        // Expand overloads to normalized return Vecs at the maximum arity,
        // using return_type_at to respect has_vararg_tail.
        let max_arity = compatible.iter().map(|o| o.returns.len()).max().unwrap_or(0);
        let mut returns: Vec<Vec<ValueType>> = compatible.iter()
            .map(|o| (0..max_arity).map(|k| o.return_type_at(k)).collect())
            .collect();
        // Skip if any overload has Any (unrefined slots)
        if returns.iter().any(|r| r.contains(&ValueType::Any)) {
            return None;
        }
        if !Self::absorb_subsumed_overloads(&mut returns) {
            return None;
        }
        // Collect the union of types at ret_index from the tightened set
        let mut types = Vec::new();
        for r in &returns {
            let t = if ret_index < r.len() { r[ret_index].clone() } else { ValueType::Nil };
            if !types.contains(&t) {
                types.push(t);
            }
        }
        Some(ValueType::make_union(types))
    }

    /// Subsumption absorption on a mutable set of return-type tuples. When overload
    /// B is fully subsumed by A (every B[k] assignable to A[k]) and they differ only
    /// by nil (A has T|nil where B has T), tighten A and remove B. Checks both
    /// directions (B subsumed by A, and A subsumed by B). Returns true if any
    /// absorption occurred.
    fn absorb_subsumed_overloads(returns: &mut Vec<Vec<ValueType>>) -> bool {
        let mut any_absorbed = false;
        loop {
            let n = returns.len();
            let mut absorbed = false;
            'absorb: for i in 0..n {
                for j in (i + 1)..n {
                    // Try B subsumed by A (tighten A, remove B)
                    if Self::try_absorb_pair(returns, i, j) {
                        absorbed = true;
                        any_absorbed = true;
                        break 'absorb;
                    }
                    // Try A subsumed by B (tighten B, remove A)
                    if Self::try_absorb_pair(returns, j, i) {
                        absorbed = true;
                        any_absorbed = true;
                        break 'absorb;
                    }
                }
            }
            if !absorbed { break; }
        }
        any_absorbed
    }

    /// Try to absorb overload at `narrow_idx` into overload at `wide_idx`.
    /// Returns true if absorption succeeded (narrow was removed, wide was tightened).
    fn try_absorb_pair(returns: &mut Vec<Vec<ValueType>>, wide_idx: usize, narrow_idx: usize) -> bool {
        let wide = &returns[wide_idx];
        let narrow = &returns[narrow_idx];
        if wide.len() != narrow.len() { return false; }
        // Check if narrow is subsumed by wide
        let subsumed = (0..wide.len()).all(|k| narrow[k].is_assignable_to(&wide[k]));
        if !subsumed { return false; }
        // Collect positions where wide has T|nil and narrow has T
        let mut tighten: Vec<(usize, ValueType)> = Vec::new();
        for k in 0..wide.len() {
            if wide[k] == narrow[k] { continue; }
            if narrow[k].contains_nil() || narrow[k] == ValueType::Nil { continue; }
            if narrow[k] == ValueType::Any || matches!(narrow[k], ValueType::TypeVariable(_)) { continue; }
            if wide[k].contains_nil() && wide[k].strip_nil() == narrow[k] {
                tighten.push((k, narrow[k].clone()));
            }
        }
        if tighten.is_empty() { return false; }
        for (k, t) in tighten {
            returns[wide_idx][k] = t;
        }
        returns.remove(narrow_idx);
        true
    }

    /// Check if an overload type at a return position is compatible with the given narrow kind.
    fn overload_type_compatible_with(&self, t: &ValueType, kind: &NarrowKind) -> bool {
        match kind {
            NarrowKind::StripNil => Self::overload_type_survives_strip_nil(t),
            NarrowKind::StripFalsy => Self::overload_type_survives_strip_falsy(t),
            NarrowKind::StripTruthy => Self::overload_type_survives_strip_truthy(t),
            NarrowKind::ClassEq(class_name) => self.overload_type_matches_class(t, class_name),
            NarrowKind::NumCompare { op, bound } => Self::overload_type_survives_num_compare(t, *op, bound),
        }
    }

    /// Check if an overload type at a position would survive a numeric comparison
    /// (`value <op> bound`). A number-literal member is eliminated only when the
    /// comparison is provably false; plain `number`/`any`/non-numeric members
    /// survive (we don't track ranges, so they can't be ruled out).
    fn overload_type_survives_num_compare(t: &ValueType, op: Operator, bound: &str) -> bool {
        fn member_survives(m: &ValueType, op: Operator, bound: f64) -> bool {
            match m {
                // An ordered comparison errors at runtime on nil, so a nil case
                // cannot reach the then-branch — eliminate it.
                ValueType::Nil => false,
                ValueType::NumberLiteral(v) => match parse_num_literal_str(v) {
                    Some(val) => match op {
                        Operator::GreaterThan => val > bound,
                        Operator::LessThan => val < bound,
                        Operator::GreaterThanOrEquals => val >= bound,
                        Operator::LessThanOrEquals => val <= bound,
                        _ => true,
                    },
                    // Unparseable literal: keep it (can't disprove).
                    None => true,
                },
                _ => true,
            }
        }
        let Some(bound) = parse_num_literal_str(bound) else { return true };
        match t {
            ValueType::Union(ts) => ts.iter().any(|m| member_survives(m, op, bound)),
            other => member_survives(other, op, bound),
        }
    }

    /// Check if an overload type at a position would survive strip_nil (has non-nil values).
    fn overload_type_survives_strip_nil(t: &ValueType) -> bool {
        match t {
            ValueType::Nil => false,
            ValueType::Union(ts) => ts.iter().any(|member| !matches!(member, ValueType::Nil)),
            _ => true,
        }
    }

    /// Check if an overload type at a position would survive strip_falsy (has truthy values).
    fn overload_type_survives_strip_falsy(t: &ValueType) -> bool {
        // strip_falsy doesn't narrow Boolean(None) to Boolean(Some(true)),
        // but for overload types, literal booleans are typical.
        // Also check for pure-nil and pure-false explicitly.
        match t {
            ValueType::Nil | ValueType::Boolean(Some(false)) => false,
            ValueType::Union(ts) => ts.iter().any(|member| {
                !matches!(member, ValueType::Nil | ValueType::Boolean(Some(false)))
            }),
            _ => true,
        }
    }

    /// Check if an overload type at a position would survive strip_truthy (has nil or false).
    /// Used when a sibling is narrowed to falsy (e.g. `if not x then` or `if x then` else-branch).
    fn overload_type_survives_strip_truthy(t: &ValueType) -> bool {
        fn member_is_falsy(m: &ValueType) -> bool {
            matches!(m, ValueType::Nil | ValueType::Boolean(Some(false)))
                // Boolean(None) covers both true and false, so it survives.
                || matches!(m, ValueType::Boolean(None))
        }
        match t {
            ValueType::Union(ts) => ts.iter().any(member_is_falsy),
            other => member_is_falsy(other),
        }
    }

    /// Check if an overload type at a position is compatible with the named class.
    /// Survives when the overload type contains (or intersects) the class — direct match,
    /// inheritance in either direction, or presence in a union.
    fn overload_type_matches_class(&self, t: &ValueType, class_name: &str) -> bool {
        match t {
            ValueType::Table(Some(idx)) => self.table_matches_class(*idx, class_name),
            ValueType::Union(ts) => ts.iter().any(|m| self.overload_type_matches_class(m, class_name)),
            ValueType::Any => true,
            _ => false,
        }
    }

    fn table_matches_class(&self, idx: TableIndex, class_name: &str) -> bool {
        let info = self.ir.table(idx);
        if info.class_name.as_deref() == Some(class_name) {
            return true;
        }
        if let Some(&target_idx) = self.ir.classes.get(class_name)
            .or_else(|| self.ir.ext.classes.get(class_name))
        {
            // Bidirectional subclass check: the overload may be annotated with a
            // base class while the narrowing came from a subclass instance, or
            // vice-versa. Either direction means some value could be both types,
            // so the overload position is compatible with the narrowing.
            if self.ir.is_subclass_of(idx, target_idx) || self.ir.is_subclass_of(target_idx, idx) {
                return true;
            }
        }
        false
    }

    /// Find a call's generic bindings by tracing from an OverloadNarrow's
    /// inner SymbolRef back to its FunctionCall type_source, then looking up
    /// its CallResolution. This handles the case where each
    /// multi-return slot has its own FunctionCall ExprId, so the
    /// `call_site_generic_subs` cache keyed by func_expr may not contain the
    /// right entry.
    ///
    /// `func_expr` is the OverloadNarrow's own callee expression. It is used to
    /// disambiguate *which* call's binding to read: a position-0 sibling symbol
    /// (e.g. a `local status` reused/redeclared across several `status, x =
    /// pcall(...)` lines) is versioned across multiple multi-return calls. Only
    /// ret_index=0 stores a CallResolution, so the lookup must consult that
    /// shared sibling — but a blind reverse scan returns the *latest* call's
    /// `generic_subs`, leaking a different function's `returns<F>` onto this
    /// call's siblings (e.g. `decoded` from `pcall(decode, ..)` mistyped with
    /// `returns<deser>` from a later `pcall(deser, ..)`). Matching the sibling
    /// FunctionCall whose callee is exactly this call's `func_expr` selects the
    /// correct binding.
    fn find_call_resolution_from_inner(&self, inner: ExprId, func_expr: ExprId) -> Option<&CallResolution> {
        // inner is a SymbolRef(sym, ver) — get its symbol's type_source
        let (sym_idx, _ver) = match self.expr(inner) {
            Expr::SymbolRef(si, v) => (*si, *v),
            _ => return None,
        };
        if sym_idx.is_external() { return None; }
        // Search this symbol and its multi-return siblings for a FunctionCall
        // with a CallResolution (only ret_index=0 stores one).
        let siblings = self.multi_return_siblings.get(&sym_idx);
        let candidates: Vec<SymbolIndex> = if let Some(sibs) = siblings {
            sibs.members.iter().map(|(_, si)| *si).collect()
        } else {
            vec![sym_idx]
        };
        let resolution_at = |ts: ExprId| self.ir.call_resolutions.get(&ts)
            .filter(|cr| !cr.generic_subs.is_empty() || cr.key_arguments.is_some() || !cr.unbound_generics.is_empty());
        // First pass: the sibling FunctionCall whose callee matches this
        // OverloadNarrow's `func_expr` is *this* call — its binding is the only
        // correct one. If found, commit to it (return None when its subs aren't
        // populated yet rather than falling back to an unrelated call).
        let mut found_matching_call = false;
        for candidate in &candidates {
            if candidate.is_external() { continue; }
            for v in self.ir.symbols[candidate.val()].versions.iter().rev() {
                let Some(ts) = v.type_source else { continue };
                let Expr::FunctionCall { func, .. } = self.ir.expr(ts) else { continue };
                if *func != func_expr { continue; }
                found_matching_call = true;
                if let Some(resolution) = resolution_at(ts) {
                    return Some(resolution);
                }
            }
        }
        if found_matching_call {
            return None;
        }
        // Fallback (no sibling FunctionCall matched func_expr): the original
        // first-non-empty reverse scan. func_expr is derived from sibling 0's
        // most-recent call at narrowing time, so this is effectively unreachable
        // — kept defensively.
        for candidate in candidates {
            if candidate.is_external() { continue; }
            for v in self.ir.symbols[candidate.val()].versions.iter().rev() {
                let Some(ts) = v.type_source else { continue };
                if !matches!(self.ir.expr(ts), Expr::FunctionCall { .. }) { continue; }
                if let Some(resolution) = resolution_at(ts) {
                    return Some(resolution);
                }
            }
        }
        None
    }

    /// Resolve a `returns<F>` projection for a narrowed tuple position.
    /// Used when tuple-union narrowing selects overloads containing `returns<F>`
    /// at a given return index — the projection resolves to `Any` during generic
    /// substitution, so we look up F's concrete binding and extract its return type.
    fn resolve_projection_for_narrow(
        &mut self,
        expr_id: ExprId,
        callee: ExprId,
        projs: &crate::collections::HashMap<usize, ProjectionKind>,
        ret_index: usize,
        subs: Option<&crate::collections::HashMap<String, ValueType>>,
    ) -> Option<Option<ValueType>> {
        // Find the projection — direct hit at ret_index, or expansion from a lower index.
        let (proj, proj_base) = projs.get(&ret_index).map(|p| (p, ret_index))
            .or_else(|| {
                projs.iter()
                    .filter(|&(&k, _)| k < ret_index)
                    .max_by_key(|&(&k, _)| k)
                    .map(|(&k, p)| (p, k))
            })?;
        let ProjectionKind::Return(name, _) = proj else { return None };
        let bound = subs?.get(name)?;
        let ValueType::Function(Some(f_idx)) = bound else { return None };
        let effective_index = ret_index - proj_base;
        if let Some(value) = self.projected_call_value(callee, *f_idx, effective_index, Some(expr_id))
            && (value.is_some() || !self.func(*f_idx).return_annotations.is_empty() || !self.call_arguments_settled())
        {
            return Some(value);
        }
        let f = self.func(*f_idx);
        f.return_annotations.get(effective_index).cloned()
            .or_else(|| {
                if f.has_vararg_return && !f.return_annotations.is_empty() {
                    f.return_annotations.last().cloned()
                } else {
                    None
                }
            })
            .map(Some)
    }

    /// After the fixpoint loop, resolve deep field injections (e.g. `self._plot.dot = expr`)
    /// by walking the intermediate chain to find the actual target table, then adding the
    /// field there so deferred undefined-field checks can find it.
    fn resolve_deep_field_injections(&mut self) {
        let injections = std::mem::take(&mut self.deep_field_injections);
        // The fields whose value a member went on (`deep_write_home`), by the table
        // holding them, and the calls retyped as that value: the fixpoint typed
        // their reads without it.
        let mut homed_fields: HashSet<(TableIndex, String)> = HashSet::default();
        let mut retyped_calls: HashSet<ExprId> = HashSet::default();
        for inj in injections {
            let mut current_table = self.ir.find_table_for_symbol(&inj.root_name, inj.scope_idx);
            // Fallback: if the root symbol's table isn't found via type_source
            // or resolved_type (both checked by find_table_for_symbol), try
            // Union/Intersection resolved_type (e.g. `self` in a colon method
            // whose type is an intersection of mixins).
            if current_table.is_none()
                && let Some(sym_idx) = self.ir.get_symbol(
                    &SymbolIdentifier::Name(inj.root_name.clone()),
                    inj.scope_idx,
                )
            {
                let ver_idx = self.ir.version_for_scope(sym_idx, inj.scope_idx);
                let ver = &self.ir.sym(sym_idx).versions[ver_idx];
                let (type_source, resolved_type) = (ver.type_source, ver.resolved_type.clone());
                // A local holding a call `deep_write_home` retyped reads as the call:
                // its version catches up only after the pass.
                let root_type = match type_source.and_then(|ts| self.object_call(ts)) {
                    Some(call) => self.resolve_expr(call),
                    None => resolved_type,
                };
                // What files write on a global a call creates isn't where this
                // file's writes through the call's object land.
                let own = |t: &ValueType| match t {
                    ValueType::Table(Some(idx)) if !self.ir.ext.is_call_global_instance(*idx) => Some(*idx),
                    _ => None,
                };
                current_table = match &root_type {
                    Some(ValueType::Union(types) | ValueType::Intersection(types)) => types.iter().find_map(own),
                    _ => None,
                };
            }
            let Some(mut current_table) = current_table else { continue };

            // Walk intermediates to the tables the written field goes on: the last
            // one's, or every member of a union or intersection it holds.
            let mut resolved = true;
            let mut targets = vec![current_table];
            // The last intermediate is typed by this file's writes over the
            // workspace scan's `any` for it.
            let mut via_scan_any = false;
            // The last intermediate's table and name, and this file's writes to it
            // when no author annotated it: the values a member can go on.
            let mut last_field: Option<(TableIndex, String, Vec<ExprId>)> = None;
            for intermediate in &inj.intermediates {
                // Extract field data without holding a borrow on self
                let field_data = self.ir.get_field(current_table, intermediate)
                    .map(|fi| (fi.annotation.clone(), fi.expr, fi.extra_exprs.clone(), fi.scan_inferred()));
                let Some((annotation, expr, extras, scan_inferred)) = field_data else {
                    resolved = false;
                    break;
                };
                // The workspace scan's `any` yields to this file's writes, as when
                // the field is read (`self.Panel.x = v` after `self.Panel = panel`).
                via_scan_any = scan_inferred && matches!(annotation, Some(ValueType::Any));
                let writes = if annotation.is_none() || via_scan_any {
                    std::iter::once(expr).chain(extras.iter().copied()).filter(|e| !e.is_external()).collect()
                } else {
                    Vec::new()
                };
                last_field = Some((current_table, intermediate.clone(), writes));
                let annotation = if via_scan_any {
                    let mut writes = super::AnyFieldWrites::for_field(true, &extras);
                    for e in std::iter::once(expr).chain(extras.iter().copied()) {
                        let vt = self.written_value_type(e);
                        writes.add(&self.ir, e, vt);
                    }
                    Some(ValueType::make_union(writes.into_types()))
                } else {
                    annotation
                };
                let table_type = annotation.or_else(|| {
                    // Mirror FieldAccess resolution: if there are reassignments and the
                    // initial value only initializes the field (`nil`, `{}`), skip it.
                    let nil_primary = self.initializer_primary(expr, &extras);
                    let (all_exprs, skip_primary) = self.slot_union_exprs(expr, &extras, nil_primary);
                    let mut types: Vec<ValueType> = Vec::new();
                    let mut has_unresolvable = false;
                    for e in all_exprs {
                        if let Some(vt) = self.written_value_type(e) {
                            if !types.contains(&vt) {
                                types.push(vt);
                            }
                        } else {
                            has_unresolvable = true;
                        }
                    }
                    if has_unresolvable && skip_primary
                        && !types.contains(&ValueType::Any)
                    {
                        types.push(ValueType::Any);
                    }
                    if types.is_empty() { None } else { Some(ValueType::make_union(types)) }
                });
                targets = match table_type {
                    Some(ValueType::Table(Some(idx))) => vec![idx],
                    Some(ValueType::Union(ref types)) | Some(ValueType::Intersection(ref types)) => {
                        types.iter().filter_map(|t| match t {
                            ValueType::Table(Some(idx)) => Some(*idx),
                            _ => None,
                        }).collect()
                    }
                    _ => Vec::new(),
                };
                let Some(&first) = targets.first() else { resolved = false; break };
                current_table = first;
            }
            if !resolved { continue; }
            if inj.bracket_key && self.ir.is_element_write(current_table, &inj.field_name) { continue; }
            // Every table the receiver path reaches from the root's value (each
            // member of a union or intersection along it: a call's object beside its
            // type) whose member the build only says exists takes the write too, so
            // reads finding the member there see this file's writes.
            for table in self.write_path_tables(&inj.root_name, inj.scope_idx, &inj.intermediates) {
                if !targets.contains(&table)
                    && self.ir.get_field_direct(table, &inj.field_name).is_some_and(|fi| self.ir.is_scan_any(fi))
                {
                    self.ir.add_scan_any_field_write(table, &inj.field_name, inj.expr_id);
                }
            }

            // The field written through holds one object (`self.title =
            // CreateFrame("Frame")`): a member its classes have only from this
            // file's writes through their other values is no member of it yet —
            // `split_shared_instance_fields` tells the objects' writes apart.
            let object_field = last_field.as_ref()
                .filter(|(holder, field, _)| self.field_object_call(*holder, field).is_some())
                .map(|(holder, field, _)| (*holder, field.clone()));
            // A member the value already has gets no second one: the write only
            // types one the workspace scan gave `any`, as a direct write does.
            if let Some(&holder) = targets.iter().find(|&&t| self.ir.has_field(t, &inj.field_name)
                && !(object_field.is_some() && self.member_only_written_in_file(t, &inj.field_name)))
            {
                self.ir.add_scan_any_field_write(holder, &inj.field_name, inj.expr_id);
                continue;
            }
            // A new member goes on the one table the value is, else on a union's or
            // intersection's table of this file or one that is no class (a saved
            // variable's). Never on another file's class (a stub's `Frame`) through
            // one member (`Frame & Mixin`) or through a field only this file's
            // writes type: every value of that class here would get it.
            let takes_member = |t: TableIndex| !t.is_external() || self.table(t).class_name.is_none();
            let target = if targets.len() == 1 && (!via_scan_any || takes_member(current_table)) {
                Some(current_table)
            } else {
                targets.iter().copied().find(|&t| takes_member(t))
            };
            // None does: the member goes on the value itself, when it is a call's.
            let target = target.or_else(|| {
                let (holder, field, writes) = last_field.take()?;
                let home = self.deep_write_home(&writes, &mut retyped_calls)?;
                homed_fields.insert((holder, field));
                Some(home)
            });
            let Some(target) = target else { continue };
            let deep_vis = if inj.root_name == "self" {
                crate::annotations::default_visibility_for_name(&inj.field_name, self.implicit_protected_prefix)
            } else {
                crate::annotations::Visibility::Public
            };
            let fi = FieldInfo {
                expr: inj.expr_id,
                extra_exprs: Vec::new(),
                visibility: deep_vis,
                annotation: None,
                annotation_text: None,
                annotation_type_raw: None,
                lateinit: false,
                def_range: None,
                flavor_guard: 0,
                description: None,
                from_scan: false,
            };
            if !target.is_external() {
                self.ir.tables[target.val()].fields.insert(inj.field_name, fi);
            } else {
                if let Some((holder, field)) = object_field
                    && self.table(target).class_name.is_some()
                {
                    self.overlay_object_writes.push(super::OverlayObjectWrite {
                        expr: inj.expr_id,
                        receiver: super::WriteReceiver::Field(holder, field),
                        class: target,
                        field: inj.field_name.clone(),
                        ident: None,
                    });
                }
                // Beside the other objects' writes of a member they share.
                if let Some(shared) = self.ir.get_overlay_field_mut(target, &inj.field_name) {
                    shared.extra_exprs.push(inj.expr_id);
                } else {
                    self.ir.insert_overlay_field(target, inj.field_name, fi);
                }
            }
        }
        if !homed_fields.is_empty() {
            self.invalidate_field_reads(&homed_fields, &retyped_calls);
        }
    }

    /// The tables the path `root.intermediates` reaches from every value the root
    /// holds, through every table each step's value holds.
    fn write_path_tables(&mut self, root: &str, scope: ScopeIndex, intermediates: &[String]) -> Vec<TableIndex> {
        let Some(sym) = self.ir.get_symbol(&SymbolIdentifier::Name(root.to_string()), scope) else { return Vec::new() };
        let root_types: Vec<ValueType> = self.sym(sym).versions.iter().filter_map(|v| v.resolved_type.clone()).collect();
        let mut tables: Vec<TableIndex> = Vec::new();
        for ty in &root_types {
            for idx in self.field_receiver_tables(ty) {
                // What files write on a global a call creates isn't where this
                // file's writes through the call's object land.
                if !tables.contains(&idx) && !self.ir.ext.is_call_global_instance(idx) {
                    tables.push(idx);
                }
            }
        }
        for name in intermediates {
            let mut next: Vec<TableIndex> = Vec::new();
            for table in tables {
                let Some(ty) = self.resolve_field_of(ValueType::Table(Some(table)), name) else { continue };
                for idx in self.field_receiver_tables(&ty) {
                    if !next.contains(&idx) {
                        next.push(idx);
                    }
                }
            }
            tables = next;
        }
        tables
    }

    /// The table for a member written through a field none of whose tables takes
    /// it (`self.b.x = v`, `self.b` another file's `Button & Template`): the object
    /// of the call each of this file's `writes` to the field holds (`self.b =
    /// CreateFrame(...)`, [`Ir::call_object_table`]) — and, for a call of a
    /// function of this file, of the call it returns the result of (`return
    /// button` after `local button = CreateFrame(...)`) — one for them all, which
    /// those calls, resolved by now, are retyped as (`retyped_calls`). `None` when
    /// a write isn't a call's value (`nil` aside), or the calls make values of
    /// different types (a `Texture` and a `FontString`), which one object would
    /// retype as the first's: the member stays off the class, which every value of
    /// it in the file shares.
    fn deep_write_home(&mut self, writes: &[ExprId], retyped_calls: &mut HashSet<ExprId>) -> Option<TableIndex> {
        let values = writes.iter().filter(|&&w| !matches!(self.ir.expr(w), Expr::Literal(ValueType::Nil)));
        let mut calls: Vec<ExprId> = values.map(|&w| self.ir.value_call(w)).collect::<Option<_>>()?;
        let mut i = 0;
        while let Some(&call) = calls.get(i) {
            if let Some(inner) = self.returned_call(call).filter(|c| !calls.contains(c)) {
                calls.push(inner);
            }
            i += 1;
        }
        let mut types = calls.iter().map(|c| self.resolved_expr_cache.get(c.val()).cloned().flatten().map(|ty| self.class_view(&ty)));
        let first = types.next()??;
        if !types.all(|ty| ty.as_ref() == Some(&first)) {
            return None;
        }
        let object = match calls.iter().find_map(|c| self.ir.call_objects.get(c)) {
            Some(&object) => object,
            None => self.ir.call_object_table(*calls.first()?)?,
        };
        for call in calls {
            if *self.ir.call_objects.entry(call).or_insert(object) != object { continue; }
            if let Some(ty) = self.resolved_expr_cache.get(call.val()).cloned().flatten() {
                self.resolved_expr_cache[call.val()] = Some(self.ir.call_object_type(object, &ty));
                retyped_calls.insert(call);
            }
        }
        Some(object)
    }

    /// `ty` without `nil`, an instance table (`Ir::instance_class`) as its class:
    /// the same for calls of one class whether or not `deep_write_home` gave one
    /// of them its object yet.
    fn class_view(&self, ty: &ValueType) -> ValueType {
        let as_class = |m: &ValueType| self.ir.instance_class(m).unwrap_or_else(|| m.clone());
        match ty.strip_nil() {
            ValueType::Intersection(members) => ValueType::Intersection(members.iter().map(as_class).collect()),
            other => as_class(&other),
        }
    }

    /// The call whose result `value` is, when the call has an object
    /// ([`Ir::call_object_table`]).
    fn object_call(&self, value: ExprId) -> Option<ExprId> {
        self.ir.value_call(value).filter(|call| self.ir.call_objects.contains_key(call))
    }

    /// The type a write gives a field: through a call `deep_write_home` retyped
    /// as its object, the call's (`self.f = sb` after `local sb =
    /// CreateFrame(...)`), whose reads catch up only after the pass
    /// (`invalidate_field_reads`).
    fn written_value_type(&mut self, write: ExprId) -> Option<ValueType> {
        let value = self.object_call(write).unwrap_or(write);
        self.resolve_expr(value)
    }

    /// The call whose result a call of an unannotated function of this file
    /// returns, when every `return` gives that call's (`return button` after
    /// `local button = CreateFrame(...)`).
    fn returned_call(&self, call: ExprId) -> Option<ExprId> {
        let func_idx = self.ir.call_resolutions.get(&call)?.func_idx;
        if func_idx.is_external() || !self.ir.func(func_idx).return_annotations.is_empty() {
            return None;
        }
        let mut returned = None;
        for &ret in &self.ir.func(func_idx).rets {
            if !matches!(self.ir.sym(ret).id, SymbolIdentifier::FunctionRet(_, 0)) { continue; }
            for ver in &self.ir.sym(ret).versions {
                let value = self.ir.value_call(ver.type_source?)?;
                if returned.is_some_and(|r| r != value) { return None; }
                returned = Some(value);
            }
        }
        returned
    }

    /// Recover the concrete class table behind a `x or Constructor(...)` chain
    /// (the `local x = x or CreateFrame(...)` reassignment idiom). The `or`'s
    /// resolved type is `original | constructor`; when the original is a bare
    /// `table` the union collapses and the constructor's class index is lost, so
    /// walk the operands' resolved types directly. Caller restricts the result to
    /// external classes.
    fn or_chain_table_index(&self, expr_id: ExprId) -> Option<TableIndex> {
        match self.ir.expr(expr_id) {
            Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner) => {
                ensure_sufficient_stack(|| self.or_chain_table_index(*inner))
            }
            Expr::AssignNarrow { inner, .. } => ensure_sufficient_stack(|| self.or_chain_table_index(*inner)),
            Expr::BinaryOp { op: Operator::Or, lhs, rhs } => {
                // Prefer the constructor side (RHS of `x or CreateFrame(...)`).
                self.or_operand_table_index(*rhs)
                    .or_else(|| self.or_operand_table_index(*lhs))
            }
            _ => None,
        }
    }

    /// Resolve a single `or` operand to a concrete table index, via the structural
    /// walk first and the resolved-expr cache for constructor/call results that
    /// `find_table_index` can't reach.
    fn or_operand_table_index(&self, expr_id: ExprId) -> Option<TableIndex> {
        // Nested `a or b or Constructor(...)`.
        if matches!(self.ir.expr(expr_id), Expr::BinaryOp { op: Operator::Or, .. }) {
            return self.or_chain_table_index(expr_id);
        }
        // Bracket-access operands resolve to the collection's value prototype, not
        // a writable instance — mirror the guard on the resolved_type fallback.
        if matches!(self.ir.expr(expr_id), Expr::BracketIndex { .. }) {
            return None;
        }
        if let Some(idx) = self.ir.find_table_index(expr_id) {
            return Some(idx);
        }
        self.resolved_expr_cache
            .get(expr_id.val())
            .and_then(|o| o.as_ref())
            .and_then(first_table_index_in_type)
    }

    /// After the fixpoint loop, resolve field assignments on variables whose class table
    /// wasn't known during Phase 1 (e.g. type comes from a function return).
    fn resolve_deferred_field_assignments(&mut self) {
        let assignments = std::mem::take(&mut self.deferred_field_assignments);
        // Receivers whose method-style def collides with a same-named method on a
        // *different* local of the same external class (`local f1 =
        // CreateFrame("Frame"); function f1:M()` alongside `local f2 = ...;
        // function f2:M()`). Only these get split onto per-instance tables; a lone
        // instance keeps the shared overlay untouched so the cross-file
        // return-shape lift and permissive indirect access are unaffected.
        let colliding = self.detect_colliding_instance_methods(&assignments);
        // The writes that land on the file's view of a class through a local, for
        // `split_shared_instance_fields` to tell apart by object: found before any
        // receiver is retyped below.
        self.record_object_writes(&assignments);
        // Per-receiver instance tables created for the colliding method defs,
        // keyed by (symbol, version) so every method on the same receiver reuses one.
        let mut instance_tables: HashMap<(SymbolIndex, usize), TableIndex> = HashMap::default();
        // Every plain-local receiver that gets a method deferred-attached here. The
        // fixpoint resolved these receivers' method calls before this pass ran, so
        // it may have bound them to a stale target — a sibling instance's method
        // merged on the shared overlay (same file), or the same-named method a
        // *different* file registered on the external class (cross-file). Both are
        // superseded once this file's own def lands (on the overlay or an instance
        // table), so their calls are re-resolved at the end.
        let mut method_def_receivers: HashSet<(SymbolIndex, usize)> = HashSet::default();
        // Every table this pass adds a field to: `keyof` arguments the fixpoint
        // flattened against one of them (or a subclass) predate the new key.
        let mut extended_tables: HashSet<TableIndex> = HashSet::default();
        for assign in assignments {
            // Try to find the class table via the symbol's resolved type
            let Some((sym_idx, ver_idx)) = self.deferred_write_receiver(&assign) else { continue };
            let Some(mut table_idx) = self.deferred_write_table(sym_idx, ver_idx, &assign.field_name, assign.expr_id) else {
                continue;
            };
            // A field write through a value of a workspace class this file declares
            // is one of the file's own (`Ir::class_stand_ins`).
            if !assign.is_method_def
                && let Some(local) = self.ir.stand_in_target(table_idx, &assign.field_name)
            {
                table_idx = local;
            }
            if assign.bracket_key && self.ir.is_element_write(table_idx, &assign.field_name) { continue; }

            // A colliding method-style def is mirrored onto the receiver's own
            // per-instance table so a *direct* hover/signature/definition on
            // `f2:M` resolves `f2`'s definition rather than the sibling `f1`'s that
            // shares the class overlay. Retyping the symbol to its own instance
            // table (inheriting the class) matches Lua semantics, where
            // `function f:M()` mutates the `f` table. The method is STILL attached
            // to the shared overlay below, so permissive indirect/cross-file
            // access (`t.frame = f; t.frame:M()`) keeps resolving.
            let instance_target: Option<TableIndex> = if colliding.contains(&(sym_idx, ver_idx)) {
                if let Some(&inst) = instance_tables.get(&(sym_idx, ver_idx)) {
                    // A prior method already split this receiver; keep the overlay
                    // attach pointed at the external class (the instance's metatable).
                    if let Some(ext) = self.table(inst).metatable_index {
                        table_idx = ext;
                    }
                    Some(inst)
                } else if table_idx.is_external() {
                    let inst = self.instance_table_for_symbol(sym_idx, ver_idx, table_idx);
                    instance_tables.insert((sym_idx, ver_idx), inst);
                    Some(inst)
                } else {
                    None
                }
            } else {
                None
            };

            // A method def on a plain local of an external class: the fixpoint
            // may have bound this receiver's `f:M()` calls to a stale target
            // (sibling overlay merge, or a cross-file registration on the class)
            // before this file's own def landed. Flag it for re-resolution.
            if assign.is_method_def && (instance_target.is_some() || table_idx.is_external()) {
                method_def_receivers.insert((sym_idx, ver_idx));
            }
            extended_tables.insert(table_idx);
            extended_tables.extend(instance_target);

            let field_existed = self.class_has_field(table_idx, &assign.field_name);
            // As at build time: a `---@type` on the write is a cast, not checked.
            let declared = self.ir.declared_field(table_idx, &assign.field_name);
            let is_declared = declared.is_some_and(|f| f.annotation.is_some());
            let had_annotation = assign.inline_annotation.is_none() && is_declared;
            let field_lateinit = declared.is_some_and(|f| f.lateinit);
            // Another file's class takes the cast's type in this file's view of it, and
            // a class of this file in a field of its own, over one a parent declares.
            if assign.inline_annotation.is_some()
                && self.ir.overlay_fields.get(&table_idx).and_then(|fields| fields.get(&assign.field_name))
                    .is_none_or(|f| f.annotation.is_none())
                && (table_idx.is_external()
                    || is_declared && !self.ir.table(table_idx).fields.contains_key(&assign.field_name))
            {
                self.ir.cast_fields.insert((table_idx, assign.field_name.clone()));
            }
            self.ir.field_assignments.push(FieldAssignment {
                table_idx, root_name: assign.root_name.clone(), root_symbol: Some(sym_idx),
                field_name: assign.field_name.clone(),
                actual_expr: assign.expr_id,
                scope_idx: assign.scope_idx, block_stmt_index: assign.block_stmt_index,
                ident_start: assign.ident_start, ident_end: assign.ident_end,
                expr_start: assign.expr_start, expr_end: assign.expr_end,
                field_existed_at_build: field_existed,
                had_annotation_at_build: had_annotation,
                lateinit: field_lateinit,
                in_constructor: false,
                in_function: true,
                is_method_def: assign.is_method_def,
            });

            // Register the field on the table — ad-hoc injected fields default to Public;
            // self._foo inside a method keeps implicit protected from _ prefix.
            let vis = if assign.root_name == "self" {
                crate::annotations::default_visibility_for_name(&assign.field_name, self.implicit_protected_prefix)
            } else {
                crate::annotations::Visibility::Public
            };
            if !table_idx.is_external() {
                if let Some(fi) = self.ir.tables[table_idx.val()].fields.get_mut(&assign.field_name) {
                    if !fi.extra_exprs.contains(&assign.expr_id) {
                        fi.extra_exprs.push(assign.expr_id);
                    }
                    // Propagate inline annotation if the existing field has none
                    if fi.annotation.is_none() {
                        if let Some(ref ann) = assign.inline_annotation {
                            fi.annotation = Some(ann.clone());
                        }
                        if assign.inline_annotation_text.is_some() {
                            fi.annotation_text = assign.inline_annotation_text.clone();
                        }
                        if fi.annotation_type_raw.is_none() {
                            fi.annotation_type_raw = assign.inline_type_raw.clone();
                        }
                    }
                    if assign.inline_is_lateinit { fi.lateinit = true; }
                } else if assign.is_method_def || assign.inline_annotation.is_some()
                    || !self.ir.writes_inherited_field(table_idx, &assign.field_name, assign.expr_id)
                {
                    self.ir.tables[table_idx.val()].fields.insert(assign.field_name.clone(), FieldInfo {
                        expr: assign.expr_id,
                        extra_exprs: Vec::new(),
                        visibility: vis,
                        annotation: assign.inline_annotation.clone(),
                        annotation_text: assign.inline_annotation_text.clone(),
                        annotation_type_raw: assign.inline_type_raw.clone(),
                        lateinit: assign.inline_is_lateinit,
                        def_range: Some((assign.ident_start, assign.ident_end)),
                        flavor_guard: 0,
                        description: None,
                        from_scan: false,
                    });
                }
            } else if let Some(overlay_fi) = self.ir.get_overlay_field_mut(table_idx, &assign.field_name) {
                overlay_fi.extra_exprs.push(assign.expr_id);
                if overlay_fi.annotation.is_none() {
                    if let Some(ref ann) = assign.inline_annotation {
                        overlay_fi.annotation = Some(ann.clone());
                    }
                    if assign.inline_annotation_text.is_some() {
                        overlay_fi.annotation_text = assign.inline_annotation_text.clone();
                    }
                    if overlay_fi.annotation_type_raw.is_none() {
                        overlay_fi.annotation_type_raw = assign.inline_type_raw.clone();
                    }
                }
                if assign.inline_is_lateinit { overlay_fi.lateinit = true; }
            } else if assign.inline_annotation.is_none()
                && let Some(fi) = self.ir.table(table_idx).fields.get(&assign.field_name)
                    .and_then(|f| self.ir.container_overlay(f, assign.expr_id).or_else(|| {
                        // A slot: this file's writes type it here past the scan's
                        // value, with the other files' (`Ir::slot_union_exprs`).
                        self.ir.writes_type_field(f).then(|| {
                            let mut fi = f.clone();
                            fi.extra_exprs.push(assign.expr_id);
                            fi
                        })
                    }))
            {
                self.ensure_slot_others(fi.expr, &fi.extra_exprs);
                self.ir.insert_overlay_field(table_idx, assign.field_name.clone(), fi);
            } else if assign.is_method_def || assign.inline_annotation.is_some()
                || !self.ir.writes_inherited_field(table_idx, &assign.field_name, assign.expr_id)
            {
                // Inherit annotations: inline `---@type` > external `@field` > none
                let source_fi = if assign.inline_annotation.is_some() {
                    Some((&assign.inline_annotation, &assign.inline_annotation_text,
                          &assign.inline_type_raw, assign.inline_is_lateinit, false))
                } else {
                    self.ir.table(table_idx).fields.get(&assign.field_name)
                        // Skip inherited Any, and a scanned type this write's value
                        // supersedes — let the expression-based path resolve the
                        // concrete type from the assignment RHS.
                        .filter(|f| !matches!(f.annotation, Some(ValueType::Any))
                            && !self.ir.write_supersedes_scanned_type(f, assign.expr_id, assign.in_function))
                        .map(|f| (&f.annotation, &f.annotation_text, &f.annotation_type_raw, f.lateinit, f.from_scan))
                };
                let (ann, ann_text, ann_raw, lateinit, from_scan) = match source_fi {
                    Some((a, t, r, l, scanned)) => (a.clone(), t.clone(), r.clone(), l, scanned),
                    None => (None, None, None, false, false),
                };
                self.ir.insert_overlay_field(table_idx, assign.field_name.clone(), FieldInfo {
                    expr: assign.expr_id,
                    extra_exprs: Vec::new(),
                    visibility: vis,
                    annotation: ann,
                    annotation_text: ann_text,
                    annotation_type_raw: ann_raw,
                    lateinit,
                    def_range: None,
                    flavor_guard: 0,
                    description: None,
                    from_scan,
                });
                if !assign.is_method_def && assign.inline_annotation.is_none() {
                    self.read_workspace_class_field(table_idx, &assign.field_name, assign.expr_id);
                }
                // A table this file builds there is the workspace's at that path, as
                // for a write the build places (`build_ir`, `overlay_ctor_functions`).
                if !assign.in_function
                    && assign.inline_annotation.is_none()
                    && let Some(scan_table) = self.ir.ext.table(table_idx).fields.get(&assign.field_name)
                        .and_then(|f| match (&f.annotation, self.ir.ext.expr(f.expr)) {
                            (Some(ValueType::Table(Some(t))), _) | (None, Expr::Literal(ValueType::Table(Some(t)))) => Some(*t),
                            _ => None,
                        })
                        .filter(|t| t.is_external() && self.ir.table(*t).class_name.is_none())
                    && let Some(local) = self.ir.find_table_index(assign.expr_id).filter(|t| !t.is_external())
                {
                    self.ir.exported_tables.entry(local).or_insert(scan_table);
                }
            }

            // Mirror the method onto the receiver's own instance table so a direct
            // access on the original symbol resolves this exact definition (not a
            // sibling instance's same-named method merged into the shared overlay).
            // Only this def's expr — never the overlay's merged `extra_exprs`.
            if let Some(inst) = instance_target {
                self.ir.tables[inst.val()].fields.insert(assign.field_name.clone(), FieldInfo {
                    expr: assign.expr_id,
                    extra_exprs: Vec::new(),
                    visibility: vis,
                    annotation: assign.inline_annotation.clone(),
                    annotation_text: assign.inline_annotation_text.clone(),
                    annotation_type_raw: assign.inline_type_raw.clone(),
                    lateinit: assign.inline_is_lateinit,
                    def_range: None,
                    flavor_guard: 0,
                    description: None,
                    from_scan: false,
                });
            }
        }

        let mut calls = self.method_def_receiver_calls(&method_def_receivers);
        calls.extend(self.keyof_calls_on(&extended_tables));
        calls.sort_unstable();
        calls.dedup();
        self.reresolve_calls(&calls);
    }

    /// Method calls on every receiver whose method was (re)attached by
    /// `resolve_deferred_field_assignments`. `call_resolutions` — which drives
    /// arg-name inlay hints and arg type-mismatch — was populated by the fixpoint
    /// before this file's def landed, so it may point at a sibling's same-named
    /// method (same file) or one another file registered on the shared class
    /// (cross-file). Re-running each call now reads the receiver's own instance
    /// table (colliding case) or this file's overlay def (which wins over the
    /// external class field).
    fn method_def_receiver_calls(&self, receivers: &HashSet<(SymbolIndex, usize)>) -> Vec<ExprId> {
        if receivers.is_empty() {
            return Vec::new();
        }
        (0..self.ir.exprs.len())
            .map(ExprId)
            .filter(|&id| {
                let Expr::FunctionCall { func, is_method_call: true, .. } = self.ir.expr(id) else {
                    return false;
                };
                let Expr::FieldAccess { table, .. } = self.ir.expr(*func) else {
                    return false;
                };
                let Expr::SymbolRef(s, v) = self.ir.expr(*table) else {
                    return false;
                };
                receivers.contains(&(*s, *v))
            })
            .collect()
    }

    /// Calls with a `keyof X` argument whose `X` reads keys from a table in
    /// `extended`. The fixpoint flattened `keyof X` before the deferred defs
    /// landed, so a handler named by string — `self:ScheduleTimer("Tick")` inside
    /// a method of a `NewAddon` object that defines `Tick` — would read as missing.
    fn keyof_calls_on(&self, extended: &HashSet<TableIndex>) -> Vec<ExprId> {
        if extended.is_empty() {
            return Vec::new();
        }
        self.ir.call_resolutions.iter()
            .filter(|(_, cr)| cr.keyof_arg_targets.values().any(|tables| {
                self.ir.keyof_source_tables(tables).iter().any(|src| extended.contains(src))
            }))
            .map(|(&id, _)| id)
            .collect()
    }

    /// Re-run each call's resolution from scratch, replacing its fixpoint-era
    /// cached type and `call_resolutions` entry.
    fn reresolve_calls(&mut self, calls: &[ExprId]) {
        for &id in calls {
            if let Expr::FunctionCall { func, .. } = self.ir.expr(id) {
                let func = *func;
                if let Some(slot) = self.resolved_expr_cache.get_mut(func.val()) {
                    *slot = None;
                }
            }
            if let Some(slot) = self.resolved_expr_cache.get_mut(id.val()) {
                *slot = None;
            }
            self.ir.call_resolutions.remove(&id);
            self.resolve_expr(id);
        }
    }

    /// Resolve the table a deferred field assignment's receiver targets, from its
    /// captured version's `type_source` then `resolved_type`. Shared by the main
    /// deferred pass and `detect_colliding_instance_methods`.
    fn deferred_receiver_table_idx(&self, sym_idx: SymbolIndex, ver_idx: usize) -> Option<TableIndex> {
        let type_source = self.ir.sym(sym_idx).versions[ver_idx].type_source;
        // A local holding a call's object (`local Derived = CreateFromMixins(Base)`
        // with methods defined through it, `Ir::name_call_object`) holds what is
        // written through it as well.
        if let Some(&object) = type_source
            .and_then(|ts| self.ir.value_call(ts))
            .and_then(|call| self.ir.call_objects.get(&call))
        {
            return Some(object);
        }
        type_source
            .and_then(|ts| self.ir.find_table_index(ts))
            .or_else(|| {
                // Don't inject fields into tables obtained from bracket access —
                // the resolved_type points to the collection's value_type prototype,
                // not a writable instance.
                if let Some(ts) = type_source
                    && matches!(self.ir.expr(ts), Expr::BracketIndex { .. })
                {
                    return None;
                }
                // NOTE: deliberately NOT descending into a top-level
                // intersection (`Base & Template`, a concrete frame instance)
                // here. Attaching to the intersection's base class pollutes the
                // shared per-file class overlay across *every* instance of that
                // class — e.g. one instance's `inst.SetValue = nil` (the
                // "remove method" idiom) would make `SetValue` read as `nil` on
                // a sibling instance, a false `cannot-call`. `undefined-field`
                // already treats such instances permissively. A member the
                // classes lack still lands there (`deferred_write_table`). The
                // collapsed-`or` reassignment case is recovered from the operands
                // below.
                match &self.ir.sym(sym_idx).versions[ver_idx].resolved_type {
                    Some(ValueType::Table(Some(idx))) => Some(*idx),
                    Some(ValueType::Union(types)) => types.iter().find_map(|t| match t {
                        ValueType::Table(Some(idx)) => Some(*idx),
                        _ => None,
                    }),
                    // One table beside members only a call fills in — a mixin the
                    // call can't type (`any`) or the function's own generic
                    // (`Mixin({}, mixin)` → `{} & T1`) — is that table.
                    Some(ValueType::Intersection(members)) => {
                        // A call's object of this file (`Ir::call_object_type`: a frame
                        // a function defines methods on, mixed into a class and
                        // returned) is the value's own table, which no other value
                        // shares.
                        let mut objects = members.iter().filter_map(|m| match m {
                            ValueType::Table(Some(idx)) if self.ir.is_call_object(*idx) => Some(*idx),
                            _ => None,
                        });
                        if let (Some(object), None) = (objects.next(), objects.next()) {
                            return Some(object);
                        }
                        // What files write on a global a call creates isn't where this
                        // file's writes through the call's object land.
                        let mut known = members.iter().filter(|m| !matches!(m, ValueType::Any | ValueType::TypeVariable(_)))
                            .filter(|m| !matches!(m, ValueType::Table(Some(idx)) if self.ir.ext.is_call_global_instance(*idx)));
                        match (known.next(), known.next()) {
                            (Some(ValueType::Table(Some(idx))), None) => Some(*idx),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            })
            .or_else(|| {
                // `local x = x or CreateFrame(...)` reassignment whose `or`
                // collapsed all the way to a bare `table` (the original operand
                // was untyped): the class index survives only in the operand
                // expressions, so recover it from the constructor side.
                type_source
                    .and_then(|ts| self.or_chain_table_index(ts))
                    .filter(|idx| idx.is_external())
            })
    }

    /// The version of the variable a deferred write goes through: the one captured at
    /// the write site (build time), not the latest in scope. A symbol reassigned after
    /// the write (`frame = frame or CreateFrame(...)` then a branch `Mixin(frame, M)`)
    /// would otherwise misattribute the field to the post-mixin merge instead of the
    /// frame the write actually targeted.
    pub(super) fn deferred_write_receiver(&self, write: &DeferredFieldAssignment) -> Option<(SymbolIndex, usize)> {
        let sym_idx = self.ir.get_symbol(&SymbolIdentifier::Name(write.root_name.clone()), write.scope_idx)?;
        Some((sym_idx, write.receiver_version.min(self.ir.sym(sym_idx).versions.len().saturating_sub(1))))
    }

    /// The table a deferred write of `value` to `field` through the local `sym_idx`
    /// lands on: [`Self::deferred_receiver_table_idx`], or for a concrete frame
    /// (`Frame & Template`) the file's view of its first class, as for a plain frame
    /// — when the write adds a member: none of its classes has `field`, which the
    /// write would then change on every frame of the file, and it isn't `nil`, which
    /// clears what the frame's factory set (`f.SetValue = nil`).
    pub(super) fn deferred_write_table(&self, sym_idx: SymbolIndex, ver_idx: usize, field: &str, value: ExprId) -> Option<TableIndex> {
        // A narrowing call (`Mixin(t, M)`, `Lib:Embed(t)`) changes its argument in
        // place: a write through the version it made lands where one through the
        // argument would, not on a mixin the intersection holds — unless the
        // argument has no table of its own to take it (an untyped parameter).
        if let Some(arg_ver) = self.ir.sym(sym_idx).versions[ver_idx].type_source
            .and_then(|ts| match self.ir.expr(ts) {
                Expr::FunctionCall { args, .. } => args.get(*self.ir.narrowing_calls.get(&ts)?).copied(),
                _ => None,
            })
            .and_then(|arg| match self.ir.expr(arg) {
                Expr::SymbolRef(s, v) if *s == sym_idx && *v < ver_idx => Some(*v),
                _ => None,
            })
            && let Some(table_idx) = self.deferred_write_table(sym_idx, arg_ver, field, value)
        {
            return Some(table_idx);
        }
        self.deferred_receiver_table_idx(sym_idx, ver_idx).or_else(|| {
            let Some(isect @ ValueType::Intersection(members)) = &self.ir.sym(sym_idx).versions[ver_idx].resolved_type else {
                return None;
            };
            if matches!(self.ir.expr(value), Expr::Literal(ValueType::Nil)) {
                return None;
            }
            let classes: Vec<TableIndex> = members.iter().filter_map(|m| match m {
                ValueType::Table(Some(idx)) if self.table(*idx).class_name.is_some() => Some(*idx),
                _ => None,
            }).collect();
            if classes.iter().any(|&class| self.class_has_field(class, field)) {
                return None;
            }
            // An external class's overlay is the file's view of it, shared with its
            // other frames. When the receiver holds the intersection its declaration
            // spells out, of only the file's own classes, the write lands on the
            // first, as through a receiver of that one class.
            classes.iter().copied().find(|class| class.is_external())
                .or_else(|| classes.first().copied().filter(|_| self.ir.declares_intersection(sym_idx, isect)))
        })
    }

    /// Find receivers whose method-style def (`function f:M()` / `f.M = function`)
    /// on a plain local of an external class collides with a same-named method on
    /// a *different* local of the same class. Returns the (symbol, version) of
    /// every such receiver. A lone instance is never returned, so its methods stay
    /// on the shared class overlay and existing single-instance behavior (the
    /// cross-file return-shape lift, indirect access) is untouched.
    fn detect_colliding_instance_methods(
        &self,
        assignments: &[DeferredFieldAssignment],
    ) -> HashSet<(SymbolIndex, usize)> {
        // (external class, method name) -> receivers that define it.
        let mut by_field: HashMap<(TableIndex, &str), Vec<(SymbolIndex, usize)>> = HashMap::default();
        for assign in assignments {
            if !assign.is_method_def || assign.root_name == "self" {
                continue;
            }
            let Some((sym_idx, ver_idx)) = self.deferred_write_receiver(assign) else { continue };
            if sym_idx.is_external() {
                continue;
            }
            let Some(class_idx) = self.deferred_write_table(sym_idx, ver_idx, &assign.field_name, assign.expr_id) else {
                continue;
            };
            if !class_idx.is_external() {
                continue;
            }
            by_field
                .entry((class_idx, assign.field_name.as_str()))
                .or_default()
                .push((sym_idx, ver_idx));
        }
        let mut colliding = HashSet::default();
        for receivers in by_field.into_values() {
            // A collision needs the same method name defined on 2+ distinct locals.
            if receivers.iter().map(|(s, _)| *s).collect::<HashSet<_>>().len() >= 2 {
                colliding.extend(receivers);
            }
        }
        colliding
    }

    /// Create a per-file instance table for a plain local receiver whose type is
    /// the external class `class_idx`, and retype the symbol version to it. The
    /// instance table inherits the class (via `parent_classes` for enumeration and
    /// `metatable_index` for deep field lookup) so all class members still resolve,
    /// while methods defined on this specific receiver can also land on the
    /// instance for precise direct-access resolution. Called once per receiver;
    /// the caller memoizes the result so later methods reuse the same table.
    /// A receiver holding a call's object (`Self::receiver_call`) shares the
    /// table standing for that object (`Ir::call_objects`), so the fields it
    /// shares with other objects (`Self::split_shared_instance_fields`) land
    /// beside its methods.
    fn instance_table_for_symbol(&mut self, sym_idx: SymbolIndex, ver_idx: usize, class_idx: TableIndex) -> TableIndex {
        let call = self.receiver_call(sym_idx, ver_idx);
        let instance_idx = match call.and_then(|call| self.call_object_for(call, class_idx)) {
            Some(object) => object,
            None => self.new_instance_table(class_idx),
        };
        // A concrete frame (`Frame & Template`) keeps its other classes.
        let ver = &mut self.ir.symbols[sym_idx.val()].versions[ver_idx];
        let instance = ValueType::Table(Some(instance_idx));
        ver.resolved_type = Some(match ver.resolved_type.take() {
            Some(ValueType::Intersection(members)) => ValueType::Intersection(
                members.into_iter().map(|m| if m == ValueType::Table(Some(class_idx)) { instance.clone() } else { m }).collect(),
            ),
            _ => instance,
        });
        instance_idx
    }

    /// A new table of this file standing for one value of the class `class_idx`:
    /// it inherits the class (via `parent_classes` for enumeration and
    /// `metatable_index` for deep field lookup), so all class members still
    /// resolve. The class is flattened into its parents so completion (which
    /// walks one level of `parent_classes`, not the metatable chain) still
    /// surfaces the class's own + directly-inherited members.
    fn new_instance_table(&mut self, class_idx: TableIndex) -> TableIndex {
        let class = self.table(class_idx);
        let class_name = class.class_name.clone();
        let mut parent_classes = Vec::with_capacity(class.parent_classes.len() + 1);
        parent_classes.push(class_idx);
        parent_classes.extend(class.parent_classes.iter().copied());
        let instance_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(TableInfo {
            class_name,
            parent_classes,
            metatable_index: Some(class_idx),
            ..Default::default()
        });
        instance_idx
    }

    /// The call whose object the local `sym_idx` holds at its version `ver_idx`
    /// (`Self::value_object_call` of its value). A `---@type` on the local types
    /// the call's object (`original_type_source`).
    fn receiver_call(&self, sym_idx: SymbolIndex, ver_idx: usize) -> Option<ExprId> {
        if sym_idx.is_external() {
            return None;
        }
        let ver = self.ir.sym(sym_idx).versions.get(ver_idx)?;
        self.value_object_call(ver.original_type_source.or(ver.type_source)?)
    }

    /// The call whose object the value `expr` is: the call itself, when it's a
    /// factory's (`CreateFrame("Frame")`), through parentheses, the narrowings of a
    /// local holding it (`if f then`), the narrowing calls changing it in place
    /// (`Mixin(f, M)`) and the locals it was copied to (`local g = f`), which hold
    /// that object too. `None` for a value that may be any object of its class: a
    /// parameter, a global, a field or element read, an `or`, the merge of several
    /// branches' values, or another call's result (`self:GetParent()`).
    pub(super) fn value_object_call(&self, mut expr: ExprId) -> Option<ExprId> {
        // Each step reads an earlier expression; the bound only stops a cycle.
        for _ in 0..32 {
            match self.ir.expr(expr) {
                Expr::FunctionCall { func, args, is_method_call, .. } => {
                    let callee = match self.ir.call_resolutions.get(&expr) {
                        Some(resolution) => resolution.func_idx,
                        None => match self.resolved_expr_cache.get(func.val()).cloned().flatten()?.into_strip_opaque() {
                            ValueType::Function(Some(idx)) => idx,
                            _ => return None,
                        },
                    };
                    // A narrowing call (`Mixin(f, M)`, `Lib:Embed(f)`) returns the
                    // object it narrows, not one of its own.
                    if let Some(&arg) = self.ir.narrowing_calls.get(&expr)
                        && self.narrowed_argument(callee, *is_method_call) == Some(arg)
                    {
                        expr = *args.get(arg)?;
                        continue;
                    }
                    // Only a factory's call is an object of its own: one returning
                    // the class an argument names (`CreateFrame("Button", …)`), or
                    // `@defclass`. Any other call may return an object that exists
                    // already — `self:GetParent()` in two handlers is one frame.
                    let f = self.func(self.ir.own_definition(callee).unwrap_or(callee));
                    let generics: Vec<&str> = f.generics.iter().map(|(n, _)| n.as_str()).collect();
                    let factory = f.defclass.is_some()
                        || crate::annotations::scan_globals::signature_names_class(&generics, &f.param_annotations, &f.return_annotations_raw);
                    return factory.then_some(expr);
                }
                Expr::Grouped(inner)
                | Expr::StripNil(inner)
                | Expr::StripFalsy(inner)
                | Expr::StripTruthy(inner)
                | Expr::CastAdd(inner, _)
                | Expr::CastRemove(inner, _)
                | Expr::TypeFilter(inner, _) => expr = *inner,
                Expr::SymbolRef(sym, ver) if !sym.is_external() => {
                    let ver = self.ir.sym(*sym).versions.get(*ver)?;
                    expr = ver.original_type_source.or(ver.type_source)?;
                }
                _ => return None,
            }
        }
        None
    }

    /// The call whose object the field `field` of `holder` holds: the one call
    /// (`Self::value_object_call`) every write this file makes of it gives (`M.title
    /// = CreateFrame("Frame")`, or a local that call initializes), `nil` aside.
    pub(super) fn field_object_call(&self, holder: TableIndex, field: &str) -> Option<ExprId> {
        let fi = self.ir.get_field(holder, field)?;
        let mut call = None;
        for write in std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()) {
            if write.is_external() || matches!(self.ir.expr(write), Expr::Literal(ValueType::Nil)) {
                continue;
            }
            let this = self.value_object_call(write)?;
            if call.is_some_and(|c| c != this) {
                return None;
            }
            call = Some(this);
        }
        call
    }

    /// Whether `class`, an external class, has the member `field` only through
    /// this file's writes to its view of it or of a parent (`overlay_fields`):
    /// writes through its values, which `split_shared_instance_fields` tells
    /// apart by object.
    pub(super) fn member_only_written_in_file(&self, class: TableIndex, field: &str) -> bool {
        class.is_external()
            && self.table(class).class_name.is_some()
            && !self.class_has_field(class, field)
            && self.ir.get_field(class, field).is_some_and(FieldInfo::written_in_file)
    }

    /// The table standing for the object `call` returns (`Ir::call_object_table`)
    /// as a value of `class`, the call retyped as it (`Ir::call_object_type`).
    /// `None` when the call isn't resolved, or the object would stand for one of
    /// its other classes (`Frame & Template`'s template): `class`, whose file view
    /// the writes landed on, is what the object replaces in the call's type.
    fn call_object_for(&mut self, call: ExprId, class: TableIndex) -> Option<TableIndex> {
        let ty = self.resolved_expr_cache.get(call.val()).cloned().flatten()?;
        if let Some(&object) = self.ir.call_objects.get(&call) {
            if self.table(object).metatable_index.is_some_and(|m| m != class) {
                return None;
            }
        } else {
            let first_class = match ty.strip_nil() {
                ValueType::Intersection(members) => members.iter().find_map(|m| match m {
                    ValueType::Table(Some(idx)) if self.table(*idx).class_name.is_some() => Some(*idx),
                    _ => None,
                }),
                ValueType::Table(Some(idx)) if self.table(idx).class_name.is_some() => Some(idx),
                _ => None,
            };
            if first_class != Some(class) {
                return None;
            }
        }
        let object = self.ir.call_object_table(call)?;
        let retyped = self.ir.call_object_type(object, &ty);
        self.resolved_expr_cache[call.val()] = Some(retyped);
        Some(object)
    }

    /// Record the deferred writes that land on the file's view of an external
    /// class through a local (`Analysis::overlay_object_writes`), with the class
    /// each lands on.
    fn record_object_writes(&mut self, assignments: &[DeferredFieldAssignment]) {
        for assign in assignments {
            if assign.is_method_def {
                continue;
            }
            let Some(sym_idx) = self.ir.get_symbol(&SymbolIdentifier::Name(assign.root_name.clone()), assign.scope_idx) else {
                continue;
            };
            if sym_idx.is_external() {
                continue;
            }
            let ver_idx = assign
                .receiver_version
                .min(self.ir.sym(sym_idx).versions.len().saturating_sub(1));
            let Some(class) = self.deferred_write_table(sym_idx, ver_idx, &assign.field_name, assign.expr_id) else {
                continue;
            };
            if !class.is_external()
                || self.ir.stand_in_target(class, &assign.field_name).is_some()
                || (assign.bracket_key && self.ir.is_element_write(class, &assign.field_name))
            {
                continue;
            }
            self.overlay_object_writes.push(super::OverlayObjectWrite {
                expr: assign.expr_id,
                receiver: super::WriteReceiver::Local(sym_idx, ver_idx),
                class,
                field: assign.field_name.clone(),
                ident: Some((assign.ident_start, assign.ident_end)),
            });
        }
    }

    /// Give each object of an external class its own view of a field another
    /// object of the class writes too (`local a = CreateFrame("Button"); a.text =
    /// a:CreateFontString()` beside `local b = CreateFrame("Button"); b.text =
    /// "hi"`). Every write through a value of the class lands on the file's view
    /// of it (its overlay), which every value of the class reads, so each object
    /// would read the others' writes as its own. An object is the call a local
    /// (`Self::receiver_call`) or a field (`Self::field_object_call`) written
    /// through holds the result of; a write through any other value (a
    /// parameter, `self`, an element) may be for any of them.
    ///
    /// The table standing for an object (`Self::call_object_for`, the one a deep
    /// write through a field holding it homes members on, and its methods
    /// colliding with another object's land on) holds, for each such field, the
    /// writes of the class's view but those through the other objects. The view
    /// keeps them all, for reads through a value that may be any of them (a
    /// `SetScript` handler's `self`). The locals holding an object are retyped
    /// as it, and what the fixpoint derived from those fields' reads, and from
    /// reads of the fields holding it, is invalidated.
    fn split_shared_instance_fields(&mut self) {
        let writes = std::mem::take(&mut self.overlay_object_writes);
        // (class, field) -> (object's call, write, written name) of each write
        // through an object, and the field holding it when it is one.
        type ObjectWrites<'w> = Vec<(ExprId, ExprId, Option<(u32, u32)>, Option<(TableIndex, &'w str)>)>;
        let mut by_field: HashMap<(TableIndex, &str), ObjectWrites<'_>> = HashMap::default();
        for write in &writes {
            let (call, holder) = match &write.receiver {
                super::WriteReceiver::Local(sym, ver) => (self.receiver_call(*sym, *ver), None),
                super::WriteReceiver::Field(holder, field) => {
                    (self.field_object_call(*holder, field), Some((*holder, field.as_str())))
                }
            };
            let Some(call) = call else { continue };
            by_field.entry((write.class, write.field.as_str())).or_default().push((call, write.expr, write.ident, holder));
        }
        // Each write through an object, by the object's call, and the name it wrote.
        let mut owners: HashMap<ExprId, (ExprId, Option<(u32, u32)>)> = HashMap::default();
        let mut splits: Vec<(ExprId, TableIndex, String)> = Vec::new();
        // The fields holding an object given a view: their reads read it.
        let mut holders: HashSet<(TableIndex, String)> = HashSet::default();
        for ((class, field), writes) in by_field {
            let first = writes[0].0;
            if writes.iter().all(|&(call, ..)| call == first) {
                continue;
            }
            for (call, write, ident, holder) in writes {
                owners.insert(write, (call, ident));
                splits.push((call, class, field.to_string()));
                holders.extend(holder.map(|(h, f)| (h, f.to_string())));
            }
        }
        if splits.is_empty() {
            return;
        }
        splits.sort_unstable();
        splits.dedup();
        // The call -> (class, object) of each object given a table.
        let mut objects: HashMap<ExprId, (TableIndex, TableIndex)> = HashMap::default();
        // What reads go stale: of a split field through an object or its class,
        // and of a field holding an object.
        let mut stale: HashSet<(TableIndex, String)> = holders;
        for (call, class, field) in splits {
            let object = match objects.get(&call) {
                Some(&(c, object)) if c == class => object,
                Some(_) => continue,
                None => {
                    let Some(object) = self.call_object_for(call, class) else { continue };
                    objects.insert(call, (class, object));
                    object
                }
            };
            let Some(view) = self.ir.overlay_fields.get(&class).and_then(|fields| fields.get(&field)) else { continue };
            let mut writes: Vec<ExprId> = std::iter::once(view.expr)
                .chain(view.extra_exprs.iter().copied())
                .filter(|w| owners.get(w).is_none_or(|&(owner, _)| owner == call))
                .collect();
            let mut fi = view.clone();
            // Defined where the object first writes it.
            fi.def_range = writes.iter().find_map(|w| owners.get(w)?.1);
            // A member already on the object: a write through a receiver its
            // colliding methods retyped, or one a deep write homed there.
            if let Some(own) = self.ir.tables[object.val()].fields.get(&field) {
                for w in std::iter::once(own.expr).chain(own.extra_exprs.iter().copied()) {
                    if !writes.contains(&w) {
                        writes.push(w);
                    }
                }
            }
            let Some((&first, rest)) = writes.split_first() else { continue };
            fi.expr = first;
            fi.extra_exprs = rest.to_vec();
            self.ir.tables[object.val()].fields.insert(field.clone(), fi);
            stale.insert((class, field.clone()));
            stale.insert((object, field));
        }
        if objects.is_empty() {
            return;
        }
        // The fields this file writes an object to (`h.btn = b`), whose reads the
        // fixpoint typed as its class.
        let holds_object = |fi: &FieldInfo| std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied())
            .any(|w| !w.is_external() && self.value_object_call(w).is_some_and(|call| objects.contains_key(&call)));
        let local_holders = self.ir.tables.iter().enumerate()
            .flat_map(|(t, info)| info.fields.iter().map(move |(name, fi)| (TableIndex(t), name, fi)));
        let overlay_holders = self.ir.overlay_fields.iter()
            .flat_map(|(&t, fields)| fields.iter().map(move |(name, fi)| (t, name, fi)));
        let held: Vec<(TableIndex, String)> = local_holders.chain(overlay_holders)
            .filter(|(_, _, fi)| holds_object(fi))
            .map(|(t, name, _)| (t, name.clone()))
            .collect();
        stale.extend(held);
        // The locals holding each object, as it.
        for si in 0..self.ir.symbols.len() {
            let sym_idx = SymbolIndex(si);
            if !matches!(self.ir.sym(sym_idx).id, SymbolIdentifier::Name(_)) {
                continue;
            }
            for vi in 0..self.ir.sym(sym_idx).versions.len() {
                let Some(&(class, object)) = self.receiver_call(sym_idx, vi).and_then(|call| objects.get(&call)) else {
                    continue;
                };
                let ver = &mut self.ir.symbols[si].versions[vi];
                if let Some(ty) = ver.resolved_type.take() {
                    ver.resolved_type = Some(with_object(ty, class, object));
                }
            }
        }
        let typed: Vec<(usize, usize)> = self.ir.symbols.iter().enumerate()
            .flat_map(|(si, sym)| sym.versions.iter().enumerate()
                .filter(|(_, ver)| ver.resolved_type.is_some())
                .map(move |(vi, _)| (si, vi)))
            .collect();
        self.invalidate_field_reads(&stale, &HashSet::default());
        // The locals the invalidation cleared (`local t = b.text`) take their new
        // type now, before the passes after this one read them.
        for (si, vi) in typed {
            let ver = &self.ir.symbols[si].versions[vi];
            if ver.resolved_type.is_none()
                && let Some(source) = ver.type_source
            {
                let ty = self.resolve_expr(source);
                self.ir.symbols[si].versions[vi].resolved_type = ty;
            }
        }
        // `keyof` arguments flattened against a class before the objects had keys
        // of their own.
        let tables: HashSet<TableIndex> = objects.values().map(|&(_, object)| object).collect();
        let mut calls = self.keyof_calls_on(&tables);
        calls.sort_unstable();
        self.reresolve_calls(&calls);
    }

    /// After the fixpoint, augment field types with `@narrows-arg` mixins recorded
    /// for *field* targets (`Mixin(self.Child, M)`). The plain-local form pushes a
    /// symbol version inline during build_ir, but a field has no symbol versions
    /// and its receiver table (`self`) is only known after resolution — so the
    /// field's resolved base type is intersected with each resolved mixin here
    /// (`Frame & M`) and stored as the field's annotation, making the mixin's
    /// members resolve on every read of the field, including from sibling methods.
    /// Runs after `resolve_deferred_field_assignments` so the base field exists.
    fn resolve_deferred_field_mixins(&mut self) {
        let mixins = std::mem::take(&mut self.deferred_field_mixins);
        if mixins.is_empty() {
            return;
        }
        // (receiver table, field name) pairs actually augmented, so cache/symbol
        // invalidation can be keyed on the table — not just the field name.
        let mut augmented: crate::collections::HashSet<(TableIndex, String)> = crate::collections::HashSet::default();
        for m in mixins {
            if self.narrowing_call_applies(m.call) != Some(true) {
                continue;
            }
            // Resolve the root variable to its table (mirrors the field-assignment pass).
            let Some(sym_idx) = self.ir.get_symbol(&SymbolIdentifier::Name(m.root_name.clone()), m.scope_idx) else { continue };
            let ver_idx = self.ir.version_for_scope(sym_idx, m.scope_idx);
            let type_source = self.ir.sym(sym_idx).versions[ver_idx].type_source;
            let table_idx = type_source
                .and_then(|ts| self.ir.find_table_index(ts))
                .or_else(|| match &self.ir.sym(sym_idx).versions[ver_idx].resolved_type {
                    Some(ValueType::Table(Some(idx))) => Some(*idx),
                    Some(ValueType::Union(types)) => types.iter().find_map(|t| match t {
                        ValueType::Table(Some(idx)) => Some(*idx),
                        _ => None,
                    }),
                    _ => None,
                });
            let Some(table_idx) = table_idx else { continue };

            // Locate the field *directly* on this table (a local field or per-file
            // overlay) — not an inherited one — and capture its current annotation
            // and primary expr so we can resolve the base type without holding the
            // borrow across `resolve_expr`.
            let is_external = table_idx.is_external();
            let base_src = if !is_external {
                self.ir.table(table_idx).fields.get(&m.field_name)
                    .map(|fi| (fi.annotation.clone(), fi.expr, fi.extra_exprs.clone(), fi.scan_inferred()))
            } else {
                self.ir.get_overlay_field_mut(table_idx, &m.field_name)
                    .map(|fi| (fi.annotation.clone(), fi.expr, fi.extra_exprs.clone(), fi.scan_inferred()))
            };
            let Some((base_ann, base_expr, extras, scan_inferred)) = base_src else { continue };
            // The workspace's `any` for a field this file writes says nothing beside
            // its writes, which the call narrows (`f.x = CreateFrame(...)`, then
            // `Mixin(f.x, M)`).
            let own: Vec<ExprId> = extras.iter().copied().filter(|e| !e.is_external()).collect();
            let scan_any = !own.is_empty()
                && match &base_ann {
                    None => base_expr.is_external() && matches!(self.ir.ext.expr(base_expr), Expr::Literal(ValueType::Any)),
                    Some(ValueType::Any) => scan_inferred,
                    Some(_) => false,
                };
            let base = if scan_any {
                let tys: Vec<ValueType> = own.iter().filter_map(|&e| self.resolve_expr(e)).collect();
                (!tys.is_empty()).then(|| ValueType::make_union(tys))
            } else {
                base_ann.or_else(|| self.resolve_expr(base_expr))
            };
            let Some(base) = base else { continue };

            // Flatten the base into intersection members and append each resolved
            // mixin (deduped). Only table / intersection mixins contribute.
            let mut members: Vec<ValueType> = match base {
                ValueType::Intersection(ms) => ms,
                other => vec![other],
            };
            let start_len = members.len();
            if m.mixin_exprs.is_empty() {
                // The call passes only the target (`Lib:Embed(self.x)`): what its
                // return adds to it are the mixins, the tables it holds beside the
                // target's (an unbound `T` is `any`, which is no mixin).
                let returned = match self.resolve_expr(m.call) {
                    Some(ValueType::Intersection(ms)) => ms,
                    Some(other) => vec![other],
                    None => Vec::new(),
                };
                for x in returned {
                    if matches!(x, ValueType::Table(Some(_))) && !members.contains(&x) {
                        members.push(x);
                    }
                }
            }
            for me in &m.mixin_exprs {
                match self.resolve_expr(*me) {
                    Some(ValueType::Intersection(ms)) => {
                        for x in ms {
                            if !members.contains(&x) { members.push(x); }
                        }
                    }
                    Some(mt @ ValueType::Table(_)) => {
                        if !members.contains(&mt) { members.push(mt); }
                    }
                    _ => {}
                }
            }
            if members.len() == start_len { continue; } // no mixin resolved/added
            let combined = ValueType::Intersection(members);

            // Store as the field's annotation so every read resolves to the
            // combined type. `narrowed_fields` keeps the base assignment, which
            // has only the first member's type, from being a `field-type-mismatch`.
            let target = if !is_external {
                self.ir.tables[table_idx.val()].fields.get_mut(&m.field_name)
            } else {
                self.ir.get_overlay_field_mut(table_idx, &m.field_name)
            };
            if let Some(fi) = target {
                fi.annotation = Some(combined);
                augmented.insert((table_idx, m.field_name));
            }
        }

        if !augmented.is_empty() {
            self.invalidate_field_reads(&augmented, &HashSet::default());
            self.ir.narrowed_fields.extend(augmented);
        }
    }

    /// Give the workspace class fields this file writes members onto (`self.header.cells
    /// = {}`, or through a local holding the value) the type the class harvest gives
    /// them in other files: what the file's writes type the field as, with those members
    /// carried on it (`deferred::CarriedFields`). Only where the file reads the field by
    /// its own writes and the harvest's carried type isn't read here already
    /// (`fill_class_others`); after the fixpoint, as the members' types are. Not in
    /// a harvest, which carries them itself, lifted (`accumulate_class_fields_in_file`):
    /// the members' types here are this file's.
    fn carry_own_sub_field_writes(&mut self) {
        if self.ir.ext.deferred_class_field_paths.is_empty() || crate::analysis::deferred::harvesting() {
            return;
        }
        let Some(path) = self.ir.file_path.clone() else { return };
        let ext = std::sync::Arc::clone(&self.ir.ext);
        let classes = crate::analysis::deferred::FileClasses::of(&self.ir, &ext, &path);
        let sites = crate::analysis::deferred::carried_sites(&self.ir, &classes, &ext);
        // By the field a read through the receiver finds, a field read off all of its
        // class's copies (`Ir::class_peers`) by the class: it takes the members written
        // through any of them.
        let mut by_field: std::collections::BTreeMap<(TableIndex, String), Vec<(TableIndex, crate::analysis::deferred::CarriedSite)>> = std::collections::BTreeMap::new();
        for (receiver, site) in sites {
            let key = self.copy_of(receiver, &site.owner_field)
                .and_then(|fi| self.ir.class_peers.get(&fi.expr))
                .map_or(receiver, |(class_idx, _)| *class_idx);
            by_field.entry((key, site.owner_field.clone())).or_default().push((receiver, site));
        }
        let mut retyped: HashSet<(TableIndex, String)> = HashSet::default();
        for ((_, field), sites) in by_field {
            let (receiver, class) = (sites[0].0, sites[0].1.class.clone());
            let Some(fi) = self.copy_of(receiver, &field) else { continue };
            // Of a field read off all of the class's copies, each copy reads the members;
            // of another field several files write, the others' are read already.
            let peer = self.ir.class_peers.get(&fi.expr).map(|(class_idx, _)| *class_idx);
            if fi.annotation_text.is_some()
                || self.ir.carried_fields.contains(&(receiver, field.clone()))
                || (peer.is_none() && self.ir.class_slots.contains_key(&fi.expr))
            {
                continue;
            }
            let scan_typed = ext.classes.get(&class)
                .and_then(|&idx| ext.try_table(idx)?.fields.get(&field))
                .is_some_and(|scanned| crate::analysis::deferred::class_field_scan_typed(scanned, &ext, &class, &field));
            if !scan_typed {
                continue;
            }
            let Some(own) = self.resolve_field_of(ValueType::Table(Some(receiver)), &field) else { continue };
            let mut members = crate::analysis::deferred::CarriedFields::default();
            for (_, site) in &sites {
                let Some(ty) = self.resolve_expr(site.expr) else { continue };
                let ty = ty.widen_literals();
                let Some(site_ty) = crate::analysis::deferred::CarriedFields::site_type(&ty, ty.clone()) else { continue };
                let (start, end) = site.range;
                members.add(&site.member, site_ty, || crate::types::ExternalLocation::analyzed(path.clone(), start, end, self.ir.source_hash));
            }
            let carried = members.onto(own.clone(), &ext, Some(&self.ir));
            if carried == own {
                continue;
            }
            let mut targets = vec![receiver];
            if let Some(class_idx) = peer {
                let copies: Vec<TableIndex> = self.ir.class_copies(class_idx).chain(std::iter::once(class_idx))
                    .filter(|&t| self.copy_of(t, &field).is_some_and(|fi| self.ir.class_peers.contains_key(&fi.expr)))
                    .collect();
                for t in copies {
                    if !targets.contains(&t) {
                        targets.push(t);
                    }
                }
            }
            for target in targets {
                let fi = if target.is_external() {
                    self.ir.get_overlay_field_mut(target, &field)
                } else {
                    self.ir.tables[target.val()].fields.get_mut(&field)
                };
                if let Some(fi) = fi.filter(|fi| fi.annotation_text.is_none()) {
                    fi.annotation = Some(carried.clone());
                    self.ir.carried_fields.insert((target, field.clone()));
                    retyped.insert((target, field.clone()));
                }
            }
        }
        if !retyped.is_empty() {
            self.invalidate_field_reads(&retyped, &HashSet::default());
        }
    }

    /// This file's copy of the field `field` on `table`: its own, or its overlay of an
    /// external table's.
    fn copy_of(&self, table: TableIndex, field: &str) -> Option<&FieldInfo> {
        if table.is_external() {
            self.ir.overlay_fields.get(&table)?.get(field)
        } else {
            self.ir.tables[table.val()].fields.get(field)
        }
    }

    /// Invalidate everything whose cached type was derived during the fixpoint
    /// from a field of `retyped` (table, field name) or one of `retyped_calls`,
    /// whose type a pass after it changed — a mixin intersected in, a member's
    /// call object (the calls already hold their new type) — so it recomputes
    /// against the new type. Targeted (not a full cache wipe) so builder-chain
    /// results the read-only resolver can't recompute are left intact.
    fn invalidate_field_reads(&mut self, retyped: &HashSet<(TableIndex, String)>, retyped_calls: &HashSet<ExprId>) {
        let retyped_names: HashSet<&str> = retyped.iter().map(|(_, f)| f.as_str()).collect();
        // Seed: reads of a retyped field, matched on the *resolved receiver
        // table* (not just the field name) so a same-named field on an unrelated
        // table is untouched. Only the field's own type changed, so the
        // receiver's table identity is unchanged and safe to read here.
        let field_reads: Vec<(usize, ExprId, String)> = self.ir.exprs.iter().enumerate()
            .filter_map(|(i, e)| match e {
                Expr::FieldAccess { table, field, .. } if retyped_names.contains(field.as_str()) =>
                    Some((i, *table, field.clone())),
                _ => None,
            })
            .collect();
        let mut stale: HashSet<usize> = HashSet::default();
        for (i, table_expr, field) in field_reads {
            let on_retyped = match self.resolve_expr(table_expr) {
                Some(ValueType::Table(Some(tidx))) => retyped.contains(&(tidx, field.clone())),
                Some(ValueType::Intersection(ms)) | Some(ValueType::Union(ms)) => ms.iter().any(|t|
                    matches!(t, ValueType::Table(Some(tidx)) if retyped.contains(&(*tidx, field.clone())))),
                _ => false,
            };
            if on_retyped {
                stale.insert(i);
            }
        }
        stale.extend(retyped_calls.iter().map(|c| c.val()));
        // Expand the stale set: wrapper exprs that build on a stale read
        // (`AssignNarrow` after the base assignment, narrowing strips, casts), and
        // `SymbolRef` reads of locals whose `type_source` is itself stale — e.g.
        // `local c = self.Child`, whose `resolved_type` was set to the pre-mixin
        // base during the fixpoint — including the upvalue entry versions merging
        // such a local's values.
        loop {
            let mut grew = false;
            for i in 0..self.ir.exprs.len() {
                if stale.contains(&i) { continue; }
                let is_stale = match self.ir.expr(ExprId(i)) {
                    Expr::Grouped(x) | Expr::StripNil(x) | Expr::StripFalsy(x)
                    | Expr::StripTruthy(x) | Expr::CastAdd(x, _) | Expr::CastRemove(x, _)
                    | Expr::TypeFilter(x, _) => stale.contains(&x.val()),
                    Expr::AssignNarrow { inner, .. } => stale.contains(&inner.val()),
                    Expr::BranchMerge(paths) => paths.iter().any(|p| stale.contains(&p.val())),
                    Expr::SymbolRef(sym, ver) => self.ir.sym(*sym).versions.get(*ver)
                        .and_then(|v| v.type_source)
                        .is_some_and(|ts| stale.contains(&ts.val())),
                    _ => false,
                };
                if is_stale {
                    stale.insert(i);
                    grew = true;
                }
            }
            if !grew { break; }
        }
        for &idx in &stale {
            if retyped_calls.contains(&ExprId(idx)) { continue; }
            if let Some(slot) = self.resolved_expr_cache.get_mut(idx) {
                *slot = None;
            }
        }
        // A local that copied a retyped field already has a stale `resolved_type`
        // (the pre-mixin base). `reresolve_unresolved_after_deferred` only revisits
        // symbols whose type stayed unknown, so clear those here so it recomputes
        // them against the new type.
        for sym in &mut self.ir.symbols {
            for ver in &mut sym.versions {
                if ver.resolved_type.is_some()
                    && ver.type_source.is_some_and(|ts| stale.contains(&ts.val()))
                {
                    ver.resolved_type = None;
                }
            }
        }
    }

    /// Maximum recursion depth for expression resolution (see `super::MAX_RESOLVE_DEPTH`).
    const MAX_RESOLVE_DEPTH: usize = super::MAX_RESOLVE_DEPTH;

    /// Maximum number of `resolve_expr` calls per analysis. Pathological inputs
    /// (e.g. deeply nested braces with repeated function patterns from fuzzing)
    /// can cause exponential re-resolution even within the depth and iteration
    /// limits. This cap ensures analysis terminates in bounded time.
    const MAX_RESOLVE_WORK: usize = 2_000_000;

    /// Minimum chain length (in expression nodes) to trigger iterative resolution.
    /// Each method call contributes 2 nodes (FunctionCall + FieldAccess), so this
    /// threshold of 40 catches chains of 20+ chained method calls.
    const ITERATIVE_CHAIN_THRESHOLD: usize = 40;

    /// Collect a method-call chain bottom-up starting from `expr_id`.
    /// Walks FunctionCall → FieldAccess → FunctionCall → ... links, stopping at
    /// any non-chain expression or already-cached node. Returns the chain in
    /// bottom-up order (root receiver's immediate dependents first).
    fn collect_call_chain(&self, expr_id: ExprId) -> Vec<ExprId> {
        let mut chain = Vec::new();
        let mut current = expr_id;
        loop {
            if self.resolved_expr_cache.get(current.val()).is_some_and(|v| v.is_some()) {
                break;
            }
            match self.expr(current) {
                Expr::FunctionCall { func, .. } => {
                    let func = *func;
                    chain.push(current);
                    match self.expr(func) {
                        Expr::FieldAccess { table, .. } => {
                            let table = *table;
                            chain.push(func);
                            current = table;
                        }
                        _ => break,
                    }
                }
                Expr::FieldAccess { table, .. } => {
                    let table = *table;
                    chain.push(current);
                    current = table;
                }
                _ => break,
            }
        }
        chain.reverse();
        chain
    }

    /// Resolve a chain of expressions iteratively (bottom-up).
    /// Each link's dependencies are resolved before it, so recursive depth per
    /// link stays at O(1) via cache hits instead of O(chain_length).
    fn resolve_chain_iteratively(&mut self, chain: &[ExprId]) -> Option<ValueType> {
        let mut last_result = None;
        for &expr_id in chain {
            self.resolve_work_count += 1;
            if self.resolve_work_count >= Self::MAX_RESOLVE_WORK {
                if self.safety_limit_hit.is_none() {
                    self.safety_limit_hit = Some(format!(
                        "expression resolution exceeded work limit ({} resolve_expr calls)",
                        Self::MAX_RESOLVE_WORK
                    ));
                }
                return None;
            }
            if let Some(cached) = self.resolved_expr_cache.get(expr_id.val()).and_then(|v| v.as_ref()) {
                last_result = Some(cached.clone());
                continue;
            }
            if let Some(slot) = self.resolving_exprs.get_mut(expr_id.val()) {
                if *slot { return None; }
                *slot = true;
            }
            self.resolve_depth += 1;
            let result = ensure_sufficient_stack(|| self.resolve_expr_inner(expr_id));
            self.resolve_depth -= 1;
            if let Some(slot) = self.resolving_exprs.get_mut(expr_id.val()) {
                *slot = false;
            }
            // Only cache successful resolutions — None means "not yet resolvable,
            // retry next fixpoint iteration", matching resolve_expr() semantics.
            if let Some(ref res) = result
                && let Some(slot) = self.resolved_expr_cache.get_mut(expr_id.val()) {
                *slot = Some(res.clone());
            }
            last_result = result;
            if last_result.is_none() {
                break;
            }
        }
        last_result
    }

    /// Extract string literals from a type (single literal or union of literals).
    /// Returns empty if the type contains an open `string` (non-literal) member,
    /// since we can't enumerate all possible keys in that case.
    fn extract_string_literals(vt: &ValueType) -> Vec<String> {
        match vt {
            ValueType::String(Some(s)) => vec![s.clone()],
            ValueType::String(None) => Vec::new(),
            ValueType::CaseInsensitive(inner) => Self::extract_string_literals(inner),
            ValueType::Union(types) => {
                let mut out = Vec::new();
                for t in types {
                    match t {
                        ValueType::String(Some(s)) => out.push(s.clone()),
                        ValueType::String(None) => return Vec::new(),
                        ValueType::CaseInsensitive(inner) => out.extend(Self::extract_string_literals(inner)),
                        _ => {}
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// Check if two types are equivalent for union deduplication purposes.
    /// Unlike `PartialEq`, this considers two `Table(Some(idx))` values equivalent
    /// when they have the same class name and key/value types (even if their indices differ).
    fn types_equivalent(&self, a: &ValueType, b: &ValueType) -> bool {
        self.types_equivalent_depth(a, b, 0)
    }

    fn types_equivalent_depth(&self, a: &ValueType, b: &ValueType, depth: usize) -> bool {
        if a == b { return true; }
        if depth > 8 { return false; }
        match (a, b) {
            (ValueType::Table(Some(ai)), ValueType::Table(Some(bi))) => {
                let ta = self.table(*ai);
                let tb = self.table(*bi);
                ta.class_name == tb.class_name
                    && match (&ta.instance_of, &tb.instance_of) {
                        (Some(a), Some(b)) => a.type_args.len() == b.type_args.len()
                            && a.type_args.iter().zip(&b.type_args).all(|(a, b)| self.types_equivalent_depth(a, b, depth + 1)),
                        (a, b) => a.is_none() && b.is_none(),
                    }
                    && self.opt_types_equivalent_depth(&ta.value_type, &tb.value_type, depth + 1)
                    && self.opt_types_equivalent_depth(&ta.key_type, &tb.key_type, depth + 1)
            }
            _ => false,
        }
    }

    fn opt_types_equivalent_depth(&self, a: &Option<ValueType>, b: &Option<ValueType>, depth: usize) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => self.types_equivalent_depth(a, b, depth),
            (None, None) => true,
            _ => false,
        }
    }

    pub(super) fn resolve_expr(&mut self, expr_id: ExprId) -> Option<ValueType> {
        self.resolve_work_count += 1;
        if self.resolve_work_count >= Self::MAX_RESOLVE_WORK {
            if self.safety_limit_hit.is_none() {
                self.safety_limit_hit = Some(format!(
                    "expression resolution exceeded work limit ({} resolve_expr calls)",
                    Self::MAX_RESOLVE_WORK
                ));
            }
            return None;
        }
        // Ultra-fast path for leaf expressions that never recurse:
        // skip cache check, cycle detection, and depth tracking entirely.
        // SymbolRef is never cached (reads directly from version), and
        // Literal/FunctionDef/TableConstructor always return immediately.
        // StripNil/StripFalsy/StripTruthy wrapping a SymbolRef are also handled
        // here to avoid caching stale results when the symbol's type evolves
        // during the fixpoint (the cache would lock in an early `Any` before the
        // symbol's type converges to a concrete class).
        if let Some(expr) = self.ir.exprs.get(expr_id.val()) {
            match expr {
                Expr::SymbolRef(sym_idx, ver_idx) => {
                    return self.sym(*sym_idx).versions[*ver_idx].resolved_type.clone();
                }
                Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::StripTruthy(inner)
                    if matches!(self.ir.exprs.get(inner.val()), Some(Expr::SymbolRef(..))) =>
                {
                    let Expr::SymbolRef(sym_idx, ver_idx) = self.ir.exprs[inner.val()] else { unreachable!() };
                    let base = self.sym(sym_idx).versions[ver_idx].resolved_type.clone();
                    let strip_fn: fn(&ValueType) -> ValueType = match expr {
                        Expr::StripNil(_) => ValueType::strip_nil,
                        Expr::StripFalsy(_) => ValueType::strip_falsy,
                        Expr::StripTruthy(_) => ValueType::strip_truthy,
                        _ => unreachable!(),
                    };
                    return apply_strip(base, strip_fn);
                }
                Expr::Literal(vt) => return Some(vt.clone()),
                Expr::FunctionDef(func_idx) => return Some(ValueType::Function(Some(*func_idx))),
                Expr::TableConstructor(table_idx) => return Some(ValueType::Table(Some(*table_idx))),
                _ => {}
            }
        }
        // Return cached result if available (avoids re-creating tables/exprs
        // for builder chains on each fixpoint iteration)
        if let Some(cached) = self.resolved_expr_cache.get(expr_id.val()).and_then(|v| v.as_ref()) {
            return Some(cached.clone());
        }
        // For deep method-call chains (builder patterns), resolve iteratively
        // bottom-up instead of recursively to avoid hitting the depth limit.
        // Only check at shallow depth to avoid overhead during normal resolution.
        if self.resolve_depth < 3 && matches!(self.expr(expr_id), Expr::FunctionCall { .. }) {
            let chain = self.collect_call_chain(expr_id);
            if chain.len() >= Self::ITERATIVE_CHAIN_THRESHOLD {
                return self.resolve_chain_iteratively(&chain);
            }
        }
        // Depth limit: bounds how far resolution follows one statement's value
        // into another's (`MAX_RESOLVE_DEPTH`); its stack comes from
        // `ensure_sufficient_stack`.
        if self.resolve_depth >= Self::MAX_RESOLVE_DEPTH {
            if self.safety_limit_hit.is_none() {
                self.safety_limit_hit = Some(format!(
                    "expression resolution exceeded depth limit ({})", Self::MAX_RESOLVE_DEPTH
                ));
            }
            return None;
        }
        // Cycle detection: if we're already resolving this expr, break the cycle
        if let Some(slot) = self.resolving_exprs.get_mut(expr_id.val()) {
            if *slot { return None; }
            *slot = true;
        }
        self.resolve_depth += 1;
        let waits = self.placeholder_waits;
        let result = ensure_sufficient_stack(|| self.resolve_expr_inner(expr_id)).map(|ty| self.keep_type_args(expr_id, ty));
        self.resolve_depth -= 1;
        if let Some(slot) = self.resolving_exprs.get_mut(expr_id.val()) {
            *slot = false;
        }
        // Cache successful resolutions (None = not yet resolvable, retry next iteration).
        // SymbolRef/Literal/FunctionDef/TableConstructor are handled by the leaf fast path
        // above and never reach here. Only cache local expressions (< EXT_BASE).
        // Skip caching `Any` — it may improve as symbol types converge during
        // the fixpoint (e.g. a FieldAccess on a not-yet-resolved narrowing wrapper
        // produces `Any` initially but should refine to a concrete type later) —
        // and a value read through a scan placeholder waiting on a local.
        if let Some(ref res) = result
            && !matches!(res, ValueType::Any)
            && self.placeholder_waits == waits
            && let Some(slot) = self.resolved_expr_cache.get_mut(expr_id.val()) {
            *slot = Some(res.clone());
        }
        result
    }

    /// Pair the coarse scan's *anonymous* sub-table annotation of a field this
    /// file writes a constructor to (`ns.T = { … }`) with that local constructor
    /// table in `ctor_twins`. The scan types call and reference entries `any`;
    /// the local constructor is the precise view of the same entries, and the
    /// field-access path reads a placeholder entry from it. The receiver itself
    /// keeps the scan table, whose overlay methods, element types, and entries
    /// other files added stay visible.
    fn note_constructor_twin(
        &mut self,
        ann: &ValueType,
        has_author_text: bool,
        exprs: impl Iterator<Item = ExprId>,
    ) {
        let ValueType::Table(Some(ext_idx)) = ann else { return };
        if has_author_text || !ext_idx.is_external() || self.table(*ext_idx).class_name.is_some()
            || self.ctor_twins.contains_key(ext_idx)
        {
            return;
        }
        let local = exprs
            .filter(|e| !e.is_external())
            .find_map(|e| match self.resolve_expr(e) {
                Some(ValueType::Table(Some(li))) if !li.is_external() && self.table(li).class_name.is_none() => Some(li),
                _ => None,
            });
        if let Some(local) = local {
            self.ctor_twins.insert(*ext_idx, local);
        }
    }

    /// True while `expr_id` is on the resolution stack, i.e. reading it again
    /// would close the cycle a self-referential write (`t.f = t.f or X()`)
    /// creates.
    fn expr_in_progress(&self, expr_id: ExprId) -> bool {
        self.resolving_exprs.get(expr_id.val()).copied().unwrap_or(false)
    }

    /// A read of the scan's `any` whose write `expr_id` reads a local version the
    /// fixpoint hasn't typed yet (`local c = CreateFrame(...)` declared after a
    /// function reading the field) waits on it (`placeholder_waits`): the local
    /// may be typed on a later round.
    fn wait_on_local_write(&mut self, expr_id: ExprId) {
        if let Expr::SymbolRef(sym, ver) = *self.expr(expr_id)
            && !sym.is_external()
        {
            let version = &self.sym(sym).versions[ver];
            if version.type_source.is_some() && version.resolved_type.is_none() {
                self.placeholder_waits += 1;
            }
        }
    }

    /// True when `vt` is a zero-arg, return-less `function() end` literal — the
    /// no-op placeholder a field/local is commonly seeded with before a real
    /// callback is assigned. A function carrying parameters or a return value is
    /// a meaningful signature and is *not* a placeholder (e.g. an `a or b`
    /// fallback to a real 2-arg API function keeps its signature).
    fn is_noop_placeholder_function(&self, vt: &ValueType) -> bool {
        let ValueType::Function(Some(idx)) = vt else { return false };
        let f = self.func(*idx);
        f.args.is_empty()
            && !f.is_vararg
            && f.rets.is_empty()
            && f.return_annotations.is_empty()
            && f.overloads.is_empty()
            && !f.returns_self
            && !f.returns_built
            && !f.has_vararg_return
    }

    /// Decay any no-op `function() end` placeholder in `types` to an
    /// unconstrained `function`.
    ///
    /// Called when a field/local has multiple assignments and at least one
    /// couldn't be resolved (a wider callback, an undefined global's result, an
    /// unannotated parameter, ...). The common pattern seeds the slot with a
    /// zero-arg placeholder and later reassigns a real callback whose type the
    /// coarse/per-file analysis can't recover. The placeholder's `fun()` arity
    /// must not become the slot's callable type, or a later call with arguments
    /// is false-flagged `redundant-parameter`. Since the unknown sibling could
    /// take any number of arguments, the safe merge drops the placeholder
    /// signature and keeps a bare `function`. No-op when `types` carries no
    /// placeholder (a concrete signature with params/returns is preserved).
    fn decay_placeholder_functions(&self, types: &mut Vec<ValueType>) {
        if !types.iter().any(|t| self.is_noop_placeholder_function(t)) {
            return;
        }
        types.retain(|t| !self.is_noop_placeholder_function(t));
        if !types.contains(&ValueType::Function(None)) {
            types.push(ValueType::Function(None));
        }
    }

    /// The type of the value `expr_id`, found to be `ty`, with the type args it comes
    /// with (an element of `Query<Row>[]`) kept beside it (`Ir::split_instance`).
    fn keep_type_args(&mut self, expr_id: ExprId, ty: ValueType) -> ValueType {
        let (ty, args) = self.ir.split_instance(ty);
        if !args.is_empty() {
            self.call_type_args.insert(expr_id, args);
            self.element_type_args.insert(expr_id);
        } else if self.element_type_args.remove(&expr_id) {
            self.call_type_args.remove(&expr_id);
        }
        ty
    }

    fn resolve_expr_inner(&mut self, expr_id: ExprId) -> Option<ValueType> {
        // Fast path: leaf variants that don't need &mut self (avoids cloning heap data)
        match self.expr(expr_id) {
            Expr::Literal(vt) => return Some(vt.clone()),
            Expr::SymbolRef(sym_idx, ver_idx) => {
                return self.sym(*sym_idx).versions[*ver_idx].resolved_type.clone();
            }
            Expr::FunctionDef(func_idx) => return Some(ValueType::Function(Some(*func_idx))),
            Expr::TableConstructor(table_idx) => return Some(ValueType::Table(Some(*table_idx))),
            Expr::StripNil(inner) => {
                let inner = *inner;
                return apply_strip(self.resolve_expr(inner), ValueType::strip_nil);
            }
            Expr::AssignNarrow { inner, rhs } => {
                let inner = *inner;
                let rhs = *rhs;
                // Conditional nil-strip: only strip when the assigned RHS resolves
                // to a non-nil type. If RHS resolves to None or includes nil, leave
                // the inner type unchanged (the field could legitimately be nil).
                let inner_ty = self.resolve_expr(inner);
                return if self.assigned_non_nil(rhs) {
                    apply_strip(inner_ty, ValueType::strip_nil)
                        .map(|ty| super::declared_over_written(ty, || self.resolve_expr(rhs)))
                } else {
                    inner_ty
                };
            }
            Expr::StripFalsy(inner) => {
                let inner = *inner;
                return apply_strip(self.resolve_expr(inner), ValueType::strip_falsy);
            }
            Expr::StripTruthy(inner) => {
                let inner = *inner;
                return apply_strip(self.resolve_expr(inner), ValueType::strip_truthy);
            }
            Expr::OverloadNarrow { inner, func_expr, ret_index, narrowed } => {
                let inner = *inner;
                let func_expr = *func_expr;
                let ret_index = *ret_index;
                let narrowed = narrowed.clone();
                return self.resolve_overload_narrow(expr_id, inner, func_expr, ret_index, &narrowed);
            }
            Expr::CastAdd(inner, cast_type) => {
                let inner = *inner;
                let cast_type = cast_type.clone();
                return self.resolve_expr(inner).map(|vt| ValueType::union(vt, cast_type));
            }
            Expr::CastRemove(inner, cast_type) => {
                let inner = *inner;
                let cast_type = cast_type.clone();
                return self.resolve_expr(inner).and_then(|vt| vt.strip_type_narrowed(&cast_type, &|idx| self.table(idx).enum_kind));
            }
            Expr::TypeFilter(inner, guard_type) => {
                let inner = *inner;
                let guard_type = guard_type.clone();
                let Some(resolved) = self.resolve_expr(inner) else {
                    // Nothing types the variable yet: a class guard on it is all that's
                    // known, until something does.
                    if !self.ir.is_class_guard_filter(expr_id) { return None; }
                    if !self.elements_settled { self.placeholder_waits += 1; }
                    return Some(guard_type);
                };
                return Some(self.ir.filter_type(&resolved, &guard_type));
            }
            Expr::BranchMerge(exprs) => {
                let exprs = exprs.clone();
                let mut types: Vec<ValueType> = Vec::new();
                let mut has_any = false;
                let mut has_none = false;
                for eid in exprs {
                    match self.resolve_expr(eid) {
                        // Skip Any — it typically comes from an unresolved
                        // forward-referenced call and would subsume all other
                        // branch contributions, collapsing the union to Any.
                        // BranchMerge is volatile, so once the forward ref
                        // resolves to a concrete type, re-evaluation produces
                        // the correct union.
                        Some(ValueType::Any) => { has_any = true; }
                        Some(vt) => { types.push(vt); }
                        // None means either (a) the expression hasn't resolved
                        // yet in the fixpoint loop (forward reference that
                        // will resolve on a later iteration) or (b) it is
                        // permanently unresolvable (e.g. call to an undefined
                        // function). We can't distinguish the two here, but
                        // BranchMerge is volatile: if case (a) resolves
                        // later, re-evaluation replaces any transient result.
                        // Tracked separately from has_any so that permanently
                        // unresolvable branches don't get the same treatment
                        // as forward-ref Any.
                        // A narrowing that stripped every member (the implicit
                        // else of `if type(x) == "number"` on a `number`) is a
                        // path that can't happen, not an unknown value: skip it.
                        None if self.narrowing_emptied(eid) => {}
                        None => { has_none = true; }
                    }
                }
                return if types.is_empty() {
                    // All branches are Any or unresolved — return Any if at
                    // least one branch produced Any (so the merge doesn't
                    // block the fixpoint), otherwise None. An upvalue entry
                    // merges writes from all over the file, which often resolve
                    // later: it waits for them, as an `any` would stick to its
                    // readers.
                    let waits = self.ir.upvalue_merges.contains(&expr_id);
                    if has_any || (has_none && !waits) { Some(ValueType::Any) } else { None }
                } else if (has_none || (has_any && self.any_branches_settled)) && types.iter().all(|t| matches!(t, ValueType::Nil)) {
                    // All resolved branches contribute only Nil (typically
                    // the implicit-else path from `local x = nil; if cond
                    // then x = f() end`). The None branch represents a real
                    // assignment whose type couldn't be determined — returning
                    // just Nil would be a false narrowing (triggering
                    // false-positive redundant-condition on `if x then`).
                    // An Any branch only counts once the fixpoint has settled
                    // (`finalize_any_branch_merges`).
                    // Note: this is narrow — a `local x = false` init would
                    // contribute Boolean (not Nil) and wouldn't hit this
                    // guard. That case doesn't cause a false positive though,
                    // since Boolean is not always-truthy or always-falsy.
                    Some(ValueType::Any)
                } else {
                    // A branch couldn't be resolved (e.g. assigned an undefined
                    // global's result) while another branch is a `function() end`
                    // placeholder. Decay the placeholder so its arity doesn't mask
                    // the unknown branch, which could be a callback of any arity.
                    if has_none {
                        self.decay_placeholder_functions(&mut types);
                    }
                    self.merge_builders(&mut types);
                    Some(self.ir.dedupe_union_tables(ValueType::make_union(types)))
                };
            }
            Expr::BinaryOp { op, lhs, rhs } => {
                let op = *op;
                let lhs = *lhs;
                let rhs = *rhs;
                let lhs_type = self.resolve_expr(lhs);
                let rhs_type = self.resolve_expr(rhs);
                // Lateinit fields (`T!`) are typed non-nil but can be nil at
                // runtime before initialization.  When used as the LHS of
                // `and`/`or` (e.g. `field and true or false`), inject nil so
                // the result type reflects possible nil truthiness.
                // The `is_guaranteed_truthy` guard is a no-op for `boolean!`
                // (which already handles both branches correctly) and avoids
                // unnecessary work when the LHS already includes nil/false.
                let lhs_type = if matches!(op, Operator::And | Operator::Or)
                    && lhs_type.as_ref().is_some_and(|t| t.is_guaranteed_truthy())
                    && self.is_lateinit_field_expr(lhs)
                {
                    lhs_type.map(|t| ValueType::union(t, ValueType::Nil))
                } else if op == Operator::Or
                    && lhs_type.as_ref().is_some_and(|t| t.is_guaranteed_truthy())
                    && self.guards_missing_element(lhs)
                {
                    lhs_type.map(|t| ValueType::union(t, ValueType::Nil))
                } else {
                    lhs_type
                };
                return match (lhs_type, rhs_type) {
                    (Some(mut l), Some(mut r)) => {
                        if op == Operator::Or {
                            self.merge_or_builders(&mut l, &mut r);
                        }
                        self.resolve_binary_op(op, l, r)
                    }
                    // When RHS is guaranteed falsy, returning it alone ignores
                    // the unknown LHS and causes false-positive redundant-and
                    // downstream (e.g. `local info = ctx.f and ctx.f() or nil`).
                    (None, Some(r)) if op == Operator::Or && !r.is_guaranteed_falsy() => {
                        // `unknownX or function() end`: the unresolved LHS could be
                        // a callback of any arity, so a no-op placeholder fallback
                        // must not lock the result's callable type — decay it to
                        // bare `function` so a later call with arguments isn't
                        // false-flagged `redundant-parameter`. A meaningful function
                        // fallback (params/returns, e.g. `f or RealApiFn`) keeps its
                        // signature.
                        Some(if self.is_noop_placeholder_function(&r) {
                            ValueType::Function(None)
                        } else {
                            r
                        })
                    }
                    (Some(ref l), None) if op == Operator::Or && l.is_guaranteed_truthy() => Some(l.clone()),
                    (Some(ref t), None) | (None, Some(ref t))
                        if op.is_arithmetic() && t.decays_to_number() => Some(ValueType::Number),
                    (Some(ref t), None) | (None, Some(ref t))
                        if op == Operator::Concatenate && t.concat_yields_string() => Some(ValueType::String(None)),
                    _ if op.is_comparison() => Some(ValueType::Boolean(None)),
                    _ => None,
                };
            }
            Expr::UnaryOp { op, operand } => {
                let op = *op;
                let operand = *operand;
                let operand_type = self.resolve_expr(operand);
                return match operand_type {
                    // Unresolved operand: `not` still produces boolean (Lua semantics)
                    None if op == Operator::Not => Some(ValueType::Boolean(None)),
                    None => None,
                    Some(ref ot) => {
                        // Operate on the underlying type; secrecy is re-applied below.
                        let stripped;
                        let plain_ot = if ot.has_secret() { stripped = ot.strip_secret(); &stripped } else { ot };
                        let plain = match op {
                            Operator::Not => Some(ValueType::Boolean(None)),
                            Operator::Subtract => {
                                if plain_ot.strip_opaque().decays_to_number() {
                                    Some(ValueType::Number)
                                } else {
                                    self.resolve_unary_metamethod(op, plain_ot)
                                }
                            }
                            Operator::ArrayLength => {
                                match plain_ot {
                                    ValueType::Table(Some(_)) => {
                                        self.resolve_unary_metamethod(op, plain_ot)
                                            .or(Some(ValueType::Number))
                                    }
                                    _ => Some(ValueType::Number),
                                }
                            }
                            _ => None,
                        };
                        apply_unary_secrecy(op, ot, plain)
                    }
                };
            }
            Expr::Grouped(inner) => {
                let inner = *inner;
                return self.resolve_expr(inner);
            }
            Expr::Unknown => return None,
            _ => {}
        }
        // Remaining variants need &mut self — clone to release the borrow
        let expr = self.expr(expr_id).clone();
        match &expr {
            Expr::FunctionCall { func, args, arg_ranges, ret_index, discarded: _, is_method_call, .. } => {
                let ty = self.resolve_function_call(expr_id, func, args, arg_ranges, ret_index, super::resolve_call::CallSiteInfo {
                    is_method_call: *is_method_call,
                })?;
                let ty = match self.ir.call_objects.get(&expr_id) {
                    Some(&object) => self.ir.call_object_type(object, &ty),
                    None => ty,
                };
                // The global the call creates by name is its object: what files
                // write on that global is on it.
                Some(match self.ir.created_global_instances.get(&expr_id) {
                    Some(&instance) => super::deferred::with_instance_table(ty, instance),
                    None => ty,
                })
            }

            Expr::FieldAccess { table, field, field_range } => {
                let result = self.resolve_field_access(expr_id, *table, field)?;
                self.note_field_type_args(expr_id, *table, field, &result);
                // A guard clearing the struct's predicates unwraps the field (`secret_context.rs`).
                let cleared = match field_range {
                    Some((start, _)) if result.has_secret() && !self.ir.secret_context_regions.is_empty() => {
                        self.resolve_expr(*table).is_some_and(|receiver| self.ir.field_secrecy_cleared(&receiver, *table, *start))
                    }
                    _ => false,
                };
                let result = if cleared { result.strip_secret() } else { result };
                Some(match self.ir.assigned_method_callees.get(&expr_id) {
                    Some(&rhs) => super::declared_over_written(result, || self.resolve_expr(rhs)),
                    None => result,
                })
            }
            Expr::VarArgs(ret_index, file_level) => self.resolve_varargs(expr_id, *ret_index, *file_level),
            Expr::BracketIndex { table, key, literal_key } => self.resolve_bracket_index(*table, *key, literal_key.clone()),
            Expr::ForInVar { iterator_call, var_index, state_expr } => self.resolve_forin_var(*iterator_call, *var_index, *state_expr),

            _ => None,
        }
    }

    /// Whether `expr` is `t[k] and x`, of an element that may be missing though its type
    /// doesn't say so: `t[k] and x or y` is `y` then (`t[k] and true or false`).
    fn guards_missing_element(&mut self, expr: ExprId) -> bool {
        let Expr::BinaryOp { op: Operator::And, lhs, .. } = *self.expr(self.ir.ungrouped(expr)) else { return false };
        self.may_miss_element(lhs)
    }

    /// Whether the condition `expr` may be falsy for a missing element
    /// ([`Self::guards_missing_element`]): either side of an `and`, both of an `or`.
    fn may_miss_element(&mut self, expr: ExprId) -> bool {
        let mut element = self.ir.ungrouped(expr);
        match *self.expr(element) {
            Expr::BinaryOp { op: Operator::And, lhs, rhs } => {
                return ensure_sufficient_stack(|| self.may_miss_element(rhs))
                    || ensure_sufficient_stack(|| self.may_miss_element(lhs));
            }
            Expr::BinaryOp { op: Operator::Or, lhs, rhs } => {
                return ensure_sufficient_stack(|| self.may_miss_element(lhs))
                    && (ensure_sufficient_stack(|| self.may_miss_element(rhs))
                        || self.resolve_expr(rhs).is_some_and(|ty| !ty.is_guaranteed_truthy()));
            }
            Expr::SymbolRef(sym, ver) => {
                let Some(source) = self.sym(sym).versions[ver].type_source else { return false };
                element = self.ir.ungrouped(source);
            }
            _ => {}
        }
        let (table, literal_key) = match self.expr(element) {
            Expr::BracketIndex { table, literal_key, .. } => (*table, literal_key.clone()),
            Expr::VarArgs(..) | Expr::FunctionCall { .. } => {
                self.resolve_expr(element);
                return self.ir.declared_vararg_reads.contains(&element);
            }
            _ => return false,
        };
        match self.resolve_expr(table).map(|ty| ty.strip_nil().into_strip_opaque()) {
            Some(ValueType::Table(Some(idx))) => {
                self.table(idx).value_type.is_some() && literal_key.is_none_or(|key| !self.ir.has_field(idx, &key))
            }
            Some(ValueType::TableShape(shape)) => {
                shape.value_type.is_some() && literal_key.is_none_or(|key| shape.field(&key).is_none())
            }
            _ => false,
        }
    }

    /// Whether the first write of a field, `primary`, only initializes it ahead of
    /// `extras`: a `nil`, or an empty table a later write replaces with a typed one
    /// (`Ir::empty_table_initializer`).
    fn initializer_primary(&mut self, primary: ExprId, extras: &[ExprId]) -> bool {
        if extras.is_empty() {
            return false;
        }
        let primary_ty = self.resolve_expr(primary);
        if matches!(primary_ty, Some(ValueType::Nil)) {
            return true;
        }
        if !self.ir.empty_table_initializer(primary, primary_ty.as_ref()) {
            return false;
        }
        extras.iter().any(|&e| self.resolve_expr(e).is_some_and(|ty| self.ir.is_typed_table_type(&ty)))
    }

    /// `Ir::slot_union_exprs`, resolving the writes in the fixpoint.
    fn slot_union_exprs(&mut self, primary: ExprId, extras: &[ExprId], nil_primary: bool) -> (Vec<ExprId>, bool) {
        let class_slot = self.ir.class_slots.contains_key(&primary);
        if !class_slot && !self.ir.is_slot_primary(primary) && !self.ir.is_container_primary(primary) {
            return self.ir.written_union_exprs(primary, extras, nil_primary);
        }
        if !class_slot {
            self.ensure_slot_others(primary, extras);
        }
        let mut writes: Vec<ExprId> = std::iter::once(primary).chain(extras.iter().copied().filter(|e| !e.is_external())).collect();
        // ... and, read off all of its class's copies, theirs (`Ir::class_peers`).
        for e in self.ir.class_peer_writes(primary) {
            if !writes.contains(&e) {
                writes.push(e);
            }
        }
        let mut types: Vec<(ExprId, Option<ValueType>)> = writes.into_iter().map(|e| (e, self.resolve_expr(e))).collect();
        // Whether a map this file writes over the scan's map has differing entries,
        // decided from the entries themselves: its element type, which
        // `Ir::writes_mixed_map` reads, is set by a later pass of the fixpoint.
        if self.ir.own_map_slots.contains_key(&primary) && !self.ir.own_map_kept.contains(&primary) {
            let maps: Vec<TableIndex> = types.iter()
                .filter_map(|&(e, _)| self.ir.find_table_index(e))
                .filter(|idx| !idx.is_external() && self.ir.table(*idx).constructor_bracket_count > 0)
                .collect();
            if maps.into_iter().any(|idx| self.field_map_entries_agree(idx) == Some(false)) {
                self.ir.own_map_kept.insert(primary);
            }
        }
        // The file's own writes: past the workspace's value, but a class field
        // copy's own first write.
        let own = if primary.is_external() { 1 } else { 0 };
        // A write reading a local the fixpoint hasn't typed yet decides once it is.
        for &(e, ref ty) in &types[own..] {
            if ty.is_none() {
                self.wait_on_local_write(e);
            }
        }
        // The operands of an `or` chain written there, which `Ir::typed_operands`
        // takes a write's typed parts from.
        let mut operands = Vec::new();
        for &(e, _) in &types[own..] {
            self.ir.or_operands(e, &mut operands);
        }
        for e in operands {
            if !types.iter().any(|(id, _)| *id == e) {
                let ty = self.resolve_expr(e);
                types.push((e, ty));
            }
        }
        self.ir.slot_union_exprs(primary, extras, nil_primary, |e| types.iter().find(|(id, _)| *id == e).and_then(|(_, ty)| ty.clone()))
    }

    /// Record what the other files writing the slot field `primary` write there
    /// (`Ir::slot_others`), when this file writes it (`extras`).
    fn ensure_slot_others(&mut self, primary: ExprId, extras: &[ExprId]) {
        if !self.ir.slot_others.contains_key(&primary) && extras.iter().any(|e| !e.is_external()) {
            let others = self.ir.slot_field_other_writes(primary).map(|ty| {
                let args = if self.ir.holds_generic_class(&ty) { self.ir.slot_field_other_type_args(primary) } else { None };
                self.push_others_write(ty, args)
            });
            self.ir.slot_others.insert(primary, others);
        }
    }

    /// The write standing for what other files write a field: a value of the type `ty`,
    /// with the type args of its class where they're known.
    fn push_others_write(&mut self, ty: ValueType, type_args: Option<Vec<ValueType>>) -> ExprId {
        let write = self.ir.push_expr(Expr::Literal(ty));
        if let Some(args) = type_args {
            self.call_type_args.insert(write, args);
        }
        write
    }

    /// Have this file's copies of the workspace `@class` fields it writes that other
    /// files write too read its own writes and the others' (`deferred::
    /// resolve_deferred_class_field_others`), as readers read them all: a slot of
    /// the file, whose primary write is the workspace's value (`Ir::is_slot_primary`)
    /// and the others' writes in `Ir::slot_others`. Before the fixpoint, as
    /// `fill_slot_others`.
    fn fill_class_others(&mut self) {
        if self.ir.ext.deferred_class_field_paths.is_empty() {
            return;
        }
        let Some(path) = self.ir.file_path.clone() else { return };
        let ext = std::sync::Arc::clone(&self.ir.ext);
        // The file's copies of class fields, by their table: its declarations of
        // workspace classes, the mixins it defines, its views of the workspace's.
        let mut copies: Vec<(TableIndex, String, String)> = Vec::new();
        for (idx, table) in self.ir.local_tables() {
            let class = table.class_name.clone()
                .or_else(|| self.ir.class_tables.get(&idx).and_then(|&c| ext.table(c).class_name.clone()));
            let Some(class) = class else { continue };
            for (name, fi) in &table.fields {
                if fi.written_in_file() {
                    copies.push((idx, class.clone(), name.clone()));
                }
            }
        }
        for (&idx, fields) in &self.ir.overlay_fields {
            let Some(class) = ext.try_table(idx).and_then(|t| t.class_name.clone()) else { continue };
            for (name, fi) in fields {
                if fi.written_in_file() {
                    copies.push((idx, class.clone(), name.clone()));
                }
            }
        }
        copies.sort();
        for (idx, class, field) in copies {
            // The addon namespace's fields are slots (`fill_slot_others`).
            if ext.addon_ns_class_own_fields.contains_key(&class) {
                continue;
            }
            let Some(&class_idx) = ext.classes.get(&class) else { continue };
            let Some(scanned) = ext.table(class_idx).fields.get(&field) else { continue };
            if !crate::analysis::deferred::class_field_scan_typed(scanned, &ext, &class, &field) {
                continue;
            }
            // Written through a value of the class by a file that isn't one of its files.
            if idx.is_external() && !ext.deferred_class_field_paths.get(&class).is_some_and(|ps| ps.contains(&path)) {
                let primary = self.ir.get_overlay_field_mut(idx, &field).map(|fi| fi.expr);
                if let Some(primary) = primary {
                    self.read_workspace_class_field(idx, &field, primary);
                }
                continue;
            }
            // A class whose only Lua file this is, whose field it writes on more than one
            // of its copies (a class declared more than once, each `---@class` a table of
            // its own, and the class itself its methods' `self` is): each copy reads the
            // writes on all of them (`Ir::class_peers`), as its harvest gives it.
            if self.ir.class_copy_writes(class_idx, &field).len() > 1
                && crate::analysis::deferred::single_lua_file(&ext, &class) == Some(path.as_path())
                && let Some(fi) = (if idx.is_external() { self.ir.get_overlay_field_mut(idx, &field) } else { self.ir.tables[idx.val()].fields.get_mut(&field) })
                    .filter(|fi| fi.annotation_text.is_none())
            {
                let key = fi.expr;
                fi.annotation = None;
                fi.annotation_type_raw = None;
                self.ir.class_peers.insert(key, (class_idx, field.clone()));
                self.ir.class_slots.insert(key, None);
                continue;
            }
            let Some(others) = crate::analysis::deferred::resolve_deferred_class_field_others(&ext, &class, &field, &path) else {
                // A field only this file writes reads with the fields any of the class's
                // files writes onto its value carried, as other files read it — never a
                // declared field for that (`Ir::carried_fields`).
                if let Some(ty) = crate::analysis::deferred::resolve_deferred_class_field_carried(&ext, &class, &field, &path) {
                    let fi = if idx.is_external() { self.ir.get_overlay_field_mut(idx, &field) } else { self.ir.tables[idx.val()].fields.get_mut(&field) };
                    if let Some(fi) = fi.filter(|fi| fi.annotation_text.is_none()) {
                        fi.annotation = Some(ty);
                        self.ir.carried_fields.insert((idx, field.clone()));
                        self.ir.deferred_dep_files.extend(ext.deferred_class_field_paths.get(&class).into_iter().flatten().cloned());
                    }
                } else if !crate::analysis::deferred::harvesting()
                    && self.ir.writes_spread_over_copies(class_idx, &field)
                    && let Some(fi) = (if idx.is_external() { self.ir.get_overlay_field_mut(idx, &field) } else { self.ir.tables[idx.val()].fields.get_mut(&field) })
                        .filter(|fi| fi.annotation_text.is_none())
                {
                    // A field only this file writes, on more than one of its copies of
                    // the class (a constructor's entry and a method's `self` write),
                    // reads the writes on all of them, as the harvest reads them
                    // together: a constructor's `nil` entry among them.
                    let key = fi.expr;
                    fi.annotation = None;
                    fi.annotation_type_raw = None;
                    self.ir.class_peers.insert(key, (class_idx, field.clone()));
                    self.ir.class_peers_with_nil.insert(key);
                    self.ir.class_slots.insert(key, None);
                } else if let Some(table) = crate::analysis::deferred::table_past_own_writes(&ext, &class, &field, &path) {
                    // The map of untyped elements the scan gave a field only this file
                    // writes, which the harvest takes the file's writes over: the file
                    // reads its writes, as other files read them — or the map, where
                    // the harvest keeps it (`Ir::own_map_slots`).
                    let scanned = ValueType::Table(Some(table));
                    let fi = if idx.is_external() { self.ir.get_overlay_field_mut(idx, &field) } else { self.ir.tables[idx.val()].fields.get_mut(&field) };
                    if let Some(fi) = fi.filter(|fi| fi.annotation_text.is_none() && fi.annotation.as_ref() == Some(&scanned)) {
                        fi.annotation = None;
                        fi.annotation_type_raw = None;
                        let key = fi.expr;
                        self.ir.class_slots.insert(key, None);
                        let scanned = self.ir.push_expr(Expr::Literal(scanned));
                        self.ir.own_map_slots.insert(key, scanned);
                    }
                }
                continue;
            };
            self.ir.deferred_dep_files.extend(ext.deferred_class_field_paths.get(&class).into_iter().flatten().cloned());
            let fi = if idx.is_external() {
                self.ir.get_overlay_field_mut(idx, &field)
            } else {
                self.ir.tables[idx.val()].fields.get_mut(&field)
            };
            // An inline `---@type` on one of the file's writes types it here.
            let Some(fi) = fi.filter(|fi| fi.annotation_text.is_none()) else { continue };
            fi.annotation = None;
            fi.annotation_type_raw = None;
            let key = fi.expr;
            let others = others.map(|ty| {
                let args = if self.ir.holds_generic_class(&ty) {
                    crate::analysis::deferred::resolve_deferred_class_field_other_type_args(&ext, &class, &field, &path)
                } else {
                    None
                };
                self.push_others_write(ty, args)
            });
            self.ir.class_slots.insert(key, others);
            // Written on more than one of the file's copies of the class, each reads the
            // writes on all of them, as the harvest takes the file's writes.
            if self.ir.class_copy_writes(class_idx, &field).len() > 1 {
                self.ir.class_peers.insert(key, (class_idx, field.clone()));
            }
        }
    }

    /// Have this file's copy of the workspace `@class` field `table.field` (the class's
    /// own table), which it writes though it isn't one of the class's files — through
    /// a value of the class the workspace scan can't see the class of, `primary` its
    /// first write — read the type the class harvest gives the field, as the files
    /// reading it do: none of them sees those writes. A write of another type
    /// mismatches it (`field-type-mismatch`).
    fn read_workspace_class_field(&mut self, table: TableIndex, field: &str, primary: ExprId) {
        let ext = std::sync::Arc::clone(&self.ir.ext);
        if crate::analysis::deferred::harvesting() || self.ir.class_slots.contains_key(&primary) {
            return;
        }
        let Some(class) = ext.try_table(table).and_then(|t| t.class_name.clone()) else { return };
        let Some(paths) = ext.deferred_class_field_paths.get(&class) else { return };
        if self.ir.file_path.as_ref().is_none_or(|p| paths.contains(p)) || ext.addon_ns_class_own_fields.contains_key(&class) {
            return;
        }
        let Some(scanned) = ext.table(table).fields.get(field) else { return };
        if !crate::analysis::deferred::class_field_scan_typed(scanned, &ext, &class, field) {
            return;
        }
        let Some(workspace) = crate::analysis::deferred::resolve_deferred_class_field_type(&ext, &class, field) else { return };
        self.ir.deferred_dep_files.extend(paths.iter().cloned());
        let Some(fi) = self.ir.get_overlay_field_mut(table, field).filter(|fi| fi.annotation_text.is_none() && fi.expr == primary) else { return };
        fi.annotation = Some(workspace);
        fi.annotation_type_raw = None;
        // The type of the class's writes, no author's: clearing the field is no
        // mismatch (`field-type-mismatch`).
        fi.from_scan = true;
    }

    /// [`Self::ensure_slot_others`] for every slot field this file writes, before the
    /// fixpoint: what it shows there doesn't depend on whether it also reads it.
    fn fill_slot_others(&mut self) {
        if self.ir.ext.deferred_slot_fields.is_empty() {
            return;
        }
        let written: Vec<(ExprId, Vec<ExprId>)> = self.ir.local_tables().map(|(_, t)| &t.fields)
            .chain(self.ir.overlay_fields.values())
            .flat_map(|fields| fields.values())
            .filter(|fi| self.ir.is_slot_primary(fi.expr))
            .map(|fi| (fi.expr, fi.extra_exprs.clone()))
            .collect();
        for (primary, extras) in written {
            self.ensure_slot_others(primary, &extras);
        }
        self.read_cleared_slots();
        // One this file types by its own writes (`Ir::scan_field_takeovers`) but only
        // builds empty (`ns.timers = ns.timers or {}`) holds what the files filling it
        // put there.
        let taken: Vec<(ExprId, TableIndex, String)> = self.ir.scan_field_takeovers.iter()
            .filter(|&(primary, (table, _))| !table.is_external() && self.ir.is_slot_primary(*primary))
            .map(|(&primary, (table, name))| (primary, *table, name.clone()))
            .collect();
        if taken.is_empty() {
            return;
        }
        let filled = self.filled_fields();
        for (primary, table, name) in taken {
            if filled.contains(&(table, name.clone())) {
                continue;
            }
            let Some(fi) = self.ir.tables[table.val()].fields.get(&name) else { continue };
            let writes: Vec<ExprId> = std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()).collect();
            let empty = writes.iter().all(|&write| {
                let tables = self.ir.element_write_tables(write);
                matches!(self.ir.expr(write), Expr::Literal(ValueType::Nil))
                    || (!tables.is_empty() && tables.iter().all(|&idx| self.ir.table(idx).is_shapeless() && self.ir.table(idx).array_fields.is_empty()))
            });
            if !empty {
                continue;
            }
            let Some(others) = self.ir.slot_field_other_writes(primary).filter(super::deferred::holds_elements) else { continue };
            let others = self.ir.push_expr(Expr::Literal(others));
            if let Some(fi) = self.ir.tables[table.val()].fields.get_mut(&name) {
                fi.expr = others;
                fi.extra_exprs.clear();
            }
        }
    }

    /// Have the slot fields this file only clears (`ns.cache = nil`) read what the files
    /// filling them put there, over the scan's bare table.
    fn read_cleared_slots(&mut self) {
        let is_nil = |ir: &super::Ir, e: ExprId| matches!(ir.expr(e), Expr::Literal(ValueType::Nil));
        let cleared = |ir: &super::Ir, fi: &FieldInfo| fi.annotation_text.is_none()
            && !fi.extra_exprs.is_empty()
            && fi.extra_exprs.iter().all(|&e| is_nil(ir, e))
            && fi.annotation.as_ref().is_some_and(|ty| ir.is_shapeless_scan_table(ty))
            && ir.slot_others.get(&fi.expr).copied().flatten()
                .is_some_and(|others| matches!(ir.expr(others), Expr::Literal(ty) if super::deferred::holds_elements(ty)));
        let fields: Vec<(TableIndex, String)> = self.ir.local_tables().map(|(idx, t)| (idx, &t.fields))
            .chain(self.ir.overlay_fields.iter().map(|(&idx, fields)| (idx, fields)))
            .flat_map(|(idx, fields)| fields.iter().map(move |(name, fi)| (idx, name, fi)))
            .filter(|(_, _, fi)| cleared(&self.ir, fi))
            .map(|(idx, name, _)| (idx, name.clone()))
            .collect();
        for (table, name) in fields {
            let fi = if table.is_external() {
                self.ir.get_overlay_field_mut(table, &name)
            } else {
                self.ir.tables[table.val()].fields.get_mut(&name)
            };
            if let Some(fi) = fi {
                fi.annotation = None;
                fi.annotation_type_raw = None;
            }
        }
    }

    /// A parent-class field type that must not override the child's own
    /// placeholder in the `resolve_field_access` parent-class fallback: `any`, a
    /// bare `table` placeholder, bare `nil`, or the empty `never` union that
    /// `strip_nil` yields from a nil-only parent field. Letting any of these
    /// through would replace the child's `Table(None)` (`table`) with a
    /// less-useful — or, for the empty union, degenerate — type.
    fn is_non_improving_parent_field(vt: &ValueType) -> bool {
        match vt {
            ValueType::Any | ValueType::Table(None) | ValueType::Nil => true,
            ValueType::Union(members) => members.is_empty(),
            _ => false,
        }
    }

    /// The tables a field read through a receiver of type `table_type` (opaque
    /// aliases unwrapped) looks the field up in: the tables it is or holds, a
    /// primitive's library table (`string`).
    fn field_receiver_tables(&self, table_type: &ValueType) -> Vec<TableIndex> {
        match table_type {
            ValueType::Table(Some(idx)) => vec![*idx],
            ValueType::Intersection(types) => types.iter().filter_map(|t| match t {
                ValueType::Table(Some(idx)) => Some(*idx),
                _ => None,
            }).collect(),
            ValueType::Union(types) => {
                let mut indices = Vec::new();
                for t in types {
                    match t {
                        ValueType::Table(Some(idx)) => indices.push(*idx),
                        ValueType::Intersection(itypes) => {
                            for it in itypes {
                                if let ValueType::Table(Some(idx)) = it {
                                    indices.push(*idx);
                                }
                            }
                        }
                        other => {
                            if let Some(lib_idx) = self.ir.library_table_for_type(other) {
                                indices.push(lib_idx);
                            }
                        }
                    }
                }
                indices
            }
            vt => self.ir.library_table_for_type(vt).into_iter().collect(),
        }
    }

    /// The types of the fields of the record `table_idx`, each as a read of it
    /// gives it (`fetch_cross_file_field`): what iterating the record yields
    /// (`pairs(ns.Options)`), a field another file's write types included.
    pub(super) fn record_field_types(&mut self, table_idx: TableIndex) -> Vec<ValueType> {
        let names: Vec<String> = self.ir.table(table_idx).fields.keys().cloned().collect();
        let mut types = Vec::new();
        for name in names {
            let Some(fetched) = self.fetch_cross_file_field(table_idx, &name) else { continue };
            if let Some(ty) = self.field_value_type(fetched.primary, fetched.annotation) {
                types.push(ty);
            }
        }
        types
    }

    /// The field `field` of table `idx`, fetched once with what the field-access
    /// branches need so the borrow ends immediately. A field whose type other files
    /// give — a workspace class field the scan typed, one written a call or `{}`, a
    /// slot — is consulted once per analysis by its harvest (`Ir::ensure_*_overlay`),
    /// which warms the per-file overlay, and is fetched again only when that changed
    /// it; any other field is used as fetched.
    fn fetch_cross_file_field(&mut self, idx: TableIndex, field: &str) -> Option<FetchedField> {
        // A field this file's exported table lacks is the export's (`Ir::get_field`),
        // as is one a table standing for a workspace class lacks the class's.
        if let Some(&copy) = self.ir.exported_tables.get(&idx)
            && !self.ir.table(idx).fields.contains_key(field)
        {
            ensure_sufficient_stack(|| self.fetch_cross_file_field(copy, field));
        }
        if let Some(class) = self.ir.class_table_field(idx, field) {
            ensure_sufficient_stack(|| self.fetch_cross_file_field(class, field));
        }
        let fetch = |ir: &super::Ir| ir.get_field(idx, field).map(|fi| FetchedField::of(fi, &ir.ext));
        let mut fetched = fetch(&self.ir);
        // A workspace class field the scan typed reads as the harvest of its writes
        // (`Ir::ensure_field_overlay`).
        if fetched.as_ref().is_some_and(|f| f.placeholder || f.scan_inferred || (f.annotation.is_some() && !f.has_author_text && self.ir.is_inferred_ctor_entry(idx, field)))
            && self.ir.ensure_field_overlay(idx, field)
        {
            fetched = fetch(&self.ir);
        }
        if fetched.is_none() && self.ir.ensure_built_field_overlay(idx, field) {
            fetched = fetch(&self.ir);
        }
        // A slot is what every write gives it; a call field's harvest of its calls
        // types one the slot's doesn't, and stands for the slot in a harvest
        // analysis, which reads no more of the slot's writers.
        if !crate::analysis::deferred::harvesting()
            && fetched.as_ref().is_some_and(|f| f.deferred_slot && f.deferred_call)
            && self.ir.ensure_slot_overlay(idx, field)
        {
            fetched = fetch(&self.ir);
        }
        if fetched.as_ref().is_some_and(|f| f.deferred_call) && self.ir.ensure_call_field_overlay(idx, field) {
            fetched = fetch(&self.ir);
        }
        if fetched.as_ref().is_some_and(|f| f.deferred_table) && self.ir.ensure_table_field_overlay(idx, field) {
            fetched = fetch(&self.ir);
        }
        if fetched.as_ref().is_some_and(|f| f.deferred_slot) && self.ir.ensure_slot_overlay(idx, field) {
            fetched = fetch(&self.ir);
        }
        fetched
    }

    /// Resolve `Expr::FieldAccess`: dot/colon field lookup over a table type (with union/intersection/shape/parent-class handling).
    fn resolve_field_access(&mut self, expr_id: ExprId, table: ExprId, field: &str) -> Option<ValueType> {
        let table_type = self.resolve_expr(table)?;
        let ty = self.resolve_field_of(table_type.clone(), field)?;
        let Some(bound) = self.bind_field_class_params(table, &table_type, field, &ty) else {
            // What an earlier pass bound no longer holds.
            if !self.ir.bound_field_reads.is_empty() {
                self.ir.bound_field_reads.remove(&expr_id);
            }
            return Some(ty);
        };
        self.ir.bound_field_reads.insert(expr_id, bound.clone());
        Some(bound)
    }

    /// Work out, for the query side (`get_type_args_for_expr`), the type args a
    /// read of a field its annotation declares a generic class carries, which
    /// its type (`Box`) doesn't: `get_expr_type_args` keeps them in
    /// `field_type_args_cache`, or in `Ir::bound_field_type_args` when the read's
    /// receiver binds them (`---@field inner Box<T>` read through `Outer<number>`).
    /// The args a field's writes give it, which refine during the fixpoint, the
    /// query side reads itself.
    fn note_field_type_args(&mut self, expr_id: ExprId, table: ExprId, field: &str, result: &ValueType) {
        let idx = match result {
            ValueType::Table(Some(idx)) => *idx,
            ValueType::Union(members) if members.len() == 2 && members.contains(&ValueType::Nil) => {
                let Some(&ValueType::Table(Some(idx))) = members.iter().find(|m| **m != ValueType::Nil) else { return };
                idx
            }
            _ => return,
        };
        if self.table(idx).class_type_params.is_empty() {
            return;
        }
        let Some(ValueType::Table(Some(receiver))) = self.resolve_expr(table) else { return };
        // One this file writes, the query side reads the writes of itself.
        if self.get_field(receiver, field).is_none_or(|fi| fi.annotation_type_raw.is_some() || !fi.written_in_file()) {
            self.get_expr_type_args(expr_id);
        }
    }

    /// A read of a generic class's field through a receiver that binds the class's
    /// params: `box.value` with `---@type Box<boolean>` and `---@field value T`
    /// reads `boolean` (`field_class_param_subs`); `None` when nothing binds them.
    /// A field typed as a parameterized class (`Inner<T>`) keeps its class: its
    /// args are bound where they're read (`get_expr_type_args`), not by copying
    /// the class.
    fn bind_field_class_params(&mut self, receiver: ExprId, receiver_type: &ValueType, field: &str, ty: &ValueType) -> Option<ValueType> {
        if let ValueType::Table(Some(idx)) = ty
            && self.table(*idx).class_name.is_some()
        {
            return None;
        }
        // One class, `nil` aside (`Box<number>?`).
        let tables = match receiver_type {
            ValueType::OpaqueAlias(_, inner) => self.field_receiver_tables(inner),
            other => self.field_receiver_tables(other),
        };
        let &[recv_tidx] = tables.as_slice() else { return None };
        let subs = self.field_class_param_subs(receiver, recv_tidx, field);
        if subs.is_empty() || !self.ir.type_contains_type_variable_deep(ty) {
            return None;
        }
        let bound = self.substitute_generics_deep(ty, &subs);
        (bound != *ty).then_some(bound)
    }

    /// What a read of `field` through a receiver of type `table_type` resolves to
    /// (`resolve_field_access`).
    pub(super) fn resolve_field_of(&mut self, table_type: ValueType, field: &str) -> Option<ValueType> {
        // Field access on any yields any
        if matches!(table_type, ValueType::Any) { return Some(ValueType::Any); }
        // Unwrap opaque aliases — field access works on the inner type
        let table_type = table_type.into_strip_opaque();
        let receiver_is_intersection = matches!(table_type, ValueType::Intersection(_));
        let mut table_indices = match self.ir.own_instance_member(&table_type, field) {
            Some(object) => vec![object],
            None => self.field_receiver_tables(&table_type),
        };
        let instances: Vec<TableIndex> = table_indices.iter().copied().filter(|&idx| self.ir.ext.is_call_global_instance(idx)).collect();
        if !instances.is_empty() {
            // What files write on a created global is read typed before it yields.
            for idx in instances {
                self.ir.note_instance_call(idx);
                self.fetch_cross_file_field(idx, field);
            }
            // This file's writes through a frame local land after the fixpoint, on
            // its view of the call's class: until then, the read waits for them.
            let pending = self.deferred_field_assignments.iter().any(|a| a.field_name == field);
            table_indices = self.ir.without_shadowed_instances(table_indices, field, pending);
        }

        // Inline `TableShape` members (cross-file overlay carriers, e.g.
        // `Frame & { DropDown: ... }`) declare fields by value with no
        // arena index. Their types are already resolved/ext-lifted, so
        // collect them directly — they seed `field_types` below.
        let mut shape_field_types: Vec<ValueType> = Vec::new();
        table_type.collect_shape_field_types(field, &mut shape_field_types);

        if table_indices.is_empty() {
            if !shape_field_types.is_empty() {
                return Some(ValueType::make_union(shape_field_types));
            }
            return None;
        }

        // Try each table in the union for the field, collecting types
        // Prefer @type annotation when available, else use expr + extra_exprs
        let mut field_exists = !shape_field_types.is_empty();
        let mut field_types: Vec<ValueType> = shape_field_types;
        for &idx in &table_indices {
            let pre_len = field_types.len();
            let mut fetched = self.fetch_cross_file_field(idx, field);
            // An entry the scan typed as a placeholder in the anonymous sub-table of
            // a constructor this file writes reads from the local constructor.
            if fetched.as_ref().is_some_and(|f| f.placeholder)
                && let Some(&twin) = self.ctor_twins.get(&idx)
                && let Some(fi) = self.table(twin).fields.get(field)
            {
                fetched = Some(FetchedField::of(fi, &self.ir.ext));
            }
            if let Some(FetchedField {
                annotation: ann_vt, primary: field_primary, extras: field_extras, has_author_text,
                scan_inferred, ..
            }) = fetched {
                field_exists = true;
                let is_any = matches!(ann_vt, Some(ValueType::Any));
                if let Some(ref ann_vt) = ann_vt {
                    if is_any {
                        // When the annotation is Any (inherited from a parent
                        // class, or the workspace scan's), prefer concrete types
                        // from the primary expr and any extra_exprs (child-class
                        // assignments), by the rule both engines share.
                        let mut writes = super::AnyFieldWrites::for_field(scan_inferred, &field_extras);
                        for expr_id in std::iter::once(field_primary).chain(field_extras.iter().copied()) {
                            // The scan's `any`, read while resolving one of its own writes
                            // (`t.f = t.f or X()`): unknown for now, as in the unannotated
                            // branch below, so the placeholder doesn't stick.
                            if self.expr_in_progress(expr_id) {
                                writes.skip_in_progress();
                                continue;
                            }
                            let resolved = self.resolve_expr(expr_id);
                            if resolved.is_none() && scan_inferred {
                                self.wait_on_local_write(expr_id);
                            }
                            writes.add(&self.ir, expr_id, resolved);
                        }
                        for vt in writes.into_types() {
                            if !field_types.contains(&vt) {
                                field_types.push(vt);
                            }
                        }
                    } else if !field_types.contains(ann_vt) {
                        // Enrich a class annotation from the field's own local
                        // assignments via the shared `enriched_class_field` rule: in the
                        // defining file a `self.field = Lib("X"):New(...)` idiom field
                        // binds the generic (`Defaults & AceDBObject-3.0` — the typed
                        // default sections), while other files keep the base class the
                        // funcall scanner registered. This is the fixpoint (mutable-
                        // resolver) twin of the query-side `enrich_class_field_from_local`,
                        // restoring the in-file richness the pre-funcall-scanner `any`
                        // placeholder used to expose.
                        let exprs = std::iter::once(field_primary).chain(field_extras.iter().copied());
                        self.note_constructor_twin(ann_vt, has_author_text, exprs.clone());
                        let writes = super::local_class_field_writes(ann_vt, exprs, |e| self.resolve_expr(e));
                        let enriched = super::enriched_class_field(ann_vt, &writes, &self.ir);
                        field_types.push(enriched.unwrap_or_else(|| ann_vt.clone()));
                    }
                } else {
                    let primary = field_primary;
                    let extras: Vec<ExprId> = field_extras.clone();
                    let has_extras = !extras.is_empty();
                    // If there are reassignments and the initial value only
                    // initializes the field (`nil`, `{}`), skip it.
                    let nil_primary = has_extras && self.initializer_primary(primary, &extras);
                    let (all_exprs, skip_primary) = self.slot_union_exprs(primary, &extras, nil_primary);
                    let mut has_unresolvable = false;
                    let mut in_own_write = false;
                    for expr_id in all_exprs {
                        // The field's own in-progress write (`t.f = t.f or X()`)
                        // is a cycle, not an unresolvable value — skip it.
                        if self.expr_in_progress(expr_id) {
                            in_own_write = true;
                            continue;
                        }
                        // A literal this file writes a cross-file field — the
                        // workspace's, or its overlay of another file's table — is
                        // the field's base type, as other files read it (the
                        // harvest widens it): `["Keyed"] = true` reads `boolean`.
                        if let Some(vt) = self.resolve_expr(expr_id).map(|vt| if primary.is_external() || idx.is_external() { vt.widen_literals() } else { vt }) {
                            if !field_types.contains(&vt) {
                                field_types.push(vt);
                            }
                        } else {
                            has_unresolvable = true;
                        }
                    }
                    // Nothing but resets to `nil` beside a write not typed yet: a local
                    // copying the field here would keep a type the field doesn't have,
                    // so the read gives nothing until the write is typed — unless one of
                    // the field's own writes makes it, or nothing will type that write
                    // any more.
                    let only_reset = field_types[pre_len..].iter().all(|vt| matches!(vt, ValueType::Nil | ValueType::Any))
                        && (skip_primary || field_types[pre_len..].contains(&ValueType::Nil));
                    if has_unresolvable && only_reset && !in_own_write && !self.elements_settled {
                        self.reset_read_waited = true;
                        return None;
                    }
                    if has_unresolvable {
                        super::widen_unknown_beside_reset(&mut field_types, pre_len, skip_primary);
                    }
                    if has_unresolvable && has_extras && !skip_primary {
                        // The primary resolved (e.g. a `function() end`
                        // placeholder) but a reassignment couldn't. Don't let a
                        // placeholder function lock the field's callable type to
                        // arity 0 — the unknown sibling could be a callback of any
                        // arity. Decay this field's placeholder contributions
                        // (from pre_len onward) to bare `function`.
                        let mut tail: Vec<ValueType> = field_types.split_off(pre_len);
                        self.decay_placeholder_functions(&mut tail);
                        field_types.extend(tail);
                    }
                    if has_extras && primary.is_external() {
                        let tail: Vec<ValueType> = field_types.split_off(pre_len);
                        let tail = self.ir.with_own_call_object(primary, tail);
                        field_types.extend(tail);
                    }
                }
            }
            // Collapse subset-table duplicates contributed by this single
            // table index (coarse-scan vs per-file views of the same field)
            // without collapsing types from different union-receiver branches.
            if field_types.len() > pre_len + 1 {
                let new_portion: Vec<ValueType> = field_types.drain(pre_len..).collect();
                let collapsed = self.ir.collapse_subset_tables(new_portion);
                field_types.extend(collapsed);
            }
        }
        // If the field resolved to a meaningful type, return it.
        // But if all types are Table(None) placeholders (from unresolvable
        // self-referential builder chains), try parent classes first.
        let all_placeholder = !field_types.is_empty()
            && field_types.iter().all(|vt| matches!(vt, ValueType::Table(None)));
        if !field_types.is_empty() && !all_placeholder {
            // Field access on an intersection *narrows* across members: a member
            // typed generic `table` for this field must not widen a sibling
            // member's specific table shape. Drop the generic `table`
            // contributions when a specific one is present — the dual of
            // `make_union`'s `table | T → table` widening. This is what threads a
            // typed `defaults` shape through `AceDB:New`'s `Defaults &
            // AceDBObject-3.0` return into a copied section (`local p = db.profile`).
            if receiver_is_intersection {
                self.ir.narrow_intersection_field_types(&mut field_types);
            }
            // Likewise a member's class for the field gives way to a sibling's
            // subclass of it: `{frame: Button} & AceGUIWidget` (whose `frame` is a
            // `Frame & {obj: AceGUIWidget}`) reads `frame` as `Button & {obj: …}`.
            if receiver_is_intersection {
                self.ir.narrow_intersection_field_classes(&mut field_types);
            }
            return Some(ValueType::make_union(field_types));
        }
        // Field exists but type is unresolvable or only Table(None) placeholder.
        // For class tables, try parent classes for a better type. This handles
        // self-referential assignments like X.field = X.field:Method() where
        // the local field's expression can't resolve due to the cycle.
        if field_exists && table_indices.first().is_some_and(|&idx| self.table(idx).class_name.is_some()) {
            let mut parent_field_types: Vec<ValueType> = Vec::new();
            for &idx in &table_indices {
                let parents = self.table(idx).parent_classes.clone();
                for &parent_idx in &parents {
                    if let Some(fi) = self.ir.get_field(parent_idx, field) {
                        // The child *has* this field (it resolved to a placeholder
                        // above, so it's present), so an optional *parent* declaration
                        // (`field?: T`, common on schema base classes like
                        // `AceDB.Schema`) must not re-introduce nil here — that would
                        // trip a need-check-nil false positive on a field the subclass
                        // clearly populates. Take the parent's base type, sans nil.
                        // A nil-only parent field strips to the empty `never` union
                        // (`strip_nil` maps bare `nil` → `Union(vec![])`); skip it like
                        // the other non-improving placeholders so the child's own
                        // `Table(None)` (`table`) surfaces instead of a degenerate type.
                        if let Some(ref ann_vt) = fi.annotation {
                            let ann_vt = ann_vt.strip_nil();
                            if !Self::is_non_improving_parent_field(&ann_vt)
                                && !parent_field_types.contains(&ann_vt) {
                                parent_field_types.push(ann_vt);
                            }
                        } else {
                            let expr = fi.expr;
                            if let Some(vt) = self.resolve_expr(expr) {
                                let vt = vt.strip_nil();
                                if !Self::is_non_improving_parent_field(&vt)
                                    && !parent_field_types.contains(&vt) {
                                    parent_field_types.push(vt);
                                }
                            }
                        }
                    }
                }
            }
            if !parent_field_types.is_empty() {
                return Some(ValueType::make_union(parent_field_types));
            }
        }
        // Return placeholder type if we have one, otherwise None
        if !field_types.is_empty() {
            return Some(ValueType::make_union(field_types));
        }
        if field_exists {
            return None;
        }

        // _G global-environment redirect: look up field as a scope0 symbol
        for &idx in &table_indices {
            if self.ir.is_global_env(idx) {
                if let Some(si) = self.ir.global_env_symbol(field) {
                    let sym = self.sym(si);
                    if let Some(vt) = sym.versions.last().and_then(|v| v.resolved_type.clone()) {
                        return Some(vt);
                    }
                }
                return None;
            }
        }

        // Field not found — check parent classes, then undefined-field diagnostic
        let first_idx = table_indices[0];
        if self.table(first_idx).class_name.is_some() {
            // Resolve field from parent classes
            let mut parent_field_types: Vec<ValueType> = Vec::new();
            for &idx in &table_indices {
                let parents = self.table(idx).parent_classes.clone();
                for &parent_idx in &parents {
                    if let Some(fi) = self.ir.get_field(parent_idx, field) {
                        if let Some(ref ann_vt) = fi.annotation {
                            if !parent_field_types.contains(ann_vt) {
                                parent_field_types.push(ann_vt.clone());
                            }
                        } else {
                            let expr = fi.expr;
                            if let Some(vt) = self.resolve_expr(expr)
                                && !parent_field_types.contains(&vt) {
                                    parent_field_types.push(vt);
                                }
                        }
                    }
                }
            }
            if !parent_field_types.is_empty() {
                return Some(ValueType::make_union(parent_field_types));
            }
        }
        self.ir.explicit_map_value_type(&table_indices)
    }

    /// Resolve `Expr::VarArgs`: file-level `...` (addonName/addonTable), an event's payload,
    /// or the type the function declares for its `...`. As an element read off a list, a
    /// value the call may not have passed takes the declared type.
    fn resolve_varargs(&mut self, expr_id: ExprId, ret_index: usize, file_level: bool) -> Option<ValueType> {
        if file_level {
            // WoW passes (addonName: string, addonTable: table) at file scope
            match ret_index {
                0 => Some(ValueType::String(self.ir.addon_folder_name.clone())),
                1 => {
                    if let Some(addon_idx) = self.ir.addon_table_idx() {
                        Some(ValueType::Table(Some(addon_idx)))
                    } else {
                        let table_idx = TableIndex(self.ir.tables.len());
                        self.ir.tables.push(TableInfo::default());
                        Some(ValueType::Table(Some(table_idx)))
                    }
                }
                _ => Some(ValueType::Nil),
            }
        } else {
            let scope_idx = *self.ir.varargs_scope.get(&expr_id)?;
            if let Some(vt) = self.find_event_vararg_type(scope_idx, ret_index) {
                return Some(vt);
            }
            let declared = self.declared_vararg_type(scope_idx)?;
            self.ir.declared_vararg_reads.insert(expr_id);
            Some(declared)
        }
    }

    /// Resolve `Expr::BracketIndex`: `t[key]` lookup over table/union/intersection types (literal-key fields, key-type filtering, value_type).
    /// Whether the table `idx`'s metatable gives it an `__index` function.
    fn indexes_through_function(&mut self, idx: TableIndex) -> bool {
        let Some(mt) = self.table(idx).metatable else { return false };
        let Some(index) = self.get_field(mt, "__index").map(|fi| (fi.expr, fi.annotation.clone())) else { return false };
        let ty = index.1.or_else(|| self.resolve_expr(index.0));
        matches!(ty, Some(ValueType::Function(_) | ValueType::FunctionSig(_)))
    }

    fn resolve_bracket_index(&mut self, table_expr: ExprId, key: ExprId, literal_key: Option<String>) -> Option<ValueType> {
        let table_type = self.resolve_expr(table_expr)?;
        // Bracket index on any yields any
        if matches!(table_type, ValueType::Any) { return Some(ValueType::Any); }
        // Unwrap opaque aliases — bracket index works on the inner type
        let table_type = table_type.into_strip_opaque();
        match &table_type {
            ValueType::Table(Some(idx)) => {
                // Literal key → try named field lookup first (e.g. op[1] → field "[1]")
                if let Some(ref lk) = literal_key
                    && let Some(fi) = self.get_field(*idx, lk).cloned() {
                        if let Some(ann_vt) = fi.annotation {
                            return Some(ann_vt);
                        }
                        if let Some(vt) = self.resolve_expr(fi.expr) {
                            return Some(vt);
                        }
                    }
                if self.table(*idx).elements_by_key.is_some() && self.awaits_key(key) {
                    return None;
                }
                let vt = self.element_read(*idx, key);
                if let Some(ref val) = vt
                    && val.contains_type_variable() {
                        let type_args = self.get_expr_type_args(table_expr);
                        if !type_args.is_empty() {
                            let params = self.table(*idx).class_type_params.clone();
                            let subs: HashMap<String, ValueType> = params.into_iter()
                                .zip(type_args)
                                .collect();
                            return Some(self.substitute_generics_deep(val, &subs));
                        }
                    }
                // No explicit value_type — try key-aware lookup, then field inference.
                if vt.is_none() {
                    // If the key resolves to a string literal or string literal
                    // union, look up only the matching fields. This avoids unioning
                    // all field values (which produces redundant `table | table | ...`)
                    // and works correctly for named classes where all-field union is
                    // nonsensical.
                    let key_expr = key;
                    let key_literals = self.resolve_expr(key_expr)
                        .map(|kt| Self::extract_string_literals(&kt))
                        .unwrap_or_default();
                    if !key_literals.is_empty() {
                        // Key is a string literal union (not bare `string`), so
                        // assume the table is designed for these keys — access is
                        // non-nil.
                        let mut field_types: Vec<ValueType> = Vec::new();
                        for lit in &key_literals {
                            if let Some(fi) = self.get_field(*idx, lit).cloned()
                                && let Some(vt) = fi.annotation.or_else(|| self.resolve_expr(fi.expr))
                                && !field_types.iter().any(|existing| self.types_equivalent(existing, &vt))
                            {
                                field_types.push(vt);
                            }
                        }
                        if !field_types.is_empty() {
                            return Some(ValueType::make_union(field_types));
                        }
                    }
                    // A key the table lacks goes to its metatable's `__index`
                    // function, whose result depends on the key: unknown here, not
                    // the table's own entries (`setmetatable({ name = n }, { __index =
                    // function(t, k) return _G[t.name..k] end })`).
                    if self.indexes_through_function(*idx) {
                        return Some(ValueType::Any);
                    }
                    // Skip all-field inference for named classes — their fields are
                    // methods/properties, not dictionary values, so a union of all
                    // field types is nonsensical. Return Any so downstream expressions
                    // resolve (avoids fixpoint churn).
                    let is_named_class = self.table(*idx).class_name.is_some();
                    if is_named_class {
                        return Some(ValueType::Any);
                    }
                    // A table with named fields that elements are also written
                    // into reads those elements, not its named fields: what
                    // `infer_bracket_field_types` will fold into `value_type` once
                    // every written key and value resolves (constructor elements
                    // first, which that pass types before any later write). A
                    // table of elements alone waits for the pass. Once settled,
                    // elements nothing typed in a table that took a scanned
                    // field's place read as through the scan's `table`.
                    if !self.table(*idx).fields.is_empty() && self.has_element_writes(*idx) {
                        if self.elements_settled {
                            if self.ir.unknown_element_tables.contains(idx) {
                                return Some(ValueType::Any);
                            }
                        } else {
                            if !self.table(*idx).array_fields.is_empty() {
                                return None;
                            }
                            let keys: Vec<ExprId> = self.ir.bracket_key_fields.get(idx)
                                .map(|writes| writes.iter().map(|&(key, _)| key).collect())
                                .unwrap_or_default();
                            if !keys.into_iter().all(|key| self.resolve_expr(key).is_some()) {
                                return None;
                            }
                            if self.awaits_key(key) {
                                return None;
                            }
                            let kinds = self.key_kinds_read(key);
                            if let Some(vt) = self.written_element_type(*idx, false, kinds)? {
                                return Some(vt);
                            }
                        }
                    }
                    let names: Vec<String> = {
                        let t = self.table(*idx);
                        if t.key_type.is_none() { t.fields.keys().cloned().collect() } else { Vec::new() }
                    };
                    let mut field_data: Vec<(ExprId, Option<ValueType>)> = Vec::with_capacity(names.len());
                    for name in &names {
                        // An entry other files' writes type reads as they type it, as
                        // a read of it by name does.
                        if idx.is_external() {
                            self.fetch_cross_file_field(*idx, name);
                        }
                        if let Some(fi) = self.get_field(*idx, name) {
                            field_data.push((fi.expr, fi.annotation.clone()));
                        }
                    }
                    if !field_data.is_empty() {
                        let mut inferred: Vec<ValueType> = Vec::new();
                        for (expr, ann) in field_data {
                            if let Some(field_vt) = ann.or_else(|| self.resolve_expr(expr))
                                && !field_vt.contains_type_variable()
                                && !inferred.iter().any(|existing| self.types_equivalent(existing, &field_vt)) {
                                    inferred.push(field_vt);
                                }
                        }
                        if !inferred.is_empty() {
                            inferred.push(ValueType::Nil);
                            return Some(ValueType::make_union(inferred));
                        }
                    }
                }
                vt.or_else(|| (self.elements_settled && self.ir.unknown_element_tables.contains(idx)).then_some(ValueType::Any))
            }
            ValueType::Union(types) | ValueType::Intersection(types) => {
                let is_intersection = matches!(table_type, ValueType::Intersection(_));
                // If any member is plain `table`, bracket access is `any`.
                if types.iter().any(|t| matches!(t, ValueType::Table(None))) {
                    return Some(ValueType::Any);
                }
                let by_key = |t: &ValueType| match t {
                    ValueType::Table(Some(idx)) => self.table(*idx).elements_by_key.is_some(),
                    ValueType::TableShape(shape) => shape.elements_by_key.is_some(),
                    _ => false,
                };
                if types.iter().any(by_key) && self.awaits_key(key) {
                    return None;
                }
                let mut value_types: Vec<ValueType> = Vec::new();
                // A key that may be anything rules no member out, nor one only known to
                // be `nil` here (a local assigned elsewhere).
                let key_type_resolved = self.resolve_expr(key)
                    .and_then(Self::written_element)
                    .filter(|ty| !ty.contains_any());
                for t in types {
                    if let ValueType::TableShape(shape) = t {
                        if let Some(vt) = self.shape_bracket_read(shape, literal_key.as_deref(), key, key_type_resolved.as_ref())
                            && !value_types.iter().any(|existing| self.types_equivalent(existing, &vt)) {
                                value_types.push(vt);
                            }
                        continue;
                    }
                    if let ValueType::Table(Some(idx)) = t {
                        // One whose elements aren't typed yet would leave them out.
                        if self.awaits_elements(*idx) {
                            return None;
                        }
                        // Literal key → try named field lookup first
                        if let Some(ref lk) = literal_key
                            && let Some(fi) = self.get_field(*idx, lk).cloned() {
                                let field_vt = fi.annotation.or_else(|| self.resolve_expr(fi.expr));
                                if let Some(vt) = field_vt {
                                    if !value_types.iter().any(|existing| self.types_equivalent(existing, &vt)) {
                                        value_types.push(vt);
                                    }
                                    continue;
                                }
                            }
                        // Skip this member if its key_type is incompatible
                        // with the actual key (e.g. indexing V[]&table<K,V>
                        // or table<K,V>|T[] with K — only yield V)
                        if let Some(ref kt) = key_type_resolved
                            && let Some(ref table_kt) = self.table(*idx).key_type
                            && !self.key_may_be(kt, table_kt) {
                                continue;
                            }
                        if let Some(vt) = self.element_read(*idx, key)
                            && !value_types.iter().any(|existing| self.types_equivalent(existing, &vt)) {
                                value_types.push(vt);
                            }
                    }
                }
                if value_types.is_empty() { None }
                else if is_intersection && value_types.len() > 1 {
                    Some(ValueType::Intersection(value_types))
                } else { Some(ValueType::make_union(value_types)) }
            }
            // Plain `table` (no type params) is the most generic dictionary —
            // bracket access yields any.
            ValueType::Table(None) => Some(ValueType::Any),
            ValueType::TableShape(shape) if shape.elements_by_key.is_some() && self.awaits_key(key) => None,
            ValueType::TableShape(shape) => match self.shape_bracket_read(shape, literal_key.as_deref(), key, None) {
                None if shape.closed => self.shape_record_read(shape, key),
                read => read,
            },
            _ => None,
        }
    }

    /// A closed record shape (`TableShape::closed`) read through a key naming none
    /// of its fields, as the table it was lifted from reads (the record case of
    /// `Table` above): the fields the key's string literals name, else any field's
    /// type or nil.
    fn shape_record_read(&mut self, shape: &crate::types::TableShape, key: ExprId) -> Option<ValueType> {
        let key_literals = self.resolve_expr(key)
            .map(|kt| Self::extract_string_literals(&kt))
            .unwrap_or_default();
        let mut types: Vec<ValueType> = Vec::new();
        for vt in key_literals.iter().filter_map(|lit| shape.field(lit)) {
            if !types.iter().any(|existing| self.types_equivalent(existing, vt)) {
                types.push(vt.clone());
            }
        }
        if !types.is_empty() {
            return Some(ValueType::make_union(types));
        }
        for (_, vt) in &shape.fields {
            if !vt.contains_type_variable() && !types.iter().any(|existing| self.types_equivalent(existing, vt)) {
                types.push(vt.clone());
            }
        }
        if types.is_empty() {
            return None;
        }
        types.push(ValueType::Nil);
        Some(ValueType::make_union(types))
    }

    /// Whether a key of type `key` may be one a table keyed by `table_key` has: one of
    /// the types it may be fits.
    fn key_may_be(&self, key: &ValueType, table_key: &ValueType) -> bool {
        let fits = |key: &ValueType| key.is_assignable_to(table_key) || self.is_table_subtype(key, table_key);
        match key {
            ValueType::Union(members) => fits(key) || members.iter().any(fits),
            key => fits(key),
        }
    }

    /// What `t[key]` reads from a table carried across files inline
    /// (`TableShape`): the field a literal key names, else a container's
    /// element type — unless `key` doesn't fit the container's key type.
    fn shape_bracket_read(&mut self, shape: &crate::types::TableShape, literal_key: Option<&str>, key_expr: ExprId, key: Option<&ValueType>) -> Option<ValueType> {
        if let Some(vt) = literal_key.and_then(|lk| shape.field(lk)) {
            return Some(vt.clone());
        }
        let (shape_key, _) = shape.container_types()?;
        if key.is_some_and(|kt| !self.key_may_be(kt, &shape_key)) {
            return None;
        }
        let kinds = if shape.elements_by_key.is_some() { self.key_kinds_read(key_expr) } else { KeyKinds::ANY };
        shape.element_under(kinds)
    }

    /// Resolve `Expr::ForInVar`: type of a for-in loop variable from the iterator function's returns / table key/value types.
    fn resolve_forin_var(&mut self, iter_call: ExprId, var_idx: usize, state_eid: Option<ExprId>) -> Option<ValueType> {
        // Primary: resolve the iterator call and extract the iterator function's returns.
        // For pairs(tbl), the call resolves to the first return which is the iterator function.
        if let Some(iter_type) = self.resolve_expr(iter_call) {
            match iter_type {
            ValueType::Function(Some(func_idx)) => {
                // Get return type at var_index from the iterator function
                let effective_var_idx = self.func(func_idx).effective_return_index(var_idx);
                let ret_vt = self.func(func_idx).return_annotations.get(effective_var_idx).cloned();
                if let Some(ref vt) = ret_vt
                    && !vt.contains_type_variable() {
                        // var_idx 0: nil terminates the for-in loop (language guarantee).
                        // Other positions: strip nil when annotated with ! (e.g. V!).
                        if var_idx == 0 || is_forin_non_nil_return(self.func(func_idx), effective_var_idx) {
                            return Some(self.ir.dedupe_union_tables(vt.strip_nil()));
                        }
                        return Some(self.ir.dedupe_union_tables(vt.clone()));
                    }
                // Try return symbol
                let func_scope = self.func(func_idx).scope;
                let ret_id = SymbolIdentifier::FunctionRet(func_idx, var_idx);
                if let Some(ret_sym_idx) = self.get_symbol(&ret_id, func_scope) {
                    let ret_type = self.sym(ret_sym_idx).versions.first()
                        .and_then(|v| v.resolved_type.clone());
                    if let Some(ref vt) = ret_type
                        && !vt.contains_type_variable() {
                            if var_idx == 0 || is_forin_non_nil_return(self.func(func_idx), effective_var_idx) {
                                return Some(self.ir.dedupe_union_tables(vt.strip_nil()));
                            }
                            return ret_type.map(|t| self.ir.dedupe_union_tables(t));
                        }
                }
                // For generic iterators with state expression (e.g. `for k, v in next, tbl`):
                // prefer the table's explicit key_type/value_type when available,
                // as these give the correct type without unwanted nil from the
                // iterator's return annotations.
                if let Some(state_eid) = state_eid {
                    if let Some(arg_type) = self.resolve_expr(state_eid) {
                        let table_indices = super::table_indices_from_type(&arg_type);
                        if !table_indices.is_empty() {
                            match var_idx {
                                0 => {
                                    let key_types: Vec<ValueType> = table_indices.iter()
                                        .filter_map(|&ti| self.iterated_types(ti).0)
                                        .collect();
                                    if !key_types.is_empty() {
                                        // Control variable is never nil inside the loop body
                                        return Some(self.ir.dedupe_union_tables(ValueType::make_union(key_types)).strip_nil());
                                    }
                                }
                                1 => {
                                    let val_types: Vec<ValueType> = table_indices.iter()
                                        .filter_map(|&ti| self.iterated_types(ti).1)
                                        .collect();
                                    if !val_types.is_empty() {
                                        // Lua tables cannot store nil values, so iteration
                                        // never yields nil — strip nil from the value type.
                                        return Some(self.ir.dedupe_union_tables(ValueType::make_union(val_types)).strip_nil());
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    // Fall back to generic resolution (handles tables with only named fields)
                    if let Some(substituted) = self.resolve_forin_generic_iterator(func_idx, var_idx, state_eid) {
                        // var_idx 0: nil terminates the loop (language guarantee).
                        // Other positions: strip nil when annotated with ! (e.g. V!).
                        let effective = self.func(func_idx).effective_return_index(var_idx);
                        if var_idx == 0 || is_forin_non_nil_return(self.func(func_idx), effective) {
                            return Some(substituted.strip_nil());
                        }
                        return Some(substituted);
                    }
                }
            }
            ValueType::Table(Some(table_idx)) => {
                if let Some(call_func_idx) = self.table(table_idx).call_func {
                    let class_type_params = self.table(table_idx).class_type_params.clone();
                    let type_args = self.get_expr_type_args(iter_call);
                    // Check for returns<F> projection with type_args substitution
                    if let Some(crate::types::ProjectionKind::Return(ref name, _)) =
                        self.func(call_func_idx).return_projections.get(&0).cloned()
                    {
                        let bound = class_type_params.iter().enumerate()
                            .find(|(_, p)| *p == name)
                            .and_then(|(pos, _)| type_args.get(pos).cloned());
                        if let Some(ValueType::Function(Some(f_idx))) = bound {
                            let f_returns = self.func(f_idx).return_annotations.clone();
                            let f_has_vararg = self.func(f_idx).has_vararg_return;
                            let vt = f_returns.get(var_idx).cloned()
                                .or_else(|| {
                                    if f_has_vararg && !f_returns.is_empty() {
                                        f_returns.last().cloned()
                                    } else if f_returns.is_empty() {
                                        let f_scope = self.func(f_idx).scope;
                                        let ret_id = SymbolIdentifier::FunctionRet(f_idx, var_idx);
                                        self.get_symbol(&ret_id, f_scope)
                                            .and_then(|si| self.sym(si).versions.first()
                                                .and_then(|v| v.resolved_type.clone()))
                                    } else { None }
                                });
                            return vt.or(Some(ValueType::Nil));
                        }
                    }
                    // Fallback: direct return annotations from call_func
                    let effective_var_idx = self.func(call_func_idx).effective_return_index(var_idx);
                    let ret_vt = self.func(call_func_idx).return_annotations.get(effective_var_idx).cloned();
                    if let Some(ref vt) = ret_vt
                        && !vt.contains_type_variable() {
                            return ret_vt;
                        }
                }
            }
            _ => {}
            }
        }

        // Fallback: infer from the table's key_type/value_type.
        // This handles generic iterators (pairs/ipairs) where K/V aren't fully inferred.
        // Check both the function call's first arg (pairs(tbl)) and the state expr (next, tbl).
        let table_arg_expr = {
            let iter_expr = self.expr(iter_call).clone();
            if let Expr::FunctionCall { args, .. } = &iter_expr {
                args.first().copied()
            } else {
                state_eid
            }
        };
        if let Some(table_arg) = table_arg_expr
            && let Some(arg_type) = self.resolve_expr(table_arg) {
                let mut table_indices = super::table_indices_from_type(&arg_type);
                // An addon's own iterator over a table of values most likely walks it, but
                // one given an object (`Parents(frame)`) walks something else.
                if state_eid.is_none() && !self.returns_generic_iterator(iter_call) {
                    table_indices.retain(|&ti| !self.is_object_class(ti));
                }
                if !table_indices.is_empty() {
                    let list_only = self.iterates_list(iter_call);
                    match var_idx {
                        // Lua tables cannot store nil keys or nil values — strip nil
                        // so that iterating a `(T|nil)[]` or `table<K|nil, V|nil>`
                        // gives T/K/V instead of T?/K?/V? in the loop variables.
                        0 => {
                            let key_types: Vec<ValueType> = table_indices.iter()
                                .filter_map(|&ti| self.settled_loop_types(ti, list_only).0)
                                .collect();
                            if !key_types.is_empty() {
                                return Some(self.ir.dedupe_union_tables(ValueType::make_union(key_types)).strip_nil());
                            }
                        }
                        1 => {
                            let val_types: Vec<ValueType> = table_indices.iter()
                                .filter_map(|&ti| self.settled_loop_types(ti, list_only).1)
                                .collect();
                            if !val_types.is_empty() {
                                return Some(self.ir.dedupe_union_tables(ValueType::make_union(val_types)).strip_nil());
                            }
                        }
                        _ => {}
                    }
                }
            }
        None
    }

    /// Whether `idx` is of a class whose values are objects rather than a table of values
    /// that has a class (an `@enum`, a `---@class` constructor of constants, a map): it
    /// has a parent, a declared field or a method.
    fn is_object_class(&self, idx: TableIndex) -> bool {
        let table = self.table(idx);
        let Some(class) = &table.class_name else { return false };
        table.value_type.is_none() && table.enum_kind == EnumKind::NotEnum
            && (!table.parent_classes.is_empty()
                || self.ir.ext.declared_class_fields.get(class).is_some_and(|fields| !fields.is_empty())
                || table.fields.values().any(|fi| {
                    fi.annotation_text.is_some()
                        || matches!(fi.annotation, Some(ValueType::Function(_)))
                        || matches!(self.expr(fi.expr), Expr::FunctionDef(_) | Expr::Literal(ValueType::Function(_)))
                }))
    }

    /// Whether a loop's iterator call returns a function typed by its own type variables
    /// (`pairs(t)`'s `fun(...): K, V`).
    fn returns_generic_iterator(&mut self, iter_call: ExprId) -> bool {
        matches!(self.resolve_expr(iter_call), Some(ValueType::Function(Some(func)))
            if self.func(func).return_annotations.iter().any(ValueType::contains_type_variable))
    }

    /// Whether a loop's iterator call takes a list (`ipairs(t)`), meeting none of its
    /// argument's named fields.
    fn iterates_list(&mut self, iter_call: ExprId) -> bool {
        let Expr::FunctionCall { func, .. } = self.expr(iter_call).clone() else { return false };
        let Some(ValueType::Function(Some(func_idx))) = self.resolve_expr(func) else { return false };
        matches!(self.func(func_idx).param_annotations.first(), Some(crate::annotations::AnnotationType::Array(_)))
    }

    /// Bind a generic iterator function's type variables from the state expression
    /// in a multi-expression for-in (e.g. `for k, v in next, tbl`).
    fn resolve_forin_generic_iterator(&mut self, func_idx: FunctionIndex, var_idx: usize, state_eid: ExprId) -> Option<ValueType> {
        let generics: Vec<(String, Option<ValueType>)> = self.func(func_idx).generics.clone();
        if generics.is_empty() {
            return None;
        }
        let param_annotations: Vec<crate::annotations::AnnotationType> = self.func(func_idx).param_annotations.clone();
        let generic_names: Vec<String> = generics.iter().map(|(n, _)| n.clone()).collect();

        let mut generic_subs = HashMap::default();

        // Bind generics from the state expression as if it were the first param
        if let Some(first_annotation) = param_annotations.first() {
            let arg_type = self.resolve_expr(state_eid);
            if let Some(ref arg_vt) = arg_type {
                // Direct TypeVariable binding
                if let crate::annotations::AnnotationType::Simple(name) = first_annotation
                    && generic_names.contains(name) {
                        generic_subs.insert(name.clone(), arg_vt.clone());
                }
                // Structural inference (handles table<K,V>, T[], etc.). The
                // array-bound-generic tracking is unused here (this path doesn't
                // build per-arg type-mismatch checks), so discard it.
                let mut array_bound = HashSet::default();
                self.infer_generics_from_annotation(first_annotation, &generic_names, &generics, &None, state_eid, &mut generic_subs, &mut array_bound);
            }
        }

        if generic_subs.is_empty() {
            return None;
        }

        let effective_var_idx = self.func(func_idx).effective_return_index(var_idx);
        let ret_vt = self.func(func_idx).return_annotations.get(effective_var_idx).cloned()?;
        let substituted = self.substitute_generics_deep(&ret_vt, &generic_subs);
        if substituted.contains_type_variable() {
            None
        } else {
            Some(substituted)
        }
    }

    pub(super) fn resolve_binary_op(&self, op: Operator, lhs_type: ValueType, rhs_type: ValueType) -> Option<ValueType> {
        // Check if either operand is a table — only then do we need the metamethod path
        let lhs_table = match &lhs_type { ValueType::Table(Some(idx)) => Some(*idx), _ => None };
        let rhs_table = match &rhs_type { ValueType::Table(Some(idx)) => Some(*idx), _ => None };
        let has_table_operand = lhs_table.is_some() || rhs_table.is_some();

        // Try standard resolution (takes ownership — no clone needed on the hot path)
        if !has_table_operand {
            return resolve_binary_op_standalone(op, lhs_type, rhs_type)
                .map(|vt| self.ir.dedupe_union_tables(vt));
        }

        // Table operand present: try standard first (needs clone to preserve for metamethod fallback)
        if let Some(result) = resolve_binary_op_standalone(op, lhs_type, rhs_type) {
            return Some(self.ir.dedupe_union_tables(result));
        }

        // Fall back to metamethod check
        let metamethod = match op {
            Operator::Add => "__add",
            Operator::Subtract => "__sub",
            Operator::Multiply => "__mul",
            Operator::Divide => "__div",
            Operator::Modulo => "__mod",
            Operator::Hat => "__pow",
            Operator::Concatenate => "__concat",
            _ => return None,
        };
        // Check lhs metatable first, then rhs (Lua semantics)
        let table_idx = lhs_table.or(rhs_table)?;
        self.resolve_metamethod_return(table_idx, metamethod)
    }

    /// Resolve a unary metamethod (__unm or __len) on a table operand.
    fn resolve_unary_metamethod(&self, op: Operator, operand_type: &ValueType) -> Option<ValueType> {
        let metamethod = match op {
            Operator::Subtract => "__unm",
            Operator::ArrayLength => "__len",
            _ => return None,
        };
        let table_idx = match operand_type {
            ValueType::Table(Some(idx)) => *idx,
            _ => return None,
        };
        self.resolve_metamethod_return(table_idx, metamethod)
    }

    /// Look up a metamethod on a table's metatable (or the table itself for @class
    /// tables that define metamethods directly) and resolve its return type.
    fn resolve_metamethod_return(&self, table_idx: TableIndex, metamethod: &str) -> Option<ValueType> {
        // Check: 1) the metatable set via setmetatable, 2) the table itself (for @class)
        let candidates = [
            self.table(table_idx).metatable,
            Some(table_idx),
        ];
        for candidate in candidates.into_iter().flatten() {
            if let Some(fi) = self.ir.get_field_direct(candidate, metamethod) {
                if let Some(ref ann) = fi.annotation
                    && let ValueType::Function(Some(func_idx)) = ann {
                        return self.func(*func_idx).return_annotations.first().cloned();
                    }
                if let Expr::FunctionDef(func_idx) = self.expr(fi.expr) {
                    return self.func(*func_idx).return_annotations.first().cloned();
                }
            }
        }
        None
    }

    /// The type the function around `scope_idx` declares for its `...`.
    fn declared_vararg_type(&self, scope_idx: ScopeIndex) -> Option<ValueType> {
        let function = self.ir.ancestor_scopes(scope_idx).find(|s| self.function_starts.contains_key(s))?;
        self.vararg_types.get(&function).cloned()
    }

    /// The type of any value a call returns of the `...` it is given for a `---@param ...
    /// returns<F>` (`select(i, ...)`): the one declared for the `...` it passes on.
    pub(super) fn passed_on_vararg_type(&self, func_idx: FunctionIndex, args: &[ExprId], self_offset: usize) -> Option<ValueType> {
        let func = self.func(func_idx);
        if !matches!(func.vararg_projection, Some(ProjectionKind::Return(..))) { return None; }
        let [passed] = args.get(func.args.len().checked_sub(self_offset)?..)? else { return None };
        if !matches!(self.ir.expr(*passed), Expr::VarArgs(_, false)) { return None; }
        self.declared_vararg_type(*self.ir.varargs_scope.get(passed)?)
    }

    fn find_event_vararg_type(&self, scope_idx: ScopeIndex, ret_index: usize) -> Option<ValueType> {
        super::event_varargs_at(&self.ir.scopes, &self.event_vararg_types, scope_idx,
            |s| self.function_starts.contains_key(&s))
            .and_then(|types| types.get(ret_index).cloned())
    }

    /// Returns true when `expr_id` is a field access on a table where the
    /// field is declared as lateinit (`T!`).  Unwraps narrowing wrappers.
    fn is_lateinit_field_expr(&mut self, expr_id: ExprId) -> bool {
        let mut id = expr_id;
        loop {
            match &self.ir.exprs[id.val()] {
                Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::StripTruthy(inner)
                | Expr::Grouped(inner) => id = *inner,
                Expr::AssignNarrow { inner, .. } => id = *inner,
                _ => break,
            }
        }
        let Expr::FieldAccess { table, field, .. } = &self.ir.exprs[id.val()] else { return false };
        // Clone to release borrow on self.ir.exprs before resolve_expr
        let (table, field) = (*table, field.clone());
        let Some(table_type) = self.resolve_expr(table) else { return false };
        let table_type = table_type.into_strip_opaque();
        self.ir.any_table_field_matches(&table_type, &field, |fi| fi.lateinit)
    }

}

/// Parse a number-literal type spelling (`0`, `-1`, `0xFF`, `3.14`, `1e9`) to f64.
/// Handles an optional leading `-` and `0x`/`0X` hex; returns None if unparseable.
pub fn parse_num_literal_str(s: &str) -> Option<f64> {
    let (neg, body) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let val = if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()? as f64
    } else {
        body.parse::<f64>().ok()?
    };
    Some(if neg { -val } else { val })
}

/// Whether two number-literal spellings are the same number (`2` and `2.0`,
/// `0xFF` and `255`); spellings that don't parse compare as written.
pub fn number_literals_equal(a: &str, b: &str) -> bool {
    a == b || matches!(
        (parse_num_literal_str(a), parse_num_literal_str(b)),
        (Some(x), Some(y)) if x == y
    )
}

/// First concrete table index reachable in a value type, descending into union
/// and intersection members. Used to recover the class index from an
/// `x or CreateFrame(...)` operand's resolved type.
fn first_table_index_in_type(ty: &ValueType) -> Option<TableIndex> {
    match ty {
        ValueType::Table(Some(idx)) => Some(*idx),
        ValueType::Union(types) | ValueType::Intersection(types) => {
            types.iter().find_map(first_table_index_in_type)
        }
        _ => None,
    }
}

/// Apply `crate::secrets` to a unary operator's result computed on the operand's
/// underlying (secret-stripped) type. Shared by both resolution engines.
pub(super) fn apply_unary_secrecy(op: Operator, operand: &ValueType, plain: Option<ValueType>) -> Option<ValueType> {
    use crate::secrets::SecretRule;
    let plain = plain?;
    if !operand.has_secret() {
        return Some(plain);
    }
    let rule = match op {
        Operator::Not => crate::secrets::truth_test_rule(operand),
        Operator::Subtract => crate::secrets::NEGATE,
        Operator::ArrayLength => crate::secrets::LENGTH,
        _ => SecretRule::Allowed,
    };
    Some(match rule {
        SecretRule::Propagate => ValueType::secret_of(plain),
        SecretRule::Allowed | SecretRule::Error => plain,
    })
}

/// Pure function for binary op type resolution (no `self` needed).
/// Whether arithmetic on `lhs` and `rhs` is on numbers either of which may be
/// `nil`: a `number` where it doesn't fail, which `invalid-op` still reports.
pub(crate) fn nilable_number_arithmetic(lhs: &ValueType, rhs: &ValueType) -> bool {
    let number = |ty: &ValueType| matches!(ty.strip_nil().into_decay_number_literal(), ValueType::Number);
    (lhs.contains_nil() || rhs.contains_nil()) && number(lhs) && number(rhs)
}

/// Whether arithmetic on `lhs` and `rhs` converts a string operand to a number (a
/// secret or opaque alias of one too): a `number` where the conversion succeeds,
/// which `invalid-op` still reports.
pub(crate) fn string_arithmetic(lhs: &ValueType, rhs: &ValueType) -> bool {
    let plain = |ty: &ValueType| ty.strip_secret().into_strip_opaque().into_decay_number_literal();
    matches!(
        (plain(lhs), plain(rhs)),
        (ValueType::String(_), ValueType::Number | ValueType::String(_)) | (ValueType::Number, ValueType::String(_))
    )
}

/// Called from both `Analysis::resolve_binary_op` and `AnalysisResult::resolve_expr_type_inner`.
pub(super) fn resolve_binary_op_standalone(op: Operator, lhs_type: ValueType, rhs_type: ValueType) -> Option<ValueType> {
    // Secret operands: resolve on the underlying types, then re-apply secrecy where
    // `crate::secrets` says it propagates (comparison results are ordinary booleans;
    // `and`/`or` keep the secrecy of the operands that can pass through untested).
    if lhs_type.has_secret() || rhs_type.has_secret() {
        use crate::secrets::SecretRule;
        let plain = resolve_binary_op_standalone(op, lhs_type.strip_secret(), rhs_type.strip_secret())?;
        if matches!(op, Operator::And | Operator::Or) {
            return Some(plain.with_secret_members(&crate::secrets::and_or_secrets(op, &lhs_type, &rhs_type)));
        }
        return Some(match crate::secrets::binary_op_rule(op, &lhs_type, &rhs_type) {
            SecretRule::Propagate => ValueType::secret_of(plain),
            _ => plain,
        });
    }
    // Unwrap opaque aliases — operators work on the inner type, results decay to base type
    let lhs_type = lhs_type.into_strip_opaque();
    let rhs_type = rhs_type.into_strip_opaque();
    // Number literals decay to plain numbers under arithmetic and comparison (we
    // don't track ranges). `and`/`or` pass an operand through, literals intact.
    let (lhs_type, rhs_type) = if matches!(op, Operator::And | Operator::Or) {
        (lhs_type, rhs_type)
    } else {
        (lhs_type.into_decay_number_literal(), rhs_type.into_decay_number_literal())
    };
    match op {
        Operator::Or => {
            match (&lhs_type, &rhs_type) {
                (ValueType::Any, _) => Some(ValueType::Any),
                (ValueType::Nil, _) | (ValueType::Boolean(Some(false)), _) => Some(rhs_type),
                (ValueType::Boolean(Some(true)), _) => Some(lhs_type),
                (ValueType::Boolean(None), ValueType::Boolean(_)) => Some(lhs_type),
                (ValueType::Boolean(None), _) => {
                    Some(ValueType::union(ValueType::Boolean(Some(true)), rhs_type.clone()))
                },
                (ValueType::Union(types), _) => {
                    let has_falsy = types.iter().any(|t| matches!(t, ValueType::Nil | ValueType::Boolean(Some(false)) | ValueType::Boolean(None)));
                    if has_falsy {
                        let mut remaining: Vec<ValueType> = types.iter()
                            .filter_map(|t| match t {
                                ValueType::Nil | ValueType::Boolean(Some(false)) => None,
                                // Boolean(None) can be false; keep only the truthy part
                                ValueType::Boolean(None) => Some(ValueType::Boolean(Some(true))),
                                other => Some(other.clone()),
                            })
                            .collect();
                        remaining.push(rhs_type.clone());
                        Some(ValueType::make_union(remaining))
                    } else {
                        Some(lhs_type)
                    }
                },
                // Version-polyfill idiom: `_G.SomeAPI or function(...) end`. Under
                // plain `or` semantics the statically-truthy LHS (a stub function)
                // would decide the type, but the runtime value can be EITHER
                // function — the global may be absent on a different game flavor,
                // and the fallback frequently has a broader/different arity. Locking
                // the result to the LHS signature false-flags later calls written
                // for the fallback (`type-mismatch`/`redundant-parameter`). When
                // both operands are callable, decay to bare `function` so the value
                // is treated as callable but arity/param-unchecked.
                //
                // The decay here is INTENTIONALLY UNCONDITIONAL — do NOT gate it on
                // `is_noop_placeholder_function` like the `(None, Some(r))` branch in
                // `Analysis::resolve_expr` does. That branch has an *unresolved* LHS
                // (no signature to reconcile), so it preserves a meaningful RHS
                // fallback's signature and decays only empty `function() end`
                // placeholders. Here BOTH operands are concrete functions of
                // potentially-different arity, so neither signature can be trusted —
                // the motivating fallback (`function(index, spellBank, unit) ... end`)
                // is NOT a placeholder, and guarding on it would re-introduce the
                // exact false positives this arm fixes.
                (ValueType::Function(_) | ValueType::FunctionSig(_), ValueType::Function(_) | ValueType::FunctionSig(_)) => Some(ValueType::Function(None)),
                // OpaqueAlias is already unwrapped at the top of this function
                (ValueType::Number | ValueType::String(_) | ValueType::Function(_) | ValueType::Table(_) | ValueType::Intersection(_) | ValueType::TypeVariable(_) | ValueType::Userdata | ValueType::Thread, _) => Some(lhs_type),
                _ => Some(lhs_type), // unreachable after unwrap, but satisfies exhaustiveness
            }
        },
        Operator::And => {
            match (&lhs_type, &rhs_type) {
                (ValueType::Any, _) => Some(ValueType::make_union(vec![rhs_type.clone(), ValueType::Nil])),
                (ValueType::Nil, _) | (ValueType::Boolean(Some(false)), _) => Some(lhs_type),
                (ValueType::Union(types), _) => {
                    let falsy: Vec<ValueType> = types.iter()
                        .filter_map(|t| match t {
                            ValueType::Nil | ValueType::Boolean(Some(false)) => Some(t.clone()),
                            // Boolean(None) can be false; extract the falsy part
                            ValueType::Boolean(None) => Some(ValueType::Boolean(Some(false))),
                            _ => None,
                        })
                        .collect();
                    if falsy.is_empty() {
                        Some(rhs_type)
                    } else {
                        let mut result = falsy;
                        result.push(rhs_type.clone());
                        Some(ValueType::make_union(result))
                    }
                },
                // OpaqueAlias is already unwrapped at the top of this function
                (ValueType::Boolean(Some(true)) | ValueType::Number | ValueType::String(_) | ValueType::Function(_) | ValueType::Table(_) | ValueType::Intersection(_) | ValueType::TypeVariable(_) | ValueType::Userdata | ValueType::Thread, _) => Some(rhs_type),
                (ValueType::Boolean(None), ValueType::Boolean(Some(true))) => Some(lhs_type),
                (_, ValueType::Boolean(Some(false)) | ValueType::Nil) => Some(rhs_type),
                (ValueType::Boolean(None), _) => {
                    Some(ValueType::union(ValueType::Boolean(Some(false)), rhs_type.clone()))
                },
                _ => Some(rhs_type), // unreachable after opaque unwrap, satisfies exhaustiveness
            }
        },
        Operator::LessThan | Operator::GreaterThan | Operator::LessThanOrEquals | Operator::GreaterThanOrEquals => {
            fn can_ordered_cmp(lhs: &ValueType, rhs: &ValueType) -> bool {
                match (lhs, rhs) {
                    (ValueType::Number, ValueType::Number) => true,
                    (ValueType::String(_), ValueType::String(_)) => true,
                    (ValueType::Any, _) | (_, ValueType::Any) => true,
                    (ValueType::TypeVariable(_), _) | (_, ValueType::TypeVariable(_)) => true,
                    (ValueType::Table(_), _) | (_, ValueType::Table(_)) => true,
                    (ValueType::Userdata, _) | (_, ValueType::Userdata) => true,
                    (ValueType::Union(types), _) => types.iter().all(|t| can_ordered_cmp(t, rhs)),
                    (_, ValueType::Union(types)) => types.iter().all(|t| can_ordered_cmp(lhs, t)),
                    (ValueType::Intersection(types), _) => types.iter().any(|t| can_ordered_cmp(t, rhs)),
                    (_, ValueType::Intersection(types)) => types.iter().any(|t| can_ordered_cmp(lhs, t)),
                    (ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner), _) => can_ordered_cmp(inner, rhs),
                    (_, ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner)) => can_ordered_cmp(lhs, inner),
                    _ => false,
                }
            }
            if can_ordered_cmp(&lhs_type, &rhs_type) {
                Some(ValueType::Boolean(None))
            } else {
                None
            }
        }
        Operator::NotEquals | Operator::Equals => Some(ValueType::Boolean(None)),
        Operator::Concatenate => {
            if lhs_type.concat_yields_string() && rhs_type.concat_yields_string() {
                Some(ValueType::String(None))
            } else {
                None
            }
        },
        Operator::Add | Operator::Subtract | Operator::Divide | Operator::Multiply | Operator::Modulo | Operator::Hat => {
            match (&lhs_type, &rhs_type) {
                (ValueType::Number, ValueType::Number) => Some(ValueType::Number),
                (ValueType::Any, _) | (_, ValueType::Any) => Some(ValueType::Number),
                // Lua converts a string operand of arithmetic to a number, or errors
                // (`invalid-op` flags it).
                _ if string_arithmetic(&lhs_type, &rhs_type) => Some(ValueType::Number),
                (ValueType::Table(_), _) | (_, ValueType::Table(_)) => None,
                // A number that may be nil makes a number where the operation succeeds.
                _ if nilable_number_arithmetic(&lhs_type, &rhs_type) => Some(ValueType::Number),
                _ => None,
            }
        },
        _ => None,
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    /// The resolve-work cap is the backstop that bounds analysis of pathological
    /// input: crossing it stops resolution and reports `safety-limit`.
    #[test]
    fn resolve_work_limit_reports_safety_limit() {
        let tree = crate::syntax::parser::Parser::new("local a = 1\nlocal b = a + 1\n").parse();
        let pre_globals = std::sync::Arc::new(crate::pre_globals::PreResolvedGlobals::empty());
        let mut analysis = Analysis::new_with_tree(&tree, pre_globals, crate::analysis::AnalysisConfig::default());
        analysis.resolve_work_count = Analysis::MAX_RESOLVE_WORK - 1;
        analysis.resolve_types();
        let diags = analysis.into_result().run_diagnostics(&tree);
        assert!(diags.iter().any(|d| d.code == "safety-limit"));
    }
}
