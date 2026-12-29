use crate::collections::{HashMap, HashSet};

use crate::types::*;
use super::{Analysis, PartlyBuilt};
use super::deferred::class_field_scan_typed;
use super::NarrowTarget;
use super::indexed_access::{KeyedSlot, ReturnContext, is_keyof_generic, key_for_slot, keyed_return_arity};
use crate::pre_globals::annotation_type_references_type_params;
use crate::syntax::stack::ensure_sufficient_stack;

pub(super) struct CallSiteInfo {
    pub(super) is_method_call: bool,
}

/// A call another call makes or takes the values of, for its `returns<F>`: `q.List(q,
/// "name")` of `pcall(q.List, q, "name")`, `q:List("name")` of `select(1, q:List("name"))`.
#[derive(Clone)]
pub(super) struct ProjectedCall {
    func: ExprId,
    args: Vec<ExprId>,
    arg_ranges: Vec<(u32, u32)>,
    is_method_call: bool,
    /// How many values it returns, where that is one for each key it passes (`...T[K]`),
    /// and whether the last stands for any number of them.
    pub(super) keyed_arity: Option<(usize, bool)>,
    /// The expression each value asked for resolves under: what a call's resolution
    /// records is kept by its expression, which only a call written out has.
    slots: Vec<(usize, ExprId)>,
}

/// Outcome of resolving a generic, non-overload return type (`try_generic_return_type`).
enum GenericReturn {
    /// The call result is this value.
    Value(ValueType),
    /// A projection could not be bound yet; the call returns `None` to defer.
    Deferred,
    /// No generic return applies; fall through to the inferred-return path.
    Fallthrough,
}

/// Outcome of resolving a call's callee expression (see `resolve_callee`).
enum CalleeResolution {
    /// The call result is already determined without an arena function: an inline
    /// `FunctionSig`'s return at this slot, a union of sigs, or a non-callable type.
    Done(Option<ValueType>),
    /// The callee is an arena function; carries the resolution context that the
    /// rest of `resolve_function_call` consumes.
    Func {
        func_idx: FunctionIndex,
        constructor_table_idx: Option<TableIndex>,
        call_func_table_idx: Option<TableIndex>,
        call_func_is_metamethod: bool,
        union_alt_func_indices: Vec<FunctionIndex>,
    },
}

/// How a call's arguments fit a signature: how many the type-mismatch
/// diagnostic would report, then how many fit only once nil is removed (which it
/// leaves to `need-check-nil`). Orders the better fit first.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct SignatureFit {
    mismatches: usize,
    nilable: usize,
}

impl SignatureFit {
    fn is_exact(self) -> bool {
        self == Self::default()
    }

    fn add(&mut self, arg: ArgFit) {
        match arg {
            ArgFit::Exact => {}
            ArgFit::Nilable => self.nilable += 1,
            ArgFit::Mismatch => self.mismatches += 1,
        }
    }
}

/// How one argument fits its parameter (see [`SignatureFit`]).
enum ArgFit {
    Exact,
    Nilable,
    Mismatch,
}

// ── Function call resolution ──────────────────────────────────────────────────

impl<'a> Analysis<'a> {
    /// Check if a param type involving type variables should skip or trigger
    /// a mismatch during overload scoring.
    ///
    /// Returns `Some(true)` for a definite mismatch (Function param with a
    /// non-function arg), `Some(false)` to skip further assignability checks,
    /// or `None` if the param doesn't involve type variables (caller should
    /// proceed with normal checking).
    fn type_var_param_mismatch(&self, param_t: &ValueType, arg_t: &ValueType) -> Option<bool> {
        if !self.type_involves_type_variable(param_t) {
            return None;
        }
        // For Function params with TypeVariable returns, still verify the arg is
        // a function so non-function args correctly fall through to the primary.
        if matches!(param_t, ValueType::Function(_)) && !matches!(arg_t, ValueType::Function(_)) {
            Some(true)
        } else {
            Some(false)
        }
    }

    /// Resolve and substitute a single self-return type arg, applying `strip_nil`
    /// where `NonNil` (the `T!` annotation) appears — even when nested inside unions.
    fn resolve_and_substitute_self_arg(
        &mut self,
        at: &crate::annotations::AnnotationType,
        fn_generics: &[(String, Option<String>)],
        generic_subs: &HashMap<String, ValueType>,
        context: ReturnContext,
    ) -> Option<ValueType> {
        use crate::annotations::AnnotationType;
        match at {
            AnnotationType::NonNil(inner) => {
                let resolved = self.resolve_and_substitute_self_arg(inner, fn_generics, generic_subs, context)?;
                Some(resolved.strip_nil())
            }
            AnnotationType::Union(parts) => {
                let converted: Vec<ValueType> = parts.iter()
                    .filter_map(|p| self.resolve_and_substitute_self_arg(p, fn_generics, generic_subs, context))
                    .collect();
                match converted.len() {
                    0 => None,
                    1 => converted.into_iter().next(),
                    _ => Some(ValueType::make_union(converted)),
                }
            }
            AnnotationType::Intersection(parts) => {
                let converted: Vec<ValueType> = parts.iter()
                    .filter_map(|p| self.resolve_and_substitute_self_arg(p, fn_generics, generic_subs, context))
                    .collect();
                (!converted.is_empty()).then(|| self.intersection_of(converted))
            }
            _ => {
                let resolved = self.resolve_annotation_type_mut_gen(at, fn_generics)?;
                Some(self.substitute_call_generics(&resolved, generic_subs, context))
            }
        }
    }

    /// Resolve `@return self<X>` type args: resolve annotation types, substitute
    /// bound generics, strip nil for `T!` (NonNil) positions, backfill trailing
    /// receiver type args, and insert into `call_type_args`.
    fn resolve_self_return_type_args(
        &mut self,
        self_args: &[crate::annotations::AnnotationType],
        func_idx: FunctionIndex,
        generic_subs: &HashMap<String, ValueType>,
        receiver_expr_id: Option<ExprId>,
        expr_id: ExprId,
        context: ReturnContext,
    ) {
        let fn_generics = self.func(func_idx).generic_constraints_raw.clone();
        let mut resolved: Vec<ValueType> = self_args.iter()
            .map(|ta| self.resolve_and_substitute_self_arg(ta, &fn_generics, generic_subs, context.nested())
                .unwrap_or(ValueType::Any))
            .collect();
        // `self<X>` only re-parameterizes the leading type params; keep the
        // receiver's remaining type args (e.g. `Shared<string,string>` through
        // `@return self<R>` stays `Shared<R, string>`).
        if let Some(re) = receiver_expr_id {
            let recv_args = self.get_expr_type_args(re);
            while resolved.len() < recv_args.len() {
                resolved.push(recv_args[resolved.len()].clone());
            }
        }
        if !resolved.is_empty() {
            self.call_type_args.insert(expr_id, resolved);
        }
    }

    /// Resolve the callee expression's type to an arena function plus its call
    /// context (constructor / `__call` table, union alternatives). Returns
    /// `CalleeResolution::Done` when the result is already determined without an
    /// arena function: an inline `FunctionSig`'s return, a union of sigs, or a
    /// non-callable type.
    fn resolve_callee(&mut self, func_type: ValueType, ret_index: &usize) -> CalleeResolution {
        let mut constructor_table_idx: Option<TableIndex> = None;
        let mut call_func_table_idx: Option<TableIndex> = None;
        let mut call_func_is_metamethod = false;
        // When the callee is a union of functions (e.g. method call on `A | B`),
        // stores the non-primary function indices so their return types can be
        // merged with the primary's result. Only consumed at the `@return`
        // annotation and matching-overload return paths — special return
        // semantics (@return self, @constructor, @return built, generic
        // substitution, projections) bypass the merge via early returns. This
        // is acceptable: those features are class-specific and unlikely to
        // coexist across union members with the same method name.
        let mut union_alt_func_indices: Vec<FunctionIndex> = Vec::new();
        let func_idx = match func_type {
            ValueType::Function(Some(idx)) => idx,
            ValueType::FunctionSig(ref shape) => {
                // Inline cross-file function signature — no arena entry, so bypass
                // the full machinery and return the return type directly from the shape.
                return CalleeResolution::Done(shape.returns.get(*ret_index).cloned());
            }
            ValueType::Table(Some(table_idx)) => {
                if let Some(fi) = self.table(table_idx).call_func {
                    call_func_table_idx = Some(table_idx);
                    call_func_is_metamethod = self.table(table_idx).call_func_is_metamethod;
                    fi
                } else if let Some(fi) = self.resolve_constructor_func(table_idx) {
                    // @constructor: use the named method for arg checking
                    constructor_table_idx = Some(table_idx);
                    fi
                } else {
                    return CalleeResolution::Done(None);
                }
            }
            ValueType::Union(ref types) | ValueType::Intersection(ref types) => {
                let all_funcs: Vec<FunctionIndex> = types.iter().filter_map(|t| match t {
                    ValueType::Function(Some(idx)) => Some(*idx),
                    _ => None,
                }).collect();
                if all_funcs.is_empty() {
                    // No Function(Some(idx)) members — check for inline FunctionSig members
                    // (e.g. `fun(a: string)?` is `FunctionSig | nil` after narrowing strips nil).
                    let sig_rets: Vec<ValueType> = types.iter().filter_map(|t| match t {
                        ValueType::FunctionSig(shape) => shape.returns.get(*ret_index).cloned(),
                        _ => None,
                    }).collect();
                    return CalleeResolution::Done(match sig_rets.len() {
                        0 => None,
                        1 => Some(sig_rets.into_iter().next().unwrap()),
                        _ => Some(ValueType::Union(sig_rets)),
                    });
                }
                if all_funcs.len() > 1 {
                    union_alt_func_indices = all_funcs[1..].to_vec();
                }
                all_funcs[0]
            }
            _ => return CalleeResolution::Done(None),
        };
        CalleeResolution::Func {
            func_idx,
            constructor_table_idx,
            call_func_table_idx,
            call_func_is_metamethod,
            union_alt_func_indices,
        }
    }

    pub(super) fn resolve_function_call(
        &mut self,
        expr_id: ExprId,
        func: &ExprId,
        args: &[ExprId],
        arg_ranges: &[(u32, u32)],
        ret_index: &usize,
        call_site: CallSiteInfo,
    ) -> Option<ValueType> {
        let is_method_call = call_site.is_method_call;
        let result = self.resolve_function_call_inner(expr_id, func, args, arg_ranges, ret_index, call_site);
        // A statement call the build gave a narrowing of an argument: its type is
        // the argument's from then on, which stays what it was unless the call
        // reaches a function narrowing it — not while its callee is unresolved,
        // which would leave the argument untyped for the reads the fixpoint
        // resolves meanwhile (a candidate's version is volatile, so a callee
        // resolving later still narrows it: `Ir::narrowing_candidates`). It is resolved above all the same, for the checks the
        // resolution records.
        if let Some(&arg) = self.ir.narrowing_calls.get(&expr_id)
            && self.narrowing_call_applies(expr_id) != Some(true)
        {
            return args.get(arg).and_then(|&a| self.resolve_expr(a));
        }
        let result = result?;
        let call_offset = match self.expr(expr_id) {
            Expr::FunctionCall { call_range, .. } => call_range.0,
            _ => 0,
        };
        Some(self.apply_call_secrecy(*func, args, is_method_call, call_offset, result))
    }

    /// Whether the statement call `expr_id`, which the build gave a narrowing of
    /// the argument `Ir::narrowing_calls` records for it, reaches a `@narrows-arg`
    /// function narrowing that argument: `None` while its callee is unresolved.
    /// The build only knows a candidate for most callees (a method of an
    /// expression receiver: `LibStub("AceTimer-3.0"):Embed(t)`). A `.` call of a
    /// method passes the receiver first among the arguments (`Lib.Embed(Lib, t)`),
    /// which moves the narrowed argument along.
    pub(super) fn narrowing_call_applies(&mut self, expr_id: ExprId) -> Option<bool> {
        let &arg = self.ir.narrowing_calls.get(&expr_id)?;
        let (func, is_method_call) = match self.expr(expr_id) {
            Expr::FunctionCall { func, is_method_call, .. } => (*func, *is_method_call),
            _ => return Some(false),
        };
        let func_idx = match self.resolve_expr(func)?.into_strip_opaque() {
            ValueType::Function(Some(idx)) => idx,
            _ => return Some(false),
        };
        Some(self.narrowed_argument(func_idx, is_method_call) == Some(arg))
    }

    /// The position among a call's arguments of the one the function `func_idx`
    /// narrows (`@narrows-arg`), called as a method or not: a `.` call of a method
    /// passes the receiver first among the arguments.
    pub(super) fn narrowed_argument(&self, func_idx: FunctionIndex, is_method_call: bool) -> Option<usize> {
        let func_idx = self.ir.own_definition(func_idx).unwrap_or(func_idx);
        let narrowed = self.func(func_idx).narrows_arg?;
        let has_self = self.func(func_idx).args.first()
            .is_some_and(|&sym| matches!(&self.sym(sym).id, SymbolIdentifier::Name(n) if n == "self"));
        match (has_self, is_method_call) {
            (true, false) => Some(narrowed),
            (false, true) => narrowed.checked_sub(2),
            _ => narrowed.checked_sub(1),
        }
    }

    /// Secrecy of a call's result beyond its declared return types: a
    /// `@secret-unless` argument value, or a guard clearing the callee's
    /// predicates (`secret_context.rs`), makes it ordinary (also through a
    /// `returns<F>` vararg projection such as `select(2, UnitClass("player"))`),
    /// and a C API that accepts secret arguments (`@secret-args tainted`) returns
    /// results carrying their secrecy (`crate::secrets::argument_rule`). A guard
    /// proving the callee's secrecy precondition (`@secret-satisfies`) also drops
    /// the nil its failure would return.
    fn apply_call_secrecy(&mut self, func: ExprId, args: &[ExprId], is_method_call: bool, call_offset: u32, mut result: ValueType) -> ValueType {
        let Some(ValueType::Function(Some(func_idx))) = self.resolve_expr(func).map(ValueType::into_strip_opaque) else {
            return result;
        };
        if !self.ir.secret_context_regions.is_empty()
            && self.ir.call_preconditions_satisfied(func_idx, args, call_offset, is_method_call)
        {
            result = result.strip_nil();
        }
        if result.has_secret() {
            let projected_call = matches!(self.func(func_idx).vararg_projection, Some(crate::types::ProjectionKind::Return(..)))
                .then(|| args.last().copied())
                .flatten()
                .and_then(|last| match self.expr(last) {
                    Expr::FunctionCall { func, args, is_method_call, .. } => Some((*func, args.clone(), *is_method_call)),
                    _ => None,
                });
            let ordinary = |this: &Self, idx: FunctionIndex, call_args: &[ExprId], method: bool| {
                this.secret_exempt_call(idx, call_args, method)
                    || (!this.ir.secret_context_regions.is_empty() && this.ir.call_secrecy_cleared(idx, call_args, call_offset, method))
            };
            let exempt = ordinary(self, func_idx, args, is_method_call)
                || projected_call.is_some_and(|(inner_func, inner_args, inner_method)| {
                    matches!(self.resolve_expr(inner_func), Some(ValueType::Function(Some(inner_idx)))
                        if ordinary(self, inner_idx, &inner_args, inner_method))
                });
            if exempt {
                // The declared secrecy is gone, but an argument's secrecy still
                // flows through a `@secret-args tainted` callee.
                result = result.strip_secret();
            }
        }
        let Some(policy) = self.func(func_idx).secret.as_ref().and_then(|m| m.args.clone()) else { return result };
        let rule = crate::secrets::argument_rule(Some(policy.policy));
        if rule == crate::secrets::SecretRule::Allowed {
            return result;
        }
        // Only an argument the policy covers carries its secrecy into the result.
        let tainted = args.iter().enumerate().any(|(i, &arg)| {
            self.ir.param_name_at(func_idx, i, is_method_call).is_some_and(|p| policy.covers(p))
                && self.resolve_expr(arg).is_some_and(|t| t.has_secret())
        });
        match rule {
            _ if !tainted => result,
            crate::secrets::SecretRule::Propagate => ValueType::secret_of(result),
            // The call errors on the argument (reported there), so like an
            // erroring operator it leaves no secret of the argument's: what a
            // generic parameter passed through (`math.min(secret, 5)`) is no new
            // report. A return the callee declares secret stays so.
            _ if self.func(func_idx).return_annotations.iter().any(ValueType::has_secret) => result,
            _ => result.strip_secret(),
        }
    }

    /// Whether a call to `func_idx` passes a `@secret-unless` value for its
    /// exempted parameter.
    fn secret_exempt_call(&self, func_idx: FunctionIndex, args: &[ExprId], is_method_call: bool) -> bool {
        let Some(exemption) = self.func(func_idx).secret.as_ref().and_then(|m| m.unless.as_ref()) else { return false };
        self.param_position(func_idx, &exemption.param, is_method_call)
            .and_then(|pos| args.get(pos))
            .and_then(|arg| self.ir.string_literals.get(arg))
            .is_some_and(|value| exemption.values.contains(value))
    }

    fn resolve_function_call_inner(
        &mut self,
        expr_id: ExprId,
        func: &ExprId,
        args: &[ExprId],
        arg_ranges: &[(u32, u32)],
        ret_index: &usize,
        call_site: CallSiteInfo,
    ) -> Option<ValueType> {
        let func_expr_id = *func;
        let CallSiteInfo { is_method_call, .. } = call_site;
        // Resolve the function expression to get its type
        let func_type = self.resolve_expr(func_expr_id)?;
        // Unwrap opaque aliases — calling an opaque-wrapped function works on the inner type
        let func_type = func_type.into_strip_opaque();
        let (func_idx, constructor_table_idx, call_func_table_idx, call_func_is_metamethod, union_alt_func_indices) =
            match self.resolve_callee(func_type, ret_index) {
                CalleeResolution::Done(v) => return v,
                CalleeResolution::Func {
                    func_idx,
                    constructor_table_idx,
                    call_func_table_idx,
                    call_func_is_metamethod,
                    union_alt_func_indices,
                } => (func_idx, constructor_table_idx, call_func_table_idx, call_func_is_metamethod, union_alt_func_indices),
            };
        // A function of this file's own, in a harvest analysis, is its definition here.
        let func_idx = self.ir.own_definition(func_idx).unwrap_or(func_idx);
        // A workspace function's harvested signature, before its parameters are read.
        self.ir.ensure_overlay(func_idx);


        // setmetatable / getmetatable: metatable type inference
        if *ret_index == 0 {
            if let Some(smt_idx) = self.ir.ext.setmetatable_func_idx
                && func_idx == smt_idx {
                    return self.resolve_setmetatable(args);
                }
            if let Some(gmt_idx) = self.ir.ext.getmetatable_func_idx
                && func_idx == gmt_idx {
                    return self.resolve_getmetatable(args);
                }
        }

        let slot = *ret_index;
        let ret_index = self.func(func_idx).effective_return_index(slot);

        // Extract scalar fields without cloning the full Function struct
        let has_generics = !self.func(func_idx).generics.is_empty();
        let has_overloads = !self.func(func_idx).overloads.is_empty();
        let returns_self = self.func(func_idx).returns_self;
        // Clone only the Vecs we need unconditionally
        let func_args = self.func(func_idx).args.clone();
        // Defer conditional clones
        let overloads = if has_overloads { self.func(func_idx).overloads.clone() } else { Vec::new() };
        let generics = if has_generics { self.func(func_idx).generics.clone() } else { Vec::new() };
        let defclass = if has_generics { self.func(func_idx).defclass.clone() } else { None };
        let return_annotations = if has_generics { self.func(func_idx).return_annotations.clone() } else { Vec::new() };
        let param_annotations = self.func(func_idx).param_annotations.clone();

        // For colon method calls, self is implicit — func_args includes it but args doesn't.
        // This covers three cases:
        // 1. Colon-defined methods: first param is auto-injected "self"
        // 2. Dot-defined methods called with colon (e.g. `obj:method()` calling
        //    `function T.__static.method(cls)`) — first param isn't "self" but
        //    the receiver is still implicitly passed
        // 3. Stored function fields called with colon (e.g. `self:_callback(row)`
        //    where _callback is `fun(query: AuctionQuery, row?: AuctionRow)`) —
        //    the receiver is implicitly passed as the first argument
        let has_self = func_args.first().is_some_and(|&sym| {
            matches!(&self.sym(sym).id, SymbolIdentifier::Name(n) if n == "self")
        });
        let self_offset = super::call_self_offset(
            call_func_is_metamethod,
            call_func_table_idx.is_some() && !call_func_is_metamethod,
            constructor_table_idx.is_some(),
            is_method_call,
            has_self,
            !func_args.is_empty(),
        );

        // Resolve receiver info for method calls: projected_f_idx (for params<F>)
        // and class_type_param_subs (for class-level generics like Box<T>).
        // Both need the receiver expression and type_args, so they share a single
        // receiver-analysis block to avoid redundant expression cloning/resolution.
        // Extract field_range once for use by both class type-param subs (below)
        // and method-level generic subs (after call resolution).
        let field_range = match self.expr(func_expr_id) {
            Expr::FieldAccess { field_range, .. } => *field_range,
            _ => None,
        };
        let (projected_f_idx, class_type_param_subs) =
            self.resolve_receiver_type_param_subs(is_method_call, func, func_idx, &param_annotations, field_range);
        // Order doesn't matter here: resolve_annotation_type_gen only uses the names
        // for TypeVariable recognition, not positional binding.
        let class_gen_context: Vec<(String, Option<String>)> = class_type_param_subs.keys()
            .map(|k| (k.clone(), None)).collect();

        // Propagate callee's fun() param annotation types into inline function params
        self.propagate_inline_callback_params(func_idx, args, &param_annotations, self_offset, &class_gen_context, &class_type_param_subs);

        // Build generic substitution map from call-site arg types
        let mut generic_subs: HashMap<String, ValueType> = HashMap::default();
        // Track which argument index inferred each generic (for diagnostics)
        let mut generic_arg_indices: HashMap<String, usize> = HashMap::default();
        // Track generics inferred from structural patterns (T[], table<K,V>)
        // — safe to use for type-mismatch substitution (vs. promotional patterns
        // like backtick/defclass where the arg type intentionally differs)
        let mut substitutable_generic_names: HashSet<String> = HashSet::default();
        // Track generics set by constraint fallback so overload re-inference can
        // override them. Lifecycle:
        //  1. Populated by the constraint fallback in `infer_call_generic_subs`:
        //     unbound generics get their constraint type and name recorded here.
        //  2. Consumed by `reinfer_overload_generics`: when the matched overload
        //     maps args to different positions than the primary, bindings from
        //     phase 1 can be overridden with actual call-site arg types.
        //  3. In `resolve_string_bound_fn_generics`: if a function-constrained
        //     generic was re-bound to a string but couldn't resolve to a global
        //     function, it is restored to the constraint type.
        let mut constraint_fallback_names: HashSet<String> = HashSet::default();
        // Track generics bound from an array `T[]` argument via element-type
        // inference. The element type of a heterogeneous array (e.g. one holding
        // `Frame & TemplateA` alongside a plain `Frame`) is too strict when used
        // to check a sibling `T`-typed argument (e.g. `table.insert(arr, plain)`):
        // a value sharing a common supertype with the most-specific element
        // should be accepted. `build_resolved_call_args` relaxes only those
        // arg checks, leaving the binding itself (used for `ipairs` reads etc.)
        // at its precise intersection.
        let mut array_bound_generics: HashSet<String> = HashSet::default();
        let outer_awaits = std::mem::replace(&mut self.binding_awaits_elements, false);
        let waits_on_variadic = self.infer_call_generic_subs(func_idx, func, func_expr_id, args, arg_ranges, &func_args, &param_annotations, &generics, &defclass, self_offset, is_method_call, call_func_table_idx, &mut generic_subs, &mut generic_arg_indices, &mut substitutable_generic_names, &mut constraint_fallback_names, &mut array_bound_generics);
        let awaits_elements = std::mem::replace(&mut self.binding_awaits_elements, outer_awaits);

        // Type event-callback params from a literal event name. For:
        //   ---@generic E: FrameEvent
        //   ---@param event E
        //   ---@param callback fun(...params<E>)
        //   function Event.Register(event, callback) end
        //   Event.Register("BAG_UPDATE", function(...) local id = ... end)
        // the generic E was bound to the string literal "BAG_UPDATE" above. When the
        // callback param is `fun(...params<E>)` and E's constraint names a registered
        // event type, project that event's payload onto the callback's params — whether
        // the callback is an inline function or a string naming a same-file method
        // (reusing the same `event_vararg_types` mechanism as in-body event narrowing).
        if !generics.is_empty() {
            let receiver_table_idx = self.event_handler_receiver_table(func_expr_id, is_method_call);
            self.type_event_callback_params(func_idx, args, &param_annotations, self_offset, &generic_arg_indices, receiver_table_idx, &overloads, &generic_subs);
        }

        // Extend projected_f_idx for non-method calls: if the vararg has a
        // projection (Params or Return) and the generic is now bound via
        // argument inference, use it. Skip method calls — those are handled
        // by the receiver-type-args path above.
        let projected_f_idx = projected_f_idx.or_else(|| {
            if is_method_call { return None; }
            let proj_name = match &self.func(func_idx).vararg_projection {
                Some(crate::types::ProjectionKind::Params(n)) => Some(n),
                Some(crate::types::ProjectionKind::Return(n, _)) => Some(n),
                _ => None,
            }?;
            match generic_subs.get(proj_name)? {
                ValueType::Function(Some(idx)) => Some(*idx),
                _ => None,
            }
        });

        let (matching_overload, overload_self_offset, ambiguous_overload_ret_type) =
            self.select_matching_overload(&overloads, args, ret_index, (func_idx, self_offset));

        // When a generic overload is matched, re-infer generics from the
        // overload's param types. The initial inference used the primary
        // function's param layout which may map args to different positions
        // (e.g. 2-arg overload vs 3-arg primary for tinsert).
        if has_generics && let Some(overload) = matching_overload {
            self.reinfer_overload_generics(overload, args, &generics, overload_self_offset, &mut generic_subs, &mut generic_arg_indices, &mut substitutable_generic_names, &mut constraint_fallback_names, &mut array_bound_generics);
        }

        // The keys passed for a `---@param ... K` with `K: keyof T` bind `K`. An
        // overload has its own parameters.
        let mut key_arguments = None;
        let mut waits_on_variadic = waits_on_variadic;
        if has_generics && matching_overload.is_none()
            && let Some((keys, untyped)) = self.call_key_arguments(func_idx, args, self_offset)
        {
            let any_key: Vec<ValueType> = keys.keys.iter().map(|(_, key)| key.clone())
                .chain(keys.open.then_some(ValueType::Any))
                .collect();
            if !any_key.is_empty() {
                generic_subs.insert(keys.generic.clone(), ValueType::make_union(any_key));
            }
            waits_on_variadic |= untyped && !self.call_arguments_settled();
            key_arguments = Some(keys);
        }

        // Resolve string-bound function-constrained generics to global function types.
        // When a generic with constraint `function` is bound to a string literal
        // (e.g. via `@overload fun(name: `F`, hook: F)` matching a call like
        // hooksecurefunc("FuncName", callback)), look up the string as a global
        // function name and re-bind the generic to the actual function type.
        // If the lookup fails (unknown function name), restore the constraint
        // type to avoid false-positive type-mismatch / generic-constraint-mismatch.
        if has_generics {
            self.resolve_string_bound_fn_generics(&generics, args, &generic_arg_indices, &mut generic_subs);
        }

        // `built` inside the return type. A call resolved again once its arguments have
        // a type builds then: what it builds is kept (`builder_call_memo`).
        if !waits_on_variadic && !awaits_elements
            && generics.iter().any(|(name, _)| name == crate::annotations::BUILT_GENERIC)
        {
            let built = self.built_generic_type(func_idx, args, func_expr_id, &generic_subs, expr_id);
            generic_subs.insert(crate::annotations::BUILT_GENERIC.to_string(), built);
        }

        // Propagate matched overload's fun() callback types into inline function params.
        // This enables contextual typing for patterns like:
        //   obj:SetScript("OnEvent", function(self, event, ...) end)
        // where the overload specifies the handler signature.
        self.propagate_overload_callback_params(matching_overload, is_method_call, func_expr_id, args, overload_self_offset, &generic_subs);

        // Propagate the callee's *function-level* @generic type vars into inline
        // callback params (e.g. `fun(value: V)` on `@generic K, V` + `@param tbl
        // table<K, V>`). Unlike class/receiver generics — applied before inference
        // by the earlier propagate_inline_callback_params call — these bind from the
        // sibling *arguments*, so they aren't known until infer_call_generic_subs has
        // run. Skip when an overload matched: propagate_overload_callback_params above
        // owns callback typing for the matched overload's signature.
        if matching_overload.is_none() && !generic_subs.is_empty() {
            let mut merged_subs = class_type_param_subs.clone();
            for (name, vt) in &generic_subs {
                // Only fold in concrete bindings — never lock a callback param to a
                // still-unbound type variable (worse than untyped, and it would block
                // later fixpoint refinement).
                if !matches!(vt, ValueType::TypeVariable(_)) {
                    merged_subs.insert(name.clone(), vt.clone());
                }
            }
            if !merged_subs.is_empty() {
                // Context = every substitutable name so the callee's `V`/`K` are
                // recognized as type variables and then replaced (mirrors the
                // class_gen_context construction above).
                let gen_context: Vec<(String, Option<String>)> =
                    merged_subs.keys().map(|k| (k.clone(), None)).collect();
                self.propagate_fn_generic_callback_params(
                    args, &param_annotations, self_offset, &gen_context, &merged_subs,
                );
            }
        }

        // Defer type-mismatch / need-check-nil diagnostics to post-resolution.
        // Resolve each arg so side effects (e.g. undefined-field checks on
        // FieldAccess expressions) are triggered during the fixpoint loop.
        let resolved_call_args = self.build_resolved_call_args(
            args, arg_ranges, func_idx, &func_args, &param_annotations, self_offset,
            matching_overload, overload_self_offset, &ambiguous_overload_ret_type,
            projected_f_idx, &generic_subs, &generic_arg_indices, &substitutable_generic_names,
            &array_bound_generics, &class_type_param_subs,
        );

        // Build per-call generic bindings with arg source ranges
        if ret_index == 0 {
            self.record_call_resolution(
                expr_id, func_expr_id, func_idx, args, arg_ranges, &param_annotations, self_offset,
                is_method_call, field_range, &generics, &class_type_param_subs, resolved_call_args,
                &mut generic_subs, &generic_arg_indices, &mut substitutable_generic_names,
                key_arguments.as_ref(),
            );
        }
        // A variadic generic's argument with no type yet: resolved again once it
        // has one, or after the deferred writes (`variadic_waiting_calls`).
        if waits_on_variadic {
            self.variadic_waiting_calls.insert(expr_id);
            return None;
        }
        // Resolved again once the writes into its table argument type it.
        if awaits_elements {
            return None;
        }
        let unbound_generics = self.unbound_generics(func_idx, *func, expr_id, &generic_subs);
        if ret_index == 0 && let Some(resolution) = self.ir.call_resolutions.get_mut(&expr_id) {
            resolution.unbound_generics.clone_from(&unbound_generics);
        }
        // A slot of a value per key is typed by its own, in a tuple-union's cases by
        // `try_case_return_type`.
        if let Some(keys) = &key_arguments
            && !self.func(func_idx).overloads.iter().any(|o| o.is_return_only)
        {
            let func = self.func(func_idx);
            match key_for_slot(keys, &func.return_annotations_raw, func.has_vararg_return, slot) {
                KeyedSlot::Unkeyed => {}
                KeyedSlot::Key(key) => {
                    generic_subs.insert(keys.generic.clone(), key);
                    key_arguments = None;
                }
                KeyedSlot::PastLast => return Some(ValueType::Nil),
            }
        }
        let context = ReturnContext::new(key_arguments.as_ref(), &unbound_generics);
        let callee = self.func(func_idx);
        let declared = callee.return_annotations.get(ret_index)
            .or_else(|| callee.return_annotations.last().filter(|_| callee.has_vararg_return));
        if declared.is_some_and(|ty| context.is_unbound_access(ty)) {
            self.ir.unbound_access_calls.insert(expr_id);
        } else {
            self.ir.unbound_access_calls.remove(&expr_id);
        }

        // Whichever case it returns, where only one gives a value with type args.
        let cases = self.func(func_idx).overloads.iter().filter(|o| o.is_return_only).count();
        if cases > 0 {
            self.cache_case_type_args(expr_id, func_idx, slot, &vec![true; cases], &generic_subs, context);
        }

        // Extract receiver expression once for both overload self<R> and primary @return self.
        let receiver_expr_id = if let Expr::FieldAccess { table: receiver_expr, .. } = self.expr(*func).clone() {
            Some(receiver_expr)
        } else {
            None
        };

        // `@overload fun(...): self` / `self<R>` — re-parameterize the receiver type.
        if let Some(rt) = self.try_overload_self_return(matching_overload, ret_index, func_idx, &generic_subs, receiver_expr_id, expr_id, context) {
            return Some(rt);
        }

        // @constructor: return the class table type
        if let Some(ctor_table_idx) = constructor_table_idx {
            return if ret_index == 0 {
                Some(ValueType::Table(Some(ctor_table_idx)))
            } else {
                None
            };
        }

        // @return self: resolve the receiver type (handles @builds-field / @built-name / self<X>).
        if returns_self
            && ret_index == 0
            && let Some(rt) = self.try_returns_self_return(func_idx, args, receiver_expr_id, &generic_subs, expr_id, context)
        {
            return Some(rt);
        }

        // @return built: return the accumulated built_table.
        if let Some(rt) = self.try_returns_built_return(func_idx, func, ret_index) {
            return Some(rt);
        }

        // @returns-enum: string-literal arguments build an enum-like table.
        if let Some(rt) = self.try_returns_enum(func_idx, args, arg_ranges, ret_index, expr_id) {
            return Some(rt);
        }

        // returns<F> projection for this return slot.
        self.note_projected_call(func_idx, *func, args, arg_ranges, &param_annotations, self_offset, &generic_subs);
        if let Some(vt) = self.try_returns_projection(func_idx, ret_index, matching_overload, &generic_subs, &func_args, self_offset, args, func, expr_id) {
            return vt;
        }

        // Check if any return-only overload implies nil at this return position.
        // If so, the primary return type should be unioned with nil (the function
        // can return nothing/nil via the return-only overload path).
        let return_overloads_may_nil = self.func(func_idx).return_overload_may_nil(ret_index);

        if let Some(rt) = self.try_overload_return_types(matching_overload, ret_index, &union_alt_func_indices, ambiguous_overload_ret_type, return_overloads_may_nil, &generic_subs, context) {
            // When the matched overload's return is a parameterized class
            // (e.g. `@overload fun(...): FramePool<T, Tp>`), the resolved `rt`
            // is just the bare class table — the `<T, Tp>` args are dropped.
            // Cache the concrete substituted type args under this call's ExprId
            // (mirroring the non-overload path in `try_generic_return_type`) so
            // a subsequent method call on the receiver (`pool:Acquire()`) can
            // re-substitute the class's type parameters.
            if !generic_subs.is_empty()
                && let Some(raw_ret) = matching_overload
                    .and_then(|o| o.returns_raw.get(ret_index)).cloned()
            {
                let fn_generics = self.func(func_idx).generic_constraints_raw.clone();
                self.cache_parameterized_return_type_args(expr_id, &raw_ret, &fn_generics, &generic_subs, context);
            }
            return Some(rt);
        }

        if union_alt_func_indices.is_empty() {
            match self.try_case_return_type(func_idx, slot, &generic_subs, context, expr_id) {
                GenericReturn::Value(vt) => return Some(vt),
                GenericReturn::Deferred => return None,
                GenericReturn::Fallthrough => {}
            }
        }

        // Generic substitution for non-overload return types.
        if !generic_subs.is_empty() {
            match self.try_generic_return_type(func_idx, ret_index, &generic_subs, context, &return_annotations, expr_id, return_overloads_may_nil) {
                GenericReturn::Value(vt) => return Some(vt),
                GenericReturn::Deferred => return None,
                GenericReturn::Fallthrough => {}
            }
        }

        self.finalize_call_return_type(func_idx, func, ret_index, expr_id, args, &generics, &generic_subs, context, return_overloads_may_nil, &union_alt_func_indices)
    }


    /// Build the call-site generic substitution maps (`generic_subs` plus the
    /// companion arg-index / substitutable / constraint-fallback sets) from the
    /// receiver and argument types. Runs only when the callee declares `@generic`s.
    /// Returns whether the call must wait: a variadic generic's argument (`Mixin(f,
    /// M)`'s `M`) has no type yet while the fixpoint runs.
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn infer_call_generic_subs(
        &mut self,
        func_idx: FunctionIndex,
        func: &ExprId,
        func_expr_id: ExprId,
        args: &[ExprId],
        arg_ranges: &[(u32, u32)],
        func_args: &[SymbolIndex],
        param_annotations: &[crate::annotations::AnnotationType],
        generics: &[(String, Option<ValueType>)],
        defclass: &Option<String>,
        self_offset: usize,
        is_method_call: bool,
        call_func_table_idx: Option<TableIndex>,
        generic_subs: &mut HashMap<String, ValueType>,
        generic_arg_indices: &mut HashMap<String, usize>,
        substitutable_generic_names: &mut HashSet<String>,
        constraint_fallback_names: &mut HashSet<String>,
        array_bound_generics: &mut HashSet<String>,
    ) -> bool {
        let mut waits = false;
        if !generics.is_empty() {
            let generic_names: Vec<String> = generics.iter().map(|(n, _)| n.clone()).collect();
            // Receiver binding runs FIRST so that class-generic parameters
            // (e.g. `@class C<T>` + `@param self C<T>` + `@param v T`) are
            // bound from the receiver's `@type C<X>` declaration rather than
            // from the arg's runtime type. The arg-binding loop below then
            // skips names already in `generic_subs`.
            if is_method_call {
                for (name, concrete) in self.bind_receiver_type_args(func_idx, *func) {
                    generic_subs.entry(name.clone()).or_insert_with(|| {
                        substitutable_generic_names.insert(name);
                        concrete
                    });
                }
            }
            if let Some(cf_table_idx) = call_func_table_idx {
                let class_type_params = self.table(cf_table_idx).class_type_params.clone();
                if !class_type_params.is_empty() {
                    let type_args = self.get_expr_type_args(func_expr_id);
                    for (pos, param_name) in class_type_params.iter().enumerate() {
                        if generic_names.contains(param_name) && !generic_subs.contains_key(param_name)
                            && let Some(concrete) = type_args.get(pos)
                            && !matches!(concrete, ValueType::TypeVariable(n) if n == param_name) {
                                generic_subs.insert(param_name.clone(), concrete.clone());
                                substitutable_generic_names.insert(param_name.clone());
                            }
                    }
                }
            }
            let mut untyped = super::UntypedGenericArgs::default();
            for (i, arg_expr_id) in args.iter().enumerate() {
                let arg_type = self.resolve_expr(*arg_expr_id);
                if arg_type.is_none() && let Some(ann) = param_annotations.get(i + self_offset) {
                    let named = generic_names.iter()
                        .filter(|name| crate::pre_globals::annotation_type_references_type_params(ann, std::slice::from_ref(name)));
                    let known = untyped.generics.len();
                    untyped.generics.extend(named.cloned());
                    if untyped.generics.len() > known {
                        untyped.args.push(*arg_expr_id);
                    }
                }
                if let Some(arg_type) = arg_type {
                    // Check if this param's type is a TypeVariable. Use the
                    // parameter's declaration version rather than the last: a param
                    // reassigned in the body (`msg = gsub(msg, ...)`) has its
                    // declared TypeVariable on the declaration, while later
                    // versions hold the reassigned concrete type.
                    let param_type = self.ir.param_decl_type(self.ir.func(func_idx), i + self_offset).cloned();
                    // `Table<U>` given a `Table<Row>` binds `U` to `Row`. Before a bare `U`
                    // beside it (`U | Table<U>`), which takes any other argument.
                    let class_bindings = param_annotations.get(i + self_offset)
                        .map(|annotation| self.class_argument_bindings(annotation, &generic_names, *arg_expr_id))
                        .unwrap_or_default();
                    for (name, mut bound) in class_bindings {
                        // One the call creating the argument left unbound says nothing.
                        let unbound = bound.contains_type_variable()
                            && !arg_ranges.get(i).is_some_and(|&(start, _)| self.ir.names_enclosing_generic(&bound, start));
                        if unbound || generic_subs.contains_key(&name) {
                            continue;
                        }
                        // The calling function's own generic has no fields to read. Those of
                        // its constraint, or else of the callee's, which it satisfies, are
                        // known.
                        if let ValueType::TypeVariable(own) = bound.strip_nil()
                            && let Some((_, Some(constraint))) = generics.iter().find(|(generic, _)| *generic == name)
                        {
                            bound = arg_ranges.get(i)
                                .and_then(|&(start, _)| self.ir.enclosing_generic_constraint(&own, start))
                                .unwrap_or_else(|| constraint.clone());
                        }
                        generic_arg_indices.insert(name.clone(), i);
                        substitutable_generic_names.insert(name.clone());
                        generic_subs.insert(name, bound);
                    }
                    // `T[K]` binds neither: the call types it from what binds them.
                    let binds = |name: &str| split_indexed_access(name).is_none();
                    if let Some(ValueType::TypeVariable(ref name)) = param_type {
                        if binds(name) && !generic_subs.contains_key(name) {
                            // Skip empty-union args (result of and-narrowing nil types:
                            // `x and func(x)` where x is nil → StripFalsy(nil) = Union([]))
                            // so a later argument can provide a meaningful type for inference.
                            if matches!(&arg_type, ValueType::Union(t) if t.is_empty()) {
                                // fall through to structural inference below
                            } else {
                            // For backtick params (`T` or unions containing `T`), resolve the string literal to a type
                            let inferred = if param_annotations.get(i + self_offset).is_some_and(crate::annotations::annotation_contains_backtick) {
                                self.resolve_backtick_arg(arg_expr_id, &arg_type)
                            } else if is_keyof_generic(self.func(func_idx), name) {
                                // Preserve literal value for keyof constraint validation
                                self.ir.key_argument_type(*arg_expr_id, arg_type.clone())
                            } else {
                                self.with_type_args(*arg_expr_id, arg_type.clone())
                            };
                            // Backtick-bound primitives (string, number, boolean)
                            // are safe for sibling substitution. Class types are
                            // promotional — the arg is the definition, not an instance.
                            if !matches!(&inferred, ValueType::Table(Some(_))) {
                                substitutable_generic_names.insert(name.clone());
                            }
                            generic_subs.insert(name.clone(), inferred);
                            generic_arg_indices.insert(name.clone(), i);
                            }
                        }
                    } else if let Some(ValueType::Union(ref types)) = param_type {
                        // Optional params have type Union(TypeVariable("P"), Nil) —
                        // extract the TypeVariable to infer the generic, stripping nil.
                        // If the arg is literally nil, skip insertion so the constraint
                        // fallback applies (avoids false generic-constraint-mismatch).
                        //
                        // When the raw annotation is `(fun(): T) | T`, prefer structural
                        // inference: matching the arg against the `fun(): T` member gives
                        // us T from its return, instead of binding T = Function.
                        let has_fun_member = param_annotations.get(i + self_offset)
                            .is_some_and(|ann| match ann {
                                crate::annotations::AnnotationType::Union(members) =>
                                    members.iter().any(|m| matches!(m, crate::annotations::AnnotationType::Fun(..))),
                                _ => false,
                            });
                        if has_fun_member
                            && let Some(annotation) = param_annotations.get(i + self_offset).cloned() {
                                let prev_len = generic_subs.len();
                                self.infer_generics_from_annotation(&annotation, &generic_names, generics, defclass, *arg_expr_id, generic_subs, array_bound_generics);
                                if generic_subs.len() > prev_len {
                                    for name in generic_subs.keys() {
                                        if !generic_arg_indices.contains_key(name) {
                                            substitutable_generic_names.insert(name.clone());
                                        }
                                        generic_arg_indices.entry(name.clone()).or_insert(i);
                                    }
                                }
                            }
                        if let Some(name) = types.iter().find_map(|t| match t {
                            ValueType::TypeVariable(n) if binds(n) => Some(n),
                            _ => None,
                        })
                            && !generic_subs.contains_key(name) {
                                let stripped = arg_type.strip_nil();
                                let is_nil_like = matches!(&stripped, ValueType::Nil) || matches!(&stripped, ValueType::Union(t) if t.is_empty());
                                if !is_nil_like {
                                    // Check if any member of the param annotation is a Backtick type —
                                    // if so, try to resolve a string literal argument as a type.
                                    let inferred = if param_annotations.get(i + self_offset)
                                        .is_some_and(crate::annotations::annotation_contains_backtick)
                                    {
                                        self.resolve_backtick_arg(arg_expr_id, &stripped)
                                    } else {
                                        self.with_type_args(*arg_expr_id, stripped)
                                    };
                                    generic_subs.insert(name.clone(), inferred.clone());
                                    generic_arg_indices.insert(name.clone(), i);
                                    if !matches!(&inferred, ValueType::Table(Some(_))) {
                                        substitutable_generic_names.insert(name.clone());
                                    }
                                }
                            }
                    } else if let Some(ValueType::Secret(ref inner)) = param_type
                        && let ValueType::TypeVariable(name) = &**inner
                        && generic_names.contains(name)
                        && !generic_subs.contains_key(name)
                    {
                        // `secret<T>` means "a possibly-secret T", so it binds `T`
                        // to the argument with its secrecy stripped, whether or not
                        // the argument is secret (`secretunwrap`).
                        generic_subs.insert(name.clone(), arg_type.strip_secret());
                        generic_arg_indices.insert(name.clone(), i);
                        substitutable_generic_names.insert(name.clone());
                    }
                    // Infer generics from structured param annotations (T[], table<K,V>)
                    let prev_len = generic_subs.len();
                    if let Some(annotation) = param_annotations.get(i + self_offset) {
                        self.infer_generics_from_annotation(annotation, &generic_names, generics, defclass, *arg_expr_id, generic_subs, array_bound_generics);
                    }
                    // Record arg index for any newly inferred generics
                    if generic_subs.len() > prev_len {
                        for name in generic_subs.keys() {
                            if !generic_arg_indices.contains_key(name) {
                                substitutable_generic_names.insert(name.clone());
                            }
                            generic_arg_indices.entry(name.clone()).or_insert(i);
                        }
                    }
                }
            }
            if untyped.args.is_empty() {
                self.untyped_generic_args.remove(&func_expr_id);
            } else {
                self.untyped_generic_args.insert(func_expr_id, untyped);
            }
            // Receiver binding now runs before the arg-inference loop above.

            // Bind variadic generics (`@generic ...M`): collect types from
            // excess arguments (beyond the positional params) into an Intersection.
            // Only one variadic generic per function is supported (first `...`-prefixed wins).
            if let Some(variadic_name) = generic_names.iter().find(|n| n.starts_with("...")).cloned()
                && !generic_subs.contains_key(&variadic_name)
            {
                // func_args contains declared params (excluding `...` vararg),
                // so this count gives the number of positional (non-variadic) params.
                // An argument with no type yet keeps the call waiting through the
                // fixpoint and the deferred field writes (a field one of those types
                // later); one still untyped after them is `any`, as an untyped
                // narrowed object is below: dropping it would leave `Mixin(f, mixin)`
                // just `f`'s type, checked without the members the mixin brings.
                let non_vararg_count = func_args.len() - self_offset;
                let excess: Vec<Option<ValueType>> = args.iter()
                    .skip(non_vararg_count)
                    .map(|&arg_expr_id| self.resolve_expr(arg_expr_id).map(|ty| self.with_type_args(arg_expr_id, ty)))
                    .collect();
                waits = !self.call_arguments_settled() && excess.iter().any(Option::is_none);
                let excess_types: Vec<ValueType> = if waits {
                    Vec::new()
                } else {
                    excess.into_iter().map(|t| t.unwrap_or(ValueType::Any)).collect()
                };
                if !excess_types.is_empty() {
                    let bound = if excess_types.len() == 1 {
                        excess_types.into_iter().next().unwrap()
                    } else {
                        ValueType::Intersection(excess_types)
                    };
                    generic_subs.insert(variadic_name.clone(), bound);
                    substitutable_generic_names.insert(variadic_name);
                }
            }

            // `@defclass` + backtick vararg (`` @param ... `T` ``): each string-literal
            // argument in the vararg region names an existing class embedded as a
            // parent of the created class — Ace's `NewAddon(name, "AceEvent-3.0", …)`
            // / `NewModule(name, prototype, …)` library-mixin idiom. The `` name: `T` ``
            // param already auto-created (or looked up) and bound the defclass class;
            // here we splice the mixin libraries onto its parent chain so
            // `self:RegisterEvent(…)`, hover, and completion see the embedded methods.
            if let Some(dc_name) = defclass.as_ref()
                && matches!(self.func(func_idx).vararg_annotation, Some(crate::annotations::AnnotationType::Backtick(_)))
                && let Some(&ValueType::Table(Some(class_idx))) = generic_subs.get(dc_name)
                && !class_idx.is_external()
            {
                // Locate the class-name argument (the string literal promoted to
                // this class) and embed every string-literal argument after it.
                // Matching on the class name — rather than a fixed positional
                // offset — handles the table-first overload (`NewAddon(obj, name, …)`)
                // and NewModule's prototype-or-lib slot uniformly.
                let class_name = self.table(class_idx).class_name.clone();
                if let Some(name_pos) = class_name.and_then(|cn| args.iter().position(|a| {
                    self.ir.string_literals.get(a).is_some_and(|s| s.as_str() == cn.as_str())
                })) {
                    let lib_names: Vec<String> = args.iter()
                        .skip(name_pos + 1)
                        .filter_map(|a| self.ir.string_literals.get(a).cloned())
                        .collect();
                    for lib in lib_names {
                        if let Some(parent_idx) = self.ir.classes.get(lib.as_str()).copied()
                            .or_else(|| self.ir.ext.classes.get(lib.as_str()).copied())
                        {
                            self.embed_class_parent(class_idx, parent_idx);
                        }
                    }
                }
            }

            // Bind generic from vararg projection (returns<F>): when the vararg
            // has a Return projection and F is not yet bound, look at the last
            // vararg argument — if it's a function call, bind F to that callee.
            let vararg_return_proj_name = match &self.func(func_idx).vararg_projection {
                Some(crate::types::ProjectionKind::Return(n, _)) => Some(n.clone()),
                _ => None,
            };
            if let Some(proj_name) = vararg_return_proj_name
                && !generic_subs.contains_key(&proj_name)
            {
                // The last argument in the vararg region may be a multi-return
                // function call — bind F to its callee's function type.
                let non_vararg_count = func_args.len() - self_offset;
                if args.len() > non_vararg_count
                    && let Some(&last_arg) = args.last()
                    && let Expr::FunctionCall { func: callee_expr, .. } = self.expr(last_arg).clone()
                    && let Some(ValueType::Function(Some(f_idx))) = self.resolve_expr(callee_expr)
                {
                    generic_subs.insert(proj_name.clone(), ValueType::Function(Some(f_idx)));
                    substitutable_generic_names.insert(proj_name);
                }
            }

            // Fallback: for any generic not inferred, use its constraint type.
            // Track which generics were set by this fallback so overload
            // re-inference can override them with actual call-site bindings.
            for (name, constraint) in generics {
                if !generic_subs.contains_key(name)
                    && let Some(ct) = constraint {
                        generic_subs.insert(name.clone(), ct.clone());
                        constraint_fallback_names.insert(name.clone());
                    }
            }

            // Narrows-arg intersection preservation (`Mixin(x, M)` → `T & ...M`):
            // the narrowed param's generic `T` is the *original* type of `x`. When
            // that type is statically unknown (e.g. `x` is an unannotated param),
            // neither the per-arg loop nor the constraint fallback above can bind
            // `T`, so the intersection return would collapse to just the mixins
            // (`...M`) — wrongly restricting field access on the combined value to
            // the mixin's own fields and producing false `undefined-field` on the
            // object's pre-existing methods. As a last resort, bind a still-unbound
            // narrowed generic to `any` so the result stays a top-level intersection
            // (whose `any` member keeps `undefined-field` from checking it). Runs
            // *after* the constraint fallback so a constrained narrowed generic
            // (`@generic T: Frame`) keeps its more precise bound (`Frame & ...M`)
            // rather than degrading to `any & ...M`.
            if let Some(narrow_idx) = self.func(func_idx).narrows_arg
                && let Some(ValueType::TypeVariable(name)) = self.ir
                    .param_decl_type(self.ir.func(func_idx), (narrow_idx - 1) + self_offset).cloned()
                && !generic_subs.contains_key(&name)
            {
                generic_subs.insert(name, ValueType::Any);
            }
        }
        waits
    }

    /// Splice `parent_idx` onto `class_idx`'s parent chain and inherit its
    /// *transitively-flattened* fields and accessors (idempotent, nearest member
    /// wins). Embeds an Ace library class named by a `@defclass` backtick-vararg
    /// call into the created class. `class_idx` must be a local (non-external)
    /// table; `parent_idx` may be a stub class — `self.table()` routes external
    /// parents fine. The transitive copy is what lets completion/hover (which read
    /// the class's own `fields` map) see methods the parent *itself* inherits —
    /// e.g. `AceEvent-3.0`'s methods live on its `AceEvent` parent, not on it.
    fn embed_class_parent(&mut self, class_idx: TableIndex, parent_idx: TableIndex) {
        if class_idx == parent_idx
            || self.ir.tables[class_idx.val()].parent_classes.contains(&parent_idx)
        {
            return;
        }
        self.ir.tables[class_idx.val()].parent_classes.push(parent_idx);
        // Collect the parent's own plus all transitively-inherited members
        // (cycle-safe, nearest-wins) before touching the class, so the immutable
        // walk borrows release before the mutable inserts below.
        let mut fields: HashMap<String, crate::types::FieldInfo> = HashMap::default();
        let mut accessors: HashMap<String, crate::annotations::Visibility> = HashMap::default();
        let mut visited: HashSet<TableIndex> = HashSet::default();
        let mut stack = vec![parent_idx];
        while let Some(idx) = stack.pop() {
            if !visited.insert(idx) { continue; }
            let t = self.table(idx);
            for (k, v) in &t.fields {
                fields.entry(k.clone()).or_insert_with(|| v.clone());
            }
            for (k, v) in &t.accessors {
                accessors.entry(k.clone()).or_insert(*v);
            }
            for &p in &t.parent_classes {
                stack.push(p);
            }
        }
        for (k, v) in fields {
            self.ir.tables[class_idx.val()].fields.entry(k).or_insert(v);
        }
        for (k, v) in accessors {
            self.ir.tables[class_idx.val()].accessors.entry(k).or_insert(v);
        }
    }

    /// Re-infer generic bindings from a matched `@overload`'s parameter layout.
    /// The initial inference used the primary signature, which may map arguments
    /// to different positions than the overload (e.g. a 2-arg overload vs 3-arg primary).
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn reinfer_overload_generics(
        &mut self,
        overload: &ResolvedOverload,
        args: &[ExprId],
        generics: &[(String, Option<ValueType>)],
        overload_self_offset: usize,
        generic_subs: &mut HashMap<String, ValueType>,
        generic_arg_indices: &mut HashMap<String, usize>,
        substitutable_generic_names: &mut HashSet<String>,
        constraint_fallback_names: &mut HashSet<String>,
        array_bound_generics: &mut HashSet<String>,
    ) {
        let generic_names: Vec<String> = generics.iter().map(|(n, _)| n.clone()).collect();
        for (i, arg_expr_id) in args.iter().enumerate() {
            let Some(arg_type) = self.resolve_expr(*arg_expr_id) else { continue };
            let param_type = overload.params.get(i + overload_self_offset)
                .and_then(|p| p.typ.as_ref());
            let Some(param_type) = param_type else { continue };
            // Direct TypeVariable: T → infer T = arg_type.
            // Allow overriding constraint-fallback bindings since
            // the overload may map args to different positions than
            // the primary (e.g. 2-arg overload vs 3-arg primary).
            if let ValueType::TypeVariable(name) = param_type
                && generic_names.contains(name)
                && (!generic_subs.contains_key(name) || constraint_fallback_names.contains(name))
            {
                    generic_subs.insert(name.clone(), arg_type.clone());
                    constraint_fallback_names.remove(name);
                    generic_arg_indices.insert(name.clone(), i);
                    substitutable_generic_names.insert(name.clone());
                }
            // Table with TypeVariable value_type: T[] → infer T from array elements
            if let ValueType::Table(Some(idx)) = param_type {
                let vt_name = self.table(*idx).value_type.clone();
                if let Some(ValueType::TypeVariable(name)) = &vt_name
                    && generic_names.contains(name) && !generic_subs.contains_key(name)
                        && let Some(elem_type) = self.infer_array_element_type(*arg_expr_id) {
                            generic_subs.insert(name.clone(), elem_type);
                            generic_arg_indices.entry(name.clone()).or_insert(i);
                            substitutable_generic_names.insert(name.clone());
                            array_bound_generics.insert(name.clone());
                        }
            }
            // Function with TypeVariable return: fun(...): R → infer R
            // from the argument function's return type.
            if let ValueType::Function(Some(fn_idx)) = param_type {
                let fn_ret_anns = self.func(*fn_idx).return_annotations.clone();
                // Hoist outside the loop: the result depends only on
                // arg_expr_id, not on the loop variable.
                let mut type_info = None;
                for ret_vt in &fn_ret_anns {
                    if let ValueType::TypeVariable(name) = ret_vt
                        && generic_names.contains(name)
                        && (!generic_subs.contains_key(name) || constraint_fallback_names.contains(name))
                    {
                        let info = type_info.get_or_insert_with(|| self.arg_function_type_info(*arg_expr_id));
                        if let Some(ref arg_ret) = info.ret {
                            generic_subs.insert(name.clone(), arg_ret.clone());
                            constraint_fallback_names.remove(name);
                            substitutable_generic_names.insert(name.clone());
                        }
                    }
                }
            }
        }
    }

    /// Re-bind generics whose `function` constraint was matched to a string literal
    /// (e.g. `hooksecurefunc("Name", cb)`): look the name up as a global function and
    /// rebind to its type, or restore the constraint type when the lookup fails.
    fn resolve_string_bound_fn_generics(
        &mut self,
        generics: &[(String, Option<ValueType>)],
        args: &[ExprId],
        generic_arg_indices: &HashMap<String, usize>,
        generic_subs: &mut HashMap<String, ValueType>,
    ) {
        for (name, constraint) in generics {
            if matches!(constraint, Some(ValueType::Function(None)))
                && matches!(generic_subs.get(name), Some(ValueType::String(_)))
                && let Some(&arg_idx) = generic_arg_indices.get(name)
                && let Some(&arg_expr) = args.get(arg_idx)
            {
                let fn_name = self.ir.string_literals.get(&arg_expr)
                    .cloned()
                    .or_else(|| self.resolve_string_literal_through_expr(&arg_expr));
                if let Some(fn_name) = fn_name
                    && let Some(func_type) = self.resolve_global_function_type(&fn_name)
                {
                    generic_subs.insert(name.clone(), func_type);
                } else {
                    // Unknown function name — restore the constraint type
                    // so F stays as `function` (not `string`), preventing
                    // generic-constraint-mismatch and type-mismatch false positives.
                    generic_subs.insert(name.clone(), constraint.clone().unwrap());
                }
            }
        }
    }

    /// Widen the element type of an array-bound generic for a sibling-argument
    /// check by decomposing intersections into a union of their facets: a
    /// top-level `Frame & Template` becomes `Frame | Template`, and any
    /// intersection nested inside a union (the heterogeneous-array case, since
    /// `infer_array_element_type` returns a union of per-element types) is
    /// flattened in place. The result is a common supertype that accepts a value
    /// sharing any facet (a plain `Frame`) while still rejecting an unrelated
    /// value (it matches no facet). Any other type is returned unchanged. See
    /// the call site in `build_resolved_call_args`.
    fn widen_array_element_type(vt: ValueType) -> ValueType {
        match vt {
            ValueType::Intersection(members) => ValueType::make_union(members),
            ValueType::Union(members) => {
                let mut flat: Vec<ValueType> = Vec::new();
                for m in members {
                    match m {
                        ValueType::Intersection(inner) => flat.extend(inner),
                        other => flat.push(other),
                    }
                }
                ValueType::make_union(flat)
            }
            other => other,
        }
    }

    /// Resolve each call argument and build its `ResolvedCallArg` (expected type with
    /// generic substitutions applied, param name, ranges, type-args) for the deferred
    /// type-mismatch / need-check-nil diagnostics. Resolving each arg also drives the
    /// fixpoint side effects (e.g. undefined-field checks on field-access args).
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn build_resolved_call_args(
        &mut self,
        args: &[ExprId],
        arg_ranges: &[(u32, u32)],
        func_idx: FunctionIndex,
        func_args: &[SymbolIndex],
        param_annotations: &[crate::annotations::AnnotationType],
        self_offset: usize,
        matching_overload: Option<&ResolvedOverload>,
        overload_self_offset: usize,
        ambiguous_overload_ret_type: &Option<ValueType>,
        projected_f_idx: Option<FunctionIndex>,
        generic_subs: &HashMap<String, ValueType>,
        generic_arg_indices: &HashMap<String, usize>,
        substitutable_generic_names: &HashSet<String>,
        array_bound_generics: &HashSet<String>,
        class_type_param_subs: &HashMap<String, ValueType>,
    ) -> Vec<ResolvedCallArg> {
        let mut resolved_call_args: Vec<ResolvedCallArg> = Vec::new();
        for (i, arg_expr_id) in args.iter().enumerate() {
            self.resolve_expr(*arg_expr_id);
            let skip_if_nil = matching_overload.and_then(|o| o.params.get(i + overload_self_offset))
                .is_some_and(|p| p.optional);
            // Compute expected parameter type
            let expected_type = if let Some(overload) = matching_overload {
                overload.params.get(i + overload_self_offset).and_then(|p| p.typ.clone())
            } else if i + self_offset < func_args.len() {
                self.ir.param_decl_type(self.ir.func(func_idx), i + self_offset).cloned()
            } else if let Some(f_idx) = projected_f_idx
                && matches!(self.func(func_idx).vararg_projection, Some(crate::types::ProjectionKind::Params(_)))
            {
                let non_vararg_count = func_args.len() - self_offset;
                i.checked_sub(non_vararg_count).and_then(|pos| {
                    self.ir.param_decl_type(self.ir.func(f_idx), pos).cloned()
                })
            } else if let Some(va) = self.func(func_idx).vararg_annotation.clone() {
                // A backtick vararg (`` ...: `T` ``) accepts any string (it names a
                // type — the Ace `NewAddon(name, "AceEvent-3.0", …)` embed idiom), so
                // don't type-check each vararg against the promoted class.
                if matches!(va, crate::annotations::AnnotationType::Backtick(_)) {
                    None
                } else {
                    let raw_generics = self.func(func_idx).generic_constraints_raw.clone();
                    // Skip variadic generics (`...M`): the bound type represents the
                    // combined type of ALL excess args, not each individual one.
                    self.resolve_annotation_type_gen(&va, &raw_generics)
                        .filter(|vt| !matches!(vt, ValueType::TypeVariable(n) if n.starts_with("...")))
                }
            } else {
                None
            };
            // When a @param annotation is fun(...), resolve_annotation_type returns
            // Function(None) which loses all structural info. Recover it as a
            // FunctionSig so type-mismatch can structurally compare param/return types.
            // Generic type variables in the fun() annotation are resolved to TypeVariable
            // here; the substitute_generics_deep pass below substitutes them with bound
            // types. If a generic is bound from THIS argument (self-exclusion at line
            // generic_arg_indices), the FunctionSig keeps unsubstituted type variables
            // and is filtered out by type_contains_type_variable_deep — producing a
            // conservative false negative rather than a false positive.
            let expected_type = match expected_type {
                Some(ValueType::Function(None)) => {
                    let ann_idx = i + self_offset;
                    if let Some(ann) = param_annotations.get(ann_idx) {
                        if let Some(sig) = crate::annotations::extract_fun_sig(
                            ann, &self.ir.alias_fun_types, &self.ir.ext.alias_fun_types,
                        ) {
                            let generics = &self.func(func_idx).generic_constraints_raw;
                            let shape_params: Vec<ShapeParam> = sig.params.iter().map(|p| {
                                let ty = self.resolve_annotation_type_gen(&p.typ, generics)
                                    .unwrap_or(ValueType::Any);
                                ShapeParam { name: p.name.clone(), ty, optional: p.optional }
                            }).collect();
                            let shape_returns: Vec<ValueType> = sig.returns.iter()
                                .filter_map(|r| self.resolve_annotation_type_gen(r, generics))
                                .collect();
                            Some(ValueType::FunctionSig(Box::new(FunctionShape {
                                params: shape_params,
                                returns: shape_returns,
                                is_vararg: sig.is_vararg,
                            })))
                        } else {
                            Some(ValueType::Function(None))
                        }
                    } else {
                        Some(ValueType::Function(None))
                    }
                }
                other => other,
            };
            // Remember whether this parameter's type is exactly a generic `T`
            // bound from an array `T[]` argument, so the post-substitution
            // relaxation below can widen its intersection element type. (See the
            // `array_bound_generics` note in `resolve_function_call`.)
            let array_bound_param = matches!(&expected_type,
                Some(ValueType::TypeVariable(n)) if array_bound_generics.contains(n));
            let list_of_generic = expected_type.as_ref().filter(|t| self.array_type_var(t, func_idx).is_some()).cloned();
            // Apply generic substitutions and filter out unresolved type variables.
            // Exclude generics bound from THIS argument — checking an argument
            // against a type derived from itself is circular and produces false
            // positives when the argument's type is later widened (e.g. table
            // mutation inside a `for ... in pairs(t)` loop body).
            let expected_type = expected_type.map(|et| {
                if !substitutable_generic_names.is_empty() {
                    let structural_subs: HashMap<String, ValueType> = generic_subs.iter()
                        .filter(|(k, _)| substitutable_generic_names.contains(k.as_str()))
                        .filter(|(k, _)| generic_arg_indices.get(k.as_str()).copied() != Some(i))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    if !structural_subs.is_empty() {
                        self.substitute_generics_deep(&et, &structural_subs)
                    } else {
                        et
                    }
                } else {
                    et
                }
            }).filter(|et| !matches!(et, ValueType::TypeVariable(_)))
            .filter(|et| !self.type_contains_type_variable_deep(et));
            // When the parameter is a generic `T` bound from an array `T[]` arg
            // (e.g. `table.insert(arr, value)`), relax the element type so a
            // sibling value sharing a common supertype with the array's
            // most-specific element type-checks: decompose each intersection
            // (`Frame & Template`) into a union of its facets (`Frame | Template`).
            // A genuinely-unrelated value (string, number) still matches no facet
            // and is flagged. Only this per-arg expected type is relaxed — the
            // binding itself (used for `ipairs`/`pairs` reads) stays precise.
            let expected_type = if array_bound_param {
                expected_type.map(Self::widen_array_element_type)
            } else {
                expected_type
            };
            // When multiple overloads tied at 0 mismatches, we know the call is
            // valid against at least one overload — suppress type-mismatch checks.
            let expected_type = if ambiguous_overload_ret_type.is_some() { None } else { expected_type };
            // A table this call stores elements into (`table.insert(list, v)`) takes
            // its element type from the stored values, so checking it against `T[]`
            // would check the list against one of its own values.
            let expected_type = expected_type.filter(|_| !self.call_stores_into(*arg_expr_id));
            // `T` binds to what the argument holds, so only its keys can mismatch a `T[]`.
            let expected_type = expected_type.or_else(|| {
                let list = list_of_generic.filter(|_| ambiguous_overload_ret_type.is_none())?;
                self.list_expected_of_map(*arg_expr_id, &list, func_idx)
            });
            // A handler method's parameter typed by the payload of an event it handles
            // declares no type a direct call (`self:OnUpdate(nil, "player")`) must match.
            let expected_type = expected_type.filter(|_| !self.event_payload_param(func_idx, i + self_offset));
            // Skip backtick params (type-name string literals)
            let skip_backtick = matching_overload.is_none()
                && param_annotations.get(i + self_offset).is_some_and(crate::annotations::annotation_contains_backtick);
            if skip_backtick && expected_type.is_some() {
                continue;
            }
            let param_name: String = if let Some(overload) = matching_overload {
                overload.params.get(i + overload_self_offset).map(|p| p.name.clone()).unwrap_or_else(|| "?".to_string())
            } else if let Some(&param_sym_idx) = func_args.get(i + self_offset) {
                if let SymbolIdentifier::Name(n) = &self.sym(param_sym_idx).id { n.clone() } else { "?".to_string() }
            } else if self.func(func_idx).vararg_annotation.is_some() {
                "...".to_string()
            } else {
                "?".to_string()
            };
            let primary_param_type = if matching_overload.is_some() {
                func_args.get(i + self_offset).and_then(|&sym_idx| {
                    let sym = self.sym(sym_idx);
                    let name_matches = if let SymbolIdentifier::Name(n) = &sym.id {
                        *n == param_name
                    } else {
                        false
                    };
                    if name_matches {
                        self.ir.param_decl_type(self.ir.func(func_idx), i + self_offset).cloned()
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            if let Some(&(start, end)) = arg_ranges.get(i) {
                let actual_type_args = self.get_expr_type_args(*arg_expr_id);
                // A table literal has none of its own; what it holds is typed by these.
                // `param_annotations` aren't those of an overload the call matches.
                let compared = if actual_type_args.is_empty() {
                    matches!(self.expr(*arg_expr_id), Expr::TableConstructor(_))
                } else {
                    matching_overload.is_none()
                };
                let expected_parameterized = param_annotations.get(i + self_offset).filter(|_| compared)
                    .map(|ann| self.param_class_args(ann, func_idx, class_type_param_subs))
                    .unwrap_or_default();
                // A trailing call/`...` argument that is followed by another *named*
                // parameter may fan its (possibly multiple) values out across those
                // later params, leaving them conspicuously unhinted — so a lone `a:`
                // label misrepresents the mapping. Flag it for the hint collector to
                // skip. This is a structural heuristic: the call's actual return arity
                // isn't checked, so a single-return call here (already an arity error)
                // is also flagged. A trailing value flowing only into a *vararg* is
                // deliberately left alone — the vararg is unnamed and never hinted, so
                // the leading param's hint stays accurate. Overload matches keep the
                // simpler per-position behavior.
                let suppress_param_name_hint = matching_overload.is_none()
                    && i + 1 == args.len()
                    && matches!(self.expr(*arg_expr_id),
                        Expr::FunctionCall { .. } | Expr::VarArgs(..))
                    && func_args.get(i + self_offset + 1).is_some();
                resolved_call_args.push(ResolvedCallArg {
                    expected_type, arg_expr: *arg_expr_id, param_name,
                    skip_if_nil, primary_param_type, start, end,
                    actual_type_args, expected_parameterized, suppress_param_name_hint,
                });
            }
        }
        resolved_call_args
    }

    /// True if `vt` is or contains (through intersections/unions) a `keyof X`.
    fn type_contains_keyof(vt: &ValueType) -> bool {
        match vt {
            ValueType::KeyOf(_) => true,
            ValueType::Intersection(m) | ValueType::Union(m) => m.iter().any(Self::type_contains_keyof),
            _ => false,
        }
    }

    /// Resolve a `keyof X` target name to what gives its keys: `KEYOF_SELF_TARGET` via
    /// `receiver`, a generic name via `generic_subs` (of which the receiver's type args
    /// bind `receiver_subs`), else a bare class name via the
    /// local/external class tables. The shared head of `flatten_keyof` and
    /// `keyof_targets`.
    fn resolve_keyof_target(
        &self,
        target: &str,
        receiver: Option<TableIndex>,
        generic_subs: &HashMap<String, ValueType>,
        receiver_subs: &HashMap<String, ValueType>,
    ) -> Option<Vec<KeyofSource>> {
        if target == crate::annotations::KEYOF_SELF_TARGET {
            receiver.map(|idx| vec![KeyofSource::Table(idx)])
        } else if let Some(sources) = generic_subs.get(target)
            .and_then(|bound| bound.keyof_sources(receiver_subs.get(target) == Some(bound)))
        {
            Some(sources)
        } else {
            self.ir.classes.get(target).or_else(|| self.ir.ext.classes.get(target)).map(|&idx| vec![KeyofSource::Table(idx)])
        }
    }

    /// What a `keyof X` type (possibly nested in a `Union`/`Intersection`)
    /// resolves to — the go-to-definition target, *without* building the
    /// key-string union that `flatten_keyof` produces. Returns the first resolvable
    /// `keyof` target found.
    fn keyof_targets(
        &self,
        vt: &ValueType,
        receiver: Option<TableIndex>,
        generic_subs: &HashMap<String, ValueType>,
        receiver_subs: &HashMap<String, ValueType>,
    ) -> Option<Vec<KeyofSource>> {
        match vt {
            ValueType::KeyOf(target) => self.resolve_keyof_target(target, receiver, generic_subs, receiver_subs),
            ValueType::Intersection(members) | ValueType::Union(members) => members
                .iter()
                .find_map(|m| self.keyof_targets(m, receiver, generic_subs, receiver_subs)),
            _ => None,
        }
    }

    /// Replace every `keyof X` in `vt` with a union of `X`'s key string-literals,
    /// resolving `self` via `receiver` and generic names via `generic_subs` (and a
    /// bare class name via the class tables). Records the resolved targets in
    /// `target_out` for the go-to-definition / hover path. An unresolvable target
    /// degrades to plain `string` so no false type-mismatch is reported.
    fn flatten_keyof(
        &self,
        vt: ValueType,
        receiver: Option<TableIndex>,
        generic_subs: &HashMap<String, ValueType>,
        receiver_subs: &HashMap<String, ValueType>,
        target_out: &mut Option<Vec<KeyofSource>>,
    ) -> ValueType {
        match vt {
            ValueType::KeyOf(target) => {
                match self.resolve_keyof_target(&target, receiver, generic_subs, receiver_subs) {
                    Some(sources) => {
                        let keys = self.ir.keyof_key_names(&sources).into_iter()
                            .map(|name| ValueType::String(Some(name)))
                            .chain(self.ir.keyof_index_types(&sources))
                            .collect();
                        *target_out = Some(sources);
                        ValueType::Union(keys)
                    }
                    None => ValueType::String(None),
                }
            }
            ValueType::Intersection(members) => ValueType::Intersection(
                members.into_iter().map(|m| self.flatten_keyof(m, receiver, generic_subs, receiver_subs, target_out)).collect(),
            ),
            ValueType::Union(members) => ValueType::Union(
                members.into_iter().map(|m| self.flatten_keyof(m, receiver, generic_subs, receiver_subs, target_out)).collect(),
            ),
            other => other,
        }
    }

    /// Record the `CallResolution` for this call (when resolving the first return
    /// slot): the per-call generic bindings, method-decl subs for hover, the receiver
    /// class table, and any `expression<C, R>` argument metadata — inferring a generic
    /// `R` from the expression body where the method declares it.
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn record_call_resolution(
        &mut self,
        expr_id: ExprId,
        func_expr_id: ExprId,
        func_idx: FunctionIndex,
        args: &[ExprId],
        arg_ranges: &[(u32, u32)],
        param_annotations: &[crate::annotations::AnnotationType],
        self_offset: usize,
        is_method_call: bool,
        field_range: Option<(u32, u32)>,
        generics: &[(String, Option<ValueType>)],
        class_type_param_subs: &HashMap<String, ValueType>,
        resolved_call_args: Vec<ResolvedCallArg>,
        generic_subs: &mut HashMap<String, ValueType>,
        generic_arg_indices: &HashMap<String, usize>,
        substitutable_generic_names: &mut HashSet<String>,
        key_arguments: Option<&KeyArguments>,
    ) {
        let mut generic_subs_ir: Vec<GenericBinding> = generic_subs.iter()
            .map(|(name, vt)| {
                let arg_range = generic_arg_indices.get(name)
                    .and_then(|&idx| arg_ranges.get(idx).copied());
                (name.clone(), vt.clone(), arg_range)
            })
            .collect();

        // Record method-level generic bindings (A, R, etc.) alongside class
        // type-param subs so hover shows bound concrete types in the signature.
        // Done before inserting CallResolution so generic_subs_ir can be moved
        // into it without cloning.
        if is_method_call && !generic_subs_ir.is_empty()
            && let Some(range) = field_range
        {
            let entry = self.method_decl_subs.entry(range).or_default();
            for (name, vt, _) in &generic_subs_ir {
                if !matches!(vt, ValueType::TypeVariable(_)) {
                    entry.insert(name.clone(), vt.clone());
                }
            }
        }
        if let Some(keys) = key_arguments {
            generic_subs_ir.retain(|(name, ..)| *name != keys.generic);
            generic_subs_ir.extend(keys.keys.iter()
                .map(|(arg, key)| (keys.generic.clone(), key.clone(), arg_ranges.get(*arg).copied())));
        }

        // Resolve the receiver's class table for method calls. Reused for
        // `keyof self` constraint validation (stored on CallResolution) and
        // for `expression<C, R>` parameter detection below.
        let receiver_table_idx = if is_method_call {
            let receiver_expr = match self.expr(func_expr_id) {
                Expr::FieldAccess { table, .. } => Some(*table),
                _ => None,
            };
            receiver_expr.and_then(|re| match self.resolve_expr(re) {
                Some(ValueType::Table(Some(idx))) => Some(idx),
                _ => None,
            })
        } else { None };

        // Flatten `keyof X` parameter types (direct or inside an intersection/union)
        // to a union of the target's key string-literals, now that the receiver table
        // is known. Type-mismatch and completion then reuse the normal string-enum
        // machinery, and each keyof arg's resolved target table is remembered for
        // go-to-definition / hover on the string literal.
        let mut resolved_call_args = resolved_call_args;
        let mut keyof_arg_targets: HashMap<usize, Vec<KeyofSource>> = HashMap::default();
        for (i, arg) in resolved_call_args.iter_mut().enumerate() {
            if arg.expected_type.as_ref().is_some_and(Self::type_contains_keyof)
                && let Some(et) = arg.expected_type.take()
            {
                let mut target = None;
                let flat = self.flatten_keyof(et, receiver_table_idx, &*generic_subs, class_type_param_subs, &mut target);
                if let Some(t) = target { keyof_arg_targets.insert(i, t); }
                arg.expected_type = Some(flat);
            }
        }

        self.ir.call_resolutions.insert(expr_id, CallResolution {
            func_idx,
            expected_args: resolved_call_args,
            generic_subs: generic_subs_ir,
            key_arguments: key_arguments.cloned(),
            unbound_generics: Vec::new(),
            projected_f_idx: None,
            receiver_param_subs: class_type_param_subs.clone(),
            receiver_table_idx,
            keyof_arg_targets,
        });

        // Detect expression<C, R> parameters and record them for diagnostics/queries
        for (i, arg_expr_id) in args.iter().enumerate() {
            if let Some(crate::annotations::AnnotationType::Parameterized(base, type_args)) =
                param_annotations.get(i + self_offset)
                && base == "expression" && !type_args.is_empty()
                && let Some(&(start, end)) = arg_ranges.get(i)
            {
                let (table_idxs, context_incomplete) = self.resolve_expression_tables(&type_args[0], receiver_table_idx, class_type_param_subs);
                if !table_idxs.is_empty() {
                    // When the result type `R` is one of the method's generic
                    // type parameters, infer it from the expression body and
                    // bind it (so `@return Schema<R>` becomes `Schema<number>`
                    // etc.). Otherwise R is a fixed constraint to check against.
                    let r_generic = match type_args.get(1) {
                        Some(crate::annotations::AnnotationType::Simple(name))
                            if generics.iter().any(|(g, _)| g == name) => Some(name.clone()),
                        _ => None,
                    };
                    let return_type = if r_generic.is_some() {
                        None
                    } else {
                        type_args.get(1).and_then(|rt| self.resolve_annotation_type(rt))
                    };
                    if let Some(rname) = r_generic
                        && !generic_subs.contains_key(&rname)
                        && let Some(content) = self.ir.string_literals.get(arg_expr_id).cloned()
                    {
                        let wrapped = format!("return {content}");
                        let expr_tree = crate::syntax::parser::Parser::new(&wrapped).parse();
                        let inferred = crate::diagnostics::expression_type::infer_expression_type(
                            &expr_tree,
                            &|word: &str| table_idxs.iter()
                                .find_map(|&idx| self.get_field(idx, word)
                                    .and_then(|fi| {
                                        let ty = fi.annotation.clone()?;
                                        // Lateinit (T!) fields strip nil for static access
                                        // (no need-check-nil), but in expression<> strings
                                        // the expression evaluates at runtime when the field
                                        // may still be unset, so include nil to avoid a false
                                        // positive type-mismatch on the generic R binding.
                                        if fi.lateinit {
                                            Some(ValueType::make_union(vec![ty, ValueType::Nil]))
                                        } else {
                                            Some(ty)
                                        }
                                    })),
                        );
                        if let Some(t) = inferred
                            && !matches!(t, ValueType::Any)
                        {
                            substitutable_generic_names.insert(rname.clone());
                            generic_subs.insert(rname, t);
                        }
                    }
                    self.ir.expression_args.insert(*arg_expr_id, crate::analysis::ExpressionArg {
                        table_idxs,
                        return_type,
                        str_range: (start, end),
                        context_incomplete,
                    });
                }
            }
        }
    }

    /// `@overload fun(...): self` / `self<R>`: re-parameterize the receiver type.
    /// Runs before the primary `@return self` check since both may be set.
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn try_overload_self_return(
        &mut self,
        matching_overload: Option<&ResolvedOverload>,
        ret_index: usize,
        func_idx: FunctionIndex,
        generic_subs: &HashMap<String, ValueType>,
        receiver_expr_id: Option<ExprId>,
        expr_id: ExprId,
        context: ReturnContext,
    ) -> Option<ValueType> {
        if let Some(overload) = matching_overload
            && let Some(ref self_args) = overload.returns_self_type_args
            && ret_index == 0
        {
            let receiver_type = receiver_expr_id.and_then(|re| self.resolve_expr(re));
            if let Some(rt) = receiver_type {
                if !self_args.is_empty() {
                    self.resolve_self_return_type_args(
                        self_args, func_idx, generic_subs, receiver_expr_id, expr_id, context,
                    );
                } else {
                    // Plain self: propagate receiver's type args
                    if let Some(re) = receiver_expr_id {
                        let receiver_args = self.get_expr_type_args(re);
                        if !receiver_args.is_empty() {
                            self.call_type_args.insert(expr_id, receiver_args);
                        }
                    }
                }
                return Some(rt);
            }
        }
        None
    }

    /// `@return self`: resolve the receiver type, applying `@builds-field` /
    /// `@built-name` / `self<X>` re-parameterization. Caller gates on
    /// `returns_self && ret_index == 0`.
    fn try_returns_self_return(
        &mut self,
        func_idx: FunctionIndex,
        args: &[ExprId],
        receiver_expr_id: Option<ExprId>,
        generic_subs: &HashMap<String, ValueType>,
        expr_id: ExprId,
        context: ReturnContext,
    ) -> Option<ValueType> {
        let receiver_type = receiver_expr_id.and_then(|re| self.resolve_expr(re));
        if let Some(rt) = receiver_type {
            let rt = match rt {
                ValueType::Table(Some(recv_idx)) => match self.build_on_receiver(func_idx, args, receiver_expr_id?, recv_idx, generic_subs, expr_id) {
                    Some(new_idx) => ValueType::Table(Some(new_idx)),
                    None => rt,
                },
                other => other,
            };
            // @return self<X>: re-parameterize the receiver with the given
            // class type args. Resolve them (substituting any of the method's
            // own generics) and cache under this call's ExprId so display and
            // downstream resolution reconstruct `Class<X>`.
            if let Some(self_args) = self.func(func_idx).returns_self_type_args.clone() {
                self.resolve_self_return_type_args(
                    &self_args, func_idx, generic_subs, receiver_expr_id, expr_id, context,
                );
            } else {
                // Plain @return self: propagate receiver's type args so that
                // chained calls (e.g. pub:Filter():IgnoreNil()) can resolve
                // the class type params from the intermediate call result.
                // This is a general chaining fix — without it, any @return self
                // method in a chain loses its receiver's type parameterization.
                let receiver_args = self.get_expr_type_args(receiver_expr_id.unwrap());
                if !receiver_args.is_empty() {
                    self.call_type_args.insert(expr_id, receiver_args);
                }
            }
            return Some(rt);
        }
        None
    }

    /// The receiver `recv_idx` of a builder call with what the call adds to its
    /// `built_table`: the field of a `@builds-field`, or the name of a `@built-name`,
    /// a string literal argument gives. `None` where it adds nothing. A field whose name
    /// isn't a literal leaves the built type `partly_built`.
    fn build_on_receiver(
        &mut self,
        func_idx: FunctionIndex,
        args: &[ExprId],
        receiver: ExprId,
        recv_idx: TableIndex,
        generic_subs: &HashMap<String, ValueType>,
        expr_id: ExprId,
    ) -> Option<TableIndex> {
        // 1-based to 0-based
        let literal_arg = |this: &Self, param_idx: usize| {
            args.get(param_idx - 1).and_then(|arg_expr| this.ir.string_literals.get(arg_expr)).cloned()
        };
        let func = self.func(func_idx);
        let (builds_field, built_name, extends) = (func.builds_field.clone(), func.built_name, func.built_extends);
        let field = builds_field.and_then(|(param_idx, ty, lateinit)| Some((literal_arg(self, param_idx)?, ty, lateinit)));
        let class_name = built_name.and_then(|param_idx| literal_arg(self, param_idx));
        let adds_unnamed = self.func(func_idx).builds_field.is_some() && field.is_none();
        if field.is_none() && class_name.is_none() && !adds_unnamed {
            return None;
        }
        if let Some(&memo) = self.builder_call_memo.get(&expr_id) {
            return Some(memo);
        }
        let partly_built = match self.table(recv_idx).built_table {
            Some(built) => self.partly_built.get(&built).copied(),
            // A function of the class called on it (`Schema.New("Row")`) starts one.
            None => self.partly_built.get(&recv_idx).copied()
                .or_else(|| (matches!(self.expr(expr_id), Expr::FunctionCall { is_method_call: true, .. }) && !self.builder_starts_here(receiver, recv_idx)).then(PartlyBuilt::default)),
        };
        // A type named from such a builder has a base the file doesn't show.
        let partly_built = partly_built.map(|partly| PartlyBuilt { unknown_base: partly.unknown_base || class_name.is_some() && !partly.unnamed_field, ..partly });
        let partly_built = if adds_unnamed { Some(PartlyBuilt { unnamed_field: true, ..partly_built.unwrap_or_default() }) } else { partly_built };
        let new_idx = if let Some((name, ty, lateinit)) = field {
            // The memo keeps the field's type, so a generic with no type yet is `any`.
            let mut subs = generic_subs.clone();
            for (generic, _) in &self.func(func_idx).generics {
                if generic != crate::annotations::BUILT_GENERIC && !subs.contains_key(generic) {
                    subs.insert(generic.clone(), ValueType::Any);
                }
            }
            let ty = if subs.is_empty() { ty } else { self.substitute_generics_deep(&ty, &subs) };
            self.clone_table_with_built_field(recv_idx, &name, ty, lateinit)
        } else if let Some(class_name) = class_name {
            self.clone_table_with_built_name(recv_idx, &class_name, extends)
        } else {
            self.copy_builder(recv_idx)
        };
        if let Some(partly) = partly_built && new_idx != recv_idx {
            self.partly_built.insert(self.table(new_idx).built_table.unwrap_or(new_idx), partly);
        }
        self.builder_call_memo.insert(expr_id, new_idx);
        Some(new_idx)
    }

    /// A builder that has built what `builder` has, on tables of its own.
    fn copy_builder(&mut self, builder: TableIndex) -> TableIndex {
        if self.ir.tables.len() >= Self::MAX_IR_TABLES {
            return builder;
        }
        let mut copy = self.table(builder).clone();
        if let Some(built) = copy.built_table {
            let row = self.table(built).clone();
            let row_idx = TableIndex(self.ir.tables.len());
            self.ir.tables.push(row);
            self.built_from.insert(row_idx, vec![built]);
            copy.built_table = Some(row_idx);
        }
        let copy_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(copy);
        copy_idx
    }

    /// Whether nothing was built on the builder `receiver`, of the class `class`, that
    /// has no built type: the class itself, or what calling it or a function of it
    /// (`Schema.New()`) returns. A parameter, a field, or what a helper taking a builder
    /// returns may come with fields. A generic class's type arguments say what those
    /// are (`Query<Row>`).
    fn builder_starts_here(&mut self, receiver: ExprId, class: TableIndex) -> bool {
        if !self.table(class).class_type_params.is_empty() {
            return true;
        }
        // The class's own name, less the namespace of `Lib.Schema`.
        let class_name = self.table(class).class_name.as_deref()
            .map(|name| name.rsplit('.').next().unwrap_or(name).to_string());
        let mut visited: HashSet<ExprId> = HashSet::default();
        let mut pending = vec![receiver];
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            match self.expr(id).clone() {
                Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::AssignNarrow { inner, .. } => pending.push(inner),
                Expr::BranchMerge(branches) => pending.extend(branches),
                Expr::TableConstructor(_) => {}
                Expr::SymbolRef(sym, version) => {
                    let symbol = self.sym(sym);
                    if matches!(&symbol.id, SymbolIdentifier::Name(name) if Some(name) == class_name.as_ref()) && version == 0 {
                        continue;
                    }
                    // A method's own builder is its caller's.
                    if matches!(&symbol.id, SymbolIdentifier::Name(name) if name == "self") {
                        return false;
                    }
                    // Under a `---@class` or `---@type`, the value written.
                    let source = symbol.versions.get(version).and_then(|v| v.original_type_source.or(v.type_source));
                    match source {
                        Some(source) if !sym.is_external() => pending.push(source),
                        _ => return false,
                    }
                }
                Expr::FieldAccess { ref field, .. } if Some(field) == class_name.as_ref() => {}
                Expr::FunctionCall { func, .. } => {
                    // The call that makes the class (`@defclass`).
                    if matches!(self.resolve_expr(func), Some(ValueType::Function(Some(f))) if self.func(f).defclass.is_some()) {
                        continue;
                    }
                    let callee = match self.expr(func) {
                        Expr::FieldAccess { table, .. } => *table,
                        _ => func,
                    };
                    let Some(ValueType::Table(Some(owner))) = self.resolve_expr(callee) else {
                        return false;
                    };
                    if !self.ir.same_class(owner, class) || self.table(owner).built_table.is_some() {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }

    /// Give the builders of one class among `types`, the types a value has on several
    /// paths (`if c then s = s:AddA() else s = s:AddB() end`), one type that has built
    /// all their fields, as only one is kept (`Ir::dedupe_union_tables`).
    pub(super) fn merge_builders(&mut self, types: &mut [ValueType]) {
        let mut classes: Vec<(String, Vec<usize>)> = Vec::new();
        for (i, ty) in types.iter().enumerate() {
            if let ValueType::Table(Some(idx)) = ty
                && let Some(name) = &self.table(*idx).class_name
            {
                match classes.iter_mut().find(|(class, _)| class == name) {
                    Some((_, members)) => members.push(i),
                    None => classes.push((name.clone(), vec![i])),
                }
            }
        }
        for (_, members) in classes {
            let builders: Vec<(TableIndex, TableIndex)> = members.iter()
                .filter_map(|&i| match types[i] {
                    ValueType::Table(Some(idx)) => Some((idx, self.table(idx).built_table?)),
                    _ => None,
                })
                .collect();
            let Some(&(first, _)) = builders.first() else { continue };
            let earlier: HashSet<TableIndex> = builders.iter().flat_map(|&(_, built)| self.earlier_built(built)).collect();
            let mut last: Vec<TableIndex> = builders.iter().map(|&(_, built)| built).filter(|built| !earlier.contains(built)).collect();
            last.sort_unstable();
            last.dedup();
            let merged = match last[..] {
                [] => first,
                [built] => builders.iter().find(|(_, b)| *b == built).map_or(first, |&(idx, _)| idx),
                _ => self.merged_builder(first, last),
            };
            for i in members {
                types[i] = ValueType::Table(Some(merged));
            }
        }
    }

    /// [`Self::merge_builders`] for the operands of an `or` (`c and s:AddA() or s:AddB()`).
    pub(super) fn merge_or_builders(&mut self, lhs: &mut ValueType, rhs: &mut ValueType) {
        fn members(ty: &mut ValueType) -> &mut [ValueType] {
            match ty {
                ValueType::Union(types) => types,
                other => std::slice::from_mut(other),
            }
        }
        let is_builder = |ty: &ValueType| matches!(ty, ValueType::Table(Some(idx)) if self.table(*idx).built_table.is_some());
        if !members(lhs).iter().any(is_builder) || !members(rhs).iter().any(is_builder) {
            return;
        }
        let mut types = [&*members(lhs), &*members(rhs)].concat();
        self.merge_builders(&mut types);
        let (left, right) = types.split_at(members(lhs).len());
        members(lhs).clone_from_slice(left);
        members(rhs).clone_from_slice(right);
    }

    /// A copy of `builder` that has built the fields of all `built` tables.
    fn merged_builder(&mut self, builder: TableIndex, built: Vec<TableIndex>) -> TableIndex {
        if let Some(&merged) = self.merged_builders.get(&built) {
            return merged;
        }
        if self.ir.tables.len() >= Self::MAX_IR_TABLES {
            return builder;
        }
        let mut row = self.table(built[0]).clone();
        for &other in &built[1..] {
            let TableInfo { fields, parent_classes, .. } = self.table(other).clone();
            for (name, field) in fields {
                let Some(known) = row.fields.get_mut(&name) else {
                    row.fields.insert(name, field);
                    continue;
                };
                if let (Some(ty), Some(other)) = (&known.annotation, field.annotation) && *ty != other {
                    let ty = ValueType::make_union(vec![ty.clone(), other]);
                    known.expr = self.ir.push_expr(Expr::Literal(ty.clone()));
                    known.annotation = Some(ty);
                    known.annotation_text = None;
                    known.annotation_type_raw = None;
                }
            }
            for parent in parent_classes {
                if !row.parent_classes.contains(&parent) {
                    row.parent_classes.push(parent);
                }
            }
        }
        let row_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(row);
        if let Some(partly) = built.iter().filter_map(|b| self.partly_built.get(b).copied()).reduce(|a, b| a | b) {
            self.partly_built.insert(row_idx, partly);
        }
        self.built_from.insert(row_idx, built.clone());
        let merged = TableInfo { built_table: Some(row_idx), ..self.table(builder).clone() };
        let merged_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(merged);
        self.merged_builders.insert(built, merged_idx);
        merged_idx
    }

    /// What `built` is inside the `@return` type of the builder call `expr_id`
    /// (`Table<built>`): the type its receiver has built, with what the call itself
    /// adds. One no `@built-name` names is nameless there: the builder's class name,
    /// which `@return built` shows it by, would make `Query<T & built>` read
    /// `Query<Row & Query>`, and stand for the builder in another file.
    fn built_generic_type(
        &mut self,
        func_idx: FunctionIndex,
        args: &[ExprId],
        func_expr_id: ExprId,
        generic_subs: &HashMap<String, ValueType>,
        expr_id: ExprId,
    ) -> ValueType {
        let Expr::FieldAccess { table: receiver_expr, .. } = *self.expr(func_expr_id) else {
            return ValueType::Any;
        };
        // A builder that may be nil builds what it does when it isn't.
        let Some(ValueType::Table(Some(receiver))) = self.resolve_expr(receiver_expr).map(|ty| ty.strip_nil()) else {
            return ValueType::Any;
        };
        let builder = self.build_on_receiver(func_idx, args, receiver_expr, receiver, generic_subs, expr_id).unwrap_or(receiver);
        let builder = self.table(builder);
        // As `@return built` gives where nothing was built.
        let Some(built) = builder.built_table else {
            return ValueType::Table(None);
        };
        let named = self.table(built).class_name.is_some() && self.table(built).class_name != builder.class_name;
        let ty = ValueType::Table(Some(if named { built } else { self.nameless_built_type(built) }));
        // Other fields may be there too: any key goes.
        if self.partly_built.contains_key(&built) {
            return ValueType::Intersection(vec![ty, ValueType::Table(None)]);
        }
        ty
    }

    /// The copy of `built`, named after its builder class, without the name.
    fn nameless_built_type(&mut self, built: TableIndex) -> TableIndex {
        if let Some(&nameless) = self.ir.nameless_built.get(&built) {
            return nameless;
        }
        let table = self.table(built);
        let (fields, parent_classes) = (table.fields.clone(), table.parent_classes.clone());
        let nameless = TableIndex(self.ir.tables.len());
        self.ir.tables.push(TableInfo { fields, parent_classes, ..Default::default() });
        self.ir.nameless_built.insert(built, nameless);
        if let Some(from) = self.built_from.get(&built).cloned() {
            self.built_from.insert(nameless, from);
        }
        nameless
    }

    /// `@return built`: return the receiver's accumulated `built_table`
    /// (optionally grafting a `@return built : Parent` class).
    fn try_returns_built_return(
        &mut self,
        func_idx: FunctionIndex,
        func: &ExprId,
        ret_index: usize,
    ) -> Option<ValueType> {
        if self.func(func_idx).returns_built && ret_index == 0 {
            let returns_built_parent = self.func(func_idx).returns_built_parent.clone();
            let receiver_type = if let Expr::FieldAccess { table: receiver_expr, .. } = self.expr(*func).clone() {
                self.resolve_expr(receiver_expr)
            } else {
                None
            };
            if let Some(ValueType::Table(Some(recv_idx))) = receiver_type {
                if let Some(built_idx) = self.table(recv_idx).built_table {
                    // Optionally add parent class to the built table
                    if let Some(parent_name) = returns_built_parent
                        && let Some(&parent_idx) = self.ir.classes.get(&parent_name)
                            .or_else(|| self.ir.ext.classes.get(&parent_name))
                            && !self.table(built_idx).parent_classes.contains(&parent_idx) {
                                self.ir_mut_table(built_idx).parent_classes.push(parent_idx);
                            }
                    return Some(ValueType::Table(Some(built_idx)));
                }
                // No built fields accumulated — return empty table
                return Some(ValueType::Table(None));
            }
        }
        None
    }

    /// `@returns-enum`: a call whose arguments are all string literals returns the
    /// table its equivalent constructor `{ A = 1, B = 2, ... }` would build — one
    /// `number` member per argument, valued by its position and defined at the
    /// literal. Any other call keeps the declared return type.
    fn try_returns_enum(
        &mut self,
        func_idx: FunctionIndex,
        args: &[ExprId],
        arg_ranges: &[(u32, u32)],
        ret_index: usize,
        expr_id: ExprId,
    ) -> Option<ValueType> {
        if ret_index != 0 || !self.func(func_idx).returns_enum {
            return None;
        }
        if let Some(&idx) = self.ir.enum_call_tables.get(&expr_id) {
            return Some(ValueType::Table(Some(idx)));
        }
        let names: Vec<String> = args.iter()
            .map(|&arg| match self.ir.expr(arg) {
                Expr::Literal(ValueType::String(_)) => self.ir.string_literals.get(&arg).cloned(),
                _ => None,
            })
            .collect::<Option<_>>()?;
        if names.is_empty() {
            return None;
        }
        let mut fields: HashMap<String, FieldInfo> = HashMap::default();
        for (i, name) in names.into_iter().enumerate() {
            let value = self.ir.push_expr(Expr::Literal(ValueType::Number));
            self.ir.number_literals.insert(value, (i + 1).to_string());
            let visibility = crate::annotations::default_visibility_for_name(&name, self.implicit_protected_prefix);
            // A repeated name keeps its last position, as `tInvert` does at runtime.
            fields.insert(name, FieldInfo {
                expr: value,
                extra_exprs: Vec::new(),
                visibility,
                annotation: None,
                annotation_text: None,
                annotation_type_raw: None,
                lateinit: false,
                def_range: arg_ranges.get(i).copied(),
                flavor_guard: 0,
                description: None,
                from_scan: false,
            });
        }
        // A `@class`/`@enum` over this call whose callee the annotation scan couldn't
        // confirm (`local EU = EnumUtil`) gets the members too; `@field`s win.
        if let Some(class_idx) = arg_ranges.first().and_then(|(start, _)| self.ir.pending_enum_classes.remove(start)) {
            let class_fields = &mut self.ir.tables[class_idx.val()].fields;
            for (name, field) in &fields {
                class_fields.entry(name.clone()).or_insert_with(|| field.clone());
            }
        }
        let idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(TableInfo { fields, ..Default::default() });
        self.ir.enum_call_tables.insert(expr_id, idx);
        Some(ValueType::Table(Some(idx)))
    }

    /// `returns<F>` projection: when this return slot carries a `returns<F>`
    /// projection and F is bound to a concrete function, the resolved type is
    /// F's return at this slot (with expansion / static-annotation unioning).
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn try_returns_projection(
        &mut self,
        func_idx: FunctionIndex,
        ret_index: usize,
        matching_overload: Option<&ResolvedOverload>,
        generic_subs: &HashMap<String, ValueType>,
        func_args: &[SymbolIndex],
        self_offset: usize,
        args: &[ExprId],
        func: &ExprId,
        expr_id: ExprId,
    ) -> Option<Option<ValueType>> {
        let last_proj_index = self.func(func_idx).return_projections.keys().max().copied();
        // Slots past the projection carry F's later values only when the projection
        // is the last `@return`: `@return returns<F>` then `@return string` is
        // `return f(), "s"`, where Lua keeps F's first value alone.
        let is_expansion = last_proj_index.is_some_and(|lpi|
            ret_index > lpi
            && lpi + 1 >= self.func(func_idx).return_annotations.len()
            && !self.func(func_idx).return_projections.contains_key(&ret_index));
        let proj = if is_expansion {
            last_proj_index.and_then(|lpi| self.func(func_idx).return_projections.get(&lpi).cloned())
        } else {
            self.func(func_idx).return_projections.get(&ret_index).cloned()
        };
        if matching_overload.is_none()
            && matches!(proj, Some(crate::types::ProjectionKind::Return(..)))
            && let Some(ty) = self.passed_on_vararg_type(func_idx, args, self_offset)
        {
            self.ir.declared_vararg_reads.insert(expr_id);
            return Some(Some(ty));
        }
        // Skip the projection when a concrete overload matched — the overload's
        // return type is more specific.  E.g. select("#", ...) matches the
        // `fun(index: "#", ...): integer` overload; without this guard the
        // returns<F, index> projection would fire and return F's first return.
        if matching_overload.is_none()
            && let Some(proj) = proj
            && let crate::types::ProjectionKind::Return(ref name, ref offset_param) = proj
                && let Some(bound) = generic_subs.get(name).cloned()
                    && let ValueType::Function(Some(f_idx)) = bound {
                        let f_returns = self.func(f_idx).return_annotations.clone();
                        let f_has_vararg = self.func(f_idx).has_vararg_return;

                        // Evaluate offset from the named parameter's literal integer value.
                        // `returns<F, index>` where index=8 means start from F's 8th return (1-indexed).
                        let offset = offset_param.as_ref().and_then(|param_name| {
                            // Find which argument position corresponds to `param_name`
                            let param_pos = func_args.iter().enumerate().find_map(|(i, &sym_idx)| {
                                if let SymbolIdentifier::Name(ref n) = self.sym(sym_idx).id
                                    && n == param_name
                                {
                                    return Some(i);
                                }
                                None
                            })?;
                            // Get the actual argument expression at that position (accounting for self_offset)
                            let arg_idx = param_pos.checked_sub(self_offset)?;
                            let arg_expr = args.get(arg_idx)?;
                            // Check if it's a numeric literal
                            let num_str = self.ir.number_literals.get(arg_expr)?;
                            let n: usize = num_str.parse().ok()?;
                            // Convert from 1-indexed Lua convention to 0-indexed
                            Some(n.saturating_sub(1))
                        }).unwrap_or(0);

                        // When the projection sits at a non-zero return slot
                        // (e.g. pcall's `@return boolean` at 0, `@return returns<F>`
                        // at 1), subtract the projection's base index so F's returns
                        // start from position 0.
                        let proj_base = if is_expansion {
                            last_proj_index.unwrap_or(0)
                        } else {
                            ret_index
                        };
                        let effective_index = (ret_index - proj_base) + offset;
                        let of_call = self.projected_call_value(*func, f_idx, effective_index, Some(expr_id));
                        if let Some(None) = of_call {
                            // What an unannotated function returns may never have a type:
                            // the call resolves again once nothing can give it one, to the
                            // types beside it (`pcall`'s message).
                            let inferred = f_returns.is_empty();
                            if !inferred || !self.call_arguments_settled() {
                                if inferred {
                                    self.variadic_waiting_calls.insert(expr_id);
                                }
                                return Some(None);
                            }
                        }
                        let vt = of_call.flatten()
                            .or_else(|| f_returns.get(effective_index).cloned())
                            .or_else(|| {
                                if f_has_vararg && !f_returns.is_empty() {
                                    f_returns.last().cloned()
                                } else if f_returns.is_empty() {
                                    let f_scope = self.func(f_idx).scope;
                                    let ret_id = SymbolIdentifier::FunctionRet(f_idx, effective_index);
                                    self.get_symbol(&ret_id, f_scope)
                                        .and_then(|si| self.sym(si).versions.first()
                                            .and_then(|v| v.resolved_type.clone()))
                                } else { None }
                            })
                            .unwrap_or(ValueType::Nil);
                        // Union with the static annotation at this return slot.
                        // Strips `Any` and `Nil` members — unresolved projection
                        // placeholders (`returns<F>` before binding) can resolve
                        // to either, and including them would subsume (Any) or
                        // widen (Nil) the projected type incorrectly.
                        let vt = if !is_expansion {
                            if let Some(static_ann) = self.func(func_idx).return_annotations.get(ret_index) {
                                fn is_projection_placeholder(v: &ValueType) -> bool {
                                    matches!(v, ValueType::Any | ValueType::Nil)
                                }
                                let concrete = match static_ann {
                                    v if is_projection_placeholder(v) => None,
                                    ValueType::Union(parts) => {
                                        let filtered: Vec<_> = parts.iter()
                                            .filter(|p| !is_projection_placeholder(p))
                                            .cloned().collect();
                                        if filtered.is_empty() { None }
                                        else { Some(ValueType::make_union(filtered)) }
                                    }
                                    other => Some(other.clone()),
                                };
                                if let Some(ann) = concrete {
                                    ValueType::make_union(vec![vt, ann])
                                } else { vt }
                            } else { vt }
                        } else { vt };
                        // For expansion slots, shorter return-only overloads
                        // (e.g. pcall's `(false, string)`) produce nil at
                        // positions past their arity. Union with nil so the
                        // un-narrowed type reflects this.
                        let vt = if is_expansion
                            && self.func(func_idx).return_overload_may_nil(ret_index)
                            && !vt.contains_nil()
                            && !matches!(vt, ValueType::Any)
                        {
                            ValueType::make_union(vec![vt, ValueType::Nil])
                        } else { vt };
                        if let Some(cr) = self.ir.call_resolutions.get_mut(&expr_id) {
                            cr.projected_f_idx = Some(f_idx);
                        }
                        // Cache generic subs for resolve_overload_narrow to
                        // resolve projections during sibling narrowing.
                        if !generic_subs.is_empty() {
                            self.call_site_generic_subs.entry(*func)
                                .or_insert_with(|| generic_subs.clone());
                        }
                        return Some(Some(vt));
                    }
        None
    }

    /// Record the call the `returns<F>` of a call to `func_idx` stands for
    /// (`Analysis::projected_calls`), where its arguments show it: the last one, a call
    /// `... returns<F>` takes the values of, or the function passed for `F` and the
    /// arguments `... params<F>` passes it.
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn note_projected_call(
        &mut self,
        func_idx: FunctionIndex,
        callee: ExprId,
        args: &[ExprId],
        arg_ranges: &[(u32, u32)],
        param_annotations: &[crate::annotations::AnnotationType],
        self_offset: usize,
        generic_subs: &HashMap<String, ValueType>,
    ) {
        use crate::types::ProjectionKind;
        let outer = self.func(func_idx);
        let Some(name) = outer.return_projections.values().find_map(|p| match p {
            ProjectionKind::Return(name, _) => Some(name),
            _ => None,
        }) else { return };
        let Some(&ValueType::Function(Some(f_idx))) = generic_subs.get(name) else { return };
        let passed = outer.args.len().saturating_sub(self_offset);
        let mut call = match &outer.vararg_projection {
            Some(ProjectionKind::Return(of, _)) if of == name && args.len() > passed => {
                let Some(&last) = args.last() else { return };
                let Expr::FunctionCall { func, args, arg_ranges, ret_index: 0, is_method_call, .. } = self.expr(last) else { return };
                ProjectedCall {
                    func: *func, args: args.clone(), arg_ranges: arg_ranges.clone(),
                    is_method_call: *is_method_call, keyed_arity: None, slots: vec![(0, last)],
                }
            }
            Some(ProjectionKind::Params(of)) if of == name => {
                let is_f = |at: &crate::annotations::AnnotationType| matches!(at, crate::annotations::AnnotationType::Simple(n) if n == name);
                let Some(&func) = param_annotations.iter().position(is_f)
                    .and_then(|pos| args.get(pos.checked_sub(self_offset)?)) else { return };
                ProjectedCall {
                    func, args: args.get(passed..).unwrap_or_default().to_vec(),
                    arg_ranges: arg_ranges.get(passed..).unwrap_or_default().to_vec(),
                    is_method_call: false, keyed_arity: None, slots: Vec::new(),
                }
            }
            _ => return,
        };
        if let Some(known) = self.projected_calls.remove(&callee) {
            call.slots = known.slots;
        }
        call.keyed_arity = self.call_key_arguments(f_idx, &call.args, 0)
            .filter(|_| !call.is_method_call)
            .and_then(|(keys, _)| Some((self.ir.keyed_call_arity(self.func(f_idx), &keys)?, keys.open)));
        self.projected_calls.insert(callee, call);
    }

    /// The value at `index` of the call the `returns<F>` of the call through `callee`
    /// stands for, `F` being `f_idx`, where what `F` returns depends on its call: `Some(None)`
    /// while (or where) that call gives it no type. `None` where `F`'s declared returns
    /// are the values' types as they are, or the arguments don't show the call. The type
    /// args the value carries become `carrier`'s.
    pub(super) fn projected_call_value(&mut self, callee: ExprId, f_idx: FunctionIndex, index: usize, carrier: Option<ExprId>) -> Option<Option<ValueType>> {
        let f = self.func(f_idx);
        let slot = f.effective_return_index(index);
        if !f.return_annotations.is_empty() && slot >= f.return_annotations.len() {
            return None;
        }
        let depends = !f.generics.is_empty()
            || f.return_annotations.is_empty()
            || (index == 0 && (f.returns_self || f.returns_built))
            || f.return_annotations.get(slot).is_some_and(|ty| self.ir.names_type_variable(ty, &|_| true))
            || f.return_annotations_raw.get(slot).is_some_and(|raw| raw.parameterized().is_some());
        if !depends {
            return None;
        }
        let call = self.projected_calls.get(&callee)?.clone();
        let written = call.slots.iter().find(|(i, _)| *i == index).map(|(_, expr)| *expr);
        let expr = written.unwrap_or_else(|| {
            let expr = self.ir.push_expr(Expr::Unknown);
            if let Some(call) = self.projected_calls.get_mut(&callee) {
                call.slots.push((index, expr));
            }
            expr
        });
        let value = if matches!(self.expr(expr), Expr::Unknown) {
            let value = ensure_sufficient_stack(|| self.resolve_function_call(expr, &call.func, &call.args, &call.arg_ranges, &index, CallSiteInfo {
                is_method_call: call.is_method_call,
            }));
            // The call isn't written out, so what reads the calls of the file (the
            // diagnostics, the usages) has the outer one alone.
            self.ir.call_resolutions.remove(&expr);
            value
        } else {
            self.resolve_expr(expr)
        };
        if let Some(carrier) = carrier {
            if let Some(type_args) = self.call_type_args.get(&expr).cloned() {
                self.call_type_args.insert(carrier, type_args);
            }
            if self.ir.unbound_access_calls.contains(&expr) {
                self.ir.unbound_access_calls.insert(carrier);
            }
            if self.variadic_waiting_calls.contains(&expr) {
                self.variadic_waiting_calls.insert(carrier);
            }
        }
        Some(value)
    }

    /// Return type from a matched / ambiguous overload, merging union-alternative
    /// returns and unioning nil when a return-only overload implies it.
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn try_overload_return_types(
        &mut self,
        matching_overload: Option<&ResolvedOverload>,
        ret_index: usize,
        union_alt_func_indices: &[FunctionIndex],
        ambiguous_overload_ret_type: Option<ValueType>,
        return_overloads_may_nil: bool,
        generic_subs: &HashMap<String, ValueType>,
        context: ReturnContext,
    ) -> Option<ValueType> {
        // What an overload returns is final: a bare `T[K]` left unbound is `any` too.
        let context = context.nested();
        let return_type = matching_overload
            .and_then(|o| o.returns.get(ret_index))
            .map(|vt| self.bind_return_type(vt, generic_subs, context));
        if let Some(rt) = return_type {
            if !union_alt_func_indices.is_empty() {
                return Some(self.merge_union_alt_returns(rt, union_alt_func_indices, ret_index));
            }
            return Some(rt);
        }

        // When multiple overloads tied at zero mismatches, use their unioned return type.
        // Also apply return_overloads_may_nil so return-only overloads can contribute nil.
        if let Some(rt) = ambiguous_overload_ret_type {
            let rt = self.bind_return_type(&rt, generic_subs, context);
            if return_overloads_may_nil && !rt.contains_nil() && !matches!(rt, ValueType::Any) {
                return Some(ValueType::make_union(vec![rt, ValueType::Nil]));
            }
            return Some(rt);
        }
        None
    }


    /// Resolve return slot `slot` of a tuple-union `@return` (`(true, ...T) | (false,
    /// string)`) to what each case gives there, where a case's variadic end does: its
    /// columns only type the slots every case declares.
    fn try_case_return_type(
        &mut self,
        func_idx: FunctionIndex,
        slot: usize,
        generic_subs: &HashMap<String, ValueType>,
        context: ReturnContext,
        expr_id: ExprId,
    ) -> GenericReturn {
        let func = self.func(func_idx);
        if func.return_annotations.is_empty()
            || !func.return_projections.is_empty()
            || !func.overloads.iter().any(|o| o.is_return_only && self.ir.case_types_slot(o, context.keys, slot))
        {
            return GenericReturn::Fallthrough;
        }
        let unbound: Vec<String> = func.generic_constraints_raw.iter()
            .map(|(name, _)| name)
            .filter(|name| !generic_subs.contains_key(*name))
            .cloned()
            .collect();
        let (cases, waits) = self.noting_indexed_waits(|this| this.call_cases(func_idx, context, generic_subs));
        if waits {
            self.variadic_waiting_calls.insert(expr_id);
            return GenericReturn::Deferred;
        }
        let ty = ValueType::make_union(cases.iter().map(|case| case.return_type_at(slot)).collect());
        if unbound.iter().any(|name| ty.mentions_type_variable(name)) {
            return GenericReturn::Fallthrough;
        }
        GenericReturn::Value(ty)
    }

    /// Resolve a generic, non-overload `@return` type by substituting bound generics:
    /// backtick (type-name), or the directly substituted annotation. Returns
    /// `Deferred` when a projection's binding or an indexed field's type isn't
    /// available yet.
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn try_generic_return_type(
        &mut self,
        func_idx: FunctionIndex,
        ret_index: usize,
        generic_subs: &HashMap<String, ValueType>,
        context: ReturnContext,
        return_annotations: &[ValueType],
        expr_id: ExprId,
        return_overloads_may_nil: bool,
    ) -> GenericReturn {
        // Special return-type resolutions for generic raw annotations

        // Backtick return: `@return \`K\`` returns the type name as a string literal
        if let Some(raw_ret) = self.func(func_idx).return_annotations_raw.get(ret_index)
            && let crate::annotations::AnnotationType::Backtick(inner) = raw_ret
                && let crate::annotations::AnnotationType::Simple(name) = inner.as_ref()
                    && let Some(bound_type) = generic_subs.get(name)
                        && let Some(type_name) = crate::analysis::value_type_to_name(bound_type, &self.ir) {
                            return GenericReturn::Value(ValueType::String(Some(type_name)));
                        }

        let fn_generics = self.func(func_idx).generic_constraints_raw.clone();
        if let Some(ret_vt) = return_annotations.get(ret_index) {
            self.projection_deferred = false;
            let (substituted, waits) = self.noting_indexed_waits(|this| this.substitute_call_generics(ret_vt, generic_subs, context));
            if waits {
                self.variadic_waiting_calls.insert(expr_id);
                return GenericReturn::Deferred;
            }
            if self.projection_deferred {
                // A projection (returns<F>/params<F>) couldn't be resolved
                // because the bound F's type isn't available yet. Defer
                // resolution so the fixpoint loop retries on the next iteration.
                self.projection_deferred = false;
                return GenericReturn::Deferred;
            }
            // A generic the call left unbound keeps the call unresolved where it
            // stands alone (`T1`, `string | T1` with the argument left out), and is
            // dropped from an intersection; one bound to a type variable is the
            // calling function's generic, which its callers bind.
            let unbound: Vec<&str> = fn_generics.iter()
                .map(|(name, _)| name.as_str())
                .filter(|name| !generic_subs.contains_key(*name))
                .collect();
            let substituted = if unbound.iter().any(|name| substituted.mentions_type_variable(name)) {
                without_unbound_members(&substituted, &unbound)
            } else {
                Some(substituted)
            };
            if let Some(substituted) = substituted {
                // If the raw return annotation is `Parameterized("C", [..])`,
                // compute the substituted type_args and cache them under this
                // call's ExprId. This lets `get_expr_type_args` return the
                // concrete type arguments so subsequent method calls on the
                // receiver can re-substitute T via the receiver-type_args path.
                if let Some(raw_ret) = self.func(func_idx).return_annotations_raw
                        .get(ret_index).cloned()
                {
                    let ((), waits) = self.noting_indexed_waits(|this| {
                        this.cache_parameterized_return_type_args(expr_id, &raw_ret, &fn_generics, generic_subs, context);
                    });
                    if waits {
                        self.variadic_waiting_calls.insert(expr_id);
                        return GenericReturn::Deferred;
                    }
                }
                if return_overloads_may_nil && !substituted.contains_nil() && !matches!(substituted, ValueType::Any) {
                    return GenericReturn::Value(ValueType::make_union(vec![substituted, ValueType::Nil]));
                }
                return GenericReturn::Value(substituted);
            }
        }
        GenericReturn::Fallthrough
    }

    /// If `raw_ret` is a `Parameterized(_, type_args)` return annotation, resolve
    /// its type arguments against the function's `fn_generics` (so `Simple("T")`
    /// becomes `TypeVariable("T")`), substitute the call's bound generics, and
    /// cache the concrete args under `expr_id` in `call_type_args`. A subsequent
    /// method call on the returned object then re-substitutes the class's type
    /// parameters via the receiver-type_args path (e.g. `CreateFramePool("Button",
    /// …)` → `FramePool<Button, …>` so `pool:Acquire()` returns `Button`).
    /// Shared by the generic-`@return` and matched-`@overload` return paths.
    fn cache_parameterized_return_type_args(
        &mut self,
        expr_id: ExprId,
        raw_ret: &crate::annotations::AnnotationType,
        fn_generics: &[(String, Option<String>)],
        generic_subs: &HashMap<String, ValueType>,
        context: ReturnContext,
    ) {
        let Some(type_arg_anns) = self.ir.class_type_arg_anns(raw_ret, self.annotation_names_ext_first) else {
            return;
        };
        let mut substituted_args: Vec<ValueType> = type_arg_anns.iter()
            .map(|ta| self.resolve_nested_annotation(ta, fn_generics).unwrap_or(ValueType::Any))
            .collect();
        // One only an argument without a type would bind is that argument's unknown type,
        // not one the call says nothing of: `CreateFramePool("Frame", nil, template)` gives
        // frames with members of a template it can't tell.
        let untyped = match self.expr(expr_id) {
            Expr::FunctionCall { func, .. } => self.untyped_generic_args.get(func),
            _ => None,
        };
        let unknown: Vec<String> = untyped.iter().flat_map(|untyped| &untyped.generics)
            .filter(|name| !generic_subs.contains_key(*name)).cloned().collect();
        for arg in &mut substituted_args {
            *arg = match arg {
                ValueType::TypeVariable(name) if unknown.contains(name) => ValueType::Any,
                _ => self.substitute_call_generics(arg, generic_subs, context.nested()),
            };
        }
        if !substituted_args.is_empty() {
            self.call_type_args.insert(expr_id, substituted_args);
        }
    }

    /// [`Self::cache_parameterized_return_type_args`] for the value at `slot` of a call to
    /// `func_idx` returning one of the cases of its tuple-union `@return` that `possible`
    /// marks, where one annotation of those has type args.
    pub(super) fn cache_case_type_args(
        &mut self,
        expr_id: ExprId,
        func_idx: FunctionIndex,
        slot: usize,
        possible: &[bool],
        generic_subs: &HashMap<String, ValueType>,
        context: ReturnContext,
    ) {
        let func = self.func(func_idx);
        // A column of a tuple-union is the union of what its cases have there, in order.
        let Some(crate::annotations::AnnotationType::Union(column)) = func.return_annotations_raw.get(slot) else { return };
        // What `returns<F>` gives carries the args of the call it stands for.
        if column.len() != possible.len() || func.return_projections.contains_key(&slot) {
            return;
        }
        let mut parameterized = column.iter().zip(possible)
            .filter(|(raw, possible)| **possible && raw.parameterized().is_some())
            .map(|(raw, _)| raw);
        let Some(raw) = parameterized.next().cloned() else { return };
        if parameterized.any(|other| *other != raw) {
            return;
        }
        let fn_generics = func.generic_constraints_raw.clone();
        self.cache_parameterized_return_type_args(expr_id, &raw, &fn_generics, generic_subs, context);
    }

    /// The calls returning a generic class whose type args were worked out before an
    /// argument binding one had the type it has by now, each once: a function reading
    /// `private.manager` above the one that writes `private.manager =
    /// Manager.Create(state)` resolves that call before `state`.
    pub(super) fn take_calls_of_typed_arguments(&mut self) -> Vec<ExprId> {
        if self.untyped_generic_args.is_empty() {
            return Vec::new();
        }
        let mut calls: Vec<ExprId> = self.call_type_args.keys().copied()
            .filter(|call| !self.retyped_argument_calls.contains(call))
            .collect();
        calls.sort_by_key(|call| call.val());
        calls.retain(|&call| {
            let Expr::FunctionCall { func, .. } = *self.expr(call) else { return false };
            let Some(args) = self.untyped_generic_args.get(&func).map(|untyped| untyped.args.clone()) else { return false };
            args.into_iter().any(|arg| self.resolve_expr(arg).is_some())
                && self.resolve_expr(call).is_some_and(|ty| self.ir.holds_generic_class(&ty))
        });
        self.retyped_argument_calls.extend(&calls);
        calls
    }

    /// Resolve `calls` again, once the expression cache is cleared, then every other
    /// call with type args, which may come from theirs (`Create(state):Suppress()`):
    /// before the calls that read any of them.
    pub(super) fn retype_calls_of_typed_arguments(&mut self, calls: &[ExprId]) {
        if calls.is_empty() {
            return;
        }
        let mut others: Vec<ExprId> = self.call_type_args.keys().copied().collect();
        others.sort_by_key(|call| call.val());
        for call in calls.iter().chain(&others) {
            self.resolve_expr(*call);
        }
    }

    /// Compute the final call return type from `@return` annotations, synthesized
    /// return-only overloads, or body-inferred returns — then apply implicit-nil,
    /// inferred-return type-arg propagation, `@built-name`, return-only-overload nil,
    /// and union-of-alternatives merging.
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn finalize_call_return_type(
        &mut self,
        func_idx: FunctionIndex,
        func: &ExprId,
        ret_index: usize,
        expr_id: ExprId,
        args: &[ExprId],
        generics: &[(String, Option<ValueType>)],
        generic_subs: &HashMap<String, ValueType>,
        context: ReturnContext,
        return_overloads_may_nil: bool,
        union_alt_func_indices: &[FunctionIndex],
    ) -> Option<ValueType> {
        // For non-generic functions returning parameterized types (e.g.
        // `@return IteratorObject<fun(): number, string>`), populate
        // call_type_args so downstream ForInVar / method-call resolution
        // can access the concrete type arguments.
        if generic_subs.is_empty() {
            let raw_ret = self.func(func_idx).return_annotations_raw
                .get(ret_index).cloned();
            if let Some(type_arg_anns) = raw_ret.as_ref().and_then(|r| self.ir.class_type_arg_anns(r, self.annotation_names_ext_first)) {
                let substituted_args: Vec<ValueType> = type_arg_anns.iter()
                    .map(|ta| {
                        self.resolve_nested_annotation(ta, &[])
                            .unwrap_or(ValueType::Any)
                    })
                    .collect();
                if !substituted_args.is_empty() {
                    self.call_type_args.insert(expr_id, substituted_args);
                }
            }
        }

        // Non-overload: union the resolved types of every return statement
        // at this slot.
        // Synthesized correlated return-only overloads (from
        // `inference.correlated_return_overloads`) encode types for ALL return
        // statements. When such overloads are present and there are no
        // `@return` annotations, prefer them — they're already deduped and
        // carry across-slot correlation that a per-slot scan can't reproduce.
        //
        // (Use `self.func(func_idx).return_annotations` directly because the
        // caller's cloned `return_annotations` local is only populated when the
        // function has generics, and is deliberately not threaded into this helper.)

        // When `@return` annotations exist and no overload matched, use the
        // annotation directly. The body's `FunctionRet` symbols may also exist
        // in `func.rets` (from build_ir walking the body), but the annotation
        // is authoritative — mixing body-inferred types in would widen the
        // declared return type.
        // For deferred (body-derived) workspace functions, warm the per-file
        // overlay with the precise harvested signature so the plain `func()`
        // reads below see the cross-file inferred returns and correlated
        // overloads. A no-op for non-deferred functions and already-warm slots.
        self.ir.ensure_overlay(func_idx);
        let func_return_annotations = &self.func(func_idx).return_annotations;
        let has_return_annotations = !func_return_annotations.is_empty();
        let synthesized_return_only = !has_return_annotations
            && self.func(func_idx).overloads.iter().any(|o| o.is_return_only);
        let ret_type = if has_return_annotations {
            let callee = self.func(func_idx);
            // Past the end of a complete `@return` list the call produces nil. Not
            // for stubs, whose return lists can be incomplete (an absent stub
            // `@return` means unknown, see the implicit-nil note below), nor when
            // overloads or a `returns<F>` projection can supply more values.
            let fixed_arity = callee.overloads.is_empty()
                && callee.return_projections.is_empty()
                && !self.ir.is_stub_function(func_idx);
            let annotated = func_return_annotations.get(ret_index).cloned()
                .or_else(|| {
                    if callee.has_vararg_return {
                        func_return_annotations.last().cloned()
                    } else if fixed_arity {
                        Some(ValueType::Nil)
                    } else {
                        None
                    }
                });
            // Substituted like the other branches, so the unbound-generic check
            // below sees only the generics this call left unbound.
            annotated.map(|t| self.bind_return_type(&t, generic_subs, context))
        } else if synthesized_return_only {
            // Use `return_type_at` so `has_vararg_tail` cases fall
            // through to the vararg element type. (Today this branch
            // only fires when `return_annotations.is_empty()`, which
            // tuple-union never produces — but keeping the lookup
            // symmetric with `resolve_overload_narrow` avoids a
            // footgun if that invariant ever changes.)
            let return_only_types: Vec<ValueType> = self.func(func_idx).overloads.iter()
                .filter(|o| o.is_return_only)
                .map(|o| o.return_type_at(ret_index))
                .collect();
            if return_only_types.is_empty() {
                return None;
            }
            // Substitute implicit generics (pass-through param TypeVariables)
            // bound from the caller's argument types. Cache the subs so
            // resolve_overload_narrow can apply them during sibling narrowing.
            let return_only_types = if generic_subs.is_empty() {
                return_only_types
            } else {
                self.call_site_generic_subs.insert(*func, generic_subs.clone());
                return_only_types.into_iter()
                    .map(|t| self.substitute_generics_deep(&t, generic_subs))
                    .collect()
            };
            Some(self.ir.dedupe_union_tables(ValueType::make_union(return_only_types)))
        } else {
            // Walk every `FunctionRet` symbol in `func.rets` rather than
            // looking up just the body-scope one. Each `return` registers
            // its symbol at its own scope (if/else/for/while/...), and a
            // body-scope-only lookup loses both pure-branched returns
            // (no body-scope return at all) and the branched contributions
            // to mixed body+branched returns.
            let slot_type = super::queries::return_type_at_slot(
                &self.ir,
                &self.func(func_idx).rets,
                ret_index,
            );
            // Tail-call passthrough: when this slot has no direct symbol but
            // the function has pure tail calls at slot 0, resolve through to
            // the callee's return at the same slot. This handles the common
            // pattern `function f() return g() end` where g returns multiple
            // values — without @return annotations, f only has FunctionRet at
            // slot 0, so higher slots would otherwise be lost.
            //
            // This complements `expand_resolved_tail_call_returns` (which
            // creates proper FunctionRet symbols in the stall-recovery phase).
            // The passthrough is needed during the inner fixpoint loop when a
            // caller already has FunctionRet at slot > 0 (from Phase 1's
            // `expand_tail_call_returns`) but the tail-call wrapper hasn't been
            // expanded yet by the Phase 2 pass (which runs only on stall).
            let inferred = if slot_type.is_none() && ret_index > 0 {
                self.tail_call_passthrough_return(func_idx, ret_index)
            } else {
                slot_type
            };
            // Substitute pass-through-param generics (e.g. a synthesized `T1`
            // from `return ..., msg` where `msg` is an unannotated parameter)
            // with the concrete types bound from this call's arguments. Without
            // this, an inferred return like `T1 | string` stays unresolved and
            // the `contains_type_variable` guard below drops it to `?` forever.
            // No need to cache in call_site_generic_subs — that's only needed
            // for overload sibling narrowing, which doesn't apply to the
            // inferred-returns path.
            inferred.map(|t| {
                if generic_subs.is_empty() {
                    self.bind_return_type(&t, generic_subs, context)
                } else {
                    let substituted = self.substitute_call_generics(&t, generic_subs, context);
                    self.ir.dedupe_union_tables(substituted)
                }
            })
        };
        // Implicit nil return: a bare `return` statement or fall-through
        // from the end of the function body contributes nil at every
        // return slot. When there are no `@return` annotations and no
        // synthesized return-only overloads, union nil into the inferred
        // type. If the resolved type is unknown (None), leave it alone —
        // we don't have enough signal to decide.
        //
        // Skip this for precomputed WoW API stubs: a generated stub
        // declaration (`function Name(args) end`) has an empty placeholder
        // body, which would otherwise be read as a confident nil return.
        // Absence of a `@return` on a stub means the return is *unknown*, not
        // nil, so leaving it as None avoids false-positive type-mismatches
        // when the call result flows into a typed parameter (e.g. spread into
        // a vararg). Cross-file workspace globals are also external but DO
        // have a real analyzed body, so they keep the nil inference.
        let ret_type = if !synthesized_return_only
            && !self.ir.is_stub_function(func_idx)
            && self.func(func_idx).return_annotations.is_empty()
            && self.func(func_idx).implicit_nil_return
        {
            match ret_type {
                // Only bare returns / fall-through, no typed returns: nil.
                None if self.func(func_idx).rets.is_empty() => Some(ValueType::Nil),
                // `make_union` preserves `Any | Nil` (it's how optionality
                // is tracked) so keep Any as-is rather than expanding to
                // `any | nil` on hover.
                Some(ValueType::Any) => Some(ValueType::Any),
                Some(t) if t.contains_nil() => Some(t),
                Some(t) => Some(ValueType::make_union(vec![t, ValueType::Nil])),
                None => None,
            }
        } else {
            ret_type
        };
        // If we still have no ret_type, there's no meaningful inference to make.
        ret_type.as_ref()?;
        // Inferred return (no `@return` annotation): propagate the type
        // arguments every returned expression agrees on so callers can re-substitute
        // class type vars through the call chain. Without this, a function
        // like `function f() return x end` (where `x` is `Schema<string>`)
        // loses the `<string>` binding at the call site because the inferred
        // return type carries only the bare class table, with type args
        // tracked out-of-band in `call_type_args` / `version.type_args`.
        // Likewise for the slots of correlated cases (`return pcall(f)`).
        if !self.call_type_args.contains_key(&expr_id) {
            let mut args: Vec<Vec<ValueType>> = if let Some(slots) = self.ir.harvested_return_type_args.get(&func_idx) {
                slots.get(ret_index).cloned().into_iter().collect()
            } else if !has_return_annotations || synthesized_return_only {
                let sources: Vec<ExprId> = self.func(func_idx).rets.iter()
                    .map(|&ret| self.sym(ret))
                    .filter(|sym| matches!(sym.id, SymbolIdentifier::FunctionRet(_, slot) if slot == ret_index))
                    .filter_map(|sym| sym.versions.first()?.type_source)
                    .collect();
                sources.into_iter().map(|source| self.get_expr_type_args(source)).collect()
            } else {
                Vec::new()
            };
            args.retain(|args| !args.is_empty());
            args.dedup();
            if let [args] = args.as_slice() {
                self.call_type_args.insert(expr_id, args.clone());
            }
        }
        // If this function has generics and the return type still holds one this
        // call left unbound, don't return it — keep unresolved so a later
        // fixpoint pass can substitute the concrete type. A type variable bound
        // here is the calling function's own generic (an argument typed by its
        // parameter), which that function's callers bind. An intersection member
        // left unbound stands for members this call didn't supply (`Button & T1`
        // called without the mixin), so the rest is the result; nothing else
        // known (`T1`, `T & Tp`) stays unresolved.
        let unbound: Vec<&str> = generics.iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| !generic_subs.contains_key(*name))
            .collect();
        let ret_type = match ret_type {
            Some(vt) if unbound.iter().any(|name| vt.mentions_type_variable(name)) => {
                Some(without_unbound_members(&vt, &unbound)?)
            }
            other => other,
        };
        // @built-name: if this function has @built-name, set the built_table's class_name
        // on the returned table from the specified string literal argument
        if let Some(built_name_idx) = self.func(func_idx).built_name
            && ret_index == 0
                && let Some(ValueType::Table(Some(table_idx))) = &ret_type {
                    let class_name = args.get(built_name_idx - 1)
                        .and_then(|&arg_expr| self.ir.string_literals.get(&arg_expr))
                        .cloned();
                    if let Some(name) = class_name {
                        let new_idx = if let Some(&memo) = self.builder_call_memo.get(&expr_id) {
                            memo
                        } else {
                            let extends = self.func(func_idx).built_extends;
                            let new_idx = self.clone_table_with_built_name(*table_idx, &name, extends);
                            self.builder_call_memo.insert(expr_id, new_idx);
                            new_idx
                        };
                        return Some(ValueType::Table(Some(new_idx)));
                    }
                }
        // Propagate @built-name through wrapper functions: if this function returns
        // a class table whose __init method has @built-name, apply it using this
        // call's arguments.
        if self.func(func_idx).built_name.is_none() && ret_index == 0
            && let Some(ValueType::Table(Some(table_idx))) = &ret_type {
                let init_built_name = self.table(*table_idx).fields.get("__init")
                    .map(|f| f.expr)
                    .and_then(|eid| {
                        if let Expr::FunctionDef(fi) = self.expr(eid) {
                            Some(*fi)
                        } else {
                            None
                        }
                    })
                    .and_then(|fi| self.func(fi).built_name);
                if let Some(param_idx) = init_built_name {
                    let class_name = args.get(param_idx - 1)
                        .and_then(|&arg_expr| self.ir.string_literals.get(&arg_expr))
                        .cloned();
                    if let Some(name) = class_name {
                        let new_idx = if let Some(&memo) = self.builder_call_memo.get(&expr_id) {
                            memo
                        } else {
                            let new_idx = self.clone_table_with_built_name(*table_idx, &name, false);
                            self.builder_call_memo.insert(expr_id, new_idx);
                            new_idx
                        };
                        return Some(ValueType::Table(Some(new_idx)));
                    }
                }
            }
        // If return-only overloads imply nil at this position, union with nil
        let ret_type = if return_overloads_may_nil {
            match ret_type {
                Some(vt) if !vt.contains_nil() && !matches!(vt, ValueType::Any) => {
                    Some(ValueType::make_union(vec![vt, ValueType::Nil]))
                }
                other => other,
            }
        } else {
            ret_type
        };
        // When the callee expression was a union of functions (e.g. method
        // call on `A | B`), union the primary return type with the return
        // types from the alternative functions.
        if !union_alt_func_indices.is_empty() {
            if let Some(primary) = ret_type {
                Some(self.merge_union_alt_returns(primary, union_alt_func_indices, ret_index))
            } else {
                ret_type
            }
        } else {
            ret_type
        }
    }
    /// Resolve method-call receiver info: the `params<F>` projected function index
    /// and the class-level type-parameter substitutions (e.g. `Box<T>` binding `T`),
    /// recording the bound concrete types under the method-name range for hover.
    fn resolve_receiver_type_param_subs(
        &mut self,
        is_method_call: bool,
        func: &ExprId,
        func_idx: FunctionIndex,
        param_annotations: &[crate::annotations::AnnotationType],
        field_range: Option<(u32, u32)>,
    ) -> (Option<FunctionIndex>, HashMap<String, ValueType>) {
        let mut projected_f_idx: Option<FunctionIndex> = None;
        let mut class_type_param_subs: HashMap<String, ValueType> = HashMap::default();
        if is_method_call
            && let Expr::FieldAccess { table: receiver_expr, .. } = self.expr(*func).clone()
        {
            let receiver_type_args = self.get_expr_type_args(receiver_expr);

            // params<F> projection: bind F from receiver's @type X<fun(...)>
            let proj_name: Option<String> = match &self.func(func_idx).vararg_projection {
                Some(crate::types::ProjectionKind::Params(n)) => Some(n.clone()),
                _ => None,
            };
            if let Some(proj_name) = proj_name {
                let param0 = param_annotations.first().cloned();
                if let Some(crate::annotations::AnnotationType::Parameterized(_, type_arg_anns)) = param0
                    && receiver_type_args.len() == type_arg_anns.len()
                {
                    for (pos, type_arg_ann) in type_arg_anns.iter().enumerate() {
                        if let crate::annotations::AnnotationType::Simple(gname) = type_arg_ann
                            && *gname == proj_name
                                && let Some(ValueType::Function(Some(f_idx))) = receiver_type_args.get(pos) {
                                    projected_f_idx = Some(*f_idx);
                                    break;
                                }
                    }
                }
            }

            // Class-level type param substitution for inline callback resolution.
            // When calling a method on a parameterized class (e.g. Box<boolean>:Apply(fun(value: T))),
            // we need to resolve T → boolean from the receiver's type_args.
            // An inherited method's `@requires`/param/return annotations reference
            // the ANCESTOR's param names, so every class's bindings go in one map
            // (`class_param_bindings`). The receiver's own come first and win on a
            // name collision (`or_insert`); sibling parents sharing a param name
            // are not a real-world pattern.
            if let Some(ValueType::Table(Some(recv_tidx))) = self.resolve_expr(receiver_expr) {
                for (_, subs) in self.class_param_bindings(recv_tidx, &receiver_type_args) {
                    for (name, vt) in subs {
                        class_type_param_subs.entry(name).or_insert(vt);
                    }
                }
            }
            // Record the substitution keyed by the method-name token range so
            // hover can display the bound concrete types (e.g. `T → string`) in
            // the method signature. Only stored when at least one type param
            // resolved to a non-type-variable concrete type.
            if let Some(range) = field_range
                && !class_type_param_subs.is_empty()
                && class_type_param_subs.values()
                    .any(|vt| !matches!(vt, ValueType::TypeVariable(_)))
            {
                // Overwrite each fixpoint iteration so the converged (most
                // concrete) substitution wins over earlier partial ones.
                self.method_decl_subs.insert(range, class_type_param_subs.clone());
            }
        }
        (projected_f_idx, class_type_param_subs)
    }

    /// Propagate the callee's `fun()` parameter annotation types into inline
    /// function-literal arguments, enabling contextual typing of callbacks.
    fn propagate_inline_callback_params(
        &mut self,
        func_idx: FunctionIndex,
        args: &[ExprId],
        param_annotations: &[crate::annotations::AnnotationType],
        self_offset: usize,
        class_gen_context: &[(String, Option<String>)],
        class_type_param_subs: &HashMap<String, ValueType>,
    ) {
        // What `T[K]` is waits for the argument binding `K`
        // (`propagate_fn_generic_callback_params`).
        let func = self.func(func_idx);
        let keyof_generics: Vec<String> = func.generics.iter()
            .map(|(name, _)| name)
            .filter(|name| is_keyof_generic(func, name))
            .cloned()
            .collect();
        for (i, arg_expr_id) in args.iter().enumerate() {
            // Check if this argument is an inline function definition
            let inline_func_idx = match self.ir.expr(*arg_expr_id) {
                Expr::FunctionDef(idx) => *idx,
                _ => continue,
            };
            if inline_func_idx.is_external() { continue; }
            // Get the callee's param annotation for this position
            let Some(ann) = param_annotations.get(i + self_offset) else { continue };
            if let Some(sig) = crate::annotations::extract_fun_sig(
                ann, &self.ir.alias_fun_types, &self.ir.ext.alias_fun_types,
            ) {
                // Annotation is directly a fun() type or alias — propagate params
                for (j, param_info) in sig.params.iter().enumerate() {
                    if param_info.name == "..."
                        && self.ir.func(inline_func_idx).args.len() >= j
                        && let Some(vt) = self.resolve_annotation_with_class_generics(
                            &param_info.typ, class_gen_context, class_type_param_subs,
                        )
                    {
                        self.type_varargs(inline_func_idx, vt);
                    }
                    if !self.param_untyped(inline_func_idx, j) { continue; }
                    if annotation_type_references_type_params(&param_info.typ, &keyof_generics) { continue; }
                    if let Some(vt) = self.resolve_annotation_with_class_generics(
                        &param_info.typ, class_gen_context, class_type_param_subs,
                    ) {
                        let vt = if param_info.optional {
                            ValueType::union(vt, ValueType::Nil)
                        } else {
                            vt
                        };
                        self.ir.set_param_decl_type(inline_func_idx, j, vt);
                    }
                }
                // Propagate return types from fun() signature into inline function
                if self.ir.functions[inline_func_idx.val()].return_annotations.is_empty() {
                    if sig.returns.is_empty() {
                        // fun() with no return type — mark as explicitly void
                        self.ir.functions[inline_func_idx.val()].explicit_void_return = true;
                    } else {
                        let mut return_vts = Vec::new();
                        // Whether the last slot kept is a `...T` tail (`fun(...): ...any`),
                        // which may return nothing. Unresolved slots are skipped, so
                        // this follows the slots kept, not `sig.returns.last()`.
                        let mut vararg_tail = false;
                        for ret_annotation in &sig.returns {
                            if let Some(vt) = self.resolve_annotation_with_class_generics(
                                ret_annotation, class_gen_context, class_type_param_subs,
                            ) {
                                return_vts.push(vt);
                                vararg_tail = matches!(ret_annotation, crate::annotations::AnnotationType::VarArgs(_));
                            }
                        }
                        if !return_vts.is_empty() {
                            let inline = &mut self.ir.functions[inline_func_idx.val()];
                            inline.return_annotations = return_vts;
                            inline.has_vararg_return = vararg_tail;
                        }
                    }
                }
            } else if !class_type_param_subs.is_empty() {
                // Annotation is a type variable (e.g. `@param callback T` where T is a
                // class type param bound to a fun() type). Resolve through class generics
                // and propagate the resolved function's params into the inline callback.
                let resolved = self.resolve_annotation_with_class_generics(
                    ann, class_gen_context, class_type_param_subs,
                );
                let expected_fn_idx = match &resolved {
                    Some(ValueType::Function(Some(idx))) => *idx,
                    // Pick first function member from union (e.g. fun(...)? → fun(...) | nil)
                    Some(ValueType::Union(members)) => {
                        match members.iter().find_map(|m| match m {
                            ValueType::Function(Some(idx)) => Some(*idx),
                            _ => None,
                        }) {
                            Some(idx) => idx,
                            None => continue,
                        }
                    }
                    _ => continue,
                };
                for j in 0..self.func(expected_fn_idx).args.len() {
                    if !self.param_untyped(inline_func_idx, j) { continue; }
                    let vt = self.ir.param_decl_type(self.ir.func(expected_fn_idx), j).cloned();
                    if let Some(vt) = vt {
                        self.ir.set_param_decl_type(inline_func_idx, j, vt);
                    }
                }
                // Propagate return types
                if self.ir.functions[inline_func_idx.val()].return_annotations.is_empty() {
                    let ret_anns = self.func(expected_fn_idx).return_annotations.clone();
                    let vararg_return = self.func(expected_fn_idx).has_vararg_return;
                    if ret_anns.is_empty() {
                        self.ir.functions[inline_func_idx.val()].explicit_void_return = true;
                    } else {
                        let inline = &mut self.ir.functions[inline_func_idx.val()];
                        inline.return_annotations = ret_anns;
                        inline.has_vararg_return = vararg_return;
                    }
                }
            }
        }
    }

    /// Second callback-typing pass, run *after* `infer_call_generic_subs`: fill an
    /// inline callback's named params whose expected `fun(...)` type uses the
    /// callee's **function-level** `@generic` vars — e.g. `fun(value: V, index: K)`
    /// with `V`/`K` bound from a sibling `table<K, V>` argument. The earlier
    /// `propagate_inline_callback_params` only had class/receiver generics, so this
    /// covers generics on plain (module/local) functions.
    ///
    /// Deliberately narrow, so it cannot disturb the cases the earlier pass and the
    /// event path already own:
    /// - Only a **direct** `fun(...)` signature — never a bare generic `@param cb F`
    ///   (which may be bound *from this very callback*, so re-projecting it onto
    ///   itself would wrongly mark the lambda void).
    /// - **Named** params only — varargs / `params<E>` projections belong to
    ///   `type_event_callback_params`.
    /// - **Concrete** substitutions only — never lock a param to `any` or a still
    ///   unbound type variable.
    /// - **Params only** — no return-type / void propagation.
    fn propagate_fn_generic_callback_params(
        &mut self,
        args: &[ExprId],
        param_annotations: &[crate::annotations::AnnotationType],
        self_offset: usize,
        gen_context: &[(String, Option<String>)],
        subs: &HashMap<String, ValueType>,
    ) {
        for (i, arg_expr_id) in args.iter().enumerate() {
            let inline_func_idx = match self.ir.expr(*arg_expr_id) {
                Expr::FunctionDef(idx) => *idx,
                _ => continue,
            };
            if inline_func_idx.is_external() { continue; }
            let Some(ann) = param_annotations.get(i + self_offset) else { continue };
            let Some(sig) = crate::annotations::extract_fun_sig(
                ann, &self.ir.alias_fun_types, &self.ir.ext.alias_fun_types,
            ) else { continue };
            for (j, param_info) in sig.params.iter().enumerate() {
                if param_info.name == "..." { continue; }
                if !self.param_untyped(inline_func_idx, j) { continue; }
                let Some(vt) = self.resolve_annotation_with_class_generics(
                    &param_info.typ, gen_context, subs,
                ) else { continue };
                if matches!(vt, ValueType::Any | ValueType::TypeVariable(_)) { continue; }
                let vt = if param_info.optional { ValueType::union(vt, ValueType::Nil) } else { vt };
                self.ir.set_param_decl_type(inline_func_idx, j, vt);
            }
        }
    }

    /// Type event-callback params from a literal event name bound to a
    /// `@generic E: SomeEvent` parameter with a `fun(...params<E>)` callback.
    ///
    /// The callback argument may be either an **inline function literal**
    /// (`function(event, ...) end`) or a **string literal naming a same-file method**
    /// on the receiver (`"OnEvent"` → `self.OnEvent`) — the register-by-name idiom
    /// where a handler is dispatched as a method. In both cases the referenced
    /// function's parameters at/after the `...params<E>` position are typed from the
    /// event's payload. A named method registered for two events with differing
    /// payloads is a conflict and is left untyped (see `event_handler_method_*`).
    #[allow(clippy::too_many_arguments)] // threads call-resolution state from resolve_function_call; bundling adds indirection
    fn type_event_callback_params(
        &mut self,
        func_idx: FunctionIndex,
        args: &[ExprId],
        param_annotations: &[crate::annotations::AnnotationType],
        self_offset: usize,
        generic_arg_indices: &HashMap<String, usize>,
        receiver_table_idx: Option<TableIndex>,
        overloads: &[ResolvedOverload],
        generic_subs: &HashMap<String, ValueType>,
    ) {
        let generic_constraints_raw = self.func(func_idx).generic_constraints_raw.clone();
        for (i, arg_expr_id) in args.iter().enumerate() {
            // The callback target: an inline function literal, or a string literal
            // naming a same-file method on the handler's owner. For a string handler
            // the owner is the target of the callback parameter's `keyof X` type in
            // an overload — `keyof self` resolves to the method receiver, `keyof T`
            // to the argument bound to generic `T` (the register-by-name idiom used
            // by libraries whose registrar takes the addon object as an argument
            // rather than as `self`).
            let (target_func_idx, is_named_method) = match self.ir.expr(*arg_expr_id) {
                Expr::FunctionDef(idx) => (*idx, false),
                _ => {
                    let owner = self.callback_handler_owner_table(i, overloads, generic_subs, receiver_table_idx);
                    match self.string_handler_method_idx(*arg_expr_id, owner) {
                        Some(idx) => (idx, true),
                        None => continue,
                    }
                }
            };
            if target_func_idx.is_external() { continue; }
            // Reduce the callee's param annotation to the callback's fun() params.
            let Some(sig) = param_annotations.get(i + self_offset)
                .and_then(|ann| crate::annotations::extract_fun_sig(
                    ann, &self.ir.alias_fun_types, &self.ir.ext.alias_fun_types,
                )) else { continue };
            let params = sig.params;
            // Find the `...params<G>` vararg projection's generic name and its
            // position within the annotation's param list (e.g. for
            // `fun(label: string, ...params<E>)`, vararg_pos=1). The callback's
            // params at and after that index are typed from the payload.
            let Some((vararg_pos, gen_name)) = params.iter().enumerate().find_map(|(pos, p)| {
                if p.name != "..." { return None; }
                if let crate::annotations::AnnotationType::Parameterized(base, targs) = &p.typ
                    && base == "params" && targs.len() == 1
                    && let crate::annotations::AnnotationType::Simple(g) = &targs[0]
                {
                    Some((pos, g.clone()))
                } else {
                    None
                }
            }) else { continue };
            // G must have been bound from a concrete event-name string literal arg.
            let Some(&bind_arg_i) = generic_arg_indices.get(&gen_name) else { continue };
            let Some(event_name) = args.get(bind_arg_i)
                .and_then(|e| self.ir.string_literals.get(e)).cloned() else { continue };
            // G's constraint must name a registered event type (e.g. FrameEvent).
            let Some(Some(event_type_name)) = generic_constraints_raw.iter()
                .find(|(n, _)| *n == gen_name).map(|(_, c)| c.clone()) else { continue };
            let Some(payload_params) = self.ir.ext.event_types.get(&event_type_name)
                .and_then(|m| m.get(&event_name))
                .map(|payload| payload.params.clone()) else { continue };
            let mut vararg_types = self.resolve_event_payload_types(&event_type_name, &event_name, &payload_params);
            if vararg_types.is_empty() { continue; }
            let target_args = self.ir.functions[target_func_idx.val()].args.clone();
            // A named handler is dispatched as `self[method](self, event, ...)`, so the
            // method carries an implicit leading `self` that the callback signature
            // (which describes only the dispatched args) does not. Shift the mapping
            // past it. Inline callbacks — and signatures that already declare a leading
            // `self` (e.g. SetScript handlers) — need no shift.
            let method_has_self = target_args.first().is_some_and(|s| {
                !s.is_external() && matches!(&self.ir.symbols[s.val()].id,
                    crate::types::SymbolIdentifier::Name(n) if n == "self")
            });
            let sig_has_self = params.first().is_some_and(|p| p.name == "self");
            let self_off = usize::from(is_named_method && method_has_self && !sig_has_self);
            // A named method can be registered from more than one call site: guard
            // against conflicting payloads (differing event types on the same method).
            if is_named_method && !self.claim_event_handler_method(target_func_idx, self_off + vararg_pos, &vararg_types) {
                continue;
            }
            // For a named method, also type the leading (pre-vararg) signature params
            // — e.g. `event: FrameEvent` → string. Inline callbacks get these from
            // `propagate_inline_callback_params`; a named method does not.
            if is_named_method {
                for (pos, p) in params.iter().enumerate().take(vararg_pos) {
                    if !self.param_untyped(target_func_idx, self_off + pos) { continue; }
                    if let Some(vt) = self.resolve_annotation_with_class_generics(&p.typ, &[], &HashMap::default()) {
                        let vt = if p.optional { ValueType::union(vt, ValueType::Nil) } else { vt };
                        self.ir.set_param_decl_type(target_func_idx, self_off + pos, vt);
                        self.event_handler_typed_params.entry(target_func_idx).or_default().insert(self_off + pos);
                    }
                }
            }
            // Type the callback's payload params positionally: a callback written as
            // `function(foo)` (rather than `function(...)`) consumes the varargs through
            // named params, so map payload[j] onto the j-th param after the vararg pos.
            for (j, vt) in vararg_types.iter().enumerate() {
                if self.ir.param_decl_version_mut(target_func_idx, self_off + vararg_pos + j).is_some_and(|v| v.resolved_type.is_none()) {
                    self.ir.set_param_decl_type(target_func_idx, self_off + vararg_pos + j, vt.clone());
                }
            }
            // The callback's own `...` holds what its named params left.
            let named = target_args.len().saturating_sub(self_off + vararg_pos).min(vararg_types.len());
            vararg_types.drain(..named);
            if !vararg_types.is_empty() {
                let scope = self.ir.functions[target_func_idx.val()].scope;
                self.event_vararg_types.insert(scope, vararg_types);
            }
        }
    }

    /// The receiver's class table for a method call (`self:Register(...)`), used to
    /// resolve a string handler-name argument to a same-file method. `None` for
    /// non-method calls or when the receiver type is not a resolved table.
    fn event_handler_receiver_table(&mut self, func_expr_id: ExprId, is_method_call: bool) -> Option<TableIndex> {
        if !is_method_call { return None; }
        let receiver_expr = match self.expr(func_expr_id) {
            Expr::FieldAccess { table, .. } => Some(*table),
            _ => None,
        }?;
        match self.resolve_expr(receiver_expr) {
            Some(ValueType::Table(Some(idx))) => Some(idx),
            _ => None,
        }
    }

    /// The table that owns the method named by a string handler at call-argument
    /// index `callback_arg_idx`. Looks through the overloads for that argument's
    /// `keyof X` parameter type (the register-by-name form) and resolves `X`:
    /// `keyof self` → the method receiver, `keyof T` → the argument bound to
    /// generic `T`. Falls back to `method_receiver` when no overload types the
    /// argument as `keyof`.
    fn callback_handler_owner_table(
        &self,
        callback_arg_idx: usize,
        overloads: &[ResolvedOverload],
        generic_subs: &HashMap<String, ValueType>,
        method_receiver: Option<TableIndex>,
    ) -> Option<TableIndex> {
        for o in overloads {
            let off = usize::from(o.params.first().is_some_and(|p| p.name == "self"));
            if let Some(param) = o.params.get(callback_arg_idx + off)
                && let Some(typ) = &param.typ
                && let Some(&[KeyofSource::Table(target)]) = self.keyof_targets(typ, method_receiver, generic_subs, &HashMap::default()).as_deref()
            {
                return Some(target);
            }
        }
        method_receiver
    }

    /// Resolve a string-literal argument naming a method on `receiver_table` to that
    /// method's (local, same-file) function index. `None` if the argument is not a
    /// string literal, names no such field, or the field is not a local function.
    fn string_handler_method_idx(&mut self, arg_expr_id: ExprId, receiver_table: Option<TableIndex>) -> Option<FunctionIndex> {
        let name = self.ir.string_literals.get(&arg_expr_id)?.clone();
        let field_expr = self.get_field(receiver_table?, &name)?.expr;
        match self.resolve_expr(field_expr) {
            Some(ValueType::Function(Some(idx))) if !idx.is_external() => Some(idx),
            _ => None,
        }
    }

    /// Record a payload projection for a named handler method, returning whether it
    /// may proceed. The first registration claims the method; a later registration
    /// with the *same* payload is idempotent; a later registration with a
    /// *different* payload is a conflict — the method's previously-set params are
    /// reverted to untyped and all further projection onto it is refused.
    fn claim_event_handler_method(&mut self, method_idx: FunctionIndex, payload_start: usize, vararg_types: &[ValueType]) -> bool {
        if self.event_handler_method_conflicts.contains(&method_idx) {
            return false;
        }
        // Compare against any prior registration STRUCTURALLY, not by raw
        // index-bearing `Vec<ValueType>` equality: a `table<K,V>`/`T[]` payload
        // param materializes a fresh table arena index per event, so two
        // structurally-identical payloads (the same method registered for two such
        // events) would otherwise read as a spurious conflict. Clone `prev` to
        // release the map borrow before the `&mut self` comparison.
        if let Some((prev, _)) = self.event_handler_method_payloads.get(&method_idx) {
            let prev = prev.clone();
            if self.payload_types_equivalent(&prev, vararg_types) {
                return true;
            }
            // Conflicting payload: revert the params the first registration set and
            // refuse all further projection onto this method.
            let set_params = self.event_handler_method_payloads.get(&method_idx)
                .map(|(_, s)| s.clone()).unwrap_or_default();
            for &pos in &set_params {
                if let Some(v) = self.ir.param_decl_version_mut(method_idx, pos) {
                    v.resolved_type = None;
                }
            }
            if let Some(typed) = self.event_handler_typed_params.get_mut(&method_idx) {
                typed.retain(|pos| !set_params.contains(pos));
            }
            self.event_handler_method_payloads.remove(&method_idx);
            self.event_handler_method_conflicts.insert(method_idx);
            // Also drop the first registration's payload for the method's raw `...`
            // (inserted at resolve time), so a `...` in a conflicted handler's body
            // is left untyped rather than resolving to the first event's payload.
            let scope = self.ir.functions[method_idx.val()].scope;
            self.event_vararg_types.remove(&scope);
            return false;
        }
        // First registration: record which payload params this projection will set
        // (the currently-untyped ones, starting at `payload_start`), so they can be
        // reverted if a later conflicting registration is found.
        let set_params: Vec<usize> = (payload_start..payload_start + vararg_types.len())
            .filter(|&pos| self.param_untyped(method_idx, pos))
            .collect();
        self.event_handler_typed_params.entry(method_idx).or_default().extend(set_params.iter().copied());
        self.event_handler_method_payloads.insert(method_idx, (vararg_types.to_vec(), set_params));
        true
    }

    /// Whether parameter `pos` of `func_idx` is typed by an event registration of
    /// the method (`event_handler_typed_params`) rather than declared.
    fn event_payload_param(&self, func_idx: FunctionIndex, pos: usize) -> bool {
        self.event_handler_typed_params.get(&func_idx).is_some_and(|params| params.contains(&pos))
    }

    /// Whether local function `func_idx` declares a parameter `pos` that is still
    /// untyped — a slot contextual typing may fill.
    fn param_untyped(&self, func_idx: FunctionIndex, pos: usize) -> bool {
        self.ir.param_decl_version(self.ir.func(func_idx), pos)
            .is_some_and(|v| v.resolved_type.is_none())
    }

    /// Select the overload matching the call-site argument count and types,
    /// returning a reference to it, the overload's self-offset, and (when several
    /// overloads tie at zero mismatches) their unioned return type. An overload
    /// that takes the arguments exactly wins; otherwise the call resolves against
    /// the signature it fits best, so its diagnostics report only the arguments
    /// that one rejects. `primary` is the base signature's function and
    /// self-offset, which wins a tie.
    fn select_matching_overload<'o>(
        &mut self,
        overloads: &'o [ResolvedOverload],
        args: &[ExprId],
        ret_index: usize,
        primary: (FunctionIndex, usize),
    ) -> (Option<&'o ResolvedOverload>, usize, Option<ValueType>) {
        // When multiple overloads tie at zero mismatches (no single best match),
        // we union their return types at this ret_index. Computed lazily below.
        let mut ambiguous_overload_ret_type: Option<ValueType> = None;

        // Find the matching overload (if any) — used for both diagnostics and return type.
        // Skip return-only overloads (from tuple-union `@return` cases) which only affect narrowing.
        // Overload params may include an explicit `self` first param; subtract it
        // when comparing against call-site arg count.
        // Uses range-based matching (accounting for optional params) and type-based
        // discrimination to prefer overloads whose parameter types are compatible.
        let (matching_overload, overload_self_offset) = if !overloads.is_empty() {
            let n_args = args.len();
            let ovl_self_off = |o: &&ResolvedOverload| -> usize {
                if o.params.first().is_some_and(|p| p.name == "self") { 1 } else { 0 }
            };
            // Range-match: min_required <= n_args <= max_params (accounting for optional)
            let range_matched: Vec<&ResolvedOverload> = overloads.iter()
                .filter(|o| !o.is_return_only)
                .filter(|o| {
                    let off = ovl_self_off(o);
                    let non_self_params = &o.params[off..];
                    // Up to the last required one, which an optional one may precede.
                    let required = non_self_params.iter().rposition(|p| !p.optional).map_or(0, |last| last + 1);
                    let total = non_self_params.len();
                    n_args >= required && (o.is_vararg || n_args <= total)
                })
                .collect();
            // A number literal argument (`3`, `(3)`) a parameter naming number
            // literals takes none of (`fun(button: 1)`, `fun(level: 1|2)`), by
            // the test the argument check applies to the overload chosen.
            let number_ruled_out = |p: &ResolvedOverloadParam, arg: ExprId| {
                let Some(t) = &p.typ else { return false };
                matches!(super::source_literal_type(&self.ir, arg, t), Some(lit @ ValueType::NumberLiteral(_))
                    if !lit.is_assignable_to(t) && !self.is_table_subtype(&lit, t))
            };
            let number_literal = |mut arg: ExprId| {
                while let Expr::Grouped(inner) = self.ir.expr(arg) { arg = *inner; }
                self.ir.number_literals.get(&arg)
            };
            // When multiple overloads match by range, discriminate by
            // string and number literal parameter values at the call site.
            let string_filtered: Vec<&ResolvedOverload> = if range_matched.len() > 1 {
                let filtered: Vec<&ResolvedOverload> = range_matched.iter().copied().filter(|o| {
                    let off = ovl_self_off(o);
                    o.params.iter().skip(off).take(n_args).enumerate().all(|(i, p)| {
                        let actual = args.get(i).and_then(|id| self.ir.string_literals.get(id));
                        let number = args.get(i).and_then(|&id| number_literal(id));
                        p.typ.as_ref()
                            .and_then(|t| param_names_literal(t, actual.map(String::as_str), number.map(String::as_str)))
                            .unwrap_or(true)
                    })
                }).collect();
                if filtered.is_empty() {
                    // No overload names the call's literals. Still drop those a bare
                    // literal parameter rules out (`fun(type: "Button")` called with
                    // `"MyWidget"`), so a value only the base signature accepts gets
                    // its return instead of the union of every overload's.
                    range_matched.into_iter().filter(|o| {
                        let off = ovl_self_off(o);
                        !o.params.iter().skip(off).zip(args).any(|(p, &id)| {
                            matches!((&p.typ, self.ir.string_literals.get(&id)),
                                (Some(ValueType::String(Some(expected))), Some(actual)) if actual != expected)
                                || number_ruled_out(p, id)
                        })
                    }).collect()
                } else {
                    filtered
                }
            } else {
                range_matched
            };
            // A lone candidate's bare string-literal param (e.g. select's "#")
            // takes only that literal in source. This check is independent of type
            // resolution (string_literals is populated in Phase 1) and must hold
            // even when the arg's type is unresolved — preventing unresolved or
            // Any-typed args from falsely matching a discriminator overload.
            //
            // For strings we intentionally handle only `String(Some(...))`, not
            // `Union` of literals. Union-typed params (e.g. CreateFrame's template
            // param resolved as a union of known class names) can legitimately
            // receive user-defined strings not present in the union. The
            // multi-overload string filter above already handles unions with a
            // fallback when no overload matches; replicating that rejection here
            // without the fallback would break valid calls.
            //
            // Number literals are ruled out against unions too (`number_ruled_out`),
            // since the argument check rejects a number outside the param's
            // literals, but only for a number literal argument: a `number`
            // variable may hold any member.
            let literal_unmatched = |o: &ResolvedOverload| {
                let off = ovl_self_off(&o);
                args.iter().enumerate().any(|(i, arg_id)| {
                    let Some(p) = o.params.get(i + off) else { return false };
                    matches!(&p.typ, Some(ValueType::String(Some(expected)))
                        if self.ir.string_literals.get(arg_id).is_none_or(|actual| actual != expected))
                        || number_ruled_out(p, *arg_id)
                })
            };
            let candidates: &[&ResolvedOverload] = match string_filtered[..] {
                [only] if literal_unmatched(only) => &[],
                _ => &string_filtered,
            };
            // Prefer the overload the arg types fit best.
            let found = if candidates.is_empty() {
                None
            } else {
                let arg_types: Vec<Option<ValueType>> = args.iter()
                    .map(|id| self.resolve_expr(*id))
                    .collect();
                let scored: Vec<(&ResolvedOverload, SignatureFit)> = candidates.iter()
                    .map(|&o| (o, self.overload_fit(o, ovl_self_off(&o), &arg_types)))
                    .collect();
                let best = scored.iter().map(|&(_, fit)| fit).min()
                    .expect("candidates is non-empty");
                let tied: Vec<&ResolvedOverload> = scored.iter()
                    .filter(|&&(_, fit)| fit == best)
                    .map(|&(o, _)| o)
                    .collect();
                let (primary_idx, primary_self_offset) = primary;
                if !best.is_exact() && best >= self.primary_fit(primary_idx, primary_self_offset, &arg_types) {
                    // No overload fits better than the base signature.
                    None
                } else if let [only] = tied[..] {
                    Some(only)
                } else {
                    // Multiple overloads fit equally — prefer the one whose
                    // non-self param count best matches the arg count (tightest arity).
                    // Vararg overloads get a slight penalty so a non-vararg exact
                    // match is preferred over a vararg with fewer declared params.
                    let arity_distance = |o: &ResolvedOverload| -> usize {
                        let non_self = o.params.len() - ovl_self_off(&o);
                        let distance = non_self.abs_diff(n_args);
                        if o.is_vararg && non_self <= n_args { distance + 1 } else { distance }
                    };
                    let closest = tied.iter().map(|o| arity_distance(o)).min()
                        .expect("tied has >= 2 elements");
                    let closest_tied: Vec<&ResolvedOverload> = tied.iter().copied()
                        .filter(|o| arity_distance(o) == closest)
                        .collect();
                    if closest_tied.len() > 1 && best.is_exact() {
                        // Still ambiguous, and the call is valid against each:
                        // union their returns at ret_index.
                        let types: Vec<ValueType> = tied.iter()
                            .map(|o| o.return_type_at(ret_index))
                            .collect();
                        ambiguous_overload_ret_type = Some(ValueType::make_union(types));
                        None
                    } else {
                        // Otherwise check the call against the first declared of
                        // them, a best fit, so its diagnostics stay.
                        closest_tied.first().copied()
                    }
                }
            };
            if let Some(o) = found {
                let off = if o.params.first().is_some_and(|p| p.name == "self") { 1 } else { 0 };
                (Some(o), off)
            } else {
                (None, 0)
            }
        } else {
            (None, 0)
        };
        (matching_overload, overload_self_offset, ambiguous_overload_ret_type)
    }

    /// How the call's argument types fit overload `o`, whose params start past
    /// an explicit `self` at `self_off`. An unresolved argument or an untyped
    /// param fits.
    fn overload_fit(&self, o: &ResolvedOverload, self_off: usize, arg_types: &[Option<ValueType>]) -> SignatureFit {
        let mut fit = SignatureFit::default();
        for (i, arg_t) in arg_types.iter().enumerate() {
            let Some(arg_t) = arg_t else { continue };
            let Some(param) = o.params.get(i + self_off) else { continue };
            let Some(param_t) = &param.typ else { continue };
            fit.add(self.arg_fit(param_t, param.optional, arg_t));
        }
        fit
    }

    /// How the call's argument types fit the base signature of `func_idx`. Only
    /// its declared params are checked, not a vararg.
    fn primary_fit(&self, func_idx: FunctionIndex, self_offset: usize, arg_types: &[Option<ValueType>]) -> SignatureFit {
        let func = self.func(func_idx);
        let mut fit = SignatureFit::default();
        for (i, arg_t) in arg_types.iter().enumerate() {
            let Some(arg_t) = arg_t else { continue };
            let Some(param_t) = self.ir.param_decl_type(func, i + self_offset) else { continue };
            fit.add(self.arg_fit(param_t, param_t.contains_nil(), arg_t));
        }
        fit
    }

    /// How an argument of type `arg_t` fits a param of type `param_t`, judged as
    /// the type-mismatch diagnostic judges it.
    fn arg_fit(&self, param_t: &ValueType, optional: bool, arg_t: &ValueType) -> ArgFit {
        // Nil against a non-optional param is always a mismatch
        if !optional && matches!(arg_t, ValueType::Nil) {
            return ArgFit::Mismatch;
        }
        // Skip mismatch check for params with unresolved type variables
        if let Some(mismatch) = self.type_var_param_mismatch(param_t, arg_t) {
            return if mismatch { ArgFit::Mismatch } else { ArgFit::Exact };
        }
        // Optional params accept nil
        if optional && matches!(arg_t, ValueType::Nil) {
            return ArgFit::Exact;
        }
        let fits = |t: &ValueType| t.is_assignable_to(param_t) || self.is_table_subtype(t, param_t);
        if fits(arg_t) {
            ArgFit::Exact
        } else if arg_t.contains_nil() && fits(&arg_t.strip_nil()) {
            // The diagnostic leaves a possibly-nil argument to need-check-nil.
            if optional { ArgFit::Exact } else { ArgFit::Nilable }
        } else {
            ArgFit::Mismatch
        }
    }

    /// Index the calls receiving local table constructors as an argument
    /// (`table_call_args`), directly or through a field holding them
    /// (`Ir::element_write_tables`). An argument that may hold a table that is
    /// annotated, a `@class`, built with positional elements, or one of
    /// `field_maps` is skipped: its element type doesn't come from what calls
    /// store into it. A list another file builds (`Ir::reads_stored_list_field`)
    /// is a table argument too, whose elements this file's calls don't type.
    pub(super) fn collect_table_call_args(&mut self, field_maps: &HashSet<TableIndex>) {
        let mut table_call_args: HashMap<TableIndex, Vec<(ExprId, usize)>> = HashMap::default();
        let mut table_arg_calls: HashMap<ExprId, (ExprId, usize)> = HashMap::default();
        for (call, expr) in self.ir.local_exprs() {
            let Expr::FunctionCall { args, .. } = expr else { continue };
            for (pos, &arg) in args.iter().enumerate() {
                // Per-slot copies of a multi-return call share its argument exprs.
                if table_arg_calls.contains_key(&arg) { continue; }
                let tables = self.ir.element_write_tables(arg);
                if tables.is_empty() && self.ir.reads_stored_list_field(arg) {
                    table_arg_calls.insert(arg, (call, pos));
                    continue;
                }
                if tables.is_empty()
                    || !tables.iter().all(|idx| self.ir.element_type_from_writes(*idx) && !field_maps.contains(idx))
                {
                    for table in tables {
                        if !self.ir.table(table).array_fields.is_empty() {
                            self.added_elements.entry(table).or_default().calls.push((call, pos));
                        }
                    }
                    continue;
                }
                for table_idx in tables {
                    table_call_args.entry(table_idx).or_default().push((call, pos));
                }
                table_arg_calls.insert(arg, (call, pos));
            }
        }
        self.table_fill_calls = table_call_args.clone();
        self.table_call_args = table_call_args;
        self.table_arg_calls = table_arg_calls;
    }

    /// Values calls store as elements of local table `table_idx`: a call passing
    /// the table as the `@stores-into N` argument of its callee, a `T[]` parameter
    /// (`T` one of the callee's `@generic`s), stores each argument the same
    /// signature types as a bare `T` (`table.insert(list, value)`), like
    /// `list[#list + 1] = value` does.
    pub(super) fn call_element_writes(&mut self, table_idx: TableIndex) -> Vec<ExprId> {
        let Some(calls) = self.table_call_args.get(&table_idx).cloned() else { return Vec::new() };
        let mut seen: HashSet<ExprId> = HashSet::default();
        let mut values: Vec<ExprId> = Vec::new();
        let mut undecided_or_storing = Vec::with_capacity(calls.len());
        for (call, pos) in calls {
            let writes = self.call_element_writes_at(call, pos);
            // Drop a call settled as storing nothing, so reads don't revisit it.
            if !writes.is_empty() || !self.call_element_write_memo.contains_key(&(call, pos)) {
                undecided_or_storing.push((call, pos));
            }
            for value in writes {
                if seen.insert(value) {
                    values.push(value);
                }
            }
        }
        if undecided_or_storing.is_empty() {
            self.table_call_args.remove(&table_idx);
        } else {
            self.table_call_args.insert(table_idx, undecided_or_storing);
        }
        values
    }

    /// Whether `arg` is the table argument of a call that stores elements into it
    /// (`collect_table_call_args`).
    pub(super) fn call_stores_into(&mut self, arg: ExprId) -> bool {
        let Some(&(call, pos)) = self.table_arg_calls.get(&arg) else { return false };
        !self.call_element_writes_at(call, pos).is_empty()
    }

    /// `call_element_writes` for the table argument at `pos` of `call`, read off
    /// the signature the call resolves to: a matching `@overload`, else the primary.
    pub(super) fn call_element_writes_at(&mut self, call: ExprId, pos: usize) -> Vec<ExprId> {
        if let Some(values) = self.call_element_write_memo.get(&(call, pos)) {
            return values.clone();
        }
        let Expr::FunctionCall { func, args, is_method_call, .. } = self.expr(call).clone() else {
            return Vec::new();
        };
        let Some(ValueType::Function(Some(func_idx))) = self.resolve_expr(func).map(ValueType::into_strip_opaque) else {
            return Vec::new();
        };
        let f = self.func(func_idx);
        let Some(stores_into) = f.stores_into.filter(|_| !f.generics.is_empty()) else {
            self.call_element_write_memo.insert((call, pos), Vec::new());
            return Vec::new();
        };
        let overloads = self.func(func_idx).overloads.clone();
        let f = self.func(func_idx);
        let primary_has_self = f.args.first().is_some_and(|&sym| {
            matches!(&self.sym(sym).id, SymbolIdentifier::Name(n) if n == "self")
        });
        let primary_self_offset = super::call_self_offset(false, false, false, is_method_call, primary_has_self, !f.args.is_empty());
        let (overload, overload_self_offset, _) =
            self.select_matching_overload(&overloads, &args, 0, (func_idx, primary_self_offset));
        let (param_types, self_offset, has_self): (Vec<Option<ValueType>>, usize, bool) = match overload {
            Some(o) => (
                o.params.iter().map(|p| p.typ.clone()).collect(),
                overload_self_offset,
                o.params.first().is_some_and(|p| p.name == "self"),
            ),
            None => {
                let f = self.func(func_idx);
                ((0..f.args.len()).map(|i| self.ir.param_decl_type(f, i).cloned()).collect(), primary_self_offset, primary_has_self)
            }
        };
        // `@stores-into N` counts the parameters after `self`.
        let param = pos + self_offset;
        let element_var = (param + 1 == stores_into + usize::from(has_self))
            .then(|| param_types.get(param).cloned().flatten())
            .flatten()
            .and_then(|t| self.array_type_var(&t, func_idx));
        let values: Vec<ExprId> = match element_var {
            Some(var) => args.iter().enumerate()
                .filter(|&(i, _)| i != pos && matches!(
                    param_types.get(i + self_offset),
                    Some(Some(ValueType::TypeVariable(n))) if *n == var
                ))
                .map(|(_, &arg)| arg)
                .collect(),
            None => Vec::new(),
        };
        // The overload match depends on the argument types; keep it once they're known.
        if overloads.is_empty() || args.iter().all(|&arg| self.resolve_expr(arg).is_some()) {
            self.call_element_write_memo.insert((call, pos), values.clone());
        }
        values
    }

    /// The `@generic` of `func_idx` an array parameter type (`T[]`) holds.
    fn array_type_var(&self, param_type: &ValueType, func_idx: FunctionIndex) -> Option<String> {
        let ValueType::Table(Some(idx)) = param_type else { return None };
        let t = self.table(*idx);
        if crate::analysis::queries::table_is_map(t.key_type.as_ref(), t.is_explicit_map) {
            return None;
        }
        let Some(ValueType::TypeVariable(name)) = &t.value_type else { return None };
        self.func(func_idx).generics.iter().any(|(n, _)| n == name).then(|| name.clone())
    }

    /// The `V[]` that `list`, a `T[]` parameter type of `func_idx`, expects of `arg`, when
    /// `arg` is declared a `table<K, V>` no number is a key of.
    fn list_expected_of_map(&mut self, arg: ExprId, list: &ValueType, func_idx: FunctionIndex) -> Option<ValueType> {
        let var = self.array_type_var(list, func_idx)?;
        let ValueType::Table(Some(idx)) = self.resolve_expr(arg)?.into_strip_opaque().strip_nil() else { return None };
        let t = self.table(idx);
        if !t.value_type_annotated || t.class_name.is_some() {
            return None;
        }
        let (key, value) = (t.key_type.as_ref()?, t.value_type.clone()?);
        if key.contains_type_variable() || self.ir.key_kinds(key).meets(KeyKinds::LIST.and(KeyKinds::NUMBER)) {
            return None;
        }
        Some(self.substitute_generics_deep(list, &HashMap::from_iter([(var, value)])))
            .filter(|ty| !self.type_contains_type_variable_deep(ty))
    }

    /// Propagate a matched overload's `fun()` callback parameter types (and event
    /// params / vararg annotations) into inline function-literal arguments.
    fn propagate_overload_callback_params(
        &mut self,
        matching_overload: Option<&ResolvedOverload>,
        is_method_call: bool,
        func_expr_id: ExprId,
        args: &[ExprId],
        overload_self_offset: usize,
        generic_subs: &HashMap<String, ValueType>,
    ) {
        if let Some(overload) = matching_overload {
            let receiver_type: Option<ValueType> = if is_method_call {
                if let Expr::FieldAccess { table: receiver_expr, .. } = self.expr(func_expr_id).clone() {
                    self.resolve_expr(receiver_expr)
                } else { None }
            } else { None };
            for (i, arg_expr_id) in args.iter().enumerate() {
                let inline_func_idx = match self.ir.expr(*arg_expr_id) {
                    Expr::FunctionDef(idx) => *idx,
                    _ => continue,
                };
                if inline_func_idx.is_external() { continue; }
                let param_idx = i + overload_self_offset;
                let Some(param) = overload.params.get(param_idx) else { continue };
                // Apply generic substitution so TypeVariable("F") → Function(idx)
                let param_type = param.typ.as_ref().map(|t| {
                    if generic_subs.is_empty() { t.clone() }
                    else { self.substitute_generics_deep(t, generic_subs) }
                });
                let expected_fn_idx = match &param_type {
                    Some(ValueType::Function(Some(idx))) => *idx,
                    // Unwrap optional fun types: fun(...)? → Union([Fun(...), nil])
                    Some(ValueType::Union(members)) => {
                        match members.iter().find_map(|m| match m {
                            ValueType::Function(Some(idx)) => Some(*idx),
                            _ => None,
                        }) {
                            Some(idx) => idx,
                            None => continue,
                        }
                    }
                    _ => continue,
                };
                let inline_args = self.ir.functions[inline_func_idx.val()].args.clone();
                let is_self = |id: &SymbolIdentifier| matches!(id, SymbolIdentifier::Name(n) if n == "self");
                let declares_self = self.func(expected_fn_idx).args.first()
                    .is_some_and(|&s| is_self(&self.sym(s).id));
                for j in 0..self.func(expected_fn_idx).args.len() {
                    let Some(&inline_sym_idx) = inline_args.get(j) else { continue };
                    if !self.param_untyped(inline_func_idx, j) { continue; }
                    let vt = self.ir.param_decl_type(self.ir.func(expected_fn_idx), j).cloned();
                    if let Some(mut vt) = vt {
                        // Self-substitution: the first param gets the receiver's type when
                        // it's named `self`, or when the callback declares it `self` and the
                        // receiver refines that type (`fun(self: Frame)` on a Button
                        // handler written `function(button)`).
                        if j == 0
                            && let Some(ref recv_type) = receiver_type
                            && (is_self(&self.ir.symbols[inline_sym_idx.val()].id)
                                || (declares_self && self.receiver_refines(recv_type, &vt)))
                        {
                            vt = recv_type.clone();
                        }
                        self.ir.set_param_decl_type(inline_func_idx, j, vt);
                    }
                }
                // Propagate event_params from the expected function to the inline callback
                if let Some(ref ep) = self.func(expected_fn_idx).event_params.clone() {
                    self.ir.functions[inline_func_idx.val()].event_params = Some(ep.clone());
                    let payload_start = self.func(expected_fn_idx).args.len();
                    self.event_payload_starts.insert(inline_func_idx, payload_start);
                    // Two mechanisms preserve the event type name for hover display:
                    //  1. event_type_display — propagates through SymbolRef so
                    //     `local e = event` also shows the alias (resolve.rs).
                    //  2. param_annotations — makes the param declaration hover
                    //     use the annotation-text path (queries.rs).
                    let event_param_idx = ep.1;
                    if let Some(&inline_sym_idx) = inline_args.get(event_param_idx)
                        && !inline_sym_idx.is_external()
                    {
                        let ver = self.func(inline_func_idx).param_version(event_param_idx);
                        self.ir.event_type_display.insert((inline_sym_idx, ver), ep.0.clone());
                        let inline_func = &mut self.ir.functions[inline_func_idx.val()];
                        // Skip if the user already wrote a @param annotation (Simple("") is
                        // the empty placeholder used when no annotation exists).
                        let needs_annotation = inline_func.param_annotations
                            .get(event_param_idx)
                            .is_none_or(|a| matches!(a, crate::annotations::AnnotationType::Simple(s) if s.is_empty()));
                        if needs_annotation {
                            while inline_func.param_annotations.len() <= event_param_idx {
                                inline_func.param_annotations.push(crate::annotations::AnnotationType::Simple(String::new()));
                            }
                            inline_func.param_annotations[event_param_idx] =
                                crate::annotations::AnnotationType::Simple(ep.0.clone());
                        }
                    }
                }
                // Propagate vararg_annotation for inlay hints
                if self.ir.functions[inline_func_idx.val()].vararg_annotation.is_none()
                    && let Some(ann) = self.func(expected_fn_idx).vararg_annotation.clone()
                {
                    self.ir.functions[inline_func_idx.val()].vararg_annotation = Some(ann);
                }
                self.type_varargs_as_declared(inline_func_idx, expected_fn_idx);
            }
        }
    }

    /// Whether `recv` is nominally the declared callback `self` type or a subclass
    /// of it: every union member must be, and one intersection member suffices.
    /// Not `is_table_subtype`, whose leniencies (an open mixin matches any table)
    /// would replace an unrelated declared type with the receiver's.
    fn receiver_refines(&self, recv: &ValueType, declared: &ValueType) -> bool {
        match recv {
            ValueType::Union(members) => members.iter().all(|m| self.receiver_refines(m, declared)),
            ValueType::Intersection(members) => members.iter().any(|m| self.receiver_refines(m, declared)),
            ValueType::Table(Some(a)) => {
                matches!(declared, ValueType::Table(Some(b)) if self.ir.is_subclass_of(*a, *b))
            }
            _ => recv == declared,
        }
    }

    /// Merge a primary return type with the `@return` annotations from
    /// alternative union-member functions at the given `ret_index`.
    fn merge_union_alt_returns(
        &self, primary: ValueType, alt_indices: &[FunctionIndex], ret_index: usize,
    ) -> ValueType {
        let mut parts = vec![primary];
        for &alt_idx in alt_indices {
            let alt_anns = &self.func(alt_idx).return_annotations;
            let has_vararg = self.func(alt_idx).has_vararg_return;
            if let Some(vt) = alt_anns.get(ret_index).cloned()
                .or_else(|| if has_vararg { alt_anns.last().cloned() } else { None })
            {
                parts.push(vt);
            }
        }
        ValueType::make_union(parts)
    }

    // ── Metatable helpers ─────────────────────────────────────────────────────

    fn resolve_setmetatable(&mut self, args: &[ExprId]) -> Option<ValueType> {
        let tbl_expr = args.first()?;
        let tbl_type = self.resolve_expr(*tbl_expr);

        // Extract table indices from the first argument — handle single tables
        // and unions of tables (e.g. after an if/else that produces
        // `NPCData | {npcID: number}`).
        let tbl_indices: Vec<TableIndex> = match &tbl_type {
            Some(ValueType::Table(Some(idx))) => vec![*idx],
            // An intersection's are one object's: a created frame, and what files
            // define on its global (`deferred::with_instance_table`).
            Some(ValueType::Union(members) | ValueType::Intersection(members)) => {
                members.iter().filter_map(|m| match m {
                    ValueType::Table(Some(idx)) => Some(*idx),
                    _ => None,
                }).collect()
            }
            _ => return None,
        };
        if tbl_indices.is_empty() { return None; }

        // Filter to non-external (local) tables
        let local_indices: Vec<TableIndex> = tbl_indices.iter()
            .copied()
            .filter(|idx| !idx.is_external())
            .collect();

        if local_indices.is_empty() {
            return tbl_type;
        }

        // No metatable arg → return the table as-is
        let mt_expr = match args.get(1) {
            Some(e) => *e,
            None => return tbl_type,
        };

        let mt_type = self.resolve_expr(mt_expr);
        let mt_idx = match mt_type {
            Some(ValueType::Table(Some(idx))) => idx,
            _ => {
                // Metatable not resolved yet — return the table without changes;
                // fixpoint will retry and may resolve it later
                return tbl_type;
            }
        };

        // Resolve __index once and share across all loop iterations — the
        // metatable is the same for every table member in the union, so
        // re-resolving would be redundant.
        let index_resolved = self.resolve_metatable_index_expr(mt_idx);

        // Apply metatable inference to each local table member
        for &tbl_idx in &local_indices {
            self.apply_metatable_to_table(tbl_idx, mt_idx, &index_resolved);
        }

        // When __call was resolved, its self-parameter was typed as just the
        // first table that set it (apply_metatable_to_table guards on
        // `resolved_type.is_none()`). Widen to a union of all local tables so
        // the self type is accurate when the first argument is a union.
        if local_indices.len() > 1
            && let Some(func_idx) = self.ir.tables[local_indices[0].val()].call_func
            && let Some(&self_sym) = self.func(func_idx).args.first()
            && !self_sym.is_external()
        {
            let union_type = ValueType::make_union(
                local_indices.iter().map(|&ti| ValueType::Table(Some(ti))).collect()
            );
            self.ir.symbols[self_sym.val()].versions[0].resolved_type = Some(union_type);
        }

        tbl_type
    }

    /// Apply metatable inference to a single local table: set metatable,
    /// metatable_index, class_name, and call_func from the metatable's
    /// __index and __call fields.
    fn apply_metatable_to_table(
        &mut self,
        tbl_idx: TableIndex,
        mt_idx: TableIndex,
        index_resolved: &Option<ValueType>,
    ) {
        // Store the raw metatable (for getmetatable())
        self.ir.tables[tbl_idx.val()].metatable = Some(mt_idx);

        // Case 1: __index resolved to a table directly (table ref or function with @return)
        if let Some(index_idx) = index_resolved.as_ref().and_then(|vt| self.extract_table_from_type(vt)) {
            self.ir.tables[tbl_idx.val()].metatable_index = Some(index_idx);
            if self.ir.tables[tbl_idx.val()].class_name.is_none()
                && let Some(name) = self.table(index_idx).class_name.clone() {
                    self.ir.tables[tbl_idx.val()].class_name = Some(name);
                }
        }

        // Case 2: propagate class_name from the metatable itself.
        if self.ir.tables[tbl_idx.val()].class_name.is_none()
            && let Some(name) = self.table(mt_idx).class_name.clone() {
                self.ir.tables[tbl_idx.val()].class_name = Some(name);
            }

        // Case 3: when __index is a function without @return annotations,
        // scan its return expressions for bracket/field accesses on class-typed
        // tables.
        if self.ir.tables[tbl_idx.val()].class_name.is_none()
            && let Some(class_idx) = self.find_class_in_index_function(index_resolved) {
                let name = self.table(class_idx).class_name.clone();
                self.ir.tables[tbl_idx.val()].class_name = name;
                if self.ir.tables[tbl_idx.val()].metatable_index.is_none() {
                    self.ir.tables[tbl_idx.val()].metatable_index = Some(class_idx);
                }
            }

        self.adopt_declared_field_types(tbl_idx);

        // Resolve __call on the metatable and set call_func on the table
        if self.ir.tables[tbl_idx.val()].call_func.is_none()
            && let Some(func_idx) = self.resolve_metatable_call_func(mt_idx) {
                self.ir.tables[tbl_idx.val()].call_func = Some(func_idx);
                self.ir.tables[tbl_idx.val()].call_func_is_metamethod = true;
                if let Some(&self_sym) = self.func(func_idx).args.first()
                    && !self_sym.is_external()
                    && self.sym(self_sym).versions.first()
                        .is_some_and(|v| v.resolved_type.is_none())
                {
                    self.ir.symbols[self_sym.val()].versions[0].resolved_type =
                        Some(ValueType::Table(Some(tbl_idx)));
                }
            }
    }

    /// Type the fields a `setmetatable` instance or a call's object holds itself
    /// (`self.items = {}` on `local self = setmetatable({}, C)`, `function made.f() end`
    /// on `local made = Make()`) by the fields its class declares (an author's type, not
    /// one the workspace scan gave this very write), as a write through the class is:
    /// the instance reads its own field, which would otherwise shadow the declaration
    /// with its value's type.
    pub(super) fn adopt_declared_field_types(&mut self, tbl_idx: TableIndex) {
        let Some(index_idx) = self.ir.tables[tbl_idx.val()].metatable_index else { return };
        let declared: Vec<(String, FieldInfo)> = self.ir.tables[tbl_idx.val()].fields.iter()
            .filter(|(_, fi)| fi.annotation.is_none() && fi.annotation_type_raw.is_none())
            .filter_map(|(name, _)| {
                let decl = self.ir.get_field(index_idx, name)?;
                (decl.annotation.is_some() && decl.annotation_type_raw.is_some() && !decl.from_scan)
                    .then(|| (name.clone(), decl.clone()))
            })
            .collect();
        for (name, decl) in declared {
            let written = self.ir.tables[tbl_idx.val()].fields[&name].expr;
            if matches!(self.ir.expr(written), Expr::FunctionDef(_)) {
                self.ir.replaced_declarations.entry((tbl_idx, name)).or_insert(decl);
            } else if let Some(fi) = self.ir.tables[tbl_idx.val()].fields.get_mut(&name) {
                fi.annotation = decl.annotation;
                fi.annotation_text = decl.annotation_text;
                fi.annotation_type_raw = decl.annotation_type_raw;
                fi.lateinit |= decl.lateinit;
            }
        }
    }

    fn resolve_getmetatable(&mut self, args: &[ExprId]) -> Option<ValueType> {
        let tbl_expr = args.first()?;
        let tbl_type = self.resolve_expr(*tbl_expr)?;
        let tbl_idx = match tbl_type {
            ValueType::Table(Some(idx)) => idx,
            _ => return None,
        };
        match self.table(tbl_idx).metatable {
            Some(mt_idx) => Some(ValueType::Table(Some(mt_idx))),
            None => Some(ValueType::Table(None)),
        }
    }

    fn resolve_metatable_index_expr(&mut self, mt_idx: TableIndex) -> Option<ValueType> {
        let fi = self.ir.get_field(mt_idx, "__index")?;
        let expr = fi.expr;
        self.resolve_expr(expr)
    }

    fn resolve_metatable_call_func(&mut self, mt_idx: TableIndex) -> Option<FunctionIndex> {
        let fi = self.ir.get_field(mt_idx, "__call")?;
        let expr = fi.expr;
        let resolved = self.resolve_expr(expr)?;
        match resolved {
            ValueType::Function(Some(idx)) => Some(idx),
            ValueType::Union(ref types) | ValueType::Intersection(ref types) => {
                types.iter().find_map(|t| match t {
                    ValueType::Function(Some(idx)) => Some(*idx),
                    _ => None,
                })
            }
            _ => None,
        }
    }

    fn find_class_in_index_function(&mut self, index_resolved: &Option<ValueType>) -> Option<TableIndex> {
        let func_idx = match index_resolved {
            Some(ValueType::Function(Some(idx))) => *idx,
            _ => return None,
        };
        if !self.func(func_idx).return_annotations.is_empty() {
            return None;
        }
        let rets: Vec<SymbolIndex> = self.func(func_idx).rets.clone();
        for ret_sym_idx in rets {
            let type_source = self.ir.symbols.get(ret_sym_idx.val())
                .and_then(|s| s.versions.last())
                .and_then(|v| v.type_source);
            let expr_id = match type_source {
                Some(id) => id,
                None => continue,
            };
            let expr = match self.ir.exprs.get(expr_id.val()) {
                Some(e) => e.clone(),
                None => continue,
            };
            // Unwrap narrowing wrappers (StripNil/StripFalsy/Grouped/AssignNarrow)
            // that may have been applied by condition-based or assignment narrowing.
            let unwrapped = match &expr {
                Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::Grouped(inner) => {
                    self.ir.exprs.get(inner.val()).cloned()
                }
                Expr::AssignNarrow { inner, .. } => self.ir.exprs.get(inner.val()).cloned(),
                _ => None,
            };
            let check_expr = unwrapped.as_ref().unwrap_or(&expr);
            let base_expr = match check_expr {
                Expr::BracketIndex { table, .. } => Some(*table),
                Expr::FieldAccess { table, .. } => Some(*table),
                _ => None,
            };
            if let Some(base) = base_expr
                && let Some(base_type) = self.resolve_expr(base)
                    && let ValueType::Table(Some(idx)) = base_type
                        && self.table(idx).class_name.is_some() {
                            return Some(idx);
                        }
        }
        None
    }

    /// When a function has no return symbol at the requested slot but has pure
    /// tail-call returns at slot 0, resolve through to the callee's return at
    /// the same slot. Handles `function f() return g() end` where g returns
    /// multiple values.
    ///
    /// Mutual recursion (A tail-calls B, B tail-calls A) is safe because
    /// `resolve_expr` tracks in-progress resolutions — re-entering an
    /// expression already on the resolution stack returns `None`, breaking
    /// the cycle.
    fn tail_call_passthrough_return(
        &mut self,
        func_idx: FunctionIndex,
        ret_index: usize,
    ) -> Option<ValueType> {
        use std::collections::BTreeMap;

        // Only handle local functions (external functions have annotations)
        if func_idx.is_external() { return None; }

        let rets = self.func(func_idx).rets.clone();
        if rets.is_empty() { return None; }

        // Group rets by DefNode to identify return statements.
        let mut groups: BTreeMap<(u32, u32), Vec<(usize, SymbolIndex)>> = BTreeMap::new();
        for &sym_idx in &rets {
            if sym_idx.is_external() { continue; }
            let sym = self.sym(sym_idx);
            let SymbolIdentifier::FunctionRet(_, slot) = sym.id else { continue };
            let Some(ver) = sym.versions.first() else { continue };
            let key = (ver.def_node.start, ver.def_node.end);
            groups.entry(key).or_default().push((slot, sym_idx));
        }

        // Only proceed if the max arity across all groups is exactly 1
        // (single-slot returns). If any group already has arity >= 2, the
        // expand_tail_call_returns pass should have handled it.
        let max_arity = groups.values().map(|g| g.len()).max().unwrap_or(0);
        if max_arity > 1 { return None; }

        // For each group that is a pure tail call at slot 0, resolve the callee
        // and look up its return at the requested slot.
        let mut acc: Option<ValueType> = None;
        for group in groups.values() {
            if group.len() != 1 { continue; }
            let &(slot, sym_idx) = &group[0];
            if slot != 0 { continue; }

            let sym = self.sym(sym_idx);
            let Some(ver) = sym.versions.first() else { continue };
            let Some(type_source) = ver.type_source else { continue };

            // Check if this is a function call expression
            let expr = self.ir.expr(type_source).clone();
            let callee_func_expr = match &expr {
                Expr::FunctionCall { func, ret_index: 0, .. } => *func,
                _ => continue,
            };

            // Resolve the callee's function type to get its function index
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

            // Look up the callee's return at the requested slot
            let callee_rets = self.func(callee_func_idx).rets.clone();
            let callee_ret_type = if !self.func(callee_func_idx).return_annotations.is_empty() {
                // Callee has annotations — use them directly
                self.func(callee_func_idx).return_annotations.get(ret_index).cloned()
            } else {
                super::queries::return_type_at_slot(&self.ir, &callee_rets, ret_index)
            };

            if let Some(vt) = callee_ret_type {
                acc = Some(match acc.take() {
                    Some(prev) => self.ir.dedupe_union_tables(
                        ValueType::make_union(vec![prev, vt])
                    ),
                    None => vt,
                });
            }
        }
        acc
    }

    fn extract_table_from_type(&self, vt: &ValueType) -> Option<TableIndex> {
        match vt.strip_opaque() {
            ValueType::Table(Some(idx)) => Some(*idx),
            ValueType::Union(types) => {
                types.iter().find_map(|t| match t {
                    ValueType::Table(Some(idx)) => Some(*idx),
                    _ => None,
                })
            }
            ValueType::Function(Some(func_idx)) => {
                let ret = self.func(*func_idx).return_annotations.first()?;
                match ret {
                    ValueType::Table(Some(idx)) => Some(*idx),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn resolve_constructor_func(&self, table_idx: TableIndex) -> Option<FunctionIndex> {
        self.ir.resolve_constructor_func(table_idx)
    }

    // ── Builder pattern helpers ───────────────────────────────────────────────

    fn ir_mut_table(&mut self, idx: TableIndex) -> &mut TableInfo {
        &mut self.ir.tables[idx.val()]
    }

    const MAX_IR_TABLES: usize = 50_000;

    fn clone_table_with_built_field(&mut self, source_idx: TableIndex, field_name: &str, field_type: ValueType, lateinit: bool) -> TableIndex {
        if self.ir.tables.len() >= Self::MAX_IR_TABLES {
            if self.safety_limit_hit.is_none() {
                self.safety_limit_hit = Some(format!(
                    "builder chain exceeded table limit ({})", Self::MAX_IR_TABLES
                ));
            }
            return source_idx;
        }
        let source = self.table(source_idx);
        let schema_fields = source.fields.clone();
        let class_name = source.class_name.clone();
        let class_type_params = source.class_type_params.clone();
        let parent_classes = source.parent_classes.clone();
        let accessors = source.accessors.clone();
        let call_func = source.call_func;
        let call_func_is_metamethod = source.call_func_is_metamethod;
        let existing_built = source.built_table;
        let metatable_index = source.metatable_index;

        let mut built_fields = if let Some(bt_idx) = existing_built {
            self.table(bt_idx).fields.clone()
        } else {
            HashMap::default()
        };
        let (built_class_name, built_parent_classes) = if let Some(bt_idx) = existing_built {
            (self.table(bt_idx).class_name.clone(), self.table(bt_idx).parent_classes.clone())
        } else {
            (class_name.clone(), Vec::new())
        };

        // A `@class` overlay's `@field` wins over the builder's type, but not the copy it
        // has of a field the workspace scan only registered for this chain.
        let has_overlay = built_fields.get(field_name).is_some_and(|f| f.annotation_type_raw.is_some()
            && !(f.expr.is_external() && built_class_name.as_ref()
                .is_some_and(|class| class_field_scan_typed(f, &self.ir.ext, class, field_name))));
        if !has_overlay {
            let dummy_expr = self.ir.push_expr(Expr::Literal(field_type.clone()));
            built_fields.insert(field_name.to_string(), crate::types::FieldInfo {
                expr: dummy_expr,
                extra_exprs: Vec::new(),
                visibility: crate::annotations::default_visibility_for_name(field_name, self.implicit_protected_prefix),
                annotation: Some(field_type),
                annotation_text: None,
                annotation_type_raw: None,
                lateinit,
                def_range: None,
                flavor_guard: 0,
                description: None,
                from_scan: false,
            });
        }

        let old_has_source_fields = built_class_name.as_ref()
            .and_then(|name| self.ir.classes.get(name))
            .map(|&idx| self.table(idx).has_source_fields)
            .unwrap_or(false);

        // Only update ir.classes when the built table has a distinct name from the
        // schema (i.e. it was assigned by @built-name). When the built table inherits
        // the schema's own class_name, overwriting ir.classes would corrupt the original
        // class definition and cause false undefined-field diagnostics on chain methods.
        let update_classes = built_class_name.as_ref() != class_name.as_ref();

        let new_built_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(TableInfo {
            fields: built_fields, class_name: built_class_name.clone(),
            parent_classes: built_parent_classes,
            has_source_fields: old_has_source_fields,
            ..Default::default()
        });

        if let Some(from) = existing_built {
            self.built_from.insert(new_built_idx, vec![from]);
        }

        if update_classes
            && let Some(ref name) = built_class_name
            && self.ir.classes.contains_key(name) {
                self.ir.classes.insert(name.clone(), new_built_idx);
            }

        let new_schema_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(TableInfo {
            fields: schema_fields, class_name, class_type_params,
            parent_classes, accessors, call_func, call_func_is_metamethod,
            built_table: Some(new_built_idx), metatable_index, ..Default::default()
        });

        new_schema_idx
    }

    fn clone_table_with_built_name(&mut self, source_idx: TableIndex, class_name: &str, extends: bool) -> TableIndex {
        if self.ir.tables.len() >= Self::MAX_IR_TABLES {
            if self.safety_limit_hit.is_none() {
                self.safety_limit_hit = Some(format!(
                    "builder chain exceeded table limit ({})", Self::MAX_IR_TABLES
                ));
            }
            return source_idx;
        }
        let source = self.table(source_idx);
        let schema_fields = source.fields.clone();
        let schema_class_name = source.class_name.clone();
        let class_type_params = source.class_type_params.clone();
        let parent_classes = source.parent_classes.clone();
        let accessors = source.accessors.clone();
        let call_func = source.call_func;
        let call_func_is_metamethod = source.call_func_is_metamethod;
        let existing_built = source.built_table;
        let metatable_index = source.metatable_index;

        let (mut built_fields, built_parents) = if extends {
            let mut parents = Vec::new();
            if let Some(bt_idx) = existing_built {
                parents.push(bt_idx);
                let mut frontier = self.table(bt_idx).parent_classes.clone();
                let mut visited = crate::collections::HashSet::default();
                while let Some(p) = frontier.pop() {
                    if visited.insert(p) {
                        parents.push(p);
                        frontier.extend_from_slice(&self.table(p).parent_classes);
                    }
                }
            }
            (HashMap::default(), parents)
        } else {
            let fields = if let Some(bt_idx) = existing_built {
                self.table(bt_idx).fields.clone()
            } else {
                HashMap::default()
            };
            (fields, Vec::new())
        };

        let mut final_parents = built_parents;
        if final_parents.is_empty()
            && let Some(&old_idx) = self.ir.classes.get(class_name) {
                let old_parents = &self.table(old_idx).parent_classes;
                if !old_parents.is_empty() {
                    final_parents = old_parents.clone();
                }
            }

        let mut overlay_correlated = Vec::new();
        let mut overlay_has_source_fields = false;
        if let Some(&overlay_idx) = self.ir.classes.get(class_name)
            && !overlay_idx.is_external() {
                let overlay_fields: Vec<(String, FieldInfo)> = self.ir.tables[overlay_idx.val()].fields.iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                for (fname, fi) in overlay_fields {
                    built_fields.insert(fname, fi);
                }
                overlay_correlated = self.ir.tables[overlay_idx.val()].correlated_groups.clone();
                overlay_has_source_fields = self.ir.tables[overlay_idx.val()].has_source_fields;
            } else if let Some(&overlay_idx) = self.ir.ext.classes.get(class_name)
                && let Some(declared) = self.ir.ext.declared_class_fields.get(class_name) {
                    // A `@class` overlay another file declares: the author's `@field`s. The
                    // class holds what the scan found of the chain too.
                    let overlay = self.ir.ext.table(overlay_idx);
                    built_fields.extend(overlay.fields.iter().filter(|(field, _)| declared.contains(*field)).map(|(field, fi)| (field.clone(), fi.clone())));
                    overlay_correlated = overlay.correlated_groups.clone();
                }

        let new_built_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(TableInfo {
            fields: built_fields, class_name: Some(class_name.to_string()),
            parent_classes: final_parents, correlated_groups: overlay_correlated,
            has_source_fields: overlay_has_source_fields,
            ..Default::default()
        });

        self.ir.classes.insert(class_name.to_string(), new_built_idx);

        let new_schema_idx = TableIndex(self.ir.tables.len());
        self.ir.tables.push(TableInfo {
            fields: schema_fields, class_name: schema_class_name,
            class_type_params, parent_classes, accessors, call_func, call_func_is_metamethod,
            built_table: Some(new_built_idx), metatable_index, ..Default::default()
        });

        new_schema_idx
    }

    /// Resolve an annotation type, substituting class-level type params when available.
    /// Used by inline callback param/return propagation (Stage 1 of resolve_function_call).
    /// Uses the `_mut_gen` resolver so structural types (`T[]`, `table<K,V>`, `fun(x: T)`)
    /// materialize a `TableInfo`/`Function` whose nested `TypeVariable`s are then
    /// substituted by `substitute_generics_deep`. Top-level type params (`T`, `T|nil`)
    /// work too.
    fn resolve_annotation_with_class_generics(
        &mut self,
        ann: &crate::annotations::AnnotationType,
        class_gen_context: &[(String, Option<String>)],
        class_type_param_subs: &HashMap<String, ValueType>,
    ) -> Option<ValueType> {
        let vt = self.resolve_nested_annotation(ann, class_gen_context)?;
        if class_gen_context.is_empty() {
            Some(vt)
        } else {
            Some(self.substitute_generics_deep(&vt, class_type_param_subs))
        }
    }

    // ── Generic type arg helpers ──────────────────────────────────────────────

    /// The type-param bindings of a receiver of class `recv_tidx` instantiated
    /// with `type_args` (`---@type Box<boolean>`), for its class and for each
    /// ancestor `parent_type_bindings` reaches, each in that class's own param
    /// names: `Child<T> : Parent<string>` binds the child's `T` to its arg and the
    /// parent's `T` to `string`, `Child<TCur> : Parent<TCur>` the parent's `T` to
    /// TCur's binding. The receiver's class comes first, then the ancestors in the
    /// order the walk reaches them; `visited` guards against cyclic inheritance.
    pub(super) fn class_param_bindings(
        &mut self,
        recv_tidx: TableIndex,
        type_args: &[ValueType],
    ) -> Vec<(TableIndex, HashMap<String, ValueType>)> {
        let own: HashMap<String, ValueType> = self.table(recv_tidx).class_type_params.iter().cloned()
            .zip(type_args.iter().cloned())
            .collect();
        let mut out = vec![(recv_tidx, own.clone())];
        let mut work = vec![(recv_tidx, own)];
        let mut visited: HashSet<TableIndex> = HashSet::default();
        while let Some((tidx, cur_subs)) = work.pop() {
            if !visited.insert(tidx) { continue; }
            // Cloned: `substitute_generics_deep` borrows `self` mutably.
            for (parent_idx, bindings) in self.table(tidx).parent_type_bindings.clone() {
                let parent_params = self.table(parent_idx).class_type_params.clone();
                let parent_subs: HashMap<String, ValueType> = parent_params.into_iter().zip(&bindings)
                    .map(|(name, b)| (name, self.substitute_generics_deep(b, &cur_subs)))
                    .collect();
                out.push((parent_idx, parent_subs.clone()));
                work.push((parent_idx, parent_subs));
            }
        }
        out
    }

    /// The bindings of the type params a read of `field` through `receiver`, of
    /// class `recv_tidx`, sees: the params of the class declaring the field
    /// (`---@class Box<T>` with `---@field value T`), bound from the receiver's
    /// type args (`---@type Box<boolean>`) or an ancestor binding (`---@class
    /// BoolBox : Box<boolean>`). Empty when nothing binds them.
    pub(super) fn field_class_param_subs(
        &mut self,
        receiver: ExprId,
        recv_tidx: TableIndex,
        field: &str,
    ) -> HashMap<String, ValueType> {
        let class = self.table(recv_tidx);
        if class.class_type_params.is_empty() && class.parent_type_bindings.is_empty() {
            return HashMap::default();
        }
        let type_args = self.get_expr_type_args(receiver);
        // A class holds copies of its ancestors' fields (`prescan`'s inheritance
        // pass), so the declaring class is the furthest one holding the same field
        // the nearest one does; a redeclaring class has its own. Only a field an
        // annotation declares binds here: a method (`function Box:Get()`) binds
        // the params at its calls (`resolve_receiver_type_param_subs`).
        let mut decl: Option<(ExprId, HashMap<String, ValueType>)> = None;
        for (t, subs) in self.class_param_bindings(recv_tidx, &type_args) {
            let Some(fi) = self.table(t).fields.get(field) else { continue };
            if fi.annotation_type_raw.is_none() {
                return HashMap::default();
            }
            let expr = fi.expr;
            if decl.as_ref().is_none_or(|(e, _)| *e == expr) {
                decl = Some((expr, subs));
            }
        }
        decl.map(|(_, subs)| subs).unwrap_or_default()
    }

    /// What an argument binds the generics `names` to where its parameter's
    /// `annotation` takes a generic class naming them: `Table<U>` given a value of
    /// `Table<Row>`, or of a class inheriting one, binds `U` to `Row`. A generic the
    /// argument says nothing about is left out.
    fn class_argument_bindings(
        &mut self,
        annotation: &crate::annotations::AnnotationType,
        names: &[String],
        arg: ExprId,
    ) -> Vec<(String, ValueType)> {
        use crate::annotations::AnnotationType;
        match annotation {
            AnnotationType::Parameterized(base, args) => {
                if let Some(substituted) = self.expand_parameterized_alias(base, args) {
                    if !self.instantiations.enter(base, args) {
                        return Vec::new();
                    }
                    let bindings = ensure_sufficient_stack(|| self.class_argument_bindings(&substituted, names, arg));
                    self.instantiations.exit();
                    return bindings;
                }
                if !annotation_type_references_type_params(annotation, names) {
                    return Vec::new();
                }
                let mut bindings = Vec::new();
                // `table<K, Table<U>>`; one of bare generics binds structurally.
                if base == "table" && !args.iter().all(|arg| matches!(arg, AnnotationType::Simple(_))) {
                    if let Some(ty) = self.resolve_expr(arg) {
                        self.bind_type_argument(annotation, ty.strip_nil(), names, &mut bindings);
                    }
                    return bindings;
                }
                if let Some(type_args) = self.type_args_as_class(arg, base) {
                    for (annotation, ty) in args.iter().zip(type_args) {
                        if let Some(ty) = ty {
                            self.bind_type_argument(annotation, ty, names, &mut bindings);
                        }
                    }
                }
                bindings
            }
            AnnotationType::NonNil(inner) => ensure_sufficient_stack(|| self.class_argument_bindings(inner, names, arg)),
            AnnotationType::Union(members) | AnnotationType::Intersection(members) => {
                members.iter().flat_map(|member| ensure_sufficient_stack(|| self.class_argument_bindings(member, names, arg))).collect()
            }
            // A list of the class (`Table<U>[]`); one of `U` itself binds structurally.
            AnnotationType::Array(element) if !matches!(**element, AnnotationType::Simple(_))
                && annotation_type_references_type_params(element, names) =>
            {
                let mut bindings = Vec::new();
                if let Some(ty) = self.infer_array_element_type(arg) {
                    self.bind_type_argument(element, ty, names, &mut bindings);
                }
                bindings
            }
            _ => Vec::new(),
        }
    }

    /// Bind the generics `annotation`, part of a parameter's type, names from `ty`, the
    /// argument's in its place: `U`, `U?`, `U[]`, `table<K, V>` or `Table<U>`.
    fn bind_type_argument(
        &mut self,
        annotation: &crate::annotations::AnnotationType,
        ty: ValueType,
        names: &[String],
        bindings: &mut Vec<(String, ValueType)>,
    ) {
        use crate::annotations::AnnotationType;
        match annotation {
            AnnotationType::Simple(name) => {
                if names.contains(name) && !bindings.iter().any(|(bound, _)| bound == name) {
                    bindings.push((name.clone(), ty));
                }
            }
            AnnotationType::NonNil(inner) => ensure_sufficient_stack(|| self.bind_type_argument(inner, ty, names, bindings)),
            AnnotationType::Union(members) => {
                let is_nil = |member: &AnnotationType| matches!(member, AnnotationType::Simple(name) if name == "nil");
                let mut others = members.iter().filter(|member| !is_nil(member));
                let stripped = ty.strip_nil();
                if let (Some(member), None) = (others.next(), others.next())
                    && !matches!(&stripped, ValueType::Nil)
                    && !matches!(&stripped, ValueType::Union(types) if types.is_empty())
                {
                    ensure_sufficient_stack(|| self.bind_type_argument(member, stripped, names, bindings));
                }
            }
            AnnotationType::Array(element) => {
                if let ValueType::Table(Some(idx)) = ty
                    && let Some(ty) = self.ir.element_under(idx, KeyKinds::LIST)
                {
                    ensure_sufficient_stack(|| self.bind_type_argument(element, ty, names, bindings));
                }
            }
            AnnotationType::Parameterized(base, args) if base == "table" && args.len() == 2 => {
                if let ValueType::Table(Some(idx)) = ty {
                    let (key, value) = self.iterated_types(idx);
                    for (annotation, ty) in args.iter().zip([key, value]) {
                        if let Some(ty) = ty {
                            ensure_sufficient_stack(|| self.bind_type_argument(annotation, ty, names, bindings));
                        }
                    }
                }
            }
            AnnotationType::Parameterized(base, args) => {
                let (ty, type_args) = self.ir.split_instance(ty);
                for (annotation, ty) in args.iter().zip(self.args_as_class(ty, type_args, base).unwrap_or_default()) {
                    if let Some(ty) = ty {
                        ensure_sufficient_stack(|| self.bind_type_argument(annotation, ty, names, bindings));
                    }
                }
            }
            _ => {}
        }
    }

    /// The type args the value of `expr` has as a `class`, by position, `None` for one
    /// nothing gives: its own, or those the class it is of inherits `class` with
    /// (`---@class PriceTable : Table<PriceRow>`). `None` for a value of another class,
    /// or of one of several (`Table<A> | Table<B>`), whose args aren't known.
    pub(super) fn type_args_as_class(&mut self, expr: ExprId, class: &str) -> Option<Vec<Option<ValueType>>> {
        let ty = self.resolve_expr(expr)?;
        let type_args = self.get_expr_type_args(expr);
        self.args_as_class(ty, type_args, class)
    }

    /// [`Self::type_args_as_class`] for a value of type `ty` with `type_args`.
    fn args_as_class(&mut self, ty: ValueType, type_args: Vec<ValueType>, class: &str) -> Option<Vec<Option<ValueType>>> {
        let (tables, type_args) = match ty.strip_nil() {
            ValueType::Table(Some(idx)) => (vec![idx], type_args),
            // A member's own args aren't kept, only those it inherits with.
            ValueType::Intersection(members) => (members.iter().filter_map(|member| match member {
                ValueType::Table(Some(idx)) => Some(*idx),
                _ => None,
            }).collect(), Vec::new()),
            _ => return None,
        };
        let mut visited: HashSet<TableIndex> = HashSet::default();
        let mut work: std::collections::VecDeque<(TableIndex, Vec<ValueType>)> =
            tables.into_iter().map(|idx| (idx, type_args.clone())).collect();
        while let Some((idx, args)) = work.pop_front() {
            if !visited.insert(idx) { continue; }
            for (table, bindings) in self.class_param_bindings(idx, &args) {
                visited.insert(table);
                let info = self.table(table);
                if info.class_name.as_deref() == Some(class) {
                    return Some(info.class_type_params.iter()
                        .map(|param| bindings.get(param).cloned())
                        .collect());
                }
                // A parent named without args may inherit `class` with some. That of a
                // map class's instantiation (`instantiate_map_class`) is the class.
                for &parent in &info.parent_classes {
                    let instance = self.table(parent).class_name == info.class_name;
                    let args = if instance && table == idx { args.clone() } else { Vec::new() };
                    work.push_back((parent, args));
                }
            }
        }
        None
    }

    fn bind_receiver_type_args(
        &mut self,
        func_idx: FunctionIndex,
        func_expr: ExprId,
    ) -> crate::collections::HashMap<String, ValueType> {
        use crate::collections::HashMap;
        let param_anns = self.ir.func(func_idx).param_annotations.clone();
        let Some(crate::annotations::AnnotationType::Parameterized(_, type_arg_anns)) =
            param_anns.first()
        else {
            return HashMap::default();
        };
        let generic_names: Vec<String> = self.ir.func(func_idx)
            .generic_constraints_raw.iter()
            .map(|(n, _)| n.clone()).collect();
        let Expr::FieldAccess { table: receiver_expr, .. } = self.expr(func_expr).clone() else {
            return HashMap::default();
        };
        let receiver_type_args = self.get_expr_type_args(receiver_expr);
        if receiver_type_args.len() != type_arg_anns.len() {
            return HashMap::default();
        }
        let mut subs = HashMap::default();
        for (pos, type_arg_ann) in type_arg_anns.iter().enumerate() {
            // A type argument naming the parameter itself is one the call creating
            // the receiver left unbound (`CreateFramePool` with a template it can't
            // name keeps `FramePool<T, Tp>`'s `Tp`), not a calling function's generic.
            if let crate::annotations::AnnotationType::Simple(name) = type_arg_ann
                && generic_names.contains(name)
                    && let Some(concrete) = receiver_type_args.get(pos)
                    && !matches!(concrete, ValueType::TypeVariable(n) if n == name) {
                        subs.insert(name.clone(), concrete.clone());
                    }
        }
        subs
    }

    /// The generic classes a parameter of `func_idx` declares (`declared_class_args`), for
    /// a call through a receiver binding `class_subs`. An arg naming a generic the call
    /// binds from its arguments is `any`: what one argument binds says little about
    /// what another may be.
    fn param_class_args(
        &mut self,
        ann: &crate::annotations::AnnotationType,
        func_idx: FunctionIndex,
        class_subs: &HashMap<String, ValueType>,
    ) -> DeclaredClassArgs {
        let generics = self.func(func_idx).generic_constraints_raw.clone();
        let mut declared = self.declared_class_args(ann, &generics);
        for arg in declared.classes.iter_mut().flat_map(|(_, args)| args) {
            if !class_subs.is_empty() {
                *arg = self.substitute_generics_deep(arg, class_subs);
            }
            if self.ir.names_type_variable(arg, &|_| true) {
                *arg = ValueType::Any;
            }
        }
        declared
    }

    /// The generic classes an annotation declares with type args (directly, as a union
    /// member, or as either's `Class<...>!`), each with its args resolved, and the other
    /// members of the union. What a value's own type args are checked against.
    pub(super) fn declared_class_args(
        &mut self,
        ann: &crate::annotations::AnnotationType,
        generics: &[(String, Option<String>)],
    ) -> DeclaredClassArgs {
        use crate::annotations::AnnotationType;
        fn non_nil(ann: &AnnotationType) -> &AnnotationType {
            match ann {
                AnnotationType::NonNil(inner) => inner,
                other => other,
            }
        }
        let members: Vec<&AnnotationType> = match non_nil(ann) {
            AnnotationType::Union(m) => m.iter().map(non_nil).collect(),
            other => vec![other],
        };
        let mut declared = DeclaredClassArgs::default();
        let mut others = Vec::new();
        for member in members {
            if let AnnotationType::Parameterized(name, args) = member
                && let Some(&table_idx) = self.ir.classes.get(name).or_else(|| self.ir.ext.classes.get(name))
            {
                let args = args.iter()
                    .map(|a| self.resolve_annotation_type_mut_gen(a, generics).unwrap_or(ValueType::Any))
                    .collect();
                declared.classes.push((table_idx, args));
            } else {
                others.push(member);
            }
        }
        if !declared.classes.is_empty() {
            declared.others = others.into_iter()
                .map(|a| self.resolve_annotation_type_mut_gen(a, generics).unwrap_or(ValueType::Any))
                .collect();
        }
        declared
    }

    pub(super) fn get_expr_type_args(&mut self, expr_id: ExprId) -> Vec<ValueType> {
        if let Some(args) = self.call_type_args.get(&expr_id) {
            return args.clone();
        }
        let expr = self.expr(expr_id).clone();
        match expr {
            Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::Grouped(inner) => {
                ensure_sufficient_stack(|| self.get_expr_type_args(inner))
            }
            Expr::AssignNarrow { inner, .. } => ensure_sufficient_stack(|| self.get_expr_type_args(inner)),
            Expr::SymbolRef(sym_idx, ver) => {
                if let Some(args) = self.ir.version_type_args(sym_idx, ver, &self.call_type_args) {
                    return args.clone();
                }
                self.copied_version_type_args(sym_idx, ver)
            }
            Expr::FieldAccess { table, field, .. } => {
                if let Some(ValueType::Table(Some(table_idx))) = self.resolve_expr(table) {
                    if let Some(cached) = self.field_type_args_cache.get(&(table_idx, field.clone())) {
                        return cached.clone();
                    }
                    let raw_ann = self.get_field(table_idx, &field).map(|fi| fi.annotation_type_raw.clone());
                    if let Some(raw_ann) = raw_ann {
                        if let Some(type_arg_anns) = raw_ann.as_ref().and_then(|r| self.ir.class_type_arg_anns(r, self.annotation_names_ext_first)) {
                            // The params of the receiver's class and its ancestors, one
                            // of which declares the field.
                            let class = self.table(table_idx);
                            let class_params: Vec<(String, Option<String>)> = std::iter::once(table_idx)
                                .chain(class.parent_classes.iter().copied())
                                .flat_map(|t| self.table(t).class_type_params.iter().map(|p| (p.clone(), None)))
                                .collect();
                            let resolved: Vec<ValueType> = type_arg_anns.iter()
                                .filter_map(|ta| self.resolve_nested_annotation(ta, &class_params))
                                .collect();
                            // Args naming the declaring class's own params (`---@field
                            // inner Inner<T>` on `Outer<T>`) are bound by this receiver
                            // (`Outer<number>`), so they aren't the field's to cache.
                            if resolved.iter().any(|arg| self.ir.names_type_variable(arg, &|_| true)) {
                                let subs = self.field_class_param_subs(table, table_idx, &field);
                                if subs.is_empty() {
                                    if !self.copied_args_pending {
                                        self.ir.bound_field_type_args.remove(&expr_id);
                                    }
                                    return resolved;
                                }
                                let bound: Vec<ValueType> = resolved.iter().map(|a| self.substitute_generics_deep(a, &subs)).collect();
                                self.ir.bound_field_type_args.insert(expr_id, bound.clone());
                                return bound;
                            }
                            self.field_type_args_cache.insert((table_idx, field), resolved.clone());
                            return resolved;
                        }
                        // NOTE: do NOT cache these into field_type_args_cache — the
                        // underlying call_type_args refine during the fixpoint (e.g. a
                        // generic bound from a builder-built argument resolves from the
                        // base class to the precise built subtype only late), so caching
                        // an early value poisons every later read. Re-read each time.
                        if let Some(args) = self.get_field(table_idx, &field)
                            .and_then(|fi| self.ir.written_type_args(fi, &self.call_type_args))
                        {
                            return args.clone();
                        }
                    }
                    // A field other files write, as their analyses give its type.
                    if let Some(args) = self.ir.harvested_field_type_args(table_idx, &field) {
                        self.field_type_args_cache.insert((table_idx, field), args.clone());
                        return args;
                    }
                    // Deferred constructor self-field: the coarse cross-file scan
                    // typed this field `any` (its RHS is an unresolvable chained/
                    // generic call), so its generic type args were lost. Harvest them
                    // from the defining file's real analysis and cache the result.
                    if table_idx.is_external()
                        && let Some(class_name) = self.table(table_idx).class_name.clone()
                    {
                        let ext = std::sync::Arc::clone(&self.ir.ext);
                        if let Some(args) = crate::analysis::deferred::resolve_deferred_field_type_args(
                            &ext, &class_name, &field,
                        ) {
                            if let Some(dfta) = ext.deferred_field_type_args.get(&(class_name.clone(), field.clone())) {
                                self.ir.deferred_dep_files.insert(dfta.path.clone());
                            }
                            self.field_type_args_cache.insert((table_idx, field), args.clone());
                            return args;
                        }
                    }
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// The type args a local's value copied from others has: the ones they agree on
    /// (`Ir::copied_type_arg_sources`).
    fn copied_version_type_args(&mut self, sym_idx: SymbolIndex, ver: usize) -> Vec<ValueType> {
        let Some(sources) = self.ir.copied_type_arg_sources(sym_idx, ver, &self.call_type_args) else {
            return Vec::new();
        };
        let outermost = self.copied_read_args.is_empty();
        let outer_pending = self.copied_args_pending;
        let mut only_pending = !sources.is_empty();
        let args = super::agreed_type_args(sources.into_iter().map(|source| match source {
            super::TypeArgSource::Declared(args) => Some(args),
            super::TypeArgSource::Read(read) => {
                if let Some(known) = self.copied_read_args.get(&read) {
                    return known.clone();
                }
                self.copied_read_args.insert(read, None);
                self.copied_args_pending = false;
                let args = ensure_sufficient_stack(|| self.get_expr_type_args(read));
                if self.copied_args_pending && !args.iter().any(|a| !a.contains_type_variable()) {
                    return None;
                }
                self.copied_read_args.insert(read, Some(args.clone()));
                Some(args)
            }
        }).inspect(|args| only_pending &= args.is_none()));
        self.copied_args_pending = !outermost && (outer_pending || only_pending);
        if outermost {
            self.copied_read_args.clear();
        }
        args
    }

    // ── Generic substitution ─────────────────────────────────────────────────

    pub(super) fn substitute_generics_deep(&mut self, vt: &ValueType, subs: &HashMap<String, ValueType>) -> ValueType {
        self.substitute_generics_within(vt, subs, ReturnContext::default(), &mut Vec::new())
    }

    /// [`Self::substitute_generics_deep`] in what a call returns, which `context` says
    /// more of.
    pub(super) fn substitute_call_generics(&mut self, vt: &ValueType, subs: &HashMap<String, ValueType>, context: ReturnContext) -> ValueType {
        self.substitute_generics_within(vt, subs, context, &mut Vec::new())
    }

    /// [`Self::substitute_call_generics`], where the call may bind nothing: `vt` is then
    /// its own type, but for a `T[K]` of a generic left unbound.
    pub(super) fn bind_return_type(&mut self, vt: &ValueType, subs: &HashMap<String, ValueType>, context: ReturnContext) -> ValueType {
        if subs.is_empty() && !self.ir.names_type_variable(vt, &|name| context.names_unbound_access(name)) {
            return vt.clone();
        }
        self.substitute_call_generics(vt, subs, context)
    }

    /// The intersection of `members`, substituted for generics: nested intersections
    /// flattened (a variadic generic's binding), and one member for each class.
    fn intersection_of(&self, mut members: Vec<ValueType>) -> ValueType {
        // A member bound to `nil` (`Mixin(f, mixin)`'s `T1` from a call
        // passing `nil`) adds no members to the others.
        if members.iter().any(|t| !matches!(t, ValueType::Nil)) {
            members.retain(|t| !matches!(t, ValueType::Nil));
        }
        let flat: Vec<_> = members.into_iter()
            .flat_map(|t| match t {
                ValueType::Intersection(inner) => inner,
                other => vec![other],
            })
            .collect();
        let flat = self.without_superseded_built(flat);
        // Deduplicate anonymous empty tables and same-class tables
        let mut deduped: Vec<ValueType> = Vec::with_capacity(flat.len());
        let mut seen_anon = false;
        let mut seen_class_names: Vec<String> = Vec::new();
        for m in flat {
            match &m {
                ValueType::Table(Some(idx)) => {
                    if let Some(cn) = self.table(*idx).class_name.clone() {
                        if seen_class_names.iter().any(|n| n == &cn) { continue; }
                        seen_class_names.push(cn);
                    } else if self.ir.is_anonymous_empty_table(*idx) {
                        if seen_anon { continue; }
                        seen_anon = true;
                    }
                    deduped.push(m);
                }
                ValueType::Table(None) if deduped.contains(&m) => {}
                _ => deduped.push(m),
            }
        }
        match deduped.len() {
            0 => ValueType::Table(None),
            1 => deduped.into_iter().next().unwrap(),
            _ => ValueType::Intersection(deduped),
        }
    }

    /// The built tables whose fields `built` took over, however far back.
    fn earlier_built(&self, built: TableIndex) -> HashSet<TableIndex> {
        let mut earlier: HashSet<TableIndex> = HashSet::default();
        let mut pending = vec![built];
        while let Some(idx) = pending.pop() {
            for &from in self.built_from.get(&idx).into_iter().flatten() {
                if earlier.insert(from) {
                    pending.push(from);
                }
            }
        }
        earlier
    }

    /// `members` less the built types another of them was built from: `T & built`,
    /// where `T` holds what an earlier call in the chain built, has that in `built`.
    fn without_superseded_built(&self, members: Vec<ValueType>) -> Vec<ValueType> {
        if self.built_from.is_empty() {
            return members;
        }
        let mut superseded: HashSet<TableIndex> = HashSet::default();
        for member in &members {
            let ValueType::Table(Some(idx)) = member else { continue };
            for earlier in self.earlier_built(*idx) {
                superseded.extend(self.ir.nameless_built.get(&earlier));
                superseded.insert(earlier);
            }
        }
        members.into_iter()
            .filter(|member| !matches!(member, ValueType::Table(Some(idx)) if superseded.contains(idx)))
            .collect()
    }

    /// [`Self::substitute_call_generics`] with the tables and functions being
    /// substituted on the way to `vt` (`in_progress`): a type that reaches itself
    /// (a generic class whose method takes the class, `fun(owner: Owner<T>)` on
    /// `Owner<T>`) is kept as it is where it recurs.
    fn substitute_generics_within(
        &mut self,
        vt: &ValueType,
        subs: &HashMap<String, ValueType>,
        context: ReturnContext,
        in_progress: &mut Vec<ValueType>,
    ) -> ValueType {
        match vt {
            ValueType::TypeVariable(name) => {
                subs.get(name).cloned()
                    .or_else(|| self.indexed_access_type(name, subs))
                    .or_else(|| context.unbound_access(name, subs))
                    .unwrap_or_else(|| vt.clone())
            }
            ValueType::Union(types) => {
                // Keep unsubstituted type variables in place: dropping them would
                // collapse an optional generic param `T | nil` to `nil` when T is
                // unbound (e.g. excluded from substitution because it was bound from
                // the very argument being checked), producing a bogus `expected nil`.
                // Downstream callers treat a union still containing a type variable
                // as unresolved and skip the check entirely.
                let subst: Vec<_> = types.iter()
                    .map(|t| self.substitute_generics_within(t, subs, context, in_progress))
                    .collect();
                ValueType::make_union(subst)
            }
            ValueType::Intersection(types) => {
                // Unlike unions (where dropping an unbound type variable narrows
                // the type and causes false positives), dropping from an
                // intersection *widens* it, which is safe — `T & U` with T
                // unbound degrades to just `U`. Only an unbound one: a member bound
                // to a type variable of the calling function (`Mixin(f, mixin)` with
                // `mixin: T1`) is that function's generic, which its own callers bind.
                let subst: Vec<_> = types.iter()
                    .filter_map(|t| match t {
                        ValueType::TypeVariable(name) if !subs.contains_key(name) => self.indexed_access_type(name, subs),
                        _ => Some(self.substitute_generics_within(t, subs, context, in_progress)),
                    })
                    .collect();
                self.intersection_of(subst)
            }
            ValueType::Function(Some(func_idx)) => {
                let func = self.func(*func_idx);
                let has_tv = func.args.iter().any(|&sym_idx| {
                    self.sym(sym_idx).versions.iter()
                        .any(|v| v.resolved_type.as_ref().is_some_and(|t| self.ir.names_type_variable(t, &|_| true)))
                }) || func.return_annotations.iter().any(|vt| self.ir.names_type_variable(vt, &|_| true));
                let has_projections = !func.return_projections.is_empty()
                    || func.vararg_projection.is_some();
                // A function held in a table that declares generics (one defined, not a
                // `fun()` type) names its own, whatever the call calls its.
                let own_generics = context.is_nested() && !func.generic_constraints_raw.is_empty();
                if (!has_tv && !has_projections) || own_generics || in_progress.contains(vt) {
                    return vt.clone();
                }
                in_progress.push(vt.clone());
                let context = context.nested();
                let dummy_node = func.def_node;
                let is_vararg = func.is_vararg;
                let mut has_vararg_return = func.has_vararg_return;
                let param_optional = func.param_optional.clone();
                let param_annotations = func.param_annotations.clone();
                let return_annotations = func.return_annotations.clone();
                let mut return_annotations_raw = func.return_annotations_raw.clone();
                let return_labels = func.return_labels.clone();
                let explicit_void_return = func.explicit_void_return;
                let implicit_nil_return = func.implicit_nil_return;
                let vararg_proj = func.vararg_projection.clone();
                let ret_projections = func.return_projections.clone();
                let arg_infos: Vec<(SymbolIdentifier, Option<ValueType>)> = func.args.iter().enumerate().map(|(i, &sym_idx)| {
                    let sym = self.sym(sym_idx);
                    let resolved = self.ir.param_decl_type(func, i).cloned();
                    (sym.id.clone(), resolved)
                }).collect();

                let func_scope = self.ir.insert_scope(None);
                let mut new_args = Vec::new();
                let mut new_param_annotations = Vec::new();
                let mut new_param_optional = Vec::new();

                // Add the original (non-projected) named args first
                for (idx, (id, resolved)) in arg_infos.iter().enumerate() {
                    let substituted = resolved.as_ref().map(|t| self.substitute_generics_within(t, subs, context, in_progress));
                    let sym_idx = SymbolIndex(self.ir.symbols.len());
                    let order = self.ir.next_order();
                    self.ir.symbols.push(Symbol {
                        id: id.clone(),
                        scope_idx: func_scope,
                        versions: vec![SymbolVersion {
                            def_node: dummy_node,
                            type_source: None,
                            resolved_type: substituted,
                            type_args: Vec::new(),
                            created_in_scope: func_scope,
                            creation_order: order,
                            original_type_source: None,
                        }],
                        flavor_guard: 0,
                        flavors: 0,
                    });
                    new_args.push(sym_idx);
                    if let Some(pa) = param_annotations.get(idx) {
                        new_param_annotations.push(pa.clone());
                    }
                    new_param_optional.push(param_optional.get(idx).copied().unwrap_or(false));
                }

                // Then expand params<F> projection: append F's params after named args
                let mut expanded_vararg = false;
                if let Some(crate::types::ProjectionKind::Params(ref proj_name)) = vararg_proj
                    && let Some(ValueType::Function(Some(f_idx))) = subs.get(proj_name) {
                        let f_func = self.func(*f_idx);
                        let f_arg_infos: Vec<(SymbolIdentifier, Option<ValueType>, bool)> = f_func.args.iter().enumerate().map(|(i, &sym_idx)| {
                            let sym = self.sym(sym_idx);
                            let resolved = self.ir.param_decl_type(f_func, i).cloned();
                            let optional = f_func.param_optional.get(i).copied().unwrap_or(false);
                            (sym.id.clone(), resolved, optional)
                        }).collect();
                        let f_param_annotations = f_func.param_annotations.clone();
                        for (i, (id, resolved, optional)) in f_arg_infos.iter().enumerate() {
                            let sym_idx = SymbolIndex(self.ir.symbols.len());
                            let order = self.ir.next_order();
                            self.ir.symbols.push(Symbol {
                                id: id.clone(),
                                scope_idx: func_scope,
                                versions: vec![SymbolVersion {
                                    def_node: dummy_node,
                                    type_source: None,
                                    resolved_type: resolved.clone(),
                                    type_args: Vec::new(),
                                    created_in_scope: func_scope,
                                    creation_order: order,
                                    original_type_source: None,
                                }],
                                flavor_guard: 0,
                                flavors: 0,
                            });
                            new_args.push(sym_idx);
                            if let Some(pa) = f_param_annotations.get(i) {
                                new_param_annotations.push(pa.clone());
                            }
                            new_param_optional.push(*optional);
                        }
                        expanded_vararg = true;
                    }

                // Resolve return projections: returns<F> → F's return types
                let subst_return_annotations: Vec<ValueType> = if !ret_projections.is_empty() {
                    let mut result = Vec::new();
                    for (i, ret_vt) in return_annotations.iter().enumerate() {
                        if let Some(crate::types::ProjectionKind::Return(proj_name, _)) = ret_projections.get(&i) {
                            if let Some(ValueType::Function(Some(f_idx))) = subs.get(proj_name) {
                                let f_returns = self.func(*f_idx).return_annotations.clone();
                                if f_returns.is_empty() {
                                    // Check resolved ret symbols
                                    let f_scope = self.func(*f_idx).scope;
                                    let ret_id = SymbolIdentifier::FunctionRet(*f_idx, 0);
                                    if let Some(si) = self.get_symbol(&ret_id, f_scope) {
                                        if let Some(resolved) = self.sym(si).versions.first().and_then(|v| v.resolved_type.clone()) {
                                            result.push(resolved);
                                        } else {
                                            // F's return type not yet resolved — defer
                                            self.projection_deferred = true;
                                            result.push(ValueType::Any);
                                        }
                                    } else {
                                        result.push(ValueType::Any);
                                    }
                                } else {
                                    result.extend(f_returns);
                                }
                            } else {
                                result.push(self.substitute_generics_within(ret_vt, subs, context, in_progress));
                            }
                        } else {
                            result.push(self.substitute_generics_within(ret_vt, subs, context, in_progress));
                        }
                    }
                    result
                } else if let Some(keys) = context.keys
                    && return_annotations_raw.len() == return_annotations.len()
                    && let Some(arity) = keyed_return_arity(keys, &return_annotations_raw, has_vararg_return)
                {
                    let open = keys.open;
                    let last = return_annotations.len() - 1;
                    let mut result = Vec::new();
                    let mut raws = Vec::new();
                    for slot in 0..arity + usize::from(open) {
                        let declared = slot.min(last);
                        let ret_vt = &return_annotations[declared];
                        result.push(match key_for_slot(keys, &return_annotations_raw, has_vararg_return, slot) {
                            KeyedSlot::Unkeyed => self.substitute_generics_within(ret_vt, subs, context, in_progress),
                            KeyedSlot::Key(key) => {
                                let mut subs = subs.clone();
                                subs.insert(keys.generic.clone(), key);
                                self.substitute_generics_within(ret_vt, &subs, context.without_keys(), in_progress)
                            }
                            KeyedSlot::PastLast => ValueType::Nil,
                        });
                        raws.push(match &return_annotations_raw[declared] {
                            crate::annotations::AnnotationType::VarArgs(inner) if slot < arity => (**inner).clone(),
                            raw => raw.clone(),
                        });
                    }
                    return_annotations_raw = raws;
                    has_vararg_return = open;
                    result
                } else {
                    return_annotations.iter()
                        .map(|t| self.substitute_generics_within(t, subs, context, in_progress))
                        .collect()
                };
                // Taken after the returns are substituted: a function among them is
                // pushed first.
                let new_func_idx = FunctionIndex(self.ir.functions.len());
                let mut new_rets = Vec::new();
                for (i, ret_vt) in subst_return_annotations.iter().enumerate() {
                    let sym_idx = SymbolIndex(self.ir.symbols.len());
                    let order = self.ir.next_order();
                    self.ir.symbols.push(Symbol {
                        id: SymbolIdentifier::FunctionRet(new_func_idx, i),
                        scope_idx: func_scope,
                        versions: vec![SymbolVersion {
                            def_node: dummy_node,
                            type_source: None,
                            resolved_type: Some(ret_vt.clone()),
                            type_args: Vec::new(),
                            created_in_scope: func_scope,
                            creation_order: order,
                            original_type_source: None,
                        }],
                        flavor_guard: 0,
                        flavors: 0,
                    });
                    new_rets.push(sym_idx);
                }

                let effective_is_vararg = if expanded_vararg { false } else { is_vararg };

                self.ir.functions.push(Function {
                    def_node: dummy_node,
                    scope: func_scope,
                    args: new_args,
                    rets: new_rets,
                    return_annotations: subst_return_annotations,
                    return_annotations_raw,
                    return_labels,
                    return_descriptions: Vec::new(),
                    overloads: Vec::new(),
                    doc: None,
                    deprecated: false,
                    deprecated_message: None,
                    nodiscard: false,
                    noreturn: false,
                    generics: Vec::new(),
                    generic_constraints_raw: Vec::new(),
                    param_annotations: new_param_annotations,
                    param_descriptions: Vec::new(),
                    defclass: None,
                    defclass_parent: None,
                    is_vararg: effective_is_vararg,
                    vararg_annotation: None,
                    vararg_description: None,
                    param_optional: new_param_optional,
                    returns_self: false,
                    explicit_void_return,
                    implicit_nil_return,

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
                    return_projections: crate::collections::HashMap::default(),
                    vararg_projection: None,
                    event_params: None,
                    narrows_arg: None,
                    stores_into: None,
                    element_returns: Vec::new(),
                    requires_constraints: Vec::new(),
                    returns_self_type_args: None,
                    inferred_guard: None,
                    filled_params: Vec::new(),
                });
                in_progress.pop();
                ValueType::Function(Some(new_func_idx))
            }
            ValueType::Table(Some(table_idx)) => {
                let table = self.table(*table_idx);
                if let Some(instance) = table.instance_of.as_deref().filter(|_| table.value_type.is_none()) {
                    let crate::types::ClassInstance { class, type_args } = instance.clone();
                    if in_progress.contains(vt) || !type_args.iter().any(|arg| self.ir.names_type_variable(arg, &|_| true)) {
                        return vt.clone();
                    }
                    in_progress.push(vt.clone());
                    let context = context.nested();
                    let type_args = type_args.iter().map(|arg| self.substitute_generics_within(arg, subs, context, in_progress)).collect();
                    in_progress.pop();
                    return self.class_instance(class, type_args);
                }
                // A class only by its members' own types: one naming a type variable
                // deeper is mostly a function's own generic, not worth a copy.
                let has_tv = if let Some(instance) = &table.instance_of {
                    instance.type_args.iter().chain(&table.value_type).chain(&table.key_type).any(|ty| self.ir.names_type_variable(ty, &|_| true))
                } else if table.class_name.is_some() {
                    table.value_type.iter().chain(&table.key_type).any(ValueType::contains_type_variable)
                        || table.fields.values().any(|fi| fi.annotation.as_ref().is_some_and(ValueType::contains_type_variable))
                } else {
                    self.ir.names_type_variable(vt, &|_| true)
                };
                if !has_tv || in_progress.contains(vt) {
                    return vt.clone();
                }
                in_progress.push(vt.clone());
                let context = context.nested();
                let old_key = table.key_type.clone();
                let old_val = table.value_type.clone();
                let class_name = table.class_name.clone();
                let old_instance = table.instance_of.clone();
                let class_type_params = table.class_type_params.clone();
                let parent_classes = table.parent_classes.clone();
                let array_fields = table.array_fields.clone();
                let accessors = table.accessors.clone();
                let call_func = table.call_func;
                let call_func_is_metamethod = table.call_func_is_metamethod;
                let metatable_index = table.metatable_index;
                let (is_explicit_map, value_type_annotated, declared_shape) =
                    (table.is_explicit_map, table.value_type_annotated, table.declared_shape);
                let old_initial = table.initial_value_type.clone();
                let old_by_key = table.elements_by_key.clone();
                let old_fields: Vec<(String, crate::types::FieldInfo)> = table.fields.iter().map(|(name, fi)| {
                    (name.clone(), crate::types::FieldInfo {
                        expr: fi.expr,
                        extra_exprs: fi.extra_exprs.clone(),
                        visibility: fi.visibility,
                        annotation: fi.annotation.clone(),
                        annotation_text: fi.annotation_text.clone(),
                        annotation_type_raw: fi.annotation_type_raw.clone(),
                        lateinit: fi.lateinit,
                        def_range: fi.def_range,
                        flavor_guard: fi.flavor_guard,
                        description: fi.description.clone(),
                        from_scan: false,
                    })
                }).collect();

                let new_key = old_key.as_ref().map(|t| self.substitute_generics_within(t, subs, context, in_progress));
                let new_val = old_val.as_ref().map(|t| self.substitute_generics_within(t, subs, context, in_progress));
                let initial_value_type = old_initial.as_ref().map(|t| self.substitute_generics_within(t, subs, context, in_progress));
                let instance_of = old_instance.map(|mut instance| {
                    for arg in &mut instance.type_args {
                        *arg = self.substitute_generics_within(arg, subs, context, in_progress);
                    }
                    instance
                });
                let elements_by_key = old_by_key.map(|by_key| {
                    Box::new(ElementsByKey(by_key.0.iter()
                        .map(|(kinds, t)| (*kinds, self.substitute_generics_within(t, subs, context, in_progress)))
                        .collect()))
                });
                let fields: HashMap<String, crate::types::FieldInfo> = old_fields.into_iter().map(|(name, fi)| {
                    let new_ann = fi.annotation.as_ref().map(|t| self.substitute_generics_within(t, subs, context, in_progress));
                    // A field annotated `any` is read by its value: the unsubstituted type.
                    let expr = if new_ann == Some(ValueType::Any) && fi.annotation != new_ann {
                        self.ir.push_expr(Expr::Literal(ValueType::Any))
                    } else {
                        fi.expr
                    };
                    (name, crate::types::FieldInfo {
                        expr,
                        extra_exprs: fi.extra_exprs,
                        visibility: fi.visibility,
                        annotation: new_ann,
                        annotation_text: fi.annotation_text,
                        annotation_type_raw: fi.annotation_type_raw,
                        lateinit: fi.lateinit,
                        def_range: fi.def_range,
                        flavor_guard: fi.flavor_guard,
                        description: fi.description,
                        from_scan: false,
                    })
                }).collect();
                let new_table_idx = TableIndex(self.ir.tables.len());
                self.ir.tables.push(TableInfo {
                    fields, class_name, class_type_params, parent_classes,
                    array_fields, key_type: new_key, value_type: new_val,
                    accessors, call_func, call_func_is_metamethod, metatable_index,
                    is_explicit_map, value_type_annotated, declared_shape, initial_value_type, elements_by_key, instance_of,
                    ..Default::default()
                });
                in_progress.pop();
                ValueType::Table(Some(new_table_idx))
            }
            ValueType::OpaqueAlias(name, inner) => {
                ValueType::OpaqueAlias(name.clone(), Box::new(self.substitute_generics_within(inner, subs, context, in_progress)))
            }
            ValueType::Secret(inner) => ValueType::secret_of(self.substitute_generics_within(inner, subs, context, in_progress)),
            ValueType::FunctionSig(shape) => {
                let context = context.nested();
                let new_params = shape.params.iter().map(|p| ShapeParam {
                    name: p.name.clone(),
                    ty: self.substitute_generics_within(&p.ty, subs, context, in_progress),
                    optional: p.optional,
                }).collect();
                let new_returns = shape.returns.iter()
                    .map(|r| self.substitute_generics_within(r, subs, context, in_progress))
                    .collect();
                ValueType::FunctionSig(Box::new(FunctionShape {
                    params: new_params,
                    returns: new_returns,
                    is_vararg: shape.is_vararg,
                }))
            }
            other => other.clone(),
        }
    }

    // ── Backward inference ───────────────────────────────────────────────────

    pub(super) fn infer_backward_param_types(&mut self) -> bool {
        use crate::annotations::AnnotationType;
        use crate::collections::HashSet;

        let mut candidates: HashSet<SymbolIndex> = HashSet::default();
        for func in &self.ir.functions {
            for (i, &sym_idx) in func.args.iter().enumerate() {
                if sym_idx.is_external() { continue; }
                if matches!(&self.ir.symbols[sym_idx.val()].id, SymbolIdentifier::Name(n) if n == "self") {
                    continue;
                }
                if let Some(ann) = func.param_annotations.get(i)
                    && !matches!(ann, AnnotationType::Simple(s) if s.is_empty()) {
                        continue;
                    }
                let already_resolved = self.ir.symbols[sym_idx.val()].versions.first()
                    .and_then(|v| v.resolved_type.as_ref()).is_some();
                if already_resolved { continue; }
                candidates.insert(sym_idx);
            }
        }
        if candidates.is_empty() { return false; }

        let mut overall_progress = false;
        let mut call_funcs = None;
        const MAX_ITER: usize = 8;
        for _ in 0..MAX_ITER {
            let hints = self.collect_backward_inference_hints(&candidates);
            let mut iter_progress = false;
            for (sym_idx, sym_hints) in hints {
                let is_subtype = |a: &ValueType, b: &ValueType| -> bool {
                    self.is_table_subtype(a, b)
                };
                let Some(baseline_intersect) = intersect_hints(&sym_hints.baseline, &is_subtype) else { continue };
                let baseline_has_nil = sym_hints.baseline.iter().all(|h| h.contains_nil());
                let mut combined = sym_hints.baseline.clone();
                combined.extend(sym_hints.narrowing.iter().cloned());
                let inferred = intersect_hints(&combined, &is_subtype).unwrap_or(baseline_intersect);
                // Callers passing disjoint types leave the param untyped, as a type
                // the body's uses infer would reject one of them — but where they pass
                // tables of one type it takes (`Frame`, `table`): frames an XML
                // template declares of several templates.
                if !self.caller_types_mutually_compatible(&sym_hints.caller)
                    && (inferred.contains_any()
                        || !matches!(inferred.strip_nil(), ValueType::Table(_))
                        || !sym_hints.caller.iter().all(|c| matches!(c.strip_nil(), ValueType::Table(Some(_)) | ValueType::Intersection(_))
                            && self.is_table_subtype(c, &inferred)))
                {
                    continue;
                }
                let reads_beyond = self.member_reads_inferred_type_lacks(&inferred, &sym_hints.member_reads, &mut call_funcs);
                // The argument is more than `inferred`: the type is kept only where
                // nothing but the body's own reads of the argument sees it.
                if !reads_beyond.is_empty() && (sym_hints.passed_to_generic || self.argument_flows_on(sym_idx)) {
                    continue;
                }
                if reads_beyond.is_empty() {
                    self.ir.reads_beyond_inferred_params.remove(&sym_idx);
                } else {
                    self.ir.reads_beyond_inferred_params.insert(sym_idx, reads_beyond);
                }
                // used_as_or_lhs: `param or default` idiom implies the param
                // can be nil at runtime (see detection in collect_backward_inference_hints).
                // caller_has_nil: a call site passes a nilable value (e.g. boolean?),
                // which is direct evidence the param accepts nil — even when the
                // boolean special-case in the promotion path suppresses nil evidence
                // from truthiness/`and` tests (since `false` is also falsy).
                let caller_has_nil = sym_hints.caller.iter().any(|c| c.contains_nil());
                let others: Vec<ValueType> = sym_hints.compared.iter()
                    .filter(|t| !t.is_assignable_to(&inferred))
                    .cloned()
                    .collect();
                let inferred = if others.is_empty() {
                    inferred
                } else {
                    ValueType::make_union(std::iter::once(inferred).chain(others).collect())
                };
                let inferred = if (baseline_has_nil || sym_hints.used_as_or_lhs || caller_has_nil) && !inferred.contains_nil() {
                    ValueType::union(inferred, ValueType::Nil)
                } else {
                    inferred
                };
                let current = self.ir.symbols[sym_idx.val()].versions.first()
                    .and_then(|v| v.resolved_type.clone());
                if current.as_ref() == Some(&inferred) { continue; }
                if let Some(ver) = self.ir.symbols[sym_idx.val()].versions.first_mut() {
                    ver.resolved_type = Some(inferred);
                    iter_progress = true;
                    overall_progress = true;
                }
            }
            if !iter_progress { break; }
            self.resolved_expr_cache.fill(None);
        }
        overall_progress
    }

    /// Make a generic of its function each parameter of the first `declared`
    /// functions that nothing types (no `@param`, nothing backward inference
    /// found) and that a call whose value the function returns passes where a
    /// generic of the callee reaching its result binds to it: `Mixin(f, mixin);
    /// return f` returns `Frame & T1`, so a call passing `M` gets `Frame & M`.
    /// The parameter's type becomes the generic (`mixin: T1`), as for a parameter
    /// returned as passed (`synthesize_correlated_return_overloads`), which the
    /// signature harvest carries to other files' calls. Returns the versions
    /// between those calls and the returns, sources first, to resolve again
    /// ahead of the function's calls; the ones not typed by a call are cleared.
    pub(super) fn infer_returned_generic_params(&mut self, declared: usize) -> Vec<(SymbolIndex, usize)> {
        use crate::collections::HashSet;
        let mut stale: Vec<(SymbolIndex, usize)> = Vec::new();
        for func_idx in (0..declared).map(FunctionIndex) {
            let func = &self.ir.functions[func_idx.val()];
            if func.rets.is_empty() || !func.return_annotations.is_empty() { continue; }
            let candidates: HashSet<SymbolIndex> = (0..func.args.len())
                .filter(|&i| {
                    let sym = func.args[i];
                    !sym.is_external()
                        && !matches!(&self.ir.symbols[sym.val()].id, SymbolIdentifier::Name(n) if n == "self")
                        && func.param_annotations.get(i).is_none_or(crate::annotations::annotation_type_is_empty)
                        && self.ir.param_decl_type(func, i).is_none()
                })
                .map(|i| func.args[i])
                .collect();
            if candidates.is_empty() { continue; }
            let (params, versions) = self.params_returned_through_generic(func_idx, &candidates);
            if params.is_empty() { continue; }
            for &(sym, ver) in &versions {
                let version = &mut self.ir.symbols[sym.val()].versions[ver];
                if !version.type_source.is_some_and(|source| matches!(self.ir.exprs[source.val()], Expr::FunctionCall { .. })) {
                    version.resolved_type = None;
                }
            }
            // Sources first (the walk found them from the returns back), so one
            // pass settles the chain before the calls of the function read it.
            stale.extend(versions.into_iter().rev());
            // Its synthesized return cases refine again from scratch: the types they
            // gathered before (`Frame & any`) are gone, not alternatives.
            for refinement in &mut self.synth_return_overload_refinements {
                if refinement.function_idx == func_idx {
                    refinement.resolved.clear();
                }
            }
            let mut next = 1usize;
            for pos in 0..self.ir.functions[func_idx.val()].args.len() {
                if !params.contains(&self.ir.functions[func_idx.val()].args[pos]) { continue; }
                let func = &mut self.ir.functions[func_idx.val()];
                let name = loop {
                    let candidate = format!("T{next}");
                    next += 1;
                    if !func.generics.iter().any(|(n, _)| *n == candidate) { break candidate; }
                };
                func.generics.push((name.clone(), None));
                func.generic_constraints_raw.push((name.clone(), None));
                if let Some(decl) = self.ir.param_decl_version_mut(func_idx, pos) {
                    decl.resolved_type = Some(ValueType::TypeVariable(name));
                }
            }
        }
        stale
    }

    /// The `candidates` (parameters of `func`) that a call whose value `func`
    /// returns passes as received where a generic of the callee reaching its
    /// result binds to them ([`Self::call_binds_returned_generic`]). The returned
    /// values are followed back through the locals `func` assigns (a bare
    /// `Mixin(f, mixin)` gives `f` a version typed by the call), `and`/`or`
    /// operands, narrowings and branch merges, and into the arguments a call's result carries.
    /// Also returns the return slots' versions and the local versions followed.
    fn params_returned_through_generic(
        &mut self,
        func: FunctionIndex,
        candidates: &crate::collections::HashSet<SymbolIndex>,
    ) -> (Vec<SymbolIndex>, Vec<(SymbolIndex, usize)>) {
        let (start, end) = (self.ir.functions[func.val()].def_node.start, self.ir.functions[func.val()].def_node.end);
        let mut versions: Vec<(SymbolIndex, usize)> = self.ir.functions[func.val()].rets.iter()
            .flat_map(|&ret| (0..self.ir.symbols[ret.val()].versions.len()).map(move |ver| (ret, ver)))
            .filter(|&(ret, ver)| self.ir.symbols[ret.val()].versions[ver].type_source.is_some())
            .collect();
        let mut pending: Vec<ExprId> = versions.iter()
            .filter_map(|&(ret, ver)| self.ir.symbols[ret.val()].versions[ver].type_source)
            .collect();
        let mut seen: crate::collections::HashSet<ExprId> = crate::collections::HashSet::default();
        let mut found: Vec<SymbolIndex> = Vec::new();
        while let Some(expr) = pending.pop() {
            if expr.is_external() || !seen.insert(expr) { continue; }
            match self.ir.exprs[expr.val()].clone() {
                Expr::SymbolRef(sym, ver) => {
                    if sym.is_external() { continue; }
                    if let Some(v) = self.ir.symbols[sym.val()].versions.get(ver)
                        && v.def_node.start >= start && v.def_node.end <= end
                        && let Some(source) = v.type_source
                    {
                        if !versions.contains(&(sym, ver)) { versions.push((sym, ver)); }
                        pending.push(source);
                    }
                }
                Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner)
                | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _)
                | Expr::AssignNarrow { inner, .. } | Expr::OverloadNarrow { inner, .. } => pending.push(inner),
                Expr::BranchMerge(values) => pending.extend(values),
                Expr::BinaryOp { op: crate::ast::Operator::And | crate::ast::Operator::Or, lhs, rhs } => pending.extend([lhs, rhs]),
                // Only the arguments the call's result carries: a `Mixin(...)`
                // passed to a call returning something else isn't returned.
                Expr::FunctionCall { func: callee, args, is_method_call, .. } => {
                    for (i, &arg) in args.iter().enumerate() {
                        if !self.call_binds_returned_generic(callee, is_method_call, i) { continue; }
                        if let Some((sym, ver)) = self.candidate_version_in(arg, candidates)
                            && !found.contains(&sym)
                            && self.version_holds_argument(sym, ver)
                        {
                            found.push(sym);
                        }
                        pending.push(arg);
                    }
                }
                _ => {}
            }
        }
        (found, versions)
    }

    /// Whether the call of `callee` binds a generic from its argument `arg` that
    /// reaches the call's result: the parameter there (or the vararg past them) is
    /// typed by a bare, unconstrained generic (`T`, `T?`, `...M`) no other parameter
    /// names, and its return names it (`Mixin`'s `@return T & ...M`, or an inferred
    /// return carrying it).
    fn call_binds_returned_generic(&mut self, callee: ExprId, is_method_call: bool, arg: usize) -> bool {
        let Some(ValueType::Function(Some(callee))) = self.resolve_expr(callee) else { return false };
        self.ir.ensure_overlay(callee);
        let f = self.func(callee);
        if f.generics.is_empty() { return false; }
        let pos = arg + usize::from(is_method_call && !f.args.is_empty());
        let annotation = if pos < f.args.len() { f.param_annotations.get(pos) } else { f.vararg_annotation.as_ref() };
        // A backtick generic (`` `T` ``) binds the class a string names, not the
        // argument's type (`LibStub:NewLibrary(major)` returns the library).
        if annotation.is_some_and(crate::annotations::annotation_contains_backtick) { return false; }
        let param = if pos < f.args.len() {
            self.ir.param_decl_type(f, pos).map(ValueType::strip_nil)
        } else {
            f.vararg_annotation.as_ref().and_then(|va| self.resolve_annotation_type_gen(va, &f.generic_constraints_raw))
        };
        let Some(ValueType::TypeVariable(name)) = param else { return false };
        // A constrained generic (`T: Frame`) keeps its constraint as the stand-in
        // for an untyped argument, which a type variable would lose.
        if !f.generics.iter().any(|(n, constraint)| *n == name && constraint.is_none()) { return false; }
        // Only this argument binds it: one another parameter also names
        // (`next(t: table<K, V>, index?: K)`) is the other argument's type as much.
        let bare = name.strip_prefix("...").unwrap_or(&name);
        let names_it = |ann: &crate::annotations::AnnotationType| {
            let mut names = HashSet::default();
            crate::annotations::collect_referenced_type_names(ann, &mut names);
            names.contains(bare)
        };
        if (0..f.args.len()).filter(|&i| i != pos).any(|i| f.param_annotations.get(i).is_some_and(names_it)
            || self.ir.param_decl_type(f, i).is_some_and(|t| t.mentions_type_variable(&name)))
            || (pos < f.args.len() && f.vararg_annotation.as_ref().is_some_and(names_it))
        {
            return false;
        }
        if f.return_annotations.is_empty() {
            f.rets.iter().any(|&ret| self.sym(ret).versions.iter()
                .any(|v| v.resolved_type.as_ref().is_some_and(|t| t.mentions_type_variable(&name))))
        } else {
            f.return_annotations.iter().any(|r| r.mentions_type_variable(&name))
        }
    }

    /// The members the body reads on the argument that the inferred type doesn't
    /// have, by the `undefined-field` pass's own tests (`pin:OnReleased()` after
    /// passing `pin` where a `Frame` is expected), as their names' starts: the
    /// argument is more than that type (a `Frame` with a mixin applied), so the
    /// pass leaves them alone (`Ir::reads_beyond_inferred_params`). `call_funcs`
    /// (every call's callee) is collected on first use.
    fn member_reads_inferred_type_lacks(
        &self,
        inferred: &ValueType,
        member_reads: &[MemberRead],
        call_funcs: &mut Option<crate::collections::HashSet<ExprId>>,
    ) -> Vec<u32> {
        use crate::diagnostics::{collect_class_indices, undefined_field as uf};
        if member_reads.is_empty() { return Vec::new(); }
        let mut classes = Vec::new();
        collect_class_indices(inferred, &mut classes);
        if classes.iter().any(|&idx| uf::is_open_mixin_table(&self.ir, idx)) { return Vec::new(); }
        member_reads.iter().filter(|read| {
            let is_call = || call_funcs.get_or_insert_with(|| self.ir.exprs.iter()
                .filter_map(|e| match e {
                    Expr::FunctionCall { func, .. } => Some(*func),
                    _ => None,
                })
                .collect()
            ).contains(&read.read);
            uf::receiver_tables(&self.ir, inferred, read.receiver, is_call).is_some_and(|tables| {
                !uf::tables_have_member(&self.ir, &tables, &read.field)
                    && uf::declaring_table(&self.ir, &tables).is_some()
            })
        }).map(|read| read.start).collect()
    }

    /// Whether the argument param `sym` holds goes past the body's reads of it,
    /// where a type inferred for it would follow it: assigned, stored in a table,
    /// returned, or read in a nested function (a pass to a generic parameter is
    /// `BackwardInferenceHints::passed_to_generic`).
    fn argument_flows_on(&self, sym: SymbolIndex) -> bool {
        use crate::syntax::{SyntaxKind, SyntaxNode, TextSize, TokenAtOffset};
        let Some(home) = self.ir.functions.iter().find(|f| f.args.contains(&sym)).map(|f| f.def_node) else { return true };
        let root = SyntaxNode::new_root(self.tree);
        self.sym_ref_sites.get(&sym).is_some_and(|sites| sites.iter().any(|&(expr, offset)| {
            let Expr::SymbolRef(_, ver) = *self.expr(expr) else { return false };
            if !self.version_holds_argument(sym, ver) { return false; }
            let name_ref = match root.token_at_offset(TextSize::from(offset)) {
                TokenAtOffset::Single(t) | TokenAtOffset::Between(_, t) => t.parent(),
                TokenAtOffset::None => None,
            };
            let Some(name_ref) = name_ref else { return true };
            let in_home = name_ref.ancestors().find(|n| n.kind() == SyntaxKind::FunctionDefinition)
                .is_some_and(|f| u32::from(f.text_range().start()) == home.start && u32::from(f.text_range().end()) == home.end);
            !in_home || read_value_escapes(name_ref)
        }))
    }

    /// Whether version `ver` of param `sym` may hold the argument: the version
    /// backward inference types (its first), one narrowing it (a guard,
    /// `@cast x -T`), or a merge one of whose values does (after
    /// `if c then x = y end`) — not a reassignment or a `@cast`, which the
    /// inferred type doesn't reach.
    pub(super) fn version_holds_argument(&self, sym: SymbolIndex, ver: usize) -> bool {
        let mut seen = crate::collections::HashSet::default();
        let mut pending = vec![ver];
        while let Some(ver) = pending.pop() {
            if ver == 0 { return true; }
            if !seen.insert(ver) { continue; }
            let Some(ts) = self.ir.symbols[sym.val()].versions[ver].type_source else { continue };
            if self.is_narrowing_version_of(sym, ver) || matches!(self.expr(ts), Expr::BranchMerge(_)) {
                self.push_source_versions(sym, ts, &mut pending);
            }
        }
        false
    }

    /// The versions of `sym` that `expr`, a version's `type_source`, narrows or merges.
    fn push_source_versions(&self, sym: SymbolIndex, expr: ExprId, out: &mut Vec<usize>) {
        match self.expr(expr) {
            Expr::SymbolRef(s, v) if *s == sym => out.push(*v),
            Expr::BranchMerge(values) => {
                for &value in values { ensure_sufficient_stack(|| self.push_source_versions(sym, value, out)); }
            }
            Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::TypeFilter(inner, _)
            | Expr::CastRemove(inner, _) | Expr::AssignNarrow { inner, .. }
            | Expr::OverloadNarrow { inner, .. } => ensure_sufficient_stack(|| self.push_source_versions(sym, *inner, out)),
            _ => {}
        }
    }

    fn collect_backward_inference_hints(
        &mut self,
        candidates: &crate::collections::HashSet<SymbolIndex>,
    ) -> crate::collections::HashMap<SymbolIndex, BackwardInferenceHints> {
        use crate::annotations::AnnotationType;
        use crate::ast::Operator;
        use crate::collections::{HashMap, HashSet};

        let mut baseline_hints: HashMap<SymbolIndex, Vec<ValueType>> = HashMap::default();
        let mut narrowing_hints: HashMap<SymbolIndex, Vec<ValueType>> = HashMap::default();
        let mut caller_types: HashMap<SymbolIndex, Vec<ValueType>> = HashMap::default();
        let mut or_lhs_params: HashSet<SymbolIndex> = HashSet::default();
        let mut and_lhs_params: HashSet<SymbolIndex> = HashSet::default();
        // The literals each param is compared with (`param == "A"`): values it may hold.
        let mut compared_types: HashMap<SymbolIndex, Vec<ValueType>> = HashMap::default();
        let mut member_reads: HashMap<SymbolIndex, Vec<MemberRead>> = HashMap::default();
        let mut passed_to_generic: HashSet<SymbolIndex> = HashSet::default();
        let concat_hint = ValueType::union(ValueType::String(None), ValueType::Number);

        // The callee of each method call (`p:m(...)`).
        let method_callees: HashSet<ExprId> = self.ir.exprs.iter()
            .filter_map(|e| match e {
                Expr::FunctionCall { func, is_method_call: true, .. } => Some(*func),
                _ => None,
            })
            .collect();
        for expr_id in 0..self.ir.exprs.len() {
            let expr = self.ir.exprs[expr_id].clone();
            let conditional = self.conditionally_reached_exprs.contains(&ExprId(expr_id));
            match expr {
                Expr::BinaryOp { op, lhs, rhs } => {
                    let lhs_sym = self.candidate_ref_in(lhs, candidates);
                    let rhs_sym = self.candidate_ref_in(rhs, candidates);
                    if lhs_sym.is_none() && rhs_sym.is_none() { continue; }

                    if op.is_arithmetic() {
                        let lhs_ty = self.resolve_expr(lhs);
                        let rhs_ty = self.resolve_expr(rhs);
                        if let Some(s) = lhs_sym
                            && rhs_ty.as_ref().is_some_and(ValueType::decays_to_number) {
                                record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, s, ValueType::Number);
                            }
                        if let Some(s) = rhs_sym
                            && lhs_ty.as_ref().is_some_and(ValueType::decays_to_number) {
                                record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, s, ValueType::Number);
                            }
                    } else if op == Operator::Concatenate {
                        let lhs_ty = self.resolve_expr(lhs);
                        let rhs_ty = self.resolve_expr(rhs);
                        if let Some(s) = lhs_sym
                            && rhs_ty.as_ref().is_some_and(|t| t.can_concat_to_string()) {
                                record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, s, concat_hint.clone());
                            }
                        if let Some(s) = rhs_sym
                            && lhs_ty.as_ref().is_some_and(|t| t.can_concat_to_string()) {
                                record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, s, concat_hint.clone());
                            }
                    } else if op == Operator::Or {
                        // `param or default` is the standard Lua idiom for optional
                        // parameters with a default value. Track that the param can
                        // be nil so the inferred type includes nil.
                        if let Some(s) = lhs_sym {
                            or_lhs_params.insert(s);
                        }
                    } else if matches!(op, Operator::Equals | Operator::NotEquals) {
                        for (sym, other) in [(lhs_sym, rhs), (rhs_sym, lhs)] {
                            let Some(s) = sym else { continue };
                            if let Expr::Literal(lit @ (ValueType::String(_) | ValueType::Number | ValueType::NumberLiteral(_) | ValueType::Boolean(Some(_)))) = self.expr(other) {
                                compared_types.entry(s).or_default().push(lit.widen_literals());
                            }
                        }
                    } else if op == Operator::And {
                        // `param and expr` — the `and` LHS is a truthiness test,
                        // providing nilability evidence. This alone doesn't infer a
                        // type; it only enables promotion when there are also
                        // narrowing hints from typed usage inside the guarded path.
                        if let Some(s) = lhs_sym {
                            and_lhs_params.insert(s);
                        }
                    }
                }
                Expr::UnaryOp { op, operand } => {
                    if op == Operator::Subtract
                        && let Some(s) = self.candidate_ref_in(operand, candidates) {
                            record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, s, ValueType::Number);
                        }
                    if op == Operator::ArrayLength
                        && let Some(s) = self.candidate_ref_in(operand, candidates) {
                            record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, s, ValueType::Union(vec![ValueType::String(None), ValueType::Table(None)]));
                        }
                }
                Expr::FunctionCall { func, ref args, is_method_call, .. } => {
                    let candidate_args: Vec<(usize, SymbolIndex)> = args.iter().enumerate()
                        .filter_map(|(i, &a)| self.candidate_ref_in(a, candidates).map(|s| (i, s)))
                        .collect();
                    let Some(func_vt) = self.resolve_expr(func) else { continue };
                    let func_idx = match func_vt {
                        ValueType::Function(Some(idx)) => idx,
                        _ => continue,
                    };
                    let vararg_annotation = self.ir.func(func_idx).vararg_annotation.clone();
                    let called_args = self.ir.func(func_idx).args.clone();
                    let self_offset = if is_method_call && !called_args.is_empty() { 1 } else { 0 };

                    for (param_i, &callee_sym) in called_args.iter().enumerate() {
                        if callee_sym.is_external() { continue; }
                        if !candidates.contains(&callee_sym) { continue; }
                        let Some(arg_i) = param_i.checked_sub(self_offset) else { continue };
                        let Some(&arg_expr) = args.get(arg_i) else { continue };
                        if self.candidate_ref_in(arg_expr, candidates) == Some(callee_sym) {
                            continue;
                        }
                        let Some(arg_type) = self.resolve_expr(arg_expr) else { continue };
                        if matches!(arg_type, ValueType::Nil) { continue; }
                        if arg_type.contains_type_variable() { continue; }
                        caller_types.entry(callee_sym).or_default().push(arg_type);
                    }

                    if candidate_args.is_empty() { continue; }

                    let candidate_positions: HashSet<usize> = candidate_args.iter()
                        .map(|(i, _)| *i).collect();
                    let signatures = self.collect_backward_inference_signatures(
                        func_idx, is_method_call, args.len(), &candidate_positions);

                    let receiver_generic_subs: HashMap<String, ValueType> = if is_method_call {
                        self.bind_receiver_type_args(func_idx, func)
                    } else { HashMap::default() };

                    for sig in &signatures {
                        let mut generic_subs: HashMap<String, ValueType> = receiver_generic_subs.clone();
                        for (arg_i, arg_expr_id) in args.iter().enumerate() {
                            if candidate_positions.contains(&arg_i) { continue; }
                            let Some(sig_param) = sig.param_at(arg_i) else { continue };
                            let param_t = &sig_param.ty;
                            if let ValueType::TypeVariable(name) = param_t {
                                if !generic_subs.contains_key(name)
                                    && let Some(arg_type) = self.resolve_expr(*arg_expr_id) {
                                        generic_subs.insert(name.clone(), arg_type);
                                    }
                                continue;
                            }
                            if let ValueType::Table(Some(idx)) = param_t {
                                let vt = self.table(*idx).value_type.clone();
                                if let Some(ValueType::TypeVariable(name)) = vt
                                    && !generic_subs.contains_key(&name)
                                        && let Some(elem_type) = self.infer_array_element_type(*arg_expr_id) {
                                            generic_subs.insert(name, elem_type);
                                        }
                            }
                        }

                        for &(arg_i, sym) in &candidate_args {
                            let Some(sig_param) = sig.param_at(arg_i) else { continue };
                            let substituted = if generic_subs.is_empty() {
                                sig_param.ty.clone()
                            } else {
                                self.substitute_generics_deep(&sig_param.ty, &generic_subs)
                            };
                            if self.type_contains_type_variable_deep(&substituted) {
                                passed_to_generic.insert(sym);
                                // The full generic type can't be used, but the structural
                                // shape (e.g. T[] → table) is still a valid constraint.
                                if matches!(substituted, ValueType::Table(_)) {
                                    let structural = ValueType::Table(None);
                                    if sig_param.optional {
                                        narrowing_hints.entry(sym).or_default().push(structural);
                                    } else {
                                        record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, sym, structural);
                                    }
                                }
                                continue;
                            }
                            if sig_param.optional && sig_param.inferred && !substituted.contains_any() {
                                record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, sym, ValueType::union(substituted, ValueType::Nil));
                            } else if sig_param.optional {
                                narrowing_hints.entry(sym).or_default().push(substituted);
                            } else {
                                record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, sym, substituted);
                            }
                        }
                    }

                    let vararg_vt = vararg_annotation.as_ref()
                        .and_then(|a| self.resolve_annotation_type(a));
                    let vararg_generic = vararg_vt.as_ref().is_some_and(|t| t.contains_type_variable());
                    let vararg_vt = vararg_vt.filter(|_| !vararg_generic);
                    for (arg_i, sym) in candidate_args {
                        let covered_by_signature = signatures.iter()
                            .any(|sig| sig.param_at(arg_i).is_some());
                        let target_idx = arg_i + self_offset;

                        let target_unannotated = match self.ir.func(func_idx)
                            .param_annotations.get(target_idx)
                        {
                            None => true,
                            Some(AnnotationType::Simple(s)) => s.is_empty(),
                            _ => false,
                        };
                        if !covered_by_signature && target_unannotated
                            && let Some(&target_sym) = called_args.get(target_idx)
                                && !target_sym.is_external() {
                                    let inferred = self.ir.param_decl_type(self.ir.func(func_idx), target_idx).cloned()
                                        .filter(|t| !t.contains_type_variable());
                                    if let Some(vt) = inferred {
                                        record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, sym, vt);
                                        continue;
                                    }
                                }

                        if !covered_by_signature && vararg_generic {
                            passed_to_generic.insert(sym);
                        }
                        if !covered_by_signature
                            && let Some(ref vt) = vararg_vt {
                                narrowing_hints.entry(sym).or_default().push(vt.clone());
                            }
                    }
                }
                Expr::BracketIndex { table, key, .. } => {
                    if let Some(sym) = self.candidate_ref_in(key, candidates) {
                        let table_expr = table;
                        if let Some(table_type) = self.resolve_expr(table_expr)
                            && let ValueType::Table(Some(idx)) = &table_type
                            && !self.ir.write_keyed_tables.contains(idx) {
                                let kt = self.table(*idx).key_type.clone();
                                if let Some(mut key_vt) = kt {
                                    if key_vt.contains_type_variable() {
                                        let type_args = self.get_expr_type_args(table_expr);
                                        if !type_args.is_empty() {
                                            let params = self.table(*idx).class_type_params.clone();
                                            let subs: HashMap<String, ValueType> = params.into_iter()
                                                .zip(type_args.into_iter())
                                                .collect();
                                            key_vt = self.substitute_generics_deep(&key_vt, &subs);
                                        }
                                    }
                                    if !self.type_contains_type_variable_deep(&key_vt) {
                                        record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, sym, key_vt);
                                    }
                                }
                            }
                    }
                    if let Some(sym) = self.candidate_ref_in(table, candidates) {
                        record_hint(&mut baseline_hints, &mut narrowing_hints, conditional, sym, ValueType::Table(None));
                    }
                }
                Expr::FieldAccess { table, field, field_range } => {
                    if let Some((sym, ver)) = self.candidate_version_in(table, candidates) {
                        // A member of the string library is read on a string, through
                        // its metatable, as well as on a table: called as a method
                        // (`s:gsub(...)`), on a string.
                        let string_member = self.ir.library_table_for_type(&ValueType::String(None))
                            .is_some_and(|lib| self.table(lib).fields.contains_key(&field));
                        let receiver = match (string_member, method_callees.contains(&ExprId(expr_id))) {
                            (true, true) => ValueType::String(None),
                            (true, false) => ValueType::Union(vec![ValueType::String(None), ValueType::Table(None)]),
                            (false, _) => ValueType::Table(None),
                        };
                        narrowing_hints.entry(sym).or_default().push(receiver);
                        // A write target has no `field_range`.
                        if let Some((start, _)) = field_range
                            && self.version_holds_argument(sym, ver)
                        {
                            member_reads.entry(sym).or_default()
                                .push(MemberRead { receiver: table, read: ExprId(expr_id), field, start });
                        }
                    }
                }
                _ => {}
            }
        }

        for fa in &self.ir.field_assignments {
            if !fa.had_annotation_at_build { continue; }
            if let Some(s) = self.candidate_ref_in(fa.actual_expr, candidates)
                && let Some(expected) = self.written_field_hint(fa.root_symbol, fa.table_idx, &fa.field_name)
            {
                narrowing_hints.entry(s).or_default().push(expected);
            }
        }
        // The writes through a receiver typed by the fixpoint (a call's result), which
        // aren't `field_assignments` until it ends.
        for write in &self.deferred_field_assignments {
            if write.is_method_def || write.inline_annotation.is_some() { continue; }
            if let Some(s) = self.candidate_ref_in(write.expr_id, candidates)
                && let Some((sym, ver)) = self.deferred_write_receiver(write)
                && let Some(table_idx) = self.deferred_write_table(sym, ver, &write.field_name, write.expr_id)
                && let Some(expected) = self.written_field_hint(Some(sym), table_idx, &write.field_name)
            {
                narrowing_hints.entry(s).or_default().push(expected);
            }
        }
        for (&sym_idx, expected) in &self.ir.symbol_type_annotations {
            let sym = self.sym(sym_idx);
            for ver in &sym.versions {
                let Some(original_expr) = ver.original_type_source else { continue };
                if let Some(s) = self.candidate_ref_in(original_expr, candidates) {
                    narrowing_hints.entry(s).or_default().push(expected.clone());
                }
            }
        }
        for func in &self.ir.functions {
            for &ret_sym_idx in &func.rets {
                let sym = self.sym(ret_sym_idx);
                let SymbolIdentifier::FunctionRet(_, ret_index) = &sym.id else { continue };
                for ver in &sym.versions {
                    let Some(rhs_expr) = ver.type_source else { continue };
                    if let Some(s) = self.candidate_ref_in(rhs_expr, candidates)
                        && let Some(expected) = func.return_annotations.get(*ret_index)
                    {
                        narrowing_hints.entry(s).or_default().push(expected.clone());
                    }
                }
            }
        }

        // Candidate params that appear in a bare truthiness guard (`if p then`).
        // Uses `falsy_narrowed_symbols` (not `narrowed_symbols`) to avoid
        // numeric comparisons like `if x > 0` which also strip nil but don't
        // indicate the param itself is nilable.
        // Safety: we scan ALL scopes, not just the candidate's function scopes.
        // This is correct because SymbolIndex values are unique per file (monotonically
        // allocated from a flat `ir.symbols` vec), so a truthiness guard in one
        // function cannot accidentally match a parameter from another function.
        // Only include symbols whose truthiness test occurred before any
        // reassignment (recorded at narrowing time in `falsy_narrowed_pre_reassign`).
        // When a parameter is reassigned to a different type (e.g.
        // `value = tonumber(value)`) and then truthiness-tested (`assert(value)`),
        // the test is on the reassigned type, not the original parameter — using
        // it as nil evidence for the parameter would be incorrect and can cause
        // oscillation in the inference loop.
        let truthiness_tested: HashSet<SymbolIndex> = self.narrowing.falsy_narrowed.values()
            .flat_map(|set| set.iter())
            .filter_map(|t| match t {
                NarrowTarget::Symbol(s) => Some(*s),
                NarrowTarget::Field(..) => None,
            })
            .filter(|s| candidates.contains(s))
            .filter(|s| self.narrowing.falsy_narrowed_pre_reassign.contains(s))
            .collect();

        let mut out: HashMap<SymbolIndex, BackwardInferenceHints> = HashMap::default();
        for (s, baseline) in baseline_hints {
            let narrowing: Vec<ValueType> = narrowing_hints.remove(&s)
                .unwrap_or_default()
                .into_iter()
                .filter(|t| !matches!(t, ValueType::Any))
                .collect();
            let caller = caller_types.remove(&s).unwrap_or_default();
            // `if not param then param = default end` accepts nil, as `param or default` does.
            let used_as_or_lhs = or_lhs_params.contains(&s) || self.nil_defaulted_symbols.contains(&s);
            let member_reads = member_reads.remove(&s).unwrap_or_default();
            out.insert(s, BackwardInferenceHints {
                baseline, narrowing, caller, used_as_or_lhs, member_reads,
                passed_to_generic: passed_to_generic.contains(&s),
                compared: Vec::new(),
            });
        }

        // Promote narrowing-only params that have nilability evidence.
        // After the baseline loop above consumed entries via `narrowing_hints.remove()`,
        // only narrowing-only entries remain (params with no baseline hints).
        // When such a param was truthiness-tested (`if p then` / `p and expr`),
        // its narrowing hints become baselines and `used_as_or_lhs` is set so
        // the inferred type includes nil (e.g. `string?`), unless the hints
        // cover boolean (where falsiness ≠ nilability).
        for (s, hints) in narrowing_hints {
            if out.contains_key(&s) { continue; }
            let is_and_or_truthiness = and_lhs_params.contains(&s) || truthiness_tested.contains(&s);
            let is_or_lhs = or_lhs_params.contains(&s);
            if !is_and_or_truthiness && !is_or_lhs { continue; }
            let filtered: Vec<ValueType> = hints.into_iter()
                .filter(|t| !matches!(t, ValueType::Any))
                .collect();
            if filtered.is_empty() { continue; }
            // boolean falsy ≠ nil: `false` is falsy in Lua, so `if param then`
            // doesn't prove nilability for boolean params — only `or` LHS does.
            let hints_cover_false = filtered.iter().any(|t| {
                matches!(t, ValueType::Boolean(None) | ValueType::Boolean(Some(false)))
            });
            let has_nil_evidence = is_or_lhs || (!hints_cover_false && is_and_or_truthiness);
            let caller = caller_types.remove(&s).unwrap_or_default();
            out.insert(s, BackwardInferenceHints {
                baseline: filtered,
                narrowing: Vec::new(),
                caller,
                used_as_or_lhs: has_nil_evidence,
                member_reads: member_reads.remove(&s).unwrap_or_default(),
                passed_to_generic: passed_to_generic.contains(&s),
                compared: compared_types.remove(&s).unwrap_or_default(),
            });
        }

        out
    }

    /// The declared type of `field` a parameter written to it through the variable `root`
    /// takes: none through a union of classes, any of which may take the value, nor where
    /// it is a class's type parameter.
    fn written_field_hint(&self, root: Option<SymbolIndex>, table_idx: TableIndex, field: &str) -> Option<ValueType> {
        let expected = self.ir.declared_field(table_idx, field)?.annotation.as_ref()?;
        let through_union = root.is_some_and(|sym| self.sym(sym).versions.iter().any(|ver| {
            matches!(&ver.resolved_type, Some(ValueType::Union(members))
                if members.iter().filter(|m| matches!(m, ValueType::Table(Some(_)))).count() > 1)
        }));
        (!through_union && !self.type_contains_type_variable_deep(expected)).then(|| expected.clone())
    }

    fn candidate_ref_in(&self, expr_id: ExprId, candidates: &crate::collections::HashSet<SymbolIndex>) -> Option<SymbolIndex> {
        self.candidate_version_in(expr_id, candidates).map(|(sym, _)| sym)
    }

    /// The candidate param `expr_id` reads, and the version it reads.
    pub(super) fn candidate_version_in(&self, expr_id: ExprId, candidates: &crate::collections::HashSet<SymbolIndex>) -> Option<(SymbolIndex, usize)> {
        let mut cur = expr_id;
        loop {
            match self.expr(cur) {
                Expr::SymbolRef(sym, ver) if candidates.contains(sym) => return Some((*sym, *ver)),
                Expr::Grouped(inner)
                | Expr::StripFalsy(inner)
                | Expr::StripNil(inner) => cur = *inner,
                Expr::AssignNarrow { inner, .. } => cur = *inner,
                _ => return None,
            }
        }
    }

    fn param_symbol_resolved_type(&mut self, sym_idx: SymbolIndex) -> Option<ValueType> {
        let ver = self.sym(sym_idx).versions.first()?;
        if let Some(rt) = ver.resolved_type.clone() { return Some(rt); }
        let src = ver.type_source?;
        self.resolve_expr(src)
    }

    fn caller_types_mutually_compatible(&self, caller_types: &[ValueType]) -> bool {
        // Callers that all pass `any` agree (`intersect_pair` leaves `any` to its
        // caller). One passing `any` among typed ones still disagrees: letting it
        // agree changes which stall rounds run, leaving call results stale.
        if caller_types.iter().all(|t| matches!(t, ValueType::Any)) {
            return true;
        }
        for (i, a) in caller_types.iter().enumerate() {
            for b in &caller_types[i + 1..] {
                if intersect_pair(a, b).is_some() { continue; }
                if self.is_table_subtype(a, b) || self.is_table_subtype(b, a) { continue; }
                return false;
            }
        }
        true
    }

    /// The callee's signatures as a call site reads them. Only `candidate_positions`
    /// and params that can bind a generic are filled in: the call reads nothing
    /// else, and copying every param type made each `CreateFrame` call copy its
    /// `template` param's thousands of names.
    fn collect_backward_inference_signatures(
        &mut self,
        func_idx: FunctionIndex,
        is_method_call: bool,
        n_args: usize,
        candidate_positions: &crate::collections::HashSet<usize>,
    ) -> Vec<BackwardInferenceSignature> {
        use crate::annotations::AnnotationType;

        let called = self.ir.func(func_idx);
        let param_optional = called.param_optional.clone();
        let param_annotations = called.param_annotations.clone();
        let param_args = called.args.clone();
        let called_args_len = called.args.len();
        let is_vararg_primary = called.is_vararg;
        let primary_self_offset = if is_method_call && called_args_len > 0 { 1 } else { 0 };

        let mut out: Vec<BackwardInferenceSignature> = Vec::new();

        let primary_non_self_opts: &[bool] = param_optional.get(primary_self_offset..).unwrap_or(&[]);
        let primary_non_self_anns = param_annotations.get(primary_self_offset..);
        let is_annotated = |i: usize| -> bool {
            primary_non_self_anns
                .and_then(|a| a.get(i))
                .is_some_and(|ann| !matches!(ann, AnnotationType::Simple(s) if s.is_empty()))
        };
        let primary_required = primary_non_self_opts.iter().enumerate()
            .filter(|&(i, &opt)| !opt && is_annotated(i))
            .count();
        let primary_total = called_args_len.saturating_sub(primary_self_offset);
        let primary_arity_ok = n_args >= primary_required
            && (is_vararg_primary || n_args <= primary_total);
        if primary_arity_ok {
            let params: Vec<Option<BackwardInferenceSigParam>> = param_args.iter()
                .skip(primary_self_offset)
                .enumerate()
                .map(|(i, &sym_idx)| {
                    if !candidate_positions.contains(&i)
                        && self.sym(sym_idx).versions.first()
                            .and_then(|v| v.resolved_type.as_ref())
                            .is_some_and(|t| !strips_to_generic_binder(t))
                    {
                        return None;
                    }
                    let vt = self.param_symbol_resolved_type(sym_idx)?;
                    build_sig_param(vt).map(|p| BackwardInferenceSigParam { inferred: !is_annotated(i), ..p })
                })
                .collect();
            out.push(BackwardInferenceSignature { params });
        }

        for overload in &self.ir.func(func_idx).overloads {
            if overload.is_return_only { continue; }
            let off = if overload.params.first().is_some_and(|p| p.name == "self") { 1 } else { 0 };
            let non_self_params = &overload.params[off..];
            let required = non_self_params.iter().filter(|p| !p.optional).count();
            let total = non_self_params.len();
            if n_args < required || n_args > total { continue; }
            let params: Vec<Option<BackwardInferenceSigParam>> = non_self_params.iter().enumerate().map(|(i, p)| {
                let vt = p.typ.as_ref()?;
                if !candidate_positions.contains(&i) && !strips_to_generic_binder(vt) { return None; }
                let vt = if p.optional { ValueType::union(vt.clone(), ValueType::Nil) } else { vt.clone() };
                build_sig_param(vt)
            }).collect();
            out.push(BackwardInferenceSignature { params });
        }

        out
    }

    /// Note the classes table constructors are expected to be (`Ir::tc_expected_class`),
    /// for completion and `missing-fields`. E.g. `---@type X / local x = { field1 = 1 }`
    /// or `RegisterX({ field1 = 1 })` where the param is `@param x X`.
    pub(super) fn note_expected_constructor_classes(&mut self) {
        // Collect (class_table_idx, constructor_table_idx) pairs
        let mut tc_pairs: Vec<(TableIndex, TableIndex)> = Vec::new();
        let mut intersection_ctors: Vec<TableIndex> = Vec::new();

        // Case 1: @type X on a local variable, or on an assignment to an undeclared one
        let declared = self.ir.symbol_type_annotations.iter()
            .map(|(&sym_idx, expected_type)| (self.ir.symbols[sym_idx.val()].versions.as_slice(), expected_type));
        let written = self.ir.undeclared_written_types()
            .map(|(sym_idx, version, expected_type)| (&self.ir.symbols[sym_idx.val()].versions[version..=version], expected_type));
        for (versions, expected_type) in declared.chain(written) {
            let mut class_indices = Vec::new();
            extract_all_table_indices_from_type(expected_type, &mut class_indices);
            if class_indices.is_empty() { continue; }
            for ver in versions {
                // original_type_source holds the table constructor when type_source was overwritten by @type
                let tc_expr = ver.original_type_source.or(ver.type_source);
                let Some(tc_expr) = tc_expr else { continue };
                if tc_expr.is_external() { continue; }
                if let Expr::TableConstructor(ctor_idx) = *self.ir.expr(tc_expr) {
                    if ctor_idx.is_external() { continue; }
                    if expects_intersection(expected_type) {
                        intersection_ctors.push(ctor_idx);
                    }
                    for &class_idx in &class_indices {
                        tc_pairs.push((class_idx, ctor_idx));
                    }
                }
            }
        }

        // Case 2: Function call arguments
        for resolution in self.ir.call_resolutions.values() {
            for arg in &resolution.expected_args {
                let Some(expected_type) = &arg.expected_type else { continue };
                let mut class_indices = Vec::new();
                extract_all_table_indices_from_type(expected_type, &mut class_indices);
                if class_indices.is_empty() { continue; }
                if arg.arg_expr.is_external() { continue; }
                if let Expr::TableConstructor(ctor_idx) = *self.ir.expr(arg.arg_expr) {
                    if ctor_idx.is_external() { continue; }
                    // Argument context: a plain literal here must be a real instance
                    // of the expected class (methods required), not just match its
                    // data fields. See `Ir::tc_arg_constructors`.
                    self.ir.tc_arg_constructors.insert(ctor_idx);
                    if expects_intersection(expected_type) {
                        intersection_ctors.push(ctor_idx);
                    }
                    for &class_idx in &class_indices {
                        tc_pairs.push((class_idx, ctor_idx));
                    }
                }
            }
        }

        // Case 3: Bracket assignments on table<K, V> typed tables
        // e.g. `items[1] = { ... }` where items is `table<integer, SomeClass>`
        let parent_tables: Vec<TableIndex> = self.ir.bracket_key_fields.keys().copied().collect();
        for parent_idx in parent_tables {
            let value_type = self.ir.tables[parent_idx.val()].value_type.clone();
            let mut class_indices = Vec::new();
            if let Some(vt) = value_type.as_ref() {
                extract_all_table_indices_from_type(vt, &mut class_indices);
            }
            if class_indices.is_empty() { continue; }
            // Only if value_type is annotated (authoritative), not inferred
            if !self.ir.tables[parent_idx.val()].value_type_annotated { continue; }
            let Some(bracket_fields) = self.ir.bracket_key_fields.get(&parent_idx).cloned() else { continue };
            for (_key_expr, val_expr) in &bracket_fields {
                if val_expr.is_external() { continue; }
                if let Expr::TableConstructor(ctor_idx) = *self.ir.expr(*val_expr) {
                    if ctor_idx.is_external() { continue; }
                    for &class_idx in &class_indices {
                        tc_pairs.push((class_idx, ctor_idx));
                    }
                }
            }
        }

        // Case 4: Deferred bracket assignments (table resolved in Phase 2)
        // e.g. `local NPCs = private.Data.NPCs; NPCs[1] = { ... }` where
        // NPCs resolves to table<integer, SomeClass> after cross-file resolution.
        // The resolved table may be external (from workspace scanning), so we use
        // self.table() which routes local/external indices correctly.
        for (root_name, scope_idx, val_expr) in std::mem::take(&mut self.ir.pending_bracket_assigns) {
            let mut table_idx_opt = self.ir.find_table_for_symbol(&root_name, scope_idx);
            if table_idx_opt.is_none() {
                // Resolve field chain: for `local NPCs = ns.NPCs`, walk
                // the FieldAccess chain to find the field's annotation type,
                // which preserves Table(Some(idx)) for table<K,V> fields.
                if let Some(sym_idx) = self.ir.get_symbol(&crate::types::SymbolIdentifier::Name(root_name.clone()), scope_idx) {
                    let ver_idx = self.ir.version_for_scope(sym_idx, scope_idx);
                    if let Some(ts) = self.sym(sym_idx).versions[ver_idx].type_source {
                        table_idx_opt = self.resolve_field_access_table(ts);
                    }
                }
            }
            let Some(table_idx) = table_idx_opt else { continue };
            let value_type = self.table(table_idx).value_type.clone();
            let mut class_indices = Vec::new();
            if let Some(vt) = value_type.as_ref() {
                extract_all_table_indices_from_type(vt, &mut class_indices);
            }
            if class_indices.is_empty() { continue; }
            // For same-file tables we check value_type_annotated, but the stub blob
            // doesn't hold that flag for external tables. Instead, verify the class
            // has a name (was declared via @class).
            if !table_idx.is_external() && !self.table(table_idx).value_type_annotated {
                continue;
            }
            // Filter out external classes without a name
            if table_idx.is_external() {
                class_indices.retain(|&idx| self.table(idx).class_name.is_some());
                if class_indices.is_empty() { continue; }
            }
            if val_expr.is_external() { continue; }
            if let Expr::TableConstructor(ctor_idx) = *self.ir.expr(val_expr) {
                if ctor_idx.is_external() { continue; }
                for &class_idx in &class_indices {
                    tc_pairs.push((class_idx, ctor_idx));
                }
            }
        }

        // Case 5: Field assignments with table<K, V> type annotations
        // e.g. `AddOn.RaceIcons = { Human = { ... } }` where RaceIcons has
        // `@type table<string, RaceGender>` annotation.
        for fa in &self.ir.field_assignments {
            if fa.actual_expr.is_external() { continue; }
            let Some(field_info) = self.table(fa.table_idx).fields.get(&fa.field_name) else { continue };
            let Some(ref ann) = field_info.annotation else { continue };
            let mut class_indices = Vec::new();
            extract_all_table_indices_from_type(ann, &mut class_indices);
            if class_indices.is_empty() { continue; }
            if let Expr::TableConstructor(ctor_idx) = *self.ir.expr(fa.actual_expr) {
                if ctor_idx.is_external() { continue; }
                for &class_idx in &class_indices {
                    tc_pairs.push((class_idx, ctor_idx));
                }
            }
        }

        // Case 6: Named fields in table<K, V> typed constructors
        // e.g. `local t: table<string, SomeClass> = { Human = { ... } }`
        // The inner `{ ... }` should be checked against SomeClass.
        // Look at tc_pairs from Cases 1-5 where the "class" is a table<K,V> type
        // (has value_type pointing to a real class). Check the constructor's named
        // field values for inner table constructors.
        // NOTE: Only processes one level of nesting (tc_pairs snapshot from Cases 1-5).
        // Deeper nesting like `table<K, table<K2, SomeClass>>` is not checked.
        let existing_len = tc_pairs.len();
        for i in 0..existing_len {
            let (type_table_idx, ctor_idx) = tc_pairs[i];
            if ctor_idx.is_external() { continue; }
            let type_table = self.table(type_table_idx);
            // For local tables, require value_type_annotated. For external tables,
            // the flag is not serialized — instead verify the value class has a name.
            if !type_table_idx.is_external() && !type_table.value_type_annotated { continue; }
            let vt = type_table.value_type.clone();
            let mut value_class_indices = Vec::new();
            if let Some(vt) = vt.as_ref() {
                extract_all_table_indices_from_type(vt, &mut value_class_indices);
            }
            if value_class_indices.is_empty() { continue; }
            // Filter out external classes without a name
            if type_table_idx.is_external() {
                value_class_indices.retain(|&idx| self.table(idx).class_name.is_some());
                if value_class_indices.is_empty() { continue; }
            }
            let ctor_table = &self.ir.tables[ctor_idx.val()];
            let field_exprs: Vec<ExprId> = ctor_table.fields.values().map(|fi| fi.expr).collect();
            for expr_id in field_exprs {
                if expr_id.is_external() { continue; }
                if let Expr::TableConstructor(inner_ctor_idx) = *self.ir.expr(expr_id) {
                    if inner_ctor_idx.is_external() { continue; }
                    for &class_idx in &value_class_indices {
                        tc_pairs.push((class_idx, inner_ctor_idx));
                    }
                }
            }
        }

        // Record expected classes for each constructor (used by completions and missing-fields)
        for &(class_idx, ctor_idx) in &tc_pairs {
            self.ir.tc_expected_class.entry(ctor_idx).or_default().push(class_idx);
        }
        self.ir.tc_intersection_constructors.extend(intersection_ctors);
        // Deduplicate class lists (same class can appear from multiple code paths)
        for classes in self.ir.tc_expected_class.values_mut() {
            classes.sort_unstable();
            classes.dedup();
        }
    }

    /// Walk a FieldAccess chain to find the terminal field's annotation type.
    /// Returns `Some(table_idx)` when the annotation is `Table(Some(idx))`.
    /// This preserves `table<K,V>` info that `resolve_expr` loses (it returns
    /// `Table(None)` for cross-file field access).
    fn resolve_field_access_table(&mut self, expr_id: ExprId) -> Option<TableIndex> {
        let expr = self.ir.expr(expr_id).clone();
        match expr {
            Expr::FieldAccess { table, ref field, .. } => {
                let base_type = self.resolve_expr(table)?;
                let base_idx = extract_table_idx_from_type(&base_type)?;
                let fi = self.ir.get_field(base_idx, field)?;
                if let Some(ann) = &fi.annotation
                    && let Some(idx) = extract_table_idx_from_type(ann) {
                        return Some(idx);
                }
                // Fallback: resolve the field's expr to find its table index
                self.ir.find_table_index(fi.expr)
            }
            Expr::SymbolRef(sym_idx, ver_idx) => {
                let ver = &self.sym(sym_idx).versions[ver_idx];
                match &ver.resolved_type {
                    Some(ValueType::Table(Some(idx))) => Some(*idx),
                    _ => ver.type_source.and_then(|ts| self.ir.find_table_index(ts)),
                }
            }
            _ => None,
        }
    }

    /// Resolve a backtick string literal to a type. Supports comma-separated
    /// lists (e.g. "Tmpl1, Tmpl2") which produce an intersection type.
    fn resolve_backtick_class_name(&self, class_name: &str) -> ValueType {
        if !class_name.contains(',') {
            return self.resolve_single_class_name(class_name);
        }
        let parts: Vec<ValueType> = class_name.split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|name| self.resolve_single_class_name(name))
            // Filter out unknown templates (Any) — a typo in one template
            // shouldn't degrade the type of the others.
            .filter(|t| !matches!(t, ValueType::Any))
            .collect();
        match parts.len() {
            0 => ValueType::Any,
            1 => parts.into_iter().next().unwrap(),
            _ => ValueType::Intersection(parts),
        }
    }

    /// Resolve a single class name string to a type (primitive or class lookup).
    fn resolve_single_class_name(&self, class_name: &str) -> ValueType {
        crate::annotations::resolve_primitive_type_name(class_name)
            .or_else(|| self.ir.classes.get(class_name).copied()
                .or_else(|| self.ir.ext.classes.get(class_name).copied())
                .map(|idx| ValueType::Table(Some(idx))))
            .unwrap_or(ValueType::Any)
    }

    /// Trace through a single SymbolRef expression to find its string literal value.
    /// When a variable like `MAJOR` holds `"SomeLib-1.0"`, its type_source
    /// expression points to the original string literal in `string_literals`.
    ///
    /// Only follows one level of indirection (one SymbolRef hop). Chained
    /// assignments (`local A = "Lib"; local B = A; f(B)`) are not traced.
    fn resolve_string_literal_through_expr(&self, expr_id: &ExprId) -> Option<String> {
        let expr = self.ir.try_expr(*expr_id)?;
        match expr {
            Expr::SymbolRef(sym_idx, ver_idx) => {
                let symbol = self.sym(*sym_idx);
                let version = symbol.versions.get(*ver_idx)?;
                let type_source = version.type_source?;
                if type_source.is_external() {
                    self.ir.ext.string_literals.get(&type_source).cloned()
                } else {
                    self.ir.string_literals.get(&type_source).cloned()
                }
            }
            Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::Grouped(inner) => {
                ensure_sufficient_stack(|| self.resolve_string_literal_through_expr(inner))
            }
            Expr::AssignNarrow { inner, .. } => ensure_sufficient_stack(|| self.resolve_string_literal_through_expr(inner)),
            _ => None,
        }
    }

    /// Resolve a backtick generic argument to a type. Three-step resolution:
    /// 1. Direct string literal lookup on the expression
    /// 2. Trace through SymbolRef to find the variable's string literal value
    /// 3. Fall back to `resolve_string_type_as_class`, or `Any` for bare strings
    fn resolve_backtick_arg(&self, arg_expr_id: &ExprId, arg_type: &ValueType) -> ValueType {
        if let Some(class_name) = self.ir.string_literals.get(arg_expr_id) {
            self.resolve_backtick_class_name(class_name)
        } else if let Some(class_name) = self.resolve_string_literal_through_expr(arg_expr_id) {
            self.resolve_backtick_class_name(&class_name)
        } else if let Some(constraint) = self.backtick_type_var_constraint(arg_expr_id, arg_type) {
            // The argument is a class name bound to a constrained type variable
            // `T: C` (`@param x \`T\`` + `@generic T: C` on the enclosing function),
            // e.g. forwarding a `\`T\`` param into another `\`T\`` factory. Its value
            // is "some subclass of C", so the best static type for the constructed
            // object is `C`.
            constraint
        } else {
            // For string args that can't be resolved to a class, use Any (the backtick
            // says "type name" — if unknown, Any is better than string). For non-string
            // args (e.g. table variable passed to `T|\`T\``), preserve the original type.
            let fallback = if matches!(arg_type, ValueType::String(_)) {
                ValueType::Any
            } else {
                arg_type.clone()
            };
            self.resolve_string_type_as_class(arg_type).unwrap_or(fallback)
        }
    }

    /// When a backtick argument is a reference to a parameter whose type is a
    /// type variable constrained to a class (`@param x \`T\`` + `@generic T: C`),
    /// return that class constraint `C`. See `Ir::type_var_class_constraint_for_param`.
    fn backtick_type_var_constraint(&self, arg_expr_id: &ExprId, arg_type: &ValueType) -> Option<ValueType> {
        let ValueType::TypeVariable(name) = arg_type else { return None; };
        let Expr::SymbolRef(sym_idx, _) = self.expr(*arg_expr_id) else { return None; };
        self.ir.type_var_class_constraint_for_param(*sym_idx, name)
    }

    fn resolve_string_type_as_class(&self, vt: &ValueType) -> Option<ValueType> {
        match vt {
            ValueType::String(Some(val)) => {
                match self.resolve_single_class_name(val) {
                    ValueType::Any => None,
                    resolved => Some(resolved),
                }
            }
            ValueType::Union(members) => {
                let resolved: Vec<ValueType> = members.iter().map(|m| {
                    self.resolve_string_type_as_class(m).unwrap_or_else(|| m.clone())
                }).collect();
                if resolved.iter().zip(members.iter()).all(|(r, m)| r == m) {
                    None
                } else {
                    Some(ValueType::make_union(resolved))
                }
            }
            _ => None,
        }
    }

    /// Look up a global function by name. Returns `ValueType::Function(Some(_))`
    /// if the name resolves to a function in scope 0 (file-level or external stubs).
    fn resolve_global_function_type(&self, name: &str) -> Option<ValueType> {
        let id = SymbolIdentifier::Name(name.to_string());
        let scope0 = ScopeIndex::from(0);
        let sym_idx = self.ir.get_symbol(&id, scope0)?;
        let sym = self.sym(sym_idx);
        let vt = sym.versions.last()?.resolved_type.as_ref()?;
        match vt {
            ValueType::Function(Some(_)) => Some(vt.clone()),
            _ => None,
        }
    }

    /// Resolve the context type parameter of `expression<C, R>` to table indices.
    /// `receiver_table_idx` is the table index of the method receiver (for resolving `self`).
    /// Supports simple class names, `self`, and intersection types (`C1 & C2`).
    ///
    /// Returns `(tables, incomplete)`. `incomplete` is set when a `self` or generic
    /// type-parameter member of the context couldn't be bound to a concrete table —
    /// e.g. `expression<T & Builtins, R>` where the receiver's `T` binding is lost
    /// (cross-file inference gap). In that case `Builtins` still resolves, so hover
    /// and completion work on the part we know, but the caller must NOT emit
    /// `undefined-field` for names in the string: the missing member could supply
    /// them, and flagging would be a false positive. Mirrors how unresolved generics
    /// are skipped elsewhere (e.g. parameterized-alias constraint checking).
    fn resolve_expression_tables(
        &self,
        class_ann: &crate::annotations::AnnotationType,
        receiver_table_idx: Option<TableIndex>,
        class_type_param_subs: &HashMap<String, ValueType>,
    ) -> (Vec<TableIndex>, bool) {
        match class_ann {
            crate::annotations::AnnotationType::Simple(name) => {
                if name == "self" {
                    let tables: Vec<TableIndex> = receiver_table_idx.into_iter().collect();
                    let incomplete = tables.is_empty();
                    (tables, incomplete)
                } else if let Some(sub) = class_type_param_subs.get(name.as_str()) {
                    // The context type references a class generic type param (e.g.
                    // `expression<T & Builtins, R>` on a method of `Mgr<T>`). Resolve
                    // `T` through the receiver's binding so the substituted class's
                    // fields are visible inside the expression string.
                    let tables = collect_table_indices(sub);
                    let incomplete = tables.is_empty();
                    (tables, incomplete)
                } else if let Some(idx) = self.ir.classes.get(name.as_str()).copied()
                    .or_else(|| self.ir.ext.classes.get(name.as_str()).copied())
                {
                    (vec![idx], false)
                } else {
                    // A name that isn't `self`, a bound type param, or a known class.
                    // It's almost always an unbound generic type parameter whose
                    // receiver binding was lost (the class declares it but the call
                    // site couldn't resolve the concrete argument). Treat the context
                    // as incomplete rather than reporting every field as undefined.
                    (Vec::new(), true)
                }
            }
            crate::annotations::AnnotationType::Intersection(parts) => {
                let mut tables = Vec::new();
                let mut incomplete = false;
                for part in parts {
                    let (part_tables, part_incomplete) =
                        ensure_sufficient_stack(|| self.resolve_expression_tables(part, receiver_table_idx, class_type_param_subs));
                    tables.extend(part_tables);
                    incomplete |= part_incomplete;
                }
                (tables, incomplete)
            }
            _ => (Vec::new(), false),
        }
    }
}

// ── Free functions ───────────────────────────────────────────────────────────

fn collect_table_indices(vt: &ValueType) -> Vec<TableIndex> {
    match vt {
        ValueType::Table(Some(idx)) => vec![*idx],
        ValueType::Intersection(parts) | ValueType::Union(parts) => {
            parts.iter().flat_map(collect_table_indices).collect()
        }
        _ => Vec::new(),
    }
}

fn build_sig_param(vt: ValueType) -> Option<BackwardInferenceSigParam> {
    if vt.contains_nil() {
        let stripped = vt.strip_nil();
        if matches!(&stripped, ValueType::Union(m) if m.is_empty()) {
            return None;
        }
        Some(BackwardInferenceSigParam { ty: stripped, optional: true, inferred: false })
    } else {
        Some(BackwardInferenceSigParam { ty: vt, optional: false, inferred: false })
    }
}

/// Whether `build_sig_param(vt)` can be a type the backward-inference call site
/// binds a generic through: a `TypeVariable`, or a class table whose value type
/// may be one. Stripping `nil` leaves a union unless every other member is the
/// same type.
fn strips_to_generic_binder(vt: &ValueType) -> bool {
    fn lone_member<'a>(t: &'a ValueType, lone: &mut Option<&'a ValueType>) -> bool {
        match t {
            ValueType::Union(members) => members.iter().all(|m| lone_member(m, lone)),
            ValueType::Nil => true,
            t => match lone {
                Some(l) => *l == t,
                None => {
                    *lone = Some(t);
                    true
                }
            },
        }
    }
    let mut lone = None;
    lone_member(vt, &mut lone)
        && lone.is_some_and(|t| matches!(t, ValueType::TypeVariable(_) | ValueType::Table(Some(_))))
}

struct BackwardInferenceSignature {
    params: Vec<Option<BackwardInferenceSigParam>>,
}

struct BackwardInferenceSigParam {
    ty: ValueType,
    optional: bool,
    /// The type is what backward inference gave an unannotated parameter (in this
    /// file, or its defining file through the signature harvest): an optional one
    /// accepts nil as much as `ty`.
    inferred: bool,
}

/// `vt` without the intersection members that are generics a call left unbound
/// (`unbound`): `Button & T1` is `Button`. `None` when one stands alone (`T1`,
/// `T1 | string`) or nothing else is left in its intersection (`T & Tp`).
fn without_unbound_members(vt: &ValueType, unbound: &[&str]) -> Option<ValueType> {
    let is_unbound = |t: &ValueType| matches!(t, ValueType::TypeVariable(name) if unbound.iter().any(|u| type_variable_mentions(name, u)));
    match vt {
        ValueType::Intersection(members) => {
            let mut kept: Vec<ValueType> = members.iter().filter(|m| !is_unbound(m)).cloned().collect();
            if kept.iter().any(|m| unbound.iter().any(|name| m.mentions_type_variable(name))) {
                return None;
            }
            match kept.len() {
                0 => None,
                1 => kept.pop(),
                _ => Some(ValueType::Intersection(kept)),
            }
        }
        ValueType::Union(members) => {
            let members = members.iter().map(|m| without_unbound_members(m, unbound)).collect::<Option<Vec<_>>>()?;
            Some(ValueType::make_union(members))
        }
        other if unbound.iter().any(|name| other.mentions_type_variable(name)) => None,
        other => Some(other.clone()),
    }
}

struct BackwardInferenceHints {
    baseline: Vec<ValueType>,
    narrowing: Vec<ValueType>,
    caller: Vec<ValueType>,
    /// The parameter appeared as the LHS of an `or` expression (`param or default`),
    /// which is the standard Lua idiom for optional/default parameters. This means
    /// the parameter can be nil at runtime, so the inferred type should include nil.
    used_as_or_lhs: bool,
    /// The members the body reads on the argument.
    member_reads: Vec<MemberRead>,
    /// A call passes the argument where a generic parameter binds to it
    /// (`table.insert(list, param)`, `Mixin(param, M)`): its type can follow it
    /// into the call's result or another argument.
    passed_to_generic: bool,
    /// For a type only guarded uses give (`if p then p.x end`), the literals the
    /// body compares the parameter with (`p == "A"`): values it holds besides.
    compared: Vec<ValueType>,
}

/// A read of a member on a candidate param (`pin:OnReleased()`).
struct MemberRead {
    /// The receiver expression (`pin`).
    receiver: ExprId,
    /// The read itself, a `FieldAccess`.
    read: ExprId,
    field: String,
    /// The start of the member's name.
    start: u32,
}

impl BackwardInferenceSignature {
    fn param_at(&self, arg_i: usize) -> Option<&BackwardInferenceSigParam> {
        self.params.get(arg_i).and_then(|p| p.as_ref())
    }
}

/// Whether the value a name reference (`name_ref`) reads goes on past the
/// expression reading it — to an assignment, a constructor entry (whose `[key]`
/// types the table's keys), a return or loop iterator — directly or through
/// parentheses and an operand of `or` / `and` that can be the result. A member
/// access on it, a call of or with it, a comparison, another operator, a test or
/// an index key keeps it where it is.
fn read_value_escapes(name_ref: crate::syntax::SyntaxNode<'_>) -> bool {
    use crate::syntax::{NodeOrToken, SyntaxKind};
    let mut child = name_ref;
    while let Some(parent) = child.parent() {
        match parent.kind() {
            SyntaxKind::GroupedExpression => {}
            SyntaxKind::BinaryExpression => {
                let op = parent.children_with_tokens().find_map(|c| match c {
                    NodeOrToken::Token(t) if !t.kind().is_trivia() => Some(t.kind()),
                    _ => None,
                });
                let is_lhs = parent.children().next().is_some_and(|lhs| lhs.text_range() == child.text_range());
                // `x or y` is either operand; `x and y` is `y` when `x` is truthy.
                match op {
                    Some(SyntaxKind::OrKeyword) => {}
                    Some(SyntaxKind::AndKeyword) if !is_lhs => {}
                    _ => return false,
                }
            }
            SyntaxKind::ExpressionList => return !matches!(
                parent.parent().map(|p| p.kind()),
                Some(SyntaxKind::FunctionCall | SyntaxKind::MethodCall | SyntaxKind::ArgumentList)
            ),
            SyntaxKind::DotAccess | SyntaxKind::MethodCall | SyntaxKind::BracketAccess | SyntaxKind::FunctionCall
            | SyntaxKind::ArgumentList | SyntaxKind::UnaryExpression | SyntaxKind::Condition
            | SyntaxKind::RepeatUntilLoop => return false,
            _ => return true,
        }
        child = parent;
    }
    true
}

fn record_hint(
    baseline: &mut crate::collections::HashMap<SymbolIndex, Vec<ValueType>>,
    narrowing: &mut crate::collections::HashMap<SymbolIndex, Vec<ValueType>>,
    conditional: bool,
    sym: SymbolIndex,
    vt: ValueType,
) {
    if conditional {
        narrowing.entry(sym).or_default().push(vt);
    } else {
        baseline.entry(sym).or_default().push(vt);
    }
}

fn intersect_hints(
    hints: &[ValueType],
    is_subtype: &dyn Fn(&ValueType, &ValueType) -> bool,
) -> Option<ValueType> {
    let mut iter = hints.iter();
    let mut acc = iter.next()?.clone();
    for h in iter {
        acc = intersect_pair_impl(&acc, h, is_subtype)?;
    }
    Some(acc)
}

pub(super) fn intersect_pair(a: &ValueType, b: &ValueType) -> Option<ValueType> {
    intersect_pair_impl(a, b, &|_, _| false)
}

fn intersect_pair_impl(
    a: &ValueType,
    b: &ValueType,
    is_subtype: &dyn Fn(&ValueType, &ValueType) -> bool,
) -> Option<ValueType> {
    if matches!(a, ValueType::Any) || matches!(b, ValueType::Any) {
        return None;
    }
    if a == b { return Some(a.clone()); }
    let split = |t: &ValueType| -> Vec<ValueType> {
        match t {
            ValueType::Union(members) => members.clone(),
            other => vec![other.clone()],
        }
    };
    let assignable_or_subtype = |m: &ValueType, target: &ValueType| -> bool {
        m.is_assignable_to(target) || is_subtype(m, target)
    };
    let keep: Vec<ValueType> = split(a).into_iter()
        .filter(|m| assignable_or_subtype(m, b))
        .collect();
    if !keep.is_empty() {
        return Some(ValueType::make_union(keep));
    }
    let keep: Vec<ValueType> = split(b).into_iter()
        .filter(|m| assignable_or_subtype(m, a))
        .collect();
    if !keep.is_empty() {
        return Some(ValueType::make_union(keep));
    }
    None
}

fn extract_table_idx_from_type(vt: &ValueType) -> Option<TableIndex> {
    match vt {
        ValueType::Table(Some(idx)) => Some(*idx),
        ValueType::Union(parts) => parts.iter().find_map(extract_table_idx_from_type),
        _ => None,
    }
}

fn extract_all_table_indices_from_type(vt: &ValueType, out: &mut Vec<TableIndex>) {
    match vt {
        ValueType::Table(Some(idx)) => out.push(*idx),
        ValueType::Union(parts) | ValueType::Intersection(parts) => {
            for p in parts {
                extract_all_table_indices_from_type(p, out);
            }
        }
        _ => {}
    }
}

/// Whether a constructor expected to be `vt` must satisfy every class in it: `vt`
/// is an intersection (or an optional one, `(A & B)?`).
fn expects_intersection(vt: &ValueType) -> bool {
    match vt {
        ValueType::Intersection(_) => true,
        ValueType::Union(parts) => {
            let mut non_nil = parts.iter().filter(|p| !matches!(p, ValueType::Nil));
            matches!((non_nil.next(), non_nil.next()), (Some(ValueType::Intersection(_)), None))
        }
        _ => false,
    }
}

/// Whether a parameter of type `t` names the argument's string literal `actual`
/// (`None` for an argument that isn't one) among its string-literal members —
/// ignoring case where the game does — or `None` when `t` names no literals to
/// tell overloads apart by. Its number-literal members name a number literal
/// argument `number` by value, and tell nothing apart for any other argument.
fn param_names_literal(t: &ValueType, actual: Option<&str>, number: Option<&str>) -> Option<bool> {
    match t {
        ValueType::String(Some(expected)) => Some(actual == Some(expected.as_str())),
        ValueType::NumberLiteral(expected) => {
            number.map(|number| super::resolve::number_literals_equal(number, expected))
        }
        ValueType::CaseInsensitive(_) => {
            Some(actual.is_some_and(|actual| ValueType::String(Some(actual.to_string())).is_assignable_to(t)))
        }
        ValueType::Union(types) => {
            let mut named = types.iter().filter_map(|m| param_names_literal(m, actual, number)).peekable();
            named.peek()?;
            Some(named.any(|b| b))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A signature param skipped as unable to bind a generic must never be one
    /// once `build_sig_param` strips its `nil`.
    #[test]
    fn skipped_signature_params_never_bind_generics() {
        let t = || ValueType::TypeVariable("T".into());
        let class = || ValueType::Table(Some(TableIndex(7)));
        let frame = || ValueType::String(Some("Frame".into()));
        let cases = [
            t(),
            class(),
            ValueType::union(t(), ValueType::Nil),
            ValueType::Union(vec![t(), t(), ValueType::Nil]),
            ValueType::Union(vec![ValueType::Union(vec![class(), ValueType::Nil]), ValueType::Nil]),
            ValueType::Union(vec![class(), ValueType::Table(None), ValueType::Nil]),
            ValueType::Union(vec![t(), ValueType::secret_of(t()), ValueType::Nil]),
            ValueType::Union(vec![t(), ValueType::Any, ValueType::Nil]),
            // `CreateFrame`'s `template?: \`Tp\` | Template`.
            ValueType::Union(vec![t(), frame(), ValueType::String(Some("Button".into())), ValueType::Nil]),
            ValueType::Union(vec![t(), frame()]),
            ValueType::Nil,
            ValueType::Union(vec![]),
            ValueType::Any,
            ValueType::Table(None),
            frame(),
        ];
        for vt in cases {
            let binds = build_sig_param(vt.clone())
                .is_some_and(|p| matches!(p.ty, ValueType::TypeVariable(_) | ValueType::Table(Some(_))));
            assert!(!binds || strips_to_generic_binder(&vt), "skipped a binder: {vt:?}");
        }
        let template = ValueType::Union(vec![t(), frame(), ValueType::String(Some("Button".into())), ValueType::Nil]);
        assert!(!strips_to_generic_binder(&template));
    }
}
