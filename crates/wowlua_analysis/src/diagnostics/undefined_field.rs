use crate::collections::HashSet;
use crate::analysis::{AnalysisResult, Ir};
use crate::analysis::deferred::InstanceCall;
use crate::ast::{AstNode, BinaryExpression, Expression, Identifier, IfBranch, LocalAssign, Operator, RepeatUntilLoop, UnaryExpression, WhileLoop};
use crate::syntax::NodeOrToken;
use crate::syntax::syntax_kind::SyntaxKind;
use crate::syntax::tree::{SyntaxNode, SyntaxTree};
use crate::types::{Expr, ExprId, ScopeIndex, SymbolIdentifier, SymbolIndex, TableIndex, ValueType};
use super::{DiagnosticPass, RelatedInfo, WowDiagnostic};
use crate::syntax::stack::ensure_sufficient_stack;

/// A "closed record" is a plain file-local table whose complete field set is
/// statically known, so reading an unknown field is a typo rather than a
/// possibly-runtime-added field. This deliberately excludes:
///   - `@class` tables (handled by the class path above)
///   - EXT-space tables (stub API namespaces and cross-file globals, where
///     incomplete stubs or untracked cross-file writes would cause false
///     positives)
///   - the addon namespace table (open, populated cross-file)
///   - maps/arrays (`key_type`/`value_type`), metatable-backed tables,
///     callables, enums, and placeholders — all of which can hold fields we
///     can't enumerate
///
/// Provenance (the field-access base must be a pure module-private table — see
/// `collect_pure_record_symbols`) is the other half of the contract, checked at
/// the call site.
fn is_closed_record(analysis: &AnalysisResult, idx: TableIndex) -> bool {
    if idx.is_external() { return false; }
    if Some(idx) == analysis.ir.addon_table_idx() { return false; }
    // Any bracket write with a non-string-literal key (`t[k] = v`, `t[i] = v`)
    // makes the field set open: the key isn't statically known, so fields can be
    // added at runtime. A dynamic write in a top-level scope degrades the type to
    // a bare `table`, but one nested in a branch leaves the constructor table
    // intact — so check the recorded bracket writes directly. String-literal keys
    // (`t["a"] = v`) are equivalent to `t.a = v` and stay closed.
    if let Some(writes) = analysis.ir.bracket_key_fields.get(&idx)
        && writes.iter().any(|(key_id, _)| !matches!(analysis.ir.expr(*key_id), Expr::Literal(ValueType::String(_))))
    {
        return false;
    }
    let t = analysis.table(idx);
    t.class_name.is_none()
        && !t.fields.is_empty()
        && t.key_type.is_none()
        && t.value_type.is_none()
        && t.metatable_index.is_none()
        && t.metatable.is_none()
        && t.call_func.is_none()
        && t.parent_classes.is_empty()
        && t.enum_kind == crate::types::EnumKind::NotEnum
        && !t.placeholder
}

/// A `{field: type}` table from one of this file's own annotations
/// (`TableInfo::declared_shape`): like a `@class`'s, its fields are all it has,
/// unless it also has a key or value type.
fn is_declared_shape(ir: &Ir, idx: TableIndex) -> bool {
    let t = ir.table(idx);
    t.declared_shape && !t.fields.is_empty() && t.key_type.is_none() && t.value_type.is_none()
}

/// Whether a table keyed by `key` can hold an entry named `name`.
fn key_accepts_name(key: &ValueType, name: &str) -> bool {
    match key {
        ValueType::String(None) | ValueType::Any | ValueType::TypeVariable(_) => true,
        ValueType::String(Some(literal)) => literal == name,
        ValueType::Union(members) => members.iter().any(|m| key_accepts_name(m, name)),
        ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => key_accepts_name(inner, name),
        _ => false,
    }
}

/// Whether table `idx` has a member named `field`: its own or a parent's, or an
/// entry of a string-keyed table.
pub fn table_has_member(ir: &Ir, idx: TableIndex, field: &str) -> bool {
    let t = ir.table(idx);
    ir.has_field(idx, field)
        || t.key_type.as_ref().is_some_and(|key| key_accepts_name(key, field))
        || t.parent_classes.iter().any(|&pi| ir.has_field(pi, field))
}

/// Whether a read of `field` on a receiver checked against `tables` finds a
/// member: one of the tables has it, or `_G` holds a global of that name.
pub fn tables_have_member(ir: &Ir, tables: &[TableIndex], field: &str) -> bool {
    tables.iter().any(|&idx| table_has_member(ir, idx, field))
        || (tables.iter().any(|&idx| ir.is_global_env(idx))
            && ir.get_symbol(&SymbolIdentifier::Name(field.to_string()), ScopeIndex(0)).is_some())
}

/// The table that declares its whole field set among `tables`, which makes a
/// missing member an `undefined-field`: a `@class`, else a `{field: type}` shape.
pub fn declaring_table(ir: &Ir, tables: &[TableIndex]) -> Option<TableIndex> {
    tables.iter().copied().find(|&idx| ir.table(idx).class_name.is_some())
        .or_else(|| tables.iter().copied().find(|&idx| is_declared_shape(ir, idx)))
}

/// A `Derived = CreateFromMixins(Base)` mixin class, or a class inheriting one: its
/// instances get fields at runtime, so no read on one is checked.
pub fn is_open_mixin_table(ir: &Ir, idx: TableIndex) -> bool {
    let t = ir.table(idx);
    t.open_mixin || t.parent_classes.iter().any(|&pi| ir.table(pi).open_mixin)
}

/// Collect symbols that are pure module-private record tables: a local variable
/// declared `local NAME = { ... }` directly from a table constructor, with
/// exactly one definition (never reassigned). The `local`-with-constructor-RHS
/// requirement is the key guard against false positives — it rejects:
///   - the addon namespace and other vararg-bound locals (`local _, ns = ...`),
///     whose synthetic overlay table is constructor-backed but whose real field
///     set is contributed cross-file;
///   - global assignments (`SavedVar = {}`), which are populated at runtime;
///   - parameters and mixed-origin locals (`local t = _G[k]; if not t then t = {} end`),
///     whose record shapes are back-inferred from reads as well as writes and so
///     are incomplete.
///
/// Only a variable that is *only* ever a same-file table literal has a
/// fully-known field set.
///
/// A candidate is additionally *disqualified if it escapes*: if the variable is
/// ever referenced bare (as a whole value rather than as the `base` of a
/// `base.field` / `base:method()` access), some other code can hold it and add
/// fields we can't see. The classic case is a registry table that is returned
/// from a constructor and whose optional callbacks (`reg.OnUsed`) are set by
/// callers — the field is read defensively (`if reg.OnUsed then`) but never
/// assigned in this file. A bare reference is any single-segment identifier
/// expression naming the variable (a return value, call argument, RHS, table
/// element, operand, or dynamic `var[k]` index). Field/method accesses produce
/// multi-segment identifiers, so the legitimate `local private = {}; function
/// private.X()` pattern never escapes.
fn collect_pure_record_symbols(analysis: &AnalysisResult, tree: &SyntaxTree) -> HashSet<SymbolIndex> {
    let mut candidates = HashSet::default();
    let mut escaped = HashSet::default();
    for node in SyntaxNode::new_root(tree).descendants() {
        if node.kind() == SyntaxKind::LocalAssignStatement {
            if let Some(assign) = LocalAssign::cast(node) {
                let rhs: Vec<Expression<'_>> = assign.expression_list()
                    .map(|el| el.expressions())
                    .unwrap_or_default();
                if let Some(name_list) = assign.name_list() {
                    for (i, token) in name_list.name_tokens().iter().enumerate() {
                        let is_record_rhs = match rhs.get(i) {
                            Some(Expression::TableConstructor(_)) => true,
                            // An `@returns-enum` call builds the table its constructor
                            // would; `closed_record_base` confirms the call was one.
                            Some(Expression::FunctionCall(_)) => !analysis.ir.enum_call_tables.is_empty(),
                            _ => false,
                        };
                        if !is_record_rhs { continue; }
                        let start = u32::from(token.text_range().start());
                        let Some((sym_idx, _, _)) = analysis.find_symbol_at(tree, start) else { continue };
                        if !sym_idx.is_external() && analysis.sym(sym_idx).versions.len() == 1 {
                            candidates.insert(sym_idx);
                        }
                    }
                }
            }
        } else if node.kind().is_identifier()
            // Skip identifiers nested inside a larger access chain: parser2 splits
            // `a.b` into a `DotAccess` wrapping a `NameRef(a)`, and that inner
            // `NameRef` is the *base* of an access, not a bare reference. Only a
            // top-level single-segment identifier is a true bare use of the value.
            && node.parent().is_none_or(|p| !p.kind().is_identifier())
            && let Some(ident) = Identifier::cast(node)
            && ident.names().len() == 1
        {
            // Bare single-segment reference: the variable used as a whole value.
            let tokens = AnalysisResult::collect_name_tokens_recursive(node);
            if let Some(first) = tokens.first() {
                let start = u32::from(first.text_range().start());
                if let Some((sym_idx, _, _)) = analysis.find_symbol_at(tree, start) {
                    escaped.insert(sym_idx);
                }
            }
        }
    }
    candidates.retain(|s| !escaped.contains(s));
    candidates
}

/// If the field-access base `table_expr` is a direct reference to a pure
/// module-private record symbol, return its constructor table index and variable name.
fn closed_record_base(
    analysis: &AnalysisResult,
    table_expr: ExprId,
    pure_records: &HashSet<SymbolIndex>,
) -> Option<(TableIndex, String)> {
    let mut e = table_expr;
    while let Expr::Grouped(inner) = analysis.ir.expr(e) { e = *inner; }
    let Expr::SymbolRef(sym_idx, _) = *analysis.ir.expr(e) else { return None };
    if !pure_records.contains(&sym_idx) { return None; }
    let sym = analysis.sym(sym_idx);
    let SymbolIdentifier::Name(name) = &sym.id else { return None };
    let name = name.clone();
    let ts = sym.versions[0].type_source?;
    match *analysis.ir.expr(ts) {
        Expr::TableConstructor(idx) => Some((idx, name)),
        _ => analysis.ir.enum_call_tables.get(&ts).map(|&idx| (idx, name)),
    }
}

/// True when the field-access base `expr`, or any table in its base chain,
/// resolves to an `open_mixin` class (a `CreateFromMixins`-derived mixin) or a
/// class that inherits one. Walks `FieldAccess`/`Grouped` bases to the root so a
/// nested access like `self.Foo.Bar` is permissive whenever `self` is an open
/// mixin — the whole nested-frame chain is dynamic. Stops at non-field bases
/// (e.g. a `GetParent()` call result), which are checked on their own merits.
fn base_chain_is_open_mixin(analysis: &AnalysisResult, mut expr: ExprId) -> bool {
    // Depth guard against pathological/cyclic IR.
    for _ in 0..64 {
        if let Some(vt) = analysis.resolve_expr_type(expr) {
            let mut idxs: Vec<TableIndex> = Vec::new();
            super::collect_class_indices(&vt, &mut idxs);
            if idxs.iter().any(|&i| is_open_mixin_table(&analysis.ir, i)) {
                return true;
            }
        }
        match analysis.ir.expr(expr) {
            Expr::FieldAccess { table, .. } => expr = *table,
            Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner) => expr = *inner,
            _ => return false,
        }
    }
    false
}

/// Collect the tables an intersection's fields come from. False when a member
/// can hold any field (`any`, a bare `table`, a map, a type variable).
fn intersection_tables(ir: &Ir, t: &ValueType, out: &mut Vec<TableIndex>) -> bool {
    match t {
        ValueType::Intersection(members) => members.iter().all(|m| intersection_tables(ir, m, out)),
        ValueType::OpaqueAlias(_, inner) => intersection_tables(ir, inner, out),
        // A call object's members beside its type (`deferred::with_call_object`).
        ValueType::Table(Some(idx)) if ir.table(*idx).key_type.is_none() => {
            out.push(*idx);
            true
        }
        _ => false,
    }
}

/// Whether the intersection `receiver` holds is a class guard's class
/// (`row:IsObjectType("Button")` on a `Row : Frame`) beside a type whose reads are
/// checked without the guard.
fn guard_adds_to_checked_type(ir: &Ir, receiver: ExprId) -> bool {
    let source = |e: ExprId| match ir.expr(super::unwrap_to_inner_expr(ir, e)) {
        Expr::SymbolRef(sym, ver) => ir.sym(*sym).versions.get(*ver).map(|v| (*sym, v)),
        _ => None,
    };
    let mut current = receiver;
    let mut guarded = false;
    while let Some((sym, version)) = source(current) {
        match version.type_source.map(|ts| ir.expr(ts)) {
            Some(Expr::TypeFilter(inner, ValueType::Table(Some(_)))) => {
                guarded = true;
                current = *inner;
            }
            // Restored after another guard, or stripped of `nil` by one.
            Some(Expr::SymbolRef(s, _)) if *s == sym => current = version.type_source.unwrap_or(current),
            Some(Expr::StripNil(inner) | Expr::StripFalsy(inner))
                if matches!(ir.expr(*inner), Expr::SymbolRef(s, _) if *s == sym) => current = *inner,
            _ => return guarded && match version.resolved_type.as_ref().map(|t| t.strip_nil()) {
                Some(ValueType::Table(_)) => true,
                Some(t @ ValueType::Intersection(_)) => ir.declares_intersection(sym, &t),
                _ => false,
            },
        }
    }
    false
}

/// The tables a read of a global's object is checked against, where files define
/// functions on that global (`PreResolvedGlobals::call_global_instances`): the table
/// holding those, and the one class its call returns (`MyFrame = CreateFrame("Frame")`),
/// as a frame no file defines anything on is checked against `Frame`. `None` for any
/// other intersection: beside a template, or a table whose members the call's file
/// doesn't all show, and in the files that don't create it, one only created by name
/// (`local f = CreateFrame("Frame", "MyFrame")`), whose fields written through `f` they
/// may not see.
fn named_instance_tables(ir: &Ir, members: &[ValueType]) -> Option<[TableIndex; 2]> {
    let instance = members.iter().find_map(|m| match m {
        ValueType::Table(Some(idx)) if ir.is_named_call_global_instance(*idx) => Some(*idx),
        _ => None,
    })?;
    if !ir.creates_instance(instance) && ir.instance_calls.get(&instance) != Some(&InstanceCall::Object) {
        return None;
    }
    // A shape of nothing but what the instance holds adds no field.
    let known = |m: &ValueType| match m {
        ValueType::Table(Some(idx)) => *idx == instance,
        ValueType::TableShape(shape) => shape.key_type.is_none() && shape.value_type.is_none()
            && shape.fields.iter().all(|(name, _)| ir.table(instance).fields.contains_key(name)),
        _ => false,
    };
    let mut rest = members.iter().filter(|m| !known(m));
    match (rest.next(), rest.next()) {
        (Some(&ValueType::Table(Some(class))), None) if ir.table(class).class_name.is_some() => Some([instance, class]),
        _ => None,
    }
}

/// A `string`-typed receiver whose string-ness is reliable enough to flag
/// unknown field reads on. Narrowing / grouping wrappers are peeled to the
/// underlying receiver, which must then be a *direct* string value: a literal, a
/// local / parameter reference, or a concatenation. Anything else — a
/// table-member read (`ns.field`, `t[k]`) or a call result — is excluded,
/// because its type can be mis-collapsed to `string` by lossy cross-file /
/// addon-namespace field inference or unresolved-call heuristics (e.g. a module
/// field colliding with a same-named localized-string constant), which would
/// false-positive on real objects. This mirrors the closed-record path's
/// distrust of cross-file / EXT-space tables. The default is conservative: an
/// unrecognized base (including a future wrapper variant) is treated as
/// unreliable and simply not flagged.
fn reliable_string_receiver(ir: &Ir, base: ExprId) -> bool {
    let mut e = base;
    loop {
        match ir.expr(e) {
            // Peel narrowing / grouping wrappers to the receiver they refine.
            Expr::Grouped(inner)
            | Expr::StripNil(inner)
            | Expr::StripFalsy(inner)
            | Expr::StripTruthy(inner)
            | Expr::AssignNarrow { inner, .. }
            | Expr::OverloadNarrow { inner, .. }
            | Expr::CastAdd(inner, _)
            | Expr::CastRemove(inner, _)
            | Expr::TypeFilter(inner, _) => e = *inner,
            // Direct, locally-known string sources.
            Expr::Literal(_) | Expr::SymbolRef(..) | Expr::BinaryOp { .. } => return true,
            _ => return false,
        }
    }
}

/// The tables a read through `receiver`, a value of type `t`, is checked against;
/// `None` when the read isn't checked. `is_call` tells whether the read is a
/// call's callee (asked only for a `string`).
pub fn receiver_tables(ir: &Ir, t: &ValueType, receiver: ExprId, is_call: impl FnOnce() -> bool) -> Option<Vec<TableIndex>> {
    let mut tables = Vec::new();
    match t {
        ValueType::Table(Some(idx)) => {
            // What files define on a global whose call says nothing of its value (an
            // unknown library's object) isn't all it has.
            if ir.is_named_call_global_instance(*idx)
                && (ir.creates_instance(*idx) || ir.instance_calls.get(idx) != Some(&InstanceCall::Table))
            {
                return None;
            }
            tables.push(*idx);
            // A classless call's object (`Ir::call_object_type`: the result of a
            // call returning one of several tables, with a method defined on it)
            // holds what is defined through it and reads the rest from the tables
            // it copies: a read is checked against them, as against their union.
            if !idx.is_external() && ir.table(*idx).class_name.is_none() && ir.is_call_object(*idx) {
                tables.extend(ir.table(*idx).parent_classes.iter().copied());
            }
        }
        // A top-level intersection is checked only when the receiver's own
        // annotation declares it. One inferred from a call (a templated
        // `CreateFrame`, `Mixin`, a pool's `Acquire`) is a frame that
        // commonly gets fields this file can't see: per-instance XML
        // `KeyValue`s, members its template's `OnLoad` installs, writes in
        // other files.
        // The object a call field holds with what files define through it
        // (`deferred::with_call_object`) is that call's instance, checked as one.
        ValueType::Intersection(members) => {
            let declared = matches!(*ir.expr(super::unwrap_to_inner_expr(ir, receiver)),
                Expr::SymbolRef(sym, _) if ir.declares_intersection(sym, t));
            let call_object = members.iter().any(|m| matches!(m, ValueType::Table(Some(idx)) if ir.is_call_object_members(*idx)));
            if declared || call_object || guard_adds_to_checked_type(ir, receiver) {
                if !intersection_tables(ir, t, &mut tables) { return None; }
            } else {
                tables.extend(named_instance_tables(ir, members)?);
            }
        }
        // For unions, recurse into intersection/opaque-alias members so mixin
        // patterns like `(Frame & Template) | AceEvent-3.0` check all tables.
        ValueType::Union(members) => {
            // An intersection member with a member that can hold any field
            // could carry this one, as could a table shape member (a record
            // another file writes there, `Class | {field: T}`).
            if members.iter().any(|m| matches!(m, ValueType::Intersection(_))
                && !intersection_tables(ir, m, &mut Vec::new())) { return None; }
            if members.iter().any(|m| matches!(m, ValueType::TableShape(_))) { return None; }
            super::collect_class_indices(t, &mut tables);
            // A `string` union member indexes into the `string` library via its
            // metatable, so add that library table to the permissive multi-member
            // field check — but *additively only*: when the union already has a
            // class member to drive the emit. A classless string-union
            // (`string | nil`, e.g. an optional `@field x string?`) must never
            // independently trigger a diagnostic — it would bypass the
            // string-receiver gates in the `ValueType::String` arm below and
            // false-positive on mis-collapsed field types and on method calls.
            if !tables.is_empty() {
                ir.collect_library_table_indices(t, &mut tables);
            }
        }
        // In Lua a string value indexes into the `string` library through its
        // metatable, so a `string`-typed receiver's valid fields are exactly the
        // string-library members — reading a field that isn't one (`s.bar`)
        // yields nil, a silent typo. Two gates keep this precise on real addons:
        //  - `reliable_string_receiver`: only a directly-string value (not a
        //    table-member read whose type may be mis-collapsed to `string` by
        //    cross-file inference) is trusted.
        //  - not a *call*: only a field *read* is flagged. Addons routinely
        //    extend the string metatable with custom methods we can't see
        //    (`("x"):Colorize()`), and a genuinely-missing method errors loudly
        //    at runtime anyway — so calls on strings are left alone.
        ValueType::String(_) => {
            if !reliable_string_receiver(ir, receiver) || is_call() { return None; }
            ir.collect_library_table_indices(t, &mut tables);
        }
        _ => return None,
    }
    (!tables.is_empty()).then_some(tables)
}

/// Collect field-name-token start offsets that sit in a defensive
/// "membership-test" position — a field read whose purpose is to probe whether
/// the field *exists* before using it — so `undefined-field` is suppressed there.
/// This is the idiom WoW addons use to guard optional / version-specific API:
///   `obj.Method and obj:Method()`, `if obj.Field then ... obj:Field ... end`,
///   `frame.Custom or frame.Fallback`, `not cache.X or cache.X.y`.
///
/// Two shapes are recognized:
///   1. **Probe reads** — a field-read chain consumed purely as a boolean: an
///      `if`/`while`/`repeat` condition, an operand of `not`, an operand of
///      `and`/`or`, or a field compared with `==`/`~=`. The whole chain is being
///      probed, so every field token in it is suppressed.
///   2. **Guarded accesses** — an access protected by such a probe: the right
///      operand of `and` (`obj.M and obj:M()`), the right operand of `or` after
///      `not` (`not c.X or c.X.y`), or the body of an `if`/`while` whose
///      condition probed the same path. Only accesses whose dotted path *exactly*
///      matches a probed path are suppressed, so a *deeper* access on a
///      now-known field (`if o.cfg then o.cfg.typo end`) is still checked.
fn collect_membership_suppressions(tree: &SyntaxTree) -> HashSet<u32> {
    let mut suppress = HashSet::default();
    for node in SyntaxNode::new_root(tree).descendants() {
        match node.kind() {
            SyntaxKind::IfBranch => {
                let Some(branch) = IfBranch::cast(node) else { continue };
                let mut guards = Vec::new();
                if let Some(cond) = branch.expression() {
                    analyze_bool(&cond, true, &mut suppress, &mut guards);
                }
                if let Some(block) = branch.block() {
                    suppress_guarded_exact(block.syntax(), &guards, &mut suppress);
                }
            }
            SyntaxKind::WhileLoop => {
                let Some(wl) = WhileLoop::cast(node) else { continue };
                let mut guards = Vec::new();
                if let Some(cond) = wl.condition() {
                    analyze_bool(&cond, true, &mut suppress, &mut guards);
                }
                if let Some(block) = wl.block() {
                    suppress_guarded_exact(block.syntax(), &guards, &mut suppress);
                }
            }
            SyntaxKind::RepeatUntilLoop => {
                // The `until` condition runs *after* the body, so it cannot guard
                // the body — only suppress the probe reads in the condition.
                let Some(rl) = RepeatUntilLoop::cast(node) else { continue };
                if let Some(cond) = rl.condition() {
                    analyze_bool(&cond, true, &mut suppress, &mut Vec::new());
                }
            }
            SyntaxKind::BinaryExpression | SyntaxKind::UnaryExpression => {
                // Boolean / probe expressions in *value* context, e.g.
                // `local x = a or b.c` or `local h = obj.field ~= nil`. Process each
                // only from its outermost boolean node (so chains aren't analyzed
                // twice) and skip condition positions (handled above). `==`/`~=`
                // comparisons are dispatched here too so the assignment form of an
                // existence check is suppressed exactly like the `if` form.
                if (is_bool_op_node(&node) || is_eq_comparison_node(&node))
                    && is_bool_root(&node)
                    && !is_condition_position(&node)
                    && let Some(expr) = Expression::cast(node)
                {
                    analyze_bool(&expr, false, &mut suppress, &mut Vec::new());
                }
            }
            _ => {}
        }
    }
    suppress
}

/// Recursively walk a boolean/value expression, suppressing field reads in
/// membership-test position and collecting the dotted paths proven to exist when
/// the expression evaluates truthy (`out_guards`, used to guard `and`-RHS and
/// `if`/`while` bodies).
///
/// `boolean_ctx` is true when the expression's *value* is consumed purely as a
/// boolean (a condition, a `not` operand, or a non-final `and`/`or` operand). In
/// that case a bare field-read chain is itself a probe; in value context only the
/// short-circuiting / guarded operands are.
fn analyze_bool(
    expr: &Expression<'_>,
    boolean_ctx: bool,
    suppress: &mut HashSet<u32>,
    out_guards: &mut Vec<Vec<String>>,
) {
    match unwrap_grouped(expr) {
        Expression::BinaryExpression(bin) => {
            let terms = bin.get_terms();
            match bin.kind() {
                Operator::And => {
                    let mut lg = Vec::new();
                    if let Some(l) = terms.first() {
                        ensure_sufficient_stack(|| analyze_bool(l, true, suppress, &mut lg));
                    }
                    if let Some(r) = terms.get(1) {
                        // The RHS only runs when the LHS was truthy, so any access
                        // re-reading a path the LHS proved present is guarded.
                        suppress_guarded_exact(r.syntax(), &lg, suppress);
                        let mut rg = Vec::new();
                        ensure_sufficient_stack(|| analyze_bool(r, boolean_ctx, suppress, &mut rg));
                        out_guards.append(&mut rg);
                    }
                    out_guards.append(&mut lg);
                }
                Operator::Or => {
                    // `or` is the fallback idiom: every operand is an optional
                    // read. A `not X` operand additionally proves `X` exists in
                    // the operands that follow (`not c.X or c.X.y`).
                    let neg = terms.first().and_then(negation_guard_path);
                    if let Some(l) = terms.first() {
                        ensure_sufficient_stack(|| analyze_bool(l, true, suppress, &mut Vec::new()));
                    }
                    if let Some(r) = terms.get(1) {
                        if let Some(g) = &neg {
                            suppress_guarded_exact(r.syntax(), std::slice::from_ref(g), suppress);
                        }
                        ensure_sufficient_stack(|| analyze_bool(r, true, suppress, &mut Vec::new()));
                    }
                    // `a or b` being truthy proves nothing specific about either.
                }
                Operator::Equals | Operator::NotEquals => {
                    // Comparing a field chain with `==`/`~=` (commonly against
                    // `nil`) probes the field's presence — in both condition and
                    // value context (`if x.f ~= nil then` and `local h = x.f ~= nil`
                    // are the same existence check), so this is not gated on
                    // `boolean_ctx`.
                    for t in &terms {
                        mark_membership(t, suppress, out_guards);
                    }
                }
                _ => {}
            }
        }
        Expression::UnaryExpression(un) if un.kind() == Operator::Not => {
            if let Some(inner) = un.get_terms().first() {
                ensure_sufficient_stack(|| analyze_bool(inner, true, suppress, &mut Vec::new()));
            }
            // `not X` truthy → X falsy, so it proves no positive guard here.
        }
        Expression::Identifier(ident) => {
            if boolean_ctx {
                mark_membership_ident(&ident, suppress, out_guards);
            }
        }
        // Method/function calls in boolean position are *not* membership reads
        // (calling a missing method errors at runtime), so they are left to warn.
        _ => {}
    }
}

/// Suppress a field-read chain operand and record its prefixes as guard paths.
fn mark_membership(expr: &Expression<'_>, suppress: &mut HashSet<u32>, out_guards: &mut Vec<Vec<String>>) {
    if let Expression::Identifier(ident) = unwrap_grouped(expr) {
        mark_membership_ident(&ident, suppress, out_guards);
    }
}

fn mark_membership_ident(ident: &Identifier<'_>, suppress: &mut HashSet<u32>, out_guards: &mut Vec<Vec<String>>) {
    // A chain containing a call isn't a pure field-read probe.
    if ident.calls_anything() {
        return;
    }
    let path = ident.names();
    if path.len() < 2 {
        return; // a bare name is `undefined-global`, not `undefined-field`
    }
    suppress_chain_tokens(ident.syntax(), suppress);
    // Every prefix (length >= 2) is proven present when the chain is truthy.
    for k in 2..=path.len() {
        out_guards.push(path[..k].to_vec());
    }
}

/// Suppress the trailing field token of every field access within `node`'s chain
/// (a probe reads every level of the chain it dereferences).
fn suppress_chain_tokens(node: SyntaxNode<'_>, suppress: &mut HashSet<u32>) {
    for d in node.descendants() {
        if matches!(d.kind(), SyntaxKind::DotAccess | SyntaxKind::MethodCall)
            && let Some(s) = trailing_field_token_start(&d)
        {
            suppress.insert(s);
        }
    }
}

/// Within `region`, suppress field accesses whose dotted path exactly matches one
/// of `guards` (a path proven present by a preceding probe).
fn suppress_guarded_exact(region: SyntaxNode<'_>, guards: &[Vec<String>], suppress: &mut HashSet<u32>) {
    if guards.is_empty() {
        return;
    }
    for d in region.descendants() {
        if matches!(d.kind(), SyntaxKind::DotAccess | SyntaxKind::MethodCall)
            && let Some(ident) = Identifier::cast(d)
        {
            let path = ident.names();
            if path.len() >= 2
                && guards.contains(&path)
                && let Some(s) = trailing_field_token_start(&d)
            {
                suppress.insert(s);
            }
        }
    }
}

/// Start offset of the field name token directly owned by an access node — the
/// `Name` after the chain's final `.`/`:` (matches the IR's `field_range`).
fn trailing_field_token_start(node: &SyntaxNode<'_>) -> Option<u32> {
    let mut seen_sep = false;
    for c in node.children_with_tokens() {
        match c {
            NodeOrToken::Token(t) if matches!(t.kind(), SyntaxKind::Dot | SyntaxKind::Colon) => {
                seen_sep = true;
            }
            NodeOrToken::Token(t) if seen_sep && t.kind() == SyntaxKind::Name => {
                return Some(u32::from(t.text_range().start()));
            }
            _ => {}
        }
    }
    None
}

/// If `expr` is `not <field-read chain>`, return that chain's dotted path.
fn negation_guard_path(expr: &Expression<'_>) -> Option<Vec<String>> {
    if let Expression::UnaryExpression(un) = unwrap_grouped(expr)
        && un.kind() == Operator::Not
        && let Some(inner) = un.get_terms().first()
        && let Expression::Identifier(ident) = unwrap_grouped(inner)
        && !ident.calls_anything()
    {
        let path = ident.names();
        if path.len() >= 2 {
            return Some(path);
        }
    }
    None
}

/// Peel `GroupedExpression` wrappers (`(expr)`) to the inner expression.
fn unwrap_grouped<'a>(expr: &Expression<'a>) -> Expression<'a> {
    let mut e = *expr;
    while let Expression::GroupedExpression(g) = e {
        match g.get_expression() {
            Some(inner) => e = inner,
            None => break,
        }
    }
    e
}

/// True for an `and`/`or` binary expression or a `not` unary expression.
fn is_bool_op_node(node: &SyntaxNode<'_>) -> bool {
    match node.kind() {
        SyntaxKind::BinaryExpression =>
            BinaryExpression::cast(*node).is_some_and(|b| matches!(b.kind(), Operator::And | Operator::Or)),
        SyntaxKind::UnaryExpression =>
            UnaryExpression::cast(*node).is_some_and(|u| u.kind() == Operator::Not),
        _ => false,
    }
}

/// True for an `==`/`~=` comparison.
fn is_eq_comparison_node(node: &SyntaxNode<'_>) -> bool {
    node.kind() == SyntaxKind::BinaryExpression
        && BinaryExpression::cast(*node)
            .is_some_and(|b| matches!(b.kind(), Operator::Equals | Operator::NotEquals))
}

/// The nearest ancestor that isn't a `GroupedExpression`.
fn skip_grouping_parent<'a>(node: &SyntaxNode<'a>) -> Option<SyntaxNode<'a>> {
    let mut p = node.parent();
    while let Some(pp) = p {
        if pp.kind() == SyntaxKind::GroupedExpression {
            p = pp.parent();
        } else {
            return Some(pp);
        }
    }
    None
}

/// True when `node` is the outermost boolean node of its chain (its non-grouping
/// parent is not itself a boolean node), so the chain is analyzed exactly once.
fn is_bool_root(node: &SyntaxNode<'_>) -> bool {
    skip_grouping_parent(node).is_none_or(|p| !is_bool_op_node(&p))
}

/// True when `node` is (the root of) an `if`/`while`/`repeat` condition — those
/// are handled by their statement nodes (which also guard the body).
fn is_condition_position(node: &SyntaxNode<'_>) -> bool {
    matches!(
        skip_grouping_parent(node).map(|p| p.kind()),
        Some(SyntaxKind::Condition | SyntaxKind::RepeatUntilLoop)
    )
}

pub struct UndefinedField;

impl DiagnosticPass for UndefinedField {
    fn run(&self, analysis: &AnalysisResult, tree: &SyntaxTree, diags: &mut Vec<WowDiagnostic>) {
        let pure_records = collect_pure_record_symbols(analysis, tree);
        let membership_suppressed = collect_membership_suppressions(tree);
        let narrowed_elements = super::narrowed_elements(analysis);
        // Field-access exprs that are the callee of a call (`recv:m()` / `recv.m()`):
        // the method-name lookup lowers to a `FieldAccess` used as the call's `func`.
        // Only consulted for `string` receivers (`receiver_tables`' `String` arm), so it
        // is built lazily on first use — files with no string-typed receivers (the
        // vast majority) never pay for the extra pass + allocation.
        let mut call_func_exprs: Option<HashSet<ExprId>> = None;
        for (expr_id, expr) in analysis.local_exprs() {
            let Expr::FieldAccess { table, field, field_range } = expr else { continue };
            let Some((start, end)) = field_range else { continue };
            let Some(table_type) = analysis.resolve_expr_type(*table) else { continue };
            let Some(table_indices) = receiver_tables(&analysis.ir, &table_type, *table, || {
                call_func_exprs.get_or_insert_with(|| {
                    analysis.local_exprs()
                        .filter_map(|(_, e)| match e {
                            Expr::FunctionCall { func, .. } => Some(*func),
                            _ => None,
                        })
                        .collect()
                }).contains(&expr_id)
            }) else { continue };
            // `Derived = CreateFromMixins(Base)` mixin classes are dynamic
            // runtime-field-receiving instances (parentKey children attached at
            // frame creation, fields set on `self` in inherited methods). Treat
            // any access rooted at such a mixin permissively, like a top-level
            // `Frame & Template` intersection — including chains (`self.A.B.C`),
            // since the nested frame children are equally dynamic. Walks the
            // base chain to its root so `self.Foo.Bar:Method()` is skipped when
            // `self` is an open mixin.
            if base_chain_is_open_mixin(analysis, *table) { continue; }
            if tables_have_member(&analysis.ir, &table_indices, field) { continue; }
            // A member the type backward inference gave a param lacks: the argument
            // is more than that type.
            if analysis.ir.reads_beyond_inferred_params.values().any(|reads| reads.contains(start)) { continue; }
            // Only emit when at least one table declares its whole field set.
            let Some(named_idx) = declaring_table(&analysis.ir, &table_indices) else {
                // Closed-record fallback: a plain file-local table whose entire
                // field set is statically known (the `local private = {}; function
                // private.X()` module pattern). Accessing a field never assigned on
                // it is almost certainly a typo. Requires the access base to be a
                // pure module-private table (see `collect_pure_record_symbols`).
                if let Some((idx, var_name)) = closed_record_base(analysis, *table, &pure_records)
                    && table_indices.contains(&idx)
                    && is_closed_record(analysis, idx)
                {
                    super::UNDEFINED_FIELD.emit(diags, format!("undefined field '{}' on '{}'", field, var_name), *start as usize, *end as usize);
                }
                continue;
            };
            let class = analysis.table(named_idx).class_name.clone().map(|n| (named_idx, n));
            // A field read used as a defensive existence check (`obj.M and
            // obj:M()`, `if obj.F then ... obj:F ... end`) is probing whether the
            // field exists — not a typo — so don't report it as undefined. This is
            // not applied on the closed-record path: a closed module-private record
            // has a fully-known field set that can't grow at runtime, so an unknown
            // field there is always a typo, even inside a condition.
            if membership_suppressed.contains(start) { continue; }
            // An object kept in a table (`bars[unit] = bar`) is typed by what was stored:
            // a frame commonly has members this file can't see, as an inferred
            // intersection does, and one stored as a base class may be of a subclass
            // that has this member.
            if super::reads_written_element(analysis, *table)
                && (analysis.ir.is_stub_object_class(named_idx) || analysis.ir.subclass_has_field(named_idx, field))
            {
                continue;
            }
            // An element of a list whose elements a mixin was applied to
            // (`Mixin(rows[i], RowMixin)`) has the mixin's members.
            if narrowed_elements.iter().any(|(list, element)| {
                let mut tables = Vec::new();
                (!intersection_tables(&analysis.ir, element, &mut tables) || tables_have_member(&analysis.ir, &tables, field))
                    && super::reads_element_of(analysis, *table, *list)
            }) {
                continue;
            }
            // Name the primitive `string` type rather than the internal `stringlib`
            // class for a string-*value* receiver: a `String` type, or a `string`-bearing
            // union that resolved to the library table. A direct read on the `string`
            // library *table* itself (`string.X`) is the ordinary `@class` path, untouched
            // by this feature, and keeps the `stringlib` class name (its pre-existing form).
            let receiver = if matches!(table_type, ValueType::String(_))
                || (matches!(table_type, ValueType::Union(_))
                    && analysis.ir.library_table_for_type(&ValueType::String(None)) == Some(named_idx))
            {
                "type 'string'".to_string()
            } else if matches!(table_type, ValueType::Intersection(_)) {
                format!("type '{}'", analysis.format_type_depth(&table_type, 1))
            } else if let Some((_, class_name)) = &class {
                format!("class '{class_name}'")
            } else {
                format!("type '{}'", analysis.format_type_depth(&ValueType::Table(Some(named_idx)), 1))
            };
            // Related info: point to the @class declaration if it's in the current file.
            let related = class.as_ref().and_then(|(_, class_name)| analysis.ir.class_def_ranges.get(class_name))
                .map(|&(cs, ce)| vec![RelatedInfo {
                    file_path: None,
                    start: cs as usize,
                    end: ce as usize,
                    message: "Class declared here".to_string(),
                }])
                .unwrap_or_default();
            super::UNDEFINED_FIELD.emit_with_related(diags, format!("undefined field '{field}' on {receiver}"), *start as usize, *end as usize, related);
        }
    }
}
