use super::*;
use crate::syntax::stack::ensure_sufficient_stack;

/// Union the resolved types of every `FunctionRet` symbol in `rets` whose
/// slot index matches `slot`. Returns `None` when no matching symbols exist
/// for that slot or none have resolved yet. When some return branches are
/// resolved and others are not, `Any` is unioned into the result to represent
/// the unknown contribution — this prevents a misleading partial type (e.g.
/// `nil` when the function also has an unresolved non-nil return) while still
/// preserving the resolved branches for callers like `infer_tail_call_returns`.
///
/// Each `return` statement registers its own `FunctionRet` symbol at the
/// scope it lives in, so a function with branched returns has multiple
/// symbols sharing the same `(func_idx, slot)` id. The call-site resolver
/// in `resolve.rs` and `dedup_return_types` (below) both walk `func.rets`
/// to collect every contribution.
pub fn return_type_at_slot(ir: &Ir, rets: &[SymbolIndex], slot: usize) -> Option<ValueType> {
    let mut acc: Option<ValueType> = None;
    let mut any_unresolved = false;
    for &sym_idx in rets {
        if let SymbolIdentifier::FunctionRet(_, idx) = &ir.sym(sym_idx).id {
            if *idx != slot { continue; }
            if let Some(vt) = ir.sym(sym_idx).versions.first()
                .and_then(|v| v.resolved_type.as_ref())
            {
                acc = Some(match acc.take() {
                    Some(prev) => ir.dedupe_union_tables(ValueType::make_union(vec![prev, vt.clone()])),
                    None => vt.clone(),
                });
            } else {
                any_unresolved = true;
            }
        }
    }
    // Mixed case: some return branches resolved but others are still
    // unresolved. Union Any into the accumulated type to represent the
    // unknown contribution — this avoids silently dropping unresolved
    // branches (which would produce a misleading partial type like `nil`
    // when the function also returns an unresolved value) while still
    // preserving resolved contributions for downstream callers.
    // When ALL returns are unresolved, acc stays None — preserving the
    // "no type info" semantics that unknown-type diagnostics rely on.
    if any_unresolved && let Some(prev) = acc {
        acc = Some(ir.dedupe_union_tables(ValueType::make_union(vec![prev, ValueType::Any])));
    }
    acc
}

/// Query-time variant of `return_type_at_slot` used by `resolve_expr_type_impl`.
/// Unions all resolved FunctionRets at the given slot but does NOT add `Any`
/// for unresolved entries. When there is at least one concrete (non-call,
/// non-Any) return at this slot, `Any`-typed FunctionCall returns are
/// skipped — they are artifacts of circular fixpoint resolution in
/// recursive/mutually-recursive functions. When ALL returns are calls, none
/// are skipped (the `Any` is legitimate, e.g. a wrapper function).
///
/// Not used by `dedup_return_types` (hover/signature formatting) because
/// filtering `Any`-typed call returns there can incorrectly drop legitimate
/// `Any` from non-circular calls (e.g. `return tremove(tbl)`).
fn query_return_type_at_slot(ir: &Ir, rets: &[SymbolIndex], slot: usize) -> Option<ValueType> {
    let slot_rets: Vec<_> = rets.iter().filter_map(|&sym_idx| {
        let SymbolIdentifier::FunctionRet(_, idx) = &ir.sym(sym_idx).id else { return None };
        if *idx != slot { return None; }
        let ver = ir.sym(sym_idx).versions.first()?;
        let is_call = ver.type_source
            .is_some_and(|ts| matches!(ir.expr(ts), Expr::FunctionCall { .. }));
        Some((sym_idx, is_call))
    }).collect();

    let has_concrete_non_call = slot_rets.iter().any(|&(sym_idx, is_call)| {
        !is_call && ir.sym(sym_idx).versions.first()
            .and_then(|v| v.resolved_type.as_ref())
            .is_some_and(|vt| !matches!(vt, ValueType::Any))
    });

    let mut acc: Option<ValueType> = None;
    for &(sym_idx, is_call) in &slot_rets {
        if let Some(vt) = ir.sym(sym_idx).versions.first()
            .and_then(|v| v.resolved_type.as_ref())
        {
            if has_concrete_non_call && is_call && matches!(vt, ValueType::Any) {
                continue;
            }
            acc = Some(match acc.take() {
                Some(prev) => ir.dedupe_union_tables(ValueType::make_union(vec![prev, vt.clone()])),
                None => vt.clone(),
            });
        }
    }
    acc
}

/// Whether a table with this `(key_type, is_explicit_map)` renders and behaves
/// as a map (`table<K, V>`) rather than an array (`V[]`). Single source of truth
/// for the array-vs-map decision, shared by the type formatters and the
/// cross-file deferred lift (which uses it to decide whether to carry the key on
/// an inline `TableShape` container). A table is a map iff it was explicitly
/// annotated `table<K, V>`, or its key type is a non-`Number` type; a `Number` or
/// absent key without an explicit annotation is an array (integer-indexed).
pub(crate) fn table_is_map(key_type: Option<&ValueType>, is_explicit_map: bool) -> bool {
    match key_type {
        None => false,
        Some(ValueType::Number) => is_explicit_map,
        Some(_) => true,
    }
}

/// Render an array (`V[]`) or map (`table<K, V>`) from its element types, using
/// `fmt` to format each element type. The array-vs-map choice goes through
/// [`table_is_map`]; array-element parenthesization is decided *structurally*
/// ([`array_element_needs_parens`]), so every call site agrees byte-for-byte
/// rather than each re-deriving the rule.
pub(crate) fn render_array_or_map(
    key: Option<&ValueType>,
    val: &ValueType,
    is_explicit_map: bool,
    mut fmt: impl FnMut(&ValueType) -> String,
) -> String {
    let val_str = fmt(val);
    if table_is_map(key, is_explicit_map) {
        // `table_is_map` returns true only for a `Some` key.
        let key_str = fmt(key.expect("table_is_map implies a key"));
        format!("table<{}, {}>", key_str, val_str)
    } else if array_element_needs_parens(val) {
        format!("({})[]", val_str)
    } else {
        format!("{}[]", val_str)
    }
}

/// The elements of a table that has named fields too, as a member of its shape:
/// `[string]: number`.
fn render_elements(key: &ValueType, val: &ValueType, mut fmt: impl FnMut(&ValueType) -> String) -> String {
    let key = fmt(key);
    format!("[{key}]: {}", fmt(val))
}

/// Whether an array's element type is parenthesized before `[]`: a union or
/// intersection, and a signature, so `(fun(): string)[]` doesn't read as a
/// function returning `string[]`.
fn array_element_needs_parens(val: &ValueType) -> bool {
    match val {
        // Shown as its literals (`"A" | "B"`), a union when there are several.
        ValueType::CaseInsensitive(inner) => array_element_needs_parens(inner),
        _ => matches!(val, ValueType::Union(_) | ValueType::Intersection(_)
            | ValueType::Function(Some(_)) | ValueType::FunctionSig(_)),
    }
}

/// Deduplicate `func.rets` by return position and union the resolved types.
/// Multiple `return` statements in different scopes create separate symbols for
/// the same position in `func.rets`. This function groups them by index and
/// returns one type per position (the union of all matching symbols' types).
pub fn dedup_return_types(ir: &Ir, rets: &[SymbolIndex]) -> Vec<Option<ValueType>> {
    let mut by_index: BTreeMap<usize, Option<ValueType>> = BTreeMap::new();
    for &sym_idx in rets {
        if let SymbolIdentifier::FunctionRet(_, index) = &ir.sym(sym_idx).id {
            by_index.entry(*index).or_insert(None);
        }
    }
    for slot in by_index.keys().copied().collect::<Vec<_>>() {
        let vt = return_type_at_slot(ir, rets, slot);
        by_index.insert(slot, vt);
    }
    by_index.into_values().collect()
}

/// The per-slot return types `func`'s body gives it, as its definition displays them
/// ([`AnalysisResult::inferred_return_types`]): the union across its synthesized
/// return-only overloads when it has them, else each slot's returns, made optional by
/// an implicit `nil` return.
pub fn inferred_return_types(ir: &Ir, func: &Function) -> Vec<ValueType> {
    let return_only: Vec<&ResolvedOverload> = func.overloads.iter()
        .filter(|o| o.is_return_only).collect();
    if !return_only.is_empty() {
        return AnalysisResult::return_only_overload_summary(&return_only);
    }
    let implicit_nil = func.implicit_nil_return;
    dedup_return_types(ir, &func.rets).into_iter().map(|rt| match rt {
        Some(rt) => {
            if implicit_nil && !rt.contains_nil() && !matches!(rt, ValueType::Any) {
                ValueType::make_union(vec![rt, ValueType::Nil])
            } else {
                rt
            }
        }
        None => ValueType::Any,
    }).collect()
}

/// Maximum recursion depth for read-only expression resolution, the fixpoint's.
const MAX_QUERY_RESOLVE_DEPTH: usize = crate::analysis::MAX_RESOLVE_DEPTH;

/// Refine an `Any`-annotated field to the concrete type(s) of its own assignment
/// expressions, appending them to `out`. An `Any` field annotation is a
/// placeholder — a scan-injected existence-only self-field (`self.x =
/// LibStub(..):New()`, whose chained RHS the coarse workspace scan can't type),
/// or an `Any` inherited from a parent class — so the field's real type is
/// whatever its `expr`/`extra_exprs` resolve to, by the rule the fixpoint's
/// `resolve_field_access` shares ([`crate::analysis::AnyFieldWrites`]). Returns
/// whether that is more than `any`.
///
/// Single source of truth for the two query-side `Any`-field callers:
/// `resolve_expr_type_impl` (passes the live `visited`/`depth`) and
/// `AnalysisResult::refine_any_field_type` (passes a fresh set at depth 0).
fn refine_any_field_exprs(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    fi: &FieldInfo,
    out: &mut Vec<ValueType>,
    visited: &mut HashSet<ExprId>,
    depth: usize,
) -> bool {
    let mut writes = crate::analysis::AnyFieldWrites::for_field(fi.scan_inferred(), &fi.extra_exprs);
    for eid in std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()) {
        writes.add(ir, eid, resolve_expr_type_impl(ir, resolved_expr_cache, eid, visited, depth + 1));
    }
    let types = writes.into_types();
    let refined = types.iter().any(|vt| !matches!(vt, ValueType::Any));
    for vt in types {
        if !out.contains(&vt) { out.push(vt); }
    }
    refined
}

/// Query-side (read-only) entry to the shared [`crate::analysis::enriched_class_field`]
/// rule: enrich a self-field's concrete class annotation from its own local
/// assignments (`AceDB:New`'s generic binding, carried only in the defining file).
/// Resolves each expr through the read-only `resolve_expr_type_impl`; the fixpoint
/// resolver resolves them with `Analysis::resolve_expr`.
fn enrich_class_field_from_local(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    fi: &FieldInfo,
    ann: &ValueType,
    visited: &mut HashSet<ExprId>,
    depth: usize,
) -> Option<ValueType> {
    let exprs = std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied());
    let writes = crate::analysis::local_class_field_writes(ann, exprs, |e| {
        resolve_expr_type_impl(ir, resolved_expr_cache, e, visited, depth + 1)
    });
    crate::analysis::enriched_class_field(ann, &writes, ir)
}

/// The read-only `Analysis::assigned_non_nil`: whether the value an
/// `Expr::AssignNarrow` records is non-nil, on every path of an if-chain's merge.
/// Each path gets its own copy of `visited`, so a sub-expression two paths
/// share isn't taken for a cycle in the second.
fn assigned_non_nil(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    rhs: ExprId,
    visited: &mut HashSet<ExprId>,
    depth: usize,
) -> bool {
    if let Expr::BranchMerge(paths) = ir.expr(rhs) {
        return paths.iter()
            .all(|&path| ensure_sufficient_stack(|| assigned_non_nil(ir, resolved_expr_cache, path, &mut visited.clone(), depth + 1)));
    }
    resolve_expr_type_impl(ir, resolved_expr_cache, rhs, visited, depth)
        .is_some_and(|t| !t.contains_nil())
}

/// Shared implementation for read-only expression type resolution.
/// Both `Analysis::resolve_expr_type` and `AnalysisResult::resolve_expr_type` delegate here.
pub(crate) fn resolve_expr_type_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    expr_id: ExprId,
    visited: &mut HashSet<ExprId>,
    depth: usize,
) -> Option<ValueType> {
    let mut result = crate::syntax::stack::ensure_sufficient_stack(|| {
        resolve_expr_type_uncleared(ir, resolved_expr_cache, expr_id, visited, depth)
    })?;
    if ir.secret_context_regions.is_empty() || (!result.has_secret() && !result.contains_nil()) {
        return Some(result);
    }
    // Mirror the fixpoint: a guard clearing a call's or a struct field's
    // predicates unwraps its secrecy, and one proving a call's precondition
    // drops the nil its failure would return (`secret_context.rs`). Only a call
    // can lose a nil, and only a secret can be unwrapped, so each check runs
    // solely where its result could change the type.
    let has_secret = result.has_secret();
    let cleared = match ir.expr(expr_id) {
        Expr::FunctionCall { func, args, call_range, is_method_call, .. } => {
            let callee = resolve_expr_type_impl(ir, resolved_expr_cache, *func, &mut HashSet::default(), depth + 1)
                .map(ValueType::into_strip_opaque);
            match callee {
                Some(ValueType::Function(Some(func_idx))) => {
                    if result.contains_nil() && ir.call_preconditions_satisfied(func_idx, args, call_range.0, *is_method_call) {
                        result = result.strip_nil();
                    }
                    has_secret && ir.call_secrecy_cleared(func_idx, args, call_range.0, *is_method_call)
                }
                _ => false,
            }
        }
        Expr::FieldAccess { table, field_range: Some((start, _)), .. } if has_secret => {
            resolve_expr_type_impl(ir, resolved_expr_cache, *table, &mut HashSet::default(), depth + 1)
                .is_some_and(|receiver| ir.field_secrecy_cleared(&receiver, *table, *start))
        }
        _ => false,
    };
    Some(if cleared { result.strip_secret() } else { result })
}

fn resolve_expr_type_uncleared(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    expr_id: ExprId,
    visited: &mut HashSet<ExprId>,
    depth: usize,
) -> Option<ValueType> {
    // Check Phase 2 resolve cache first — builder chains (@builds-field / @built-name /
    // @return self) are resolved during the fixpoint loop and the result is cached here.
    // The read-only resolver can't replicate the mutable table-cloning logic, so we
    // rely on the cached result for these expressions.
    if let Some(cached) = resolved_expr_cache.get(expr_id.val()).and_then(|v| v.as_ref()) {
        return Some(cached.clone());
    }
    // Depth limit: the fixpoint's (`MAX_RESOLVE_DEPTH`).
    if depth >= MAX_QUERY_RESOLVE_DEPTH {
        return None;
    }
    // External exprs (>= EXT_BASE) are immutable/shared and can legitimately appear
    // multiple times in method chains (e.g. repeated :AddField() calls on the same class).
    // Only track local exprs for cycle detection.
    if !expr_id.is_external() && !visited.insert(expr_id) {
        return None;
    }
    match ir.expr(expr_id) {
        Expr::Literal(vt) => Some(vt.clone()),
        Expr::SymbolRef(sym_idx, ver_idx) => {
            let sym = ir.sym(*sym_idx);
            sym.versions[*ver_idx].resolved_type.clone()
        }
        Expr::FunctionDef(func_idx) => {
            Some(ValueType::Function(Some(*func_idx)))
        }
        Expr::TableConstructor(table_idx) => {
            Some(ValueType::Table(Some(*table_idx)))
        }
        Expr::Grouped(inner) => resolve_expr_type_impl(ir, resolved_expr_cache, *inner, visited, depth + 1),
        Expr::BinaryOp { op, lhs, rhs } => {
            let (op, lhs, rhs) = (*op, *lhs, *rhs);
            let lhs_type = resolve_expr_type_impl(ir, resolved_expr_cache, lhs, visited, depth + 1);
            let rhs_type = resolve_expr_type_impl(ir, resolved_expr_cache, rhs, visited, depth + 1);
            match (lhs_type, rhs_type) {
                (Some(l), Some(r)) => crate::analysis::resolve::resolve_binary_op_standalone(op, l, r),
                (Some(ref t), None) | (None, Some(ref t))
                    if op.is_arithmetic() && t.decays_to_number() => Some(ValueType::Number),
                (Some(ref t), None) | (None, Some(ref t))
                    if op == Operator::Concatenate && t.concat_yields_string() => Some(ValueType::String(None)),
                _ if op.is_comparison() => Some(ValueType::Boolean(None)),
                _ => None,
            }
        }
        Expr::UnaryOp { op, operand } => {
            let (op, operand) = (*op, *operand);
            let operand_type = resolve_expr_type_impl(ir, resolved_expr_cache, operand, visited, depth + 1)?;
            let plain = match op {
                Operator::Not => Some(ValueType::Boolean(None)),
                Operator::Subtract => operand_type.strip_secret().strip_opaque().decays_to_number().then_some(ValueType::Number),
                Operator::ArrayLength => Some(ValueType::Number),
                _ => None,
            };
            crate::analysis::resolve::apply_unary_secrecy(op, &operand_type, plain)
        }
        Expr::FieldAccess { table, field, .. } => {
            if let Some(bound) = ir.bound_field_reads.get(&expr_id) {
                return Some(bound.clone());
            }
            let table_type = resolve_expr_type_impl(ir, resolved_expr_cache, *table, visited, depth + 1)?;
            let ty = resolve_field_type_of(ir, resolved_expr_cache, table_type, field, visited, depth)?;
            Some(match ir.assigned_method_callees.get(&expr_id) {
                Some(&rhs) => crate::analysis::declared_over_written(ty, || resolve_expr_type_impl(ir, resolved_expr_cache, rhs, visited, depth + 1)),
                None => ty,
            })
        }
        Expr::FunctionCall { func, ret_index, .. } => {
            let func = *func;
            let ret_index = *ret_index;
            let func_type = resolve_expr_type_impl(ir, resolved_expr_cache, func, visited, depth + 1)?;
            let func_type = func_type.into_strip_opaque();
            let func_idx = match func_type {
                ValueType::Function(Some(idx)) => idx,
                ValueType::Table(Some(table_idx)) => {
                    ir.table(table_idx).call_func?
                }
                _ => return None,
            };
            let func_info = ir.func(func_idx);
            // Handle @return self
            if func_info.returns_self && ret_index == 0
                && let Expr::FieldAccess { table: receiver_expr, .. } = ir.expr(func).clone()
                    && let Some(rt) = resolve_expr_type_impl(ir, resolved_expr_cache, receiver_expr, visited, depth + 1) {
                        return Some(rt);
                    }
            // Handle @return built: return the accumulated built_table from the receiver
            if func_info.returns_built && ret_index == 0
                && let Expr::FieldAccess { table: receiver_expr, .. } = ir.expr(func).clone()
                    && let Some(ValueType::Table(Some(recv_idx))) = resolve_expr_type_impl(ir, resolved_expr_cache, receiver_expr, visited, depth + 1) {
                        if let Some(built_idx) = ir.table(recv_idx).built_table {
                            return Some(ValueType::Table(Some(built_idx)));
                        }
                        return Some(ValueType::Table(None));
                    }
            let ty = query_return_type_at_slot(ir, &func_info.rets, ret_index);
            // A call returning a bare `T[K]` it leaves unbound has no type of its own;
            // what holds the value (a field, a table) is of any.
            if ir.unbound_access_calls.contains(&expr_id) {
                let nil = ty.is_some_and(|ty| ty.contains_nil());
                return Some(if nil { ValueType::union(ValueType::Any, ValueType::Nil) } else { ValueType::Any });
            }
            ty
        }
        Expr::BracketIndex { table, key, .. } => {
            let (table, key) = (*table, *key);
            let table_type = resolve_expr_type_impl(ir, resolved_expr_cache, table, visited, depth + 1)?;
            let table_type = table_type.into_strip_opaque();
            let mut element = |idx: TableIndex| {
                let kinds = match ir.table(idx).elements_by_key {
                    Some(_) => ir.read_key_kinds(key, resolve_expr_type_impl(ir, resolved_expr_cache, key, visited, depth + 1).as_ref()),
                    None => KeyKinds::ANY,
                };
                ir.element_under(idx, kinds)
            };
            match &table_type {
                ValueType::Table(Some(idx)) => element(*idx),
                ValueType::Union(types) => {
                    if types.iter().any(|t| matches!(t, ValueType::Table(None))) {
                        return Some(ValueType::Any);
                    }
                    let mut vts: Vec<ValueType> = Vec::new();
                    for t in types {
                        if let ValueType::Table(Some(idx)) = t
                            && let Some(vt) = element(*idx)
                                && !vts.contains(&vt) { vts.push(vt); }
                    }
                    if vts.is_empty() { None } else { Some(ValueType::make_union(vts)) }
                }
                ValueType::Table(None) => Some(ValueType::Any),
                _ => None,
            }
        }
        Expr::VarArgs(ret_index, file_level) => {
            if *file_level {
                match ret_index {
                    0 => Some(ValueType::String(None)),
                    1 => {
                        ir.addon_table_idx().map(|idx| ValueType::Table(Some(idx)))
                    }
                    _ => Some(ValueType::Nil),
                }
            } else {
                None
            }
        }
        Expr::BranchMerge(exprs) => {
            let exprs = exprs.clone();
            let mut types: Vec<ValueType> = Vec::new();
            for eid in exprs {
                if let Some(vt) = resolve_expr_type_impl(ir, resolved_expr_cache, eid, visited, depth + 1) {
                    types.push(vt);
                }
            }
            if types.is_empty() { None } else { Some(ValueType::make_union(types)) }
        }
        Expr::StripNil(inner) => {
            let inner = *inner;
            match resolve_expr_type_impl(ir, resolved_expr_cache, inner, visited, depth + 1).map(|vt| vt.strip_nil()) {
                Some(ValueType::Union(ref members)) if members.is_empty() => None,
                other => other,
            }
        }
        Expr::AssignNarrow { inner, rhs } => {
            let inner = *inner;
            let rhs = *rhs;
            let inner_ty = resolve_expr_type_impl(ir, resolved_expr_cache, inner, visited, depth + 1);
            if assigned_non_nil(ir, resolved_expr_cache, rhs, visited, depth + 1) {
                match inner_ty.map(|vt| vt.strip_nil()) {
                    Some(ValueType::Union(ref members)) if members.is_empty() => None,
                    other => other.map(|ty| crate::analysis::declared_over_written(ty, || {
                        resolve_expr_type_impl(ir, resolved_expr_cache, rhs, &mut visited.clone(), depth + 1)
                    })),
                }
            } else {
                inner_ty
            }
        }
        Expr::StripFalsy(inner) => {
            let inner = *inner;
            match resolve_expr_type_impl(ir, resolved_expr_cache, inner, visited, depth + 1).map(|vt| vt.strip_falsy()) {
                Some(ValueType::Union(ref members)) if members.is_empty() => None,
                other => other,
            }
        }
        Expr::CastAdd(inner, cast_type) => {
            let inner = *inner;
            let cast_type = cast_type.clone();
            resolve_expr_type_impl(ir, resolved_expr_cache, inner, visited, depth + 1)
                .map(|vt| ValueType::union(vt, cast_type))
        }
        Expr::CastRemove(inner, cast_type) => {
            let inner = *inner;
            let cast_type = cast_type.clone();
            resolve_expr_type_impl(ir, resolved_expr_cache, inner, visited, depth + 1)
                .and_then(|vt| vt.strip_type_narrowed(&cast_type, &|idx| ir.table(idx).enum_kind))
        }
        Expr::TypeFilter(inner, guard_type) => {
            resolve_expr_type_impl(ir, resolved_expr_cache, *inner, visited, depth + 1)
                .map(|vt| ir.filter_type(&vt, guard_type))
        }
        _ => None,
    }
}

/// The type a read of `field` of a value of type `table_type` has
/// (`Analysis::resolve_field_of`).
fn resolve_field_type_of(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    table_type: ValueType,
    field: &str,
    visited: &mut HashSet<ExprId>,
    depth: usize,
) -> Option<ValueType> {
    // A field of `any` is `any`, as in the fixpoint's `resolve_field_access`
    // (which never caches `any`).
    if matches!(table_type, ValueType::Any) {
        return Some(ValueType::Any);
    }
    let table_type = table_type.into_strip_opaque();
    // Inline `TableShape` members (cross-file carriers) declare fields by
    // value, as in the fixpoint's `resolve_field_access`.
    let mut field_types: Vec<ValueType> = Vec::new();
    table_type.collect_shape_field_types(field, &mut field_types);
    // The object's own field, as in `resolve_field_of`.
    let own_member = ir.own_instance_member(&table_type, field);
    let table_indices: Vec<TableIndex> = match &table_type {
        _ if own_member.is_some() => own_member.into_iter().collect(),
        ValueType::Table(Some(idx)) => vec![*idx],
        ValueType::Intersection(types) => types.iter().filter_map(|t| match t {
            ValueType::Table(Some(idx)) => Some(*idx),
            _ => None,
        }).collect(),
        ValueType::Union(types) => types.iter().flat_map(|t| match t {
            ValueType::Table(Some(idx)) => vec![*idx],
            ValueType::Intersection(itypes) => itypes.iter().filter_map(|it| match it {
                ValueType::Table(Some(idx)) => Some(*idx),
                _ => None,
            }).collect(),
            _ => vec![],
        }).collect(),
        _ if !field_types.is_empty() => Vec::new(),
        _ => return None,
    };
    let table_indices = ir.without_shadowed_instances(table_indices, field, false);
    // Try each table in the union for the field, including parent classes
    for &idx in &table_indices {
        if let Some(fi) = ir.get_field(idx, field) {
            let primary = fi.expr;
            let extras: Vec<ExprId> = fi.extra_exprs.clone();
            let annotation = fi.annotation.clone();
            if matches!(annotation, Some(ValueType::Any)) {
                // An `Any` field annotation is a placeholder (scan-injected
                // existence-only self-field, or an `Any` inherited from a
                // parent class) — resolve the field's own assignment exprs
                // instead, so completion/hover match the diagnostics engine.
                // Shares refine_any_field_exprs (live visited/depth here) with
                // refine_any_field_type; see there for the exact keep-`Any` rule.
                refine_any_field_exprs(ir, resolved_expr_cache, fi, &mut field_types, visited, depth);
            } else if let Some(ann) = annotation {
                let chosen = enrich_class_field_from_local(
                    ir, resolved_expr_cache, fi, &ann, visited, depth,
                ).unwrap_or(ann);
                if !field_types.contains(&chosen) {
                    field_types.push(chosen);
                }
            } else {
                // Skip a primary only initializing the field (`nil`, `{}`) when
                // there are reassignments (`Analysis::initializer_primary`).
                let nil_primary = !extras.is_empty() && {
                    let primary_ty = resolve_expr_type_impl(ir, resolved_expr_cache, primary, visited, depth + 1);
                    matches!(primary_ty, Some(ValueType::Nil))
                        || (ir.empty_table_initializer(primary, primary_ty.as_ref())
                            && extras.iter().any(|&e| resolve_expr_type_impl(ir, resolved_expr_cache, e, &mut visited.clone(), depth + 1).is_some_and(|ty| ir.is_typed_table_type(&ty))))
                };
                // Its own `visited`: what choosing the writes resolves, the loop
                // below resolves again.
                let (all_exprs, skip_primary) = ir.slot_union_exprs(primary, &extras, nil_primary, |e| resolve_expr_type_impl(ir, resolved_expr_cache, e, &mut visited.clone(), depth + 1));
                let written_from = field_types.len();
                let mut has_unresolvable = false;
                for eid in all_exprs {
                    if let Some(vt) = resolve_expr_type_impl(ir, resolved_expr_cache, eid, visited, depth + 1) {
                        if !field_types.contains(&vt) {
                            field_types.push(vt);
                        }
                    } else {
                        has_unresolvable = true;
                    }
                }
                if has_unresolvable {
                    crate::analysis::widen_unknown_beside_reset(&mut field_types, written_from, skip_primary);
                }
            }
            // If own field resolved only to Table(None) placeholders and the
            // table is a class, fall through to parent class check for a better type.
            // (Mirrors the same guard in resolve.rs FieldAccess and
            // queries.rs resolve_field_or_g_env.)
            if !field_types.is_empty()
                && (!field_types.iter().all(|vt| matches!(vt, ValueType::Table(None)))
                    || ir.table(idx).class_name.is_none())
            {
                continue;
            }
        }
        // Check parent classes
        for &parent_idx in &ir.table(idx).parent_classes {
            if let Some(fi) = ir.get_field(parent_idx, field) {
                if let Some(ref ann) = fi.annotation {
                    if !matches!(ann, ValueType::Any | ValueType::Table(None))
                        && !field_types.contains(ann) {
                        field_types.push(ann.clone());
                    }
                } else {
                    let expr = fi.expr;
                    if let Some(vt) = resolve_expr_type_impl(ir, resolved_expr_cache, expr, visited, depth + 1)
                        && !matches!(vt, ValueType::Any | ValueType::Table(None))
                        && !field_types.contains(&vt) {
                            field_types.push(vt);
                        }
                }
                break;
            }
        }
    }
    if field_types.is_empty() {
        return ir.explicit_map_value_type(&table_indices);
    }
    // An intersection narrows across members, as in `resolve_field_access`.
    if matches!(table_type, ValueType::Intersection(_)) {
        ir.narrow_intersection_field_types(&mut field_types);
        ir.narrow_intersection_field_classes(&mut field_types);
    }
    Some(ValueType::make_union(field_types))
}

/// Format a single return annotation, prefixing `...` if it's the last entry and vararg.
pub fn format_vararg_return(formatted: String, index: usize, func: &Function) -> String {
    if index == func.return_annotations.len() - 1 && func.has_vararg_return {
        if formatted.starts_with("...") {
            formatted
        } else {
            format!("...{}", formatted)
        }
    } else if is_intersection_of_varargs_raw(func, index) {
        format!("& {}", formatted)
    } else {
        formatted
    }
}

/// Join multiple return values, parenthesizing any element whose own returns
/// would otherwise run into its siblings':
/// - an element with a top-level comma is a multi-return function value
///   (`fun(): number, string`) — grouped wherever it sits;
/// - an element with a top-level return clause is a function value
///   (`fun(): string`, or the named return `iter: fun(): string`) — grouped
///   when another return follows it, since `fun(): string, table` reads as one
///   function returning two values.  As the last return its clause ends the
///   list, so it stays bare.
///
/// A single return (no sibling to confuse with) passes through unchanged.
pub fn join_returns(rets: &[String]) -> String {
    if rets.len() <= 1 {
        return rets.join(", ");
    }
    let last = rets.len() - 1;
    rets.iter()
        .enumerate()
        .map(|(i, r)| {
            let (comma, ret_clause) = top_level_separators(r);
            if comma || (ret_clause && i < last) {
                format!("({r})")
            } else {
                r.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Join the members of a union, parenthesizing a function that returns something with
/// another member after it: `fun(): number | string` returns either.
fn join_union(members: &[String]) -> String {
    let last = members.len().saturating_sub(1);
    members.iter()
        .enumerate()
        .map(|(i, m)| if i < last && top_level_separators(m).1 { format!("({m})") } else { m.clone() })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Join the members of an intersection, showing members that read the same once: two
/// unnamed tables are `table`, not `table & table`.
fn join_intersection(members: impl IntoIterator<Item = String>) -> String {
    let mut parts: Vec<String> = Vec::new();
    for member in members {
        if !parts.contains(&member) {
            parts.push(member);
        }
    }
    parts.join(" & ")
}

/// Whether `s` contains, outside any bracket pair (`()`, `<>`, `[]`, `{}`) or
/// string literal, a comma / a function return clause.  A top-level comma marks
/// a rendered type that is itself a comma-separated tuple (a multi-return
/// function value).  A return clause is a `:` right after a top-level `)` —
/// `fun(a: number): string` (the param colon is nested), as opposed to a named
/// return's `name: type` colon.
///
/// Assumes well-formed input (balanced brackets) since `s` is always produced
/// by the type formatter.  Depth is clamped to 0 on close-brackets so a stray
/// unmatched closer cannot drive depth negative and mask later separators.
fn top_level_separators(s: &str) -> (bool, bool) {
    let (mut comma, mut ret_clause) = (false, false);
    let mut depth = 0i32;
    let mut in_string = false;
    let mut after_close_paren = false;
    for b in s.bytes() {
        let closed_paren = after_close_paren;
        after_close_paren = false;
        match b {
            b'"' => in_string = !in_string,
            _ if in_string => {}
            b'(' | b'<' | b'[' | b'{' => depth += 1,
            b')' => {
                depth = (depth - 1).max(0);
                after_close_paren = depth == 0;
            }
            b'>' | b']' | b'}' => { depth = (depth - 1).max(0); }
            b',' if depth == 0 => comma = true,
            b':' if closed_paren => ret_clause = true,
            _ => {}
        }
    }
    (comma, ret_clause)
}

/// Check whether a return annotation at `index` was written as `& ...M`
/// (intersection-of-varargs).  The raw annotation is `Intersection([VarArgs(_)])`
/// — a single-element intersection wrapping a VarArgs.
pub(super) fn is_intersection_of_varargs_raw(func: &Function, index: usize) -> bool {
    func.return_annotations_raw.get(index).is_some_and(|raw| {
        matches!(raw, crate::annotations::AnnotationType::Intersection(parts) if parts.len() == 1 && matches!(&parts[0], crate::annotations::AnnotationType::VarArgs(_)))
    })
}

/// Format a vararg parameter for display.  When the type annotation already
/// starts with `...` (e.g. `...M` from a variadic generic), the name `...` is
/// redundant so we show just the type.  Otherwise show `...: type`.
pub fn format_vararg_param(ann: &crate::annotations::AnnotationType) -> String {
    let type_text = crate::annotations::format_annotation_type(ann);
    if type_text.starts_with("...") {
        type_text
    } else {
        format!("...: {}", type_text)
    }
}

impl AnalysisResult {
    /// The writes the field `fi` unions, past a `nil` initializer or the scan's
    /// value for a slot (`Ir::slot_union_exprs`), and whether its primary is
    /// skipped.
    pub(super) fn field_union_exprs(&self, fi: &FieldInfo) -> (Vec<ExprId>, bool) {
        let nil_primary = !fi.extra_exprs.is_empty() && {
            let primary_ty = self.resolve_expr_type(fi.expr);
            matches!(primary_ty, Some(ValueType::Nil))
                || (self.ir.empty_table_initializer(fi.expr, primary_ty.as_ref())
                    && fi.extra_exprs.iter().any(|&e| self.resolve_expr_type(e).is_some_and(|ty| self.ir.is_typed_table_type(&ty))))
        };
        self.ir.slot_union_exprs(fi.expr, &fi.extra_exprs, nil_primary, |e| self.resolve_expr_type(e))
    }

    /// Get the string literal value for a symbol, checking both local and external sources.
    pub(super) fn get_string_value(&self, symbol_idx: SymbolIndex, token_start: u32) -> Option<&str> {
        // External symbol: look up in PreResolvedGlobals string_values
        if symbol_idx.is_external() {
            return self.ir.ext.string_values.get(&symbol_idx).map(|s| s.as_str());
        }
        // Local symbol: find the version's type_source and check string_literals
        let symbol = self.sym(symbol_idx);
        let version = if let Some(&ver_idx) = self.symbol_version_at.get(&token_start) {
            symbol.versions.get(ver_idx)
        } else {
            self.version_at_def_site(symbol_idx, token_start)
                .or_else(|| symbol.versions.last())
        };
        version
            .and_then(|v| v.type_source)
            .and_then(|expr_id| self.ir.string_literals.get(&expr_id))
            .map(|s| s.as_str())
    }

    /// Get the number literal value for a symbol, checking both local and external sources.
    pub(super) fn get_number_value(&self, symbol_idx: SymbolIndex, token_start: u32) -> Option<&str> {
        if symbol_idx.is_external() {
            return self.ir.ext.number_values.get(&symbol_idx).map(|s| s.as_str());
        }
        let symbol = self.sym(symbol_idx);
        let version = if let Some(&ver_idx) = self.symbol_version_at.get(&token_start) {
            symbol.versions.get(ver_idx)
        } else {
            self.version_at_def_site(symbol_idx, token_start)
                .or_else(|| symbol.versions.last())
        };
        version
            .and_then(|v| v.type_source)
            .and_then(|expr_id| self.ir.number_literals.get(&expr_id))
            .map(|s| s.as_str())
    }

    /// Get the literal display value for a field's expression (number or quoted string),
    /// checking both local and external sources.
    pub(super) fn get_field_literal_value(&self, field_info: &FieldInfo) -> Option<String> {
        let (num_map, str_map) = if field_info.expr.is_external() {
            (&self.ir.ext.number_literals, &self.ir.ext.string_literals)
        } else {
            (&self.ir.number_literals, &self.ir.string_literals)
        };
        if let Some(val) = num_map.get(&field_info.expr) {
            return Some(val.clone());
        }
        if let Some(val) = str_map.get(&field_info.expr) {
            return Some(format!("\"{}\"", val));
        }
        None
    }

    /// Format a single field line for enum or regular table display.
    /// Enum fields show `name = value`, non-enum fields show `name: type`.
    pub(super) fn format_enum_field_line(&self, indent: &str, table: TableIndex, name: &str, field_info: &FieldInfo, is_enum: bool, depth: usize) -> String {
        if is_enum
            && let Some(val) = self.get_field_literal_value(field_info)
        {
            return format!("{}{} = {}", indent, name, val);
        }
        let type_str = self.format_listed_field_type(table, name, field_info, depth);
        format!("{}{}: {}", indent, name, type_str)
    }

    /// The type a listing of `table` shows for its field `name` (`field_info`): a
    /// field the build only says exists shows what a read of it would give
    /// (`Ir::listed_field_type`), else as [`Self::format_field_type`] does.
    pub(super) fn format_listed_field_type(&self, table: TableIndex, name: &str, field_info: &FieldInfo, depth: usize) -> String {
        match self.ir.listed_field_type(table, name) {
            Some(ty) => {
                let base = self.format_type_depth(&ty, depth + 1);
                if field_info.lateinit { format!("{base}!") } else { base }
            }
            None => {
                // A copy of a field of another file's table (a parent class's field a
                // class imported) lists as a read of it sees it: this file's overlay of
                // the field, which a harvest typed.
                let overlaid = self.ir.overlay_fields.get(&table).and_then(|m| m.get(name))
                    .filter(|_| table.is_external());
                self.format_field_type(overlaid.unwrap_or(field_info), depth)
            }
        }
    }

    pub(super) fn narrow_type_for_display(&self, resolved: &ValueType, symbol_idx: SymbolIndex, offset: u32) -> Option<ValueType> {
        let scope_idx = self.scope_at_offset(offset)?;
        // If the symbol was reassigned in this scope, narrowing no longer applies.
        let narrowing_active = !self.is_narrowing_overridden_at(symbol_idx, scope_idx, offset);
        // Start from a type-narrowed base if one exists (e.g. type(x) == "string")
        let base = if narrowing_active {
            if let Some(narrowed_vt) = self.get_type_narrowing_at(symbol_idx, scope_idx, offset) {
                Some(self.ir.narrowed_read_type(resolved, narrowed_vt))
            } else if let Some(guard_vt) = self.get_type_filtering_at(symbol_idx, scope_idx, offset) {
                Some(self.ir.filter_type(resolved, guard_vt))
            } else {
                self.get_type_stripping_at(symbol_idx, scope_idx, offset).and_then(|stripped_vt| {
                    resolved.strip_type_narrowed(stripped_vt, &|idx| self.table(idx).enum_kind)
                })
            }
        } else {
            None
        };
        // Apply falsy/nil narrowing on top (inner scope `if x then` further narrows)
        let strip_falsy = narrowing_active && self.is_symbol_falsy_narrowed_at(symbol_idx, scope_idx, offset);
        let strip_nil = strip_falsy || (narrowing_active && self.is_symbol_narrowed_at(symbol_idx, scope_idx, offset));
        if !strip_nil {
            // A falsy region (`if not x then`, the `else` of `if x then`) keeps only
            // `nil`/`false`, as the lowered read does.
            if narrowing_active && self.is_symbol_truthy_narrowed_at(symbol_idx, scope_idx, offset) {
                let target = base.as_ref().unwrap_or(resolved);
                let falsy = target.strip_truthy();
                if &falsy != target {
                    return Some(falsy);
                }
            }
            return base;
        }
        let target = base.as_ref().unwrap_or(resolved);
        // Strip Nil (and optionally false) from union types
        if let ValueType::Union(types) = target {
            let filtered: Vec<_> = types.iter()
                .filter(|t| {
                    if **t == ValueType::Nil { return false; }
                    if strip_falsy && **t == ValueType::Boolean(Some(false)) { return false; }
                    true
                })
                .cloned()
                .collect();
            if filtered.len() == types.len() {
                // Nil stripping didn't change the union; return base if type-filtering
                // or type-narrowing was applied (otherwise None = no change).
                return base;
            }
            if filtered.len() == 1 {
                return Some(filtered.into_iter().next().unwrap());
            }
            if !filtered.is_empty() {
                return Some(ValueType::Union(filtered));
            }
        }
        // Non-union: nil stripping is a no-op. Return base if type-filtering
        // or type-narrowing was applied, otherwise None.
        base
    }

    /// Look up a global symbol by name in scope0 (local and external).
    /// Returns the symbol's resolved type. Used for `_G.field` redirect.
    pub(super) fn resolve_global_symbol_type(&self, name: &str) -> Option<ValueType> {
        let sym_id = SymbolIdentifier::Name(name.to_string());
        let si = self.ir.scope0_global_symbol(&sym_id)?;
        let sym = self.sym(si);
        sym.versions.last().and_then(|v| v.resolved_type.clone())
    }

    pub(super) fn doc_for_type(&self, st: &ValueType) -> Option<HoverDoc> {
        match st {
            ValueType::Function(Some(func_idx)) => {
                self.format_function_doc(*func_idx)
            }
            ValueType::Table(Some(table_idx)) => self.format_class_doc(*table_idx),
            _ => None,
        }
    }

    /// A class table's hover doc: the doc comment above its `@class` line, then
    /// its `@see` targets. A class this file declares without a doc comment takes
    /// the one its declarations in other files give it.
    pub(super) fn format_class_doc(&self, table_idx: TableIndex) -> Option<HoverDoc> {
        let table = self.table(table_idx);
        let own_doc = table.doc.as_ref().map(|doc| (doc, self.class_see_site(table_idx)));
        let doc = own_doc.or_else(|| {
            let name = table.class_name.as_ref().filter(|_| !table_idx.is_external())?;
            // Only another file's: the workspace's copy of this file's declarations
            // alone keeps a doc from before an edit that removed it.
            let declared_elsewhere = match &self.ir.file_path {
                Some(path) => self.ir.ext.class_locations_for_name(name).iter().any(|loc| &loc.path != path),
                None => true,
            };
            let &ext_idx = self.ir.ext.classes.get(name).filter(|_| declared_elsewhere)?;
            self.table(ext_idx).doc.as_ref().map(|doc| (doc, self.class_see_site(ext_idx)))
        });
        let sections = doc.map(|(doc, site)| self.link_doc(doc, || site)).into_iter()
            .chain(self.format_see_doc(&table.see, || self.class_see_site(table_idx)));
        HoverDoc::join(sections, "\n\n")
    }

    /// Build a rich doc string for a function, including its doc comment and @param descriptions.
    pub(super) fn format_function_doc(&self, func_idx: FunctionIndex) -> Option<HoverDoc> {
        let func = self.func(func_idx);
        let has_descriptions = func.param_descriptions.iter().any(|d| d.is_some());
        let has_return_descriptions = func.return_descriptions.iter().any(|d| d.is_some());
        let flavors_mask = func.flavors;
        // Flavor-aware: a WoW-stub `@deprecated` that is still the live API on a
        // flavor the addon targets is not shown as deprecated — mirrors the gate
        // on the `deprecated` diagnostic, semantic token, and completion tag.
        let show_deprecated = func.deprecated
            && !(self.ir.is_stub_function(func_idx)
                && crate::flavor::deprecation_suppressed(self.addon_flavors, flavors_mask));
        let secrecy = self.format_secrecy_doc(func, self.ir.is_stub_function(func_idx));
        if func.doc.is_none() && !has_descriptions && !has_return_descriptions && func.see.is_empty()
            && flavors_mask == 0 && !show_deprecated && secrecy.is_none()
        {
            return None;
        }
        let site = || self.function_see_site(func_idx);
        let mut parts: Vec<HoverDoc> = Vec::new();
        // Prominent deprecation notice first, with the optional guidance message.
        if show_deprecated {
            parts.push(match &func.deprecated_message {
                Some(msg) => self.link_doc(&format!("**Deprecated.** {}", msg), site),
                None => "**Deprecated.**".to_string().into(),
            });
        }
        if let Some(ref doc) = func.doc {
            parts.push(self.link_doc(doc, site));
        }
        if has_descriptions {
            let mut param_lines = Vec::new();
            for (i, &sym_idx) in func.args.iter().enumerate() {
                if let Some(Some(desc)) = func.param_descriptions.get(i) {
                    let name = match &self.sym(sym_idx).id {
                        SymbolIdentifier::Name(n) => n.clone(),
                        _ => continue,
                    };
                    let optional = func.param_optional.get(i).copied().unwrap_or(false);
                    let ann_has_nil = func.param_annotations.get(i)
                        .is_some_and(crate::annotations::annotation_type_is_nullable);
                    let suffix = if optional && !ann_has_nil { "?" } else { "" };
                    param_lines.push(self.link_doc(&format!("@*param* `{}{}` — {}", name, suffix, desc), site));
                }
            }
            parts.extend(HoverDoc::join(param_lines, "\n\n"));
        }
        if has_return_descriptions {
            // Each described return by its name, else its position.
            let return_lines: Vec<HoverDoc> = func.return_descriptions.iter().enumerate()
                .filter_map(|(i, desc)| {
                    let desc = desc.as_ref()?;
                    let line = match func.return_labels.get(i).cloned().flatten() {
                        Some(label) => format!("@*return* `{label}` — {desc}"),
                        None => format!("@*return* — {desc}"),
                    };
                    Some(self.link_doc(&line, site))
                })
                .collect();
            parts.extend(HoverDoc::join(return_lines, "\n\n"));
        }
        parts.extend(self.format_see_doc(&func.see, site));
        parts.extend(secrecy.map(HoverDoc::from));
        // Low-key flavor info for APIs with known availability data.
        if flavors_mask != 0 {
            parts.push(format!("Flavors: {}", crate::flavor::format_flavor_list(flavors_mask)).into());
        }
        HoverDoc::join(parts, "\n\n")
    }

    /// The hover "Secrecy" section of a function: the `@secret-when` predicates
    /// with their documentation (minus those context guards clear), which
    /// returns are never secret, the `@secret-unless` exemption, the
    /// `@secret-args` policy, widget aspects, preconditions, and what a
    /// `@secret-guard` / `@secret-clears` / `@secret-restriction-guard` result
    /// means. `None` when nothing applies or the addon doesn't target retail.
    fn format_secrecy_doc(&self, func: &crate::types::Function, is_stub: bool) -> Option<String> {
        use crate::secrets::{SecretArgsPolicy, SecretGuardKind};
        if !self.secrets_displayed() {
            return None;
        }
        let meta = func.secret.as_deref();
        let secret_returns: Vec<bool> = func.return_annotations.iter().map(ValueType::has_secret).collect();
        let any_secret_return = secret_returns.iter().any(|s| *s);
        if meta.is_none() && !any_secret_return {
            return None;
        }
        let mut lines = vec!["**Secrecy**".to_string()];
        // Where the `AllowedWhenUntainted` line landed, to tell a section that says
        // only that from one where it is context.
        let mut untainted_args_line = None;
        let when = meta.map(|m| m.when.as_slice()).unwrap_or_default();
        lines.extend(when.iter()
            .filter(|pred| self.secret_predicate_displayed(&pred.name))
            .map(|pred| pred.hover_line("May return secret values")));
        if any_secret_return && when.is_empty() {
            lines.push("- Returns may be secret values.".to_string());
        }
        if any_secret_return && secret_returns.iter().any(|s| !*s) {
            let never: Vec<String> = secret_returns.iter().enumerate()
                .filter(|(_, secret)| !**secret)
                .map(|(i, _)| match func.return_labels.get(i).cloned().flatten() {
                    Some(label) => format!("`{label}`"),
                    None => format!("return {}", i + 1),
                })
                .collect();
            lines.push(format!("- Never secret: {}", never.join(", ")));
        }
        if let Some(meta) = meta {
            if let Some(unless) = &meta.unless {
                let values: Vec<String> = unless.values.iter().map(|v| format!("`\"{v}\"`")).collect();
                lines.push(format!("- Never secret when `{}` is {}", unless.param, values.join(" or ")));
            }
            if let Some(args) = &meta.args {
                // A policy naming its parameters applies to those only.
                let scope = match args.params.as_slice() {
                    [] => String::new(),
                    params => format!(" for {}", params.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ")),
                };
                let p = args.policy;
                let outcome = match p {
                    SecretArgsPolicy::NotAllowed => "never accepted".to_string(),
                    SecretArgsPolicy::AllowedWhenTainted if func.return_annotations.is_empty() => "accepted".to_string(),
                    SecretArgsPolicy::AllowedWhenTainted => "accepted (results inherit their secrecy)".to_string(),
                    SecretArgsPolicy::AllowedWhenUntainted => {
                        untainted_args_line = args.params.is_empty().then_some(lines.len());
                        "accepted only from Blizzard code".to_string()
                    }
                };
                lines.push(format!("- Secret arguments: `{}` — {outcome}{scope}", p.blizzard_name()));
            }
            if !meta.aspects.is_empty() {
                let aspects: Vec<String> = meta.aspects.iter().map(|a| format!("`{a}`")).collect();
                let role = if func.return_annotations.is_empty() {
                    "passing a secret value marks the widget's aspect secret"
                } else {
                    "returns secret values while the widget's aspect is secret"
                };
                lines.push(format!("- Secret aspect {}: {role}", aspects.join(", ")));
            }
            if let Some(guard) = &meta.guard {
                let meaning = match guard.kind {
                    SecretGuardKind::IsSecret => format!("`true` means `{}` is secret", guard.param),
                    SecretGuardKind::Accessible => format!("`true` means `{}` can be inspected (not secret)", guard.param),
                    SecretGuardKind::AnySecret => format!("`false` means no value in `{}` is secret", guard.param),
                };
                lines.push(format!("- Guard: {meaning}"));
            }
            let result_text = |equals: &Option<String>| match equals {
                Some(value) => format!("`{value}`"),
                None => "`false`".to_string(),
            };
            let bound_names = |bindings: &[crate::secrets::SecretArgBinding]| {
                bindings.iter().map(|b| format!("`{}`", b.guard_param)).collect::<Vec<_>>().join(", ")
            };
            if let Some(clears) = &meta.clears {
                let meaning = if clears.all {
                    "means no API returns secret values".to_string()
                } else {
                    let names: Vec<String> = clears.predicates.iter().map(|p| format!("`{p}`")).collect();
                    match clears.bindings.is_empty() {
                        true => format!("clears {}", names.join(", ")),
                        false => format!("clears {} for later calls with the same {}", names.join(", "), bound_names(&clears.bindings)),
                    }
                };
                lines.push(format!("- Guard: {} {meaning}", result_text(&clears.equals)));
            }
            if let Some(satisfies) = &meta.satisfies {
                let meaning = match satisfies.bindings.is_empty() {
                    true => format!("`true` means `{}` holds", satisfies.precondition),
                    false => format!("`true` means `{}` holds for later calls with the same {}", satisfies.precondition, bound_names(&satisfies.bindings)),
                };
                lines.push(format!("- Guard: {meaning}"));
            }
            if let Some(guard) = &meta.restriction_guard {
                let restriction = match guard.fixed_bit() {
                    Some(_) => format!("the `{}` restriction", guard.restriction),
                    None => format!("the restriction passed as `{}`", guard.restriction),
                };
                lines.push(format!("- Guard: {} means {restriction} is inactive", result_text(&guard.equals)));
            }
            lines.extend(meta.preconditions.iter().map(crate::secrets::SecretPrecondition::hover_line));
        }
        // `AllowedWhenUntainted` is what Blizzard's documentation says about nearly
        // every API, so a stub section stating only that is noise; `secret-argument`
        // reports it where it matters. An author who wrote the annotation themselves
        // meant it, and a stub with anything else to say keeps the line as context.
        if is_stub && untainted_args_line.is_some_and(|i| i == 1 && lines.len() == i + 1) {
            return None;
        }
        (lines.len() > 1).then(|| lines.join("\n"))
    }

    pub fn resolve_expr_type(&self, expr_id: ExprId) -> Option<ValueType> {
        let mut visited = HashSet::default();
        resolve_expr_type_impl(&self.ir, &self.resolved_expr_cache, expr_id, &mut visited, 0)
            .map(|ty| self.ir.split_instance(ty).0)
    }

    /// Whether the value `rhs`, written to a field, is non-nil on every path.
    pub(crate) fn assigned_non_nil(&self, rhs: ExprId) -> bool {
        assigned_non_nil(&self.ir, &self.resolved_expr_cache, rhs, &mut HashSet::default(), 0)
    }

    /// The type a read of `field` of a value of type `table_type` has.
    pub(in crate::analysis) fn field_type_of(&self, table_type: ValueType, field: &str) -> Option<ValueType> {
        resolve_field_type_of(&self.ir, &self.resolved_expr_cache, table_type, field, &mut HashSet::default(), 0)
    }

    /// A field whose declared type is the bare `Any` placeholder — e.g. a
    /// scan-injected existence-only self-field (`self.x = LibStub(..):New()`,
    /// whose chained RHS the coarse workspace scan can't type) or an `Any`
    /// inherited from a parent class — should still resolve to the concrete type
    /// of its in-file assignment when one is available. Returns that concrete
    /// union, or `None` — caller keeps `Any` — when nothing more specific
    /// resolves. See `refine_any_field_exprs` for the shared resolution rule.
    pub(super) fn refine_any_field_type(&self, fi: &FieldInfo) -> Option<ValueType> {
        let mut types: Vec<ValueType> = Vec::new();
        let mut visited = HashSet::default();
        let found_specific = refine_any_field_exprs(
            &self.ir, &self.resolved_expr_cache, fi, &mut types, &mut visited, 0,
        );
        if !found_specific {
            return None;
        }
        Some(ValueType::make_union(self.ir.collapse_subset_tables(types)))
    }

    /// Method wrapper over [`enrich_class_field_from_local`] for the query-side
    /// callers (`resolve_field_type`, hover). See that free function for the rule.
    pub(super) fn enrich_class_field(&self, fi: &FieldInfo, ann: &ValueType) -> Option<ValueType> {
        let mut visited = HashSet::default();
        enrich_class_field_from_local(&self.ir, &self.resolved_expr_cache, fi, ann, &mut visited, 0)
    }

    /// Resolve a field's type considering annotation, primary expr, and extra_exprs.
    /// Skips nil primary when extras exist (matches reassignment semantics).
    pub fn resolve_field_type(&self, fi: &FieldInfo) -> Option<ValueType> {
        if let Some(ref ann) = fi.annotation {
            // A placeholder `Any` annotation is refined from the field's in-file
            // assignment when possible; a concrete annotation wins outright —
            // except a class annotation the cross-file funcall scanner gave a
            // `self.field = Lib("X"):New(...)` idiom field, which the defining
            // file enriches to the generic's bound intersection (see
            // `enrich_class_field_from_local`).
            if matches!(ann, ValueType::Any) {
                return Some(self.refine_any_field_type(fi).unwrap_or_else(|| ann.clone()));
            }
            if let Some(enriched) = self.enrich_class_field(fi, ann) {
                return Some(enriched);
            }
            return Some(ann.clone());
        }
        let mut types: Vec<ValueType> = Vec::new();
        let (exprs, _) = self.field_union_exprs(fi);
        for eid in exprs {
            if let Some(vt) = self.resolve_expr_type(eid).map(|vt| self.own_write_type(fi, vt))
                && !types.contains(&vt) { types.push(vt); }
        }
        let types = self.ir.with_own_call_object(fi.expr, types);
        if types.is_empty() { None } else { Some(ValueType::make_union(self.ir.collapse_subset_tables(types))) }
    }

    /// The type `vt` of one of the writes of `fi` as a read of the field shows it:
    /// a literal this file writes a cross-file field (`fi` the workspace's, its
    /// value external, or this file's overlay of a field the scan registered) is
    /// the field's base type, as other files read it.
    pub(super) fn own_write_type(&self, fi: &FieldInfo, vt: ValueType) -> ValueType {
        if fi.expr.is_external() || fi.scan_inferred() { vt.widen_literals() } else { vt }
    }

    pub fn format_type(&self, vt: &ValueType) -> String {
        self.format_type_depth(vt, 0)
    }

    pub fn get_type_args_for_expr(&self, expr_id: ExprId) -> Vec<ValueType> {
        if let Some(args) = self.call_type_args.get(&expr_id) {
            return args.clone();
        }
        let expr = self.expr(expr_id).clone();
        match expr {
            Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::Grouped(inner) => {
                ensure_sufficient_stack(|| self.get_type_args_for_expr(inner))
            }
            Expr::AssignNarrow { inner, .. } => ensure_sufficient_stack(|| self.get_type_args_for_expr(inner)),
            Expr::SymbolRef(sym_idx, ver) => self.get_version_type_args(sym_idx, ver),
            Expr::FieldAccess { table, field, .. } => {
                if let Some(args) = self.ir.bound_field_type_args.get(&expr_id) {
                    return args.clone();
                }
                let table_idx = match self.resolve_expr_type(table) {
                    Some(ValueType::Table(Some(idx))) => idx,
                    _ => return Vec::new(),
                };
                if let Some(cached) = self.field_type_args_cache.get(&(table_idx, field.clone())) {
                    return cached.clone();
                }
                self.get_field(table_idx, &field)
                    .and_then(|fi| self.ir.written_type_args(fi, &self.call_type_args))
                    .cloned()
                    .unwrap_or_default()
            }
            // An element of a list of the class (`Query<Row>[]`).
            _ => resolve_expr_type_impl(&self.ir, &self.resolved_expr_cache, expr_id, &mut HashSet::default(), 0)
                .map(|ty| self.ir.split_instance(ty).1)
                .unwrap_or_default(),
        }
    }

    pub(super) fn get_symbol_type_args(&self, sym_idx: SymbolIndex, token_start: u32) -> Vec<ValueType> {
        self.get_version_type_args(sym_idx, self.shown_version_at(sym_idx, token_start))
    }

    pub(crate) fn get_version_type_args(&self, sym_idx: SymbolIndex, ver: usize) -> Vec<ValueType> {
        if let Some(args) = self.ir.version_type_args(sym_idx, ver, &self.call_type_args) {
            return args.clone();
        }
        let Some(sources) = self.ir.copied_type_arg_sources(sym_idx, ver, &self.call_type_args) else {
            return Vec::new();
        };
        crate::analysis::agreed_type_args(sources.into_iter().map(|source| Some(match source {
            crate::analysis::TypeArgSource::Declared(args) => args,
            // A read's own args are found, not worked out through its receiver, so
            // this doesn't come back to the local.
            crate::analysis::TypeArgSource::Read(read) => self.get_type_args_for_expr(read),
        })))
    }

    /// The name of the class `table` is of, with its type args where it stands for the
    /// class with some (`TableInfo::instance_of`).
    fn class_text(&self, table: &TableInfo, class_name: &str, depth: usize) -> String {
        match &table.instance_of {
            Some(instance) if !instance.type_args.iter().any(ValueType::contains_type_variable) => {
                format!("{class_name}<{}>", self.format_type_args(&instance.type_args, depth + 1))
            }
            _ => class_name.to_string(),
        }
    }

    /// `type_args` as part of a type shown at `depth - 1`. One can hold the type it is an
    /// arg of (`rows[1] = NewNode(rows)`), so the depth has to go on counting.
    fn format_type_args(&self, type_args: &[ValueType], depth: usize) -> String {
        type_args.iter()
            .map(|a| self.format_type_depth(a, depth))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// `formatted`, the text of the type `vt`, with the type args a value of it read at
    /// `offset` has.
    pub(super) fn append_type_args_to_class(&self, formatted: &str, vt: &ValueType, type_args: &[ValueType], offset: Option<u32>) -> String {
        if type_args.is_empty() {
            return formatted.to_string();
        }
        // Don't display unresolved generic type variables (e.g. "R" from @generic R),
        // other than those of the function the value is read in.
        // Show just the class name without type args instead of "ClassName<R>".
        if type_args.iter().any(|a| matches!(a, ValueType::TypeVariable(_))
            && !offset.is_some_and(|offset| self.ir.names_enclosing_generic(a, offset)))
        {
            return formatted.to_string();
        }
        if let ValueType::Table(Some(idx)) = vt
            && let Some(ref class_name) = self.table(*idx).class_name
            && formatted.starts_with(class_name.as_str())
        {
            let args_str = self.format_type_args(type_args, 1);
            return format!("{}<{}>", class_name, args_str);
        }
        // Handle nullable parameterized class: Union([Table(class), Nil]) formatted as "ClassName?"
        if let ValueType::Union(members) = vt
            && members.len() == 2
            && members.iter().any(|t| matches!(t, ValueType::Nil))
            && let Some(ValueType::Table(Some(idx))) = members.iter().find(|t| !matches!(t, ValueType::Nil))
            && let Some(ref class_name) = self.table(*idx).class_name
            && formatted.starts_with(class_name.as_str())
        {
            let args_str = self.format_type_args(type_args, 1);
            return format!("{}<{}>?", class_name, args_str);
        }
        formatted.to_string()
    }

    /// Where `table_idx`'s field `name` is defined, as a file and byte offset, the
    /// file `None` for this one: a table of this file's own defines its fields here
    /// (`def_range`); another's are where the workspace or the stubs record them
    /// (`field_locations`, by the table or by the class of its name), else, for a
    /// field this file's overlay holds, at the file's write to it.
    fn field_def_pos(&self, table_idx: TableIndex, name: &str, fi: &FieldInfo) -> Option<(Option<&std::path::Path>, u32)> {
        if !table_idx.is_external() && let Some((start, _)) = fi.def_range {
            return Some((None, start));
        }
        let locations = &self.ir.ext.field_locations;
        let recorded = locations.get(&table_idx).and_then(|m| m.get(name)).or_else(|| {
            let &class = self.ir.ext.classes.get(self.table(table_idx).class_name.as_ref()?)?;
            locations.get(&class)?.get(name)
        });
        if let Some(loc) = recorded {
            return Some((self.other_file(&loc.path), loc.start));
        }
        if !self.ir.overlay_fields.get(&table_idx).is_some_and(|o| o.contains_key(name)) {
            return None;
        }
        self.ir.field_assignments.iter()
            .find(|fa| fa.table_idx == table_idx && fa.field_name == name)
            .map(|fa| (None, fa.ident_start))
    }

    /// `path`, unless it is this file's, which reads as `None`.
    fn other_file<'a>(&self, path: &'a std::path::Path) -> Option<&'a std::path::Path> {
        (self.ir.file_path.as_deref() != Some(path)).then_some(path)
    }

    /// Sort a class table's `fields` into the order the source defines them: those
    /// in the files declaring the class, in the order the workspace declares it, by
    /// position, then other files' (this one first), then the fields with no
    /// recorded definition, by name. An anonymous table's sort by name: the
    /// workspace scan doesn't locate the entries of a constructor nested in a
    /// global's (`ns.Mod = { a = 1 }`), so only its later writes would have a
    /// position.
    fn sort_fields_by_definition(&self, table_idx: TableIndex, fields: &mut [(TableIndex, &str, &FieldInfo)]) {
        let Some(class) = self.table(table_idx).class_name.as_ref() else {
            fields.sort_unstable_by_key(|&(_, name, _)| name);
            return;
        };
        let declared = self.ir.ext.class_locations_for_name(class);
        let mut home: Vec<Option<&std::path::Path>> = if declared.is_empty() {
            self.ir.ext.class_locations.get(class).into_iter().map(|loc| self.other_file(&loc.path)).collect()
        } else {
            declared.iter().map(|loc| self.other_file(&loc.path)).collect()
        };
        if home.is_empty() && !table_idx.is_external() {
            home.push(None);
        }
        fields.sort_by_cached_key(|&(_, name, fi)| match self.field_def_pos(table_idx, name, fi) {
            Some((file, start)) => match home.iter().position(|&h| h == file) {
                Some(i) => (0, i, None, start, name),
                None => (1, 0, file, start, name),
            },
            None => (2, 0, None, 0, name),
        });
    }

    /// The class that defines `table_idx`'s field `name`, which the table holds as
    /// `fi`. A table of this file's own holds copies of its parents' fields
    /// (`prescan`'s inheritance pass): a copied `@field` is the class whose
    /// annotation it is (`field_annotation_owner`), and another copy shares the
    /// parent's expression.
    fn field_definer(&self, table_idx: TableIndex, name: &str, fi: &FieldInfo) -> TableIndex {
        let (mut table, mut fi) = (table_idx, fi);
        let mut visited: HashSet<TableIndex> = HashSet::default();
        while visited.insert(table) {
            if !table.is_external()
                && let Some((start, _)) = fi.def_range
                && let Some(&owner) = self.ir.field_annotation_owner.get(&start)
            {
                return owner;
            }
            let Some((parent, parent_fi)) = self.table(table).parent_classes.iter().find_map(|&p| {
                self.table(p).fields.get(name).filter(|parent_fi| parent_fi.expr == fi.expr).map(|parent_fi| (p, parent_fi))
            }) else { break };
            (table, fi) = (parent, parent_fi);
        }
        table
    }

    /// The fields of a class table `seen` hasn't listed yet and `keep` accepts,
    /// each as a read of it finds it (`Ir::get_field_direct`: the class's before
    /// its parents', this file's overlay of a table before the table's own), with
    /// the class that defines it ([`Self::field_definer`]). The class's own fields
    /// come first, then each parent class's, each class's in the order its source
    /// defines them ([`Self::sort_fields_by_definition`]). A parent's overlay only
    /// re-types the parent's fields: the fields this file writes on a parent (any
    /// frame's, on `Frame`) aren't its subclasses' members.
    fn class_fields_in_definition_order<'a>(
        &'a self,
        table_idx: TableIndex,
        seen: &mut HashSet<&'a str>,
        keep: impl Fn(&FieldInfo) -> bool,
    ) -> Vec<(TableIndex, &'a str, &'a FieldInfo)> {
        let tables: Vec<TableIndex> = std::iter::once(table_idx).chain(self.table(table_idx).parent_classes.iter().copied()).collect();
        let mut classes = tables.clone();
        let mut groups: Vec<Vec<(TableIndex, &str, &FieldInfo)>> = vec![Vec::new(); classes.len()];
        // A table standing for one object of a class (a call's object) has the
        // members this file writes through the class's other values too, after
        // its own.
        let object_class = match self.ir.instance_class(&ValueType::Table(Some(table_idx))) {
            Some(ValueType::Table(Some(class))) => Some(class),
            _ => None,
        };
        for &table in &tables {
            let overlay = self.ir.overlay_fields.get(&table);
            let added = overlay.filter(|_| table == table_idx || Some(table) == object_class)
                .into_iter().flatten().map(|(name, fi)| (name, fi, table));
            let retyped = overlay.filter(|_| table.is_external());
            let held = self.table(table).fields.iter().map(|(name, fi)| {
                (name, retyped.and_then(|o| o.get(name)).unwrap_or(fi), self.field_definer(table, name, fi))
            });
            for (name, fi, definer) in added.chain(held) {
                if !seen.insert(name.as_str()) || !keep(fi) {
                    continue;
                }
                let group = match classes.iter().position(|&c| self.same_class(c, definer)) {
                    Some(group) => group,
                    None => {
                        classes.push(definer);
                        groups.push(Vec::new());
                        classes.len() - 1
                    }
                };
                groups[group].push((definer, name.as_str(), fi));
            }
        }
        let mut listed = Vec::new();
        for (class, mut fields) in classes.into_iter().zip(groups) {
            self.sort_fields_by_definition(class, &mut fields);
            listed.extend(fields);
        }
        listed
    }

    /// Collect the fields of one or more tables visible from inside the `viewers`
    /// classes (see [`Ir::visible_from`]), deduplicating by name.
    /// Returns formatted field lines ready to join with `\n` (e.g.
    /// `"  name: type,"`), each followed by its `@field` description as a
    /// trailing `-- comment`, in the order [`Self::class_fields_in_definition_order`]
    /// lists them.
    pub(super) fn collect_accessible_fields(
        &self,
        table_indices: &[TableIndex],
        viewers: &[Option<TableIndex>],
    ) -> Vec<String> {
        let indent = "  ";
        let mut seen: HashSet<&str> = HashSet::default();
        let mut fields: Vec<(String, Option<&str>)> = Vec::new();
        for &table_idx in table_indices {
            let is_enum = self.table(table_idx).enum_kind.is_enum();
            let is_accessible = |fi: &FieldInfo| self.visible_from(fi.visibility, table_idx, viewers);
            for (owner, name, field_info) in self.class_fields_in_definition_order(table_idx, &mut seen, is_accessible) {
                fields.push((self.format_enum_field_line(indent, owner, name, field_info, is_enum, 0), self.field_description(owner, name)));
            }
        }
        let last = fields.len().saturating_sub(1);
        fields.into_iter().enumerate().map(|(i, (line, desc))| {
            let comma = if i < last { "," } else { "" };
            match desc {
                Some(desc) => format!("{line}{comma} -- {}", crate::annotations::plain_doc_text(desc)),
                None => format!("{line}{comma}"),
            }
        }).collect()
    }

    /// The `@field` description of `table_idx`'s field `name`; see
    /// [`Self::described_field`].
    pub(super) fn field_description(&self, table_idx: TableIndex, name: &str) -> Option<&str> {
        self.described_field(table_idx, name).and_then(|fi| fi.description.as_deref())
    }

    /// `table_idx`'s own field `name` as its `@field` describes it: the one this
    /// file's overlay declares, else the table's own. The overlay entry of a field
    /// re-typed here carries no description of its own, so fall back to the
    /// table's.
    fn described_field(&self, table_idx: TableIndex, name: &str) -> Option<&FieldInfo> {
        self.ir.overlay_fields.get(&table_idx)
            .and_then(|o| o.get(name))
            .filter(|fi| fi.description.is_some())
            .or_else(|| self.table(table_idx).fields.get(name).filter(|fi| fi.description.is_some()))
    }

    /// The hover doc `@field` gives the field `name` of `table_idx`, inherited
    /// ones included.
    pub(super) fn field_doc(&self, table_idx: TableIndex, name: &str) -> Option<HoverDoc> {
        let fi = self.get_field(table_idx, name)
            .filter(|fi| fi.description.is_some())
            .or_else(|| self.described_field(table_idx, name))?;
        Some(self.link_doc(fi.description.as_ref()?, || self.field_see_site(table_idx, name, fi)))
    }

    /// Format a type for hover display, filtering out the private/protected fields
    /// not visible from inside the `viewers` classes.
    pub(super) fn format_type_accessible(&self, vt: &ValueType, viewers: &[Option<TableIndex>]) -> String {
        if let ValueType::Table(Some(table_idx)) = vt {
            let table = self.table(*table_idx);
            let overlay = self.ir.overlay_fields.get(table_idx);
            let has_fields = !table.fields.is_empty() || overlay.is_some_and(|o| !o.is_empty());
            let has_parents = !table.parent_classes.is_empty();
            if let Some(ref class_name) = table.class_name {
                if !has_fields && !has_parents {
                    return class_name.clone();
                }
                let fields = self.collect_accessible_fields(&[*table_idx], viewers);
                if fields.is_empty() {
                    return class_name.clone();
                }
                return format!("{} {{\n{}\n}}", class_name, fields.join("\n"));
            }
        }
        if let ValueType::Intersection(types) = vt {
            // Flatten nested intersections.
            let flat = Self::flatten_intersection(types);

            // Collect table indices from members.
            let table_indices: Vec<TableIndex> = flat.iter()
                .filter_map(|t| if let ValueType::Table(Some(idx)) = t { Some(*idx) } else { None })
                .collect();

            if !table_indices.is_empty() {
                // Dedup: remove members that are ancestors of another member.
                // e.g. if MixinClass : Frame, then Frame & MixinClass → MixinClass
                // Drop this member if some OTHER table member is a subclass of it
                let subclassed = |idx: TableIndex| table_indices.iter().any(|&other| other != idx && self.is_subclass_of(other, idx));
                let deduped: Vec<&ValueType> = flat.iter().copied()
                    .filter(|t| !matches!(t, ValueType::Table(Some(idx)) if subclassed(*idx)))
                    .collect();

                // Build header line with deduped member names (depth 1 → class names only).
                // Skip anonymous tables with fields — they'd expand inline in the header
                // but their fields are already shown in the vertical block below.
                let header_parts: Vec<String> = deduped.iter()
                    .filter(|t| {
                        if let ValueType::Table(Some(idx)) = t {
                            let tbl = self.table(*idx);
                            // Keep: named classes, array/map tables. Skip: anonymous field tables.
                            tbl.class_name.is_some() || tbl.value_type.is_some() || tbl.fields.is_empty()
                        } else {
                            true
                        }
                    })
                    .map(|t| self.format_value_type_depth(t, 1))
                    .collect();
                let header = join_intersection(header_parts);

                // If all members were filtered from the header, fall back to compact format.
                if header.is_empty() {
                    return self.format_type(vt);
                }

                // A member another subclasses lists last: its fields are that
                // subclass's inherited ones, which follow the subclass's own.
                let (mut ordered, ancestors): (Vec<TableIndex>, Vec<TableIndex>) = table_indices.iter().partition(|&&idx| !subclassed(idx));
                ordered.extend(ancestors);
                // What files write on a global a call creates lists after the call's
                // own members, adding the ones those lack.
                let (mut ordered, instances): (Vec<TableIndex>, Vec<TableIndex>) =
                    ordered.into_iter().partition(|&idx| !self.ir.ext.is_call_global_instance(idx));
                ordered.extend(instances);
                let fields = self.collect_accessible_fields(&ordered, viewers);
                if fields.is_empty() {
                    return header;
                }
                return format!("{} {{\n{}\n}}", header, fields.join("\n"));
            }
        }
        self.format_type(vt)
    }

    /// Flatten nested `Intersection` types into a single flat list.
    pub(super) fn flatten_intersection(types: &[ValueType]) -> Vec<&ValueType> {
        let mut flat = Vec::new();
        for t in types {
            if let ValueType::Intersection(inner) = t {
                flat.extend(Self::flatten_intersection(inner));
            } else {
                flat.push(t);
            }
        }
        flat
    }

    pub fn format_type_depth(&self, vt: &ValueType, depth: usize) -> String {
        self.format_value_type_depth(vt, depth)
    }

    /// Format a type for inlay hints: a standalone anonymous shape table (no
    /// class name, no key/value type) collapses to `table` instead of listing
    /// fields inline; the same applies to anonymous members of a union. (An
    /// intersection-carried `TableShape` — the cross-file injected-field carrier
    /// behind `Frame & { … }` — is *not* collapsed here: it formats through the
    /// depth-1 path, where the shape's own field-count cap keeps it concise, e.g.
    /// `Frame & { SetValue: fun… }` for a small shape or `Frame & {... N fields}`
    /// for a large one.)
    pub(super) fn format_type_for_hint(&self, vt: &ValueType) -> String {
        if self.is_anon_shape_table(vt) {
            return "table".to_string();
        }
        // A union of many string/number literals — typically a transparent
        // `@alias` (e.g. `@alias ThemeRampKey "A" | "B" | ...`) expanded inline —
        // formats into a very long hint. That can exhaust the editor's per-line
        // inlay-hint budget and suppress adjacent hints (e.g. the value hint on a
        // `for k, v in pairs(...)` header). Shorten it: prefer the name of the
        // alias the type came from, otherwise widen to the base primitive. Small
        // unions keep their literals — they're short, more informative, and
        // matching them to an alias by expansion risks a misleading rename.
        // A case-insensitive alias is registered wrapped, so look its name up by
        // `vt` itself, but measure and widen the literals it spells out.
        let spelled = vt.spell_out_case_insensitive();
        if let ValueType::Union(members) = spelled.as_ref().unwrap_or(vt)
            && literal_union_is_long(members)
        {
            if let Some(name) = self.alias_name_for_type(vt) {
                return name;
            }
            if let Some(base) = widen_literal_union(members) {
                return base;
            }
        }
        if let ValueType::Union(members) = vt
            && members.iter().any(|m| self.is_anon_shape_table(m))
        {
            // Re-format with anonymous tables collapsed
            let collapsed: Vec<String> = members.iter().map(|m| {
                if self.is_anon_shape_table(m) {
                    "table".to_string()
                } else {
                    self.format_type_depth(m, 1)
                }
            }).collect();
            // Apply T? shorthand for two-member unions with nil
            if collapsed.len() == 2 && members.iter().any(|t| matches!(t, ValueType::Nil)) {
                let other = collapsed.iter().find(|s| s.as_str() != "nil").unwrap();
                return format!("{}?", other);
            }
            return join_union(&collapsed);
        }
        self.format_type_depth(vt, 1)
    }

    /// Reverse-lookup: the name of a (transparent) `@alias` whose resolved type
    /// equals `vt`. Used to present an inlay hint as the alias name instead of
    /// its inline expansion. Deterministic across runs — `aliases` is a `HashMap`
    /// with random iteration order, so tie-break on the lexicographically-smallest
    /// name. Returns `None` when nothing matches.
    pub(super) fn alias_name_for_type(&self, vt: &ValueType) -> Option<String> {
        self.ir.aliases.iter()
            .filter(|(_, av)| *av == vt)
            .map(|(name, _)| name.clone())
            .min()
    }

    pub(super) fn is_anon_shape_table(&self, vt: &ValueType) -> bool {
        if let ValueType::Table(Some(table_idx)) = vt {
            let table = self.table(*table_idx);
            table.class_name.is_none() && table.value_type.is_none() && table.key_type.is_none()
                && !table.fields.is_empty()
        } else {
            false
        }
    }

    /// For tables whose constructor had array elements that were later mutated
    /// via bracket assignment (e.g. `{strsplit(","  , s)}` then `tbl[i] = tonumber(tbl[i])`),
    /// return the initial element type for display purposes.
    pub(super) fn initial_array_display(&self, vt: &ValueType) -> Option<String> {
        let ValueType::Table(Some(table_idx)) = vt else { return None };
        let table = self.table(*table_idx);
        let ivt = table.initial_value_type.as_ref()?;
        // Only use initial type when it actually differs from the resolved value_type
        if table.value_type.as_ref() == Some(ivt) { return None; }
        let val_str = self.format_value_type_depth(ivt, 1);
        Some(if array_element_needs_parens(ivt) {
            format!("({})[]", val_str)
        } else {
            format!("{}[]", val_str)
        })
    }

    /// `Box<number>` for a field declared `---@field box Box<number>` (or
    /// `Box<number>?`, or a parameterized alias of it) whose formatted class type
    /// (`Box`) drops the args. Not when an arg names no type: a field typed by a
    /// generic call's `@return Box<T>` has the call's `T`, which only the call
    /// binds.
    fn with_declared_type_args(&self, formatted: String, field_info: &FieldInfo) -> String {
        let Some(args) = field_info.annotation_type_raw.as_ref().and_then(|raw| self.ir.class_type_arg_anns(raw, false)) else {
            return formatted;
        };
        if !args.iter().all(|arg| self.type_names_resolve(arg)) {
            return formatted;
        }
        let Some(ValueType::Table(Some(idx))) = field_info.annotation.as_ref().map(ValueType::strip_nil) else {
            return formatted;
        };
        let table = self.table(idx);
        let Some(class_name) = table.class_name.as_deref().filter(|_| !table.class_type_params.is_empty()) else {
            return formatted;
        };
        match formatted.strip_prefix(class_name) {
            Some(rest @ ("" | "?")) => {
                let args: Vec<String> = args.iter().map(crate::annotations::format_annotation_type).collect();
                format!("{class_name}<{}>{rest}", args.join(", "))
            }
            _ => formatted,
        }
    }

    /// Whether every type name `at` mentions is a type, so that it reads the same
    /// anywhere (no generic's or class's type param).
    fn type_names_resolve(&self, at: &crate::annotations::AnnotationType) -> bool {
        use crate::annotations::AnnotationType;
        match at {
            AnnotationType::Simple(_) => self.ir.resolve_annotation_type_for_check(at, &[]).is_some(),
            AnnotationType::Parameterized(_, members) | AnnotationType::Union(members) | AnnotationType::Intersection(members) => {
                members.iter().all(|m| self.type_names_resolve(m))
            }
            AnnotationType::Array(inner) | AnnotationType::NonNil(inner) => self.type_names_resolve(inner),
            AnnotationType::Fun(params, returns, _) => {
                params.iter().all(|p| self.type_names_resolve(&p.typ)) && returns.iter().all(|r| self.type_names_resolve(r))
            }
            AnnotationType::TableLiteral(fields) => fields.iter().all(|(_, t)| self.type_names_resolve(t)),
            _ => false,
        }
    }

    pub(super) fn format_field_type(&self, field_info: &FieldInfo, depth: usize) -> String {
        if let Some(ref text) = field_info.annotation_text {
            // annotation_text from format_annotation_type already includes ! for NonNil
            return text.clone();
        }
        if let Some(ref ann) = field_info.annotation {
            // Refine a placeholder `Any` annotation from the field's assignment
            // exprs so displayed field types match the diagnostics engine.
            let refined = if matches!(ann, ValueType::Any) {
                self.refine_any_field_type(field_info)
            } else {
                None
            };
            let base = self.format_type_depth(refined.as_ref().unwrap_or(ann), depth + 1);
            let base = if refined.is_none() { self.with_declared_type_args(base, field_info) } else { base };
            return if field_info.lateinit { format!("{}!", base) } else { base };
        }
        // Union original expr with any reassignment exprs.
        // If there are reassignments and the initial value only initializes the
        // field (`nil`, `{}`), skip it.
        let mut types: Vec<ValueType> = Vec::new();
        let (exprs, _) = self.field_union_exprs(field_info);
        for expr_id in exprs {
            if let Some(vt) = self.resolve_expr_type(expr_id).map(|vt| self.own_write_type(field_info, vt))
                && !types.contains(&vt) {
                    types.push(vt);
                }
        }
        if types.is_empty() {
            return "?".to_string();
        }
        let unified = ValueType::make_union(self.ir.collapse_subset_tables(types));
        let text = self.format_type_depth(&unified, depth + 1);
        match self.ir.written_type_args(field_info, &self.call_type_args) {
            Some(args) => self.append_type_args_to_class(&text, &unified, args, None),
            None => text,
        }
    }

    /// Format the `__call` metamethod signature for a callable table.
    /// Returns `None` if the table has no metamethod-based `call_func`.
    pub(super) fn format_call_signature(&self, table_idx: TableIndex) -> Option<String> {
        let table = self.table(table_idx);
        let func_idx = table.call_func?;
        if !table.call_func_is_metamethod { return None; }
        let func = self.func(func_idx);
        // The first parameter of a __call metamethod always receives the table
        // being called (the implicit receiver), regardless of its name — skip it
        // so the hover shows only the user-facing parameters.
        let skip = if !func.args.is_empty() { 1 } else { 0 };
        let args: Vec<String> = func.args.iter().enumerate().skip(skip).map(|(i, &sym_idx)| {
            let name = match &self.sym(sym_idx).id {
                SymbolIdentifier::Name(n) => n.clone(),
                _ => "?".to_string(),
            };
            let optional = func.param_optional.get(i).copied().unwrap_or(false);
            let ann_has_nil = func.param_annotations.get(i)
                .is_some_and(crate::annotations::annotation_type_is_nullable);
            let suffix = if optional && !ann_has_nil { "?" } else { "" };
            let type_str = self.param_annotation_text(func, i)
                .or_else(|| {
                    self.ir.param_decl_type(func, i)
                        .map(|rt| {
                            let display_type = if optional && !ann_has_nil { rt.strip_nil() } else { rt.clone() };
                            self.format_type_depth(&display_type, 1)
                        })
                });
            match type_str {
                Some(t) => format!("{}{}: {}", name, suffix, t),
                None => format!("{}{}", name, suffix),
            }
        }).collect();
        let mut all_args = args;
        if func.is_vararg {
            let vararg_str = match &func.vararg_annotation {
                Some(ann) => format_vararg_param(ann),
                None => "...".to_string(),
            };
            all_args.push(vararg_str);
        }
        let no_subs = HashMap::default();
        let rets: Vec<String> = if func.returns_self {
            vec![self.self_return_text(func, &no_subs)]
        } else if !func.return_annotations.is_empty() {
            func.return_annotations.iter().enumerate().map(|(i, vt)| {
                let formatted = self.format_value_type_depth(vt, 1);
                format_vararg_return(formatted, i, func)
            }).collect()
        } else {
            self.format_inferred_returns_shown(func_idx, 1)
        };
        if rets.is_empty() {
            Some(format!("__call({})", all_args.join(", ")))
        } else if rets.len() == 1 {
            Some(format!("__call({}): {}", all_args.join(", "), rets[0]))
        } else {
            Some(format!("__call({}): {}", all_args.join(", "), join_returns(&rets)))
        }
    }

    /// Append `__call` signature to `type_str` and merge `__call` doc with existing doc.
    pub(super) fn append_call_hover(&self, table_idx: TableIndex, type_str: &mut String, base_doc: Option<HoverDoc>) -> Option<HoverDoc> {
        if let Some(call_sig) = self.format_call_signature(table_idx) {
            *type_str = format!("{}\n\n{}", type_str, call_sig);
        }
        let table = self.table(table_idx);
        if let Some(func_idx) = table.call_func.filter(|_| table.call_func_is_metamethod) {
            HoverDoc::join(base_doc.into_iter().chain(self.format_function_doc(func_idx)), "\n\n")
        } else {
            base_doc
        }
    }

    pub fn format_value_type_depth(&self, vt: &ValueType, depth: usize) -> String {
        // Safety net: prevent stack overflow from recursive types (e.g. table
        // whose value_type contains the same table via a recursive function).
        if depth > 8 { return "?".to_string(); }
        // A case-insensitive type shows as its canonical literals, laid out like
        // the union an exact alias would be (`"A" | "B" | nil`, not `"A" | "B"?`).
        if let Some(spelled) = vt.spell_out_case_insensitive() {
            return self.format_value_type_depth(&spelled, depth);
        }
        match vt {
            ValueType::Any => "any".to_string(),
            ValueType::Nil => "nil".to_string(),
            ValueType::Boolean(Some(true)) => "true".to_string(),
            ValueType::Boolean(Some(false)) => "false".to_string(),
            ValueType::Boolean(None) => "boolean".to_string(),
            ValueType::Number => "number".to_string(),
            ValueType::NumberLiteral(val) => val.clone(),
            ValueType::String(Some(val)) => format!("\"{}\"", val),
            ValueType::String(None) => "string".to_string(),
            ValueType::KeyOf(target) => format!("keyof {}", target),
            ValueType::Secret(inner) if !self.secrets_displayed() => self.format_value_type_depth(inner, depth),
            ValueType::Secret(inner) => format!("secret<{}>", self.format_value_type_depth(inner, depth + 1)),
            // Spelled out above.
            ValueType::CaseInsensitive(inner) => self.format_value_type_depth(inner, depth),
            ValueType::Union(_) if !self.secrets_displayed() && vt.has_secret() => {
                self.format_value_type_depth(&vt.strip_secret(), depth)
            }
            ValueType::Function(Some(func_idx)) => {
                let primary = self.format_function_value(*func_idx, depth, None);
                let func = self.func(*func_idx);
                if func.overloads.is_empty() || depth > 0 {
                    primary
                } else {
                    let mut lines = vec![primary];
                    for overload in &func.overloads {
                        lines.push(self.format_overload(overload));
                    }
                    lines.join("\n")
                }
            }
            ValueType::Function(None) => "function".to_string(),
            ValueType::FunctionSig(shape) => self.format_function_shape(shape, depth),
            ValueType::Table(Some(table_idx)) => {
                let table = self.table(*table_idx);
                let overlay = self.ir.overlay_fields.get(table_idx);
                let has_fields = !table.fields.is_empty() || overlay.is_some_and(|o| !o.is_empty());
                // A table this file builds at a cross-file path, empty here, is the
                // workspace's there, which other files fill (`Ir::exported_tables`).
                if !has_fields
                    && table.class_name.is_none()
                    && table.value_type.is_none()
                    && let Some(&copy) = self.ir.exported_tables.get(table_idx)
                {
                    return self.format_value_type_depth(&ValueType::Table(Some(copy)), depth);
                }
                // A plain global table standing for the workspace class of its name (a
                // mixin, `Ir::class_tables`) is that class to other files.
                if depth > 0
                    && table.class_name.is_none()
                    && let Some(&class) = self.ir.class_tables.get(table_idx)
                    && let Some(class_name) = self.table(class).class_name.as_ref()
                    && self.ir.ext.scope0_symbols.get(&SymbolIdentifier::Name(class_name.clone()))
                        .and_then(|&g| self.sym(g).versions.last())
                        .is_some_and(|v| v.resolved_type == Some(ValueType::Table(Some(class))))
                {
                    return class_name.clone();
                }
                // Array/map types: table has value_type and no class_name
                let elements = self.ir.holds_fields_and_elements(*table_idx)
                    .then_some(table.key_type.as_ref().zip(table.value_type.as_ref())).flatten();
                if table.class_name.is_none()
                    && elements.is_none()
                    && let Some(ref val_vt) = table.value_type {
                        // Tighter limit than the outer depth > 8 guard: recursive
                        // functions (e.g. deep-copy) commonly produce tables whose
                        // value_type contains the same table, so cap early to avoid
                        // deep expansion before the general safety net kicks in.
                        if depth > 4 { return "table".to_string(); }
                        return render_array_or_map(
                            table.key_type.as_ref(), val_vt, table.is_explicit_map,
                            |t| self.format_value_type_depth(t, depth + 1),
                        );
                    }
                if let Some(ref class_name) = table.class_name {
                    let class_name = &self.class_text(table, class_name, depth);
                    let has_parents = !table.parent_classes.is_empty();
                    if (!has_fields && !has_parents) || depth > 0 {
                        return class_name.clone();
                    }
                    let indent = "  ".repeat(depth + 1);
                    let is_enum = table.enum_kind.is_enum();
                    let fields: Vec<String> = self.class_fields_in_definition_order(*table_idx, &mut HashSet::default(), |_| true)
                        .into_iter()
                        .map(|(owner, name, field_info)| self.format_enum_field_line(&indent, owner, name, field_info, is_enum, depth))
                        .collect();
                    if fields.is_empty() {
                        return class_name.clone();
                    }
                    return format!("{} {{\n{}\n}}", class_name, fields.join(",\n"));
                }
                if !has_fields || depth > 4 {
                    "table".to_string()
                } else if depth > 0 {
                    // Collapse sub-tables that contain methods or have many fields
                    // to keep hover readable (e.g. Auctionator.AH with 25 methods).
                    let has_methods = table.fields.values().any(|fi| {
                        matches!(self.expr(fi.expr), Expr::FunctionDef(_))
                    });
                    if (has_methods && table.fields.len() > 2) || table.fields.len() > 4 {
                        return format!("{{... {} fields}}", table.fields.len());
                    }
                    // Compact inline format for small nested anonymous tables
                    // (e.g. value_type in arrays: `{id: number, name: string}[]`)
                    let mut fields: Vec<String> = table.fields.iter().map(|(name, field_info)| {
                        // This file's overlay of the field, as a read of it sees it.
                        let field_info = overlay.and_then(|o| o.get(name)).unwrap_or(field_info);
                        let type_str = self.format_listed_field_type(*table_idx, name, field_info, depth);
                        format!("{}: {}", name, type_str)
                    }).collect();
                    fields.sort();
                    fields.extend(elements.map(|(k, v)| render_elements(k, v, |t| self.format_value_type_depth(t, depth + 1))));
                    format!("{{{}}}", fields.join(", "))
                } else {
                    let indent = "  ".repeat(depth + 1);
                    let mut seen: HashSet<&str> = HashSet::default();
                    let mut fields: Vec<String> = Vec::new();
                    // This file's overlay first, as a read of the field sees it. A
                    // call's object (`Ir::call_object_type`) then reads the rest from
                    // the tables it copies.
                    let copied = self.ir.is_call_object(*table_idx).then_some(&table.parent_classes).into_iter().flatten();
                    let copied_fields = copied.flat_map(|&parent| {
                        self.ir.overlay_fields.get(&parent).into_iter().flatten().chain(&self.table(parent).fields)
                            .map(move |(name, fi)| (parent, name, fi))
                    });
                    let own_fields = overlay.into_iter().flatten().chain(&table.fields).map(|(name, fi)| (*table_idx, name, fi));
                    for (owner, name, field_info) in own_fields.chain(copied_fields) {
                        if seen.insert(name.as_str()) {
                            let type_str = self.format_listed_field_type(owner, name, field_info, depth);
                            fields.push(format!("{}{}: {}", indent, name, type_str));
                        }
                    }
                    fields.sort();
                    fields.extend(elements.map(|(k, v)| format!("{indent}{}", render_elements(k, v, |t| self.format_value_type_depth(t, depth + 1)))));
                    format!("{{\n{}\n}}", fields.join(",\n"))
                }
            }
            ValueType::Table(None) => "table".to_string(),
            ValueType::Union(types) if types.is_empty() => "never".to_string(),
            ValueType::Union(types) if types.len() == 2
                && types.iter().any(|t| matches!(t, ValueType::Nil))
                && types.iter().any(|t| !matches!(t, ValueType::Nil)) =>
            {
                let other = types.iter().find(|t| !matches!(t, ValueType::Nil)).unwrap();
                let formatted = self.format_value_type_depth(other, depth + 1);
                if matches!(other, ValueType::Function(Some(_)) | ValueType::FunctionSig(_)) {
                    format!("({})?", formatted)
                } else {
                    format!("{}?", formatted)
                }
            }
            ValueType::Union(types) => {
                const MAX_STRING_LITERALS: usize = 3;
                let string_literal_count = types.iter().filter(|t| matches!(t, ValueType::String(Some(_)))).count();
                if string_literal_count > MAX_STRING_LITERALS {
                    let mut parts: Vec<String> = Vec::new();
                    let mut shown_strings = 0;
                    let mut total_unique_strings = 0;
                    for t in types {
                        if matches!(t, ValueType::String(Some(_))) {
                            let s = self.format_value_type_depth(t, depth + 1);
                            if !parts.contains(&s) {
                                total_unique_strings += 1;
                                if shown_strings < MAX_STRING_LITERALS {
                                    parts.push(s);
                                    shown_strings += 1;
                                }
                            }
                        } else {
                            let s = self.format_value_type_depth(t, depth + 1);
                            if !parts.contains(&s) { parts.push(s); }
                        }
                    }
                    let remaining = total_unique_strings - shown_strings;
                    if remaining > 0 {
                        parts.push(format!("({} more)", remaining));
                    }
                    join_union(&parts)
                } else {
                    let mut parts: Vec<String> = Vec::new();
                    for t in types {
                        let s = self.format_value_type_depth(t, depth + 1);
                        if !parts.contains(&s) { parts.push(s); }
                    }
                    join_union(&parts)
                }
            }
            ValueType::Intersection(types) => {
                // The table holding what files define or write through a call's
                // object (`keep_call_field_methods`), or on a global a call creates
                // (`deferred::with_instance_table`), shows as the object, unless the
                // global's own definitions name it.
                let call_object = |t: &&ValueType| matches!(t, ValueType::Table(Some(idx))
                    if self.ir.is_call_object_members(*idx)
                        || (self.ir.ext.is_call_global_instance(*idx) && !self.ir.is_named_call_global_instance(*idx)));
                let shown: Vec<&ValueType> = types.iter().filter(|t| !call_object(t)).collect();
                let shown = if shown.is_empty() { types.iter().collect() } else { shown };
                join_intersection(shown.into_iter().map(|t| self.format_value_type_depth(t, depth + 1)))
            }
            ValueType::TableShape(shape) if shape.instance_of.is_some() => {
                let (class, args) = self.ir.split_instance(vt.clone());
                format!("{}<{}>", self.format_value_type_depth(&class, depth.max(1)), self.format_type_args(&args, depth + 1))
            }
            ValueType::TableShape(shape) => {
                // Inline anonymous shape (cross-file overlay carrier). Format
                // compactly on one line; field types are formatted at depth+1 so
                // class-typed fields show as class names, not expanded listings.
                //
                // When nested (depth ≥ 1 — i.e. anywhere but the rare case of the
                // shape being the whole hovered type), collapse a large shape to a
                // field count instead of listing every field, exactly mirroring the
                // anonymous `Table` cap. This keeps both the `Class & { … }`
                // intersection's hover signature line (shape at depth 1) and its
                // inlay hint (shape at depth 2) short: a small per-instance shape
                // shows inline (`{ SetValue: fun… }`), a large one caps
                // (`{... N fields}`), and each field still hovers/navigates on its
                // own access.
                // A container shape (an inline `T[]` / `table<K,V>`) with no named
                // fields renders as an array/map, mirroring `Table(idx)`. The
                // shape's key was already decided at lift time (`Some` ⟺ map — see
                // `analysis::deferred`), so pass `is_explicit_map = true`, which
                // makes `table_is_map` key purely off key presence.
                // As deep as an anonymous `Table` collapses, a shape does: it is one
                // lifted into another file, which shows it as its own file does.
                // An empty one is a table with no fields, as its file shows it.
                if depth > 4 || (shape.fields.is_empty() && shape.value_type.is_none()) {
                    return "table".to_string();
                }
                if shape.fields.is_empty()
                    && let Some(ref val_vt) = shape.value_type {
                    return render_array_or_map(
                        shape.key_type.as_deref(), val_vt, true,
                        |t| self.format_value_type_depth(t, depth + 1),
                    );
                }
                let field_count = shape.fields.len();
                let has_methods = shape.fields.iter()
                    .any(|(_, t)| matches!(t, ValueType::Function(_) | ValueType::FunctionSig(_)));
                if depth >= 1 && ((has_methods && field_count > 2) || field_count > 4) {
                    return format!("{{... {} fields}}", field_count);
                }
                let mut fields: Vec<String> = shape.fields.iter()
                    .map(|(n, t)| format!("{}: {}", n, self.format_value_type_depth(t, depth + 1)))
                    .collect();
                fields.extend(shape.container_types().map(|(k, v)| render_elements(&k, v, |t| self.format_value_type_depth(t, depth + 1))));
                format!("{{ {} }}", fields.join(", "))
            }
            ValueType::TypeVariable(name) => name.clone(),
            ValueType::Userdata => "userdata".to_string(),
            ValueType::Thread => "thread".to_string(),
            ValueType::OpaqueAlias(name, _) => name.clone(),
        }
    }

    /// Like `format_value_type_depth`, but substitutes class-level type
    /// variables (e.g. `T → string`) using `subs` before formatting. Used by
    /// hover on a method of a parameterized-class receiver so the displayed
    /// signature shows the concrete bound types instead of bare `T`. Falls back
    /// to the plain formatter whenever there's nothing to substitute, so it
    /// stays byte-for-byte identical to existing output in the common case.
    pub(super) fn format_type_subst(
        &self,
        vt: &ValueType,
        depth: usize,
        subs: &HashMap<String, ValueType>,
    ) -> String {
        if depth > 8 {
            return "?".to_string();
        }
        if subs.is_empty() || !self.type_contains_type_variable_deep(vt) {
            return self.format_value_type_depth(vt, depth);
        }
        match vt {
            ValueType::TypeVariable(name) => match subs.get(name).cloned().or_else(|| self.indexed_access_type(name, subs)) {
                Some(t) => self.format_value_type_depth(&t, depth),
                None => split_indexed_access(name)
                    .and_then(|(base, key)| Some(format!("{}[{key}]", self.format_value_type_depth(subs.get(base)?, depth + 1))))
                    .unwrap_or_else(|| name.clone()),
            },
            ValueType::Function(Some(func_idx)) => {
                self.format_function_value(*func_idx, depth, Some(subs))
            }
            ValueType::Table(Some(table_idx)) => {
                let table = self.table(*table_idx);
                // Array/map types (no class name, has value_type): recurse into
                // the element/key types so nested `T` is substituted.
                if table.class_name.is_none()
                    && let Some(ref val_vt) = table.value_type
                {
                    if depth > 4 {
                        return "table".to_string();
                    }
                    return render_array_or_map(
                        table.key_type.as_ref(), val_vt, table.is_explicit_map,
                        |t| self.format_type_subst(t, depth + 1, subs),
                    );
                }
                // Named class tables collapse to their name at depth > 0, so the
                // plain formatter is sufficient for nested class references.
                self.format_value_type_depth(vt, depth)
            }
            ValueType::Union(types)
                if types.len() == 2
                    && types.iter().any(|t| matches!(t, ValueType::Nil))
                    && types.iter().any(|t| !matches!(t, ValueType::Nil)) =>
            {
                let other = types.iter().find(|t| !matches!(t, ValueType::Nil)).unwrap();
                let formatted = self.format_type_subst(other, depth + 1, subs);
                if matches!(other, ValueType::Function(Some(_))) {
                    format!("({})?", formatted)
                } else {
                    format!("{}?", formatted)
                }
            }
            ValueType::Union(types) => {
                let parts: Vec<String> = types.iter()
                    .map(|t| self.format_type_subst(t, depth + 1, subs))
                    .collect();
                join_union(&parts)
            }
            ValueType::Intersection(types) => {
                join_intersection(types.iter().map(|t| self.format_type_subst(t, depth + 1, subs)))
            }
            // OpaqueAlias always displays its alias name; the inner type is
            // not shown, so no substitution is needed. Explicit arm avoids
            // the `type_contains_type_variable_deep` guard triggering for an
            // inner TypeVariable and then falling through without effect.
            ValueType::OpaqueAlias(name, _) => name.clone(),
            ValueType::Secret(inner) if !self.secrets_displayed() => self.format_type_subst(inner, depth, subs),
            ValueType::Secret(inner) => format!("secret<{}>", self.format_type_subst(inner, depth + 1, subs)),
            _ => self.format_value_type_depth(vt, depth),
        }
    }

    /// Format an inline [`crate::types::FunctionShape`] (carried by
    /// `ValueType::FunctionSig`) as `fun(params): returns`. Mirrors the tail of
    /// `format_function_value` but reads the self-contained shape instead of an
    /// arena `Function`.
    pub(super) fn format_function_shape(&self, shape: &crate::types::FunctionShape, depth: usize) -> String {
        let mut all_args: Vec<String> = shape.params.iter().map(|p| {
            let suffix = if p.optional { "?" } else { "" };
            // A receiver collapses as its definition shows it (`format_function_value`).
            let param_depth = if p.name == "self" && depth > 0 { depth.max(5) } else { depth + 1 };
            let type_str = self.format_value_type_depth(&p.ty, param_depth);
            format!("{}{}: {}", p.name, suffix, type_str)
        }).collect();
        if shape.is_vararg {
            all_args.push("...".to_string());
        }
        let rets: Vec<String> = shape.returns.iter()
            .map(|vt| self.format_value_type_depth(vt, depth + 1))
            .collect();
        if rets.is_empty() {
            format!("fun({})", all_args.join(", "))
        } else if rets.len() == 1 {
            format!("fun({}): {}", all_args.join(", "), rets[0])
        } else {
            format!("fun({}): {}", all_args.join(", "), join_returns(&rets))
        }
    }

    /// Format a `fun(...)` value, optionally substituting class type variables
    /// via `subs`. Shared implementation used by both `format_value_type_depth`
    /// (no subs) and `format_type_subst` (with subs).
    pub(super) fn format_function_value(
        &self,
        func_idx: FunctionIndex,
        depth: usize,
        subs: Option<&HashMap<String, ValueType>>,
    ) -> String {
        let func = self.func(func_idx);
        let args: Vec<String> = func.args.iter().enumerate().map(|(i, &sym_idx)| {
            let name = match &self.sym(sym_idx).id {
                SymbolIdentifier::Name(n) => n.clone(),
                _ => "?".to_string(),
            };
            let optional = func.param_optional.get(i).copied().unwrap_or(false);
            let ann_has_nil = func.param_annotations.get(i)
                .is_some_and(crate::annotations::annotation_type_is_nullable);
            let suffix = if optional && !ann_has_nil { "?" } else { "" };
            let type_str = if let Some(s) = subs {
                self.param_annotation_text_subst(func, i, s)
            } else {
                self.param_annotation_text(func, i)
            }.or_else(|| {
                self.ir.param_decl_type(func, i)
                    .map(|rt| {
                        let display_type = if optional && !ann_has_nil { rt.strip_nil() } else { rt.clone() };
                        let effective_depth = if name == "self" && depth > 0 {
                            depth.max(5)
                        } else {
                            depth + 1
                        };
                        if let Some(s) = subs {
                            self.format_type_subst(&display_type, effective_depth, s)
                        } else {
                            self.format_type_depth(&display_type, effective_depth)
                        }
                    })
            });
            match type_str {
                Some(t) => format!("{}{}: {}", name, suffix, t),
                None => format!("{}{}", name, suffix),
            }
        }).collect();
        let mut all_args = args;
        if func.is_vararg {
            let vararg_str = match &func.vararg_annotation {
                Some(ann) => format_vararg_param(ann),
                None => "...".to_string(),
            };
            all_args.push(vararg_str);
        }
        let no_subs = HashMap::default();
        let effective_subs = subs.unwrap_or(&no_subs);
        // `func` already reflects any precise cross-file return types via the
        // per-file overlay (`func()` consults it for deferred external functions).
        let rets: Vec<String> = if func.returns_self {
            vec![self.self_return_text(func, effective_subs)]
        } else if !func.return_annotations.is_empty() {
            func.return_annotations.iter().enumerate().map(|(i, vt)| {
                let formatted = if let Some(s) = subs {
                    self.format_type_subst(vt, depth + 1, s)
                } else {
                    self.format_value_type_depth(vt, depth + 1)
                };
                format_vararg_return(formatted, i, func)
            }).collect()
        } else {
            self.format_inferred_returns_shown(func_idx, depth + 1)
        };
        if rets.is_empty() {
            format!("fun({})", all_args.join(", "))
        } else if rets.len() == 1 {
            format!("fun({}): {}", all_args.join(", "), rets[0])
        } else {
            format!("fun({}): {}", all_args.join(", "), join_returns(&rets))
        }
    }

    /// Check if a symbol is a function parameter.
    pub fn is_param_symbol(&self, symbol_idx: SymbolIndex) -> bool {
        if symbol_idx.is_external() {
            return false;
        }
        self.ir.functions.iter().any(|f| f.args.contains(&symbol_idx))
    }

    /// Whether an EXT-space symbol came from the precomputed WoW API stubs
    /// (vs. being discovered by the workspace scan of user code).
    pub fn is_stub_symbol(&self, symbol_idx: SymbolIndex) -> bool {
        symbol_idx.is_external() && (symbol_idx.ext_offset()) < self.ir.ext.stub_symbols_end
    }

    pub(super) fn is_param_optional(&self, symbol_idx: SymbolIndex) -> bool {
        if symbol_idx.is_external() {
            return false;
        }
        for f in &self.ir.functions {
            if let Some(pos) = f.args.iter().position(|&s| s == symbol_idx) {
                return f.param_optional.get(pos).copied().unwrap_or(false);
            }
        }
        false
    }

    /// Find the raw `AnnotationType` for a param symbol by locating its function.
    pub(super) fn find_param_annotation_raw(&self, symbol_idx: SymbolIndex) -> Option<&crate::annotations::AnnotationType> {
        if symbol_idx.is_external() {
            return None;
        }
        for func in &self.ir.functions {
            if let Some(pos) = func.args.iter().position(|&s| s == symbol_idx) {
                return func.param_annotations.get(pos);
            }
        }
        None
    }

    /// If `ann` reduces to a single reference to a function-typed alias (optionally
    /// wrapped in `NonNil` or `Union(T, nil)`, and possibly chained through other
    /// aliases like `@alias A = B` where `B = fun(...)`), return the expanded
    /// `fun(...)` signature. Returns `None` for non-alias annotations, non-function
    /// aliases, or composite types like unions/intersections with multiple members.
    pub(super) fn expand_alias_fun_signature(&self, ann: &crate::annotations::AnnotationType) -> Option<String> {
        let (fun_ann, _) = crate::annotations::reduce_to_fun_alias(
            ann, &self.ir.alias_fun_types, &self.ir.ext.alias_fun_types,
        )?;
        Some(crate::annotations::format_annotation_type(fun_ann))
    }

    /// The hover doc `@param` gives the parameter `symbol_idx` declares.
    pub(super) fn param_doc(&self, symbol_idx: SymbolIndex) -> Option<HoverDoc> {
        if symbol_idx.is_external() {
            return None;
        }
        self.ir.local_functions().find_map(|(func_idx, func)| {
            let pos = func.args.iter().position(|&s| s == symbol_idx)?;
            let description = func.param_descriptions.get(pos)?.as_ref()?;
            Some(self.link_doc(description, || self.function_see_site(func_idx)))
        })
    }

    /// Find the annotation text for a param symbol by locating its function.
    /// Returns the formatted annotation with nil members stripped (since the
    /// caller adds `?` for optional/nil-containing types).
    pub(super) fn find_param_annotation_text(&self, symbol_idx: SymbolIndex) -> Option<String> {
        if symbol_idx.is_external() {
            return None;
        }
        for func in &self.ir.functions {
            if let Some(pos) = func.args.iter().position(|&s| s == symbol_idx) {
                let ann = func.param_annotations.get(pos)?;
                if matches!(ann, crate::annotations::AnnotationType::Simple(s) if s.is_empty()) {
                    return None;
                }
                if self.annotation_has_unresolvable(ann, &func.generics) {
                    return None;
                }
                // Strip nil from union annotations (added by `?` suffix syntax)
                return Some(Self::format_annotation_stripping_nil(ann));
            }
        }
        None
    }

    /// Format an annotation type, removing nil from union members.
    pub(super) fn format_annotation_stripping_nil(ann: &crate::annotations::AnnotationType) -> String {
        use crate::annotations::AnnotationType;
        if let AnnotationType::Union(parts) = ann {
            let non_nil: Vec<_> = parts.iter()
                .filter(|p| !matches!(p, AnnotationType::Simple(s) if s == "nil"))
                .collect();
            if non_nil.len() < parts.len() {
                // Had nil — format without it
                return non_nil.iter()
                    .map(|p| crate::annotations::format_annotation_type(p))
                    .collect::<Vec<_>>()
                    .join(" | ");
            }
        }
        crate::annotations::format_annotation_type(ann)
    }

    /// Get the formatted annotation text for a function parameter, if it has
    /// a non-empty annotation. This preserves alias names like `ThemeColorKey`
    /// instead of expanding them to their underlying union.
    /// Skips annotations containing unresolvable names (e.g. generic type
    /// variables from a parent scope like `T`), so the resolved concrete type
    /// is shown instead.
    pub(super) fn param_annotation_text(&self, func: &Function, param_idx: usize) -> Option<String> {
        let ann = func.param_annotations.get(param_idx)?;
        match ann {
            crate::annotations::AnnotationType::Simple(s) if s.is_empty() => None,
            _ => {
                if self.annotation_has_unresolvable(ann, &func.generics) {
                    return None;
                }
                // For named params, VarArgs(...) doesn't make sense — unwrap to
                // just the inner type (e.g. `...any?` → `any?`).
                let effective = match ann {
                    crate::annotations::AnnotationType::VarArgs(inner) => inner.as_ref(),
                    other => other,
                };
                let formatted = crate::annotations::format_annotation_type(effective);
                // If the formatted result is empty or just "?" (from VarArgs
                // wrapping an empty base type in old precomputed stubs), normalize
                // to "any?" since the annotation intent is "optional any value".
                if formatted.is_empty() {
                    return None;
                }
                if formatted == "?" {
                    return Some("any?".to_string());
                }
                Some(formatted)
            }
        }
    }

    /// Like `param_annotation_text` but substitutes class type variables (e.g.
    /// `T → string`) from `subs` into the raw annotation before formatting. This
    /// is what lets hover show concrete bound types for a method called on a
    /// parameterized-class receiver — the raw `@param func fun(value: T)` would
    /// otherwise short-circuit before any resolved-type substitution applied.
    pub(super) fn param_annotation_text_subst(
        &self,
        func: &Function,
        param_idx: usize,
        subs: &HashMap<String, ValueType>,
    ) -> Option<String> {
        if subs.is_empty() {
            return self.param_annotation_text(func, param_idx);
        }
        let raw = func.param_annotations.get(param_idx)?;
        let ann = self.substitute_annotation_type_vars(raw, subs);
        match &ann {
            crate::annotations::AnnotationType::Simple(s) if s.is_empty() => None,
            _ => {
                // A bound `boolean?` or `A & B` is no type name, but the resolved type
                // the caller falls back to lacks a class's type args, so those of a
                // class are checked before substituting, as a return's are
                // (`return_annotation_text_subst`).
                let is_class = raw.parameterized().is_some_and(|(base, _)| base != "table");
                let unresolvable = if is_class {
                    let mut gen_ctx: Vec<(String, Option<ValueType>)> = func.generics.clone();
                    gen_ctx.extend(subs.keys().map(|k| (k.clone(), None)));
                    self.annotation_has_unresolvable(raw, &gen_ctx)
                } else {
                    self.annotation_has_unresolvable(&ann, &func.generics)
                };
                if unresolvable {
                    return None;
                }
                let effective = match &ann {
                    crate::annotations::AnnotationType::VarArgs(inner) => inner.as_ref(),
                    other => other,
                };
                let formatted = crate::annotations::format_annotation_type(effective);
                if formatted.is_empty() {
                    return None;
                }
                if formatted == "?" {
                    return Some("any?".to_string());
                }
                Some(formatted)
            }
        }
    }

    /// Format the `@return self` text for a method, expanding to `self<X>` when
    /// the method has `@return self<X>` re-parameterization args. When `subs`
    /// contains bindings for type variables in the args (e.g. `T → string?`),
    /// the concrete types are shown instead of the raw annotation variables.
    pub(super) fn self_return_text(&self, func: &Function, subs: &HashMap<String, ValueType>) -> String {
        match &func.returns_self_type_args {
            Some(args) if !args.is_empty() => {
                let inner = args.iter()
                    .map(|arg| self.format_self_return_arg(arg, subs))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("self<{inner}>")
            }
            _ => "self".to_string(),
        }
    }

    /// Format a single `@return self<X>` type argument, substituting type
    /// variables from `subs`. Handles `Simple("T")` (bare type variables),
    /// `NonNil(Simple("T"))` (stripping nil from the substituted type),
    /// `Union(members)` (recursively formatting each member with dedup), and
    /// `Intersection(members)`.
    /// More complex annotation types containing type variables
    /// (e.g. `Parameterized("Foo", [Simple("T")])`) fall through to raw
    /// formatting without substitution.
    pub(super) fn format_self_return_arg(&self, arg: &crate::annotations::AnnotationType, subs: &HashMap<String, ValueType>) -> String {
        use crate::annotations::AnnotationType;
        match arg {
            AnnotationType::Simple(name) => {
                if let Some(vt) = subs.get(name.as_str()) {
                    self.format_type_depth(vt, 1)
                } else {
                    crate::annotations::format_annotation_type(arg)
                }
            }
            AnnotationType::NonNil(inner) => {
                if let AnnotationType::Simple(name) = inner.as_ref()
                    && let Some(vt) = subs.get(name.as_str())
                {
                    return self.format_type_depth(&vt.strip_nil(), 1);
                }
                crate::annotations::format_annotation_type(arg)
            }
            AnnotationType::Union(members) => {
                let mut parts: Vec<String> = Vec::new();
                for member in members {
                    let formatted = self.format_self_return_arg(member, subs);
                    if !parts.contains(&formatted) {
                        parts.push(formatted);
                    }
                }
                parts.join(" | ")
            }
            AnnotationType::Intersection(members) => join_intersection(members.iter().flat_map(|member| {
                // One bound to an intersection adds the members it has, as in the call's type.
                if let AnnotationType::Simple(name) = member
                    && let Some(ValueType::Intersection(bound)) = subs.get(name.as_str())
                {
                    return bound.iter().map(|ty| self.format_type_depth(ty, 1)).collect();
                }
                vec![ensure_sufficient_stack(|| self.format_self_return_arg(member, subs))]
            })),
            _ => crate::annotations::format_annotation_type(arg),
        }
    }

    /// Format the raw `@return` annotation at `index` for a parameterized class
    /// type (e.g. `Schema<T>` / `Schema<string?>`), applying any class type-var
    /// substitution from the receiver. The resolved `return_annotations` drop
    /// class type args (they're tracked out-of-band), so a return like
    /// `Schema<string?>` would otherwise display as the bare `Schema`; the raw
    /// annotation is the only place the `<...>` survives. Returns None when
    /// there is no raw annotation, when it is not a parameterized class type (or
    /// one with `?`, shown, or `!`, which a return shows as non-nil), or when it
    /// references an unresolvable type — the caller then falls back to the
    /// resolved return type formatting (preserving all other shapes such as
    /// aliases, `fun()`, plain classes, and primitives).
    pub(super) fn return_annotation_text_subst(
        &self,
        func: &Function,
        index: usize,
        subs: &HashMap<String, ValueType>,
    ) -> Option<String> {
        let raw = func.return_annotations_raw.get(index)?;
        let effective = match raw {
            crate::annotations::AnnotationType::VarArgs(inner) => inner.as_ref(),
            other => other,
        };
        // Only override the resolved formatting for parameterized class types,
        // whose type args the resolved return type discards. All other shapes
        // keep their existing resolved formatting.
        let (base, args) = effective.parameterized()?;
        let optional = matches!(effective, crate::annotations::AnnotationType::Union(_));
        let effective = &crate::annotations::AnnotationType::Parameterized(base.to_string(), args.to_vec());
        // Gate on the *raw* annotation's type references, treating the
        // substitution keys (the class type vars being bound) as resolvable.
        // We can't gate on the post-substitution annotation because that
        // formats concrete types back into `Simple` leaves (e.g. `string?`),
        // which aren't valid type names and would be wrongly rejected.
        let mut gen_ctx: Vec<(String, Option<ValueType>)> = func.generics.clone();
        gen_ctx.extend(subs.keys().map(|k| (k.clone(), None)));
        if self.annotation_has_unresolvable(effective, &gen_ctx) {
            return None;
        }
        let ann = self.substitute_annotation_type_vars(effective, subs);
        let formatted = crate::annotations::format_annotation_type(&ann);
        if formatted.is_empty() || formatted == "?" {
            return None;
        }
        Some(if optional { format!("{formatted}?") } else { formatted })
    }

    /// Recursively replace `Simple(name)` annotation leaves whose name is a key in
    /// `subs` with the formatted concrete type. Used by `param_annotation_text_subst`
    /// to render bound class type variables.
    pub(super) fn substitute_annotation_type_vars(
        &self,
        ann: &crate::annotations::AnnotationType,
        subs: &HashMap<String, ValueType>,
    ) -> crate::annotations::AnnotationType {
        use crate::annotations::{AnnotationType as AT, ParamInfo, TuplePosition};
        match ann {
            AT::Simple(s) => match subs.get(s) {
                Some(vt) => AT::Simple(self.format_value_type_depth(vt, 1)),
                None => ann.clone(),
            },
            AT::Union(parts) => AT::Union(parts.iter().map(|p| self.substitute_annotation_type_vars(p, subs)).collect()),
            AT::Intersection(parts) => AT::Intersection(parts.iter().map(|p| self.substitute_annotation_type_vars(p, subs)).collect()),
            AT::Array(inner) => AT::Array(Box::new(self.substitute_annotation_type_vars(inner, subs))),
            AT::Parameterized(base, args) => AT::Parameterized(base.clone(), args.iter().map(|a| self.substitute_annotation_type_vars(a, subs)).collect()),
            AT::Backtick(inner) => AT::Backtick(Box::new(self.substitute_annotation_type_vars(inner, subs))),
            AT::NonNil(inner) => AT::NonNil(Box::new(self.substitute_annotation_type_vars(inner, subs))),
            AT::VarArgs(inner) => AT::VarArgs(Box::new(self.substitute_annotation_type_vars(inner, subs))),
            AT::Fun(params, returns, is_vararg) => AT::Fun(
                params.iter().map(|p| ParamInfo {
                    name: p.name.clone(),
                    typ: self.substitute_annotation_type_vars(&p.typ, subs),
                    optional: p.optional,
                    description: p.description.clone(),
                }).collect(),
                returns.iter().map(|r| self.substitute_annotation_type_vars(r, subs)).collect(),
                *is_vararg,
            ),
            AT::TableLiteral(fields) => AT::TableLiteral(
                fields.iter().map(|(n, ft)| (n.clone(), self.substitute_annotation_type_vars(ft, subs))).collect(),
            ),
            AT::IndexedAccess(base, key) => {
                let access = crate::annotations::format_annotation_type(ann);
                if let Some(vt) = self.indexed_access_type(&access, subs) {
                    return AT::Simple(self.format_value_type_depth(&vt, 1));
                }
                let substituted_base = subs.get(base)
                    .map(|vt| self.format_value_type_depth(vt, 1))
                    .unwrap_or_else(|| base.clone());
                AT::IndexedAccess(
                    substituted_base,
                    Box::new(self.substitute_annotation_type_vars(key, subs)),
                )
            }
            AT::Tuple(positions, desc) => AT::Tuple(
                positions.iter().map(|p| TuplePosition {
                    typ: self.substitute_annotation_type_vars(&p.typ, subs),
                    name: p.name.clone(),
                }).collect(),
                desc.clone(),
            ),
            // `keyof self` needs no substitution; `keyof <generic>` is resolved at
            // the call site via the receiver's generic bindings.
            AT::KeyOf(_) => ann.clone(),
        }
    }

    /// Check if an annotation type contains any Simple names that can't be
    /// resolved to a known type, class, or alias. This detects stale generic
    /// type variables (e.g. `T` from a parent scope) that were substituted
    /// during resolution but remain in the raw annotation.
    pub(super) fn annotation_has_unresolvable(
        &self, ann: &crate::annotations::AnnotationType,
        generics: &[(String, Option<ValueType>)],
    ) -> bool {
        use crate::annotations::AnnotationType;
        match ann {
            AnnotationType::Simple(s) => {
                match s.as_str() {
                    "" | "nil" | "boolean" | "bool" | "true" | "false"
                    | "number" | "integer" | "string" | "table"
                    | "function" | "fun" | "any" | "self" => false,
                    _ if s.starts_with('"') || s.starts_with('\'') => false,
                    _ if s.starts_with("fun(") => false,
                    _ if generics.iter().any(|(g, _)| g == s) => false,
                    _ if self.ir.classes.contains_key(s) => false,
                    _ if self.ir.aliases.contains_key(s) => false,
                    _ if self.ir.ext.classes.contains_key(s.as_str()) => false,
                    _ if self.ir.ext.aliases.contains_key(s.as_str()) => false,
                    _ => true,
                }
            }
            AnnotationType::Union(parts) => parts.iter().any(|p| self.annotation_has_unresolvable(p, generics)),
            AnnotationType::Intersection(parts) => parts.iter().any(|p| self.annotation_has_unresolvable(p, generics)),
            AnnotationType::Array(inner) => self.annotation_has_unresolvable(inner, generics),
            AnnotationType::Parameterized(base, args) => {
                self.annotation_has_unresolvable(&AnnotationType::Simple(base.clone()), generics)
                    || args.iter().any(|a| self.annotation_has_unresolvable(a, generics))
            }
            AnnotationType::Backtick(inner) => self.annotation_has_unresolvable(inner, generics),
            AnnotationType::NonNil(inner) => self.annotation_has_unresolvable(inner, generics),
            AnnotationType::Fun(params, returns, _) => {
                params.iter().any(|p| self.annotation_has_unresolvable(&p.typ, generics))
                    || returns.iter().any(|r| self.annotation_has_unresolvable(r, generics))
            }
            AnnotationType::TableLiteral(fields) => {
                fields.iter().any(|(_, ft)| self.annotation_has_unresolvable(ft, generics))
            }
            AnnotationType::VarArgs(inner) => self.annotation_has_unresolvable(inner, generics),
            AnnotationType::IndexedAccess(base, key) => {
                (!generics.iter().any(|(g, _)| g == base)
                    && self.annotation_has_unresolvable(&AnnotationType::Simple(base.clone()), generics))
                || self.annotation_has_unresolvable(key, generics)
            }
            AnnotationType::Tuple(positions, _) => positions.iter().any(|p| self.annotation_has_unresolvable(&p.typ, generics)),
            // `keyof X` always resolves to a string-literal union; target validity
            // is reported separately by `undefined-doc-name`.
            AnnotationType::KeyOf(_) => false,
        }
    }

    /// Format a function in declaration style for hover: `function name(params)\n  -> ret`
    /// If `skip_self` is true, the first "self" parameter is omitted (colon-style methods).
    /// Format inferred return types (no `@return` annotation case). Returns
    /// empty when there are no value-returning return statements (void).
    /// When there are inferred returns and the function has an implicit nil
    /// return, nil is unioned into each resolved position.
    pub fn format_inferred_returns(&self, func: &Function, depth: usize) -> Vec<String> {
        self.format_inferred_returns_with(func, None, depth)
    }

    /// As [`Self::format_inferred_returns`], for display: the local function
    /// `func_idx` returning an external class's instance carrying fields this file
    /// writes through it shows them (`Class & { … }`), as other files read it
    /// ([`crate::analysis::deferred::carried_return_type`]). Annotation generators
    /// write the plain form, a `{… N fields}` shape having no annotation syntax.
    pub fn format_inferred_returns_shown(&self, func_idx: FunctionIndex, depth: usize) -> Vec<String> {
        self.format_inferred_returns_with(self.func(func_idx), Some(func_idx).filter(|idx| !idx.is_external()), depth)
    }

    fn format_inferred_returns_with(&self, func: &Function, carry: Option<FunctionIndex>, depth: usize) -> Vec<String> {
        // `@return built: Parent` returns the table the calls built, a `Parent`
        // in every file, whatever its body returns.
        if func.returns_built && let Some(parent) = &func.returns_built_parent {
            return vec![parent.clone()];
        }
        // When synthesized return-only overloads exist, derive the summary type
        // per position by unioning across the overloads. This is more accurate
        // than reading FunctionRet symbols which may hold stale placeholder types
        // (e.g. `Any` from before the overload refinement fixpoint settles).
        let return_only: Vec<&ResolvedOverload> = func.overloads.iter()
            .filter(|o| o.is_return_only).collect();
        if !return_only.is_empty() {
            return Self::return_only_overload_summary(&return_only)
                .iter()
                .map(|t| self.format_type_depth(t, depth))
                .collect();
        }
        let inferred = dedup_return_types(&self.ir, &func.rets);
        let implicit_nil = func.implicit_nil_return;
        if inferred.is_empty() {
            return vec![];
        }
        // An external class's instance carrying fields this file writes through it
        // reads as `Class & { … }` in other files, so here too; so does this file's
        // call's object of one (`local f = CreateFrame(...)` + `function f:m()`).
        let ext_member = |m: &ValueType| match m {
            ValueType::Table(Some(idx)) => idx.is_external()
                || matches!(self.ir.instance_class(m), Some(ValueType::Table(Some(class))) if class.is_external()),
            _ => false,
        };
        let ext_value = |t: &ValueType| match t {
            ValueType::Intersection(members) => members.iter().any(ext_member),
            other => ext_member(other),
        };
        // One of several values (`{} | Frame`) carries them as one alone does.
        let ext_instance = |t: &ValueType| match t.strip_nil() {
            ValueType::Union(members) => members.iter().any(ext_value),
            other => ext_value(&other),
        };
        inferred.iter().enumerate().map(|(slot, rt)| match rt.as_ref() {
            Some(rt) => {
                let carried = carry
                    .filter(|_| ext_instance(rt))
                    .and_then(|idx| crate::analysis::deferred::carried_return_type(self, idx, slot, rt));
                let rt = carried.as_ref().unwrap_or(rt);
                let display = if implicit_nil && !rt.contains_nil() && !matches!(rt, ValueType::Any) {
                    ValueType::make_union(vec![rt.clone(), ValueType::Nil])
                } else {
                    rt.clone()
                };
                self.format_type_depth(&display, depth)
            }
            // Unresolved position: leave as `?` — we don't know the type,
            // and artificially narrowing to `nil` would be misleading.
            None => "?".to_string(),
        }).collect()
    }

    /// Per-position summary `ValueType`s across the given return-only overloads:
    /// the union of each overload's slot type. Mirrors the overload branch of
    /// `format_inferred_returns`, but returns types rather than formatted strings
    /// so the cross-file deferred harvest can store the same per-slot summary the
    /// definition site displays (e.g. correlated `(number,number)|(nil,nil)` →
    /// `number?, number?`).
    pub fn return_only_overload_summary(return_only: &[&ResolvedOverload]) -> Vec<ValueType> {
        let max_arity = return_only.iter().map(|o| o.returns.len()).max().unwrap_or(0);
        (0..max_arity)
            .map(|pos| {
                let mut types: Vec<ValueType> = Vec::new();
                for o in return_only {
                    let vt = o.return_type_at(pos);
                    if !types.contains(&vt) {
                        types.push(vt);
                    }
                }
                ValueType::make_union(types)
            })
            .collect()
    }

    /// Per-slot inferred return `ValueType`s for a function with no `@return`,
    /// matching `format_inferred_returns` but yielding types (unresolved slots →
    /// `Any`). Used by the cross-file deferred harvest so a cross-file caller's
    /// base return slots equal the definition-site summary.
    pub fn inferred_return_types(&self, func: &Function) -> Vec<ValueType> {
        inferred_return_types(&self.ir, func)
    }

    /// Recognizes the FrameXML "static factory" idiom for stub generation: a
    /// namespace function like `UiMapPoint.CreateFromCoordinates` that builds and
    /// returns a plain table which is structurally an instance of the `@class`
    /// sharing the namespace name. When the function has no `@return` and its sole
    /// inferred return is an anonymous (non-nominal) table shape whose every field
    /// key is a declared field of the class `class_name`, returns `true` so the
    /// generated stub can read `@return <class_name>` instead of an anonymous
    /// `{...}` shape — which no nominal `<class_name>` parameter would accept.
    pub fn inferred_return_matches_class(&self, func: &Function, class_name: &str) -> bool {
        // The namespace must name a known @class.
        let Some(&class_idx) = self.ir.classes.get(class_name)
            .or_else(|| self.ir.ext.classes.get(class_name)) else { return false };
        // Only a single-slot return that is an anonymous, struct-shaped table
        // (no class_name, no array/dict portion) is a factory-return candidate.
        let rets = self.inferred_return_types(func);
        let [ValueType::Table(Some(shape_idx))] = rets.as_slice() else { return false };
        let shape = self.ir.table(*shape_idx);
        if shape.class_name.is_some()
            || shape.fields.is_empty()
            || !shape.array_fields.is_empty()
            || shape.key_type.is_some()
        {
            return false;
        }
        // Every key the factory populates must be a declared field of the class
        // (its own or inherited); an unexpected key means it isn't an instance.
        let class_fields = crate::analysis::collect_class_fields_impl(
            &self.ir, &self.resolved_expr_cache, class_idx,
        );
        let declared: HashSet<&str> = class_fields.iter().map(|(n, _, _)| n.as_str()).collect();
        shape.fields.keys().all(|k| declared.contains(k.as_str()))
    }

    /// Like `format_inferred_returns` but collapses anonymous shape tables for inlay hints.
    pub(super) fn format_inferred_returns_for_hint(&self, func: &Function) -> Vec<String> {
        // Same overload-based summary as format_inferred_returns.
        let return_only: Vec<&ResolvedOverload> = func.overloads.iter()
            .filter(|o| o.is_return_only).collect();
        if !return_only.is_empty() {
            let max_arity = return_only.iter().map(|o| o.returns.len()).max().unwrap_or(0);
            let mut result = Vec::new();
            for pos in 0..max_arity {
                let mut types: Vec<ValueType> = Vec::new();
                for o in &return_only {
                    let vt = o.return_type_at(pos);
                    if !types.contains(&vt) {
                        types.push(vt);
                    }
                }
                let merged = ValueType::make_union(types);
                result.push(self.format_type_for_hint(&merged));
            }
            return result;
        }
        let inferred = dedup_return_types(&self.ir, &func.rets);
        let implicit_nil = func.implicit_nil_return;
        if inferred.is_empty() {
            return vec![];
        }
        inferred.iter().map(|rt| match rt.as_ref() {
            Some(rt) => {
                let display = if implicit_nil && !rt.contains_nil() && !matches!(rt, ValueType::Any) {
                    ValueType::make_union(vec![rt.clone(), ValueType::Nil])
                } else {
                    rt.clone()
                };
                self.format_type_for_hint(&display)
            }
            None => "?".to_string(),
        }).collect()
    }

    pub(super) fn format_function_decl(
        &self,
        func_idx: FunctionIndex,
        name: &str,
        skip_self: bool,
        subs: Option<&HashMap<String, ValueType>>,
    ) -> String {
        let empty = HashMap::default();
        let subs = subs.unwrap_or(&empty);
        let func = self.func(func_idx);
        let args: Vec<String> = func.args.iter().enumerate()
            .filter(|&(i, &sym_idx)| {
                if skip_self && i == 0
                    && let SymbolIdentifier::Name(ref n) = self.sym(sym_idx).id {
                        return n != "self";
                    }
                true
            })
            .map(|(i, &sym_idx)| {
                let param_name = match &self.sym(sym_idx).id {
                    SymbolIdentifier::Name(n) => n.clone(),
                    _ => "?".to_string(),
                };
                let optional = func.param_optional.get(i).copied().unwrap_or(false);
                let ann_has_nil = func.param_annotations.get(i)
                    .is_some_and(crate::annotations::annotation_type_is_nullable);
                let suffix = if optional && !ann_has_nil { "?" } else { "" };
                // Prefer raw annotation text (preserves alias names) over resolved type
                let type_str = self.param_annotation_text_subst(func, i, subs)
                    .or_else(|| {
                        // Use the declaration version only (the type from @param), not a
                        // later version from type-guard narrowing in the body.
                        self.ir.param_decl_type(func, i)
                            .map(|rt| {
                                let display_type = if optional && !ann_has_nil { rt.strip_nil() } else { rt.clone() };
                                self.format_type_subst(&display_type, 1, subs)
                            })
                    });
                match type_str {
                    Some(t) => format!("{}{}: {}", param_name, suffix, t),
                    None => format!("{}{}", param_name, suffix),
                }
            }).collect();
        let mut all_args = args;
        if func.is_vararg {
            let vararg_str = match &func.vararg_annotation {
                Some(ann) => format_vararg_param(ann),
                None => "...".to_string(),
            };
            all_args.push(vararg_str);
        }
        // `func` already reflects any precise cross-file return types and
        // correlated overloads via the per-file overlay (`func()` consults it for
        // deferred external functions), so plain `func.*` reads are precise.
        let rets: Vec<String> = if func.returns_self {
            vec![self.self_return_text(func, subs)]
        } else if !func.return_annotations.is_empty() {
            func.return_annotations.iter().enumerate().map(|(i, vt)| {
                // Prefer the raw annotation (preserves `Parameterized` class
                // type args like `Schema<T>`) with the receiver's class type-var
                // substitution applied, so a method on a `Stream<string>` shows
                // `-> Schema<string>` instead of the bare resolved `Schema`.
                let formatted = self.return_annotation_text_subst(func, i, subs)
                    .unwrap_or_else(|| self.format_type_subst(vt, 1, subs));
                let with_vararg = format_vararg_return(formatted, i, func);
                // Prepend `label: ` if a label exists for this position
                match func.return_labels.get(i).and_then(|n| n.as_ref()) {
                    Some(label) => format!("{}: {}", label, with_vararg),
                    None => with_vararg,
                }
            }).collect()
        } else {
            self.format_inferred_returns_shown(func_idx, 1)
        };
        let args_joined = all_args.join(", ");
        let single_line = format!("function {}({})", name, args_joined);
        let mut result = if single_line.len() > 80 && all_args.len() > 1 {
            format!("function {}(\n  {}\n)", name, all_args.join(",\n  "))
        } else {
            single_line
        };
        if !rets.is_empty() {
            result.push_str(&format!("\n  -> {}", join_returns(&rets)));
        }
        // Partition overloads: return-only overloads render as a "cases:" table
        // below the primary signature (they don't vary the param list, so stacking
        // them as separate `function name(...)` blocks would be visual noise).
        // Regular overloads continue to stack above as before.
        if !func.overloads.is_empty() {
            for overload in &func.overloads {
                if overload.is_return_only { continue; }
                let ov_args: Vec<String> = overload.params.iter()
                    .filter(|p| !(skip_self && p.name == "self"))
                    .map(|p| {
                        let opt = if p.optional { "?" } else { "" };
                        match &p.typ {
                            Some(vt) => format!("{}{}: {}", p.name, opt, self.format_type_subst(vt, 1, subs)),
                            None => format!("{}{}", p.name, opt),
                        }
                    }).collect();
                let ov_rets: Vec<String> = if let Some(ref self_args) = overload.returns_self_type_args {
                    if self_args.is_empty() {
                        vec!["self".to_string()]
                    } else {
                        let inner = self_args.iter()
                            .map(|arg| self.format_self_return_arg(arg, subs))
                            .collect::<Vec<_>>()
                            .join(", ");
                        vec![format!("self<{inner}>")]
                    }
                } else {
                    overload.returns.iter()
                        .map(|vt| self.format_type_subst(vt, 1, subs))
                        .collect()
                };
                let ov_args_joined = ov_args.join(", ");
                let ov_single = format!("\nfunction {}({})", name, ov_args_joined);
                let mut ov_line = if ov_single.len() > 81 && ov_args.len() > 1 {
                    format!("\nfunction {}(\n  {}\n)", name, ov_args.join(",\n  "))
                } else {
                    ov_single
                };
                if !ov_rets.is_empty() {
                    ov_line.push_str(&format!("\n  -> {}", join_returns(&ov_rets)));
                }
                result.push_str(&ov_line);
            }

            // Return-only overloads → cases table. Synthesized cases (from
            // `synthesize_correlated_return_overloads`) have no `@return` source
            // and no descriptions — mark them as inferred so hover doesn't imply
            // the author wrote them.
            let return_only: Vec<&ResolvedOverload> = func.overloads.iter()
                .filter(|o| o.is_return_only).collect();
            if !return_only.is_empty() {
                let mut rows: Vec<(String, Option<String>)> = return_only.iter().map(|ovl| {
                    let parts: Vec<String> = ovl.returns.iter()
                        .map(|vt| self.format_type_subst(vt, 1, subs))
                        .collect();
                    (format!("({})", parts.join(", ")), ovl.description.clone())
                }).collect();
                // Deduplicate identical formatted tuples (can arise when
                // different annotation representations resolve to the same type).
                rows.dedup_by(|a, b| a.0 == b.0);
                let widest = rows.iter().map(|(t, _)| t.len()).max().unwrap_or(0);
                let synthesized = func.return_annotations.is_empty();
                result.push_str(if synthesized { "\n  cases (inferred):" } else { "\n  cases:" });
                for (tuple_str, desc) in rows {
                    match desc {
                        Some(d) => result.push_str(&format!("\n    {:<width$}  -- {}", tuple_str, crate::annotations::plain_doc_text(&d), width = widest)),
                        None => result.push_str(&format!("\n    {}", tuple_str)),
                    }
                }
            }
        }
        result
    }

    pub(super) fn format_overload(&self, overload: &ResolvedOverload) -> String {
        let args: Vec<String> = overload.params.iter().map(|p| {
            let opt = if p.optional { "?" } else { "" };
            match &p.typ {
                Some(vt) => format!("{}{}: {}", p.name, opt, self.format_value_type_depth(vt, 1)),
                None => format!("{}{}", p.name, opt),
            }
        }).collect();
        let rets: Vec<String> = overload.returns.iter()
            .map(|vt| self.format_value_type_depth(vt, 1))
            .collect();
        if rets.is_empty() {
            format!("fun({})", args.join(", "))
        } else if rets.len() == 1 {
            format!("fun({}): {}", args.join(", "), rets[0])
        } else {
            format!("fun({}): {}", args.join(", "), join_returns(&rets))
        }
    }
}

/// Whether a union carries enough string/number literal members to make a long
/// hint. Shares the count threshold (3) with `format_value_type_depth`'s
/// `MAX_STRING_LITERALS`, but note the two predicates differ: that truncation
/// counts only `String(Some(_))` (so number-literal unions are never shortened
/// to `… | (N more)` there), whereas this also counts `NumberLiteral(_)` — a
/// long number-literal union has no inline-truncation path and relies on the
/// widen step below to stay short.
fn literal_union_is_long(members: &[ValueType]) -> bool {
    const MAX_LITERALS: usize = 3;
    let literal_count = members.iter()
        .filter(|m| matches!(m, ValueType::String(Some(_)) | ValueType::NumberLiteral(_)))
        .count();
    literal_count > MAX_LITERALS
}

/// Widen a union whose members are all literal/primitive scalars to its base
/// primitive(s), e.g. `"A" | "B" | "C" | "D"` → `string`. Returns `None` if any
/// member is a richer type, so a union carrying a real type keeps its detail.
fn widen_literal_union(members: &[ValueType]) -> Option<String> {
    let (mut has_string, mut has_number, mut has_boolean, mut has_nil) = (false, false, false, false);
    for m in members {
        match m {
            ValueType::String(_) => has_string = true,
            ValueType::NumberLiteral(_) | ValueType::Number => has_number = true,
            ValueType::Boolean(_) => has_boolean = true,
            ValueType::Nil => has_nil = true,
            _ => return None,
        }
    }
    let mut bases: Vec<&str> = Vec::new();
    if has_string { bases.push("string"); }
    if has_number { bases.push("number"); }
    if has_boolean { bases.push("boolean"); }
    if bases.is_empty() { return None; }
    let base = bases.join(" | ");
    Some(match (bases.len(), has_nil) {
        (_, false) => base,
        (1, true) => format!("{}?", base),
        (_, true) => format!("({})?", base),
    })
}

#[cfg(test)]
mod factory_return_tests {
    use super::*;
    use crate::analysis::{Analysis, AnalysisConfig, AnalysisResult};
    use crate::pre_globals::PreResolvedGlobals;
    use crate::types::SymbolIdentifier;
    use std::sync::Arc;

    fn analyze(src: &str) -> AnalysisResult {
        let tree = crate::syntax::parser::Parser::new(src).parse();
        let pre = Arc::new(PreResolvedGlobals::empty());
        let mut analysis = Analysis::new_with_tree(&tree, pre, AnalysisConfig::default());
        analysis.resolve_types();
        analysis.into_result()
    }

    /// Look up a scope-0 global function by name.
    fn global_func<'a>(ar: &'a AnalysisResult, name: &str) -> &'a crate::types::Function {
        for (id, idx) in ar.ir.scope0_local_symbols() {
            if let SymbolIdentifier::Name(n) = id
                && n == name
            {
                let ver = ar.ir.sym(idx).versions.first().unwrap();
                if let Some(ValueType::Function(Some(fidx))) = &ver.resolved_type {
                    return ar.ir.func(*fidx);
                }
            }
        }
        panic!("no global function `{name}`");
    }

    #[test]
    fn factory_shape_matching_class_is_recognized() {
        let ar = analyze(
            "---@class Foo\n\
             ---@field a number\n\
             ---@field b number\n\
             ---@field c number?\n\
             function make() local t = { a = 1, b = 2 }; return t end\n",
        );
        // Every returned key (a, b) is a declared field of Foo → collapse to Foo.
        assert!(ar.inferred_return_matches_class(global_func(&ar, "make"), "Foo"));
    }

    #[test]
    fn factory_shape_with_unknown_key_is_rejected() {
        let ar = analyze(
            "---@class Foo\n\
             ---@field a number\n\
             function make() local t = { a = 1, zzz = 2 }; return t end\n",
        );
        // `zzz` isn't a field of Foo → not an instance, no collapse.
        assert!(!ar.inferred_return_matches_class(global_func(&ar, "make"), "Foo"));
    }

    #[test]
    fn unknown_class_name_is_rejected() {
        let ar = analyze(
            "---@class Foo\n\
             ---@field a number\n\
             function make() local t = { a = 1 }; return t end\n",
        );
        assert!(!ar.inferred_return_matches_class(global_func(&ar, "make"), "Nonexistent"));
    }
}

/// Guards the `TableShape` container element rendering (`V[]` / `table<K, V>`).
/// `TableShape::value_type` is populated by the deferred-return lift
/// (`analysis::deferred`); this exercises the formatter by constructing the type
/// directly rather than via a full cross-file fixture.
#[cfg(test)]
mod container_shape_tests {
    use crate::analysis::{Analysis, AnalysisConfig, AnalysisResult};
    use crate::pre_globals::PreResolvedGlobals;
    use crate::types::{TableShape, ValueType};
    use std::sync::Arc;

    fn empty_result() -> AnalysisResult {
        let tree = crate::syntax::parser::Parser::new("").parse();
        let pre = Arc::new(PreResolvedGlobals::empty());
        let mut a = Analysis::new_with_tree(&tree, pre, AnalysisConfig::default());
        a.resolve_types();
        a.into_result()
    }

    #[test]
    fn container_shape_renders_as_array_and_map() {
        let ar = empty_result();
        // No key → array display, matching a real `Table` array.
        let arr = ValueType::TableShape(Box::new(TableShape::new_container(
            vec![],
            None,
            ValueType::String(None),
        )));
        assert_eq!(ar.format_value_type_depth(&arr, 0), "string[]");
        // Key present → map display.
        let map = ValueType::TableShape(Box::new(TableShape::new_container(
            vec![],
            Some(ValueType::Number),
            ValueType::String(None),
        )));
        assert_eq!(ar.format_value_type_depth(&map, 0), "table<number, string>");
    }

    #[test]
    fn array_element_parenthesization_is_structural() {
        let ar = empty_result();
        // Union element → parenthesized (ambiguous otherwise).
        let arr_union = ValueType::TableShape(Box::new(TableShape::new_container(
            vec![],
            None,
            ValueType::make_union(vec![ValueType::Number, ValueType::String(None)]),
        )));
        assert_eq!(ar.format_value_type_depth(&arr_union, 0), "(number | string)[]");
        // Nested map element → NOT parenthesized (structural rule; the old
        // string-based `contains(' ')` heuristic wrongly wrapped it), matching the
        // canonical `Table(idx)` / same-file rendering.
        let inner_map = ValueType::TableShape(Box::new(TableShape::new_container(
            vec![],
            Some(ValueType::String(None)),
            ValueType::Number,
        )));
        let arr_of_maps = ValueType::TableShape(Box::new(TableShape::new_container(
            vec![],
            None,
            inner_map,
        )));
        assert_eq!(ar.format_value_type_depth(&arr_of_maps, 0), "table<string, number>[]");
    }

    #[test]
    fn container_element_is_structural_for_eq() {
        // The additive `value_type`/`key_type` participate in equality, so a
        // record shape and an array-of-that-record shape are distinct types (the
        // fixpoint convergence check relies on this).
        let record = TableShape::new(vec![("x".into(), ValueType::Number)]);
        let arr = TableShape::new_container(vec![], None, ValueType::Number);
        assert_ne!(record, arr);
        assert_eq!(
            TableShape::new_container(vec![], None, ValueType::Number),
            TableShape::new_container(vec![], None, ValueType::Number)
        );
        assert_ne!(
            TableShape::new_container(vec![], None, ValueType::Number),
            TableShape::new_container(vec![], Some(ValueType::String(None)), ValueType::Number)
        );
    }
}

#[cfg(test)]
mod join_union_tests {
    use super::join_union;

    fn join(members: &[&str]) -> String {
        join_union(&members.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn a_function_returning_something_is_grouped_before_another_member() {
        assert_eq!(join(&["fun(): string", "number"]), "(fun(): string) | number");
        assert_eq!(join(&["fun(a: number): string, number", "fun()"]), "(fun(a: number): string, number) | fun()");
        // Nothing runs into one that is last or returns nothing.
        assert_eq!(join(&["number", "fun(): string"]), "number | fun(): string");
        assert_eq!(join(&["fun(a: number)", "fun(b)", "nil"]), "fun(a: number) | fun(b) | nil");
        assert_eq!(join(&["{ f: fun(): number }", "string"]), "{ f: fun(): number } | string");
        assert_eq!(join(&["fun(): string"]), "fun(): string");
    }
}
