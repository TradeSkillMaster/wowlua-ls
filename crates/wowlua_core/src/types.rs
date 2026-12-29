use crate::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::ast::Operator;

/// What kind of `@enum` a table is (if any). Number enums are bidirectionally
/// compatible with `number`; string enums with `string`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum EnumKind {
    #[default]
    NotEnum,
    Number,
    String,
}

/// Result of classifying an enum table's field value types.
pub struct EnumFieldClassification {
    pub has_number: bool,
    pub has_string: bool,
    pub has_other: bool,
}

impl EnumFieldClassification {
    /// Classify a sequence of resolved field types.
    pub fn from_types<'a>(types: impl Iterator<Item = Option<&'a ValueType>>) -> Self {
        let mut result = Self { has_number: false, has_string: false, has_other: false };
        for vt in types {
            match vt {
                Some(ValueType::Number) => result.has_number = true,
                Some(ValueType::String(_)) => result.has_string = true,
                Some(ValueType::Any) | Some(ValueType::Nil) | None => {}
                Some(_) => result.has_other = true,
            }
        }
        result
    }

    /// Determine the appropriate `EnumKind` from the classification.
    /// Returns `Number` for all-number, `String` for all-string, `Number` as
    /// fallback for mixed/other (the diagnostic catches these cases).
    pub fn to_enum_kind(&self) -> EnumKind {
        match (self.has_number || self.has_other, self.has_string) {
            (true, false) => EnumKind::Number,
            (false, true) => EnumKind::String,
            // Mixed, other-only, or empty: default to Number (diagnostic will warn)
            _ => EnumKind::Number,
        }
    }
}

impl EnumKind {
    pub fn is_enum(self) -> bool {
        self != EnumKind::NotEnum
    }

    /// The value type for members of this enum kind.
    pub fn value_type(self) -> ValueType {
        match self {
            EnumKind::String => ValueType::String(None),
            EnumKind::Number | EnumKind::NotEnum => ValueType::Number,
        }
    }
}

/// Lightweight source location pointer for symbol/function definitions.
/// Stores byte range and an optional `NodeId` for O(1) tree lookup.
/// External symbols (stubs) use `DefNode::DUMMY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct DefNode {
    pub start: u32,
    pub end: u32,
    pub node_id: Option<crate::syntax::tree::NodeId>,
}

impl DefNode {
    pub const DUMMY: DefNode = DefNode { start: 0, end: 2, node_id: None };

    /// Create a DefNode from a SyntaxNode, capturing both byte range and NodeId.
    pub fn from_node(node: crate::syntax::SyntaxNode<'_>) -> Self {
        let r = node.text_range();
        Self {
            start: u32::from(r.start()),
            end: u32::from(r.end()),
            node_id: Some(node.id),
        }
    }
}

/// Convert 0-based line and character to a byte offset within `text`.
pub fn position_to_offset(text: &str, line: u32, character: u32) -> u32 {
    let mut offset = 0u32;
    for (i, line_text) in text.split('\n').enumerate() {
        if i == line as usize {
            return offset + character.min(line_text.len() as u32);
        }
        offset += line_text.len() as u32 + 1;
    }
    text.len() as u32
}

// ── Signature Help result types ────────────────────────────────────────────────

pub struct SignatureInfo {
    pub label: String,
    pub params: Vec<String>,
    pub param_docs: Vec<Option<HoverDoc>>,
    pub doc: Option<HoverDoc>,
}

pub struct HoverResult {
    pub type_str: String,
    pub doc: Option<HoverDoc>,
}

/// The doc of a hover or a signature: markdown, and the stretches of it that name
/// a symbol a `@see` or `{@link}` refers to, which a client can be given as links.
#[derive(Debug, Clone, Default)]
pub struct HoverDoc {
    pub text: String,
    /// In order of position in `text`.
    pub links: Vec<HoverDocLink>,
}

/// A name in a [`HoverDoc`] and where what it names is defined.
#[derive(Debug, Clone)]
pub struct HoverDocLink {
    /// The name's byte range in [`HoverDoc::text`].
    pub range: std::ops::Range<usize>,
    pub definition: DefinitionResult,
}

impl HoverDoc {
    /// `sections` one after the other, with `separator` between them. `None`
    /// when there are none.
    pub fn join(sections: impl IntoIterator<Item = HoverDoc>, separator: &str) -> Option<HoverDoc> {
        sections.into_iter().reduce(|mut doc, section| {
            doc.text.push_str(separator);
            doc.append(section);
            doc
        })
    }

    /// Put `other` right after this doc.
    pub fn append(&mut self, other: HoverDoc) {
        let at = self.text.len();
        self.text.push_str(&other.text);
        self.links.extend(other.links.into_iter().map(|link| HoverDocLink {
            range: link.range.start + at..link.range.end + at,
            ..link
        }));
    }
}

impl From<String> for HoverDoc {
    fn from(text: String) -> Self {
        HoverDoc { text, links: Vec::new() }
    }
}

impl std::ops::Deref for HoverDoc {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FieldAccessKind {
    Dot,
    Colon,
}

pub struct SignatureHelpResult {
    pub signatures: Vec<SignatureInfo>,
    pub active_signature: Option<u32>,
    pub active_parameter: u32,
}

// ── Inlay Hint result types ──────────────────────────────────────────────────

#[derive(Debug)]
pub enum InlayHintKindTag {
    Parameter,
    Type,
}

#[derive(Debug)]
pub struct InlayHintData {
    pub position: u32,
    pub label: String,
    pub kind: InlayHintKindTag,
    pub padding_left: bool,
    pub padding_right: bool,
}

pub struct InlayHintConfig {
    pub parameter_names: bool,
    pub variable_types: bool,
    pub function_return_types: bool,
    pub for_variable_types: bool,
    pub parameter_types: bool,
    pub chained_return_types: bool,
}

pub struct CodeLensConfig {
    pub references: bool,
    pub implementations: bool,
    pub overrides: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ExternalLocation {
    pub path: PathBuf,
    pub start: u32,
    pub end: u32,
    /// Byte range of just the name token (for precise diagnostic underlines).
    /// Falls back to `start..end` when not available.
    #[serde(default)]
    pub name_start: u32,
    #[serde(default)]
    pub name_end: u32,
    /// For a location an analysis of the file found — the definitions of the fields
    /// a table shape lifted from a file carries ([`TableShape::field_defs`]) — the
    /// [`text_hash`] of the text it read: an open file's buffer, else its content on
    /// disk, at the time. The offsets index that text, not the one the cross-file
    /// index scanned. Runtime only — `#[serde(skip)]`.
    #[serde(skip)]
    pub analyzed_in: Option<u64>,
}

impl ExternalLocation {
    /// A location an analysis of the file at `path` found at `start..end` in the text
    /// whose [`text_hash`] is `text`.
    pub fn analyzed(path: PathBuf, start: u32, end: u32, text: u64) -> Self {
        Self { path, start, end, name_start: start, name_end: end, analyzed_in: Some(text) }
    }
}

/// A fingerprint of a file's text, naming the version of it a location was computed
/// from ([`ExternalLocation::analyzed_in`]).
pub fn text_hash(text: &str) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::hash::DefaultHasher::new();
    hasher.write(text.as_bytes());
    hasher.finish()
}

#[derive(Debug, Clone)]
pub enum DefinitionResult {
    Local(crate::syntax::TextRange),
    External(ExternalLocation),
}

// ── Code lens ─────────────────────────────────────────────────────────────────

pub struct CodeLensTarget {
    pub name: String,
    pub def_start: u32,
    pub def_end: u32,
    /// Byte offset within the function name token (for `reference_target_at`).
    pub name_offset: u32,
}

// ── Document symbols ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentSymbolKind {
    Function,
    Method,
    Class,
    Variable,
    Block,
}

#[derive(Debug, Clone)]
pub struct DocumentSymbolEntry {
    pub name: String,
    pub detail: Option<String>,
    pub kind: DocumentSymbolKind,
    pub range: DefNode,
    pub selection_range: DefNode,
    pub children: Vec<DocumentSymbolEntry>,
    pub deprecated: bool,
}

impl DocumentSymbolEntry {
    pub fn range_start(&self) -> u32 { self.range.start }
    pub fn range_end(&self) -> u32 { self.range.end }
}

// ── Code lens ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum CodeLensKind {
    Implementations { count: usize, class_name: String },
    /// A method that overrides `parent_class`'s method of the same name.
    /// `parent_defs` are the overridden (parent) method's definition site(s),
    /// resolved at lens-build time so the "overrides X" lens navigates straight
    /// to the parent — empty if the parent method's location can't be resolved.
    Overrides { parent_class: String, parent_defs: Vec<DefinitionResult> },
}

#[derive(Debug, Clone)]
pub struct CodeLensData {
    pub range_start: u32,
    pub range_end: u32,
    pub kind: CodeLensKind,
}

// ── Types ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ValueType {
    Any,
    Nil,
    Boolean(Option<bool>),
    Number,
    String(Option<String>),
    Function(Option<FunctionIndex>),
    Table(Option<TableIndex>),
    Union(Vec<ValueType>),
    Intersection(Vec<ValueType>),  // T & U — has all properties of every member
    /// Generic type parameter (`T`), a variadic one (`...M`), or an indexed access
    /// of one (`T[K]`, [`ValueType::indexed_access`]), by its spelling.
    TypeVariable(String),
    Userdata,
    Thread,
    /// Nominally distinct alias: `@alias (opaque) PlayerID number`.
    /// The String is the alias name, the Box<ValueType> is the resolved inner type.
    OpaqueAlias(String, Box<ValueType>),
    /// Number-literal type from an annotation, e.g. `@return (0, nil, nil)`.
    /// The String preserves the source spelling (`0`, `-1`, `0xFF`) so the type
    /// keeps `Eq`/`Hash` (f64 does not) and matches the `number_literals`
    /// convention used elsewhere. Decays to plain `Number` under arithmetic.
    /// Kept before the runtime-only variants below so adding it didn't shift
    /// serde variant indices in the precomputed-stub blob.
    NumberLiteral(String),
    /// Deferred `keyof X` type: a string that is one of `X`'s field/method names.
    /// The String is the target — `self` (resolved to the call receiver) or a
    /// class/generic name. Carried unresolved through param/overload/intersection
    /// types and flattened to a `Union` of the target's key string-literals at each
    /// call site (`resolve_call`), so type-checking and completion reuse the normal
    /// string-enum machinery. Behaves like a plain `string` in `is_assignable_to`
    /// until flattened. Kept before the runtime-only variants below to hold a stable
    /// serialized index.
    KeyOf(String),
    /// A value that may be a WoW secret (retail 12.x): tainted code can store and
    /// pass it, but inspecting it errors — see `crate::secrets`. Blizzard never
    /// marks a value unconditionally secret, so this is the only secrecy state;
    /// `make_union` folds a hand-written `T|secret<T>` into it. Only wraps
    /// scalar-like types — construct via [`ValueType::secret_of`]. `Secret(Any)`
    /// is the secrecy type-guard wildcard ([`ValueType::secret_guard`]).
    /// Serialized in the stub blob, so kept before the runtime-only variants.
    Secret(Box<ValueType>),
    /// String literals the game compares without regard to case — an
    /// `@alias (case-insensitive)` such as `FramePoint`: the client takes
    /// `"topleft"` for `"TOPLEFT"`. The inner type holds the canonical spellings
    /// (a string literal or a union of them — build with
    /// [`ValueType::case_insensitive`]), which completion offers and display
    /// shows. A string literal equal to one of them ignoring ASCII case stands
    /// for that member ([`ValueType::fold_case_to`]); otherwise the wrapper is
    /// transparent, like an opaque alias. Serialized in the stub blob, so kept
    /// before the runtime-only variants.
    CaseInsensitive(Box<ValueType>),
    /// Inline function signature produced by the cross-file harvest lift when a
    /// deferred function returns a *local* function value. The local arena index
    /// is meaningless cross-file, so the callable's signature (params + return
    /// types) is carried inline for lossless presentation and assignability.
    /// Runtime-only — never serialized into the precomputed-stub blob, so it is
    /// appended after `NumberLiteral` to keep the blob's variant indices stable.
    FunctionSig(Box<FunctionShape>),
    /// Inline anonymous table shape produced by the cross-file harvest lift when
    /// a deferred function returns a class instance carrying per-file overlay
    /// fields (`frame.DropDown = ...` on a `CreateFrame` result). The local arena
    /// index is meaningless cross-file, so the injected fields are carried inline
    /// (name → already-resolved ext type) for lossless field access, completion,
    /// and hover. Almost always appears as a member of an `Intersection` with the
    /// instance's ext class (`Frame & { DropDown: ... }`). Runtime-only — never
    /// serialized into the precomputed-stub blob, so it is appended after
    /// `FunctionSig` to keep the blob's variant indices stable.
    TableShape(Box<TableShape>),
}

/// The kinds of key a table's elements are written and read under, as a bitmask.
/// `LIST` is a position in the table's list part: an append, a stored value
/// (`table.insert`), what `ipairs` or `unpack` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyKinds(u8);

impl KeyKinds {
    pub const NONE: KeyKinds = KeyKinds(0);
    pub const LIST: KeyKinds = KeyKinds(1);
    pub const NUMBER: KeyKinds = KeyKinds(1 << 1);
    pub const STRING: KeyKinds = KeyKinds(1 << 2);
    pub const BOOLEAN: KeyKinds = KeyKinds(1 << 3);
    /// A table, function, userdata or thread.
    pub const OBJECT: KeyKinds = KeyKinds(1 << 4);
    pub const ANY: KeyKinds = KeyKinds((1 << 5) - 1);

    pub fn and(self, other: KeyKinds) -> KeyKinds {
        KeyKinds(self.0 | other.0)
    }

    pub fn without(self, other: KeyKinds) -> KeyKinds {
        KeyKinds(self.0 & !other.0)
    }

    pub fn meets(self, other: KeyKinds) -> bool {
        self.0 & other.0 != 0
    }
}

/// What a table whose element type is inferred holds under each kind of key, for one
/// holding different values under different ones: a list that is also a lookup
/// (`tinsert(names, name)`, `names[name] = true`) lists strings and maps them to
/// booleans. Its `value_type` is the union of them all.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElementsByKey(pub Vec<(KeyKinds, ValueType)>);

impl ElementsByKey {
    /// The elements a key of `kinds` reads: `None` when nothing is written under
    /// one. A list read of a table nothing appends to takes what number keys hold.
    pub fn under(&self, kinds: KeyKinds) -> Option<ValueType> {
        let held = |kinds: KeyKinds| {
            let held: Vec<ValueType> = self.0.iter()
                .filter(|(k, _)| k.meets(kinds))
                .map(|(_, ty)| ty.clone())
                .collect();
            (!held.is_empty()).then(|| ValueType::make_union(held))
        };
        held(kinds).or_else(|| (kinds == KeyKinds::LIST).then(|| held(KeyKinds::NUMBER)).flatten())
    }
}

/// The base and key of the type variable `name` when it is an indexed access
/// (`T[K]`, [`ValueType::indexed_access`]).
pub fn split_indexed_access(name: &str) -> Option<(&str, &str)> {
    name.strip_suffix(']')?.split_once('[')
}

/// Whether the type variable `name` is the generic `generic` or an indexed access
/// naming it as its base or in its key.
pub fn type_variable_mentions(name: &str, generic: &str) -> bool {
    name == generic || split_indexed_access(name).is_some_and(|(base, key)| {
        base == generic || key.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| word == generic)
    })
}

/// Inline anonymous table type carried by [`ValueType::TableShape`]. Minimal by
/// design: an ordered (sorted-by-name, for deterministic output) list of
/// `field → type` pairs, where each type is already in ext-index space.
///
/// `field_defs` carries each field's cross-file *definition location* (the
/// `recv.field = …` assignment in the factory body), so go-to-definition on an
/// injected field carried cross-file can jump to its source. It is additive
/// navigation metadata: it is **excluded from `PartialEq`** (see the manual impl)
/// so two shapes with the same fields stay type-equal regardless of where each
/// field was defined, and `fields` consumers are entirely unaffected.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TableShape {
    pub fields: Vec<(String, ValueType)>,
    #[serde(default)]
    pub field_defs: Vec<(String, ExternalLocation)>,
    /// Inline array element type (`T[]`) or map value type (`table<K, V>`) when
    /// this shape carries a container element type. `None` for a pure record
    /// shape. Without it, an anonymous `string[]` would decay to bare `table`
    /// crossing a file boundary — a plain field list (like the coarse cross-file
    /// channel) carries only named `(field, type)` pairs, never an array/map
    /// element type.
    ///
    /// Runtime-only (`#[serde(skip)]`, matching the runtime-only fields on
    /// `TableInfo`): a `TableShape` is constructed exclusively by the deferred
    /// cross-file lift (`analysis::deferred`) and never by stub generation, so it
    /// never round-trips through the precomputed-stub blob. Skipping (rather than
    /// `serde(default)`) is deliberate: the blob is bincode — positional, not
    /// self-describing — so `default` would NOT backfill a missing trailing field;
    /// appending a serialized field would byte-shift-corrupt an old same-version
    /// blob. `skip` keeps these out of the layout entirely, avoiding that footgun.
    #[serde(skip)]
    pub value_type: Option<Box<ValueType>>,
    /// Map key type, paired with `value_type` for `table<K, V>`. `None` alongside
    /// a set `value_type` renders as an array (`V[]`). Runtime-only; see
    /// `value_type` for why this is `#[serde(skip)]`.
    #[serde(skip)]
    pub key_type: Option<Box<ValueType>>,
    /// A record lifted from a table its file reads a key naming none of its fields
    /// as any field's value or `nil` — one nothing writes elements into under
    /// run-time keys — read so in other files too. Runtime-only, like `value_type`.
    #[serde(skip)]
    pub closed: bool,
    /// The type a builder's calls built (`@builds-field`): as a class's type argument,
    /// its fields are all the keys of `keyof` it. Runtime-only, like `value_type`.
    #[serde(skip)]
    pub built: bool,
    /// The container's elements are typed by what its file writes there under various
    /// keys, not by an author. Runtime-only, like `value_type`.
    #[serde(skip)]
    pub filled: bool,
    /// See [`TableInfo::elements_by_key`]. Runtime-only, like `value_type`.
    #[serde(skip)]
    pub elements_by_key: Option<Box<ElementsByKey>>,
    /// The shape stands for a generic class with type args inside another type, as
    /// [`TableInfo::instance_of`] does, and holds nothing else. Runtime-only, like
    /// `value_type`.
    #[serde(skip)]
    pub instance_of: Option<Box<ClassInstance>>,
}

// Locations are navigation metadata, not part of the type's structural identity.
// The container element types (`value_type`/`key_type`) ARE structural.
impl PartialEq for TableShape {
    fn eq(&self, other: &Self) -> bool {
        self.fields == other.fields
            && self.value_type == other.value_type
            && self.key_type == other.key_type
            && self.elements_by_key == other.elements_by_key
            && self.instance_of == other.instance_of
    }
}

impl TableShape {
    /// Build a shape from `field → type` pairs, sorting by name so equal field
    /// sets compare equal and hover/completion output is stable.
    pub fn new(fields: Vec<(String, ValueType)>) -> Self {
        Self::new_with_defs(fields, Vec::new())
    }

    /// Like [`new`](Self::new) but also carries per-field definition locations.
    pub fn new_with_defs(
        mut fields: Vec<(String, ValueType)>,
        mut field_defs: Vec<(String, ExternalLocation)>,
    ) -> Self {
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        field_defs.sort_by(|a, b| a.0.cmp(&b.0));
        TableShape { fields, field_defs, value_type: None, key_type: None, closed: false, built: false, filled: false, elements_by_key: None, instance_of: None }
    }

    /// The shape standing for `class<type_args>`.
    pub fn new_instance(class: TableIndex, type_args: Vec<ValueType>) -> Self {
        TableShape { instance_of: Some(Box::new(ClassInstance { class, type_args })), ..Self::new(Vec::new()) }
    }

    /// Whether the shape is a record: named fields alone.
    pub fn is_record(&self) -> bool {
        self.value_type.is_none() && self.key_type.is_none() && self.instance_of.is_none()
    }

    /// Build a container shape carrying an array/map element type (and optionally
    /// named fields too). `key` is `None` for an array (`value[]`), `Some` for a
    /// map (`table<key, value>`).
    pub fn new_container(
        fields: Vec<(String, ValueType)>,
        key: Option<ValueType>,
        value: ValueType,
    ) -> Self {
        let mut s = Self::new(fields);
        s.value_type = Some(Box::new(value));
        s.key_type = key.map(Box::new);
        s
    }

    /// The key and element types of a container shape — an array (`T[]`) is
    /// keyed by `number` — or `None` for a record.
    pub fn container_types(&self) -> Option<(ValueType, &ValueType)> {
        let value = self.value_type.as_deref()?;
        Some((self.key_type.as_deref().cloned().unwrap_or(ValueType::Number), value))
    }

    /// What a key of `kinds` reads from a container shape.
    pub fn element_under(&self, kinds: KeyKinds) -> Option<ValueType> {
        self.elements_by_key.as_ref()
            .and_then(|elements| elements.under(kinds))
            .or_else(|| self.value_type.as_deref().cloned())
    }

    /// Whether this is a map container (`table<K, V>`) rather than an array.
    pub fn is_map(&self) -> bool {
        self.key_type.is_some()
    }

    /// The declared type of `name`, if this shape carries it.
    pub fn field(&self, name: &str) -> Option<&ValueType> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    /// The cross-file definition location of `name`, if this shape carries one.
    pub fn field_def(&self, name: &str) -> Option<&ExternalLocation> {
        self.field_defs.iter().find(|(n, _)| n == name).map(|(_, l)| l)
    }
}

/// Inline function signature carried by [`ValueType::FunctionSig`]. Minimal by
/// design: only the cross-file-meaningful surface (parameter names/types and
/// return types), not the ~80 fields of [`Function`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FunctionShape {
    pub params: Vec<ShapeParam>,
    pub returns: Vec<ValueType>,
    pub is_vararg: bool,
}

/// One parameter of a [`FunctionShape`]. `ty` is the display type with nil
/// already stripped when `optional` is set (the `?` suffix conveys optionality).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ShapeParam {
    pub name: String,
    pub ty: ValueType,
    pub optional: bool,
}

impl ValueType {
    /// Strip all `OpaqueAlias` (and `Secret`, `CaseInsensitive`) wrappers,
    /// returning a reference to the innermost underlying type. The wrappers are
    /// transparent to structure: field lookups, calls and operators work on the
    /// wrapped value.
    pub fn strip_opaque(&self) -> &ValueType {
        let mut t = self;
        while let ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) = t {
            t = inner;
        }
        t
    }

    /// `t` compared without regard to case: its string-literal members are
    /// wrapped together in [`ValueType::CaseInsensitive`], and any other member
    /// (`nil`, `number`, a class) stays outside the wrapper, so the wrapper only
    /// ever holds string literals. A type with no string literals is unchanged.
    pub fn case_insensitive(t: ValueType) -> ValueType {
        let members = match t {
            ValueType::Union(members) => members,
            ValueType::CaseInsensitive(_) => return t,
            other => vec![other],
        };
        let (literals, rest): (Vec<ValueType>, Vec<ValueType>) = members.into_iter()
            .partition(|m| matches!(m, ValueType::String(Some(_)) | ValueType::CaseInsensitive(_)));
        if literals.is_empty() {
            return ValueType::make_union(rest);
        }
        let literals = literals.into_iter()
            .map(|m| match m {
                ValueType::CaseInsensitive(inner) => *inner,
                other => other,
            })
            .collect();
        let mut out = vec![ValueType::CaseInsensitive(Box::new(ValueType::make_union(literals)))];
        out.extend(rest);
        ValueType::make_union(out)
    }

    /// This type with its top-level case-insensitive members spelled out as their
    /// canonical literals (`CaseInsensitive("A" | "B") | nil` → `"A" | "B" | nil`):
    /// what display shows, so a formatter sees the union it would for an exact
    /// alias. `None` when there is no such member.
    pub fn spell_out_case_insensitive(&self) -> Option<ValueType> {
        match self {
            ValueType::CaseInsensitive(inner) => Some((**inner).clone()),
            ValueType::Union(members) if members.iter().any(|m| matches!(m, ValueType::CaseInsensitive(_))) => {
                Some(ValueType::make_union(members.iter().map(|m| match m {
                    ValueType::CaseInsensitive(inner) => (**inner).clone(),
                    other => other.clone(),
                }).collect()))
            }
            _ => None,
        }
    }

    /// `self` with each string literal that equals a string literal of
    /// `canonical` ignoring ASCII case respelled as that member — what the game
    /// reads it as when comparing to `canonical` without regard to case. Other
    /// members are unchanged.
    pub fn fold_case_to(&self, canonical: &ValueType) -> ValueType {
        fn canonical_spelling<'a>(canonical: &'a ValueType, s: &str) -> Option<&'a str> {
            match canonical {
                ValueType::String(Some(c)) if c.eq_ignore_ascii_case(s) => Some(c),
                ValueType::Union(members) => members.iter().find_map(|m| canonical_spelling(m, s)),
                _ => None,
            }
        }
        match self {
            ValueType::String(Some(s)) => match canonical_spelling(canonical, s) {
                Some(c) => ValueType::String(Some(c.to_string())),
                None => self.clone(),
            },
            ValueType::Union(members) => {
                ValueType::make_union(members.iter().map(|m| m.fold_case_to(canonical)).collect())
            }
            ValueType::Secret(inner) => ValueType::Secret(Box::new(inner.fold_case_to(canonical))),
            // Another case-insensitive type's members may be spelled differently
            // (`"TopLeft"` where `canonical` has `"TOPLEFT"`).
            ValueType::CaseInsensitive(inner) => ValueType::CaseInsensitive(Box::new(inner.fold_case_to(canonical))),
            other => other.clone(),
        }
    }

    /// Collect inline `TableShape` field types for `field` across this type,
    /// recursing into `Union`/`Intersection` members and unwrapping opaque
    /// aliases. Each pushed type is already in ext-index space (the shape carries
    /// resolved types). A record holding elements under run-time string keys as
    /// well reads a field it lacks as one of them. Empty when no shape member
    /// declares `field`.
    pub fn collect_shape_field_types(&self, field: &str, out: &mut Vec<ValueType>) {
        match self {
            ValueType::TableShape(shape) => {
                if let Some(t) = shape.field(field) {
                    out.push(t.clone());
                } else if !shape.fields.is_empty()
                    && matches!(shape.key_type.as_deref(), Some(ValueType::String(None)))
                    && let Some(elements) = shape.value_type.as_deref()
                {
                    out.push(elements.clone());
                }
            }
            ValueType::Union(members) | ValueType::Intersection(members) => {
                for m in members {
                    m.collect_shape_field_types(field, out);
                }
            }
            ValueType::OpaqueAlias(_, inner) => inner.collect_shape_field_types(field, out),
            _ => {}
        }
    }

    /// The inline `TableShape` containers (`T[]` / `table<K, V>` carried
    /// cross-file) of this type, recursing into `Union`/`Intersection` members
    /// and unwrapping opaque aliases.
    pub fn collect_shape_containers<'a>(&'a self, out: &mut Vec<&'a TableShape>) {
        match self {
            ValueType::TableShape(shape) if shape.value_type.is_some() => out.push(shape),
            ValueType::Union(members) | ValueType::Intersection(members) => {
                for m in members {
                    m.collect_shape_containers(out);
                }
            }
            ValueType::OpaqueAlias(_, inner) => inner.collect_shape_containers(out),
            _ => {}
        }
    }

    /// The cross-file definition location of `field` carried by an inline
    /// `TableShape` member of this type (recursing into `Union`/`Intersection`,
    /// unwrapping opaque aliases). Returns the first match — used by
    /// go-to-definition on an injected field. `None` when no shape member carries
    /// a location for `field`.
    pub fn collect_shape_field_def(&self, field: &str) -> Option<&ExternalLocation> {
        match self {
            ValueType::TableShape(shape) => shape.field_def(field),
            ValueType::Union(members) | ValueType::Intersection(members) => {
                members.iter().find_map(|m| m.collect_shape_field_def(field))
            }
            ValueType::OpaqueAlias(_, inner) => inner.collect_shape_field_def(field),
            _ => None,
        }
    }

    /// All field names declared by inline `TableShape` members of this type
    /// (recursing into `Union`/`Intersection`). Used by completion to surface the
    /// injected fields carried cross-file.
    pub fn collect_shape_field_names(&self, out: &mut Vec<String>) {
        match self {
            ValueType::TableShape(shape) => {
                out.extend(shape.fields.iter().map(|(n, _)| n.clone()));
            }
            ValueType::Union(members) | ValueType::Intersection(members) => {
                for m in members {
                    m.collect_shape_field_names(out);
                }
            }
            ValueType::OpaqueAlias(_, inner) => inner.collect_shape_field_names(out),
            _ => {}
        }
    }

    /// Strip all `OpaqueAlias` (and `Secret`, `CaseInsensitive`) wrappers, consuming self.
    pub fn into_strip_opaque(self) -> ValueType {
        let mut t = self;
        while let ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) = t {
            t = *inner;
        }
        t
    }

    /// Decay a number-literal type to plain `Number`. We don't model numeric
    /// ranges, so under arithmetic/comparison a literal behaves like any number
    /// and the result is a plain number, not a literal. A union decays member-wise,
    /// so a numeric `@alias` (`100 | 80 | 60`) is `number` and `100 | nil` is
    /// `number | nil`.
    pub fn into_decay_number_literal(self) -> ValueType {
        match self {
            ValueType::NumberLiteral(_) => ValueType::Number,
            ValueType::Secret(inner) => ValueType::Secret(Box::new(inner.into_decay_number_literal())),
            ValueType::Union(members) if members.iter().any(|m| matches!(m, ValueType::NumberLiteral(_))) => {
                ValueType::make_union(members.into_iter().map(ValueType::into_decay_number_literal).collect())
            }
            other => other,
        }
    }

    /// Whether [`Self::into_decay_number_literal`] gives plain `number`: a number,
    /// a number literal, or a union of them (a numeric `@alias`).
    pub fn decays_to_number(&self) -> bool {
        match self {
            ValueType::Number | ValueType::NumberLiteral(_) => true,
            ValueType::Union(members) => !members.is_empty() && members.iter().all(ValueType::decays_to_number),
            _ => false,
        }
    }

    pub fn can_concat_to_string(&self) -> bool {
        match self {
            ValueType::Any => true,
            ValueType::Nil => false,
            ValueType::Boolean(_) => false,
            ValueType::Number => true,
            ValueType::NumberLiteral(_) => true,
            ValueType::String(_) => true,
            ValueType::KeyOf(_) => true,
            ValueType::Function(_) => false,
            ValueType::FunctionSig(_) => false,
            ValueType::Table(_) => false,
            ValueType::TableShape(_) => false,
            ValueType::Union(types) => types.iter().all(|t| t.can_concat_to_string()),
            ValueType::Intersection(_) => false,
            ValueType::TypeVariable(_) => false,
            ValueType::Userdata => false,
            ValueType::Thread => false,
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => inner.can_concat_to_string(),
        }
    }

    /// Whether `..` with an operand of this type gives a string whenever it gives a
    /// value: every member concatenates ([`Self::can_concat_to_string`]) or is `nil`
    /// or a boolean, which raise an error instead, and one member concatenates. A
    /// member a `__concat` metamethod may handle (a table) leaves the result unknown.
    pub fn concat_yields_string(&self) -> bool {
        let members = match self {
            ValueType::Union(types) => types.as_slice(),
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => return inner.concat_yields_string(),
            other => std::slice::from_ref(other),
        };
        members.iter().all(|t| t.can_concat_to_string() || matches!(t, ValueType::Nil | ValueType::Boolean(_)))
            && members.iter().any(ValueType::can_concat_to_string)
    }

    /// Returns true if this type is guaranteed to be truthy in Lua (not nil, not false).
    /// Used by `or` resolution: `truthy_val or y` always evaluates to `truthy_val`.
    pub fn is_guaranteed_truthy(&self) -> bool {
        match self {
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => inner.is_guaranteed_truthy(),
            other => matches!(other,
                ValueType::Number
                | ValueType::NumberLiteral(_)
                | ValueType::String(_)
                | ValueType::KeyOf(_)
                | ValueType::Function(_)
                | ValueType::FunctionSig(_)
                | ValueType::Table(_)
                | ValueType::TableShape(_)
                | ValueType::Intersection(_)
                | ValueType::TypeVariable(_)
                | ValueType::Userdata
                | ValueType::Thread
                | ValueType::Boolean(Some(true))
            ),
        }
    }

    /// Returns true if this type is guaranteed to be falsy in Lua (nil or false).
    /// Used by `and` resolution: `falsy_val and y` always evaluates to `falsy_val`.
    pub fn is_guaranteed_falsy(&self) -> bool {
        match self {
            ValueType::Nil | ValueType::Boolean(Some(false)) => true,
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => inner.is_guaranteed_falsy(),
            _ => false,
        }
    }

    /// Whether every value of the type is plain — `nil`, a boolean, a number, a string,
    /// a member of an enum — so none can hold more than the type says. A table, a
    /// function or an unknown type can: a value's own type may say more of it.
    pub fn is_plain_value(&self, enum_kind_of: &dyn Fn(TableIndex) -> EnumKind) -> bool {
        match self {
            ValueType::Nil | ValueType::Boolean(_) | ValueType::Number | ValueType::NumberLiteral(_)
            | ValueType::String(_) | ValueType::KeyOf(_) => true,
            ValueType::Table(Some(idx)) => enum_kind_of(*idx).is_enum(),
            ValueType::Union(types) => types.iter().all(|t| t.is_plain_value(enum_kind_of)),
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => inner.is_plain_value(enum_kind_of),
            _ => false,
        }
    }

    /// The class a shape stands for with type args (`TableShape::instance_of`).
    pub fn carried_class(&self) -> Option<ValueType> {
        match self {
            ValueType::TableShape(shape) => shape.instance_of.as_ref().map(|instance| ValueType::Table(Some(instance.class))),
            _ => None,
        }
    }

    /// Check if `self` (actual type) is assignable to `expected` (parameter type).
    /// Table subclass checks require Analysis context and are handled separately.
    pub fn is_assignable_to(&self, expected: &ValueType) -> bool {
        if self == expected { return true; }
        if let Some(class) = self.carried_class() { return class.is_assignable_to(expected); }
        if let Some(class) = expected.carried_class() { return self.is_assignable_to(&class); }
        match (self, expected) {
            // Any is assignable to everything and everything is assignable to Any
            (ValueType::Any, _) | (_, ValueType::Any) => true,
            // An unresolved `keyof X` behaves like a plain string in both
            // directions — the precise key check happens once it is flattened to
            // a literal union at the call site (see `resolve_call`).
            (ValueType::KeyOf(_), _) => ValueType::String(None).is_assignable_to(expected),
            (_, ValueType::KeyOf(_)) => self.is_assignable_to(&ValueType::String(None)),
            // Secrecy doesn't change what a value is: a secret flows wherever its
            // underlying type does (the `secret-*` diagnostics own the misuse).
            (ValueType::Secret(inner), expected) => inner.is_assignable_to(expected),
            (actual, ValueType::Secret(inner)) => actual.is_assignable_to(inner),
            // The game compares a case-insensitive string without regard to case,
            // so a literal spelled `"topleft"` is the `"TOPLEFT"` member. A value of
            // the type flows outward as its canonical members.
            (actual, ValueType::CaseInsensitive(inner)) => actual.fold_case_to(inner).is_assignable_to(inner),
            (ValueType::CaseInsensitive(inner), expected) => inner.is_assignable_to(expected),
            // Nil assignable to any union containing nil (optional params)
            (ValueType::Nil, ValueType::Union(types)) => types.contains(&ValueType::Nil),
            // Boolean literal ↔ generic boolean are mutually assignable — we don't
            // model the runtime value of a plain `boolean`, so it may be any literal
            // (mirroring the Number/String rules below). The generic→literal direction
            // is load-bearing: an inferred table field widens `{ok = true}` to
            // `{ok: boolean}`, which must still satisfy a `{ok: true}` target. Two
            // *different* literals (`true` vs `false`) fall through to `false`; equal
            // literals hit the `self == expected` fast path above.
            (ValueType::Boolean(_), ValueType::Boolean(None))
            | (ValueType::Boolean(None), ValueType::Boolean(_)) => true,
            // Generic `string` is mutually assignable with any string type — we
            // don't model the runtime value of a plain `string`, mirroring the
            // NumberLiteral↔Number rule below. Two *different* string literals
            // are NOT assignable, so a literal-union enum like `"A"|"B"|"C"`
            // rejects `"x"`. Equal literals hit the `self == expected` fast path.
            (ValueType::String(None), ValueType::String(_))
            | (ValueType::String(_), ValueType::String(None)) => true,
            // Number literal ↔ generic number are mutually assignable (we don't
            // model numeric ranges, so a plain number may be any literal).
            (ValueType::NumberLiteral(_), ValueType::Number)
            | (ValueType::Number, ValueType::NumberLiteral(_)) => true,
            // Specific function/table assignable to generic
            (ValueType::Function(_), ValueType::Function(None)) => true,
            (ValueType::Table(_), ValueType::Table(None)) => true,
            // Generic assignable to specific (we don't know enough to reject)
            (ValueType::Function(None), ValueType::Function(_)) => true,
            (ValueType::Table(None), ValueType::Table(_)) => true,
            // Any specific function assignable to any other (no structural comparison)
            (ValueType::Function(Some(_)), ValueType::Function(Some(_))) => true,
            // Inline function signatures are assignable to/from any function type
            // (no structural comparison — they behave like a specific function).
            (ValueType::FunctionSig(_), ValueType::Function(_))
            | (ValueType::Function(_), ValueType::FunctionSig(_))
            | (ValueType::FunctionSig(_), ValueType::FunctionSig(_)) => true,
            // An inline table shape behaves like a concrete table instance: it is
            // permissively assignable to/from any table type (no structural
            // rejection — mirrors the FunctionSig rule above). Structural matching
            // against a `@class` target rides on the ext-class member of the
            // surrounding intersection, so a bare shape never needs to be rejected.
            (ValueType::TableShape(_), ValueType::Table(_))
            | (ValueType::Table(_), ValueType::TableShape(_))
            | (ValueType::TableShape(_), ValueType::TableShape(_)) => true,
            // Intersection-to-intersection: each expected member satisfied by some actual member
            (ValueType::Intersection(actuals), ValueType::Intersection(expecteds)) =>
                expecteds.iter().all(|e| actuals.iter().any(|a| a.is_assignable_to(e))),
            // Intersection is assignable to X if ANY member is (has all properties of every member)
            (ValueType::Intersection(types), expected) => types.iter().any(|t| t.is_assignable_to(expected)),
            // X is assignable to intersection if X is assignable to ALL members
            (actual, ValueType::Intersection(types)) => types.iter().all(|t| actual.is_assignable_to(t)),
            // All members of actual union must be assignable to expected
            (ValueType::Union(types), expected) => types.iter().all(|t| t.is_assignable_to(expected)),
            // Actual is one of the expected union members
            (actual, ValueType::Union(types)) => types.iter().any(|t| actual.is_assignable_to(t)),
            // TypeVariable accepts anything in either direction (can't validate generics structurally)
            (_, ValueType::TypeVariable(_)) | (ValueType::TypeVariable(_), _) => true,
            // Opaque aliases: different names are never assignable to each other
            (ValueType::OpaqueAlias(a, _), ValueType::OpaqueAlias(b, _)) if a != b => false,
            // Value → opaque: OK if assignable to inner type (Rule 2: literals/base values match)
            (actual, ValueType::OpaqueAlias(_, inner)) => actual.is_assignable_to(inner),
            // Opaque → value: OK if inner type assignable to expected (outward flow)
            (ValueType::OpaqueAlias(_, inner), expected) => inner.is_assignable_to(expected),
            _ => false,
        }
    }

    /// Remove Nil from a union type (for display when `?` already conveys optionality).
    pub fn strip_nil(&self) -> ValueType {
        match self {
            ValueType::Nil => ValueType::make_union(vec![]),
            ValueType::Union(types) => {
                let filtered: Vec<_> = types.iter().filter(|t| !matches!(t, ValueType::Nil)).cloned().collect();
                ValueType::make_union(filtered)
            }
            _ => self.clone(),
        }
    }

    /// Remove both Nil and `false` from a union (truthiness narrowing).
    /// In Lua, both nil and false are falsy, so after a truthiness guard
    /// (`if x then`, `if not x then return end`), both should be stripped.
    pub fn strip_falsy(&self) -> ValueType {
        // A bare `boolean` (Boolean(None)) that survives a truthiness guard can only
        // be `true`, so collapse it to the `true` literal.
        fn map_member(t: &ValueType) -> Option<ValueType> {
            match t {
                ValueType::Nil | ValueType::Boolean(Some(false)) => None,
                ValueType::Boolean(None) => Some(ValueType::Boolean(Some(true))),
                ValueType::Secret(inner) => map_member(inner).map(|m| ValueType::Secret(Box::new(m))),
                other => Some(other.clone()),
            }
        }
        match self {
            ValueType::Union(types) => {
                let filtered: Vec<_> = types.iter().filter_map(map_member).collect();
                ValueType::make_union(filtered)
            }
            other => map_member(other).unwrap_or_else(|| ValueType::make_union(vec![])),
        }
    }

    /// Complement of `strip_falsy`: keeps only the falsy possibilities of a type.
    /// Used by falsy-region narrowing (`else` of `if x then`, `if x then return end`
    /// continuation, etc.): in such regions the value can only be `nil` or `false`.
    /// A bare `boolean` collapses to the `false` literal. Types with no falsy
    /// possibility (pure truthy values like `string`/`number`) are left unchanged
    /// — the region is statically unreachable for them, so narrowing to an empty
    /// type would be unhelpful and could break downstream resolution.
    pub fn strip_truthy(&self) -> ValueType {
        fn map_member(t: &ValueType) -> Option<ValueType> {
            match t {
                ValueType::Nil => Some(ValueType::Nil),
                ValueType::Boolean(Some(false)) | ValueType::Boolean(None) => {
                    Some(ValueType::Boolean(Some(false)))
                }
                ValueType::Secret(inner) => map_member(inner).map(|m| ValueType::Secret(Box::new(m))),
                _ => None,
            }
        }
        match self {
            ValueType::Union(types) => {
                let filtered: Vec<_> = types.iter().filter_map(map_member).collect();
                // No falsy members → unreachable region; keep the type unchanged.
                if filtered.is_empty() {
                    return self.clone();
                }
                ValueType::make_union(filtered)
            }
            other => map_member(other).unwrap_or_else(|| other.clone()),
        }
    }

    /// Whether this is `any`, or a union or intersection with an `any` member.
    pub fn contains_any(&self) -> bool {
        match self {
            ValueType::Any => true,
            ValueType::Union(members) | ValueType::Intersection(members) => members.iter().any(ValueType::contains_any),
            _ => false,
        }
    }

    /// Check if this type is or contains Nil.
    pub fn contains_nil(&self) -> bool {
        match self {
            ValueType::Nil => true,
            ValueType::Union(types) => types.iter().any(|t| matches!(t, ValueType::Nil)),
            ValueType::Intersection(_) => false,
            _ => false,
        }
    }

    /// Check if `self` matches `guard` for type-stripping purposes.
    /// A `None` inner value acts as a wildcard: `Table(None)` matches any `Table(...)`,
    /// `String(None)` matches any `String(...)`, etc. This is needed because Lua's
    /// `type()` returns "table" for all tables/arrays regardless of their structure.
    /// `enum_kind_of` returns the `EnumKind` for a table index: number enums match
    /// `Number`, string enums match `String(None)`, and neither matches `Table(None)`.
    fn matches_type_guard_with(&self, guard: &ValueType, enum_kind_of: &impl Fn(TableIndex) -> EnumKind) -> bool {
        match (self, guard) {
            // Union guard: match if self matches any variant in the union
            (_, ValueType::Union(guards)) => guards.iter().any(|g| self.matches_type_guard_with(g, enum_kind_of)),
            // The secrecy wildcard matches secret members only; any other guard
            // (a `type()` check) sees through secrecy — `type(secret)` is its real type.
            (ValueType::Secret(_), g) if g.is_secret_guard() => true,
            (_, g) if g.is_secret_guard() => false,
            (ValueType::Secret(inner), _) => inner.matches_type_guard_with(guard, enum_kind_of),
            // A string to a `type()` guard, but never one exact literal: a value of
            // the type may be spelled any way (`"count"` reached a `"COUNT"` member).
            (ValueType::CaseInsensitive(_), _) => ValueType::String(None).matches_type_guard_with(guard, enum_kind_of),
            // Number enums match Number guard (they're integers at runtime)
            (ValueType::Table(Some(idx)), ValueType::Number) if enum_kind_of(*idx) == EnumKind::Number => true,
            // String enums match String(None) guard (they're strings at runtime)
            (ValueType::Table(Some(idx)), ValueType::String(None)) if enum_kind_of(*idx) == EnumKind::String => true,
            // Enum tables do NOT match Table(None) guard (they're not tables at runtime)
            (ValueType::Table(Some(idx)), ValueType::Table(None)) if enum_kind_of(*idx).is_enum() => false,
            (ValueType::Table(_), ValueType::Table(None)) => true,
            (ValueType::String(_), ValueType::String(None)) => true,
            // A number literal is a number at runtime, so it matches a Number guard.
            (ValueType::NumberLiteral(_), ValueType::Number) => true,
            (ValueType::Boolean(_), ValueType::Boolean(None)) => true,
            (ValueType::Function(_), ValueType::Function(None)) => true,
            // Opaque aliases delegate to their inner type for type() guards
            (ValueType::OpaqueAlias(_, inner), _) => inner.matches_type_guard_with(guard, enum_kind_of),
            _ => self == guard,
        }
    }

    /// Remove a specific type from a union (`@cast x -Type`).
    /// When `target` has a `None` inner value (e.g. `Table(None)`), it acts as a
    /// wildcard matching all variants of that type family (e.g. any `Table(...)`).
    /// Enum-aware: number/string enums match their base type guard.
    pub fn strip_type_with(&self, target: &ValueType, enum_kind_of: &impl Fn(TableIndex) -> EnumKind) -> ValueType {
        // Stripping secrecy unwraps (`secret<number>` → `number`) rather than
        // deleting the member, so the value keeps its underlying type past a
        // `canaccessvalue` guard.
        if target.contains_secret_guard() {
            let unwrapped = self.strip_secret();
            return match target {
                ValueType::Union(parts) => {
                    let rest: Vec<ValueType> = parts.iter().filter(|p| !p.is_secret_guard()).cloned().collect();
                    if rest.is_empty() {
                        unwrapped
                    } else {
                        unwrapped.strip_type_with(&ValueType::make_union(rest), enum_kind_of)
                    }
                }
                _ => unwrapped,
            };
        }
        match self {
            ValueType::Union(types) => {
                let filtered: Vec<_> = types.iter().filter(|t| !t.matches_type_guard_with(target, enum_kind_of)).cloned().collect();
                if filtered.is_empty() {
                    // Stripping all types leaves nil (unknown would also be reasonable)
                    ValueType::Nil
                } else {
                    ValueType::make_union(filtered)
                }
            }
            other if other.matches_type_guard_with(target, enum_kind_of) => ValueType::Nil,
            _ => self.clone(),
        }
    }

    /// `strip_type_with` for a narrowed value: `None` when a type guard strips
    /// every member of a type that couldn't be nil (`if type(x) ~= "number"` on a
    /// `number`). That region is unreachable by the declared type, so the value
    /// there is unknown — like an emptied `strip_nil`/`strip_falsy` narrowing —
    /// rather than the `nil` sentinel, which would flag the defensive code inside.
    /// Excluding every listed literal (`x == "A"` guards exhausting `"A"|"B"`)
    /// keeps the sentinel.
    pub fn strip_type_narrowed(&self, target: &ValueType, enum_kind_of: &impl Fn(TableIndex) -> EnumKind) -> Option<ValueType> {
        fn is_literal(t: &ValueType) -> bool {
            match t {
                ValueType::String(Some(_)) | ValueType::Boolean(Some(_)) | ValueType::NumberLiteral(_) => true,
                ValueType::Union(members) => members.iter().all(is_literal),
                _ => false,
            }
        }
        let stripped = self.strip_type_with(target, enum_kind_of);
        let emptied = stripped == ValueType::Nil && !self.contains_nil();
        (!emptied || is_literal(target)).then_some(stripped)
    }

    /// Keep only types from a union that match a type guard (e.g. `type(x) == "table"`).
    /// Uses `matches_type_guard` so `Table(None)` keeps all `Table(...)` variants.
    /// Enum-aware: number enums match `Number`, string enums match `String(None)`.
    pub fn filter_type_with(&self, guard: &ValueType, enum_kind_of: &impl Fn(TableIndex) -> EnumKind) -> ValueType {
        // `issecretvalue(x)` then-branch: x is secret (and therefore not nil).
        if guard.is_secret_guard() {
            let non_nil = self.strip_nil();
            if matches!(&non_nil, ValueType::Union(m) if m.is_empty()) {
                return self.clone();
            }
            return ValueType::secret_of(non_nil);
        }
        match self {
            ValueType::Union(types) => {
                let filtered: Vec<_> = types.iter().filter(|t| t.matches_type_guard_with(guard, enum_kind_of)).cloned().collect();
                if filtered.is_empty() {
                    guard.clone()
                } else {
                    ValueType::make_union(filtered)
                }
            }
            other if other.matches_type_guard_with(guard, enum_kind_of) => other.clone(),
            _ => guard.clone(),
        }
    }

    /// What gives the keys of `keyof` this type: a table, or each member of an
    /// intersection of tables. `None` where the keys of a member aren't known: one that
    /// isn't a table, or a value another file built, which code fills in ways the shape
    /// it is carried as doesn't show (a helper it is passed to, a metatable). Not a value
    /// is a [`TableShape::built`] shape in a `type_arg` of the call's receiver
    /// (`Query<Row & built>`); one an argument binds is a row (`built[]`).
    pub fn keyof_sources(&self, type_arg: bool) -> Option<Vec<KeyofSource>> {
        match self {
            ValueType::Table(Some(idx)) => Some(vec![KeyofSource::Table(*idx)]),
            ValueType::TableShape(shape) => match &shape.instance_of {
                Some(instance) => Some(vec![KeyofSource::Table(instance.class)]),
                None => (type_arg && shape.built).then(|| vec![KeyofSource::Shape(shape.clone())]),
            },
            ValueType::Intersection(members) => {
                let sources: Option<Vec<_>> = members.iter().map(|m| m.keyof_sources(type_arg)).collect();
                Some(sources?.into_iter().flatten().collect())
            }
            _ => None,
        }
    }

    /// Check if this type contains any type variables (shallow — doesn't look inside Function/Table indices).
    pub fn contains_type_variable(&self) -> bool {
        match self {
            ValueType::TypeVariable(_) => true,
            ValueType::Union(types) => types.iter().any(|t| t.contains_type_variable()),
            ValueType::Intersection(types) => types.iter().any(|t| t.contains_type_variable()),
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => inner.contains_type_variable(),
            ValueType::Any => false,
            _ => false,
        }
    }

    /// The type of `base[key]` where `base` is a generic, until a call binds the
    /// generics it names: a type variable of its own, spelled as the annotation, so
    /// it is neither `base` nor bound as it.
    pub fn indexed_access(base: &str, key: &str) -> ValueType {
        ValueType::TypeVariable(format!("{base}[{key}]"))
    }

    /// [`Self::contains_type_variable`] for the type variable `name` alone.
    pub fn mentions_type_variable(&self, name: &str) -> bool {
        match self {
            ValueType::TypeVariable(n) => type_variable_mentions(n, name),
            ValueType::Union(types) | ValueType::Intersection(types) => types.iter().any(|t| t.mentions_type_variable(name)),
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => inner.mentions_type_variable(name),
            _ => false,
        }
    }

    /// Construct a normalized union from a flat Vec (deduplicates, unwraps singletons).
    pub fn make_union(types: Vec<ValueType>) -> ValueType {
        // Flatten nested unions
        let mut flat = Vec::new();
        for t in types {
            match t {
                ValueType::Union(inner) => flat.extend(inner),
                other => flat.push(other),
            }
        }
        let mut deduped = dedup_union_members(flat);
        // Any subsumes all types except Nil (preserve Nil so `any?` remains
        // distinguishable from `any` for optionality checks via `contains_nil()`).
        if deduped.contains(&ValueType::Any) {
            let has_nil = deduped.contains(&ValueType::Nil);
            if has_nil {
                deduped = vec![ValueType::Any, ValueType::Nil];
            } else {
                return ValueType::Any;
            }
        }
        collapse_scalar_variants(&mut deduped);
        // Secret members: their inners collapse among themselves (`secret<true> |
        // secret<false>` → `secret<boolean>`; a collapse always shortens the list),
        // and a plain twin adds nothing since `secret<T>` already means "may be
        // `T`" (`T | secret<T>` → `secret<T>`).
        let mut inners: Vec<ValueType> = deduped.iter()
            .filter_map(|t| if let ValueType::Secret(inner) = t { Some((**inner).clone()) } else { None })
            .collect();
        if !inners.is_empty() {
            let before = inners.len();
            collapse_scalar_variants(&mut inners);
            deduped.retain(|t| matches!(t, ValueType::Secret(_)) || !inners.contains(t));
            if inners.len() != before {
                deduped.retain(|t| !matches!(t, ValueType::Secret(_)));
                deduped.extend(inners.into_iter().map(|t| ValueType::Secret(Box::new(t))));
            }
        }
        if deduped.len() == 1 {
            deduped.into_iter().next().unwrap()
        } else {
            ValueType::Union(deduped)
        }
    }

    /// The secrecy type-guard wildcard: filtering to it keeps secret members
    /// (`issecretvalue(x)` then-branch), stripping it unwraps them
    /// (`canaccessvalue(x)` then-branch). Never a real value's type.
    pub fn secret_guard() -> ValueType {
        ValueType::Secret(Box::new(ValueType::Any))
    }

    pub fn is_secret_guard(&self) -> bool {
        matches!(self, ValueType::Secret(inner) if **inner == ValueType::Any)
    }

    fn contains_secret_guard(&self) -> bool {
        self.is_secret_guard()
            || matches!(self, ValueType::Union(parts) if parts.iter().any(ValueType::is_secret_guard))
    }

    /// Mark `t` as (possibly) secret. Distributes over unions. Only scalar values
    /// are secret themselves — Blizzard's APIs return tables and mixins whose
    /// *fields* are secret — so `nil`, `any`, tables (including enum tables, which
    /// can't be told apart here), functions and the like pass through unwrapped.
    pub fn secret_of(t: ValueType) -> ValueType {
        match t {
            ValueType::Union(members) => {
                ValueType::make_union(members.into_iter().map(ValueType::secret_of).collect())
            }
            ValueType::Boolean(_) | ValueType::Number | ValueType::NumberLiteral(_)
            | ValueType::String(_) | ValueType::KeyOf(_) | ValueType::TypeVariable(_)
            | ValueType::OpaqueAlias(..) | ValueType::CaseInsensitive(_) => ValueType::Secret(Box::new(t)),
            other => other,
        }
    }

    /// Remove secrecy: `secret<T>` → `T`, through union members.
    pub fn strip_secret(&self) -> ValueType {
        match self {
            ValueType::Secret(inner) => inner.strip_secret(),
            ValueType::Union(members) if members.iter().any(ValueType::has_secret) => {
                ValueType::make_union(members.iter().map(ValueType::strip_secret).collect())
            }
            _ => self.clone(),
        }
    }

    /// Mark as secret the members of `self` a value of one of `secrets` can be:
    /// the same type, or the base type a secret literal merged into (a secret
    /// `"x"` makes a `string` member possibly secret).
    pub fn with_secret_members(self, secrets: &[ValueType]) -> ValueType {
        let reachable = |member: &ValueType| secrets.iter().flat_map(|s| [s, s.strip_opaque()]).any(|secret| {
            secret == member || matches!(
                (secret, member),
                (ValueType::String(Some(_)), ValueType::String(None))
                    | (ValueType::NumberLiteral(_), ValueType::Number)
                    | (ValueType::Boolean(Some(_)), ValueType::Boolean(None))
            )
        });
        let mark = |member: ValueType| if reachable(&member) { ValueType::secret_of(member) } else { member };
        match self {
            ValueType::Union(members) => ValueType::make_union(members.into_iter().map(mark).collect()),
            other => mark(other),
        }
    }

    /// Whether any member of this type is a secret value.
    pub fn has_secret(&self) -> bool {
        match self {
            ValueType::Secret(_) => true,
            ValueType::Union(members) => members.iter().any(ValueType::has_secret),
            _ => false,
        }
    }

    pub fn union(a: ValueType, b: ValueType) -> ValueType {
        ValueType::make_union(vec![a, b])
    }

    /// The placeholder type for an **existence-only** field whose right-hand side
    /// the coarse cross-file scan couldn't type — a field forwarded from another
    /// field or a parameter (`ns.Foo = current.func`, `ns.Cb = callback`), which
    /// may hold a plain table OR a callable.
    ///
    /// Modeled as `function & table` (an intersection) rather than a bare `table`
    /// or a `function | table` union:
    /// - **callable** — the `function` member makes `is_callable` true, so calling
    ///   the field (`ns.Foo()`) doesn't false-positive as `cannot-call`.
    /// - **permissive reads** — `undefined-field` checks an intersection only when
    ///   a variable's declaration spells it out (`Ir::declares_intersection`) and
    ///   every member's fields are known (`intersection_tables`). This one is never
    ///   such a declaration, and its `function` and bare `table` members fail
    ///   `intersection_tables` regardless, so sub-field reads stay clean, exactly
    ///   as the bare `table` did.
    /// - **lenient assignability** — an intersection is assignable to X if *any*
    ///   member is, so the field still flows into table-expecting params
    ///   (`pairs(ns.Foo)`); a `function | table` union would break that, since a
    ///   union's members must *all* be assignable.
    /// - **truthy** — both members are truthy, so `ns.Foo and ns.Foo()` short-
    ///   circuits to the RHS as before.
    ///
    /// Deliberately not `any`, which would propagate into surrounding expressions
    /// and cause spurious downstream diagnostics.
    pub fn callable_or_unknown() -> ValueType {
        ValueType::Intersection(vec![ValueType::Function(None), ValueType::Table(None)])
    }

    /// This type with its literal types widened to their base type (`true` to
    /// `boolean`, `"a"` to `string`, `1` to `number`): what a variable or field
    /// written the literal holds.
    pub fn widen_literals(&self) -> ValueType {
        match self {
            ValueType::Boolean(Some(_)) => ValueType::Boolean(None),
            ValueType::String(Some(_)) | ValueType::CaseInsensitive(_) => ValueType::String(None),
            ValueType::NumberLiteral(_) => ValueType::Number,
            ValueType::Union(members) => ValueType::make_union(members.iter().map(ValueType::widen_literals).collect()),
            other => other.clone(),
        }
    }
}

/// Drop repeated union members, keeping each one's first occurrence in order.
/// Aliases that enumerate every template, event or CVar name run to thousands of
/// members, and comparing each against all kept ones made every `strip_nil` or
/// `T?` of such a type quadratic: the bulk of a file's analysis whenever it calls
/// `CreateFrame` (`template?: Template`) many times. So past a few members,
/// literal, class and function members are matched through a set.
fn dedup_union_members(flat: Vec<ValueType>) -> Vec<ValueType> {
    if flat.len() <= 16 {
        let mut deduped = Vec::with_capacity(flat.len());
        for t in flat {
            if !deduped.contains(&t) {
                deduped.push(t);
            }
        }
        return deduped;
    }
    #[derive(PartialEq, Eq, Hash)]
    enum Key<'a> {
        String(&'a str),
        Number(&'a str),
        Table(TableIndex),
        Function(FunctionIndex),
    }
    let mut keep = Vec::with_capacity(flat.len());
    {
        let mut seen: HashSet<Key> = HashSet::with_capacity_and_hasher(flat.len(), Default::default());
        let mut others: Vec<&ValueType> = Vec::new();
        for t in &flat {
            let key = match t {
                ValueType::String(Some(s)) => Some(Key::String(s)),
                ValueType::NumberLiteral(s) => Some(Key::Number(s)),
                ValueType::Table(Some(idx)) => Some(Key::Table(*idx)),
                ValueType::Function(Some(idx)) => Some(Key::Function(*idx)),
                _ => None,
            };
            keep.push(match key {
                Some(key) => seen.insert(key),
                None if others.contains(&t) => false,
                None => {
                    others.push(t);
                    true
                }
            });
        }
    }
    flat.into_iter().zip(keep).filter_map(|(t, keep)| keep.then_some(t)).collect()
}

/// Normalize a deduplicated union member list in place: `true | false` →
/// `boolean`, and a generic `string`/`table`/`number` subsumes its literal and
/// specific variants.
fn collapse_scalar_variants(deduped: &mut Vec<ValueType>) {
    // Collapse boolean variants: true | false → boolean, boolean | true/false → boolean
    let has_bool_none = deduped.contains(&ValueType::Boolean(None));
    let has_true = deduped.contains(&ValueType::Boolean(Some(true)));
    let has_false = deduped.contains(&ValueType::Boolean(Some(false)));
    if has_bool_none || (has_true && has_false) {
        deduped.retain(|t| !matches!(t, ValueType::Boolean(_)));
        deduped.push(ValueType::Boolean(None));
    }
    // Collapse string variants: string | "literal" → string (generic subsumes literals).
    // This discards the literals, so "open" string-enum aliases (`@alias UnitToken
    // string` + `---|"player"` lines) preserve them separately in
    // `alias_string_literals` for string-argument completion — see the alias
    // registration in `pre_globals::shared` / `analysis::prescan`.
    if deduped.contains(&ValueType::String(None)) {
        deduped.retain(|t| !matches!(t, ValueType::String(Some(_)) | ValueType::CaseInsensitive(_)));
    }
    // Collapse table variants: table | Table(idx) → table (generic subsumes specific)
    if deduped.contains(&ValueType::Table(None)) {
        deduped.retain(|t| !matches!(t, ValueType::Table(Some(_))));
    }
    // Collapse number-literal variants when a plain number is present:
    // number | 0 → number (so slot-0 `number | 0` displays as `number`).
    if deduped.contains(&ValueType::Number) {
        deduped.retain(|t| !matches!(t, ValueType::NumberLiteral(_)));
    }
}

// ── Symbol and Scope structures ────────────────────────────────────────────────

macro_rules! define_index_newtype {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub usize);

        impl $name {
            #[inline]
            pub fn val(self) -> usize { self.0 }

            #[inline]
            pub fn is_external(self) -> bool { self.0 >= EXT_BASE }

            /// Convert an external index (>= EXT_BASE) to a local array offset.
            #[inline]
            pub fn ext_offset(self) -> usize {
                debug_assert!(self.0 >= EXT_BASE, "{} is not external (< EXT_BASE)", self.0);
                self.0 - EXT_BASE
            }
        }

        impl From<usize> for $name {
            fn from(v: usize) -> Self { Self(v) }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

define_index_newtype!(ScopeIndex);
define_index_newtype!(SymbolIndex);
define_index_newtype!(FunctionIndex);
define_index_newtype!(TableIndex);
define_index_newtype!(ExprId);

/// External globals use indices >= EXT_BASE to avoid conflicts with local indices.
/// Pre-built at startup, shared across files — never cloned per-file.
///
/// A file's own entries are numbered from 0 in its local arenas, which nothing
/// else bounds, so EXT_BASE must lie beyond any length a local arena can reach:
/// at 1,000,000 a large data file's exprs ran into the stub range and were read
/// as stub entries. A `Vec` holds at most `isize::MAX` bytes, under 2^60 entries
/// of any type 8 bytes or larger, so no local arena can reach 2^60 — its
/// allocation fails first (the assertions below check each arena's element type).
pub const EXT_BASE: usize = 1 << 60;

/// Whether a `Vec<T>` is too short to reach `EXT_BASE`: a local arena of `T`
/// must be, or its later entries would be read as external ones.
const fn vec_ends_below_ext_base<T>() -> bool {
    let size = std::mem::size_of::<T>();
    size != 0 && isize::MAX as usize / size < EXT_BASE
}

/// The per-file arenas (`Ir`'s scopes/symbols/functions/tables/exprs) are
/// `Vec`s of these types.
const _: () = {
    assert!(vec_ends_below_ext_base::<Scope>(), "a local scope index could reach EXT_BASE");
    assert!(vec_ends_below_ext_base::<Symbol>(), "a local symbol index could reach EXT_BASE");
    assert!(vec_ends_below_ext_base::<Function>(), "a local function index could reach EXT_BASE");
    assert!(vec_ends_below_ext_base::<TableInfo>(), "a local table index could reach EXT_BASE");
    assert!(vec_ends_below_ext_base::<Expr>(), "a local expr index could reach EXT_BASE");
};

#[derive(Debug, Clone, Hash, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SymbolIdentifier {
    Name(String),
    FunctionRet(FunctionIndex, usize),
    /// Synthetic symbol for a file-level `return` expression with `---@type`.
    FileReturn,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Scope {
    pub parent: Option<ScopeIndex>,
    pub symbols: HashMap<SymbolIdentifier, SymbolIndex>,
    /// Monotonic counter tracking when this scope was created, used to filter
    /// out symbol versions that were created after this scope (e.g. when a
    /// closure body references a variable that is reassigned by the enclosing
    /// assignment statement).
    pub creation_order: u32,
    /// True for loop body scopes (while, for-count, for-in, repeat). Versions
    /// created in a loop scope represent state from previous iterations and
    /// should be visible to all inner scopes regardless of temporal ordering.
    pub is_loop: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Symbol {
    pub id: SymbolIdentifier,
    pub scope_idx: ScopeIndex,
    pub versions: Vec<SymbolVersion>,
    /// When non-zero, this boolean variable acts as a flavor guard — `if var then`
    /// narrows the active flavor set to this mask.
    #[serde(default)]
    pub flavor_guard: u8,
    /// When non-zero, this global is only available in the indicated flavors.
    /// Used to suppress `redundant-condition` on nil-checks of flavor-restricted globals.
    #[serde(default)]
    pub flavors: u8,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SymbolVersion {
    pub def_node: DefNode,
    pub type_source: Option<ExprId>,
    pub resolved_type: Option<ValueType>,
    /// Concrete type arguments from parameterized annotations (e.g. `@type Future<number>` → [Number]).
    /// Used to infer generics at method call sites when `@param self ClassName<T>`.
    pub type_args: Vec<ValueType>,
    /// The scope in which this version was created (for branch-aware version selection).
    pub created_in_scope: ScopeIndex,
    /// Monotonic counter tracking when this version was created, used alongside
    /// `Scope::creation_order` to prevent closures from seeing versions that
    /// were created after the closure's scope.
    pub creation_order: u32,
    /// The original type_source before a `@type` annotation override replaced it.
    /// Preserved so diagnostics can check the actual RHS expression against the annotation.
    #[serde(default)]
    pub original_type_source: Option<ExprId>,
}

/// A resolved overload parameter: name, type, and whether it's optional.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResolvedOverloadParam {
    pub name: String,
    pub typ: Option<ValueType>,
    pub optional: bool,
}

/// A resolved overload signature: param types + return types.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResolvedOverload {
    pub params: Vec<ResolvedOverloadParam>,
    pub returns: Vec<ValueType>,
    /// Raw `@overload` return annotations (pre-resolution), parallel to `returns`.
    /// Preserves `Parameterized` type args (e.g. `FramePool<T, Tp>`) that `returns`
    /// discards when resolving to a bare class table — needed so a call matching
    /// this overload can propagate the concrete type args into `call_type_args`
    /// for downstream method-call resolution. Empty when the overload was
    /// synthesized (return-only / correlated returns) rather than parsed from a
    /// literal `@overload` line. Mirrors `Function::return_annotations_raw`.
    #[serde(default)]
    pub returns_raw: Vec<crate::annotations::AnnotationType>,
    /// Return-only overloads (from a tuple-union `@return`) don't participate
    /// in arg-count matching. They are used for sibling narrowing at call sites.
    pub is_return_only: bool,
    /// Per-case description from tuple-union `@return`: `(A, B) success`.
    /// Shown in hover below the signature.
    #[serde(default)]
    pub description: Option<String>,
    /// True when the source case's last return was `...T` (vararg). Lookups
    /// past `returns.len()` resolve to the last entry (the vararg element type)
    /// rather than implicit nil. Set by `lower_tuple_form_cases` and checked
    /// by `return_type_at` / `return_overload_may_nil`.
    #[serde(default)]
    pub has_vararg_tail: bool,
    #[serde(default)]
    pub is_vararg: bool,
    /// When the overload's return type is `self<X>`, the raw annotation type
    /// args are preserved here (e.g. `[AnnotationType::Simple("R")]` for
    /// `self<R>`). Empty vec means plain `self` (no re-parameterization).
    /// `None` means the overload does not return self.
    #[serde(default)]
    pub returns_self_type_args: Option<Vec<crate::annotations::AnnotationType>>,
}

impl ResolvedOverload {
    /// Look up the return type at position `i`, honoring `has_vararg_tail`:
    /// positions past `returns.len()` return the last entry when the case
    /// ended in `...T`, otherwise implicit nil (shorter case, Lua semantics).
    pub fn return_type_at(&self, i: usize) -> ValueType {
        if let Some(t) = self.returns.get(i) { return t.clone(); }
        if self.has_vararg_tail
            && let Some(last) = self.returns.last() { return last.clone(); }
        ValueType::Nil
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Function {
    pub def_node: DefNode,
    pub scope: ScopeIndex,
    pub args: Vec<SymbolIndex>,
    pub rets: Vec<SymbolIndex>,
    pub return_annotations: Vec<ValueType>,
    /// Raw `@return` annotations (pre-resolution). Preserves `Parameterized`
    /// type_args like `@return Pool<T>` — needed to propagate generic type_args
    /// from a call's return to the assigned symbol's type_args.
    #[serde(default)]
    pub return_annotations_raw: Vec<crate::annotations::AnnotationType>,
    /// Per-position return labels, parallel to `return_annotations`.
    /// Populated from tuple-union first-case names or legacy `@return T name`.
    #[serde(default)]
    pub return_labels: Vec<Option<String>>,
    /// Per-position return descriptions (from `@return type @description`).
    #[serde(default)]
    pub return_descriptions: Vec<Option<String>>,
    pub overloads: Vec<ResolvedOverload>,
    pub doc: Option<String>,
    pub deprecated: bool,
    /// Optional guidance text from `@deprecated <message>` (e.g. the replacement
    /// API). Workspace-authored, display-only — `#[serde(skip)]` keeps it out of
    /// the stub blob (WoW API stubs carry no deprecation messages), so no
    /// BLOB_VERSION bump is needed.
    #[serde(skip)]
    pub deprecated_message: Option<String>,
    pub nodiscard: bool,
    /// `@noreturn`: a call to this function never comes back (it always
    /// errors), so a block ending in one exits the way a `return` does.
    pub noreturn: bool,
    pub generics: Vec<(String, Option<ValueType>)>,
    pub generic_constraints_raw: Vec<(String, Option<String>)>,
    pub param_annotations: Vec<crate::annotations::AnnotationType>,
    pub param_descriptions: Vec<Option<String>>,
    pub defclass: Option<String>,
    pub defclass_parent: Option<String>,
    pub is_vararg: bool,
    pub vararg_annotation: Option<crate::annotations::AnnotationType>,
    pub vararg_description: Option<String>,
    pub param_optional: Vec<bool>,
    pub returns_self: bool,
    pub explicit_void_return: bool,
    /// True when some path through the body produces nil implicitly — either
    /// via a bare `return` statement or via fall-through from the end of the
    /// function body. Used when there are no `@return` annotations to union
    /// nil into the inferred return type.
    #[serde(default)]
    pub implicit_nil_return: bool,
    pub constructor: bool,
    /// Builder field annotation: (param_index_1based, resolved_field_type, lateinit).
    /// When present with `returns_self`, each call adds a field to the receiver's built_table.
    pub builds_field: Option<(usize, ValueType, bool)>,
    /// `@built-name <param_idx>` — the string literal from this param becomes the built table's class name.
    pub built_name: Option<usize>,
    /// `@built-extends` — the new built type inherits from the receiver's current built type.
    pub built_extends: bool,
    /// `@return built` — return the accumulated built_table instead of self.
    pub returns_built: bool,
    /// Optional parent class name for `@return built : Parent`.
    pub returns_built_parent: Option<String>,
    /// `@type-narrows <target_param> <classname_param>` — type guard function
    pub type_narrows: Option<(usize, usize)>,
    /// `@type-narrows ClassName` — method-style type guard narrowing self to ClassName
    pub type_narrows_class: Option<String>,
    /// Last `@return` annotation uses `...T` — fill all remaining return slots with its type
    pub has_vararg_return: bool,
    /// `@see <target>` — cross-reference link(s) to related symbols or URLs. Doc-only.
    #[serde(default)]
    pub see: Vec<String>,
    /// WoW game-flavor availability bitmask — 3-bit `crate::flavor` mask
    /// (retail / classic / classic_era). Derived from BlizzardInterfaceResources
    /// branch presence diffs during stub generation. A value of `0` means
    /// "no flavor data" and is treated as available in all flavors.
    #[serde(default)]
    pub flavors: u8,
    /// When non-zero, calling this function acts as a flavor guard: the
    /// then-branch narrows the active flavor set to this mask. Set via
    /// the `@flavor-narrows` annotation.
    #[serde(default)]
    pub flavor_guard: u8,
    /// Per-return-slot projection overlay: `@return returns<F>` stores a
    /// `Return` kind for that slot so call-site resolution can substitute F's
    /// actual return type. Keyed by ret slot index (0-based).
    #[serde(default)]
    pub return_projections: crate::collections::HashMap<usize, ProjectionKind>,
    /// `@param ... params<F>` or `@param ... returns<F>` — project F's param
    /// or return list onto the vararg slot. `Params` expands F's params;
    /// `Return` binds F from the last multi-return call in the varargs.
    #[serde(default)]
    pub vararg_projection: Option<ProjectionKind>,
    /// Event-params projection: `...` gets its types from the event payload when the
    /// event param is narrowed to a string literal. So do an inline callback's named
    /// params past those of the signature typing it, ahead of its `...`. Stores (event_type_name, index of the event param in `args`).
    #[serde(default)]
    pub event_params: Option<(String, usize)>,
    /// `@narrows-arg N` — calling this function narrows the Nth argument's type
    /// to the function's return type. 1-based param index (not counting self).
    #[serde(default)]
    pub narrows_arg: Option<usize>,
    /// `@stores-into N` — calling this function stores each argument passed for
    /// a bare `T` parameter as an element of its Nth parameter, a `T[]` (1-based,
    /// not counting self): `table.insert`. A list built from `{}` takes its
    /// element type from those values.
    #[serde(default)]
    pub stores_into: Option<usize>,
    /// The return slots nothing annotates that give a table's element (`return
    /// self.cache[k]`), which may be missing though the type doesn't say so. Only on a
    /// workspace function another file's analysis read (`Ir::ensure_overlay`).
    #[serde(skip)]
    pub element_returns: Vec<usize>,
    /// `@requires T: Constraint` — the method may only be called when the
    /// receiver's class type parameter `T` is bound to a type assignable to
    /// `Constraint`. Stored as (param_name, constraint_type_string); the
    /// constraint is resolved lazily via `resolve_class_constraint`.
    /// Enforced by the `param-constraint-mismatch` diagnostic.
    #[serde(default)]
    pub requires_constraints: Vec<(String, String)>,
    /// `@return self<X>` — the method returns the receiver re-parameterized
    /// with the given class type arguments (e.g. `self<boolean>`). When set,
    /// `returns_self` is also true; these raw annotations are resolved at the
    /// call site and written into `call_type_args` so the result displays as
    /// `Class<X>`.
    #[serde(default)]
    pub returns_self_type_args: Option<Vec<crate::annotations::AnnotationType>>,
    /// `@returns-class-name` — this method returns the string name of its
    /// receiver's runtime class (e.g. WoW's `FrameScriptObject:GetObjectType`).
    /// Comparing the result to a class-name literal narrows the receiver to that
    /// class: `recv:GetObjectType() == "FontString"` narrows `recv` to
    /// `FontString` in the then-branch (and the `~=` / early-exit complements).
    /// Powers the same narrowing as `@type-narrows` but via return-value equality
    /// rather than a boolean guard call.
    #[serde(default)]
    pub returns_class_name: bool,
    /// `@returns-enum` — a call whose arguments are all string literals returns a
    /// table with one `number` member per argument, valued by its position, as if
    /// the table constructor `{ A = 1, B = 2, ... }` had been written
    /// (`EnumUtil.MakeEnum`). Resolved per call in `resolve_call.rs`
    /// (`try_returns_enum`); cross-file sites are synthesized in `pre_globals`.
    #[serde(default)]
    pub returns_enum: bool,
    /// `@secret-when` / `@secret-args` / `@secret-aspect` / `@secret-guard`
    /// metadata (retail secret values). Secret *returns* live in the return
    /// types themselves (`secret<T>`).
    #[serde(default)]
    pub secret: Option<Box<crate::secrets::SecretMeta>>,
    /// What a call proves about its arguments when its body is a single
    /// `return <condition>`. Workspace-only: stub functions have no bodies.
    #[serde(skip)]
    pub inferred_guard: Option<Box<InferredGuard>>,
    /// The parameters (`self` of a `:` method included) the body writes elements into
    /// (`function M.Collect(out) out[k] = v end`): a call fills the table it passes there.
    #[serde(skip)]
    pub filled_params: Vec<usize>,
}

/// What a call to a guard function — one whose body is a single
/// `return <condition>` — proves about its arguments, by its result:
/// `if obj:HasTarget()` narrows like `if obj.target ~= nil` when `HasTarget`
/// returns `self.target ~= nil`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InferredGuard {
    pub when_true: Vec<GuardFact>,
    pub when_false: Vec<GuardFact>,
}

/// `kind` holds for the field `chain` of parameter `param` (`self` for a
/// method's receiver), or for the parameter itself when `chain` is empty.
#[derive(Debug, Clone, PartialEq)]
pub struct GuardFact {
    pub param: String,
    pub chain: Vec<String>,
    pub kind: GuardFactKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GuardFactKind {
    /// Neither nil nor false (`x`).
    Truthy,
    /// nil or false (`not x`).
    Falsy,
    /// `x ~= nil`
    NonNil,
    /// `x == nil`
    Nil,
    /// `type(x) == "<name>"`
    TypeIs(String),
    /// `type(x) ~= "<name>"`
    TypeIsNot(String),
}

impl GuardFactKind {
    /// The fact when the condition proving `self` is false instead.
    pub fn negated(&self) -> Self {
        match self {
            Self::Truthy => Self::Falsy,
            Self::Falsy => Self::Truthy,
            Self::NonNil => Self::Nil,
            Self::Nil => Self::NonNil,
            Self::TypeIs(name) => Self::TypeIsNot(name.clone()),
            Self::TypeIsNot(name) => Self::TypeIs(name.clone()),
        }
    }
}

/// Utility-type projection referencing a bound generic's function shape.
/// See CLAUDE.md "`params<F>` / `returns<F>` projections" for details.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProjectionKind {
    /// `params<F>` — project F's parameter list. Only valid in the vararg
    /// slot of a `@param ...` line.
    Params(String),
    /// `returns<F>` / `returns<F, offset_param>` — project F's return type(s).
    /// Valid in `@return`, `@param x returns<F>` single-param, and `@param ... returns<F>`
    /// vararg positions. The optional second field names a parameter whose
    /// literal integer value offsets the return slot (1-indexed, Lua convention).
    Return(String, Option<String>),
}

impl Function {
    /// Take `other`'s display text — its doc comment, `@see`, `@param` and `@return`
    /// descriptions and `@return` names — keeping everything else of this function.
    pub fn take_display_text(&mut self, other: &Function) {
        self.doc.clone_from(&other.doc);
        self.see.clone_from(&other.see);
        self.param_descriptions.clone_from(&other.param_descriptions);
        self.vararg_description.clone_from(&other.vararg_description);
        self.return_labels.clone_from(&other.return_labels);
        self.return_descriptions.clone_from(&other.return_descriptions);
    }

    /// For vararg returns, clamp `ret_index` to the last declared return slot.
    /// Non-vararg functions return the index unchanged.
    pub fn effective_return_index(&self, ret_index: usize) -> usize {
        if self.has_vararg_return && !self.return_annotations.is_empty() {
            let last = self.return_annotations.len() - 1;
            if ret_index > last { last } else { ret_index }
        } else {
            ret_index
        }
    }

    /// The version of `args[pos]` that parameter `pos` declares. A name repeated
    /// in one parameter list (`function(_, _, flag)`) is a single symbol with one
    /// version per occurrence, in order, so only its first occurrence is version 0.
    /// Read a parameter's declaration through `Ir::param_decl_version`.
    pub fn param_version(&self, pos: usize) -> usize {
        let Some(sym) = self.args.get(pos) else { return 0 };
        self.args[..pos].iter().filter(|&s| s == sym).count()
    }

    /// Push a return-only overload if it is not already present (linear dedup).
    pub fn push_unique_overload(&mut self, ovl: ResolvedOverload) {
        if !self.overloads.contains(&ovl) {
            self.overloads.push(ovl);
        }
    }

    /// Whether any return-only overload implies nil at `ret_index`. Uses
    /// `ResolvedOverload::return_type_at` so `has_vararg_tail` cases fall
    /// through to the vararg element type rather than implicit nil.
    pub fn return_overload_may_nil(&self, ret_index: usize) -> bool {
        self.overloads.iter().any(|o| {
            o.is_return_only && o.return_type_at(ret_index).contains_nil()
        })
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FieldInfo {
    pub expr: ExprId,
    pub extra_exprs: Vec<ExprId>,
    pub visibility: crate::annotations::Visibility,
    pub annotation: Option<ValueType>,
    pub annotation_text: Option<String>,
    pub annotation_type_raw: Option<crate::annotations::AnnotationType>,
    /// True when the field was declared with `T!` (non-nil assertion / lateinit).
    /// Nil assignments are allowed but accesses resolve as non-nil.
    pub lateinit: bool,
    /// Source range of the field definition (start, end byte offsets).
    pub def_range: Option<(u32, u32)>,
    /// When non-zero, this boolean field acts as a flavor guard — `if field then`
    /// narrows the active flavor set to this mask.
    #[serde(default)]
    pub flavor_guard: u8,
    /// Description text from `@field` annotation (text after the type).
    /// E.g. `@field Foo number The foo count.` → Some("The foo count.")
    /// Populated at build time from `ClassDecl.field_descriptions`; not part of the
    /// precomputed stubs blob (WoW API stubs have no field descriptions).
    #[serde(skip)]
    pub description: Option<String>,
    /// True when this field was speculatively discovered by workspace scanning
    /// (runtime field assignments, table placeholders, class-name-matched fields)
    /// rather than authored (annotations, function definitions). Used by
    /// prescan.rs cross-file field import to skip scan discoveries when the
    /// local class has explicit `@field` annotations. Kept in the precomputed
    /// stubs blob: the stub scan infers fields of Blizzard classes too.
    pub from_scan: bool,
}

impl FieldInfo {
    /// The public, undeclared field the write of `expr` at `def_range` gives a table.
    pub fn written(expr: ExprId, def_range: Option<(u32, u32)>) -> Self {
        FieldInfo {
            expr,
            extra_exprs: Vec::new(),
            visibility: crate::annotations::Visibility::Public,
            annotation: None,
            annotation_text: None,
            annotation_type_raw: None,
            lateinit: false,
            def_range,
            flavor_guard: 0,
            description: None,
            from_scan: false,
        }
    }

    /// The field's annotation is the type the workspace scan inferred from its
    /// writes, not an author's (`@field`, `---@type`).
    pub fn scan_inferred(&self) -> bool {
        self.from_scan && self.annotation_text.is_none()
    }

    /// The analyzed file writes the field: one of its writes is the file's own
    /// expression, not the workspace's (external).
    pub fn written_in_file(&self) -> bool {
        !self.expr.is_external() || self.extra_exprs.iter().any(|e| !e.is_external())
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TableInfo {
    pub fields: HashMap<String, FieldInfo>,
    pub class_name: Option<String>,
    /// `@secret-when` predicates of a class (`ClassDecl::secret_when`).
    pub secret_when: Vec<String>,
    pub class_type_params: Vec<String>,
    #[serde(default)]
    pub class_type_param_constraints: Vec<Option<String>>,
    pub parent_classes: Vec<TableIndex>,
    /// Direct-parent type-arg bindings (DIRECT annotation/defclass parents only,
    /// NOT the flattened `parent_classes`). Each entry is `(parent TableIndex,
    /// bindings)` where `bindings[i]` is the type applied to the parent's i-th
    /// type param, expressed in THIS class's param names — a child param name
    /// becomes `ValueType::TypeVariable("TCur")`, concrete args stay concrete.
    /// At method-call resolution, a transitive walk over this list translates an
    /// inherited method's ancestor param names (e.g. `@requires T`) into the
    /// receiver's concrete bindings. Recomputed at build time (not persisted in
    /// the precomputed stub blob), so empty for deserialized stub classes — the
    /// transitive walk simply stops at such ancestors.
    #[serde(skip)]
    pub parent_type_bindings: Vec<(TableIndex, Vec<ValueType>)>,
    pub array_fields: Vec<ExprId>,
    pub key_type: Option<ValueType>,
    pub value_type: Option<ValueType>,
    /// What the table holds under each kind of key, when the writes typing its
    /// elements put different values under different ones.
    #[serde(skip)]
    pub elements_by_key: Option<Box<ElementsByKey>>,
    /// A generic class's key and value types in terms of its type params
    /// (`ClassDecl::map_signature`), which an instantiation `Class<A, B>`
    /// substitutes its arguments into.
    pub map_signature: Option<Box<(crate::annotations::AnnotationType, crate::annotations::AnnotationType)>>,
    /// Set on a table standing for a generic class with type args (`Query<Row>`) where
    /// it is part of another type (`Query<Row>[]`, `fun(q: Query<Row>)`), which has
    /// nowhere else to keep them. An expression's own type is the class, its args kept
    /// beside it: `Ir::split_instance`.
    pub instance_of: Option<Box<ClassInstance>>,
    /// Original element type from table constructor array fields, before bracket
    /// assignment mutation replaced value_type.  Used for display (hover/inlay
    /// hints) so declarations like `{strsplit(","  , s)}` show `string[]` even
    /// after an in-place map loop converts elements to numbers.
    #[serde(skip)]
    pub initial_value_type: Option<ValueType>,
    pub accessors: HashMap<String, crate::annotations::Visibility>,
    pub call_func: Option<FunctionIndex>,
    #[serde(skip)]
    pub call_func_is_metamethod: bool,
    pub constructors: HashSet<String>,
    /// Shadow table for `@builds-field` accumulation. Methods with `@return built` return this.
    pub built_table: Option<TableIndex>,
    /// What kind of enum this table is (if any). Set from `@enum` annotation or
    /// `Enum.*` naming convention. Number enums are compatible with `number`,
    /// string enums with `string`. `NotEnum` for non-enum tables.
    pub enum_kind: EnumKind,
    /// True when declared with `@enum (key)` — enum type comes from table keys (always String).
    /// Skips value-based classification in `finalize_enum_kinds` and `mixed-enum-values`.
    #[serde(default)]
    pub is_key_enum: bool,
    /// `@correlated` groups — each inner Vec lists field names that are always nil/non-nil together.
    pub correlated_groups: Vec<Vec<String>>,
    /// Resolved `__index` table from `setmetatable()`. Field lookups fall back to this
    /// table after checking direct fields and `parent_classes`.
    pub metatable_index: Option<TableIndex>,
    /// Raw metatable set via `setmetatable()`. Used by `getmetatable()` return type.
    pub metatable: Option<TableIndex>,
    /// `@see <target>` entries attached to the declaring `@class`.
    #[serde(default)]
    pub see: Vec<String>,
    /// The doc comment above the declaring `@class` line. Workspace-authored,
    /// display-only — `#[serde(skip)]` keeps it out of the stub blob, like
    /// `FieldInfo::description`, so no BLOB_VERSION bump is needed.
    #[serde(skip)]
    pub doc: Option<String>,
    /// True when created from explicit `table<K, V>` annotation syntax (not `V[]`).
    /// Controls hover display: explicit maps show `table<K, V>`, arrays show `V[]`.
    /// Skipped in serde: set at runtime during per-file prescan and build_on_stubs,
    /// so no blob version bump is needed.
    #[serde(skip)]
    pub is_explicit_map: bool,
    /// How many entries in `bracket_key_fields` came from the table constructor
    /// (vs. post-construction bracket assignments like `tbl[i] = val`).
    /// Used by `infer_bracket_field_types()` to defer post-construction bracket
    /// assignments to a subsequent fixpoint iteration, so reads resolve against
    /// the constructor's array-field types first.
    #[serde(skip)]
    pub constructor_bracket_count: usize,
    /// How many fields the table constructor gave the table, before any write.
    #[serde(skip)]
    pub constructor_field_count: usize,
    /// True when `value_type` was set from a type annotation (`@type T[]`, `table<K,V>`).
    /// Bracket assignments should not override annotation-derived value types.
    #[serde(skip)]
    pub value_type_annotated: bool,
    /// True when the class has author-declared fields: either `@field` annotations
    /// (set during prescan) or fields assigned in a `@constructor` body (set during
    /// build_ir). Used by `inject-field` to distinguish classes with an intentional
    /// field contract from classes where all fields were inferred from runtime
    /// assignments or workspace scanning.
    #[serde(skip)]
    pub has_source_fields: bool,
    /// True for the table the workspace build makes for a field written a call it
    /// doesn't type, holding what files define or write through the call's object
    /// (`keep_call_field_methods`): the harvested call type carries it
    /// (`deferred::with_call_object`, `Ir::is_call_object_members`). Since the call
    /// may return any table, `is_table_subtype_impl` accepts any table value for
    /// it, avoiding false `field-type-mismatch` diagnostics.
    #[serde(skip)]
    pub placeholder: bool,
    /// True for a `Derived = CreateFromMixins(Base, …)` class. Such a mixin is a
    /// dynamic, runtime-field-receiving instance (it gets fields/children attached
    /// at runtime — e.g. via an XML template's `parentKey` children or `Mixin()`
    /// at frame creation), so `undefined-field` treats it permissively, exactly
    /// like an inferred top-level `Frame & Template` intersection. Set during the
    /// cross-file mixin-parent inheritance pass; runtime-only (`#[serde(skip)]`),
    /// so no blob version bump.
    #[serde(skip)]
    pub open_mixin: bool,
    /// True for an anonymous table materialized from a `{field: type}` literal in
    /// one of the analyzed file's own annotations, which declares its whole field
    /// set the way a `@class` does, so `undefined-field` checks it. Never set on a
    /// table literal a scan synthesized from a constructor. Runtime-only
    /// (`#[serde(skip)]`), so no blob version bump.
    #[serde(skip)]
    pub declared_shape: bool,
}

/// A generic class with type args for its params. See [`TableInfo::instance_of`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClassInstance {
    pub class: TableIndex,
    pub type_args: Vec<ValueType>,
}

impl TableInfo {
    /// `class<type_args>`, `self` being `class`: its members are the class's, found
    /// through the parents.
    pub fn instance(&self, class: TableIndex, type_args: Vec<ValueType>) -> TableInfo {
        let mut parent_classes = vec![class];
        parent_classes.extend(self.parent_classes.iter().copied());
        TableInfo {
            class_name: self.class_name.clone(),
            class_type_params: self.class_type_params.clone(),
            accessors: self.accessors.clone(),
            parent_classes,
            metatable_index: Some(class),
            instance_of: Some(Box::new(ClassInstance { class, type_args })),
            ..Default::default()
        }
    }

    /// Whether the table says no more than "a table": no class, fields, element
    /// types, parents, or metatable behavior (the workspace scan's table for a
    /// field written `{}`).
    pub fn is_shapeless(&self) -> bool {
        self.class_name.is_none()
            && self.fields.is_empty()
            && self.value_type.is_none()
            && self.key_type.is_none()
            && self.parent_classes.is_empty()
            && self.metatable_index.is_none()
            && self.call_func.is_none()
    }
}

// ── Deferred check structs ─────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct FieldAssignment {
    pub table_idx: TableIndex,
    pub root_name: String,
    /// Resolved symbol index for `root_name`, if available at construction time.
    /// Used by inject-field to efficiently check `class_def_symbols` without
    /// re-walking the scope chain.
    pub root_symbol: Option<SymbolIndex>,
    pub field_name: String,
    pub actual_expr: ExprId,
    pub scope_idx: ScopeIndex,
    pub block_stmt_index: u32,
    pub ident_start: u32,
    pub ident_end: u32,
    pub expr_start: u32,
    pub expr_end: u32,
    pub field_existed_at_build: bool,
    pub had_annotation_at_build: bool,
    pub lateinit: bool,
    pub in_constructor: bool,
    /// Written at file level on the class's own table: a static field of the class.
    pub is_static: bool,
    pub is_method_def: bool,
}

/// A write of an element, `t[k] = v` or `t.k = v`: its operands and their source ranges.
/// `value_annotated` when the author typed the write (`t[k] = v ---@type T`).
#[derive(Debug, Clone)]
pub struct ElementWriteSite {
    pub table: ExprId,
    pub key: ExprId,
    pub value: ExprId,
    pub value_annotated: bool,
    pub table_range: (u32, u32),
    pub key_range: (u32, u32),
    pub value_range: (u32, u32),
}

/// A write to a field of a table field (`self.header.cells = expr`, exactly three
/// names). The cross-file `@class` field harvest carries these as the shape injected
/// onto the class field's value, so a reader in another file sees them. Only the
/// names are recorded: the root's table is known only after the fixpoint.
#[derive(Debug)]
pub struct SubFieldWrite {
    pub root_name: String,
    pub scope_idx: ScopeIndex,
    pub owner_field: String,
    pub field_name: String,
    pub expr_id: ExprId,
    pub ident_start: u32,
    pub ident_end: u32,
    /// Written `t.f["k"] = v`: an element write, never a carried field.
    pub bracket_key: bool,
}

/// Records a deep field assignment (names.len() > 2, e.g. `self._plot.dot = expr`)
/// so it can be resolved after the Phase 2 fixpoint when intermediate types are known.
#[derive(Debug)]
pub struct DeepFieldInjection {
    pub root_name: String,
    pub intermediates: Vec<String>,
    pub field_name: String,
    pub expr_id: ExprId,
    pub scope_idx: ScopeIndex,
    /// Written `t["a"] = v`: an element write, not a field, if `t` resolves to a
    /// map or array with no field `a`.
    pub bracket_key: bool,
}

/// Records a `@narrows-arg` mixin applied to a *field* target (e.g.
/// `Mixin(self.Child, M)` after `self.Child = CreateFrame(...)`). The plain-local
/// form of `@narrows-arg` is handled inline by pushing a symbol version (see
/// `build_ir::try_narrows_arg`), but a field has no symbol versions, so its type
/// is augmented after the Phase 2 fixpoint: the field's resolved base type is
/// intersected with each resolved mixin (`Frame & M`) and stored as the field's
/// annotation, so the mixin's methods resolve on every read of the field —
/// including from sibling methods, which a scope-local flow narrowing can't reach.
#[derive(Debug)]
pub struct DeferredFieldMixin {
    /// Root variable of the field target (`self` in `self.Child`, or a local table).
    pub root_name: String,
    /// The single field name being augmented (`Child` in `self.Child`).
    pub field_name: String,
    pub scope_idx: ScopeIndex,
    /// Lowered expressions of the mixin arguments (every call argument except the
    /// narrowed field target), each resolved to a table type and intersected in.
    /// Empty when the call passes only the target (`Lib:Embed(self.x)`): the
    /// tables the call's return adds to it are the mixins then.
    pub mixin_exprs: Vec<ExprId>,
    /// The narrowing call, which applies only where it reaches a `@narrows-arg`
    /// function (`Analysis::narrowing_call_applies`).
    pub call: ExprId,
}

/// A write of a field, `root.field = value` or `function root.field() end`, as the
/// build read it. What it means is decided where it is placed on the table `root` holds
/// (`Analysis::place_field_write`): at once where the build knows that table, after the
/// Phase 2 fixpoint where only resolution does (`obj` a call's result).
#[derive(Debug)]
pub struct FieldWrite {
    pub root_name: String,
    pub field_name: String,
    pub expr_id: ExprId,
    pub scope_idx: ScopeIndex,
    pub block_stmt_index: u32,
    pub ident_start: u32,
    pub ident_end: u32,
    pub expr_start: u32,
    pub expr_end: u32,
    /// The type the write's `---@type` gives it, where it resolves, and its text.
    pub inline_annotation: Option<ValueType>,
    pub inline_annotation_text: Option<String>,
    pub inline_type_raw: Option<crate::annotations::AnnotationType>,
    pub inline_is_lateinit: bool,
    /// The visibility written on it: `Public` when none is.
    pub visibility: crate::annotations::Visibility,
    /// The flavors the value stands for, and whether `@flavor-narrows` says so.
    pub flavor_guard: u8,
    pub flavor_annotated: bool,
    /// A function is defined there: `function t.f() end`, `t.f = function() end`.
    pub is_method_def: bool,
    /// Written through one of the values the variable's type may have (a call's result, a
    /// `---@type Widget`) rather than on the table the variable names (`names_own_table`).
    pub on_value: bool,
    /// Version of the receiver symbol current at the write site, captured at build
    /// time (when statements before the write have created their versions but
    /// later ones have not). Resolve-time `version_for_scope` instead returns the
    /// *latest* in-scope version, which is the wrong receiver when the symbol is
    /// reassigned after the write — e.g. `frame = frame or CreateFrame(...)` then
    /// a later branch `Mixin(frame, M)` (`@narrows-arg`). The write must attach to
    /// the frame as it was at the write, not the post-mixin merge.
    pub receiver_version: usize,
    /// Written `t["a"] = v`: an element write, not a field, if `t` resolves to a
    /// map or array with no field `a`.
    pub bracket_key: bool,
    /// Written inside a function body rather than at file level.
    pub in_function: bool,
    /// The class whose constructor it is written in.
    pub constructor_of: Option<TableIndex>,
}

#[derive(Debug, Clone)]
pub struct InjectFieldCheck {
    pub table_idx: TableIndex,
    pub field_name: String,
    pub scope_idx: ScopeIndex,
    pub start: u32,
    pub end: u32,
    pub field_existed_at_build: bool,
}

pub type GenericBinding = (String, ValueType, Option<(u32, u32)>);

/// The arguments a call passes for the generic `K` of a `---@param ... K` whose
/// constraint is a `keyof`. Each names a field, and a variadic return over `K`
/// (`...T[K]`) gives one value for each of them, in order.
#[derive(Debug, Clone)]
pub struct KeyArguments {
    /// `K`.
    pub generic: String,
    /// The type of each key, with the position of the argument passing it.
    pub keys: Vec<(usize, ValueType)>,
    /// The last argument passes on a number of values the call doesn't show (`...`,
    /// another call), so there may be more keys, of any type.
    pub open: bool,
}

#[derive(Debug, Clone)]
pub struct CallResolution {
    pub func_idx: FunctionIndex,
    pub expected_args: Vec<ResolvedCallArg>,
    /// What the call binds each generic to, and the argument binding it. A generic
    /// `key_arguments` binds has an entry for each of its keys.
    pub generic_subs: Vec<GenericBinding>,
    pub key_arguments: Option<KeyArguments>,
    /// The generics of the callee the call leaves unbound: neither an argument nor the
    /// receiver says what they are.
    pub unbound_generics: Vec<String>,
    pub projected_f_idx: Option<FunctionIndex>,
    /// For method calls on a parameterized receiver, the substitution of the
    /// receiver class's type params to concrete types (e.g. `{T: boolean}`).
    /// Used by the `param-constraint-mismatch` diagnostic to enforce `@requires`.
    pub receiver_param_subs: crate::collections::HashMap<String, ValueType>,
    /// For method calls (`receiver:method(...)`), the receiver's class table.
    /// None for non-method calls or when the receiver doesn't resolve to a
    /// `Table`. Currently consumed only by `resolve_keyof_target` (which the
    /// completion, references, and generic_constraint_mismatch sites all go
    /// through) — the population logic is intentionally narrow, so check with
    /// those callers before repurposing this field.
    pub receiver_table_idx: Option<TableIndex>,
    /// For arguments whose parameter type is (or contains) `keyof X`, the resolved
    /// targets keyed by 0-based argument index (excluding `self`). Populated in
    /// `record_call_resolution` when the keyof is flattened to its key union, so
    /// go-to-definition and hover on the string literal can jump to the named field.
    pub keyof_arg_targets: crate::collections::HashMap<usize, Vec<KeyofSource>>,
}

/// A table `keyof X` reads keys from: `X`, or a member of an intersection `X` is.
#[derive(Debug, Clone)]
pub enum KeyofSource {
    Table(TableIndex),
    /// A type another file's builder built (`TableShape::built`).
    Shape(Box<TableShape>),
}

impl KeyofSource {
    pub fn table(&self) -> Option<TableIndex> {
        match self {
            KeyofSource::Table(idx) => Some(*idx),
            KeyofSource::Shape(_) => None,
        }
    }
}

impl CallResolution {
    /// What the call binds each generic to: one several arguments bind, to any of
    /// theirs.
    pub fn generic_bindings(&self) -> crate::collections::HashMap<String, ValueType> {
        let mut bindings = crate::collections::HashMap::default();
        for (name, bound, _) in &self.generic_subs {
            let bound = match bindings.remove(name) {
                Some(other) => ValueType::make_union(vec![other, bound.clone()]),
                None => bound.clone(),
            };
            bindings.insert(name.clone(), bound);
        }
        bindings
    }

    /// Resolve the tables whose fields define the valid keys for a `keyof X`
    /// generic constraint at this call site:
    /// - `keyof self` returns `receiver_table_idx` (populated for method calls only)
    /// - `keyof T` looks up T's binding in `generic_subs`
    ///   (`ValueType::keyof_sources`)
    ///
    /// Returns `None` when the target isn't bound to tables — which the
    /// keyof check sites (validation, completion, references) treat as
    /// "no constraint to enforce" (graceful no-op).
    pub fn resolve_keyof_target(&self, ref_name: &str) -> Option<Vec<KeyofSource>> {
        if ref_name == crate::annotations::KEYOF_SELF_TARGET {
            self.receiver_table_idx.map(|idx| vec![KeyofSource::Table(idx)])
        } else {
            self.generic_subs.iter()
                .find(|(n, _, _)| n == ref_name)
                .and_then(|(_, vt, _)| vt.keyof_sources(self.receiver_param_subs.get(ref_name) == Some(vt)))
        }
    }
}

/// The generic classes an annotation declares with type args (`Query<Row>|table`), which
/// their `ValueType` doesn't hold.
#[derive(Debug, Clone, Default)]
pub struct DeclaredClassArgs {
    /// Each class with its args resolved.
    pub classes: Vec<(TableIndex, Vec<ValueType>)>,
    /// The annotation's other union members, where it has a class above.
    pub others: Vec<ValueType>,
}

#[derive(Debug, Clone)]
pub struct ResolvedCallArg {
    pub expected_type: Option<ValueType>,
    pub arg_expr: ExprId,
    pub param_name: String,
    pub skip_if_nil: bool,
    pub primary_param_type: Option<ValueType>,
    pub start: u32,
    pub end: u32,
    /// Generic type arguments of the argument expression, tracked out-of-band
    /// (e.g. the `[boolean]` in `Schema<boolean>`). Empty when the argument has
    /// no tracked type arguments. Used for generic-argument variance checking.
    pub actual_type_args: Vec<ValueType>,
    /// The generic classes the parameter's annotation declares with type args. Empty
    /// for non-parameterized params.
    pub expected_parameterized: DeclaredClassArgs,
    /// Skip the parameter-name inlay hint for this argument. Set for a trailing
    /// call/`...` argument that is followed by at least one more *named* parameter:
    /// its (possibly multiple) return values may fan out across those later params,
    /// so a single `name:` label could misrepresent the mapping. Conservative
    /// structural heuristic — the call's actual return arity is *not* checked, so a
    /// single-return call in this position (already an arity error) is also flagged;
    /// a trailing value flowing only into a vararg is not (varargs are never hinted).
    /// Purely a hint concern; type-checking is unaffected.
    pub suppress_param_name_hint: bool,
}

// ── Expression IR ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum Expr {
    Literal(ValueType),
    SymbolRef(SymbolIndex, usize), // symbol_idx, version_idx
    BinaryOp { op: Operator, lhs: ExprId, rhs: ExprId },
    UnaryOp { op: Operator, operand: ExprId },
    Grouped(ExprId),
    FunctionCall {
        func: ExprId,
        args: Vec<ExprId>,
        arg_ranges: Vec<(u32, u32)>,
        ret_index: usize,
        call_range: (u32, u32),
        discarded: bool,
        is_method_call: bool,
    },
    FunctionDef(FunctionIndex),
    TableConstructor(TableIndex),
    FieldAccess { table: ExprId, field: String, field_range: Option<(u32, u32)> },
    BracketIndex { table: ExprId, key: ExprId, literal_key: Option<String> },
    VarArgs(usize, bool), // (ret_index, file_level): ret_index 0 = first vararg, etc.
    StripNil(ExprId), // wraps an expression, strips nil from the resolved type
    StripFalsy(ExprId), // wraps an expression, strips nil and false from the resolved type
    StripTruthy(ExprId), // wraps an expression, keeps only falsy values (nil / false) — falsy-region narrowing
    /// Post-assignment field narrowing: strips nil from `inner` only if the
    /// assigned `rhs` resolves to a non-nil type. Emitted when a field access
    /// follows a recent assignment to the same field chain in the same scope.
    AssignNarrow { inner: ExprId, rhs: ExprId },
    /// Overload-based narrowing for multi-return siblings.
    /// Filters return-only overloads by narrowed siblings and computes the union
    /// of types at `ret_index` across compatible overloads.
    /// Each entry in `narrowed`: (sibling_ret_index, narrow_kind).
    OverloadNarrow {
        inner: ExprId,
        func_expr: ExprId,
        ret_index: usize,
        narrowed: Vec<(usize, NarrowKind)>,
    },
    CastAdd(ExprId, ValueType),    // @cast x +Type: resolve inner, union with ValueType
    CastRemove(ExprId, ValueType), // @cast x -Type: resolve inner, strip ValueType from union
    TypeFilter(ExprId, ValueType), // type() guard then-branch: keep only types matching the guard
    ForInVar { iterator_call: ExprId, var_index: usize, state_expr: Option<ExprId> }, // for-in loop variable: iterator_call is the first expression, var_index is which return, state_expr is the second expr (e.g. `tbl` in `next, tbl`)
    BranchMerge(Vec<ExprId>), // union of all branch types after if/elseif/else
    Unknown,
}

impl Expr {
    /// Add the expressions this one's type is computed from to `out`. A table
    /// constructor's or function's are its fields' and returns', read from it.
    pub fn push_operands(&self, out: &mut Vec<ExprId>) {
        match self {
            Expr::Literal(_) | Expr::SymbolRef(..) | Expr::FunctionDef(_) | Expr::TableConstructor(_)
            | Expr::VarArgs(..) | Expr::Unknown => {}
            Expr::BinaryOp { lhs, rhs, .. } => out.extend([*lhs, *rhs]),
            Expr::UnaryOp { operand: inner, .. } | Expr::Grouped(inner) | Expr::FieldAccess { table: inner, .. }
            | Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::StripTruthy(inner)
            | Expr::CastAdd(inner, _) | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _) => out.push(*inner),
            Expr::FunctionCall { func, args, .. } => {
                out.push(*func);
                out.extend(args);
            }
            Expr::BracketIndex { table, key, .. } => out.extend([*table, *key]),
            Expr::AssignNarrow { inner, rhs } => out.extend([*inner, *rhs]),
            Expr::OverloadNarrow { inner, func_expr, .. } => out.extend([*inner, *func_expr]),
            Expr::ForInVar { iterator_call, state_expr, .. } => {
                out.push(*iterator_call);
                out.extend(state_expr);
            }
            Expr::BranchMerge(values) => out.extend(values),
        }
    }
}

/// Narrowing direction for a multi-return sibling, used by `Expr::OverloadNarrow`
/// to filter return-only overloads at a given return position.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum NarrowKind {
    /// Sibling was stripped of nil (e.g. `x ~= nil`). Overload position must have a non-nil value.
    StripNil,
    /// Sibling was narrowed to truthy (e.g. `if x then` then-branch). Overload position must have a truthy value.
    StripFalsy,
    /// Sibling was narrowed to falsy (e.g. `if not x then` then-branch or `if x then` else-branch).
    /// Overload position must have a nil or `false` value.
    StripTruthy,
    /// Sibling was narrowed by equality to a class-typed value (e.g. `x == ERROR.MAX` where `ERROR.MAX: EnumValue`).
    /// Overload position's type must contain (or intersect) the named class.
    ClassEq(String),
    /// Sibling was numerically compared against a literal bound (e.g. `if x > 1 then`).
    /// Overload positions whose number-literal value provably fails `value <op> bound`
    /// are eliminated (e.g. a `0` case is dropped by `> 1`). Plain `number`/`any` cases
    /// survive since we don't track ranges.
    NumCompare { op: Operator, bound: String },
}

/// The names one multi-value call fills (`local a, b = F()`), each with its
/// return position, and that call's range. A member whose value no longer
/// comes from that call was reassigned: a guard on it says nothing about the
/// others, nor theirs about it.
#[derive(Debug, Clone, Default)]
pub struct MultiReturnGroup {
    pub call_range: (u32, u32),
    pub members: Vec<(usize, SymbolIndex)>,
}

#[derive(Debug, Clone)]
pub struct DeferredSiblingNarrowing {
    pub func_expr: ExprId,
    /// The range of the call the siblings' values come from.
    pub call_range: (u32, u32),
    pub siblings: Vec<(usize, SymbolIndex)>,
    pub scope: ScopeIndex,
    pub narrowed: Vec<(usize, NarrowKind)>,
    /// The first expression lowered after the guard. A read lowered before it, in the
    /// scope an early exit narrows the rest of, comes before the guard.
    pub guarded_from: ExprId,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pairwise dedup `dedup_union_members` keeps for short lists.
    fn dedup_pairwise(flat: Vec<ValueType>) -> Vec<ValueType> {
        let mut deduped = Vec::new();
        for t in flat {
            if !deduped.contains(&t) {
                deduped.push(t);
            }
        }
        deduped
    }

    /// A list that is also a lookup gives each kind of key its own elements.
    #[test]
    fn elements_by_key_reads_its_kind_of_key() {
        let names = ElementsByKey(vec![
            (KeyKinds::LIST, ValueType::String(None)),
            (KeyKinds::STRING, ValueType::Boolean(None)),
        ]);
        assert_eq!(names.under(KeyKinds::LIST), Some(ValueType::String(None)));
        assert_eq!(names.under(KeyKinds::STRING), Some(ValueType::Boolean(None)));
        assert_eq!(names.under(KeyKinds::OBJECT), None);
        assert_eq!(names.under(KeyKinds::ANY), Some(ValueType::make_union(vec![ValueType::String(None), ValueType::Boolean(None)])));

        // With nothing appended, its list holds what number keys do.
        let seen = ElementsByKey(vec![
            (KeyKinds::NUMBER, ValueType::Number),
            (KeyKinds::STRING, ValueType::Boolean(None)),
        ]);
        assert_eq!(seen.under(KeyKinds::LIST), Some(ValueType::Number));
    }

    #[test]
    fn long_union_dedup_matches_pairwise() {
        let members = [
            ValueType::String(Some("a".into())),
            ValueType::String(Some("b".into())),
            ValueType::String(None),
            ValueType::NumberLiteral("1".into()),
            ValueType::NumberLiteral("a".into()),
            ValueType::Table(Some(TableIndex(1))),
            ValueType::Table(Some(TableIndex(2))),
            ValueType::Table(None),
            ValueType::Function(Some(FunctionIndex(1))),
            ValueType::Function(None),
            ValueType::TypeVariable("a".into()),
            ValueType::Boolean(Some(true)),
            ValueType::Nil,
            ValueType::Secret(Box::new(ValueType::String(Some("a".into())))),
            ValueType::OpaqueAlias("Id".into(), Box::new(ValueType::Number)),
            ValueType::Intersection(vec![ValueType::Table(Some(TableIndex(1))), ValueType::Function(None)]),
            ValueType::TableShape(Box::new(TableShape::new(vec![("a".into(), ValueType::Number)]))),
        ];
        // Each member three times, rotated so repeats land far from each other.
        let flat: Vec<ValueType> = (0..3)
            .flat_map(|round| members.iter().cycle().skip(round * 5).take(members.len()).cloned())
            .collect();
        assert_eq!(dedup_union_members(flat.clone()), dedup_pairwise(flat));
    }

    fn lit(s: &str) -> ValueType {
        ValueType::String(Some(s.into()))
    }

    #[test]
    fn case_insensitive_wraps_only_the_string_literals() {
        let wrapped = ValueType::case_insensitive(ValueType::Union(vec![lit("ON"), ValueType::Nil, lit("OFF"), ValueType::Number]));
        assert_eq!(wrapped, ValueType::Union(vec![
            ValueType::CaseInsensitive(Box::new(ValueType::Union(vec![lit("ON"), lit("OFF")]))),
            ValueType::Nil,
            ValueType::Number,
        ]));
        // Nothing to compare without regard to case: unchanged.
        assert_eq!(ValueType::case_insensitive(ValueType::String(None)), ValueType::String(None));
        // Re-wrapping merges into the one wrapper.
        let again = ValueType::case_insensitive(ValueType::union(wrapped.clone(), lit("AUTO")));
        assert_eq!(again, ValueType::Union(vec![
            ValueType::CaseInsensitive(Box::new(ValueType::Union(vec![lit("ON"), lit("OFF"), lit("AUTO")]))),
            ValueType::Nil,
            ValueType::Number,
        ]));
    }

    #[test]
    fn a_literal_matching_a_member_ignoring_case_is_that_member() {
        let point = ValueType::case_insensitive(ValueType::Union(vec![lit("TOPLEFT"), lit("CENTER")]));
        assert!(lit("topleft").is_assignable_to(&point));
        assert!(lit("Center").is_assignable_to(&point));
        assert!(ValueType::Union(vec![lit("topLeft"), lit("CENTER")]).is_assignable_to(&point));
        assert!(ValueType::secret_of(lit("center")).is_assignable_to(&point));
        assert!(ValueType::String(None).is_assignable_to(&point));
        assert!(!lit("middle").is_assignable_to(&point));
        assert!(!ValueType::Union(vec![lit("topleft"), lit("middle")]).is_assignable_to(&point));
        assert!(!ValueType::Number.is_assignable_to(&point));
        // Optional parameter.
        assert!(lit("center").is_assignable_to(&ValueType::union(point.clone(), ValueType::Nil)));
        // An exact literal union stays exact.
        assert!(!lit("topleft").is_assignable_to(&ValueType::Union(vec![lit("TOPLEFT"), lit("CENTER")])));
    }

    #[test]
    fn a_case_insensitive_value_flows_as_its_members() {
        let point = ValueType::case_insensitive(ValueType::Union(vec![lit("TOPLEFT"), lit("CENTER")]));
        assert!(point.is_assignable_to(&ValueType::String(None)));
        assert!(point.is_assignable_to(&ValueType::Union(vec![lit("TOPLEFT"), lit("CENTER"), lit("BOTTOM")])));
        assert!(!point.is_assignable_to(&lit("TOPLEFT")));
        // Into another case-insensitive type spelling its members differently.
        let mixed = ValueType::case_insensitive(ValueType::Union(vec![lit("TopLeft"), lit("Center")]));
        assert!(point.is_assignable_to(&mixed));
        assert!(point.can_concat_to_string());
        assert_eq!(point.widen_literals(), ValueType::String(None));
        assert_eq!(point.strip_opaque(), &ValueType::Union(vec![lit("TOPLEFT"), lit("CENTER")]));
        // A plain `string` alongside subsumes it, as it does literals.
        assert_eq!(ValueType::union(point, ValueType::String(None)), ValueType::String(None));
    }

    #[test]
    fn stripping_nil_from_a_huge_literal_union_is_linear() {
        let names = (0..50_000).map(|i| ValueType::String(Some(format!("Template{i}"))));
        let optional = ValueType::Union(names.chain([ValueType::Nil]).collect());
        let started = std::time::Instant::now();
        let stripped = optional.strip_nil();
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        assert!(matches!(&stripped, ValueType::Union(m) if m.len() == 50_000 && !m.contains(&ValueType::Nil)));
    }
}
