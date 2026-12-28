use crate::collections::{HashMap, HashSet};
use crate::ast::AstNode;
use crate::syntax::SyntaxKind;
use crate::syntax::{SyntaxNode, NodeOrToken};
use crate::types::{ResolvedOverload, ValueType};
use annotation_types::{find_hash_comment, text_after, trailing_description};
use crate::syntax::stack::ensure_sufficient_stack;

// The annotation type *data model* (`AnnotationType`, `TuplePosition`,
// `ParamInfo`, `Visibility`, `KEYOF_SELF_TARGET`) lives in `wowlua_core` because
// the IR types embed it. Re-exported here so the parsing/scanning code below —
// and every `crate::annotations::AnnotationType` use site across the crate —
// keeps referring to it at this path.
pub use wowlua_core::annotations::{
    AnnotationType, BUILT_GENERIC, KEYOF_SELF_TARGET, ParamInfo, TuplePosition, Visibility,
};

/// Check if an annotation type is nullable (contains nil at the top level).
pub fn annotation_type_is_nullable(ann: &AnnotationType) -> bool {
    match ann {
        AnnotationType::Simple(s) => s == "nil",
        AnnotationType::Union(members) => members.iter().any(annotation_type_is_nullable),
        AnnotationType::VarArgs(inner) => annotation_type_is_nullable(inner),
        AnnotationType::NonNil(_) => false,
        AnnotationType::Intersection(_) => false,
        _ => false,
    }
}

/// Whether an annotation is the empty "no annotation" sentinel (`Simple("")`).
/// The workspace scan synthesizes this for a signature parameter — including a
/// bare `...` — that carries no `@param` type (see `scan_file_globals`). Such a
/// vararg annotation must be treated as absent (`None`), otherwise the type
/// formatters render it as `...: ` (a dangling colon with an empty type).
pub fn annotation_type_is_empty(ann: &AnnotationType) -> bool {
    matches!(ann, AnnotationType::Simple(s) if s.is_empty())
}

/// Check if an annotation type contains a `Backtick(...)` anywhere (including inside unions).
pub fn annotation_contains_backtick(ann: &AnnotationType) -> bool {
    match ann {
        AnnotationType::Backtick(_) => true,
        AnnotationType::Union(members) => members.iter().any(annotation_contains_backtick),
        AnnotationType::Intersection(members) => members.iter().any(annotation_contains_backtick),
        AnnotationType::NonNil(inner) => annotation_contains_backtick(inner),
        AnnotationType::Tuple(positions, _) => positions.iter().any(|p| annotation_contains_backtick(&p.typ)),
        _ => false,
    }
}

/// Collect every type *name* referenced anywhere in an annotation type, including
/// the heads of `Parameterized` types (e.g. `table<K, V>` contributes "table", "K",
/// "V"). Used to build a reverse-dependency graph for incremental re-analysis:
/// over-approximation (including primitives / type-param names) is harmless because
/// the graph is keyed on real declaration names.
pub fn collect_referenced_type_names(ann: &AnnotationType, out: &mut HashSet<String>) {
    match ann {
        AnnotationType::Simple(name) => {
            out.insert(name.clone());
        }
        AnnotationType::Parameterized(name, args) => {
            out.insert(name.clone());
            for a in args {
                collect_referenced_type_names(a, out);
            }
        }
        AnnotationType::Union(members) | AnnotationType::Intersection(members) => {
            for m in members {
                collect_referenced_type_names(m, out);
            }
        }
        AnnotationType::Array(inner)
        | AnnotationType::Backtick(inner)
        | AnnotationType::NonNil(inner)
        | AnnotationType::VarArgs(inner) => collect_referenced_type_names(inner, out),
        AnnotationType::IndexedAccess(base, key) => {
            out.insert(base.clone());
            collect_referenced_type_names(key, out);
        }
        AnnotationType::KeyOf(target) => {
            out.insert(target.clone());
        }
        AnnotationType::Fun(params, returns, _) => {
            for p in params {
                collect_referenced_type_names(&p.typ, out);
            }
            for r in returns {
                collect_referenced_type_names(r, out);
            }
        }
        AnnotationType::TableLiteral(fields) => {
            for (_, t) in fields {
                collect_referenced_type_names(t, out);
            }
        }
        AnnotationType::Tuple(positions, _) => {
            for p in positions {
                collect_referenced_type_names(&p.typ, out);
            }
        }
    }
}

/// Strip a leading class/enum modifier — `(partial)`, `(exact)`, or `(key)` —
/// and any surrounding whitespace.  Returns the remainder unchanged when no
/// modifier is present.
pub fn strip_class_modifier(s: &str) -> &str {
    let trimmed = s.trim_start();
    for modifier in &["(partial)", "(exact)", "(key)"] {
        if let Some(rest) = trimmed.strip_prefix(modifier) {
            return rest.trim_start();
        }
    }
    s
}

/// Collect every type name referenced by a class declaration: parents (which may
/// be parameterized, e.g. `Foo<Bar>` or `table<K, V>`), field types, overload
/// param/return types, generic-constraint type-arg substitutions, and
/// `@built-name` field targets.
pub fn class_referenced_names(c: &ClassDecl, out: &mut HashSet<String>) {
    for parent in &c.parents {
        // Parents are stored as raw strings (possibly parameterized); parse so that
        // `Foo<Bar>` contributes both "Foo" and "Bar".
        collect_referenced_type_names(&annotation_types::parse_type(parent), out);
    }
    for (_, typ, _) in &c.fields {
        collect_referenced_type_names(typ, out);
    }
    for ov in &c.overloads {
        for p in &ov.params {
            collect_referenced_type_names(&p.typ, out);
        }
        for r in &ov.returns {
            collect_referenced_type_names(r, out);
        }
    }
    for (constraint, args) in &c.constraint_type_arg_subs {
        out.insert(constraint.clone());
        for a in args {
            out.insert(a.clone());
        }
    }
    for built in c.field_built_names.values() {
        out.insert(built.clone());
    }
}

/// Collect all type names referenced by a global's param types, return types,
/// and overloads. Used by the reverse-dependency graph so that if a class/alias
/// changes, globals whose signatures reference it are included in the affected
/// closure — and files calling those globals (by mentioning the global's name)
/// are re-analyzed even if they don't textually mention the changed class name.
pub fn global_referenced_names(g: &ExternalGlobal, out: &mut HashSet<String>) {
    for p in &g.params {
        collect_referenced_type_names(&p.typ, out);
    }
    for r in &g.returns {
        collect_referenced_type_names(r, out);
    }
    for ov in &g.overloads {
        for p in &ov.params {
            collect_referenced_type_names(&p.typ, out);
        }
        for r in &ov.returns {
            collect_referenced_type_names(r, out);
        }
    }
    if let Some((_, ref bt)) = g.builds_field {
        collect_referenced_type_names(bt, out);
    }
}

/// Extract the target type name from a `keyof X` constraint string.
/// Returns `Some("X")` if the constraint starts with `keyof `, None otherwise.
/// When the target is `KEYOF_SELF_TARGET`, the constraint refers to the call's
/// receiver class rather than another bound generic.
pub fn parse_keyof_constraint(raw: &str) -> Option<&str> {
    raw.strip_prefix("keyof ").map(|s| s.trim())
}

pub fn resolve_primitive_type_name(name: &str) -> Option<ValueType> {
    match name {
        "string" => Some(ValueType::String(None)),
        "number" | "integer" => Some(ValueType::Number),
        "boolean" | "bool" => Some(ValueType::Boolean(None)),
        "table" => Some(ValueType::Table(None)),
        "function" | "fun" => Some(ValueType::Function(None)),
        "any" | "unknown" => Some(ValueType::Any),
        "nil" => Some(ValueType::Nil),
        _ => None,
    }
}

/// Returns the base class name to use when linking a `@class Child : Parent`
/// parent into the inheritance graph, plus the parent's parsed type-arg
/// annotations so callers can resolve them into per-position bindings.
///
/// - A plain parent name (`Parent`) returns `Some(("Parent", []))`.
/// - A parameterized parent (`Child<TCur, TShared> : Parent<TCur>`) returns
///   `Some(("Parent", [Simple("TCur")]))`, regardless of whether the args
///   identity-forward the child's own params. Renamed/reordered/concrete args
///   link too; soundness of type-arg comparisons is provided by the recorded
///   `parent_type_bindings` rather than positional name matching.
/// - `table<K, V>` parents return `None` (handled separately via key/value types), and
///   so does `table`: the type any class's values are, not the `table` library.
pub fn parent_link_with_bindings(parent_name: &str) -> Option<(String, Vec<AnnotationType>)> {
    if parent_name == "table" {
        return None;
    }
    if !parent_name.contains('<') {
        return Some((parent_name.to_string(), Vec::new()));
    }
    match parse_type(parent_name) {
        AnnotationType::Parameterized(base, _) if base == "table" => None,
        AnnotationType::Parameterized(base, args) => Some((base, args)),
        _ => None,
    }
}

/// Resolve direct-parent type-arg bindings for `parent_type_bindings`.
/// For each parent string with type args whose base class name resolves in
/// `classes`, returns `(parent_idx, bindings)` where each binding is the
/// parent type-arg resolved via the caller-supplied `resolve_fn` with the
/// child's type params registered as generics (so a forwarded child param
/// name becomes `TypeVariable`).
///
/// Shared between `prescan.rs` (per-file) and `build_on_stubs.rs` (workspace);
/// the only difference is which type resolver they pass in.
pub fn collect_parent_type_bindings(
    parents: &[String],
    child_type_params: &[String],
    classes: &impl crate::analysis::layered_map::NameLookup<crate::types::TableIndex>,
    mut resolve_fn: impl FnMut(&AnnotationType, &[(String, Option<String>)]) -> Option<crate::types::ValueType>,
) -> Vec<(crate::types::TableIndex, Vec<crate::types::ValueType>)> {
    let child_generics: Vec<(String, Option<String>)> = child_type_params.iter()
        .map(|p| (p.clone(), None)).collect();
    let mut out = Vec::new();
    for p in parents {
        let Some((base, args)) = parent_link_with_bindings(p) else { continue };
        if args.is_empty() { continue; }
        let Some(&parent_idx) = classes.lookup(base.as_str()) else { continue };
        if out.iter().any(|(pi, _)| *pi == parent_idx) { continue; }
        let bindings: Vec<crate::types::ValueType> = args.iter()
            .map(|a| resolve_fn(a, &child_generics).unwrap_or(crate::types::ValueType::Any))
            .collect();
        out.push((parent_idx, bindings));
    }
    out
}

/// Extract `self` / `self<X>` from an overload's return annotations.
///
/// Returns `(filtered_returns, self_type_args)` where `filtered_returns` contains
/// only the non-self return annotations and `self_type_args` is:
/// - `Some(args)` if `self<X>` was found (args from the Parameterized variant)
/// - `Some(vec![])` if bare `self` was found
/// - `None` if no self return was present
pub fn extract_overload_self_return(
    returns: &[AnnotationType],
) -> (Vec<&AnnotationType>, Option<Vec<AnnotationType>>) {
    let mut self_type_args = None;
    let filtered: Vec<&AnnotationType> = returns.iter().filter(|at| {
        match at {
            AnnotationType::Parameterized(name, args) if name == "self" => {
                self_type_args = Some(args.clone());
                false
            }
            AnnotationType::Simple(name) if name == "self" => {
                self_type_args = Some(Vec::new());
                false
            }
            _ => true,
        }
    }).collect();
    (filtered, self_type_args)
}

#[derive(Debug)]
pub struct SelfFieldEntry {
    pub name: String,
    pub annotation_type: AnnotationType,
    pub byte_range: Option<(u32, u32)>,
    /// True when type was inferred (no `---@type`) — may be nil before assignment runs.
    pub inferred: bool,
    /// Full byte range `(start, end)` of the RHS function-call expression when the
    /// coarse scan could not resolve it to a concrete type (the inferred type is
    /// `any`). The per-file engine *can* resolve it (including generic type args),
    /// so this range lets the deferred harvest re-analyze the defining file and
    /// recover the field's precise type arguments. `None` for non-funcall or
    /// coarsely-resolvable fields. Matches `Expr::FunctionCall.call_range`.
    pub deferred_call_range: Option<(u32, u32)>,
    /// The type is a call's the scan read off its callee's `@return`, no
    /// `@built-name` class among them: the class harvest's to type.
    pub unbuilt_call: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedSelfField {
    pub class_name: String,
    pub field_name: String,
    pub annotation_type: AnnotationType,
    pub visibility: Visibility,
    pub byte_range: (u32, u32),
    /// Bare assignment with no `---@type` — may be nil before the assignment runs.
    pub inferred: bool,
    /// The type the scan reads off a bare write's value, where `annotation_type`
    /// only registers the field: the stub blob's type for it
    /// (`ClassDecl::inferred_field_types`).
    pub inferred_type: Option<AnnotationType>,
}

/// Expand a `Simple(name)` annotation that refers to a tuple-form alias into
/// the alias body. Also unwraps the `Simple` when it's the only member of a
/// one-element `Union`. Leaves other annotations unchanged.
pub fn expand_tuple_form_alias(
    ann: &AnnotationType,
    tuple_form_aliases: &crate::collections::HashMap<String, AnnotationType>,
) -> AnnotationType {
    if let AnnotationType::Simple(name) = ann
        && let Some(body) = tuple_form_aliases.get(name) {
            return body.clone();
        }
    ann.clone()
}

/// Extract the tuple-union cases from an annotation that passed
/// `annotation_is_tuple_form`. Returns `(positions, description)` per case.
pub fn tuple_form_cases(ann: &AnnotationType) -> Vec<(Vec<TuplePosition>, Option<String>)> {
    match ann {
        AnnotationType::Tuple(positions, description) => {
            vec![(positions.clone(), description.clone())]
        }
        AnnotationType::Union(members) => members.iter().filter_map(|m| {
            if let AnnotationType::Tuple(p, d) = m {
                Some((p.clone(), d.clone()))
            } else { None }
        }).collect(),
        _ => Vec::new(),
    }
}

/// Shared tuple-union lowering. Given the parsed cases and a type resolver,
/// produces the per-position column-union `ValueType`s and raw `AnnotationType`s,
/// the label vector sourced from the first case, and one return-only
/// `ResolvedOverload` per case (empty when there's only a single case — nothing
/// to discriminate between).
pub fn lower_tuple_form_cases<F>(
    cases: &[(Vec<TuplePosition>, Option<String>)],
    mut resolve: F,
) -> (Vec<ValueType>, Vec<AnnotationType>, Vec<Option<String>>, Vec<ResolvedOverload>)
where F: FnMut(&AnnotationType) -> Option<ValueType>,
{
    // Arity is the max across cases — shorter cases are implicitly padded with
    // nil at missing positions, mirroring Lua's runtime semantics for missing
    // return values. E.g. `(number, ...any) | (nil)` gives column 1 = number|nil
    // and column 2 = any|nil.
    let arity = cases.iter().map(|(p, _)| p.len()).max().unwrap_or(0);
    let nil_ann = || AnnotationType::Simple("nil".to_string());
    let mut col_vts = Vec::with_capacity(arity);
    let mut col_raws = Vec::with_capacity(arity);
    for col in 0..arity {
        let types: Vec<AnnotationType> = cases.iter()
            .map(|(p, _)| p.get(col).map(|tp| tp.typ.clone()).unwrap_or_else(nil_ann))
            .collect();
        let raw = if types.len() == 1 { types.into_iter().next().unwrap() }
            else { AnnotationType::Union(types) };
        let vt = resolve(&raw).unwrap_or(ValueType::Any);
        col_vts.push(vt);
        col_raws.push(raw);
    }
    // Per-column label: first case that provides a name at that position wins.
    let labels: Vec<Option<String>> = (0..arity).map(|col| {
        cases.iter().find_map(|(p, _)| p.get(col).and_then(|tp| tp.name.clone()))
    }).collect();
    let overloads: Vec<ResolvedOverload> = if cases.len() > 1 {
        cases.iter().map(|(positions, description)| {
            let returns: Vec<ValueType> = positions.iter()
                .map(|tp| resolve(&tp.typ).unwrap_or(ValueType::Any))
                .collect();
            let has_vararg_tail = matches!(
                positions.last().map(|tp| &tp.typ),
                Some(AnnotationType::VarArgs(_))
            );
            ResolvedOverload {
                params: Vec::new(),
                returns,
                // Return-only overloads never become the `matching_overload`
                // read by the type-args caching path, so raw returns are unused
                // here — keep empty, matching the doc and the other synthesized
                // sites (narrowing.rs, resolve.rs).
                returns_raw: Vec::new(),
                is_return_only: true,
                description: description.clone(),
                has_vararg_tail,
                is_vararg: false,
                returns_self_type_args: None,
            }
        }).collect()
    } else {
        Vec::new()
    };
    (col_vts, col_raws, labels, overloads)
}

/// True if `ann` is a `Tuple` or a `Union` every member of which is a `Tuple`.
/// This is the shape produced by the new tuple-union `@return` syntax.
pub fn annotation_is_tuple_form(ann: &AnnotationType) -> bool {
    match ann {
        AnnotationType::Tuple(..) => true,
        AnnotationType::Union(members) if !members.is_empty() => {
            members.iter().all(|m| matches!(m, AnnotationType::Tuple(..)))
        }
        _ => false,
    }
}

/// Returns `Protected` for names starting with `_` when `implicit_protected_prefix`
/// is enabled, `Public` otherwise. Used as the default visibility for runtime-discovered
/// fields (e.g. `self._foo = bar`). NOT used for explicit `@field` declarations — those
/// default to `Public` since the author had the opportunity to write `@field protected`.
pub fn default_visibility_for_name(name: &str, implicit_protected_prefix: bool) -> Visibility {
    if implicit_protected_prefix && name.starts_with('_') {
        Visibility::Protected
    } else {
        Visibility::Public
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CastMode {
    Replace,  // ---@cast x string
    Add,      // ---@cast x +string
    Remove,   // ---@cast x -string
}

/// Parse a `@cast` comment into `(var_name, mode, type_str)`.
///
/// Accepts every form the comment scanners recognize: the tight line comment
/// (`---@cast x T`), the spaced line comment (`--- @cast x T`), and the block
/// comment (`--[[@cast x T]]` / `--[[ @cast x T ]]`). Returns `None` when the
/// text isn't a well-formed cast directive. Locating the tag past the comment
/// delimiter (rather than stripping a fixed `---@cast` prefix) is what keeps the
/// spaced variant from being silently dropped by downstream consumers. The
/// spaced form is exactly one optional space, matching [`strip_line_annotation_prefix`].
pub fn parse_cast_comment(text: &str) -> Option<(&str, CastMode, &str)> {
    let body = if let Some(rest) = text.strip_prefix("--[[") {
        rest.trim_end_matches("]]")
    } else {
        text.strip_prefix("---")?
    };
    let after = body.strip_prefix(' ').unwrap_or(body).strip_prefix("@cast")?;
    // Require a boundary after the tag so `@casting`/`@castfoo` don't match.
    if after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let content = after.trim_end_matches("]]").trim();
    let (var_name, type_str) = content.split_once(char::is_whitespace)?;
    let type_str = type_str.trim();
    // A `--` here starts the description, not a `-` remove.
    let (mode, type_str) = if let Some(s) = type_str.strip_prefix('+') {
        (CastMode::Add, s)
    } else if let Some(s) = type_str.strip_prefix('-').filter(|s| !s.starts_with('-')) {
        (CastMode::Remove, s)
    } else {
        (CastMode::Replace, type_str)
    };
    // The text after the type is a description (`@cast x Foo -- note`).
    let type_str = leading_type(type_str);
    if type_str.is_empty() {
        return None;
    }
    Some((var_name, mode, type_str))
}

/// Whether a `@cast` target is a field path (`self.frame`, `obj:m`, `t[1]`) rather
/// than a variable name. A cast only retypes a variable, so such a cast is dropped.
pub fn cast_target_is_field_path(target: &str) -> bool {
    target.contains(['.', ':', '['])
}

/// Strip a line doc-comment opener (`---` plus an optional single space) and the
/// `@`, returning the annotation body (e.g. `class Foo` for both `---@class Foo`
/// and `--- @class Foo`). Returns `None` for non-annotation comments. This is the
/// canonical spaced-aware prefix stripper: the tight `---@tag` and spaced
/// `--- @tag` doc-comment styles must behave identically everywhere a `@tag` is
/// recognized, so line-comment tag scanners should route through here rather
/// than stripping a fixed `---@` prefix (which silently drops the spaced form).
///
/// Leniency is deliberately exactly one space — the same as `comment_is_tag`
/// and the `--- @class ` class-discovery / `find_field_comment_range` literals — so
/// recognition stays uniform. Widening this to arbitrary whitespace would let a
/// pass detect `---  @field` (two spaces) that the range/discovery sites can't
/// locate, making detection and reporting disagree.
pub fn strip_line_annotation_prefix(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---")?;
    rest.strip_prefix(' ').unwrap_or(rest).strip_prefix('@')
}

/// Whether a comment token is a `@cast` directive — the tight/spaced line forms
/// (`---@cast`, `--- @cast`) or the block form (`--[[@cast`, `--[[ @cast`) —
/// regardless of whether its body is well-formed. Recognition-only companion to
/// [`parse_cast_comment`] (a proper superset: every string the parser accepts is
/// recognized here), used by the comment scanners to decide what to collect.
pub fn is_cast_comment(text: &str) -> bool {
    let body = if let Some(rest) = text.strip_prefix("--[[") {
        rest
    } else if let Some(rest) = text.strip_prefix("---") {
        rest
    } else {
        return false;
    };
    // One optional space after the opener, matching `parse_cast_comment`.
    let body = body.strip_prefix(' ').unwrap_or(body);
    match body.strip_prefix("@cast") {
        // A boundary after the tag rules out `@casting`/`@castfoo`.
        Some(rest) => !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'),
        None => false,
    }
}

/// A `@class`/`@enum` assignment whose value is a call passing only string
/// literals (`---@enum State` over `local State = EnumUtil.MakeEnum("A", "B")`).
/// The annotation scan can't see whether the callee is `@returns-enum`, so it
/// records the call; the class build adds one member per argument once the
/// callee resolves to such a function, as it would for the equivalent table
/// constructor.
#[derive(Debug, Clone, PartialEq)]
pub struct EnumCallDecl {
    /// The callee's name chain (`["EnumUtil", "MakeEnum"]`).
    pub callee: Vec<String>,
    /// Each argument's string value and source range, in order.
    pub args: Vec<(String, (u32, u32))>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClassDecl {
    pub name: String,
    pub type_params: Vec<String>,
    #[serde(default)]
    pub type_param_constraints: Vec<Option<String>>,
    pub parents: Vec<String>,
    pub fields: Vec<(String, AnnotationType, Visibility)>,
    pub accessors: Vec<(String, Visibility)>,
    pub overloads: Vec<OverloadSig>,
    pub generics: Vec<(String, Option<String>)>,
    /// For defclass-scanned classes: maps constraint parent name → resolved type arg values.
    /// E.g. for `@generic T: Class<P>` with P=Animal → [("Class", ["Animal"])]
    pub constructor_methods: Vec<String>,
    pub constraint_type_arg_subs: Vec<(String, Vec<String>)>,
    /// A builder chain names the class (`@built-name`) and fills it: the scan has the
    /// fields it can follow, the engine all of them (`PreResolvedGlobals::built_types`).
    pub built: bool,
    /// Maps class field name → @built-name class name for class-level static fields.
    /// Used during inheritance to substitute parent built types with child overrides.
    /// E.g. Element: {"_STATE_SCHEMA": "ElementState"}, BaseFrame: {"_STATE_SCHEMA": "BaseFrameState"}
    pub field_built_names: crate::collections::HashMap<String, String>,
    /// True when the declaration comes from `@enum` rather than `@class`
    pub is_enum: bool,
    /// True when declared with `@enum (key)` — enum type comes from table keys, always String.
    #[serde(default)]
    pub is_key_enum: bool,
    /// `@correlated field1, field2, ...` — groups of fields always nil/non-nil together
    pub correlated_groups: Vec<Vec<String>>,
    /// Byte range of the @class comment token: (start_byte, end_byte).
    /// Set during `scan_all_annotations` when the @class comment is found.
    pub def_range: Option<(u32, u32)>,
    /// Source file path, set by the caller after scanning.
    pub def_path: Option<std::path::PathBuf>,
    /// Per-field byte ranges from `@field` annotation tokens: field name → (start, end).
    #[serde(default)]
    pub field_ranges: HashMap<String, (u32, u32)>,
    /// Per-field source file paths, for fields discovered in a different file than `def_path`.
    /// When present, overrides `def_path` for that field's location in `field_locations`.
    #[serde(default)]
    pub field_paths: HashMap<String, std::path::PathBuf>,
    /// `@see <target>` — cross-reference link(s) attached to this `@class`. Doc-only.
    #[serde(default)]
    pub see: Vec<String>,
    /// Field names from explicit `@field` annotations (not inferred from constructor self-fields).
    /// Used by doc generation to distinguish documented API fields from internal implementation fields.
    #[serde(default)]
    pub declared_field_names: HashSet<String>,
    /// Literal text for fields enriched from table constructors (e.g. `Poor = 0` → "0", `Red = "RED"` → `"RED"`).
    /// Used to show enum values in hover like `(field) Poor: number = 0`.
    #[serde(default)]
    pub field_literals: HashMap<String, String>,
    /// Per-field description text from `@field` annotations (text after the type).
    /// E.g. `@field Foo number The foo count.` → "Foo" → "The foo count."
    /// Not serialized into the precomputed stubs blob — populated at scan time.
    #[serde(skip)]
    pub field_descriptions: HashMap<String, String>,
    /// The doc comment above the `@class` line (display-only, shown in hover).
    /// Not serialized into the precomputed stubs blob — populated at scan time.
    #[serde(skip)]
    pub doc: Option<String>,
    /// Fields from bare self-field assignments — treated as truthiness-uncertain
    /// since the assignment may not have run yet.
    #[serde(skip)]
    pub bare_inferred_field_names: HashSet<String>,
    /// Constructor entries that declare their own type — a `---@type T` /
    /// `--[[@as T]]` on the entry, or a `---@class` on it — rather than one the
    /// scan inferred from the value, so they are never placeholders the
    /// constructor's real table may replace. Workspace-only (not in the stub blob).
    #[serde(skip)]
    pub typed_ctor_entries: HashSet<String>,
    /// Constructor entries holding a function literal, which the class scan can
    /// only type as a bare `function` (the global scan carries their signatures
    /// as methods). A `self` write to one types the field instead, as it does a
    /// field a method is defined at, and drops it from here. Workspace-only (not
    /// in the stub blob).
    #[serde(skip)]
    pub ctor_function_entries: HashSet<String>,
    /// Constructor entries the class scan could only type `any` (a reference or a
    /// call): registered so the field exists in other files, but a type an
    /// ancestor declares for the field wins over them. Workspace-only (not in the
    /// stub blob).
    #[serde(skip)]
    pub untyped_ctor_entries: HashSet<String>,
    /// Constructor entries the class scan typed from their value alone (`5`, a
    /// nested `{}`, or `any` for a reference or a call), not by a type the entry
    /// declares: a scan inference the class harvest replaces with the type the
    /// constructor's file gives the entry (`deferred::class_field_scan_typed`).
    /// Workspace-only (not in the stub blob).
    #[serde(skip)]
    pub inferred_ctor_entries: HashSet<String>,
    /// The types the scan reads off the values of the fields it only registers
    /// (`self.x = 5`, a constructor's `x = 5`: `any` in `fields`), which the class
    /// harvest types in a workspace. The stub sources have no harvest: the stub blob
    /// and its scan index take these (`type_inferred_class_fields`); the workspace
    /// build never reads them, so the rebuild comparison (`classes_match`) doesn't
    /// either. Not in the stub blob.
    #[serde(skip)]
    pub inferred_field_types: HashMap<String, AnnotationType>,
    /// For constructor self-fields whose coarse type is `any` because the RHS is a
    /// function call the scan couldn't resolve: maps field name → the RHS call's
    /// byte range. Lets the deferred harvest recover the field's precise type
    /// arguments from the per-file engine. Workspace-only (not in the stub blob).
    #[serde(skip)]
    pub deferred_field_call_ranges: HashMap<String, (u32, u32)>,
    /// The string-literal call the declaration is assigned from, if any — see
    /// [`EnumCallDecl`]. Workspace-only (not in the stub blob).
    #[serde(skip)]
    pub enum_call: Option<EnumCallDecl>,
    /// `@secret-when` predicates on the class: the conditions under which its
    /// secret fields hold secrets, so a guard clearing all of them unwraps field
    /// reads.
    #[serde(default)]
    pub secret_when: Vec<String>,
    /// What an XML frame's `<OnLoad>` handler adds to it. Workspace-only (not in
    /// the stub blob).
    #[serde(skip)]
    pub onload: OnLoadScripts,
}

/// What an XML frame's `<OnLoad>` handler does that its markup can't declare: the
/// global functions it runs on the frame (`function="F"`, or `F(self)` in a
/// script), the methods of its mixins it runs (`method="M"`), and the members its
/// scripts assign (`self.x = ...`, or a child's `self:GetParent().x = ...`), which
/// are also among the class's `fields`. stub_gen follows the functions and methods
/// through wow-ui-source; a workspace build, which can't follow a function,
/// treats a frame running one as open (its mixins' methods are scanned already).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OnLoadScripts {
    pub functions: Vec<String>,
    pub methods: Vec<String>,
    pub fields: Vec<String>,
}

impl ClassDecl {
    /// Take `other`'s definition site for each field this declaration doesn't
    /// locate yet. A field's range and path come from the same declaration: one
    /// this declaration already locates keeps its own path (`def_path`, unless
    /// `field_paths` names another file), never `other`'s file around this
    /// declaration's offsets.
    pub fn merge_field_sites(&mut self, other: &ClassDecl) {
        for (name, &range) in &other.field_ranges {
            if self.field_ranges.contains_key(name) {
                continue;
            }
            let Some(path) = other.field_paths.get(name).or(other.def_path.as_ref()) else { continue };
            self.field_ranges.insert(name.clone(), range);
            self.field_paths.insert(name.clone(), path.clone());
        }
    }

    /// Turn the string-literal call this declaration is assigned from into the
    /// fields its equivalent table constructor would contribute, when the callee
    /// is `@returns-enum` (its name chain is in `returns_enum_paths`): one `number`
    /// member per argument, valued by its position. Names declared by `@field`
    /// keep their declaration.
    pub fn apply_enum_call(&mut self, returns_enum_paths: &HashSet<Vec<String>>) {
        let Some(call) = self.enum_call.take_if(|c| returns_enum_paths.contains(&c.callee)) else { return };
        let declared: HashSet<String> = self.fields.iter().map(|(name, _, _)| name.clone()).collect();
        let mut added: HashSet<String> = HashSet::default();
        for (i, (name, range)) in call.args.into_iter().enumerate() {
            if declared.contains(&name) { continue; }
            if added.insert(name.clone()) {
                let vis = default_visibility_for_name(&name, false);
                self.fields.push((name.clone(), AnnotationType::Simple("number".into()), vis));
            }
            // A repeated name keeps its last position, as `tInvert` does at runtime.
            self.field_literals.insert(name.clone(), (i + 1).to_string());
            self.field_ranges.insert(name, range);
        }
    }

    /// The key and value types a generic class declares itself a map of, in
    /// terms of its type params: its last `table<K, V>` parent, else its last
    /// `[K] V` index field, as the class's own key and value types resolve. An
    /// instantiation `Class<A, B>` substitutes its arguments into them.
    pub fn map_signature(&self) -> Option<(AnnotationType, AnnotationType)> {
        if self.type_params.is_empty() { return None; }
        let from_parent = self.parents.iter().rev()
            .filter(|p| p.contains('<'))
            .find_map(|p| match parse_type(p) {
                AnnotationType::Parameterized(base, mut args) if base == "table" && args.len() == 2 => {
                    let value = args.pop()?;
                    Some((args.pop()?, value))
                }
                _ => None,
            });
        let signature = from_parent.or_else(|| self.fields.iter().rev().find_map(|(name, typ, _)| {
            let key = name.strip_prefix('[')?.strip_suffix(']')?;
            (key == "string" || key == "number" || self.type_params.iter().any(|tp| tp == key))
                .then(|| (AnnotationType::Simple(key.to_string()), typ.clone()))
        }))?;
        let references = |at: &AnnotationType| crate::pre_globals::annotation_type_references_type_params(at, &self.type_params);
        (references(&signature.0) || references(&signature.1)).then_some(signature)
    }

    /// Construct a minimal `ClassDecl` with only its name set and all other
    /// fields defaulted.
    pub fn empty_named(name: String) -> Self {
        Self {
            name,
            type_params: Vec::new(),
            type_param_constraints: Vec::new(),
            parents: Vec::new(),
            fields: Vec::new(),
            accessors: Vec::new(),
            overloads: Vec::new(),
            generics: Vec::new(),
            constructor_methods: Vec::new(),
            constraint_type_arg_subs: Vec::new(),
            built: false,
            field_built_names: HashMap::default(),
            is_enum: false,
            is_key_enum: false,
            correlated_groups: Vec::new(),
            def_range: None,
            def_path: None,
            field_ranges: HashMap::default(),
            field_paths: HashMap::default(),
            see: Vec::new(),
            declared_field_names: HashSet::default(),
            field_literals: HashMap::default(),
            field_descriptions: HashMap::default(),
            doc: None,
            bare_inferred_field_names: HashSet::default(),
            typed_ctor_entries: HashSet::default(),
            ctor_function_entries: HashSet::default(),
            untyped_ctor_entries: HashSet::default(), inferred_ctor_entries: HashSet::default(), inferred_field_types: Default::default(),
            deferred_field_call_ranges: HashMap::default(),
            enum_call: None,
            secret_when: Vec::new(),
            onload: OnLoadScripts::default(),
        }
    }

    /// Construct a minimal `ClassDecl` with only its name set. Used by unit tests
    /// (cross-crate via the `test-util` feature).
    #[cfg(any(test, feature = "test-util"))]
    pub fn for_test(name: &str) -> Self {
        Self::empty_named(name.to_string())
    }

    /// Determine the *initial* `EnumKind` for this class declaration.
    ///
    /// **Two-step contract:** This returns a placeholder (`Number`) for regular
    /// `@enum` classes because the actual field value types (string vs. number)
    /// are not yet known at parse time.  Callers **must** finalize `enum_kind`
    /// after inserting the resolved field values — see
    /// `pre_globals::finalize_enum_kind_for_class` (called from both
    /// `BuildContext::populate_class_fields` and
    /// `BuildOnStubsContext::populate_class_fields`), and the per-file path in
    /// `resolve.rs::finalize_enum_kinds`.
    ///
    /// Key enums (`@enum (key)`) are always string-keyed and do not need
    /// finalization; non-enum classes always return `NotEnum`.
    pub fn initial_enum_kind(&self) -> crate::types::EnumKind {
        if self.is_key_enum {
            crate::types::EnumKind::String
        } else if self.is_enum {
            crate::types::EnumKind::Number
        } else {
            crate::types::EnumKind::NotEnum
        }
    }
}

/// `classes` with every confirmed `@returns-enum` call applied (see
/// [`ClassDecl::apply_enum_call`]); borrowed unchanged when there is none.
pub fn apply_enum_calls<'a>(classes: &'a [ClassDecl], returns_enum_paths: &HashSet<Vec<String>>) -> std::borrow::Cow<'a, [ClassDecl]> {
    let applies = |c: &ClassDecl| c.enum_call.as_ref().is_some_and(|call| returns_enum_paths.contains(&call.callee));
    if !classes.iter().any(applies) {
        return std::borrow::Cow::Borrowed(classes);
    }
    let mut owned = classes.to_vec();
    for class in &mut owned {
        class.apply_enum_call(returns_enum_paths);
    }
    std::borrow::Cow::Owned(owned)
}

/// `classes` with each field the scan only registered typed as the scan read it off
/// its value (`ClassDecl::inferred_field_types`): the stub sources' fields, which
/// no harvest types. Borrowed unchanged when there is none.
pub fn type_inferred_class_fields(classes: &[ClassDecl]) -> std::borrow::Cow<'_, [ClassDecl]> {
    if classes.iter().all(|c| c.inferred_field_types.is_empty()) {
        return std::borrow::Cow::Borrowed(classes);
    }
    let mut owned = classes.to_vec();
    for class in &mut owned {
        let ClassDecl { fields, inferred_field_types, .. } = class;
        for (name, ty, _) in fields.iter_mut() {
            if let Some(inferred) = inferred_field_types.get(name) {
                ty.clone_from(inferred);
            }
        }
    }
    std::borrow::Cow::Owned(owned)
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AliasDecl {
    pub name: String,
    pub type_params: Vec<String>,
    /// Optional constraint per type param (parallel to `type_params`), e.g.
    /// `@alias Wrapper<T: Animal>` records `Some("Animal")` for `T`. `None` when
    /// the param is unconstrained.
    pub type_param_constraints: Vec<Option<String>>,
    pub typ: AnnotationType,
    /// Byte range of the @alias comment token: (start_byte, end_byte).
    pub def_range: Option<(u32, u32)>,
    /// Source file path, set by the caller after scanning.
    pub def_path: Option<std::path::PathBuf>,
    /// When true, this alias creates a nominally distinct type (`@alias (opaque)`).
    pub is_opaque: bool,
    /// When true, the game compares this alias's string literals without regard
    /// to case (`@alias (case-insensitive)`): it registers as a
    /// [`ValueType::CaseInsensitive`].
    pub is_case_insensitive: bool,
}

/// The modifier an `@alias` may name before its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AliasModifier {
    /// `(opaque)`: a nominally distinct type.
    Opaque,
    /// `(case-insensitive)`: string literals the game compares without regard to case.
    CaseInsensitive,
}

/// Split a leading alias modifier (`(opaque)`, `(case-insensitive)`) off the
/// text after `@alias`, returning the rest with leading whitespace trimmed.
pub fn strip_alias_modifier(rest: &str) -> (&str, Option<AliasModifier>) {
    for (text, modifier) in [("(opaque)", AliasModifier::Opaque), ("(case-insensitive)", AliasModifier::CaseInsensitive)] {
        if let Some(after) = rest.strip_prefix(text) {
            return (after.trim_start(), Some(modifier));
        }
    }
    (rest, None)
}

/// An `@alias` as registered; see [`AliasDecl::registered_type`].
pub struct RegisteredAlias {
    pub typ: ValueType,
    /// Open string-enum completion literals; empty when it has none.
    pub literals: Vec<String>,
    /// Whether it extended the previously registered alias rather than replacing it.
    pub extends: bool,
}

impl AliasDecl {
    /// What to register for this alias, from its resolved type and the alias
    /// already registered under its name (a stub's, another file's, or an earlier
    /// one in the same file) with that alias's literals.
    ///
    /// A redeclaration whose members are all literals (`---@alias Name` plus
    /// `---|"value"` lines) adds them to the previous alias, as LuaLS does: it is
    /// how a library's enum alias is extended with an addon's own values. Any
    /// other redeclaration replaces the previous alias.
    pub fn registered_type(
        &self,
        resolved: ValueType,
        previous: Option<&ValueType>,
        previous_literals: Option<&Vec<String>>,
    ) -> RegisteredAlias {
        let is_literal = |t: &ValueType| matches!(t,
            ValueType::String(Some(_)) | ValueType::NumberLiteral(_) | ValueType::Boolean(Some(_)));
        let all_literals = match &resolved {
            ValueType::Union(members) => members.iter().all(is_literal),
            other => is_literal(other),
        };
        let is_case_insensitive = |t: &ValueType| matches!(t, ValueType::CaseInsensitive(_));
        let previous_case_insensitive = previous.is_some_and(|p| match p {
            ValueType::Union(members) => members.iter().any(is_case_insensitive),
            other => is_case_insensitive(other),
        });
        let (typ, mut literals, extends) = match previous {
            Some(previous) if all_literals && !self.is_opaque => {
                let merged = match previous {
                    ValueType::OpaqueAlias(name, inner) => ValueType::OpaqueAlias(
                        name.clone(), Box::new(ValueType::union((**inner).clone(), resolved))),
                    other => ValueType::union(other.clone(), resolved),
                };
                (merged, previous_literals.cloned().unwrap_or_default(), true)
            }
            _ => (resolved, Vec::new(), false),
        };
        // Open string-enum alias (`@alias UnitToken string` + `---|"player"`
        // lines): the resolved type is bare `string`, but the raw annotation
        // carries literal completion values that `make_union` collapsed away.
        // Keep them for string-argument completion.
        let base = match &typ {
            ValueType::OpaqueAlias(_, inner) => inner.as_ref(),
            other => other,
        };
        if matches!(base, ValueType::String(None)) {
            let mut declared = Vec::new();
            collect_annotation_string_literals(&self.typ, &mut declared);
            for literal in declared {
                if !literals.contains(&literal) {
                    literals.push(literal);
                }
            }
        }
        // Literals that extend a case-insensitive alias are compared the same way.
        let typ = if self.is_case_insensitive || (extends && previous_case_insensitive) {
            ValueType::case_insensitive(typ)
        } else {
            typ
        };
        let typ = if self.is_opaque {
            ValueType::OpaqueAlias(self.name.clone(), Box::new(typ))
        } else {
            typ
        };
        RegisteredAlias { typ, literals, extends }
    }
}

/// The order to register `aliases` in (indices into it) so that each body is
/// resolved after the aliases it names: declaration order, except that the
/// declarations of an alias named before it is declared come first. Declarations
/// sharing a name keep their relative order; a cycle keeps declaration order.
pub fn alias_registration_order(aliases: &[AliasDecl]) -> Vec<usize> {
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::default();
    for (i, alias) in aliases.iter().enumerate() {
        by_name.entry(alias.name.as_str()).or_default().push(i);
    }
    fn visit<'d>(
        name: &'d str,
        aliases: &'d [AliasDecl],
        by_name: &HashMap<&'d str, Vec<usize>>,
        visited: &mut HashSet<&'d str>,
        order: &mut Vec<usize>,
    ) {
        if !visited.insert(name) { return; }
        for &i in &by_name[name] {
            let mut named = HashSet::default();
            collect_referenced_type_names(&aliases[i].typ, &mut named);
            let mut named: Vec<&str> = named.iter()
                .filter_map(|n| by_name.get_key_value(n.as_str()).map(|(&k, _)| k))
                .collect();
            named.sort_unstable();
            for dep in named {
                // As deep as the chain of aliases naming each other.
                crate::syntax::stack::ensure_sufficient_stack(|| visit(dep, aliases, by_name, visited, order));
            }
            order.push(i);
        }
    }
    let mut visited = HashSet::default();
    let mut order = Vec::with_capacity(aliases.len());
    for alias in aliases {
        visit(&alias.name, aliases, &by_name, &mut visited, &mut order);
    }
    order
}

/// Recursive field entry from a defclass table literal.
/// Leaves have empty `children`; nested table constructors have children.
#[derive(Debug, Clone)]
pub struct DefclassFieldEntry {
    pub name: String,
    pub children: Vec<DefclassFieldEntry>,
    pub name_start: u32,
    pub name_end: u32,
}

/// Recursively extract named field entries from a table constructor.
pub fn extract_table_literal_fields(tc: &crate::ast::TableConstructor<'_>) -> Vec<DefclassFieldEntry> {
    use crate::ast::{Expression, FieldKind};
    use crate::syntax::tree::NodeOrToken;
    use crate::syntax::SyntaxKind;
    tc.fields().into_iter().filter_map(|f| {
        match f.kind() {
            Some(FieldKind::Named { name, value }) => {
                // Capture the Name token's byte range for go-to-definition
                let (name_start, name_end) = f.syntax().children_with_tokens()
                    .find_map(|n| match n {
                        NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => {
                            let r = t.text_range();
                            Some((u32::from(r.start()), u32::from(r.end())))
                        }
                        _ => None,
                    })
                    .unwrap_or((0, 0));
                let children = if let Expression::TableConstructor(inner_tc) = &value {
                    let inner = ensure_sufficient_stack(|| extract_table_literal_fields(inner_tc));
                    if inner.is_empty() { Vec::new() } else { inner }
                } else {
                    Vec::new()
                };
                Some(DefclassFieldEntry { name, children, name_start, name_end })
            }
            _ => None,
        }
    }).collect()
}

pub struct ScanResult {
    pub classes: Vec<ClassDecl>,
    pub aliases: Vec<AliasDecl>,
    pub events: Vec<EventDecl>,
    pub has_meta: bool,
    /// Class names where `setmetatable(ClassName, { __call = ... })` was detected.
    pub callable_classes: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventDecl {
    pub event_type: String,
    pub event_name: String,
    pub params: Vec<crate::pre_globals::EventPayloadParam>,
    pub documentation: Option<String>,
    /// `@secret-when` predicates on the event block.
    pub secret_when: Vec<crate::secrets::SecretPredicate>,
    pub def_range: Option<(u32, u32)>,
    pub def_path: Option<std::path::PathBuf>,
}

pub fn register_event_type_aliases(aliases: &mut Vec<AliasDecl>, events: &[EventDecl]) {
    // Collect event type aliases to insert at the front of the list.
    // These always resolve to the primitive `string` (no further alias
    // dependencies), so front-insertion is sufficient to guarantee they
    // are available when later aliases reference them (e.g. `WowEvent →
    // FrameEvent`). Deeper alias chains would need multi-pass resolution.
    let mut to_insert = Vec::new();
    let mut seen: crate::collections::HashSet<&str> = crate::collections::HashSet::default();
    for ev in events {
        if !seen.insert(&ev.event_type) { continue; }
        if aliases.iter().any(|a| a.name == ev.event_type) { continue; }
        to_insert.push(AliasDecl {
            name: ev.event_type.clone(),
            type_params: Vec::new(),
            type_param_constraints: Vec::new(),
            typ: AnnotationType::Simple("string".to_string()),
            def_range: None,
            def_path: None,
            is_opaque: false,
            is_case_insensitive: false,
        });
    }
    if !to_insert.is_empty() {
        aliases.splice(0..0, to_insert);
    }
}

impl AnnotationBlock {
    /// Every `@type` type, in assignment-target order (`@type T1, T2`).
    pub fn var_types(&self) -> impl Iterator<Item = &AnnotationType> {
        self.var_type.iter().chain(&self.var_type_rest)
    }

    /// The `@type` type for the `index`-th (0-based) assignment target.
    pub fn var_type_at(&self, index: usize) -> Option<&AnnotationType> {
        match index.checked_sub(1) {
            None => self.var_type.as_ref(),
            Some(rest) => self.var_type_rest.get(rest),
        }
    }

    /// The block's `@secret-*` metadata, or `None` when it carries none.
    pub fn secret_meta(&self) -> Option<Box<crate::secrets::SecretMeta>> {
        (self.secret != crate::secrets::SecretMeta::default()).then(|| Box::new(self.secret.clone()))
    }
}

#[derive(Debug, Clone, Default)]
pub struct AnnotationBlock {
    pub params: Vec<ParamInfo>,
    pub returns: Vec<AnnotationType>,
    pub return_names: Vec<Option<String>>,
    pub return_descriptions: Vec<Option<String>>,
    pub var_type: Option<AnnotationType>,
    /// Types for the 2nd, 3rd, … targets of a multi-target `@type T1, T2, …`
    /// (`var_type` holds the first). Read through `var_types`/`var_type_at`.
    var_type_rest: Vec<AnnotationType>,
    pub class: Option<String>,
    pub class_type_params: Vec<String>,
    pub class_type_param_constraints: Vec<Option<String>>,
    pub class_parents: Vec<String>,
    pub fields: Vec<(String, AnnotationType, Visibility)>,
    pub field_descriptions: HashMap<String, String>,
    pub alias: Option<(String, AnnotationType)>,
    pub alias_type_params: Vec<String>,
    pub alias_type_param_constraints: Vec<Option<String>>,
    pub alias_is_opaque: bool,
    pub alias_is_case_insensitive: bool,
    pub alias_continuations: Vec<AnnotationType>,
    pub overloads: Vec<String>,
    pub meta: bool,
    pub deprecated: bool,
    /// Optional guidance text following `@deprecated` (e.g. the replacement API).
    /// Shown in hover and appended to the `deprecated` diagnostic message.
    pub deprecated_message: Option<String>,
    pub nodiscard: bool,
    /// `@noreturn`: the function never returns to its caller (it always errors).
    pub noreturn: bool,
    pub constructor: bool,
    pub constructor_methods: Vec<String>,
    pub visibility: Visibility,
    pub doc: Option<String>,
    pub generics: Vec<(String, Option<String>)>,
    pub defclass: Option<String>,
    pub defclass_parent: Option<String>,
    pub accessors: Vec<(String, Visibility)>,
    pub builds_field: Option<(usize, AnnotationType)>,
    pub built_name: Option<usize>,
    /// `@creates-global N [M|TypeName]` — see [`crate::annotations::CreatesGlobalSpec`].
    pub creates_global: Option<crate::annotations::CreatesGlobalSpec>,
    /// `@generates-events N [FieldName]` — see [`crate::annotations::GeneratesEventsSpec`].
    pub generates_events: Option<crate::annotations::GeneratesEventsSpec>,
    /// `@callback-event-arg N` — 1-based arg index of an event name on a callback
    /// consumer method (`RegisterCallback`/`TriggerEvent`/…).
    pub callback_event_arg: Option<usize>,
    pub built_extends: bool,
    pub type_narrows: Option<(usize, usize)>,
    pub type_narrows_class: Option<String>,
    /// `@returns-class-name` — method whose string return value names the
    /// receiver's class (e.g. `GetObjectType`), used for equality-comparison
    /// type narrowing.
    pub returns_class_name: bool,
    /// `@returns-enum` — a call passing only string literals returns a table with
    /// one member per argument, valued by its position (`EnumUtil.MakeEnum`).
    pub returns_enum: bool,
    /// `@secret-when` / `@secret-args` / `@secret-aspect` / `@secret-guard`.
    pub secret: crate::secrets::SecretMeta,
    pub is_enum: bool,
    pub is_key_enum: bool,
    pub correlated_groups: Vec<Vec<String>>,
    pub see: Vec<String>,
    pub flavor_guard: u8,
    pub event_type: Option<String>,
    pub event_name: Option<String>,
    /// Batch event entries from `---|` continuation lines under `@event TypeName`.
    /// Each entry: (event_name, params, line_index) where line_index is the
    /// position within the annotation block for def_range lookup.
    pub event_batch_entries: Vec<(String, Vec<crate::pre_globals::EventPayloadParam>, usize)>,
    pub narrows_arg: Option<usize>,
    /// `@stores-into N` — the call stores its `T` arguments as elements of its
    /// Nth argument (1-based).
    pub stores_into: Option<usize>,
    /// `@requires T: Constraint` — receiver class type-param constraints for a
    /// method. Each entry is (param_name, constraint_type_string).
    pub requires: Vec<(String, String)>,
    /// Byte offset of the `---@class` comment token (for positional disambiguation
    /// when multiple `@class` declarations share the same name in one file).
    pub class_comment_start: Option<u32>,
}

// ── Comment extraction ───────────────────────────────────────────────────────

/// Whether the `@type` body `typed`, written below the `@class` declaring `class` in
/// one comment block, is of another value: the statement under them is then not the
/// class's definition. What a definition's table is besides the class (a bare `table`,
/// a parent such as `Frame`) names no other value.
fn types_another_value(typed: &str, class: &str, parents: &[String]) -> bool {
    let name = leading_type(typed).trim_matches(['?', '!']);
    let base = |ty: &str| ty.split('<').next().unwrap_or("").trim().to_string();
    name != "table" && base(name) != class && !parents.iter().any(|parent| base(parent) == base(name))
}

/// Extract LuaLS-style annotations from comments preceding a syntax node.
///
/// Walks backward through the token stream from the node's start position,
/// collecting `---@` comment lines. This approach works regardless of which
/// parent node the trivia tokens are attached to (rowan attaches trailing
/// trivia to the preceding construct, so comments before a function can end
/// up inside the preceding statement's expression list).
pub fn extract_annotations(node: SyntaxNode<'_>) -> AnnotationBlock {
    // Find the first token of our node, then walk backward through preceding tokens
    let Some(first_token) = node.first_token() else { return AnnotationBlock::default(); };

    let mut annotation_lines = Vec::new();
    let mut doc_lines = Vec::new();
    let mut class_comment_start: Option<u32> = None;
    let mut type_below_class: Option<&str> = None;
    let mut tok = first_token.prev_token();
    let mut newlines_since_comment = 0u32;
    while let Some(token) = tok {
        let kind = token.kind();
        if kind == SyntaxKind::Whitespace {
            tok = token.prev_token();
            continue;
        }
        if kind == SyntaxKind::Newline {
            newlines_since_comment += 1;
            if newlines_since_comment >= 2 {
                break;
            }
            tok = token.prev_token();
            continue;
        }
        newlines_since_comment = 0;
        if kind == SyntaxKind::Comment {
            // Skip inline trailing comments (on the same line as code from a previous statement).
            // e.g. `local x = {} ---@class Foo` should not leak to the next statement.
            // Check if there's a non-whitespace token before this comment on the same line.
            {
                let mut prev = token.prev_token();
                let mut is_inline = false;
                while let Some(ref p) = prev {
                    if p.kind() == SyntaxKind::Whitespace {
                        prev = p.prev_token();
                        continue;
                    }
                    if p.kind() != SyntaxKind::Newline {
                        is_inline = true;
                    }
                    break;
                }
                if is_inline {
                    break; // inline trailing comment — stop collecting
                }
            }
            let text = token.text();
            if is_annotation_comment(text) {
                // Backward walk: keep only the closest @class offset (first hit),
                // matching block.class which retains the last in reading order.
                let stripped = text.trim_start_matches('-').trim();
                if (stripped.starts_with("@class") || stripped.starts_with("@enum"))
                    && class_comment_start.is_none() {
                    class_comment_start = Some(u32::from(token.text_range().start()));
                }
                if class_comment_start.is_none()
                    && let Some(typed) = stripped.strip_prefix("@type ")
                {
                    type_below_class.get_or_insert(typed);
                }
                annotation_lines.push(text.to_string());
                tok = token.prev_token();
                continue;
            } else if let Some(content) = doc_line_content(text) {
                doc_lines.push(content.to_string());
                tok = token.prev_token();
                continue;
            }
            // Non-doc comment (e.g. `-- regular comment`, `-- TODO`, or
            // bare separators like `--`) — skip without collecting so
            // annotations above it are still reachable.
            //
            // Note: newlines_since_comment was already reset to 0 at
            // line 729. This means non-doc comments defeat the blank-line
            // barrier: `---@type A / -- comment / \n / ---@type B / local x`
            // would attach both annotations to x. In practice this is rare
            // (annotation blocks are separated by statements, not bare
            // comments), and the alternative (leaving the counter >= 1)
            // would break annotation linkage through comments entirely
            // since every comment line has a preceding newline.
            tok = token.prev_token();
            continue;
        }
        // Non-trivia, non-annotation token — stop
        break;
    }

    annotation_lines.reverse();
    doc_lines.reverse();

    let mut block = parse_annotation_lines(&annotation_lines);
    block.class_comment_start = class_comment_start;
    if let Some(typed) = type_below_class
        && !block.is_enum
        && block.class.as_deref().is_some_and(|class| types_another_value(typed, class, &block.class_parents))
    {
        block.class = None;
        block.class_comment_start = None;
    }
    block.doc = doc_text(&doc_lines);

    block
}

/// The text of a plain `---` doc-comment line, past the `---` and one space. A
/// line of four or more dashes (`--------`, `---- Section ----`) is a banner
/// separating parts of a file, not documentation.
fn doc_line_content(text: &str) -> Option<&str> {
    let content = text.strip_prefix("---").filter(|rest| !rest.starts_with('-'))?;
    Some(content.strip_prefix(' ').unwrap_or(content))
}

/// The hover doc text of plain `---` doc-comment lines (prefix already stripped).
fn doc_text(doc_lines: &[String]) -> Option<String> {
    // Build the doc string, stripping editor-specific command: links, and
    // preserve the author's line structure so a multi-line doc comment renders
    // as multiple lines in the (Markdown) hover: a blank `---` line becomes a
    // paragraph break, and every other line gets a Markdown hard break ("  ")
    // since CommonMark otherwise collapses a lone "\n" into a space. Matches the
    // `  \n` convention already used for `.toc` hovers (toc/queries.rs). The
    // blank-vs-drop decision keys off the *pre-strip* line: an authored blank
    // `---` line is kept (paragraph break), but a line that was *only* a
    // command: link (stripped to "") drops out instead of leaving a break, as
    // does a dash-only banner line (`----------`), which Markdown would render
    // as a horizontal rule.
    let doc_text = doc_lines
        .iter()
        .filter_map(|line| {
            let trimmed = line.trim();
            if !trimmed.is_empty() && trimmed.chars().all(|c| c == '-') {
                return None;
            }
            let stripped = strip_command_links(line);
            if stripped.is_empty() {
                line.trim().is_empty().then(String::new)
            } else {
                Some(format!("{stripped}  "))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    (!doc_text.is_empty()).then_some(doc_text)
}

/// A Lua line comment past its `---` opener and any spaces or tabs, so it starts
/// at an annotation line's `@` / `|` sigil. Any amount of whitespace is accepted
/// so that indented continuation lines (`---      | (...)`) are recognized.
fn doc_comment_sigil(text: &str) -> Option<&str> {
    text.strip_prefix("---").map(|rest| rest.trim_start_matches([' ', '\t']))
}

/// Classify a Lua line comment as an annotation comment (`---@tag`) or a
/// tuple-union continuation (`---|`).
fn is_annotation_comment(text: &str) -> bool {
    doc_comment_sigil(text).is_some_and(|rest| rest.starts_with('@')) || is_union_continuation(text)
}

/// Whether a Lua line comment is a `---|` union continuation line (an `@alias`
/// member or a tuple `@return` case), spaced (`--- | "value"`) or not.
pub fn is_union_continuation(text: &str) -> bool {
    doc_comment_sigil(text).is_some_and(|rest| rest.starts_with('|'))
}

/// True if `text` contains `@<tag>` immediately followed by whitespace, e.g.
/// `@alias`. Used for both declaration grouping and `def_range` capture in
/// `scan_all_annotations`. Deliberately whitespace-agnostic: the annotation
/// parsers split a tag's payload on any `is_whitespace()` (space OR tab), so a
/// plain `text.contains("@tag ")` silently misses tab-separated forms like
/// `---@alias<TAB>Name<TAB>Type`, leaving `def_range` unset and dropping the
/// declaration from any consumer that relies on that range.
fn has_annotation_tag(text: &str, tag: &str) -> bool {
    let mut from = 0;
    while let Some(pos) = text[from..].find(tag) {
        let start = from + pos;
        // Require the tag to be immediately preceded by `@` and followed by
        // whitespace (its payload), matching how the parsers recognize it.
        if text[..start].ends_with('@')
            && text[start + tag.len()..].starts_with(char::is_whitespace)
        {
            return true;
        }
        from = start + 1;
    }
    false
}

/// Convert `[text](command:extension.lua.doc?["path"])` links to real Lua manual URLs.
/// Other `command:` links are stripped (standalone ones become empty, inline ones keep text).
fn strip_command_links(s: &str) -> String {
    let mut result = s.to_string();
    while let Some(start) = result.find("](command:") {
        let bracket_start = result[..start].rfind('[');
        let paren_end = result[start..].find(')').map(|p| start + p + 1);
        match (bracket_start, paren_end) {
            (Some(bs), Some(pe)) => {
                let url_content = &result[start + 2..pe - 1]; // inside (...)
                // Try to convert extension.lua.doc links to real URLs
                if let Some(real_url) = convert_lua_doc_link(url_content) {
                    let link_text = &result[bs + 1..start];
                    result = format!("{}[{}]({}){}", &result[..bs], link_text, real_url, &result[pe..]);
                    continue; // re-scan in case there are more (won't match command: again)
                }
                let before = result[..bs].trim();
                let after = result[pe..].trim();
                if before.is_empty() && after.is_empty() {
                    return String::new();
                }
                let link_text = &result[bs + 1..start];
                result = format!("{}{}{}", &result[..bs], link_text, &result[pe..]);
            }
            _ => break,
        }
    }
    result.trim().to_string()
}

/// Convert `command:extension.lua.doc?["en-us/51/manual.html/pdf-table.insert"]` to a real URL.
fn convert_lua_doc_link(command_url: &str) -> Option<String> {
    let path = command_url.strip_prefix("command:extension.lua.doc?[\"")?.strip_suffix("\"]")?;
    let anchor = path.rsplit_once('/')?.1;
    Some(format!("https://www.lua.org/manual/5.1/manual.html#{}", anchor))
}

/// Scan all comments in the syntax tree for @class, @alias, and @event declarations.
pub fn scan_all_annotations(root: SyntaxNode<'_>) -> ScanResult {
    crate::panics::inject("scan", root.tree.source());
    let mut result = ScanResult { classes: Vec::new(), aliases: Vec::new(), events: Vec::new(), has_meta: false, callable_classes: HashSet::default() };

    let mut current_group: Vec<(String, u32, u32)> = Vec::new();
    let mut current_class_range: Option<(u32, u32)> = None;
    let mut current_alias_range: Option<(u32, u32)> = None;
    let mut current_event_range: Option<(u32, u32)> = None;
    let mut prev_was_newline = false;
    // Whether no token but whitespace precedes this one on its line: a `---`
    // comment trailing code is not a doc comment.
    let mut at_line_start = true;

    for event in root.descendants_with_tokens() {
        let NodeOrToken::Token(tok) = event else { continue };
        let kind = tok.kind();
        if kind == SyntaxKind::Comment {
            let text = tok.text();
            if is_annotation_comment(text) {
                if !current_group.is_empty() {
                    let starts_new_decl = has_annotation_tag(text, "class") || has_annotation_tag(text, "enum") || has_annotation_tag(text, "alias") || has_annotation_tag(text, "event");
                    let group_has_decl = starts_new_decl && current_group.iter().any(|(l, _, _)| has_annotation_tag(l, "class") || has_annotation_tag(l, "enum") || has_annotation_tag(l, "alias") || has_annotation_tag(l, "event"));
                    if group_has_decl {
                        // Plain doc lines right above this declaration document it,
                        // not the one before.
                        let doc_start = current_group.iter()
                            .rposition(|(l, _, _)| is_annotation_comment(l))
                            .map_or(0, |i| i + 1);
                        let carried = current_group.split_off(doc_start);
                        flush_group(&current_group, current_class_range, current_alias_range, current_event_range, &mut result);
                        current_group = carried;
                        current_class_range = None;
                        current_alias_range = None;
                        current_event_range = None;
                    }
                }
                if (has_annotation_tag(text, "class") || has_annotation_tag(text, "enum")) && current_class_range.is_none() {
                    let r = tok.text_range();
                    current_class_range = Some((u32::from(r.start()), u32::from(r.end())));
                }
                if has_annotation_tag(text, "alias") && current_alias_range.is_none() {
                    let r = tok.text_range();
                    current_alias_range = Some((u32::from(r.start()), u32::from(r.end())));
                }
                if has_annotation_tag(text, "event") && current_event_range.is_none() {
                    let r = tok.text_range();
                    current_event_range = Some((u32::from(r.start()), u32::from(r.end())));
                }
                let r = tok.text_range();
                current_group.push((text.to_string(), u32::from(r.start()), u32::from(r.end())));
            } else if text.starts_with("---") && at_line_start {
                let r = tok.text_range();
                current_group.push((text.to_string(), u32::from(r.start()), u32::from(r.end())));
            }
            prev_was_newline = false;
            at_line_start = false;
        } else if kind == SyntaxKind::Newline {
            if prev_was_newline && !current_group.is_empty() {
                flush_group(&current_group, current_class_range, current_alias_range, current_event_range, &mut result);
                current_group.clear();
                current_class_range = None;
                current_alias_range = None;
                current_event_range = None;
            }
            prev_was_newline = true;
            at_line_start = true;
        } else if kind == SyntaxKind::Whitespace {
        } else {
            at_line_start = false;
            flush_group(&current_group, current_class_range, current_alias_range, current_event_range, &mut result);
            current_group.clear();
            current_class_range = None;
            current_alias_range = None;
            current_event_range = None;
            prev_was_newline = false;
        }
    }
    flush_group(&current_group, current_class_range, current_alias_range, current_event_range, &mut result);

    enrich_classes_with_constructor_fields(root, &mut result);
    detect_setmetatable_call(root, &mut result);

    result
}

/// After scanning annotations, walk statements to find table constructor fields
/// for `@class` declarations. This makes constructor fields visible cross-file.
fn enrich_classes_with_constructor_fields(root: SyntaxNode<'_>, result: &mut ScanResult) {
    use crate::ast::{Block, Statement, Expression, FieldKind};
    use crate::syntax::tree::SyntaxToken;

    if result.classes.is_empty() { return; }

    // Build a map from class name to class index for matching, and one from each
    // declaration's `@class` comment: a class declared more than once in the file
    // takes a constructor's entries on the declaration annotating it.
    let class_by_name: HashMap<String, usize> = result.classes.iter().enumerate()
        .map(|(i, c)| (c.name.clone(), i))
        .collect();
    let class_by_comment: HashMap<u32, usize> = result.classes.iter().enumerate()
        .filter_map(|(i, c)| Some((c.def_range?.0, i)))
        .collect();
    // The addon-namespace local and `@class` locals, built on the first recorded
    // string-literal call to spell its callee as declarations are keyed.
    let mut callee_roots: Option<(Option<String>, HashMap<String, String>)> = None;

    // Walk every assignment statement at any nesting depth (not just the file's
    // top-level block) so that `@class` declarations on nested locals — e.g.
    // `local defaults = {...}` inside a function body — still contribute their
    // table-constructor fields to the class cross-file.
    for node in root.descendants() {
        // A `---@class` on a constructor's entry declares the table the entry holds.
        if let Some(field) = crate::ast::Field::cast(node) {
            let Some(FieldKind::Named { value: Expression::TableConstructor(tc), .. }) = field.kind() else { continue };
            let Some((class_name, comment_start)) = extract_class_from_field_comments(node) else { continue };
            let Some(class_idx) = class_by_comment.get(&comment_start)
                .or_else(|| class_by_name.get(class_name.as_str()))
                .copied() else { continue };
            add_constructor_entries(&mut result.classes[class_idx], &tc);
            continue;
        }
        let Some(stmt) = Statement::cast(node) else { continue };
        // Extract expression list from LocalAssign or Assign (global assignment)
        let expr_list = match &stmt {
            Statement::LocalAssign(local) => local.expression_list(),
            Statement::Assign(assign) => assign.expression_list(),
            _ => continue,
        };

        // Walk backward through preceding sibling tokens to find attached comments.
        // Stop at blank lines (two consecutive newlines) or non-comment/non-whitespace tokens.
        let mut class_name_in_comments: Option<String> = None;
        let mut class_comment_start: Option<u32> = None;
        let mut declared_type: Option<&str> = None;
        let mut tok: Option<SyntaxToken<'_>> = stmt.syntax().first_token()
            .and_then(|t| t.prev_token());
        while let Some(t) = tok {
            let kind = t.kind();
            if kind == SyntaxKind::Newline {
                // Check for blank line: if the previous token is also a newline, stop
                if let Some(prev) = t.prev_token()
                    && prev.kind() == SyntaxKind::Newline
                {
                    break;
                }
            } else if kind == SyntaxKind::Comment {
                let text = t.text();
                if let Some(typed) = text.trim_start_matches('-').trim_start().strip_prefix("@type ") {
                    declared_type.get_or_insert(typed);
                } else if let Some(rest) = text.strip_prefix("---@class ")
                    .or_else(|| text.strip_prefix("---@enum "))
                    .or_else(|| text.strip_prefix("--- @class "))
                    .or_else(|| text.strip_prefix("--- @enum "))
                {
                    // Extract class name (before any `:` parent or `<` type params)
                    let name = rest.split([':', '<', ' ', '('])
                        .next().unwrap_or("").trim();
                    if !name.is_empty() {
                        // The nearest one: classes declared above it in the same
                        // block have declarations of their own.
                        class_name_in_comments = Some(name.to_string());
                        class_comment_start = Some(u32::from(t.text_range().start()));
                        break;
                    }
                }
            } else if kind != SyntaxKind::Whitespace {
                break;
            }
            tok = t.prev_token();
        }

        let Some(class_name) = class_name_in_comments else { continue };
        let Some(class_idx) = class_comment_start.and_then(|start| class_by_comment.get(&start))
            .or_else(|| class_by_name.get(class_name.as_str()))
            .copied() else { continue };
        let class = &result.classes[class_idx];
        if !class.is_enum && declared_type.is_some_and(|typed| types_another_value(typed, &class.name, &class.parents)) {
            continue;
        }

        // Check if the RHS is a table constructor
        let Some(expr_list) = expr_list else { continue };
        let exprs = expr_list.expressions();
        let tc = match exprs.first() {
            Some(Expression::TableConstructor(tc)) => tc,
            // A string-literal call may be `@returns-enum` (`EnumUtil.MakeEnum`); the
            // class build adds its members once the callee is known.
            Some(Expression::FunctionCall(call)) => {
                if let Some(mut enum_call) = annotation_scanning::string_literal_call(call) {
                    // Rename the callee's root as `scan_funcall_callee` does, so it
                    // matches the declaration's name chain (`build_returns_enum_paths`).
                    let (ns_var, var_to_class) = callee_roots.get_or_insert_with(|| {
                        let stmts: Vec<_> = Block::cast(root)
                            .map(|b| b.statements().into_iter().collect())
                            .unwrap_or_default();
                        (annotation_scanning::detect_addon_ns_var(root), annotation_scanning::build_var_to_class(&stmts))
                    });
                    let callee_root = &mut enum_call.callee[0];
                    if ns_var.as_deref() == Some(callee_root.as_str()) {
                        *callee_root = ADDON_NS_NAME.to_string();
                    } else if let Some(class_name) = var_to_class.get(callee_root.as_str()) {
                        *callee_root = class_name.clone();
                    }
                    result.classes[class_idx].enum_call = Some(enum_call);
                }
                continue;
            }
            _ => continue,
        };

        add_constructor_entries(&mut result.classes[class_idx], tc);
    }
}

/// Add the entries of `tc`, a constructor of the class `class` (its declaration's
/// `@class` comment annotates it), to the class's fields: each typed as the entry
/// declares it, else from its value alone (`ClassDecl::inferred_ctor_entries`).
fn add_constructor_entries(class: &mut ClassDecl, tc: &crate::ast::TableConstructor<'_>) {
    use crate::ast::{Expression, FieldKind};
    // Collect existing field names to avoid duplicating @field declarations
    let existing_fields: crate::collections::HashSet<String> = class
        .fields.iter().map(|(name, _, _)| name.clone()).collect();

    let mut new_fields: Vec<(String, AnnotationType, Visibility)> = Vec::new();
    let mut new_field_ranges: HashMap<String, (u32, u32)> = HashMap::default();
    let mut new_literals: HashMap<String, String> = HashMap::default();
    let mut new_typed: Vec<String> = Vec::new();
    let mut new_functions: Vec<String> = Vec::new();
    let mut new_untyped: Vec<String> = Vec::new();
    let mut new_inferred: Vec<String> = Vec::new();
    let mut new_inferred_types: Vec<(String, AnnotationType)> = Vec::new();
    for field in tc.fields() {
        let Some(FieldKind::Named { name, value }) = field.kind() else { continue };
        if existing_fields.contains(name.as_str()) { continue; }

        // If the field has a preceding @class annotation, use the class
        // name as the type so the parent class's field table records the
        // subclass type rather than a bare "table"; likewise the type the
        // entry declares itself (`---@type T`, `--[[@as T]]`).
        let own_type = extract_class_from_field_comments(field.syntax())
            .map(|(class_name, _)| AnnotationType::Simple(class_name))
            .or_else(|| scan_globals::constructor_entry_type(field.syntax(), &value));
        let typ = if let Some(t) = own_type {
            new_typed.push(name.clone());
            t
        } else if let Some(t) = infer_expression_type(&value) {
            if matches!(value, Expression::Function(_)) {
                new_functions.push(name.clone());
            }
            // A nil initializer in a constructor is a placeholder, not a
            // type constraint.  Skip it so the field's type is inferred
            // from actual assignments (avoiding field-type-mismatch
            // false positives when the field is later assigned a real
            // value).  Cross-file access to a nil-only field will report
            // undefined-field — add an explicit @field annotation to
            // declare the field's type for cross-file visibility.
            if matches!(t, AnnotationType::Simple(ref s) if s == "nil") {
                continue;
            }
            // The entry exists; its value is the class harvest's, as the
            // constructor's file types it (`deferred::class_field_scan_typed`). But
            // an `@enum`'s values, which its members are and its kind is read from;
            // a function, which the definition laid over it carries the signature
            // of (`merge_runtime_fields_into_class`); and a table, whose entries
            // other writes may add to. The type it reads is the stub blob's
            // (`ClassDecl::inferred_field_types`).
            let t = match t {
                AnnotationType::Simple(ref ty) if !class.is_enum && ty != "function" && ty != "table" => {
                    new_inferred_types.push((name.clone(), t.clone()));
                    AnnotationType::Simple("any".into())
                }
                t => t,
            };
            // Capture literal text for enum value display in hover
            match &value {
                Expression::Literal(lit) => {
                    if let Some(num) = lit.get_number() {
                        new_literals.insert(name.clone(), num);
                    } else if let Some(s) = lit.get_string() {
                        new_literals.insert(name.clone(), s);
                    }
                }
                Expression::UnaryExpression(u) if matches!(u.kind(), crate::ast::Operator::Subtract) => {
                    let terms = u.get_terms();
                    if let Some(Expression::Literal(lit)) = terms.first()
                        && let Some(num) = lit.get_number()
                    {
                        new_literals.insert(name.clone(), format!("-{}", num));
                    }
                }
                _ => {}
            }
            t
        } else {
            // Unknown type (e.g. function call return) — still register the
            // field as 'any' so undefined-field doesn't fire cross-file.
            // Note: cross-file callers will see 'any'; the actual type is only
            // available in per-file analysis of the defining file.
            new_untyped.push(name.clone());
            AnnotationType::Simple("any".into())
        };
        if !new_typed.contains(&name) {
            new_inferred.push(name.clone());
        }
        let vis = default_visibility_for_name(&name, false);

        // Record field name range for go-to-definition
        let name_range = field.syntax().children_with_tokens()
            .find_map(|n| match n {
                NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => {
                    let r = t.text_range();
                    Some((u32::from(r.start()), u32::from(r.end())))
                }
                _ => None,
            });
        if let Some(range) = name_range {
            new_field_ranges.insert(name.clone(), range);
        }
        new_fields.push((name, typ, vis));
    }

    if !new_fields.is_empty() {
        class.fields.extend(new_fields);
        class.field_ranges.extend(new_field_ranges);
        class.field_literals.extend(new_literals);
        class.typed_ctor_entries.extend(new_typed);
        class.ctor_function_entries.extend(new_functions);
        class.untyped_ctor_entries.extend(new_untyped);
        class.inferred_ctor_entries.extend(new_inferred);
        class.inferred_field_types.extend(new_inferred_types);
    }
}

/// Extract a `@class` name and comment byte offset from comments preceding a
/// `Field` node inside a table constructor. Walks backward through sibling
/// tokens looking for `---@class ClassName` (with or without space after `---`).
/// Returns `(class_name, comment_byte_offset)` for positional disambiguation.
pub fn extract_class_from_field_comments(field_node: SyntaxNode<'_>) -> Option<(String, u32)> {
    use crate::syntax::tree::SyntaxToken;
    let mut tok: Option<SyntaxToken<'_>> = field_node.first_token()
        .and_then(|t| t.prev_token());
    while let Some(t) = tok {
        let kind = t.kind();
        if kind == SyntaxKind::Comment {
            let text = t.text();
            if let Some(rest) = text.strip_prefix("---@class ")
                .or_else(|| text.strip_prefix("--- @class "))
            {
                let rest = rest.trim();
                let offset = u32::from(t.text_range().start());
                return rest.split([':', '<', ' ', '('])
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(|s| (s.to_string(), offset));
            }
            // Other annotation comments (e.g. @field) are part of the
            // same annotation block — keep walking to find the @class.
        } else if kind == SyntaxKind::Newline {
            if t.prev_token().is_some_and(|p| p.kind() == SyntaxKind::Newline) {
                break;
            }
        } else if kind != SyntaxKind::Whitespace && kind != SyntaxKind::Comma {
            break;
        }
        tok = t.prev_token();
    }
    None
}

/// Detect `setmetatable(ClassName, { __call = function ... })` patterns and
/// mark the corresponding `ClassDecl` with `has_call = true` so the external
/// class table gets a `call_func` during `pre_globals` build.
fn detect_setmetatable_call(root: SyntaxNode<'_>, result: &mut ScanResult) {
    use crate::ast::{Block, Statement, Expression, FieldKind};

    let Some(block) = Block::cast(root) else { return };
    if result.classes.is_empty() { return; }

    let class_names: HashSet<&str> = result.classes.iter()
        .map(|c| c.name.as_str())
        .collect();

    // Lazily built: maps assignment-target variable name → class name for
    // `---@class Foo` / `local Action = {}` where the variable name differs
    // from the class name.
    let mut var_to_class: Option<HashMap<String, String>> = None;

    for stmt in block.statements() {
        let Statement::FunctionCall(call) = stmt else { continue };
        // Match bare `setmetatable(...)` call (not method call)
        let Some(ident) = call.identifier() else { continue };
        let names = ident.names();
        if names.len() != 1 || names[0] != "setmetatable" { continue; }

        let Some(args) = call.arguments() else { continue };
        let arg_exprs = args.expressions();
        if arg_exprs.len() != 2 { continue; }

        // First arg: a single name matching a known class (directly, or via a
        // local variable annotated with `---@class`).
        let Expression::Identifier(first_ident) = &arg_exprs[0] else { continue };
        let first_names = first_ident.names();
        if first_names.len() != 1 { continue; }
        let class_name = if class_names.contains(first_names[0].as_str()) {
            first_names[0].clone()
        } else {
            let vtc = var_to_class.get_or_insert_with(|| {
                let stmts: Vec<_> = block.statements().into_iter().collect();
                annotation_scanning::build_var_to_class(&stmts)
            });
            if let Some(name) = vtc.get(first_names[0].as_str()) {
                name.clone()
            } else {
                continue;
            }
        };

        // Second arg: table constructor containing `__call` field
        let Expression::TableConstructor(tc) = &arg_exprs[1] else { continue };
        let has_call_field = tc.fields().iter().any(|f| {
            matches!(f.kind(), Some(FieldKind::Named { name, .. }) if name == "__call")
        });
        if has_call_field {
            result.callable_classes.insert(class_name);
        }
    }
}

/// Infer a basic `AnnotationType` from an expression's AST shape.
/// Delegates to the shared `infer_type_category` helper and converts the result.
/// Returns `None` for non-inferable expressions (function calls, variable
/// references, etc.). Callers may fall back to registering the field as `any`
/// for cross-file access; per-file analysis (Phase 1) resolves the actual type.
fn infer_expression_type(expr: &crate::ast::Expression<'_>) -> Option<AnnotationType> {
    use annotation_scanning::InferredTypeCategory;
    let cat = annotation_scanning::infer_type_category(expr)?;
    Some(AnnotationType::Simple(match cat {
        InferredTypeCategory::String => "string",
        InferredTypeCategory::Number => "number",
        InferredTypeCategory::Boolean => "boolean",
        InferredTypeCategory::Nil => "nil",
        InferredTypeCategory::Function => "function",
        InferredTypeCategory::Table => "table",
    }.into()))
}

fn flush_group(
    lines: &[(String, u32, u32)],
    class_range: Option<(u32, u32)>,
    alias_range: Option<(u32, u32)>,
    event_range: Option<(u32, u32)>,
    result: &mut ScanResult,
) {
    if lines.is_empty() { return; }
    let line_strs: Vec<String> = lines.iter().map(|(s, _, _)| s.clone()).collect();
    let mut block = parse_annotation_lines(&line_strs);
    // The plain `---` lines above the declaration are its doc comment.
    let decl_line = line_strs.iter().position(|l| is_annotation_comment(l)
        && ["class", "enum"].iter().any(|tag| has_annotation_tag(l, tag)));
    if let Some(decl_line) = decl_line {
        let doc_lines: Vec<String> = line_strs[..decl_line].iter()
            .filter(|l| !is_annotation_comment(l))
            .filter_map(|l| doc_line_content(l).map(str::to_string))
            .collect();
        block.doc = doc_text(&doc_lines);
    }
    if block.meta { result.has_meta = true; }
    if let Some(class_name) = block.class {
        let mut field_ranges: HashMap<String, (u32, u32)> = HashMap::default();
        for (text, start, end) in lines {
            if let Some((name, _)) = field_comment_name(text) {
                field_ranges.insert(name.to_string(), (*start, *end));
            }
        }
        let overloads = block.overloads.iter().filter_map(|s| parse_overload(s)).collect();
        let is_enum = block.is_enum || class_name.starts_with("Enum.");
        let is_key_enum = block.is_key_enum;
        let declared_field_names: HashSet<String> = block.fields.iter().map(|(name, _, _)| name.clone()).collect();
        result.classes.push(ClassDecl { name: class_name, built: false, type_params: block.class_type_params, type_param_constraints: block.class_type_param_constraints, parents: block.class_parents, fields: block.fields, accessors: block.accessors, overloads, generics: block.generics, constructor_methods: block.constructor_methods, constraint_type_arg_subs: Vec::new(), field_built_names: HashMap::default(), is_enum, is_key_enum, correlated_groups: block.correlated_groups, def_range: class_range, def_path: None, field_ranges, field_paths: HashMap::default(), see: block.see.clone(), declared_field_names, field_literals: HashMap::default(), field_descriptions: block.field_descriptions, doc: block.doc.clone(), bare_inferred_field_names: HashSet::default(), typed_ctor_entries: HashSet::default(), ctor_function_entries: HashSet::default(), untyped_ctor_entries: HashSet::default(), inferred_ctor_entries: HashSet::default(), inferred_field_types: Default::default(), deferred_field_call_ranges: HashMap::default(), enum_call: None, secret_when: block.secret.when.iter().map(|p| p.name.clone()).collect(), onload: Default::default() });
    }
    if let Some((name, typ)) = block.alias {
        let typ = if block.alias_continuations.is_empty() {
            typ
        } else {
            let mut parts = match typ {
                AnnotationType::Simple(ref s) if s == "unknown" => Vec::new(),
                AnnotationType::Union(u) => u,
                other => vec![other],
            };
            parts.extend(block.alias_continuations);
            if parts.len() == 1 { parts.pop().unwrap() } else { AnnotationType::Union(parts) }
        };
        result.aliases.push(AliasDecl { name, type_params: block.alias_type_params, type_param_constraints: block.alias_type_param_constraints, typ, def_range: alias_range, def_path: None, is_opaque: block.alias_is_opaque, is_case_insensitive: block.alias_is_case_insensitive });
    }
    if let Some(event_type) = block.event_type {
        let doc_lines: Vec<&str> = lines.iter()
            .map(|(s, _, _)| s.as_str())
            .filter(|s| !is_annotation_comment(s))
            .filter_map(doc_line_content)
            .filter(|s| !s.is_empty())
            .collect();
        let documentation = if doc_lines.is_empty() { None } else { Some(doc_lines.join("\n")) };

        if let Some(event_name) = block.event_name {
            // Single-event form: @event TypeName "EVENT_NAME" + @param lines
            let params = block.params.iter().map(|p| {
                crate::pre_globals::EventPayloadParam {
                    name: p.name.clone(),
                    type_name: crate::annotations::format_annotation_type(&p.typ),
                    nilable: p.optional,
                    description: p.description.clone(),
                }
            }).collect();
            result.events.push(EventDecl {
                event_type,
                event_name,
                params,
                documentation,
                secret_when: block.secret.when.clone(),
                def_range: event_range,
                def_path: None,
            });
        } else if !block.event_batch_entries.is_empty() {
            // Batch form: @event TypeName + ---| entries with inline params.
            // Each entry stores its line index for accurate def_range lookup.
            for (event_name, params, line_idx) in block.event_batch_entries {
                let entry_range = lines.get(line_idx).map(|(_, s, e)| (*s, *e)).or(event_range);
                result.events.push(EventDecl {
                    event_type: event_type.clone(),
                    event_name,
                    params,
                    documentation: documentation.clone(),
                    secret_when: block.secret.when.clone(),
                    def_range: entry_range,
                    def_path: None,
                });
            }
        }
    }
}

/// Parse a `---|` batch event line: `"EVENT_NAME"` or `"EVENT_NAME" -> param: type, ...`.
/// Returns `(event_name, params)` or `None` if the line doesn't contain a valid quoted name.
fn parse_event_batch_line(s: &str) -> Option<(String, Vec<crate::pre_globals::EventPayloadParam>)> {
    let s = s.trim();
    // Extract quoted event name
    let quote_char = s.chars().next()?;
    if quote_char != '"' && quote_char != '\'' { return None; }
    let close = s[1..].find(quote_char)?;
    let event_name = &s[1..1 + close];
    if event_name.is_empty() { return None; }

    let after_quote = s[1 + close + 1..].trim();
    // `-> count: number, name?: string`, then the entry's description.
    let params = after_quote.strip_prefix("->").map_or_else(Vec::new, |rest| {
        name_type_list(rest)
            .into_iter()
            .filter_map(|(name_raw, type_str)| {
                let type_str = type_str?;
                let is_optional = name_raw.ends_with('?');
                let name = name_raw.trim_end_matches('?');
                if name.is_empty() || type_str.is_empty() { return None; }
                Some(crate::pre_globals::EventPayloadParam {
                    name: name.to_string(),
                    type_name: type_str.to_string(),
                    nilable: is_optional,
                    description: None,
                })
            })
            .collect()
    });

    Some((event_name.to_string(), params))
}

/// Whether the first word of an `@field` is a type rather than a name — the name
/// was left out (`@field fun(x: number)`, `@field table<K, V>`). These characters
/// never appear in a field name; bracketed/quoted keys (`[K]`) are exempt.
pub fn field_name_is_type(name: &str) -> bool {
    !name.starts_with(['[', '"', '\'']) && name.contains(['(', '<', '{', '|'])
}

/// The field a `---@field` comment line declares: its name (without the `?`) and
/// the name's byte offset in `comment`. The class scan keys `field_ranges` by this
/// name, and rename rewrites exactly this slice of the comment.
pub fn field_comment_name(comment: &str) -> Option<(&str, usize)> {
    let content = comment.strip_prefix("---@").or_else(|| comment.strip_prefix("--- @"))?;
    let (_, name, _, _) = parse_field_header(content.strip_prefix("field")?)?;
    Some((name, name.as_ptr() as usize - comment.as_ptr() as usize))
}

/// Parse the header of an `@field` annotation: visibility, field name, and remaining type text.
/// Input is the text after `@field` (e.g. `" private foo? number"`).
/// Returns `(visibility, name_without_?, is_optional, type_text)`.
fn parse_field_header(after_field: &str) -> Option<(Visibility, &str, bool, &str)> {
    let rest = after_field.trim();
    let (vis, rest) = if let Some(r) = rest.strip_prefix("private") {
        if r.starts_with(char::is_whitespace) { (Visibility::Private, r.trim_start()) }
        else { (Visibility::Public, rest) }
    } else if let Some(r) = rest.strip_prefix("protected") {
        if r.starts_with(char::is_whitespace) { (Visibility::Protected, r.trim_start()) }
        else { (Visibility::Public, rest) }
    } else if let Some(r) = rest.strip_prefix("public") {
        if r.starts_with(char::is_whitespace) { (Visibility::Public, r.trim_start()) }
        else { (Visibility::Public, rest) }
    } else {
        (Visibility::Public, rest)
    };
    let (name, type_str) = rest.split_once(char::is_whitespace)?;
    if field_name_is_type(name) { return None; }
    let is_optional = name.ends_with('?');
    let name = name.trim_end_matches('?');
    Some((vis, name, is_optional, type_str))
}

/// The parents an `@class Name : …` line lists after its colon: comma-separated
/// types, each of which may be an intersection (`Bar & Baz`). The list ends at
/// the first type not followed by a comma; the rest of the line is the class's
/// description (`@class Child : Base the child`, `@class Child : Base -- note`).
fn class_parent_names(parents_str: &str) -> Vec<String> {
    let mut parents = Vec::new();
    let mut rem = parents_str.trim();
    loop {
        let ty = leading_type(rem);
        if ty.is_empty() { break; }
        // Support intersection syntax: @class Foo : Bar & Baz
        for parent in annotation_types::split_at_top_level(ty, '&') {
            let parent = parent.trim();
            if !parent.is_empty() {
                parents.push(parent.to_string());
            }
        }
        match text_after(rem, ty).trim_start().strip_prefix(',') {
            Some(next) => rem = next.trim_start(),
            None => break,
        }
    }
    parents
}

/// The flavor names a `@flavor-narrows` body lists, and the word after them
/// when that word is a flavor name too: a missing `,` (`retail classic`), not
/// the start of a description. The guard is strict, so such a list narrows
/// nothing and is reported, rather than narrowing to the names before the gap.
pub fn flavor_narrows_list(rest: &str) -> (Vec<&str>, Option<&str>) {
    let names: Vec<&str> = name_type_list(rest).into_iter().map(|(name, _)| name).collect();
    let stray = names.last()
        .and_then(|last| argument_words(text_after(rest, last)).next())
        .map(|word| word.trim_end_matches(','))
        .filter(|word| crate::flavor::parse_flavor_name(word).is_some());
    (names, stray)
}

// ── Line parsing ─────────────────────────────────────────────────────────────

fn parse_annotation_lines(lines: &[String]) -> AnnotationBlock {
    let mut block = AnnotationBlock::default();

    // Tracks whether the most recently parsed annotation was a new-style
    // tuple `@return` so that following `---|` continuation lines merge into
    // it (rather than the `@alias` union). Reset on any other annotation.
    let mut last_tuple_return_idx: Option<usize> = None;

    for (line_idx, line) in lines.iter().enumerate() {
        let content = line.trim_start_matches('-');
        let content = content.trim();
        // A trailing `---@diagnostic disable-line: …` on the same comment line is
        // a suppression directive (handled by scan_diagnostic_directives), not
        // part of this annotation's type/parent/description — drop it.
        let content = strip_trailing_diagnostic_directive(content);
        // Break the `@return → ---|` continuation chain at any unrelated annotation
        if !content.starts_with("@return") && !content.starts_with('|') {
            last_tuple_return_idx = None;
        }
        if let Some(rest) = content.strip_prefix("@class") {
            let rest = rest.trim();
            let rest = strip_class_modifier(rest);
            // Extract class name, handling spaces in type params: @class Name<S, T>
            // Only treat `<` as the class's type-param opener if it comes before `:` or whitespace
            // (otherwise it belongs to a parent, e.g. `@class Foo : table<K,V>`)
            let class_name_end = if let Some(open) = rest.find('<') {
                let first_sep = rest.find(|c: char| c.is_whitespace() || c == ':').unwrap_or(usize::MAX);
                if open < first_sep {
                    if let Some(close_offset) = rest[open..].find('>') {
                        open + close_offset + 1
                    } else {
                        rest.find(char::is_whitespace).unwrap_or(rest.len())
                    }
                } else {
                    first_sep.min(rest.len())
                }
            } else {
                rest.find(|c: char| c.is_whitespace() || c == ':').unwrap_or(rest.len())
            };
            let class_name_raw = rest[..class_name_end].trim_end_matches(':');
            if !class_name_raw.is_empty() {
                // Parse type params: @class Name<K: string|number, V> → name="Name", type_params=["K","V"], constraints=[Some("string|number"), None]
                let (class_name, type_params, type_param_constraints) = if let Some(open) = class_name_raw.find('<') {
                    let name = &class_name_raw[..open];
                    let params_str = class_name_raw[open+1..].trim_end_matches('>');
                    let mut params = Vec::new();
                    let mut constraints = Vec::new();
                    for part in params_str.split(',') {
                        let part = part.trim();
                        if part.is_empty() { continue; }
                        if let Some((pname, constraint)) = part.split_once(':') {
                            params.push(pname.trim().to_string());
                            let c = constraint.trim();
                            constraints.push(if c.is_empty() { None } else { Some(c.to_string()) });
                        } else {
                            params.push(part.to_string());
                            constraints.push(None);
                        }
                    }
                    (name.to_string(), params, constraints)
                } else {
                    (class_name_raw.to_string(), Vec::new(), Vec::new())
                };
                block.class = Some(class_name);
                block.class_type_params = type_params;
                block.class_type_param_constraints = type_param_constraints;
                // Parse parent classes from the portion after the class name
                let after_class = rest[class_name_end..].trim();
                if let Some(parents_str) = after_class.strip_prefix(':') {
                    let parents_str = parents_str.trim();
                    // Skip inline table type syntax: { [K]: V, ... }
                    if !parents_str.starts_with('{') {
                        block.class_parents = class_parent_names(parents_str);
                    }
                }
            }
        } else if let Some(rest) = content.strip_prefix("@field") {
            if let Some((vis, name, is_optional, type_str)) = parse_field_header(rest) {
                let type_str_trimmed = type_str.trim();
                let type_only = extract_type_prefix(type_str_trimmed);
                if let Some(desc) = trailing_description(&type_str_trimmed[type_only.len()..]) {
                    block.field_descriptions.insert(name.to_string(), desc);
                }
                let typ = parse_type(type_only);
                let typ = if is_optional {
                    AnnotationType::Union(vec![typ, AnnotationType::Simple("nil".to_string())])
                } else {
                    typ
                };
                block.fields.push((name.to_string(), typ, vis));
            }
        } else if let Some(rest) = content.strip_prefix("@alias") {
            let rest = rest.trim();
            let (rest, modifier) = strip_alias_modifier(rest);
            block.alias_is_opaque = modifier == Some(AliasModifier::Opaque);
            block.alias_is_case_insensitive = modifier == Some(AliasModifier::CaseInsensitive);
            // Extract alias name, handling spaces in type params: @alias Name<K, V> TYPE
            // Only search the first word for '<' to avoid matching '<' in the type body
            // e.g. `@alias BonusIdCurve table<number,number>` — the '<' is in the type, not the name
            let first_ws = rest.find(|c: char| c.is_whitespace() || c == ':').unwrap_or(rest.len());
            let alias_name_end = if let Some(open) = rest[..first_ws].find('<') {
                if let Some(close_offset) = rest[open..].find('>') {
                    open + close_offset + 1
                } else {
                    first_ws
                }
            } else {
                first_ws
            };
            let name_raw = rest[..alias_name_end].trim_end_matches(':');
            let after_name = rest[alias_name_end..].trim();
            // Strip leading colon from type portion (for `@alias Foo<K,V>: TYPE` syntax)
            let type_str = after_name.strip_prefix(':').unwrap_or(after_name).trim();
            // The text after the type is the alias's description
            // (`@alias ModelAsset number FileID`, `@alias T table<string, V> # Frame
            // name`). Glued onto the type body, it fails to resolve and silently
            // drops the alias from the registry.
            let type_str = leading_type(type_str);
            if !name_raw.is_empty() {
                // Parse type params: @alias Foo<K, V> TYPE → name="Foo", type_params=["K","V"]
                // Constraints are supported too: @alias Foo<T: Animal> → params=["T"], constraints=[Some("Animal")]
                let (name, type_params, type_param_constraints) = if let Some(open) = name_raw.find('<') {
                    let n = &name_raw[..open];
                    let params_str = name_raw[open+1..].trim_end_matches('>');
                    let mut params = Vec::new();
                    let mut constraints = Vec::new();
                    for part in params_str.split(',') {
                        let part = part.trim();
                        if part.is_empty() { continue; }
                        if let Some((pname, constraint)) = part.split_once(':') {
                            params.push(pname.trim().to_string());
                            let c = constraint.trim();
                            constraints.push(if c.is_empty() { None } else { Some(c.to_string()) });
                        } else {
                            params.push(part.to_string());
                            constraints.push(None);
                        }
                    }
                    (n.to_string(), params, constraints)
                } else {
                    (name_raw.to_string(), Vec::new(), Vec::new())
                };
                if !type_str.is_empty() {
                    let typ = parse_type(type_str);
                    block.alias = Some((name, typ));
                } else {
                    // Name-only @alias (multi-line form, types come from ---|  lines)
                    block.alias = Some((name, AnnotationType::Simple("unknown".to_string())));
                }
                block.alias_type_params = type_params;
                block.alias_type_param_constraints = type_param_constraints;
            }
        } else if let Some(rest) = content.strip_prefix('|') {
            // ---|  continuation line — merge into the active @return tuple union,
            // fall back to batch event entry, or alias union.
            let rest = rest.trim();
            // A leading `>` is the LuaCATS default-value marker on an enum-alias
            // member (`---|>"value"` selects the preferred completion). Strip it
            // so the value parses as a plain type/literal rather than `>"value"`.
            let rest = rest.strip_prefix('>').map(str::trim_start).unwrap_or(rest);
            // Strip only `#` here, not `@`: in a `---|` line an `@`-prefixed tail
            // is a meaningful per-case description that `parse_return_line`
            // captures for tuple-union returns (see `find_inline_description`).
            let rest_no_hash = if let Some(hash_pos) = find_hash_comment(rest) {
                rest[..hash_pos].trim()
            } else {
                rest
            };
            if !rest_no_hash.is_empty() {
                if let Some(idx) = last_tuple_return_idx {
                    let (typ, _name, _desc) = parse_return_line(rest_no_hash, true);
                    let existing = std::mem::replace(&mut block.returns[idx], AnnotationType::Simple(String::new()));
                    let merged = match existing {
                        AnnotationType::Union(mut members) => {
                            members.push(typ);
                            AnnotationType::Union(members)
                        }
                        other => AnnotationType::Union(vec![other, typ]),
                    };
                    block.returns[idx] = merged;
                    continue;
                }
                // Batch event entry: @event TypeName header without event name
                if block.event_type.is_some() && block.event_name.is_none() {
                    if let Some((name, params)) = parse_event_batch_line(rest_no_hash) {
                        block.event_batch_entries.push((name, params, line_idx));
                    }
                    continue;
                }
                if block.alias.is_some() {
                    block.alias_continuations.push(parse_type(rest_no_hash));
                }
            }
        } else if let Some(rest) = content.strip_prefix("@param") {
            let rest = rest.trim();
            if let Some((name, type_str)) = rest.split_once(char::is_whitespace) {
                let is_optional = name.ends_with('?');
                let name = name.trim_end_matches('?');
                let type_str_trimmed = type_str.trim();
                let type_only = extract_type_prefix(type_str_trimmed);
                let typ = parse_type(type_only);
                let is_optional = is_optional || annotation_type_is_nullable(&typ);
                let description = trailing_description(&type_str_trimmed[type_only.len()..]);
                block.params.push(ParamInfo {
                    name: name.to_string(),
                    typ,
                    optional: is_optional,
                    description,
                });
            } else if rest.starts_with("...") && rest.len() > 3 {
                // Shorthand: `@param ...M` → name "...", type "...M".
                // Descriptions require the explicit `@param ... ...M description` form;
                // this shorthand path only handles the bare `@param ...M` case.
                let typ = parse_type(rest);
                block.params.push(ParamInfo {
                    name: "...".to_string(),
                    typ,
                    optional: false,
                    description: None,
                });
            }
        } else if content.strip_prefix("@returns-class-name")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            // `@returns-class-name` — the method's string return value names the
            // receiver's class; `recv:m() == "Class"` narrows recv to Class.
            // Match on a word boundary (empty or whitespace remainder), NOT just an
            // exact-empty remainder: this arm MUST precede the `@return` arm, which
            // would otherwise greedily strip-prefix-match a trailing-token form like
            // `@returns-class-name foo` as `@return s-class-name foo` and emit a
            // bogus `undefined-doc-name` for the `s-class-name` fragment. The tag
            // takes no arguments, so any trailing text is ignored.
            block.returns_class_name = true;
        } else if content.strip_prefix("@returns-enum")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            // `@returns-enum` — like `@returns-class-name`, must precede the greedy
            // `@return` arm. Takes no arguments; trailing text is ignored.
            block.returns_enum = true;
        } else if let Some(rest) = content.strip_prefix("@return") {
            let rest = rest.trim();
            if !rest.is_empty() {
                // @return built [: Parent] — preserve the full "built : Parent" string
                let type_str_for_built = strip_return_description(rest);
                // `built & Extra` and `built | nil` are types `built` is inside of.
                let built_alone = type_str_for_built.strip_prefix("built")
                    .is_some_and(|rest| (rest.is_empty() || rest.starts_with([' ', ':'])) && !rest.trim_start().starts_with(['&', '|']));
                if built_alone {
                    let after_built = type_str_for_built["built".len()..].trim();
                    let parent_part = after_built.strip_prefix(':').map(|p| p.trim());
                    let label = if let Some(parent) = parent_part {
                        let parent_name = parent.split_whitespace().next().unwrap_or(parent);
                        format!("built:{}", parent_name)
                    } else {
                        "built".to_string()
                    };
                    block.returns.push(AnnotationType::Simple(label));
                    block.return_names.push(None);
                    block.return_descriptions.push(None);
                    last_tuple_return_idx = None;
                } else if let Some(entries) = annotation_types::parse_multi_return_line(rest) {
                    // LuaLS-style comma-separated multi-return (`@return T1, T2` or
                    // `@return T1 name1, T2 name2`). Only splits when the first
                    // `<type> [name]` is immediately followed by a top-level comma,
                    // so a single return whose description contains a comma stays
                    // one return. Tuple / tuple-union / vararg / built forms also
                    // fall through to the single-slot path below (helper returns None).
                    for (typ, name, desc) in entries {
                        block.returns.push(typ);
                        block.return_names.push(name);
                        block.return_descriptions.push(desc);
                    }
                    last_tuple_return_idx = None;
                } else {
                    let (typ, name, desc) = parse_return_line(rest, false);
                    let is_tuple = annotation_is_tuple_form(&typ);
                    block.returns.push(typ);
                    block.return_names.push(name);
                    block.return_descriptions.push(desc);
                    last_tuple_return_idx = if is_tuple { Some(block.returns.len() - 1) } else { None };
                }
            }
        } else if let Some(rest) = content.strip_prefix("@type-narrows") {
            let mut words = argument_words(rest);
            let first = words.next();
            if let Some(class) = first.filter(|w| w.starts_with(|c: char| c.is_alphabetic() || c == '_')) {
                // @type-narrows ClassName — method-style type guard (self → ClassName)
                block.type_narrows_class = Some(class.to_string());
            } else if let (Some(Ok(target)), Some(Ok(classname))) =
                (first.map(str::parse::<usize>), words.next().map(str::parse::<usize>))
            {
                block.type_narrows = Some((target, classname));
            }
        } else if let Some(rest) = content.strip_prefix("@narrows-arg") {
            if let Some(Ok(idx)) = argument_words(rest).next().map(str::parse::<usize>)
                && idx >= 1
            {
                block.narrows_arg = Some(idx);
            }
        } else if let Some(rest) = content.strip_prefix("@stores-into") {
            if let Some(Ok(idx)) = argument_words(rest).next().map(str::parse::<usize>)
                && idx >= 1
            {
                block.stores_into = Some(idx);
            }
        } else if let Some(rest) = content.strip_prefix("@creates-global") {
            // `@creates-global N` — N (1-based) is the param whose string literal
            // names a created global. The global's type is harvested from the
            // creating call's resolved return type, so no type is specified here.
            let rest = rest.trim();
            if let Some(Ok(name_param)) = rest.split_whitespace().next().map(|s| s.parse::<usize>())
                && name_param >= 1
            {
                block.creates_global = Some(crate::annotations::CreatesGlobalSpec { name_param });
            }
        } else if let Some(rest) = content.strip_prefix("@generates-events") {
            // `@generates-events N [FieldName]` — N (1-based) is the call-argument
            // index of the events array (a table constructor); FieldName (default
            // `Event`) is the enum table synthesized on the receiver class. Models
            // `CallbackRegistryMixin:GenerateCallbackEvents`.
            let mut parts = argument_words(rest);
            if let Some(Ok(events_param)) = parts.next().map(|s| s.parse::<usize>())
                && events_param >= 1
            {
                let field_name = parts.next().unwrap_or("Event").to_string();
                block.generates_events = Some(crate::annotations::GeneratesEventsSpec {
                    events_param,
                    field_name,
                });
            }
        } else if let Some(rest) = content.strip_prefix("@callback-event-arg") {
            // `@callback-event-arg N` — N (1-based) is the argument carrying an event
            // name on a callback-registry consumer method.
            if let Some(Ok(idx)) = rest.split_whitespace().next().map(|s| s.parse::<usize>())
                && idx >= 1
            {
                block.callback_event_arg = Some(idx);
            }
        } else if let Some(rest) = content.strip_prefix("@type") {
            let rest = rest.trim();
            let mut types = annotation_types::parse_type_annotation_list(rest).into_iter();
            if let Some(first) = types.next() {
                block.var_type = Some(first);
                block.var_type_rest = types.collect();
            }
        } else if content.starts_with("@cast") {
            // @cast directives are handled via raw comment lines in build_ir.rs
        } else if let Some(rest) = content.strip_prefix("@event") {
            let rest = rest.trim();
            if let Some((type_name, event_name_raw)) = rest.split_once(char::is_whitespace) {
                let event_name_raw = event_name_raw.trim();
                if !type_name.is_empty() && !event_name_raw.is_empty() {
                    // Try structured parse: "EVENT_NAME" or "EVENT_NAME" -> params
                    if let Some((name, params)) = parse_event_batch_line(event_name_raw) {
                        block.event_type = Some(type_name.to_string());
                        if params.is_empty() {
                            // No inline params — single-event path (@param lines fill block.params)
                            block.event_name = Some(name);
                        } else {
                            // Inline params — single entry through batch path
                            block.event_batch_entries.push((name, params, line_idx));
                        }
                    } else if let Some(event_name) = argument_words(event_name_raw).next() {
                        // Bare (unquoted) event name fallback
                        let event_name = event_name.trim_matches(|c| c == '"' || c == '\'');
                        if !event_name.is_empty() {
                            block.event_type = Some(type_name.to_string());
                            block.event_name = Some(event_name.to_string());
                        }
                    } else {
                        // Batch header with a description (`@event TypeName -- note`)
                        block.event_type = Some(type_name.to_string());
                    }
                }
            } else if !rest.is_empty() {
                // Batch header: @event TypeName (no event name).
                // Subsequent ---| lines fill event_batch_entries.
                block.event_type = Some(rest.to_string());
            }
        } else if let Some(rest) = content.strip_prefix("@enum") {
            let rest = rest.trim();
            let (rest, is_key) = if let Some(after) = rest.strip_prefix("(key)") {
                (after.trim(), true)
            } else {
                (rest, false)
            };
            if let Some(name) = rest.split_whitespace().next() {
                block.class = Some(name.to_string());
                block.is_enum = true;
                block.is_key_enum = is_key;
            }
        } else if content.starts_with("@meta") {
            block.meta = true;
        } else if let Some(rest) = content.strip_prefix("@overload") {
            // The text after the signature is a description.
            let sig = leading_type(rest);
            if !sig.is_empty() { block.overloads.push(sig.to_string()); }
        } else if let Some(rest) = content.strip_prefix("@defclass") {
            // "T : P", "T: P", "T :P", "T:P"; a `:` in the description after
            // the name (`@defclass T -- see: docs`) names no parent.
            let rest = rest.trim_start();
            let name_end = rest.find(|c: char| c.is_whitespace() || c == ':').unwrap_or(rest.len());
            if let Some(name) = argument_words(&rest[..name_end]).next() {
                block.defclass = Some(name.to_string());
                if let Some(parent) = rest[name_end..].trim_start().strip_prefix(':')
                    .and_then(|after| argument_words(after).next())
                {
                    block.defclass_parent = Some(parent.to_string());
                }
            }
        } else if let Some(rest) = content.strip_prefix("@builds-field") {
            let rest = rest.trim();
            if let Some((idx_str, type_str)) = rest.split_once(char::is_whitespace)
                && let Ok(idx) = idx_str.trim().parse::<usize>()
                && let ty = leading_type(type_str)
                && !ty.is_empty()
            {
                block.builds_field = Some((idx, parse_type(ty)));
            }
        } else if let Some(rest) = content.strip_prefix("@built-name") {
            if let Some(Ok(idx)) = argument_words(rest).next().map(str::parse::<usize>)
                && idx >= 1 {
                    block.built_name = Some(idx);
                }
        } else if content.starts_with("@built-extends") {
            block.built_extends = true;
        } else if let Some(rest) = content.strip_prefix("@correlated") {
            let names: Vec<String> = name_type_list(rest).into_iter()
                .map(|(name, _)| name.to_string())
                .collect();
            if names.len() >= 2 {
                block.correlated_groups.push(names);
            }
        } else if let Some(rest) = content.strip_prefix("@secret-when") {
            // `@secret-when <Predicate> [documentation]`
            let rest = rest.trim();
            let (name, doc) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            if !name.is_empty() {
                let doc = doc.trim();
                block.secret.when.push(crate::secrets::SecretPredicate {
                    name: name.to_string(),
                    doc: (!doc.is_empty()).then(|| doc.to_string()),
                });
            }
        } else if let Some(rest) = content.strip_prefix("@secret-args") {
            // `@secret-args <policy> [param…]`
            block.secret.args = crate::secrets::SecretArgs::parse(rest);
        } else if let Some(rest) = content.strip_prefix("@secret-aspect") {
            block.secret.aspects.extend(rest.split_whitespace().map(str::to_string));
        } else if let Some(rest) = content.strip_prefix("@secret-unless") {
            // `@secret-unless <param> <value>...`
            let mut parts = rest.split_whitespace();
            if let Some(param) = parts.next() {
                let values: Vec<String> = parts.map(|v| v.trim_matches(|c| c == '"' || c == '\'').to_string()).collect();
                if !values.is_empty() {
                    block.secret.unless = Some(crate::secrets::SecretExemption { param: param.to_string(), values });
                }
            }
        } else if let Some(rest) = content.strip_prefix("@secret-clears") {
            // `@secret-clears <Predicate>[,<Predicate>…]|* [param…] [== Value]`
            block.secret.clears = crate::secrets::SecretClears::parse(rest);
        } else if let Some(rest) = content.strip_prefix("@secret-restriction-guard") {
            // `@secret-restriction-guard <param|RestrictionType> [== Value]`
            block.secret.restriction_guard = crate::secrets::SecretRestrictionGuard::parse(rest);
        } else if let Some(rest) = content.strip_prefix("@secret-satisfies") {
            // `@secret-satisfies <Precondition> [binding…]`
            block.secret.satisfies = crate::secrets::SecretSatisfies::parse(rest);
        } else if let Some(rest) = content.strip_prefix("@secret-precondition") {
            // `@secret-precondition <Name> [FailureMode] [documentation]`
            block.secret.preconditions.extend(crate::secrets::SecretPrecondition::parse(rest));
        } else if let Some(rest) = content.strip_prefix("@secret-guard") {
            // `@secret-guard <param> is-secret|accessible|any-secret`
            let mut parts = rest.split_whitespace();
            if let (Some(param), Some(kind)) = (parts.next(), parts.next().and_then(crate::secrets::SecretGuardKind::parse)) {
                block.secret.guard = Some(crate::secrets::SecretGuard { param: param.to_string(), kind });
            }
        } else if let Some(rest) = content.strip_prefix("@see")
            .filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))
        {
            let target = rest.trim();
            if !target.is_empty() {
                block.see.push(target.to_string());
            }
        } else if let Some(rest) = content.strip_prefix("@flavor-narrows") {
            let (names, missing_comma) = flavor_narrows_list(rest);
            let mask = if missing_comma.is_some() { 0 } else { crate::flavor::parse_flavor_annotation(&names) };
            if mask != 0 {
                block.flavor_guard |= mask;
            }
        } else if let Some(rest) = content.strip_prefix("@deprecated") {
            block.deprecated = true;
            let msg = rest.trim();
            if !msg.is_empty() {
                block.deprecated_message = Some(msg.to_string());
            }
        } else if content.starts_with("@nodiscard") {
            block.nodiscard = true;
        } else if content.starts_with("@noreturn") {
            block.noreturn = true;
        } else if let Some(rest) = content.strip_prefix("@constructor") {
            match argument_words(rest).next() {
                Some(method) => block.constructor_methods.push(method.to_string()),
                None => block.constructor = true,
            }
        } else if let Some(rest) = content.strip_prefix("@generic") {
            // `T, K: keyof T, ...M` — the text after the list is a description.
            for (name, constraint) in name_type_list(rest) {
                block.generics.push((name.to_string(), constraint.map(str::to_string)));
            }
        } else if let Some(rest) = content.strip_prefix("@requires") {
            // `@requires T: Constraint` — receiver class type-param constraint.
            for (name, constraint) in name_type_list(rest) {
                if let Some(constraint) = constraint.filter(|c| !c.is_empty()) {
                    block.requires.push((name.to_string(), constraint.to_string()));
                }
            }
        } else if content.starts_with("@private") {
            block.visibility = Visibility::Private;
        } else if content.starts_with("@protected") {
            block.visibility = Visibility::Protected;
        } else if let Some(rest) = content.strip_prefix("@accessor") {
            let mut words = argument_words(rest);
            if let Some(name) = words.next() {
                let vis = match words.next() {
                    Some("private") => Visibility::Private,
                    Some("protected") => Visibility::Protected,
                    Some("public") | None => Visibility::Public,
                    Some(_) => continue,
                };
                block.accessors.push((name.to_string(), vis));
            }
        }
    }

    // `self` in a `@field` type is the class the field belongs to.
    if let Some(class_name) = &block.class {
        let class_type = if block.class_type_params.is_empty() {
            AnnotationType::Simple(class_name.clone())
        } else {
            AnnotationType::Parameterized(
                class_name.clone(),
                block.class_type_params.iter().map(|p| AnnotationType::Simple(p.clone())).collect(),
            )
        };
        for (_, typ, _) in &mut block.fields {
            *typ = annotation_types::substitute_self_type(typ, &class_type);
        }
    }

    block
}


pub mod annotation_types;
pub mod annotation_scanning;
pub mod scan_globals;
pub mod function_locals;
pub mod scan_defclass;
pub mod scan_built_name;

/// The generic a function returning a type with `built` inside it (`Table<built>`,
/// `self<T & built>`) has for it. `built` alone is `Function::returns_built`.
pub fn built_generic(returns: &[AnnotationType]) -> Option<(String, Option<String>)> {
    let name = [BUILT_GENERIC.to_string()];
    returns.iter()
        .any(|at| !matches!(at, AnnotationType::Simple(_))
            && crate::pre_globals::annotation_type_references_type_params(at, &name))
        .then(|| (BUILT_GENERIC.to_string(), None))
}
pub mod scan_callback;
pub mod scan_index;
pub mod doc_links;

pub use annotation_types::{
    collect_annotation_string_literals,
    format_annotation_type, substitute_alias_type_params, Instantiations, match_projection, is_generic_projection,
    union_drops_projections,
    detect_event_params, detect_event_params_from_generic, parse_type, parse_return_line,
    strip_return_description, extract_type_prefix, leading_type, name_type_list, argument_words,
    type_exceeds_depth_limit, MAX_TYPE_DEPTH,
};
pub use annotation_types::OverloadSig;
pub use doc_links::{inline_links, plain_doc_text, replace_inline_links};
pub use annotation_types::parse_overload;

pub use annotation_scanning::{
    FieldValueKind, CallArgRefs, ExternalGlobalKind, ExternalGlobal, CtorField, CreatesGlobalSpec, GeneratesEventsSpec,
    CallbackRegistryDecl, StringArrayConstDecl,
    SuppressionKind, DiagnosticSuppression, scan_diagnostic_directives,
    find_diagnostic_directive, strip_trailing_diagnostic_directive,
};
pub use annotation_scanning::{
    ADDON_NS_NAME, STRING_INDEX_ENTRY, ANY_INDEX_ENTRY, apply_index_entry, is_index_entry,
    detect_addon_ns_var, canonicalize_member_path, scope_addon_ns_path,
    extract_inline_class,
    extract_inline_class_with_offset,
    scan_method_typed_self_fields,
    scan_method_funcall_self_fields,
    scan_method_bare_self_fields,
};
pub use annotation_scanning::{
    is_number_literal,
    is_select_varargs,
    reduce_to_fun_alias, resolve_annotation_type, union_of_resolved,
    extract_fun_sig,
};
pub use scan_globals::scan_file_globals;
pub use scan_globals::scan_dynamic_global_prefixes;
pub use scan_globals::scan_file_globals_with_synth;
pub use scan_globals::{CorrelatedReturns, ProtectedPrefix};
pub use scan_globals::{CreatesGlobalMap, build_creates_global_map, build_returns_enum_paths, apply_enum_call_globals, settle_call_classes, class_naming_functions, signature_names_class};
pub use scan_globals::scan_created_globals;
pub use scan_defclass::scan_defclass_calls;
pub use scan_defclass::{DefclassContext, scan_defclass_calls_with_context};
pub use scan_built_name::scan_built_name_calls;
pub use scan_built_name::{BuiltNameContext, build_built_name_map, scan_built_name_calls_with_context};
pub use scan_callback::{scan_callback_registries, build_generates_events_methods, build_generates_events_methods_iter};
pub use scan_index::{StubScanIndex, ScanDecls, ClassView, Referrers, read_by_scans, reverse_dependencies};

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: parse annotation lines and return the block.
    fn parse(lines: &[&str]) -> AnnotationBlock {
        let lines: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
        parse_annotation_lines(&lines)
    }

    #[test]
    fn field_description_simple() {
        let block = parse(&["---@class Foo", "---@field count number The item count."]);
        assert_eq!(block.field_descriptions.get("count").map(String::as_str), Some("The item count."));
    }

    #[test]
    fn def_range_captured_for_tab_separated_tags() {
        // Regression: `def_range` capture in `scan_all_annotations` used a
        // space-sensitive `text.contains("@alias ")`. A tab-separated
        // declaration — `---@alias<TAB>Name<TAB>Type`, which the parser still
        // accepts (it splits the tag payload on any `is_whitespace()`) — left
        // `def_range` as `None`, so downstream consumers that reuse the range
        // (e.g. the undefined-doc-name check on alias bodies in
        // `undefined_doc_class`) silently skipped the declaration. The capture
        // must match any whitespace after the tag, like the parser.
        let src = "---@alias\tTabAlias\tstring\n\
                   ---@alias SpaceAlias string\n\
                   ---@class\tTabClass\n\
                   ---@class SpaceClass\n";
        let tree = crate::syntax::parser::parse(src);
        let root = SyntaxNode::new_root(&tree);
        let result = scan_all_annotations(root);

        let alias_range = |name: &str| result.aliases.iter()
            .find(|a| a.name == name)
            .unwrap_or_else(|| panic!("alias `{name}` was not scanned")).def_range;
        assert!(alias_range("TabAlias").is_some(), "tab-separated @alias must capture def_range");
        assert!(alias_range("SpaceAlias").is_some(), "space-separated @alias must capture def_range");

        let class_range = |name: &str| result.classes.iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("class `{name}` was not scanned")).def_range;
        assert!(class_range("TabClass").is_some(), "tab-separated @class must capture def_range");
        assert!(class_range("SpaceClass").is_some(), "space-separated @class must capture def_range");
    }

    #[test]
    fn return_description_forms() {
        // LuaLS `@return <type> [name] [# description]`, the `#` optional.
        let block = parse(&[
            "---@return boolean ok Whether it worked.",
            "---@return string msg # The message.",
            "---@return number # Unnamed.",
            "---@return table|nil result",
            "---@return integer count @ Legacy marker.",
        ]);
        assert_eq!(block.return_names, vec![
            Some("ok".to_string()), Some("msg".to_string()), None, Some("result".to_string()), Some("count".to_string()),
        ]);
        let descs: Vec<_> = block.return_descriptions.iter().map(Option::as_deref).collect();
        assert_eq!(descs, vec![Some("Whether it worked."), Some("The message."), Some("Unnamed."), None, Some("Legacy marker.")]);
    }

    #[test]
    fn field_description_absent() {
        let block = parse(&["---@class Foo", "---@field count number"]);
        assert!(!block.field_descriptions.contains_key("count"));
    }

    #[test]
    fn field_description_generic_type() {
        let block = parse(&["---@class Foo", "---@field registry table<string, number> The registry."]);
        assert_eq!(block.field_descriptions.get("registry").map(String::as_str), Some("The registry."));
    }

    #[test]
    fn field_description_union_type() {
        let block = parse(&["---@class Foo", "---@field value string|number The value."]);
        assert_eq!(block.field_descriptions.get("value").map(String::as_str), Some("The value."));
    }

    #[test]
    fn field_description_fun_type() {
        let block = parse(&["---@class Foo", "---@field callback fun(x: number): boolean The callback."]);
        assert_eq!(block.field_descriptions.get("callback").map(String::as_str), Some("The callback."));
    }

    #[test]
    fn field_description_optional_field() {
        let block = parse(&["---@class Foo", "---@field name? string The optional name."]);
        assert_eq!(block.field_descriptions.get("name").map(String::as_str), Some("The optional name."));
    }

    #[test]
    fn description_markers_stripped() {
        // LuaCATS `#` / `@` introduce the description; they aren't part of it.
        let block = parse(&["---@class Foo", "---@field a number # The a.", "---@field b number @ The b."]);
        assert_eq!(block.field_descriptions.get("a").map(String::as_str), Some("The a."));
        assert_eq!(block.field_descriptions.get("b").map(String::as_str), Some("The b."));
        let block = parse(&["---@param x number # The x.", "---@param y number @The y.", "---@param z number #"]);
        let descs: Vec<_> = block.params.iter().map(|p| p.description.as_deref()).collect();
        assert_eq!(descs, [Some("The x."), Some("The y."), None]);
    }

    // ---- Type-name walkers (incremental warm dependency tracking) ----

    fn referenced(type_str: &str) -> crate::collections::HashSet<String> {
        let mut out = crate::collections::HashSet::default();
        collect_referenced_type_names(&annotation_types::parse_type(type_str), &mut out);
        out
    }

    #[test]
    fn collect_names_simple_and_parameterized() {
        assert!(referenced("Widget").contains("Widget"));
        let p = referenced("table<KeyType, ValueType>");
        assert!(p.contains("table"));
        assert!(p.contains("KeyType"));
        assert!(p.contains("ValueType"));
    }

    #[test]
    fn collect_names_union_intersection_array() {
        let u = referenced("Apple | Banana");
        assert!(u.contains("Apple") && u.contains("Banana"));
        let i = referenced("Frame & Mixin");
        assert!(i.contains("Frame") && i.contains("Mixin"));
        assert!(referenced("Element[]").contains("Element"));
    }

    #[test]
    fn collect_names_fun_and_table_literal() {
        let f = referenced("fun(a: Foo, b: Bar): Baz");
        assert!(f.contains("Foo") && f.contains("Bar") && f.contains("Baz"));
        let t = referenced("{ x: Alpha, y: Beta }");
        assert!(t.contains("Alpha") && t.contains("Beta"));
    }

    #[test]
    fn collect_names_nonnil_and_nested() {
        assert!(referenced("Handle!").contains("Handle"));
        let nested = referenced("table<string, Foo | Bar>");
        assert!(nested.contains("Foo") && nested.contains("Bar"));
    }

    #[test]
    fn class_referenced_names_covers_parents_fields_overloads() {
        let class = ClassDecl {
            parents: vec!["BaseType".to_string()],
            fields: vec![("inner".to_string(), AnnotationType::Simple("FieldType".to_string()), Visibility::Public)],
            ..empty_class_for_test("Derived")
        };
        let mut out = crate::collections::HashSet::default();
        class_referenced_names(&class, &mut out);
        assert!(out.contains("BaseType"), "parent must be tracked: {out:?}");
        assert!(out.contains("FieldType"), "field type must be tracked: {out:?}");
    }

    fn empty_class_for_test(name: &str) -> ClassDecl {
        ClassDecl::for_test(name)
    }

    #[test]
    fn strip_line_annotation_prefix_single_space_only() {
        // Tight and single-space forms are equivalent.
        assert_eq!(strip_line_annotation_prefix("---@class Foo"), Some("class Foo"));
        assert_eq!(strip_line_annotation_prefix("--- @class Foo"), Some("class Foo"));
        // Leniency is exactly one space — no more. This matches
        // `comment_is_tag` and the `--- @class ` discovery/range literals, so
        // detection and reporting can't disagree for 2+ spaces/tabs.
        assert_eq!(strip_line_annotation_prefix("---  @class Foo"), None); // two spaces
        assert_eq!(strip_line_annotation_prefix("---\t@class Foo"), None); // tab
        // Non-annotations.
        assert_eq!(strip_line_annotation_prefix("--- plain text"), None);
        assert_eq!(strip_line_annotation_prefix("-- @class Foo"), None); // only two dashes
        assert_eq!(strip_line_annotation_prefix("----@class Foo"), None); // four dashes
    }

    #[test]
    fn cast_comment_single_space_only() {
        // Recognition + parse agree, and both accept tight / single-space line
        // and block forms — but not two spaces.
        for form in ["---@cast x Foo", "--- @cast x Foo", "--[[@cast x Foo]]", "--[[ @cast x Foo ]]"] {
            assert!(is_cast_comment(form), "should recognize: {form:?}");
            assert_eq!(
                parse_cast_comment(form),
                Some(("x", CastMode::Replace, "Foo")),
                "should parse: {form:?}",
            );
        }
        // Two spaces / tab are not the spaced style.
        assert!(!is_cast_comment("---  @cast x Foo"));
        assert_eq!(parse_cast_comment("---  @cast x Foo"), None);
        assert!(!is_cast_comment("---\t@cast x Foo"));
        // +add / -remove modes still parse in the spaced form.
        assert_eq!(parse_cast_comment("--- @cast x +Foo"), Some(("x", CastMode::Add, "Foo")));
        assert_eq!(parse_cast_comment("--- @cast x -nil"), Some(("x", CastMode::Remove, "nil")));
        // The tag boundary rules out `@casting`.
        assert!(!is_cast_comment("---@casting x Foo"));
    }

    #[test]
    fn cast_comment_description_is_not_the_type() {
        for (form, expected) in [
            ("---@cast x Foo -- note", Some(("x", CastMode::Replace, "Foo"))),
            ("---@cast x Foo # note", Some(("x", CastMode::Replace, "Foo"))),
            ("---@cast x Foo the note", Some(("x", CastMode::Replace, "Foo"))),
            ("---@cast x fun(): table[] -- https://example.com", Some(("x", CastMode::Replace, "fun(): table[]"))),
            ("---@cast x +Foo -- note", Some(("x", CastMode::Add, "Foo"))),
            ("---@cast x -nil -- note", Some(("x", CastMode::Remove, "nil"))),
            ("---@cast x - nil", Some(("x", CastMode::Remove, "nil"))),
            ("--[[@cast x Foo -- note]]", Some(("x", CastMode::Replace, "Foo"))),
            // A description alone is no type, not a `-` remove.
            ("---@cast x -- note", None),
            ("---@cast x # note", None),
        ] {
            assert_eq!(parse_cast_comment(form), expected, "{form:?}");
        }
    }

    #[test]
    fn class_parents_end_at_the_description() {
        for (line, parents) in [
            ("---@class C : Base -- note", &["Base"][..]),
            ("---@class C : Base the child", &["Base"]),
            ("---@class C : Base # note", &["Base"]),
            ("---@class C : A, B -- note", &["A", "B"]),
            ("---@class C : A & B both", &["A", "B"]),
            ("---@class C : A, B & D, E", &["A", "B", "D", "E"]),
            ("---@class C : table<string, number> by name", &["table<string, number>"]),
            ("---@class C : Box<A, B> the box", &["Box<A, B>"]),
            ("---@class C : 1 | 2 | 3  -- note", &["1 | 2 | 3"]),
            ("---@class C -- note : NotAParent", &[]),
            ("---@class C the class : NotAParent", &[]),
        ] {
            let block = parse(&[line]);
            assert_eq!(block.class.as_deref(), Some("C"), "{line:?}");
            assert_eq!(block.class_parents, parents, "{line:?}");
        }
    }

    #[test]
    fn generic_list_ends_at_the_description() {
        let g = |n: &str, c: Option<&str>| (n.to_string(), c.map(str::to_string));
        for (line, generics) in [
            ("---@generic T", vec![g("T", None)]),
            ("---@generic T -- the element type", vec![g("T", None)]),
            ("---@generic T the element type", vec![g("T", None)]),
            ("---@generic T # the element type", vec![g("T", None)]),
            ("---@generic T the type: anything", vec![g("T", None)]),
            ("---@generic K, V -- key and value, in order", vec![g("K", None), g("V", None)]),
            ("---@generic K: string, V the value", vec![g("K", Some("string")), g("V", None)]),
            ("---@generic T: Frame -- the frame", vec![g("T", Some("Frame"))]),
            ("---@generic T : Frame the frame", vec![g("T", Some("Frame"))]),
            ("---@generic T:Frame", vec![g("T", Some("Frame"))]),
            ("---@generic T: table<string, number> by name", vec![g("T", Some("table<string, number>"))]),
            ("---@generic T: string | number the key", vec![g("T", Some("string | number"))]),
            ("---@generic T, K: keyof T -- a key of T", vec![g("T", None), g("K", Some("keyof T"))]),
            ("---@generic K: keyof self the method", vec![g("K", Some("keyof self"))]),
            ("---@generic T, ...M -- the mixins", vec![g("T", None), g("...M", None)]),
            ("---@generic F: fun(): boolean, R the fallback", vec![g("F", Some("fun(): boolean")), g("R", None)]),
            ("---@generic F: fun(a: number, b: number): boolean, K: string", vec![g("F", Some("fun(a: number, b: number): boolean")), g("K", Some("string"))]),
            ("---@generic T: \"a,b\" | \"c\", K", vec![g("T", Some("\"a,b\" | \"c\"")), g("K", None)]),
            ("---@generic T日本 -- 名前", vec![g("T日本", None)]),
            ("---@generic T:", vec![g("T", Some(""))]),
            ("---@generic -- nothing declared", vec![]),
        ] {
            assert_eq!(parse(&[line]).generics, generics, "{line:?}");
        }
    }

    #[test]
    fn requires_list_ends_at_the_description() {
        let r = |n: &str, c: &str| (n.to_string(), c.to_string());
        for (line, requires) in [
            ("---@requires T: boolean -- only booleans flip", vec![r("T", "boolean")]),
            ("---@requires T: boolean, U: string the pair", vec![r("T", "boolean"), r("U", "string")]),
            ("---@requires T: table<string, number> maps only", vec![r("T", "table<string, number>")]),
            ("---@requires T -- no constraint", vec![]),
        ] {
            assert_eq!(parse(&[line]).requires, requires, "{line:?}");
        }
    }

    #[test]
    fn overload_signature_ends_at_the_description() {
        for (line, sig) in [
            ("---@overload fun(x: number): string -- the number form", "fun(x: number): string"),
            ("---@overload fun(x: number): string the number form", "fun(x: number): string"),
            ("---@overload fun(x: number) # no returns", "fun(x: number)"),
            ("---@overload fun(x: number): string, number both", "fun(x: number): string, number"),
            ("---@overload fun(self, event: FrameEvent & keyof self)  -- 1-arg: an event", "fun(self, event: FrameEvent & keyof self)"),
            ("---@overload fun(index: \"#\", ...: any): integer", "fun(index: \"#\", ...: any): integer"),
        ] {
            assert_eq!(parse(&[line]).overloads, [sig], "{line:?}");
        }
        assert!(parse(&["---@overload -- no signature"]).overloads.is_empty());
    }

    #[test]
    fn builds_field_type_ends_at_the_description() {
        for (line, built) in [
            ("---@builds-field 1 string -- a text field", Some((1, AnnotationType::Simple("string".into())))),
            ("---@builds-field 2 number? the count", Some((2, parse_type("number?")))),
            ("---@builds-field 1 table<string, number> by name", Some((1, parse_type("table<string, number>")))),
            ("---@builds-field 1 -- no type", None),
        ] {
            assert_eq!(parse(&[line]).builds_field, built, "{line:?}");
        }
    }

    #[test]
    fn type_narrows_ends_at_the_description() {
        for (line, index_form, class) in [
            ("---@type-narrows 1 2 -- the element is that class", Some((1, 2)), None),
            ("---@type-narrows 1 2 the element is that class", Some((1, 2)), None),
            ("---@type-narrows Parrot -- self is a Parrot", None, Some("Parrot")),
            ("---@type-narrows Parrot when it talks", None, Some("Parrot")),
            ("---@type-narrows 1 -- no class argument", None, None),
        ] {
            let block = parse(&[line]);
            assert_eq!(block.type_narrows, index_form, "{line:?}");
            assert_eq!(block.type_narrows_class.as_deref(), class, "{line:?}");
        }
    }

    #[test]
    fn index_arguments_end_at_the_description() {
        for line in ["---@narrows-arg 2 -- the frame", "---@narrows-arg 2 the frame", "---@narrows-arg 2 # the frame"] {
            assert_eq!(parse(&[line]).narrows_arg, Some(2), "{line:?}");
        }
        for line in ["---@stores-into 1 -- the list", "---@stores-into 1 the list"] {
            assert_eq!(parse(&[line]).stores_into, Some(1), "{line:?}");
        }
        for line in ["---@built-name 1 -- the type name", "---@built-name 1 the type name"] {
            assert_eq!(parse(&[line]).built_name, Some(1), "{line:?}");
        }
        assert_eq!(parse(&["---@narrows-arg -- no index"]).narrows_arg, None);
        assert_eq!(parse(&["---@narrows-arg 0 -- 1-based"]).narrows_arg, None);
    }

    #[test]
    fn generates_events_field_ends_at_the_description() {
        for (line, field) in [
            ("---@generates-events 1 -- the event array", "Event"),
            ("---@generates-events 1 # the event array", "Event"),
            ("---@generates-events 1 Signal -- the event array", "Signal"),
            ("---@generates-events 1 Event   -- arg 1 is the event array; build `self.Event`", "Event"),
        ] {
            let spec = parse(&[line]).generates_events.unwrap_or_else(|| panic!("{line:?}"));
            assert_eq!((spec.events_param, spec.field_name.as_str()), (1, field), "{line:?}");
        }
    }

    #[test]
    fn constructor_ends_at_the_description() {
        for line in ["---@constructor", "---@constructor -- sets up the state", "---@constructor # sets up the state"] {
            let block = parse(&[line]);
            assert!(block.constructor && block.constructor_methods.is_empty(), "{line:?}");
        }
        for line in ["---@constructor Init", "---@constructor Init -- the setup method"] {
            let block = parse(&[line]);
            assert!(!block.constructor, "{line:?}");
            assert_eq!(block.constructor_methods, ["Init"], "{line:?}");
        }
    }

    #[test]
    fn accessor_ends_at_the_description() {
        for (line, accessor) in [
            ("---@accessor __private private -- internal methods", Some(Visibility::Private)),
            ("---@accessor __private private the internal methods", Some(Visibility::Private)),
            ("---@accessor __private protected # for subclasses", Some(Visibility::Protected)),
            ("---@accessor __private -- public by default", Some(Visibility::Public)),
            ("---@accessor __private", Some(Visibility::Public)),
            // An unknown visibility isn't taken for a description: the
            // accessor is dropped, as it always was.
            ("---@accessor __private privat", None),
        ] {
            let expected: Vec<_> = accessor.into_iter().map(|v| ("__private".to_string(), v)).collect();
            assert_eq!(parse(&[line]).accessors, expected, "{line:?}");
        }
    }

    #[test]
    fn defclass_ends_at_the_description() {
        for (line, name, parent) in [
            ("---@defclass T : AceAddon -- the addon", Some("T"), Some("AceAddon")),
            ("---@defclass T:AceAddon the addon", Some("T"), Some("AceAddon")),
            ("---@defclass T -- the class: see the guide", Some("T"), None),
            ("---@defclass T the class: see the guide", Some("T"), None),
            ("---@defclass -- no name", None, None),
        ] {
            let block = parse(&[line]);
            assert_eq!(block.defclass.as_deref(), name, "{line:?}");
            assert_eq!(block.defclass_parent.as_deref(), parent, "{line:?}");
        }
    }

    #[test]
    fn name_lists_end_at_the_description() {
        for line in [
            "---@correlated low, high -- set together",
            "---@correlated low, high the bounds, both or neither",
            "---@correlated low,high # set together",
        ] {
            assert_eq!(parse(&[line]).correlated_groups, [["low", "high"]], "{line:?}");
        }
        assert!(parse(&["---@correlated low -- only one"]).correlated_groups.is_empty());
        for (line, mask) in [
            ("---@flavor-narrows retail -- retail only", crate::flavor::FLAVOR_RETAIL),
            ("---@flavor-narrows retail, classic the modern clients", crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_CLASSIC),
            ("---@flavor-narrows retail, bogus -- strict", 0),
            // A flavor name after the list is a missing comma, not a description.
            ("---@flavor-narrows retail classic", 0),
            ("---@flavor-narrows retail, classic classic_era, forever", 0),
        ] {
            assert_eq!(parse(&[line]).flavor_guard, mask, "{line:?}");
        }
    }

    #[test]
    fn event_ends_at_the_description() {
        // A `fun` payload's return ends at the next entry's comma.
        let block = parse(&["---@event Noted \"NOTED\" -> onDone: fun(): boolean, id: number"]);
        let [(_, params, _)] = &block.event_batch_entries[..] else { panic!("{:?}", block.event_batch_entries) };
        let params: Vec<_> = params.iter().map(|p| (p.name.as_str(), p.type_name.as_str())).collect();
        assert_eq!(params, [("onDone", "fun(): boolean"), ("id", "number")]);

        let block = parse(&["---@event Noted \"NOTED\" -> count: number, label?: string -- the payload"]);
        assert_eq!(block.event_type.as_deref(), Some("Noted"));
        let [(name, params, _)] = &block.event_batch_entries[..] else { panic!("{:?}", block.event_batch_entries) };
        assert_eq!(name, "NOTED");
        let params: Vec<_> = params.iter().map(|p| (p.name.as_str(), p.type_name.as_str(), p.nilable)).collect();
        assert_eq!(params, [("count", "number", false), ("label", "string", true)]);

        // A batch header with a description, its `---|` entries after it.
        let block = parse(&["---@event Batch -- declared below", "---| \"ONE\" -> id: number -- the id"]);
        assert_eq!((block.event_type.as_deref(), block.event_name.as_deref()), (Some("Batch"), None));
        let [(name, params, _)] = &block.event_batch_entries[..] else { panic!("{:?}", block.event_batch_entries) };
        assert_eq!(name, "ONE");
        assert_eq!(params.iter().map(|p| p.type_name.as_str()).collect::<Vec<_>>(), ["number"]);

        // A bare (unquoted) event name keeps only its first word.
        let block = parse(&["---@event Noted NOTED_BARE the event"]);
        assert_eq!(block.event_name.as_deref(), Some("NOTED_BARE"));
    }
}
