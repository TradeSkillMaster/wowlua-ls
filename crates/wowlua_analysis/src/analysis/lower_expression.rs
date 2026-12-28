use crate::collections::HashMap;

use crate::ast::*;
use crate::annotations::AnnotationType;
use crate::syntax::SyntaxKind;
use crate::syntax::{SyntaxNode, NodeOrToken};
use crate::syntax::stack::ensure_sufficient_stack;
use crate::types::*;
use super::{AccessKind, AccessSite, Analysis};
use super::NarrowTarget;
use super::build_ir::trimmed_node_end;
use super::narrowing::GuardNarrow;

impl<'a> Analysis<'a> {
    pub(super) fn lower_expression(&mut self, expression: &Expression<'_>, scope_idx: ScopeIndex) -> ExprId {
        self.lower_expression_with_original(expression, scope_idx).0
    }

    /// Like `lower_expression`, but when an `@as` cast is applied, also returns
    /// the pre-cast expression id. Used by return processing so that FunctionRet
    /// symbols can preserve the original SymbolRef in `original_type_source`,
    /// enabling pass-through detection for destructured multi-return re-returns.
    pub(super) fn lower_expression_with_original(&mut self, expression: &Expression<'_>, scope_idx: ScopeIndex) -> (ExprId, Option<ExprId>) {
        // Recurses as deep as the expression nests (`stack.rs`).
        let expr_id = ensure_sufficient_stack(|| self.lower_expression_inner(expression, scope_idx));
        if let Some(as_type) = Self::extract_inline_as(expression.syntax())
            && let Some(vt) = self.with_declared_shapes(true, |a| a.resolve_nested_annotation(&as_type, &[])) {
                let (vt, args) = self.ir.split_instance(vt);
                let cast = self.ir.push_expr(Expr::Literal(vt));
                if !args.is_empty() {
                    self.call_type_args.insert(cast, args);
                }
                return (cast, Some(expr_id));
            }
        (expr_id, None)
    }

    fn lower_expression_inner(&mut self, expression: &Expression<'_>, scope_idx: ScopeIndex) -> ExprId {
        match expression {
            Expression::Literal(l) => {
                let string_raw = l.get_string();
                let vt = if string_raw.is_some() {
                    ValueType::String(None)
                } else if let Some(bool_value) = l.get_bool() {
                    ValueType::Boolean(Some(bool_value))
                } else if l.get_number().is_some() {
                    ValueType::Number
                } else if l.is_nil() {
                    ValueType::Nil
                } else {
                    return self.ir.push_expr(Expr::Unknown);
                };
                let expr_id = self.ir.push_expr(Expr::Literal(vt));
                if let Some(raw) = string_raw {
                    let stripped = strip_string_delimiters(&raw);
                    self.ir.string_literals.insert(expr_id, stripped.to_string());
                }
                if let Some(num) = l.get_number() {
                    self.ir.number_literals.insert(expr_id, num);
                }
                expr_id
            }
            Expression::Identifier(ident) => {
                // Dispatch on parser2's split identifier node kinds:
                // NameRef, DotAccess, BracketAccess, MethodCall.
                let ident_kind = ident.syntax().kind();
                if ident_kind == SyntaxKind::NameRef {
                    // Simple name reference: just look up the symbol
                    let name = ident.names().into_iter().next().unwrap_or_default();
                    return self.lower_name_ref(&name, ident.syntax(), scope_idx);
                }
                if ident_kind == SyntaxKind::DotAccess {
                    return self.lower_dot_access(ident.syntax(), scope_idx);
                }
                if ident_kind == SyntaxKind::BracketAccess {
                    return self.lower_bracket_access(ident.syntax(), scope_idx);
                }
                if ident_kind == SyntaxKind::MethodCall {
                    // MethodCall used as an "identifier" (callee) inside lower_function_call.
                    // We need to return just the FieldAccess for the method — NOT re-enter
                    // lower_function_call. The base expression (which may be a nested MethodCall)
                    // must be fully lowered as a complete expression (including its call).
                    return self.lower_method_call_as_callee(ident.syntax(), scope_idx);
                }

                // All parser2 identifier kinds handled above. If we reach here,
                // it's an unknown identifier kind — return Unknown.
                self.ir.push_expr(Expr::Unknown)
            }
            Expression::BinaryExpression(b) => {
                let terms = b.get_terms();
                if let [lhs, rhs] = terms.as_slice() {
                    let lhs_id = self.lower_expression(lhs, scope_idx);
                    let op = b.kind();
                    // For short-circuit `and`, narrow nil/type guards from LHS before lowering RHS.
                    // Push a temporary StripNil version so RHS references see the narrowed type,
                    // then pop it after lowering RHS so later code sees the original type.
                    // The parser produces two shapes depending on the RHS:
                    //   `a == b and c`     → BinaryExpr(And, [BinaryExpr(==), c])
                    //   `a == b and c == d` → BinaryExpr(None, [BinaryExpr(==), BinaryExpr(And+==)])
                    // For short-circuit `and`, temporarily narrow nil/type guards from
                    // LHS so RHS references see the narrowed type. After lowering RHS,
                    // restore the original version so later code sees the un-narrowed type.
                    // For `and` chains, collect ALL guard symbols from the LHS
                    // so `a and b and c and func(a, b, c)` narrows a, b, AND c.
                    let is_and_chain = matches!(op, Operator::And) || (matches!(op, Operator::None) && matches!(rhs, Expression::BinaryExpression(rb) if matches!(rb.kind(), Operator::And)));
                    // `g1 or g2 or rhs`: for the RHS to execute, every inverse-nil
                    // guard term (`not x`, `x == nil`) must be falsy, so each guarded
                    // symbol is non-nil in the RHS. Collect all of them so nested
                    // `or` chains narrow every guarded symbol (not just the first).
                    let is_or_chain = matches!(op, Operator::Or) || (matches!(op, Operator::None) && matches!(rhs, Expression::BinaryExpression(rb) if matches!(rb.kind(), Operator::Or)));
                    let (secret_symbol_guards, secret_field_guards) = if is_and_chain {
                        self.secret_chain_guards(lhs, scope_idx, Operator::And)
                    } else if is_or_chain {
                        self.secret_chain_guards(lhs, scope_idx, Operator::Or)
                    } else {
                        Default::default()
                    };
                    let mut extra_chain_guards: Vec<(SymbolIndex, GuardNarrow)> = if is_and_chain {
                        self.collect_and_chain_guards(lhs, scope_idx)
                    } else if is_or_chain {
                        self.collect_or_chain_guards(lhs, scope_idx)
                    } else {
                        Vec::new()
                    };
                    extra_chain_guards.extend(secret_symbol_guards);
                    let (guard_call_symbol_guards, guard_call_field_guards) = if is_and_chain {
                        self.guard_call_chain_guards(lhs, scope_idx, Operator::And)
                    } else if is_or_chain {
                        self.guard_call_chain_guards(lhs, scope_idx, Operator::Or)
                    } else {
                        Default::default()
                    };
                    extra_chain_guards.extend(guard_call_symbol_guards);
                    // Collect flavor-guard masks from `and` chain LHS for temporary scope narrowing.
                    let and_flavor_mask: u8 = if is_and_chain {
                        self.collect_and_chain_flavor_guards(lhs, scope_idx)
                    } else { 0 };
                    // The right operand runs only when the left is truthy (`and`) or falsy (`or`).
                    if is_and_chain || is_or_chain {
                        let context = self.secret_context_of(lhs, scope_idx, is_and_chain);
                        let r = rhs.syntax().text_range();
                        self.record_secret_context(context, scope_idx, (u32::from(r.start()), u32::from(r.end())));
                    }
                    let guard_result = if is_and_chain {
                        self.detect_and_lhs_guard(lhs, scope_idx)
                    } else if matches!(op, Operator::Or) {
                        self.detect_or_lhs_guard(lhs, scope_idx)
                    } else if matches!(op, Operator::None) {
                        if let Expression::BinaryExpression(rhs_bin) = rhs {
                            if matches!(rhs_bin.kind(), Operator::Or) {
                                self.detect_or_lhs_guard(lhs, scope_idx)
                            } else { None }
                        } else { None }
                    } else { None };
                    let guard_sym = guard_result.as_ref().map(|(si, _)| *si);
                    // Apply assert-derived truthiness implications (`assert(not A or B)`):
                    // when a guard symbol `A` is narrowed truthy here, the recorded
                    // implication narrows its consequent `B` truthy too. Done before the
                    // guards are narrowed so the antecedent's pre-narrow version matches
                    // the version captured at the assert. Restored after the RHS alongside
                    // the other temporary narrowings.
                    let mut impl_pre_narrow: Vec<(SymbolIndex, usize)> = Vec::new();
                    {
                        let mut antecedents: Vec<SymbolIndex> = Vec::new();
                        if let Some((s, GuardNarrow::StripFalsy)) = &guard_result {
                            antecedents.push(*s);
                        }
                        for (s, k) in &extra_chain_guards {
                            if matches!(k, GuardNarrow::StripFalsy) {
                                antecedents.push(*s);
                            }
                        }
                        for ant in antecedents {
                            let ant_ver = self.ir.version_for_scope(ant, scope_idx);
                            for cons in self.implication_consequents(ant, ant_ver, scope_idx) {
                                // Skip if the consequent is itself a guard (already
                                // narrowed by the guard machinery) or already handled.
                                if cons == ant
                                    || guard_sym == Some(cons)
                                    || extra_chain_guards.iter().any(|(s, _)| *s == cons)
                                    || impl_pre_narrow.iter().any(|(s, _)| *s == cons)
                                {
                                    continue;
                                }
                                let v = self.ir.version_for_scope(cons, scope_idx);
                                self.push_strip_falsy_version(cons, scope_idx);
                                impl_pre_narrow.push((cons, v));
                            }
                        }
                    }
                    // Track symbols + narrow kinds we narrowed as primary/extra guards,
                    // so we can propagate to any `x = x or source` coalesce derivatives.
                    let mut narrowed_sources: Vec<(SymbolIndex, bool)> = Vec::new(); // (src, strip_falsy)
                    // Save the pre-narrowing version index so we can restore after RHS
                    let pre_narrow_ver = guard_result.clone().map(|(si, narrow_kind)| {
                        let v = self.ir.version_for_scope(si, scope_idx);
                        match &narrow_kind {
                            GuardNarrow::StripNil | GuardNarrow::FilterTo(_) => narrowed_sources.push((si, false)),
                            GuardNarrow::StripFalsy => narrowed_sources.push((si, true)),
                            GuardNarrow::StripType(_) => {}
                        }
                        match narrow_kind {
                            GuardNarrow::FilterTo(vt) => self.push_type_filter_version(si, vt, scope_idx, false),
                            GuardNarrow::StripType(vt) => self.push_strip_type_version(si, vt, scope_idx, false),
                            GuardNarrow::StripNil => self.push_strip_nil_version(si, scope_idx),
                            GuardNarrow::StripFalsy => self.push_strip_falsy_version(si, scope_idx),
                        }
                        v
                    });
                    // Narrow extra chain guards (intermediate `and` operands beyond the first).
                    // Iterate by reference so `extra_chain_guards` stays available below for
                    // multi-return sibling narrowing.
                    let mut extra_pre_narrow: Vec<(SymbolIndex, usize)> = Vec::new();
                    for (si, narrow_kind) in &extra_chain_guards {
                        // Skip what the primary guard already narrowed — unless the
                        // two constrain different axes, as a secrecy guard on the
                        // symbol a nil/type guard already covered does.
                        if guard_sym == Some(*si)
                            && guard_result.as_ref().is_some_and(|(_, k)| k.is_secrecy() == narrow_kind.is_secrecy())
                        {
                            continue;
                        }
                        let v = self.ir.version_for_scope(*si, scope_idx);
                        match narrow_kind {
                            GuardNarrow::StripNil | GuardNarrow::FilterTo(_) => narrowed_sources.push((*si, false)),
                            GuardNarrow::StripFalsy => narrowed_sources.push((*si, true)),
                            GuardNarrow::StripType(_) => {}
                        }
                        match narrow_kind.clone() {
                            GuardNarrow::FilterTo(vt) => self.push_type_filter_version(*si, vt, scope_idx, false),
                            GuardNarrow::StripType(vt) => self.push_strip_type_version(*si, vt, scope_idx, false),
                            GuardNarrow::StripNil => self.push_strip_nil_version(*si, scope_idx),
                            GuardNarrow::StripFalsy => self.push_strip_falsy_version(*si, scope_idx),
                        }
                        extra_pre_narrow.push((*si, v));
                    }
                    // Propagate narrowing through `x = x or y` coalesce derivations:
                    // if source `y` is known non-nil/truthy, every derived `x` is too.
                    let mut coalesce_pre_narrow: Vec<(SymbolIndex, usize)> = Vec::new();
                    for (src, strip_falsy) in narrowed_sources {
                        for derived in self.or_coalesce_derived(src) {
                            if derived.is_external() { continue; }
                            // Don't narrow if already narrowed in this path (e.g. chain guard).
                            if extra_pre_narrow.iter().any(|(s, _)| *s == derived)
                                || coalesce_pre_narrow.iter().any(|(s, _)| *s == derived)
                                || guard_sym == Some(derived) {
                                continue;
                            }
                            let v = self.ir.version_for_scope(derived, scope_idx);
                            if strip_falsy {
                                self.push_strip_falsy_version(derived, scope_idx);
                            } else {
                                self.push_strip_nil_version(derived, scope_idx);
                            }
                            coalesce_pre_narrow.push((derived, v));
                        }
                    }
                    // Field guards from every `and`/`or` operand left of the RHS
                    // (e.g. `self.a and self.b and func(self.a, self.b)` narrows both,
                    // as does `not self.a or self.b == nil or func(self.a, self.b)`)
                    // and every field a secret guard in the chain proves.
                    let mut field_guards = if is_and_chain {
                        self.collect_and_chain_field_guards(lhs, scope_idx)
                    } else if is_or_chain {
                        self.collect_or_chain_field_guards(lhs, scope_idx)
                    } else {
                        Vec::new()
                    };
                    field_guards.extend(secret_field_guards);
                    field_guards.extend(guard_call_field_guards);
                    // Temporarily insert field narrowings so RHS sees narrowed types.
                    // We track which entries we inserted so we can remove them after.
                    let mut temp_field_narrows: Vec<(SymbolIndex, Vec<String>, GuardNarrow)> = Vec::new();
                    for (sym_idx, chain, narrow_kind) in &field_guards {
                        if self.insert_temp_field_narrow(scope_idx, *sym_idx, chain, narrow_kind) {
                            temp_field_narrows.push((*sym_idx, chain.clone(), narrow_kind.clone()));
                        }
                    }
                    // Temporarily suppress scope-level type narrowing metadata for
                    // the guard symbol so the RHS name lookup uses version_for_scope
                    // (which picks up the just-pushed filtered/stripped version) instead
                    // of the cached type_narrowed version from an outer `or` condition.
                    let saved_narrowing = guard_sym.and_then(|si| {
                        let cache_key = (scope_idx, si);
                        let cached_ver = self.narrowing.type_narrows_version_cache.remove(&cache_key);
                        let narrowed = self.narrowing.type_narrowed.get_mut(&scope_idx)
                            .and_then(|m| m.remove(&NarrowTarget::Symbol(si)));
                        if cached_ver.is_some() || narrowed.is_some() {
                            Some((cached_ver, narrowed))
                        } else {
                            None
                        }
                    });
                    // Classes proven by `x:IsObjectType("Button") and ...`, on top of
                    // what the other guards say. A read consults the recorded
                    // narrowing before the version, so one that already applies to
                    // the target (an enclosing `if`'s) gives way to this one too.
                    let class_guards = if is_and_chain {
                        self.class_chain_guards(lhs, scope_idx, Operator::And)
                    } else if is_or_chain {
                        self.class_chain_guards(lhs, scope_idx, Operator::Or)
                    } else {
                        Vec::new()
                    };
                    let mut class_pre_narrow: Vec<(SymbolIndex, usize)> = Vec::new();
                    let mut replaced_narrows: Vec<(NarrowTarget, Option<ValueType>, Option<usize>)> = Vec::new();
                    for (target, mut class) in class_guards {
                        let mut replaced_version = None;
                        match &target {
                            &NarrowTarget::Symbol(si) => {
                                if si.is_external() { continue; }
                                let v = self.ir.version_for_scope(si, scope_idx);
                                self.push_type_filter_version(si, class.clone(), scope_idx, false);
                                self.ir.mark_class_guard_version(si);
                                class_pre_narrow.push((si, v));
                                if self.get_type_narrowing(si, scope_idx).is_none() { continue; }
                                let narrowed_ver = self.sym(si).versions.len() - 1;
                                replaced_version = self.narrowing.type_narrows_version_cache.insert((scope_idx, si), narrowed_ver);
                            }
                            NarrowTarget::Field(si, chain) => {
                                class = self.field_narrowed_further(*si, chain, &class, scope_idx);
                                let r = rhs.syntax().text_range();
                                self.narrowing.condition_narrowed.entry(target.clone()).or_default()
                                    .push((u32::from(r.start()), u32::from(r.end()), class.clone()));
                            }
                        }
                        let replaced = self.narrowing.type_narrowed.entry(scope_idx).or_default().insert(target.clone(), class);
                        replaced_narrows.push((target, replaced, replaced_version));
                    }
                    // Multi-return sibling narrowing via return-only overloads.
                    // Populate scope-level tracking maps for the guard symbols so
                    // `narrow_siblings` picks up the guard kind via `narrow_kind_for`,
                    // then push `OverloadNarrow` versions onto the siblings. The
                    // post-RHS cleanup reverts every touched sibling's current version
                    // to its pre-`and` state via `push_alias_version`.
                    let mut sibling_narrow_guards: Vec<(SymbolIndex, GuardNarrow)> = Vec::new();
                    let mut guard_seen: crate::collections::HashSet<SymbolIndex> = crate::collections::HashSet::default();
                    if let Some((s, ref k)) = guard_result
                        && guard_seen.insert(s) {
                            sibling_narrow_guards.push((s, k.clone()));
                        }
                    for (s, k) in &extra_chain_guards {
                        if guard_seen.insert(*s) {
                            sibling_narrow_guards.push((*s, k.clone()));
                        }
                    }
                    let mut sibling_tracking_inserted: Vec<(SymbolIndex, bool, bool)> = Vec::new();
                    for (sym, kind) in &sibling_narrow_guards {
                        match kind {
                            GuardNarrow::StripNil => {
                                let n = self.narrowing.narrowed.entry(scope_idx).or_default().insert(NarrowTarget::Symbol(*sym));
                                if n { sibling_tracking_inserted.push((*sym, true, false)); }
                            }
                            GuardNarrow::StripFalsy => {
                                let n = self.narrowing.narrowed.entry(scope_idx).or_default().insert(NarrowTarget::Symbol(*sym));
                                let f = self.narrowing.falsy_narrowed.entry(scope_idx).or_default().insert(NarrowTarget::Symbol(*sym));
                                if f && !sym.is_external() && self.ir.symbols[sym.val()].versions.len() <= 1 {
                                    self.narrowing.falsy_narrowed_pre_reassign.insert(*sym);
                                }
                                if n || f { sibling_tracking_inserted.push((*sym, n, f)); }
                            }
                            // Type filters have no NarrowKind counterpart; skip sibling narrowing.
                            GuardNarrow::FilterTo(_) | GuardNarrow::StripType(_) => {}
                        }
                    }
                    let mut sibling_restore: Vec<(SymbolIndex, usize)> = Vec::new();
                    let mut sibling_seen: crate::collections::HashSet<SymbolIndex> = crate::collections::HashSet::default();
                    for (sym, _) in &sibling_narrow_guards {
                        // `.cloned()` releases the immutable borrow on `multi_return_siblings`
                        // so the inner body can take `&mut self` via `version_for_scope`.
                        if let Some(siblings) = self.multi_return_siblings.get(sym).cloned() {
                            for &(_, sib) in &siblings.members {
                                if sib != *sym && !sib.is_external() && sibling_seen.insert(sib) {
                                    let ver = self.ir.version_for_scope(sib, scope_idx);
                                    sibling_restore.push((sib, ver));
                                }
                            }
                        }
                    }
                    for (sym, _) in &sibling_narrow_guards {
                        self.narrow_siblings(*sym, scope_idx);
                    }
                    // Also narrow correlated locals (locals always assigned together in a
                    // branchy reassignment pattern) for each guard symbol, mirroring the
                    // if-branch narrowing path (`narrow_correlated_locals`). These share
                    // the RHS scope with the code after the `and`, so capture pre-narrow
                    // versions and tracking-map entries to restore them after the RHS.
                    let mut correlated_restore: Vec<(SymbolIndex, usize)> = Vec::new();
                    let mut correlated_tracking: Vec<SymbolIndex> = Vec::new();
                    // Reuse guard_seen for dedup: correlated siblings that are
                    // themselves guard symbols are already narrowed.
                    let coalesce_syms: crate::collections::HashSet<SymbolIndex> =
                        coalesce_pre_narrow.iter().map(|(s, _)| *s).collect();
                    for (sym, _) in &sibling_narrow_guards {
                        for sib in self.correlated_local_siblings(*sym) {
                            if sib.is_external()
                                || !guard_seen.insert(sib)
                                || coalesce_syms.contains(&sib)
                            {
                                continue;
                            }
                            let ver = self.ir.version_for_scope(sib, scope_idx);
                            // Skip siblings already narrowed by `narrow_siblings`
                            // (return-only overload path) — their OverloadNarrow
                            // version already encodes the precise correlated type.
                            let already_narrowed = self.ir.symbols[sib.val()].versions[ver]
                                .type_source
                                .is_some_and(|ts| matches!(self.ir.expr(ts), Expr::OverloadNarrow { .. }));
                            if already_narrowed {
                                continue;
                            }
                            if self.narrowing.narrowed.entry(scope_idx).or_default().insert(NarrowTarget::Symbol(sib)) {
                                correlated_tracking.push(sib);
                            }
                            self.push_strip_nil_version(sib, scope_idx);
                            correlated_restore.push((sib, ver));
                            // Mirror narrow_correlated_locals: propagate through
                            // `x = x or sib` coalesce derivations.
                            for derived in self.or_coalesce_derived(sib) {
                                if derived.is_external()
                                    || !guard_seen.insert(derived)
                                    || coalesce_syms.contains(&derived)
                                {
                                    continue;
                                }
                                let dv = self.ir.version_for_scope(derived, scope_idx);
                                if self.narrowing.narrowed.entry(scope_idx).or_default().insert(NarrowTarget::Symbol(derived)) {
                                    correlated_tracking.push(derived);
                                }
                                self.push_strip_nil_version(derived, scope_idx);
                                correlated_restore.push((derived, dv));
                            }
                        }
                    }
                    let expr_start = self.ir.exprs.len();
                    let rhs_id = self.lower_expression(rhs, scope_idx);
                    // Mark the RHS sub-tree as conditionally reached for short-circuit
                    // `and`/`or` (the RHS only evaluates when the LHS is truthy/falsy).
                    // Also handles the parser's None-wrapping shape for `a == b and c == d`
                    // (outer is `None`, rhs is BinaryExpr(And/Or)), where the entire
                    // rhs sub-tree is conditional on the LHS.
                    let rhs_is_conditional = matches!(op, Operator::And | Operator::Or)
                        || (matches!(op, Operator::None) && matches!(rhs,
                            Expression::BinaryExpression(rb)
                                if matches!(rb.kind(), Operator::And | Operator::Or)));
                    if rhs_is_conditional {
                        for eid in expr_start..self.ir.exprs.len() {
                            self.conditionally_reached_exprs.insert(ExprId(eid));
                        }
                    }
                    // Restore the narrowings the class guards replaced
                    for (target, narrowed, version) in replaced_narrows.into_iter().rev() {
                        if let NarrowTarget::Symbol(si) = target {
                            let cache = &mut self.narrowing.type_narrows_version_cache;
                            match version {
                                Some(v) => cache.insert((scope_idx, si), v),
                                None => cache.remove(&(scope_idx, si)),
                            };
                        }
                        let map = self.narrowing.type_narrowed.entry(scope_idx).or_default();
                        match narrowed {
                            Some(vt) => map.insert(target, vt),
                            None => map.remove(&target),
                        };
                    }
                    // Restore the suppressed narrowing metadata
                    if let (Some(sym_idx), Some((cached_ver, narrowed))) = (guard_sym, saved_narrowing) {
                        let cache_key = (scope_idx, sym_idx);
                        if let Some(v) = cached_ver {
                            self.narrowing.type_narrows_version_cache.insert(cache_key, v);
                        }
                        if let Some(n) = narrowed {
                            self.narrowing.type_narrowed.entry(scope_idx).or_default().insert(NarrowTarget::Symbol(sym_idx), n);
                        }
                    }
                    // Mark and-guarded call/access exprs for all field guards + bare-name.
                    {
                        for eid in expr_start..self.ir.exprs.len() {
                            let expr_id = ExprId(eid);
                            match self.ir.expr(expr_id) {
                                Expr::FunctionCall { func: callee, .. } => {
                                    let callee = *callee;
                                    for (gs, gf, _) in &field_guards {
                                        if self.ir.extract_field_chain(callee)
                                            .is_some_and(|(sym, chain)| sym == *gs && chain == *gf)
                                        {
                                            self.ir.and_guarded_call_exprs.insert(callee);
                                            break;
                                        }
                                    }
                                    if !self.ir.and_guarded_call_exprs.contains(&callee) {
                                        let mut inner = callee;
                                        loop {
                                            match self.ir.expr(inner) {
                                                Expr::StripNil(i) | Expr::StripFalsy(i) => inner = *i,
                                                Expr::AssignNarrow { inner: i, .. } => inner = *i,
                                                _ => break,
                                            }
                                        }
                                        if let Expr::SymbolRef(sym_idx, _) = self.ir.expr(inner)
                                            && (guard_sym == Some(*sym_idx)
                                                || extra_chain_guards.iter().any(|(gs, _)| *gs == *sym_idx))
                                        {
                                            self.ir.and_guarded_call_exprs.insert(callee);
                                        }
                                    }
                                }
                                Expr::FieldAccess { table, .. } | Expr::BracketIndex { table, .. } => {
                                    let table = *table;
                                    let mut guarded = false;
                                    for (gs, gf, _) in &field_guards {
                                        if self.ir.extract_field_chain(table)
                                            .is_some_and(|(sym, chain)| sym == *gs && chain == *gf)
                                        {
                                            guarded = true;
                                            break;
                                        }
                                    }
                                    if !guarded
                                        && let Some(gsi) = guard_sym
                                        && self.ir.extract_field_chain(table)
                                            .is_some_and(|(sym, _)| sym == gsi) {
                                        guarded = true;
                                    }
                                    if guarded {
                                        self.ir.and_guarded_nil_check_exprs.insert(expr_id);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    // Mark every RHS expr with the narrowed flavor mask. Callees are
                    // lowered inside the RHS too, so this covers the call entries
                    // `wrong-flavor-api` looks up. A nested guarded chain already
                    // recorded its RHS; intersect, since it runs only when both hold.
                    if and_flavor_mask != 0 {
                        let r = rhs.syntax().text_range();
                        self.ir.and_guarded_flavor_ranges.push((u32::from(r.start()), u32::from(r.end()), and_flavor_mask));
                        let effective = self.active_flavors_at(scope_idx, u32::from(r.start())) & and_flavor_mask;
                        for eid in expr_start..self.ir.exprs.len() {
                            self.ir.and_guarded_flavor_exprs.entry(ExprId(eid))
                                .and_modify(|mask| *mask &= effective)
                                .or_insert(effective);
                        }
                    }
                    // Remove temporary field narrowings so code after `and` sees the un-narrowed types
                    for (sym_idx, chain, narrow_kind) in &temp_field_narrows {
                        let key = NarrowTarget::Field(*sym_idx, chain.clone());
                        if !matches!(narrow_kind, GuardNarrow::StripType(_))
                            && let Some(set) = self.narrowing.narrowed.get_mut(&scope_idx)
                        {
                            set.remove(&key);
                        }
                        match narrow_kind {
                            GuardNarrow::StripFalsy => {
                                if let Some(set) = self.narrowing.falsy_narrowed.get_mut(&scope_idx) {
                                    set.remove(&key);
                                }
                            }
                            GuardNarrow::FilterTo(_) => {
                                if let Some(map) = self.narrowing.type_narrowed.get_mut(&scope_idx) {
                                    map.remove(&key);
                                }
                            }
                            GuardNarrow::StripType(_) => {
                                if let Some(map) = self.narrowing.type_stripped.get_mut(&scope_idx) {
                                    map.remove(&key);
                                }
                            }
                            GuardNarrow::StripNil => {}
                        }
                    }
                    // Remove sibling-narrowing tracking map entries (scoped to RHS)
                    for (sym, in_narrowed, in_falsy) in sibling_tracking_inserted.iter().rev() {
                        if *in_falsy
                            && let Some(set) = self.narrowing.falsy_narrowed.get_mut(&scope_idx) { set.remove(&NarrowTarget::Symbol(*sym)); }
                        if *in_narrowed
                            && let Some(set) = self.narrowing.narrowed.get_mut(&scope_idx) { set.remove(&NarrowTarget::Symbol(*sym)); }
                    }
                    // Restore sibling versions for siblings that received OverloadNarrow.
                    // The base is the pre-narrow version captured before `narrow_siblings`.
                    // Only push a restore when a new version was actually added.
                    for (sib, pre_ver) in sibling_restore.iter().rev() {
                        if self.ir.symbols[sib.val()].versions.len() > *pre_ver + 1 {
                            self.ir.push_alias_version(*sib, *pre_ver, scope_idx);
                        }
                    }
                    // Remove correlated-local narrowing tracking and restore versions.
                    for sym in correlated_tracking.iter().rev() {
                        if let Some(set) = self.narrowing.narrowed.get_mut(&scope_idx) {
                            set.remove(&NarrowTarget::Symbol(*sym));
                        }
                    }
                    for (sym, pre_ver) in correlated_restore.iter().rev() {
                        if self.ir.symbols[sym.val()].versions.len() > *pre_ver + 1 {
                            self.ir.push_alias_version(*sym, *pre_ver, scope_idx);
                        }
                    }
                    // Restore original versions so code after `and` sees the un-narrowed types
                    // Restore or-coalesce derived narrowings first (reverse order)
                    for (sym_idx, ver) in coalesce_pre_narrow.iter().rev() {
                        self.ir.push_alias_version(*sym_idx, *ver, scope_idx);
                    }
                    // Restore class guards (reverse order). Not a write: a branch
                    // that only guards `x` for one condition leaves `x` as it was.
                    for (sym_idx, ver) in class_pre_narrow.iter().rev() {
                        self.ir.push_alias_version(*sym_idx, *ver, scope_idx);
                        let restored = self.sym(*sym_idx).versions.len() - 1;
                        self.ir.mark_narrowing_only_version(*sym_idx, restored);
                    }
                    // Restore extra chain guards (reverse order)
                    for (sym_idx, ver) in extra_pre_narrow.iter().rev() {
                        self.ir.push_alias_version(*sym_idx, *ver, scope_idx);
                    }
                    // Restore primary guard
                    if let (Some(sym_idx), Some(ver)) = (guard_sym, pre_narrow_ver) {
                        self.ir.push_alias_version(sym_idx, ver, scope_idx);
                    }
                    // Restore assert-implication consequents (reverse order)
                    for (sym_idx, ver) in impl_pre_narrow.iter().rev() {
                        self.ir.push_alias_version(*sym_idx, *ver, scope_idx);
                    }
                    let expr_id = self.ir.push_expr(Expr::BinaryOp { op, lhs: lhs_id, rhs: rhs_id });
                    // Track binary-op sites for diagnostics:
                    //   invalid-op: arithmetic, concatenation, ordered comparison
                    //   redundant-or/redundant-and: logical or/and
                    // Equality (== / ~=) is also recorded — no built-in diagnostic
                    // consumes it, but the plugin query layer needs the comparison's
                    // real source range (SymbolRef/Literal operands carry none).
                    if op.is_arithmetic() || op == Operator::Concatenate
                        || matches!(op, Operator::LessThan | Operator::GreaterThan | Operator::LessThanOrEquals | Operator::GreaterThanOrEquals)
                        || matches!(op, Operator::Or | Operator::And)
                        || matches!(op, Operator::Equals | Operator::NotEquals)
                    {
                        let r = b.syntax().text_range();
                        let op_r = b.op_token_range().unwrap_or_else(|| {
                            debug_assert!(false, "BinaryExpression missing op token");
                            r
                        });
                        self.ir.binary_op_sites.push(super::BinaryOpSite {
                            expr_id,
                            expr_start: u32::from(r.start()),
                            expr_end: u32::from(r.end()),
                            op_start: u32::from(op_r.start()),
                            op_end: u32::from(op_r.end()),
                        });
                    }
                    expr_id
                } else {
                    self.ir.push_expr(Expr::Unknown)
                }
            }
            Expression::UnaryExpression(u) => {
                let terms = u.get_terms();
                if let Some(operand) = terms.first() {
                    let operand_id = self.lower_expression(operand, scope_idx);
                    let op = u.kind();
                    let expr_id = self.ir.push_expr(Expr::UnaryOp { op, operand: operand_id });
                    // Track length (`invalid-op`, `need-check-nil`), negation
                    // (`secret-arithmetic`), and `not` (`secret-condition`) sites.
                    if matches!(op, Operator::ArrayLength | Operator::Subtract | Operator::Not) {
                        let r = u.syntax().text_range();
                        self.ir.unary_op_sites.push((expr_id, u32::from(r.start()), u32::from(r.end())));
                    }
                    // Store negated number literal for hover display (e.g. `-1`).
                    if op == Operator::Subtract
                        && let Some(num) = self.ir.number_literals.get(&operand_id).cloned()
                    {
                        self.ir.number_literals.insert(expr_id, format!("-{}", num));
                    }
                    expr_id
                } else {
                    self.ir.push_expr(Expr::Unknown)
                }
            }
            Expression::GroupedExpression(g) => {
                if let Some(inner) = g.get_expression() {
                    let inner_id = self.lower_expression(&inner, scope_idx);
                    self.ir.push_expr(Expr::Grouped(inner_id))
                } else {
                    self.ir.push_expr(Expr::Unknown)
                }
            }
            Expression::FunctionCall(call) => {
                self.lower_function_call(call, scope_idx, 0, false)
            }
            Expression::Function(func) => {
                let new_scope_idx = self.insert_function_definition(func, scope_idx, false);
                let func_idx = FunctionIndex(self.ir.functions.len() - 1);
                let annotation_node = func.syntax().parent()
                    .filter(|p| p.kind() == SyntaxKind::Field)
                    .or_else(|| {
                        let parent = func.syntax().parent()?;
                        // Inline function as a call argument: walk up to the call statement.
                        // Only apply when this is the sole FunctionDefinition among the args
                        // to avoid ambiguity with multiple callbacks.
                        if parent.kind() == SyntaxKind::ArgumentList {
                            let call = parent.parent()?;
                            if !matches!(call.kind(), SyntaxKind::FunctionCall | SyntaxKind::MethodCall) {
                                return None;
                            }
                            // Only use statement-level calls (parent is Block)
                            if call.parent()?.kind() != SyntaxKind::Block {
                                return None;
                            }
                            // Skip if multiple function arguments exist (ambiguous)
                            let fn_arg_count = parent.children()
                                .filter(|c| c.kind() == SyntaxKind::FunctionDefinition)
                                .count();
                            if fn_arg_count != 1 {
                                return None;
                            }
                            return Some(call);
                        }
                        if parent.kind() != SyntaxKind::BinaryExpression {
                            return None;
                        }
                        let mut n = Some(parent);
                        while let Some(ref p) = n {
                            match p.kind() {
                                SyntaxKind::BinaryExpression => { n = p.parent(); }
                                SyntaxKind::ExpressionList => {
                                    let stmt = p.parent()?;
                                    if matches!(stmt.kind(), SyntaxKind::AssignStatement | SyntaxKind::LocalAssignStatement) {
                                        return Some(stmt);
                                    }
                                    break;
                                }
                                SyntaxKind::Field => { return n; }
                                _ => break,
                            }
                        }
                        None
                    })
                    .unwrap_or_else(|| func.syntax());
                self.apply_annotations(func_idx, scope_idx, annotation_node);
                let expr_id = self.ir.push_expr(Expr::FunctionDef(func_idx));
                if let Some(inner_block) = func.block() {
                    self.pending_blocks.push((inner_block.syntax().id, new_scope_idx, Some(func_idx)));
                }
                expr_id
            }
            Expression::TableConstructor(tc) => {
                let mut fields: HashMap<String, FieldInfo> = HashMap::default();
                let mut array_fields = Vec::new();
                let mut bracket_fields: Vec<(ExprId, ExprId)> = Vec::new();
                let mut named_entries: Vec<(String, ExprId)> = Vec::new();
                for field in tc.fields() {
                    match field.kind() {
                        Some(FieldKind::Named { name, value }) => {
                            let mut expr_id = self.lower_expression(&value, scope_idx);
                            // Check for @class annotation above this constructor field.
                            // Links the inner table constructor to the prescan-registered
                            // class table, mirroring the top-level assignment logic in
                            // build_ir.rs for `---@class Foo\nlocal x = {}`.
                            if let Some(class_table_idx) = crate::annotations::extract_class_from_field_comments(field.syntax())
                                .and_then(|(_, offset)| self.ir.class_table_by_offset.get(&offset).copied())
                                .filter(|idx| !idx.is_external())
                            {
                                if let Some(rhs_table_idx) = self.ir.find_table_index(expr_id)
                                    && rhs_table_idx != class_table_idx && !rhs_table_idx.is_external()
                                {
                                    self.merge_runtime_fields_into_class(class_table_idx, rhs_table_idx);
                                }
                                expr_id = self.ir.push_expr(Expr::Literal(
                                    ValueType::Table(Some(class_table_idx))
                                ));
                            }
                            // Check for inline ---@type annotation after the field
                            // Also check inside table constructor opening: `{ ---@type Foo ... }`
                            let inline_type = Self::extract_inline_type(field.syntax())
                                .or_else(|| {
                                    if let Expression::TableConstructor(tc) = &value {
                                        Self::extract_table_constructor_type(tc.syntax())
                                    } else {
                                        None
                                    }
                                });
                            let annotation_text = inline_type.as_ref()
                                .map(crate::annotations::format_annotation_type);
                            let annotation_type_raw = inline_type.clone();
                            let inline_is_lateinit = annotation_type_raw.as_ref().is_some_and(|at| matches!(at, AnnotationType::NonNil(_)));
                            let annotation = inline_type
                                .and_then(|at| self.resolve_declared_annotation_gen(&at, &[]));
                            let annotation_text = if annotation.is_some() { annotation_text } else { None };
                            // Widen a bare boolean-literal field value to the generic
                            // `boolean`, mirroring how numeric/string literals are already
                            // widened at lowering (an inferred table field is mutable, so
                            // `{ok = true}` is `{ok: boolean}`). This lets structurally
                            // identical constructors converge in a union instead of
                            // surfacing as `{ok: true} | {ok: false}`. Skipped when the
                            // field carries an explicit `---@type` or an `@as` cast — either
                            // is a deliberate assertion that the literal type is intended.
                            if let Expr::Literal(ValueType::Boolean(Some(bool_lit))) = *self.ir.expr(expr_id)
                                && annotation.is_none()
                                && Self::extract_inline_as(value.syntax()).is_none()
                            {
                                expr_id = self.ir.push_expr(Expr::Literal(ValueType::Boolean(None)));
                                // Preserve the pre-widening value so a literal
                                // field target (`{ok: true}`) can still be
                                // checked precisely against the widened field.
                                self.ir.boolean_literals.insert(expr_id, bool_lit);
                            }
                            let vis = crate::annotations::default_visibility_for_name(&name, self.implicit_protected_prefix);
                            let field_range = field.syntax().text_range();
                            named_entries.push((name.clone(), expr_id));
                            fields.insert(name, FieldInfo {
                                expr: expr_id,
                                extra_exprs: Vec::new(),
                                visibility: vis,
                                annotation,
                                annotation_text,
                                annotation_type_raw,
                                lateinit: inline_is_lateinit,
                                def_range: Some((u32::from(field_range.start()), u32::from(field_range.end()))),
                                flavor_guard: 0,
                                description: None,
                                from_scan: false,
                            });
                        }
                        Some(FieldKind::Positional(value)) => {
                            let expr_id = self.lower_expression(&value, scope_idx);
                            array_fields.push(expr_id);
                        }
                        None => {
                            // Bracket-keyed field: [expr] = value
                            // Lower key and value expressions, tracking the pair for
                            // table<K,V> type inference. Try Expression::cast on all
                            // children (handles Literal, Identifier, Expression, etc.).
                            let mut lowered = Vec::new();
                            let mut key_range = None;
                            for child in field.syntax().children() {
                                if let Some(expr) = Expression::cast(child) {
                                    if lowered.is_empty() {
                                        let r = child.text_range();
                                        key_range = Some((u32::from(r.start()), u32::from(r.end())));
                                    }
                                    lowered.push(self.lower_expression(&expr, scope_idx));
                                }
                            }
                            // Track bracket-index site for nil-index diagnostic.
                            if let (Some((start, end)), Some(&key_id)) = (key_range, lowered.first()) {
                                self.ir.bracket_index_sites.push((key_id, start, end));
                            }
                            if lowered.len() == 2 {
                                // String-literal keys also produce named fields (like `a = v`)
                                if let Some(key_name) = self.ir.string_literals.get(&lowered[0]).cloned() {
                                    let vis = crate::annotations::default_visibility_for_name(&key_name, self.implicit_protected_prefix);
                                    // A boolean literal widened, as a named entry's is.
                                    let mut value_id = lowered[1];
                                    if let Expr::Literal(ValueType::Boolean(Some(bool_lit))) = *self.ir.expr(value_id)
                                        && Self::extract_inline_as(field.syntax()).is_none()
                                        && !fields.contains_key(&key_name)
                                    {
                                        value_id = self.ir.push_expr(Expr::Literal(ValueType::Boolean(None)));
                                        self.ir.boolean_literals.insert(value_id, bool_lit);
                                    }
                                    fields.entry(key_name).or_insert(FieldInfo {
                                        expr: value_id,
                                        extra_exprs: Vec::new(),
                                        visibility: vis,
                                        annotation: None,
                                        annotation_text: None,
                                        annotation_type_raw: None,
                                        lateinit: false,
                                        def_range: None,
                                        flavor_guard: 0,
                                        description: None,
                                        from_scan: false,
                                    });
                                }
                                bracket_fields.push((lowered[0], lowered[1]));
                            }
                        }
                    }
                }
                // `["k"] = v` makes the table a map, whose `k = v` entries are keyed
                // the same way: they are elements too.
                if bracket_fields.iter().any(|(key, _)| self.ir.string_literals.contains_key(key)) {
                    for (name, value) in named_entries {
                        let key = self.ir.push_expr(Expr::Literal(ValueType::String(None)));
                        self.ir.string_literals.insert(key, name);
                        bracket_fields.push((key, value));
                    }
                }
                // Infer key_type/value_type from bracket fields (and array fields)
                let (key_type, value_type) = Self::infer_table_map_type(
                    &self.ir.exprs, &bracket_fields, &array_fields,
                );
                let table_idx = TableIndex(self.ir.tables.len());
                let needs_deferred = !bracket_fields.is_empty() || (key_type.is_none() && !array_fields.is_empty());
                let constructor_bracket_count = bracket_fields.len();
                let constructor_field_count = fields.len();
                self.ir.tables.push(TableInfo {
                    fields, array_fields, key_type, value_type, constructor_bracket_count, constructor_field_count, ..Default::default()
                });
                if needs_deferred {
                    self.ir.bracket_key_fields.insert(table_idx, bracket_fields);
                }
                let r = tc.syntax().text_range();
                self.ir.table_ranges.insert((u32::from(r.start()), u32::from(r.end())), table_idx);
                self.ir.push_expr(Expr::TableConstructor(table_idx))
            }
            Expression::VarArgs(_) => {
                let eid = self.ir.push_expr(Expr::VarArgs(0, self.current_func_id.is_none()));
                self.ir.varargs_scope.insert(eid, scope_idx);
                eid
            }
        }
    }

    /// Temporarily record a field-chain guard for an `and`/`or` right-hand side.
    /// Returns whether it took a new entry, so the caller removes exactly what it
    /// added. A `StripType` guard proves nothing about nil.
    fn insert_temp_field_narrow(&mut self, scope_idx: ScopeIndex, sym_idx: SymbolIndex, chain: &[String], narrow_kind: &GuardNarrow) -> bool {
        let key = NarrowTarget::Field(sym_idx, chain.to_vec());
        if let GuardNarrow::StripType(vt) = narrow_kind {
            let map = self.narrowing.type_stripped.entry(scope_idx).or_default();
            if map.contains_key(&key) {
                return false;
            }
            map.insert(key, vt.clone());
            return true;
        }
        let inserted = self.narrowing.narrowed.entry(scope_idx).or_default().insert(key.clone());
        if inserted {
            match narrow_kind {
                GuardNarrow::StripFalsy => {
                    self.narrowing.falsy_narrowed.entry(scope_idx).or_default().insert(key);
                }
                GuardNarrow::FilterTo(vt) => {
                    self.narrowing.type_narrowed.entry(scope_idx).or_default().insert(key, vt.clone());
                }
                GuardNarrow::StripNil | GuardNarrow::StripType(_) => {}
            }
        }
        inserted
    }

    // ── Parser2 split-identifier handlers ──────────────────────────────────────

    /// Handle a bare NameRef node (simple name reference like `x`).
    /// Extracts the full type narrowing + undefined-global logic from the old
    /// `name_tokens.first()` branch.
    fn lower_name_ref(&mut self, name: &str, node: SyntaxNode<'_>, scope_idx: ScopeIndex) -> ExprId {
        // Get the Name token for range tracking
        let name_token = node.children_with_tokens()
            .filter_map(|c| c.into_token())
            .find(|t| t.kind() == SyntaxKind::Name);

        let Some(token) = name_token else {
            return self.ir.push_expr(Expr::Unknown);
        };

        if let Some(symbol_idx) = self.get_symbol(&SymbolIdentifier::Name(name.to_string()), scope_idx) {
            // Check for scope-level type narrowing (from @type-narrows or type() guards).
            let (version_idx, inline_type_filter) = if !self.is_narrowing_overridden(symbol_idx, scope_idx) {
                let narrowed = self.get_type_narrowing(symbol_idx, scope_idx).cloned();
                let filtered = self.get_type_filtering(symbol_idx, scope_idx).cloned();
                match (narrowed, filtered) {
                    (Some(narrowed), filtered) => {
                        let cache_key = (scope_idx, symbol_idx);
                        if let Some(&cached_ver) = self.narrowing.type_narrows_version_cache.get(&cache_key) {
                            (cached_ver, None)
                        } else {
                            let narrowed = match filtered {
                                Some(guard) => self.ir.filter_type(&narrowed, &guard),
                                None => narrowed,
                            };
                            if matches!(narrowed, ValueType::Table(Some(_))) {
                                // A class guard: the value may already be a subclass.
                                self.push_type_filter_version(symbol_idx, narrowed, scope_idx, false);
                                self.ir.mark_class_guard_version(symbol_idx);
                            } else {
                                self.push_type_narrowed_version(symbol_idx, narrowed, scope_idx);
                            }
                            let ver = self.sym(symbol_idx).versions.len() - 1;
                            self.ir.mark_narrowing_only_version(symbol_idx, ver);
                            self.narrowing.type_narrows_version_cache.insert(cache_key, ver);
                            (ver, None)
                        }
                    }
                    (None, Some(guard)) => {
                        // Don't push a version — wrap the expression in TypeFilter
                        // inline instead. Hover display is handled by
                        // narrow_type_for_display which consults
                        // type_filtered_symbols independently, so an inline wrap
                        // suffices and keeps the version list shorter.
                        // (Historically this also avoided a parent-scope leak via
                        // version_for_scope's descendant visibility; the leak is
                        // now blocked centrally by is_narrowing_only_version, so
                        // the inline wrap here is belt-and-braces on that front.)
                        let ver = self.ir.version_for_scope(symbol_idx, scope_idx);
                        (ver, Some(guard))
                    }
                    (None, None) => {
                        (self.ir.version_for_scope(symbol_idx, scope_idx), None)
                    }
                }
            } else {
                (self.ir.version_for_scope(symbol_idx, scope_idx), None)
            };
            self.referenced_symbols.insert(symbol_idx);
            let tok_start = u32::from(token.text_range().start());
            self.symbol_version_at.insert(tok_start, version_idx);
            let sym_ref = self.ir.push_expr(Expr::SymbolRef(symbol_idx, version_idx));
            self.sym_ref_sites.entry(symbol_idx).or_default().push((sym_ref, tok_start));
            let narrowed = if !self.is_narrowing_overridden(symbol_idx, scope_idx) {
                if self.is_symbol_falsy_narrowed(symbol_idx, scope_idx) {
                    self.ir.push_expr(Expr::StripFalsy(sym_ref))
                } else if self.is_symbol_narrowed(symbol_idx, scope_idx) {
                    self.ir.push_expr(Expr::StripNil(sym_ref))
                } else if self.is_symbol_truthy_narrowed(symbol_idx, scope_idx) {
                    self.ir.push_expr(Expr::StripTruthy(sym_ref))
                } else {
                    sym_ref
                }
            } else {
                sym_ref
            };
            if let Some(guard) = inline_type_filter {
                self.ir.push_expr(Expr::TypeFilter(narrowed, guard))
            } else {
                narrowed
            }
        } else {
            self.ir.push_expr(Expr::Unknown)
        }
    }

    /// Handle a DotAccess node (`expr.field` or `expr.field1.field2`).
    /// Recursively lowers the base expression (first child node) and chains
    /// field accesses for each Name token after a Dot.
    /// Special case: `_G.field` is treated as global variable access.
    fn lower_dot_access(&mut self, node: SyntaxNode<'_>, scope_idx: ScopeIndex) -> ExprId {
        // Check for _G.field pattern — redirect to global resolution
        if let Some(base_node) = node.children().next()
            && Self::is_g_name_ref(&base_node) && self.is_g_external(scope_idx) {
                let mut seen_dot = false;
                let field_token = node.children_with_tokens().find_map(|c| {
                    match &c {
                        NodeOrToken::Token(t) if t.kind() == SyntaxKind::Dot => { seen_dot = true; None }
                        NodeOrToken::Token(t) if seen_dot && t.kind() == SyntaxKind::Name => Some(*t),
                        _ => None,
                    }
                });
                if let Some(ft) = field_token {
                    let token_start = u32::from(ft.text_range().start());
                    return self.resolve_global_ref(ft.text(), token_start, scope_idx);
                }
            }

        // Lower base expression (first child that casts to Expression)
        // Special-case: select(2, ...).field → treat base as addon namespace table
        let base_expr_id = if let Some(base_node) = node.children().next() {
            match Expression::cast(base_node) {
                Some(ref expr @ Expression::FunctionCall(_)) => {
                    // `select(2, ...).field` resolves to the addon namespace table
                    // only at file scope, where `...` is WoW's (addonName, addonTable)
                    // vararg. Inside a function, `...` is the function's own varargs.
                    if let Some(2) = crate::annotations::is_select_varargs(expr)
                        && self.current_func_id.is_none() {
                        let table_idx = self.ir.push_addon_ns_view();
                        self.ir.push_expr(Expr::TableConstructor(table_idx))
                    } else {
                        self.lower_expression(expr, scope_idx)
                    }
                }
                Some(expr) => self.lower_expression(&expr, scope_idx),
                None => self.ir.push_expr(Expr::Unknown),
            }
        } else {
            self.ir.push_expr(Expr::Unknown)
        };

        // Get field name (direct Name token child, after the Dot)
        let mut seen_dot = false;
        let field_name = node.children_with_tokens().find_map(|c| {
            match &c {
                NodeOrToken::Token(t) if t.kind() == SyntaxKind::Dot => { seen_dot = true; None }
                NodeOrToken::Token(t) if seen_dot && t.kind() == SyntaxKind::Name => Some(*t),
                _ => None,
            }
        });

        if let Some(field_token) = field_name {
            if let Some(base_node) = node.children().next() {
                self.record_access(base_expr_id, base_node, AccessKind::Index);
            }
            let r = field_token.text_range();
            let expr_id = self.ir.push_expr(Expr::FieldAccess {
                table: base_expr_id,
                field: field_token.text().to_string(),
                field_range: Some((u32::from(r.start()), u32::from(r.end()))),
            });
            // Check for field-chain narrowing (e.g. `if self.field then` or
            // `if self._state.field then` for multi-level chains).
            // Build the full chain from root symbol through all intermediate fields.
            if let Some((sym_idx, mut chain)) = self.ir.extract_field_chain(base_expr_id) {
                chain.push(field_token.text().to_string());
                if let Some(guard_vt) = self.get_field_type_narrowing(sym_idx, &chain, scope_idx).cloned() {
                    return self.ir.push_expr(Expr::TypeFilter(expr_id, guard_vt));
                } else if let Some(strip_vt) = self.get_field_type_stripping(sym_idx, &chain, scope_idx).cloned() {
                    let stripped = self.ir.push_expr(Expr::CastRemove(expr_id, strip_vt));
                    // Also apply falsy/nil narrowing if both are active (e.g. elseif chain
                    // strips literals AND the final branch has a truthiness guard).
                    if self.is_field_falsy_narrowed(sym_idx, &chain, scope_idx) {
                        return self.ir.push_expr(Expr::StripFalsy(stripped));
                    } else if self.is_field_chain_narrowed(sym_idx, &chain, scope_idx) {
                        return self.ir.push_expr(Expr::StripNil(stripped));
                    }
                    return stripped;
                } else if self.is_field_falsy_narrowed(sym_idx, &chain, scope_idx) {
                    return self.ir.push_expr(Expr::StripFalsy(expr_id));
                } else if self.is_field_chain_narrowed(sym_idx, &chain, scope_idx) {
                    return self.ir.push_expr(Expr::StripNil(expr_id));
                } else if let Some(rhs_id) = self.get_field_assignment_narrow_rhs(sym_idx, &chain, scope_idx) {
                    return self.ir.push_expr(Expr::AssignNarrow { inner: expr_id, rhs: rhs_id });
                }
            }
            expr_id
        } else {
            base_expr_id
        }
    }

    /// Check if a syntax node is a NameRef for `_G`.
    fn is_g_name_ref(node: &SyntaxNode<'_>) -> bool {
        node.kind() == SyntaxKind::NameRef
            && node.children_with_tokens()
                .filter_map(|c| c.into_token())
                .any(|t| t.kind() == SyntaxKind::Name && t.text() == "_G")
    }

    /// Resolve a global name reference, used for `_G["name"]` and `_G.name` patterns.
    /// Returns SymbolRef if found, Unknown otherwise (no undefined-global diagnostic).
    fn resolve_global_ref(&mut self, name: &str, name_token_start: u32, scope_idx: ScopeIndex) -> ExprId {
        // Mark _G as referenced
        if let Some(g_sym) = self.get_symbol(&SymbolIdentifier::Name("_G".to_string()), scope_idx) {
            self.referenced_symbols.insert(g_sym);
        }
        if let Some(symbol_idx) = self.get_symbol(&SymbolIdentifier::Name(name.to_string()), scope_idx) {
            self.referenced_symbols.insert(symbol_idx);
            let version_idx = self.ir.version_for_scope(symbol_idx, scope_idx);
            self.symbol_version_at.insert(name_token_start, version_idx);
            let sym_ref = self.ir.push_expr(Expr::SymbolRef(symbol_idx, version_idx));
            self.sym_ref_sites.entry(symbol_idx).or_default().push((sym_ref, name_token_start));
            sym_ref
        } else {
            self.ir.push_expr(Expr::Unknown)
        }
    }

    /// Check if `_G` refers to the external (built-in) global environment table,
    /// not a locally shadowed variable.
    pub(super) fn is_g_external(&self, scope_idx: ScopeIndex) -> bool {
        self.get_symbol(&SymbolIdentifier::Name("_G".to_string()), scope_idx)
            .is_some_and(|idx| idx.is_external())
    }

    /// Handle a BracketAccess node (`expr[key]`).
    /// Lowers the base and key expressions, producing a BracketIndex IR node.
    /// Special case: `_G[key]` is treated as global variable access.
    fn lower_bracket_access(&mut self, node: SyntaxNode<'_>, scope_idx: ScopeIndex) -> ExprId {
        let mut children = node.children();
        let base_node = children.next();
        let key_node = children.next();

        // Check for _G[key] pattern — treat as global variable access
        if let Some(ref bn) = base_node
            && Self::is_g_name_ref(bn) && self.is_g_external(scope_idx) {
                if let Some(key_str) = crate::ast::extract_bracket_string_key(node) {
                    // _G["foo"] → resolve as global "foo"
                    let token_start = key_node.as_ref()
                        .map(|kn| u32::from(kn.text_range().start()))
                        .unwrap_or(0);
                    return self.resolve_global_ref(&key_str, token_start, scope_idx);
                }
                // Dynamic key — lower key expression for reference tracking, return Unknown
                if let Some(kn) = key_node
                    && let Some(expr) = Expression::cast(kn) {
                        self.lower_expression(&expr, scope_idx);
                    }
                if let Some(g_sym) = self.get_symbol(&SymbolIdentifier::Name("_G".to_string()), scope_idx) {
                    self.referenced_symbols.insert(g_sym);
                }
                return self.ir.push_expr(Expr::Unknown);
            }

        // base_range is captured from base_node before it is consumed by lower_expression below.
        let base_range = base_node.as_ref().map(|bn| {
            let r = bn.text_range();
            (u32::from(r.start()), u32::from(r.end()))
        });
        let base = base_node.and_then(Expression::cast)
            .map(|e| self.lower_expression(&e, scope_idx))
            .unwrap_or_else(|| self.ir.push_expr(Expr::Unknown));
        if let Some(base_node) = base_node {
            self.record_access(base, base_node, AccessKind::Index);
        }

        let key_range = key_node.as_ref().map(|kn| {
            let r = kn.text_range();
            (u32::from(r.start()), u32::from(r.end()))
        });
        let key = key_node.and_then(Expression::cast)
            .map(|e| self.lower_expression(&e, scope_idx))
            .unwrap_or_else(|| self.ir.push_expr(Expr::Unknown));

        // Track bracket-index site for nil-index diagnostic.
        if let Some((start, end)) = key_range {
            self.ir.bracket_index_sites.push((key, start, end));
        }

        let literal_key = crate::ast::extract_bracket_literal_key(node);

        // Determine the field name for narrowing lookup: literal key or simple variable name
        let narrowing_field_name = literal_key.clone().or_else(|| {
            if let Expr::SymbolRef(sym_idx, _) = self.ir.expr(key)
                && let SymbolIdentifier::Name(name) = &self.ir.sym(*sym_idx).id {
                    return Some(name.clone());
                }
            None
        });

        // Push BracketIndex now so we have its expr_id for and-guard suppression tracking.
        let bracket_expr = self.ir.push_expr(Expr::BracketIndex { table: base, key, literal_key });
        if let Some((start, end)) = base_range {
            self.ir.bracket_table_sites.push((bracket_expr, base, start, end));
        }

        if let Some(ref field_name) = narrowing_field_name
            && let Some((sym_idx, mut chain)) = self.ir.extract_field_chain(base) {
                chain.push(field_name.clone());
                if let Some(guard_vt) = self.get_field_type_narrowing(sym_idx, &chain, scope_idx).cloned() {
                    return self.ir.push_expr(Expr::TypeFilter(bracket_expr, guard_vt));
                } else if let Some(strip_vt) = self.get_field_type_stripping(sym_idx, &chain, scope_idx).cloned() {
                    let stripped = self.ir.push_expr(Expr::CastRemove(bracket_expr, strip_vt));
                    if self.is_field_falsy_narrowed(sym_idx, &chain, scope_idx) {
                        return self.ir.push_expr(Expr::StripFalsy(stripped));
                    } else if self.is_field_chain_narrowed(sym_idx, &chain, scope_idx) {
                        return self.ir.push_expr(Expr::StripNil(stripped));
                    }
                    return stripped;
                } else if self.is_field_falsy_narrowed(sym_idx, &chain, scope_idx) {
                    return self.ir.push_expr(Expr::StripFalsy(bracket_expr));
                } else if self.is_field_chain_narrowed(sym_idx, &chain, scope_idx) {
                    return self.ir.push_expr(Expr::StripNil(bracket_expr));
                } else if let Some(rhs_id) = self.get_field_assignment_narrow_rhs(sym_idx, &chain, scope_idx) {
                    return self.ir.push_expr(Expr::AssignNarrow { inner: bracket_expr, rhs: rhs_id });
                }
                return bracket_expr;
            }
        bracket_expr
    }

    /// Lower a MethodCall node when used as a callee identifier (inside lower_function_call).
    /// Returns FieldAccess(base_result, method_name) — the callee expression only.
    /// The base expression is fully lowered (including nested calls), so chained
    /// method calls like `obj:A("x"):B("y")` resolve correctly:
    /// - Base `obj:A("x")` is lowered as a complete FunctionCall
    /// - Method name "B" becomes a FieldAccess on that result
    fn lower_method_call_as_callee(&mut self, node: SyntaxNode<'_>, scope_idx: ScopeIndex) -> ExprId {
        // Lower the base expression (first child node).
        // For chained calls, this is another MethodCall which will be fully lowered
        // as a FunctionCall through Expression::cast → lower_expression.
        let base_node = node.children().next();
        let base = base_node
            .and_then(Expression::cast)
            .map(|e| self.lower_expression(&e, scope_idx))
            .unwrap_or_else(|| self.ir.push_expr(Expr::Unknown));
        if let Some(base_node) = base_node {
            self.record_access(base, base_node, AccessKind::Method);
        }

        // Find the method Name token (the one after Colon)
        let mut seen_colon = false;
        let method_token = node.children_with_tokens().find_map(|c| {
            match &c {
                NodeOrToken::Token(t) if t.kind() == SyntaxKind::Colon => { seen_colon = true; None }
                NodeOrToken::Token(t) if seen_colon && t.kind() == SyntaxKind::Name => Some(*t),
                _ => None,
            }
        });

        if let Some(method_token) = method_token {
            let r = method_token.text_range();
            let callee = self.ir.push_expr(Expr::FieldAccess {
                table: base,
                field: method_token.text().to_string(),
                field_range: Some((u32::from(r.start()), u32::from(r.end()))),
            });
            if let Some((sym_idx, mut chain)) = self.ir.extract_field_chain(base) {
                chain.push(method_token.text().to_string());
                if let Some(rhs) = self.get_field_assignment_narrow_rhs(sym_idx, &chain, scope_idx) {
                    self.ir.assigned_method_callees.insert(callee, rhs);
                }
            }
            callee
        } else {
            base
        }
    }

    /// Infer key_type/value_type from bracket-keyed and positional fields in a
    /// table constructor. Only resolves literal types at Phase 1; non-literal
    /// expressions are deferred to Phase 2 via `infer_bracket_field_types()`.
    fn infer_table_map_type(
        exprs: &[Expr],
        bracket_fields: &[(ExprId, ExprId)],
        array_fields: &[ExprId],
    ) -> (Option<ValueType>, Option<ValueType>) {
        if bracket_fields.is_empty() && array_fields.is_empty() {
            return (None, None);
        }

        let mut key_types: Vec<ValueType> = Vec::new();
        let mut val_types: Vec<ValueType> = Vec::new();
        let mut all_resolved = true;

        // Collect types from bracket-keyed fields
        for &(key_expr, val_expr) in bracket_fields {
            if let Some(kt) = Self::literal_type_of(&exprs[key_expr.val()]) {
                if !key_types.contains(&kt) { key_types.push(kt); }
            } else {
                all_resolved = false;
            }
            if let Some(vt) = Self::literal_type_of(&exprs[val_expr.val()]) {
                if !val_types.contains(&vt) { val_types.push(vt); }
            } else {
                all_resolved = false;
            }
        }

        // Collect types from positional (array) fields
        if !array_fields.is_empty() {
            if !key_types.contains(&ValueType::Number) {
                key_types.push(ValueType::Number);
            }
            for &af in array_fields {
                if let Some(vt) = Self::literal_type_of(&exprs[af.val()]) {
                    if !val_types.contains(&vt) { val_types.push(vt); }
                } else {
                    all_resolved = false;
                }
            }
        }

        // Only set types if all expressions resolved to known literal types
        if !all_resolved || key_types.is_empty() || val_types.is_empty() {
            return (None, None);
        }

        let key = if key_types.len() == 1 { key_types.pop().unwrap() }
                  else { ValueType::make_union(key_types) };
        let val = if val_types.len() == 1 { val_types.pop().unwrap() }
                  else { ValueType::make_union(val_types) };
        (Some(key), Some(val))
    }

    /// Get the broad type of a literal expression (stripping specific values).
    fn literal_type_of(expr: &Expr) -> Option<ValueType> {
        match expr {
            Expr::Literal(ValueType::String(_)) => Some(ValueType::String(None)),
            Expr::Literal(ValueType::Number) => Some(ValueType::Number),
            Expr::Literal(ValueType::Boolean(_)) => Some(ValueType::Boolean(None)),
            Expr::Literal(ValueType::Nil) => Some(ValueType::Nil),
            _ => None,
        }
    }

    /// Minimum call chain depth to trigger iterative lowering (avoids stack
    /// overflow in debug builds for long builder chains).
    const ITERATIVE_LOWER_THRESHOLD: usize = 50;

    /// Collect a method-call chain from outermost to innermost call.
    /// Returns `None` if the chain is shorter than the threshold.
    /// When `Some`, returns `(chain_links, base_call)` where `base_call` is the
    /// innermost call that isn't part of a deeper chain.
    fn collect_call_chain_links<'b>(call: &FunctionCall<'b>) -> Option<(Vec<(FunctionCall<'b>, Identifier<'b>)>, FunctionCall<'b>)> {
        let mut chain: Vec<(FunctionCall<'b>, Identifier<'b>)> = Vec::new();
        let mut base_call = *call;
        while let Some(ident) = base_call.identifier() && let Some(inner) = ident.syntax().children().find_map(FunctionCall::cast) {
            chain.push((base_call, ident));
            base_call = inner;
        }
        if chain.len() >= Self::ITERATIVE_LOWER_THRESHOLD {
            Some((chain, base_call))
        } else {
            None
        }
    }

    /// Lower a long method-call chain iteratively instead of recursively.
    /// Replicates the Identifier handler's child_call case + lower_function_call
    /// for each link, processing bottom-up so the stack stays shallow.
    fn lower_function_call_chain(&mut self, chain: Vec<(FunctionCall<'_>, Identifier<'_>)>, base_call: FunctionCall<'_>, scope_idx: ScopeIndex, ret_index: usize, discarded: bool) -> ExprId {

        // Lower the innermost (base) call — check for select(2, ...) addon
        // namespace special case, otherwise lower normally (not a chain, safe
        // to recurse).
        let call_expr = Expression::FunctionCall(base_call);
        // `select(2, ...).field...` resolves to the addon namespace table only at
        // file scope, where `...` is WoW's (addonName, addonTable) vararg. Inside a
        // function, `...` is the function's own varargs, so lower the call normally.
        let mut current = if let Some(2) = crate::annotations::is_select_varargs(&call_expr)
            && self.current_func_id.is_none() {
            let table_idx = self.ir.push_addon_ns_view();
            self.ir.push_expr(Expr::TableConstructor(table_idx))
        } else {
            self.lower_function_call(&base_call, scope_idx, 0, false)
        };

        // Process from innermost to outermost
        let chain_len = chain.len();
        for (i, (chain_call, ident)) in chain.into_iter().rev().enumerate() {
            let is_outermost = i == chain_len - 1;
            let ri = if is_outermost { ret_index } else { 0 };
            let disc = if is_outermost { discarded } else { false };
            let is_method_call = ident.is_call_to_self();

            // Create FieldAccess for method name tokens.
            // For parser2 MethodCall: use the Name after Colon (same as lower_method_call_as_callee).
            let name_tokens: Vec<_> = if ident.syntax().kind() == SyntaxKind::MethodCall {
                let mut seen_colon = false;
                ident.syntax().children_with_tokens().filter_map(|c| {
                    match &c {
                        NodeOrToken::Token(t) if t.kind() == SyntaxKind::Colon => { seen_colon = true; None }
                        NodeOrToken::Token(t) if seen_colon && t.kind() == SyntaxKind::Name => { seen_colon = false; Some(*t) }
                        _ => None,
                    }
                }).collect()
            } else {
                ident.syntax().children_with_tokens()
                    .filter_map(|t| t.into_token())
                    .filter(|t| t.kind() == SyntaxKind::Name)
                    .collect()
            };
            // Each link indexes the previous call's result.
            if !name_tokens.is_empty()
                && let Some(base_call) = ident.syntax().children().find_map(FunctionCall::cast)
            {
                let kind = if ident.syntax().kind() == SyntaxKind::MethodCall { AccessKind::Method } else { AccessKind::Index };
                self.record_access(current, base_call.syntax(), kind);
            }
            for field_token in &name_tokens {
                let r = field_token.text_range();
                current = self.ir.push_expr(Expr::FieldAccess {
                    table: current,
                    field: field_token.text().to_string(),
                    field_range: Some((u32::from(r.start()), u32::from(r.end()))),
                });
            }

            // Chain field accesses from child Identifier names (rare, e.g. select(2,...).X.Y)
            // Skip for MethodCall idents — the child NameRef is the base, not a field.
            let child_ident = if ident.syntax().kind() == SyntaxKind::MethodCall {
                None
            } else {
                ident.syntax().children()
                    .filter_map(Identifier::cast)
                    .find(|ci| ci.syntax().children().find_map(FunctionCall::cast).is_none())
            };
            if let Some(ref child) = child_ident {
                for field_token in child.syntax().children_with_tokens()
                    .filter_map(|t| t.into_token())
                    .filter(|t| t.kind() == SyntaxKind::Name)
                {
                    let r = field_token.text_range();
                    current = self.ir.push_expr(Expr::FieldAccess {
                        table: current,
                        field: field_token.text().to_string(),
                        field_range: Some((u32::from(r.start()), u32::from(r.end()))),
                    });
                }
            }

            // Check for @as annotation on the identifier
            if let Some(as_type) = Self::extract_inline_as(ident.syntax())
                && let Some(vt) = self.resolve_declared_annotation_gen(&as_type, &[]) {
                    current = self.ir.push_expr(Expr::Literal(vt));
                }

            // Lower arguments and create the FunctionCall expression
            let (args, arg_ranges): (Vec<ExprId>, Vec<(u32, u32)>) = chain_call.arguments()
                .map(|arg_list| arg_list.expressions().iter()
                    .map(|expr| {
                        let r = expr.syntax().text_range();
                        (self.lower_expression(expr, scope_idx), (u32::from(r.start()), trimmed_node_end(expr.syntax())))
                    })
                    .unzip())
                .unwrap_or_default();
            if !is_method_call {
                self.record_access(current, ident.syntax(), AccessKind::Call);
            }
            let range = chain_call.syntax().text_range();
            let call_range = (u32::from(range.start()), u32::from(range.end()));
            current = self.ir.push_expr(Expr::FunctionCall {
                func: current, args, arg_ranges, ret_index: ri, call_range,
                discarded: disc, is_method_call,
            });
        }

        current
    }

    pub(super) fn lower_function_call(&mut self, call: &FunctionCall<'_>, scope_idx: ScopeIndex, ret_index: usize, discarded: bool) -> ExprId {
        // For long method-call chains, process iteratively to avoid stack overflow
        if let Some((chain, base_call)) = Self::collect_call_chain_links(call) {
            return self.lower_function_call_chain(chain, base_call, scope_idx, ret_index, discarded);
        }
        // Detect chained call: FunctionCall wrapping a MethodCall, e.g.
        //   frame:GetScript("OnClick")(frame, true)
        // The parser produces FunctionCall { MethodCall{...args1...}, args2 }.
        // The MethodCall is a complete call whose return value is being called,
        // NOT a simple callee identifier. Lower it as a full inner call.
        let is_chained_method_return_call = call.syntax().kind() == SyntaxKind::FunctionCall
            && call.identifier().is_some_and(|id| id.syntax().kind() == SyntaxKind::MethodCall);
        let is_method_call = !is_chained_method_return_call
            && call.identifier().is_some_and(|ident| ident.is_call_to_self());
        let func_id = if is_chained_method_return_call {
            // The MethodCall child is a complete call — lower it with ret_index=0
            let inner_call = call.syntax().children().find_map(FunctionCall::cast).unwrap();
            ensure_sufficient_stack(|| self.lower_function_call(&inner_call, scope_idx, 0, false))
        } else if let Some(ident) = call.identifier() {
            // For MethodCall, call.identifier() returns the MethodCall node itself (which
            // includes the arg list and any trailing comments). Using lower_expression here
            // would apply a trailing --[[@as T]] to the CALLEE rather than the call result,
            // producing a non-callable literal type. Use lower_expression_inner to skip the
            // @as check — the @as is correctly applied to the call result by the outer
            // lower_expression that wraps the whole FunctionCall/MethodCall expression.
            self.lower_expression_inner(&Expression::Identifier(ident), scope_idx)
        } else if let Some(inner_call) = call.syntax().children().find_map(FunctionCall::cast) {
            // Chained call: f(args1)(args2) — the callee is itself a FunctionCall.
            // Recursively lower it so its arguments are tracked.
            ensure_sufficient_stack(|| self.lower_function_call(&inner_call, scope_idx, 0, false))
        } else if let Some(expr) = call.syntax().children().find_map(Expression::cast) {
            // Parenthesized or other expression callee: (expr)(args)
            // Lower the expression so symbol references inside are tracked.
            self.lower_expression(&expr, scope_idx)
        } else {
            self.ir.push_expr(Expr::Unknown)
        };
        let (args, arg_ranges): (Vec<ExprId>, Vec<(u32, u32)>) = call.arguments()
            .map(|arg_list| arg_list.expressions().iter()
                .map(|expr| {
                    let r = expr.syntax().text_range();
                    (self.lower_expression(expr, scope_idx), (u32::from(r.start()), trimmed_node_end(expr.syntax())))
                })
                .unzip())
            .unwrap_or_default();
        // A method call's receiver was recorded with the method; any other call records its callee.
        if !is_method_call
            && let Some(callee) = call.syntax().children().next().filter(|n| n.kind() != SyntaxKind::ArgumentList)
        {
            self.record_access(func_id, callee, AccessKind::Call);
        }
        let range = call.syntax().text_range();
        let call_range = (u32::from(range.start()), u32::from(range.end()));
        let call_expr = self.ir.push_expr(Expr::FunctionCall { func: func_id, args, arg_ranges, ret_index, call_range, discarded, is_method_call });
        if let Some(instance) = self.created_global_instance(call) {
            self.ir.created_global_instances.insert(call_expr, instance);
        }
        call_expr
    }

    /// The table of what files write on the global `call` creates by name
    /// (`@creates-global`), when files write on it.
    fn created_global_instance(&self, call: &FunctionCall<'_>) -> Option<TableIndex> {
        let ext = &self.ir.ext;
        if ext.call_global_instances.is_empty() {
            return None;
        }
        let name = crate::annotations::scan_globals::extract_created_global(call, ext.creates_global_specs())?;
        let sym = ext.scope0_symbols.get(&SymbolIdentifier::Name(name))?;
        ext.call_global_instances.get(sym).copied()
    }

    /// Record that `receiver`, lowered from `node`, is indexed or called (`secret-access`).
    fn record_access(&mut self, receiver: ExprId, node: SyntaxNode<'_>, kind: AccessKind) {
        let start = u32::from(node.text_range().start());
        self.ir.access_sites.push(AccessSite { receiver, start, end: trimmed_node_end(node), kind });
    }
}

/// Strip string delimiters from a raw Lua string literal.
/// Handles `"..."`, `'...'`, `[[...]]`, and `[=*[...]=*]`.
fn strip_string_delimiters(raw: &str) -> &str {
    &raw[string_content_range(raw)]
}

/// Byte range of a raw Lua string literal's content: after the opening `"`, `'`,
/// or `[=*[`, and before the matching closing delimiter when there is one (an
/// unterminated string, mid-edit, has none). Text without a recognized opener is
/// all content. Delimiters are ASCII, so both ends are char boundaries.
pub fn string_content_range(raw: &str) -> std::ops::Range<usize> {
    let bytes = raw.as_bytes();
    let open = match bytes.first() {
        Some(b'"' | b'\'') => 1,
        Some(b'[') => {
            let level = bytes[1..].iter().take_while(|&&b| b == b'=').count();
            if bytes.get(1 + level) != Some(&b'[') {
                return 0..raw.len();
            }
            2 + level
        }
        _ => return 0..raw.len(),
    };
    // The closing delimiter is as long as the opening one: the same quote, or `]=*]`.
    let closed = bytes.len() >= 2 * open && match bytes[0] {
        b'[' => {
            let tail = &bytes[bytes.len() - open..];
            tail[0] == b']' && tail[open - 1] == b']' && tail[1..open - 1].iter().all(|&b| b == b'=')
        }
        quote => bytes[bytes.len() - 1] == quote,
    };
    open..bytes.len() - if closed { open } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::strip_string_delimiters;

    #[test]
    fn strip_string_delimiters_quoted() {
        assert_eq!(strip_string_delimiters("\"abc\""), "abc");
        assert_eq!(strip_string_delimiters("'café'"), "café");
        assert_eq!(strip_string_delimiters("\"\""), "");
        assert_eq!(strip_string_delimiters("[[]]"), "");
        assert_eq!(strip_string_delimiters("[==[long]==]"), "long");
        assert_eq!(strip_string_delimiters("[==[a]]b]==]"), "a]]b");
        // Unterminated strings (mid-edit) keep all their content, including a
        // trailing multi-byte character, which used to panic on a slice through it.
        assert_eq!(strip_string_delimiters("'"), "");
        assert_eq!(strip_string_delimiters("'café"), "café");
        assert_eq!(strip_string_delimiters("[[a€"), "a€");
        assert_eq!(strip_string_delimiters("[==[€€"), "€€");
        assert_eq!(strip_string_delimiters("[[你"), "你");
        assert_eq!(strip_string_delimiters("[=[abc]]"), "abc]]");
        assert_eq!(strip_string_delimiters("[[]"), "]");
    }
}
