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

    /// Whether `ty`, as an annotation wrote it, names `generic`: in an array, shape or
    /// `fun()` too, not in the members of a class, which have generics of their own.
    fn type_names_generic(&self, ty: &ValueType, generic: &str) -> bool {
        let names = |ty: &ValueType| ensure_sufficient_stack(|| self.type_names_generic(ty, generic));
        match ty {
            ValueType::TypeVariable(name) => type_variable_mentions(name, generic),
            ValueType::Union(types) | ValueType::Intersection(types) => types.iter().any(names),
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => names(inner),
            ValueType::Table(Some(idx)) => {
                let table = self.table(*idx);
                table.class_name.is_none() && (table.key_type.iter().chain(&table.value_type).any(names)
                    || table.fields.values().filter_map(|field| field.annotation.as_ref()).any(names))
            }
            ValueType::Function(Some(idx)) => {
                let func = self.func(*idx);
                (0..func.args.len()).filter_map(|i| self.param_decl_type(func, i)).any(names)
                    || func.return_annotations.iter().any(names)
            }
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
    /// (false, string)`) as a call binding `subs` and passing `keys` returns them: one
    /// ending in a value per key ends in the keys' values.
    pub(super) fn call_cases(&mut self, func_idx: FunctionIndex, keys: Option<&KeyArguments>, subs: &HashMap<String, ValueType>) -> Vec<ResolvedOverload> {
        let mut cases: Vec<ResolvedOverload> = self.ir.func(func_idx).overloads.iter()
            .filter(|o| o.is_return_only)
            .cloned()
            .collect();
        for case in &mut cases {
            case.returns_raw.clear();
            let Some((returns, keys)) = keys.and_then(|keys| Some((self.ir.keyed_case(case, keys)?, keys))) else {
                case.returns = case.returns.iter().map(|ty| self.substitute_call_generics(ty, subs, keys)).collect();
                continue;
            };
            let last = case.returns.len() - 1;
            case.returns = (0..returns.arity(keys) + usize::from(keys.open)).map(|slot| {
                let ty = &case.returns[slot.min(last)];
                match returns.key(keys, slot) {
                    KeyedSlot::Unkeyed => self.substitute_generics_deep(ty, subs),
                    KeyedSlot::Key(key) => {
                        let mut subs = subs.clone();
                        subs.insert(keys.generic.clone(), key);
                        self.substitute_generics_deep(ty, &subs)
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
