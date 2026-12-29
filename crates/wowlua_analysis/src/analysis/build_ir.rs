use crate::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::annotations::{AnnotationType, CastMode, Visibility, extract_annotations};
use crate::syntax::SyntaxKind;
use crate::syntax::{SyntaxNode, NodeOrToken};
use crate::types::*;
use super::Analysis;
use super::{NarrowMap, NarrowTarget};
use super::{ConditionKind, ExitElse};
use super::overrides::MethodOf;
use crate::syntax::stack::ensure_sufficient_stack;

// ── IR Building (Phase 1) ──────────────────────────────────────────────────────

/// Result of checking whether a multi-return function has return-only overloads.
pub enum OverloadCheck {
    /// The function has return-only overloads — proceed with sibling narrowing.
    /// Contains the func_expr ExprId for building OverloadNarrow expressions.
    HasOverloads(ExprId),
    /// The function has no return-only overloads — skip sibling narrowing.
    NoOverloads,
    /// The callee is a FieldAccess that can't be resolved at build time.
    /// Contains the func_expr ExprId for deferred resolution in Phase 2.
    Deferred(ExprId),
}

/// Returns the end byte offset of a syntax node, excluding trailing whitespace/newlines.
/// The parser may include trailing trivia in expression nodes; this trims it so that
/// diagnostic ranges don't bleed into the next line.
pub fn trimmed_node_end(node: SyntaxNode<'_>) -> u32 {
    let mut tok = node.last_token();
    let node_range = node.text_range();
    while let Some(t) = tok {
        // Stop if the token is outside this node
        if t.text_range().end() <= node_range.start() {
            break;
        }
        let kind = t.kind();
        if kind != SyntaxKind::Whitespace && kind != SyntaxKind::Newline {
            return u32::from(t.text_range().end());
        }
        tok = t.prev_token();
    }
    u32::from(node_range.end())
}

/// The range of `node`, up to its [`trimmed_node_end`].
fn trimmed_range(node: SyntaxNode<'_>) -> (u32, u32) {
    (u32::from(node.text_range().start()), trimmed_node_end(node))
}


/// Tracks an if/elseif/else chain where all branches may assign to a variable.
struct PendingBranchMerge {
    parent_scope: ScopeIndex,
    branch_scopes: Vec<ScopeIndex>,
    /// True when there is no explicit `else` block — the implicit else path
    /// contributes the pre-if version to the merge.
    has_implicit_else: bool,
    /// Symbols whose merge result should be wrapped in StripNil/StripFalsy,
    /// because the if-condition being false implies they are non-nil AND
    /// the then-block ensures they are assigned or all paths exit.
    /// E.g., `if not x then ... end` → x is non-nil after the if.
    /// The bool indicates whether to strip falsy (true) or just nil (false).
    implicit_else_strip_nil: Vec<(SymbolIndex, bool)>,
    /// End offset of the if-chain: where the merged values take effect.
    chain_end: u32,
    /// The chain's branch scopes whose block always exits: they never reach the
    /// code after the chain (`process_pending_field_merges`).
    exiting_scopes: Vec<ScopeIndex>,
    /// Field chains a condition proves non-nil on the implicit-else path, where
    /// every condition was false (`if not t.f then … end`).
    implicit_else_non_nil_fields: Vec<NarrowTarget>,
    /// `Analysis::field_writes_recorded` when the chain was reached: the field
    /// writes numbered from it on are the chain's own (`unsettled_field_writes`).
    chain_start: usize,
}

/// What a field chain holds at the end of one path through an if-chain, for
/// `process_pending_field_merges`.
enum FieldPathState {
    /// A guard left it non-nil.
    NonNil,
    /// The last value assigned to it.
    Value(ExprId),
    /// Nothing narrows it, or it can't be told.
    Unknown,
}

/// An if-chain whose conditions narrow the code after it: the leading branches
/// that always exit (`if not x then return end`), or an ensure-initialized guard
/// (`if not t.f then t.f = v end`). The narrowing is recorded on the enclosing
/// scope, so it waits until the chain's branch bodies have been lowered — they
/// would otherwise see it through their ancestor-scope lookups, typing `x` as
/// truthy inside `if not x then … end`.
struct PendingExitNarrowing<'a> {
    if_chain: IfChain<'a>,
    parent_scope: ScopeIndex,
    exiting_prefix_len: usize,
    ensure_initialized: bool,
    /// `next_creation_order` when the chain was reached. Versions created from
    /// here until the narrowing runs belong to the branch bodies.
    creation_order: u32,
}

/// Tracks a while loop whose exit condition should narrow symbols after the loop.
struct PendingWhileNarrowing {
    body_scope: ScopeIndex,
    parent_scope: ScopeIndex,
    /// Symbols to narrow after the loop: (sym_idx, strip_falsy).
    symbols: Vec<(SymbolIndex, bool)>,
}

/// A work-item in `build_ir`'s explicit statement-processing stack: a block whose
/// statements are walked one at a time, carrying the scope/function context in
/// which they execute.
#[derive(Clone, Copy)]
struct Frame<'a> {
    block: Block<'a>,
    next_stmt: usize,
    scope_idx: ScopeIndex,
    func_id: Option<FunctionIndex>,
    constructor_of: Option<TableIndex>,
    /// True when this frame represents the body of an if/elseif/else
    /// branch or a while/repeat/for loop — i.e. a block whose statements
    /// only execute conditionally on some guard. Used to mark exprs
    /// lowered within these frames as conditionally-reached for backward
    /// param-type inference. Resets to `false` for nested function
    /// bodies, since the nested function has its own entry point.
    is_conditional: bool,
}

/// Loop-invariant context for one assignment statement, shared across every LHS
/// target and threaded to the per-target-shape handlers (`build_assign_*`).
#[derive(Clone, Copy)]
struct AssignCtx<'a, 'b> {
    assign: &'b Assign<'a>,
    scope_idx: ScopeIndex,
    func_id: Option<FunctionIndex>,
    constructor_of: Option<TableIndex>,
    stmt_index: usize,
    node: DefNode,
    annotations: &'b crate::annotations::AnnotationBlock,
    /// A same-line trailing `---@type T1, T2` list, which types the targets
    /// positionally (empty for none or a single type, which belongs to the
    /// expression it follows).
    trailing_types: &'b [AnnotationType],
    flavor_guard: u8,
    /// Whether the enclosing block only runs under a condition, so a write here
    /// may not be the one a later read sees.
    is_conditional: bool,
}

/// A single assignment target (one LHS identifier) plus the RHS context needed to
/// lower it. Rebuilt per loop iteration in `build_stmt_assign`.
#[derive(Clone, Copy)]
struct AssignTarget<'a, 'c> {
    ident: Identifier<'a>,
    names: &'c [String],
    index: usize,
    expression: Option<&'c Expression<'a>>,
    expressions: &'c [Expression<'a>],
    identifiers_len: usize,
}

/// A syntax node's byte range.
fn node_range(node: SyntaxNode<'_>) -> (u32, u32) {
    let r = node.text_range();
    (u32::from(r.start()), u32::from(r.end()))
}

/// The source range of the scope a block opens. A `repeat` body's scope also
/// spans its `until` condition, which can read the body's locals (Lua 5.1 §2.4.4).
fn block_scope_range(block: Block<'_>) -> (u32, u32) {
    let (start, end) = node_range(block.syntax());
    let until = block.syntax().parent()
        .and_then(RepeatUntilLoop::cast)
        .and_then(|repeat_loop| repeat_loop.condition());
    match until.map(|cond| node_range(cond.syntax())) {
        // An empty block's range is `0..0`, so its scope is just the condition.
        Some(cond) if start == end => cond,
        Some((_, cond_end)) => (start, cond_end),
        None => (start, end),
    }
}

impl<'a> Analysis<'a> {
    pub(super) fn build_ir(&mut self) {
        let mut pending_branch_merges: Vec<PendingBranchMerge> = Vec::new();
        let mut pending_exit_narrowings: Vec<PendingExitNarrowing<'a>> = Vec::new();
        let mut pending_while_narrowings: Vec<PendingWhileNarrowing> = Vec::new();

        self.collect_local_writes();
        let root_block = Block::cast(self.root()).expect("everything starts with a block");
        let mut stack = vec![Frame {
            block: root_block,
            next_stmt: 0,
            scope_idx: ScopeIndex(0),
            func_id: None,
            constructor_of: None,
            is_conditional: false,
        }];

        while let Some(frame) = stack.last_mut() {
            let scope_idx = frame.scope_idx;
            let func_id = frame.func_id;
            let constructor_of = frame.constructor_of;
            let frame_is_conditional = frame.is_conditional;
            self.current_func_id = func_id;
            self.stmt_is_conditional = frame_is_conditional;
            if frame.next_stmt == 0 {
                let (start, end) = block_scope_range(frame.block);
                self.ir.block_scopes.push((start, end, scope_idx));
                if let Some(fid) = func_id
                    && self.ir.functions[fid.val()].scope == scope_idx
                {
                    self.push_upvalue_entry_versions(fid, frame.block.syntax(), scope_idx);
                }
            }
            let items = frame.block.items();

            // Process pending branch merges for this scope.
            // When an if/elseif/else chain is processed, branch frames are pushed onto the
            // stack. After all branch frames complete and the parent frame resumes, we create
            // merged versions for variables assigned (or narrowed) in all branches so that
            // code after the chain sees the union type instead of the pre-chain nil.
            //
            // This runs before the pop check so that merges are processed even when the
            // if/else chain is the last statement in its block. Without this, nested
            // if/else chains (e.g. inside an else branch) would never create merged
            // versions in their parent scope, causing the outer merge to miss coverage.
            //
            // Exit narrowings go first: the merge's implicit-else contribution reads
            // the narrowed version, as it did when both ran while lowering the chain.
            // Field merges go before them, reading the guards from before the chain.
            self.process_pending_field_merges(scope_idx, &pending_branch_merges);
            self.process_pending_exit_narrowings(scope_idx, &mut pending_exit_narrowings);
            self.process_pending_branch_merges(scope_idx, &mut pending_branch_merges);

            if frame.next_stmt >= items.len() {
                let popped_block = frame.block;
                let popped_scope = scope_idx;
                let popped_func_id = func_id;
                stack.pop();
                if let Some(repeat_loop) = popped_block.syntax().parent().and_then(RepeatUntilLoop::cast) {
                    self.build_repeat_condition(&repeat_loop, popped_scope, frame_is_conditional);
                }
                self.finalize_popped_frame(popped_block, popped_scope, popped_func_id, &stack, &mut pending_while_narrowings);
                // Closures in the `until` condition: pushed only after finalizing,
                // which reads `stack.last()` to detect the end of a function body.
                self.push_pending_blocks(&mut stack);
                continue;
            }

            let stmt_index = frame.next_stmt;
            frame.next_stmt += 1;
            let statement = match &items[stmt_index] {
                BlockItem::Statement(statement) => statement,
                BlockItem::Dangling(expr) => {
                    // The expression of an incomplete statement (`val.` while
                    // typing): the casts before it apply, and its root name is
                    // read like any other.
                    self.scan_cast_annotations(expr.syntax(), scope_idx);
                    self.lower_dangling_root(expr, scope_idx);
                    continue;
                }
            };
            // Apply @cast annotations from comments preceding this statement
            self.scan_cast_annotations(statement.syntax(), scope_idx);
            // Register @correlated annotations for local variables
            self.scan_correlated_annotations(statement.syntax(), scope_idx);
            // Snapshot expr count before lowering this statement so we can mark
            // the range as conditionally-reached when the enclosing frame is a
            // conditionally-executed block (if/elseif/else/while/for body).
            let stmt_expr_start = self.ir.exprs.len();
            match statement {
                Statement::LocalAssign(assign) => self.build_stmt_local_assign(assign, scope_idx, func_id, &mut stack),
                Statement::Do(group) => self.build_stmt_do(group, scope_idx, func_id, constructor_of, frame_is_conditional, &mut stack),
                Statement::While(while_loop) => self.build_stmt_while(while_loop, scope_idx, func_id, constructor_of, &mut stack, &mut pending_while_narrowings),
                Statement::Repeat(repeat_loop) => self.build_stmt_repeat(repeat_loop, scope_idx, func_id, constructor_of, frame_is_conditional, &mut stack),
                Statement::If(if_chain) => {
                    let exit = self.build_stmt_if(if_chain, scope_idx, func_id, constructor_of, &mut stack, &mut pending_branch_merges);
                    pending_exit_narrowings.extend(exit);
                }
                Statement::ForCountLoop(for_loop) => self.build_stmt_for_count(for_loop, scope_idx, func_id, constructor_of, &mut stack),
                Statement::ForInLoop(for_in) => self.build_stmt_for_in(for_in, scope_idx, func_id, constructor_of, &mut stack),
                Statement::FunctionDefinition(func) => self.build_stmt_function_definition(func, scope_idx, func_id, stmt_index, &mut stack),
                Statement::Return(ret) => self.build_stmt_return(ret, scope_idx, func_id),
                Statement::Assign(assign) => self.build_stmt_assign(assign, scope_idx, func_id, constructor_of, stmt_index, &mut stack),
                Statement::FunctionCall(call) => self.build_stmt_function_call(call, scope_idx),
            }

            // Apply @cast annotations from comments immediately following this statement
            self.scan_trailing_cast_annotations(statement.syntax(), scope_idx);

            // Mark exprs created by this statement as conditionally-reached if
            // the enclosing frame is a conditionally-executed block. This only
            // captures exprs lowered synchronously during this iteration —
            // exprs created by nested function-body frames (pushed during this
            // statement but processed later) are excluded because their
            // conditional status is determined independently by their own
            // frames' `is_conditional` flag (reset to false for function bodies).
            if frame_is_conditional {
                for eid in stmt_expr_start..self.ir.exprs.len() {
                    self.conditionally_reached_exprs.insert(ExprId(eid));
                }
            }

            self.push_pending_blocks(&mut stack);
        }
        self.finish_upvalue_entry_versions();
        self.overlay_written_functions();
    }

    /// Push a frame for each inline function body queued by `lower_expression`.
    fn push_pending_blocks(&mut self, stack: &mut Vec<Frame<'a>>) {
        for (block_id, block_scope, block_func_id) in self.pending_blocks.drain(..).collect::<Vec<_>>() {
            let block = Block::cast(SyntaxNode { tree: self.tree, id: block_id }).expect("pending_blocks should contain Block nodes");
            stack.push(Frame {
                block,
                next_stmt: 0,
                scope_idx: block_scope,
                func_id: block_func_id,
                constructor_of: None,
                is_conditional: false,
            });
        }
    }



    fn build_stmt_local_assign(&mut self, assign: &LocalAssign<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, stack: &mut Vec<Frame<'a>>) {
        let node = DefNode::from_node(assign.syntax());
        let name_list = assign
            .name_list()
            .expect("LocalAssign should have a name_list");
        let names = name_list.names();
        let expressions = assign
            .expression_list()
            .map(|el| el.expressions())
            .unwrap_or_default();

        let annotations = extract_annotations(assign.syntax());
        // A same-line trailing `---@type` types the names positionally when it
        // lists several types, or when there is no initializer for a single one
        // to follow (`local Options ---@type Foo`); a single trailing type on an
        // initializer belongs to the expression it follows (`extract_inline_type`).
        let mut trailing_types = crate::annotations::annotation_scanning::extract_trailing_types(assign.syntax());
        if trailing_types.len() < 2 && !expressions.is_empty() {
            trailing_types.clear();
        }

        // Collect multi-return siblings for return-only overload narrowing
        let mut multi_return_group = MultiReturnGroup::default();
        // The last expression as lowered, whose later return values fill any extra names
        let mut last_call: Option<ExprId> = None;

        for (index, name) in names.iter().enumerate() {
            let expression = expressions.get(index);

            if let Some(Expression::Function(func)) = expression {
                // Function: insert symbol first (so function can be recursive),
                // then create function scope
                let symbol_idx = self.ir.insert_symbol(SymbolIdentifier::Name(name.clone()), scope_idx, node);
                let new_scope_idx = self.insert_function_definition(func, scope_idx, false);
                let func_idx = FunctionIndex(self.ir.functions.len() - 1);
                self.apply_annotations(func_idx, scope_idx, assign.syntax());
                self.type_params_by_written_type(func_idx, assign.syntax(), index, expression);
                let expr_id = self.ir.push_expr(Expr::FunctionDef(func_idx));
                self.ir.set_type_source(symbol_idx, expr_id);
                if let Some(inner_block) = func.block() {
                    stack.push(Frame {
                        block: inner_block,
                        next_stmt: 0,
                        scope_idx: new_scope_idx,
                        func_id: Some(func_idx),
                        constructor_of: None,
                        is_conditional: false,
                    });
                }
            } else {
                // Non-function: lower RHS BEFORE insert_symbol so that
                // `local x = x + 1` resolves the old `x`, not the new one
                let type_source = if let Some(expr) = expression {
                    match crate::annotations::is_select_varargs(expr) {
                        // select(2, ...) → treat as addon namespace table, but
                        // only at file scope where `...` is WoW's
                        // (addonName, addonTable) vararg. Inside a function,
                        // `...` is the function's own varargs, so lower normally.
                        Some(2) if func_id.is_none() => {
                            let table_idx = self.ir.push_addon_ns_view();
                            Some(self.ir.push_expr(Expr::TableConstructor(table_idx)))
                        }
                        Some(1) => {
                            let eid = self.ir.push_expr(Expr::VarArgs(0, func_id.is_none()));
                            self.ir.varargs_scope.insert(eid, scope_idx);
                            Some(eid)
                        }
                        _ => {
                            let (expr_id, original) = self.lower_expression_with_original(expr, scope_idx);
                            if index + 1 == expressions.len() {
                                last_call = Some(original.unwrap_or(expr_id));
                            }
                            Some(expr_id)
                        }
                    }
                } else if let Some(Expression::FunctionCall(call)) = expressions.last() {
                    if index >= expressions.len() {
                        // Multi-return: this name gets a later return value
                        let ret_index = index - (expressions.len() - 1);
                        Some(last_call.and_then(|id| self.call_return_slot(id, ret_index))
                            .unwrap_or_else(|| self.lower_function_call(call, scope_idx, ret_index, false)))
                    } else {
                        None
                    }
                } else if matches!(expressions.last(), Some(Expression::VarArgs(_))) {
                    if index >= expressions.len() {
                        // Multi-value varargs: this name gets a later vararg value
                        let ret_index = index - (expressions.len() - 1);
                        if func_id.is_none() && ret_index == 1 {
                            // WoW passes (addonName, addonTable) at file scope
                            let table_idx = self.ir.push_addon_ns_view();
                            Some(self.ir.push_expr(Expr::TableConstructor(table_idx)))
                        } else {
                            let eid = self.ir.push_expr(Expr::VarArgs(ret_index, func_id.is_none()));
                            self.ir.varargs_scope.insert(eid, scope_idx);
                            Some(eid)
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                let symbol_idx = self.ir.insert_symbol(SymbolIdentifier::Name(name.clone()), scope_idx, node);
                // Register pattern-2 `or`-coalesce (`local y = x and _ or nil`).
                self.maybe_register_or_coalesce(symbol_idx, name, expression, scope_idx, true);
                if let Some(expr_id) = type_source {
                    self.ir.set_type_source(symbol_idx, expr_id);
                    // If the RHS is a narrowed field chain (e.g. `local x = self._field`
                    // inside a nil guard), propagate the narrowing to this local symbol
                    // so that `x` inherits the non-nil type.
                    if let Some((root_sym, chain)) = self.ir.extract_field_chain(expr_id)
                        && self.is_field_chain_narrowed(root_sym, &chain, scope_idx) {
                            self.narrowing.narrowed.entry(scope_idx).or_default().insert(NarrowTarget::Symbol(symbol_idx));
                        }
                    // Track multi-return siblings: the names the last
                    // expression's call fills. A call before it gives one
                    // value only, so `local a, b = F(), G()` has no siblings.
                    if index + 1 >= expressions.len()
                        && let Expr::FunctionCall { ret_index, call_range, .. } = self.ir.expr(expr_id) {
                        multi_return_group.call_range = *call_range;
                        multi_return_group.members.push((*ret_index, symbol_idx));
                    }
                }
                // Track `local t = type(x)` as a type-of alias
                if let Some(Expression::FunctionCall(call)) = expression
                    && let Some(target_sym) = self.extract_type_call_target(call, scope_idx) {
                        self.type_of_aliases.insert(symbol_idx, target_sym);
                    }
                // Track `local b = type(x) == "string"` as a boolean type-guard alias
                if let Some(Expression::BinaryExpression(bin)) = expression {
                    let op = bin.kind();
                    let is_eq = matches!(op, Operator::Equals);
                    let is_neq = matches!(op, Operator::NotEquals);
                    if is_eq || is_neq {
                        let terms = bin.get_terms();
                        if let [lhs_term, rhs_term] = terms.as_slice() {
                            // Find the type() call among the two terms
                            let target_sym = match (lhs_term, rhs_term) {
                                (Expression::FunctionCall(call), _) => self.extract_type_call_target(call, scope_idx),
                                (_, Expression::FunctionCall(call)) => self.extract_type_call_target(call, scope_idx),
                                _ => None,
                            };
                            if let Some(target) = target_sym
                                && let Some(type_name) = Self::extract_type_name_literal(lhs_term, rhs_term) {
                                    self.type_guard_aliases.insert(symbol_idx, (target, type_name.to_string(), is_eq));
                                }
                        }
                    }
                }
                // Apply @type and @class annotations (@class to the first variable
                // only; a multi-target `@type T1, T2` types names positionally)
                let mut annotated_flavor_guard = 0;
                if index == 0 {
                    if let Some(ref at) = annotations.var_type {
                        self.apply_local_var_type(symbol_idx, at);
                    }
                    let effective_class = self.ir.resolve_class_annotation(
                        &annotations.class, annotations.class_comment_start, assign.syntax(),
                    );
                    if let Some((_, class_table_idx)) = effective_class {
                            // Merge runtime table fields into the class table.
                            if let Some(rhs_expr_id) = self.ir.symbols[symbol_idx.val()]
                                .versions.last()
                                .and_then(|v| v.type_source)
                                && let Some(rhs_table_idx) = self.ir.find_table_index(rhs_expr_id)
                                    .or_else(|| self.ir.setmetatable_instance_table(rhs_expr_id))
                            {
                                self.merge_runtime_fields_into_class(class_table_idx, rhs_table_idx);
                            }
                            // Only override the variable type when @type is absent;
                            // @type takes precedence (e.g. @class Foo + @type table<K,Foo>).
                            if annotations.var_type.is_none() {
                                let expr_id = self.ir.push_expr(Expr::Literal(
                                    ValueType::Table(Some(class_table_idx))
                                ));
                                self.ir.set_type_source(symbol_idx, expr_id);
                                // Mark as class definition only when there's no inline
                                // @type. (Preceding @type is already excluded by the
                                // outer guard.)
                                if expression.is_none_or(|e|
                                    Self::extract_inline_type(e.syntax()).is_none())
                                {
                                    self.ir.class_def_symbols.insert(symbol_idx, class_table_idx);
                                }
                            }
                        }
                    // @defclass: if this variable was identified as a defclass target,
                    // eagerly set its type to the auto-created class table
                    // Inline ---@type on expression (e.g. `local x = {} ---@type Foo`)
                    // Also checks inside table constructor opening: `{ ---@type Foo ... }`.
                    // Otherwise the positional trailing @type (a forward declaration's
                    // `local Options ---@type Foo`, or a `---@type T1, T2` list).
                    if annotations.var_type.is_none() && effective_class.is_none() {
                        let inline_at = expression.and_then(|expr| {
                            Self::extract_inline_type(expr.syntax())
                                .or_else(|| {
                                    if let Expression::TableConstructor(tc) = expr {
                                        Self::extract_table_constructor_type(tc.syntax())
                                    } else {
                                        None
                                    }
                                })
                        }).or_else(|| trailing_types.first().cloned());
                        if let Some(inline_at) = inline_at
                            && let Some(vt) = self.resolve_declared_annotation_gen(&inline_at, &[])
                        {
                            let expr_id = self.ir.push_expr(Expr::Literal(vt.clone()));
                            self.ir.set_type_source(symbol_idx, expr_id);
                            self.record_symbol_annotation(symbol_idx, &inline_at, vt);
                        }
                    }
                    if annotations.var_type.is_none() && effective_class.is_none()
                        && let Some(&defclass_table_idx) = self.defclass_vars.get(name) {
                            // Merge table literal argument fields into the defclass table,
                            // replacing prescan placeholders with real lowered expressions.
                            // Skip merge for external tables (>= EXT_BASE) as they are immutable.
                            if !defclass_table_idx.is_external()
                                && let Some(call_expr_id) = type_source
                                    && let Expr::FunctionCall { args, .. } = self.ir.expr(call_expr_id).clone() {
                                        for &arg_expr_id in &args {
                                            if let Expr::TableConstructor(tc_idx) = self.ir.expr(arg_expr_id) {
                                                let tc_idx = *tc_idx;
                                                let tc_fields: Vec<(String, FieldInfo)> =
                                                    self.ir.tables[tc_idx.val()].fields.iter()
                                                        .map(|(k, v)| (k.clone(), v.clone()))
                                                        .collect();
                                                for (fname, finfo) in tc_fields {
                                                    self.ir.tables[defclass_table_idx.val()].fields
                                                        .insert(fname, finfo);
                                                }
                                            }
                                        }
                                    }
                            let expr_id = self.ir.push_expr(Expr::Literal(
                                ValueType::Table(Some(defclass_table_idx))
                            ));
                            self.ir.set_type_source(symbol_idx, expr_id);
                        }
                    annotated_flavor_guard = annotations.flavor_guard;
                } else {
                    // Later names take their position in a preceding @type list,
                    // else in a positional trailing one.
                    let at = if annotations.var_type.is_some() {
                        annotations.var_type_at(index)
                    } else {
                        trailing_types.get(index)
                    };
                    if let Some(at) = at {
                        self.apply_local_var_type(symbol_idx, at);
                    }
                }
                let current_guard = self.ir.symbols[symbol_idx.val()].flavor_guard;
                let called_guard = match expression {
                    Some(Expression::FunctionCall(call)) => self.flavor_guard_mask_for_call(call, scope_idx).unwrap_or(0),
                    _ => 0,
                };
                self.ir.symbols[symbol_idx.val()].flavor_guard = self.inferred_flavor_guards
                    .symbol_write(symbol_idx, current_guard, annotated_flavor_guard, expression, called_guard);
                // A `local` binds a fresh symbol whose scope is exactly the block
                // the write runs in, so a reader of it always ran the write —
                // conditional frames need no special case here (a later write to
                // the same name goes through `build_stmt_assign`).
                self.record_stored_secret_guard(symbol_idx, scope_idx, expression);
            }
        }

        // Register multi-return sibling groups (2+ returns from same call)
        if multi_return_group.members.len() >= 2 {
            for &(_, sym_idx) in &multi_return_group.members {
                self.multi_return_siblings.insert(sym_idx, multi_return_group.clone());
            }
        }
    }

    fn build_stmt_do(&mut self, group: &DoGroup<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, constructor_of: Option<TableIndex>, frame_is_conditional: bool, stack: &mut Vec<Frame<'a>>) {
        if let Some(inner_block) = group.block() {
            let new_scope_idx = self.ir.insert_scope(Some(scope_idx));
            stack.push(Frame {
                block: inner_block,
                next_stmt: 0,
                scope_idx: new_scope_idx,
                func_id,
                constructor_of,
                // Do-blocks execute unconditionally; inherit parent's flag
                // so a do-block nested in an if-branch stays conditional.
                is_conditional: frame_is_conditional,
            });
        }
    }

    fn build_stmt_while(&mut self, while_loop: &WhileLoop<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, constructor_of: Option<TableIndex>, stack: &mut Vec<Frame<'a>>, pending_while_narrowings: &mut Vec<PendingWhileNarrowing>) {
        let cond_info = while_loop.condition().map(|cond| {
            let expr_id = self.lower_expression(&cond, scope_idx);
            let range = cond.syntax().text_range();
            (expr_id, range, cond)
        });
        if let Some(inner_block) = while_loop.block() {
            let new_scope_idx = self.ir.insert_scope(Some(scope_idx));
            self.ir.scopes[new_scope_idx.val()].is_loop = true;
            // Record condition site after loop scope exists so the
            // loop-reassignment suppression can find it (the while
            // condition is lowered in the parent scope).
            if let Some((expr_id, range, ref cond)) = cond_info {
                self.ir.record_loop_condition_site(expr_id, range, new_scope_idx);
                // Narrow the loop body scope (condition is true inside the loop)
                self.analyze_nil_guard(cond, scope_idx, new_scope_idx, true);
                self.record_secret_guard(cond, scope_idx, scope_idx, true, node_range(inner_block.syntax()));
                // Collect post-loop narrowings: when the loop exits normally
                // (condition is false), narrow symbols accordingly.
                // Skip for `while true` (infinite loop) and loops with break.
                let is_literal_true = matches!(cond,
                    Expression::Literal(lit) if lit.get_bool() == Some(true));
                if !is_literal_true && !Self::block_contains_break(&inner_block) {
                    let symbols = self.collect_while_exit_narrowings(cond, scope_idx);
                    pending_while_narrowings.push(PendingWhileNarrowing {
                        body_scope: new_scope_idx,
                        parent_scope: scope_idx,
                        symbols,
                    });
                }
            }
            stack.push(Frame {
                block: inner_block,
                next_stmt: 0,
                scope_idx: new_scope_idx,
                func_id,
                constructor_of,
                // While body may not execute (condition may be false on entry).
                is_conditional: true,
            });
        } else if let Some((expr_id, range, _)) = cond_info {
            // No block to form a loop scope; record without loop hint.
            self.ir.record_condition_site(expr_id, range, ConditionKind::Loop, ExitElse::Absent);
        }
    }

    fn build_stmt_repeat(&mut self, repeat_loop: &RepeatUntilLoop<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, constructor_of: Option<TableIndex>, frame_is_conditional: bool, stack: &mut Vec<Frame<'a>>) {
        if let Some(inner_block) = repeat_loop.block() {
            let new_scope_idx = self.ir.insert_scope(Some(scope_idx));
            self.ir.scopes[new_scope_idx.val()].is_loop = true;
            // The `until` condition is lowered when this frame pops
            // (`build_repeat_condition`).
            stack.push(Frame {
                block: inner_block,
                next_stmt: 0,
                scope_idx: new_scope_idx,
                func_id,
                constructor_of,
                // Repeat body always executes at least once; inherit parent.
                is_conditional: frame_is_conditional,
            });
        } else if let Some(cond) = repeat_loop.condition() {
            let expr_id = self.lower_expression(&cond, scope_idx);
            self.ir.record_condition_site(expr_id, cond.syntax().text_range(), ConditionKind::Loop, ExitElse::Absent);
        }
    }

    /// Lower a `repeat` loop's `until` condition once the body has been walked:
    /// it runs after the body's last statement, in the body's scope, so it reads
    /// the body's locals and their final versions.
    fn build_repeat_condition(&mut self, repeat_loop: &RepeatUntilLoop<'a>, body_scope: ScopeIndex, is_conditional: bool) {
        let Some(cond) = repeat_loop.condition() else { return };
        let expr_start = self.ir.exprs.len();
        let expr_id = self.lower_expression(&cond, body_scope);
        self.ir.record_loop_condition_site(expr_id, cond.syntax().text_range(), body_scope);
        if is_conditional {
            for eid in expr_start..self.ir.exprs.len() {
                self.conditionally_reached_exprs.insert(ExprId(eid));
            }
        }
    }

    /// Record `condition`, `branch`'s, as one that must be false where the branch ends
    /// in a `@noreturn` call (`if not row then error() end`).
    fn record_failing_condition(&mut self, branch: &IfBranch<'a>, condition: ExprId, scope_idx: ScopeIndex) {
        let statements = branch.block().map(|block| block.statements()).unwrap_or_default();
        if let Some(Statement::FunctionCall(call)) = statements.last() && self.call_never_returns(call, scope_idx) {
            self.required_conditions.push((condition, false));
        }
    }

    /// Returns the chain's exit narrowing for the caller to apply once the branch
    /// bodies pushed onto `stack` have been lowered.
    fn build_stmt_if(&mut self, if_chain: &IfChain<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, constructor_of: Option<TableIndex>, stack: &mut Vec<Frame<'a>>, pending_branch_merges: &mut Vec<PendingBranchMerge>) -> Option<PendingExitNarrowing<'a>> {
        let branches = if_chain.if_branches();
        let chain_end = node_range(if_chain.syntax()).1;
        let chain_start = self.field_writes_recorded;
        // Pre-compute whether the else block always exits (returns or calls a
        // `@noreturn` function like `error`). Conditions in a chain with a defensive exit-else are
        // suppressed from `redundant-condition` when they evaluate as
        // always-true — this is the exhaustive type-check guard pattern.
        let exit_else = ExitElse::from_has_exit(if_chain.else_branch()
            .and_then(|eb| eb.block())
            .is_some_and(|b| self.block_always_exits(&b, scope_idx)));
        let mut branch_scopes: Vec<ScopeIndex> = Vec::new();
        let mut exiting_scopes: Vec<ScopeIndex> = Vec::new();
        if let Some(sym) = self.nil_defaulted_symbol(if_chain, scope_idx) {
            self.nil_defaulted_symbols.insert(sym);
        }
        for (i, branch) in branches.iter().enumerate() {
            if i == 0 {
                // First branch: lower condition in parent scope
                if let Some(cond) = branch.expression() {
                    let expr_id = self.lower_expression(&cond, scope_idx);
                    self.ir.record_condition_site(expr_id, cond.syntax().text_range(), ConditionKind::Branch, exit_else);
                    self.record_failing_condition(branch, expr_id, scope_idx);
                }
            }
            if let Some(inner_block) = branch.block() {
                let new_scope_idx = self.ir.insert_scope(Some(scope_idx));
                branch_scopes.push(new_scope_idx);
                if self.block_always_exits(&inner_block, scope_idx) {
                    exiting_scopes.push(new_scope_idx);
                }
                // elseif branches: apply inverse narrowing from ALL preceding
                // branches' conditions since they must have been false to reach
                // here, then lower the elseif condition in the narrowed scope
                // so that field accesses from the condition see the narrowing.
                if i > 0 {
                    for prev in &branches[..i] {
                        if let Some(prev_cond) = prev.expression() {
                            self.analyze_nil_guard(&prev_cond, scope_idx, new_scope_idx, false);
                            // The elseif condition runs only when earlier ones were false, too.
                            self.record_secret_guard(&prev_cond, scope_idx, scope_idx, false, node_range(branch.syntax()));
                        }
                    }
                    if let Some(cond) = branch.expression() {
                        let expr_id = self.lower_expression(&cond, new_scope_idx);
                        self.ir.record_condition_site(expr_id, cond.syntax().text_range(), ConditionKind::Branch, exit_else);
                        self.record_failing_condition(branch, expr_id, scope_idx);
                    }
                }
                if let Some(cond) = branch.expression() {
                    self.analyze_nil_guard(&cond, scope_idx, new_scope_idx, true);
                    self.record_secret_guard(&cond, scope_idx, scope_idx, true, node_range(inner_block.syntax()));
                }
                stack.push(Frame {
                    block: inner_block,
                    next_stmt: 0,
                    scope_idx: new_scope_idx,
                    func_id,
                    constructor_of,
                    // if/elseif body is only reached when its condition holds.
                    is_conditional: true,
                });
            }
        }
        let has_else = if_chain.else_branch().is_some();
        if let Some(else_branch) = if_chain.else_branch()
            && let Some(inner_block) = else_branch.block() {
                let new_scope_idx = self.ir.insert_scope(Some(scope_idx));
                branch_scopes.push(new_scope_idx);
                if self.block_always_exits(&inner_block, scope_idx) {
                    exiting_scopes.push(new_scope_idx);
                }
                // Apply inverse narrowing from ALL branches' conditions
                for branch in &branches {
                    if let Some(cond) = branch.expression() {
                        self.analyze_nil_guard(&cond, scope_idx, new_scope_idx, false);
                        self.record_secret_guard(&cond, scope_idx, scope_idx, false, node_range(inner_block.syntax()));
                    }
                }
                stack.push(Frame {
                    block: inner_block,
                    next_stmt: 0,
                    scope_idx: new_scope_idx,
                    func_id,
                    constructor_of,
                    // else body is only reached when all prior conditions are false.
                    is_conditional: true,
                });
            }
        // The prefix of branches that always exit: their conditions were all
        // false for the code after the chain (applied by
        // `process_pending_exit_narrowings`).
        let exiting_prefix_len = branches.iter()
            .take_while(|b| b.block().is_some_and(|blk| self.block_always_exits(&blk, scope_idx)))
            .count();
        let first_branch_exits = exiting_prefix_len > 0;
        let ensure_initialized = branches.len() == 1 && !has_else;
        let exit_narrowing = (exiting_prefix_len > 0 || ensure_initialized).then_some(PendingExitNarrowing {
            if_chain: *if_chain,
            parent_scope: scope_idx,
            exiting_prefix_len,
            ensure_initialized,
            creation_order: self.ir.next_creation_order,
        });
        // Record for post-branch merge: when all branches assign/narrow
        // a variable, create a merged version in the parent scope.
        // For if-without-else (when the block doesn't always exit),
        // the implicit else contributes the pre-if version to the merge.
        //
        // When has_else and some branches always exit, filter those out
        // of the merge — code after the chain can only be reached through
        // non-exiting branches. With has_implicit_else=false, the pre-if
        // nil version is excluded, so variables assigned in ALL non-exiting
        // branches get their narrowed type (nil stripped).
        if has_else {
            // Check which branches always exit (including else)
            let else_exits = if_chain.else_branch().is_some_and(|eb| {
                eb.block().is_some_and(|b| self.block_always_exits(&b, scope_idx))
            });
            let any_exit = else_exits || branches.iter().any(|b| {
                b.block().is_some_and(|blk| self.block_always_exits(&blk, scope_idx))
            });
            if any_exit {
                // Filter to only non-exiting branches
                let non_exiting: Vec<ScopeIndex> = branch_scopes.iter().enumerate()
                    .filter(|(i, _)| {
                        if *i < branches.len() {
                            branches[*i].block().is_none_or(|b| !self.block_always_exits(&b, scope_idx))
                        } else {
                            // Else branch (last element when has_else)
                            !else_exits
                        }
                    })
                    .map(|(_, &s)| s)
                    .collect();
                if !non_exiting.is_empty() {
                    pending_branch_merges.push(PendingBranchMerge {
                        parent_scope: scope_idx,
                        branch_scopes: non_exiting,
                        has_implicit_else: false,
                        implicit_else_strip_nil: Vec::new(),
                        chain_end,
                        exiting_scopes: Vec::new(),
                        implicit_else_non_nil_fields: Vec::new(),
                        chain_start,
                    });
                }
            } else {
                // No exiting branches — merge all as before
                pending_branch_merges.push(PendingBranchMerge {
                    parent_scope: scope_idx,
                    branch_scopes,
                    has_implicit_else: false,
                    implicit_else_strip_nil: Vec::new(),
                    chain_end,
                    exiting_scopes: Vec::new(),
                    implicit_else_non_nil_fields: Vec::new(),
                    chain_start,
                });
            }
        } else if !first_branch_exits && !branch_scopes.is_empty() {
            // Extract nil-guarded symbols from the FIRST branch condition
            // only. Subsequent elseif conditions aren't guaranteed to be
            // evaluated, so we can only narrow based on the initial guard.
            // The then-block must ensure the variable is assigned or all
            // non-assigning paths exit, guaranteeing the nil is eliminated.
            let mut implicit_else_strip_nil = Vec::new();
            if let Some(cond) = branches[0].expression() {
                let mut guard_candidates = Vec::new();
                Self::extract_nil_guard_symbols(&cond, &mut guard_candidates, &self.ir, scope_idx);
                if let Some(inner_block) = branches[0].block() {
                    let mut ungrouped = cond;
                    while let Expression::GroupedExpression(g) = ungrouped {
                        let Some(inner) = g.get_expression() else { break };
                        ungrouped = inner;
                    }
                    let one_of_several = matches!(ungrouped, Expression::BinaryExpression(bin) if bin.kind() == Operator::Or);
                    for (sym_idx, strip_falsy, var_name) in guard_candidates {
                        // `if not best or v > best then best = v end` in a loop: past it
                        // `best` may still hold the `nil` from before, which a read there
                        // takes from the merge in the body.
                        if one_of_several && self.set_outside_loop(sym_idx, scope_idx) { continue; }
                        if self.block_ensures_assigned_or_exits(&inner_block, &var_name, scope_idx) {
                            implicit_else_strip_nil.push((sym_idx, strip_falsy));
                        }
                    }
                }
            }
            pending_branch_merges.push(PendingBranchMerge {
                parent_scope: scope_idx,
                branch_scopes,
                has_implicit_else: true,
                implicit_else_strip_nil,
                chain_end,
                exiting_scopes,
                implicit_else_non_nil_fields: self.negated_nil_guard_fields(&branches, scope_idx),
                chain_start,
            });
        } else if first_branch_exits && exiting_prefix_len < branch_scopes.len() {
            // Some branches exit (early-exit guards already applied) but
            // non-exiting branches remain. Create a merge for only the
            // non-exiting branches so that reassignments inside them are
            // properly reflected in the post-chain type. Without this,
            // version_for_scope would pick up stale type-filter versions
            // from completed branch scopes.
            let non_exiting = branch_scopes[exiting_prefix_len..].to_vec();
            pending_branch_merges.push(PendingBranchMerge {
                parent_scope: scope_idx,
                branch_scopes: non_exiting,
                has_implicit_else: true,
                implicit_else_strip_nil: Vec::new(),
                chain_end,
                exiting_scopes,
                implicit_else_non_nil_fields: self.negated_nil_guard_fields(&branches, scope_idx),
                chain_start,
            });
        }
        exit_narrowing
    }

    /// Whether the value `sym_idx` holds in `scope_idx` was set outside a loop `scope_idx`
    /// is in.
    fn set_outside_loop(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        let versions = &self.ir.sym(sym_idx).versions;
        let mut ver = self.ir.version_for_scope_ancestors_only(sym_idx, scope_idx);
        // The condition's own terms narrow it for the ones after them, then restore it,
        // each a version made of the one before.
        while let Some(mut source) = versions[ver].type_source {
            while let Expr::StripNil(inner) | Expr::StripFalsy(inner) = self.ir.expr(source) {
                source = *inner;
            }
            match self.ir.expr(source) {
                Expr::SymbolRef(sym, before) if *sym == sym_idx && *before < ver => ver = *before,
                _ => break,
            }
        }
        let set_in = versions[ver].created_in_scope;
        self.ir.ancestor_scopes(scope_idx).take_while(|&s| s != set_in).any(|s| self.ir.scope(s).is_loop)
    }

    /// Apply the exit narrowings of the if-chains in `scope_idx` whose branch
    /// bodies have now been lowered. See `PendingExitNarrowing`.
    fn process_pending_exit_narrowings(&mut self, scope_idx: ScopeIndex, pending: &mut Vec<PendingExitNarrowing<'a>>) {
        let mut i = 0;
        while i < pending.len() {
            if pending[i].parent_scope != scope_idx {
                i += 1;
                continue;
            }
            let exit = pending.remove(i);
            let branches = exit.if_chain.if_branches();
            let exiting = &branches[..exit.exiting_prefix_len];
            // Base the narrowing on the versions from before the branch bodies.
            self.ir.set_hidden_versions(Some((exit.creation_order, self.ir.next_creation_order)));
            let facts_before = self.narrowing.facts_in(scope_idx);
            // Early-exit narrowing: for each prefix of branches that all
            // always exit, apply inverse narrowing from their conditions.
            // E.g. `if not x and c then return elseif not x then return end`
            // narrows x as non-nil after the chain since both conditions were false.
            let (if_start, if_end) = node_range(exit.if_chain.syntax());
            self.flavor_exit_from = Some(if_end);
            for branch in exiting {
                if let Some(cond) = branch.expression() {
                    self.analyze_early_exit_guard(&cond, scope_idx);
                    if let Some((_, block_end)) = self.block_range_containing(scope_idx, if_start) {
                        self.record_secret_guard(&cond, scope_idx, scope_idx, false, (if_end, block_end));
                    }
                }
            }
            self.flavor_exit_from = None;
            // Detect complementary early-exit guard pairs:
            // `if a and not b then return` + `if not a and b then return`
            // → a and b have correlated truthiness (both nil or both non-nil).
            if exiting.len() >= 2 {
                self.detect_complementary_exit_guards(exiting, scope_idx);
            }
            // Guard implications: `if A and not B then return` establishes
            // `A ⟹ B is non-nil` for code reached past the guard.
            if !exiting.is_empty() {
                self.detect_guard_implications(exiting, scope_idx);
            }
            // Ensure-initialized: `if not x.f then x.f = val end`
            // Only for single-branch if without else.
            if exit.ensure_initialized
                && let Some(inner_block) = branches[0].block()
                && let Some(cond) = branches[0].expression()
            {
                self.analyze_ensure_initialized(&cond, &inner_block, scope_idx);
            }
            // Readers that run after analysis see every fact at once; scope them to
            // the code after the chain.
            self.narrowing.gate_new_facts(scope_idx, &facts_before, if_end);
            self.ir.set_hidden_versions(None);
        }
    }

    /// Carry field writes past the if-chains in `scope_idx` whose branch bodies
    /// have now been lowered. A write narrows its field chain only in its own
    /// scope, so a chain every branch assigns would read after the if-chain as if
    /// never assigned. When every path reaching the code after the if-chain leaves
    /// the field chain assigned or guarded, record that on `scope_idx`: the paths'
    /// values as one `Expr::BranchMerge`, which `Expr::AssignNarrow` strips nil for
    /// only when every value is non-nil, or a guard when every path guards it.
    fn process_pending_field_merges(&mut self, scope_idx: ScopeIndex, pending: &[PendingBranchMerge]) {
        for merge in pending.iter().filter(|m| m.parent_scope == scope_idx) {
            let paths: Vec<ScopeIndex> = merge.branch_scopes.iter().copied()
                .filter(|bs| !merge.exiting_scopes.contains(bs))
                .collect();
            let mut keys: Vec<NarrowTarget> = Vec::new();
            for bs in &paths {
                for key in self.narrowing.field_assignment_narrowed.get(bs).into_iter().flat_map(|m| m.keys()) {
                    if !keys.contains(key) {
                        keys.push(key.clone());
                    }
                }
            }
            'keys: for key in keys {
                let NarrowTarget::Field(sym_idx, chain) = &key else { continue };
                // Skip a field of a branch's own local, and one a guard narrows after
                // the chain anyway: lowering prefers a guard to a write.
                if (!sym_idx.is_external() && merge.branch_scopes.contains(&self.ir.symbols[sym_idx.val()].scope_idx))
                    || self.is_field_chain_narrowed(*sym_idx, chain, scope_idx)
                    || self.is_field_falsy_narrowed(*sym_idx, chain, scope_idx)
                    || self.get_field_type_narrowing(*sym_idx, chain, scope_idx).is_some()
                    || self.get_field_type_stripping(*sym_idx, chain, scope_idx).is_some()
                {
                    continue;
                }
                let implicit_else = merge.has_implicit_else.then(|| {
                    if merge.implicit_else_non_nil_fields.contains(&key) {
                        FieldPathState::NonNil
                    } else {
                        self.inherited_field_state(&key, scope_idx, merge.chain_start)
                    }
                });
                let mut values: Vec<ExprId> = Vec::new();
                let path_states = paths.iter().map(|&bs| self.field_path_state(&key, bs, scope_idx, merge.chain_start));
                for state in path_states.chain(implicit_else) {
                    match state {
                        FieldPathState::NonNil => {}
                        FieldPathState::Value(rhs) if values.contains(&rhs) => {}
                        FieldPathState::Value(rhs) => values.push(rhs),
                        FieldPathState::Unknown => continue 'keys,
                    }
                }
                match values.len() {
                    0 => {
                        // Every path guards it. No guard was visible here, so the
                        // fact is new: readers after analysis see it from the chain's end.
                        self.narrowing.narrowed.entry(scope_idx).or_default().insert(key.clone());
                        self.narrowing.narrow_from_offset.entry(scope_idx).or_default()
                            .insert((NarrowMap::Narrowed, key.clone()), merge.chain_end);
                        if let Some(unsettled) = self.unsettled_field_writes.get_mut(&scope_idx) {
                            unsettled.remove(&key);
                        }
                    }
                    1 => self.record_field_assignment_narrow(key, scope_idx, values[0]),
                    _ => {
                        let merged = self.ir.push_expr(Expr::BranchMerge(values));
                        self.record_field_assignment_narrow(key, scope_idx, merged);
                    }
                }
            }
        }
    }

    /// What field chain `key` holds at the end of branch `bs` of an if-chain in
    /// `parent`, read from the branch scope's own facts. A guard there follows the
    /// branch's last write to it (a write drops its scope's guards), but nothing
    /// orders a type guard against a write, nor the branch's facts against a write
    /// in a scope below it that no merge carried up (`unsettled_field_writes`).
    fn field_path_state(&self, key: &NarrowTarget, bs: ScopeIndex, parent: ScopeIndex, chain_start: usize) -> FieldPathState {
        let narrowing = &self.narrowing;
        let guarded = |map: &HashMap<ScopeIndex, HashSet<NarrowTarget>>| map.get(&bs).is_some_and(|s| s.contains(key));
        if self.unsettled_field_writes.get(&bs).is_some_and(|writes| writes.contains_key(key)) {
            FieldPathState::Unknown
        } else if guarded(&narrowing.narrowed) || guarded(&narrowing.falsy_narrowed) {
            FieldPathState::NonNil
        } else if narrowing.type_narrowed.get(&bs).is_some_and(|m| m.contains_key(key))
            || narrowing.type_stripped.get(&bs).is_some_and(|m| m.contains_key(key))
        {
            FieldPathState::Unknown
        } else if let Some(&rhs) = narrowing.field_assignment_narrowed.get(&bs).and_then(|m| m.get(key)) {
            FieldPathState::Value(rhs)
        } else {
            self.inherited_field_state(key, parent, chain_start)
        }
    }

    /// What field chain `key` holds on a path through an if-chain in `parent` that
    /// leaves it alone: the write the scopes from `parent` out saw before the chain
    /// started at `chain_start`, unless a write below one of them, made before the
    /// chain and carried up by no merge, has replaced it since.
    fn inherited_field_state(&self, key: &NarrowTarget, parent: ScopeIndex, chain_start: usize) -> FieldPathState {
        for si in self.ir.ancestor_scopes(parent) {
            if self.unsettled_field_writes.get(&si).and_then(|writes| writes.get(key)).is_some_and(|&at| at < chain_start) {
                return FieldPathState::Unknown;
            }
            if let Some(&rhs) = self.narrowing.field_assignment_narrowed.get(&si).and_then(|m| m.get(key)) {
                return FieldPathState::Value(rhs);
            }
        }
        FieldPathState::Unknown
    }

    fn build_stmt_for_count(&mut self, for_loop: &ForCountLoop<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, constructor_of: Option<TableIndex>, stack: &mut Vec<Frame<'a>>) {
        if let Some(expr_list) = for_loop.expression_list() {
            let exprs = expr_list.expressions();
            for expr in &exprs {
                let expr_id = self.lower_expression(expr, scope_idx);
                let start = u32::from(expr.syntax().text_range().start());
                self.ir.numeric_for_bound_sites.push((expr_id, start, trimmed_node_end(expr.syntax())));
            }
        }
        if let Some(inner_block) = for_loop.block() {
            let new_scope_idx = self.ir.insert_scope(Some(scope_idx));
            self.ir.scopes[new_scope_idx.val()].is_loop = true;
            // Register scope for entire for-loop so variable names in the header resolve
            let br = for_loop.syntax().text_range();
            self.ir.block_scopes.push((u32::from(br.start()), u32::from(br.end()), new_scope_idx));
            if let Some(name) = for_loop.name() {
                let node = DefNode::from_node(for_loop.syntax());
                let symbol_idx = self.ir.insert_symbol(SymbolIdentifier::Name(name), new_scope_idx, node);
                let expr_id = self.ir.push_expr(Expr::Literal(ValueType::Number));
                self.ir.set_type_source(symbol_idx, expr_id);
            }
            stack.push(Frame {
                block: inner_block,
                next_stmt: 0,
                scope_idx: new_scope_idx,
                func_id,
                constructor_of,
                // Numeric for body may not execute (e.g. `for i=1,0 do`).
                is_conditional: true,
            });
        }
    }

    fn build_stmt_for_in(&mut self, for_in: &ForInLoop<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, constructor_of: Option<TableIndex>, stack: &mut Vec<Frame<'a>>) {
        let mut first_expr_id = None;
        let mut second_expr_id = None;
        if let Some(expr_list) = for_in.expression_list() {
            for (i, expr) in expr_list.expressions().iter().enumerate() {
                let eid = self.lower_expression(expr, scope_idx);
                if i == 0 { first_expr_id = Some(eid); }
                if i == 1 { second_expr_id = Some(eid); }
            }
        }
        if let Some(inner_block) = for_in.block() {
            let new_scope_idx = self.ir.insert_scope(Some(scope_idx));
            self.ir.scopes[new_scope_idx.val()].is_loop = true;
            // Register scope for entire for-loop so variable names in the header resolve
            let br = for_in.syntax().text_range();
            self.ir.block_scopes.push((u32::from(br.start()), u32::from(br.end()), new_scope_idx));
            if let Some(name_list) = for_in.name_list() {
                let node = DefNode::from_node(for_in.syntax());
                for (i, name) in name_list.names().iter().enumerate() {
                    let sym_idx = self.ir.insert_symbol(SymbolIdentifier::Name(name.clone()), new_scope_idx, node);
                    if let Some(iter_eid) = first_expr_id {
                        let forin_expr = self.ir.push_expr(Expr::ForInVar {
                            iterator_call: iter_eid,
                            var_index: i,
                            state_expr: second_expr_id,
                        });
                        self.ir.set_type_source(sym_idx, forin_expr);
                    }
                }
            }
            stack.push(Frame {
                block: inner_block,
                next_stmt: 0,
                scope_idx: new_scope_idx,
                func_id,
                constructor_of,
                // For-in body may not execute (iterator may yield nothing).
                is_conditional: true,
            });
        }
    }

    fn build_stmt_function_definition(&mut self, func: &FunctionDefinition<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, stmt_index: usize, stack: &mut Vec<Frame<'a>>) {
        let node = DefNode::from_node(func.syntax());
        if let Some(name) = func.name() {
            let symbol_idx = if func.is_local() {
                self.ir.insert_symbol(SymbolIdentifier::Name(name), scope_idx, node)
            } else {
                self.ir.insert_or_version_symbol(SymbolIdentifier::Name(name), scope_idx, node)
            };
            let new_scope_idx = self.insert_function_definition(func, scope_idx, false);
            let func_idx = FunctionIndex(self.ir.functions.len() - 1);
            self.apply_annotations(func_idx, scope_idx, func.syntax());
            let expr_id = self.ir.push_expr(Expr::FunctionDef(func_idx));
            self.ir.set_type_source(symbol_idx, expr_id);
            if let Some(inner_block) = func.block() {
                stack.push(Frame {
                    block: inner_block,
                    next_stmt: 0,
                    scope_idx: new_scope_idx,
                    func_id: Some(func_idx),
                    constructor_of: None,
                    is_conditional: false,
                });
            }
        } else if let Some(ident) = func.identifier() {
            let mut names = ident.names();
            // Redirect _G.func definitions to top-level globals
            // (matches the LHS assignment redirect at line ~1277)
            let g_redirected = names.len() >= 2 && names[0] == "_G" && self.is_g_external(scope_idx);
            if g_redirected {
                names.remove(0);
                self.explicit_globals.insert(names[0].clone());
            }
            if names.len() == 1 {
                // Global function with Identifier wrapper: function foo()
                let name = &names[0];
                let symbol_idx = self.ir.insert_or_version_symbol(SymbolIdentifier::Name(name.clone()), scope_idx, node);
                let new_scope_idx = self.insert_function_definition(func, scope_idx, false);
                let func_idx = FunctionIndex(self.ir.functions.len() - 1);
                self.apply_annotations(func_idx, scope_idx, func.syntax());
                let expr_id = self.ir.push_expr(Expr::FunctionDef(func_idx));
                self.ir.set_type_source(symbol_idx, expr_id);
                if let Some(inner_block) = func.block() {
                    stack.push(Frame {
                        block: inner_block,
                        next_stmt: 0,
                        scope_idx: new_scope_idx,
                        func_id: Some(func_idx),
                        constructor_of: None,
                        is_conditional: false,
                    });
                }
            } else if names.len() >= 2 {
                let root_name = &names[0];
                let field_name = &names[names.len() - 1];
                let is_method = ident.is_call_to_self();
                let method_visibility = extract_annotations(func.syntax()).visibility;

                let new_scope_idx = self.insert_function_definition(func, scope_idx, is_method);
                let func_idx = FunctionIndex(self.ir.functions.len() - 1);
                // `local Derived = CreateFromMixins(Base)` + `function Derived:Init()`:
                // the function is the call's object's, which the lookups below find.
                // A deeper path (`function Derived.Handlers.OnClick()`) defines it on
                // a table the copy shares with the one it copies.
                if names.len() == 2 {
                    self.ir.name_call_object(root_name, scope_idx);
                }
                // For methods on a class, pass the class name so @return ClassName
                // is treated as @return self and class-level generics are inherited.
                // Prefer the name immediately before the method (e.g. "Widget" in
                // `function Ns.Widget:Clone()`), then walk up the chain to find a
                // class ancestor (e.g. "SmartMap" in `function SmartMap.__private:__init()`).
                let owner_class_owned: Option<String> = if is_method {
                    // Walk the field chain to find the nearest class_name.
                    // For `function Ns.Widget:Clone()`, resolves Ns → field Widget → class.
                    // For `function Foo:Bar()`, resolves Foo → class.
                    // Uses the table's actual class_name (set via @class annotation
                    // linkage) or, for fields, the @type annotation's class. Never
                    // falls back to matching variable/field names against known classes
                    // — the name is meaningless; only the declared type matters.
                    //
                    // Note: find_method_receiver_table relies on type_source being set,
                    // which requires the root symbol's assignment to appear before
                    // this function definition in source order.
                    let mut owner_class: Option<String> = None;
                    let mut current_ti = self.ir.find_method_receiver_table(&names[0], scope_idx);
                    // When advancing through fields, if the field at position i+1
                    // has an @type annotation pointing to a class table, record
                    // that class name here. It is consumed via `.take()` at the
                    // next iteration (position i+1) as a fallback when the raw
                    // table has no class_name (e.g. `ns.Field = {} ---@type SomeClass`).
                    let mut field_ann_class: Option<String> = None;
                    for i in 0..names.len() - 1 {
                        let class_at_pos = current_ti
                            .and_then(|ti| self.table(ti).class_name.clone())
                            .or_else(|| field_ann_class.take());
                        if class_at_pos.is_some() {
                            owner_class = class_at_pos;
                        }
                        // Advance to the next field for multi-part paths.
                        if i < names.len() - 2 {
                            if let Some(ti) = current_ti {
                                if let Some(field) = self.ir.get_field(ti, &names[i + 1]) {
                                    // Check if the field's annotation points to a class table.
                                    // Unwrap unions/intersections to handle nullable types
                                    // like `ClassName?` (which resolve to Union([Table, Nil])).
                                    field_ann_class = field.annotation.as_ref().and_then(|ann| {
                                        Self::extract_class_from_type(self, ann)
                                    });
                                    let field_expr = field.expr;
                                    current_ti = self.ir.find_written_table(field_expr);
                                } else {
                                    current_ti = None;
                                }
                            } else {
                                current_ti = None;
                            }
                        }
                    }
                    owner_class
                } else {
                    None
                };
                let method = self.method_class(&names, scope_idx).map(|class| MethodOf { class, name: field_name.as_str(), on_value: false });
                self.apply_annotations_with_owner(func_idx, scope_idx, func.syntax(), owner_class_owned.as_deref(), method);
                let func_def_expr = self.ir.push_expr(Expr::FunctionDef(func_idx));
                // The definition is a write of the field, as the workspace sees it
                // where the scan doesn't type the function (a slot its file's harvest
                // types): inside a function, or through a local bound to a global.
                self.record_target_value(ident, func_def_expr, false, None);

                // Mark root symbol as referenced (e.g. `Container` in `function Container:Foo()`)
                if let Some(root_sym_idx) = self.get_symbol(&SymbolIdentifier::Name(root_name.clone()), scope_idx) {
                    self.referenced_symbols.insert(root_sym_idx);

                    // Give `self` a type pointing to the table
                    if is_method {
                        let self_sym_idx = self.ir.functions[func_idx.val()].args[0];
                        let ver_idx = self.ir.version_for_scope(root_sym_idx, scope_idx);
                        let mut self_expr = self.ir.push_expr(Expr::SymbolRef(root_sym_idx, ver_idx));
                        // Walk intermediate chain: for `function A.B:C()`,
                        // self should be A.B, not A.
                        // Skip @accessor intermediates so that
                        // `function Widget.__private:Init()` gives self = Widget.
                        let mut current_table = self.ir.find_method_receiver_table(root_name, scope_idx);
                        for intermediate in &names[1..names.len()-1] {
                            if let Some(ti) = current_table {
                                // Transparent `@accessor` (e.g. `Widget.__private`):
                                // `self` stays the base class.
                                if self.ir.get_accessor(ti, intermediate.as_str()).is_some() {
                                    continue;
                                }
                                // Unknown intermediate with no field/accessor: treat as
                                // transparent passthrough so `self` stays the base class.
                                // Covers access-modifier intermediates (`__private`/
                                // `__protected`) whose @accessor declaration isn't in the
                                // scanned workspace.
                                if self.ir.get_field(ti, intermediate).is_none() {
                                    continue;
                                }
                            }
                            self_expr = self.ir.push_expr(Expr::FieldAccess {
                                table: self_expr,
                                field: intermediate.clone(),
                                field_range: None,
                            });
                            // Advance current_table so accessor checks on later
                            // intermediates use the correct table (mirrors the
                            // field-registration walk below).
                            current_table = current_table.and_then(|ti| {
                                self.ir.get_field(ti, intermediate)
                                    .and_then(|f| self.ir.find_written_table(f.expr))
                            });
                        }
                        self.ir.set_type_source(self_sym_idx, self_expr);
                    }
                }

                // Record as field on the table, walking intermediate names for 3+ level paths
                if let Some(mut table_idx) = self.ir.find_method_receiver_table(root_name, scope_idx) {
                    let mut resolved = true;
                    let mut accessor_visibility: Option<Visibility> = None;
                    let intermediates = &names[1..names.len() - 1];
                    for (i, intermediate) in intermediates.iter().enumerate() {
                        // Check for transparent @accessor on the current table
                        if let Some(vis) = self.ir.get_accessor(table_idx, intermediate.as_str()) {
                            accessor_visibility = Some(vis);
                            continue;
                        }
                        if let Some(field) = self.ir.get_field(table_idx, intermediate) {
                            let field_expr = field.expr;
                            let last_write = field.extra_exprs.last().copied().unwrap_or(field_expr);
                            let annotated = field.annotation.is_some();
                            if let Some(sub_idx) = self.ir.find_written_table(field_expr) {
                                table_idx = sub_idx;
                            } else if i + 1 == intermediates.len()
                                && !annotated
                                && !last_write.is_external()
                                && let Some(object) = self.ir.call_object_table(last_write)
                            {
                                // `R.f = Call()`: the method belongs to the call's object.
                                table_idx = object;
                            } else {
                                resolved = false;
                                break;
                            }
                        } else {
                            // Unknown intermediate: don't register method on root
                            // table — it lives on the intermediate, not the root.
                            resolved = false;
                            break;
                        }
                    }
                    if resolved {
                        let final_visibility = accessor_visibility.unwrap_or(method_visibility);
                        let method_def_range = ident.syntax().text_range();
                        let existing_field = self.ir.get_field(table_idx, field_name);
                        let field_existed = existing_field.is_some();
                        let had_annotation = existing_field.is_some_and(|f| f.annotation.is_some());
                        let field_lateinit = existing_field.is_some_and(|f| f.lateinit);
                        let fi = FieldInfo {
                            expr: func_def_expr,
                            visibility: final_visibility,
                            annotation: None,
                            annotation_text: None,
        annotation_type_raw: None,
        lateinit: false,
                            extra_exprs: Vec::new(),
                            def_range: Some((u32::from(method_def_range.start()), u32::from(method_def_range.end()))),
                            flavor_guard: 0,
                            description: None,
                            from_scan: false,
                        };
                        // Defined in a function, it may be on an object whose class is only
                        // known later (`local self = setmetatable({}, Class)`).
                        if self.define_function_field(table_idx, &names, scope_idx, fi, false) || func_id.is_some() {
                            self.record_function_write(&names, scope_idx, func_def_expr);
                        }
                        let func_r = func.syntax().text_range();
                        let root_sym = self.ir.get_symbol(&SymbolIdentifier::Name(root_name.to_string()), scope_idx);
                        self.ir.field_assignments.push(FieldAssignment {
                            table_idx, root_name: root_name.clone(), root_symbol: root_sym,
                            field_name: field_name.clone(),
                            actual_expr: func_def_expr,
                            scope_idx, block_stmt_index: stmt_index as u32,
                            ident_start: u32::from(method_def_range.start()), ident_end: u32::from(method_def_range.end()),
                            expr_start: u32::from(func_r.start()), expr_end: u32::from(func_r.end()),
                            field_existed_at_build: field_existed,
                            had_annotation_at_build: had_annotation,
                            lateinit: field_lateinit,
                            in_constructor: false,
                            in_function: func_id.is_some(),
                            is_method_def: true,
                        });
                    }
                } else if names.len() == 2 {
                    let r = ident.syntax().text_range();
                    let func_r = func.syntax().text_range();
                    let receiver_version = self.deferred_receiver_version(root_name, scope_idx);
                    self.deferred_field_assignments.push(DeferredFieldAssignment {
                        root_name: root_name.clone(),
                        field_name: field_name.clone(),
                        expr_id: func_def_expr,
                        scope_idx,
                        block_stmt_index: stmt_index as u32,
                        ident_start: u32::from(r.start()),
                        ident_end: u32::from(r.end()),
                        inline_annotation: None,
                        inline_annotation_text: None,
                        inline_type_raw: None,
                        inline_is_lateinit: false,
                        expr_start: u32::from(func_r.start()),
                        expr_end: u32::from(func_r.end()),
                        is_method_def: is_method,
                        receiver_version,
                        bracket_key: false,
                        in_function: func_id.is_some(),
                    });
                    self.record_function_write(&names, scope_idx, func_def_expr);
                }

                if let Some(inner_block) = func.block() {
                    // Detect constructor methods: either annotated with @constructor
                    // or overriding a constructor inherited from a parent class
                    let is_constructor = if is_method {
                        if self.ir.functions[func_idx.val()].constructor {
                            // Explicitly annotated — also register on the table
                            if let Some(table_idx) = self.ir.find_method_receiver_table(root_name, scope_idx) {
                                if !table_idx.is_external() {
                                    self.ir.tables[table_idx.val()].constructors.insert(field_name.clone());
                                }
                                Some(table_idx)
                            } else { None }
                        } else if let Some(table_idx) = self.ir.find_method_receiver_table(root_name, scope_idx) {
                            // Check if this method name is a constructor on this table,
                            // inherited from a parent class, or globally declared via
                            // @constructor on any class (e.g. Class<S> declares __init)
                            if self.table(table_idx).constructors.contains(field_name.as_str())
                                || self.table(table_idx).parent_classes.iter().any(|&pi| {
                                    self.table(pi).constructors.contains(field_name.as_str())
                                })
                                || self.ir.ext.constructor_method_names.contains(field_name.as_str())
                                || self.ir.tables.iter().any(|t| t.constructors.contains(field_name.as_str()))
                            {
                                Some(table_idx)
                            } else { None }
                        } else { None }
                    } else { None };
                    if is_constructor.is_some() && !self.ir.functions[func_idx.val()].constructor {
                        self.inherited_constructors.insert(func_idx);
                    }
                    stack.push(Frame {
                        block: inner_block,
                        next_stmt: 0,
                        scope_idx: new_scope_idx,
                        func_id: Some(func_idx),
                        constructor_of: is_constructor,
                        is_conditional: false,
                    });
                }
            }
        }
    }

    fn build_stmt_return(&mut self, ret: &Return<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>) {
        if let Some(func_id) = func_id {
            self.functions_with_returns.insert(func_id);

            let expr_count = ret.expression_list()
                .map(|el| el.expressions().len())
                .unwrap_or(0);
            // Bare `return` (no expressions) contributes an implicit
            // nil at every return slot. Record it so the inferred
            // return type can union in nil when there are no
            // `@return` annotations.
            if expr_count == 0 {
                self.ir.functions[func_id.val()].implicit_nil_return = true;
            }
            let expected_count = self.ir.functions[func_id.val()].return_annotations.len();

            if let Some(expr_list) = ret.expression_list() {
                let node = DefNode::from_node(ret.syntax());
                let expressions = expr_list.expressions();
                let mut last_call = None;
                for (index, expr) in expressions.iter().enumerate() {
                    let (expr_id, original_expr_id) = self.lower_expression_with_original(expr, scope_idx);
                    last_call = Some(original_expr_id.unwrap_or(expr_id));
                    let symbol_idx = self.ir.insert_symbol(SymbolIdentifier::FunctionRet(func_id, index), scope_idx, node);
                    // When @as overrides the return expression, preserve the
                    // pre-cast SymbolRef in original_type_source so the
                    // pass-through detection can trace back to the callee.
                    if let Some(orig) = original_expr_id {
                        self.ir.set_type_source(symbol_idx, orig);
                    }
                    self.ir.set_type_source(symbol_idx, expr_id);
                    let func = self.ir.functions.get_mut(func_id.val()).unwrap();
                    if !func.rets.contains(&symbol_idx) {
                        func.rets.push(symbol_idx);
                    }
                }
                // Expand multi-return: when the last expression is a function
                // call or varargs, it can fill additional return slots beyond
                // the explicit expression count.
                if expressions.len() < expected_count {
                    if let Some(Expression::FunctionCall(call)) = expressions.last() {
                        for index in expressions.len()..expected_count {
                            let ret_index = index - (expressions.len() - 1);
                            let expr_id = last_call.and_then(|id| self.call_return_slot(id, ret_index))
                                .unwrap_or_else(|| self.lower_function_call(call, scope_idx, ret_index, false));
                            let symbol_idx = self.ir.insert_symbol(SymbolIdentifier::FunctionRet(func_id, index), scope_idx, node);
                            self.ir.set_type_source(symbol_idx, expr_id);
                            let func = self.ir.functions.get_mut(func_id.val()).unwrap();
                            if !func.rets.contains(&symbol_idx) {
                                func.rets.push(symbol_idx);
                            }
                        }
                    } else if matches!(expressions.last(), Some(Expression::VarArgs(_))) {
                        for index in expressions.len()..expected_count {
                            let ret_index = index - (expressions.len() - 1);
                            let expr_id = self.ir.push_expr(Expr::VarArgs(ret_index, false));
                            self.ir.varargs_scope.insert(expr_id, scope_idx);
                            let symbol_idx = self.ir.insert_symbol(SymbolIdentifier::FunctionRet(func_id, index), scope_idx, node);
                            self.ir.set_type_source(symbol_idx, expr_id);
                            let func = self.ir.functions.get_mut(func_id.val()).unwrap();
                            if !func.rets.contains(&symbol_idx) {
                                func.rets.push(symbol_idx);
                            }
                        }
                    }
                }
            }
        } else if let Some(expr_list) = ret.expression_list() {
            // File-level return: lower expressions so that inline
            // function definitions, table constructors, etc. produce
            // symbols and scopes.
            let node = DefNode::from_node(ret.syntax());
            let annotations = extract_annotations(ret.syntax());
            let expressions = expr_list.expressions();
            for (index, expr) in expressions.iter().enumerate() {
                let expr_id = self.lower_expression(expr, scope_idx);
                // Apply @type annotation to the first return expression
                if index == 0 {
                    let inline_at = annotations.var_type.clone()
                        .or_else(|| Self::extract_inline_type(expr.syntax()))
                        .or_else(|| {
                            if let Expression::TableConstructor(tc) = expr {
                                Self::extract_table_constructor_type(tc.syntax())
                            } else {
                                None
                            }
                        });
                    if let Some(ref at) = inline_at
                        && let Some(vt) = self.resolve_declared_annotation_gen(at, &[]) {
                        let sym_idx = self.ir.insert_symbol(
                            SymbolIdentifier::FileReturn, scope_idx, node,
                        );
                        // First call stores expr_id as type_source; the second
                        // call promotes it to original_type_source and sets
                        // the annotation literal as the new type_source.
                        // assign_type_mismatch compares original vs annotated.
                        self.ir.set_type_source(sym_idx, expr_id);
                        let ann_expr = self.ir.push_expr(Expr::Literal(vt.clone()));
                        self.ir.set_type_source(sym_idx, ann_expr);
                        self.ir.symbol_type_annotations.insert(sym_idx, vt);
                    }
                }
            }
        }
    }

    /// Version of `root_name` current at this point in the build. Because build
    /// walks statements top-down, later reassignments of the symbol (e.g. a branch
    /// `Mixin(frame, M)` after `frame.field = ...`) don't exist yet, so this
    /// captures the receiver version at the *write site* — which a resolve-time
    /// `version_for_scope` (returning the latest in-scope version) would not. Used
    /// by deferred field assignments. Falls back to version 0 if the symbol is
    /// not yet bound.
    fn deferred_receiver_version(&self, root_name: &str, scope_idx: ScopeIndex) -> usize {
        self.ir
            .get_symbol(&SymbolIdentifier::Name(root_name.to_string()), scope_idx)
            .map(|s| self.ir.version_for_scope(s, scope_idx))
            .unwrap_or(0)
    }

    fn build_stmt_assign(&mut self, assign: &Assign<'a>, scope_idx: ScopeIndex, func_id: Option<FunctionIndex>, constructor_of: Option<TableIndex>, stmt_index: usize, stack: &mut Vec<Frame<'a>>) {
        let node = DefNode::from_node(assign.syntax());
        let assign_annotations = extract_annotations(assign.syntax());
        let assign_flavor_guard = assign_annotations.flavor_guard;
        let mut trailing_types = crate::annotations::annotation_scanning::extract_trailing_types(assign.syntax());
        if trailing_types.len() < 2 {
            trailing_types.clear();
        }
        let ctx = AssignCtx {
            assign,
            scope_idx,
            func_id,
            constructor_of,
            stmt_index,
            node,
            annotations: &assign_annotations,
            trailing_types: &trailing_types,
            flavor_guard: assign_flavor_guard,
            is_conditional: self.stmt_is_conditional,
        };
        if let Some(var_list) = assign.variable_list() {
            let identifiers = var_list.identifiers();
            let expressions = assign
                .expression_list()
                .map(|el| el.expressions())
                .unwrap_or_default();
            // Collect multi-return siblings for return-only overload narrowing
            let mut multi_return_group = MultiReturnGroup::default();

            // Cache the FunctionCall expr from the last RHS expression so that
            // subsequent LHS identifiers (multi-return) can reuse its pre-lowered
            // args. Without this, lower_function_call re-lowers the arguments
            // and picks up post-assignment symbol versions, causing false
            // type-mismatch diagnostics when LHS variables appear in the args.
            let mut cached_multi_ret_call: Option<ExprId> = None;

            for (index, ident) in identifiers.iter().enumerate() {
                let mut names = ident.names();
                // Lower bracket index expressions on the LHS (e.g. t[x] = v,
                // info[part].width = w, global.tbl[k1][k2] = v)
                // Recursively walk the entire Identifier subtree to find
                // Expression nodes (bracket keys) at any nesting depth.
                {
                    let mut id_stack: Vec<SyntaxNode<'_>> = vec![ident.syntax()];
                    while let Some(node) = id_stack.pop() {
                        // For BracketAccess nodes, find the key
                        // expression after the `[` token.
                        let mut seen_bracket = false;
                        for child_nt in node.children_with_tokens() {
                            match child_nt {
                                NodeOrToken::Token(t) if t.kind() == SyntaxKind::LeftSquareBracket => {
                                    seen_bracket = true;
                                }
                                NodeOrToken::Node(child) => {
                                    if seen_bracket {
                                        // Parser2: key expression directly after `[`
                                        let key_range = child.text_range();
                                        if let Some(expr) = Expression::cast(child) {
                                            let key_id = self.lower_expression(&expr, scope_idx);
                                            // Track bracket-index site for nil-index diagnostic.
                                            self.ir.bracket_index_sites.push((key_id, u32::from(key_range.start()), u32::from(key_range.end())));
                                            seen_bracket = false; // only take one expression per bracket pair
                                        }
                                    } else if child.kind().is_identifier() {
                                        id_stack.push(child);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    // Find the root name by walking down the Identifier chain
                    let mut cur = ident.syntax();
                    loop {
                        let name = cur.children_with_tokens().find_map(|c| {
                            if let NodeOrToken::Token(t) = c
                                && t.kind() == SyntaxKind::Name { return Some(t.text().to_string()); }
                            None
                        });
                        if let Some(name) = name {
                            if let Some(sym_idx) = self.get_symbol(&SymbolIdentifier::Name(name), scope_idx) {
                                self.referenced_symbols.insert(sym_idx);
                            }
                            break;
                        }
                        let children: Vec<SyntaxNode<'_>> = cur.children().collect();
                        if let Some(child) = children.into_iter().find(|c| c.kind() .is_identifier()) {
                            cur = child;
                        } else {
                            break;
                        }
                    }
                }
                // Detect _G[key] or _G.field on LHS — redirect to global assignment.
                // _G["foo"] = v → treat as `foo = v` (string literal key)
                // _G[var] = v   → silently allow (dynamic key, no diagnostics)
                // _G.field = v  → treat as `field = v`
                let mut g_redirected = false;
                // Byte range of the redirected field-name token (`X` in `_G.X`), so
                // the resulting global's def points at `X` rather than the whole
                // `_G.X = ...` statement (which starts at `_G`). `None` for bare writes.
                let mut g_redirect_name_range: Option<(u32, u32)> = None;
                if names.first().map(|s| s.as_str()) == Some("_G") && self.is_g_external(scope_idx) {
                    let ident_kind = ident.syntax().kind();
                    if ident_kind == SyntaxKind::BracketAccess {
                        if let Some(key_str) = crate::ast::extract_bracket_string_key(ident.syntax()) {
                            names = vec![key_str];
                            g_redirected = true;
                        } else {
                            // Dynamic key — just lower RHS, no diagnostics
                            if let Some(expr) = expressions.get(index) {
                                self.lower_expression(expr, scope_idx);
                            }
                            continue;
                        }
                    } else if ident_kind == SyntaxKind::DotAccess && names.len() == 2 {
                        let field_name = names.remove(1);
                        g_redirect_name_range = ident.syntax().descendants_with_tokens()
                            .filter_map(|c| match c {
                                NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => {
                                    let r = t.text_range();
                                    Some((u32::from(r.start()), u32::from(r.end())))
                                }
                                _ => None,
                            })
                            .last();
                        names = vec![field_name];
                        g_redirected = true;
                    }
                }
                if g_redirected {
                    self.explicit_globals.insert(names[0].clone());
                }
                // When names is empty (complex LHS with nested Identifiers
                // e.g. info[part].width, settings.profs[name].link), the LHS
                // contains a call (e.g. obj:Method().field = val), or the LHS
                // writes a field/index through a parenthesized/prefix-expression
                // base (e.g. `(A or B).field = v`, which collapses to the bare
                // trailing name and would otherwise be mistaken for a global),
                // lower the RHS expression directly and skip the normal handler.
                if (names.is_empty() && ident.syntax().children().any(|c| c.kind().is_identifier()))
                    || ident.contains_call()
                    || ident.has_prefix_expr_base()
                {
                    if let Some(expr) = expressions.get(index) {
                        self.lower_expression(expr, scope_idx);
                    }
                    continue;
                }
                if !names.is_empty() {
                    let expression = expressions.get(index);
                    let target = AssignTarget {
                        ident: *ident,
                        names: &names,
                        index,
                        expression,
                        expressions: &expressions,
                        identifiers_len: identifiers.len(),
                    };

                    if names.len() > 1 {
                        self.build_assign_field_write(ctx, target, stack, &mut cached_multi_ret_call);
                    } else if ident.is_indexed_expression() && !g_redirected {
                        self.build_assign_bracket_index(ctx, target, &mut cached_multi_ret_call);
                    } else {
                        // For a `_G.X` redirect, point the symbol's def range at the
                        // `X` name token (keeping the assign node_id so annotation
                        // diagnostics still resolve the statement).
                        let simple_ctx = match g_redirect_name_range {
                            Some((s, e)) => AssignCtx {
                                node: DefNode { start: s, end: e, node_id: ctx.node.node_id },
                                ..ctx
                            },
                            None => ctx,
                        };
                        self.build_assign_simple(simple_ctx, target, stack, &mut multi_return_group, &mut cached_multi_ret_call);
                    }
                } else if ident.is_indexed_expression() {
                    // Bracket-indexed assignment with no direct name tokens
                    // (e.g. tbl[1] = expr): still lower the RHS so that
                    // symbol references are marked as used.
                    if let Some(expr) = expressions.get(index) {
                        self.lower_expression(expr, scope_idx);
                    }
                }
            }

            // Register multi-return sibling groups (2+ returns from same call)
            if multi_return_group.members.len() >= 2 {
                for &(_, sym_idx) in &multi_return_group.members {
                    self.multi_return_siblings.insert(sym_idx, multi_return_group.clone());
                }
            }
        }
    }

    /// Handle a dotted/field-or-index assignment target (`t.x = expr`,
    /// `self._data[k] = v`, `ns.sub.field = expr`): records nil-check sites,
    /// dispatches by RHS kind (method def / value / multi-return), and applies
    /// post-assignment field narrowing.
    fn build_assign_field_write(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: AssignTarget<'a, '_>,
        stack: &mut Vec<Frame<'a>>,
        cached_multi_ret_call: &mut Option<ExprId>,
    ) {
        let AssignCtx { scope_idx, .. } = ctx;
        let AssignTarget { ident, names, index, expression, expressions, .. } = target;
        let root_name = &names[0];

        // Record nil-check site for the root symbol
        if let Some(sym_idx) = self.get_symbol(&SymbolIdentifier::Name(root_name.clone()), scope_idx) {
            self.referenced_symbols.insert(sym_idx);
            let version = self.ir.version_for_scope(sym_idx, scope_idx);
            let sym_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, version));
            let root_token = ident.syntax().descendants_with_tokens()
                .find_map(|c| c.into_token().filter(|t| t.kind() == SyntaxKind::Name));
            if let Some(root_token) = root_token {
                self.ir.write_root_versions.entry(u32::from(root_token.text_range().start())).or_insert(version);
            }
            // Use the field name token's range for the diagnostic.
            // For parser2's DotAccess, the field Name token comes after Dot;
            // for old flat Identifier, it's the second Name token.
            let field_token = {
                let mut seen_dot = false;
                ident.syntax().children_with_tokens().find_map(|c| {
                    match &c {
                        NodeOrToken::Token(t) if t.kind() == SyntaxKind::Dot => { seen_dot = true; None }
                        NodeOrToken::Token(t) if seen_dot && t.kind() == SyntaxKind::Name => Some(*t),
                        _ => None,
                    }
                })
            };
            if let Some(field_token) = field_token {
                let r = field_token.text_range();
                self.ir.assign_nil_check_bases.push((sym_ref, u32::from(r.start()), u32::from(r.end())));
            }
        }

        // Bracket-indexed field assignment (e.g. self._data[idx] = val):
        // the assignment targets an element of the field, not the field
        // itself. Lower the RHS for side effects but skip field type
        // modification, inject-field checks, and field_assignment_sites.
        // A string-literal key (`t["a"] = v`; `names` ends with `a`) is the
        // field write `t.a = v`, unless it writes a map or array element.
        if ident.has_non_string_bracket_in_chain()
            || (ident.is_indexed_expression() && self.bracket_write_is_element(names, scope_idx))
        {
            self.build_field_indexed_write(ctx, target, cached_multi_ret_call);
            return;
        }
        // The nil-check site above needs a `.`; keep the bracket form's own.
        if ident.is_indexed_expression() {
            self.record_indexed_write_sites(ident, names, scope_idx);
        }

        // RHS expression id for assignment-based field narrowing
        // (recorded after the branches below). Each branch sets this
        // when it produces a value-bearing IR expression.
        let mut narrow_rhs_expr_id: Option<crate::types::ExprId> = None;
        // The type an author annotation gives the write, where it resolves.
        let mut declared = None;
        if let Some(Expression::Function(func)) = expression {
            self.build_field_method_def(ctx, target, func, stack, &mut narrow_rhs_expr_id);
        } else if let Some(expr) = expression {
            declared = self.build_field_value(ctx, target, expr, cached_multi_ret_call, &mut narrow_rhs_expr_id);
        } else if index >= expressions.len() {
            declared = self.build_field_later_value(ctx, target, *cached_multi_ret_call, &mut narrow_rhs_expr_id);
        }
        // Narrow the field after assignment so subsequent
        // accesses don't warn about nil. The narrowing is
        // conditional on the RHS resolving to non-nil —
        // `Expr::AssignNarrow` strips nil only when the recorded
        // RHS resolves to a non-nil type, so a `nil` write still
        // replaces an earlier narrowing. Without the RHS expr id
        // (rare branches with no produced IR), no narrowing.
        self.invalidate_and_field_derivations(names, scope_idx);
        if let Some(rhs_id) = narrow_rhs_expr_id {
            self.record_target_value(ident, rhs_id, Self::write_is_annotated(&ctx, &target), declared);
            self.ir.field_write_targets.push((scope_idx, names.to_vec()));
            self.record_field_assignment_narrow_rhs(names, scope_idx, rhs_id);
        }
    }

    /// Record `value` as what the assignment target `ident` is written
    /// (`Ir::target_values`), or that an author annotation types it, with the type
    /// it gives the write (`declared`, `Ir::annotated_targets`), by the start of its
    /// last name, or of the string key naming the field of a bracket target
    /// (`t["f"]`), a write of `f` too.
    fn record_target_value(&mut self, ident: Identifier<'a>, value: ExprId, annotated: bool, declared: Option<ValueType>) {
        let start = if ident.is_indexed_expression() {
            let node = ident.syntax();
            crate::ast::extract_bracket_string_key(node).and_then(|_| {
                let mut in_brackets = false;
                node.children_with_tokens().find_map(|c| match c {
                    NodeOrToken::Token(t) if t.kind() == SyntaxKind::LeftSquareBracket => {
                        in_brackets = true;
                        None
                    }
                    NodeOrToken::Node(key) if in_brackets => Some(u32::from(key.text_range().start())),
                    _ => None,
                })
            })
        } else {
            ident.syntax().descendants_with_tokens().filter_map(|c| match c {
                NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => Some(u32::from(t.text_range().start())),
                _ => None,
            }).last()
        };
        if let Some(start) = start {
            if annotated {
                self.ir.annotated_targets.insert(start, declared);
            } else {
                self.ir.target_values.insert(start, value);
                if !ident.is_indexed_expression() {
                    self.ir.mark_self_reads(&ident.names(), value);
                }
            }
        }
    }

    /// The author's `---@type` for the value `target` is written: after the value, or at
    /// the target's place in a trailing `---@type T1, T2`, heading a table constructor,
    /// or on the line before.
    fn written_type_annotation(ctx: &AssignCtx<'a, '_>, target: &AssignTarget<'a, '_>) -> Option<AnnotationType> {
        let trailing = if ctx.trailing_types.is_empty() {
            target.expression.and_then(|expr| Self::extract_inline_type(expr.syntax()))
        } else {
            ctx.trailing_types.get(target.index).cloned()
        };
        trailing
            .or_else(|| match target.expression {
                Some(Expression::TableConstructor(tc)) => Self::extract_table_constructor_type(tc.syntax()),
                _ => None,
            })
            .or_else(|| ctx.annotations.var_type_at(target.index).cloned())
    }

    /// Whether `at` is `table`, or that and nil.
    fn is_bare_table(at: &AnnotationType) -> bool {
        match at {
            AnnotationType::Simple(name) => name == "table",
            AnnotationType::NonNil(inner) => Self::is_bare_table(inner),
            AnnotationType::Union(members) => {
                members.iter().all(|m| Self::is_bare_table(m) || matches!(m, AnnotationType::Simple(name) if name == "nil"))
            }
            _ => false,
        }
    }

    /// Whether an author annotation types the value `target` is written, as
    /// `build_field_value` reads one: a `---@class`/`---@enum` or `---@type` on the
    /// statement, one after the value, or one heading a table constructor.
    fn write_is_annotated(ctx: &AssignCtx<'a, '_>, target: &AssignTarget<'a, '_>) -> bool {
        let inline = || match target.expression {
            _ if !ctx.trailing_types.is_empty() => ctx.trailing_types.get(target.index).is_some(),
            Some(expr) => Self::extract_inline_type(expr.syntax()).is_some()
                || matches!(expr, Expression::TableConstructor(tc) if Self::extract_table_constructor_type(tc.syntax()).is_some()),
            None => false,
        };
        ctx.annotations.class.is_some() || ctx.annotations.var_type_at(target.index).is_some() || inline()
    }

    /// Lower a bracket-indexed field assignment (`self._data[k] = v`): the write
    /// targets an element of the field, so the RHS is lowered for side effects and
    /// bracket table/key sites are recorded, without modifying the field's type.
    fn build_field_indexed_write(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: AssignTarget<'a, '_>,
        cached_multi_ret_call: &mut Option<ExprId>,
    ) {
        let AssignCtx { scope_idx, .. } = ctx;
        let AssignTarget { ident, names, .. } = target;
        // The field holding the element (`t.f` in `t.f[k] = v`) is read here.
        if names.len() >= 2 {
            self.ir.field_write_targets.push((scope_idx, names.to_vec()));
        }
        if let Some(expr_id) = self.lower_element_value(ctx, &target, cached_multi_ret_call) {
            self.record_field_element_write(&ctx, &target, expr_id);
        }
        self.record_indexed_write_sites(ident, names, scope_idx);
    }

    /// Record `a.b[key] = value` as an element write into the table `a.b` holds,
    /// found when the fixpoint starts (`Ir::deferred_element_writes`): a list or
    /// map built in a field (`self.items[#self.items + 1] = v`).
    fn record_field_element_write(
        &mut self,
        ctx: &AssignCtx<'a, '_>,
        target: &AssignTarget<'a, '_>,
        value: ExprId,
    ) {
        let node = target.ident.syntax();
        if node.kind() == SyntaxKind::BracketAccess
            && let Some(key) = self.target_key(node)
            && let Some(table) = node.children().next().and_then(|base| self.field_chain_expr(base, ctx.scope_idx))
        {
            self.ir.deferred_element_writes.push((table, key, value));
        }
        self.record_named_element_write(ctx, target, value);
    }

    /// Record the write `t.name = value` or `t[key] = value`, an element write where `t`
    /// is a map or list, reading `t` anew.
    fn record_named_element_write(
        &mut self,
        ctx: &AssignCtx<'a, '_>,
        target: &AssignTarget<'a, '_>,
        value: ExprId,
    ) {
        let node = target.ident.syntax();
        let (key, key_range) = match node.kind() {
            SyntaxKind::BracketAccess => {
                let (Some(key), Some(key_node)) = (self.target_key(node), node.children().nth(1)) else { return };
                (key, trimmed_range(key_node))
            }
            SyntaxKind::DotAccess => {
                let Some(name) = node.children_with_tokens()
                    .filter_map(|c| c.into_token())
                    .filter(|t| t.kind() == SyntaxKind::Name)
                    .last()
                else {
                    return;
                };
                let key = self.ir.push_expr(Expr::Literal(ValueType::String(Some(name.text().to_string()))));
                (key, (u32::from(name.text_range().start()), u32::from(name.text_range().end())))
            }
            _ => return,
        };
        if let Some(table) = node.children().next().and_then(|base| self.field_chain_expr(base, ctx.scope_idx)) {
            self.record_element_write_site(ctx, target, (table, key, value), key_range);
        }
    }

    /// The source of what `target` is written: its expression, or the last one giving it a
    /// further value (`a, b = f()`).
    fn written_range(target: &AssignTarget<'a, '_>) -> (u32, u32) {
        let expr = target.expression.or(target.expressions.last());
        trimmed_range(expr.map_or(target.ident.syntax(), |expr| expr.syntax()))
    }

    /// Lower the value written to the element `target`: its expression, or a further
    /// return value of the last one's call (`t[1], t[2] = f()`).
    fn lower_element_value(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: &AssignTarget<'a, '_>,
        cached_multi_ret_call: &mut Option<ExprId>,
    ) -> Option<ExprId> {
        let AssignCtx { scope_idx, .. } = ctx;
        let AssignTarget { index, expressions, identifiers_len, .. } = *target;
        let Some(expr) = target.expression else {
            return self.later_value(ctx, expressions, index, *cached_multi_ret_call);
        };
        let expr_id = self.lower_expression(expr, scope_idx);
        // Cache for multi-return if applicable
        if index == expressions.len() - 1 && identifiers_len > expressions.len()
            && matches!(self.ir.expr(expr_id), Expr::FunctionCall { .. }) {
                *cached_multi_ret_call = Some(expr_id);
            }
        Some(expr_id)
    }

    /// Record the write of `value` to `target`, the element of `table` under `key`.
    fn record_element_write_site(
        &mut self,
        ctx: &AssignCtx<'a, '_>,
        target: &AssignTarget<'a, '_>,
        (table, key, value): (ExprId, ExprId, ExprId),
        key_range: (u32, u32),
    ) {
        let Some(base) = target.ident.syntax().children().next() else { return };
        self.ir.element_write_sites.push(ElementWriteSite {
            table,
            key,
            value,
            value_annotated: Self::write_is_annotated(ctx, target),
            table_range: trimmed_range(base),
            key_range,
            value_range: Self::written_range(target),
        });
    }

    /// The key of the bracket access `node` in a write's target, which was lowered with
    /// the rest of the target's keys.
    fn target_key(&self, node: SyntaxNode<'a>) -> Option<ExprId> {
        let r = node.children().nth(1)?.text_range();
        let range = (u32::from(r.start()), u32::from(r.end()));
        self.ir.bracket_index_sites.iter().rev().find(|&&(_, s, e)| (s, e) == range).map(|&(key, _, _)| key)
    }

    /// Record `value`, a function or what may hold one, assigned to the field `ident`
    /// names, whose table may declare its type (`type_declared_function_params`).
    fn record_declared_function_write(&mut self, ident: Identifier<'a>, value: ExprId, scope_idx: ScopeIndex) {
        if ident.has_prefix_expr_base() || ident.calls_anything() { return; }
        let names = ident.names();
        if let Some(table) = ident.syntax().children().next().and_then(|base| self.field_chain_expr(base, scope_idx)) {
            let field = if ident.has_non_string_bracket_tail() { None } else { names.last().cloned() };
            self.function_writes.push(super::declared_functions::FunctionWrite { table, field, value });
        }
    }

    /// The read of a write target's `a.b.c` or `a.b[k]` chain, built without recording a
    /// field access site.
    fn field_chain_expr(&mut self, node: SyntaxNode<'a>, scope_idx: ScopeIndex) -> Option<ExprId> {
        if node.kind() == SyntaxKind::BracketAccess {
            let key = self.target_key(node)?;
            let table = ensure_sufficient_stack(|| self.field_chain_expr(node.children().next()?, scope_idx))?;
            let literal_key = crate::ast::extract_bracket_literal_key(node);
            return Some(self.ir.push_expr(Expr::BracketIndex { table, key, literal_key }));
        }
        let name = node.children_with_tokens()
            .filter_map(|c| c.into_token())
            .filter(|t| t.kind() == SyntaxKind::Name)
            .last()?
            .text()
            .to_string();
        match node.kind() {
            SyntaxKind::NameRef => {
                let sym_idx = self.get_symbol(&SymbolIdentifier::Name(name), scope_idx)?;
                Some(self.ir.push_expr(Expr::SymbolRef(sym_idx, self.ir.version_for_scope(sym_idx, scope_idx))))
            }
            SyntaxKind::DotAccess => {
                let table = ensure_sufficient_stack(|| self.field_chain_expr(node.children().next()?, scope_idx))?;
                Some(self.ir.push_expr(Expr::FieldAccess { table, field: name, field_range: None }))
            }
            _ => None,
        }
    }

    /// Whether a string-keyed bracket write (`m["a"] = v`, `self.m["a"] = v`)
    /// is known at build time to write a map or array element
    /// (`Ir::is_element_write`). A table that only resolves later is checked
    /// by the deferred resolvers (`bracket_key`).
    fn bracket_write_is_element(&self, names: &[String], scope_idx: ScopeIndex) -> bool {
        let Some((key, [root, intermediates @ ..])) = names.split_last() else { return false };
        let Some(root_idx) = self.ir.find_table_for_symbol(root, scope_idx) else { return false };
        self.walk_field_chain(root_idx, intermediates)
            .is_some_and(|idx| self.ir.is_element_write(idx, key))
    }

    /// The table a field-write chain reaches at build time from `root` through
    /// `intermediates` (each field's assigned table), if every step is known.
    fn walk_field_chain(&self, root: TableIndex, intermediates: &[String]) -> Option<TableIndex> {
        intermediates.iter().try_fold(root, |idx, name| {
            self.ir.get_field(idx, name).and_then(|f| self.ir.find_written_table(f.expr))
        })
    }

    /// Record the side sites of a bracket-indexed write target: the chain's
    /// field reads, and its bracket base for need-check-nil.
    fn record_indexed_write_sites(&mut self, ident: Identifier<'a>, names: &[String], scope_idx: ScopeIndex) {
        let root_name = &names[0];
        // Record intermediate field accesses so the plugin query layer
        // can see that e.g. `state.names[k] = v` reads `state.names`.
        if let Some(sym_idx) = self.get_symbol(&SymbolIdentifier::Name(root_name.clone()), scope_idx) {
            let mut base = self.ir.push_expr(Expr::SymbolRef(sym_idx, 0));
            let mut pre_bracket_base = base;
            for field_name in names.iter().skip(1) {
                pre_bracket_base = base;
                base = self.ir.push_expr(Expr::FieldAccess {
                    table: base,
                    field: field_name.clone(),
                    field_range: None,
                });
            }
            // Record bracket table site for need-check-nil on the
            // chain base (e.g. `self._data` in `self._data[k] = v`).
            // When the bracket has a string literal key (e.g.
            // `tbl["key"]`), names() includes it so the last
            // FieldAccess is the key lookup, not the table — use the
            // penultimate base. For non-string keys (variable index),
            // names() excludes the key and `base` IS the table.
            if ident.is_indexed_expression()
                && let Some(base_node) = ident.syntax().children().next()
            {
                let has_string_key = crate::ast::extract_bracket_string_key(ident.syntax()).is_some();
                let mut table_base = if has_string_key { pre_bracket_base } else { base };
                // Apply assignment-based field narrowing to the indexed
                // base, mirroring the read path in `lower_bracket_access`.
                // After `foo.arr = foo.arr or {}`, indexing `foo.arr[k] = v`
                // on a later statement must see the coalesced (non-nil)
                // field, not the declared-nilable type. AssignNarrow strips
                // nil only when the recorded RHS resolves to non-nil.
                if let Some((chain_sym, chain)) = self.ir.extract_field_chain(table_base)
                    && let Some(rhs_id) = self.get_field_assignment_narrow_rhs(chain_sym, &chain, scope_idx)
                {
                    table_base = self.ir.push_expr(Expr::AssignNarrow { inner: table_base, rhs: rhs_id });
                }
                let r = base_node.text_range();
                let dummy_key = self.ir.push_expr(Expr::Unknown);
                let bracket_expr = self.ir.push_expr(Expr::BracketIndex { table: table_base, key: dummy_key, literal_key: None });
                self.ir.bracket_table_sites.push((bracket_expr, table_base, u32::from(r.start()), u32::from(r.end())));
            }
        }
    }

    /// Log a `root.field.sub = expr` write for the cross-file `@class` field
    /// harvest (see `SubFieldWrite`); deeper chains attach to an intermediate,
    /// not a class field, and are not carried.
    fn record_sub_field_write(&mut self, ident: Identifier<'a>, names: &[String], expr_id: ExprId, scope_idx: ScopeIndex) {
        if names.len() != 3 {
            return;
        }
        let r = ident.syntax().text_range();
        self.ir.sub_field_writes.push(SubFieldWrite {
            root_name: names[0].clone(),
            scope_idx,
            owner_field: names[1].clone(),
            field_name: names[2].clone(),
            expr_id,
            ident_start: u32::from(r.start()),
            ident_end: u32::from(r.end()),
            bracket_key: ident.is_indexed_expression(),
        });
    }

    /// Register a method/function-literal assigned to a field (`function t.x() ...`
    /// / `t.x = function() ... end`): inserts the method on the resolved table or
    /// defers it. Sets `narrow_rhs_expr_id` to the function-def expr for narrowing.
    fn build_field_method_def(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: AssignTarget<'a, '_>,
        func: &FunctionDefinition<'a>,
        stack: &mut Vec<Frame<'a>>,
        narrow_rhs_expr_id: &mut Option<ExprId>,
    ) {
        let AssignCtx { assign, scope_idx, func_id, constructor_of, stmt_index, .. } = ctx;
        let AssignTarget { ident, names, index, expression, .. } = target;
        let root_name = &names[0];
        let field_name = &names[names.len() - 1];
        let new_scope_idx = self.insert_function_definition(func, scope_idx, false);
        let func_idx = FunctionIndex(self.ir.functions.len() - 1);
        let method = (!ident.is_indexed_expression()).then(|| self.method_class(names, scope_idx)).flatten()
            .map(|class| MethodOf {
                class,
                name: field_name.as_str(),
                on_value: !self.names_class_table(&names[..names.len() - 1], scope_idx),
            });
        self.apply_annotations_with_owner(func_idx, scope_idx, assign.syntax(), None, method);
        self.type_params_by_written_type(func_idx, assign.syntax(), index, expression);
        let func_def_expr = self.ir.push_expr(Expr::FunctionDef(func_idx));
        *narrow_rhs_expr_id = Some(func_def_expr);
        self.record_declared_function_write(ident, func_def_expr, scope_idx);
        self.record_sub_field_write(ident, names, func_def_expr, scope_idx);
        if let Some(table_idx) = self.ir.find_method_receiver_table(root_name, scope_idx) {
            if names.len() > 2 {
                // Deep chain (e.g. self._plot.method = function ...):
                // defer to post-fixpoint resolution
                self.deep_field_injections.push(DeepFieldInjection {
                    root_name: root_name.clone(),
                    intermediates: names[1..names.len()-1].to_vec(),
                    field_name: field_name.clone(),
                    expr_id: func_def_expr,
                    scope_idx,
                    bracket_key: ident.is_indexed_expression(),
                });
            } else {
                let existing_field = self.ir.get_field(table_idx, field_name);
                let field_existed = existing_field.is_some();
                let had_annotation = existing_field.is_some_and(|f| f.annotation.is_some());
                let field_lateinit = existing_field.is_some_and(|f| f.lateinit);
                let method_def_range = ident.syntax().text_range();
                let fi = FieldInfo {
                    expr: func_def_expr,
                    visibility: Visibility::Public,
                    annotation: None,
                    annotation_text: None,
                    annotation_type_raw: None,
                    lateinit: false,
                    extra_exprs: Vec::new(),
                    def_range: Some((u32::from(method_def_range.start()), u32::from(method_def_range.end()))),
                    flavor_guard: 0,
                    description: None,
                    from_scan: false,
                };
                self.define_function_field(table_idx, names, scope_idx, fi, true);
                let ident_r = ident.syntax().text_range();
                let func_r = func.syntax().text_range();
                let root_sym = self.ir.get_symbol(&SymbolIdentifier::Name(root_name.to_string()), scope_idx);
                self.ir.field_assignments.push(FieldAssignment {
                    table_idx, root_name: root_name.clone(), root_symbol: root_sym,
                    field_name: field_name.clone(),
                    actual_expr: func_def_expr,
                    scope_idx, block_stmt_index: stmt_index as u32,
                    ident_start: u32::from(ident_r.start()), ident_end: u32::from(ident_r.end()),
                    expr_start: u32::from(func_r.start()), expr_end: u32::from(func_r.end()),
                    field_existed_at_build: field_existed,
                    had_annotation_at_build: had_annotation,
                    lateinit: field_lateinit,
                    in_constructor: constructor_of == Some(table_idx),
                    in_function: func_id.is_some(),
                    is_method_def: true,
                });
            }
        } else if names.len() > 2 {
            // Deep chain with unresolved root (e.g. self.sub.method
            // where self's type comes from a method parameter) —
            // defer to post-fixpoint deep injection resolution.
            self.deep_field_injections.push(DeepFieldInjection {
                root_name: root_name.clone(),
                intermediates: names[1..names.len()-1].to_vec(),
                field_name: field_name.clone(),
                expr_id: func_def_expr,
                scope_idx,
                bracket_key: ident.is_indexed_expression(),
            });
        } else if names.len() == 2 {
            // Table not found during Phase 1 (e.g. type comes from
            // function return) — defer to post-fixpoint resolution.
            let r = ident.syntax().text_range();
            let func_r = func.syntax().text_range();
            let receiver_version = self.deferred_receiver_version(root_name, scope_idx);
            self.deferred_field_assignments.push(DeferredFieldAssignment {
                root_name: root_name.clone(),
                field_name: field_name.clone(),
                expr_id: func_def_expr,
                scope_idx,
                block_stmt_index: stmt_index as u32,
                ident_start: u32::from(r.start()),
                ident_end: u32::from(r.end()),
                inline_annotation: None,
                inline_annotation_text: None,
                inline_type_raw: None,
                inline_is_lateinit: false,
                expr_start: u32::from(func_r.start()),
                expr_end: u32::from(func_r.end()),
                is_method_def: true,
                receiver_version,
                bracket_key: ident.is_indexed_expression(),
                in_function: func_id.is_some(),
            });
        }
        if let Some(inner_block) = func.block() {
            stack.push(Frame {
                block: inner_block,
                next_stmt: 0,
                scope_idx: new_scope_idx,
                func_id: Some(func_idx),
                constructor_of: None,
                is_conditional: false,
            });
        }
    }

    /// Have reads of `names` after `function t.f() end` see the function `value`, as
    /// after an assignment to the field.
    fn record_function_write(&mut self, names: &[String], scope_idx: ScopeIndex, value: ExprId) {
        self.invalidate_and_field_derivations(names, scope_idx);
        self.ir.field_write_targets.push((scope_idx, names.to_vec()));
        self.record_field_assignment_narrow_rhs(names, scope_idx, value);
    }

    /// Whether `path` names a class's own table rather than a value of the class: the
    /// variable a `---@class` declares, a global of another file (its class is most
    /// often declared on it), a local bound to either, or a field holding such a table
    /// (`ns.Widget`) and not declared to hold a value of the class (`---@field child
    /// Widget`).
    fn names_class_table(&self, path: &[String], scope_idx: ScopeIndex) -> bool {
        let mut table = self.ir.find_method_receiver_table(&path[0], scope_idx);
        let mut declared_field = None;
        for name in &path[1..] {
            let Some(idx) = table else { break };
            if self.ir.get_accessor(idx, name).is_some() {
                continue;
            }
            let Some(field) = self.ir.get_field(idx, name) else { break };
            declared_field = Some(field.annotation_text.is_some() || field.annotation_type_raw.is_some());
            table = self.ir.find_written_table(field.expr);
        }
        if let Some(declared) = declared_field {
            return !declared;
        }
        let Some(mut sym) = self.get_symbol(&SymbolIdentifier::Name(path[0].clone()), scope_idx) else { return false };
        for _ in 0..8 {
            if sym.is_external() {
                return true;
            }
            let SymbolIdentifier::Name(name) = &self.ir.sym(sym).id else { return false };
            if self.ir.variable_own_class(sym, name).is_some() {
                return true;
            }
            let source = self.ir.sym(sym).versions[self.ir.version_for_scope(sym, scope_idx)].type_source;
            match source.map(|e| self.ir.expr(e)) {
                Some(Expr::SymbolRef(bound, _)) if *bound != sym => sym = *bound,
                _ => return false,
            }
        }
        false
    }

    /// Put `fi`, a function this file defines on a field (`function t.f() end`,
    /// `t.f = function() end`; `names` its path), on `table_idx`. The function stands
    /// for the type the field declares, except where that lets the field go unset
    /// (`---@field f? fun()`, `---@field f fun()!`): one object given a function says
    /// nothing of the others, so reads keep the declared type, the function the value
    /// its hover, signature and definition show. Defined on the class's own table, which every
    /// instance reads it from, the function does replace the type, but a table literal
    /// still may leave it out (`Ir::omittable_functions`).
    /// The parameters of a function `assigned` there, a value given for the declaration,
    /// are typed by it; a method defined there is what it describes, and stays as written
    /// (as `inherit_param_annotations` leaves it).
    /// Returns whether the declaration was kept.
    fn define_function_field(&mut self, table_idx: TableIndex, names: &[String], scope_idx: ScopeIndex, mut fi: FieldInfo, assigned: bool) -> bool {
        let field_name = &names[names.len() - 1];
        if let Some((expr, declared)) = self.ir.get_field(table_idx, field_name)
            .filter(|f| !f.scan_inferred())
            .and_then(|f| Some((f.expr, f.annotation.clone()?)))
        {
            if assigned && let Expr::FunctionDef(func) = *self.ir.expr(fi.expr) {
                self.type_params_as_declared(func, &declared, Some(&ValueType::Table(Some(table_idx))));
            }
            self.replaced_declarations.entry((table_idx, field_name.clone())).or_insert((expr, declared));
        }
        let declared = self.ir.get_field(table_idx, field_name)
            .filter(|f| !f.scan_inferred()
                && f.annotation.as_ref().is_some_and(|ann| f.lateinit || ann.contains_nil()))
            .cloned();
        let mut kept = false;
        if let Some(declared) = declared {
            if self.names_class_table(&names[..names.len() - 1], scope_idx) {
                self.ir.omittable_functions.insert((table_idx, field_name.clone()));
            } else {
                kept = true;
                // The file's other writes, where they are this table's own.
                let own = if table_idx.is_external() {
                    self.ir.overlay_fields.get(&table_idx).is_some_and(|fields| fields.contains_key(field_name))
                } else {
                    self.ir.tables[table_idx.val()].fields.contains_key(field_name)
                };
                if own {
                    fi.extra_exprs = declared.extra_exprs;
                    if matches!(self.ir.expr(declared.expr), Expr::FunctionDef(_)) {
                        fi.extra_exprs.push(declared.expr);
                    }
                }
                if fi.visibility == Visibility::Public {
                    fi.visibility = declared.visibility;
                }
                fi.annotation = declared.annotation;
                fi.annotation_text = declared.annotation_text;
                fi.annotation_type_raw = declared.annotation_type_raw;
                fi.lateinit = declared.lateinit;
                fi.description = declared.description;
                fi.from_scan = declared.from_scan;
            }
        }
        if table_idx.is_external() {
            self.ir.insert_overlay_field(table_idx, field_name.clone(), fi);
        } else {
            self.ir.tables[table_idx.val()].fields.insert(field_name.clone(), fi);
        }
        kept
    }

    /// Lower a value expression assigned to a field (`t.x = expr`): applies inline
    /// @type/@class annotations, walks deep chains, and records or defers the field
    /// assignment. Sets `narrow_rhs_expr_id` to the lowered RHS for narrowing.
    /// Returns the type an author annotation gives the write, where it resolves.
    fn build_field_value(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: AssignTarget<'a, '_>,
        expr: &Expression<'a>,
        cached_multi_ret_call: &mut Option<ExprId>,
        narrow_rhs_expr_id: &mut Option<ExprId>,
    ) -> Option<ValueType> {
        let AssignCtx {
            assign, scope_idx, annotations: assign_annotations, ..
        } = ctx;
        let AssignTarget { index, expressions, identifiers_len, .. } = target;
        let mut expr_id = self.lower_expression(expr, scope_idx);
        *narrow_rhs_expr_id = Some(expr_id);
        // Cache for multi-return if this is the last RHS and
        // there are more LHS identifiers (e.g. self._h, self._s = func())
        if index == expressions.len() - 1 && identifiers_len > expressions.len()
            && matches!(self.ir.expr(expr_id), Expr::FunctionCall { .. }) {
                *cached_multi_ret_call = Some(expr_id);
            }
        // Apply @class annotation on field assignments
        // (e.g. `---@class Foo\nt.mixin = {}`)
        // Links the class table to the RHS so that methods
        // defined later on `t.mixin:Method()` populate the
        // class table, not a disconnected table literal.
        let mut declared_class = None;
        if index == 0
            && let Some((_, class_table_idx)) = self.ir.resolve_class_annotation(
                &assign_annotations.class, assign_annotations.class_comment_start, assign.syntax(),
            ).filter(|(_, idx)| !idx.is_external()) {
                if let Some(rhs_table_idx) = self.ir.find_table_index(expr_id)
                    .or_else(|| self.ir.setmetatable_instance_table(expr_id))
                {
                    self.merge_runtime_fields_into_class(class_table_idx, rhs_table_idx);
                }
                expr_id = self.ir.push_expr(Expr::Literal(
                    ValueType::Table(Some(class_table_idx))
                ));
                declared_class = Some(ValueType::Table(Some(class_table_idx)));
        }
        // Check for inline ---@type annotation after the expression (or the
        // target's position in a trailing `---@type T1, T2` list)
        // Also checks inside table constructor opening: `{ ---@type Foo ... }`
        // Falls back to the target's position in a preceding-line ---@type.
        let inline_type = Self::written_type_annotation(&ctx, &target);
        self.record_field_write(ctx, target, expr, expr_id, inline_type, declared_class)
    }

    /// Register the field write `target = expr_id`, on the table its receiver holds or
    /// deferred until that is known. `expr` is the expression the value comes from: the
    /// target's own, or the call (or `...`) at the end of the list giving it a later
    /// value. `inline_type` is the write's `---@type`, `declared_class` its `---@class`.
    /// Returns the type they give it, where it resolves.
    fn record_field_write(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: AssignTarget<'a, '_>,
        expr: &Expression<'a>,
        expr_id: ExprId,
        inline_type: Option<AnnotationType>,
        declared_class: Option<ValueType>,
    ) -> Option<ValueType> {
        let AssignCtx {
            scope_idx, func_id, constructor_of, stmt_index,
            annotations: assign_annotations, flavor_guard: annotated_flavor_guard, ..
        } = ctx;
        let AssignTarget { ident, names, .. } = target;
        // An explicit inline `@private`/`@protected` on the assignment sets the
        // field's visibility (Copy, so it survives later moves of the block).
        let assign_visibility = assign_annotations.visibility;
        let root_name = &names[0];
        let field_name = &names[names.len() - 1];
        let inline_is_lateinit = inline_type.as_ref().is_some_and(|at| matches!(at, AnnotationType::NonNil(_)));
        let inline_annotation_text = inline_type.as_ref()
            .map(crate::annotations::format_annotation_type);
        let inline_annotation = inline_type.as_ref()
            .and_then(|at| self.resolve_declared_annotation_gen(at, &[]));
        // Only keep annotation_text when annotation resolved successfully;
        // otherwise hover would show an unresolved type while the type checker
        // falls back to the expression type, creating a misleading display.
        let inline_annotation_text = if inline_annotation.is_some() { inline_annotation_text } else { None };
        let declared = inline_annotation.clone().or(declared_class);
        if matches!(expr, Expression::TableConstructor(_) | Expression::BinaryExpression(_))
            && expr.syntax().descendants().any(|node| node.kind() == SyntaxKind::FunctionDefinition)
        {
            self.record_declared_function_write(ident, expr_id, scope_idx);
        }
        self.record_sub_field_write(ident, names, expr_id, scope_idx);
        if names.len() > 2 {
            self.record_named_element_write(&ctx, &target, expr_id);
        }
        if let Some(table_idx) = self.ir.find_write_receiver_table(root_name, scope_idx) {
          if names.len() > 2 {
            // Deep chain (e.g. ns.sub.field = expr): try to
            // walk intermediates eagerly so the field is
            // available for subsequent method definitions in
            // the same file (e.g. function ns.sub.field:M()).
            // Fall back to deferred resolution if any
            // intermediate can't be resolved yet.
            if let Some(cur_table) = self.walk_field_chain(table_idx, &names[1..names.len()-1]) {
                // The field written through, when it holds one object of the
                // external class the write lands on (`M.title = CreateFrame(...)`
                // then `M.title.text = v`): `split_shared_instance_fields` tells its
                // writes from other objects'.
                let object_field = (cur_table.is_external() && self.table(cur_table).class_name.is_some())
                    .then(|| self.walk_field_chain(table_idx, &names[1..names.len()-2]))
                    .flatten()
                    .map(|holder| (holder, names[names.len()-2].clone()))
                    .filter(|(holder, field)| self.field_object_call(*holder, field).is_some());
                let ident_r = ident.syntax().text_range();
                let object_write = object_field.clone().map(|(holder, field)| super::OverlayObjectWrite {
                    expr: expr_id,
                    receiver: super::WriteReceiver::Field(holder, field),
                    class: cur_table,
                    field: field_name.clone(),
                    ident: Some((u32::from(ident_r.start()), u32::from(ident_r.end()))),
                });
                // Insert field directly (matching the deferred
                // resolve_deep_field_injections path). A field of the copy
                // other files read of a table this file exports is no field of
                // the table this write lands on.
                if object_field.is_some()
                    && self.member_only_written_in_file(cur_table, field_name)
                    && let Some(shared) = self.ir.get_overlay_field_mut(cur_table, field_name)
                {
                    // Beside the other objects' writes of a member they share.
                    shared.extra_exprs.push(expr_id);
                    self.overlay_object_writes.extend(object_write);
                } else if !self.ir.has_field_unexported(cur_table, field_name) {
                    self.overlay_object_writes.extend(object_write);
                    let assign_range = ident.syntax().text_range();
                    let fi = FieldInfo {
                        expr: expr_id,
                        extra_exprs: Vec::new(),
                        visibility: Visibility::Public,
                        annotation: None,
                        annotation_text: None,
                        annotation_type_raw: None,
                        lateinit: false,
                        def_range: Some((u32::from(assign_range.start()), u32::from(assign_range.end()))),
                        flavor_guard: 0,
                        description: None,
                        from_scan: false,
                    };
                    if !cur_table.is_external() {
                        self.ir.tables[cur_table.val()].fields.insert(field_name.clone(), fi);
                    } else {
                        self.ir.insert_overlay_field(cur_table, field_name.clone(), fi);
                    }
                } else if !cur_table.is_external()
                    && let Some(fi) = self.ir.tables[cur_table.val()].fields.get_mut(field_name)
                {
                    fi.extra_exprs.push(expr_id);
                } else if inline_annotation.is_none()
                    && cur_table.is_external()
                    && self.ir.ext.table(cur_table).fields.get(field_name)
                        .is_some_and(|f| self.ir.write_types_slot(f, expr_id) || self.ir.is_scan_any(f))
                {
                    // A slot other files type by what their files write: this
                    // file's writes type it here past the scan's value
                    // (`Ir::is_slot_primary`), as on a namespace field's copy. A
                    // function's signature crosses files on its own. So do they a
                    // field the build only says exists.
                    if let Some(fi) = self.ir.get_overlay_field_mut(cur_table, field_name) {
                        fi.extra_exprs.push(expr_id);
                    } else {
                        let mut fi = self.ir.ext.table(cur_table).fields[field_name.as_str()].clone();
                        fi.extra_exprs.push(expr_id);
                        self.ir.insert_overlay_field(cur_table, field_name.clone(), fi);
                    }
                } else if inline_annotation.is_none()
                    && self.ir.get_field(cur_table, field_name)
                        .is_some_and(|f| self.ir.write_types_shapeless_scan_field(f, cur_table, field_name, expr_id))
                {
                    // The table this file writes types the field over the scan's
                    // empty copy of it (`ns.Module.items = {}`).
                    self.ir.mark_unknown_element_tables([expr_id]);
                    let assign_range = ident.syntax().text_range();
                    self.ir.insert_overlay_field(cur_table, field_name.clone(), FieldInfo {
                        expr: expr_id,
                        extra_exprs: Vec::new(),
                        visibility: Visibility::Public,
                        annotation: None,
                        annotation_text: None,
                        annotation_type_raw: None,
                        lateinit: false,
                        def_range: Some((u32::from(assign_range.start()), u32::from(assign_range.end()))),
                        flavor_guard: 0,
                        description: None,
                        from_scan: false,
                    });
                } else if inline_annotation.is_none()
                    && func_id.is_none()
                    && let Some(ValueType::Table(Some(scan_table))) = self.ir.get_field(cur_table, field_name)
                        .and_then(|f| f.annotation.clone())
                {
                    self.overlay_ctor_functions(scan_table, expr_id, false);
                }
            } else {
                self.deep_field_injections.push(DeepFieldInjection {
                    root_name: root_name.clone(),
                    intermediates: names[1..names.len()-1].to_vec(),
                    field_name: field_name.clone(),
                    expr_id,
                    scope_idx,
                    bracket_key: ident.is_indexed_expression(),
                });
            }
          } else {
            let existing_field = self.ir.get_field(table_idx, field_name);
            let field_existed = existing_field.is_some();
            // When the assignment itself has an @type annotation, it acts
            // as a cast — don't check the RHS against the field's own
            // annotation (which may originate from the same @type via
            // workspace scan).
            let had_annotation = inline_annotation.is_none()
                && existing_field.is_some_and(|f| f.annotation.is_some());
            let field_lateinit = existing_field.is_some_and(|f| f.lateinit);
            if !table_idx.is_external() {
                // An explicit inline `@private`/`@protected` on the assignment wins;
                // otherwise keep any existing declared visibility, else fall back to
                // the name convention (self._foo) / Public (ad-hoc injected field).
                let existing_vis = if assign_visibility != Visibility::Public {
                    assign_visibility
                } else {
                    self.ir.tables[table_idx.val()].fields.get(field_name).map(|f| f.visibility).unwrap_or_else(|| {
                        if root_name == "self" {
                            crate::annotations::default_visibility_for_name(field_name, self.implicit_protected_prefix)
                        } else {
                            Visibility::Public
                        }
                    })
                };
                // The copy prescan made of an external parent's field the class
                // doesn't declare: the write replaces it, as a write to a field
                // an in-file parent holds (never copied) gives the class its own.
                if self.ir.is_inherited_copy(table_idx, field_name) {
                    self.ir.tables[table_idx.val()].fields.remove(field_name);
                }
                if let Some(field_info) = self.ir.tables[table_idx.val()].fields.get_mut(field_name) {
                    field_info.extra_exprs.push(expr_id);
                    field_info.visibility = existing_vis;
                    if field_info.annotation.is_none() {
                        if let Some(ref ann) = inline_annotation {
                            field_info.annotation = Some(ann.clone());
                        }
                        if inline_annotation_text.is_some() {
                            field_info.annotation_text = inline_annotation_text.clone();
                        }
                        if field_info.annotation_type_raw.is_none() {
                            field_info.annotation_type_raw = inline_type.clone();
                        }
                    }
                    if inline_is_lateinit { field_info.lateinit = true; }
                    field_info.flavor_guard = self.inferred_flavor_guards
                        .field_write(table_idx, field_name, field_info.flavor_guard, annotated_flavor_guard, expr);
                } else if inline_annotation.is_some()
                    || assign_visibility != Visibility::Public
                    || !self.ir.writes_inherited_field(table_idx, field_name, expr_id)
                {
                    let assign_range = ident.syntax().text_range();
                    self.ir.tables[table_idx.val()].fields.insert(field_name.clone(), FieldInfo {
                        expr: expr_id,
                        extra_exprs: Vec::new(),
                        visibility: existing_vis,
                        annotation: inline_annotation.clone(),
                        annotation_text: inline_annotation_text.clone(),
                        annotation_type_raw: inline_type.clone(),
                        lateinit: inline_is_lateinit,
                        def_range: Some((u32::from(assign_range.start()), u32::from(assign_range.end()))),
                        flavor_guard: self.inferred_flavor_guards
                            .field_write(table_idx, field_name, 0, annotated_flavor_guard, expr),
                        description: None,
                        from_scan: false,
                    });
                }
                if inline_annotation.is_none()
                    && func_id.is_none()
                    && let Some(ValueType::Table(Some(scan_table))) = self.ir.tables[table_idx.val()].fields.get(field_name)
                        .filter(|f| f.from_scan)
                        .and_then(|f| f.annotation.clone())
                {
                    self.overlay_ctor_functions(scan_table, expr_id, false);
                }
            } else {
                if let Some(symbol) = self.ir.get_symbol(&SymbolIdentifier::Name(root_name.clone()), scope_idx)
                    .filter(|s| !s.is_external())
                {
                    let ident_r = ident.syntax().text_range();
                    self.overlay_object_writes.push(super::OverlayObjectWrite {
                        expr: expr_id,
                        receiver: super::WriteReceiver::Local(symbol, self.ir.version_for_scope(symbol, scope_idx)),
                        class: table_idx,
                        field: field_name.clone(),
                        ident: Some((u32::from(ident_r.start()), u32::from(ident_r.end()))),
                    });
                }
                // External table: store in per-file overlay.
                // Pre-fetch external field annotations so overlays
                // created before deferred constructors aren't bare.
                let ext_ann = if inline_annotation.is_none() {
                    self.ir.table(table_idx).fields.get(field_name).and_then(|f| {
                        // Skip inherited Any annotations, and a scanned type this
                        // write's value supersedes — let the expression-based
                        // path resolve the concrete type from the child's
                        // assignment RHS.
                        if matches!(f.annotation, Some(ValueType::Any))
                            || self.ir.write_supersedes_scanned_type(f, expr_id, func_id.is_some())
                        {
                            None
                        } else {
                            Some((f.annotation.clone(), f.annotation_text.clone(), f.annotation_type_raw.clone(), f.lateinit, f.from_scan))
                        }
                    })
                } else { None };

                if let Some(overlay_fi) = self.ir.get_overlay_field_mut(table_idx, field_name) {
                    overlay_fi.extra_exprs.push(expr_id);
                    if assign_visibility != Visibility::Public {
                        overlay_fi.visibility = assign_visibility;
                    }
                    if overlay_fi.annotation.is_none() {
                        if let Some(ref ann) = inline_annotation {
                            overlay_fi.annotation = Some(ann.clone());
                            overlay_fi.from_scan = false;
                        } else if let Some((ref ann, ref ann_text, _, li, scanned)) = ext_ann {
                            overlay_fi.annotation.clone_from(ann);
                            overlay_fi.annotation_text.clone_from(ann_text);
                            overlay_fi.lateinit = overlay_fi.lateinit || li;
                            overlay_fi.from_scan = scanned;
                        }
                        if inline_annotation_text.is_some() {
                            overlay_fi.annotation_text = inline_annotation_text.clone();
                        }
                        if overlay_fi.annotation_type_raw.is_none() {
                            overlay_fi.annotation_type_raw = inline_type.clone()
                                .or_else(|| ext_ann.as_ref().and_then(|(_, _, raw, _, _)| raw.clone()));
                        }
                    }
                    if inline_is_lateinit { overlay_fi.lateinit = true; }
                    overlay_fi.flavor_guard = self.inferred_flavor_guards
                        .field_write(table_idx, field_name, overlay_fi.flavor_guard, annotated_flavor_guard, expr);
                } else if inline_annotation.is_none()
                    && let Some(slot_fi) = self.ir.ext.table(table_idx).fields.get(field_name)
                        .filter(|f| self.ir.write_types_slot(f, expr_id))
                {
                    // A slot other files type by what their files write: this file's
                    // writes type it here past the scan's value, with the other files'
                    // (`Ir::slot_union_exprs`), as through a deep path.
                    let mut fi = slot_fi.clone();
                    fi.extra_exprs.push(expr_id);
                    self.ir.insert_overlay_field(table_idx, field_name.clone(), fi);
                } else if inline_annotation.is_none()
                    && let Some(fi) = self.ir.ext.table(table_idx).fields.get(field_name)
                        .and_then(|f| self.ir.container_overlay(f, expr_id))
                {
                    // A table other files fill, written here a value saying no more
                    // of it (`App.Settings = CopyTable(...)`): the table stands.
                    self.ir.insert_overlay_field(table_idx, field_name.clone(), fi);
                } else if inline_annotation.is_some()
                    || assign_visibility != Visibility::Public
                    || !self.ir.writes_inherited_field(table_idx, field_name, expr_id)
                {
                    let assign_range = ident.syntax().text_range();
                    let overlay_vis = if assign_visibility != Visibility::Public {
                        assign_visibility
                    } else if root_name == "self" {
                        crate::annotations::default_visibility_for_name(field_name, self.implicit_protected_prefix)
                    } else {
                        Visibility::Public
                    };
                    let (ann, ann_text, ann_raw, li, scanned) = if inline_annotation.is_some() {
                        (inline_annotation.clone(), inline_annotation_text.clone(), inline_type.clone(), inline_is_lateinit, false)
                    } else {
                        // A field the scan only registered (its `any`, skipped above)
                        // stays one the scan discovered: its writes here type it.
                        let registered = self.ir.table(table_idx).fields.get(field_name)
                            .is_some_and(|f| f.scan_inferred() && matches!(f.annotation, Some(ValueType::Any)));
                        let (ann, ann_text, ann_raw, li, scanned) = ext_ann.unwrap_or_default();
                        (ann, ann_text, ann_raw, li, scanned || registered)
                    };
                    self.ir.insert_overlay_field(table_idx, field_name.clone(), FieldInfo {
                        expr: expr_id,
                        extra_exprs: Vec::new(),
                        visibility: overlay_vis,
                        annotation: ann,
                        annotation_text: ann_text,
                        annotation_type_raw: ann_raw,
                        lateinit: li || inline_is_lateinit,
                        def_range: Some((u32::from(assign_range.start()), u32::from(assign_range.end()))),
                        flavor_guard: self.inferred_flavor_guards
                            .field_write(table_idx, field_name, 0, annotated_flavor_guard, expr),
                        description: None,
                        from_scan: scanned,
                    });
                }
                // A table this file builds there is the workspace's at that path
                // (`App.Mill = {}`, another file writing `App.Mill.Table`): the
                // fields it lacks are that table's.
                if inline_annotation.is_none()
                    && func_id.is_none()
                    && let Some(scan_table) = self.ir.ext.table(table_idx).fields.get(field_name)
                        .and_then(|f| match (&f.annotation, self.ir.ext.expr(f.expr)) {
                            (Some(ValueType::Table(Some(t))), _) | (None, Expr::Literal(ValueType::Table(Some(t)))) => Some(*t),
                            _ => None,
                        })
                {
                    self.overlay_ctor_functions(scan_table, expr_id, false);
                }
            }
            let ident_r = ident.syntax().text_range();
            let expr_r = expr.syntax().text_range();
            let is_in_constructor = constructor_of == Some(table_idx);
            if is_in_constructor && !table_idx.is_external() {
                self.ir.tables[table_idx.val()].has_source_fields = true;
            }
            let root_sym = self.ir.get_symbol(&SymbolIdentifier::Name(root_name.to_string()), scope_idx);
            self.ir.field_assignments.push(FieldAssignment {
                table_idx, root_name: root_name.clone(), root_symbol: root_sym,
                field_name: field_name.clone(),
                actual_expr: expr_id,
                scope_idx, block_stmt_index: stmt_index as u32,
                ident_start: u32::from(ident_r.start()), ident_end: u32::from(ident_r.end()),
                expr_start: u32::from(expr_r.start()), expr_end: trimmed_node_end(expr.syntax()),
                field_existed_at_build: field_existed,
                had_annotation_at_build: had_annotation,
                lateinit: field_lateinit,
                in_constructor: is_in_constructor,
                in_function: func_id.is_some(),
                is_method_def: false,
            });
          }
        } else if names.len() > 2 {
            // Deep chain with unresolved root (e.g. self.sub.field = expr
            // where self's type comes from a method parameter) —
            // defer to post-fixpoint deep injection resolution.
            self.deep_field_injections.push(DeepFieldInjection {
                root_name: root_name.clone(),
                intermediates: names[1..names.len()-1].to_vec(),
                field_name: field_name.clone(),
                expr_id,
                scope_idx,
                bracket_key: ident.is_indexed_expression(),
            });
        } else if names.len() == 2 {
            // Table not found during Phase 1 (e.g. type comes from
            // function return) — defer to post-fixpoint resolution.
            self.record_named_element_write(&ctx, &target, expr_id);
            let r = ident.syntax().text_range();
            let expr_r = expr.syntax().text_range();
            let receiver_version = self.deferred_receiver_version(root_name, scope_idx);
            self.deferred_field_assignments.push(DeferredFieldAssignment {
                root_name: root_name.clone(),
                field_name: field_name.clone(),
                expr_id,
                scope_idx,
                block_stmt_index: stmt_index as u32,
                ident_start: u32::from(r.start()),
                ident_end: u32::from(r.end()),
                inline_annotation: inline_annotation.clone(),
                inline_annotation_text: inline_annotation_text.clone(),
                inline_type_raw: inline_type.clone(),
                inline_is_lateinit,
                expr_start: u32::from(expr_r.start()),
                expr_end: trimmed_node_end(expr.syntax()),
                is_method_def: false,
                receiver_version,
                bracket_key: ident.is_indexed_expression(),
                in_function: func_id.is_some(),
            });
        }
        declared
    }

    /// Return value `ret_index` of the already-lowered call `call_id`, sharing its
    /// callee and argument exprs. Filling extra assignment targets or return slots
    /// this way lowers the arguments (table constructors, closures) only once, so
    /// each has a single table/function that position-based queries agree on.
    /// `None` if `call_id` isn't a call.
    fn call_return_slot(&mut self, call_id: ExprId, ret_index: usize) -> Option<ExprId> {
        let Expr::FunctionCall { func, args, arg_ranges, call_range, discarded, is_method_call, .. } = self.ir.expr(call_id).clone() else {
            return None;
        };
        Some(self.ir.push_expr(Expr::FunctionCall { func, args, arg_ranges, ret_index, call_range, discarded, is_method_call }))
    }

    /// The value an assignment's target at `index`, past the last expression, gets of
    /// it: a later return of a call (`cached_multi_ret_call`, as lowered for the
    /// target before) or a later `...`. `None` where the expression gives one value.
    fn later_value(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        expressions: &[Expression<'a>],
        index: usize,
        cached_multi_ret_call: Option<ExprId>,
    ) -> Option<ExprId> {
        let AssignCtx { scope_idx, func_id, .. } = ctx;
        let ret_index = (index + 1).checked_sub(expressions.len()).filter(|&i| i > 0)?;
        match expressions.last()? {
            // Reuses the cached call's args instead of re-lowering them.
            Expression::FunctionCall(_) => cached_multi_ret_call.and_then(|id| self.call_return_slot(id, ret_index)),
            // WoW passes (addonName, addonTable) at file scope
            Expression::VarArgs(_) if func_id.is_none() && ret_index == 1 => {
                let table_idx = self.ir.push_addon_ns_view();
                Some(self.ir.push_expr(Expr::TableConstructor(table_idx)))
            }
            Expression::VarArgs(_) => {
                let eid = self.ir.push_expr(Expr::VarArgs(ret_index, func_id.is_none()));
                self.ir.varargs_scope.insert(eid, scope_idx);
                Some(eid)
            }
            _ => None,
        }
    }

    /// Build a field write past the assignment's last expression (`t.a, t.b = f()`),
    /// typed by the target's position in a `---@type T1, T2` list. Returns the type
    /// that gives the write, where it resolves.
    fn build_field_later_value(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: AssignTarget<'a, '_>,
        cached_multi_ret_call: Option<ExprId>,
        narrow_rhs_expr_id: &mut Option<ExprId>,
    ) -> Option<ValueType> {
        let AssignCtx { annotations, trailing_types, .. } = ctx;
        let AssignTarget { index, expressions, .. } = target;
        let value = self.later_value(ctx, expressions, index, cached_multi_ret_call);
        // What the write's narrowing reads: the value, else a nil.
        *narrow_rhs_expr_id = Some(value.unwrap_or_else(|| self.ir.push_expr(Expr::Unknown)));
        let inline_type = trailing_types.get(index).or_else(|| annotations.var_type_at(index)).cloned();
        self.record_field_write(ctx, target, expressions.last()?, value?, inline_type, None)
    }

    /// Handle a bracket-indexed assignment on a single-name variable
    /// (`tbl[1] = expr`): lowers the RHS for side effects and records bracket
    /// table/key sites, without creating a new symbol version for the table.
    fn build_assign_bracket_index(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: AssignTarget<'a, '_>,
        cached_multi_ret_call: &mut Option<ExprId>,
    ) {
        let AssignCtx { scope_idx, .. } = ctx;
        let AssignTarget { ident, names, .. } = target;
        let root_name = &names[0];
        // Bracket-indexed assignment on a single-name variable
        // (e.g. tbl[1] = "hello"): lower the RHS for side effects
        // but do NOT create a new symbol version — the assignment
        // targets an element, not the table variable itself.
        if let Some(expr_id) = self.lower_element_value(ctx, &target, cached_multi_ret_call) {
            // Record bracket table site for need-check-nil on
            // single-name bases (e.g. `tbl[k] = v` where tbl is nullable).
            let mut root_ref = None;
            if let Some(sym_idx) = self.get_symbol(&SymbolIdentifier::Name(root_name.clone()), scope_idx)
                && let Some(base_node) = ident.syntax().children().next()
            {
                let r = base_node.text_range();
                let sym_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, self.ir.version_for_scope(sym_idx, scope_idx)));
                root_ref = Some(sym_ref);
                let dummy_key = self.ir.push_expr(Expr::Unknown);
                let bracket_expr = self.ir.push_expr(Expr::BracketIndex { table: sym_ref, key: dummy_key, literal_key: None });
                self.ir.bracket_table_sites.push((bracket_expr, sym_ref, u32::from(r.start()), u32::from(r.end())));
            }
            // Track bracket assignment for table value_type inference.
            // Extract the key expression from the BracketAccess node
            // and register (key, value) in bracket_key_fields so
            // Phase 2 infer_bracket_field_types() can resolve the
            // table's key_type/value_type.
            {
                let syntax = ident.syntax();
                let mut children = syntax.children();
                let base = children.next();
                // Only attribute the RHS to the root table's value_type
                // when the bracket base is the root name itself (a single
                // level index `name[key] = value`). For a nested write like
                // `name[a][b] = value` or `name.f[b] = value`, the value is
                // an element of the *inner* table, not of `name`, so
                // registering it here would pollute `name`'s element type.
                let base_is_root_name = base
                    .as_ref()
                    .is_some_and(|b| b.kind() == SyntaxKind::NameRef);
                if base_is_root_name
                    && let Some(key_node) = children.next()
                    && let Some(key_expr) = Expression::cast(key_node) {
                        let key_id = self.lower_expression(&key_expr, scope_idx);
                        if let Some(table) = root_ref {
                            self.record_element_write_site(&ctx, &target, (table, key_id, expr_id), trimmed_range(key_node));
                        }
                        if let Some(table_idx) = self.ir.find_table_for_symbol(root_name, scope_idx)
                            && !table_idx.is_external() {
                                self.ir.bracket_key_fields
                                    .entry(table_idx)
                                    .or_default()
                                    .push((key_id, expr_id));
                        } else {
                            // Table not resolvable in Phase 1 (e.g. field-chain-derived
                            // local like `local NPCs = private.Data.NPCs`). Defer to
                            // Phase 2 where resolved_type is available.
                            self.ir.pending_bracket_assigns.push((
                                root_name.clone(), scope_idx, expr_id,
                            ));
                            if let Some(sym_idx) = self.get_symbol(&SymbolIdentifier::Name(root_name.clone()), scope_idx) {
                                let base = self.ir.push_expr(Expr::SymbolRef(sym_idx, self.ir.version_for_scope(sym_idx, scope_idx)));
                                self.ir.deferred_element_writes.push((base, key_id, expr_id));
                            }
                        }
                    }
                // An element of an element (`name[a][b] = value`).
                if !base_is_root_name {
                    self.record_field_element_write(&ctx, &target, expr_id);
                }
            }
        }
    }


    /// Give the call `value` is (the last operand of an `or`/`and` chain, `X = X or
    /// F()`), assigned to the global `name`, the table of what files write on that
    /// global (`Ir::created_global_instances`).
    fn record_assigned_global_instance(&mut self, name: &str, value: ExprId) {
        let ext = &self.ir.ext;
        let Some(&instance) = ext.scope0_symbols.get(&SymbolIdentifier::Name(name.to_string()))
            .and_then(|sym| ext.call_global_instances.get(sym))
        else { return };
        let mut value = value;
        loop {
            match self.ir.expr(value) {
                Expr::Grouped(inner) => value = *inner,
                Expr::BinaryOp { op: Operator::Or | Operator::And, rhs, .. } => value = *rhs,
                Expr::FunctionCall { ret_index: 0, .. } => {
                    self.ir.created_global_instances.insert(value, instance);
                    return;
                }
                _ => return,
            }
        }
    }

    /// Handle a simple single-name assignment (`x = expr`): creates/versions the
    /// symbol, applies @class / CreateFromMixins re-anchoring, and tracks
    /// multi-return sibling groups.
    fn build_assign_simple(
        &mut self,
        ctx: AssignCtx<'a, '_>,
        target: AssignTarget<'a, '_>,
        stack: &mut Vec<Frame<'a>>,
        multi_return_group: &mut MultiReturnGroup,
        cached_multi_ret_call: &mut Option<ExprId>,
    ) {
        let AssignCtx {
            assign, scope_idx, func_id, node, is_conditional,
            annotations: assign_annotations, flavor_guard: annotated_flavor_guard, ..
        } = ctx;
        let AssignTarget { ident, names, index, expression, expressions, identifiers_len, .. } = target;
        let root_name = &names[0];
        // Simple assignment: x = expr
        if let Some(Expression::Function(func)) = expression {
            let symbol_idx = self.ir.insert_or_version_symbol(SymbolIdentifier::Name(root_name.clone()), scope_idx, node);
            // Mark narrowing as overridden if this symbol has active narrowing
            if self.has_active_narrowing(symbol_idx, scope_idx) {
                self.narrowing.narrowing_overridden.entry(scope_idx).or_default()
                    .entry(symbol_idx).and_modify(|v| *v = (*v).min(node.start)).or_insert(node.start);
            }
            // Reassignment breaks any correlated-local group for this symbol.
            self.invalidate_correlated_locals(symbol_idx);
            self.invalidate_guard_implications(symbol_idx);
            self.forget_root_field_values(symbol_idx, scope_idx);
            let new_scope_idx = self.insert_function_definition(func, scope_idx, false);
            let func_idx = FunctionIndex(self.ir.functions.len() - 1);
            self.apply_annotations(func_idx, scope_idx, assign.syntax());
            self.type_params_by_written_type(func_idx, assign.syntax(), index, expression);
            let expr_id = self.ir.push_expr(Expr::FunctionDef(func_idx));
            self.ir.set_type_source(symbol_idx, expr_id);
            self.record_target_value(ident, expr_id, Self::write_is_annotated(&ctx, &target), None);
            if let Some(inner_block) = func.block() {
                stack.push(Frame {
                    block: inner_block,
                    next_stmt: 0,
                    scope_idx: new_scope_idx,
                    func_id: Some(func_idx),
                    constructor_of: None,
                    is_conditional: false,
                });
            }
        } else {
            let type_source = if let Some(expr) = expression {
                let lowered = Some(self.lower_expression(expr, scope_idx));
                // Cache the FunctionCall expr if this is the last
                // RHS expression and there are more LHS identifiers
                // (multi-return). This avoids re-lowering arguments
                // with post-assignment symbol versions.
                if index == expressions.len() - 1 && identifiers_len > expressions.len()
                    && let Some(expr_id) = lowered
                        && matches!(self.ir.expr(expr_id), Expr::FunctionCall { .. }) {
                            *cached_multi_ret_call = Some(expr_id);
                        }
                lowered
            } else {
                self.later_value(ctx, expressions, index, *cached_multi_ret_call)
            };
            let symbol_idx = self.ir.insert_or_version_global(SymbolIdentifier::Name(root_name.clone()), scope_idx, node, func_id.is_some());
            let current_guard = self.ir.symbols[symbol_idx.val()].flavor_guard;
            let called_guard = match expression {
                Some(Expression::FunctionCall(call)) => self.flavor_guard_mask_for_call(call, scope_idx).unwrap_or(0),
                _ => 0,
            };
            self.ir.symbols[symbol_idx.val()].flavor_guard = self.inferred_flavor_guards
                .symbol_write(symbol_idx, current_guard, annotated_flavor_guard, expression, called_guard);
            // A conditional write leaves the variable holding whichever branch
            // ran, so a guard written in one of them proves nothing afterwards —
            // and it must drop what an earlier write recorded, since the sibling
            // branch may have replaced it (`if C_Secrets then ok = canaccessvalue(v)
            // else ok = Legacy(v) end`). Passing no expression does both.
            let stored_guard = expression.filter(|_| !is_conditional);
            self.record_stored_secret_guard(symbol_idx, scope_idx, stored_guard);
            // Mark narrowing as overridden if this symbol has active narrowing
            if self.has_active_narrowing(symbol_idx, scope_idx) {
                self.narrowing.narrowing_overridden.entry(scope_idx).or_default()
                    .entry(symbol_idx).and_modify(|v| *v = (*v).min(node.start)).or_insert(node.start);
            }
            // Register / invalidate `or`-coalesce derivations.
            self.maybe_register_or_coalesce(symbol_idx, root_name, expression, scope_idx, false);
            // Reassignment breaks any correlated-local group for this symbol.
            self.invalidate_correlated_locals(symbol_idx);
            self.invalidate_guard_implications(symbol_idx);
            self.forget_root_field_values(symbol_idx, scope_idx);
            if let Some(expr_id) = type_source {
                self.ir.set_type_source(symbol_idx, expr_id);
                self.record_target_value(ident, expr_id, Self::write_is_annotated(&ctx, &target), None);
                // Track multi-return siblings: the names the last
                // expression's call fills (`a, b = F(), G()` has none).
                if index + 1 >= expressions.len()
                    && let Expr::FunctionCall { ret_index, call_range, .. } = self.ir.expr(expr_id) {
                    multi_return_group.call_range = *call_range;
                    multi_return_group.members.push((*ret_index, symbol_idx));
                }
                // A global a file-level `@defclass` call creates (`MyAddon =
                // LibStub("AceAddon-3.0"):NewAddon("MyAddon")`) is that class, as
                // for a local: its methods and `self` writes land on it now.
                if func_id.is_none()
                    && assign_annotations.class.is_none()
                    && !self.ir.symbol_type_annotations.contains_key(&symbol_idx)
                    && matches!(self.ir.expr(expr_id), Expr::FunctionCall { .. })
                    && let Some(&class_idx) = self.defclass_vars.get(root_name)
                {
                    let class_expr = self.ir.push_expr(Expr::Literal(ValueType::Table(Some(class_idx))));
                    self.ir.set_type_source(symbol_idx, class_expr);
                }
                // A global only this file defines, defaulted to a constructor (a
                // saved variable an event handler initializes, `DB = DB or { ... }`):
                // the workspace's table, which `DB` reads as, is the scan's copy of
                // it. A same-named local's constructor is another table.
                if !self.ir.local_decl_symbols.contains(&symbol_idx)
                    && let Some(scan_table) = self.ir.external_table_for(root_name)
                {
                    if self.ir.defines_global_alone(root_name)
                        && let Some(ctor) = self.constructor_operand(expr_id)
                    {
                        self.overlay_ctor_functions(scan_table, ctor, true);
                    } else if let Some(local) = self.ir.find_table_index(expr_id).filter(|t| !t.is_external())
                        && scan_table.is_external()
                        && self.ir.table(scan_table).class_name.is_none()
                    {
                        // Another file writes it too: the table this one builds is
                        // still the global's, whose fields others fill
                        // (`if type(DB) ~= "table" then DB = {} end`).
                        self.ir.exported_tables.entry(local).or_insert(scan_table);
                    }
                }
                // A call assigned to a global other files define members on
                // (`MyFrame = CreateFrame("Frame")`) is that global's object.
                if !self.ir.local_decl_symbols.contains(&symbol_idx) {
                    self.record_assigned_global_instance(root_name, expr_id);
                }
                if self.ir.symbol_type_annotations.contains_key(&symbol_idx) {
                    // Reassignment path for @type-annotated variables:
                    // record the original RHS for assign-type-mismatch
                    // and backward inference, but don't override type_source.
                    // The actual RHS type flows through so narrowing,
                    // branch merges, and type guards see real types.
                    // (The initial declaration at ~line 708 still masks
                    // via set_type_source; only reassignments preserve RHS.)
                    let ver = self.ir.symbols[symbol_idx.val()].versions.last_mut().unwrap();
                    if ver.original_type_source.is_none() {
                        ver.original_type_source = ver.type_source;
                    }
                }
                // The author's type for the value, as on a declaration. A bare `table` says
                // less than most values do (`DB = DB or { ... }`), and a `@class` types its
                // definition below.
                if (index > 0 || assign_annotations.class.is_none())
                    && let Some(at) = Self::written_type_annotation(&ctx, &target)
                    && !Self::is_bare_table(&at)
                    && let Some(vt) = self.apply_written_type(symbol_idx, &at)
                {
                    let version = self.ir.symbols[symbol_idx.val()].versions.len() - 1;
                    self.ir.written_type_annotations.insert((symbol_idx, version), vt);
                }
            }
            // Apply @class annotation on global assignments
            // (e.g. `---@class Foo\nMyMixin = {}`)
            if index == 0
                && let Some((_, class_table_idx)) = self.ir.resolve_class_annotation(
                    &assign_annotations.class, assign_annotations.class_comment_start, assign.syntax(),
                ) {
                    if let Some(rhs_expr_id) = self.ir.symbols[symbol_idx.val()]
                        .versions.last()
                        .and_then(|v| v.type_source)
                        && let Some(rhs_table_idx) = self.ir.find_table_index(rhs_expr_id)
                            .or_else(|| self.ir.setmetatable_instance_table(rhs_expr_id))
                    {
                        self.merge_runtime_fields_into_class(class_table_idx, rhs_table_idx);
                    }
                    let expr_id = self.ir.push_expr(Expr::Literal(
                        ValueType::Table(Some(class_table_idx))
                    ));
                    self.ir.set_type_source(symbol_idx, expr_id);
                    let has_type_ann = assign_annotations.var_type.is_some()
                        || expression.is_some_and(|e|
                            Self::extract_inline_type(e.syntax()).is_some());
                    if !has_type_ann {
                        self.ir.class_def_symbols.insert(symbol_idx, class_table_idx);
                    }
            }

            // `Derived = CreateFromMixins(Base, …)` for a global that is
            // a known external class: re-anchor the symbol to its own
            // class table (which inherits the mixin parents via the
            // cross-file build) so `self` in Derived's methods resolves
            // to Derived — seeing its own fields and the XML parentKey
            // fields landed on the mixin class — not the bare
            // CreateFromMixins return type (the base). The class is
            // flagged `open_mixin`, so `undefined-field` stays permissive
            // about untracked runtime fields. Skipped when an explicit
            // @class/@type already drives the type.
            if index == 0
                && assign_annotations.class.is_none()
                && assign_annotations.var_type.is_none()
                && expression.is_some_and(Self::is_create_from_mixins_call)
                && let Some(ext_class_idx) = self.ir.external_class_table_for(root_name)
            {
                let expr_id = self.ir.push_expr(Expr::Literal(
                    ValueType::Table(Some(ext_class_idx))
                ));
                self.ir.set_type_source(symbol_idx, expr_id);
                // Its own class is what the write gives the global to other files.
                self.record_target_value(ident, expr_id, false, None);
            }

            // A global a built-in stub declares, written `nil`, keeps the stub's
            // type, unless an author annotation or one of the class anchors above
            // typed the write.
            if !Self::write_is_annotated(&ctx, &target)
                && self.ir.symbols[symbol_idx.val()].versions.last().and_then(|v| v.type_source) == type_source
            {
                self.keep_stub_global_type(symbol_idx, root_name);
            }
        }
    }

    /// A value this file writes to a global a built-in stub declares, which
    /// resolves to `nil` (a saved original that reads `nil` restored, a plain `X =
    /// nil`), leaves the global the stub's type, as every other file reads it; any
    /// other value types the global as written (`Analysis::written_version_type`).
    /// A function definition is never `nil`, so it isn't recorded.
    fn keep_stub_global_type(&mut self, symbol_idx: SymbolIndex, name: &str) {
        // A `local` of the name declared in the global's scope versions its symbol
        // (`Ir::local_redeclarations`): the writes after it are the local's.
        if self.ir.local_decl_symbols.contains(&symbol_idx)
            || self.ir.symbol_type_annotations.contains_key(&symbol_idx)
            || self.ir.local_redeclarations.iter().any(|&(sym, _)| sym == symbol_idx)
        {
            return;
        }
        let Some(stub) = self.ir.stub_global(&SymbolIdentifier::Name(name.to_string())) else { return };
        let version = self.ir.symbols[symbol_idx.val()].versions.len() - 1;
        self.ir.mark_stub_global_write(symbol_idx, version, stub);
    }

    /// Lay the function entries of the table `rhs` this file writes over
    /// `scan_table`, the scan's anonymous copy of it (`ns.T = { f = function() end }`,
    /// or `ns.M = M` for a local table `M`), nested tables' entries likewise: other
    /// files read the methods the scan registered for them, but this file reads its
    /// own definitions, as it does a `function ns.T.f()` it defines. `untyped` lays
    /// the entries the scan couldn't type, the copy's `any`, over it too. Recorded in
    /// `ctor_overlays` for [`Self::overlay_written_functions`].
    fn overlay_ctor_functions(&mut self, scan_table: TableIndex, rhs: ExprId, untyped: bool) {
        self.ctor_overlays.push((scan_table, rhs));
        self.overlay_table_functions(scan_table, rhs, 0, true, untyped);
    }

    /// The table constructor the `and`/`or` chain `expr` holds as an operand
    /// (`DB or { ... }`).
    fn constructor_operand(&self, expr: ExprId) -> Option<ExprId> {
        match *self.ir.expr(expr) {
            Expr::Grouped(inner) => ensure_sufficient_stack(|| self.constructor_operand(inner)),
            Expr::BinaryOp { op: Operator::Or | Operator::And, lhs, rhs } => [rhs, lhs].into_iter().find_map(|operand| {
                if matches!(self.ir.expr(operand), Expr::TableConstructor(_)) { Some(operand) } else { ensure_sufficient_stack(|| self.constructor_operand(operand)) }
            }),
            _ => None,
        }
    }

    /// Lay the functions of the tables this file's writes recorded in
    /// `ctor_overlays` hold now the file is built over the scan's copies: a method
    /// defined on a local table after it is exported (`ns.M = M` then
    /// `function M:f()`) is the file's own too. An entry laid at the write, or
    /// defined on the copy since (`function ns.M.f()`), stays.
    fn overlay_written_functions(&mut self) {
        for (scan_table, rhs) in std::mem::take(&mut self.ctor_overlays) {
            self.overlay_table_functions(scan_table, rhs, 0, false, false);
        }
    }

    /// Lay the function entries of the local table `rhs` holds over `scan_table`
    /// (see [`Self::overlay_ctor_functions`]): all of them when `replace`, else
    /// those the copy has no definition of from this file. Once the file is built
    /// (not `replace`), so are the entries the copy lacks, such as the fields the
    /// table's methods write through `self`, holding every write by then. With
    /// `untyped`, so are the entries the copy holds as `any`, a value the scan
    /// couldn't type, that the file doesn't overlay yet.
    fn overlay_table_functions(&mut self, scan_table: TableIndex, rhs: ExprId, depth: usize, replace: bool, untyped: bool) {
        if depth > 16 || !scan_table.is_external() || self.ir.table(scan_table).class_name.is_some() {
            return;
        }
        let Some(local) = self.ir.find_table_index(rhs).filter(|t| !t.is_external()) else { return };
        self.ir.exported_tables.entry(local).or_insert(scan_table);
        let entries: Vec<(String, FieldInfo)> = self.ir.tables[local.val()].fields.iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (name, fi) in entries {
            let overlaid = self.ir.overlay_fields.get(&scan_table).is_some_and(|fields| fields.contains_key(&name));
            if matches!(self.ir.expr(fi.expr), Expr::FunctionDef(_)) {
                if replace || !overlaid {
                    self.ir.insert_overlay_field(scan_table, name, fi);
                }
                continue;
            }
            let scanned_field = self.ir.table(scan_table).fields.get(&name);
            let untyped_entry = untyped && scanned_field
                .is_some_and(|f| f.annotation.is_none() && matches!(self.ir.expr(f.expr), Expr::Literal(ValueType::Any)));
            // An entry of the constructor written there that other files read as a
            // slot (inversion slice 3) is this file's write of it, read as the slot's
            // other writes are (`Ir::slot_union_exprs`).
            let slot_entry = scanned_field
                .filter(|f| replace && f.annotation_text.is_none() && fi.annotation.is_none() && self.ir.is_slot_primary(f.expr))
                .map(|f| FieldInfo { extra_exprs: vec![fi.expr], annotation: None, annotation_type_raw: None, ..f.clone() });
            let scanned = scanned_field.map(|f| match f.annotation {
                Some(ValueType::Table(Some(t))) => Some(t),
                _ => self.ir.find_table_index(f.expr),
            });
            if let (false, false, Some(slot)) = (overlaid, untyped_entry, slot_entry) {
                self.ir.insert_overlay_field(scan_table, name, slot);
                continue;
            }
            match scanned {
                // A nested constructor, or a local table the entry holds.
                Some(Some(nested)) => self.overlay_table_functions(nested, fi.expr, depth + 1, replace, untyped),
                Some(None) if untyped_entry && !overlaid => self.ir.insert_overlay_field(scan_table, name, fi),
                Some(None) => {}
                None if !replace && !overlaid => self.ir.insert_overlay_field(scan_table, name, fi),
                None => {}
            }
        }
    }

    /// Merge a runtime table constructor's fields into the `@class`/`@enum` class
    /// table it was annotated with. Author-declared (`@field`) or prescan-created
    /// fields win, but enum literal values are copied onto the class field's expr
    /// so hover can show `name = value`, and a placeholder `Any` enum member (the
    /// scan couldn't infer a variable's type syntactically, so it registered the
    /// member as `any`) is upgraded to point at the constructor's real value expr —
    /// letting the member's type, and the enum's number/string kind
    /// (`finalize_enum_kinds`), resolve from the actual assignment instead of
    /// collapsing to `any`. New fields (not already on the class table) are
    /// inserted wholesale.
    /// Point the copies of the field `name` this file's subclasses of `class` took
    /// while it held `placeholder` (prescan's inheritance) at its `upgraded` value.
    fn retarget_inherited_copies(&mut self, class: TableIndex, name: &str, placeholder: ExprId, upgraded: &FieldInfo) {
        for idx in 0..self.ir.tables.len() {
            let table = &mut self.ir.tables[idx];
            if !table.parent_classes.contains(&class) {
                continue;
            }
            if let Some(copy) = table.fields.get_mut(name).filter(|copy| copy.expr == placeholder) {
                copy.expr = upgraded.expr;
                copy.extra_exprs.clone_from(&upgraded.extra_exprs);
            }
        }
    }

    pub(super) fn merge_runtime_fields_into_class(&mut self, class_table_idx: TableIndex, rhs_table_idx: TableIndex) {
        if class_table_idx.is_external()
            || rhs_table_idx.is_external()
            || rhs_table_idx == class_table_idx
        {
            return;
        }
        self.ir.ctor_merged_class.insert(rhs_table_idx, class_table_idx);
        let is_enum = self.ir.tables[class_table_idx.val()].enum_kind.is_enum();
        let runtime_fields: Vec<(String, FieldInfo)> =
            self.ir.tables[rhs_table_idx.val()].fields.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
        for (name, field_info) in runtime_fields {
            // Only a scan-injected placeholder — an enum member or a constructor
            // field the scan could only type coarsely — may be upgraded. A
            // user-written `@field x any` is structurally identical here
            // (`annotation = Some(Any)`) but must keep resolving to `any`, so it
            // is deliberately absent from `ctor_placeholder_fields`.
            let ctor_inferred = is_enum
                || self.ir.ctor_placeholder_fields.contains(&(class_table_idx, name.clone()));
            let runtime_is_table = matches!(self.ir.expr(field_info.expr), Expr::TableConstructor(_));
            let runtime_is_function = matches!(self.ir.expr(field_info.expr), Expr::FunctionDef(_));
            match self.ir.tables[class_table_idx.val()].fields.entry(name) {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    if ctor_inferred
                        && runtime_is_table
                        && matches!(e.get().annotation, Some(ValueType::Table(None)))
                    {
                        // A nested constructor the scan typed as a bare `table`:
                        // its own table is the field's value, so a later
                        // `function C.sub.f()` attaches to it as on a plain table.
                        let visibility = e.get().visibility;
                        e.insert(FieldInfo { visibility, ..field_info });
                    } else if ctor_inferred
                        && runtime_is_function
                        && matches!(e.get().annotation, Some(ValueType::Function(None)))
                    {
                        // A function entry the scan typed as a bare `function`: its
                        // definition here carries the signature.
                        let visibility = e.get().visibility;
                        e.insert(FieldInfo { visibility, ..field_info });
                    } else if ctor_inferred && matches!(e.get().annotation, Some(ValueType::Any)) {
                        // Upgrade a placeholder `Any` field to point at the
                        // constructor's real value expr. This covers both enum
                        // members and `@class`-on-constructor fields whose value
                        // is a symbol/field reference (e.g. `x = OTHER.field`),
                        // which the annotation scan types as `any` because it
                        // can't resolve references cross-referentially — only the
                        // defining file's per-file analysis has the real expr.
                        // Keeping the `Any` annotation means the existing
                        // placeholder refinement (hover / resolve_expr_type /
                        // refine_any_field_type) resolves the field from that expr
                        // — the concrete type when it resolves, gracefully falling
                        // back to `any` when it doesn't — and `finalize_enum_kinds`
                        // reads the real value for enum kinds. The constructor expr
                        // already carries its own literals, so no literal copy is
                        // needed here.
                        let placeholder = e.get().expr;
                        e.get_mut().expr = field_info.expr;
                        if !field_info.extra_exprs.is_empty() {
                            e.get_mut().extra_exprs = field_info.extra_exprs;
                        }
                        // The copies the file's subclasses took of the placeholder
                        // (prescan's inheritance) read the value too.
                        let upgraded = e.get().clone();
                        let name = e.key().clone();
                        self.retarget_inherited_copies(class_table_idx, &name, placeholder, &upgraded);
                    } else {
                        // Prescan-created fields don't have literals; copy from the
                        // constructor field so hover can show enum values like
                        // `= 0` or `= "value"`.
                        let class_expr = e.get().expr;
                        if let Some(val) = self.ir.number_literals.get(&field_info.expr).cloned() {
                            self.ir.number_literals.insert(class_expr, val);
                        }
                        if let Some(val) = self.ir.string_literals.get(&field_info.expr).cloned() {
                            self.ir.string_literals.insert(class_expr, val);
                        }
                    }
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(field_info);
                }
            }
        }
    }

    fn build_stmt_function_call(&mut self, call: &FunctionCall<'a>, scope_idx: ScopeIndex) {
        let call_expr_id = self.lower_function_call(call, scope_idx, 0, true);
        // Narrow first argument after assert() calls
        if let Some(ident) = call.identifier() {
            let names = ident.names();
            if names.len() == 1 && names[0] == "assert"
                && let Some(args) = call.arguments() {
                    if let Expr::FunctionCall { args: lowered, .. } = self.expr(call_expr_id)
                        && let Some(&condition) = lowered.first()
                    {
                        self.required_conditions.push((condition, true));
                    }
                    let exprs = args.expressions();
                    if let Some(first_arg) = exprs.first() {
                        let (call_start, call_end) = node_range(call.syntax());
                        self.flavor_exit_from = Some(call_end);
                        self.narrow_assert_expr(first_arg, scope_idx);
                        self.flavor_exit_from = None;
                        if let Some((_, block_end)) = self.block_range_containing(scope_idx, call_start) {
                            self.record_secret_guard(first_arg, scope_idx, scope_idx, true, (call_end, block_end));
                        }
                    }
                }
        }
        // @narrows-arg: narrow the targeted argument's type to the
        // call's return type (e.g. `Mixin(f, M)` narrows `f` to `T & M`).
        self.try_narrows_arg(call, call_expr_id, scope_idx);
    }

    /// If `sym_idx`'s pre-branch version `pre_ver` is a *live* alias of another
    /// local — i.e. it was introduced by `local x = other` and `other` has not
    /// been reassigned since — return that origin symbol.
    ///
    /// This lets guard narrowing recorded against `other` (e.g. the false path of
    /// `if type(other) == "string"`) also refine `x` in the implicit-else merge,
    /// since `x` still holds `other`'s value there. The version-equality check is
    /// what makes it sound: if `other` were reassigned between the alias and the
    /// guard, the guard would narrow a value `x` no longer holds.
    ///
    /// Must be evaluated *before* this scope's BranchMerge versions are pushed:
    /// those carry `created_in_scope == scope_idx`, so if `other` is itself merged
    /// its merge version would satisfy `version_for_scope_ancestors_only` and
    /// corrupt the equality baseline. The call site snapshots all origins up front.
    fn pre_branch_alias_origin(&self, sym_idx: SymbolIndex, pre_ver: usize, scope_idx: ScopeIndex) -> Option<SymbolIndex> {
        let src = self.ir.symbols[sym_idx.val()].versions.get(pre_ver)?.type_source?;
        let &Expr::SymbolRef(origin, origin_ver) = self.ir.try_expr(src)? else { return None };
        if origin.is_external() || origin == sym_idx {
            return None;
        }
        (origin_ver == self.ir.version_for_scope_ancestors_only(origin, scope_idx)).then_some(origin)
    }

    /// Mirror guard narrowing recorded against `alias_origin` onto its alias
    /// `sym_idx`, for a branch `bs` where the alias is neither reassigned nor
    /// directly narrowed. A positive guard (`type(origin) == "T"`) filters the
    /// alias to `T`; the negated (else) side strips `T`. Returns the narrowed
    /// contribution expr, or `None` when there's no live alias or the origin
    /// isn't narrowed in `bs`.
    fn push_alias_branch_narrowing(&mut self, sym_idx: SymbolIndex, pre_ver: usize, bs: ScopeIndex, alias_origin: Option<SymbolIndex>) -> Option<ExprId> {
        let origin = alias_origin?;
        if let Some(gt) = self.narrowing.type_filtered_symbols.get(&bs)
            .and_then(|m| m.get(&origin)).cloned() {
            let pre_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, pre_ver));
            return Some(self.ir.push_expr(Expr::TypeFilter(pre_ref, gt)));
        }
        if let Some(gt) = self.narrowing.type_stripped.get(&bs)
            .and_then(|m| m.get(&NarrowTarget::Symbol(origin))).cloned() {
            let pre_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, pre_ver));
            return Some(self.ir.push_expr(Expr::CastRemove(pre_ref, gt)));
        }
        None
    }

    /// Process pending branch merges whose parent scope is `scope_idx`: for each
    /// if/elseif/else chain that finished, create merged symbol versions in the
    /// parent scope so code after the chain sees the union type. See the call site
    /// in `build_ir` for why this runs before the pop check.
    fn process_pending_branch_merges(&mut self, scope_idx: ScopeIndex, pending_branch_merges: &mut Vec<PendingBranchMerge>) {
        let mut mi = 0;
        while mi < pending_branch_merges.len() {
            if pending_branch_merges[mi].parent_scope == scope_idx {
                let merge = pending_branch_merges.swap_remove(mi);
                let branch_scopes = &merge.branch_scopes;
                // Collect symbols assigned in branch scopes: sym_idx → [(scope, ver_idx)]
                let mut sym_branch_vers: HashMap<SymbolIndex, Vec<(ScopeIndex, usize)>> = HashMap::default();
                for (sym_idx_raw, sym) in self.ir.symbols.iter().enumerate() {
                    if sym_idx_raw >= EXT_BASE { break; }
                    let sym_idx = SymbolIndex(sym_idx_raw);
                    // Skip symbols declared inside branch scopes — they are
                    // local to the branch and should not receive merge versions
                    // at the parent scope.
                    if branch_scopes.contains(&sym.scope_idx) {
                        continue;
                    }
                    for (ver_idx, ver) in sym.versions.iter().enumerate() {
                        if branch_scopes.contains(&ver.created_in_scope) {
                            // Skip synthetic narrowing versions created by the
                            // narrowing machinery (OverloadNarrow, StripNil, StripFalsy,
                            // TypeFilter, CastRemove). Counting these as "branch
                            // assignments" would produce spurious correlated-local groups
                            // for variables that are merely narrowed (not assigned) inside
                            // the branch. Real assignments (SymbolRef, FieldAccess,
                            // FunctionCall, etc.) are NOT narrowing-only and must be
                            // counted as branch assignments for the merge.
                            if self.ir.is_narrowing_only_version(sym_idx, ver_idx) {
                                continue;
                            }
                            sym_branch_vers.entry(sym_idx)
                                .or_default()
                                .push((ver.created_in_scope, ver_idx));
                        }
                    }
                }

                // Collect symbols assigned in ALL explicit branches for
                // correlated-local tracking. Only for implicit-else merges
                // (no explicit else block) where the implicit path contributes nil.
                let mut correlated_group: Vec<SymbolIndex> = Vec::new();

                // Snapshot each merged symbol's live alias origin BEFORE the loop
                // below starts pushing BranchMerge versions. Computed mid-loop this
                // is non-deterministic: the loop pushes one merge version per symbol
                // with created_in_scope == scope_idx, which
                // version_for_scope_ancestors_only would then return for an origin
                // that is itself merged (reassigned in a branch) — so
                // pre_branch_alias_origin's liveness check would depend on HashMap
                // iteration order. Taken up front, every origin still shows its
                // pre-branch version.
                let alias_origins: HashMap<SymbolIndex, SymbolIndex> = sym_branch_vers
                    .keys()
                    .filter_map(|&s| {
                        let pv = self.ir.version_for_scope_ancestors_only(s, scope_idx);
                        self.pre_branch_alias_origin(s, pv, scope_idx).map(|o| (s, o))
                    })
                    .collect();

                for (sym_idx, branch_vers) in &sym_branch_vers {
                    let assigned_scopes: HashSet<ScopeIndex> = branch_vers.iter().map(|(s, _)| *s).collect();

                    // Track symbols assigned (not just narrowed) in every
                    // explicit branch for correlated-local narrowing.
                    if merge.has_implicit_else {
                        let all_assigned = branch_scopes.iter().all(|bs| assigned_scopes.contains(bs));
                        if all_assigned {
                            correlated_group.push(*sym_idx);
                        }
                    }

                    // Find the pre-branch version excluding child scope versions.
                    let pre_ver = self.ir.version_for_scope_ancestors_only(*sym_idx, scope_idx);
                    // If the pre-branch version aliases another local (`local x =
                    // other`), guard narrowing on that origin refines x too — in any
                    // branch where x isn't itself reassigned/narrowed, and in the
                    // implicit-else path below. Read from the pre-loop snapshot so the
                    // liveness check isn't perturbed by merge versions this loop pushes.
                    let alias_origin = alias_origins.get(sym_idx).copied();
                    let mut merge_exprs = Vec::new();
                    for &bs in branch_scopes {
                        if branch_vers.iter().any(|(s, _)| *s == bs) {
                            // Branch assigned: reference the latest version visible
                            // from the branch scope, which includes any post-assignment
                            // narrowing (e.g. early-exit guards, assert) that refined
                            // the type within the branch.
                            let latest_ver = self.ir.version_for_scope(*sym_idx, bs);
                            let sym_ref = self.ir.push_expr(Expr::SymbolRef(*sym_idx, latest_ver));
                            merge_exprs.push(sym_ref);
                        } else if self.is_symbol_narrowed(*sym_idx, bs)
                            || self.is_symbol_falsy_narrowed(*sym_idx, bs) {
                            // Branch narrowed but not assigned: apply the narrowing.
                            let pre_ref = self.ir.push_expr(Expr::SymbolRef(*sym_idx, pre_ver));
                            let guard_type = self.narrowing.type_filtered_symbols.get(&bs)
                                .and_then(|m| m.get(sym_idx)).cloned();
                            if let Some(gt) = guard_type {
                                let filtered = self.ir.push_expr(Expr::TypeFilter(pre_ref, gt));
                                merge_exprs.push(filtered);
                            } else {
                                let stripped = self.ir.push_expr(Expr::StripNil(pre_ref));
                                merge_exprs.push(stripped);
                            }
                        } else if let Some(narrowed) =
                            self.push_alias_branch_narrowing(*sym_idx, pre_ver, bs, alias_origin) {
                            // Branch narrows the aliased origin but not x itself: x
                            // still holds the origin's value, so mirror the narrowing.
                            merge_exprs.push(narrowed);
                        } else {
                            // Branch neither assigns nor narrows: use the raw
                            // pre-branch version (the variable is unchanged).
                            let pre_ref = self.ir.push_expr(Expr::SymbolRef(*sym_idx, pre_ver));
                            merge_exprs.push(pre_ref);
                        }
                    }
                    // Implicit else: when there's no explicit else block,
                    // the path where all conditions were false keeps the
                    // pre-if version of the variable. Strip any type() guard
                    // types since those conditions were all false.
                    if merge.has_implicit_else {
                        let mut pre_ref = self.ir.push_expr(Expr::SymbolRef(*sym_idx, pre_ver));
                        // All branch conditions were false in the implicit-else path,
                        // so strip each branch's positive guard type — for x itself
                        // and, when x aliases another local, for that origin too.
                        for &bs in branch_scopes {
                            let filtered = self.narrowing.type_filtered_symbols.get(&bs);
                            let gt = filtered.and_then(|m| m.get(sym_idx))
                                .or_else(|| alias_origin.and_then(|o| filtered.and_then(|m| m.get(&o))))
                                .cloned();
                            if let Some(gt) = gt {
                                pre_ref = self.ir.push_expr(Expr::CastRemove(pre_ref, gt));
                            }
                        }
                        // For nil-guarded variables, wrap the implicit-else
                        // contribution in StripNil/StripFalsy. The condition
                        // being false means the variable was non-nil/non-falsy
                        // in the implicit else path. Only the implicit-else
                        // expression is stripped — body contributions keep their
                        // full type (e.g. a reassignment to `boolean` keeps
                        // `false` as a possible value).
                        if let Some(&(_, strip_falsy)) = merge.implicit_else_strip_nil
                            .iter().find(|(gs, _)| *gs == *sym_idx)
                        {
                            pre_ref = if strip_falsy {
                                self.ir.push_expr(Expr::StripFalsy(pre_ref))
                            } else {
                                self.ir.push_expr(Expr::StripNil(pre_ref))
                            };
                        }
                        merge_exprs.push(pre_ref);
                    }

                    let final_expr = self.ir.push_expr(Expr::BranchMerge(merge_exprs));
                    let node = self.ir.symbols[sym_idx.val()].versions[pre_ver].def_node;
                    let order = self.ir.next_order();
                    self.ir.symbols[sym_idx.val()].versions.push(SymbolVersion {
                        def_node: node,
                        type_source: Some(final_expr),
                        resolved_type: None,
                        type_args: Vec::new(),
                        created_in_scope: scope_idx,
                        creation_order: order,
                        original_type_source: None,
                    });
                    // A falsy-region fact here (`if x then return end` → x is nil or
                    // false) doesn't survive a branch giving x a value. Other facts
                    // are kept: the assigned values usually satisfy them
                    // (`assert(type(x) == "string")` before `x = "y"`).
                    if self.is_symbol_truthy_narrowed(*sym_idx, scope_idx) {
                        self.narrowing.narrowing_overridden.entry(scope_idx).or_default()
                            .entry(*sym_idx).and_modify(|v| *v = (*v).min(merge.chain_end)).or_insert(merge.chain_end);
                    }

                    // In loop scopes, retroactively update SymbolRef expressions
                    // that still point to a pre-loop version. This makes the
                    // merged type (from previous iterations) visible within the
                    // loop body — e.g. a variable assigned in an if-branch
                    // becomes non-nil in subsequent elseif branches.
                    // Excludes references inside nested function scopes (closures)
                    // to preserve closure capture semantics.
                    if self.ir.scopes[scope_idx.val()].is_loop {
                        let merge_ver = self.ir.symbols[sym_idx.val()].versions.len() - 1;
                        // Collect function body scopes nested within the loop
                        let func_scopes: Vec<ScopeIndex> = self.ir.functions.iter()
                            .map(|f| f.scope)
                            .filter(|fs| fs.val() < self.ir.scopes.len()
                                && Self::is_scope_in_subtree_static(&self.ir.scopes, *fs, scope_idx))
                            .collect();
                        let sites = self.sym_ref_sites.get(sym_idx).cloned().unwrap_or_default();
                        for (expr_id, offset) in sites {
                            let (s, old_ver) = match self.ir.exprs[expr_id.val()] {
                                Expr::SymbolRef(s, v) if s == *sym_idx && v < merge_ver => (s, v),
                                _ => continue,
                            };
                            // Only update references whose current version was
                            // created outside the loop (i.e. the pre-loop value).
                            // Exception: narrowing-only versions (StripNil/StripFalsy
                            // wrapping a pre-loop SymbolRef) created inside the loop
                            // from correlated-local narrowing in elseif conditions.
                            let old_scope = self.ir.symbols[s.val()].versions[old_ver].created_in_scope;
                            let narrowing_inner_expr = if Self::is_scope_in_subtree_static(&self.ir.scopes, old_scope, scope_idx) {
                                self.ir.symbols[s.val()].versions[old_ver]
                                    .type_source.and_then(|ts| {
                                        let inner = match self.ir.expr(ts) {
                                            Expr::StripNil(i) | Expr::StripFalsy(i) => Some(*i),
                                            _ => None,
                                        };
                                        inner.filter(|i| match self.ir.expr(*i) {
                                            Expr::SymbolRef(rs, rv) if *rs == s => {
                                                let base_scope = self.ir.symbols[s.val()].versions[*rv].created_in_scope;
                                                !Self::is_scope_in_subtree_static(&self.ir.scopes, base_scope, scope_idx)
                                            }
                                            _ => false,
                                        })
                                    })
                            } else {
                                None
                            };
                            if Self::is_scope_in_subtree_static(&self.ir.scopes, old_scope, scope_idx)
                                && narrowing_inner_expr.is_none()
                            {
                                continue;
                            }
                            // Ensure the reference site is within the loop scope.
                            let Some(site_scope) = self.ir.scope_at_offset(offset) else { continue };
                            if !Self::is_scope_in_subtree_static(&self.ir.scopes, site_scope, scope_idx) {
                                continue;
                            }
                            // Skip references inside nested function bodies (closures).
                            if func_scopes.iter().any(|fs|
                                Self::is_scope_in_subtree_static(&self.ir.scopes, site_scope, *fs)
                            ) {
                                continue;
                            }
                            self.ir.exprs[expr_id.val()] = Expr::SymbolRef(s, merge_ver);
                            if let Some(inner_expr_id) = narrowing_inner_expr {
                                // For narrowing versions: also patch the inner
                                // SymbolRef in the version's type_source so the
                                // version resolves to StripNil(merged_type) = non-nil.
                                // Keep symbol_version_at pointing to the narrowing
                                // version so hover displays the narrowed type.
                                self.ir.exprs[inner_expr_id.val()] = Expr::SymbolRef(s, merge_ver);
                            } else {
                                self.symbol_version_at.insert(offset, merge_ver);
                            }
                        }
                    }
                }

                // Register correlated-local group (2+ symbols assigned in
                // every explicit branch of an if-without-else chain).
                if correlated_group.len() >= 2 {
                    self.correlated_locals.push(correlated_group);
                }
            } else {
                mi += 1;
            }
        }
    }

    /// Run end-of-block cleanup after a frame is popped: synthesize correlated
    /// return-only overloads for a finished function body, apply pending while-loop
    /// exit narrowings, and forward do-block / for-loop reassignments to the parent
    /// scope. `stack` is the post-pop stack (its top is the resumed parent frame).
    fn finalize_popped_frame(&mut self, popped_block: Block<'a>, popped_scope: ScopeIndex, popped_func_id: Option<FunctionIndex>, stack: &[Frame<'a>], pending_while_narrowings: &mut Vec<PendingWhileNarrowing>) {
        let block_node = popped_block.syntax();
        // If the popped frame was the outermost frame for `popped_func_id`
        // (i.e. the function body itself, not a nested if/do block within it),
        // try to synthesize correlated return-only overloads. Doing this BEFORE
        // any later code that calls the function ensures `narrow_siblings`
        // sees the synthesized overloads at sibling-narrowing points.
        if let Some(fid) = popped_func_id
            && stack.last().and_then(|f| f.func_id) != Some(fid) {
                // Fall-through from the end of the function body implies
                // an implicit nil return at every slot. Union it into
                // the inferred type when there are no `@return`
                // annotations.
                if !self.lowered_block_always_exits(&popped_block) {
                    self.ir.functions[fid.val()].implicit_nil_return = true;
                }
                self.expand_tail_call_returns(fid);
                self.synthesize_correlated_return_overloads(fid);
            }
        // Apply pending while-loop exit narrowings when a while body scope pops.
        // First, merge body-reassigned symbols with their pre-loop types —
        // the loop body may not execute (condition false on entry), so the
        // post-loop type is a union of pre-loop and in-body.
        // Then apply exit narrowings (StripNil/StripFalsy) on top.
        let mut wi = 0;
        while wi < pending_while_narrowings.len() {
            if pending_while_narrowings[wi].body_scope == popped_scope {
                let narrowing = pending_while_narrowings.swap_remove(wi);
                // Step 1: Create merge versions for symbols reassigned in the
                // body. The loop body may not execute, so the post-loop type
                // is a union of the pre-loop type and the in-body type.
                // Skip the scan when all body-reassigned symbols are already
                // covered by exit narrowings (the common single-variable case).
                let has_uncovered_body_ver = self.ir.symbols.iter().enumerate().any(|(i, sym)| {
                    sym.scope_idx != popped_scope
                        && !narrowing.symbols.iter().any(|(s, _)| s.val() == i)
                        && sym.versions.iter().enumerate().any(|(vi, ver)|
                            ver.created_in_scope == popped_scope
                            && !self.ir.is_narrowing_only_version(SymbolIndex(i), vi))
                });
                if has_uncovered_body_ver {
                    for sym_idx_raw in 0..self.ir.symbols.len() {
                        if self.ir.symbols[sym_idx_raw].scope_idx == popped_scope {
                            continue; // local to the body scope
                        }
                        let sym_idx = SymbolIndex(sym_idx_raw);
                        if narrowing.symbols.iter().any(|(s, _)| *s == sym_idx) { continue; }
                        let body_ver = self.ir.symbols[sym_idx_raw].versions.iter().enumerate().rev()
                            .find(|(vi, ver)| ver.created_in_scope == popped_scope
                                && !self.ir.is_narrowing_only_version(sym_idx, *vi))
                            .map(|(i, _)| i);
                        if let Some(body_ver) = body_ver {
                            let pre_loop_ver = self.ir.version_for_scope_ancestors_only(sym_idx, narrowing.parent_scope);
                            let pre_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, pre_loop_ver));
                            let body_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, body_ver));
                            let merge_expr = self.ir.push_expr(Expr::BranchMerge(vec![pre_ref, body_ref]));
                            let node = self.ir.symbols[sym_idx_raw].versions[pre_loop_ver].def_node;
                            let order = self.ir.next_order();
                            self.ir.symbols[sym_idx_raw].versions.push(SymbolVersion {
                                def_node: node,
                                type_source: Some(merge_expr),
                                resolved_type: None,
                                type_args: Vec::new(),
                                created_in_scope: narrowing.parent_scope,
                                creation_order: order,
                                original_type_source: None,
                            });
                        }
                    }
                }
                // Step 2: Apply exit narrowings on top of the reset versions.
                for (sym_idx, strip_falsy) in &narrowing.symbols {
                    if *strip_falsy {
                        self.push_strip_falsy_version(*sym_idx, narrowing.parent_scope);
                    } else {
                        self.push_strip_nil_version(*sym_idx, narrowing.parent_scope);
                    }
                }
            } else {
                wi += 1;
            }
        }
        // Propagate symbol versions from do-block scopes to the parent.
        // A do-block executes unconditionally, so any reassignment inside
        // it should be visible to sibling scopes (e.g. function bodies
        // defined after the do-block). Without this, version_for_scope
        // can't see versions in sibling scopes because they're neither
        // ancestors nor descendants.
        if block_node.parent().is_some_and(|p| p.kind() == SyntaxKind::DoBlock)
            && let Some(parent_scope) = self.ir.scopes[popped_scope.val()].parent {
                self.forward_versions_to_parent(popped_scope, parent_scope);
            }
        // Forward loop-body reassignments to the parent scope on pop
        // (numeric `for` and `for-in`). A symbol reassigned inside the
        // loop — e.g. via an if-branch assignment — gets its merged
        // version created in the loop scope. version_for_scope can reach
        // that from the parent via descendant visibility, but NOT from a
        // sibling control-flow block after the loop (a different subtree),
        // so such uses would fall back to the stale pre-loop version.
        // Forwarding the latest non-narrowing loop-scope version into the
        // parent scope makes the post-loop type visible to sibling uses as
        // well. We forward the in-body type as-is (not a fresh union with
        // the pre-loop value): this matches what a direct post-loop use
        // already resolves to, so a `if not x then x = v end` guard that
        // strips nil keeps its narrowed type rather than re-acquiring nil.
        // Known limitation: a for-loop body can execute zero times (e.g.
        // `for i = 1, 0 do` or empty iterator), so the forwarded type is
        // technically unsound for the empty-loop case — pre-loop nil would
        // appear as non-nil. The while-loop handler (pending_while_narrowings)
        // gets this right by creating a BranchMerge union with the pre-loop
        // type, but we chose consistency with direct post-loop descendant
        // visibility over correctness here.
        if block_node.parent().is_some_and(|p|
            matches!(p.kind(), SyntaxKind::ForCountLoop | SyntaxKind::ForInLoop))
            && let Some(parent_scope) = self.ir.scopes[popped_scope.val()].parent {
                self.forward_versions_to_parent(popped_scope, parent_scope);
            }
    }

    /// Forward symbol versions from `popped_scope` to `parent_scope`.
    /// For each symbol that (a) is not local to `popped_scope` and (b) has a
    /// non-narrowing version created there, create a `SymbolRef` forwarding
    /// version in `parent_scope` so sibling scope subtrees can see it.
    fn forward_versions_to_parent(&mut self, popped_scope: ScopeIndex, parent_scope: ScopeIndex) {
        for sym_idx_raw in 0..self.ir.symbols.len() {
            if sym_idx_raw >= EXT_BASE { break; }
            if self.ir.symbols[sym_idx_raw].scope_idx == popped_scope {
                continue;
            }
            let sym_idx = SymbolIndex(sym_idx_raw);
            let mut found_ver = None;
            for (ver_idx, ver) in self.ir.symbols[sym_idx_raw].versions.iter().enumerate() {
                if ver.created_in_scope == popped_scope
                    && !self.ir.is_narrowing_only_version(sym_idx, ver_idx)
                {
                    found_ver = Some(ver_idx);
                }
            }
            if let Some(ver_idx) = found_ver {
                let sym_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, ver_idx));
                let node = self.ir.symbols[sym_idx_raw].versions[ver_idx].def_node;
                let order = self.ir.next_order();
                self.ir.symbols[sym_idx_raw].versions.push(SymbolVersion {
                    def_node: node,
                    type_source: Some(sym_ref),
                    resolved_type: None,
                    type_args: Vec::new(),
                    created_in_scope: parent_scope,
                    creation_order: order,
                    original_type_source: None,
                });
            }
        }
    }

    /// Check if `candidate` is `root` or a descendant of `root`.
    /// (Static variant of `resolve.rs::is_scope_in_subtree` — needed here to
    /// avoid borrowing all of `self` during the loop-merge rewrite.)
    fn is_scope_in_subtree_static(scopes: &[Scope], candidate: ScopeIndex, root: ScopeIndex) -> bool {
        if candidate == root { return true; }
        let mut current = scopes.get(candidate.val()).and_then(|s| s.parent);
        while let Some(s) = current {
            if s == root { return true; }
            if s.val() >= scopes.len() { break; }
            current = scopes[s.val()].parent;
        }
        false
    }

    pub(super) fn insert_function_definition(&mut self, func: &FunctionDefinition<'_>, scope_idx: ScopeIndex, inject_self: bool) -> ScopeIndex {
        let node = DefNode::from_node(func.syntax());
        let params = func
            .params()
            .expect("FunctionDefinition should have params");
        let is_vararg = params.ellipsis();
        let new_scope_idx = self.ir.insert_scope(Some(scope_idx));
        self.function_starts.insert(new_scope_idx, node.start);
        let mut function = Function {
            def_node: node,
            scope: new_scope_idx,
            args: Vec::new(),
            rets: Vec::new(),
            return_annotations: Vec::new(),
            return_annotations_raw: Vec::new(),
            return_labels: Vec::new(),
            return_descriptions: Vec::new(),
            overloads: Vec::new(),
            doc: None,
            deprecated: false,
            deprecated_message: None,
            nodiscard: false,
            noreturn: false,
            generics: Vec::new(),
            generic_constraints_raw: Vec::new(),
            param_annotations: Vec::new(),
            param_descriptions: Vec::new(),
            defclass: None,
            defclass_parent: None,
            is_vararg,
            vararg_annotation: None,
            vararg_description: None,
            param_optional: Vec::new(),
            returns_self: false,
            explicit_void_return: false,
            implicit_nil_return: false,
            constructor: false,
            builds_field: None,
            built_name: None,
            built_extends: false,
            returns_built: false,
            returns_built_parent: None,
            type_narrows: None,
            type_narrows_class: None,
            returns_class_name: false,
            returns_enum: false,
            // A wrapper around a guard (`return issecretvalue(v)`) is one; an
            // `@secret-*` annotation replaces this below.
            secret: self.infer_secret_guard(func, inject_self, scope_idx)
                .map(|guard| Box::new(crate::secrets::SecretMeta { guard: Some(guard), ..Default::default() })),
            has_vararg_return: false,
            see: Vec::new(),
            flavors: 0,
            flavor_guard: 0,
            return_projections: crate::collections::HashMap::default(),
            vararg_projection: None,
            event_params: None,
            narrows_arg: None,
            stores_into: None,
            element_returns: Vec::new(),
            requires_constraints: Vec::new(),
            returns_self_type_args: None,
            inferred_guard: super::guard_functions::infer_guard(func, inject_self),
            filled_params: super::element_writes::infer_filled_params(func, inject_self),
        };
        if inject_self {
            function.args.push(self.ir.insert_symbol(SymbolIdentifier::Name("self".to_string()), new_scope_idx, node));
        }
        for token in params.parameter_tokens() {
            // Store args as Name so they're findable by normal scope lookup
            function.args.push(self.ir.insert_symbol(SymbolIdentifier::Name(token.text().to_string()), new_scope_idx, node));
            let ver = function.param_version(function.args.len() - 1);
            if ver > 0 {
                self.ir.repeated_param_versions.insert(u32::from(token.text_range().start()), ver);
            }
        }
        for &sym_idx in &function.args {
            self.ir.param_symbols.insert(sym_idx);
        }
        self.ir.functions.push(function);
        // Register parameter list range so scope_at_offset finds params
        let params_range = params.syntax().text_range();
        self.ir.block_scopes.push((u32::from(params_range.start()), u32::from(params_range.end()), new_scope_idx));
        new_scope_idx
    }

    pub(super) fn apply_annotations(&mut self, func_idx: FunctionIndex, _scope_idx: ScopeIndex, node: SyntaxNode<'_>) {
        self.apply_annotations_with_owner(func_idx, _scope_idx, node, None, None);
    }

    /// Give the function `func_idx` the annotations written on it. `method` is the
    /// one of a class it defines, whose parents' method it overrides
    /// (`inherit_param_annotations`).
    pub(super) fn apply_annotations_with_owner(&mut self, func_idx: FunctionIndex, _scope_idx: ScopeIndex, node: SyntaxNode<'_>, owner_class_name: Option<&str>, method: Option<MethodOf<'_>>) {
        if let Some(name) = owner_class_name {
            self.function_owner_class.insert(func_idx, name.to_string());
        }
        let mut annotations = extract_annotations(node);
        if let Some(method) = method {
            self.inherit_param_annotations(func_idx, method, &mut annotations);
        }
        let generics = &annotations.generics;

        // Inherit class-level type params for colon methods.
        let (class_type_params, class_type_param_constraints): (Vec<String>, Vec<Option<String>>) = owner_class_name.map(|name| {
            let table_idx = self.ir.classes.get(name)
                .or_else(|| self.ir.ext.classes.get(name))
                .copied();
            if let Some(ti) = table_idx {
                let t = self.table(ti);
                (t.class_type_params.clone(), t.class_type_param_constraints.clone())
            } else {
                (Vec::new(), Vec::new())
            }
        }).unwrap_or_default();

        // Warn about redundant @generic / @param self on methods of generic classes.
        // Build effective generics: method's own @generic + inherited class type params.
        let mut effective_generics: Vec<(String, Option<String>)> = generics.clone();
        for (i, tp) in class_type_params.iter().enumerate() {
            if !effective_generics.iter().any(|(n, _)| n == tp) {
                let constraint = class_type_param_constraints.get(i).cloned().flatten();
                effective_generics.push((tp.clone(), constraint));
            }
        }
        effective_generics.extend(crate::annotations::built_generic(&annotations.returns));
        // Shadow so all downstream code (resolve, validation) sees class type params.
        let generics = &effective_generics;

        // Store resolved generics on the function
        if !effective_generics.is_empty() {
            let resolved_generics: Vec<(String, Option<ValueType>)> = effective_generics.iter().map(|(name, constraint)| {
                let resolved_constraint = constraint.as_ref().and_then(|c| {
                    let parsed = crate::annotations::parse_type(c);
                    self.resolve_annotation_type(&parsed)
                });
                (name.clone(), resolved_constraint)
            }).collect();
            self.ir.functions[func_idx.val()].generics = resolved_generics;
            self.ir.functions[func_idx.val()].generic_constraints_raw = effective_generics.clone();
        }

        // Apply @param annotations to matching function arguments
        // Also store raw annotations on Function for generic inference from structured types
        let func_args = self.ir.functions[func_idx.val()].args.clone();
        let mut param_annotations = vec![AnnotationType::Simple(String::new()); func_args.len()];
        let mut param_descriptions: Vec<Option<String>> = vec![None; func_args.len()];
        let generic_names: Vec<String> = effective_generics.iter().map(|(n, _)| n.clone()).collect();
        for p in annotations.params.iter() {
            // Store vararg annotation separately (... doesn't create a symbol)
            if p.name == "..." {
                // Detect `params<F>` / `returns<F>` projection on the vararg slot.
                if let Some(proj) = crate::annotations::match_projection(&p.typ, &generic_names) {
                    self.ir.functions[func_idx.val()].vararg_projection = Some(proj);
                }
                self.ir.functions[func_idx.val()].vararg_annotation = Some(p.typ.clone());
                self.ir.functions[func_idx.val()].vararg_description = p.description.clone();
                if !self.ir.param_is_inherited(func_idx, func_args.len()) {
                    self.vararg_user_annotated_fns.insert(func_idx);
                }
                // `params<E>` is `any` here: what it gives depends on the event.
                let says_any = matches!(&p.typ, AnnotationType::Simple(name) if name == "any");
                if let Some(vt) = self.resolve_nested_annotation(&p.typ, generics)
                    && (says_any || !matches!(vt, ValueType::Any))
                {
                    let vt = if p.optional { ValueType::union(vt, ValueType::Nil) } else { vt };
                    self.vararg_types.insert(self.ir.functions[func_idx.val()].scope, vt);
                }
                continue;
            }
            // Positional `@param x params<F>` is rejected — `params<F>` only
            // fits in the vararg slot. `returns<F>` in positional is allowed.
            let resolved_vt = self.resolve_declared_annotation_gen(&p.typ, generics);
            // Always record the raw annotation type (even for `any` which resolves to None).
            // A repeated name (`function(_, _)`) annotates its first occurrence.
            for (i, &arg_sym_idx) in func_args.iter().enumerate() {
                if self.ir.symbols[arg_sym_idx.val()].id == SymbolIdentifier::Name(p.name.clone()) {
                    if let Some(vt) = resolved_vt.clone() {
                        let vt = if p.optional {
                            ValueType::union(vt, ValueType::Nil)
                        } else {
                            vt
                        };
                        let expr_id = self.ir.push_expr(Expr::Literal(vt));
                        self.ir.set_param_type_source(func_idx, i, expr_id);
                        // Store resolved type args for parameterized param annotations
                        if let Some(type_arg_annotations) = self.ir.class_type_arg_anns(&p.typ, self.annotation_names_ext_first) {
                            let type_args: Vec<ValueType> = type_arg_annotations.iter()
                                .filter_map(|ta| self.resolve_nested_annotation(ta, generics))
                                .collect();
                            if !type_args.is_empty()
                                && let Some(ver) = self.ir.param_decl_version_mut(func_idx, i) {
                                    ver.type_args = type_args;
                                }
                        }
                    }
                    param_annotations[i] = p.typ.clone();
                    param_descriptions[i] = p.description.clone();
                    break;
                }
            }
        }
        // `params<EventType>`, or `params<T>` with `@generic T: EventType`, on the vararg.
        // Read once every argument has its annotation, whatever order they're written in.
        let function = &self.ir.functions[func_idx.val()];
        let event_params = match (&function.vararg_projection, &function.vararg_annotation) {
            (Some(proj), _) => crate::annotations::detect_event_params_from_generic(proj, generics, &param_annotations, &self.ir.ext.event_types),
            (None, Some(typ)) => crate::annotations::detect_event_params(typ, &param_annotations, &generic_names),
            (None, None) => None,
        };
        if event_params.is_some() {
            self.ir.functions[func_idx.val()].event_params = event_params;
        }
        // Synthesize `@param self Class<T, ...>` for colon methods on generic classes
        // when no explicit @param self was written. This lets the receiver-binding
        // block in resolve_function_call bind class type params automatically.
        if !class_type_params.is_empty() && let Some(class_name) = owner_class_name {
            let is_self_default = matches!(&param_annotations[0], AnnotationType::Simple(s) if s.is_empty());
            if is_self_default {
                param_annotations[0] = AnnotationType::Parameterized(
                    class_name.to_string(),
                    class_type_params.iter().map(|p| AnnotationType::Simple(p.clone())).collect(),
                );
            }
        }
        self.ir.functions[func_idx.val()].param_annotations = param_annotations;
        self.ir.functions[func_idx.val()].param_descriptions = param_descriptions;

        // Build param_optional from annotation optional markers
        // Match optional annotations to function args by name
        let mut param_optional = vec![false; func_args.len()];
        for p in annotations.params.iter() {
            if p.optional {
                for (i, &arg_sym_idx) in func_args.iter().enumerate() {
                    if self.ir.symbols[arg_sym_idx.val()].id == SymbolIdentifier::Name(p.name.clone()) {
                        param_optional[i] = true;
                        break;
                    }
                }
            }
        }
        self.ir.functions[func_idx.val()].param_optional = param_optional;

        // Also propagate is_vararg from overloads if any overload has varargs
        if annotations.overloads.iter().any(|s| {
            crate::annotations::parse_overload(s).is_some_and(|sig| sig.is_vararg)
        }) {
            self.ir.functions[func_idx.val()].is_vararg = true;
        }

        // Apply @return annotations
        if !annotations.returns.is_empty() {
            let node_ptr = DefNode::from_node(node);
            let func_scope = self.ir.functions[func_idx.val()].scope;

            // Expand any `@return TupleAlias` into the tuple-form alias body so the
            // tuple-form detection below sees the concrete Tuple/Union shape.
            let expanded_returns: Vec<crate::annotations::AnnotationType> = annotations.returns.iter()
                .map(|r| {
                    let ext_tuple = &self.ir.ext.tuple_form_aliases;
                    let expanded = crate::annotations::expand_tuple_form_alias(r, &self.ir.tuple_form_aliases);
                    if matches!(&expanded, crate::annotations::AnnotationType::Simple(_)) {
                        crate::annotations::expand_tuple_form_alias(&expanded, ext_tuple)
                    } else { expanded }
                })
                .collect();
            let returns_src: &[crate::annotations::AnnotationType] = &expanded_returns;

            // Detect new-style tuple-form vs legacy: any Tuple or Union-of-Tuples entry
            // is new-style. Mixing with legacy entries is an error.
            let tuple_form_flags: Vec<bool> = returns_src.iter()
                .map(crate::annotations::annotation_is_tuple_form).collect();
            let any_tuple = tuple_form_flags.iter().any(|&b| b);
            let all_tuple = tuple_form_flags.iter().all(|&b| b);
            let is_tuple_form = any_tuple && all_tuple && returns_src.len() == 1;

            if is_tuple_form {
                let cases = crate::annotations::tuple_form_cases(&returns_src[0]);
                if !cases.is_empty() {
                    // Any case whose last position is `...T` → vararg return.
                    // Mirrors the legacy-path detection so callers writing
                    // `local a, b, c, d = f()` get the vararg type at positions
                    // past the primary arity.
                    let any_vararg_tail = cases.iter().any(|(p, _)| {
                        matches!(p.last().map(|tp| &tp.typ), Some(crate::annotations::AnnotationType::VarArgs(_)))
                    });
                    if any_vararg_tail {
                        self.ir.functions[func_idx.val()].has_vararg_return = true;
                    }
                    let (return_vts, return_raws, labels, synthesized) =
                        crate::annotations::lower_tuple_form_cases(&cases, |at| {
                            self.resolve_declared_annotation_gen(at, generics)
                        });
                    // Create FunctionRet symbols per column; set_type_source needs
                    // an expr node, so push the literal for each column's vt.
                    for (col, vt) in return_vts.iter().enumerate() {
                        let ret_expr = self.ir.push_expr(Expr::Literal(vt.clone()));
                        let ret_sym_idx = self.ir.insert_symbol(
                            SymbolIdentifier::FunctionRet(func_idx, col),
                            func_scope,
                            node_ptr,
                        );
                        self.ir.set_type_source(ret_sym_idx, ret_expr);
                        self.ir.functions[func_idx.val()].rets.push(ret_sym_idx);
                    }
                    self.ir.functions[func_idx.val()].return_annotations = return_vts;
                    self.ir.functions[func_idx.val()].return_annotations_raw = return_raws.clone();
                    self.ir.functions[func_idx.val()].return_labels = labels;
                    self.ir.functions[func_idx.val()].overloads.extend(synthesized);
                    // Detect returns<F> projections in tuple-form per-column raws.
                    for (col, raw) in return_raws.iter().enumerate() {
                        if let Some(proj @ crate::types::ProjectionKind::Return(..)) =
                            crate::annotations::match_projection(raw, &generic_names)
                        {
                            self.ir.functions[func_idx.val()].return_projections.insert(col, proj);
                        }
                    }
                }
            } else {
                // Legacy multi-line @return: one entry = one return position
                let mut return_vts = Vec::new();
                let mut return_raws = Vec::new();
                let mut return_labels = Vec::new();
                let mut return_descs = Vec::new();
                let last_idx = returns_src.len() - 1;
                // Count non-self/non-built returns to decide whether @return self
                // should set the returns_self flag (sole return) or resolve as the
                // class type (multi-return).
                let has_non_self_returns = returns_src.iter().any(|rt| {
                    !matches!(rt, crate::annotations::AnnotationType::Simple(s) if s == "self" || s == "built" || s.starts_with("built:"))
                    && !matches!(rt, crate::annotations::AnnotationType::Parameterized(name, _) if name == "self")
                });
                for (i, ret_annotation) in returns_src.iter().enumerate() {
                    // @return self — when it's the sole return, mark as returning self;
                    // when mixed with other returns, resolve as the owner class type.
                    if matches!(ret_annotation, crate::annotations::AnnotationType::Simple(s) if s == "self") {
                        if !has_non_self_returns {
                            self.ir.functions[func_idx.val()].returns_self = true;
                            continue;
                        }
                        // Multi-return: resolve `self` as the class type and fall through
                        // to the normal return-annotation path.
                        if let Some(class_name) = owner_class_name {
                            let class_type = crate::annotations::AnnotationType::Simple(class_name.to_string());
                            if let Some(vt) = self.resolve_annotation_type_mut_gen(&class_type, generics) {
                                let ret_expr = self.ir.push_expr(Expr::Literal(vt.clone()));
                                let ret_sym_idx = self.ir.insert_symbol(
                                    SymbolIdentifier::FunctionRet(func_idx, i),
                                    func_scope,
                                    node_ptr,
                                );
                                self.ir.set_type_source(ret_sym_idx, ret_expr);
                                self.ir.functions[func_idx.val()].rets.push(ret_sym_idx);
                                return_vts.push(vt);
                                return_raws.push(ret_annotation.clone());
                                return_labels.push(annotations.return_names.get(i).cloned().flatten());
                                return_descs.push(annotations.return_descriptions.get(i).cloned().flatten());
                            }
                        } else {
                            log::warn!("@return self in multi-return but no owner class available");
                        }
                        continue;
                    }
                    // @return self<X> — when it's the sole return, mark as returning self
                    // with re-parameterization; when mixed with other returns, resolve as
                    // the owner class type and add to return annotations.
                    if let crate::annotations::AnnotationType::Parameterized(name, type_args) = ret_annotation
                        && name == "self"
                    {
                        if !has_non_self_returns {
                            self.ir.functions[func_idx.val()].returns_self = true;
                            self.ir.functions[func_idx.val()].returns_self_type_args = Some(type_args.clone());
                            continue;
                        }
                        if let Some(class_name) = owner_class_name {
                            let class_type = crate::annotations::AnnotationType::Simple(class_name.to_string());
                            if let Some(vt) = self.resolve_annotation_type_mut_gen(&class_type, generics) {
                                let ret_expr = self.ir.push_expr(Expr::Literal(vt.clone()));
                                let ret_sym_idx = self.ir.insert_symbol(
                                    SymbolIdentifier::FunctionRet(func_idx, i),
                                    func_scope,
                                    node_ptr,
                                );
                                self.ir.set_type_source(ret_sym_idx, ret_expr);
                                self.ir.functions[func_idx.val()].rets.push(ret_sym_idx);
                                return_vts.push(vt);
                                return_raws.push(ret_annotation.clone());
                                return_labels.push(annotations.return_names.get(i).cloned().flatten());
                                return_descs.push(annotations.return_descriptions.get(i).cloned().flatten());
                            }
                        } else {
                            log::warn!("@return self<X> in multi-return but no owner class available");
                        }
                        continue;
                    }
                    // @return built [: Parent] — mark the function as returning the built type
                    if let crate::annotations::AnnotationType::Simple(s) = ret_annotation {
                        if s == "built" {
                            self.ir.functions[func_idx.val()].returns_built = true;
                            continue;
                        }
                        if let Some(parent) = s.strip_prefix("built:") {
                            self.ir.functions[func_idx.val()].returns_built = true;
                            self.ir.functions[func_idx.val()].returns_built_parent = Some(parent.to_string());
                            continue;
                        }
                    }
                    // @return ...T — mark the last return as varargs
                    if i == last_idx
                        && let crate::annotations::AnnotationType::VarArgs(_) = ret_annotation {
                            self.ir.functions[func_idx.val()].has_vararg_return = true;
                        }
                    // Detect `params<F>` / `returns<F>` projections in @return.
                    // `params<F>` projects multiple positions → can't fit one
                    // return slot → malformed-annotation. `returns<F>` is the
                    // expected shape and gets stored on return_projections.
                    let projection = crate::annotations::match_projection(ret_annotation, &generic_names);
                    let is_projection = projection.is_some();
                    match projection {
                        Some(crate::types::ProjectionKind::Params(_)) => {}
                        Some(proj @ crate::types::ProjectionKind::Return(..)) => {
                            self.ir.functions[func_idx.val()].return_projections.insert(i, proj);
                        }
                        None => {}
                    }
                    // Resolve the return type, materializing a `fun(...)` alias so a
                    // caller's `local cb = GetCallback()` sees the signature. On an unknown
                    // class/alias name, fall back to `any` rather than dropping the slot —
                    // a dropped slot undercounts the return arity (false-positiving
                    // `unbalanced-assignments`) and drops the receiving variable's type.
                    // Excluded from the placeholder: projection slots (already resolve to
                    // `any` or expand at call sites via `return_projections`) and a stray
                    // tuple-form entry (mixed tuple/legacy `@return`, already flagged
                    // `malformed-annotation`) — neither is a real return slot to count.
                    let resolved_vt = self.resolve_declared_annotation_gen(ret_annotation, generics);
                    let allow_placeholder = !is_projection && !tuple_form_flags[i];
                    if let Some(vt) = resolved_vt.or_else(|| allow_placeholder.then_some(ValueType::Any)) {
                        let ret_expr = self.ir.push_expr(Expr::Literal(vt.clone()));
                        let ret_sym_idx = self.ir.insert_symbol(
                            SymbolIdentifier::FunctionRet(func_idx, i),
                            func_scope,
                            node_ptr,
                        );
                        self.ir.set_type_source(ret_sym_idx, ret_expr);
                        self.ir.functions[func_idx.val()].rets.push(ret_sym_idx);
                        return_vts.push(vt);
                        return_raws.push(ret_annotation.clone());
                        return_labels.push(annotations.return_names.get(i).cloned().flatten());
                        return_descs.push(annotations.return_descriptions.get(i).cloned().flatten());
                    }
                }
                self.ir.functions[func_idx.val()].return_annotations = return_vts;
                self.ir.functions[func_idx.val()].return_annotations_raw = return_raws;
                self.ir.functions[func_idx.val()].return_labels = return_labels;
                self.ir.functions[func_idx.val()].return_descriptions = return_descs;
            }
        }

        // Apply @builds-field annotation
        if let Some((param_idx, ref field_ann)) = annotations.builds_field {
            let is_lateinit = matches!(field_ann, crate::annotations::AnnotationType::NonNil(_));
            if let Some(vt) = self.resolve_annotation_type_mut_gen(field_ann, generics) {
                self.ir.functions[func_idx.val()].builds_field = Some((param_idx, vt, is_lateinit));
            }
        }

        // Apply @built-name annotation
        if let Some(param_idx) = annotations.built_name {
            self.ir.functions[func_idx.val()].built_name = Some(param_idx);
        }

        // Apply @built-extends annotation
        if annotations.built_extends {
            self.ir.functions[func_idx.val()].built_extends = true;
        }

        // Apply @type-narrows annotation
        if let Some((target, classname)) = annotations.type_narrows {
            self.ir.functions[func_idx.val()].type_narrows = Some((target, classname));
        }
        if let Some(ref class_name) = annotations.type_narrows_class {
            self.ir.functions[func_idx.val()].type_narrows_class = Some(class_name.clone());
        }

        // Apply @returns-class-name annotation (return value names receiver's class).
        if annotations.returns_class_name {
            self.ir.functions[func_idx.val()].returns_class_name = true;
        }
        if annotations.returns_enum {
            self.ir.functions[func_idx.val()].returns_enum = true;
        }

        // Apply @secret-* annotations (retail secret values).
        if let Some(mut meta) = annotations.secret_meta() {
            // Annotations that don't name a guard keep the one the body is.
            let secret = &mut self.ir.functions[func_idx.val()].secret;
            if meta.guard.is_none() {
                meta.guard = secret.take().and_then(|inferred| inferred.guard);
            }
            *secret = Some(meta);
        }

        // Apply @narrows-arg annotation
        if let Some(idx) = annotations.narrows_arg {
            self.ir.functions[func_idx.val()].narrows_arg = Some(idx);
        }

        // Apply @stores-into annotation
        if let Some(idx) = annotations.stores_into {
            self.ir.functions[func_idx.val()].stores_into = Some(idx);
        }

        // Apply @requires receiver type-param constraints
        if !annotations.requires.is_empty() {
            self.ir.functions[func_idx.val()].requires_constraints = annotations.requires.clone();
        }

        // return_self_class_name is checked post-resolution in check_annotation_metadata_diagnostics

        // Apply @overload annotations
        if !annotations.overloads.is_empty() {
            let overloads: Vec<ResolvedOverload> = annotations.overloads.iter()
                .filter_map(|s| crate::annotations::parse_overload(s))
                .map(|sig| {
                    let params = sig.params.iter().map(|p| {
                        crate::types::ResolvedOverloadParam {
                            name: p.name.clone(),
                            typ: self.resolve_declared_annotation_gen(&p.typ, generics),
                            optional: p.optional,
                        }
                    }).collect();
                    let (non_self_returns, returns_self_type_args) =
                        crate::annotations::extract_overload_self_return(&sig.returns);
                    // Build `returns` and `returns_raw` under ONE filter so they stay
                    // index-aligned (the consumer reads both by the same ret_index).
                    // A `map`-only returns_raw would keep entries that `returns`
                    // dropped when resolution returned None, desyncing the vectors.
                    let (returns, returns_raw): (Vec<ValueType>, Vec<crate::annotations::AnnotationType>) =
                        non_self_returns.iter()
                            .filter_map(|at| self.resolve_declared_annotation_gen(at, generics)
                                .map(|vt| (vt, (*at).clone())))
                            .unzip();
                    let has_vararg_tail = matches!(
                        sig.returns.last(), Some(crate::annotations::AnnotationType::VarArgs(_))
                    );
                    ResolvedOverload { params, returns, returns_raw, is_return_only: sig.is_return_only, description: None, has_vararg_tail, is_vararg: sig.is_vararg, returns_self_type_args }
                })
                .collect();
            self.ir.functions[func_idx.val()].overloads = overloads;
        }



        if annotations.doc.is_some() {
            self.ir.functions[func_idx.val()].doc = annotations.doc;
        }
        if !annotations.see.is_empty() {
            self.ir.functions[func_idx.val()].see = annotations.see.clone();
        }
        if annotations.deprecated {
            self.ir.functions[func_idx.val()].deprecated = true;
            self.ir.functions[func_idx.val()].deprecated_message = annotations.deprecated_message;
        }
        if annotations.nodiscard {
            self.ir.functions[func_idx.val()].nodiscard = true;
        }
        if annotations.noreturn {
            self.ir.functions[func_idx.val()].noreturn = true;
        }
        if annotations.flavor_guard != 0 {
            self.ir.functions[func_idx.val()].flavor_guard |= annotations.flavor_guard;
        }
        if annotations.constructor {
            self.ir.functions[func_idx.val()].constructor = true;
        }
        if annotations.defclass.is_some() {
            self.ir.functions[func_idx.val()].defclass = annotations.defclass;
            self.ir.functions[func_idx.val()].defclass_parent = annotations.defclass_parent;
        }
    }

    /// Collect the text and byte ranges of annotation comment tokens preceding a node.
    /// Returns vec of (comment_text, start, end) in source order.
    pub fn collect_preceding_annotation_ranges(node: SyntaxNode<'_>) -> Vec<(String, usize, usize)> {
        let Some(first_token) = node.first_token() else { return Vec::new(); };
        let mut results = Vec::new();
        let mut tok = first_token.prev_token();
        while let Some(token) = tok {
            let kind = token.kind();
            if kind == SyntaxKind::Whitespace || kind == SyntaxKind::Newline {
                tok = token.prev_token();
                continue;
            }
            if kind == SyntaxKind::Comment {
                let text = token.text().to_string();
                if text.starts_with("---@") || text.starts_with("--- @") || crate::annotations::is_union_continuation(&text) {
                    let r = token.text_range();
                    results.push((text, u32::from(r.start()) as usize, u32::from(r.end()) as usize));
                    tok = token.prev_token();
                    continue;
                } else if text.starts_with("---") {
                    tok = token.prev_token();
                    continue;
                }
            }
            break;
        }
        results.reverse();
        results
    }

    /// Scan preceding comments for `---@cast` directives and apply type changes.
    /// Walks backward from a statement's first token to the code before it. A
    /// cast applies where it's written, so unlike an annotation block
    /// (extract_annotations) a blank line doesn't end the scan.
    fn scan_cast_annotations(&mut self, node: SyntaxNode<'_>, scope_idx: ScopeIndex) {
        let Some(first_token) = node.first_token() else { return };
        let mut cast_lines = Vec::new();
        let mut tok = first_token.prev_token();
        while let Some(token) = tok {
            let kind = token.kind();
            if kind == SyntaxKind::Whitespace || kind == SyntaxKind::Newline {
                tok = token.prev_token();
                continue;
            }
            if kind == SyntaxKind::Comment {
                // Skip inline trailing comments (on same line as previous code)
                {
                    let mut prev = token.prev_token();
                    let mut is_inline = false;
                    while let Some(ref p) = prev {
                        if p.kind() == SyntaxKind::Whitespace {
                            prev = p.prev_token();
                            continue;
                        }
                        if p.kind() != SyntaxKind::Newline {
                            is_inline = true;
                        }
                        break;
                    }
                    if is_inline { break; }
                }
                let text = token.text();
                if crate::annotations::is_cast_comment(text) {
                    cast_lines.push((text.to_string(), u32::from(token.text_range().start())));
                }
                tok = token.prev_token();
                continue;
            }
            break;
        }
        cast_lines.reverse();
        self.apply_cast_lines(&cast_lines, scope_idx);
    }

    /// Scan for `---@cast` annotations in comments immediately *following* a
    /// statement (before any blank line or code).  This handles the common
    /// pattern of casting a variable right after the assignment that defines it:
    ///
    /// ```lua
    /// local a, b, c, d = getValues()
    /// ---@cast d number?
    /// ```
    ///
    /// The next statement's backward scan reaches these too (`apply_cast_lines`
    /// applies each once), but no statement follows a block's last one.
    fn scan_trailing_cast_annotations(&mut self, node: SyntaxNode<'_>, scope_idx: ScopeIndex) {
        let Some(last_token) = node.last_token() else { return };
        let mut newlines_at_end = 0u32;
        let mut tok = Some(last_token);
        while let Some(ref token) = tok {
            match token.kind() {
                SyntaxKind::Newline => {
                    newlines_at_end += 1;
                    tok = token.prev_token();
                }
                SyntaxKind::Whitespace => {
                    tok = token.prev_token();
                }
                _ => break,
            }
        }
        if newlines_at_end < 2 { return; }
        let mut cast_lines = Vec::new();
        let mut newlines_since_cast = 0u32;
        while let Some(token) = tok {
            let kind = token.kind();
            if kind == SyntaxKind::Whitespace {
                tok = token.prev_token();
                continue;
            }
            if kind == SyntaxKind::Newline {
                newlines_since_cast += 1;
                if newlines_since_cast >= 2 { break; }
                tok = token.prev_token();
                continue;
            }
            // Unlike the backward scan (which skips non-@cast comments and
            // continues), we break on any non-@cast comment. The backward
            // scan walks through leading trivia where plain `---` doc
            // comments are expected; trailing trivia after a statement
            // rarely contains interleaved plain comments with @cast lines.
            if kind == SyntaxKind::Comment {
                let text = token.text();
                if crate::annotations::is_cast_comment(text) {
                    cast_lines.push((text.to_string(), u32::from(token.text_range().start())));
                    newlines_since_cast = 0;
                    tok = token.prev_token();
                    continue;
                }
            }
            break;
        }
        cast_lines.reverse();
        self.apply_cast_lines(&cast_lines, scope_idx);
    }

    /// Lower the root name of a dangling expression as an ordinary read, so it
    /// counts as a use and hover and completion on it see the casts and
    /// narrowing in effect there. Only the root: the field still being typed
    /// isn't looked up.
    fn lower_dangling_root(&mut self, expr: &Expression<'a>, scope_idx: ScopeIndex) {
        let Some(root) = expr.syntax().descendants()
            .find(|n| n.kind() == SyntaxKind::NameRef)
            .and_then(Expression::cast) else { return };
        self.lower_expression(&root, scope_idx);
    }

    /// Apply `@cast` comments, each given as its text and start offset.
    fn apply_cast_lines(&mut self, cast_lines: &[(String, u32)], scope_idx: ScopeIndex) {
        for (line, line_start) in cast_lines {
            if !self.applied_casts.insert(*line_start) { continue; }
            // Parse ---@cast, --- @cast (spaced), and --[[@cast forms.
            let Some((var_name, mode, type_str)) = crate::annotations::parse_cast_comment(line) else { continue };
            let Some(sym_idx) = self.get_symbol(&SymbolIdentifier::Name(var_name.to_string()), scope_idx) else {
                // A field path is `malformed-annotation`, not an unknown variable.
                if !crate::annotations::cast_target_is_field_path(var_name) {
                    // `var_name` is a slice of `line`, so its offset in the comment is the pointer difference.
                    let start = line_start + (var_name.as_ptr() as usize - line.as_ptr() as usize) as u32;
                    self.ir.unknown_cast_vars.push((var_name.to_string(), start, start + var_name.len() as u32, scope_idx));
                }
                continue;
            };
            if sym_idx.is_external() { continue; }
            let ann_type = crate::annotations::parse_type(type_str);
            let Some(cast_vt) = self.with_declared_shapes(true, |a| a.resolve_nested_annotation(&ann_type, &[])) else { continue };
            let (cast_vt, type_args) = self.ir.split_instance(cast_vt);
            match mode {
                CastMode::Replace => {
                    self.push_type_narrowed_version(sym_idx, cast_vt, scope_idx);
                    if let Some(version) = self.ir.symbols[sym_idx.val()].versions.last_mut() {
                        version.type_args = type_args;
                    }
                }
                CastMode::Add => {
                    let prev_ver = self.ir.version_for_scope(sym_idx, scope_idx);
                    let prev_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, prev_ver));
                    let cast_expr = self.ir.push_expr(Expr::CastAdd(prev_ref, cast_vt));
                    let node = self.ir.symbols[sym_idx.val()].versions[prev_ver].def_node;
                    let order = self.ir.next_order();
                    self.ir.symbols[sym_idx.val()].versions.push(SymbolVersion {
                        def_node: node,
                        type_source: Some(cast_expr),
                        resolved_type: None,
                        type_args: Vec::new(),
                        created_in_scope: scope_idx,
                        creation_order: order,
                        original_type_source: None,
                    });
                }
                CastMode::Remove => {
                    let prev_ver = self.ir.version_for_scope(sym_idx, scope_idx);
                    let prev_ref = self.ir.push_expr(Expr::SymbolRef(sym_idx, prev_ver));
                    let cast_expr = self.ir.push_expr(Expr::CastRemove(prev_ref, cast_vt));
                    let node = self.ir.symbols[sym_idx.val()].versions[prev_ver].def_node;
                    let order = self.ir.next_order();
                    self.ir.symbols[sym_idx.val()].versions.push(SymbolVersion {
                        def_node: node,
                        type_source: Some(cast_expr),
                        resolved_type: None,
                        type_args: Vec::new(),
                        created_in_scope: scope_idx,
                        creation_order: order,
                        original_type_source: None,
                    });
                }
            }
        }
    }

    /// Scan for `---@correlated var1, var2` annotations preceding a statement and
    /// register the named locals as a correlated group so that narrowing one
    /// automatically narrows the others.
    fn scan_correlated_annotations(&mut self, node: SyntaxNode<'_>, scope_idx: ScopeIndex) {
        let Some(first_token) = node.first_token() else { return };
        let mut tok = first_token.prev_token();
        while let Some(token) = tok {
            let kind = token.kind();
            if kind == SyntaxKind::Whitespace || kind == SyntaxKind::Newline {
                tok = token.prev_token();
                continue;
            }
            if kind == SyntaxKind::Comment {
                // Skip inline trailing comments (on same line as previous code)
                {
                    let mut prev = token.prev_token();
                    let mut is_inline = false;
                    while let Some(ref p) = prev {
                        if p.kind() == SyntaxKind::Whitespace {
                            prev = p.prev_token();
                            continue;
                        }
                        if p.kind() != SyntaxKind::Newline {
                            is_inline = true;
                        }
                        break;
                    }
                    if is_inline { break; }
                }
                let text = token.text();
                if let Some(rest) = crate::annotations::strip_line_annotation_prefix(text)
                    .and_then(|b| b.strip_prefix("correlated"))
                    .filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)) {
                    // `a, b`, then the line's description (as on a class).
                    let names: Vec<&str> = crate::annotations::name_type_list(rest).into_iter()
                        .map(|(name, _)| name)
                        .collect();
                    if names.len() >= 2 {
                        let group: Vec<SymbolIndex> = names.iter()
                            .filter_map(|name| {
                                self.get_symbol(&SymbolIdentifier::Name(name.to_string()), scope_idx)
                            })
                            .filter(|idx| !idx.is_external())
                            .collect();
                        if group.len() >= 2 {
                            self.correlated_locals.push(group);
                        }
                    }
                    tok = token.prev_token();
                    continue;
                } else if text.starts_with("---@") || text.starts_with("--- @") || text.starts_with("---") || text.starts_with("---|") {
                    tok = token.prev_token();
                    continue;
                }
            }
            break;
        }
    }

    /// The argument (1-based, not counting a method call's receiver) that a
    /// statement call's `@narrows-arg` callee narrows. A single name is read here
    /// when it holds such a function (an external global, a local function
    /// definition); any other callee — a method of an expression receiver
    /// (`LibStub("AceTimer-3.0"):Embed(t)`), a local alias (`local Mixin = Mixin`),
    /// a namespace field — only resolution can tell, so a call to a name that the
    /// `@narrows-arg` functions of the workspace and stubs, and the file's own
    /// classes, all narrow the same argument with is a candidate, which
    /// resolution keeps only where it reaches one (`narrowing_call_applies`).
    /// Returns the argument and whether the build read the callee itself.
    fn narrows_arg_candidate(&self, call: &crate::ast::FunctionCall<'_>, scope_idx: ScopeIndex) -> Option<(usize, bool)> {
        let ident = call.identifier()?;
        let names = ident.names();
        let name = names.last()?;
        if let Some(arg) = self.named_callee(call, scope_idx).and_then(|f| self.ir.func(f).narrows_arg) {
            return Some((arg, true));
        }
        let mut found = match self.ir.ext.narrows_arg_by_name(name) {
            Some(None) => return None,
            found => found.flatten(),
        };
        for &table_idx in self.ir.classes.local_values() {
            let Some(fi) = self.ir.table(table_idx).fields.get(name.as_str()) else { continue };
            let (Expr::FunctionDef(func) | Expr::Literal(ValueType::Function(Some(func)))) = self.ir.expr(fi.expr) else { continue };
            if let Some(arg) = self.ir.func(*func).narrows_arg {
                if found.is_some_and(|other| other != arg) {
                    return None;
                }
                found = Some(arg);
            }
        }
        found.map(|arg| (arg, false))
    }

    /// The function a call's callee holds where the call is built: a name or a
    /// dotted path (`Lib.Copy`) whose root is an external global or a local, and
    /// the fields its tables hold. `None` for a method call, a local bound to
    /// another value (`local Copy = CreateFromMixins`), or a callee only
    /// resolution tells.
    fn named_callee(&self, call: &crate::ast::FunctionCall<'_>, scope_idx: ScopeIndex) -> Option<FunctionIndex> {
        let ident = call.identifier()?;
        if ident.is_call_to_self() {
            return None;
        }
        let names = ident.names();
        let (root, fields) = names.split_first()?;
        let sym_idx = self.get_symbol(&SymbolIdentifier::Name(root.clone()), scope_idx)?;
        let mut value = if sym_idx.is_external() {
            self.ir.sym(sym_idx).versions.last()?.resolved_type.clone()?
        } else {
            let ver = self.ir.version_for_scope(sym_idx, scope_idx);
            self.built_value(self.ir.sym(sym_idx).versions[ver].type_source?)?
        };
        for field in fields {
            let ValueType::Table(Some(table)) = value else { return None };
            let fi = self.ir.get_field(table, field)?;
            value = match &fi.annotation {
                Some(annotation) => annotation.clone(),
                None => self.built_value(fi.expr)?,
            };
        }
        match value {
            ValueType::Function(Some(idx)) => Some(idx),
            _ => None,
        }
    }

    /// The function or table `expr` holds where it is built
    /// ([`Self::named_callee`]).
    fn built_value(&self, expr: ExprId) -> Option<ValueType> {
        match self.ir.expr(expr) {
            Expr::FunctionDef(idx) => Some(ValueType::Function(Some(*idx))),
            Expr::TableConstructor(idx) => Some(ValueType::Table(Some(*idx))),
            Expr::Literal(vt @ (ValueType::Function(Some(_)) | ValueType::Table(Some(_)))) => Some(vt.clone()),
            _ => None,
        }
    }

    /// Narrow the argument a statement call's `@narrows-arg` callee names
    /// ([`Self::narrows_arg_candidate`]): a local gets a new symbol version whose
    /// `type_source` is the call, which resolves to the callee's return type (with
    /// generics substituted, `Mixin(f, M)`'s `T & M`); a field gets a
    /// `DeferredFieldMixin`. The call is recorded in `Ir::narrowing_calls`, so a
    /// candidate callee that turns out not to narrow leaves the argument as it was.
    fn try_narrows_arg(&mut self, call: &crate::ast::FunctionCall<'_>, call_expr_id: ExprId, scope_idx: ScopeIndex) {
        let Some((narrows_param, read_callee)) = self.narrows_arg_candidate(call, scope_idx) else { return };
        if !read_callee {
            self.ir.narrowing_candidates.insert(call_expr_id);
        }
        // Get the argument AST expression at the narrows_arg index (1-based)
        let Some(ast_args) = call.arguments() else { return };
        let arg_exprs = ast_args.expressions();
        let Some(arg_expr) = arg_exprs.get(narrows_param - 1) else { return };
        let crate::ast::Expression::Identifier(arg_ident) = arg_expr else { return };
        // An element (`Mixin(list[1], M)`) has no version or field of its own to narrow:
        // `undefined-field` reads the call for what the list's elements have.
        if arg_ident.has_non_string_bracket_in_chain() {
            self.ir.narrowing_calls.insert(call_expr_id, narrows_param - 1);
            return;
        }
        let arg_names = arg_ident.names();
        if arg_names.len() == 1 {
            // Plain-local target (`Mixin(f, M)`): push a new symbol version whose
            // type resolves to the call's return type (`f` becomes `T & M`).
            let Some(arg_sym_idx) = self.get_symbol(&SymbolIdentifier::Name(arg_names[0].to_string()), scope_idx) else { return };
            if arg_sym_idx.is_external() { return; }
            let prev_ver = self.ir.version_for_scope(arg_sym_idx, scope_idx);
            let prev = &self.ir.symbols[arg_sym_idx.val()].versions[prev_ver];
            let (node, prev_source) = (prev.def_node, prev.type_source);
            let order = self.ir.next_order();
            self.ir.symbols[arg_sym_idx.val()].versions.push(SymbolVersion {
                def_node: node,
                type_source: Some(call_expr_id),
                resolved_type: None,
                type_args: Vec::new(),
                created_in_scope: scope_idx,
                creation_order: order,
                original_type_source: None,
            });
            if let Some(origin) = prev_source.and_then(|src| self.ir.narrowed_call_origin(src)) {
                self.ir.narrowed_calls.insert(origin, call_expr_id);
            }
            self.ir.narrowing_calls.insert(call_expr_id, narrows_param - 1);
        } else if arg_names.len() == 2 {
            if let Some(origin) = field_call_before(call.syntax(), &arg_names) {
                self.ir.narrowed_calls.insert(origin, call_expr_id);
            }
            // Field target (`Mixin(self.Child, M)`): a field has no symbol versions,
            // so record a deferred mixin to augment the field's type after the
            // Phase 2 fixpoint (its base type intersected with each mixin). The
            // mixin arguments are every lowered call argument except the narrowed
            // field target at `narrows_param`; with none (`Lib:Embed(self.x)`), the
            // call's return names them.
            let mixin_exprs: Vec<ExprId> = match self.ir.expr(call_expr_id) {
                Expr::FunctionCall { args, .. } => args.iter().enumerate()
                    .filter(|(i, _)| *i != narrows_param - 1)
                    .map(|(_, &e)| e)
                    .collect(),
                _ => return,
            };
            self.ir.narrowing_calls.insert(call_expr_id, narrows_param - 1);
            self.deferred_field_mixins.push(crate::types::DeferredFieldMixin {
                root_name: arg_names[0].to_string(),
                field_name: arg_names[1].to_string(),
                scope_idx,
                mixin_exprs,
                call: call_expr_id,
            });
        }
    }

    /// Extract an inline `--[[@as Type]]` annotation from tokens following an expression node.
    /// Delegates to the shared implementation in `annotation_scanning`.
    pub(super) fn extract_inline_as(expr_node: SyntaxNode<'_>) -> Option<AnnotationType> {
        crate::annotations::annotation_scanning::extract_inline_as(expr_node)
    }

    /// Return the source range of the inline `@type` comment
    /// [`Self::extract_inline_type`] reads for a node, for positioning
    /// `undefined-doc-name` on it.
    pub fn inline_type_comment_range(field_node: SyntaxNode<'_>) -> Option<(usize, usize)> {
        crate::annotations::annotation_scanning::inline_type_comment_range(field_node)
    }

    /// Extract a class name from a `ValueType`, unwrapping unions and intersections.
    /// Returns the `class_name` of the first `Table(Some(_))` member found.
    /// Handles nullable class types like `ClassName?` → `Union([Table(..), Nil])`.
    fn extract_class_from_type(&self, vt: &ValueType) -> Option<String> {
        match vt {
            ValueType::Table(Some(ti)) => self.table(*ti).class_name.clone(),
            ValueType::Union(members) | ValueType::Intersection(members) => {
                members.iter().find_map(|m| self.extract_class_from_type(m))
            }
            _ => None,
        }
    }

    /// Extract an inline `---@type X` annotation from tokens following or within a node.
    /// Delegates to the shared implementation in `annotation_scanning`.
    pub fn extract_inline_type(field_node: SyntaxNode<'_>) -> Option<AnnotationType> {
        crate::annotations::annotation_scanning::extract_inline_type_from_node(field_node)
    }

    /// True when `expr` is a bare `CreateFromMixins(...)` call (the WoW idiom for
    /// `Derived = CreateFromMixins(...)`). Marks the assignment for re-anchoring
    /// the derived global to its own class table; the mixin base names themselves
    /// are recovered cross-file via `ExternalGlobal.mixin_parents`, so only the
    /// callee identity matters here.
    fn is_create_from_mixins_call(expr: &Expression<'_>) -> bool {
        let Expression::FunctionCall(call) = expr else { return false };
        let Some(ident) = call.identifier() else { return false };
        let names = ident.names();
        names.len() == 1 && names[0] == "CreateFromMixins"
    }

    /// Type the undeclared parameters of `func`, target `index`'s value `value` in `assign`,
    /// by a `---@type fun(...)` on it.
    fn type_params_by_written_type(&mut self, func: FunctionIndex, assign: SyntaxNode<'_>, index: usize, value: Option<&Expression<'_>>) {
        let types = crate::annotations::annotation_scanning::AssignTargetTypes::new(assign);
        if let Some(declared) = types.get(index, value).and_then(|at| self.resolve_declared_annotation_gen(&at, &[])) {
            self.type_params_as_declared(func, &declared, None);
        }
    }

    /// Apply a preceding `---@type` annotation to a `local` name.
    fn apply_local_var_type(&mut self, symbol_idx: SymbolIndex, at: &AnnotationType) {
        if let Some(vt) = self.apply_written_type(symbol_idx, at) {
            self.record_symbol_annotation(symbol_idx, at, vt);
        }
    }

    /// Type the value just written to `symbol_idx` as its `---@type` says, returning that
    /// type where it resolves.
    fn apply_written_type(&mut self, symbol_idx: SymbolIndex, at: &AnnotationType) -> Option<ValueType> {
        let vt = self.resolve_declared_annotation_gen(at, &[])?;
        let expr_id = self.ir.push_expr(Expr::Literal(vt.clone()));
        self.ir.set_type_source(symbol_idx, expr_id);
        // Store resolved type args for parameterized class annotations
        // (e.g. @type Future<number> → type_args = [Number])
        if let Some(type_arg_annotations) = self.ir.class_type_arg_anns(at, self.annotation_names_ext_first) {
            let type_args: Vec<ValueType> = type_arg_annotations.iter()
                .filter_map(|ta| self.with_declared_shapes(true, |a| a.resolve_nested_annotation(ta, &[])))
                .collect();
            if !type_args.is_empty()
                && let Some(ver) = self.ir.symbols[symbol_idx.val()].versions.last_mut()
            {
                ver.type_args = type_args;
            }
        }
        Some(vt)
    }

    /// Record a `---@type` annotation against a local symbol: store the resolved
    /// type for assign-type-mismatch, and additionally mark the symbol as
    /// lateinit when the annotation is `T!`. Centralizing the pair prevents
    /// future call sites from forgetting the lateinit mark.
    fn record_symbol_annotation(&mut self, symbol_idx: SymbolIndex, at: &AnnotationType, vt: ValueType) {
        self.ir.symbol_type_annotations.insert(symbol_idx, vt);
        if matches!(at, AnnotationType::NonNil(_)) {
            self.ir.lateinit_symbols.insert(symbol_idx);
        }
    }

    /// Extract a `---@type X` annotation from inside a table constructor's opening line.
    /// Matches the pattern `{ ---@type Foo ... }` where the comment follows the `{`.
    pub(super) fn extract_table_constructor_type(tc_node: SyntaxNode<'_>) -> Option<AnnotationType> {
        let mut found_open_brace = false;
        for item in tc_node.children_with_tokens() {
            match item {
                NodeOrToken::Token(ref t) => match t.kind() {
                    SyntaxKind::LeftCurlyBracket => { found_open_brace = true; }
                    SyntaxKind::Whitespace if found_open_brace => {}
                    SyntaxKind::Comment if found_open_brace => {
                        let text = t.text();
                        let content = text.trim_start_matches('-').trim();
                        if let Some(rest) = content.strip_prefix("@type") {
                            let ty = crate::annotations::leading_type(rest);
                            if !ty.is_empty() {
                                return Some(crate::annotations::parse_type(ty));
                            }
                        }
                        return None;
                    }
                    _ if found_open_brace => return None,
                    _ => {}
                },
                NodeOrToken::Node(_) if found_open_brace => return None,
                _ => {}
            }
        }
        None
    }

    /// Flag bare global mixin tables `open_mixin` so `self` satisfies frame checks.
    ///
    /// A WoW "mixin" is conventionally a plain global table (`FooMixin = {}`) with
    /// no Lua `@class`. An XML `mixin="FooMixin"` reference (or a `@class Foo : Parent`
    /// in another file) promotes it to a class and records the frame's base element
    /// type (`Frame`, `Button`, …) as a parent on the *external* class. In the file
    /// that *defines* the mixin, the local `FooMixin = {}` symbol shadows that
    /// external class with a fresh structural table that lacks the parent, so `self`
    /// inside the mixin's methods is just a bag of fields — not a subtype of the
    /// frame type — and passing it to a `Frame`/`Region` parameter (e.g.
    /// `SetOverrideBinding(self, …)`) reports a spurious `type-mismatch`.
    ///
    /// Flag the local table `open_mixin`, exactly like a `CreateFromMixins`-derived
    /// class. `open_mixin` is the codebase's collapse-proof way to type a mixin
    /// `self`: it makes the table assignable wherever a frame/table is expected (so
    /// the `type-mismatch` goes away) and makes field access on it permissive
    /// (mixin instances receive frame/runtime fields dynamically). Crucially it does
    /// *not* import the frame's methods — importing the parent makes `self:GetChildren()`
    /// resolve to a bare `Frame`, which then surfaces `undefined-field` on every
    /// custom field the addon stores on those child frames (a large second-order
    /// regression). The external class keeps its frame parent, so cross-file reads
    /// still resolve frame methods; only the defining file's `self` relies on this.
    ///
    /// Runs after `build_ir` so the bare-global table and its `type_source` exist.
    /// Gated on the external class carrying a parent (an XML `mixin=`/`CreateFromMixins`/
    /// cross-file `@class : Parent` source), so plain namespace tables and
    /// method-only globals (whose auto-created class has no parent) are untouched.
    pub(super) fn mark_external_mixins_open(&mut self) {
        let ext = std::sync::Arc::clone(&self.ir.ext);
        // This file's declarations of workspace classes read the fields the class's
        // own table holds that they lack (`Ir::class_tables`).
        if !ext.deferred_class_field_paths.is_empty() {
            for idx in 0..self.ir.tables.len() {
                let local = TableIndex(idx);
                let Some(name) = self.ir.tables[idx].class_name.as_ref() else { continue };
                if let Some(&ext_idx) = ext.classes.get(name)
                    && ext.table(ext_idx).class_name.as_ref() == Some(name)
                    && ext.deferred_class_field_paths.contains_key(name)
                    && !ext.addon_ns_class_own_fields.contains_key(name)
                {
                    self.ir.class_tables.insert(local, ext_idx);
                    self.ir.class_stand_ins.entry(ext_idx).or_default().push(local);
                }
            }
        }
        // Scope-0 (file-global) bindings only — mixins are declared as globals.
        let names: Vec<String> = self.ir.scopes.first()
            .map(|s| s.symbols.keys().filter_map(|id| match id {
                SymbolIdentifier::Name(n) => Some(n.clone()),
                _ => None,
            }).collect())
            .unwrap_or_default();
        for name in names {
            // Only a bare global table. A local `@class` declaration carries a
            // `class_name` and is handled by the prescan overlay import; skip those.
            let Some(local_idx) = self.ir.find_table_for_symbol(&name, ScopeIndex(0)) else { continue };
            if local_idx.is_external() || self.ir.table(local_idx).class_name.is_some() {
                continue;
            }
            let Some(&ext_idx) = ext.classes.get(&name) else { continue };
            if ext.table(ext_idx).class_name.as_ref() == Some(&name) {
                self.ir.class_tables.insert(local_idx, ext_idx);
            }
            if ext.table(ext_idx).parent_classes.is_empty() {
                continue;
            }
            self.ir.tables[local_idx.val()].open_mixin = true;
        }
    }

}

/// The start of the call the field `names` (`[t, f]`) was last assigned before
/// the statement `stmt` in its function (`t.f = CreateFrame(...)`, or the
/// right-hand side of an `or` / `and` there): `None` when that write isn't a
/// call, or when there's none.
fn field_call_before(stmt: SyntaxNode<'_>, names: &[String]) -> Option<u32> {
    use crate::ast::{AstNode, Expression, Statement};
    let mut node = stmt;
    loop {
        let parent = node.parent()?;
        if parent.kind() != SyntaxKind::Block {
            if parent.kind() == SyntaxKind::FunctionDefinition {
                return None;
            }
            node = parent;
            continue;
        }
        let earlier: Vec<SyntaxNode<'_>> = parent.children().take_while(|c| c.text_range() != node.text_range()).collect();
        for prev in earlier.into_iter().rev() {
            let Some(Statement::Assign(assign)) = Statement::cast(prev) else { continue };
            let idents = assign.variable_list().map(|list| list.identifiers()).unwrap_or_default();
            if !idents.iter().any(|ident| ident.names() == names) {
                continue;
            }
            let values = assign.expression_list().map(|list| list.expressions()).unwrap_or_default();
            return match (idents.as_slice(), values.as_slice()) {
                ([_], [value]) => match crate::annotations::scan_globals::unwrap_logical_chain(*value) {
                    Expression::FunctionCall(call) => Some(u32::from(call.syntax().text_range().start())),
                    _ => None,
                },
                _ => None,
            };
        }
        node = parent;
    }
}
