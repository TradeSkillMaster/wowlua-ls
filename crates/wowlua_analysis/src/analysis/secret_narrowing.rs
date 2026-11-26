//! Narrowing from `@secret-guard` calls (`issecretvalue`, `canaccessvalue`, …).
//!
//! A guard's boolean result proves its argument secret or non-secret. The facts
//! reuse the `type()`-guard machinery with the `ValueType::secret_guard()`
//! wildcard: filtering to it keeps secret values, stripping it unwraps them.

use crate::ast::*;
use crate::collections::HashMap;
use crate::syntax::SyntaxKind;
use crate::types::*;
use super::narrowing::{cached_chain_operands, push_guard, FieldGuards, GuardNarrow, SymbolGuards};
use super::secret_context::SecretContext;
use super::{Analysis, NarrowTarget};
use crate::syntax::stack::ensure_sufficient_stack;

/// What a guard call's truthiness proves.
pub(super) enum SecretFact {
    /// Every guarded target is non-secret.
    Accessible(Vec<NarrowTarget>),
    /// The (single) guarded target is secret.
    Secret(NarrowTarget),
}

/// What a boolean variable holding a guard's result proves, by that result:
/// `local ok = canaccessvalue(x)` makes `if ok then` narrow `x` exactly as the
/// call would. A later write with no guard drops the entry, so only the value
/// the variable currently holds is trusted.
#[derive(Default)]
pub(crate) struct StoredSecretGuards {
    symbols: HashMap<SymbolIndex, StoredGuard>,
}

#[derive(Default)]
struct StoredGuard {
    fact_true: Option<StoredFact>,
    fact_false: Option<StoredFact>,
    context_true: SecretContext,
    context_false: SecretContext,
}

/// A value-guard fact, flattened so it survives the guard call's expression.
struct StoredFact {
    /// Whether the targets are proven secret rather than accessible.
    secret: bool,
    targets: Vec<NarrowTarget>,
}

impl StoredSecretGuards {
    /// The value-guard fact `sym` carries for a `truthy` result.
    fn fact(&self, sym: SymbolIndex, truthy: bool) -> Option<SecretFact> {
        let guard = self.symbols.get(&sym)?;
        let stored = if truthy { guard.fact_true.as_ref() } else { guard.fact_false.as_ref() }?;
        Some(if stored.secret {
            SecretFact::Secret(stored.targets.first()?.clone())
        } else {
            SecretFact::Accessible(stored.targets.clone())
        })
    }

    /// The context guards `sym` carries for a `truthy` result.
    pub(super) fn context(&self, sym: SymbolIndex, truthy: bool) -> Option<SecretContext> {
        let guard = self.symbols.get(&sym)?;
        let context = if truthy { &guard.context_true } else { &guard.context_false };
        (!context.is_empty()).then(|| context.clone())
    }
}

impl SecretFact {
    fn narrow(&self) -> GuardNarrow {
        match self {
            SecretFact::Accessible(_) => GuardNarrow::StripType(ValueType::secret_guard()),
            SecretFact::Secret(_) => GuardNarrow::FilterTo(ValueType::secret_guard()),
        }
    }

    fn into_targets(self) -> Vec<NarrowTarget> {
        match self {
            SecretFact::Accessible(targets) => targets,
            SecretFact::Secret(target) => vec![target],
        }
    }
}

/// A function whose body is a single `return` of a call, possibly negated: the
/// form of a guard wrapper, before its callee is resolved.
struct WrapperShape<'t> {
    call: FunctionCall<'t>,
    negated: bool,
    /// The wrapper's parameters, `self` first for a `:` definition.
    params: Vec<String>,
    /// The first name of the callee's path.
    callee_root: String,
    args: Vec<Expression<'t>>,
    vararg: bool,
}

impl<'t> WrapperShape<'t> {
    fn of(func: &FunctionDefinition<'t>, is_colon: bool) -> Option<Self> {
        let statements = func.block()?.statements();
        let [Statement::Return(ret)] = statements.as_slice() else { return None };
        let values = ret.expression_list()?.expressions();
        let [value] = values.as_slice() else { return None };
        let param_list = func.params()?;
        let mut params = param_list.parameters();
        if is_colon {
            params.insert(0, "self".to_string());
        }
        let (call, negated) = guard_call_operand(value, false)?;
        let callee_root = call.identifier()?.names().into_iter().next()?;
        // A callee named like a parameter is that parameter, not a guard.
        if params.contains(&callee_root) {
            return None;
        }
        let args = call.arguments().map(|a| a.expressions()).unwrap_or_default();
        Some(Self { call, negated, params, callee_root, args, vararg: param_list.ellipsis() })
    }

    /// The wrapper parameter passed on as the callee's argument at `pos`: a
    /// parameter by name, or the wrapper's own varargs as the callee's `...`.
    fn param_passed_at(&self, pos: usize, vararg_guard: bool) -> Option<String> {
        if vararg_guard {
            let passes_varargs = self.args.len() == pos + 1 && matches!(self.args.last(), Some(Expression::VarArgs(_)));
            return (passes_varargs && self.vararg).then(|| "...".to_string());
        }
        match self.args.get(pos)? {
            Expression::Identifier(ident) if ident.syntax().kind() == SyntaxKind::NameRef => {
                let name = ident.names().into_iter().next()?;
                // A name the parameter list repeats is ambiguous at the call site.
                (self.params.iter().filter(|p| **p == name).count() == 1).then_some(name)
            }
            _ => None,
        }
    }
}

/// Whether `name` means at `def` what it means at file level: every local
/// declared between there and `def` under that name re-binds it to itself
/// (`local f = f`, `local f = f or <fallback>`), and no enclosing function
/// takes a parameter of that name.
fn binds_like_file_level(def: &FunctionDefinition<'_>, name: &str) -> bool {
    let mut child = def.syntax();
    while let Some(parent) = child.parent() {
        if parent.kind() == SyntaxKind::FunctionDefinition
            && FunctionDefinition::cast(parent).and_then(|f| f.params()).is_some_and(|p| p.parameters().iter().any(|p| p == name))
        {
            return false;
        }
        if let Some(block) = Block::cast(parent) {
            let before = child.text_range().start();
            for statement in block.statements() {
                if statement.syntax().text_range().start() >= before {
                    break;
                }
                match statement {
                    Statement::LocalAssign(assign) => {
                        let names = assign.name_list().map(|l| l.names()).unwrap_or_default();
                        let Some(position) = names.iter().position(|n| n == name) else { continue };
                        let values = assign.expression_list().map(|l| l.expressions()).unwrap_or_default();
                        if !values.get(position).is_some_and(|value| rebinds_itself(value, name)) {
                            return false;
                        }
                    }
                    Statement::FunctionDefinition(f) if f.is_local() && f.name().as_deref() == Some(name) => return false,
                    _ => {}
                }
            }
        }
        child = parent;
    }
    true
}

/// `name` or `name or <fallback>`.
fn rebinds_itself(value: &Expression<'_>, name: &str) -> bool {
    let is_name = |e: &Expression<'_>| matches!(e, Expression::Identifier(i)
        if i.syntax().kind() == SyntaxKind::NameRef && i.names().first().is_some_and(|n| n == name));
    match value {
        Expression::BinaryExpression(bin) if bin.kind() == Operator::Or => bin.get_terms().first().is_some_and(is_name),
        other => is_name(other),
    }
}

/// The call `expr` is under any parentheses and `not`s, with whether an odd
/// number of `not`s negates it.
fn guard_call_operand<'t>(expr: &Expression<'t>, negated: bool) -> Option<(FunctionCall<'t>, bool)> {
    match expr {
        Expression::FunctionCall(call) => Some((*call, negated)),
        Expression::GroupedExpression(g) => ensure_sufficient_stack(|| guard_call_operand(&g.get_expression()?, negated)),
        Expression::UnaryExpression(u) if u.kind() == Operator::Not => {
            ensure_sufficient_stack(|| guard_call_operand(u.get_terms().first()?, !negated))
        }
        _ => None,
    }
}

impl<'a> Analysis<'a> {
    /// The facts established when `expr` — a guard call, possibly negated,
    /// parenthesized, or joined to an operand that can't decide the result —
    /// evaluates truthy (`truthy`) or falsy.
    pub(super) fn secret_guard_fact(&self, expr: &Expression<'_>, scope: ScopeIndex, truthy: bool) -> Option<SecretFact> {
        match expr {
            Expression::GroupedExpression(g) => ensure_sufficient_stack(|| self.secret_guard_fact(&g.get_expression()?, scope, truthy)),
            Expression::UnaryExpression(u) if u.kind() == Operator::Not => {
                ensure_sufficient_stack(|| self.secret_guard_fact(u.get_terms().first()?, scope, !truthy))
            }
            // `issecretvalue and issecretvalue(x)` / `not issecretvalue or not
            // issecretvalue(x)`: checking that a guard exists (it may not on older
            // clients) has fixed truthiness, so the other operand decides the result.
            Expression::BinaryExpression(bin) => {
                let is_and = match bin.kind() {
                    Operator::And => true,
                    Operator::Or => false,
                    _ => return None,
                };
                let [lhs, rhs] = <[Expression<'_>; 2]>::try_from(bin.get_terms()).ok()?;
                // An always-truthy `and` operand, or an always-falsy `or` operand, drops out.
                let decider = if self.fixed_truthiness(&lhs, scope) == Some(is_and) {
                    rhs
                } else if self.fixed_truthiness(&rhs, scope) == Some(is_and) {
                    lhs
                } else {
                    return None;
                };
                ensure_sufficient_stack(|| self.secret_guard_fact(&decider, scope, truthy))
            }
            // A boolean holding a guard's result (`local ok = canaccessvalue(x)`).
            Expression::Identifier(ident) => {
                self.stored_secret_guards.fact(self.stored_guard_symbol(ident, scope)?, truthy)
            }
            Expression::FunctionCall(call) => {
                let (kind, targets) = self.secret_guard_call(call, scope)?;
                if kind.implies_accessible(truthy, targets.len())? {
                    let targets: Vec<NarrowTarget> = targets.into_iter().flatten().collect();
                    (!targets.is_empty()).then_some(SecretFact::Accessible(targets))
                } else {
                    targets.into_iter().next().flatten().map(SecretFact::Secret)
                }
            }
            _ => None,
        }
    }

    /// The symbol a single-name identifier that may carry a stored guard refers
    /// to; `None` for a field chain or bracket access, which carry none.
    pub(super) fn stored_guard_symbol(&self, ident: &Identifier<'_>, scope: ScopeIndex) -> Option<SymbolIndex> {
        let names = ident.names();
        let [name] = names.as_slice() else { return None };
        self.get_symbol(&SymbolIdentifier::Name(name.clone()), scope)
    }

    /// Record what a write of `expression` to `sym` leaves the variable
    /// holding: the guard facts a later truth test of it can use, or nothing,
    /// which drops whatever an earlier write stored.
    pub(super) fn record_stored_secret_guard(&mut self, sym: SymbolIndex, scope: ScopeIndex, expression: Option<&Expression<'_>>) {
        let stored = expression.map(|expr| StoredGuard {
            fact_true: self.stored_fact(expr, scope, true),
            fact_false: self.stored_fact(expr, scope, false),
            context_true: self.secret_context_of(expr, scope, true),
            context_false: self.secret_context_of(expr, scope, false),
        });
        match stored.filter(|g| {
            g.fact_true.is_some() || g.fact_false.is_some() || !g.context_true.is_empty() || !g.context_false.is_empty()
        }) {
            Some(guard) => { self.stored_secret_guards.symbols.insert(sym, guard); }
            None => { self.stored_secret_guards.symbols.remove(&sym); }
        }
    }

    fn stored_fact(&self, expr: &Expression<'_>, scope: ScopeIndex, truthy: bool) -> Option<StoredFact> {
        let fact = self.secret_guard_fact(expr, scope, truthy)?;
        let secret = matches!(fact, SecretFact::Secret(_));
        Some(StoredFact { secret, targets: fact.into_targets() })
    }

    /// If `call` invokes a `@secret-guard` function, its guard kind and the
    /// guarded arguments (`None` for an argument that isn't a plain name or a
    /// static field chain).
    fn secret_guard_call(
        &self,
        call: &FunctionCall<'_>,
        scope: ScopeIndex,
    ) -> Option<(crate::secrets::SecretGuardKind, Vec<Option<NarrowTarget>>)> {
        let (guard, pos) = self.secret_guard_of_call(call, scope)?;
        let args = call.arguments().map(|a| a.expressions()).unwrap_or_default();
        let guarded: &[Expression<'_>] = if guard.param == "..." {
            args.get(pos..).unwrap_or_default()
        } else {
            std::slice::from_ref(args.get(pos)?)
        };
        let targets = guarded.iter().map(|arg| self.narrow_target_of(arg, scope)).collect();
        Some((guard.kind, targets))
    }

    /// The `@secret-guard` `call` runs, and the position of the guarded
    /// parameter among its arguments.
    fn secret_guard_of_call(&self, call: &FunctionCall<'_>, scope: ScopeIndex) -> Option<(crate::secrets::SecretGuard, usize)> {
        let is_method = call.syntax().kind() == SyntaxKind::MethodCall;
        let resolved = self.resolve_call_function_by_path(call, scope);
        match resolved.and_then(|f| Some((f, self.func(f).secret.as_ref()?.guard.as_ref()?))) {
            Some((func_idx, guard)) => Some((guard.clone(), self.param_position(func_idx, &guard.param, is_method)?)),
            // A wrapper the build hasn't reached yet, defined below the call.
            None => self.later_wrapper_guard(call, scope, is_method),
        }
    }

    /// [`Self::secret_guard_call`] with the guarded arguments as the call's
    /// lowered expressions.
    pub(super) fn secret_guard_args(&self, call: &FunctionCall<'_>, scope: ScopeIndex) -> Option<(crate::secrets::SecretGuardKind, Vec<ExprId>)> {
        let (guard, pos) = self.secret_guard_of_call(call, scope)?;
        let range = call.syntax().text_range();
        let args = self.ir.call_exprs_at_range((u32::from(range.start()), u32::from(range.end())))
            .find_map(|(_, e)| match e {
                Expr::FunctionCall { args, .. } => Some(args.clone()),
                _ => None,
            })?;
        let guarded = if guard.param == "..." { args.get(pos..)?.to_vec() } else { vec![*args.get(pos)?] };
        Some((guard.kind, guarded))
    }

    /// `Some(true)` for an expression that is truthy wherever a value can be
    /// secret — a reference to a function, by name, or a flavor guard that
    /// holds on every secret-value flavor active here (`WOW_PROJECT_ID ==
    /// WOW_PROJECT_MAINLINE`) — `Some(false)` for one that is falsy there
    /// (its negation, a Classic-only guard), `None` otherwise.
    fn fixed_truthiness(&self, expr: &Expression<'_>, scope: ScopeIndex) -> Option<bool> {
        match expr {
            Expression::GroupedExpression(g) => ensure_sufficient_stack(|| self.fixed_truthiness(&g.get_expression()?, scope)),
            Expression::UnaryExpression(u) if u.kind() == Operator::Not => {
                ensure_sufficient_stack(|| self.fixed_truthiness(u.get_terms().first()?, scope)).map(|truthy| !truthy)
            }
            Expression::Identifier(ident) if ident.syntax().kind() == SyntaxKind::NameRef => {
                let name = ident.names().into_iter().next()?;
                let sym = self.get_symbol(&SymbolIdentifier::Name(name), scope)?;
                self.find_function_for_symbol(sym, scope).map(|_| true)
                    .or_else(|| self.flavor_truthiness(self.flavor_guard_mask_for_ident(ident, scope)?, expr, scope))
            }
            Expression::Identifier(ident) => self.flavor_truthiness(self.flavor_guard_mask_for_ident(ident, scope)?, expr, scope),
            Expression::FunctionCall(call) => self.flavor_truthiness(self.flavor_guard_mask_for_call(call, scope)?, expr, scope),
            Expression::BinaryExpression(_) => self.flavor_truthiness(super::narrowing::wow_project_guard_mask(expr)?, expr, scope),
            _ => None,
        }
    }

    /// The truthiness of a flavor guard that holds on the flavors `mask`, on
    /// every flavor where `expr` runs and values can be secret: fixed when
    /// those all lie inside `mask` or all outside it.
    fn flavor_truthiness(&self, mask: u8, expr: &Expression<'_>, scope: ScopeIndex) -> Option<bool> {
        let offset = u32::from(expr.syntax().text_range().start());
        let secret_flavors = self.active_flavors_at(scope, offset) & crate::flavor::SECRET_VALUE_FLAVORS;
        match secret_flavors & mask {
            _ if secret_flavors == 0 => None,
            covered if covered == secret_flavors => Some(true),
            0 => Some(false),
            _ => None,
        }
    }

    /// The `@secret-guard` a function is when its body is a single `return` of a
    /// guard call on one of its own parameters, possibly negated — an addon's
    /// wrapper such as `function mod:IsSecret(v) return issecretvalue(v) end`.
    /// `scope` is where the function is defined, which the callee resolves in
    /// (so a local alias or polyfill of the builtin counts).
    pub(super) fn infer_secret_guard(&self, func: &FunctionDefinition<'_>, is_colon: bool, scope: ScopeIndex) -> Option<crate::secrets::SecretGuard> {
        let shape = WrapperShape::of(func, is_colon)?;
        self.wrapper_guard(&shape, scope)
    }

    /// The guard a wrapper of `shape` is, its callee resolved in `scope`.
    fn wrapper_guard(&self, shape: &WrapperShape<'_>, scope: ScopeIndex) -> Option<crate::secrets::SecretGuard> {
        let func_idx = self.resolve_call_function_by_path(&shape.call, scope)?;
        let guard = self.func(func_idx).secret.as_ref()?.guard.as_ref()?;
        let is_method = shape.call.syntax().kind() == SyntaxKind::MethodCall;
        let pos = self.param_position(func_idx, &guard.param, is_method)?;
        let param = shape.param_passed_at(pos, guard.param == "...")?;
        let kind = if shape.negated { guard.kind.negated() } else { guard.kind };
        Some(crate::secrets::SecretGuard { param, kind })
    }

    /// The guard, and its parameter's position in `call`, of a wrapper `call`
    /// runs that the build hasn't reached: `function T:IsSecret(v)` defined
    /// below a method that calls `self:IsSecret(x)`. The wrapper is the last
    /// definition on the same table under the called name — the one the call
    /// runs once the file has loaded. Its callee is
    /// resolved at file level, which is where it binds when no local between
    /// there and the wrapper rebinds its name to anything but itself (`local
    /// issecretvalue = issecretvalue or function() return false end`).
    fn later_wrapper_guard(&self, call: &FunctionCall<'_>, scope: ScopeIndex, is_method: bool) -> Option<(crate::secrets::SecretGuard, usize)> {
        let names = call.identifier()?.names();
        let (name, path) = names.split_last()?;
        if path.is_empty() {
            return None;
        }
        let call_start = call.syntax().text_range().start();
        let mut receiver = None;
        for (def_names, def) in self.secret_wrapper_defs().iter().rev() {
            let Some((def_name, def_path)) = def_names.split_last() else { continue };
            if def_name != name || def.syntax().text_range().start() < call_start {
                continue;
            }
            let receiver = receiver.get_or_insert_with(|| self.path_tables(path, scope));
            if receiver.as_ref().is_none_or(Vec::is_empty) || self.path_tables(def_path, scope) != *receiver {
                continue;
            }
            let is_colon = def.identifier().is_some_and(|ident| ident.is_call_to_self());
            let shape = WrapperShape::of(def, is_colon)?;
            if !binds_like_file_level(def, &shape.callee_root) {
                return None;
            }
            let guard = self.wrapper_guard(&shape, ScopeIndex(0))?;
            // As `Ir::param_position` counts: a method call passes the receiver
            // as the first parameter.
            let skip = usize::from(is_method && !shape.params.is_empty());
            let pos = if guard.param == "..." {
                shape.params.len() - skip
            } else {
                shape.params.iter().skip(skip).position(|p| *p == guard.param)?
            };
            return Some((guard, pos));
        }
        None
    }

    /// The `function a.b:m(...)` definitions in this file, with their name
    /// paths, in source order.
    fn secret_wrapper_defs(&self) -> &[(Vec<String>, FunctionDefinition<'a>)] {
        self.secret_wrapper_defs.get_or_init(|| {
            crate::syntax::SyntaxNode::new_root(self.tree).descendants()
                .filter(|node| node.kind() == SyntaxKind::FunctionDefinition)
                .filter_map(FunctionDefinition::cast)
                .filter_map(|def| {
                    let names = def.identifier()?.names();
                    (names.len() >= 2).then_some((names, def))
                })
                .collect()
        })
    }

    pub(super) fn param_position(&self, func_idx: FunctionIndex, param: &str, is_method_call: bool) -> Option<usize> {
        self.ir.param_position(func_idx, param, is_method_call)
    }

    /// Apply a fact to the scope a guard selects (`if` then/else, `assert`), or
    /// — `after_exit` — to the code after an early-exit guard, where symbols get
    /// creation-ordered versions so references before the guard stay un-narrowed.
    pub(super) fn apply_secret_fact(&mut self, fact: SecretFact, scope: ScopeIndex, after_exit: bool) {
        let guard = ValueType::secret_guard();
        let secret = matches!(fact, SecretFact::Secret(_));
        for target in fact.into_targets() {
            match (target, secret) {
                (NarrowTarget::Symbol(sym), true) if after_exit => {
                    self.push_type_filter_version(sym, guard.clone(), scope, true);
                }
                (NarrowTarget::Symbol(sym), true) => {
                    self.narrowing.type_filtered_symbols.entry(scope).or_default().insert(sym, guard.clone());
                }
                (NarrowTarget::Symbol(sym), false) => {
                    if !after_exit {
                        self.add_type_stripped(scope, sym, guard.clone());
                    }
                    self.push_strip_type_version(sym, guard.clone(), scope, after_exit);
                }
                (target @ NarrowTarget::Field(..), true) => {
                    self.narrowing.type_narrowed.entry(scope).or_default().insert(target, guard.clone());
                }
                (NarrowTarget::Field(sym, chain), false) => self.add_type_stripped_field(scope, sym, chain, guard.clone()),
            }
        }
    }

    /// The guards the left side of an `and` chain (every operand truthy) or an
    /// `or` chain (every operand falsy) establishes for its right operand, split
    /// into symbol and field-chain targets. Each operand is resolved once.
    pub(super) fn secret_chain_guards(&self, lhs: &Expression<'_>, scope: ScopeIndex, op: Operator) -> (SymbolGuards, FieldGuards) {
        let cache = &self.chain_prefixes.secret_guards;
        let (earlier, operands) = cached_chain_operands(cache, *lhs, op, scope, op == Operator::And);
        let (mut symbols, mut fields) = earlier.unwrap_or_default();
        for operand in &operands {
            let Some(fact) = self.secret_guard_fact(operand, scope, op == Operator::And) else { continue };
            let narrow = fact.narrow();
            for target in fact.into_targets() {
                match target {
                    NarrowTarget::Symbol(sym) => push_guard(&mut symbols, (sym, narrow.clone())),
                    NarrowTarget::Field(sym, chain) => push_guard(&mut fields, (sym, chain, narrow.clone())),
                }
            }
        }
        cache.set(lhs, scope, op == Operator::And, &(symbols.clone(), fields.clone()));
        (symbols, fields)
    }
}
