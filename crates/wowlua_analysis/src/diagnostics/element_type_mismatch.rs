use crate::analysis::AnalysisResult;
use crate::analysis::queries::table_is_map;
use crate::collections::HashSet;
use crate::syntax::tree::SyntaxTree;
use crate::types::*;
use super::{DiagnosticPass, StructuralMismatchDetail, WowDiagnostic};

/// Keys and values written into a table declared `table<K, V>` or `V[]`:
/// `t[k] = v`, and `t.k = v` for a map.
pub struct ElementTypeMismatch;

/// How far into a table's elements a stored value is compared.
const MAX_ELEMENT_DEPTH: usize = 4;

impl DiagnosticPass for ElementTypeMismatch {
    fn run_inject(&self, analysis: &AnalysisResult, tree: &SyntaxTree, excess_inject: &mut Vec<InjectFieldCheck>, diags: &mut Vec<WowDiagnostic>) {
        for site in &analysis.ir.element_write_sites {
            let Some(idx) = declared_container(analysis, site.table) else { continue };
            let container = analysis.table(idx);
            if literal_name(analysis, site.key).is_some_and(|name| !is_element_name(analysis, idx, name)) { continue; }
            let Some(value) = stored_type(analysis, site.value, site.value_range.0) else { continue };
            let table = &tree.source()[site.table_range.0 as usize..site.table_range.1 as usize];
            if let Some(expected) = &container.key_type
                && let Some(Some(key)) = stored_type(analysis, site.key, site.key_range.0)
                && !fits(analysis, site.key, &key, expected)
            {
                report(analysis, diags, ("key", table), (expected, &key), &[], site.key_range);
            }
            if let Some(expected) = &container.value_type
                && let Some(value) = value.filter(|_| !site.value_annotated)
            {
                check_value(analysis, excess_inject, diags, table, expected, (site.value, value), site.value_range);
            }
        }
        // A write whose table was only known late may be in both.
        let checked: HashSet<ExprId> = analysis.ir.element_write_sites.iter().map(|site| site.value).collect();
        for write in &analysis.ir.field_assignments {
            if checked.contains(&write.actual_expr) { continue; }
            let container = analysis.table(write.table_idx);
            if !is_declared_container(container) || !is_element_name(analysis, write.table_idx, &write.field_name) { continue; }
            let Some(value) = stored_type(analysis, write.actual_expr, write.expr_start) else { continue };
            let target = &tree.source()[write.ident_start as usize..write.ident_end as usize];
            let table = target.rsplit_once(['.', ':', '[']).map_or(target, |(table, _)| table.trim_end());
            let key = ValueType::String(Some(write.field_name.clone()));
            if let Some(expected) = &container.key_type
                && !key.is_assignable_to(expected)
                && !analysis.is_table_subtype(&key, expected)
            {
                report(analysis, diags, ("key", table), (expected, &key), &[], (write.ident_start, write.ident_end));
            }
            if let (Some(expected), Some(value)) = (&container.value_type, value) {
                let range = (write.expr_start, write.expr_end);
                check_value(analysis, excess_inject, diags, table, expected, (write.actual_expr, value), range);
            }
        }
    }
}

fn is_declared_container(table: &TableInfo) -> bool {
    table.value_type_annotated && table.class_name.is_none()
}

/// Whether a write of `name` puts an element in the container `idx`: a list may have named
/// fields beside its elements (`list.n = 3`), and an annotated write has its own type.
fn is_element_name(analysis: &AnalysisResult, idx: TableIndex, name: &str) -> bool {
    let table = analysis.table(idx);
    table_is_map(table.key_type.as_ref(), table.is_explicit_map)
        && analysis.get_field(idx, name).is_none_or(|field| field.annotation.is_none())
}

fn literal_name(analysis: &AnalysisResult, key: ExprId) -> Option<&str> {
    match analysis.expr(key) {
        Expr::Literal(ValueType::String(Some(name))) => Some(name),
        _ => analysis.ir.string_literals.get(&key).map(String::as_str),
    }
}

/// The `table<K, V>` or `V[]` that `expr` is declared as.
fn declared_container(analysis: &AnalysisResult, expr: ExprId) -> Option<TableIndex> {
    let ValueType::Table(Some(idx)) = analysis.resolve_expr_type(expr)?.strip_nil().into_strip_opaque() else { return None };
    is_declared_container(analysis.table(idx)).then_some(idx)
}

/// The type `expr` puts in a table as a key or value, `Some(None)` where it isn't known.
/// `None` for nil: writing it stores nothing, and a nil key is `nil-index`'s to report.
fn stored_type(analysis: &AnalysisResult, expr: ExprId, offset: u32) -> Option<Option<ValueType>> {
    let Some(ty) = analysis.resolve_expr_type(expr) else { return Some(None) };
    let ty = match analysis.scope_at_offset(offset) {
        Some(scope) => analysis.nil_guard_at(expr, scope, offset).apply(ty),
        None => ty,
    };
    let ty = ty.strip_nil();
    let nothing = matches!(&ty, ValueType::Nil) || matches!(&ty, ValueType::Union(members) if members.is_empty());
    // An element of a table this file fills with different things may be any of them, or
    // one whose type isn't known.
    let known = !(ty.contains_type_variable()
        || matches!(ty, ValueType::Union(_)) && super::reads_written_element(analysis, expr));
    (!nothing).then(|| known.then_some(ty))
}

fn fits(analysis: &AnalysisResult, expr: ExprId, actual: &ValueType, expected: &ValueType) -> bool {
    let actual = super::literal_checked_type(analysis, expr, actual.clone(), expected);
    actual.is_assignable_to(expected) || analysis.is_table_subtype(&actual, expected)
}

fn check_value(
    analysis: &AnalysisResult,
    excess_inject: &mut Vec<InjectFieldCheck>,
    diags: &mut Vec<WowDiagnostic>,
    table: &str,
    expected: &ValueType,
    (expr, actual): (ExprId, ValueType),
    range: (u32, u32),
) {
    if fits(analysis, expr, &actual, expected) {
        if !actual.is_assignable_to(expected) {
            analysis.check_excess_structural_fields(excess_inject, &actual, expected, range.0 as usize, range.1 as usize);
        }
        return;
    }
    if super::correlated_return_may_fit(analysis, expr, &actual, expected) {
        return;
    }
    // A `{}` holds what is put in it later, checked where it's written.
    if analysis.ir.empty_record(expr).is_some() && ValueType::Table(None).is_assignable_to(expected) {
        return;
    }
    let checked = super::literal_checked_type(analysis, expr, actual.clone(), expected);
    if may_fit_later(analysis, &checked, expected, 0) {
        return;
    }
    let wrong_fields = wrong_fields(analysis, &actual, expected).unwrap_or_default();
    report(analysis, diags, ("value", table), (expected, &actual), &wrong_fields, range);
}

/// The fields of the record `actual` whose types aren't those `expected` declares. A record
/// may be filled in after it's stored, so the fields it lacks are no mismatch.
fn wrong_fields(analysis: &AnalysisResult, actual: &ValueType, expected: &ValueType) -> Option<Vec<StructuralMismatchDetail>> {
    let mut details = analysis.structural_mismatch_details(actual, expected)?;
    details.retain(|detail| {
        matches!(detail, StructuralMismatchDetail::WrongType { actual, .. } if actual.strip_nil() != ValueType::Any)
    });
    Some(details)
}

/// Whether `actual`, which is no `expected`, may become one after it's stored: a record given
/// the fields it lacks, a frame mixed into the rest of a `Frame & Mixin`, or a list or map
/// of such (`t.a = { {} }`).
fn may_fit_later(analysis: &AnalysisResult, actual: &ValueType, expected: &ValueType, depth: usize) -> bool {
    if let Some(wrong) = wrong_fields(analysis, actual, expected) {
        return wrong.is_empty();
    }
    if depth == MAX_ELEMENT_DEPTH {
        return false;
    }
    let fits = |actual: &ValueType, expected: &ValueType| {
        actual.is_assignable_to(expected)
            || analysis.is_table_subtype(actual, expected)
            || may_fit_later(analysis, actual, expected, depth + 1)
    };
    match (actual, expected) {
        (ValueType::Union(members), _) => members.iter().all(|m| fits(m, expected)),
        (_, ValueType::Union(members) | ValueType::Intersection(members)) => members.iter().any(|m| fits(actual, m)),
        (ValueType::Table(Some(a)), ValueType::Table(Some(b))) => {
            let (a, b) = (analysis.table(*a), analysis.table(*b));
            let (Some(actual), Some(expected)) = (&a.value_type, &b.value_type) else { return false };
            let same_keys = match (&a.key_type, &b.key_type) {
                (Some(actual), Some(expected)) => actual.is_assignable_to(expected),
                _ => true,
            };
            a.class_name.is_none() && b.class_name.is_none() && same_keys && fits(actual, expected)
        }
        _ => false,
    }
}

/// `part` is what of `table` mismatches: its "key" or "value".
fn report(
    analysis: &AnalysisResult,
    diags: &mut Vec<WowDiagnostic>,
    (part, table): (&str, &str),
    (expected, actual): (&ValueType, &ValueType),
    wrong_fields: &[StructuralMismatchDetail],
    range: (u32, u32),
) {
    let expected = analysis.format_value_type_depth(expected, 1);
    let actual = analysis.format_value_type_depth(actual, 1);
    let of = if table.contains('\n') { String::new() } else { format!(" of '{table}'") };
    let mut message = format!("expected `{expected}` for {part}{of}, got `{actual}`");
    super::append_structural_details_suffix(&mut message, analysis, wrong_fields);
    super::FIELD_TYPE_MISMATCH.emit(diags, message, range.0 as usize, range.1 as usize);
}
