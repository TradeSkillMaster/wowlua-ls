use crate::analysis::AnalysisResult;
use crate::ast::Operator;
use crate::types::{Expr, ValueType};
use super::{DiagnosticPass, WowDiagnostic, is_type_permissive};

pub struct InvalidOp;

fn op_symbol(op: Operator) -> &'static str {
    match op {
        Operator::Add => "+",
        Operator::Subtract => "-",
        Operator::Multiply => "*",
        Operator::Divide => "/",
        Operator::Modulo => "%",
        Operator::Hat => "^",
        Operator::Concatenate => "..",
        Operator::LessThan => "<",
        Operator::GreaterThan => ">",
        Operator::LessThanOrEquals => "<=",
        Operator::GreaterThanOrEquals => ">=",
        _ => "?",
    }
}


/// Returns true if the type supports the `#` (length) operator.
/// Valid for strings and tables (which may have `__len`).
fn supports_length(ty: &ValueType) -> bool {
    match ty {
        ValueType::String(_) | ValueType::Table(_) | ValueType::TableShape(_) | ValueType::Userdata => true,
        ValueType::Any | ValueType::TypeVariable(_) => true,
        ValueType::Union(types) => {
            // Strip nil, then check all remaining members support length.
            let non_nil: Vec<_> = types.iter().filter(|t| !matches!(t, ValueType::Nil)).collect();
            !non_nil.is_empty() && non_nil.iter().all(|t| supports_length(t))
        }
        ValueType::Intersection(types) => {
            types.iter().any(supports_length)
        }
        ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => supports_length(inner),
        _ => false,
    }
}

impl DiagnosticPass for InvalidOp {
    fn run(&self, analysis: &AnalysisResult, _tree: &crate::syntax::tree::SyntaxTree, diags: &mut Vec<WowDiagnostic>) {
        for site in &analysis.ir.binary_op_sites {
            let Expr::BinaryOp { op, lhs, rhs } = *analysis.expr(site.expr_id) else { continue };
            // Logical or/and and equality ==/~= are always valid in Lua (any value is
            // truthy/falsy and any two values may be compared); they are tracked in
            // binary_op_sites only for the redundant-or/redundant-and diagnostics and
            // the plugin comparison-range query, respectively.
            if matches!(op, Operator::Or | Operator::And | Operator::Equals | Operator::NotEquals) { continue; }
            let Some(lhs_type) = analysis.resolve_expr_type(lhs) else { continue };
            let Some(rhs_type) = analysis.resolve_expr_type(rhs) else { continue };
            // A concatenation is typed `string` even where an operand may be nil or a
            // boolean (`concat_yields_string`), which still errors at runtime.
            let erroring_concat = op == Operator::Concatenate
                && lhs_type.concat_yields_string() && rhs_type.concat_yields_string()
                && !(lhs_type.can_concat_to_string() && rhs_type.can_concat_to_string());
            // So is arithmetic on numbers that may be nil, or on a string, which
            // converts to a number or errors — not a table operand's metamethod
            // (`__add`), which takes either.
            let erroring_arithmetic = op.is_arithmetic()
                && (crate::analysis::resolve::nilable_number_arithmetic(&lhs_type, &rhs_type)
                    || crate::analysis::resolve::string_arithmetic(&lhs_type, &rhs_type));
            // Valid operation — no diagnostic needed
            if analysis.resolve_expr_type(site.expr_id).is_some() && !erroring_concat && !erroring_arithmetic { continue; }
            // Permissive types (Any, TypeVariable) — skip to avoid noise
            if is_type_permissive(&lhs_type) || is_type_permissive(&rhs_type) { continue; }

            let sym = op_symbol(op);
            let lhs_str = analysis.format_type_depth(&lhs_type, 1);
            let rhs_str = analysis.format_type_depth(&rhs_type, 1);
            let hint = if op.is_arithmetic()
                && (matches!(lhs_type, ValueType::String(_)) || matches!(rhs_type, ValueType::String(_)))
            {
                " (use '..' to concatenate)"
            } else {
                ""
            };
            super::INVALID_OP.emit(
                diags,
                format!("cannot apply '{sym}' to '{lhs_str}' and '{rhs_str}'{hint}"),
                site.expr_start as usize,
                site.expr_end as usize,
            );
        }

        // Check unary # (length) operator on types that don't support it.
        for &(expr_id, start, end) in &analysis.ir.unary_op_sites {
            let Expr::UnaryOp { op: Operator::ArrayLength, operand } = *analysis.expr(expr_id) else { continue };
            let Some(operand_type) = analysis.resolve_expr_type(operand) else { continue };
            if is_type_permissive(&operand_type) { continue; }
            if supports_length(&operand_type) { continue; }

            let type_str = analysis.format_type_depth(&operand_type, 1);
            super::INVALID_OP.emit(
                diags,
                format!("cannot apply '#' to '{type_str}'"),
                start as usize,
                end as usize,
            );
        }
    }
}
