//! Indexed access types: `T[K]`, the type of the field of `T` that `K` names.
//!
//! Until a call binds its generics, `T[K]` is a type variable of its own
//! ([`ValueType::indexed_access`]), resolved where the bindings are substituted, so
//! it can stand anywhere in a type: `T[K]?`, `T[K][]`, `fun(): number, T[K]`.
//!
//! A `K: keyof T` declared by `---@param ... K` takes any number of keys
//! ([`KeyArguments`]). Used once, `K` is any of them. A variadic return over it
//! (`...T[K]`), of the function or of a function it returns, is one value per key.

use super::*;
use crate::annotations::{AnnotationType, parse_keyof_constraint};
use crate::pre_globals::annotation_type_references_type_params;
use crate::syntax::stack::ensure_sufficient_stack;

/// The key a return slot of a call takes ([`key_for_slot`]).
pub(super) enum KeyedSlot {
    /// None in particular: the slot isn't one of a value per key.
    Unkeyed,
    Key(ValueType),
    /// The slot is past the values the call's keys give.
    PastLast,
}

/// What a call says of the types it returns, besides what it binds the generics to.
#[derive(Clone, Copy, Default)]
pub(super) struct ReturnContext<'c> {
    /// The keys it passes: a function it returns gives a value for each
    /// (`fun(): number, ...T[K]`).
    pub(super) keys: Option<&'c KeyArguments>,
    /// The generics it leaves unbound (`CallResolution::unbound_generics`).
    unbound: &'c [String],
    /// Inside another type, where a `T[K]` of an unbound generic is `any`. One that is
    /// the value returned stays, for the call to have no type.
    nested: bool,
}

impl<'c> ReturnContext<'c> {
    pub(super) fn new(keys: Option<&'c KeyArguments>, unbound: &'c [String]) -> Self {
        ReturnContext { keys, unbound, nested: false }
    }

    pub(super) fn nested(self) -> Self {
        ReturnContext { nested: true, ..self }
    }

    pub(super) fn is_nested(self) -> bool {
        self.nested
    }

    /// For the type a key is bound in already.
    pub(super) fn without_keys(self) -> Self {
        ReturnContext { keys: None, ..self }
    }

    /// `any` for a nested `T[K]` nothing will bind: of an unbound generic, or of a bound
    /// `T` by a `K` that isn't the callee's (`subs` doesn't type it).
    pub(super) fn unbound_access(self, name: &str, subs: &HashMap<String, ValueType>) -> Option<ValueType> {
        let (base, _) = split_indexed_access(name)?;
        (self.nested && (subs.contains_key(base) || self.names_unbound_access(name))).then_some(ValueType::Any)
    }

    /// Whether `ty` is itself such a `T[K]`, not only a type with one inside.
    pub(super) fn is_unbound_access(self, ty: &ValueType) -> bool {
        match ty {
            ValueType::TypeVariable(name) => self.names_unbound_access(name),
            ValueType::Union(types) | ValueType::Intersection(types) => {
                types.iter().any(|ty| ensure_sufficient_stack(|| self.is_unbound_access(ty)))
            }
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => {
                ensure_sufficient_stack(|| self.is_unbound_access(inner))
            }
            _ => false,
        }
    }

    /// Whether the type variable `name` is a `T[K]` of an unbound generic.
    pub(super) fn names_unbound_access(self, name: &str) -> bool {
        split_indexed_access(name).is_some()
            && self.unbound.iter().any(|generic| type_variable_mentions(name, generic))
    }
}

/// A list of returns ending in a value per key (`...T[K]`), by which of its slots name
/// the generic: the variadic last one, and any before it, each of which takes a key
/// first (`---@return T[K], ...T[K]`).
struct KeyedReturns {
    named: Vec<bool>,
}

impl KeyedReturns {
    /// `None` for a list whose last slot isn't variadic (`variadic`) over the generic.
    fn new(named: Vec<bool>, variadic: bool) -> Option<Self> {
        (variadic && named.last() == Some(&true)).then_some(KeyedReturns { named })
    }

    /// The returns `returns` declares, naming `generic`.
    fn declared(returns: &[AnnotationType], variadic: bool, generic: &str) -> Option<Self> {
        let generic = [generic.to_string()];
        Self::new(returns.iter().map(|at| annotation_type_references_type_params(at, &generic)).collect(), variadic)
    }

    fn key(&self, keys: &KeyArguments, slot: usize) -> KeyedSlot {
        let last = self.named.len() - 1;
        if self.named.get(slot) == Some(&false) {
            return KeyedSlot::Unkeyed;
        }
        let before = self.named[..slot.min(last)].iter().filter(|named| **named).count();
        match keys.keys.get(before + slot.saturating_sub(last)) {
            Some((_, key)) => KeyedSlot::Key(key.clone()),
            None if keys.open => KeyedSlot::Key(ValueType::Any),
            None => KeyedSlot::PastLast,
        }
    }

    /// How many values a call passing `keys` returns, not counting those of
    /// `KeyArguments::open`.
    fn arity(&self, keys: &KeyArguments) -> usize {
        let last = self.named.len() - 1;
        let before = self.named[..last].iter().filter(|named| **named).count();
        last + keys.keys.len().saturating_sub(before)
    }
}

/// The key slot `slot` of a call takes, where the callee declares `returns`
/// (`variadic`: the last one is).
pub(super) fn key_for_slot(keys: &KeyArguments, returns: &[AnnotationType], variadic: bool, slot: usize) -> KeyedSlot {
    KeyedReturns::declared(returns, variadic, &keys.generic)
        .map_or(KeyedSlot::Unkeyed, |returns| returns.key(keys, slot))
}

/// How many values a call passing `keys` returns where the callee declares
/// `returns`, not counting those of `KeyArguments::open`. `None` when it returns none
/// per key.
pub(super) fn keyed_return_arity(keys: &KeyArguments, returns: &[AnnotationType], variadic: bool) -> Option<usize> {
    KeyedReturns::declared(returns, variadic, &keys.generic).map(|returns| returns.arity(keys))
}

/// `base[key]`, with `field` giving the type a read of a field of a value has: the
/// type of the field `key` names, or of any it may name. `any` where that isn't known,
/// a key that is no field included. One generic indexed by another stays an indexed
/// access: a generic function's call to another, whose own callers bind them.
fn indexed_type(base: &ValueType, key: &ValueType, field: &mut dyn FnMut(&ValueType, &str) -> Option<ValueType>) -> ValueType {
    if let ValueType::TypeVariable(base) = base && split_indexed_access(base).is_none() {
        return match key {
            ValueType::TypeVariable(key) => ValueType::indexed_access(base, key),
            ValueType::String(Some(name)) => ValueType::indexed_access(base, &format!("\"{name}\"")),
            _ => ValueType::Any,
        };
    }
    match key {
        ValueType::String(Some(name)) => field(base, name).unwrap_or(ValueType::Any),
        ValueType::Union(keys) if !keys.is_empty() => {
            ValueType::make_union(keys.iter().map(|key| indexed_type(base, key, field)).collect())
        }
        // Reading a table at `nil` gives `nil`: a key left out.
        ValueType::Nil => ValueType::Nil,
        _ => ValueType::Any,
    }
}

/// Whether `generic` is declared `keyof` a type by `func`.
pub(super) fn is_keyof_generic(func: &Function, generic: &str) -> bool {
    func.generic_constraints_raw.iter()
        .any(|(name, constraint)| name == generic && constraint.as_deref().and_then(parse_keyof_constraint).is_some())
}

impl Ir {
    /// The type a `keyof` generic is bound to by the argument `arg` of type `ty`: a
    /// string written out there is the key it names.
    pub(super) fn key_argument_type(&self, mut arg: ExprId, ty: ValueType) -> ValueType {
        while let Expr::Grouped(inner) = self.expr(arg) {
            arg = *inner;
        }
        match self.string_literals.get(&arg) {
            Some(literal) if ty == ValueType::String(None) => ValueType::String(Some(literal.clone())),
            _ => ty,
        }
    }

    /// Whether `ty`, as an annotation wrote it, names `generic`.
    fn type_names_generic(&self, ty: &ValueType, generic: &str) -> bool {
        self.names_type_variable(ty, &|name| type_variable_mentions(name, generic))
    }

    /// Whether `ty`, as an annotation wrote it, names a type variable `is` picks: in an
    /// array, shape or `fun()` too, not in the members of a class, which have generics
    /// of their own.
    pub(super) fn names_type_variable(&self, ty: &ValueType, is: &dyn Fn(&str) -> bool) -> bool {
        self.names_type_variable_within(ty, is, &mut HashSet::default(), &mut HashSet::default())
    }

    fn names_type_variable_within(
        &self,
        ty: &ValueType,
        is: &dyn Fn(&str) -> bool,
        tables: &mut HashSet<TableIndex>,
        functions: &mut HashSet<FunctionIndex>,
    ) -> bool {
        let seen = match ty {
            ValueType::Table(Some(idx)) => !tables.insert(*idx),
            ValueType::Function(Some(idx)) => !functions.insert(*idx),
            _ => false,
        };
        if seen {
            return false;
        }
        let mut names = |ty: &ValueType| ensure_sufficient_stack(|| self.names_type_variable_within(ty, is, tables, functions));
        match ty {
            ValueType::TypeVariable(name) => is(name),
            ValueType::Union(types) | ValueType::Intersection(types) => types.iter().any(&mut names),
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => names(inner),
            ValueType::Table(Some(idx)) => {
                let table = self.table(*idx);
                table.instance_of.as_ref().is_some_and(|instance| instance.type_args.iter().any(&mut names))
                    || table.class_name.is_none() && (table.key_type.iter().chain(&table.value_type).any(&mut names)
                    || table.fields.values().filter_map(|field| field.annotation.as_ref()).any(names))
            }
            ValueType::Function(Some(idx)) => {
                let func = self.func(*idx);
                // One declaring generics (a function defined, not a `fun()` type) names its own.
                func.generic_constraints_raw.is_empty()
                    && ((0..func.args.len()).filter_map(|i| self.param_decl_type(func, i)).any(&mut names)
                        || func.return_annotations.iter().any(names))
            }
            ValueType::FunctionSig(shape) => shape.params.iter().map(|param| &param.ty).chain(&shape.returns).any(names),
            _ => false,
        }
    }

    /// The returns of `case` where it ends in a value per key.
    fn keyed_case(&self, case: &ResolvedOverload, keys: &KeyArguments) -> Option<KeyedReturns> {
        let named = case.returns.iter().map(|ty| self.type_names_generic(ty, &keys.generic)).collect();
        KeyedReturns::new(named, case.has_vararg_tail)
    }

    /// How many values a call to `func` passing `keys` returns, one standing for those
    /// of `KeyArguments::open`: the most any case of a tuple-union gives. `None` when it
    /// returns none per key.
    pub(super) fn keyed_call_arity(&self, func: &Function, keys: &KeyArguments) -> Option<usize> {
        let cases: Vec<&ResolvedOverload> = func.overloads.iter().filter(|o| o.is_return_only).collect();
        let open = usize::from(keys.open);
        if cases.is_empty() {
            return keyed_return_arity(keys, &func.return_annotations_raw, func.has_vararg_return).map(|arity| arity + open);
        }
        let keyed: Vec<Option<usize>> = cases.iter()
            .map(|case| self.keyed_case(case, keys).map(|returns| returns.arity(keys) + open))
            .collect();
        keyed.iter().any(Option::is_some).then(|| {
            cases.iter().zip(keyed).map(|(case, arity)| arity.unwrap_or(case.returns.len())).max().unwrap_or(0)
        })
    }

    /// Whether `slot` of a function returning the case `case` is one of the values its
    /// variadic end gives, or a call passing `keys` gives it the value of a key: the
    /// slots the columns of a tuple-union (`Function::return_annotations`) don't type.
    pub(super) fn case_types_slot(&self, case: &ResolvedOverload, keys: Option<&KeyArguments>, slot: usize) -> bool {
        case.has_vararg_tail && (slot >= case.returns.len()
            || keys.is_some_and(|keys| self.keyed_case(case, keys).is_some_and(|returns| !matches!(returns.key(keys, slot), KeyedSlot::Unkeyed))))
    }
}

impl Analysis<'_> {
    /// The generics of `func_idx` that the call `call` of it, through `callee`, leaves
    /// unbound: those `subs` doesn't bind. Not one that a receiver in a generic class or
    /// function has open there (`self` in a method of `Query<T>`): its callers bind it.
    pub(super) fn unbound_generics(&mut self, func_idx: FunctionIndex, callee: ExprId, call: ExprId, subs: &HashMap<String, ValueType>) -> Vec<String> {
        let mut unbound: Vec<String> = self.ir.func(func_idx).generic_constraints_raw.iter()
            .map(|(name, _)| name)
            .filter(|name| !subs.contains_key(*name))
            .cloned()
            .collect();
        if unbound.is_empty() {
            return unbound;
        }
        let Expr::FunctionCall { args, call_range: (start, _), is_method_call, .. } = self.expr(call) else { return unbound };
        let start = *start;
        // What may have them open, by the parameter taking it: the receiver, or for
        // `Query.List(self, key)` an argument.
        let is_method_call = *is_method_call;
        let sources = match self.expr(callee) {
            Expr::FieldAccess { table, .. } if is_method_call => vec![*table],
            _ => args.clone(),
        };
        let mut open: Vec<String> = Vec::new();
        if !is_method_call {
            // A callable table's own params.
            open.extend(self.open_type_args(callee).iter().filter_map(|arg| self.open_generic(arg, start)));
        }
        let annotations = self.ir.func(func_idx).param_annotations.clone();
        for (source, annotation) in sources.into_iter().zip(&annotations) {
            let AnnotationType::Parameterized(class, params) = annotation else { continue };
            let args = self.open_type_args_as(source, class);
            open.extend(params.iter().zip(&args).filter_map(|(param, arg)| match param {
                AnnotationType::Simple(name) => self.open_generic(arg, start).map(|_| name.clone()),
                _ => None,
            }));
        }
        unbound.retain(|name| !open.contains(name));
        unbound
    }

    /// The name of `ty` where it is a generic of a function or class around `offset`.
    fn open_generic(&self, ty: &ValueType, offset: u32) -> Option<String> {
        match ty {
            ValueType::TypeVariable(name) if self.ir.names_enclosing_generic(ty, offset) => Some(name.clone()),
            _ => None,
        }
    }

    /// [`Self::open_type_args`] as the params of `class`, which the class of the value may
    /// inherit (`---@class Sorted<R> : Query<R>`).
    fn open_type_args_as(&mut self, expr: ExprId, class: &str) -> Vec<ValueType> {
        let type_args = self.open_type_args(expr);
        if type_args.is_empty() {
            return type_args;
        }
        let Some(ValueType::Table(Some(idx))) = self.resolve_expr(expr).map(|ty| ty.strip_nil()) else { return type_args };
        for (table, bindings) in self.class_param_bindings(idx, &type_args) {
            let info = self.table(table);
            if info.class_name.as_deref() == Some(class) {
                return info.class_type_params.iter()
                    .map(|param| bindings.get(param).cloned().unwrap_or(ValueType::Any))
                    .collect();
            }
        }
        Vec::new()
    }

    /// The type args of the value of `expr`, where that is the `self` of a method of a
    /// generic class (itself, a copy, what a `---@return self` on it gives) the class's
    /// own params, which `get_expr_type_args` leaves out.
    fn open_type_args(&mut self, mut expr: ExprId) -> Vec<ValueType> {
        let mut seen: HashSet<ExprId> = HashSet::default();
        while seen.insert(expr) {
            let type_args = self.get_expr_type_args(expr);
            if !type_args.is_empty() {
                return type_args;
            }
            let source = match self.expr(expr) {
                Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner) => Some(*inner),
                Expr::AssignNarrow { inner, .. } => Some(*inner),
                Expr::SymbolRef(sym, version) => {
                    if let Some(params) = self.self_class_params(*sym) {
                        return params;
                    }
                    self.sym(*sym).versions.get(*version).and_then(|version| version.type_source)
                }
                Expr::FunctionCall { func, is_method_call: true, .. } => {
                    let returns_self = self.ir.call_resolutions.get(&expr).is_some_and(|resolution| {
                        let func = self.func(resolution.func_idx);
                        func.returns_self && func.returns_self_type_args.is_none()
                    });
                    match self.expr(*func) {
                        Expr::FieldAccess { table, .. } if returns_self => Some(*table),
                        _ => None,
                    }
                }
                _ => None,
            };
            let Some(source) = source else { break };
            expr = source;
        }
        Vec::new()
    }

    /// The type params of the class whose method `sym` is the `self` of.
    fn self_class_params(&self, sym: SymbolIndex) -> Option<Vec<ValueType>> {
        if !matches!(&self.sym(sym).id, SymbolIdentifier::Name(name) if name == "self") {
            return None;
        }
        let (_, method) = self.ir.local_functions().find(|(_, func)| func.args.first() == Some(&sym))?;
        let AnnotationType::Parameterized(_, params) = method.param_annotations.first()? else { return None };
        Some(params.iter()
            .filter_map(|param| match param {
                AnnotationType::Simple(name) => Some(ValueType::TypeVariable(name.clone())),
                _ => None,
            })
            .collect())
    }

    /// Whether the calls that waited for a type (`variadic_waiting_calls`) are done
    /// waiting: what still has none is `any`.
    pub(super) fn call_arguments_settled(&self) -> bool {
        self.variadic_settled || self.ir.stand_ins_settled
    }

    /// The type of the type variable `name` where it is an indexed access `T[K]`
    /// whose `T` and `K` `subs` binds, as a read of the field gives it. One of a field
    /// with no type yet, or that a deferred write may still add, sets
    /// `indexed_access_waits`.
    pub(super) fn indexed_access_type(&mut self, name: &str, subs: &HashMap<String, ValueType>) -> Option<ValueType> {
        let (base, key) = split_indexed_access(name)?;
        let base = subs.get(base)?;
        let key = match subs.get(key) {
            Some(key) => key.clone(),
            // A key that isn't a generic is written out: `T["name"]`, an alias of names.
            None => {
                let generics: Vec<(String, Option<String>)> = subs.keys().map(|name| (name.clone(), None)).collect();
                let key = self.resolve_annotation_type_mut_gen(&crate::annotations::parse_type(key), &generics)?;
                self.substitute_generics_deep(&key, subs)
            }
        };
        Some(indexed_type(base, &key, &mut |base, name| {
            let ty = self.resolve_field_of(base.clone(), name);
            self.indexed_access_waits |= ty.is_none() && !self.call_arguments_settled();
            ty
        }))
    }

    /// What `substitute` gives, and whether a `T[K]` in it has no final type yet
    /// (`indexed_access_waits`).
    pub(super) fn noting_indexed_waits<R>(&mut self, substitute: impl FnOnce(&mut Self) -> R) -> (R, bool) {
        // Typing a field may resolve another call, which notes its own.
        let outer = std::mem::take(&mut self.indexed_access_waits);
        let result = substitute(self);
        (result, std::mem::replace(&mut self.indexed_access_waits, outer))
    }

    /// The cases of the tuple-union `@return` of `func_idx` (`(true, ...T[K]) |
    /// (false, string)`) as a call binding `subs` returns them: one
    /// ending in a value per key ends in the keys' values.
    pub(super) fn call_cases(&mut self, func_idx: FunctionIndex, context: ReturnContext, subs: &HashMap<String, ValueType>) -> Vec<ResolvedOverload> {
        // A case is a type with the values in it.
        let context = context.nested();
        let unkeyed = context.without_keys();
        let mut cases: Vec<ResolvedOverload> = self.ir.func(func_idx).overloads.iter()
            .filter(|o| o.is_return_only)
            .cloned()
            .collect();
        for case in &mut cases {
            case.returns_raw.clear();
            let Some((returns, keys)) = context.keys.and_then(|keys| Some((self.ir.keyed_case(case, keys)?, keys))) else {
                case.returns = case.returns.iter().map(|ty| self.substitute_call_generics(ty, subs, context)).collect();
                continue;
            };
            let last = case.returns.len() - 1;
            case.returns = (0..returns.arity(keys) + usize::from(keys.open)).map(|slot| {
                let ty = &case.returns[slot.min(last)];
                match returns.key(keys, slot) {
                    KeyedSlot::Unkeyed => self.substitute_call_generics(ty, subs, unkeyed),
                    KeyedSlot::Key(key) => {
                        let mut subs = subs.clone();
                        subs.insert(keys.generic.clone(), key);
                        self.substitute_call_generics(ty, &subs, unkeyed)
                    }
                    KeyedSlot::PastLast => ValueType::Nil,
                }
            }).collect();
            case.has_vararg_tail = keys.open;
        }
        cases
    }

    /// The keys a call to `func_idx` passes for the `K: keyof T` its `---@param ... K`
    /// declares, and whether one has no type yet. An argument for a named parameter
    /// typed `K` is a key too. `None` where no `...` is declared so.
    pub(super) fn call_key_arguments(&mut self, func_idx: FunctionIndex, args: &[ExprId], self_offset: usize) -> Option<(KeyArguments, bool)> {
        let func = self.ir.func(func_idx);
        let Some(AnnotationType::Simple(generic)) = &func.vararg_annotation else { return None };
        if !is_keyof_generic(func, generic) {
            return None;
        }
        let generic = generic.clone();
        let named = func.args.len().saturating_sub(self_offset);
        let mut keys = KeyArguments { generic, keys: Vec::new(), open: false };
        let mut untyped = false;
        for (i, &arg) in args.iter().enumerate() {
            // An optional one (`---@param key? K`) is `K | nil`.
            let is_key = i >= named || matches!(
                self.ir.param_decl_type(self.ir.func(func_idx), i + self_offset).map(ValueType::strip_nil),
                Some(ValueType::TypeVariable(name)) if name == keys.generic
            );
            let is_vararg = matches!(self.ir.expr(arg), Expr::VarArgs(..));
            if i + 1 == args.len() {
                keys.open = is_vararg || matches!(self.ir.expr(arg), Expr::FunctionCall { .. });
            }
            // A `...` passes any number of values, none included; what they are is
            // unknown.
            if !is_key || (is_vararg && keys.open) {
                continue;
            }
            let ty = self.resolve_expr(arg);
            untyped |= ty.is_none();
            keys.keys.push((i, ty.map_or(ValueType::Any, |ty| self.ir.key_argument_type(arg, ty))));
        }
        Some((keys, untyped))
    }
}

impl AnalysisResult {
    /// [`Analysis::indexed_access_type`], for display.
    pub(super) fn indexed_access_type(&self, name: &str, subs: &HashMap<String, ValueType>) -> Option<ValueType> {
        let (base, key) = split_indexed_access(name)?;
        let base = subs.get(base)?;
        let key = subs.get(key).cloned().or_else(|| {
            crate::annotations::resolve_annotation_type(&crate::annotations::parse_type(key), &[], &self.ir.classes, &self.ir.aliases)
        })?;
        Some(indexed_type(base, &key, &mut |base, name| self.field_type_of(base.clone(), name)))
    }
}
