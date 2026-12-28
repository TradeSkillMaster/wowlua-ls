use crate::collections::{HashMap, HashSet};
use crate::analysis::AnalysisResult;
use crate::ast::{extract_bracket_string_key, AstNode, Identifier};
use crate::types::*;
use super::{DiagnosticPass, RelatedInfo, WowDiagnostic};
use crate::syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use crate::syntax::stack::ensure_sufficient_stack;
use crate::syntax::tree::SyntaxTree;

pub struct DuplicateSetField;

/// Whether code that runs between two writes of a field can see the value the
/// first one stored: every statement after the first write's, through the
/// second write's own (its right-hand side, and the other targets of a multiple
/// assignment, are evaluated before it stores). True when the two statements
/// aren't siblings in one block, which leaves nothing to prove the value dead.
fn first_value_observed(tree: &SyntaxTree, first: &FieldAssignment, second: &FieldAssignment) -> bool {
    let root = SyntaxNode::new_root(tree);
    let (Some(first_stmt), Some(second_stmt)) = (statement_at(root, first.ident_start), statement_at(root, second.ident_start)) else {
        return true;
    };
    let Some(block) = first_stmt.parent() else { return true };
    if second_stmt.parent().map(|p| p.id) != Some(block.id) {
        return true;
    }
    let target = (second.ident_start, second.ident_end);
    let path = target_path(root, target).unwrap_or_else(|| vec![second.root_name.clone(), second.field_name.clone()]);
    let mut between = false;
    for stmt in block.children() {
        if between && observes(stmt, &path, target) {
            return true;
        }
        if stmt.id == second_stmt.id {
            break;
        }
        if stmt.id == first_stmt.id {
            between = true;
        }
    }
    false
}

/// The statement holding the token at `offset`: its innermost ancestor that sits
/// directly in a block.
fn statement_at(root: SyntaxNode<'_>, offset: u32) -> Option<SyntaxNode<'_>> {
    let token = root.token_at_offset(TextSize::from(offset)).right_biased()?;
    token.parent()?.ancestors().find(|n| n.parent().is_some_and(|p| p.kind() == SyntaxKind::Block))
}

/// The name chain a write's target spells (`a.b.x` for `function a.b:x()`).
fn target_path(root: SyntaxNode<'_>, (start, end): (u32, u32)) -> Option<Vec<String>> {
    let token = root.token_at_offset(TextSize::from(start)).right_biased()?;
    let node = token.parent()?.ancestors().find(|n| range_of(*n) == (start, end))?;
    let names = Identifier::cast(node)?.names();
    (names.len() >= 2).then_some(names)
}

fn range_of(node: SyntaxNode<'_>) -> (u32, u32) {
    let r = node.text_range();
    (u32::from(r.start()), u32::from(r.end()))
}

fn name_token_text(node: SyntaxNode<'_>) -> Option<&str> {
    node.children_with_tokens().filter_map(|c| match c {
        NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => Some(t.text()),
        _ => None,
    }).last()
}

/// Whether evaluating `node` can read the field `path` names. A function body
/// runs where it's defined only when it's called there or handed to a call
/// (`pcall(function() ... end)`); everything else under `node` runs, apart from
/// `target`, the write being checked.
fn observes(node: SyntaxNode<'_>, path: &[String], target: (u32, u32)) -> bool {
    match node.kind() {
        // A named function statement evaluates the chain its name indexes into
        // (`function a.x.f()` reads `a.x`).
        SyntaxKind::FunctionDefinition => {
            let name_reads = node.children()
                .find(|c| c.kind() == SyntaxKind::DotAccess)
                .and_then(Identifier::cast)
                .is_some_and(|ident| {
                    let names = ident.names();
                    names.len() > path.len() && names[..path.len()] == *path
                });
            name_reads || (runs_where_defined(node) && descends(node, path, target))
        }
        SyntaxKind::NameRef => name_token_text(node) == Some(path[0].as_str()) && occurrence_reads(node, path, target),
        _ => descends(node, path, target),
    }
}

fn descends(node: SyntaxNode<'_>, path: &[String], target: (u32, u32)) -> bool {
    node.children().any(|c| ensure_sufficient_stack(|| observes(c, path, target)))
}

fn is_first_child(parent: SyntaxNode<'_>, node: SyntaxNode<'_>) -> bool {
    parent.children().next().map(|c| c.id) == Some(node.id)
}

/// A function literal the statement may call: a call's argument, or the callee
/// itself (`(function() ... end)()`).
fn runs_where_defined(func: SyntaxNode<'_>) -> bool {
    let mut node = func;
    while let Some(parent) = node.parent() {
        match parent.kind() {
            SyntaxKind::GroupedExpression => node = parent,
            SyntaxKind::ArgumentList => return true,
            SyntaxKind::FunctionCall => return is_first_child(parent, node),
            _ => return false,
        }
    }
    false
}

/// Whether this occurrence of the path's root name can read the field: it spells
/// the whole path, hands over the table holding the field (a call argument, a
/// method call's receiver, a value stored elsewhere, a key not known statically),
/// or calls a function kept on it (`T.Load()`, which can read `T.loading`),
/// rather than only reading a different field of it.
fn occurrence_reads(name_ref: SyntaxNode<'_>, path: &[String], target: (u32, u32)) -> bool {
    let mut node = name_ref;
    for segment in &path[1..] {
        let Some(parent) = node.parent() else { return true };
        if !is_first_child(parent, node) {
            return true;
        }
        let same_field = match parent.kind() {
            SyntaxKind::DotAccess => name_token_text(parent) == Some(segment.as_str()),
            SyntaxKind::BracketAccess => match extract_bracket_string_key(parent) {
                Some(key) => key == *segment,
                None => return true,
            },
            _ => return true,
        };
        if !same_field {
            return is_called(parent);
        }
        node = parent;
    }
    range_of(node) != target
}

/// Whether the value an index chain reaches is called (`t.f()`, `t.a.f()`,
/// `t.a:f()`) rather than only read or written.
fn is_called(access: SyntaxNode<'_>) -> bool {
    let mut node = access;
    while let Some(parent) = node.parent() {
        if !is_first_child(parent, node) {
            return false;
        }
        match parent.kind() {
            SyntaxKind::DotAccess | SyntaxKind::BracketAccess => node = parent,
            SyntaxKind::FunctionCall | SyntaxKind::MethodCall => return true,
            _ => return false,
        }
    }
    false
}

impl DiagnosticPass for DuplicateSetField {
    fn run(&self, analysis: &AnalysisResult, tree: &SyntaxTree, diags: &mut Vec<WowDiagnostic>) {
        let sites = &analysis.ir.field_assignments;
        let mut seen: HashMap<(TableIndex, &str, &str, ScopeIndex), usize> = HashMap::default();
        for (i, site) in sites.iter().enumerate() {
            let Some(class_name) = &analysis.table(site.table_idx).class_name else { continue };
            // A field named with U+FFFD stands for bytes the file's text lost (it
            // isn't UTF-8, see `read_source_file`): it isn't known to be the field
            // another such write sets (`duplicate_index.rs`).
            if site.field_name.contains(char::REPLACEMENT_CHARACTER) {
                continue;
            }
            let key = (site.table_idx, site.root_name.as_str(), site.field_name.as_str(), site.scope_idx);
            if let Some(&first_idx) = seen.get(&key) {
                let has_intervening = sites[first_idx + 1..i].iter().any(|s| {
                    s.table_idx == site.table_idx && s.scope_idx == site.scope_idx && s.field_name != site.field_name
                        // The other targets of either write (`self.a, self.b = f()`).
                        && s.block_stmt_index != sites[first_idx].block_stmt_index
                        && s.block_stmt_index != site.block_stmt_index
                });
                let Some(stmt_gap) = (site.block_stmt_index as usize).checked_sub(sites[first_idx].block_stmt_index as usize) else {
                    seen.insert(key, i);
                    continue;
                };
                // Statements, not sites: one multiple assignment writes several fields.
                let first_stmt_index = sites[first_idx].block_stmt_index;
                let intervening_stmts: HashSet<u32> = sites[first_idx + 1..i].iter()
                    .filter(|s| s.scope_idx == site.scope_idx
                        && s.block_stmt_index > first_stmt_index
                        && s.block_stmt_index < site.block_stmt_index)
                    .map(|s| s.block_stmt_index)
                    .collect();
                let all_intervening_are_field_assigns = stmt_gap == intervening_stmts.len() + 1;
                if !has_intervening && all_intervening_are_field_assigns {
                    if first_value_observed(tree, &sites[first_idx], site) {
                        seen.insert(key, i);
                        continue;
                    }
                    let first = &sites[first_idx];
                    let related = vec![RelatedInfo {
                        file_path: None,
                        start: first.ident_start as usize,
                        end: first.ident_end as usize,
                        message: "First occurrence here".to_string(),
                    }];
                    super::DUPLICATE_SET_FIELD.emit_with_related(diags, format!("field '{}' already set on '{}'", site.field_name, class_name), site.ident_start as usize, site.ident_end as usize, related);
                }
                seen.insert(key, i);
            } else {
                seen.insert(key, i);
            }
        }
    }
}
