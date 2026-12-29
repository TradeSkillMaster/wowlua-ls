//! What a field write (`t.f = value`, `function t.f() end`) means: the field it gives its
//! table, whether that field is declared, what the value is checked against and what
//! reads of the field see. One the build knows the table of is placed as it is read, one
//! only the fixpoint does (`t` a call's result) once that ends
//! (`resolve_deferred_field_assignments`). See ARCHITECTURE.md, "Field writes".

use super::declared_functions::declared_function;
use super::{Analysis, OverlayObjectWrite, WriteReceiver};
use crate::annotations::{Visibility, annotation_type_is_empty, default_visibility_for_name};
use crate::ast::{AstNode, Return};
use crate::syntax::{SyntaxKind, SyntaxNode};
use crate::types::*;

/// Which says more of a call: a function, or the type declared where it is written.
#[derive(PartialEq)]
enum Fuller {
    Function,
    Declaration,
}

impl Analysis<'_> {
    /// Place `write` on `table`, the one its variable holds, or keep it until the
    /// fixpoint knows that table. Returns whether the field may hold more than the value
    /// written, for all that is known here.
    pub(super) fn write_field(&mut self, write: FieldWrite, table: Option<TableIndex>) -> bool {
        let Some(table) = table else {
            self.deferred_field_assignments.push(write);
            return true;
        };
        let receiver = self.ir.get_symbol(&SymbolIdentifier::Name(write.root_name.clone()), write.scope_idx)
            .map(|symbol| (symbol, write.receiver_version));
        self.place_field_write(&write, table, receiver)
    }

    /// Place `write`, made through the variable version `receiver`, on `table`. Returns
    /// whether the field may hold more than the value written.
    pub(super) fn place_field_write(&mut self, write: &FieldWrite, table: TableIndex, receiver: Option<(SymbolIndex, usize)>) -> bool {
        let name = &write.field_name;
        let is_cast = write.inline_annotation.is_some();
        // A call's object is the one value it is.
        let shared = write.on_value && !self.ir.is_call_object(table);
        let declared = self.ir.declared_field(table, name);
        let in_constructor = write.constructor_of == Some(table);
        self.ir.field_assignments.push(FieldAssignment {
            table_idx: table,
            root_name: write.root_name.clone(),
            root_symbol: receiver.map(|(symbol, _)| symbol),
            field_name: name.clone(),
            actual_expr: write.expr_id,
            scope_idx: write.scope_idx,
            block_stmt_index: write.block_stmt_index,
            ident_start: write.ident_start,
            ident_end: write.ident_end,
            expr_start: write.expr_start,
            expr_end: write.expr_end,
            field_existed_at_build: self.ir.has_field(table, name) || self.class_has_field(table, name),
            // A `---@type` on the write is a cast, not checked against the declaration
            // (which the workspace scan may have taken from it), and a function defined
            // on the table itself takes the declaration's place.
            had_annotation_at_build: !is_cast && (shared || !write.is_method_def) && declared.is_some_and(|f| f.annotation.is_some()),
            lateinit: declared.is_some_and(|f| f.lateinit),
            in_constructor,
            is_static: !write.in_function && !write.on_value,
            is_method_def: write.is_method_def,
        });
        // One value's cast says nothing of the class's others.
        if is_cast && shared && self.table(table).class_name.is_some() && self.ir.file_field(table, name).is_none_or(|f| f.annotation.is_none()) {
            self.ir.cast_fields.insert((table, name.clone()));
        }
        if write.is_method_def {
            return self.place_function(write, table, shared);
        }
        if in_constructor && !table.is_external() {
            self.ir.tables[table.val()].has_source_fields = true;
        }
        if table.is_external() && let Some((symbol, version)) = receiver.filter(|(symbol, _)| !symbol.is_external()) {
            self.overlay_object_writes.push(OverlayObjectWrite {
                expr: write.expr_id,
                receiver: WriteReceiver::Local(symbol, version),
                class: table,
                field: name.clone(),
                ident: Some((write.ident_start, write.ident_end)),
            });
        }
        self.place_value(write, table);
        true
    }

    /// The field `write` gives a table that has none of the name.
    pub(super) fn written_field(&self, write: &FieldWrite) -> FieldInfo {
        let visibility = if write.visibility == Visibility::Public && write.root_name == "self" {
            default_visibility_for_name(&write.field_name, self.implicit_protected_prefix)
        } else {
            write.visibility
        };
        FieldInfo {
            visibility,
            annotation: write.inline_annotation.clone(),
            annotation_text: write.inline_annotation_text.clone(),
            annotation_type_raw: write.inline_type_raw.clone(),
            lateinit: write.inline_is_lateinit,
            ..FieldInfo::written(write.expr_id, Some((write.ident_start, write.ident_end)))
        }
    }

    /// Put the function `write` defines on `table`, what hover, signature and definition
    /// then show of the field. One defined on the table itself is what the field holds,
    /// though a table literal may still leave out what the declaration it takes the place
    /// of lets go unset (`Ir::omittable_functions`). One given to a value that `shared`
    /// its type with others is beside what the field holds in them, or the declaration and
    /// it are read as one ([`Self::says_the_same`]). Returns whether the field may hold
    /// more than it.
    fn place_function(&mut self, write: &FieldWrite, table: TableIndex, shared: bool) -> bool {
        let key = (table, write.field_name.clone());
        let mut field = self.written_field(write);
        // A call's object takes what its class declares once the call resolves.
        let mut more = self.ir.is_call_object(table);
        if let Some(held) = self.ir.get_field(table, &key.1).cloned() {
            let declared = held.annotation.as_ref().filter(|_| !held.scan_inferred());
            let omittable = declared.is_some_and(|ty| held.lateinit || ty.contains_nil());
            let same = declared.and_then(|ty| self.says_the_same(write.expr_id, ty));
            if declared.is_some() {
                self.ir.replaced_declarations.entry(key.clone()).or_insert_with(|| held.clone());
            }
            let own = self.ir.file_field(table, &key.1).is_some();
            let declaration = self.ir.replaced_declarations.get(&key).map(|declared| declared.expr);
            if shared && own && declaration.is_none() && !matches!(self.ir.expr(held.expr), Expr::FunctionDef(_)) {
                // Another value of a field that holds other than functions.
                self.place_value(write, table);
                return true;
            }
            if shared && (own || declaration.is_some()) {
                more = true;
                if own {
                    field.extra_exprs.extend(held.extra_exprs.iter().copied().chain([held.expr]).filter(|&e| Some(e) != declaration));
                }
                if field.visibility == Visibility::Public {
                    field.visibility = held.visibility;
                }
                if omittable || same == Some(Fuller::Declaration) {
                    field = FieldInfo {
                        expr: field.expr, extra_exprs: field.extra_exprs, visibility: field.visibility, def_range: field.def_range,
                        ..held
                    };
                } else if same.is_none() {
                    field.extra_exprs.extend(declaration);
                }
            } else if omittable {
                self.ir.omittable_functions.insert(key.clone());
            }
        }
        self.ir.insert_file_field(table, key.1, field);
        more
    }

    /// The one of `function`, an expression, and the function type `declared` that calls
    /// of either are read by, where they take the same arguments: the function where it
    /// has `@param`s or `@return`s of its own, else the declaration, unless the function
    /// returns something the declaration may not say.
    fn says_the_same(&self, function: ExprId, declared: &ValueType) -> Option<Fuller> {
        let Expr::FunctionDef(func) = self.ir.expr(function) else { return None };
        let func = self.func(*func);
        if !matches!(declared, ValueType::Function(None)) {
            let declared = self.func(declared_function(declared)?);
            if declared.args.len() != func.args.len() || declared.is_vararg != func.is_vararg {
                return None;
            }
        }
        if !func.return_annotations.is_empty() || !func.param_annotations.iter().all(annotation_type_is_empty) {
            return Some(Fuller::Function);
        }
        let id = func.def_node.node_id?;
        let returns = SyntaxNode { tree: self.tree, id }.descendants().filter_map(Return::cast).any(|ret| {
            ret.expression_list().is_some()
                && ret.syntax().ancestors().find(|n| n.kind() == SyntaxKind::FunctionDefinition).is_some_and(|n| n.id == id)
        });
        (!returns).then_some(Fuller::Declaration)
    }

    /// Add the value `write` gives its field to those the file has `table` hold there.
    fn place_value(&mut self, write: &FieldWrite, table: TableIndex) {
        let (name, value) = (&write.field_name, write.expr_id);
        let is_cast = write.inline_annotation.is_some();
        let mut written = self.written_field(write);
        // What other files say of the field holds here, but for a scanned type the value
        // says more than.
        let scanned = Some(table).filter(|t| t.is_external() && !is_cast)
            .and_then(|t| self.ir.ext.table(t).fields.get(name));
        let mut declares = is_cast;
        if let Some(fi) = scanned {
            if matches!(fi.annotation, Some(ValueType::Any)) {
                // One the scan only registered stays one it discovered: its writes type it.
                written.from_scan = fi.scan_inferred();
            } else if !self.ir.write_supersedes_scanned_type(fi, value, write.in_function) {
                declares = true;
                written.annotation.clone_from(&fi.annotation);
                written.annotation_text.clone_from(&fi.annotation_text);
                written.annotation_type_raw = written.annotation_type_raw.or_else(|| fi.annotation_type_raw.clone());
                written.lateinit |= fi.lateinit;
                written.from_scan = fi.from_scan;
            }
        }
        let beside_scanned = scanned.and_then(|fi| self.ir.overlay_beside_scanned(fi, value));
        // The copy prescan made of an external parent's field the class doesn't declare:
        // the write replaces it, as it gives the class its own field over one of an
        // in-file parent (never copied).
        if !table.is_external() && self.ir.is_inherited_copy(table, name)
            && let Some(copy) = self.ir.tables[table.val()].fields.remove(name)
            && write.visibility == Visibility::Public
        {
            written.visibility = copy.visibility;
        }
        let mut flavor_guard = |current: u8| {
            self.inferred_flavor_guards.field_write(table, name, current, write.flavor_guard, write.flavor_annotated)
        };
        if let Some(own) = self.ir.file_field_mut(table, name) {
            if !own.extra_exprs.contains(&value) {
                own.extra_exprs.push(value);
            }
            if write.visibility != Visibility::Public {
                own.visibility = write.visibility;
            }
            own.lateinit |= write.inline_is_lateinit;
            if own.annotation.is_none() {
                if declares {
                    own.annotation = written.annotation;
                    own.annotation_text = written.annotation_text;
                    own.lateinit |= written.lateinit;
                    own.from_scan = written.from_scan;
                }
                own.annotation_type_raw = own.annotation_type_raw.take().or(written.annotation_type_raw);
            }
            own.flavor_guard = flavor_guard(own.flavor_guard);
        } else if let Some(field) = beside_scanned {
            self.ir.insert_file_field(table, name.clone(), field);
        } else if is_cast || write.visibility != Visibility::Public || !self.ir.writes_inherited_field(table, name, value) {
            written.flavor_guard = flavor_guard(0);
            self.ir.insert_file_field(table, name.clone(), written);
        }
        // A table this file builds there is the workspace's at that path (`App.Mill = {}`,
        // another file writing `App.Mill.Table`): the fields it lacks are that table's.
        if !is_cast && !write.in_function && let Some(scan_table) = self.scanned_table(table, name) {
            self.overlay_ctor_functions(scan_table, value, false);
        }
    }

    /// The table the workspace scan has at the field `name` of `table`.
    fn scanned_table(&self, table: TableIndex, name: &str) -> Option<TableIndex> {
        let fi = self.table(table).fields.get(name).filter(|f| table.is_external() || f.from_scan)?;
        match (&fi.annotation, self.ir.expr(fi.expr)) {
            (Some(ValueType::Table(Some(idx))), _) | (None, Expr::Literal(ValueType::Table(Some(idx)))) => Some(*idx),
            _ => None,
        }
    }
}
