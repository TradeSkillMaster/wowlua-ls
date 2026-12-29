//! A method's unannotated parameters take the `@param` types of the method it
//! overrides (`function Child:SetWidth(width)` under an annotated
//! `Base:SetWidth(width)`), as if the override repeated the annotations.
//!
//! Only declared types are taken, never ones inferred from the overridden method's
//! body, and only by a parameter of the same name at the same position: overrides,
//! constructors above all, often take parameters of their own. See ARCHITECTURE.md,
//! "Inherited parameter types".

use super::*;
use crate::ast::Operator;
use crate::annotations::{AnnotationBlock, AnnotationType, ParamInfo, annotation_type_is_empty, annotation_type_is_nullable};
use crate::pre_globals::annotation_type_references_type_params;

/// A `@param` a method takes from the one it overrides, in the overriding method's
/// terms ([`Ir::inherited_params`]).
#[derive(Debug, Clone, PartialEq)]
pub struct InheritedParam {
    /// The parameter's position in `Function::args`; for `...`, the position past them.
    pub pos: usize,
    pub annotation: AnnotationType,
    pub optional: bool,
}

impl InheritedParam {
    /// Whether the type names the generic `name`.
    pub fn names(&self, name: &String) -> bool {
        annotation_type_references_type_params(&self.annotation, std::slice::from_ref(name))
    }
}

/// What a method takes from the ones it overrides ([`Ir::inherited_params`]).
#[derive(Debug, Clone, Default)]
pub struct Inherited {
    pub params: Vec<InheritedParam>,
    /// The `@generic`s the types name that the method doesn't declare itself.
    pub generics: Vec<(String, Option<String>)>,
}

/// The method a function is written as: `name` of `class`.
#[derive(Clone, Copy)]
pub struct MethodOf<'n> {
    pub class: TableIndex,
    pub name: &'n str,
    /// Whether it is written on a value of the class (`box.OnItem = function(self, item)
    /// end`) rather than on the class. There the class's type params are bound, and a type
    /// naming one isn't inherited.
    pub on_value: bool,
}

/// A method overriding goes through: `func`, as `class` has it.
#[derive(Clone, Copy)]
struct Overridden {
    class: TableIndex,
    func: FunctionIndex,
}

impl Ir {
    /// Whether the parameter at `pos` of `func` (`...`: the position past the named
    /// ones) takes its `@param` from the method `func` overrides, rather than having
    /// one written on it.
    pub fn param_is_inherited(&self, func: FunctionIndex, pos: usize) -> bool {
        self.inherited_params.get(&func).is_some_and(|inherited| inherited.params.iter().any(|p| p.pos == pos))
    }

    /// The functions a class's member `name` is on the class itself: this file's
    /// definition, the workspace's or the stubs' (whose `@field` types it where the
    /// definition doesn't), and what this file's table for the class holds (a member
    /// it copies from a parent).
    fn class_methods(&self, class: TableIndex, name: &str) -> Vec<FunctionIndex> {
        let field = |t: TableIndex| {
            self.overlay_fields.get(&t).and_then(|fields| fields.get(name)).or_else(|| self.table(t).fields.get(name))
        };
        let ext = self.table(class).class_name.as_ref().and_then(|n| self.ext.classes.get(n));
        let own = field(class);
        let fields = [own.filter(|fi| !fi.expr.is_external()), ext.and_then(|&t| field(t)), own];
        let mut funcs = Vec::new();
        for fi in fields.into_iter().flatten() {
            let func = match (fi.annotation.as_ref().map(ValueType::strip_nil), self.expr(fi.expr)) {
                (Some(ValueType::Function(Some(func))), _) => func,
                (_, Expr::FunctionDef(func) | Expr::Literal(ValueType::Function(Some(func)))) => *func,
                _ => continue,
            };
            if !funcs.contains(&func) { funcs.push(func); }
        }
        funcs
    }

    /// This file's table for the class of `table`, when it has one.
    fn canonical_class(&self, table: TableIndex) -> TableIndex {
        self.table(table).class_name.as_ref()
            .and_then(|name| self.classes.get(name).copied())
            .unwrap_or(table)
    }

    /// The methods `name` of the ancestors of `class`, nearest first.
    fn overridden_methods(&self, class: TableIndex, name: &str) -> Vec<Overridden> {
        let mut found = Vec::new();
        let mut seen = vec![class];
        let mut pending: Vec<TableIndex> = self.table(class).parent_classes.iter().rev().copied().collect();
        while let Some(parent) = pending.pop() {
            let parent = self.canonical_class(parent);
            if seen.contains(&parent) { continue; }
            seen.push(parent);
            found.extend(self.class_methods(parent, name).into_iter().map(|func| Overridden { class: parent, func }));
            pending.extend(self.table(parent).parent_classes.iter().rev());
        }
        found
    }

    /// The name of `func`'s parameter at `pos`, `...` past the named ones of a
    /// variadic function.
    fn param_name(&self, func: &Function, pos: usize) -> Option<&str> {
        match func.args.get(pos) {
            Some(&arg) => match &self.sym(arg).id {
                SymbolIdentifier::Name(name) => Some(name),
                _ => None,
            },
            None => (func.is_vararg && pos == func.args.len()).then_some("..."),
        }
    }

    /// The type written on `func`'s parameter at `pos`, if any.
    fn param_annotation<'f>(&self, func: &'f Function, pos: usize) -> Option<&'f AnnotationType> {
        let annotation = if pos == func.args.len() { func.vararg_annotation.as_ref() } else { func.param_annotations.get(pos) };
        annotation.filter(|a| !annotation_type_is_empty(a))
    }

    fn takes_self(&self, func: &Function) -> bool {
        self.param_name(func, 0) == Some("self")
    }
}

/// Whether two parameters of a method and its override have the same name, but for
/// the leading `_` that marks one unused.
fn same_param(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_start_matches('_'), b.trim_start_matches('_'));
    a == b && !a.is_empty()
}

/// Whether a value of `ty` may be `false`, so testing it for truth says nothing of nil.
fn may_be_false(ty: &ValueType) -> bool {
    match ty.strip_opaque() {
        ValueType::Boolean(value) => *value != Some(true),
        ValueType::Union(members) => members.iter().any(may_be_false),
        _ => false,
    }
}

/// The parameters a function's conditions test.
#[derive(Default)]
struct NilTested {
    /// Compared with nil, or given a default.
    for_nil: HashSet<SymbolIndex>,
    /// Tested for truth, which `false` fails too.
    for_truth: HashSet<SymbolIndex>,
}

/// A walk over the parts of conditions that finds the parameters they test.
struct ConditionWalk<'w, 'a> {
    analysis: &'w Analysis<'a>,
    params: &'w HashSet<SymbolIndex>,
    tested: NilTested,
    /// The parts already walked: an expression of a required condition isn't one of
    /// its own.
    seen: HashSet<ExprId>,
}

impl ConditionWalk<'_, '_> {
    /// The parameter `expr` reads, still holding the argument.
    fn param(&self, expr: ExprId) -> Option<SymbolIndex> {
        let (sym, ver) = self.analysis.candidate_version_in(expr, self.params)?;
        self.analysis.version_holds_argument(sym, ver).then_some(sym)
    }

    /// Record what `expr`, a condition that may go either way, tests.
    fn condition(&mut self, expr: ExprId) {
        if !self.seen.insert(expr) { return; }
        if let Some(sym) = self.param(expr) {
            self.tested.for_truth.insert(sym);
            return;
        }
        match *self.analysis.expr(expr) {
            Expr::Grouped(inner) | Expr::UnaryOp { op: Operator::Not, operand: inner } => {
                ensure_sufficient_stack(|| self.condition(inner));
            }
            Expr::BinaryOp { op: Operator::And | Operator::Or, lhs, rhs } => {
                ensure_sufficient_stack(|| self.condition(lhs));
                ensure_sufficient_stack(|| self.condition(rhs));
            }
            Expr::BinaryOp { op: Operator::Equals | Operator::NotEquals, lhs, rhs } => {
                for (value, other) in [(lhs, rhs), (rhs, lhs)] {
                    if matches!(self.analysis.expr(other), Expr::Literal(ValueType::Nil))
                        && let Some(sym) = self.param(value)
                    {
                        self.tested.for_nil.insert(sym);
                    }
                }
            }
            _ => {}
        }
    }

    /// Walk `expr`, which the function doesn't run on without its being `holds`: only
    /// alternatives, one of which is enough, tell what it runs on without.
    fn required(&mut self, expr: ExprId, holds: bool) {
        let (inner, holds) = match *self.analysis.expr(expr) {
            Expr::Grouped(inner) => (inner, holds),
            Expr::UnaryOp { op: Operator::Not, operand } => (operand, !holds),
            Expr::BinaryOp { op: op @ (Operator::And | Operator::Or), lhs, rhs } => {
                if (op == Operator::Or) == holds {
                    self.condition(expr);
                } else {
                    self.seen.insert(expr);
                    ensure_sufficient_stack(|| self.required(lhs, holds));
                    ensure_sufficient_stack(|| self.required(rhs, holds));
                }
                return;
            }
            _ => {
                self.seen.insert(expr);
                return;
            }
        };
        self.seen.insert(expr);
        ensure_sufficient_stack(|| self.required(inner, holds));
    }
}

impl Analysis<'_> {
    /// The class a function defined through the name chain `names` is a method of:
    /// `Child` for `function Child:M()`, `function Child.M()` and, through an
    /// accessor or a name the class doesn't have, `function Child.__protected:M()`.
    /// `Child` for a local holding the class (`local Child = ns.Child`), too. Not for
    /// one defined on a table a field holds.
    pub(super) fn method_class(&self, names: &[String], scope_idx: ScopeIndex) -> Option<TableIndex> {
        let (root, rest) = names.split_first()?;
        let mut table = self.ir.find_write_receiver_table(root, scope_idx)?;
        for name in &rest[..rest.len().checked_sub(1)?] {
            if self.ir.get_accessor(table, name).is_some() { continue; }
            let Some(field) = self.ir.get_field(table, name) else { continue };
            table = match field.annotation.as_ref().map(ValueType::strip_nil) {
                Some(ValueType::Table(Some(class))) => class,
                Some(_) => return None,
                None => self.ir.find_written_table(field.expr)?,
            };
        }
        Some(self.ir.canonical_class(table))
    }

    /// Add to `annotations`, what is written on `method` (`func_idx`), a `@param` for each parameter it leaves out that the method it
    /// overrides declares ([`Self::inherited_param`]), with the `@generic`s they name.
    pub(super) fn inherit_param_annotations(&mut self, func_idx: FunctionIndex, method: MethodOf<'_>, annotations: &mut AnnotationBlock) {
        let MethodOf { class, name, on_value } = method;
        let func = &self.ir.functions[func_idx.val()];
        let params: Vec<(usize, String)> = (0..func.args.len() + 1)
            .filter(|&pos| func.param_version(pos) == 0)
            .filter_map(|pos| Some((pos, self.ir.param_name(func, pos)?.to_string())))
            .collect();
        let written = |param: &str| param == "self" || annotations.params.iter().any(|p| p.name == param);
        // An `@overload` is a signature of the override's own.
        if !annotations.overloads.is_empty() || params.iter().all(|(_, param)| written(param)) { return; }
        let overridden = self.ir.overridden_methods(class, name);
        if overridden.is_empty() { return; }
        // The class's own declarations of the method (a `@field`, another definition of
        // it) come before its ancestors'.
        let overridden: Vec<Overridden> = self.ir.class_methods(class, name).into_iter()
            .filter(|&func| !overridden.iter().any(|m| m.func == func))
            .map(|func| Overridden { class, func })
            .chain(overridden.iter().copied())
            .collect();
        let own_generics = annotations.generics.len();
        let class_params = if on_value { self.table(class).class_type_params.clone() } else { Vec::new() };
        let mut inherited = Inherited::default();
        for (pos, param) in &params {
            if written(param) { continue; }
            if let Some(found) = self.inherited_param(class, &overridden, *pos, param, &mut annotations.generics)
                && !annotation_type_references_type_params(&found.annotation, &class_params)
            {
                inherited.params.push(found);
            }
        }
        if inherited.params.is_empty() { return; }
        inherited.generics = annotations.generics[own_generics..].to_vec();
        for found in &inherited.params {
            annotations.params.push(ParamInfo {
                name: params.iter().find(|(pos, _)| *pos == found.pos).expect("a parameter of the method").1.clone(),
                typ: found.annotation.clone(),
                optional: found.optional,
                description: None,
            });
        }
        annotations.params.sort_by_key(|p| params.iter().position(|(_, param)| *param == p.name).unwrap_or(params.len()));
        self.ir.inherited_params.insert(func_idx, inherited);
    }

    /// Let each inherited parameter whose method's body allows for its being nil take
    /// it ([`Self::nil_tested_params`]): such an override accepts more than the method
    /// it overrides, a constructor calling its parent's with values of its own above
    /// all. Runs once the bodies are lowered.
    pub(super) fn make_nil_tested_inherited_params_optional(&mut self) {
        let params: HashSet<SymbolIndex> = self.ir.inherited_params.iter()
            .flat_map(|(func, inherited)| inherited.params.iter().filter_map(|p| self.func(*func).args.get(p.pos).copied()))
            .collect();
        if params.is_empty() { return; }
        let tested = self.nil_tested_params(&params);
        for (func_idx, inherited) in &mut self.ir.inherited_params {
            let func = &mut self.ir.functions[func_idx.val()];
            for param in &mut inherited.params {
                let Some(&sym) = func.args.get(param.pos) else { continue };
                let decl = &self.ir.symbols[sym.val()].versions[func.param_version(param.pos)];
                // Without a source for `any`.
                let ty = decl.type_source.and_then(|source| match &mut self.ir.exprs[source.val()] {
                    Expr::Literal(ty) => Some(ty),
                    _ => None,
                });
                let nil_tested = tested.for_nil.contains(&sym)
                    || (tested.for_truth.contains(&sym) && !ty.as_deref().is_some_and(may_be_false));
                if !nil_tested { continue; }
                param.optional = true;
                func.param_optional[param.pos] = true;
                if let Some(ty) = ty && !ty.contains_nil() && !ty.contains_any() {
                    *ty = ValueType::union(ty.clone(), ValueType::Nil);
                }
            }
        }
    }

    /// The parameters among `params` whose function runs on without them: it gives them
    /// a default (`width or 10`, `if not width then width = 10 end`) or looks whether
    /// they are there (`if callback then`, `row and row.id`, `name ~= nil`). Not by a
    /// condition that must hold (`assert(row)`, `if not row then error() end`).
    fn nil_tested_params(&self, params: &HashSet<SymbolIndex>) -> NilTested {
        let mut walk = ConditionWalk { analysis: self, params, tested: NilTested::default(), seen: HashSet::default() };
        walk.tested.for_nil.extend(params.intersection(&self.nil_defaulted_symbols));
        for &(condition, holds) in &self.required_conditions {
            walk.required(condition, holds);
        }
        for site in &self.ir.condition_sites {
            walk.condition(site.expr_id);
        }
        for (id, expr) in self.ir.exprs.iter().enumerate() {
            match expr {
                Expr::BinaryOp { op: Operator::Or, lhs, .. } if !walk.seen.contains(&ExprId(id)) => match walk.param(*lhs) {
                    Some(sym) => { walk.tested.for_nil.insert(sym); }
                    None => walk.condition(*lhs),
                },
                Expr::BinaryOp { op: Operator::And, lhs, .. } if !walk.seen.contains(&ExprId(id)) => walk.condition(*lhs),
                Expr::BinaryOp { op: Operator::Equals | Operator::NotEquals, .. } => walk.condition(ExprId(id)),
                _ => {}
            }
        }
        walk.tested
    }

    /// The `@param` the parameter `param` at `pos` of a method of `class` takes from
    /// the methods it overrides: the nearest of them to declare the parameter at that
    /// position decides, and only one of the same name. `None` too where that
    /// method's overloads take another type there, and where the class itself declares
    /// the parameter (not where another definition of the method, one for another
    /// client, inherited it). The `@generic`s the type names are added to `generics`.
    fn inherited_param(
        &mut self,
        class: TableIndex,
        overridden: &[Overridden],
        pos: usize,
        param: &str,
        generics: &mut Vec<(String, Option<String>)>,
    ) -> Option<InheritedParam> {
        let &Overridden { class: owner, func: func_idx } = overridden.iter()
            .find(|m| self.ir.param_annotation(self.func(m.func), pos).is_some()
                && !(m.class == class && self.ir.param_is_inherited(m.func, pos)))?;
        if owner == class { return None; }
        let func = self.func(func_idx);
        let declared = self.ir.param_name(func, pos)?;
        if declared == "self" || !same_param(declared, param) { return None; }
        let omitted = self.overloads_omit(func_idx, pos)?;
        let annotation = self.ir.param_annotation(func, pos)?.clone();
        let optional = func.param_optional.get(pos).copied().unwrap_or(false)
            || (omitted && !annotation_type_is_nullable(&annotation));
        // A type naming the method's own generics comes with them, unless the
        // overriding method has one of the name already.
        let owner_params = &self.table(owner).class_type_params;
        let named: Vec<(String, Option<String>)> = func.generic_constraints_raw.iter()
            .filter(|(name, _)| !owner_params.contains(name)
                && annotation_type_references_type_params(&annotation, std::slice::from_ref(name)))
            .cloned()
            .collect();
        let taken = |generic: &(String, Option<String>)| self.table(class).class_type_params.contains(&generic.0)
            || generics.iter().any(|g| g.0 == generic.0 && g.1 != generic.1);
        if named.iter().any(taken) { return None; }
        let annotation = self.annotation_through_parents(class, owner, annotation)?;
        for generic in named {
            if !generics.contains(&generic) { generics.push(generic); }
        }
        Some(InheritedParam { pos, annotation, optional })
    }

    /// Whether an `@overload` of `func_idx` lets a call leave out the parameter at
    /// `pos`; `None` when one takes a type there that the declared one doesn't cover, so
    /// neither type is what a call may pass.
    fn overloads_omit(&self, func_idx: FunctionIndex, pos: usize) -> Option<bool> {
        let func = self.func(func_idx);
        if pos == func.args.len() { return Some(false); }
        let decl = self.ir.param_decl_version(func, pos)?;
        // Resolution hasn't run: a parameter of this file's holds its `@param`'s type
        // in its source.
        let declared = decl.resolved_type.as_ref().or_else(|| match self.ir.expr(decl.type_source?) {
            Expr::Literal(ty) => Some(ty),
            _ => None,
        });
        let mut omitted = false;
        for overload in func.overloads.iter().filter(|o| !o.is_return_only) {
            let params = &overload.params[usize::from(overload.params.first().is_some_and(|p| p.name == "self"))..];
            let Some(param) = params.get(pos - usize::from(self.ir.takes_self(func))) else {
                omitted |= !overload.is_vararg;
                continue;
            };
            omitted |= param.optional;
            if let Some(declared) = declared
                && !param.typ.as_ref().is_some_and(|taken| self.type_covers(declared, &taken.strip_nil()))
            {
                return None;
            }
        }
        Some(omitted)
    }

    /// Whether every value of `taken` is one of `declared`. Assignability alone would
    /// have a plain `table` covered by `number[]`, a `string` by `"a" | "b"` and `any`
    /// by all: it doesn't reject a value for being typed loosely.
    fn type_covers(&self, declared: &ValueType, taken: &ValueType) -> bool {
        let members = |ty: &ValueType| match ty.strip_opaque() {
            ValueType::Union(members) => members.iter().map(|m| m.strip_opaque().clone()).collect(),
            ty => vec![ty.clone()],
        };
        let all = members(declared);
        all.contains(&ValueType::Any) || members(taken).iter().all(|ty| match ty {
            ValueType::Any | ValueType::String(None) | ValueType::Number | ValueType::Boolean(None)
            | ValueType::Table(None) | ValueType::Function(None) => all.contains(ty),
            _ => ty.is_assignable_to(declared) || self.is_table_subtype(ty, declared),
        })
    }

    /// `annotation`, written on a method of `owner`, as one on a method of its
    /// descendant `class` would write it: `owner`'s type parameters replaced by what
    /// the inheritance gives them (`---@class FramePool: Pool<Frame>`). `None` when it
    /// gives one none, or none an annotation can name.
    fn annotation_through_parents(&mut self, class: TableIndex, owner: TableIndex, annotation: AnnotationType) -> Option<AnnotationType> {
        let params = self.table(owner).class_type_params.clone();
        if !annotation_type_references_type_params(&annotation, &params) {
            return Some(annotation);
        }
        let own_args: Vec<ValueType> = self.table(class).class_type_params.iter()
            .map(|p| ValueType::TypeVariable(p.clone()))
            .collect();
        let bindings = self.class_param_bindings(class, &own_args).into_iter()
            .find_map(|(t, bindings)| (self.ir.canonical_class(t) == owner).then_some(bindings))?;
        let args = params.iter()
            .map(|p| {
                if annotation_type_references_type_params(&annotation, std::slice::from_ref(p)) {
                    self.annotation_naming(bindings.get(p)?)
                } else {
                    Some(AnnotationType::Simple(p.clone()))
                }
            })
            .collect::<Option<Vec<_>>>()?;
        Some(crate::annotations::substitute_alias_type_params(&annotation, &params, &args))
    }

    /// The annotation that names `ty`; `None` for a type without one (an anonymous
    /// table, a function).
    fn annotation_naming(&self, ty: &ValueType) -> Option<AnnotationType> {
        let named = |ty: &ValueType| match ty {
            ValueType::TypeVariable(name) => Some(AnnotationType::Simple(name.clone())),
            _ => value_type_to_name(ty, &self.ir).map(AnnotationType::Simple),
        };
        match ty {
            ValueType::Union(members) => Some(AnnotationType::Union(members.iter().map(named).collect::<Option<_>>()?)),
            _ => named(ty),
        }
    }
}
