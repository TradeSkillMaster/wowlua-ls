//! Go-to-definition and hover on a `keyof X` string argument: the literal names a
//! field/method of `X`, so it navigates to (and hovers) that member. The target
//! for each keyof argument is recorded on the `CallResolution` during call
//! resolution (`resolve_call::record_call_resolution`). Completion and the existence
//! check reuse the flattened key union — see `resolve_call` and
//! `diagnostics/generic_constraint_mismatch`.

use super::*;
use super::hover::join_docs;

impl AnalysisResult {
    /// If the String `token` is an argument whose parameter type is (or contains)
    /// `keyof X`, return what gives `X` the key it names, and the name.
    fn keyof_string_target(&self, token: &SyntaxToken) -> Option<(&KeyofSource, String)> {
        let (arg_index, _param_index, call_res) = self.call_resolution_for_arg(token)?;
        let targets = call_res.keyof_arg_targets.get(&arg_index)?;
        let name = keyof_string_value(token.text())?;
        if name.is_empty() {
            return None;
        }
        let target = targets.iter()
            .find(|source| match source {
                KeyofSource::Table(idx) => self.get_field(*idx, &name).is_some(),
                KeyofSource::Shape(shape) => shape.field(&name).is_some(),
            })
            .or(targets.first())?;
        Some((target, name))
    }

    /// Go-to-definition on a `keyof X` string: jump to the named member of `X`.
    pub(super) fn keyof_string_definition_at(&self, tree: &SyntaxTree, offset: u32) -> Option<DefinitionResult> {
        let token = SyntaxNode::new_root(tree)
            .token_at_offset(TextSize::from(offset))
            .left_biased()?;
        if token.kind() != SyntaxKind::String {
            return None;
        }
        let (target, name) = self.keyof_string_target(&token)?;
        let target = match target {
            KeyofSource::Table(idx) => *idx,
            KeyofSource::Shape(shape) => return shape.field_def(&name).cloned().map(DefinitionResult::External),
        };
        // A local definition (with a source range) takes priority over an external stub.
        if let Some(fi) = self.get_field(target, &name)
            && let Some((start, end)) = fi.def_range
        {
            return Some(DefinitionResult::Local(TextRange::new(
                TextSize::from(start),
                TextSize::from(end),
            )));
        }
        let loc = self.find_external_field_location(target, &name)?;
        Some(DefinitionResult::External(loc.clone()))
    }

    /// Hover on a `keyof X` string: show the named member's type.
    pub(super) fn keyof_string_hover_at(&self, tree: &SyntaxTree, offset: u32) -> Option<HoverResult> {
        let token = SyntaxNode::new_root(tree)
            .token_at_offset(TextSize::from(offset))
            .left_biased()?;
        if token.kind() != SyntaxKind::String {
            return None;
        }
        let (target, name) = self.keyof_string_target(&token)?;
        match target {
            KeyofSource::Table(idx) => self.member_hover(*idx, &name),
            KeyofSource::Shape(shape) => {
                let ty = shape.field(&name)?;
                Some(HoverResult {
                    type_str: format!("(field) {name}: {}", self.format_type(ty)),
                    doc: self.doc_for_type(ty),
                })
            }
        }
    }

    /// The hover of `target`'s member `name`, named outside of an access to it (a
    /// `keyof` string, a `@see`).
    pub(super) fn member_hover(&self, target: TableIndex, name: &str) -> Option<HoverResult> {
        let fi = self.get_field(target, name)?;
        // The harvested type of a workspace field nothing in this file reads.
        let ty = self.resolve_expr_type(fi.expr).filter(|ty| !matches!(ty, ValueType::Any))
            .or_else(|| fi.annotation.clone().filter(|ty| matches!(ty, ValueType::Function(Some(_)))))
            .or_else(|| self.ir.listed_field_type(target, name));
        // A function member — the common case, an event/handler method — hovers like
        // the main field-access hover path: a function-aware kind label with a real
        // signature, rather than `(field) name: fun(self: X, ...)`.
        if let Some(ValueType::Function(Some(func_idx))) = ty {
            let has_self = self.func(func_idx).args.first().is_some_and(|&s| {
                matches!(&self.sym(s).id, SymbolIdentifier::Name(n) if n == "self")
            });
            let (kind_label, sep) = if has_self { ("method", ":") } else { ("function", ".") };
            let qualified_name = match self.table(target).class_name.as_ref() {
                Some(cn) => format!("{cn}{sep}{name}"),
                None => name.to_string(),
            };
            let type_str = format!("({kind_label}) {}",
                self.format_function_decl(func_idx, &qualified_name, has_self, None));
            let doc = join_docs(self.field_doc(target, name), self.format_function_doc(func_idx));
            return Some(HoverResult { type_str, doc });
        }
        self.field_info_hover((target, name), fi.expr, ty, None, None)
    }
}

/// Value of a simple quoted string literal, stripping the quotes. Returns `None`
/// for long-bracket strings (`[[...]]`), whose content isn't a member name.
fn keyof_string_value(raw: &str) -> Option<String> {
    let first = raw.as_bytes().first().copied()?;
    if first != b'"' && first != b'\'' {
        return None;
    }
    Some(raw.trim_matches(|c| c == '"' || c == '\'').to_string())
}
