//! Function literals written where a type declares a function: `view.onClick =
//! function(row) end` with `---@field onClick fun(row: Row)`, an entry of such a table's
//! constructor, an element of a declared list or map, a `---@type fun(...)` local, a
//! declared return value. An unannotated parameter takes the type the declaration gives
//! its position. Function literals passed to calls are typed as the call resolves
//! (`propagate_inline_callback_params`).

use super::Analysis;
use crate::annotations::AnnotationType;
use crate::ast::Operator;
use crate::collections::HashMap;
use crate::types::*;

/// A function written to a field whose table may only be known once types resolve.
#[derive(Debug, Clone)]
pub struct FunctionWrite {
    pub table: ExprId,
    /// `None` for an element (`t[i] = function() end`).
    pub field: Option<String>,
    pub value: ExprId,
}

/// A value and the type its place declares, with the args of its class's params.
struct DeclaredValue {
    value: ExprId,
    declared: ValueType,
    type_args: Vec<ValueType>,
    /// The type of the object whose field it is written to.
    receiver: Option<ValueType>,
}

/// The one function type in `ty`, optional or not. `None` for a union of several, which
/// don't say which one a function written there is.
pub(super) fn declared_function(ty: &ValueType) -> Option<FunctionIndex> {
    match ty {
        ValueType::Function(Some(func)) => Some(*func),
        ValueType::Union(members) => {
            let mut functions = members.iter().filter(|m| matches!(m, ValueType::Function(_) | ValueType::FunctionSig(_)));
            match (functions.next(), functions.next()) {
                (Some(ValueType::Function(Some(func))), None) => Some(*func),
                _ => None,
            }
        }
        _ => None,
    }
}

impl Analysis<'_> {
    /// Type the untyped parameters of the function literals written where a type
    /// declares a function. Whether any was typed.
    pub(super) fn type_declared_function_params(&mut self) -> bool {
        let mut progress = false;
        for declared in self.declared_values() {
            progress |= self.type_declared_value(declared);
        }
        progress
    }

    /// The values the file writes where a type is declared, that are or hold a function
    /// literal.
    fn declared_values(&mut self) -> Vec<DeclaredValue> {
        let mut values = Vec::new();
        // A local's `---@type`, and that of an assignment to an undeclared name.
        let declared = self.ir.symbol_type_annotations.iter()
            .map(|(&sym, ty)| (sym, 0..self.ir.symbols[sym.val()].versions.len(), ty));
        let written = self.ir.undeclared_written_types().map(|(sym, version, ty)| (sym, version..version + 1, ty));
        for (sym, versions, ty) in declared.chain(written) {
            for version in versions {
                let ver = &self.ir.symbols[sym.val()].versions[version];
                if let Some(value) = ver.original_type_source.or(ver.type_source)
                    && self.may_hold_function_literal(value)
                {
                    let type_args = self.ir.version_type_args(sym, version, &self.call_type_args).cloned().unwrap_or_default();
                    values.push(DeclaredValue { value, declared: ty.clone(), type_args, receiver: None });
                }
            }
        }
        let mut returned_args = Vec::new();
        for func in &self.ir.functions {
            if func.return_annotations.is_empty() { continue; }
            for &ret in &func.rets {
                let sym = self.sym(ret);
                let SymbolIdentifier::FunctionRet(_, slot) = sym.id else { continue };
                let Some(declared) = func.return_annotations.get(slot) else { continue };
                let raw = func.return_annotations_raw.get(slot).filter(|raw| raw.parameterized().is_some());
                for value in sym.versions.iter().filter_map(|ver| ver.original_type_source.or(ver.type_source)) {
                    if !self.may_hold_function_literal(value) { continue; }
                    if let Some(args) = raw.and_then(|raw| self.ir.class_type_arg_anns(raw, self.annotation_names_ext_first)) {
                        returned_args.push((values.len(), args, func.generic_constraints_raw.clone()));
                    }
                    values.push(DeclaredValue { value, declared: declared.clone(), type_args: Vec::new(), receiver: None });
                }
            }
        }
        for (at, args, generics) in returned_args {
            values[at].type_args = args.iter().filter_map(|arg| self.resolve_nested_annotation(arg, &generics)).collect();
        }
        // A table literal passed to a call.
        for arg in self.ir.call_resolutions.values().flat_map(|call| &call.expected_args) {
            if let Some(declared) = &arg.expected_type
                && !matches!(self.ir.expr(arg.arg_expr), Expr::FunctionDef(_))
                && self.may_hold_function_literal(arg.arg_expr)
            {
                let type_args = match arg.expected_parameterized.classes.as_slice() {
                    [(_, args)] => args.clone(),
                    _ => Vec::new(),
                };
                values.push(DeclaredValue { value: arg.arg_expr, declared: declared.clone(), type_args, receiver: None });
            }
        }
        for fa in &self.ir.field_assignments {
            if !self.may_hold_function_literal(fa.actual_expr) { continue; }
            let held = if self.ir.is_call_object(fa.table_idx) {
                self.ir.declared_field(fa.table_idx, &fa.field_name)
            } else {
                self.ir.get_field(fa.table_idx, &fa.field_name)
            };
            // A function defined where one is always declared is what it describes, and its
            // parameters stay as written; one assigned there is among the writes below.
            if let Some(fi) = held
                && !fi.scan_inferred()
                && let Some(declared) = &fi.annotation
                && (!fa.is_method_def || fi.lateinit || declared.contains_nil())
            {
                values.push(DeclaredValue {
                    value: fa.actual_expr,
                    declared: declared.clone(),
                    type_args: Vec::new(),
                    receiver: Some(ValueType::Table(Some(fa.table_idx))),
                });
            }
        }
        let literal_name = |key: ExprId| match self.ir.expr(key) {
            Expr::Literal(ValueType::String(Some(name))) => Some(name.clone()),
            _ => self.ir.string_literals.get(&key).cloned(),
        };
        let writes: Vec<(ExprId, Option<String>, ExprId)> = self.function_writes.iter()
            .map(|write| (write.table, write.field.clone(), write.value))
            .chain(self.ir.element_write_sites.iter().map(|site| (site.table, literal_name(site.key), site.value)))
            .filter(|&(_, _, value)| self.may_hold_function_literal(value))
            .collect();
        for (table, field, value) in writes {
            let Some(ty) = self.resolve_expr(table) else { continue };
            let type_args = self.get_expr_type_args(table);
            if let Some(declared) = self.declared_member(&ty, &type_args, field.as_deref()) {
                let ty = self.with_type_args(table, ty);
                values.push(DeclaredValue { value, declared, type_args: Vec::new(), receiver: Some(ty) });
            }
        }
        values
    }

    /// Whether `value` is a function literal with a parameter (or `...`) still untyped, or a table
    /// literal or `and`/`or` chain that may hold one.
    fn may_hold_function_literal(&self, value: ExprId) -> bool {
        if value.is_external() { return false; }
        match self.ir.expr(self.ir.ungrouped(value)) {
            Expr::FunctionDef(func) => !func.is_external()
                && (self.ir.func(*func).is_vararg && !self.vararg_types.contains_key(&self.ir.func(*func).scope)
                    || (0..self.ir.func(*func).args.len()).any(|pos| self.param_undeclared(*func, pos))),
            Expr::TableConstructor(table) => !table.is_external(),
            Expr::BinaryOp { op: Operator::And | Operator::Or, .. } => true,
            _ => false,
        }
    }

    /// Whether parameter `pos` of `func` is one nothing has typed: no annotation, nor the
    /// call or declaration it was read under before.
    fn param_undeclared(&self, func: FunctionIndex, pos: usize) -> bool {
        let func = self.ir.func(func);
        self.ir.param_decl_version(func, pos).is_some_and(|ver| ver.resolved_type.is_none() && ver.type_source.is_none())
            && func.param_annotations.get(pos).is_none_or(|ann| matches!(ann, AnnotationType::Simple(name) if name.is_empty()))
    }

    /// Type the function literals in a value by what its place declares.
    fn type_declared_value(&mut self, value: DeclaredValue) -> bool {
        let mut progress = false;
        let DeclaredValue { value, declared, type_args, receiver } = value;
        let mut pending = vec![(value, declared, type_args, receiver)];
        while let Some((value, declared, type_args, receiver)) = pending.pop() {
            if value.is_external() { continue; }
            match *self.ir.expr(self.ir.ungrouped(value)) {
                Expr::FunctionDef(func) => progress |= self.type_params_as_declared(func, &declared, receiver.as_ref()),
                Expr::BinaryOp { op: Operator::And, rhs, .. } => pending.push((rhs, declared, type_args, receiver)),
                Expr::BinaryOp { op: Operator::Or, lhs, rhs } => {
                    pending.push((lhs, declared.clone(), type_args.clone(), receiver.clone()));
                    pending.push((rhs, declared, type_args, receiver));
                }
                Expr::TableConstructor(table) if !table.is_external() => {
                    let info = &self.ir.tables[table.val()];
                    let mut entries: Vec<(Option<String>, ExprId)> = info.fields.iter()
                        .map(|(name, fi)| (Some(name.clone()), fi.expr))
                        .collect();
                    entries.sort_unstable_by_key(|&(_, value)| value);
                    entries.extend(info.array_fields.iter().map(|&value| (None, value)));
                    entries.extend(self.ir.bracket_key_fields.get(&table).into_iter().flatten().map(|&(_, value)| (None, value)));
                    entries.retain(|&(_, value)| self.may_hold_function_literal(value));
                    let object = match declared {
                        ValueType::Table(Some(class)) if !type_args.is_empty() && self.table(class).class_type_params.len() == type_args.len() =>
                            self.class_instance(class, type_args.clone()),
                        _ => declared.clone(),
                    };
                    for (name, value) in entries {
                        if let Some(declared) = self.declared_member(&declared, &type_args, name.as_deref()) {
                            pending.push((value, declared, Vec::new(), Some(object.clone())));
                        }
                    }
                }
                _ => {}
            }
        }
        progress
    }

    /// The type a value of type `ty`, with `type_args` for its class's params, declares
    /// for its field `name`, or for its elements: under a name it has no field of, or
    /// under any other key (`None`).
    fn declared_member(&mut self, ty: &ValueType, type_args: &[ValueType], name: Option<&str>) -> Option<ValueType> {
        let (ty, own_args) = self.ir.split_instance(ty.clone());
        let type_args = if own_args.is_empty() { type_args } else { &own_args };
        let members = match ty {
            ValueType::Union(members) | ValueType::Intersection(members) => members,
            single => vec![single],
        };
        members.into_iter().find_map(|member| {
            let ValueType::Table(Some(table)) = member else { return None };
            if let Some(name) = name && let Some(declared) = self.declared_field(table, type_args, name) {
                return Some(declared);
            }
            let info = self.table(table);
            let declares = table.is_external() || info.value_type_annotated || info.class_name.is_some();
            info.value_type.clone().filter(|_| declares)
        })
    }

    /// The type `table`'s class, or the nearest of its ancestors having the field,
    /// declares for its field `name`, with the class's params bound to `type_args`.
    fn declared_field(&mut self, table: TableIndex, type_args: &[ValueType], name: &str) -> Option<ValueType> {
        let mut found: Option<(ExprId, ValueType, HashMap<String, ValueType>)> = None;
        for (holder, subs) in self.class_param_bindings(table, type_args) {
            let replaced = self.ir.replaced_declarations.get(&(holder, name.to_string()));
            let Some(fi) = self.table(holder).fields.get(name) else { continue };
            let expr = replaced.unwrap_or(fi).expr;
            match &mut found {
                // A class holds copies of its ancestors' fields, which name the params of
                // the class declaring them (`field_class_param_subs`).
                Some((first, _, bindings)) if *first == expr => *bindings = subs,
                Some(_) => {}
                None => {
                    let declared = replaced.or(Some(fi).filter(|fi| !fi.scan_inferred()))?.annotation.as_ref()?;
                    found = Some((expr, declared.clone(), subs));
                }
            }
        }
        let Some((_, declared, subs)) = found else {
            let fi = self.ir.get_field(table, name)?;
            return fi.annotation.clone().filter(|_| !fi.scan_inferred());
        };
        Some(if subs.is_empty() { declared } else { self.substitute_generics_deep(&declared, &subs) })
    }

    /// Type the undeclared parameters of the function literal `func` by those of the
    /// function type `declared`. A `self` takes the type of the `receiver` it is written
    /// on, where that inherits the declaration from the class it names. Whether any was
    /// typed.
    pub(super) fn type_params_as_declared(&mut self, func: FunctionIndex, declared: &ValueType, receiver: Option<&ValueType>) -> bool {
        let Some(expected) = declared_function(declared) else { return false };
        if func.is_external() || expected == func { return false; }
        // `function t:f()` declares a `self` the type may not list.
        let first = self.func(expected).args.first().map(|&arg| &self.sym(arg).id);
        let takes_self = matches!(first, Some(SymbolIdentifier::Name(name)) if name == "self");
        let implicit_self = self.ir.param_decl_version(self.ir.func(func), 0).is_some_and(|ver| ver.type_source.is_some());
        if implicit_self && !takes_self { return false; }
        let mut progress = false;
        for pos in 0..self.ir.func(func).args.len() {
            if !self.param_undeclared(func, pos) { continue; }
            let Some(mut ty) = self.ir.param_decl_type(self.ir.func(expected), pos).cloned() else { continue };
            if matches!(ty, ValueType::Any | ValueType::Nil) || self.ir.type_contains_type_variable_deep(&ty) { continue; }
            if pos == 0 && takes_self && let Some(receiver) = receiver
                && let ValueType::Table(Some(own)) = self.ir.split_instance(receiver.clone()).0
                && let ValueType::Table(Some(declaring)) = self.ir.split_instance(ty.clone()).0
                && self.ir.is_subclass_of(own, declaring) && !self.ir.is_subclass_of(declaring, own)
            {
                ty = receiver.clone();
            }
            self.ir.set_param_decl_type(func, pos, ty);
            progress = true;
        }
        progress | self.type_varargs_as_declared(func, expected)
    }

    /// Type the undeclared `...` of the function literal `func` by that of the function
    /// `expected` where it is written. Whether it was typed.
    pub(super) fn type_varargs_as_declared(&mut self, func: FunctionIndex, expected: FunctionIndex) -> bool {
        let declaring = self.func(expected);
        // Without a parameter for each the type names, `...` starts with those.
        if self.ir.func(func).args.len() < declaring.args.len() { return false; }
        let Some(annotation) = declaring.vararg_annotation.clone().filter(|_| declaring.vararg_projection.is_none()) else { return false };
        let generics = declaring.generic_constraints_raw.clone();
        let Some(ty) = self.resolve_nested_annotation(&annotation, &generics) else { return false };
        self.type_varargs(func, ty)
    }

    /// Give the undeclared `...` of the function literal `func` the type `ty`, unless it is
    /// `any`, which says nothing. Whether it was typed.
    pub(super) fn type_varargs(&mut self, func: FunctionIndex, ty: ValueType) -> bool {
        let literal = self.ir.func(func);
        let scope = literal.scope;
        if !literal.is_vararg || matches!(ty, ValueType::Any) || self.vararg_user_annotated_fns.contains(&func) || self.vararg_types.contains_key(&scope)
            || self.ir.type_contains_type_variable_deep(&ty)
        {
            return false;
        }
        self.vararg_types.insert(scope, ty);
        true
    }
}
