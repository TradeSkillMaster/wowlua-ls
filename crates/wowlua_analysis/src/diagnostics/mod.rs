mod access;
mod annotation_metadata;
mod assign_type_mismatch;
mod ast_checks;
mod call_arity;
mod cannot_call;
mod class_shadows_builtin;
mod create_global;
mod destructure_arity;
mod discard_returns;
mod doc_field_no_class;
mod doc_func_no_function;
mod duplicate_index;
mod duplicate_set_field;
mod element_type_mismatch;
mod field_type_mismatch;
mod function_annotation_checks;
mod generic_constraint_mismatch;
mod grouped_return_mismatch;
mod incomplete_signature_doc;
mod inject_field;
mod invalid_op;
mod malformed_annotation;
mod missing_annotation;
mod missing_fields;
mod missing_return;
mod mixed_enum_values;
mod missing_return_value;
mod need_check_nil;
mod nil_index;
mod nil_table_key;
mod not_precedence;
mod param_constraint_mismatch;
mod redefined_local;
mod redundant_condition;
mod redundant_logical;
mod return_mismatch;
pub mod secret_values;
mod shadowed_local;
mod trailing_space;
mod type_mismatch;
mod undefined_doc_class;
mod undefined_doc_name;
pub mod undefined_field;
mod undefined_global;
mod unknown_cast_variable;
mod unknown_diag_code;
mod unknown_field_type;
mod unknown_local_type;
mod unknown_param_type;
mod unknown_return_type;
mod unused_local;
pub mod unused_function;
mod unused_vararg;
pub mod expression_type;
mod wrong_flavor_api;
mod callback_events;

use lsp_types::DiagnosticSeverity;

use crate::analysis::{AnalysisResult, StructuralMismatchDetail};
use crate::analysis::type_arguments::TypeArgsMismatch;
use crate::syntax::SyntaxNode;
use crate::syntax::stack::ensure_sufficient_stack;
use crate::syntax::tree::{ParseErrorKind, SyntaxTree};
use crate::types::{Expr, ExprId, InjectFieldCheck, TableIndex, ValueType};

// ── Diagnostic catalog ─────────────────────────────────────────────────────────

pub struct DiagnosticDef {
    pub code: &'static str,
    pub severity: DiagnosticSeverity,
}

impl DiagnosticDef {
    pub fn emit(&self, diags: &mut Vec<WowDiagnostic>, message: String, start: usize, end: usize) {
        diags.push(WowDiagnostic {
            code: self.code,
            message,
            severity: self.severity,
            start,
            end,
            related: Vec::new(),
        });
    }

    pub fn emit_with_related(&self, diags: &mut Vec<WowDiagnostic>, message: String, start: usize, end: usize, related: Vec<RelatedInfo>) {
        diags.push(WowDiagnostic {
            code: self.code,
            message,
            severity: self.severity,
            start,
            end,
            related,
        });
    }
}

pub const DEPRECATED: DiagnosticDef              = DiagnosticDef { code: "deprecated",               severity: DiagnosticSeverity::WARNING };
pub const DISCARD_RETURNS: DiagnosticDef         = DiagnosticDef { code: "discard-returns",          severity: DiagnosticSeverity::WARNING };
pub const ACCESS_PRIVATE: DiagnosticDef          = DiagnosticDef { code: "access-private",           severity: DiagnosticSeverity::WARNING };
pub const ACCESS_PROTECTED: DiagnosticDef        = DiagnosticDef { code: "access-protected",         severity: DiagnosticSeverity::WARNING };
pub const TYPE_MISMATCH: DiagnosticDef           = DiagnosticDef { code: "type-mismatch",            severity: DiagnosticSeverity::WARNING };
pub const RETURN_MISMATCH: DiagnosticDef         = DiagnosticDef { code: "return-mismatch",          severity: DiagnosticSeverity::WARNING };
pub const FIELD_TYPE_MISMATCH: DiagnosticDef     = DiagnosticDef { code: "field-type-mismatch",      severity: DiagnosticSeverity::WARNING };
pub const DUPLICATE_INDEX: DiagnosticDef         = DiagnosticDef { code: "duplicate-index",          severity: DiagnosticSeverity::WARNING };
pub const REDUNDANT_PARAM: DiagnosticDef         = DiagnosticDef { code: "redundant-parameter",      severity: DiagnosticSeverity::WARNING };
pub const MISSING_PARAM: DiagnosticDef           = DiagnosticDef { code: "missing-parameter",        severity: DiagnosticSeverity::WARNING };
pub const UNDEFINED_GLOBAL: DiagnosticDef        = DiagnosticDef { code: "undefined-global",         severity: DiagnosticSeverity::WARNING };
pub const UNDEFINED_FIELD: DiagnosticDef         = DiagnosticDef { code: "undefined-field",          severity: DiagnosticSeverity::WARNING };
pub const UNUSED_LOCAL: DiagnosticDef            = DiagnosticDef { code: "unused-local",             severity: DiagnosticSeverity::HINT };
pub const REDEFINED_LOCAL: DiagnosticDef         = DiagnosticDef { code: "redefined-local",          severity: DiagnosticSeverity::WARNING };
pub const ASSIGN_TYPE_MISMATCH: DiagnosticDef    = DiagnosticDef { code: "assign-type-mismatch",     severity: DiagnosticSeverity::WARNING };
pub const MISSING_RETURN_VALUE: DiagnosticDef    = DiagnosticDef { code: "missing-return-value",     severity: DiagnosticSeverity::WARNING };
pub const MISSING_RETURN: DiagnosticDef          = DiagnosticDef { code: "missing-return",           severity: DiagnosticSeverity::WARNING };
pub const UNREACHABLE_CODE: DiagnosticDef        = DiagnosticDef { code: "unreachable-code",         severity: DiagnosticSeverity::HINT };
pub const CODE_AFTER_BREAK: DiagnosticDef        = DiagnosticDef { code: "code-after-break",         severity: DiagnosticSeverity::HINT };
pub const INJECT_FIELD: DiagnosticDef            = DiagnosticDef { code: "inject-field",             severity: DiagnosticSeverity::HINT };
pub const NEED_CHECK_NIL: DiagnosticDef          = DiagnosticDef { code: "need-check-nil",           severity: DiagnosticSeverity::WARNING };
pub const NIL_INDEX: DiagnosticDef               = DiagnosticDef { code: "nil-index",                severity: DiagnosticSeverity::WARNING };
pub const UNDEFINED_DOC_PARAM: DiagnosticDef     = DiagnosticDef { code: "undefined-doc-param",      severity: DiagnosticSeverity::WARNING };
pub const DUPLICATE_DOC_PARAM: DiagnosticDef     = DiagnosticDef { code: "duplicate-doc-param",      severity: DiagnosticSeverity::WARNING };
pub const DUPLICATE_DOC_FIELD: DiagnosticDef     = DiagnosticDef { code: "duplicate-doc-field",      severity: DiagnosticSeverity::WARNING };
pub const DUPLICATE_DOC_ALIAS: DiagnosticDef     = DiagnosticDef { code: "duplicate-doc-alias",      severity: DiagnosticSeverity::WARNING };
pub const UNKNOWN_DIAG_CODE: DiagnosticDef       = DiagnosticDef { code: "unknown-diag-code",        severity: DiagnosticSeverity::WARNING };
pub const REDUNDANT_RETURN_VALUE: DiagnosticDef  = DiagnosticDef { code: "redundant-return-value",   severity: DiagnosticSeverity::WARNING };
pub const REDUNDANT_VALUE: DiagnosticDef         = DiagnosticDef { code: "redundant-value",          severity: DiagnosticSeverity::WARNING };
pub const UNBALANCED_ASSIGNMENTS: DiagnosticDef  = DiagnosticDef { code: "unbalanced-assignments",   severity: DiagnosticSeverity::WARNING };
pub const DUPLICATE_SET_FIELD: DiagnosticDef     = DiagnosticDef { code: "duplicate-set-field",      severity: DiagnosticSeverity::WARNING };
pub const UNUSED_FUNCTION: DiagnosticDef         = DiagnosticDef { code: "unused-function",          severity: DiagnosticSeverity::HINT };
pub const GENERIC_CONSTRAINT_MISMATCH: DiagnosticDef = DiagnosticDef { code: "generic-constraint-mismatch", severity: DiagnosticSeverity::WARNING };
pub const PARAM_CONSTRAINT_MISMATCH: DiagnosticDef = DiagnosticDef { code: "param-constraint-mismatch", severity: DiagnosticSeverity::WARNING };
pub const DOC_FIELD_NO_CLASS: DiagnosticDef      = DiagnosticDef { code: "doc-field-no-class",       severity: DiagnosticSeverity::WARNING };
pub const DOC_FUNC_NO_FUNCTION: DiagnosticDef   = DiagnosticDef { code: "doc-func-no-function",    severity: DiagnosticSeverity::WARNING };
pub const UNDEFINED_DOC_CLASS: DiagnosticDef     = DiagnosticDef { code: "undefined-doc-class",      severity: DiagnosticSeverity::WARNING };
pub const UNDEFINED_DOC_NAME: DiagnosticDef      = DiagnosticDef { code: "undefined-doc-name",       severity: DiagnosticSeverity::WARNING };
pub const UNKNOWN_CAST_VARIABLE: DiagnosticDef   = DiagnosticDef { code: "unknown-cast-variable",    severity: DiagnosticSeverity::WARNING };
pub const MISSING_FIELDS: DiagnosticDef          = DiagnosticDef { code: "missing-fields",           severity: DiagnosticSeverity::WARNING };
pub const MALFORMED_ANNOTATION: DiagnosticDef    = DiagnosticDef { code: "malformed-annotation",     severity: DiagnosticSeverity::WARNING };
pub const CIRCLE_DOC_CLASS: DiagnosticDef        = DiagnosticDef { code: "circle-doc-class",         severity: DiagnosticSeverity::WARNING };
pub const GROUPED_RETURN_MISMATCH: DiagnosticDef = DiagnosticDef { code: "grouped-return-mismatch",  severity: DiagnosticSeverity::WARNING };
pub const BUILDS_FIELD_NOT_SELF: DiagnosticDef   = DiagnosticDef { code: "builds-field-not-self",    severity: DiagnosticSeverity::WARNING };
pub const RETURN_SELF_CLASS_NAME: DiagnosticDef  = DiagnosticDef { code: "return-self-class-name",   severity: DiagnosticSeverity::HINT };
pub const IMPLICIT_NIL_RETURN: DiagnosticDef     = DiagnosticDef { code: "implicit-nil-return",      severity: DiagnosticSeverity::HINT };
pub const CREATE_GLOBAL: DiagnosticDef           = DiagnosticDef { code: "create-global",            severity: DiagnosticSeverity::WARNING };
pub const DUPLICATE_CONSTRUCTOR: DiagnosticDef   = DiagnosticDef { code: "duplicate-constructor",    severity: DiagnosticSeverity::WARNING };
pub const CONSTRUCTOR_RETURN: DiagnosticDef      = DiagnosticDef { code: "constructor-return",       severity: DiagnosticSeverity::WARNING };
pub const COUNT_DOWN_LOOP: DiagnosticDef         = DiagnosticDef { code: "count-down-loop",          severity: DiagnosticSeverity::WARNING };
pub const UNUSED_VARARG: DiagnosticDef           = DiagnosticDef { code: "unused-vararg",            severity: DiagnosticSeverity::HINT };
pub const INCOMPLETE_SIGNATURE_DOC: DiagnosticDef = DiagnosticDef { code: "incomplete-signature-doc", severity: DiagnosticSeverity::HINT };
pub const MISSING_PARAM_ANNOTATION: DiagnosticDef = DiagnosticDef { code: "missing-param-annotation",  severity: DiagnosticSeverity::HINT };
pub const MISSING_RETURN_ANNOTATION: DiagnosticDef = DiagnosticDef { code: "missing-return-annotation", severity: DiagnosticSeverity::HINT };
pub const EMPTY_BLOCK: DiagnosticDef             = DiagnosticDef { code: "empty-block",              severity: DiagnosticSeverity::HINT };
pub const TRAILING_SPACE: DiagnosticDef          = DiagnosticDef { code: "trailing-space",           severity: DiagnosticSeverity::HINT };
pub const REDUNDANT_RETURN: DiagnosticDef        = DiagnosticDef { code: "redundant-return",         severity: DiagnosticSeverity::HINT };
pub const NOT_PRECEDENCE: DiagnosticDef          = DiagnosticDef { code: "not-precedence",           severity: DiagnosticSeverity::HINT };
pub const REDUNDANT_OR: DiagnosticDef            = DiagnosticDef { code: "redundant-or",             severity: DiagnosticSeverity::HINT };
pub const REDUNDANT_AND: DiagnosticDef           = DiagnosticDef { code: "redundant-and",            severity: DiagnosticSeverity::HINT };
pub const REDUNDANT_CONDITION: DiagnosticDef     = DiagnosticDef { code: "redundant-condition",      severity: DiagnosticSeverity::HINT };
pub const WRONG_FLAVOR_API: DiagnosticDef        = DiagnosticDef { code: "wrong-flavor-api",         severity: DiagnosticSeverity::WARNING };
pub const UNKNOWN_PARAM_TYPE: DiagnosticDef      = DiagnosticDef { code: "unknown-param-type",       severity: DiagnosticSeverity::HINT };
pub const UNKNOWN_RETURN_TYPE: DiagnosticDef     = DiagnosticDef { code: "unknown-return-type",      severity: DiagnosticSeverity::HINT };
pub const UNKNOWN_LOCAL_TYPE: DiagnosticDef      = DiagnosticDef { code: "unknown-local-type",       severity: DiagnosticSeverity::HINT };
pub const UNKNOWN_FIELD_TYPE: DiagnosticDef      = DiagnosticDef { code: "unknown-field-type",       severity: DiagnosticSeverity::HINT };
pub const UNKNOWN_CALLBACK_EVENT: DiagnosticDef  = DiagnosticDef { code: "unknown-callback-event",   severity: DiagnosticSeverity::WARNING };
pub const REDUNDANT_CLASS_GENERIC: DiagnosticDef = DiagnosticDef { code: "redundant-class-generic",  severity: DiagnosticSeverity::WARNING };
pub const CANNOT_CALL: DiagnosticDef              = DiagnosticDef { code: "cannot-call",              severity: DiagnosticSeverity::WARNING };
pub const SHADOWED_LOCAL: DiagnosticDef           = DiagnosticDef { code: "shadowed-local",           severity: DiagnosticSeverity::HINT };
pub const MIXED_ENUM_VALUES: DiagnosticDef       = DiagnosticDef { code: "mixed-enum-values",        severity: DiagnosticSeverity::WARNING };
pub const INVALID_CLASS_PARENT: DiagnosticDef     = DiagnosticDef { code: "invalid-class-parent",     severity: DiagnosticSeverity::WARNING };
pub const INVALID_OP: DiagnosticDef               = DiagnosticDef { code: "invalid-op",               severity: DiagnosticSeverity::WARNING };
pub const NIL_TABLE_KEY: DiagnosticDef            = DiagnosticDef { code: "nil-table-key",            severity: DiagnosticSeverity::WARNING };
pub const CLASS_SHADOWS_BUILTIN: DiagnosticDef    = DiagnosticDef { code: "class-shadows-builtin",    severity: DiagnosticSeverity::WARNING };
pub const SECRET_COMPARISON: DiagnosticDef        = DiagnosticDef { code: "secret-comparison",        severity: DiagnosticSeverity::WARNING };
pub const SECRET_ARITHMETIC: DiagnosticDef        = DiagnosticDef { code: "secret-arithmetic",        severity: DiagnosticSeverity::WARNING };
pub const SECRET_CONDITION: DiagnosticDef         = DiagnosticDef { code: "secret-condition",         severity: DiagnosticSeverity::WARNING };
pub const SECRET_TABLE_KEY: DiagnosticDef         = DiagnosticDef { code: "secret-table-key",         severity: DiagnosticSeverity::WARNING };
pub const SECRET_ARGUMENT: DiagnosticDef          = DiagnosticDef { code: "secret-argument",          severity: DiagnosticSeverity::WARNING };
pub const SECRET_ACCESS: DiagnosticDef            = DiagnosticDef { code: "secret-access",            severity: DiagnosticSeverity::WARNING };
pub const SAFETY_LIMIT: DiagnosticDef            = DiagnosticDef { code: "safety-limit",             severity: DiagnosticSeverity::ERROR };

const CATALOG: &[&DiagnosticDef] = &[
    &DEPRECATED, &DISCARD_RETURNS, &ACCESS_PRIVATE, &ACCESS_PROTECTED,
    &TYPE_MISMATCH, &RETURN_MISMATCH, &FIELD_TYPE_MISMATCH, &DUPLICATE_INDEX,
    &REDUNDANT_PARAM, &MISSING_PARAM, &UNDEFINED_GLOBAL, &UNDEFINED_FIELD,
    &UNUSED_LOCAL, &REDEFINED_LOCAL, &ASSIGN_TYPE_MISMATCH, &MISSING_RETURN_VALUE,
    &MISSING_RETURN, &UNREACHABLE_CODE, &CODE_AFTER_BREAK, &INJECT_FIELD,
    &NEED_CHECK_NIL, &NIL_INDEX, &UNDEFINED_DOC_PARAM, &DUPLICATE_DOC_PARAM, &DUPLICATE_DOC_FIELD,
    &DUPLICATE_DOC_ALIAS, &UNKNOWN_DIAG_CODE, &REDUNDANT_RETURN_VALUE, &REDUNDANT_VALUE,
    &UNBALANCED_ASSIGNMENTS, &DUPLICATE_SET_FIELD, &UNUSED_FUNCTION,
    &GENERIC_CONSTRAINT_MISMATCH, &PARAM_CONSTRAINT_MISMATCH, &DOC_FIELD_NO_CLASS, &DOC_FUNC_NO_FUNCTION, &UNDEFINED_DOC_CLASS,
    &UNDEFINED_DOC_NAME, &UNKNOWN_CAST_VARIABLE, &MISSING_FIELDS, &MALFORMED_ANNOTATION, &CIRCLE_DOC_CLASS,
    &GROUPED_RETURN_MISMATCH, &BUILDS_FIELD_NOT_SELF, &RETURN_SELF_CLASS_NAME,
    &IMPLICIT_NIL_RETURN, &CREATE_GLOBAL, &DUPLICATE_CONSTRUCTOR, &CONSTRUCTOR_RETURN,
    &COUNT_DOWN_LOOP, &UNUSED_VARARG, &INCOMPLETE_SIGNATURE_DOC,
    &MISSING_PARAM_ANNOTATION, &MISSING_RETURN_ANNOTATION, &EMPTY_BLOCK,
    &TRAILING_SPACE, &REDUNDANT_RETURN, &NOT_PRECEDENCE, &WRONG_FLAVOR_API,
    &UNKNOWN_PARAM_TYPE, &UNKNOWN_RETURN_TYPE, &UNKNOWN_LOCAL_TYPE, &UNKNOWN_FIELD_TYPE,
    &REDUNDANT_CLASS_GENERIC, &CANNOT_CALL, &SHADOWED_LOCAL,
    &MIXED_ENUM_VALUES, &INVALID_CLASS_PARENT, &INVALID_OP, &NIL_TABLE_KEY, &SAFETY_LIMIT,
    &REDUNDANT_OR, &REDUNDANT_AND, &REDUNDANT_CONDITION, &UNKNOWN_CALLBACK_EVENT,
    &CLASS_SHADOWS_BUILTIN, &SECRET_COMPARISON, &SECRET_ARITHMETIC, &SECRET_CONDITION,
    &SECRET_TABLE_KEY, &SECRET_ARGUMENT, &SECRET_ACCESS,
];

pub fn append_structural_details_suffix(
    message: &mut String,
    analysis: &AnalysisResult,
    details: &[StructuralMismatchDetail],
) {
    append_field_details(message, analysis, details, usize::MAX);
}

/// The fields a type arg lacks or types differently: not all of them for a widget class,
/// which may lack a hundred.
fn append_type_arg_details_suffix(message: &mut String, analysis: &AnalysisResult, mismatch: &TypeArgsMismatch) {
    append_field_details(message, analysis, &mismatch.fields, 10);
}

/// Name the fields of `details`, at most `max_missing` missing ones.
fn append_field_details(message: &mut String, analysis: &AnalysisResult, details: &[StructuralMismatchDetail], max_missing: usize) {
    let mut missing = Vec::new();
    let mut wrong = Vec::new();
    for d in details {
        match d {
            StructuralMismatchDetail::Missing { field } => missing.push(field.as_str()),
            StructuralMismatchDetail::WrongType { field, expected: exp_ty, actual: act_ty } => {
                wrong.push(format!("'{}' (expected `{}`, got `{}`)",
                    field,
                    analysis.format_value_type_depth(exp_ty, 1),
                    analysis.format_value_type_depth(act_ty, 1),
                ));
            }
        }
    }
    if !missing.is_empty() {
        missing.sort_unstable();
        message.push_str(&format!("; missing field{}: {}",
            if missing.len() > 1 { "s" } else { "" },
            missing.iter().take(max_missing).map(|f| format!("'{}'", f)).collect::<Vec<_>>().join(", "),
        ));
        if missing.len() > max_missing {
            message.push_str(&format!(" and {} more", missing.len() - max_missing));
        }
    }
    if !wrong.is_empty() {
        wrong.sort();
        message.push_str(&format!("; wrong type for field{}: {}",
            if wrong.len() > 1 { "s" } else { "" },
            wrong.join(", "),
        ));
    }
}

/// The declared and actual generic class of a type args mismatch, with their args.
fn type_args_texts(analysis: &AnalysisResult, mismatch: &TypeArgsMismatch, actual: &ValueType, actual_args: &[ValueType]) -> (String, String) {
    let text = |class: &ValueType, args: &[ValueType]| {
        let args: Vec<String> = args.iter().map(|arg| analysis.format_value_type_depth(arg, 1)).collect();
        format!("{}<{}>", analysis.format_value_type_depth(class, 1), args.join(", "))
    };
    (text(&ValueType::Table(Some(mismatch.class)), &mismatch.args), text(&actual.strip_nil(), actual_args))
}

pub fn append_structural_mismatch_suffix(
    message: &mut String,
    analysis: &AnalysisResult,
    actual: &ValueType,
    expected: &ValueType,
) {
    let Some(details) = analysis.structural_mismatch_details(actual, expected) else { return };
    append_structural_details_suffix(message, analysis, &details);
}

// ── Core types ──────────────────────────────────────────────────────────────────

/// A secondary location attached to a diagnostic, pointing to the source of the
/// expectation that caused the error (e.g. an `@param` annotation, `@field`
/// declaration, or first occurrence of a duplicate key).
///
/// `file_path: None` means the same file as the parent diagnostic.
#[derive(Debug, Clone)]
pub struct RelatedInfo {
    pub file_path: Option<std::path::PathBuf>,
    pub start: usize,
    pub end: usize,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct WowDiagnostic {
    pub code: &'static str,
    pub message: String,
    pub severity: DiagnosticSeverity,
    pub start: usize,
    pub end: usize,
    pub related: Vec<RelatedInfo>,
}

// ── Trait for diagnostic passes ─────────────────────────────────────────────────
//
// Some modules are "hybrid": they implement DiagnosticPass for the post-analysis
// check phase AND export `pub` helper functions (e.g. check(), check_emit())
// called from build_ir.rs / resolve.rs during IR construction. Both roles share
// the same DiagnosticDef constants from the catalog above.

pub trait DiagnosticPass {
    fn visit_node(&self, _node: SyntaxNode<'_>, _analysis: &AnalysisResult, _diags: &mut Vec<WowDiagnostic>) {}
    fn run(&self, _analysis: &AnalysisResult, _tree: &SyntaxTree, _diags: &mut Vec<WowDiagnostic>) {}
    fn run_inject(&self, _analysis: &AnalysisResult, _tree: &SyntaxTree, _inject: &mut Vec<InjectFieldCheck>, _diags: &mut Vec<WowDiagnostic>) {}

    /// Whether this pass runs in `@meta` files. `@meta` marks a declaration-only
    /// stub whose Lua body isn't real code, so runtime/behavior diagnostics are
    /// suppressed there. Annotation type-integrity checks are the exception: a
    /// reference to a type that doesn't exist (e.g. a `@field`/`@param` naming a
    /// removed `@class`/`@alias`) is a genuine error regardless of file kind —
    /// defeating a stub file silently is exactly what these files exist to
    /// prevent. Only the passes whose sole job is validating annotation type
    /// references override this to `true`.
    fn runs_in_meta(&self) -> bool { false }
}

// ── Run all diagnostic passes ──────────────────────────────────────────────────

pub fn run_all(analysis: &AnalysisResult, tree: &SyntaxTree) -> Vec<WowDiagnostic> {
    use crate::collections::HashSet;

    // `@meta` files run only annotation type-integrity passes (see
    // `DiagnosticPass::runs_in_meta`); every other pass — the AST-walk and
    // inject/type-mismatch passes below, and the safety-limit note — checks
    // runtime behavior and stays suppressed.
    let meta = analysis.is_meta;
    let mut diags = Vec::new();

    let run_passes: &[&dyn DiagnosticPass] = &[
        &unknown_field_type::UnknownFieldType,
        &undefined_field::UndefinedField,
        &need_check_nil::NeedCheckNil,
        &nil_index::NilIndex,
        &duplicate_set_field::DuplicateSetField,
        &missing_fields::MissingFields,
        &generic_constraint_mismatch::GenericConstraintMismatch,
        &param_constraint_mismatch::ParamConstraintMismatch,
        &call_arity::CallArity,
        &cannot_call::CannotCall,
        &invalid_op::InvalidOp,
        &redundant_logical::RedundantLogical,
        &redundant_condition::RedundantCondition,
        &discard_returns::DiscardReturns,
        &wrong_flavor_api::WrongFlavorApi,
        &callback_events::CallbackEvents,
        &unknown_param_type::UnknownParamType,
        &unknown_local_type::UnknownLocalType,
        &unknown_return_type::UnknownReturnType,
        &access::AccessCheck,
        &undefined_global::UndefinedGlobal,
        &create_global::CreateGlobal,
        &unused_local::UnusedLocal,
        &grouped_return_mismatch::GroupedReturnMismatch,
        &missing_return::MissingReturn,
        &incomplete_signature_doc::IncompleteSignatureDoc,
        &missing_annotation::MissingAnnotations,
        &redefined_local::RedefinedLocal,
        &shadowed_local::ShadowedLocal,
        &unknown_diag_code::UnknownDiagCode,
        &undefined_doc_class::UndefinedDocClass,
        &function_annotation_checks::FunctionAnnotationChecks,
        &undefined_doc_name::UndefinedDocName,
        &unknown_cast_variable::UnknownCastVariable,
        &duplicate_index::DuplicateIndex,
        &malformed_annotation::MalformedAnnotation,
        &missing_return_value::MissingReturnValue,
        &doc_field_no_class::DocFieldNoClass,
        &doc_func_no_function::DocFuncNoFunction,
        &trailing_space::TrailingSpace,
        &annotation_metadata::AnnotationMetadata,
        &nil_table_key::NilTableKey,
        &expression_type::ExpressionType,
        &mixed_enum_values::MixedEnumValues,
        &destructure_arity::DestructureArity,
        &class_shadows_builtin::ClassShadowsBuiltin,
        &secret_values::SecretValues,
    ];
    for pass in run_passes {
        if meta && !pass.runs_in_meta() { continue; }
        pass.run(analysis, tree, &mut diags);
    }

    if !meta {
        let node_passes: &[&dyn DiagnosticPass] = &[
            &ast_checks::AstChecks,
            &not_precedence::NotPrecedence,
            &unused_vararg::UnusedVararg,
        ];
        let root = SyntaxNode::new_root(tree);
        for node in root.descendants() {
            for pass in node_passes { pass.visit_node(node, analysis, &mut diags); }
        }

        // Order matters: producers append to excess_inject, InjectField consumes it last.
        let inject_passes: &[&dyn DiagnosticPass] = &[
            &return_mismatch::ReturnMismatch,
            &field_type_mismatch::FieldTypeMismatch,
            &element_type_mismatch::ElementTypeMismatch,
            &assign_type_mismatch::AssignTypeMismatch,
            &type_mismatch::TypeMismatch,
            &inject_field::InjectField,
        ];
        let mut excess_inject = Vec::new();
        for pass in inject_passes {
            pass.run_inject(analysis, tree, &mut excess_inject, &mut diags);
        }
    }

    // Post-processing: remove stale undefined-doc diagnostics for
    // types registered during resolution (e.g. @built-name classes).
    diags.retain(|d| {
        let name_opt = if d.code == UNDEFINED_DOC_CLASS.code {
            undefined_doc_class::extract_name(&d.message)
        } else if d.code == UNDEFINED_DOC_NAME.code {
            undefined_doc_name::extract_name(&d.message)
        } else {
            None
        };
        if let Some(name) = name_opt {
            if analysis.ir.classes.contains_key(name) || analysis.ir.ext.classes.contains_key(name) {
                return false;
            }
            if analysis.ir.aliases.contains_key(name) || analysis.ir.ext.aliases.contains_key(name) {
                return false;
            }
            if analysis.ir.parameterized_aliases.contains_key(name)
                || analysis.ir.ext.parameterized_aliases.contains_key(name)
            {
                return false;
            }
        }
        true
    });

    let mut seen = HashSet::default();
    diags.retain(|d| seen.insert((d.code, d.start, d.end)));

    if !meta && let Some(ref msg) = analysis.safety_limit_hit {
        SAFETY_LIMIT.emit(
            &mut diags,
            format!("analysis incomplete: {msg}; some types and diagnostics may be missing"),
            0, 0,
        );
    }
    // Code nested past the parser's depth limit: left out of the tree, so
    // reported where it starts as an analysis limit, not a syntax error (the
    // publishers' syntax-error loops skip these).
    for e in tree.errors.iter().filter(|e| e.kind == ParseErrorKind::TooDeep) {
        SAFETY_LIMIT.emit(&mut diags, e.message.clone(), e.start as usize, e.end as usize);
    }

    diags
}

// ── Aliases and known codes ─────────────────────────────────────────────────────

/// Code that parse errors are reported and suppressed under (`---@diagnostic
/// disable: syntax`). Not a `DiagnosticDef`: the parser produces these, and the
/// publishers always report them at ERROR.
pub const SYNTAX_CODE: &str = "syntax";

/// Aliases from other language servers (e.g. LuaLS) mapped to our codes.
/// Each entry is (alias, &[our_codes]).
pub const CODE_ALIASES: &[(&str, &[&str])] = &[
    ("invisible", &[ACCESS_PRIVATE.code, ACCESS_PROTECTED.code]),
    ("param-type-mismatch", &[TYPE_MISMATCH.code]),
    ("return-type-mismatch", &[RETURN_MISMATCH.code]),
];

/// Diagnostic codes defined by LuaLS but with no wowlua_ls equivalent. We never
/// emit these, but a project running LuaLS alongside wowlua_ls may suppress them
/// via `---@diagnostic disable: <code>`. Accept the codes silently rather than
/// flagging `unknown-diag-code` (they suppress nothing here, since we don't emit
/// them — codes that *do* map to one of ours belong in `CODE_ALIASES` instead).
pub const LUALS_ONLY_CODES: &[&str] = &[
    "ambiguity-1",
    "await-in-sync",
    "cast-local-type",
    "cast-type-mismatch",
    "close-non-object",
    "codestyle-check",
    "different-requires",
    "global-element",
    "global-in-nil-env",
    "lowercase-global",
    "missing-global-doc",
    "missing-local-export-doc",
    "name-style-check",
    "newfield-call",
    "newline-call",
    "no-unknown",
    "not-yieldable",
    "spell-check",
    "undefined-env-child",
    "unknown-operator",
    "unnecessary-assert",
    "unused-label",
];

/// Diagnostic codes that are disabled by default. Users opt back in via
/// `.wowluarc.json`'s `diagnostics.enable` list. Inline `---@diagnostic enable`
/// directives cannot re-enable a file-level disable — they only undo a prior
/// inline `---@diagnostic disable` in the same file.
pub const DEFAULT_DISABLED_CODES: &[&str] = &[
    IMPLICIT_NIL_RETURN.code,
    NEED_CHECK_NIL.code,
    NIL_INDEX.code,
    UNUSED_VARARG.code,
    INCOMPLETE_SIGNATURE_DOC.code,
    MISSING_PARAM_ANNOTATION.code,
    MISSING_RETURN_ANNOTATION.code,
    UNKNOWN_PARAM_TYPE.code,
    UNKNOWN_RETURN_TYPE.code,
    UNKNOWN_LOCAL_TYPE.code,
    UNKNOWN_FIELD_TYPE.code,
    INVALID_OP.code,
    REDUNDANT_OR.code,
    REDUNDANT_AND.code,
    REDUNDANT_CONDITION.code,
    UNUSED_FUNCTION.code,
    UNKNOWN_CALLBACK_EVENT.code,
];

/// Returns true for types where we cannot determine truthiness/falsiness.
/// `TypeVariable` is included because `is_guaranteed_truthy()` returns true for it
/// (type params are non-nil at the definition level), but at the diagnostic site we
/// don't know the concrete type the caller will substitute — it could be nilable.
/// Unions containing Any or TypeVariable are also conservative: a `number | any` arm
/// means partial inference, so we skip rather than risk a false positive.
pub fn is_type_permissive(ty: &ValueType) -> bool {
    match ty {
        ValueType::Any | ValueType::TypeVariable(_) => true,
        ValueType::Union(types) => types.iter().any(is_type_permissive),
        ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => is_type_permissive(inner),
        _ => false,
    }
}

/// Resolve an expression's type, but recover concrete literal values for source
/// literals (which lower to generic `String(None)` / `Number` with the spelling
/// kept in side tables). This lets diagnostic messages show `\`2\`` instead of
/// bare `number` and lets equality folding compare `"a" == "b"`.
pub fn effective_type(analysis: &crate::analysis::AnalysisResult, expr_id: crate::types::ExprId) -> Option<ValueType> {
    use crate::types::Expr;
    let ir = &analysis.ir;
    let id = unwrap_to_inner_expr(ir, expr_id);
    if let Expr::Literal(vt) = ir.expr(id) {
        match vt {
            ValueType::String(None) => {
                if let Some(s) = ir.string_literals.get(&id) {
                    return Some(ValueType::String(Some(s.clone())));
                }
            }
            ValueType::Number => {
                if let Some(s) = ir.number_literals.get(&id) {
                    return Some(ValueType::NumberLiteral(s.clone()));
                }
            }
            _ => {}
        }
    }
    analysis.resolve_expr_type(expr_id)
}

/// `actual`, the resolved type of `expr`, as a check against `expected` takes it:
/// a source literal resolves to its family's generic type, which every literal of
/// the family is assignable to, so where `expected` names literals of that family
/// (`4` against `1|2|3`) it's checked as the literal it is (see
/// `analysis::source_literal_type`). An element read off a table this file fills
/// with values of several types is checked as those of them `expected` takes.
pub fn literal_checked_type(analysis: &crate::analysis::AnalysisResult, expr: ExprId, actual: ValueType, expected: &ValueType) -> ValueType {
    if let ValueType::Union(members) = &actual {
        // An element of a table holding values of several types is any one of them.
        let fits = |ty: &ValueType| ty.is_assignable_to(expected) || analysis.is_table_subtype(ty, expected);
        let mut others = Vec::new();
        if members.iter().any(|m| !matches!(m, ValueType::Nil) && fits(m))
            && reads_element_beside(analysis, expr, &mut others)
        {
            return ValueType::make_union(members.iter()
                .filter(|m| matches!(m, ValueType::Nil) || others.contains(m) || fits(m))
                .cloned()
                .collect());
        }
    }
    if !matches!(actual, ValueType::String(None) | ValueType::Number | ValueType::Boolean(None)) {
        return actual;
    }
    crate::analysis::source_literal_type(&analysis.ir, expr, expected).unwrap_or(actual)
}

/// Whether one of the values `expr` may give is an element of a table holding several
/// types ([`reads_element`]), adding what the others may be to `others`: `name` and
/// `false` of `ok and t[k] or name`.
fn reads_element_beside(analysis: &AnalysisResult, expr: ExprId, others: &mut Vec<ValueType>) -> bool {
    let mut found = false;
    let complete = each_value(analysis, expr, |value| match value {
        Value::Of(expr) if reads_filled_element(analysis, expr, true) => found = true,
        Value::Of(expr) => match analysis.resolve_expr_type(expr) {
            Some(ValueType::Union(members)) => others.extend(members),
            ty => others.extend(ty),
        },
        Value::FalsyOf(expr) => {
            let may_be_false = |ty: &ValueType| matches!(ty, ValueType::Boolean(None | Some(false)));
            if analysis.resolve_expr_type(expr).is_some_and(|ty| match &ty {
                ValueType::Union(members) => members.iter().any(may_be_false),
                ty => may_be_false(ty),
            }) {
                others.extend([ValueType::Boolean(Some(false)), ValueType::Boolean(None)]);
            }
        }
    });
    found && complete
}

/// A value an expression may give ([`each_value`]).
enum Value {
    Of(ExprId),
    /// The falsy one of an `and`'s left side.
    FalsyOf(ExprId),
}

/// Call `visit` with each value `expr` may give, followed through `and`/`or`, branches
/// and locals. False when there are too many to follow.
fn each_value(analysis: &AnalysisResult, expr: ExprId, mut visit: impl FnMut(Value)) -> bool {
    use crate::ast::Operator;
    let mut exprs = vec![expr];
    let mut seen = 0;
    while let Some(expr) = exprs.pop() {
        seen += 1;
        if seen > 32 {
            return false;
        }
        let expr = unwrap_to_inner_expr(&analysis.ir, expr);
        match analysis.expr(expr) {
            Expr::BinaryOp { op: Operator::And, lhs, rhs } => {
                visit(Value::FalsyOf(*lhs));
                exprs.push(*rhs);
            }
            Expr::BinaryOp { op: Operator::Or, lhs, rhs } => exprs.extend([*lhs, *rhs]),
            Expr::BranchMerge(values) => exprs.extend(values.iter().copied()),
            Expr::SymbolRef(sym, ver) => match analysis.sym(*sym).versions.get(*ver).and_then(|v| v.type_source) {
                Some(source) => exprs.push(source),
                None => visit(Value::Of(expr)),
            },
            _ => visit(Value::Of(expr)),
        }
    }
    true
}

/// Whether `expr` may give an element of a table typed by what this file puts there
/// under various keys (`Ir::write_keyed_tables`). Such a table is often reused for
/// unrelated contents, its element type their union.
pub(crate) fn reads_written_element(analysis: &AnalysisResult, expr: ExprId) -> bool {
    let mut found = false;
    each_value(analysis, expr, |value| {
        found |= matches!(value, Value::Of(expr) if reads_filled_element(analysis, expr, false));
    });
    found
}

/// The types `Mixin(list[i], M)` and other `@narrows-arg` calls on an element of a list
/// give it, with the list's table.
pub(crate) fn narrowed_elements(analysis: &AnalysisResult) -> Vec<(TableIndex, ValueType)> {
    let narrowed = |(&call, &arg): (&ExprId, &usize)| {
        let Expr::FunctionCall { args, .. } = analysis.expr(call) else { return None };
        let Expr::BracketIndex { table, .. } = analysis.expr(*args.get(arg)?) else { return None };
        match analysis.resolve_expr_type(*table)?.strip_nil() {
            ValueType::Table(Some(list)) => Some((list, analysis.resolve_expr_type(call)?)),
            _ => None,
        }
    };
    analysis.ir.narrowing_calls.iter().filter_map(narrowed).collect()
}

/// Whether `expr` may give an element of the table `list`.
pub(crate) fn reads_element_of(analysis: &AnalysisResult, expr: ExprId, list: TableIndex) -> bool {
    let mut found = false;
    let is_list = |ty: &ValueType| matches!(ty, ValueType::Table(Some(idx)) if *idx == list);
    each_value(analysis, expr, |value| {
        found |= matches!(value, Value::Of(expr) if reads_element(analysis, expr, &is_list));
    });
    found
}

/// Whether `actual`, a further return value of a call whose returns depend on each other
/// (`self.ok, self.data = pcall(f)`), may be an `expected`: which it is, only a check of
/// the values beside it tells.
pub(crate) fn correlated_return_may_fit(analysis: &AnalysisResult, expr: ExprId, actual: &ValueType, expected: &ValueType) -> bool {
    let ValueType::Union(members) = actual else { return false };
    let Expr::FunctionCall { func, ret_index: 1.., .. } = analysis.expr(expr) else { return false };
    let Some(ValueType::Function(Some(callee))) = analysis.resolve_expr_type(*func) else { return false };
    analysis.func(callee).overloads.iter().any(|o| o.is_return_only)
        && members.iter().any(|m| m.is_assignable_to(expected) || analysis.is_table_subtype(m, expected))
}

/// Whether `expr` is an element of a table this file fills ([`reads_written_element`])
/// or, with `positional`, builds of positional elements (`{ nodes, count }`).
fn reads_filled_element(analysis: &AnalysisResult, expr: ExprId, positional: bool) -> bool {
    let is_written = |ty: &ValueType| match ty {
        ValueType::Table(Some(idx)) => analysis.ir.write_keyed_tables.contains(idx)
            || (positional && !idx.is_external() && analysis.table(*idx).array_fields.len() > 1),
        ValueType::TableShape(shape) => shape.filled,
        _ => false,
    };
    reads_element(analysis, expr, &is_written)
        || (matches!(analysis.expr(expr), Expr::FunctionCall { .. }) && calls_element_getter(analysis, expr, 0))
}

/// Whether `expr` is an element of a table `is_table` accepts: `t[k]`, a loop over the
/// table (`for k, v in pairs(t)`) or a call returning an element of its argument
/// (`unpack(t)`).
fn reads_element(analysis: &AnalysisResult, expr: ExprId, is_table: &dyn Fn(&ValueType) -> bool) -> bool {
    let holds = |table: ExprId| analysis.resolve_expr_type(table).is_some_and(|ty| match &ty {
        ValueType::Union(members) => members.iter().any(is_table),
        ty => is_table(ty),
    });
    match analysis.expr(expr) {
        Expr::BracketIndex { table, .. } => holds(*table),
        Expr::ForInVar { iterator_call, state_expr, .. } => {
            state_expr.is_some_and(holds)
                || matches!(analysis.expr(*iterator_call), Expr::FunctionCall { args, .. } if args.iter().any(|&arg| holds(arg)))
        }
        Expr::FunctionCall { args, .. } => returns_generic(analysis, expr) && args.iter().any(|&arg| holds(arg)),
        _ => false,
    }
}

/// Whether the local `sym` is given an element [`reads_written_element`] reads.
pub(crate) fn holds_written_element(analysis: &crate::analysis::AnalysisResult, sym: crate::types::SymbolIndex) -> bool {
    !sym.is_external() && analysis.sym(sym).versions.iter()
        .any(|ver| ver.type_source.is_some_and(|source| reads_written_element(analysis, source)))
}

/// Returns true when two types can never share a runtime value, so an `==`
/// comparison between them is always false (and `~=` always true). Conservative:
/// returns false whenever a shared value is possible, or when either side is
/// permissive (`any`/type-var). We do not model numeric ranges, so a generic
/// `number` is treated as possibly-equal to any number literal.
pub fn types_disjoint(a: &ValueType, b: &ValueType) -> bool {
    use crate::analysis::resolve::parse_num_literal_str;
    // Permissive types could be anything — never disjoint.
    if is_type_permissive(a) || is_type_permissive(b) {
        return false;
    }
    match (a, b) {
        // Unwrap opaque aliases: at runtime the value is the inner base type, so
        // an opaque `number` and a plain `number` can compare equal.
        (ValueType::OpaqueAlias(_, inner), other) | (other, ValueType::OpaqueAlias(_, inner))
        | (ValueType::Secret(inner), other) | (other, ValueType::Secret(inner)) => {
            types_disjoint(inner, other)
        }
        // A value the game reads without regard to case may be spelled any way
        // (`"topleft"` passed to a `FramePoint` parameter), so it can equal a
        // literal that matches one of its members ignoring case.
        (ValueType::CaseInsensitive(inner), other) | (other, ValueType::CaseInsensitive(inner)) => {
            types_disjoint(inner, &other.fold_case_to(inner))
        }
        // A union is disjoint from `x` only if every member is disjoint from `x`.
        (ValueType::Union(members), other) | (other, ValueType::Union(members)) => {
            members.iter().all(|m| types_disjoint(m, other))
        }
        // Same base scalar kinds with literal payloads: disjoint iff the literals differ.
        (ValueType::String(Some(x)), ValueType::String(Some(y))) => x != y,
        (ValueType::Boolean(Some(x)), ValueType::Boolean(Some(y))) => x != y,
        (ValueType::NumberLiteral(x), ValueType::NumberLiteral(y)) => {
            match (parse_num_literal_str(x), parse_num_literal_str(y)) {
                (Some(xv), Some(yv)) => xv != yv,
                _ => x != y,
            }
        }
        // Generic vs literal of the same kind: NOT disjoint (the generic could be
        // that literal). We don't track numeric ranges, so number ~ number literal.
        (ValueType::String(_), ValueType::String(_))
        | (ValueType::Boolean(_), ValueType::Boolean(_))
        | (ValueType::Number, ValueType::Number)
        | (ValueType::Number, ValueType::NumberLiteral(_))
        | (ValueType::NumberLiteral(_), ValueType::Number) => false,
        // Tables and functions: no structural comparison — assume possibly equal.
        (ValueType::Table(_), ValueType::Table(_))
        | (ValueType::Function(_), ValueType::Function(_)) => false,
        // Identical otherwise (e.g. Nil/Nil, Userdata/Userdata, Thread/Thread).
        _ if a == b => false,
        // Helper to classify the base "kind" of a type. Two values with different
        // base kinds can never be `==`-equal in Lua.
        _ => base_kind(a) != base_kind(b),
    }
}

/// Coarse base-kind tag used by `types_disjoint` to reject cross-kind equality.
fn base_kind(t: &ValueType) -> u8 {
    match t {
        ValueType::Nil => 0,
        ValueType::Boolean(_) => 1,
        ValueType::Number | ValueType::NumberLiteral(_) => 2,
        ValueType::String(_) | ValueType::KeyOf(_) => 3,
        ValueType::Table(_) | ValueType::TableShape(_) => 4,
        ValueType::Function(_) | ValueType::FunctionSig(_) => 5,
        ValueType::Userdata => 6,
        ValueType::Thread => 7,
        // Should not reach here for these (handled above), but give stable tags.
        ValueType::Intersection(_) => 8,
        ValueType::OpaqueAlias(_, _) => 9,
        ValueType::Union(_) => 10,
        ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => base_kind(inner),
        ValueType::Any | ValueType::TypeVariable(_) => 255,
    }
}

// ── Shared truthiness-uncertainty helpers ─────────────────────────────────────
// These detect expressions whose static type may diverge from runtime reality,
// causing `is_guaranteed_truthy/falsy` to give wrong answers. Used by both
// `redundant-condition` and `redundant-or`/`redundant-and` to suppress false
// positives from a single source of truth.

/// Unwrap StripNil / StripFalsy / StripTruthy / Grouped wrappers to reach the
/// underlying expression. Narrowing scopes wrap expressions in these, but
/// suppression checks need to see the original expression.
pub fn unwrap_to_inner_expr(ir: &crate::analysis::Ir, mut id: ExprId) -> ExprId {
    loop {
        match ir.expr(id) {
            Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::StripTruthy(inner) | Expr::Grouped(inner) => {
                id = *inner;
            }
            Expr::AssignNarrow { inner, .. } => {
                id = *inner;
            }
            _ => return id,
        }
    }
}

/// Returns true when the truthiness/falsiness of an expression cannot be
/// reliably determined from static types alone. Covers cases where the LS's
/// resolved type diverges from runtime reality:
///
/// - **lateinit fields** (`T!`): typed non-nil for the LS but can be nil at
///   runtime until first initialized.
/// - **fields without direct `@field` annotation**: bare tables and inherited
///   fields may be nil at runtime even though the LS resolves them as non-nil.
/// - **dynamic bracket indices**: dictionary/array lookups return nil for
///   missing keys / out-of-bounds indices at runtime.
/// - **list element reads through a call** (`tremove(list)`): nil for an
///   empty list, like an out-of-bounds index.
/// - **values of a typed `...`** (`local a, b = ...`, `select(2, ...)`): nil where the
///   caller passes fewer.
/// - **unannotated parameters**: backward inference may resolve to a non-nil
///   type, or the overridden method declare one, but the parameter is intended to be
///   optional.
/// - **uninitialized upvalues**: a `local x` declared without a value, read in
///   another function, is typed by the values the file assigns it but is nil
///   until one of them runs.
/// - **locals assigned from uncertain sources**: a local whose defining
///   expression is itself uncertain (e.g. `local x = self.lateinit_field`)
///   inherits that uncertainty (single-level only).
/// - **flavor-restricted globals**: external globals only available in some
///   flavors may not exist at runtime when the project targets multiple flavors.
pub fn is_expr_truthiness_uncertain(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    TruthinessUncertainty::default().of(analysis, expr_id)
}

/// [`is_expr_truthiness_uncertain`], keeping each `and`/`or` chain node's
/// answer. A chain's answer takes in every operand's, so a pass asking about
/// each level of a long chain (`redundant-logical`, which checks every `and`'s
/// left side) walks the chain once with one of these, not once per level.
#[derive(Default)]
pub struct TruthinessUncertainty {
    chains: crate::collections::HashMap<ExprId, bool>,
    /// [`Self::may_miss_element`]'s answers for chains.
    missing: crate::collections::HashMap<ExprId, bool>,
}

impl TruthinessUncertainty {
    pub fn of(&mut self, analysis: &AnalysisResult, expr_id: ExprId) -> bool {
        is_lateinit_field_access(analysis, expr_id)
        || is_lateinit_local_ref(analysis, expr_id)
        || is_field_without_direct_annotation(analysis, expr_id)
        || is_dynamic_bracket_index(analysis, expr_id)
        || is_element_read_call(analysis, expr_id)
        || calls_element_getter(analysis, expr_id, 0)
        || is_unannotated_param_ref(analysis, expr_id)
        || is_uninitialized_upvalue_ref(analysis, expr_id)
        || is_symbol_from_uncertain_source(analysis, expr_id)
        || self.may_miss_element(analysis, expr_id, 0)
        || is_flavor_restricted_global(analysis, expr_id)
        || is_overridable_method_call(analysis, expr_id)
        || self.logical_chain_with_uncertain_term(analysis, expr_id)
    }

    /// A table's element, nil for a missing key, a value of a typed `...`, or what `and`/`or` give of one, through
    /// the locals holding them (`local name = t[k] and t[k].name`): falsy where an
    /// `and`'s either side is, or both an `or`'s.
    fn may_miss_element(&mut self, analysis: &AnalysisResult, expr_id: ExprId, locals: usize) -> bool {
        use crate::ast::Operator;
        let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
        let (op, lhs, rhs) = match analysis.expr(id) {
            Expr::BinaryOp { op: op @ (Operator::And | Operator::Or), lhs, rhs } => (*op, *lhs, *rhs),
            Expr::SymbolRef(sym, ver) if locals < 4 && !sym.is_external() => {
                let source = analysis.sym(*sym).versions.get(*ver).and_then(|v| v.type_source);
                return source.is_some_and(|source| ensure_sufficient_stack(|| self.may_miss_element(analysis, source, locals + 1)));
            }
            _ => return is_dynamic_bracket_index(analysis, id) || calls_element_getter(analysis, id, 0)
                || analysis.ir.declared_vararg_reads.contains(&id),
        };
        if let Some(&missing) = self.missing.get(&id) {
            return missing;
        }
        let left = ensure_sufficient_stack(|| self.may_miss_element(analysis, lhs, locals));
        let missing = if op == Operator::And {
            left || ensure_sufficient_stack(|| self.may_miss_element(analysis, rhs, locals))
        } else {
            left && (!analysis.resolve_expr_type(rhs).is_some_and(|ty| ty.is_guaranteed_truthy())
                || ensure_sufficient_stack(|| self.may_miss_element(analysis, rhs, locals)))
        };
        self.missing.insert(id, missing);
        missing
    }

    /// `and`/`or` propagation. `a and b and c` parses as `((a and b) and c)`.
    /// The result type of a truthy `and` chain equals the type of the last term,
    /// but the chain can short-circuit to nil/false at runtime if ANY term is
    /// uncertain. Walk the left-associative spine and check each term. `a or b`
    /// takes `a`'s type when `a` is typed truthy, but is `b` when `a` is nil at
    /// runtime: uncertain when `a` is, unless `b` is always truthy, or when `b` is.
    fn logical_chain_with_uncertain_term(&mut self, analysis: &AnalysisResult, expr_id: ExprId) -> bool {
        let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
        if let Some(&uncertain) = self.chains.get(&id) {
            return uncertain;
        }
        let uncertain = match analysis.expr(id) {
            Expr::BinaryOp { op: crate::ast::Operator::And, lhs, rhs, .. } => {
                ensure_sufficient_stack(|| self.of(analysis, *rhs))
                || ensure_sufficient_stack(|| self.of(analysis, *lhs))
            }
            Expr::BinaryOp { op: crate::ast::Operator::Or, lhs, rhs, .. } => {
                ensure_sufficient_stack(|| self.of(analysis, *rhs))
                || (ensure_sufficient_stack(|| self.of(analysis, *lhs))
                    && !analysis.resolve_expr_type(*rhs).is_some_and(|t| t.is_guaranteed_truthy()))
            }
            _ => return false,
        };
        self.chains.insert(id, uncertain);
        uncertain
    }
}

/// Field-access call whose receiver class has a subclass that defines its own
/// version of the same field. The call's resolved return type comes from the
/// base implementation, but at runtime the actual subclass method may produce
/// a different value, so the static truthiness can't be trusted.
///
/// Catches the polymorphic-default pattern:
///   function Base:M() return false end   -- base default
///   function Sub:M() return true end     -- subclass override
///   ---@param t Base
///   local function f(t) if t:M() and ... end end
/// Without this check, `t:M()` resolves to literal `false` and triggers
/// `redundant-and`, but a `Sub` at runtime would make the LHS truthy. Applies
/// uniformly to colon (`obj:M()`) and dot (`obj.M(obj)`) call syntax: both
/// reach the same field via `FieldAccess`, and either can dispatch into a
/// subclass implementation. Walks transitive subclasses via the precomputed
/// `direct_subclasses()` index — typically a handful of classes — instead of
/// scanning every class in the workspace.
fn is_overridable_method_call(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let inner = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::FunctionCall { func, .. } = analysis.expr(inner) else { return false };
    let func = *func;
    let func_inner = unwrap_to_inner_expr(&analysis.ir, func);
    let Expr::FieldAccess { table, field, .. } = analysis.expr(func_inner) else { return false };
    let receiver_expr = *table;
    let method_name = field.clone();

    let Some(receiver_ty) = analysis.resolve_expr_type(receiver_expr) else { return false };
    let mut receiver_classes: Vec<TableIndex> = Vec::new();
    collect_class_indices(&receiver_ty, &mut receiver_classes);
    if receiver_classes.is_empty() { return false; }
    receiver_classes.sort();
    receiver_classes.dedup();

    receiver_classes.iter().any(|&idx| subclass_overrides_method(analysis, idx, &method_name))
}

/// Collect every `Table(Some(idx))` reachable through union/intersection
/// members and opaque-alias unwrapping. Owns the opaque-alias unwrap so
/// callers don't need to pre-strip.
pub fn collect_class_indices(t: &ValueType, out: &mut Vec<TableIndex>) {
    match t {
        ValueType::Table(Some(idx)) => out.push(*idx),
        ValueType::Union(members) | ValueType::Intersection(members) => {
            for m in members { collect_class_indices(m, out); }
        }
        ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => collect_class_indices(inner, out),
        _ => {}
    }
}

/// The tables a field write at `offset` through the variable `root` may land on, where
/// its type is a union of several (`---@type A|B`): the write's `table_idx` is only the
/// first. Empty for any other receiver, one with a single table (`Foo | string`, `T |
/// nil`) included.
pub fn union_receiver_tables(analysis: &AnalysisResult, root: Option<crate::types::SymbolIndex>, offset: u32) -> Vec<TableIndex> {
    let mut tables = Vec::new();
    if let Some(ty) = root.and_then(|sym| analysis.symbol_resolved_type_at(sym, offset))
        && matches!(ty, ValueType::Union(_))
    {
        collect_class_indices(ty, &mut tables);
    }
    if tables.len() < 2 { tables.clear(); }
    tables
}

/// True when some transitive subclass of `base_idx` defines its own `method_name`.
/// Walks the precomputed `direct_subclasses()` index, so the cost is
/// proportional to the size of the subclass tree, not the workspace.
fn subclass_overrides_method(analysis: &AnalysisResult, base_idx: TableIndex, method_name: &str) -> bool {
    let subclasses = analysis.direct_subclasses();
    let mut visited: crate::collections::HashSet<TableIndex> = crate::collections::HashSet::default();
    let mut stack: Vec<TableIndex> = subclasses.get(&base_idx).cloned().unwrap_or_default();
    while let Some(idx) = stack.pop() {
        if !visited.insert(idx) { continue; }
        if class_has_own_method(analysis, idx, method_name) { return true; }
        if let Some(children) = subclasses.get(&idx) {
            stack.extend_from_slice(children);
        }
    }
    false
}

fn class_has_own_method(analysis: &AnalysisResult, table_idx: TableIndex, method_name: &str) -> bool {
    let table = analysis.table(table_idx);
    let Some(field) = table.fields.get(method_name) else { return false };
    if let Some(ann) = &field.annotation
        && annotation_admits_function(ann)
    {
        return true;
    }
    matches!(analysis.ir.expr(field.expr), Expr::FunctionDef(_))
}

/// True when the annotation type could be a function: handles plain
/// `Function`/`FunctionSig`, opaque-alias-wrapped versions of either, and
/// unions/intersections that include a function member (e.g.
/// `---@field M fun(): boolean | nil` — a callable field that may be absent).
fn annotation_admits_function(ty: &ValueType) -> bool {
    match ty {
        ValueType::Function(_) | ValueType::FunctionSig(_) => true,
        ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => annotation_admits_function(inner),
        ValueType::Union(members) | ValueType::Intersection(members) => {
            members.iter().any(annotation_admits_function)
        }
        _ => false,
    }
}

/// Local declared with `---@type T!` (lateinit): typed non-nil but starts as
/// nil at runtime, so `if not x then x = init() end` initialization patterns
/// must not be flagged as redundant.
fn is_lateinit_local_ref(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::SymbolRef(sym_idx, _) = analysis.expr(id) else { return false };
    analysis.ir.lateinit_symbols.contains(sym_idx)
}

/// A read, in another function, of a `local x` declared without a value (see
/// `analysis/upvalues.rs`): typed by the values the file assigns it, but nil
/// until one of them runs.
fn is_uninitialized_upvalue_ref(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::SymbolRef(sym_idx, ver) = analysis.expr(id) else { return false };
    analysis.ir.upvalue_entries.get(&(*sym_idx, *ver)).is_some_and(|e| e.uninitialized)
}

/// External global with flavor restrictions: may not exist in all targeted
/// flavors, so nil-checking it is valid even though its static type is truthy.
/// Only suppresses when the global's flavor mask doesn't cover all of the
/// project's targeted flavors (e.g. a retail-only global in a retail-only
/// project is guaranteed to exist, so the check is genuinely redundant).
fn is_flavor_restricted_global(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::SymbolRef(sym_idx, _) = analysis.expr(id) else { return false };
    if !sym_idx.is_external() { return false; }
    let sym_flavors = analysis.sym(*sym_idx).flavors;
    if sym_flavors == 0 { return false; }
    let project = analysis.project_flavors;
    // If the project doesn't declare flavors, we can't prove the global exists.
    if project == 0 { return true; }
    // Suppress only when the global doesn't cover all project-targeted flavors.
    (sym_flavors & project) != project
}

/// Lateinit (`T!`) field access: typed non-nil but can be nil at runtime.
fn is_lateinit_field_access(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::FieldAccess { table, field, .. } = analysis.expr(id) else { return false };
    let Some(table_type) = analysis.resolve_expr_type(*table) else { return false };
    let table_type = table_type.into_strip_opaque();
    analysis.ir.any_table_field_matches(&table_type, field, |fi| fi.lateinit)
}

/// Field access where the field lacks a direct `@field` annotation on the
/// table itself: bare tables (no `@class`) and `@class` tables where the field
/// is only inherited or code-discovered.
fn is_field_without_direct_annotation(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::FieldAccess { table, field, .. } = analysis.expr(id) else { return false };
    let Some(table_type) = analysis.resolve_expr_type(*table) else { return false };
    let table_type = table_type.into_strip_opaque();
    any_table_lacks_own_field_annotation(analysis, &table_type, field)
}

/// Dynamic bracket index into a dictionary/array: the element type is non-nil
/// for the LS, but a missing key / out-of-bounds index returns nil at runtime.
fn is_dynamic_bracket_index(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::BracketIndex { table, literal_key, .. } = analysis.expr(id) else { return false };
    let literal_key = literal_key.clone();
    let Some(table_type) = analysis.resolve_expr_type(*table) else { return false };
    let table_type = table_type.into_strip_opaque();
    // If the literal key matches a declared field, the access is to a known field
    // rather than a dynamic dictionary lookup — don't suppress.
    if let Some(ref lk) = literal_key
        && analysis.ir.any_table_field_matches(&table_type, lk, |_| true) {
            return false;
    }
    any_table_has_value_type(analysis, &table_type)
}

/// Whether `expr_id` calls a function whose unannotated return is a table's element
/// (`function M.Get(k) return cache[k] end`): nil for a missing key, as the element
/// read is.
fn calls_element_getter(analysis: &AnalysisResult, expr_id: ExprId, depth: usize) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::FunctionCall { func, ret_index, .. } = analysis.expr(id) else { return false };
    let Some(ValueType::Function(Some(func_idx))) = analysis.resolve_expr_type(*func).map(ValueType::into_strip_opaque) else {
        return false;
    };
    returns_element(analysis, func_idx, *ret_index, depth)
}

/// Whether the return `slot` of `func` gives a table's element (`Function::element_returns`).
pub(crate) fn returns_element(analysis: &AnalysisResult, func: crate::types::FunctionIndex, slot: usize, depth: usize) -> bool {
    let f = analysis.func(func);
    if func.is_external() {
        return f.element_returns.contains(&slot);
    }
    depth < 4 && f.return_annotations.is_empty() && f.rets.iter().any(|&ret| {
        let sym = analysis.sym(ret);
        matches!(sym.id, crate::types::SymbolIdentifier::FunctionRet(_, index) if index == slot)
            && sym.versions.iter().filter_map(|ver| ver.type_source).any(|source| {
                let mut source = unwrap_to_inner_expr(&analysis.ir, source);
                if let Expr::SymbolRef(sym, ver) = analysis.expr(source)
                    && !sym.is_external()
                    && let Some(value) = analysis.sym(*sym).versions.get(*ver).and_then(|v| v.type_source)
                {
                    source = value;
                }
                is_dynamic_bracket_index(analysis, source) || calls_element_getter(analysis, source, depth + 1)
            })
    })
}

/// Call returning an element of a list it's passed (`tremove(list)`: a `V`
/// return of a `@generic V` with a `V[]` parameter): like a dynamic index, an
/// empty list or missing position yields nil at runtime.
fn is_element_read_call(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    use crate::annotations::AnnotationType;
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::FunctionCall { func, ret_index, .. } = analysis.expr(id) else { return false };
    let Some(ValueType::Function(Some(func_idx))) = analysis.resolve_expr_type(*func).map(ValueType::into_strip_opaque) else {
        return false;
    };
    let f = analysis.func(func_idx);
    let Some(AnnotationType::Simple(element)) = f.return_annotations_raw.get(*ret_index) else { return false };
    f.generics.iter().any(|(name, _)| name == element)
        && f.param_annotations.iter().any(|p| matches!(p,
            AnnotationType::Array(inner) if matches!(inner.as_ref(), AnnotationType::Simple(n) if n == element)))
}

/// Whether `expr_id` is a call whose return type is one of the callee's generics, or
/// one that may be nil (`next(t)`: `K?`).
pub(crate) fn returns_generic(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    use crate::annotations::AnnotationType;
    let Expr::FunctionCall { func, ret_index, .. } = analysis.expr(unwrap_to_inner_expr(&analysis.ir, expr_id)) else { return false };
    let Some(ValueType::Function(Some(func_idx))) = analysis.resolve_expr_type(*func).map(ValueType::into_strip_opaque) else {
        return false;
    };
    let f = analysis.func(func_idx);
    let generic = |ann: &AnnotationType| matches!(ann, AnnotationType::Simple(name) if f.generics.iter().any(|(g, _)| g == name));
    let slot = f.effective_return_index(*ret_index);
    match f.return_annotations_raw.get(slot) {
        Some(AnnotationType::Union(members)) => members.iter().any(generic),
        Some(AnnotationType::VarArgs(inner) | AnnotationType::NonNil(inner)) => generic(inner),
        Some(ann) => generic(ann),
        None => false,
    }
}

/// Unannotated function parameter: backward inference may resolve to a non-nil
/// type, or the overridden method declare one, but the parameter may be intended as
/// optional.
fn is_unannotated_param_ref(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::SymbolRef(sym_idx, _) = analysis.expr(id) else { return false };
    let sym_idx = *sym_idx;
    if sym_idx.is_external() { return false; }
    for (func_idx, func) in analysis.local_functions() {
        if let Some(pos) = func.args.iter().position(|&s| s == sym_idx) {
            return analysis.ir.param_is_inherited(func_idx, pos)
                || func.param_annotations.get(pos)
                    .is_none_or(|ann| matches!(ann, crate::annotations::AnnotationType::Simple(s) if s.is_empty()));
        }
    }
    false
}

/// Local variable whose defining expression is itself truthiness-uncertain
/// (one level of indirection). Handles `local x = self._query; if x then`
/// where `_query` is a lateinit field.
///
/// Intentionally single-level: `local x = self.f; local y = x; if y then`
/// does NOT propagate (two-level indirection is rare in practice and
/// recursive tracing risks unbounded walks).
fn is_symbol_from_uncertain_source(analysis: &AnalysisResult, expr_id: ExprId) -> bool {
    let id = unwrap_to_inner_expr(&analysis.ir, expr_id);
    let Expr::SymbolRef(sym_idx, ver_idx) = analysis.expr(id) else { return false };
    if sym_idx.is_external() { return false; }
    let sym = analysis.ir.sym(*sym_idx);
    let Some(ver) = sym.versions.get(*ver_idx) else { return false };
    let Some(mut src) = ver.type_source else { return false };
    // A version restoring the symbol after a narrowing (`x and y`) reads the
    // same value: follow it back to the definition.
    for _ in 0..16 {
        let Expr::SymbolRef(alias_sym, alias_ver) = analysis.expr(src) else { break };
        if alias_sym != sym_idx { break; }
        if is_uninitialized_upvalue_ref(analysis, src) { return true; }
        let Some(next) = sym.versions.get(*alias_ver).and_then(|v| v.type_source) else { break };
        src = next;
    }
    is_lateinit_field_access(analysis, src)
    || is_lateinit_local_ref(analysis, src)
    || is_uninitialized_upvalue_ref(analysis, src)
    || is_field_without_direct_annotation(analysis, src)
    || is_dynamic_bracket_index(analysis, src)
    || calls_element_getter(analysis, src, 0)
    || is_unannotated_param_ref(analysis, src)
}

/// Checks whether any table in a (possibly union/intersection) type either has
/// no `@class` declaration, or is a `@class` table without a direct (non-inherited)
/// `@field` annotation for the given field name.
fn any_table_lacks_own_field_annotation(analysis: &AnalysisResult, ty: &ValueType, field: &str) -> bool {
    match ty {
        ValueType::Table(Some(idx)) => {
            let table = analysis.table(*idx);
            if table.class_name.is_none() { return true; }
            let Some(fi) = table.fields.get(field) else { return true; };
            if fi.annotation.is_none() { return true; }
            // Bare self-field assignments may not have run yet at runtime.
            if fi.from_scan { return true; }
            // Check if the annotation was inherited from a parent class by
            // comparing def_range identity. Prescan clones parent fields into
            // children (vacant-only), so an inherited field has the same
            // def_range as the parent's. A child that redeclares `@field` will
            // have its own distinct def_range.
            let child_range = fi.def_range;
            table.parent_classes.iter().any(|&parent_idx| {
                analysis.table(parent_idx).fields.get(field)
                    .is_some_and(|pfi| pfi.annotation.is_some() && pfi.def_range == child_range)
            })
        }
        // A record another file's table was lifted to, as that table (no `@class`).
        ValueType::TableShape(shape) => shape.field(field).is_some(),
        ValueType::Union(types) | ValueType::Intersection(types) => {
            types.iter().any(|t| any_table_lacks_own_field_annotation(analysis, t, field))
        }
        _ => false,
    }
}

/// Checks whether any table in a (possibly union/intersection) type is a
/// dictionary/array (has an element `value_type`).
fn any_table_has_value_type(analysis: &AnalysisResult, ty: &ValueType) -> bool {
    match ty {
        ValueType::Table(Some(idx)) => analysis.table(*idx).value_type.is_some(),
        ValueType::TableShape(shape) => shape.value_type.is_some(),
        ValueType::Union(types) | ValueType::Intersection(types) => {
            types.iter().any(|t| any_table_has_value_type(analysis, t))
        }
        _ => false,
    }
}

/// Whether `code` is a built-in diagnostic's code: what a `.wowluarc.json`
/// `diagnostics` list can name, besides plugins' codes (unlike `known_codes`,
/// which a `@diagnostic` comment can name, the config doesn't take other
/// language servers' codes).
pub fn is_catalog_code(code: &str) -> bool {
    CATALOG.iter().any(|def| def.code == code)
}

pub fn known_codes() -> Vec<&'static str> {
    let mut codes: Vec<&'static str> = CATALOG.iter().map(|d| d.code).collect();
    codes.push(SYNTAX_CODE);
    for &(alias, _) in CODE_ALIASES { codes.push(alias); }
    codes.extend_from_slice(LUALS_ONLY_CODES);
    codes
}
