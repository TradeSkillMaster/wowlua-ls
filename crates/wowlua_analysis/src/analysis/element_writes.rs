//! Element types of the tables a file fills: `t[k] = v`, `t[#t + 1] = v` and the
//! values calls store (`table.insert(t, v)`) into a table no annotation, `@class` or
//! positional constructor elements type. See ARCHITECTURE.md — "Tables typed by what
//! is written into them".

use crate::ast::*;
use crate::collections::{HashMap, HashSet};
use crate::syntax::SyntaxKind;
use crate::types::*;
use super::{Analysis, Ir};

/// How deep a write through an element is followed: `t[a][b][c] = v` is 3.
const MAX_ELEMENT_DEPTH: usize = 4;

/// The most tables an element read under a run-time key is taken to be any of: what is
/// written through it lands on each. Past it (a data file's thousands of rows) such a
/// write types none.
const MAX_ELEMENT_TABLES: usize = 32;

/// The tables of this file a table holds as elements (`Ir::element_tables`).
#[derive(Debug, Clone, Default)]
pub struct ElementTables {
    /// Those written under a number written out, by the key as a read's `literal_key`
    /// spells it (`[1]`).
    by_number: HashMap<String, Vec<TableIndex>>,
    /// Those in its named fields.
    named: Vec<TableIndex>,
    /// Those written under any other key, or as a list's.
    others: Vec<TableIndex>,
}

impl ElementTables {
    /// The tables a read under `literal_key` (`None`: a run-time key) may give: the ones
    /// written under that key, and under one that may be it. `None` when that's none, or
    /// too many to follow.
    pub fn under(&self, literal_key: Option<&str>) -> Option<Vec<TableIndex>> {
        let mut held = self.others.clone();
        match literal_key.filter(|key| key.starts_with('[')) {
            Some(key) => held.extend(self.by_number.get(key).into_iter().flatten()),
            None if self.by_number.len() + self.named.len() + held.len() > MAX_ELEMENT_TABLES => return None,
            None => {
                held.extend(self.by_number.values().flatten());
                held.extend(&self.named);
            }
        }
        held.sort_unstable();
        held.dedup();
        (!held.is_empty() && held.len() <= MAX_ELEMENT_TABLES).then_some(held)
    }
}

/// The parameters `func` writes elements into (`Function::filled_params`; `is_colon`:
/// `self` is the first). Syntax alone, so the workspace scan carries it to other files.
pub fn infer_filled_params(func: &FunctionDefinition<'_>, is_colon: bool) -> Vec<usize> {
    let Some(params) = func.params().map(|p| p.parameters()).filter(|p| !p.is_empty()) else { return Vec::new() };
    let Some(block) = func.block() else { return Vec::new() };
    let mut filled = Vec::new();
    for assign in block.syntax().descendants().filter_map(Assign::cast) {
        let targets = assign.variable_list().map(|list| list.identifiers()).unwrap_or_default();
        let values = assign.expression_list().map(|list| list.expressions()).unwrap_or_default();
        for (i, target) in targets.iter().enumerate() {
            let node = target.syntax();
            let base = node.children().next().filter(|base| node.kind() == SyntaxKind::BracketAccess && base.kind() == SyntaxKind::NameRef);
            let clears = matches!(values.get(i), Some(Expression::Literal(literal)) if literal.is_nil());
            if let Some(name) = base.and_then(|base| base.first_token()).filter(|_| !clears)
                && let Some(param) = params.iter().rposition(|p| p == name.text())
                && !filled.contains(&(param + usize::from(is_colon)))
            {
                filled.push(param + usize::from(is_colon));
            }
        }
    }
    filled.sort_unstable();
    filled
}

/// The key an element is written under.
enum WrittenKey {
    /// An append (`t[#t + 1]`) or a value a call stores.
    List,
    Typed(ValueType, KeyKinds),
    /// One read off the table itself (`for i, name in ipairs(t) do t[name] = true end`):
    /// something else put it there.
    Own,
    Unresolved,
}

/// One element written into a table. Removals (`t[k] = nil`) and elements moved
/// within the table (`t[a] = t[b]`) say nothing of what it holds, so they aren't any.
struct ElementWrite {
    key: WrittenKey,
    /// `None` while it doesn't resolve.
    value: Option<ValueType>,
}

impl ElementWrite {
    fn unresolved(&self) -> bool {
        self.value.is_none() || matches!(self.key, WrittenKey::Unresolved)
    }

    fn kinds(&self) -> KeyKinds {
        match &self.key {
            WrittenKey::List => KeyKinds::LIST,
            WrittenKey::Typed(_, kinds) => *kinds,
            WrittenKey::Own | WrittenKey::Unresolved => KeyKinds::ANY.without(KeyKinds::LIST),
        }
    }
}

impl Ir {
    /// The kinds of key a value of type `ty` is.
    pub fn key_kinds(&self, ty: &ValueType) -> KeyKinds {
        match ty {
            ValueType::Nil => KeyKinds::NONE,
            ValueType::Number | ValueType::NumberLiteral(_) => KeyKinds::LIST.and(KeyKinds::NUMBER),
            ValueType::String(_) | ValueType::KeyOf(_) | ValueType::CaseInsensitive(_) => KeyKinds::STRING,
            ValueType::Boolean(_) => KeyKinds::BOOLEAN,
            ValueType::Table(Some(idx)) => match self.table(*idx).enum_kind {
                EnumKind::NotEnum => KeyKinds::OBJECT,
                EnumKind::Number => KeyKinds::LIST.and(KeyKinds::NUMBER),
                EnumKind::String => KeyKinds::STRING,
            },
            ValueType::Table(None) | ValueType::TableShape(_) | ValueType::Function(_)
            | ValueType::FunctionSig(_) | ValueType::Userdata | ValueType::Thread => KeyKinds::OBJECT,
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) => self.key_kinds(inner),
            ValueType::Union(members) | ValueType::Intersection(members) => members.iter()
                .fold(KeyKinds::NONE, |kinds, m| kinds.and(self.key_kinds(m))),
            ValueType::Any | ValueType::TypeVariable(_) => KeyKinds::ANY,
        }
    }

    /// What a key of `kinds` reads from table `idx`'s elements.
    pub fn element_under(&self, idx: TableIndex, kinds: KeyKinds) -> Option<ValueType> {
        let t = self.table(idx);
        t.elements_by_key.as_ref()
            .and_then(|elements| elements.under(kinds))
            .or_else(|| t.value_type.clone())
    }

    /// The kinds of key `key`, of type `ty`, is: a number written out is a position in
    /// the table's list part.
    pub fn read_key_kinds(&self, key: ExprId, ty: Option<&ValueType>) -> KeyKinds {
        if self.number_literals.contains_key(&key) {
            KeyKinds::LIST
        } else {
            ty.map_or(KeyKinds::ANY, |ty| self.key_kinds(ty))
        }
    }

    /// Whether table `idx` is among the elements of a `ty` value, at any depth.
    fn element_reaches(&self, ty: &ValueType, idx: TableIndex, depth: usize) -> bool {
        match ty {
            ValueType::Table(Some(t)) if !t.is_external() => {
                *t == idx || depth < 16 && self.table(*t).class_name.is_none()
                    && self.table(*t).value_type.as_ref().is_some_and(|ty| self.element_reaches(ty, idx, depth + 1))
            }
            ValueType::Union(members) => members.iter().any(|m| self.element_reaches(m, idx, depth)),
            _ => false,
        }
    }

    /// Whether `expr` reads an element of table `idx`: `t[k]`, or a loop over it
    /// (`for k, v in pairs(t)`), possibly through locals.
    fn reads_element_of(&self, idx: TableIndex, expr: ExprId, depth: usize) -> bool {
        if depth > 8 {
            return false;
        }
        match self.expr(expr) {
            Expr::BracketIndex { table, .. } => self.element_write_tables(*table).contains(&idx),
            Expr::ForInVar { iterator_call, state_expr, .. } => {
                let iterates = |e: &ExprId| self.element_write_tables(*e).contains(&idx);
                state_expr.as_ref().is_some_and(iterates)
                    || matches!(self.expr(*iterator_call), Expr::FunctionCall { args, .. } if args.iter().any(iterates))
            }
            Expr::SymbolRef(sym, ver) => self.sym(*sym).versions[*ver].type_source
                .is_some_and(|source| self.reads_element_of(idx, source, depth + 1)),
            Expr::Grouped(inner)
            | Expr::StripNil(inner)
            | Expr::StripFalsy(inner)
            | Expr::AssignNarrow { inner, .. } => self.reads_element_of(idx, *inner, depth + 1),
            _ => false,
        }
    }
}

impl Ir {
    /// The table `value` builds when it's an empty one written straight into another
    /// table (`t[k] = {}`, `t[k] = t[k] or {}`): what fills it does so through reads of
    /// the element, not all of which its fields come from.
    pub fn empty_record(&self, mut value: ExprId) -> Option<TableIndex> {
        while let Expr::Grouped(inner) | Expr::BinaryOp { op: Operator::Or, rhs: inner, .. } = self.expr(value) {
            value = *inner;
        }
        let Expr::TableConstructor(idx) = self.expr(value) else { return None };
        let t = self.table(*idx);
        (t.constructor_field_count == 0 && t.constructor_bracket_count == 0 && t.array_fields.is_empty()).then_some(*idx)
    }

    /// Add the tables of this file `element`, written into table `idx`, may be to
    /// `held`: false when it may be another. One already in `idx` (`t[k] = t[k] or {}`)
    /// adds none, nor does a value that is no table (a number, a string), which no
    /// write lands on.
    fn collect_element_tables(&self, idx: TableIndex, element: ExprId, depth: usize, held: &mut Vec<TableIndex>) -> bool {
        match self.expr(element) {
            Expr::Literal(ty) if !matches!(ty, ValueType::Table(_)) => return true,
            Expr::BinaryOp { op: Operator::Or, lhs, rhs } if depth < 8 => {
                return self.collect_element_tables(idx, *lhs, depth + 1, held)
                    && self.collect_element_tables(idx, *rhs, depth + 1, held);
            }
            _ if self.reads_element_of(idx, element, 0) => return true,
            _ => {}
        }
        let tables = self.element_write_tables(element);
        held.extend(&tables);
        !tables.is_empty()
    }
}

impl Analysis<'_> {
    /// The elements this file writes into table `idx`, in order. With `exact`, a
    /// written value keeps its literal type; a stored one never does.
    fn element_writes(&mut self, idx: TableIndex, exact: bool) -> Vec<ElementWrite> {
        let brackets = self.ir.bracket_key_fields.get(&idx).cloned().unwrap_or_default();
        let from_constructor = self.ir.table(idx).constructor_bracket_count;
        let mut writes = Vec::with_capacity(brackets.len());
        for (i, (key, value)) in brackets.into_iter().enumerate() {
            let constructed = i < from_constructor;
            if matches!(self.expr(value), Expr::Literal(ValueType::Nil)) || self.own_elements.contains(&(idx, value)) {
                continue;
            }
            let resolved = if exact { self.resolve_expr(value) } else { self.resolve_expr_to_broad_type(value) };
            let resolved = resolved.map(|ty| if self.replaces_method(value, &ty) { ValueType::Any } else { self.with_element_type_args(idx, value, ty) });
            let value = match resolved {
                Some(ty) => match Self::written_element(ty) {
                    Some(ty) => Some(ty),
                    None => continue,
                },
                None => None,
            };
            let key = if !constructed && self.is_append_key(idx, key) {
                WrittenKey::List
            } else if self.own_elements.contains(&(idx, key)) {
                WrittenKey::Own
            } else {
                // A secret can't be a key, so none comes back as one.
                match self.resolve_expr_to_broad_type(key).map(|ty| ty.strip_nil().strip_secret()) {
                    Some(ty) if !matches!(&ty, ValueType::Union(members) if members.is_empty()) => {
                        // Beside appends, a number written out is one's position; another
                        // may be anything the table looks up (`seen[hash] = true`).
                        let mut kinds = self.ir.key_kinds(&ty);
                        if !self.ir.number_literals.contains_key(&key) {
                            kinds = kinds.without(KeyKinds::LIST);
                        }
                        WrittenKey::Typed(ty, kinds)
                    }
                    Some(_) => continue,
                    None => WrittenKey::Unresolved,
                }
            };
            writes.push(ElementWrite { key, value });
        }
        for value in self.call_element_writes(idx) {
            let value = match self.resolve_element_type(idx, value) {
                Some(ty) => match Self::written_element(ty) {
                    Some(ty) => Some(ty),
                    None => continue,
                },
                None => None,
            };
            writes.push(ElementWrite { key: WrittenKey::List, value });
        }
        for (key, value) in self.call_fills(idx) {
            let key = match key {
                Some(key) => {
                    let kinds = self.ir.key_kinds(&key).without(KeyKinds::LIST);
                    WrittenKey::Typed(key, kinds)
                }
                None => WrittenKey::List,
            };
            writes.push(ElementWrite { key, value: Some(value) });
        }
        writes
    }

    /// What calls passing table `idx` as a parameter they fill (`Function::filled_params`)
    /// put there, by the parameter's declared key — `None` for a list's — and element
    /// type. One declared as less than that says nothing.
    fn call_fills(&mut self, idx: TableIndex) -> Vec<(Option<ValueType>, ValueType)> {
        let mut fills = Vec::new();
        let Some(calls) = self.table_fill_calls.remove(&idx) else { return fills };
        // The calls that fill the table, and those whose callee isn't known yet.
        let mut kept = Vec::new();
        for (call, pos) in calls {
            let Expr::FunctionCall { func, is_method_call, .. } = *self.expr(call) else { continue };
            let func_idx = match self.resolve_expr(func).map(ValueType::into_strip_opaque) {
                Some(ValueType::Function(Some(func_idx))) => func_idx,
                Some(_) => continue,
                None => {
                    kept.push((call, pos));
                    continue;
                }
            };
            let f = self.func(func_idx);
            if f.filled_params.is_empty() {
                continue;
            }
            let has_self = f.args.first().is_some_and(|&sym| matches!(&self.sym(sym).id, SymbolIdentifier::Name(n) if n == "self"));
            let param = pos + super::call_self_offset(false, false, false, is_method_call, has_self, !f.args.is_empty());
            if !f.filled_params.contains(&param) {
                continue;
            }
            let declared = self.ir.param_decl_type(f, param).map(ValueType::strip_nil);
            let Some(ValueType::Table(Some(container))) = declared else { continue };
            let t = self.table(container);
            let (key, Some(value)) = (t.key_type.clone(), t.value_type.clone()) else { continue };
            if t.class_name.is_some() || value.contains_type_variable() || key.as_ref().is_some_and(|key| key.contains_type_variable()) {
                continue;
            }
            fills.push((key.filter(|key| crate::analysis::queries::table_is_map(Some(key), t.is_explicit_map)), value));
            kept.push((call, pos));
        }
        if !kept.is_empty() {
            self.table_fill_calls.insert(idx, kept);
        }
        fills
    }

    /// Whether `value`, a local holding an object of class type `ty`, has had a method the
    /// class declares replaced (`pool.Acquire = acquire`): the class doesn't describe it.
    fn replaces_method(&self, value: ExprId, ty: &ValueType) -> bool {
        let (&Expr::SymbolRef(sym, _), ValueType::Table(Some(class))) = (self.expr(value), ty) else { return false };
        let replaces = |field: &str, value: ExprId| self.ir.named_function(value, 0).is_some()
            && self.ir.ext.try_table(*class).and_then(|t| t.fields.get(field))
                .is_some_and(|fi| !fi.from_scan
                    && (matches!(fi.annotation, Some(ValueType::Function(Some(_)))) || self.ir.named_function(fi.expr, 0).is_some()));
        class.is_external()
            && (self.ir.field_assignments.iter()
                    .any(|w| !w.is_method_def && w.root_symbol == Some(sym) && replaces(&w.field_name, w.actual_expr))
                || self.deferred_field_assignments.iter().any(|w| !w.is_method_def
                    && self.get_symbol(&SymbolIdentifier::Name(w.root_name.clone()), w.scope_idx) == Some(sym)
                    && replaces(&w.field_name, w.expr_id)))
    }

    /// The element writing a `vt` value stores: writing nil stores nothing, so a `T?`
    /// stores a `T`.
    pub(super) fn written_element(vt: ValueType) -> Option<ValueType> {
        let vt = vt.strip_nil();
        (!matches!(&vt, ValueType::Union(members) if members.is_empty())).then_some(vt)
    }

    /// Whether elements are written into table `idx`.
    pub(super) fn has_element_writes(&mut self, idx: TableIndex) -> bool {
        self.ir.bracket_key_fields.contains_key(&idx) || !self.call_element_writes(idx).is_empty()
    }

    /// What the writes into table `idx` put under a key of `kinds`, before
    /// [`Self::infer_written_elements`] types the table: `None` while one is
    /// unresolved (a write of unknown type leaves the elements unknown rather than
    /// the other writes' union), `Some(None)` when they put nothing there.
    pub(super) fn written_element_type(&mut self, idx: TableIndex, exact: bool, kinds: KeyKinds) -> Option<Option<ValueType>> {
        let writes = self.element_writes(idx, exact);
        if writes.iter().any(ElementWrite::unresolved) {
            return None;
        }
        Some(self.element_types(idx, writes).map(|(_, value, by_key)| by_key.and_then(|by_key| by_key.under(kinds)).unwrap_or(value)))
    }

    /// The types of the values written into table `idx`: `None` while one, or its
    /// key, is unresolved.
    pub(super) fn written_value_types(&mut self, idx: TableIndex) -> Option<Vec<ValueType>> {
        let mut types: Vec<ValueType> = Vec::new();
        for write in self.element_writes(idx, false) {
            let ty = write.value?;
            if !self.is_structurally_duplicate_type(&types, &ty) {
                types.push(ty);
            }
        }
        Some(types)
    }

    /// The kinds of key `key` is, for a read under it.
    pub(super) fn key_kinds_read(&mut self, key: ExprId) -> KeyKinds {
        let ty = self.resolve_expr(key);
        self.ir.read_key_kinds(key, ty.as_ref())
    }

    /// Whether `key` has no type yet, where one may still say which elements it reads
    /// from a table holding different ones by the kind of key.
    pub(super) fn awaits_key(&mut self, key: ExprId) -> bool {
        !self.elements_settled && self.resolve_expr(key).is_none()
    }

    /// What `key` reads from table `idx`'s elements.
    pub(super) fn element_read(&mut self, idx: TableIndex, key: ExprId) -> Option<ValueType> {
        if self.table(idx).elements_by_key.is_none() {
            return self.table(idx).value_type.clone();
        }
        let kinds = self.key_kinds_read(key);
        self.ir.element_under(idx, kinds)
    }

    /// The key type, the element type and, where they differ by the kind of key, the
    /// elements under each, `writes` give a table. An unresolved key or value is `any`.
    fn element_types(&mut self, idx: TableIndex, writes: Vec<ElementWrite>) -> Option<(ValueType, ValueType, Option<ElementsByKey>)> {
        let mut keys: Vec<ValueType> = Vec::new();
        let mut values: Vec<ValueType> = Vec::new();
        let mut by_key: Vec<(KeyKinds, Vec<ValueType>)> = Vec::new();
        let appended = writes.iter().any(|w| matches!(w.key, WrittenKey::List));
        for write in writes {
            let kinds = if appended { write.kinds() } else { write.kinds().without(KeyKinds::LIST) };
            let key = match write.key {
                WrittenKey::List => Some(ValueType::Number),
                WrittenKey::Typed(ty, _) if self.ir.element_reaches(&ty, idx, 0) => Some(ValueType::Any),
                WrittenKey::Typed(ty, _) => Some(ty),
                WrittenKey::Own => None,
                WrittenKey::Unresolved => Some(ValueType::Any),
            };
            if let Some(key) = key.filter(|key| !keys.contains(key)) {
                keys.push(key);
            }
            let value = match write.value {
                // A table holding itself (`copy[k] = deepCopy(v)`) has no finite type.
                Some(ty) if !self.ir.element_reaches(&ty, idx, 0) => ty,
                _ => ValueType::Any,
            };
            if !self.is_structurally_duplicate_type(&values, &value) {
                values.push(value.clone());
            }
            match by_key.iter().position(|(k, _)| *k == kinds) {
                Some(at) => {
                    let mut held = std::mem::take(&mut by_key[at].1);
                    if !self.is_structurally_duplicate_type(&held, &value) {
                        held.push(value);
                    }
                    by_key[at].1 = held;
                }
                None => by_key.push((kinds, vec![value])),
            }
        }
        // A table only its own elements key is filled by writes this file doesn't show.
        if keys.is_empty() || values.is_empty() {
            return None;
        }
        let by_key = (values.len() > 1 && by_key.len() > 1).then(|| ElementsByKey(
            by_key.into_iter().map(|(kinds, held)| (kinds, ValueType::make_union(held))).collect(),
        ));
        Some((ValueType::make_union(keys), ValueType::make_union(values), by_key))
    }

    /// Type table `idx` by the elements written into it, once they all resolve — or,
    /// once nothing more will ([`Analysis::elements_settled`]), with `any` for the
    /// keys and values that don't; a list alone then keeps no element type. Whether
    /// its types changed.
    pub(super) fn infer_written_elements(&mut self, idx: TableIndex) -> bool {
        let writes = self.element_writes(idx, false);
        let keyed = writes.iter().any(|w| !matches!(w.key, WrittenKey::List));
        if writes.iter().any(ElementWrite::unresolved)
            && !(keyed && self.elements_settled)
        {
            return false;
        }
        // Until the tables among them have their own elements typed, two different ones
        // look alike.
        let mut tables: Vec<TableIndex> = writes.iter()
            .filter_map(|w| match w.value { Some(ValueType::Table(Some(table))) => Some(table), _ => None })
            .collect();
        tables.sort_unstable();
        tables.dedup();
        if tables.len() > 1 && tables.into_iter().any(|table| table != idx && self.awaits_elements(table)) {
            return false;
        }
        let Some((key, mut value, mut by_key)) = self.element_types(idx, writes) else { return false };
        if self.foreign_filled_tables.contains(&idx) {
            value = self.ir.split_instance(value).0;
            for (_, ty) in by_key.iter_mut().flat_map(|elements| &mut elements.0) {
                *ty = self.ir.split_instance(ty.clone()).0;
            }
        }
        let by_key = by_key.map(Box::new);
        let t = &self.ir.tables[idx.val()];
        if t.key_type.as_ref() == Some(&key) && t.value_type.as_ref() == Some(&value) && t.elements_by_key == by_key {
            return false;
        }
        let written = self.ir.bracket_key_fields.get(&idx).map_or(0, Vec::len) > t.constructor_bracket_count;
        let t = &mut self.ir.tables[idx.val()];
        t.key_type = Some(key);
        t.value_type = Some(value);
        t.elements_by_key = by_key;
        if keyed && written {
            self.ir.write_keyed_tables.insert(idx);
        }
        true
    }

    /// Whether table `idx` is filled by writes still to type its elements.
    pub(super) fn awaits_elements(&mut self, idx: TableIndex) -> bool {
        !self.elements_settled
            && self.table(idx).value_type.is_none()
            && (self.ir.bracket_key_fields.get(&idx).is_some_and(|writes| !writes.is_empty())
                || !self.call_element_writes(idx).is_empty())
    }

    /// Whether a table's elements are still untyped with a write into it: settling
    /// what doesn't resolve ([`Analysis::elements_settled`]) may type it.
    pub(super) fn has_untyped_elements(&self) -> bool {
        self.ir.bracket_key_fields.keys().any(|&idx| {
            let t = self.ir.table(idx);
            t.value_type.is_none() && t.array_fields.is_empty()
        })
    }

    /// Whether `key` is `#t + 1` for table `idx`.
    pub(super) fn is_append_key(&self, idx: TableIndex, key: ExprId) -> bool {
        let Expr::BinaryOp { op: Operator::Add, lhs, rhs } = self.expr(key) else { return false };
        matches!(self.expr(*lhs), Expr::UnaryOp { op: Operator::ArrayLength, operand }
            if self.ir.element_write_tables(*operand).contains(&idx))
            && self.ir.number_literals.get(rhs).and_then(|n| n.parse::<f64>().ok()) == Some(1.0)
    }

    /// The fields this file puts elements into the table of, by `t[k] = v` or a storing
    /// call (`@stores-into`).
    pub(super) fn filled_fields(&self) -> HashSet<(TableIndex, String)> {
        let mut filled: HashSet<(TableIndex, String)> = HashSet::default();
        for (_, expr) in self.ir.local_exprs() {
            let Expr::FunctionCall { func, args, .. } = expr else { continue };
            let Some(list_pos) = self.ir.named_function(*func, 0)
                .and_then(|f| self.func(f).stores_into)
                .and_then(|n| n.checked_sub(1))
            else {
                continue;
            };
            filled.extend(args.get(list_pos).and_then(|&arg| self.ir.field_read_target(arg)));
        }
        for &(table, _, value) in &self.ir.deferred_element_writes {
            if !matches!(self.expr(value), Expr::Literal(ValueType::Nil)) {
                filled.extend(self.ir.field_read_target(table));
            }
        }
        filled
    }

    /// A field of a table defined elsewhere keeps the type the workspace scan gave it —
    /// copied onto this file's overlay of the field — unless this file fills it
    /// ([`Self::filled_fields`]), over a scan type that says no more than "a table"
    /// (`Ir::is_shapeless_scan_table`), having written it a table it builds
    /// (`Ir::writes_built_table`). What the file puts there then types the field
    /// (`self.list` on an AceAddon object).
    pub(super) fn type_overlay_element_fields(&mut self) {
        let filled = self.filled_fields();
        for (base, field) in filled {
            if !base.is_external() {
                continue;
            }
            // Only the scan's type gives way: an external field's annotation text
            // isn't kept, so `from_scan` tells it from an authored `@field items table`.
            // An entry of a constructor this file writes there (`ns.state = { seen = {} }`)
            // is a slot, with the scan's table for its first write.
            let scanned = self.ir.table(base).fields.get(&field).is_some_and(|fi| fi.from_scan || self.ir.is_slot_primary(fi.expr));
            let takes_over = scanned && self.ir.overlay_fields.get(&base).and_then(|fields| fields.get(&field))
                .is_some_and(|fi| {
                    fi.annotation_text.is_none()
                        && match (&fi.annotation, self.ir.expr(fi.expr)) {
                            (Some(ty), _) => self.ir.is_shapeless_scan_table(ty),
                            (None, Expr::Literal(ty)) => fi.expr.is_external() && self.ir.is_shapeless_scan_table(ty),
                            _ => false,
                        }
                        && std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied())
                            .any(|write| self.ir.writes_built_table(write, base, &field))
                });
            if takes_over && let Some(fi) = self.ir.get_overlay_field_mut(base, &field) {
                let scanned = fi.expr;
                let own_first = fi.annotation.is_none() && !fi.extra_exprs.is_empty();
                if own_first {
                    fi.expr = fi.extra_exprs.remove(0);
                }
                fi.annotation = None;
                fi.annotation_type_raw = None;
                if own_first {
                    self.ir.scan_field_takeovers.insert(scanned, (base, field.clone()));
                }
                let Some(fi) = self.ir.get_overlay_field_mut(base, &field) else { continue };
                let writes: Vec<ExprId> = std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()).collect();
                self.ir.mark_unknown_element_tables(writes);
            }
        }
    }

    /// Add the bracket writes into tables a field or another table's element holds
    /// (`Ir::deferred_element_writes`) to `bracket_key_fields`, now that the file's
    /// field writes are all known. Returned are the tables written into whose elements
    /// aren't typed by the writes (one built with positional elements, a class), so
    /// that no call types them either (`collect_table_call_args`).
    pub(super) fn collect_deferred_element_writes(&mut self) -> HashSet<TableIndex> {
        let mut untyped: HashSet<TableIndex> = HashSet::default();
        // Clearing a slot writes no element, and a name written out (`t[k]["size"] = v`)
        // is a record's field.
        let mut pending: Vec<_> = self.ir.deferred_element_writes.iter().copied()
            .filter(|&(_, key, value)| !matches!(self.expr(value), Expr::Literal(ValueType::Nil))
                && !self.ir.string_literals.contains_key(&key))
            .collect();
        // Writes through an element wait for the ones putting the element there.
        for round in 0..MAX_ELEMENT_DEPTH {
            let mut placed = false;
            if round > 0 {
                self.ir.element_tables = self.find_element_tables();
                placed = self.place_element_field_writes();
            }
            let mut writes = Vec::new();
            pending.retain(|&(table, key, value)| {
                let tables = self.ir.element_write_tables(table);
                let found = !tables.is_empty();
                writes.extend(tables.into_iter().map(|idx| (idx, key, value)));
                !found
            });
            if writes.is_empty() && !placed && round > 0 {
                break;
            }
            let appends: Vec<bool> = writes.iter().map(|&(idx, key, _)| self.is_append_key(idx, key)).collect();
            for (&(idx, ..), append) in writes.iter().zip(&appends) {
                if !append {
                    self.ir.unknown_element_tables.insert(idx);
                    if !self.ir.element_type_from_writes(idx) {
                        untyped.insert(idx);
                    }
                }
            }
            for (idx, key, value) in writes {
                if !untyped.contains(&idx) {
                    self.ir.bracket_key_fields.entry(idx).or_default().push((key, value));
                } else if !self.table(idx).array_fields.is_empty() {
                    self.added_elements.entry(idx).or_default().values.push(value);
                }
            }
            if pending.is_empty() && self.deferred_field_assignments.is_empty() {
                break;
            }
        }
        self.open_nil_fields();
        self.ir.open_records = self.ir.bracket_key_fields.values().flatten()
            .filter_map(|&(_, value)| self.ir.empty_record(value))
            .collect();
        self.own_elements = self.ir.bracket_key_fields.iter()
            .flat_map(|(&idx, writes)| {
                let from_constructor = self.ir.table(idx).constructor_bracket_count;
                writes.iter().skip(from_constructor).flat_map(move |&(key, value)| [(idx, key), (idx, value)])
            })
            .filter(|&(idx, expr)| self.ir.reads_element_of(idx, expr, 0))
            .collect();
        untyped
    }

    /// Have the fields a record kept in a table is only built `nil` in (`t[k] = { name =
    /// nil }`) read `any`: what sets them does so through the table (`t[k].name = v`),
    /// which isn't followed to the record.
    fn open_nil_fields(&mut self) {
        let elements: Vec<ExprId> = self.ir.bracket_key_fields.values().flatten().map(|&(_, value)| value)
            .chain(self.stored_values().into_values().flatten())
            .collect();
        let mut records: Vec<TableIndex> = elements.into_iter().flat_map(|value| self.ir.element_write_tables(value)).collect();
        records.sort_unstable();
        records.dedup();
        for idx in records {
            let is_nil = |e: &ExprId| matches!(self.ir.expr(*e), Expr::Literal(ValueType::Nil));
            let t = self.ir.table(idx);
            if t.class_name.is_some() {
                continue;
            }
            let mut unset: Vec<String> = t.fields.iter()
                .filter(|(_, fi)| fi.annotation.is_none() && std::iter::once(&fi.expr).chain(&fi.extra_exprs).all(is_nil))
                .map(|(name, _)| name.clone())
                .collect();
            unset.sort_unstable();
            for name in unset {
                let any = self.ir.push_expr(Expr::Literal(ValueType::Any));
                if let Some(fi) = self.ir.tables[idx.val()].fields.get_mut(&name) {
                    fi.extra_exprs = vec![any];
                }
            }
        }
    }

    /// Add what a local holding an element writes to one of its fields (`local info =
    /// t[k]; info.items = info.items or {}`) to the field, so that the fixpoint reads
    /// it: placed after the fixpoint (`resolve_deferred_field_assignments`, which
    /// places the ones giving the element a new field), the write would come after
    /// reads of what the constructor put there (`{ items = nil }`). Whether it added any.
    fn place_element_field_writes(&mut self) -> bool {
        let mut placed = false;
        for i in 0..self.deferred_field_assignments.len() {
            let write = &self.deferred_field_assignments[i];
            if write.is_method_def || write.bracket_key || write.inline_annotation.is_some() {
                continue;
            }
            let (field, value, version) = (write.field_name.clone(), write.expr_id, write.receiver_version);
            let Some(sym) = self.get_symbol(&SymbolIdentifier::Name(write.root_name.clone()), write.scope_idx) else { continue };
            let Some(source) = self.sym(sym).versions.get(version).and_then(|v| v.type_source) else { continue };
            for idx in self.ir.element_write_tables(source) {
                let t = &mut self.ir.tables[idx.val()];
                if t.class_name.is_none()
                    && let Some(fi) = t.fields.get_mut(&field)
                    && fi.expr != value
                    && !fi.extra_exprs.contains(&value)
                {
                    fi.extra_exprs.push(value);
                    placed = true;
                }
            }
        }
        placed
    }

    /// The values storing calls (`@stores-into`) put into each table of this file.
    fn stored_values(&self) -> HashMap<TableIndex, Vec<ExprId>> {
        let mut stored: HashMap<TableIndex, Vec<ExprId>> = HashMap::default();
        for (_, expr) in self.ir.local_exprs() {
            let Expr::FunctionCall { func, args, ret_index: 0, .. } = expr else { continue };
            let Some(list) = self.ir.named_function(*func, 0)
                .and_then(|f| self.func(f).stores_into)
                .and_then(|n| args.get(n.checked_sub(1)?))
            else {
                continue;
            };
            for idx in self.ir.element_write_tables(*list) {
                stored.entry(idx).or_default().extend(args.iter().copied().filter(|arg| arg != list));
            }
        }
        stored
    }

    /// `Ir::element_tables` of this file's tables, by the element writes and stores
    /// known so far. An element that is no table (a number, a string) holds no write.
    fn find_element_tables(&self) -> HashMap<TableIndex, ElementTables> {
        let stored = self.stored_values();
        let mut element_tables = HashMap::default();
        for (idx, t) in self.ir.local_tables() {
            if t.value_type_annotated || t.class_name.is_some() {
                continue;
            }
            let mut held = ElementTables::default();
            let mut all = t.fields.values()
                .flat_map(|fi| std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied()))
                .all(|value| self.ir.collect_element_tables(idx, value, 0, &mut held.named));
            for &(key, value) in self.ir.bracket_key_fields.get(&idx).into_iter().flatten() {
                let mut found = Vec::new();
                all = all && self.ir.collect_element_tables(idx, value, 0, &mut found);
                match self.ir.number_literals.get(&key) {
                    _ if found.is_empty() => {}
                    Some(number) => held.by_number.entry(format!("[{number}]")).or_default().extend(found),
                    None => held.others.extend(found),
                }
            }
            all = all && t.array_fields.iter().chain(stored.get(&idx).into_iter().flatten())
                .all(|&value| self.ir.collect_element_tables(idx, value, 0, &mut held.others));
            if all {
                element_tables.insert(idx, held);
            }
        }
        element_tables
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::SyntaxNode;

    fn filled(src: &str, is_colon: bool) -> Vec<usize> {
        let tree = crate::syntax::parser::parse(src);
        let func = SyntaxNode::new_root(&tree).descendants().find_map(FunctionDefinition::cast).expect("a function");
        infer_filled_params(&func, is_colon)
    }

    /// A data file building a record per number (`D[1] = {}`, then `D[1][k] = v`) places
    /// each write on its own record, not on all of them: the work stays linear.
    #[test]
    fn rows_written_one_by_one_stay_within_the_resolve_limit() {
        use crate::analysis::AnalysisConfig;
        use std::fmt::Write;
        let analyze = |src: &str| {
            let tree = crate::syntax::parser::parse(src);
            let ext = std::sync::Arc::new(crate::pre_globals::PreResolvedGlobals::empty());
            let mut analysis = Analysis::new_with_tree(&tree, ext, AnalysisConfig::default());
            analysis.resolve_types();
            let result = analysis.into_result();
            let written: usize = result.ir.bracket_key_fields.values().map(Vec::len).sum();
            (result.safety_limit_hit.is_some(), written)
        };
        let mut numbered = String::from("local a, b = #x, #y\nlocal D = {}\n");
        let mut run_time = String::from("local D = {}\n");
        for i in 1..=1000 {
            writeln!(numbered, "D[{i}] = {{}}; D[{i}][a] = {{ {i} }}; D[{i}][b] = {{ {i} }}").unwrap();
            writeln!(run_time, "D[{i}] = {{ a = {i} }}").unwrap();
        }
        assert_eq!(analyze(&numbered), (false, 3000));
        // Which of the records a run-time key reads isn't known: past a few, none is
        // taken to be written into.
        run_time.push_str("local function set(id, k, v) D[id][k] = v end\n");
        assert_eq!(analyze(&run_time), (false, 1000));
    }

    #[test]
    fn element_tables_are_read_by_the_number_written_out() {
        let (one, two, named, other) = (TableIndex(1), TableIndex(2), TableIndex(3), TableIndex(4));
        let mut held = ElementTables { named: vec![named], ..Default::default() };
        held.by_number.insert("[1]".to_string(), vec![one]);
        held.by_number.insert("[2]".to_string(), vec![two]);
        assert_eq!(held.under(Some("[1]")), Some(vec![one]));
        assert_eq!(held.under(Some("[3]")), None);
        assert_eq!(held.under(None), Some(vec![one, two, named]));
        // One written under a run-time key may be under any number.
        held.others.push(other);
        assert_eq!(held.under(Some("[1]")), Some(vec![one, other]));
        assert_eq!(held.under(Some("[3]")), Some(vec![other]));
    }

    #[test]
    fn filled_params_are_the_parameters_written_into() {
        assert_eq!(filled("local function f(a, b, c) b[a] = c end", false), [1]);
        assert_eq!(filled("local function f(a, b) for k in pairs(b) do a[k] = true; b[k] = 1 end end", false), [0, 1]);
        // `self` comes first.
        assert_eq!(filled("function M:f(a, b) b[a] = 1 end", true), [2]);
        // Every target of an assignment, once each.
        assert_eq!(filled("local function f(a, b) a[1], b[1] = 1, 2; a[2] = 3 end", false), [0, 1]);
        // The last of a repeated name is the one the body sees.
        assert_eq!(filled("local function f(_, _) _[1] = 1 end", false), [1]);
    }

    #[test]
    fn writes_elsewhere_fill_no_parameter() {
        assert!(filled("local function f(a) a[1] = nil end", false).is_empty());
        assert!(filled("local function f(a) a.b = 1 end", false).is_empty());
        assert!(filled("local function f(a) a.b[1] = 1; a[1][2] = 1 end", false).is_empty());
        assert!(filled("local function f(a) other[a] = a end", false).is_empty());
        assert!(filled("local function f() t[1] = 1 end", false).is_empty());
        assert!(filled("local function f(a) a = 1 end", false).is_empty());
    }
}
