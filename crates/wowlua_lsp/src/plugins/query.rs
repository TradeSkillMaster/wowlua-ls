//! Query layer: extracts simplified, stable views from `AnalysisResult`.
//!
//! This is the stable API boundary between the plugin system and the internal IR.
//! Internal refactors should only require changes here, not in bridge.rs or plugins.

use crate::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::analysis::{AnalysisResult, BinaryOpSite};
use crate::annotations::{AnnotationType, annotation_type_is_nullable, format_annotation_type};
use crate::ast::Operator;
use crate::pre_globals::EventPayload;
use crate::types::*;

/// A snapshot of the analysis state needed by plugins.
/// Holds everything plugins might query, decoupled from the full `AnalysisResult` lifetime.
pub(super) struct AnalysisSnapshot {
    pub(super) symbols: Vec<Symbol>,
    pub(super) functions: Vec<Function>,
    pub(super) tables: Vec<TableInfo>,
    pub(super) exprs: Vec<Expr>,
    #[allow(dead_code)] // reserved for future scope-walking queries
    pub(super) scopes: Vec<Scope>,
    pub(super) field_assignments: Vec<FieldAssignment>,
    pub(super) string_literals: HashMap<ExprId, String>,
    pub(super) number_literals: HashMap<ExprId, String>,
    pub(super) binary_op_sites: Vec<BinaryOpSite>,
    pub(super) event_types: HashMap<String, HashMap<String, EventPayload>>,
    pub(super) event_locations: HashMap<String, HashMap<String, ExternalLocation>>,
    /// Built on the first per-variable query.
    lookups: OnceLock<Lookups>,
}

/// The per-variable query answers, collected in one pass over the file so a
/// query costs its results, not a scan of every expression: a plugin querying
/// each of a large file's variables would otherwise be quadratic in the file,
/// and run out of time on it. Each list is in source (index) order.
#[derive(Default)]
struct Lookups {
    /// `FieldAccess` expressions on each symbol.
    field_reads: HashMap<SymbolIndex, Vec<ExprId>>,
    /// `FunctionCall` expressions whose callee is a field of each symbol.
    method_calls: HashMap<SymbolIndex, Vec<ExprId>>,
    /// `field_assignments` indices by the table they write to.
    assignments_by_table: HashMap<TableIndex, Vec<usize>>,
    /// `field_assignments` indices by their root name.
    assignments_by_root: HashMap<String, Vec<usize>>,
    /// `binary_op_sites` indices of the `==`/`~=` with each symbol as an operand.
    comparisons: HashMap<SymbolIndex, Vec<usize>>,
}

impl Lookups {
    fn build(snap: &AnalysisSnapshot) -> Self {
        let mut lookups = Lookups::default();
        let symbol_ref = |id: ExprId| match snap.exprs.get(id.val()) {
            Some(Expr::SymbolRef(sym, _)) => Some(*sym),
            _ => None,
        };
        for (i, expr) in snap.exprs.iter().enumerate() {
            match expr {
                Expr::FieldAccess { table, .. } => {
                    if let Some(sym) = symbol_ref(*table) {
                        lookups.field_reads.entry(sym).or_default().push(ExprId::from(i));
                    }
                }
                Expr::FunctionCall { func, .. } => {
                    if let Some(Expr::FieldAccess { table, .. }) = snap.exprs.get(func.val())
                        && let Some(sym) = symbol_ref(*table)
                    {
                        lookups.method_calls.entry(sym).or_default().push(ExprId::from(i));
                    }
                }
                _ => {}
            }
        }
        for (i, fa) in snap.field_assignments.iter().enumerate() {
            lookups.assignments_by_table.entry(fa.table_idx).or_default().push(i);
            lookups.assignments_by_root.entry(fa.root_name.clone()).or_default().push(i);
        }
        for (i, site) in snap.binary_op_sites.iter().enumerate() {
            let Some(Expr::BinaryOp { op, lhs, rhs }) = snap.exprs.get(site.expr_id.val()) else {
                continue;
            };
            if *op != Operator::Equals && *op != Operator::NotEquals {
                continue;
            }
            let lhs = symbol_ref(*lhs);
            if let Some(sym) = lhs {
                lookups.comparisons.entry(sym).or_default().push(i);
            }
            if let Some(sym) = symbol_ref(*rhs)
                && lhs != Some(sym)
            {
                lookups.comparisons.entry(sym).or_default().push(i);
            }
        }
        lookups
    }
}

impl AnalysisSnapshot {
    pub(super) fn from_result(analysis: &AnalysisResult) -> Self {
        AnalysisSnapshot {
            // The per-file arenas are private to `analysis`; clone the local entries
            // through the read-only iterator surface rather than the raw fields.
            symbols: analysis.ir.local_symbols().map(|(_, s)| s.clone()).collect(),
            functions: analysis.ir.local_functions().map(|(_, f)| f.clone()).collect(),
            tables: analysis.ir.local_tables().map(|(_, t)| t.clone()).collect(),
            exprs: analysis.ir.local_exprs().map(|(_, e)| e.clone()).collect(),
            scopes: analysis.ir.local_scopes().map(|(_, s)| s.clone()).collect(),
            field_assignments: analysis.ir.field_assignments.clone(),
            string_literals: analysis.ir.string_literals.clone(),
            number_literals: analysis.ir.number_literals.clone(),
            binary_op_sites: analysis.ir.binary_op_sites.clone(),
            event_types: analysis.ir.ext.event_types.clone(),
            event_locations: analysis.ir.ext.event_locations.clone(),
            lookups: OnceLock::new(),
        }
    }

    fn lookups(&self) -> &Lookups {
        self.lookups.get_or_init(|| Lookups::build(self))
    }

    fn sym_name(&self, idx: SymbolIndex) -> Option<&str> {
        let sym = self.symbols.get(idx.val())?;
        match &sym.id {
            SymbolIdentifier::Name(n) => Some(n.as_str()),
            _ => None,
        }
    }
}

// ── Query result types ──────────────────────────────────────────────────────────

// The query functions that back plugin *objects* (variables, field accesses,
// method calls and definitions, parameters) return indices into the snapshot,
// and a second function reads an object's properties back by index. A plugin
// object then holds nothing but those indices, so however many of them a
// plugin keeps, the memory behind them is the Lua userdata the VM's memory
// limit counts.

/// A file-scope variable (see `find_locals`).
pub(super) struct VariableInfo<'a> {
    pub(super) name: &'a str,
    pub(super) def_start: u32,
    pub(super) def_end: u32,
    pub(super) init_expr: Option<ExprId>,
}

/// Info about a table constructor field from the initializer.
pub(super) struct InitFieldInfo {
    pub(super) name: String,
    pub(super) range_start: u32,
    pub(super) range_end: u32,
    pub(super) value_kind: InitValueKind,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum InitValueKind {
    Nil,
    Function,
    Table,
    Number,
    String,
    Boolean,
    Expr,
}

impl InitValueKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Nil => "nil",
            Self::Function => "function",
            Self::Table => "table",
            Self::Number => "number",
            Self::String => "string",
            Self::Boolean => "boolean",
            Self::Expr => "expr",
        }
    }
}

/// Where a field access is recorded: a read is a `FieldAccess` expression, a
/// write an entry of `field_assignments`.
#[derive(Debug, Clone, Copy)]
pub(super) enum FieldAccessSite {
    Read(ExprId),
    Write(usize),
}

/// A field access (read or write) on a variable.
pub(super) struct FieldAccessInfo<'a> {
    pub(super) field_name: &'a str,
    pub(super) range_start: u32,
    pub(super) range_end: u32,
}

/// A method call on a variable.
pub(super) struct MethodCallInfo<'a> {
    pub(super) method_name: &'a str,
    pub(super) range_start: u32,
    pub(super) range_end: u32,
    pub(super) arg_exprs: &'a [ExprId],
    pub(super) arg_ranges: &'a [(u32, u32)],
}

/// A method definition (colon-style function field assignment) on a variable.
pub(super) struct MethodDefInfo<'a> {
    pub(super) method_name: &'a str,
    pub(super) range_start: u32,
    pub(super) range_end: u32,
    pub(super) func_idx: FunctionIndex,
}

/// Literal value from an expression.
#[derive(Debug, Clone)]
pub(super) enum LiteralValue {
    String(String),
    Number(f64),
    Boolean(bool),
    Nil,
}

/// An argument to a method call.
pub(super) struct ArgInfo {
    #[allow(dead_code)] // available for future query extensions
    pub(super) expr_id: ExprId,
    pub(super) range_start: u32,
    pub(super) range_end: u32,
    pub(super) literal: Option<LiteralValue>,
    pub(super) kind: &'static str,
}

/// Info about a function parameter.
pub(super) struct ParamInfo<'a> {
    pub(super) name: &'a str,
    pub(super) sym_idx: SymbolIndex,
    pub(super) param_index: usize,
    /// The annotation type name (e.g. "ActionType") if a `@param` annotation exists.
    pub(super) type_name: Option<String>,
    /// True if declared as `@param name?` or the type contains nil (e.g. `string|nil`).
    /// Note: untyped parameters (no `@param` annotation) report `false`; check
    /// `type_name.is_none()` to distinguish untyped from typed-non-nilable.
    pub(super) nilable: bool,
}

/// An equality comparison involving a symbol.
pub(super) struct ComparisonInfo {
    pub(super) literal: Option<LiteralValue>,
    pub(super) range_start: u32,
    pub(super) range_end: u32,
}

/// An event declaration from `@event TypeName "EVENT_NAME"`.
pub(super) struct EventDeclInfo {
    pub(super) type_name: String,
    pub(super) event_name: String,
    pub(super) params: Vec<EventParamInfo>,
    /// Byte range of the declaration site, or `None` for built-in stubs.
    pub(super) range: Option<(u32, u32)>,
    pub(super) source_path: Option<PathBuf>,
}

/// A parameter of an event declaration.
pub(super) struct EventParamInfo {
    pub(super) name: String,
    pub(super) type_name: String,
    pub(super) nilable: bool,
    pub(super) description: Option<String>,
}

/// Info about a call init (for `var = Something:Method(args)` patterns).
pub(super) struct CallInitInfo {
    pub(super) receiver: Option<String>,
    pub(super) method: Option<String>,
    pub(super) arg_exprs: Vec<ExprId>,
    pub(super) arg_ranges: Vec<(u32, u32)>,
}

// ── Query functions ─────────────────────────────────────────────────────────────

/// Find variables at file scope.
pub(super) fn find_locals(snap: &AnalysisSnapshot, name_filter: Option<&str>, init_filter: Option<&str>) -> Vec<SymbolIndex> {
    // Scope 0 is the file scope: it holds the file-level locals and the globals
    // the file assigns.
    (0..snap.symbols.len()).map(SymbolIndex::from).filter(|&sym_idx| {
        if snap.symbols[sym_idx.val()].scope_idx.val() != 0 {
            return false;
        }
        let Some(var) = variable(snap, sym_idx) else { return false };
        if name_filter.is_some_and(|f| var.name != f) {
            return false;
        }
        let init_expr = var.init_expr;
        match init_filter {
            Some("table") => init_expr.is_some_and(|e| matches!(snap.exprs.get(e.val()), Some(Expr::TableConstructor(_)))),
            Some("call") => init_expr.is_some_and(|e| matches!(snap.exprs.get(e.val()), Some(Expr::FunctionCall { .. }))),
            Some("function") => init_expr.is_some_and(|e| matches!(snap.exprs.get(e.val()), Some(Expr::FunctionDef(_)))),
            _ => true,
        }
    }).collect()
}

/// A named variable's name, definition range and initializer.
pub(super) fn variable(snap: &AnalysisSnapshot, sym_idx: SymbolIndex) -> Option<VariableInfo<'_>> {
    let sym = snap.symbols.get(sym_idx.val())?;
    let SymbolIdentifier::Name(name) = &sym.id else { return None };
    let version = sym.versions.first()?;
    Some(VariableInfo {
        name,
        def_start: version.def_node.start,
        def_end: version.def_node.end,
        init_expr: version.type_source,
    })
}

/// Get the kind of an initializer expression.
pub(super) fn init_kind(snap: &AnalysisSnapshot, expr_id: ExprId) -> &'static str {
    match snap.exprs.get(expr_id.val()) {
        Some(Expr::TableConstructor(_)) => "table",
        Some(Expr::FunctionCall { .. }) => "call",
        Some(Expr::FunctionDef(_)) => "function",
        Some(Expr::Literal(_)) => "literal",
        _ => "other",
    }
}

/// Get the fields of a table constructor expression.
pub(super) fn table_fields(snap: &AnalysisSnapshot, expr_id: ExprId) -> Vec<InitFieldInfo> {
    let Some(Expr::TableConstructor(table_idx)) = snap.exprs.get(expr_id.val()) else {
        return Vec::new();
    };
    let Some(table) = snap.tables.get(table_idx.val()) else {
        return Vec::new();
    };

    table.fields.iter().map(|(name, field)| {
        let value_kind = classify_expr(snap, field.expr);
        let (range_start, range_end) = field.def_range.unwrap_or((0, 0));
        InitFieldInfo {
            name: name.clone(),
            range_start,
            range_end,
            value_kind,
        }
    }).collect()
}

fn classify_expr(snap: &AnalysisSnapshot, expr_id: ExprId) -> InitValueKind {
    match snap.exprs.get(expr_id.val()) {
        Some(Expr::Literal(ValueType::Nil)) => InitValueKind::Nil,
        Some(Expr::Literal(ValueType::Number)) => InitValueKind::Number,
        Some(Expr::Literal(ValueType::String(_))) => InitValueKind::String,
        Some(Expr::Literal(ValueType::Boolean(_))) => InitValueKind::Boolean,
        Some(Expr::FunctionDef(_)) => InitValueKind::Function,
        Some(Expr::TableConstructor(_)) => InitValueKind::Table,
        _ => InitValueKind::Expr,
    }
}

/// Extract call init info (receiver, method, args) from a FunctionCall expression.
pub(super) fn call_init_info(snap: &AnalysisSnapshot, expr_id: ExprId) -> Option<CallInitInfo> {
    let Expr::FunctionCall { func, args, arg_ranges, is_method_call, .. } = snap.exprs.get(expr_id.val())? else {
        return None;
    };

    let (receiver, method) = if *is_method_call {
        // Method call: func is FieldAccess { table, field }
        if let Some(Expr::FieldAccess { table, field, .. }) = snap.exprs.get(func.val()) {
            let recv = resolve_name(snap, *table);
            (recv, Some(field.clone()))
        } else {
            (None, None)
        }
    } else {
        // Regular call: func might be FieldAccess (dot call) or SymbolRef
        if let Some(Expr::FieldAccess { table, field, .. }) = snap.exprs.get(func.val()) {
            let recv = resolve_name(snap, *table);
            (recv, Some(field.clone()))
        } else {
            let name = resolve_name(snap, *func);
            (name, None)
        }
    };

    Some(CallInitInfo {
        receiver,
        method,
        arg_exprs: args.clone(),
        arg_ranges: arg_ranges.clone(),
    })
}

/// Resolve an expression to a simple name (for SymbolRef chains).
fn resolve_name(snap: &AnalysisSnapshot, expr_id: ExprId) -> Option<String> {
    match snap.exprs.get(expr_id.val())? {
        Expr::SymbolRef(sym_idx, _) => snap.sym_name(*sym_idx).map(|s| s.to_string()),
        _ => None,
    }
}

/// Find all field reads on a variable (FieldAccess expressions where the table is this symbol).
pub(super) fn field_reads(snap: &AnalysisSnapshot, sym_idx: SymbolIndex) -> Vec<FieldAccessSite> {
    let reads = snap.lookups().field_reads.get(&sym_idx);
    reads.into_iter().flatten().map(|&id| FieldAccessSite::Read(id)).collect()
}

/// Find all field writes on a variable (from field_assignments).
pub(super) fn field_writes(snap: &AnalysisSnapshot, sym_idx: SymbolIndex) -> Vec<FieldAccessSite> {
    assignments_to(snap, sym_idx).into_iter().map(FieldAccessSite::Write).collect()
}

/// The field name and range of a field access.
pub(super) fn field_access(snap: &AnalysisSnapshot, site: FieldAccessSite) -> Option<FieldAccessInfo<'_>> {
    match site {
        FieldAccessSite::Read(expr_id) => {
            let Expr::FieldAccess { field, field_range, .. } = snap.exprs.get(expr_id.val())? else {
                return None;
            };
            let (range_start, range_end) = field_range.unwrap_or((0, 0));
            Some(FieldAccessInfo { field_name: field, range_start, range_end })
        }
        FieldAccessSite::Write(i) => {
            let fa = snap.field_assignments.get(i)?;
            Some(FieldAccessInfo { field_name: &fa.field_name, range_start: fa.ident_start, range_end: fa.ident_end })
        }
    }
}

/// The field assignments that write to the variable, by table index or root
/// name, in source order.
fn assignments_to(snap: &AnalysisSnapshot, sym_idx: SymbolIndex) -> Vec<usize> {
    let lookups = snap.lookups();
    let by_table = symbol_table(snap, sym_idx).and_then(|t| lookups.assignments_by_table.get(&t));
    let by_root = snap.sym_name(sym_idx).and_then(|name| lookups.assignments_by_root.get(name));
    let mut found: Vec<usize> = by_table.into_iter().chain(by_root).flatten().copied().collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// Find the table index associated with a symbol's first version.
fn symbol_table(snap: &AnalysisSnapshot, sym_idx: SymbolIndex) -> Option<TableIndex> {
    let sym = snap.symbols.get(sym_idx.val())?;
    let expr_id = sym.versions[0].type_source?;
    match snap.exprs.get(expr_id.val())? {
        Expr::TableConstructor(t) => Some(*t),
        _ => None,
    }
}

/// Check if an expression is a SymbolRef to the given symbol.
fn is_symbol_ref(snap: &AnalysisSnapshot, expr_id: ExprId, target: SymbolIndex) -> bool {
    matches!(snap.exprs.get(expr_id.val()), Some(Expr::SymbolRef(s, _)) if *s == target)
}

/// Find method/function calls on a variable (both colon-style `var:method()` and dot-style `var.func()`).
///
/// Intentionally matches all `FunctionCall` expressions on this symbol's fields,
/// regardless of `is_method_call`, so plugins see both calling conventions.
pub(super) fn method_calls(snap: &AnalysisSnapshot, sym_idx: SymbolIndex) -> Vec<ExprId> {
    snap.lookups().method_calls.get(&sym_idx).cloned().unwrap_or_default()
}

/// The method name, range and arguments of a call `method_calls` found.
pub(super) fn method_call(snap: &AnalysisSnapshot, call: ExprId) -> Option<MethodCallInfo<'_>> {
    let Expr::FunctionCall { func, args, arg_ranges, call_range, .. } = snap.exprs.get(call.val())? else {
        return None;
    };
    let Expr::FieldAccess { field, .. } = snap.exprs.get(func.val())? else { return None };
    Some(MethodCallInfo {
        method_name: field,
        range_start: call_range.0,
        range_end: call_range.1,
        arg_exprs: args,
        arg_ranges,
    })
}

/// Find method definitions (function field assignments) on a variable, as
/// indices into `field_assignments`.
pub(super) fn method_defs(snap: &AnalysisSnapshot, sym_idx: SymbolIndex) -> Vec<usize> {
    let mut defs = assignments_to(snap, sym_idx);
    defs.retain(|&i| method_def(snap, i).is_some());
    defs
}

/// The method definition made by field assignment `i`, if it assigns a function.
pub(super) fn method_def(snap: &AnalysisSnapshot, i: usize) -> Option<MethodDefInfo<'_>> {
    let fa = snap.field_assignments.get(i)?;
    let Some(Expr::FunctionDef(func_idx)) = snap.exprs.get(fa.actual_expr.val()) else { return None };
    Some(MethodDefInfo {
        method_name: &fa.field_name,
        range_start: fa.ident_start,
        range_end: fa.ident_end,
        func_idx: *func_idx,
    })
}

/// The positions of a function's named parameters.
pub(super) fn function_params(snap: &AnalysisSnapshot, func_idx: FunctionIndex) -> Vec<usize> {
    let Some(func) = snap.functions.get(func_idx.val()) else {
        return Vec::new();
    };
    (0..func.args.len()).filter(|&i| function_param(snap, func_idx, i).is_some()).collect()
}

/// The parameter at position `i` of a function.
pub(super) fn function_param(snap: &AnalysisSnapshot, func_idx: FunctionIndex, i: usize) -> Option<ParamInfo<'_>> {
    let func = snap.functions.get(func_idx.val())?;
    let sym_idx = *func.args.get(i)?;
    let name = snap.sym_name(sym_idx)?;
    // `Simple("")` is the default placeholder for unannotated params (set in build_ir.rs).
    // For the implicit `self` param on colon methods of generic classes, build_ir synthesizes
    // a `Parameterized("Class", [T, ...])` annotation — we suppress that so plugin authors
    // don't see a surprising type_name on `self`.
    let ann = func.param_annotations.get(i);
    let type_name = ann
        .filter(|at| !matches!(at, AnnotationType::Simple(s) if s.is_empty()))
        .filter(|_| name != "self")
        .map(format_annotation_type);
    let param_optional = func.param_optional.get(i).copied().unwrap_or(false);
    let ann_has_nil = ann.is_some_and(annotation_type_is_nullable);
    Some(ParamInfo {
        name,
        sym_idx,
        param_index: i,
        type_name,
        nilable: param_optional || ann_has_nil,
    })
}

/// Find equality comparisons (== or ~=) involving a symbol.
pub(super) fn symbol_comparisons(snap: &AnalysisSnapshot, sym_idx: SymbolIndex) -> Vec<ComparisonInfo> {
    // `Expr::BinaryOp` carries no source range, and neither `SymbolRef` nor
    // `Literal` operands carry a use-site range (only a symbol's *definition*
    // node is recoverable). Every `==`/`~=` is recorded in `binary_op_sites`
    // (the sole `Expr::BinaryOp` construction site records equality
    // unconditionally), and each site carries the comparison's real range — so
    // iterate the sites directly rather than scanning all exprs and re-deriving
    // a range from the rangeless operands. Sites are in source order.
    let mut results = Vec::new();
    let sites = snap.lookups().comparisons.get(&sym_idx);

    for site in sites.into_iter().flatten().map(|&i| &snap.binary_op_sites[i]) {
        let Some(Expr::BinaryOp { lhs, rhs, .. }) = snap.exprs.get(site.expr_id.val()) else {
            continue;
        };

        let other = if is_symbol_ref(snap, *lhs, sym_idx) {
            *rhs
        } else if is_symbol_ref(snap, *rhs, sym_idx) {
            *lhs
        } else {
            continue;
        };

        results.push(ComparisonInfo {
            literal: extract_literal(snap, other),
            range_start: site.expr_start,
            range_end: site.expr_end,
        });
    }

    results
}

/// Extract a literal value from an expression.
pub(super) fn extract_literal(snap: &AnalysisSnapshot, expr_id: ExprId) -> Option<LiteralValue> {
    match snap.exprs.get(expr_id.val())? {
        Expr::Literal(ValueType::Nil) => Some(LiteralValue::Nil),
        Expr::Literal(ValueType::Boolean(b)) => Some(LiteralValue::Boolean(b.unwrap_or(true))),
        Expr::Literal(ValueType::Number) => {
            let num_str = snap.number_literals.get(&expr_id)?;
            let n: f64 = num_str.parse().ok()?;
            Some(LiteralValue::Number(n))
        }
        Expr::Literal(ValueType::String(_)) => {
            let s = snap.string_literals.get(&expr_id)?;
            Some(LiteralValue::String(s.clone()))
        }
        _ => None,
    }
}

/// Classify an expression for the `arg.kind` field.
pub(super) fn expr_kind(snap: &AnalysisSnapshot, expr_id: ExprId) -> &'static str {
    match snap.exprs.get(expr_id.val()) {
        Some(Expr::Literal(ValueType::String(_))) => "string",
        Some(Expr::Literal(ValueType::Number)) => "number",
        Some(Expr::Literal(ValueType::Boolean(_))) => "boolean",
        Some(Expr::Literal(ValueType::Nil)) => "nil",
        Some(Expr::TableConstructor(_)) => "table",
        Some(Expr::FunctionDef(_)) => "function",
        _ => "other",
    }
}

/// Get argument info for a list of expression IDs with ranges.
pub(super) fn args_info(snap: &AnalysisSnapshot, arg_exprs: &[ExprId], arg_ranges: &[(u32, u32)]) -> Vec<ArgInfo> {
    arg_exprs.iter().zip(arg_ranges.iter()).map(|(expr_id, (start, end))| {
        ArgInfo {
            expr_id: *expr_id,
            range_start: *start,
            range_end: *end,
            literal: extract_literal(snap, *expr_id),
            kind: expr_kind(snap, *expr_id),
        }
    }).collect()
}

/// Find event declarations, optionally filtered by type name.
pub(super) fn find_event_declarations(snap: &AnalysisSnapshot, type_name_filter: Option<&str>) -> Vec<EventDeclInfo> {
    let mut results = Vec::new();

    for (type_name, events) in &snap.event_types {
        if type_name_filter.is_some_and(|f| type_name != f) {
            continue;
        }
        let locations = snap.event_locations.get(type_name);
        for (event_name, payload) in events {
            let location = locations.and_then(|locs| locs.get(event_name));
            results.push(EventDeclInfo {
                type_name: type_name.clone(),
                event_name: event_name.clone(),
                params: payload.params.iter().map(|p| EventParamInfo {
                    name: p.name.clone(),
                    type_name: p.type_name.clone(),
                    nilable: p.nilable,
                    description: p.description.clone(),
                }).collect(),
                range: location.map(|loc| (loc.start, loc.end)),
                source_path: location.map(|loc| loc.path.clone()),
            });
        }
    }

    // Sort for deterministic order
    results.sort_by(|a, b| a.type_name.cmp(&b.type_name).then(a.event_name.cmp(&b.event_name)));
    results
}
