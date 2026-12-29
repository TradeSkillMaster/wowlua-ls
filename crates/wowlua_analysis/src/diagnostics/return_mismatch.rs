use crate::analysis::AnalysisResult;
use crate::analysis::build_ir::trimmed_node_end;
use crate::ast::{AstNode, Return};
use crate::syntax::SyntaxNode;
use crate::syntax::tree::SyntaxTree;
use crate::types::*;
use super::{DiagnosticPass, RelatedInfo, WowDiagnostic};

pub struct ReturnMismatch;

impl DiagnosticPass for ReturnMismatch {
    fn run_inject(&self, analysis: &AnalysisResult, tree: &SyntaxTree, excess_inject: &mut Vec<InjectFieldCheck>, diags: &mut Vec<WowDiagnostic>) {
        for (func_idx, func) in analysis.local_functions() {
            // Related info points to the function definition where @return is declared.
            // def_node is always valid for local functions (func_idx < EXT_BASE).
            let func_related = if func.def_node.node_id.is_some() {
                vec![RelatedInfo {
                    file_path: None,
                    start: func.def_node.start as usize,
                    end: func.def_node.end as usize,
                    message: "Return type declared here".to_string(),
                }]
            } else {
                Vec::new()
            };
            for &ret_sym_idx in &func.rets {
                let sym = analysis.sym(ret_sym_idx);
                let SymbolIdentifier::FunctionRet(_, ret_index) = &sym.id else { continue };
                let ret_index = *ret_index;

                for ver in &sym.versions {
                    let Some(rhs_expr) = ver.type_source else { continue };
                    let scope_idx = ver.created_in_scope;

                    let Some(node_id) = ver.def_node.node_id else { continue };
                    let ret_node = SyntaxNode { tree, id: node_id };
                    let Some(ret_stmt) = Return::cast(ret_node) else { continue };
                    let Some(expr_list) = ret_stmt.expression_list() else { continue };
                    let expressions = expr_list.expressions();
                    if expressions.is_empty() { continue; }
                    let expr_node = if ret_index < expressions.len() {
                        &expressions[ret_index]
                    } else {
                        expressions.last().unwrap()
                    };
                    let start = u32::from(expr_node.syntax().text_range().start());
                    let end = trimmed_node_end(expr_node.syntax());

                    if func.explicit_void_return {
                        super::REDUNDANT_RETURN_VALUE.emit(
                            diags,
                            format!("expected at most {} return value(s) but got {}", 0, ret_index + 1),
                            start as usize, end as usize,
                        );
                        continue;
                    }
                    let Some(expected) = func.return_annotations.get(ret_index).cloned() else { continue };
                    let Some(actual) = analysis.resolve_expr_type(rhs_expr) else { continue };
                    let actual = super::literal_checked_type(analysis, rhs_expr, actual, &expected);
                    let actual = if actual.contains_nil() || matches!(&actual, ValueType::Union(ts) if ts.contains(&ValueType::Boolean(Some(false)))) {
                        analysis.nil_guard_at(rhs_expr, scope_idx, start).apply(actual)
                    } else { actual };
                    let actual = if actual.contains_nil() && func.return_overload_may_nil(ret_index) {
                        actual.strip_nil()
                    } else { actual };
                    let assignable = actual.is_assignable_to(&expected);
                    let message = if assignable || analysis.is_table_subtype(&actual, &expected) {
                        if !assignable {
                            analysis.check_excess_structural_fields(excess_inject, &actual, &expected, start as usize, end as usize);
                        }
                        // The class is right, its type args may not be.
                        let Some(declared) = analysis.ir.returned_class_args.get(&(func_idx, ret_index)) else { continue };
                        let actual_args = analysis.get_type_args_for_expr(rhs_expr);
                        let Some(mismatch) = analysis.type_args_mismatch(&actual, &actual_args, declared) else { continue };
                        let (expected_str, actual_str) = super::type_args_texts(analysis, &mismatch, &actual, &actual_args);
                        let mut message = format!("expected return type `{}`, got `{}`", expected_str, actual_str);
                        super::append_type_arg_details_suffix(&mut message, analysis, &mismatch);
                        message
                    } else {
                        let expected_str = analysis.format_value_type_depth(&expected, 1);
                        let actual_str = analysis.format_value_type_depth(&actual, 1);
                        let mut message = format!("expected return type `{}`, got `{}`", expected_str, actual_str);
                        super::append_structural_mismatch_suffix(&mut message, analysis, &actual, &expected);
                        message
                    };
                    super::RETURN_MISMATCH.emit_with_related(
                        diags,
                        message,
                        start as usize,
                        end as usize,
                        func_related.clone(),
                    );
                }
            }
        }
    }
}
