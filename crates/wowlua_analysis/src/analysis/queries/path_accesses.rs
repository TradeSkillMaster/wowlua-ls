//! Global and field reads and writes keyed by the workspace-wide path they
//! use, for the `crossfile-types` contributor command. A path should show one
//! type in every file; one typed where it is written and `any` (or another
//! type) in the files reading it is a cross-file type loss, which no
//! diagnostic shows.

use std::collections::VecDeque;

use crate::collections::{HashMap, HashSet};
use crate::pre_globals::PreResolvedGlobals;
use super::*;

/// Where a [`FieldPath`] starts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PathRoot {
    /// The addon namespace a file-level `...` binds, or the `@class` declared on it.
    AddonNs,
    /// A global variable.
    Global(String),
    /// A `@class` the workspace declares.
    Class(String),
}

/// A root and the fields read from it. A `[]` field is an element of a list or map.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldPath {
    pub root: PathRoot,
    pub fields: Vec<String>,
}

/// `<ns>.Settings.threshold`, `MyClass.items[].label`.
impl std::fmt::Display for FieldPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.root {
            PathRoot::AddonNs => f.write_str("<ns>")?,
            PathRoot::Global(name) | PathRoot::Class(name) => f.write_str(name)?,
        }
        for field in &self.fields {
            if field != "[]" { f.write_str(".")?; }
            f.write_str(field)?;
        }
        Ok(())
    }
}

impl FieldPath {
    fn root(root: PathRoot) -> Self {
        Self { root, fields: Vec::new() }
    }

    fn child(mut self, field: &str) -> Self {
        self.fields.push(field.to_string());
        self
    }
}

/// Why an access has no [`FieldPath`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Unkeyed {
    /// Its receiver is of unknown type (`any`, a bare `table`, unresolved).
    Untyped,
    /// Its receiver is a table only this file reaches (no global, namespace or
    /// class field holds it).
    FileLocal,
    /// The stubs type it the same in every file: a WoW API global, a member a
    /// built-in class declares (`frame:SetPoint()`), a string's method.
    BuiltIn,
    /// Its receiver is a cross-file table, shape, union or intersection no
    /// path leads to.
    Unnamed,
}

/// One read or write of a global or a field.
#[derive(Debug, Clone)]
pub struct PathAccess {
    /// Start of the access's name token.
    pub offset: u32,
    /// The path used (a global's has no fields), or why it has none.
    pub path: Result<FieldPath, Unkeyed>,
    /// The type the access shows, naming classes without expanding them and
    /// collapsing table shapes to `{…}`: `?` when it has none, as its hover;
    /// `<none>` for a constructor key no table it builds has a field for.
    pub display: String,
    /// An assignment, a function definition or a table constructor key.
    pub write: bool,
}

/// The [`FieldPath`] of each named table.
pub type TablePaths = HashMap<TableIndex, FieldPath>;

/// What an assignment writes that other files read: a field of a cross-file
/// table (the table, in ext space), or a global.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WrittenSlot {
    Field(TableIndex, String),
    Global(String),
}

/// What an assignment writes a slot ([`AnalysisResult::slot_writes`]): its value,
/// or the type an author annotation gives the write, `None` where the build
/// resolved none.
#[derive(Debug, Clone)]
pub enum SlotWrite {
    Value(ExprId),
    Declared(Option<ValueType>),
}

/// The paths of one file's own tables and of the workspace's cross-file ones.
struct Paths<'a> {
    local: TablePaths,
    ext: &'a TablePaths,
}

/// How deep [`AnalysisResult::receiver_path`] follows a receiver.
const MAX_RECEIVER_DEPTH: usize = 32;

/// The single table a type is, ignoring `nil`.
fn single_table(vt: &ValueType) -> Option<TableIndex> {
    match vt {
        ValueType::Table(Some(idx)) => Some(*idx),
        ValueType::OpaqueAlias(_, inner) => single_table(inner),
        ValueType::Union(members) => {
            let mut non_nil = members.iter().filter(|m| !matches!(m, ValueType::Nil));
            let only = non_nil.next()?;
            if non_nil.next().is_some() { return None; }
            single_table(only)
        }
        _ => None,
    }
}

/// The root a class table stands for: the addon namespace for its `@class`, a
/// workspace class by name. A built-in class (`Frame`) is shared by every
/// instance, so it stands for no single table.
fn class_root(pg: &PreResolvedGlobals, name: &str) -> Option<PathRoot> {
    if pg.addon_ns_class_own_fields.contains_key(name) {
        Some(PathRoot::AddonNs)
    } else if name == "_G" || pg.stub_class_names.contains(name) {
        None
    } else {
        Some(PathRoot::Class(name.to_string()))
    }
}

/// Name the tables reachable from `seeds` through fields and elements,
/// breadth-first, so each gets its shortest path. A class table keeps its
/// class root and is never named by a path.
fn name_reachable(
    paths: &mut TablePaths,
    seeds: Vec<(TableIndex, FieldPath)>,
    mut edges: impl FnMut(TableIndex) -> Vec<(String, TableIndex)>,
    mut is_class: impl FnMut(TableIndex) -> bool,
) {
    let mut queue = VecDeque::new();
    for (idx, path) in seeds {
        if let std::collections::hash_map::Entry::Vacant(e) = paths.entry(idx) {
            e.insert(path);
            queue.push_back(idx);
        }
    }
    while let Some(idx) = queue.pop_front() {
        let path = paths[&idx].clone();
        let mut children = edges(idx);
        children.sort();
        for (field, child) in children {
            if paths.contains_key(&child) || is_class(child) { continue; }
            paths.insert(child, path.clone().child(&field));
            queue.push_back(child);
        }
    }
}

/// A cross-file table field's type, as the workspace build stored it.
fn ext_field_type(pg: &PreResolvedGlobals, fi: &FieldInfo) -> Option<ValueType> {
    fi.annotation.clone().or_else(|| match pg.expr(fi.expr) {
        Expr::Literal(vt) => Some(vt.clone()),
        Expr::TableConstructor(idx) => Some(ValueType::Table(Some(*idx))),
        _ => None,
    })
}

/// The cross-file table a cross-file table's field (or, for `[]`, element) holds.
fn ext_child(pg: &PreResolvedGlobals, idx: TableIndex, field: &str) -> Option<TableIndex> {
    let table = pg.table(idx);
    if field == "[]" {
        return table.value_type.as_ref().and_then(single_table).filter(|t| t.is_external());
    }
    let fi = table.fields.get(field)
        .or_else(|| table.parent_classes.iter().find_map(|p| pg.table(*p).fields.get(field)))
        .or_else(|| table.metatable_index.and_then(|m| pg.table(m).fields.get(field)))?;
    single_table(&ext_field_type(pg, fi)?).filter(|t| t.is_external())
}

/// Whether the table `idx` holds a slot field (`PreResolvedGlobals::deferred_slot_fields`),
/// or a table it holds does, a few levels down.
fn holds_slot_fields(pg: &PreResolvedGlobals, idx: TableIndex, depth: usize) -> bool {
    depth < 4 && pg.table(idx).fields.iter().any(|(name, fi)| {
        pg.deferred_slot_fields.contains_key(&fi.expr)
            || ext_child(pg, idx, name).is_some_and(|child| child != idx && holds_slot_fields(pg, child, depth + 1))
    })
}

/// The cross-file table a cross-file global holds.
fn ext_global_table(pg: &PreResolvedGlobals, idx: SymbolIndex) -> Option<TableIndex> {
    pg.sym(idx).versions.iter().rev()
        .find_map(|v| v.resolved_type.as_ref().and_then(single_table))
        .filter(|t| t.is_external())
}

/// The paths of the workspace's cross-file tables: its globals, addon
/// namespaces and classes, and the tables their fields hold. Computed once per
/// workspace and passed to every file's [`AnalysisResult::path_accesses`].
pub fn ext_table_paths(pg: &PreResolvedGlobals) -> TablePaths {
    let mut seeds: Vec<(TableIndex, FieldPath)> = Vec::new();
    for &idx in pg.addon_table_idx.iter().chain(pg.addon_tables.values()) {
        seeds.push((idx, FieldPath::root(PathRoot::AddonNs)));
    }
    // A class's own entry: `classes` also maps names onto other classes' tables.
    let mut classes: Vec<(&String, &TableIndex)> = pg.classes.iter()
        .filter(|(name, idx)| pg.table(**idx).class_name.as_ref() == Some(*name))
        .collect();
    classes.sort();
    for (name, &idx) in classes {
        if let Some(root) = class_root(pg, name) {
            seeds.push((idx, FieldPath::root(root)));
        }
    }
    // A built-in global's table holding fields the workspace writes (slots, at
    // any depth: `Settings.CategorySet = { … }`) is a cross-file table too.
    let holds_slots = |idx: SymbolIndex| ext_global_table(pg, idx).is_some_and(|t| holds_slot_fields(pg, t, 0));
    let mut globals: Vec<(&String, SymbolIndex)> = pg.scope0_symbols.iter()
        .filter(|(_, idx)| idx.ext_offset() >= pg.stub_symbols_end || (!pg.deferred_slot_fields.is_empty() && holds_slots(**idx)))
        .filter_map(|(id, &idx)| match id {
            SymbolIdentifier::Name(name) => Some((name, idx)),
            _ => None,
        })
        .collect();
    globals.sort();
    for (name, idx) in globals {
        if let Some(t) = ext_global_table(pg, idx) && pg.table(t).class_name.is_none() {
            seeds.push((t, FieldPath::root(PathRoot::Global(name.clone()))));
        }
        // What files write on a global a call creates is its table's.
        if let Some(&t) = pg.call_global_instances.get(&idx) {
            seeds.push((t, FieldPath::root(PathRoot::Global(name.clone()))));
        }
    }
    let mut paths = TablePaths::default();
    name_reachable(
        &mut paths,
        seeds,
        |idx| {
            let mut out: Vec<(String, TableIndex)> = pg.table(idx).fields.keys()
                .filter_map(|name| Some((name.clone(), ext_child(pg, idx, name)?)))
                .collect();
            out.extend(ext_child(pg, idx, "[]").map(|elem| ("[]".to_string(), elem)));
            out
        },
        |idx| pg.table(idx).class_name.is_some(),
    );
    paths
}

impl AnalysisResult {
    /// Every read and write in the file of a global (`G`) or a field
    /// (`recv.f`, `recv:f()`, `function recv.f()`, `{ f = v }`), with the path
    /// it uses.
    pub fn path_accesses(&self, tree: &SyntaxTree, ext_paths: &TablePaths) -> Vec<PathAccess> {
        let paths = Paths { local: self.local_table_paths(tree, ext_paths), ext: ext_paths };
        let declared_maps = self.declared_map_constructors();
        let mut seen: HashSet<u32> = HashSet::default();
        let mut accesses = Vec::new();
        for (_, expr) in self.local_exprs() {
            let Expr::FieldAccess { table, field, field_range: Some((start, _)) } = expr else { continue };
            if !seen.insert(*start) { continue; }
            let receiver = self.receiver_path(*table, &paths, 0)
                .or_else(|| self.field_owner(tree, *start, &paths).0);
            let path = match receiver {
                Some(receiver) => self.field_path(receiver, field, &paths),
                None => Err(self.unkeyed(self.resolve_expr_type(*table).as_ref())),
            };
            let display = self.access_display(tree, *start, &path);
            let path = path.and_then(|p| self.unless_builtin(p));
            accesses.push(PathAccess { offset: *start, path, display, write: false });
        }
        let root = SyntaxNode::new_root(tree);
        for token in tree.all_tokens() {
            if token.kind != SyntaxKind::Name || seen.contains(&token.start) { continue; }
            let Some(t) = root.token_at_offset(TextSize::from(token.start)).right_biased() else { continue };
            let access = if Self::is_field_position(tree, token.start) {
                self.syntax_field_access(tree, t, &paths)
            } else if Self::is_constructor_key(&t) {
                self.constructor_key_access(t, &paths, &declared_maps)
            } else {
                self.global_access(tree, t)
            };
            accesses.extend(access);
        }
        accesses.sort_by_key(|a| a.offset);
        accesses
    }

    /// Every assignment in this file writing a field of a cross-file table or a
    /// global, with the value written (`Ir::target_values`), or for one an author
    /// annotation types the type it gives the write (`Ir::annotated_targets`): the
    /// slot keyed as [`Self::path_accesses`] keys the write, through the cross-file
    /// table its receiver's path reaches; and whether the write is a constructor's
    /// entry.
    pub fn slot_writes(&self, tree: &SyntaxTree, ext_paths: &TablePaths) -> Vec<(WrittenSlot, SlotWrite, bool)> {
        if self.ir.target_values.is_empty() && self.ir.annotated_targets.is_empty() {
            return Vec::new();
        }
        let paths = Paths { local: self.local_table_paths(tree, ext_paths), ext: ext_paths };
        let root = SyntaxNode::new_root(tree);
        let mut writes: Vec<(u32, SlotWrite)> = self.ir.target_values.iter().map(|(&offset, &value)| (offset, SlotWrite::Value(value)))
            .chain(self.ir.annotated_targets.iter().map(|(&offset, declared)| (offset, SlotWrite::Declared(declared.clone()))))
            .collect();
        writes.sort_unstable_by_key(|&(offset, _)| offset);
        let mut out = Vec::new();
        // A constructor's entries are writes of its table's fields, where a path
        // names the table (`ns.Constants = { Flag = false }`).
        let written: HashSet<ExprId> = writes.iter().filter_map(|(_, value)| match value {
            SlotWrite::Value(value) => Some(*value),
            SlotWrite::Declared(_) => None,
        }).collect();
        let mut tables: Vec<(&TableIndex, &FieldPath)> = paths.local.iter().collect();
        tables.sort();
        for (&table, path) in tables {
            let Some(ext_table) = self.canonical_path(path.clone(), &paths).1 else { continue };
            let mut entries: Vec<(&String, Option<ExprId>)> = self.table(table).fields.iter()
                .filter(|(_, fi)| !fi.expr.is_external() && !written.contains(&fi.expr))
                .map(|(name, fi)| (name, fi.annotation.is_none().then_some(fi.expr)))
                .collect();
            entries.sort();
            out.extend(entries.into_iter().map(|(name, value)| {
                let value = value.map_or(SlotWrite::Declared(None), SlotWrite::Value);
                (WrittenSlot::Field(ext_table, name.clone()), value, true)
            }));
        }
        // The entries the build placed on the workspace's own copy of a slot field
        // (a constructor written into another file's table, `overlay_table_functions`),
        // which no path of the file names.
        let mut emitted: HashSet<ExprId> = out.iter().filter_map(|(_, value, _)| match value {
            SlotWrite::Value(value) => Some(*value),
            SlotWrite::Declared(_) => None,
        }).collect();
        let mut overlays: Vec<(TableIndex, &String, &FieldInfo)> = self.ir.overlay_fields.iter()
            .flat_map(|(&table, fields)| fields.iter().map(move |(name, fi)| (table, name, fi)))
            .filter(|(_, _, fi)| self.ir.is_slot_primary(fi.expr))
            // ... and the ones this file fills, which its own writes alone type.
            .chain(self.ir.scan_field_takeovers.iter()
                .filter(|(scanned, (table, _))| table.is_external() && self.ir.is_slot_primary(**scanned))
                .filter_map(|(_, (table, name))| Some((*table, name, self.ir.overlay_fields.get(table)?.get(name)?))))
            .collect();
        overlays.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        for (table, name, fi) in overlays {
            for &value in std::iter::once(&fi.expr).chain(&fi.extra_exprs).filter(|e| !e.is_external() && !written.contains(e)) {
                if emitted.insert(value) {
                    out.push((WrittenSlot::Field(table, name.clone()), SlotWrite::Value(value), true));
                }
            }
        }
        for (offset, value) in writes {
            let Some(token) = root.token_at_offset(TextSize::from(offset)).right_biased() else { continue };
            // The string key of a bracket target (`t["f"]`), a write of `t.f`.
            if token.kind() == SyntaxKind::String {
                let slot = token.parent().and_then(|key| key.parent()).filter(|b| b.kind() == SyntaxKind::BracketAccess).and_then(|bracket| {
                    let field = crate::ast::extract_bracket_string_key(bracket)?;
                    let receiver = self.syntax_value_path(tree, bracket.children().next()?, &paths, 0)?;
                    self.written_field_slot(receiver, &field, &paths)
                });
                out.extend(slot.map(|slot| (slot, value.clone(), false)));
                continue;
            }
            if token.kind() != SyntaxKind::Name { continue; }
            let slot = if Self::is_field_position(tree, offset) {
                let Some(parent) = token.parent() else { continue };
                self.syntax_receiver_path(tree, parent, token, &paths)
                    .or_else(|| self.field_owner(tree, offset, &paths).0)
                    .and_then(|receiver| self.written_field_slot(receiver, token.text(), &paths))
                    // A receiver whose path names no cross-file table holding the
                    // field (the addon namespace also assigned a global) writes the
                    // one it is found on.
                    .or_else(|| self.found_field_slot(tree, offset, token.text()))
            } else {
                self.find_symbol_at(tree, offset)
                    .filter(|(sym_idx, ..)| self.is_global_symbol(*sym_idx))
                    .map(|(_, name, _)| WrittenSlot::Global(name))
            };
            out.extend(slot.map(|slot| (slot, value, false)));
        }
        out
    }

    /// The slot a write of `field` through a receiver at `receiver` writes: `_G.X`
    /// is the global `X`, else the field of the cross-file table the receiver's
    /// path reaches.
    fn written_field_slot(&self, receiver: FieldPath, field: &str, paths: &Paths) -> Option<WrittenSlot> {
        let receiver = match &receiver.root {
            PathRoot::Global(g) if g == "_G" => match receiver.fields.split_first() {
                None => return Some(WrittenSlot::Global(field.to_string())),
                Some((global, rest)) => FieldPath { root: PathRoot::Global(global.clone()), fields: rest.to_vec() },
            },
            _ => receiver,
        };
        let global = match &receiver.root {
            PathRoot::Global(g) if receiver.fields.is_empty() => Some(g.clone()),
            _ => None,
        };
        let (_, table) = self.canonical_path(receiver, paths);
        let table = table.filter(|t| self.ir.ext.table(*t).fields.contains_key(field))
            .or_else(|| self.global_member_table(global.as_deref()?, field))
            .or(table);
        Some(WrittenSlot::Field(table?, field.to_string()))
    }

    /// The slot the field write at `offset` writes on the addon namespace, by the
    /// table its receiver finds the field on — the namespace's, or this file's
    /// view of it — where the receiver's path names another (the namespace also
    /// assigned a global: `self.x = v` in a method of it).
    fn found_field_slot(&self, tree: &SyntaxTree, offset: u32, field: &str) -> Option<WrittenSlot> {
        let (found, ..) = self.resolve_field_chain_at(tree, offset)?;
        let ext = &self.ir.ext;
        let namespace = self.ir.addon_table_idx().filter(|t| t.is_external());
        let table = if self.ir.addon_ns_views.contains(&found) {
            namespace?
        } else if Some(found) == namespace || ext.addon_tables.values().any(|&t| t == found) {
            found
        } else {
            return None;
        };
        ext.table(table).fields.contains_key(field).then(|| WrittenSlot::Field(table, field.to_string()))
    }

    /// The workspace table holding `field` among the tables the global `name`'s
    /// type is made of (`---@type C` on `X = { … }`: `C & { own fields }`), where
    /// its path names none or a table lacking the field.
    fn global_member_table(&self, name: &str, field: &str) -> Option<TableIndex> {
        let ext = &self.ir.ext;
        let sym = *ext.scope0_symbols.get(&SymbolIdentifier::Name(name.to_string()))?;
        let ty = ext.sym(sym).versions.last()?.resolved_type.as_ref()?;
        let members: &[ValueType] = match ty {
            ValueType::Intersection(members) | ValueType::Union(members) => members,
            other => std::slice::from_ref(other),
        };
        members.iter().find_map(|m| match m {
            ValueType::Table(Some(t)) if t.is_external() && ext.table(*t).fields.contains_key(field) => Some(*t),
            _ => None,
        })
    }

    /// A field access the IR records no read site for: the field an assignment
    /// or a function definition writes, or a read in the receiver chain of one
    /// (`a.b` in `a.b[k] = v` or `function a.b.f()`).
    fn syntax_field_access(&self, tree: &SyntaxTree, token: SyntaxToken<'_>, paths: &Paths) -> Option<PathAccess> {
        let parent = token.parent()?;
        let is_last_name = parent.children_with_tokens()
            .filter_map(|c| c.into_token())
            .filter(|t| t.kind() == SyntaxKind::Name)
            .last()
            .is_some_and(|t| t.text_range() == token.text_range());
        let write = is_last_name && parent.parent()
            .is_some_and(|p| matches!(p.kind(), SyntaxKind::VariableList | SyntaxKind::FunctionDefinition));
        let offset = u32::from(token.text_range().start());
        let path = match self.syntax_receiver_path(tree, parent, token, paths) {
            Some(receiver) => self.field_path(receiver, token.text(), paths),
            None => match self.field_owner(tree, offset, paths) {
                (Some(receiver), _) => self.field_path(receiver, token.text(), paths),
                (None, owner) => Err(self.unkeyed(owner.map(|t| ValueType::Table(Some(t))).as_ref())),
            },
        };
        let display = self.access_display(tree, offset, &path);
        let path = path.and_then(|p| self.unless_builtin(p));
        Some(PathAccess { offset, path, display, write })
    }

    /// The field a table constructor key (`f` in `{ f = v }`) writes: an element
    /// of the declared type for a constructor written to a field declaring a map
    /// (`declared_maps`), as reads through the field show it.
    fn constructor_key_access(&self, token: SyntaxToken<'_>, paths: &Paths, declared_maps: &HashMap<TableIndex, ValueType>) -> Option<PathAccess> {
        let owners = self.constructor_key_owners(token);
        let ctor = *owners.last()?;
        let field = token.text();
        let receiver = owners.iter().find_map(|&t| self.table_path(t, paths));
        // A field the class the constructor writes declares (`---@type C` on it, or
        // a `setmetatable` instance of `C`) shows the declared type, as its other
        // writes do.
        let declared = receiver.clone()
            .and_then(|r| self.canonical_path(r, paths).1)
            .filter(|t| self.table(*t).class_name.as_ref()
                .is_some_and(|class| self.ir.ext.declared_class_fields.get(class).is_some_and(|d| d.contains(field))))
            .and_then(|t| self.get_field(t, field));
        let path = match receiver {
            Some(receiver) => self.field_path(receiver, field, paths),
            None => Err(self.unkeyed(Some(&ValueType::Table(Some(ctor))))),
        }.and_then(|p| self.unless_builtin(p));
        let offset = u32::from(token.text_range().start());
        let _secrecy = self.secrecy_display_at(offset);
        // A slot the constructor writes shows as this file reads it, with the other
        // files' writes: off the workspace's table it writes (`Ir::exported_tables`).
        let slot = self.ir.exported_tables.get(&ctor)
            .and_then(|&copy| self.get_field(copy, field))
            .filter(|fi| self.ir.is_slot_primary(fi.expr));
        // A `setmetatable` instance's entry is a field of the class its metatable names.
        let class = self.table(ctor).class_name.as_ref()
            .filter(|_| !self.ir.ctor_merged_class.contains_key(&ctor))
            .and_then(|name| self.ir.ext.classes.get(name).copied());
        // The workspace's copy of an entry it only says exists (a call, a reference)
        // shows what the constructor writes there.
        let says_something = |fi: &&FieldInfo| !crate::analysis::deferred::field_is_coarse_placeholder(fi, &self.ir.ext);
        let owner_field = slot
            .or(declared)
            .or_else(|| owners.iter().take(owners.len() - 1).find_map(|&t| self.get_field(t, field)).filter(says_something))
            // A `---@class` constructor's entry is a field of the declaration it
            // merges into, where it reads the file's writes on all its copies of
            // the class (`Ir::class_peers`).
            .or_else(|| self.ir.ctor_merged_class.get(&ctor)
                .and_then(|&decl| self.get_field(decl, field))
                .filter(|fi| self.ir.class_peers.contains_key(&fi.expr)))
            .or_else(|| class.and_then(|c| self.get_field(c, field)).filter(says_something));
        // A slot's copy of an entry that says no more than `any` there shows what
        // the constructor writes, which the slot's readers take.
        let owner_field = owner_field.filter(|fi| {
            !self.ir.is_slot_primary(fi.expr)
                || !matches!(self.resolve_field_type(fi), Some(ValueType::Any))
                || self.get_field(ctor, field).and_then(|own| self.resolve_field_type(own)).is_none_or(|ty| matches!(ty, ValueType::Any))
        });
        let display = match (declared_maps.get(&ctor), owner_field, self.get_field(ctor, field)) {
            (Some(element), ..) => collapse_shapes(&self.format_type_depth(element, 1)),
            (None, None, None) => "<none>".to_string(),
            (None, Some(fi), _) | (None, None, Some(fi)) => match self.resolve_field_type(fi) {
                // A generic call's result nothing bound is unknown, as to the files
                // reading it (`deferred` lifts it to `any`).
                Some(ValueType::TypeVariable(_)) => "any".to_string(),
                // An entry of the record this file writes a slot that another file's
                // record lacks: the workspace merges the records (`deferred::merge_records`).
                Some(ty) if owner_field.is_none() && self.slot_record_lacks(ctor, field) => {
                    collapse_shapes(&self.format_type_depth(&ValueType::make_union(vec![ty.widen_literals(), ValueType::Nil]), 1))
                }
                _ => collapse_shapes(&self.format_field_type(fi, 0)),
            },
        };
        Some(PathAccess { offset, path, display, write: true })
    }

    /// Whether the constructor `ctor` is a record this file writes a slot
    /// (`App.Layout = { wide = true }`) that another file writes a record lacking
    /// `field` (`Ir::slot_others`).
    fn slot_record_lacks(&self, ctor: TableIndex, field: &str) -> bool {
        self.ir.field_assignments.iter()
            .filter(|fa| self.ir.find_table_index(fa.actual_expr) == Some(ctor))
            .filter_map(|fa| self.get_field(fa.table_idx, &fa.field_name))
            .filter_map(|fi| self.ir.slot_others.get(&fi.expr).copied().flatten())
            .filter_map(|others| self.resolve_expr_type(others))
            .any(|others| {
                let members: Vec<&ValueType> = match &others {
                    ValueType::Union(members) => members.iter().collect(),
                    other => vec![other],
                };
                members.iter().any(|m| matches!(m, ValueType::TableShape(shape)
                    if shape.value_type.is_none() && shape.key_type.is_none() && shape.field(field).is_none()))
            })
    }

    /// The element type of each table constructor this file writes to a field
    /// whose declared type is a map (`---@type table<K, V>`).
    fn declared_map_constructors(&self) -> HashMap<TableIndex, ValueType> {
        let mut out = HashMap::default();
        for fa in &self.ir.field_assignments {
            let Some(fi) = self.get_field(fa.table_idx, &fa.field_name) else { continue };
            let (Some(_), Some(ValueType::Table(Some(map)))) = (&fi.annotation_text, &fi.annotation) else { continue };
            let map = self.table(*map);
            let Some(element) = map.value_type.as_ref().filter(|_| table_is_map(map.key_type.as_ref(), map.is_explicit_map)) else { continue };
            if let Some(ctor) = self.ir.find_table_index(fa.actual_expr).filter(|t| !t.is_external()) {
                out.insert(ctor, element.clone());
            }
        }
        out
    }

    /// A read of a global variable at `token`, or an assignment or function
    /// definition writing one.
    fn global_access(&self, tree: &SyntaxTree, token: SyntaxToken<'_>) -> Option<PathAccess> {
        let parent = token.parent()?;
        let write = match parent.kind() {
            SyntaxKind::NameRef => parent.parent().is_some_and(|p| p.kind() == SyntaxKind::VariableList),
            SyntaxKind::FunctionDefinition => true,
            // The root of a function name (`a` in `function a.b()`).
            SyntaxKind::DotAccess if parent.parent().is_some_and(|p| p.kind() == SyntaxKind::FunctionDefinition) => false,
            _ => return None,
        };
        let offset = u32::from(token.text_range().start());
        let (sym_idx, name, token_start) = self.find_symbol_at(tree, offset)?;
        // `_` is the conventional discard (`_, x = f()`), no value any file reads.
        if !self.is_global_symbol(sym_idx) || name == "_" { return None; }
        let display = self.global_display(tree, sym_idx, token_start);
        let path = self.unless_builtin(FieldPath::root(PathRoot::Global(name)));
        Some(PathAccess { offset, path, display, write })
    }

    /// The type a global shows at `offset`, widened: a global's version holds
    /// the literal last written to it. Its type in this file rather than at one
    /// access, as a field shows the field's: in a file writing it, every value the
    /// file writes there — as a field's write shows the field — and what the other
    /// files writing it write (`Ir::slot_global_other_writes`), an untyped one
    /// saying nothing; in one reading it, the workspace's, past the narrowing of
    /// one read; and an author's `---@type` on one of the file's writes, its
    /// type in every file.
    fn global_display(&self, tree: &SyntaxTree, sym_idx: SymbolIndex, offset: u32) -> String {
        let _secrecy = self.secrecy_display_at(offset);
        let (ext_sym, name) = match &self.sym(sym_idx).id {
            id @ SymbolIdentifier::Name(name) => (self.ir.ext.scope0_symbols.get(id).copied(), name.as_str()),
            _ => (None, ""),
        };
        let writes: Vec<usize> = match sym_idx.is_external() {
            true => Vec::new(),
            false => (0..self.sym(sym_idx).versions.len()).filter(|&ver| self.ir.is_write_version(sym_idx, ver)).collect(),
        };
        // A table the file builds there is the global's to other files.
        let table = ext_sym.and_then(|s| crate::analysis::deferred::global_table(&self.ir.ext, s))
            .filter(|_| ext_sym.is_some_and(|s| self.ir.ext.deferred_slot_globals.contains_key(&s)));
        let annotated = !writes.is_empty() && self.ir.annotated_targets.keys()
            .any(|&write| !Self::is_field_position(tree, write) && self.find_symbol_at(tree, write).is_some_and(|(s, ..)| s == sym_idx));
        let vt = if let Some(ext_sym) = ext_sym.filter(|_| annotated) {
            self.sym(ext_sym).versions.last().and_then(|v| v.resolved_type.clone())
        } else if !writes.is_empty() {
            let mut written: Vec<ValueType> = writes.iter()
                .filter_map(|&ver| self.sym(sym_idx).versions[ver].resolved_type.as_ref())
                .map(|ty| table.map_or_else(|| ty.clone(), |table| crate::analysis::deferred::as_global_table(ty, table, &self.ir, name)))
                .chain(ext_sym.and_then(|s| self.ir.slot_global_other_writes(s)))
                .collect();
            // An untyped value says nothing of the global, as to the slot harvest.
            if written.iter().any(|ty| !ty.contains_any()) {
                written.retain(|ty| !ty.contains_any());
            }
            (!written.is_empty()).then(|| ValueType::make_union(written))
        } else if let Some(ext_sym) = ext_sym {
            self.sym(ext_sym).versions.last().and_then(|v| v.resolved_type.clone())
        } else {
            self.symbol_resolved_type_at(sym_idx, offset).cloned()
        };
        match vt {
            Some(vt) => collapse_shapes(&self.format_type_depth(&vt.widen_literals(), 1)),
            None => "?".to_string(),
        }
    }

    /// The type a field access at `offset` shows, or for `_G.X`, which `path`
    /// keys as the global `X`, the global's.
    fn access_display(&self, tree: &SyntaxTree, offset: u32, path: &Result<FieldPath, Unkeyed>) -> String {
        match path {
            Ok(FieldPath { root: PathRoot::Global(name), fields }) if fields.is_empty() => {
                match self.ir.scope0_global_symbol(&SymbolIdentifier::Name(name.clone())) {
                    Some(sym_idx) => self.global_display(tree, sym_idx, offset),
                    None => "?".to_string(),
                }
            }
            _ => self.field_display(tree, offset),
        }
    }

    /// `path`, unless it starts at a WoW API global.
    fn unless_builtin(&self, path: FieldPath) -> Result<FieldPath, Unkeyed> {
        let PathRoot::Global(name) = &path.root else { return Ok(path) };
        let id = SymbolIdentifier::Name(name.clone());
        let builtin = match self.ir.ext.scope0_symbols.get(&id) {
            Some(idx) => idx.ext_offset() < self.ir.ext.stub_symbols_end,
            None => self.ir.ext.framexml_scope0_symbols.contains_key(&id),
        };
        if builtin { Err(Unkeyed::BuiltIn) } else { Ok(path) }
    }

    fn is_global_symbol(&self, sym_idx: SymbolIndex) -> bool {
        sym_idx.is_external()
            || (self.sym(sym_idx).scope_idx == ScopeIndex(0) && !self.ir.local_decl_symbols.contains(&sym_idx))
    }

    /// The type the field access at `offset` shows, as [`PathAccess::display`].
    fn field_display(&self, tree: &SyntaxTree, offset: u32) -> String {
        let _secrecy = self.secrecy_display_at(offset);
        let chain = self.resolve_field_chain_at(tree, offset);
        // What files write on a global a call creates beside the members its
        // creating file's harvest carries (`Frame & { … }`): the access reads as
        // hover shows it, and a write there writes beside the carried member.
        let instance = chain.as_ref().is_some_and(|(table_idx, ..)| self.ir.ext.is_call_global_instance(*table_idx));
        if instance
            && let Some((_, ty, true)) = self.shape_field_hover_at(offset)
            && !matches!(ty, ValueType::Function(_))
        {
            return collapse_shapes(&self.format_type_depth(&ty.widen_literals(), 1));
        }
        let field = chain.as_ref().and_then(|(table_idx, field_name, ..)| self.get_field(*table_idx, field_name));
        // A write of a field the build only says exists shows what it writes.
        let shown = if let Some(written) = field.and_then(|fi| self.written_over_placeholder(offset, fi)) {
            let carried = instance.then(|| SyntaxNode::new_root(tree).token_at_offset(TextSize::from(offset)).right_biased()
                .and_then(|t| self.shape_field_type_at(t))).flatten();
            let written = match carried {
                Some(carried) => ValueType::make_union(vec![written, carried]),
                None => written,
            };
            self.format_type_depth(&written.widen_literals(), 1)
        } else if let Some(listed) = chain.as_ref().and_then(|(table_idx, field_name, ..)| self.ir.listed_field_type(*table_idx, field_name)) {
            // A field whose type other files give that nothing in the file read (a
            // receiver this file only writes elements through) shows as its hover
            // does (`Ir::listed_field_type`).
            self.format_type_depth(&listed.widen_literals(), 1)
        } else {
            match field {
                // Widened, as a global's: a field's writes hold the literals written. The
                // type the scan gave a field is no author's: the field's writes type it.
                Some(fi) if (fi.annotation.is_none() && fi.annotation_text.is_none()) || fi.scan_inferred() => match self.resolve_field_type(fi) {
                    Some(vt) => self.format_type_depth(&vt.widen_literals(), 1),
                    None => "?".to_string(),
                },
                Some(fi) => self.format_field_type(fi, 0),
                None => match chain.and_then(|(.., expr_id, _, _)| self.resolve_expr_type(expr_id))
                    .or_else(|| self.field_access_type_at(offset))
                    .or_else(|| SyntaxNode::new_root(tree).token_at_offset(TextSize::from(offset)).right_biased().and_then(|t| self.shape_field_type_at(t)))
                {
                    Some(vt) => self.format_type_depth(&vt, 1),
                    None => "?".to_string(),
                },
            }
        };
        collapse_shapes(&shown)
    }

    /// What a receiver with no path is, from its type.
    fn unkeyed(&self, receiver: Option<&ValueType>) -> Unkeyed {
        if crate::analysis::is_unknown_type(receiver) {
            return Unkeyed::Untyped;
        }
        match receiver.map(ValueType::strip_nil) {
            Some(ValueType::Table(None)) | None => Unkeyed::Untyped,
            Some(vt) if self.is_builtin_instance(&vt) => Unkeyed::BuiltIn,
            Some(ValueType::Table(Some(idx))) if !idx.is_external() => Unkeyed::FileLocal,
            Some(ValueType::Table(_) | ValueType::TableShape(_) | ValueType::Union(_)
                | ValueType::Intersection(_) | ValueType::OpaqueAlias(..) | ValueType::TypeVariable(_)) => Unkeyed::Unnamed,
            Some(_) => Unkeyed::BuiltIn,
        }
    }

    /// An instance of a built-in class: of `Frame`, or `Frame` with a
    /// template's or a file's fields (`Button & UIPanelButtonTemplate`).
    fn is_builtin_instance(&self, vt: &ValueType) -> bool {
        match vt {
            ValueType::Table(Some(idx)) => self.table(*idx).class_name.as_deref()
                .is_some_and(|name| class_root(&self.ir.ext, name).is_none()),
            ValueType::Intersection(members) => members.iter().any(|m| self.is_builtin_instance(m)),
            ValueType::Union(members) => members.iter()
                .filter(|m| !matches!(m, ValueType::Nil))
                .all(|m| self.is_builtin_instance(m)),
            _ => false,
        }
    }

    /// The paths of this file's own tables: its addon namespace views and
    /// classes, the tables its globals hold, the tables it stores in
    /// cross-file tables' fields, and the tables their fields hold.
    fn local_table_paths(&self, tree: &SyntaxTree, ext_paths: &TablePaths) -> TablePaths {
        let mut seeds: Vec<(TableIndex, FieldPath)> = Vec::new();
        // A table the file writes a global through `_G` (`_G.Name = t`, `t` a local
        // the file builds), which names no global symbol of the file.
        let mut g_writes: Vec<(u32, ExprId)> = self.ir.target_values.iter().map(|(&o, &v)| (o, v)).collect();
        g_writes.sort_unstable();
        for (offset, value) in g_writes {
            if !self.is_g_dot_field(tree, offset) {
                continue;
            }
            let Some(token) = SyntaxNode::new_root(tree).token_at_offset(TextSize::from(offset)).right_biased() else { continue };
            if let Some(t) = self.resolve_expr_type(value).as_ref().and_then(single_table)
                && !t.is_external() && self.table(t).class_name.is_none()
            {
                seeds.push((t, FieldPath::root(PathRoot::Global(token.text().to_string()))));
            }
        }
        let mut views: Vec<TableIndex> = self.ir.addon_ns_views.iter().copied().collect();
        views.sort();
        seeds.extend(views.into_iter().map(|t| (t, FieldPath::root(PathRoot::AddonNs))));
        for (idx, table) in self.local_tables() {
            if let Some(root) = table.class_name.as_deref().and_then(|n| class_root(&self.ir.ext, n)) {
                seeds.push((idx, FieldPath::root(root)));
            }
        }
        for (sym_idx, sym) in self.local_symbols() {
            let SymbolIdentifier::Name(name) = &sym.id else { continue };
            if !self.is_global_symbol(sym_idx) { continue; }
            for v in &sym.versions {
                if let Some(t) = v.resolved_type.as_ref().and_then(single_table)
                    && !t.is_external() && self.table(t).class_name.is_none()
                {
                    seeds.push((t, FieldPath::root(PathRoot::Global(name.clone()))));
                }
                // The table an `or` default builds there (`X = X or { … }`, the
                // global's own value the other operand).
                let mut written = Vec::new();
                if let Some(source) = v.type_source {
                    self.ir.written_values(source, &mut written);
                }
                for e in written {
                    if let Expr::TableConstructor(t) = *self.ir.expr(e)
                        && self.table(t).class_name.is_none()
                    {
                        seeds.push((t, FieldPath::root(PathRoot::Global(name.clone()))));
                    }
                }
            }
        }
        let mut overlays: Vec<(&TableIndex, &HashMap<String, FieldInfo>)> = self.ir.overlay_fields.iter().collect();
        overlays.sort_by_key(|(idx, _)| **idx);
        for (ext_idx, fields) in overlays {
            let Some(path) = ext_paths.get(ext_idx) else { continue };
            let mut names: Vec<&String> = fields.keys().collect();
            names.sort();
            for name in names {
                for t in self.field_tables(&fields[name]).into_iter().filter(|t| !t.is_external()) {
                    seeds.push((t, path.clone().child(name)));
                }
            }
        }
        // Shortest first: `name_reachable` keeps the first path it gives a table.
        seeds.sort_by_key(|(_, p)| p.fields.len());
        let mut paths = TablePaths::default();
        name_reachable(
            &mut paths,
            seeds,
            |idx| {
                if idx.is_external() { return Vec::new(); }
                let table = self.table(idx);
                let mut out: Vec<(String, TableIndex)> = table.fields.iter()
                    .flat_map(|(name, fi)| self.field_tables(fi).into_iter().map(move |t| (name.clone(), t)))
                    .collect();
                out.extend(table.value_type.as_ref().and_then(single_table).map(|elem| ("[]".to_string(), elem)));
                out.retain(|(_, t)| !t.is_external());
                out
            },
            |idx| self.table(idx).class_name.is_some(),
        );
        paths
    }

    /// The tables a field holds: the one its type is, and the ones this file
    /// writes to it (a namespace field typed from the workspace scan holds the
    /// file's own table too).
    fn field_tables(&self, fi: &FieldInfo) -> Vec<TableIndex> {
        let mut tables: Vec<TableIndex> = self.resolve_field_type(fi).as_ref().and_then(single_table).into_iter().collect();
        for &e in std::iter::once(&fi.expr).chain(&fi.extra_exprs) {
            let Some(ty) = self.resolve_expr_type(e) else { continue };
            if let Some(t) = single_table(&ty) && !tables.contains(&t) {
                tables.push(t);
            }
            // The file's own table in an intersection it writes there (a call's
            // object holding what the file writes through it: `Frame & { … }`).
            if let ValueType::Intersection(members) = &ty {
                for t in members.iter().filter_map(single_table).filter(|t| !t.is_external()) {
                    if !tables.contains(&t) {
                        tables.push(t);
                    }
                }
            }
        }
        tables
    }

    /// For a receiver naming no path itself (`Frame & MyMixin`), the path of
    /// the first of its tables with the field at `offset` that has one (the
    /// method on `MyMixin`); and the table the field is found on.
    fn field_owner(&self, tree: &SyntaxTree, offset: u32, paths: &Paths) -> (Option<FieldPath>, Option<TableIndex>) {
        let Some((found, name, _, _, receivers)) = self.resolve_field_chain_at(tree, offset) else { return (None, None) };
        let path = std::iter::once(found).chain(receivers)
            .filter(|&t| self.get_field(t, &name).is_some())
            .find_map(|t| self.table_path(t, paths));
        (path, Some(found))
    }

    fn table_path(&self, idx: TableIndex, paths: &Paths) -> Option<FieldPath> {
        // What files define on a global a call creates is that global's, whose name it has.
        if let Some(name) = self.table(idx).class_name.as_ref().filter(|_| !self.ir.ext.is_call_global_instance(idx)) {
            return class_root(&self.ir.ext, name).map(FieldPath::root);
        }
        if idx.is_external() { paths.ext.get(&idx).cloned() } else { paths.local.get(&idx).cloned() }
    }

    /// The path of the named table a type is.
    fn typed_path(&self, vt: Option<&ValueType>, paths: &Paths) -> Option<FieldPath> {
        self.table_path(single_table(vt?)?, paths)
    }

    /// The path an access of `field` through a receiver at `receiver` uses:
    /// `_G.X` is the global `X`, and a member the receiver inherits is keyed by
    /// the class declaring it (`Base.Refresh` through a `Derived` receiver).
    fn field_path(&self, receiver: FieldPath, field: &str, paths: &Paths) -> Result<FieldPath, Unkeyed> {
        let receiver = match &receiver.root {
            PathRoot::Global(g) if g == "_G" => match receiver.fields.split_first() {
                None => return Ok(FieldPath::root(PathRoot::Global(field.to_string()))),
                Some((global, rest)) => FieldPath { root: PathRoot::Global(global.clone()), fields: rest.to_vec() },
            },
            _ => receiver,
        };
        let (receiver, table) = self.canonical_path(receiver, paths);
        match table.and_then(|t| self.inherited_owner(t, field, paths)) {
            Some(owner) => owner.map(|o| o.child(field)),
            None => Ok(receiver.child(field)),
        }
    }

    /// For a member the cross-file `table` inherits rather than declares (from
    /// a parent class or its metatable's `__index`), the declaring table's
    /// path, or `BuiltIn` when a built-in class declares it.
    fn inherited_owner(&self, table: TableIndex, field: &str, paths: &Paths) -> Option<Result<FieldPath, Unkeyed>> {
        let pg = &*self.ir.ext;
        let t = pg.table(table);
        if field == "[]" || t.fields.contains_key(field) { return None; }
        let owner = t.parent_classes.iter().copied()
            .chain(t.metatable_index)
            .find(|&o| pg.table(o).fields.contains_key(field))?;
        match self.table_path(owner, paths) {
            Some(path) => Some(Ok(path)),
            None if pg.table(owner).class_name.is_some() => Some(Err(Unkeyed::BuiltIn)),
            None => None,
        }
    }

    /// `path` re-rooted at the deepest cross-file table it reaches that has a
    /// path of its own (a class, a table stored under another name), so a file
    /// whose types lost the way there still keys its reads like the others;
    /// and the cross-file table the whole of `path` reaches.
    fn canonical_path(&self, path: FieldPath, paths: &Paths) -> (FieldPath, Option<TableIndex>) {
        let pg = &*self.ir.ext;
        let root_table = match &path.root {
            PathRoot::AddonNs => self.ir.addon_table_idx(),
            PathRoot::Global(name) => pg.scope0_symbols.get(&SymbolIdentifier::Name(name.clone()))
                .and_then(|&idx| ext_global_table(pg, idx).or_else(|| pg.call_global_instances.get(&idx).copied())),
            PathRoot::Class(name) => pg.classes.get(name).copied().filter(|t| t.is_external()),
        };
        let Some(mut table) = root_table else { return (path, None) };
        let mut best = paths.ext.contains_key(&table).then_some((0, table));
        let mut walked = 0;
        for (i, field) in path.fields.iter().enumerate() {
            let Some(next) = ext_child(pg, table, field) else { break };
            table = next;
            walked = i + 1;
            if paths.ext.contains_key(&table) {
                best = Some((i + 1, table));
            }
        }
        let reached = (walked == path.fields.len()).then_some(table);
        let Some((consumed, idx)) = best else { return (path, reached) };
        let mut out = paths.ext[&idx].clone();
        out.fields.extend(path.fields[consumed..].iter().cloned());
        (out, reached)
    }

    /// The path of the value `expr_id` reads: the one its syntax follows (`a.b`,
    /// a local's value, `x or {}`) to a global or the addon namespace, else the
    /// named table its type is (`self`, a call's result, a file's own table).
    /// Syntax comes first: a file's types are what a loss changes.
    fn receiver_path(&self, expr_id: ExprId, paths: &Paths, depth: usize) -> Option<FieldPath> {
        if depth > MAX_RECEIVER_DEPTH { return None; }
        self.syntactic_path(expr_id, paths, depth)
            .or_else(|| self.typed_path(self.resolve_expr_type(expr_id).as_ref(), paths))
    }

    fn syntactic_path(&self, expr_id: ExprId, paths: &Paths, depth: usize) -> Option<FieldPath> {
        let follow = |e: ExprId| self.receiver_path(e, paths, depth + 1);
        match self.expr(expr_id) {
            Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::StripTruthy(inner)
            | Expr::CastAdd(inner, _) | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _)
            | Expr::AssignNarrow { inner, .. } | Expr::OverloadNarrow { inner, .. } => follow(*inner),
            Expr::FieldAccess { table, field, .. } => follow(*table).map(|p| p.child(field)),
            Expr::BracketIndex { table, literal_key, .. } => {
                follow(*table).map(|p| p.child(literal_key.as_deref().unwrap_or("[]")))
            }
            Expr::BinaryOp { op: Operator::Or, lhs, .. } => follow(*lhs),
            // `a and b` holds `b` only where `a`'s type is known: an untyped `a`
            // makes the value untyped whatever `b` is.
            Expr::BinaryOp { op: Operator::And, lhs, rhs } if !crate::analysis::is_unknown_type(self.resolve_expr_type(*lhs).as_ref()) => follow(*rhs),
            Expr::BranchMerge(members) => {
                let mut member_paths = members.iter().map(|&m| follow(m));
                let first = member_paths.next()??;
                member_paths.all(|p| p.as_ref() == Some(&first)).then_some(first)
            }
            Expr::SymbolRef(sym_idx, ver) => self.symbol_path(*sym_idx, *ver, paths, depth),
            _ => None,
        }
    }

    /// The path of version `ver` of a symbol: a global's name, or the path of
    /// the value a local was given.
    fn symbol_path(&self, sym_idx: SymbolIndex, ver: usize, paths: &Paths, depth: usize) -> Option<FieldPath> {
        let sym = self.sym(sym_idx);
        if self.is_global_symbol(sym_idx) {
            let SymbolIdentifier::Name(name) = &sym.id else { return None };
            return Some(FieldPath::root(PathRoot::Global(name.clone())));
        }
        self.receiver_path(sym.versions.get(ver)?.type_source?, paths, depth + 1)
    }

    /// The path of the receiver of the field `token` names in `node`: the
    /// names before it in a flat function name (`a.b.f`), else `node`'s base.
    fn syntax_receiver_path(
        &self,
        tree: &SyntaxTree,
        node: SyntaxNode<'_>,
        token: SyntaxToken<'_>,
        paths: &Paths,
    ) -> Option<FieldPath> {
        let before: Vec<SyntaxToken<'_>> = node.children_with_tokens()
            .filter_map(|c| c.into_token())
            .filter(|t| t.kind() == SyntaxKind::Name && t.text_range().start() < token.text_range().start())
            .collect();
        if let Some((first, rest)) = before.split_first() {
            let path = self.syntax_name_path(tree, *first, paths)?;
            return Some(rest.iter().fold(path, |p, name| p.child(name.text())));
        }
        self.syntax_value_path(tree, node.children().next()?, paths, 0)
    }

    /// The path of the value an expression node reads, from its syntax.
    fn syntax_value_path(&self, tree: &SyntaxTree, node: SyntaxNode<'_>, paths: &Paths, depth: usize) -> Option<FieldPath> {
        if depth > MAX_RECEIVER_DEPTH { return None; }
        let last_name = || node.children_with_tokens()
            .filter_map(|c| c.into_token())
            .filter(|t| t.kind() == SyntaxKind::Name)
            .last();
        match node.kind() {
            SyntaxKind::NameRef => self.syntax_name_path(tree, last_name()?, paths),
            SyntaxKind::DotAccess => {
                let field = last_name()?;
                self.syntax_receiver_path(tree, node, field, paths).map(|p| p.child(field.text()))
            }
            SyntaxKind::BracketAccess => {
                let key = crate::ast::extract_bracket_string_key(node).unwrap_or_else(|| "[]".to_string());
                self.syntax_value_path(tree, node.children().next()?, paths, depth + 1).map(|p| p.child(&key))
            }
            _ => None,
        }
    }

    /// The path of the value a name reads, as [`Self::receiver_path`]'s.
    fn syntax_name_path(&self, tree: &SyntaxTree, name: SyntaxToken<'_>, paths: &Paths) -> Option<FieldPath> {
        let (sym_idx, _, start) = self.find_symbol_at(tree, u32::from(name.text_range().start()))?;
        let versions = self.sym(sym_idx).versions.len();
        let ver = self.symbol_version_at.get(&start).copied().unwrap_or(versions.saturating_sub(1));
        self.symbol_path(sym_idx, ver, paths, 0)
            .or_else(|| self.typed_path(self.symbol_resolved_type_at(sym_idx, start), paths))
    }
}


/// Collapse every `{…}` table shape in a formatted type, so a path's type
/// doesn't differ between files only by a field nested in it (that field is
/// compared on its own path), and list a union's members once each, in one
/// order (see [`canonical_union`]).
fn collapse_shapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '{' => {
                if depth == 0 { out.push_str("{…}"); }
                depth += 1;
            }
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    canonical_union(&out)
}

/// `s` with each parenthesized union in it canonical (see [`canonical_union`]), its
/// parentheses dropped where one member remains: `({…} | {…})[]` is `{…}[]`, while
/// `(A & B)[]` keeps them.
fn canonical_groups(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        out.push_str(&rest[..open]);
        let inner_start = open + 1;
        let mut depth = 1usize;
        let mut close = None;
        for (i, c) in rest[inner_start..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(inner_start + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else {
            out.push_str(&rest[open..]);
            return out;
        };
        let inner = canonical_union(&rest[inner_start..close]);
        if inner.contains(" | ") || inner.contains(" & ") || inner.ends_with('?') {
            out.push('(');
            out.push_str(&inner);
            out.push(')');
        } else {
            out.push_str(&inner);
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// A collapsed union with its members sorted, each once, and `nil` last (`X?` for
/// one other member): the order of a union's members is no difference between
/// files, nor are the records one file writes and another reads merged into one
/// (`{…} | {…}` and `{…}`), nor a bare `table` beside a typed list or map, at any
/// depth (`({…} | {…})[]`). A display holding a signature is kept, its return's
/// union being indistinguishable from the whole's.
fn canonical_union(s: &str) -> String {
    if s.contains("fun(") {
        return s.to_string();
    }
    let grouped = canonical_groups(s);
    let s = grouped.as_str();
    let mut members: Vec<&str> = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let mut i = 0;
    while i < s.len() {
        match s.as_bytes()[i] {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth = depth.saturating_sub(1),
            b' ' if depth == 0 && s[i..].starts_with(" | ") => {
                members.push(&s[start..i]);
                i += 3;
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    members.push(&s[start..]);
    if members.len() < 2 {
        return s.to_string();
    }
    let mut nil = false;
    let mut out: Vec<&str> = Vec::new();
    for member in members {
        let member = match member.strip_suffix('?') {
            Some(inner) if !inner.is_empty() => {
                nil = true;
                inner
            }
            _ => member,
        };
        if member == "nil" {
            nil = true;
        } else if !out.contains(&member) {
            out.push(member);
        }
    }
    // A bare `table` says nothing next to a list or map whose elements are typed,
    // as to the slot harvest.
    if out.iter().any(|m| m.ends_with("[]") || m.starts_with("table<")) {
        out.retain(|m| *m != "table");
    }
    out.sort_unstable();
    match (out.as_slice(), nil) {
        ([], _) => "nil".to_string(),
        ([only], true) => format!("{only}?"),
        (_, true) => format!("{} | nil", out.join(" | ")),
        (_, false) => out.join(" | "),
    }
}

#[cfg(test)]
mod tests {
    use super::canonical_union;

    #[test]
    fn canonical_union_drops_parens_only_around_one_atom() {
        assert_eq!(canonical_union("({…} | {…})[]"), "{…}[]");
        assert_eq!(canonical_union("(string | number)[]"), "(number | string)[]");
        assert_eq!(canonical_union("(Frame & Mixin)[]"), "(Frame & Mixin)[]");
    }
}
