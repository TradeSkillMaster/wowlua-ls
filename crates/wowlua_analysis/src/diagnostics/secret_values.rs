//! `secret-*` diagnostics: operations that error when tainted (addon) code
//! applies them to a WoW secret value (retail 12.x). Which operations error is
//! decided by `crate::secrets`; narrowing by `issecretvalue`/`canaccessvalue`
//! guards is already reflected in the resolved operand types.

use crate::analysis::{AccessKind, AnalysisResult};
use crate::analysis::secret_context::SecretArgKey;
use crate::ast::Operator;
use crate::secrets::{SecretArgsPolicy, SecretRule};
use crate::syntax::tree::SyntaxTree;
use crate::syntax::{SyntaxKind, SyntaxNode, TextSize};
use crate::types::{Expr, ExprId, ScopeIndex, SymbolIdentifier, SymbolIndex, ValueType};
use super::{unwrap_to_inner_expr, DiagnosticDef, DiagnosticPass, WowDiagnostic};

pub struct SecretValues;

impl DiagnosticPass for SecretValues {
    fn run(&self, analysis: &AnalysisResult, tree: &SyntaxTree, diags: &mut Vec<WowDiagnostic>) {
        for report in secret_reports(analysis, tree) {
            report.def.emit(diags, report.message, report.range.0 as usize, report.range.1 as usize);
        }
    }
}

/// One `secret-*` report: what to emit, and the operand it blames — which a
/// quick fix needs in order to name it in a guard.
pub struct SecretReport {
    pub def: &'static DiagnosticDef,
    pub range: (u32, u32),
    pub message: String,
    pub culprit: ExprId,
}

/// Every `secret-*` report for this file, in the order the checks produce them,
/// with the later uses of a value folded into its first ([`one_report_per_value`]).
pub fn secret_reports(analysis: &AnalysisResult, tree: &SyntaxTree) -> Vec<SecretReport> {
    one_report_per_value(analysis, tree, every_secret_report(analysis, tree))
}

/// Every `secret-*` report for this file, none folded.
fn every_secret_report(analysis: &AnalysisResult, tree: &SyntaxTree) -> Vec<SecretReport> {
    let mut reports = Vec::new();
    if !analysis.secrets_enabled() {
        return reports;
    }
    check_operators(analysis, &mut reports);
    check_for_bounds(analysis, &mut reports);
    check_conditions(analysis, tree, &mut reports);
    check_table_keys(analysis, &mut reports);
    check_access(analysis, &mut reports);
    check_arguments(analysis, &mut reports);
    reports
}

/// Fold each report into an earlier one of the same code blaming the same
/// variable, or field chain on one, when that earlier use always runs first:
/// its error stops the code before the later use, and one guard where the value
/// is fetched covers both. The kept report counts the uses it stands for. A use
/// the earlier one doesn't always precede — after a loop or branch it sits in,
/// or after the right side of an `and`/`or` — keeps its own report, as does one
/// of another code (which a config or `@diagnostic` directive may leave shown
/// when it hides the first). A reassignment (a new value, so a new key) or a
/// write to the field chain in between starts over.
fn one_report_per_value(analysis: &AnalysisResult, tree: &SyntaxTree, reports: Vec<SecretReport>) -> Vec<SecretReport> {
    struct Kept {
        key: SecretArgKey,
        code: &'static str,
        report: usize,
        /// The source the kept use always runs before (when it runs at all).
        dominates: (u32, u32),
        /// The start of the last use folded into it.
        last: u32,
    }
    let root = SyntaxNode::new_root(tree);
    let mut order: Vec<usize> = (0..reports.len()).collect();
    order.sort_by_key(|&i| reports[i].range);
    let mut kept: Vec<Kept> = Vec::new();
    let mut folded = vec![0usize; reports.len()];
    let mut dropped = vec![false; reports.len()];
    for i in order {
        let Some(key) = analysis.ir.secret_arg_key(reports[i].culprit)
            .filter(|key| matches!(key, SecretArgKey::Symbol(..) | SecretArgKey::Field(..)))
        else { continue };
        let (code, start) = (reports[i].def.code, reports[i].range.0);
        let into = kept.iter_mut().rev().find(|k| {
            k.key == key
                && k.code == code
                && (k.dominates.0..k.dominates.1).contains(&start)
                && !analysis.ir.field_written_before(&key, (k.last, start), start)
        });
        match into {
            Some(k) => {
                folded[k.report] += 1;
                dropped[i] = true;
                k.last = start;
            }
            None => kept.push(Kept { key, code, report: i, dominates: dominated_after(root, start), last: start }),
        }
    }
    reports.into_iter().enumerate()
        .filter(|(i, _)| !dropped[*i])
        .map(|(i, mut report)| {
            match folded[i] {
                0 => {}
                1 => report.message.push_str(" (and 1 more use below)"),
                n => report.message.push_str(&format!(" (and {n} more uses below)")),
            }
            report
        })
        .collect()
}

/// The source that code at `offset` always runs before: the rest of its block
/// — or, inside the right side of an `and`/`or`, only that operand, which
/// runs only when the left side lets it.
fn dominated_after(root: SyntaxNode<'_>, offset: u32) -> (u32, u32) {
    let Some(token) = root.token_at_offset(TextSize::from(offset)).right_biased() else { return (offset, offset) };
    // The innermost node or token on the path up, which the next node contains.
    let mut inner = token.text_range();
    let mut node = token.parent();
    while let Some(current) = node {
        match current.kind() {
            SyntaxKind::Block => return (offset, u32::from(current.text_range().end())),
            SyntaxKind::BinaryExpression => {
                let right_of_and_or = current.children_with_tokens().any(|t| {
                    matches!(t.kind(), SyntaxKind::AndKeyword | SyntaxKind::OrKeyword)
                        && t.text_range().end() <= inner.start()
                });
                if right_of_and_or {
                    return (offset, u32::from(inner.end()));
                }
            }
            _ => {}
        }
        inner = current.text_range();
        node = current.parent();
    }
    (offset, u32::from(inner.end()))
}
/// The values a guard placed at `start` would have to name to silence every
/// `secret-*` report in `[start, end)`: each written as the name or field chain
/// it has in the source, in report order and without repeats.
///
/// `None` when some flagged operand can't be named there — a call result or a
/// computed index has no name at all, and a local declared inside the guarded
/// region has none *yet* at `start`, where naming it would test a nil global
/// instead.
pub fn secret_guard_operands(analysis: &AnalysisResult, tree: &SyntaxTree, (start, end): (u32, u32)) -> Option<Vec<String>> {
    let scope = analysis.scope_at_offset(start).unwrap_or(ScopeIndex(0));
    let mut names: Vec<String> = Vec::new();
    // Every report, folded ones included: the guard wraps this statement alone.
    for report in every_secret_report(analysis, tree) {
        if report.range.0 < start || report.range.1 > end {
            continue;
        }
        let (root, name) = operand_name(analysis, report.culprit)?;
        let root_name = SymbolIdentifier::Name(name.split('.').next()?.to_string());
        if analysis.get_symbol_at(&root_name, scope, start) != Some(root) {
            return None;
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    (!names.is_empty()).then_some(names)
}

/// `hp`, `self.hp`, `aura.duration` — the source spelling of an operand that a
/// guard call can repeat, with the symbol its root resolved to. `None` for
/// anything else.
fn operand_name(analysis: &AnalysisResult, expr: ExprId) -> Option<(SymbolIndex, String)> {
    let mut chain = Vec::new();
    let mut current = unwrap_to_inner_expr(&analysis.ir, expr);
    loop {
        match analysis.expr(current) {
            Expr::CastAdd(inner, _) | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _) => {
                current = unwrap_to_inner_expr(&analysis.ir, *inner);
            }
            Expr::FieldAccess { table, field, .. } => {
                chain.push(field.clone());
                current = unwrap_to_inner_expr(&analysis.ir, *table);
            }
            Expr::SymbolRef(sym, _) => {
                let SymbolIdentifier::Name(root) = &analysis.sym(*sym).id else { return None };
                chain.push(root.clone());
                chain.reverse();
                return Some((*sym, chain.join(".")));
            }
            _ => return None,
        }
    }
}

/// Whether secret values apply to `expr` (at `offset`): not inside a
/// Classic-only flavor guard or a guarded `and` chain, nor where
/// `HasSecretRestrictions` is false.
fn active_at(analysis: &AnalysisResult, expr: ExprId, offset: u32) -> bool {
    let scope = analysis.scope_at_offset(offset).unwrap_or(ScopeIndex(0));
    analysis.active_flavors_for_expr(expr, scope, offset) & crate::flavor::SECRET_VALUE_FLAVORS != 0
        && !analysis.ir.secret_context_at(offset).is_some_and(|context| context.all)
}

/// Whether `expr` may hold a secret, without cloning its type when it is cached.
fn is_secret(analysis: &AnalysisResult, expr: ExprId) -> bool {
    if let Some(ty) = analysis.resolved_expr_cache_get(expr) {
        return ty.has_secret();
    }
    if let Expr::SymbolRef(sym, ver) = analysis.expr(expr)
        && let Some(ty) = analysis.sym(*sym).versions.get(*ver).and_then(|v| v.resolved_type.as_ref())
    {
        return ty.has_secret();
    }
    analysis.resolve_expr_type(expr).is_some_and(|ty| ty.has_secret())
}

/// "value from `UnitHealth` may be secret".
fn describe(analysis: &AnalysisResult, expr: ExprId, noun: &str) -> String {
    match secret_origin(analysis, expr, 0) {
        Some(origin) => format!("{noun} from `{origin}` may be secret"),
        None => format!("this {noun} may be secret"),
    }
}

/// Record `def` over `range` as "<describe>; <action>".
fn report(
    analysis: &AnalysisResult,
    reports: &mut Vec<SecretReport>,
    def: &'static DiagnosticDef,
    culprit: ExprId,
    noun: &str,
    action: &str,
    range: (u32, u32),
) {
    reports.push(SecretReport {
        def,
        range,
        message: format!("{}; {action}", describe(analysis, culprit, noun)),
        culprit,
    });
}

/// An arithmetic, comparison, or negation that `crate::secrets` says errors
/// because an operand may be secret: that operand, the diagnostic, and what
/// to say about it.
fn erroring_secret_op(analysis: &AnalysisResult, expr: ExprId) -> Option<(ExprId, &'static DiagnosticDef, &'static str)> {
    match analysis.expr(unwrap_to_inner_expr(&analysis.ir, expr)) {
        Expr::BinaryOp { op, lhs, rhs } if op.is_arithmetic() || op.is_comparison() => {
            let (lt, rt) = (analysis.resolve_expr_type(*lhs)?, analysis.resolve_expr_type(*rhs)?);
            if (!lt.has_secret() && !rt.has_secret()) || crate::secrets::binary_op_rule(*op, &lt, &rt) != SecretRule::Error {
                return None;
            }
            let culprit = if rt.has_secret() && !lt.has_secret() { *rhs } else { *lhs };
            Some(if op.is_comparison() {
                (culprit, &super::SECRET_COMPARISON, "comparing it errors in addon code; guard with `canaccessvalue`")
            } else {
                (culprit, &super::SECRET_ARITHMETIC, "arithmetic on it errors in addon code; guard with `canaccessvalue` or pass it to a widget")
            })
        }
        Expr::UnaryOp { op: Operator::Subtract, operand }
            if crate::secrets::NEGATE == SecretRule::Error && is_secret(analysis, *operand) =>
        {
            Some((*operand, &super::SECRET_ARITHMETIC, "negating it errors in addon code; guard with `canaccessvalue` or pass it to a widget"))
        }
        _ => None,
    }
}

fn check_operators(analysis: &AnalysisResult, reports: &mut Vec<SecretReport>) {
    let binary = analysis.ir.binary_op_sites.iter().map(|s| (s.expr_id, s.expr_start, s.expr_end));
    let unary = analysis.ir.unary_op_sites.iter().copied();
    for (expr, start, end) in binary.chain(unary) {
        let Some((culprit, def, action)) = erroring_secret_op(analysis, expr) else { continue };
        // One report per root cause: an operand that is itself an erroring
        // secret operation was already reported at its own site.
        if !active_at(analysis, expr, start) || erroring_secret_op(analysis, culprit).is_some() {
            continue;
        }
        report(analysis, reports, def, culprit, "value", action, (start, end));
    }
}

/// A numeric `for` loop's start, limit, and step.
fn check_for_bounds(analysis: &AnalysisResult, reports: &mut Vec<SecretReport>) {
    if crate::secrets::NUMERIC_FOR_BOUND != SecretRule::Error {
        return;
    }
    for &(bound, start, end) in &analysis.ir.numeric_for_bound_sites {
        if !is_secret(analysis, bound) || !active_at(analysis, bound, start) || erroring_secret_op(analysis, bound).is_some() {
            continue;
        }
        report(
            analysis, reports, &super::SECRET_COMPARISON, bound, "value",
            "using it as a `for` loop bound errors in addon code; guard with `canaccessvalue`",
            (start, end),
        );
    }
}

/// Every truth test Lua forces: a condition, `not`, and the left operand of
/// `and`/`or`. Testing an `and`/`or` expression tests its right operand (the
/// operator tests its left one), so each operand of a chain is checked once.
fn check_conditions(analysis: &AnalysisResult, tree: &SyntaxTree, reports: &mut Vec<SecretReport>) {
    let conditions = analysis.ir.condition_sites.iter().map(|s| (s.expr_id, (s.start, s.end)));
    let nots = analysis.ir.unary_op_sites.iter().filter_map(|&(expr_id, start, end)| match *analysis.expr(expr_id) {
        Expr::UnaryOp { op: Operator::Not, operand } => Some((operand, (start, end))),
        _ => None,
    });
    let left_operands = analysis.ir.binary_op_sites.iter().filter_map(|site| match *analysis.expr(site.expr_id) {
        Expr::BinaryOp { op: Operator::And | Operator::Or, lhs, .. } => Some((lhs, (site.expr_start, site.op_start))),
        _ => None,
    });
    for (tested, range) in conditions.chain(nots).chain(left_operands) {
        check_truth_test(analysis, tree, tested, range, reports);
    }
}

/// The operand a truth test of `expr` tests — through `and`/`or` to the right
/// operand — and the innermost `and`/`or` it was reached through.
fn tested_operand(analysis: &AnalysisResult, expr: ExprId) -> (ExprId, Option<ExprId>) {
    let mut expr = unwrap_to_inner_expr(&analysis.ir, expr);
    let mut via = None;
    while let Expr::BinaryOp { op: Operator::And | Operator::Or, rhs, .. } = *analysis.expr(expr) {
        via = Some(expr);
        expr = unwrap_to_inner_expr(&analysis.ir, rhs);
    }
    (expr, via)
}

fn check_truth_test(analysis: &AnalysisResult, tree: &SyntaxTree, expr: ExprId, fallback: (u32, u32), reports: &mut Vec<SecretReport>) {
    let (operand, via) = tested_operand(analysis, expr);
    if !is_secret(analysis, operand) {
        return;
    }
    let Some(ty) = analysis.resolve_expr_type(operand) else { return };
    if crate::secrets::truth_test_rule(&ty) != SecretRule::Error || !active_at(analysis, operand, fallback.0) {
        return;
    }
    // A right operand without a range of its own spans from after its operator.
    let range = expr_range(analysis, operand)
        .or_else(|| {
            let site = analysis.ir.binary_op_sites.iter().find(|s| Some(s.expr_id) == via)?;
            Some((skip_trivia(tree, site.op_end), site.expr_end))
        })
        .unwrap_or(fallback);
    report(
        analysis, reports, &super::SECRET_CONDITION, operand, "boolean",
        "testing it errors in addon code; guard with `canaccessvalue` or use a `...FromBoolean` API",
        range,
    );
}

/// The first offset at or after `offset` that isn't whitespace or a comment.
fn skip_trivia(tree: &SyntaxTree, mut offset: u32) -> u32 {
    let root = SyntaxNode::new_root(tree);
    while let Some(token) = root.token_at_offset(TextSize::from(offset)).right_biased()
        && token.kind().is_trivia()
    {
        offset = u32::from(token.text_range().end());
    }
    offset
}

/// Best-effort source range of an expression: a binary-op site, call, or field access.
fn expr_range(analysis: &AnalysisResult, expr: ExprId) -> Option<(u32, u32)> {
    let expr = unwrap_to_inner_expr(&analysis.ir, expr);
    if let Some(site) = analysis.ir.binary_op_sites.iter().find(|s| s.expr_id == expr) {
        return Some((site.expr_start, site.expr_end));
    }
    match analysis.expr(expr) {
        Expr::FunctionCall { call_range, .. } => Some(*call_range),
        Expr::FieldAccess { field_range, .. } => *field_range,
        _ => None,
    }
}

fn check_table_keys(analysis: &AnalysisResult, reports: &mut Vec<SecretReport>) {
    // The same bracket can be recorded twice; dedupe only what gets reported.
    let mut seen = crate::collections::HashSet::default();
    for &(key, start, end) in &analysis.ir.bracket_index_sites {
        if crate::secrets::TABLE_KEY != SecretRule::Error
            || !is_secret(analysis, key)
            || !active_at(analysis, key, start)
            || erroring_secret_op(analysis, key).is_some()
            || !seen.insert((start, end))
        {
            continue;
        }
        report(
            analysis, reports, &super::SECRET_TABLE_KEY, key, "value",
            "using it as a table key errors in addon code; guard with `canaccessvalue`",
            (start, end),
        );
    }
}

/// `#`, indexing (`x.y`, `x[k]`, `x:m()`), and calls on a value that may be
/// secret, reported at that value.
fn check_access(analysis: &AnalysisResult, reports: &mut Vec<SecretReport>) {
    let lengths = analysis.ir.unary_op_sites.iter().filter_map(|&(expr_id, start, end)| match *analysis.expr(expr_id) {
        Expr::UnaryOp { op: Operator::ArrayLength, operand } => Some((operand, (start, end), crate::secrets::LENGTH, "taking its length")),
        _ => None,
    });
    let accesses = analysis.ir.access_sites.iter().map(|site| {
        let (rule, action) = match site.kind {
            AccessKind::Index => (crate::secrets::INDEX, "indexing it"),
            AccessKind::Method => (crate::secrets::INDEX, "calling a method on it"),
            AccessKind::Call => (crate::secrets::CALL, "calling it"),
        };
        (site.receiver, (site.start, site.end), rule, action)
    });
    // `local a, b = f()` lowers the call once per name; report each site once.
    let mut seen = crate::collections::HashSet::default();
    for (value, range, rule, action) in lengths.chain(accesses) {
        if rule != SecretRule::Error
            || !is_secret(analysis, value)
            || !active_at(analysis, value, range.0)
            || erroring_secret_op(analysis, value).is_some()
            || !seen.insert(range)
        {
            continue;
        }
        report(
            analysis, reports, &super::SECRET_ACCESS, value, "value",
            &format!("{action} errors in addon code; guard with `canaccessvalue`"),
            range,
        );
    }
}

fn check_arguments(analysis: &AnalysisResult, reports: &mut Vec<SecretReport>) {
    for (call_expr, cr) in &analysis.ir.call_resolutions {
        let Some(policy) = analysis.func(cr.func_idx).secret.as_ref().and_then(|m| m.args.as_ref()) else { continue };
        if crate::secrets::argument_rule(Some(policy.policy)) != SecretRule::Error {
            continue;
        }
        // `none` rejects every caller; `untainted` rejects addon code only.
        let rejection = match policy.policy {
            SecretArgsPolicy::AllowedWhenUntainted => "does not accept secret values from addon code",
            _ => "never accepts secret values",
        };
        // Most of the API rejects secrets, so this runs on nearly every call:
        // name the callee only once a report is certain.
        let mut callee = None;
        for arg in &cr.expected_args {
            // A policy naming its parameters rejects secrets only there.
            if !policy.covers(&arg.param_name)
                || !is_secret(analysis, arg.arg_expr)
                || !active_at(analysis, arg.arg_expr, arg.start)
            {
                continue;
            }
            let callee = callee.get_or_insert_with(|| {
                match analysis.expr(*call_expr) {
                    Expr::FunctionCall { func, is_method_call, .. } => callee_name(analysis, *func, *is_method_call),
                    _ => None,
                }
                .map_or_else(|| "this function".to_string(), |n| format!("`{n}`"))
            });
            reports.push(SecretReport {
                def: &super::SECRET_ARGUMENT,
                range: (arg.start, arg.end),
                message: format!("{callee} {rejection}, but this {}; guard with `canaccessvalue`", describe(analysis, arg.arg_expr, "value")),
                culprit: arg.arg_expr,
            });
        }
    }
}

/// Where a secret value came from, for messages: the API call that produced it
/// (`UnitHealth`, `C_Spell.GetSpellCooldown`, `frame:GetText`) or the structure
/// field it was read from.
fn secret_origin(analysis: &AnalysisResult, expr: ExprId, depth: usize) -> Option<String> {
    if depth > 16 {
        return None;
    }
    match analysis.expr(unwrap_to_inner_expr(&analysis.ir, expr)) {
        Expr::CastAdd(inner, _) | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _) => {
            secret_origin(analysis, *inner, depth + 1)
        }
        Expr::SymbolRef(sym, ver) => {
            let symbol = analysis.sym(*sym);
            let from_source = symbol.versions.get(*ver)
                .and_then(|v| v.type_source)
                .filter(|_| !sym.is_external())
                .and_then(|source| secret_origin(analysis, source, depth + 1));
            // A value typed by annotation (or with an untraceable source) is named
            // after its variable.
            from_source.or_else(|| match &symbol.id {
                SymbolIdentifier::Name(name) => Some(name.clone()),
                _ => None,
            })
        }
        Expr::BranchMerge(branches) => branches.iter()
            .find(|b| is_secret(analysis, **b))
            .and_then(|b| secret_origin(analysis, *b, depth + 1)),
        Expr::FunctionCall { func, is_method_call, .. } => callee_name(analysis, *func, *is_method_call),
        Expr::FieldAccess { table, field, .. } => {
            let class = match analysis.resolve_expr_type(*table)?.into_strip_opaque() {
                ValueType::Table(Some(idx)) => analysis.table(idx).class_name.clone(),
                _ => None,
            };
            Some(match class {
                Some(class) => format!("{class}.{field}"),
                None => field.clone(),
            })
        }
        Expr::BinaryOp { lhs, rhs, .. } => {
            let secret_side = if is_secret(analysis, *lhs) { *lhs } else { *rhs };
            secret_origin(analysis, secret_side, depth + 1)
        }
        Expr::UnaryOp { operand, .. } => secret_origin(analysis, *operand, depth + 1),
        _ => None,
    }
}

/// `UnitHealth`, `C_Spell.GetSpellCooldown`, or `bar:GetValue` from a callee expression.
fn callee_name(analysis: &AnalysisResult, func: ExprId, is_method_call: bool) -> Option<String> {
    let func = unwrap_to_inner_expr(&analysis.ir, func);
    if let Expr::SymbolRef(sym, _) = analysis.expr(func) {
        return match &analysis.sym(*sym).id {
            SymbolIdentifier::Name(name) => Some(name.clone()),
            _ => None,
        };
    }
    let (root, chain) = analysis.ir.extract_field_chain(func)?;
    let SymbolIdentifier::Name(root_name) = &analysis.sym(root).id else { return None };
    let (last, init) = chain.split_last()?;
    let sep = if is_method_call { ":" } else { "." };
    let mut name = root_name.clone();
    for part in init {
        name.push('.');
        name.push_str(part);
    }
    Some(format!("{name}{sep}{last}"))
}
