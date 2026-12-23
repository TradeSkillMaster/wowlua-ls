//! What a `@see Name` or a `{@link Name}` in doc text refers to: go-to-definition
//! and hover on the name in the comment, and the definitions a hover's doc links
//! the names in it to.

use super::*;
use crate::annotations::inline_links;

/// What the name in a `@see` or `{@link}` refers to.
enum SeeTarget {
    /// A class or alias.
    Type(String),
    /// A global, or a local of the file the `@see` is in.
    Symbol(SymbolIndex, String),
    /// The field `name` of `table`, whose value is `expr`.
    Field { table: TableIndex, name: String, expr: ExprId },
    /// A field only an inline shape carried from another file declares.
    ShapeField { name: String, ty: ValueType, definition: Option<ExternalLocation> },
}

/// Where a `@see` or `{@link}` is, which decides what the names in it mean.
#[derive(Clone, Copy)]
pub(super) enum SeeSite<'a> {
    /// In this file.
    Here {
        /// The scope of what the `@see` documents.
        scope: ScopeIndex,
        offset: u32,
        /// The function it is on, whose parameters it can name.
        documents: Option<FunctionIndex>,
    },
    /// In another file (where, if known), whose locals this file can't name.
    Elsewhere {
        location: Option<&'a ExternalLocation>,
        documents: Option<FunctionIndex>,
    },
}

impl SeeSite<'_> {
    fn documents(&self) -> Option<FunctionIndex> {
        match *self {
            SeeSite::Here { documents, .. } | SeeSite::Elsewhere { documents, .. } => documents,
        }
    }
}

/// The name the text of a `@see`, or the target of a `{@link}`, starts with: an identifier path (`CreateFrame`,
/// `Frame:SetPoint`, `Lib-1.0.Column`), with what follows it left out (a
/// parameter list, a description). `None` for text that starts with something
/// else, such as a URL or a file path.
fn see_name(text: &str) -> Option<&str> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut end = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let joins = matches!(c, '.' | ':' | '-') && end > 0 && end == i
            && chars.peek().is_some_and(|&(_, next)| is_word(next));
        if is_word(c) {
            end = i + c.len_utf8();
        } else if joins {
            end = i + 1;
        } else {
            break;
        }
    }
    let mut rest = text[end..].chars();
    let ended = match rest.next() {
        // `CreateFrame: makes one`, but not `https://` or `a::b`.
        Some(':') => rest.next().is_none_or(char::is_whitespace),
        Some(c) => c.is_whitespace() || matches!(c, '(' | ',' | ';' | '.'),
        None => true,
    };
    (end > 0 && ended).then(|| &text[..end])
}

/// The name the byte `at` of `comment` is in, or right after, that a `@see` or
/// `{@link}` refers to something by, and where the name starts.
fn name_in_comment(comment: &str, at: usize) -> Option<(usize, &str)> {
    let name_in = |text: std::ops::Range<usize>| {
        let start = text.start;
        let name = see_name(&comment[text])?;
        (start..=start + name.len()).contains(&at).then_some((start, name))
    };
    comment.strip_prefix("---")
        .and_then(|text| text.trim_start_matches('-').trim_start().strip_prefix("@see"))
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .and_then(|rest| name_in(comment.len() - rest.trim_start().len()..comment.len()))
        .or_else(|| inline_links(comment).into_iter().find_map(|link| name_in(link.target)))
}

/// Where each of a [`see_name`]'s dotted prefixes ends, shortest first.
fn prefix_ends(name: &str) -> Vec<usize> {
    name.match_indices(['.', ':']).map(|(i, _)| i).chain([name.len()]).collect()
}

/// The type of `field` where an inline shape in `ty` declares it.
fn shape_field_type(ty: &ValueType, field: &str) -> Option<ValueType> {
    let mut types = Vec::new();
    ty.collect_shape_field_types(field, &mut types);
    (!types.is_empty()).then(|| ValueType::make_union(types))
}

impl AnalysisResult {
    /// Render `@see` targets as hover doc lines (one per entry), their names
    /// linked to what they refer to at `site`.
    pub(super) fn format_see_doc<'a>(&self, see: &[String], site: impl FnOnce() -> SeeSite<'a>) -> Option<HoverDoc> {
        const LABEL: &str = "@*see* ";
        if see.is_empty() {
            return None;
        }
        let site = site();
        HoverDoc::join(see.iter().map(|text| {
            let name = see_name(text).unwrap_or_default();
            let mut line = HoverDoc::from(LABEL.to_string());
            line.append(self.link_name(name, site));
            line.append(self.link_doc(&text[name.len()..], || site));
            line
        }), "\n\n")
    }

    /// Doc text from `site`, each `{@link Name}` in it reduced to the name, linked
    /// to what it refers to.
    pub(super) fn link_doc<'a>(&self, text: &str, site: impl FnOnce() -> SeeSite<'a>) -> HoverDoc {
        let links = inline_links(text);
        if links.is_empty() {
            return text.to_string().into();
        }
        let site = site();
        let mut doc = HoverDoc::default();
        let mut copied = 0;
        for link in links {
            doc.text.push_str(&text[copied..link.range.start]);
            doc.append(self.link_name(&text[link.target], site));
            copied = link.range.end;
        }
        doc.text.push_str(&text[copied..]);
        doc
    }

    /// `text`, the name it starts with linked to what that refers to at `site`.
    fn link_name(&self, text: &str, site: SeeSite) -> HoverDoc {
        let link = see_name(text).and_then(|name| {
            let target = self.resolve_see_name(name, site)?;
            let definition = self.see_target_link(&target)?;
            Some(HoverDocLink { range: 0..name.len(), definition })
        });
        HoverDoc { text: text.to_string(), links: link.into_iter().collect() }
    }

    /// The site of the doc comment on the function `func_idx`.
    pub(super) fn function_see_site(&self, func_idx: FunctionIndex) -> SeeSite<'_> {
        if func_idx.is_external() {
            return SeeSite::Elsewhere { location: self.ir.ext.function_locations.get(&func_idx), documents: Some(func_idx) };
        }
        let offset = self.func(func_idx).def_node.start;
        let scope = self.scope_at_offset(offset).unwrap_or(ScopeIndex(0));
        SeeSite::Here { scope, offset, documents: Some(func_idx) }
    }

    /// The site of the doc comment on the class `table_idx`.
    pub(super) fn class_see_site(&self, table_idx: TableIndex) -> SeeSite<'_> {
        let name = self.table(table_idx).class_name.as_deref().unwrap_or_default();
        if table_idx.is_external() {
            return SeeSite::Elsewhere { location: self.ir.ext.class_locations.get(name), documents: None };
        }
        let offset = self.ir.class_def_ranges.get(name).map_or(0, |&(start, _)| start);
        let scope = self.ir.class_def_symbols.iter()
            .find(|&(_, &class)| class == table_idx)
            .map(|(&symbol_idx, _)| self.sym(symbol_idx).scope_idx)
            .or_else(|| self.scope_at_offset(offset))
            .unwrap_or(ScopeIndex(0));
        SeeSite::Here { scope, offset, documents: None }
    }

    /// The site of the `@field` that describes `fi`, which a lookup of `name` on
    /// `table_idx` found: the class whose `@field` it is where this file has it
    /// (`field_annotation_owner`), else the file declaring it, though this file's
    /// table of the class or a child of it holds a copy.
    pub(super) fn field_see_site(&self, table_idx: TableIndex, name: &str, fi: &FieldInfo) -> SeeSite<'_> {
        if let Some((start, _)) = fi.def_range
            && let Some(&owner) = self.ir.field_annotation_owner.get(&start)
        {
            return self.class_see_site(owner);
        }
        let mut tables = vec![table_idx];
        let mut next = 0;
        while let Some(&table) = tables.get(next) {
            if let Some(location) = self.find_external_field_location(table, name) {
                return SeeSite::Elsewhere { location: Some(location), documents: None };
            }
            let info = self.table(table);
            for &from in info.parent_classes.iter().chain(&info.metatable_index) {
                if !tables.contains(&from) {
                    tables.push(from);
                }
            }
            next += 1;
        }
        SeeSite::Elsewhere { location: None, documents: None }
    }

    /// Go-to-definition on the name in a `---@see Name` or `{@link Name}` comment.
    pub(super) fn see_definitions_at(&self, tree: &SyntaxTree, offset: u32) -> Vec<DefinitionResult> {
        self.see_target_at(tree, offset).map(|target| self.see_target_definitions(&target)).unwrap_or_default()
    }

    /// Hover on the name in a `---@see Name` or `{@link Name}` comment.
    pub(super) fn see_hover_at(&self, tree: &SyntaxTree, offset: u32) -> Option<HoverResult> {
        match self.see_target_at(tree, offset)? {
            SeeTarget::Type(name) => self.type_name_hover(&name),
            SeeTarget::Symbol(symbol_idx, name) => Some(self.see_symbol_hover(tree, symbol_idx, &name)),
            SeeTarget::Field { table, name, .. } => self.member_hover(table, &name),
            SeeTarget::ShapeField { name, ty, .. } => Some(HoverResult {
                type_str: format!("(field) {name}: {}", self.format_type(&ty)),
                doc: self.doc_for_type(&ty),
            }),
        }
    }

    fn see_symbol_hover(&self, tree: &SyntaxTree, symbol_idx: SymbolIndex, name: &str) -> HoverResult {
        let symbol = self.sym(symbol_idx);
        let declared_local = !symbol_idx.is_external()
            && symbol.versions.first().is_some_and(|v| self.is_local_declaration_site(tree, v.def_node.start));
        let kind = if self.is_param_symbol(symbol_idx) {
            "param"
        } else if declared_local || (!symbol_idx.is_external() && symbol.scope_idx != ScopeIndex(0)) {
            "local"
        } else {
            "global"
        };
        match self.see_symbol_type(symbol_idx) {
            Some(ValueType::Function(Some(func_idx))) => HoverResult {
                type_str: format!("({kind}) {}", self.format_function_decl(*func_idx, name, false, None)),
                doc: self.format_function_doc(*func_idx),
            },
            Some(ty) => HoverResult {
                type_str: format!("({kind}) {name}: {}", self.format_type(ty)),
                doc: self.doc_for_type(ty),
            },
            None => HoverResult { type_str: format!("({kind}) {name}: ?"), doc: None },
        }
    }

    /// What the `@see` or `{@link}` name at `offset` refers to, up to the part of it `offset`
    /// is in: the class on `Frame` in `Frame:SetPoint`, its method on `SetPoint`.
    fn see_target_at(&self, tree: &SyntaxTree, offset: u32) -> Option<SeeTarget> {
        let token = SyntaxNode::new_root(tree).token_at_offset(TextSize::from(offset)).left_biased()?;
        if token.kind() != SyntaxKind::Comment {
            return None;
        }
        let at = offset - u32::from(token.text_range().start());
        let (name_start, name) = name_in_comment(token.text(), at as usize)?;
        let cursor = at as usize - name_start;
        // The scope of what the comment is on: a block's own starts at its first
        // statement, after the comments above it.
        let mut documented = token.next_token();
        while let Some(next) = documented.filter(|t| t.kind().is_trivia()) {
            documented = next.next_token();
        }
        let scope = documented.and_then(|t| self.scope_at_offset(t.text_range().start()))
            .or_else(|| self.scope_at_offset(offset))
            .unwrap_or(ScopeIndex(0));
        let documents = documented.filter(|_| token.text().starts_with("---")).and_then(|t| self.function_starting_at(t));
        let site = SeeSite::Here { scope, offset, documents };
        // A prefix that names nothing can be the start of a dotted class name
        // (`Lib-1` in `Lib-1.0`).
        prefix_ends(name).into_iter()
            .filter(|&end| end >= cursor)
            .find_map(|end| self.resolve_see_name(&name[..end], site))
    }

    /// The function the statement or table entry `token` starts defines (`function f()`,
    /// `local f = function()`, `f = function()`), which a comment above it is on.
    fn function_starting_at(&self, token: SyntaxToken) -> Option<FunctionIndex> {
        let start = token.text_range().start();
        std::iter::successors(token.parent(), |node| node.parent())
            .take_while(|node| node.text_range().start() == start && node.kind() != SyntaxKind::Block)
            .find_map(|node| {
                let (start, end) = (u32::from(start), u32::from(node.text_range().end()));
                self.ir.local_functions()
                    .filter(|(_, func)| func.def_node.start >= start && func.def_node.end == end)
                    .min_by_key(|(_, func)| func.def_node.start)
                    .map(|(func_idx, _)| func_idx)
            })
    }

    /// What `name` refers to in a `@see` or `{@link}` at `site`.
    fn resolve_see_name(&self, name: &str, site: SeeSite) -> Option<SeeTarget> {
        let ends = prefix_ends(name);
        // The longest class the name starts with, whose own name can have dots.
        for (i, &end) in ends.iter().enumerate().rev() {
            let prefix = &name[..end];
            if end == name.len() {
                if !self.class_definitions_by_name(prefix).is_empty() || !self.alias_definitions_by_name(prefix).is_empty() {
                    return Some(SeeTarget::Type(prefix.to_string()));
                }
            } else if let Some(&class) = self.ir.classes.get(prefix)
                && let Some(target) = self.resolve_see_path(ValueType::Table(Some(class)), name, &ends[i..])
            {
                return Some(target);
            }
        }
        let root = &name[..ends[0]];
        if let Some(param) = self.documented_param(root, site) {
            // Where another file's parameter is declared isn't recorded.
            return match ends.len() {
                1 if param.is_external() => None,
                1 => Some(SeeTarget::Symbol(param, root.to_string())),
                _ => self.resolve_see_path(self.see_symbol_type(param)?.clone(), name, &ends),
            };
        }
        if let SeeSite::Elsewhere { location, .. } = site
            && ends.len() > 1
            && self.names_addon_namespace(root)
        {
            let namespace = self.addon_table_of(location?)?;
            return self.resolve_see_path(ValueType::Table(Some(namespace)), name, &ends);
        }
        let symbol_idx = self.see_root_symbol(root, site)?;
        if ends.len() == 1 {
            return Some(SeeTarget::Symbol(symbol_idx, root.to_string()));
        }
        self.resolve_see_path(self.see_symbol_type(symbol_idx)?.clone(), name, &ends)
    }

    /// The member `name` leads to from its prefix ending at `ends[0]`, which is a
    /// `ty`, through the prefixes ending at the rest of `ends`.
    fn resolve_see_path(&self, mut ty: ValueType, name: &str, ends: &[usize]) -> Option<SeeTarget> {
        let last = ends.len().checked_sub(2)?;
        for (i, bounds) in ends.windows(2).enumerate() {
            let field = &name[bounds[0] + 1..bounds[1]];
            let tables = Self::extract_all_table_indices(&ty);
            if i == last {
                return self.see_member(&ty, &tables, field);
            }
            if tables.iter().any(|&table| self.ir.has_accessor(table, field)) {
                continue;
            }
            ty = self.see_member_type(&ty, &tables, field)?;
        }
        None
    }

    /// The member `field` of a value of type `ty`, which holds `tables`.
    fn see_member(&self, ty: &ValueType, tables: &[TableIndex], field: &str) -> Option<SeeTarget> {
        if let Some((table, expr)) = self.find_field_in_tables(tables, field) {
            return Some(SeeTarget::Field { table, name: field.to_string(), expr });
        }
        if tables.iter().any(|&table| self.ir.is_global_env(table))
            && let Some(symbol_idx) = self.see_global(field)
        {
            return Some(SeeTarget::Symbol(symbol_idx, field.to_string()));
        }
        Some(SeeTarget::ShapeField {
            name: field.to_string(),
            ty: shape_field_type(ty, field)?,
            definition: ty.collect_shape_field_def(field).cloned(),
        })
    }

    /// The type of the member `field` of a value of type `ty`, which holds `tables`,
    /// for the name after it to be looked up on.
    fn see_member_type(&self, ty: &ValueType, tables: &[TableIndex], field: &str) -> Option<ValueType> {
        self.find_field_in_tables(tables, field)
            .and_then(|(table, _)| self.resolve_field_type(self.get_field(table, field)?))
            .filter(|ty| !Self::extract_all_table_indices(ty).is_empty())
            .or_else(|| tables.iter().find_map(|&table| self.resolve_field_or_g_env(table, field)).map(|table| ValueType::Table(Some(table))))
            .or_else(|| shape_field_type(ty, field))
    }

    /// The parameter `name` of the function the doc comment at `site` is on.
    fn documented_param(&self, name: &str, site: SeeSite) -> Option<SymbolIndex> {
        self.func(site.documents()?).args.iter().copied()
            .find(|&param| matches!(&self.sym(param).id, SymbolIdentifier::Name(n) if n == name))
    }

    /// The variable a `@see` name starts with; see [`Self::resolve_see_name`].
    fn see_root_symbol(&self, name: &str, site: SeeSite) -> Option<SymbolIndex> {
        let SeeSite::Here { scope, offset, documents } = site else {
            return self.see_global(name);
        };
        let id = SymbolIdentifier::Name(name.to_string());
        let symbol_idx = self.get_symbol_at(&id, scope, offset);
        // `---@see assert` over `local function assert()` means the global.
        let symbol_idx = match (symbol_idx, documents) {
            (Some(own), Some(func_idx)) if self.declares_function(own, func_idx) => self.get_symbol_excluding(&id, scope, own),
            _ => symbol_idx,
        };
        // A doc comment can point at a local declared further down.
        symbol_idx.or_else(|| self.get_symbol(&id, scope))
    }

    /// Whether the local `symbol_idx`'s declaration is the definition of `func_idx`
    /// (`local function f()`, `local f = function()`).
    fn declares_function(&self, symbol_idx: SymbolIndex, func_idx: FunctionIndex) -> bool {
        if symbol_idx.is_external() || !self.ir.local_decl_symbols.contains(&symbol_idx) {
            return false;
        }
        let definition = &self.func(func_idx).def_node;
        self.sym(symbol_idx).versions.first().is_some_and(|v| {
            v.resolved_type == Some(ValueType::Function(Some(func_idx)))
                && v.def_node.start <= definition.start && definition.end <= v.def_node.end
        })
    }

    /// The global `name`, never this file's local of that name.
    fn see_global(&self, name: &str) -> Option<SymbolIndex> {
        self.ir.global_env_symbol(name).or_else(|| {
            let framexml = &self.ir.ext.framexml_scope0_symbols;
            framexml.get(&SymbolIdentifier::Name(name.to_string())).copied().filter(|_| self.ir.framexml_enabled)
        })
    }

    /// Whether this file binds its addon's namespace to `name` (`local _, ns = ...`).
    /// Files bind it to the same name by convention, so another file's `ns.Member`
    /// is a member of that file's namespace.
    fn names_addon_namespace(&self, name: &str) -> bool {
        self.get_symbol(&SymbolIdentifier::Name(name.to_string()), ScopeIndex(0))
            .and_then(|symbol_idx| Self::extract_table_idx(self.see_symbol_type(symbol_idx)?))
            .is_some_and(|table| self.ir.addon_ns_views.contains(&table))
    }

    /// The namespace of the addon the file at `location` belongs to: that of the
    /// innermost addon root holding it, in a workspace of several.
    fn addon_table_of(&self, location: &ExternalLocation) -> Option<TableIndex> {
        self.ir.ext.addon_tables.iter()
            .filter(|(root, _)| location.path.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .map(|(_, &table)| table)
            .or(self.ir.ext.addon_table_idx)
    }

    fn see_symbol_type(&self, symbol_idx: SymbolIndex) -> Option<&ValueType> {
        self.sym(symbol_idx).versions.iter().rev().find_map(|v| v.resolved_type.as_ref())
    }

    /// Every place `target` is defined, primary first.
    fn see_target_definitions(&self, target: &SeeTarget) -> Vec<DefinitionResult> {
        match target {
            SeeTarget::Type(name) => {
                let classes = self.class_definitions_by_name(name);
                if classes.is_empty() { self.alias_definitions_by_name(name) } else { classes }
            }
            &SeeTarget::Symbol(symbol_idx, _) if symbol_idx.is_external() => self.external_symbol_definitions(symbol_idx),
            &SeeTarget::Symbol(symbol_idx, _) => self.sym(symbol_idx).versions.first()
                .map(|v| DefinitionResult::Local(TextRange::new(TextSize::from(v.def_node.start), TextSize::from(v.def_node.end))))
                .into_iter()
                .collect(),
            SeeTarget::Field { table, name, expr } => {
                // An addon's own namespace table locates its own write, where a
                // function two addons define under one name is one of theirs.
                let own_write = self.ir.ext.addon_tables.values().any(|t| t == table)
                    .then(|| self.ir.ext.field_locations.get(table)?.get(name))
                    .flatten();
                match own_write {
                    Some(location) => vec![DefinitionResult::External(location.clone())],
                    None => self.field_definitions(*table, name, *expr),
                }
            }
            SeeTarget::ShapeField { definition, .. } => definition.clone().map(DefinitionResult::External).into_iter().collect(),
        }
    }

    /// The one place a hover links `target` to.
    fn see_target_link(&self, target: &SeeTarget) -> Option<DefinitionResult> {
        match target {
            SeeTarget::Type(name) => self.type_name_definition(name),
            _ => self.see_target_definitions(target).into_iter().next(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::see_name;

    #[test]
    fn see_name_stops_where_the_name_does() {
        for (text, name) in [
            ("CreateFrame", "CreateFrame"),
            ("Frame:SetPoint", "Frame:SetPoint"),
            ("Codec:Encode(str, level)", "Codec:Encode"),
            ("Codec.Encode to write one", "Codec.Encode"),
            ("Codec.Encode.", "Codec.Encode"),
            ("Codec, Reader", "Codec"),
            ("Codec: reads one", "Codec"),
            ("Codec:Encode:", "Codec:Encode"),
            ("Lib-1.0.Column", "Lib-1.0.Column"),
            ("Окно.Показать", "Окно.Показать"),
        ] {
            assert_eq!(see_name(text), Some(name), "{text}");
        }
        for text in ["", "https://example.com/docs", "src/codec.c", "codec::encode", ":Encode", "<https://example.com>", "a@b"] {
            assert_eq!(see_name(text), None, "{text}");
        }
    }
}
