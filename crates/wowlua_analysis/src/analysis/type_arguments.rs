//! Whether a generic class's type args are those a parameter or `@return` declares
//! (`Query<Row>`): a class or record matches by its fields, not by its name.

use std::collections::VecDeque;

use super::{collect_class_fields_impl, mismatch_rank, Analysis, AnalysisResult, StructuralMismatchDetail};
use crate::annotations::AnnotationType;
use crate::collections::HashSet;
use crate::syntax::stack::ensure_sufficient_stack;
use crate::types::*;

/// A declared generic class whose type args a value of it doesn't match.
pub struct TypeArgsMismatch {
    pub class: TableIndex,
    pub args: Vec<ValueType>,
    /// The fields the value's type arg lacks or types differently, when that is why.
    pub fields: Vec<StructuralMismatchDetail>,
}

impl Analysis<'_> {
    /// Resolve the type args of the generic classes the file's functions declare to
    /// return (`Ir::returned_class_args`).
    pub(super) fn resolve_returned_class_args(&mut self) {
        let names_args = |raw: &AnnotationType| raw.parameterized().is_some()
            || matches!(raw, AnnotationType::Union(members) if members.iter().any(|m| m.parameterized().is_some()));
        let declared: Vec<_> = self.ir.functions.iter().enumerate()
            .flat_map(|(idx, func)| func.return_annotations_raw.iter().enumerate()
                .filter(|(_, raw)| names_args(raw))
                .map(move |(slot, raw)| ((FunctionIndex(idx), slot), raw.clone(), func.generic_constraints_raw.clone())))
            .collect();
        for (slot, raw, generics) in declared {
            let declared = self.declared_class_args(&raw, &generics);
            if !declared.classes.is_empty() {
                self.ir.returned_class_args.insert(slot, declared);
            }
        }
    }
}

impl AnalysisResult {
    /// How a value of type `actual`, whose class has the type args `actual_args`, fails
    /// to be any of the types `declared` lists. Compares only args known on both sides.
    pub fn type_args_mismatch(
        &self,
        actual: &ValueType,
        actual_args: &[ValueType],
        declared: &DeclaredClassArgs,
    ) -> Option<TypeArgsMismatch> {
        if declared.classes.is_empty() || actual_args.is_empty() {
            return None;
        }
        let actual = actual.strip_nil();
        let ValueType::Table(Some(class)) = actual else { return None };
        if self.table(class).class_type_params.len() != actual_args.len()
            || declared.others.iter().any(|other| self.fits(&actual, other))
        {
            return None;
        }
        let mut mismatch = None;
        for (declared_class, args) in &declared.classes {
            let Some(actual_args) = self.args_as_ancestor(class, actual_args, *declared_class) else { continue };
            if actual_args.len() != args.len() {
                continue;
            }
            let failed = actual_args.iter().zip(args).find_map(|(actual, declared)| self.type_arg_mismatch(actual, declared));
            let fields = failed?;
            mismatch.get_or_insert_with(|| TypeArgsMismatch { class: *declared_class, args: args.clone(), fields });
        }
        mismatch
    }

    /// The type args a `class<args>` has as the `ancestor` it is or inherits, `any` for
    /// one that isn't known: `[string, number]` as a `Pair` for a `Rev<number, string>`
    /// with `---@class Rev<A, B> : Pair<B, A>`. `None` when it isn't an `ancestor`.
    fn args_as_ancestor(&self, class: TableIndex, args: &[ValueType], ancestor: TableIndex) -> Option<Vec<ValueType>> {
        let mut visited: HashSet<TableIndex> = HashSet::default();
        let mut work = VecDeque::from([(class, args.to_vec())]);
        while let Some((class, args)) = work.pop_front() {
            if self.same_class(class, ancestor) {
                return Some(args);
            }
            if !visited.insert(class) {
                continue;
            }
            let table = self.table(class);
            for &parent in &table.parent_classes {
                // The class a table is an instance of is among its parents.
                if self.same_class(parent, class) {
                    work.push_front((parent, args.clone()));
                    continue;
                }
                let bound = table.parent_type_bindings.iter().find(|(idx, _)| self.same_class(*idx, parent));
                let Some((_, bindings)) = bound else {
                    // Tried last: a class may list its parent's parents too, which that
                    // parent says the args of.
                    work.push_back((parent, vec![ValueType::Any; self.table(parent).class_type_params.len()]));
                    continue;
                };
                let parent_args = bindings.iter().map(|binding| match binding {
                    ValueType::TypeVariable(name) => table.class_type_params.iter().position(|param| param == name)
                        .and_then(|at| args.get(at)).cloned().unwrap_or(ValueType::Any),
                    // `Parent<T[]>`: a type made of the class's arg isn't built here.
                    binding if self.ir.names_type_variable(binding, &|_| true) => ValueType::Any,
                    binding => binding.clone(),
                }).collect();
                work.push_front((parent, parent_args));
            }
        }
        None
    }

    fn fits(&self, actual: &ValueType, declared: &ValueType) -> bool {
        actual.is_assignable_to(declared) || self.is_table_subtype(actual, declared)
    }

    /// `None` where the type arg `actual` is a `declared`; else the fields that keep it
    /// from being one, none when it isn't about fields.
    fn type_arg_mismatch(&self, actual: &ValueType, declared: &ValueType) -> Option<Vec<StructuralMismatchDetail>> {
        let unknown = |ty: &ValueType| matches!(ty, ValueType::Any) || self.ir.names_type_variable(ty, &|_| true);
        if actual == declared || unknown(actual) || unknown(declared) {
            return None;
        }
        let declared_members = alternatives(declared);
        alternatives(actual).iter().find_map(|actual| {
            // One that isn't a record may be several of the declared values at once: an
            // alias for a union of strings.
            if self.record_members(actual).is_none() && self.fits(actual, declared) {
                return None;
            }
            let mut closest: Option<Vec<StructuralMismatchDetail>> = None;
            for declared in &declared_members {
                let fields = self.type_arg_member_mismatch(actual, declared)?;
                if !fields.is_empty() && closest.as_ref().is_none_or(|c| mismatch_rank(&fields) < mismatch_rank(c)) {
                    closest = Some(fields);
                }
            }
            Some(closest.unwrap_or_default())
        })
    }

    /// [`Self::type_arg_mismatch`] for one member of each union.
    fn type_arg_member_mismatch(&self, actual: &ValueType, declared: &ValueType) -> Option<Vec<StructuralMismatchDetail>> {
        let (Some(row), Some(wanted)) = (self.record_members(actual), self.record_members(declared)) else {
            return (!self.fits(actual, declared)).then(Vec::new);
        };
        if wanted.iter().any(|&member| self.has_index_types(member)) {
            return (!self.fits(actual, declared)).then(Vec::new);
        }
        let may_have_more = row.iter().any(|&member| self.may_have_more_fields(member));
        let mut mismatched = Vec::new();
        for &member in wanted.iter().filter(|&&member| !self.is_any_table(member)) {
            let (fields, inheriting) = match member {
                ValueType::Table(Some(idx)) => (
                    collect_class_fields_impl(&self.ir, &self.resolved_expr_cache, *idx),
                    row.iter().position(|m| matches!(m, ValueType::Table(Some(row)) if self.is_subclass_of(*row, *idx))),
                ),
                ValueType::TableShape(shape) => (shape.fields.iter().map(|(name, ty)| (name.clone(), ty.clone(), false)).collect(), None),
                _ => continue,
            };
            for (field, declared, omittable) in fields {
                // What a member is or inherits it has, unless another gives it a type
                // too (`Row & {price: string}`).
                if inheriting.is_some_and(|at| !row.iter().enumerate().any(|(i, m)| i != at && self.record_has_field(m, &field))) {
                    continue;
                }
                if !row.iter().any(|member| self.record_has_field(member, &field)) {
                    if !may_have_more && !omittable && !declared.contains_nil() && declared != ValueType::Any {
                        mismatched.push(StructuralMismatchDetail::Missing { field });
                    }
                    continue;
                }
                let Some(held) = self.field_type_of(actual.clone(), &field) else { continue };
                let held = if omittable { held.strip_nil() } else { held };
                if !self.fits(&held, &declared) {
                    mismatched.push(StructuralMismatchDetail::WrongType { field, expected: declared, actual: held });
                }
            }
        }
        (!mismatched.is_empty()).then_some(mismatched)
    }

    /// The classes, records and plain tables `ty` is made of, when it is of nothing else.
    fn record_members<'a>(&self, ty: &'a ValueType) -> Option<Vec<&'a ValueType>> {
        let members = match ty {
            ValueType::Intersection(members) => members.iter().collect(),
            other => vec![other],
        };
        members.iter().all(|member| match member {
            ValueType::Table(Some(idx)) => !self.table(*idx).enum_kind.is_enum(),
            ValueType::TableShape(shape) => shape.instance_of.is_none(),
            ValueType::Any | ValueType::Table(None) => true,
            _ => false,
        }).then_some(members)
    }

    /// Whether a member of a row type says nothing of its fields.
    fn is_any_table(&self, member: &ValueType) -> bool {
        match member {
            ValueType::Any => true,
            ValueType::Table(Some(idx)) => self.table(*idx).placeholder || self.table(*idx).is_shapeless(),
            other => self.ir.is_generic_table(other),
        }
    }

    /// Whether a member of a row type may have fields besides those it lists.
    fn may_have_more_fields(&self, member: &ValueType) -> bool {
        self.is_any_table(member) || self.has_index_types(member)
            || matches!(member, ValueType::Table(Some(idx)) if self.table(*idx).open_mixin
                || self.ir.open_records.contains(idx) || self.ir.write_keyed_tables.contains(idx))
    }

    /// Whether a member of a row type has elements, under keys other than its fields.
    fn has_index_types(&self, member: &ValueType) -> bool {
        match member {
            ValueType::Table(Some(idx)) => self.ir.keyof_source_tables(&[KeyofSource::Table(*idx)]).into_iter()
                .any(|t| self.table(t).key_type.is_some() || self.table(t).value_type.is_some()),
            ValueType::TableShape(shape) => shape.value_type.is_some(),
            _ => false,
        }
    }

    fn record_has_field(&self, member: &ValueType, field: &str) -> bool {
        match member {
            ValueType::Table(Some(idx)) => self.ir.has_field(*idx, field)
                || self.ir.keyof_source_tables(&[KeyofSource::Table(*idx)]).into_iter().any(|t| self.ir.has_field(t, field)),
            ValueType::TableShape(shape) => shape.fields.iter().any(|(name, _)| name == field),
            _ => false,
        }
    }
}

/// The types a value of type `ty` may be, but nil: whether a type arg may be nil is no
/// part of what its fields are. A row that is `(A | B) & built` is an `A & built` or a
/// `B & built`.
fn alternatives(ty: &ValueType) -> Vec<ValueType> {
    match ty {
        ValueType::Union(members) => members.iter().filter(|m| !matches!(m, ValueType::Nil))
            .flat_map(|m| ensure_sufficient_stack(|| alternatives(m)))
            .collect(),
        ValueType::Intersection(members) if members.iter().any(|m| matches!(m, ValueType::Union(_))) => {
            let mut rows: Vec<Vec<ValueType>> = vec![Vec::new()];
            for member in members {
                let choices = ensure_sufficient_stack(|| alternatives(member));
                rows = rows.iter()
                    .flat_map(|row| choices.iter().map(move |choice| match choice {
                        ValueType::Intersection(parts) => [row.as_slice(), parts].concat(),
                        choice => [row.as_slice(), std::slice::from_ref(choice)].concat(),
                    }))
                    .collect();
            }
            rows.into_iter().map(ValueType::Intersection).collect()
        }
        other => vec![other.clone()],
    }
}
