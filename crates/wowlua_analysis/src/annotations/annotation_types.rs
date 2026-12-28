use super::{AnnotationType, ParamInfo, TuplePosition};
use crate::collections::HashMap;
use crate::types::{TableIndex, ValueType};

/// Collect the string-literal values embedded in an annotation type, unquoted
/// (`"player"` → `player`). Used to preserve completion suggestions for "open"
/// string-enum aliases — `@alias UnitToken string` followed by `---|"player"`
/// continuation lines — whose resolved `ValueType` collapses `string | "literal"`
/// down to bare `string` (see [`ValueType::make_union`](crate::types::ValueType::make_union)),
/// which is correct for assignability but discards the completion values.
pub fn collect_annotation_string_literals(at: &AnnotationType, out: &mut Vec<String>) {
    match at {
        AnnotationType::Simple(name) => {
            if (name.starts_with('"') && name.ends_with('"'))
                || (name.starts_with('\'') && name.ends_with('\''))
            {
                out.push(name.trim_matches(|c| c == '"' || c == '\'').to_string());
            }
        }
        AnnotationType::Union(parts) => {
            for p in parts {
                collect_annotation_string_literals(p, out);
            }
        }
        AnnotationType::NonNil(inner) => collect_annotation_string_literals(inner, out),
        _ => {}
    }
}

/// A two-member `T | nil` union, which formats as the `T?` shorthand.
fn is_optional_shorthand(types: &[AnnotationType]) -> bool {
    types.len() == 2
        && types.iter().any(|t| matches!(t, AnnotationType::Simple(s) if s == "nil"))
        && types.iter().any(|t| !matches!(t, AnnotationType::Simple(s) if s == "nil"))
}

pub fn format_annotation_type(at: &AnnotationType) -> String {
    match at {
        AnnotationType::Simple(s) => s.clone(),
        AnnotationType::Array(inner) => {
            let element = format_annotation_type(inner);
            // Unparenthesized, `A & B[]` reads back as `A & (B[])`.
            let needs_parens = match inner.as_ref() {
                AnnotationType::Union(types) => !is_optional_shorthand(types),
                AnnotationType::Intersection(_) | AnnotationType::Fun(..) => true,
                _ => false,
            };
            if needs_parens { format!("({element})[]") } else { format!("{element}[]") }
        }
        AnnotationType::Union(types) if is_optional_shorthand(types) => {
            let other = types.iter()
                .find(|t| !matches!(t, AnnotationType::Simple(s) if s == "nil"))
                .unwrap();
            let formatted = format_annotation_type(other);
            if matches!(other, AnnotationType::Fun(..)) {
                format!("({})?", formatted)
            } else {
                format!("{}?", formatted)
            }
        }
        AnnotationType::Union(types) => types.iter()
            .map(format_annotation_type)
            .collect::<Vec<_>>()
            .join(" | "),
        AnnotationType::Parameterized(name, params) => {
            let params_str = params.iter()
                .map(format_annotation_type)
                .collect::<Vec<_>>()
                .join(", ");
            format!("{}<{}>", name, params_str)
        }
        AnnotationType::Backtick(inner) => format_annotation_type(inner),
        AnnotationType::NonNil(inner) => format!("{}!", format_annotation_type(inner)),
        AnnotationType::Intersection(types) => {
            let formatted = types.iter()
                .map(format_annotation_type)
                .collect::<Vec<_>>()
                .join(" & ");
            // Single-element intersection from `& ...M` syntax — preserve the
            // leading `&` so it round-trips correctly.
            if types.len() == 1 && matches!(&types[0], AnnotationType::VarArgs(_)) {
                format!("& {}", formatted)
            } else {
                formatted
            }
        }
        AnnotationType::Fun(params, returns, is_vararg) => {
            let mut args: Vec<String> = params.iter().map(|p| {
                let suffix = if p.optional { "?" } else { "" };
                format!("{}{}: {}", p.name, suffix, format_annotation_type(&p.typ))
            }).collect();
            // A typed vararg (`...: T`) is among the params already.
            if *is_vararg && !params.iter().any(|p| p.name == "...") { args.push("...".to_string()); }
            let ret_str = if returns.is_empty() {
                String::new()
            } else {
                format!(": {}", returns.iter().map(format_annotation_type).collect::<Vec<_>>().join(", "))
            };
            format!("fun({}){}", args.join(", "), ret_str)
        }
        AnnotationType::TableLiteral(fields) => {
            let parts: Vec<String> = fields.iter().map(|(name, typ)| {
                format!("{}: {}", name, format_annotation_type(typ))
            }).collect();
            format!("{{{}}}", parts.join(", "))
        }
        AnnotationType::VarArgs(inner) => {
            format!("...{}", format_annotation_type(inner))
        }
        AnnotationType::IndexedAccess(base, key) => {
            format!("{}[{}]", base, format_annotation_type(key))
        }
        AnnotationType::KeyOf(target) => format!("keyof {}", target),
        AnnotationType::Tuple(positions, description) => {
            let parts: Vec<String> = positions.iter().map(|p| {
                match &p.name {
                    Some(n) => format!("{} {}", format_annotation_type(&p.typ), n),
                    None => format_annotation_type(&p.typ),
                }
            }).collect();
            match description {
                Some(d) => format!("({}) {}", parts.join(", "), d),
                None => format!("({})", parts.join(", ")),
            }
        }
    }
}

/// The parameterized aliases and map classes (`Name<args>`) a resolver is
/// instantiating, innermost last. An instantiation inside its own expansion
/// (`---@alias Node<T> {next: Node<T>?}`), or nested [`Self::MAX_DEPTH`] deep
/// (`---@alias Grow<T> fun(g: Grow<T[]>)`), is not expanded again: the resolver
/// gives it its shallow type.
#[derive(Default)]
pub struct Instantiations {
    entered: Vec<(String, Vec<AnnotationType>)>,
    /// How many types the resolver is inside of: past none, `Class<args>` is part of
    /// another type and stands for the class with its args (`TableInfo::instance_of`).
    pub nesting: usize,
    /// The tables made for those, by class: one for each distinct list of args.
    pub instances: HashMap<TableIndex, Vec<(Vec<ValueType>, TableIndex)>>,
}

impl Instantiations {
    const MAX_DEPTH: usize = 8;

    /// Records `base<args>` as being instantiated; `false` when it may not be.
    /// Every `true` must be paired with an [`Self::exit`].
    pub fn enter(&mut self, base: &str, args: &[AnnotationType]) -> bool {
        if self.entered.len() >= Self::MAX_DEPTH || self.entered.iter().any(|(b, a)| b == base && a == args) {
            return false;
        }
        self.entered.push((base.to_string(), args.to_vec()));
        true
    }

    pub fn exit(&mut self) {
        self.entered.pop();
    }

    /// The table standing for `class<args>`, if one was made.
    pub fn instance(&self, class: TableIndex, args: &[ValueType]) -> Option<TableIndex> {
        self.instances.get(&class)?.iter().find(|(held, _)| held == args).map(|(_, idx)| *idx)
    }
}

pub fn substitute_alias_type_params(
    body: &AnnotationType,
    type_params: &[String],
    args: &[AnnotationType],
) -> AnnotationType {
    match body {
        AnnotationType::Simple(name) => {
            if let Some(pos) = type_params.iter().position(|p| p == name) {
                args[pos].clone()
            } else {
                body.clone()
            }
        }
        AnnotationType::Union(parts) => {
            AnnotationType::Union(parts.iter().map(|p| substitute_alias_type_params(p, type_params, args)).collect())
        }
        AnnotationType::Array(inner) => {
            AnnotationType::Array(Box::new(substitute_alias_type_params(inner, type_params, args)))
        }
        AnnotationType::Parameterized(base, pargs) => {
            AnnotationType::Parameterized(
                base.clone(),
                pargs.iter().map(|a| substitute_alias_type_params(a, type_params, args)).collect(),
            )
        }
        AnnotationType::Fun(params, returns, is_vararg) => {
            let new_params = params.iter().map(|p| ParamInfo {
                name: p.name.clone(),
                typ: substitute_alias_type_params(&p.typ, type_params, args),
                optional: p.optional,
                description: p.description.clone(),
            }).collect();
            let new_returns = returns.iter().map(|r| substitute_alias_type_params(r, type_params, args)).collect();
            AnnotationType::Fun(new_params, new_returns, *is_vararg)
        }
        AnnotationType::NonNil(inner) => {
            AnnotationType::NonNil(Box::new(substitute_alias_type_params(inner, type_params, args)))
        }
        AnnotationType::Intersection(parts) => {
            AnnotationType::Intersection(parts.iter().map(|p| substitute_alias_type_params(p, type_params, args)).collect())
        }
        AnnotationType::TableLiteral(fields) => {
            AnnotationType::TableLiteral(fields.iter().map(|(n, t)| {
                (n.clone(), substitute_alias_type_params(t, type_params, args))
            }).collect())
        }
        AnnotationType::Backtick(inner) => {
            AnnotationType::Backtick(Box::new(substitute_alias_type_params(inner, type_params, args)))
        }
        AnnotationType::VarArgs(inner) => {
            AnnotationType::VarArgs(Box::new(substitute_alias_type_params(inner, type_params, args)))
        }
        AnnotationType::IndexedAccess(base, key) => {
            let substituted_base = type_params.iter().zip(args.iter())
                .find(|(p, _)| *p == base)
                .and_then(|(_, arg)| if let AnnotationType::Simple(name) = arg { Some(name.clone()) } else { None })
                .unwrap_or_else(|| base.clone());
            AnnotationType::IndexedAccess(
                substituted_base,
                Box::new(substitute_alias_type_params(key, type_params, args)),
            )
        }
        AnnotationType::KeyOf(target) => {
            // Substitute the target if it names an alias type param (`keyof T`);
            // otherwise (`keyof self`, `keyof ClassName`) leave it unchanged.
            let substituted = type_params.iter().zip(args.iter())
                .find(|(p, _)| *p == target)
                .and_then(|(_, arg)| if let AnnotationType::Simple(name) = arg { Some(name.clone()) } else { None })
                .unwrap_or_else(|| target.clone());
            AnnotationType::KeyOf(substituted)
        }
        AnnotationType::Tuple(positions, description) => {
            AnnotationType::Tuple(
                positions.iter().map(|p| TuplePosition {
                    typ: substitute_alias_type_params(&p.typ, type_params, args),
                    name: p.name.clone(),
                }).collect(),
                description.clone(),
            )
        }
    }
}

/// Replace every `self` type name in `at` with `class_type` — the class a
/// `@field` belongs to (LuaLS parity). `keyof self` is left alone: it resolves
/// against the call receiver.
pub fn substitute_self_type(at: &AnnotationType, class_type: &AnnotationType) -> AnnotationType {
    let sub = |t: &AnnotationType| substitute_self_type(t, class_type);
    match at {
        AnnotationType::Simple(name) if name == "self" => class_type.clone(),
        AnnotationType::Simple(_) | AnnotationType::KeyOf(_) => at.clone(),
        AnnotationType::Union(parts) => AnnotationType::Union(parts.iter().map(sub).collect()),
        AnnotationType::Intersection(parts) => AnnotationType::Intersection(parts.iter().map(sub).collect()),
        AnnotationType::Array(inner) => AnnotationType::Array(Box::new(sub(inner))),
        AnnotationType::NonNil(inner) => AnnotationType::NonNil(Box::new(sub(inner))),
        AnnotationType::Backtick(inner) => AnnotationType::Backtick(Box::new(sub(inner))),
        AnnotationType::VarArgs(inner) => AnnotationType::VarArgs(Box::new(sub(inner))),
        AnnotationType::Parameterized(base, args) => AnnotationType::Parameterized(base.clone(), args.iter().map(sub).collect()),
        AnnotationType::IndexedAccess(base, key) => {
            // The base is a bare name, so a generic class drops its type args here.
            let base = match class_type {
                AnnotationType::Simple(name) | AnnotationType::Parameterized(name, _) if base == "self" => name.clone(),
                _ => base.clone(),
            };
            AnnotationType::IndexedAccess(base, Box::new(sub(key)))
        }
        AnnotationType::Fun(params, returns, is_vararg) => AnnotationType::Fun(
            params.iter().map(|p| ParamInfo { typ: sub(&p.typ), ..p.clone() }).collect(),
            returns.iter().map(sub).collect(),
            *is_vararg,
        ),
        AnnotationType::TableLiteral(fields) => {
            AnnotationType::TableLiteral(fields.iter().map(|(n, t)| (n.clone(), sub(t))).collect())
        }
        AnnotationType::Tuple(positions, description) => AnnotationType::Tuple(
            positions.iter().map(|p| TuplePosition { typ: sub(&p.typ), name: p.name.clone() }).collect(),
            description.clone(),
        ),
    }
}

/// Whether `at` is a `params<F>` / `returns<F>` projection of one of `generics`.
/// Until a call site binds `F` it has no type: the annotation resolvers give it
/// an `any` placeholder, except in a union, whose other members a call site keeps
/// beside the projected types (`match_projection`).
pub fn is_generic_projection(at: &AnnotationType, generics: &[(String, Option<String>)]) -> bool {
    matches!(at, AnnotationType::Parameterized(base, args)
        if (base == "params" || base == "returns")
            && args.len() == 1
            && matches!(&args[0], AnnotationType::Simple(n) if generics.iter().any(|(g, _)| g == n)))
}

/// Whether the `params<F>`/`returns<F>` members of the union `parts` give way to
/// its other members, which their `any` placeholder ([`is_generic_projection`])
/// would swallow: they do when one of those is a type other than `nil`.
pub fn union_drops_projections(parts: &[AnnotationType], generics: &[(String, Option<String>)]) -> bool {
    parts.iter().any(|p| !is_generic_projection(p, generics) && !matches!(p, AnnotationType::Simple(s) if s == "nil"))
}

pub fn match_projection(
    at: &AnnotationType,
    generic_names: &[String],
) -> Option<crate::types::ProjectionKind> {
    if let AnnotationType::Parameterized(base, args) = at {
        if args.is_empty() || args.len() > 2 { return None; }
        let name = match &args[0] {
            AnnotationType::Simple(n) if generic_names.iter().any(|g| g == n) => n.clone(),
            _ => return None,
        };
        return match base.as_str() {
            "params" if args.len() == 1 => Some(crate::types::ProjectionKind::Params(name)),
            "returns" => {
                let offset_param = if args.len() == 2 {
                    // Second arg is a parameter name (not a generic), accept any Simple name
                    match &args[1] {
                        AnnotationType::Simple(n) => Some(n.clone()),
                        _ => return None,
                    }
                } else {
                    None
                };
                Some(crate::types::ProjectionKind::Return(name, offset_param))
            }
            _ => None,
        };
    }
    // Check inside unions: `string | returns<F>` should detect the projection.
    // The non-projection members remain in the resolved annotation type and
    // get unioned with the projected type at call sites.
    if let AnnotationType::Union(parts) = at {
        for part in parts {
            if let Some(proj) = match_projection(part, generic_names) {
                return Some(proj);
            }
        }
    }
    None
}

/// Detect `params<EventType>` on a vararg annotation where EventType is NOT a
/// generic but matches a sibling parameter's type. `arg_types` is the annotation of
/// each argument the function takes (`Function::param_annotations`), including `self`
/// and unannotated ones, so the returned `(event_type_name, arg_index)` indexes
/// `Function::args`.
pub fn detect_event_params(
    vararg_type: &AnnotationType,
    arg_types: &[AnnotationType],
    generic_names: &[impl AsRef<str>],
) -> Option<(String, usize)> {
    if let AnnotationType::Parameterized(base, args) = vararg_type
        && base == "params" && args.len() == 1
        && let AnnotationType::Simple(name) = &args[0]
        && !generic_names.iter().any(|g| g.as_ref() == name)
    {
        let idx = arg_types.iter()
            .position(|t| matches!(t, AnnotationType::Simple(n) if n == name))?;
        return Some((name.clone(), idx));
    }
    None
}

/// Detect event_params from a `params<T>` projection where T is a generic whose
/// constraint names a registered event type. Returns `(constraint_name, arg_index)`,
/// `arg_types` and the index being as in [`detect_event_params`].
pub fn detect_event_params_from_generic(
    proj: &crate::types::ProjectionKind,
    generics: &[(String, Option<String>)],
    arg_types: &[AnnotationType],
    event_types: &crate::collections::HashMap<String, crate::collections::HashMap<String, crate::pre_globals::EventPayload>>,
) -> Option<(String, usize)> {
    let crate::types::ProjectionKind::Params(gen_name) = proj else { return None };
    let constraint = generics.iter()
        .find(|(n, _)| n == gen_name)
        .and_then(|(_, c)| c.as_ref())?;
    if !event_types.contains_key(constraint) { return None; }
    let arg_idx = arg_types.iter()
        .position(|t| matches!(t, AnnotationType::Simple(n) if n == gen_name))?;
    Some((constraint.clone(), arg_idx))
}

/// The deepest an annotation type nests (`fun(a: fun(b: ...))`,
/// `table<K, table<K, ...>>`, `T[][]...`, `T??...`): each step through the type
/// parser is a level. Every walk over the parsed type and the `ValueType` built
/// from it recurses about this deep, so the cap keeps those walks small;
/// hand-written types stay within a handful of levels. A type nested past it
/// reads as `any` from that level down, and `malformed-annotation` reports it
/// (`type_exceeds_depth_limit`).
pub const MAX_TYPE_DEPTH: u32 = 64;

/// How deep the type parser is, and whether it went past [`MAX_TYPE_DEPTH`].
#[derive(Default)]
struct TypeDepth {
    level: u32,
    exceeded: bool,
}

pub fn parse_type(s: &str) -> AnnotationType {
    parse_type_at(s, &mut TypeDepth::default())
}

/// Whether the type `s` nests deeper than [`MAX_TYPE_DEPTH`].
pub fn type_exceeds_depth_limit(s: &str) -> bool {
    let mut nesting = TypeDepth::default();
    parse_type_at(s, &mut nesting);
    nesting.exceeded
}

fn parse_type_at(s: &str, nesting: &mut TypeDepth) -> AnnotationType {
    if nesting.level >= MAX_TYPE_DEPTH {
        nesting.exceeded = true;
        return AnnotationType::Simple("any".to_string());
    }
    nesting.level += 1;
    let parsed = crate::syntax::stack::ensure_sufficient_stack(|| parse_type_body(s, nesting));
    nesting.level -= 1;
    parsed
}

fn parse_type_body(s: &str, nesting: &mut TypeDepth) -> AnnotationType {
    let s = s.trim();
    if s.is_empty() { return AnnotationType::Simple(s.to_string()); }
    if s.len() >= 2 && s.starts_with('`') && s.ends_with('`') {
        return AnnotationType::Backtick(Box::new(parse_type_at(&s[1..s.len()-1], nesting)));
    }
    // `& ...M` — intersection-of-varargs: a single value that is the intersection
    // of all types collected by the variadic generic `...M`.  Parses as
    // `Intersection([VarArgs(M)])` so the VarArgs expands inside the intersection
    // during generic substitution, just like `T & ...M`.
    if let Some(rest) = s.strip_prefix('&') {
        let rest = rest.trim();
        if rest.starts_with("...") {
            let inner = parse_type_at(rest, nesting);
            return AnnotationType::Intersection(vec![inner]);
        }
    }
    // Handle `...` prefix before `!`/`?` suffixes so that `...T?` parses as
    // `VarArgs(T?)` rather than `Union(VarArgs(T), nil)`.  This keeps the
    // outer node as `VarArgs`, which is required for `has_vararg_return` detection.
    if let Some(inner) = s.strip_prefix("...") {
        let inner_type = if inner.is_empty() {
            AnnotationType::Simple("any".to_string())
        } else {
            parse_type_at(inner, nesting)
        };
        return AnnotationType::VarArgs(Box::new(inner_type));
    }
    // Leading-`?` optional shorthand (`?number`). Some authors write the optional
    // marker as a prefix on the type rather than the canonical suffix (`number?`).
    // The form is unambiguous (no type legitimately starts with `?`), so accept it
    // leniently and treat `?T` as `T | nil`, matching the suffix form.
    if let Some(rest) = s.strip_prefix('?') {
        let rest = rest.trim();
        let base = if rest.is_empty() {
            AnnotationType::Simple("any".to_string())
        } else {
            parse_type_at(rest, nesting)
        };
        return AnnotationType::Union(vec![base, AnnotationType::Simple("nil".to_string())]);
    }
    if let Some(without_bang) = s.strip_suffix('!') {
        let mut depth = 0usize;
        let is_fun_type = without_bang.starts_with("fun(") || without_bang.starts_with("async fun(");
        let mut found_return_colon = false;
        for c in without_bang.chars() {
            match c {
                '<' | '(' => depth += 1,
                '>' | ')' => depth = depth.saturating_sub(1),
                ':' if depth == 0 && is_fun_type => found_return_colon = true,
                _ => {}
            }
        }
        if depth == 0 && !found_return_colon {
            let base_type = parse_type_at(without_bang, nesting);
            return AnnotationType::NonNil(Box::new(base_type));
        }
    }
    if let Some(without_q) = s.strip_suffix('?') {
        let mut depth = 0usize;
        let is_fun_type = without_q.starts_with("fun(") || without_q.starts_with("async fun(");
        let mut found_return_colon = false;
        for c in without_q.chars() {
            match c {
                '<' | '(' => depth += 1,
                '>' | ')' => depth = depth.saturating_sub(1),
                ':' if depth == 0 && is_fun_type => found_return_colon = true,
                _ => {}
            }
        }
        if depth == 0 && !found_return_colon {
            let base_type = if without_q.is_empty() {
                AnnotationType::Simple("any".to_string())
            } else {
                parse_type_at(without_q, nesting)
            };
            return AnnotationType::Union(vec![base_type, AnnotationType::Simple("nil".to_string())]);
        }
    }
    let union_parts = split_at_top_level(s, '|');
    if union_parts.len() > 1 {
        let parts: Vec<AnnotationType> = union_parts.iter().map(|p| parse_type_at(p.trim(), nesting)).collect();
        return AnnotationType::Union(parts);
    }
    let intersection_parts = split_at_top_level(s, '&');
    if intersection_parts.len() > 1 {
        let parts: Vec<AnnotationType> = intersection_parts.iter().map(|p| parse_type_at(p.trim(), nesting)).collect();
        return AnnotationType::Intersection(parts);
    }
    // `keyof X` — checked after `|`/`&` splits so `FrameEvent & keyof self` parses
    // as an intersection whose second member is `KeyOf("self")`. The target is a
    // single token (`self`, a class name, or a generic name).
    if let Some(target) = s.strip_prefix("keyof ") {
        let target = target.trim();
        if !target.is_empty() {
            return AnnotationType::KeyOf(target.to_string());
        }
    }
    if s.starts_with('(') {
        let mut depth = 0i32;
        let mut close = None;
        for (i, c) in s.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => { depth -= 1; if depth == 0 { close = Some(i); break; } }
                _ => {}
            }
        }
        if close == Some(s.len() - 1) {
            let inner = &s[1..s.len() - 1];
            let parts = split_at_top_level(inner, ',');
            if parts.len() > 1 {
                return AnnotationType::Tuple(parse_tuple_positions(&parts, nesting), None);
            }
            return parse_type_at(inner, nesting);
        }
    }
    let fun_str = s.strip_prefix("async ").unwrap_or(s);
    if fun_str.starts_with("fun(")
        && let Some(sig) = parse_overload_at(fun_str, nesting) {
            return AnnotationType::Fun(sig.params, sig.returns, sig.is_vararg);
        }
    // `[T1, T2, ...]` — LuaLS fixed-shape tuple syntax. Lower to a table literal
    // with integer-literal keys (`{ [1]: T1, [2]: T2 }`), reusing the existing
    // table-literal materialization, field access, and type-name validation
    // rather than introducing a dedicated tuple value type.
    if s.starts_with('[') && s.ends_with(']')
        && let Some(close) = find_matching_bracket(s)
        && close == s.len() - 1
    {
        let inner = s[1..s.len() - 1].trim();
        if inner.is_empty() {
            return AnnotationType::Simple("table".to_string());
        }
        let fields: Vec<(String, AnnotationType)> = split_at_top_level(inner, ',')
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .enumerate()
            .map(|(i, p)| (format!("[{}]", i + 1), parse_type_at(p, nesting)))
            .collect();
        if fields.is_empty() {
            return AnnotationType::Simple("table".to_string());
        }
        return AnnotationType::TableLiteral(fields);
    }
    if s.ends_with(']') && !s.starts_with('[') {
        // Find matching '[' at top level (not inside <>, (), {})
        let bytes = s.as_bytes();
        let mut depth = 0i32;
        let mut bracket_start = None;
        for i in (0..bytes.len() - 1).rev() {
            match bytes[i] {
                b'>' | b')' | b'}' | b']' => depth += 1,
                b'<' | b'(' | b'{' => depth -= 1,
                b'[' => { if depth == 0 { bracket_start = Some(i); break; } depth -= 1; }
                _ => {}
            }
        }
        if let Some(bstart) = bracket_start {
            let base_str = s[..bstart].trim();
            let inner = s[bstart + 1..s.len() - 1].trim();
            if inner.is_empty() {
                // T[] — array type
                let base = parse_type_at(base_str, nesting);
                return AnnotationType::Array(Box::new(base));
            } else if !base_str.is_empty()
                && base_str.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                // T[K] — indexed access type (base must be a simple identifier)
                let key = parse_type_at(inner, nesting);
                return AnnotationType::IndexedAccess(base_str.to_string(), Box::new(key));
            }
        }
    }
    if s.ends_with('>')
        && let Some(lt_pos) = s.find('<') {
            let base = s[..lt_pos].trim();
            let args_str = &s[lt_pos+1..s.len()-1];
            let args = split_at_top_level(args_str, ',');
            let arg_types: Vec<AnnotationType> = args.iter().map(|a| parse_type_at(a.trim(), nesting)).collect();
            return AnnotationType::Parameterized(base.to_string(), arg_types);
        }
    if s.starts_with('{') && s.ends_with('}') {
        let inner = s[1..s.len()-1].trim();
        if inner.is_empty() {
            return AnnotationType::Simple("table".to_string());
        }
        let field_parts = split_at_top_level(inner, ',');
        let mut fields = Vec::new();
        let mut indexed_key: Option<(AnnotationType, AnnotationType)> = None;
        for part in &field_parts {
            let part = part.trim();
            if part.is_empty() { continue; }
            if part.starts_with('[')
                && let Some(bracket_end) = find_matching_bracket(part)
            {
                let after = part[bracket_end+1..].trim();
                if let Some(rest) = after.strip_prefix(':') {
                    let key_str = part[1..bracket_end].trim();
                    let val_str = rest.trim();
                    if !key_str.is_empty() && !val_str.is_empty() {
                        // Integer literal keys like [1], [2] → named fields "[1]", "[2]"
                        // matching extract_bracket_literal_key format for bracket access.
                        if key_str.bytes().all(|b| b.is_ascii_digit()) {
                            let field_name = format!("[{}]", key_str);
                            let field_type = parse_type_at(val_str, nesting);
                            fields.push((field_name, field_type));
                        } else if indexed_key.is_none() {
                            indexed_key = Some((parse_type_at(key_str, nesting), parse_type_at(val_str, nesting)));
                        }
                    }
                    continue;
                }
            }
            if let Some(colon_pos) = part.find(':') {
                let name = part[..colon_pos].trim();
                let type_str = part[colon_pos+1..].trim();
                let (name, optional) = if let Some(stripped) = name.strip_suffix('?') {
                    (stripped, true)
                } else {
                    (name, false)
                };
                if !name.is_empty() && !type_str.is_empty() {
                    let mut field_type = parse_type_at(type_str, nesting);
                    if optional {
                        field_type = AnnotationType::Union(vec![field_type, AnnotationType::Simple("nil".to_string())]);
                    }
                    fields.push((name.to_string(), field_type));
                }
            }
        }
        match (indexed_key, fields.is_empty()) {
            (Some((k, v)), true) => {
                return AnnotationType::Parameterized("table".to_string(), vec![k, v]);
            }
            (Some((k, v)), false) => {
                return AnnotationType::Intersection(vec![
                    AnnotationType::Parameterized("table".to_string(), vec![k, v]),
                    AnnotationType::TableLiteral(fields),
                ]);
            }
            (None, false) => {
                return AnnotationType::TableLiteral(fields);
            }
            (None, true) => {
                return AnnotationType::Simple("table".to_string());
            }
        }
    }
    if let Some(inner) = s.strip_prefix("...")
        && !inner.is_empty() {
            return parse_type_at(inner, nesting);
        }
    AnnotationType::Simple(s.to_string())
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OverloadSig {
    pub params: Vec<ParamInfo>,
    pub returns: Vec<AnnotationType>,
    pub is_vararg: bool,
    pub is_return_only: bool,
}

pub fn parse_overload(s: &str) -> Option<OverloadSig> {
    parse_overload_at(s, &mut TypeDepth::default())
}

fn parse_overload_at(s: &str, nesting: &mut TypeDepth) -> Option<OverloadSig> {
    let s = s.trim();
    let rest = s.strip_prefix("fun(")?;
    let mut depth = 1u32;
    let mut close = None;
    for (i, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => { depth -= 1; if depth == 0 { close = Some(i); break; } }
            _ => {}
        }
    }
    let close = close?;
    let params_str = &rest[..close];
    let after_paren = rest[close + 1..].trim();

    let mut params = Vec::new();
    let mut is_vararg = false;
    if !params_str.is_empty() {
        for part in split_params(params_str) {
            let part = part.trim();
            if part == "..." {
                is_vararg = true;
                continue;
            }
            if let Some(vararg_type_str) = part.strip_prefix("...:").or_else(|| part.strip_prefix("...")) {
                is_vararg = true;
                let vararg_type_str = vararg_type_str.trim();
                if !vararg_type_str.is_empty() {
                    let ann_type = parse_type_at(vararg_type_str, nesting);
                    params.push(ParamInfo { name: "...".to_string(), typ: ann_type, optional: false, description: None });
                }
                continue;
            }
            if let Some((name, type_str)) = part.split_once(':') {
                let trimmed = name.trim();
                let optional = trimmed.ends_with('?');
                let name = trimmed.trim_end_matches('?').to_string();
                let ann_type = parse_type_at(type_str.trim(), nesting);
                params.push(ParamInfo { name, typ: ann_type, optional, description: None });
            } else {
                let optional = part.ends_with('?');
                params.push(ParamInfo {
                    name: part.trim_end_matches('?').to_string(),
                    typ: AnnotationType::Simple("any".to_string()),
                    optional,
                    description: None,
                });
            }
        }
    }

    let returns = if let Some(ret_str) = after_paren.strip_prefix(':') {
        let ret_str = ret_str.trim();
        if ret_str.is_empty() { Vec::new() }
        else {
            split_params(ret_str).iter().map(|r| {
                let r = r.trim();
                match r.strip_suffix("...").filter(|ty| ty.ends_with(char::is_whitespace)) {
                    Some(ty) => mark_variadic(parse_type_at(ty, nesting), "..."),
                    None => parse_type_at(r, nesting),
                }
            }).collect()
        }
    } else { Vec::new() };

    Some(OverloadSig { params, returns, is_vararg, is_return_only: false })
}

fn parse_tuple_positions(parts: &[&str], nesting: &mut TypeDepth) -> Vec<TuplePosition> {
    parts.iter().filter_map(|part| {
        let part = part.trim();
        if part.is_empty() { return None; }
        let type_text = extract_type_prefix(part);
        let trailing = part[type_text.len()..].trim();
        let name = extract_trailing_ident(trailing);
        Some(TuplePosition { typ: mark_variadic(parse_type_at(type_text, nesting), trailing), name })
    }).collect()
}

/// `ty`, a return type, as a variadic one if a `...` begins what follows it: the
/// LuaLS spelling `T ...` of `...T`.
fn mark_variadic(ty: AnnotationType, trailing: &str) -> AnnotationType {
    if trailing.starts_with("...") && !matches!(ty, AnnotationType::VarArgs(_)) {
        AnnotationType::VarArgs(Box::new(ty))
    } else {
        ty
    }
}

/// A single parsed `@return` value: `(type, optional name, optional description)`.
pub type ReturnEntry = (AnnotationType, Option<String>, Option<String>);

/// Parse a LuaLS comma-separated multi-return `@return` line into one entry per
/// return value: `@return T1, T2` or `@return T1 name1, T2 name2` (with an
/// optional trailing `# description` or free-text description on the final
/// entry). Returns `None` when the line is a *single* return — i.e. the first
/// `<type> [name]` is not immediately followed by a top-level comma — so the
/// caller falls back to `parse_return_line` for the richer single-return forms
/// (parenthesized tuples, tuple-unions, and `built`).
///
/// The parse is left-to-right, matching LuaLS: after each `<type> [name]` the
/// type list continues only when the very next non-space char is a comma.
/// This keeps a single return whose description happens to contain a comma
/// (`@return number red Red color, from 0 to 1`) as one return rather than
/// splitting the description into a bogus second return type.
///
/// Each entry is `(type, optional name, optional description)`; only the final
/// entry can carry a description.
pub fn parse_multi_return_line(s: &str) -> Option<Vec<ReturnEntry>> {
    let mut entries: Vec<ReturnEntry> = Vec::new();
    let mut rem = s.trim();
    loop {
        let type_only = extract_type_prefix(rem);
        if type_only.trim().is_empty() { return None; }
        let after_type = rem[type_only.len()..].trim_start();
        let typ = mark_variadic(parse_type(type_only.trim()), after_type);
        let (name, after_name) = split_leading_identifier(after_type.strip_prefix("...").unwrap_or(after_type).trim_start());
        let after_name = after_name.trim_start();
        if let Some(next) = after_name.strip_prefix(',') {
            entries.push((typ, name, None));
            rem = next.trim_start();
            continue;
        }
        // Final segment: trailing text after the optional name is the description.
        let desc = trailing_description(after_name);
        entries.push((typ, name, desc));
        break;
    }
    if entries.len() >= 2 { Some(entries) } else { None }
}

/// Split off a leading bare identifier (a return/param name like `text` or
/// `minLevel`). Returns `(Some(name), rest)` when `s` starts with an
/// alphanumeric/underscore identifier, else `(None, s)`.
fn split_leading_identifier(s: &str) -> (Option<String>, &str) {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    if bytes.first().is_none_or(|&b| !(b.is_ascii_alphabetic() || b == b'_')) {
        return (None, s);
    }
    let mut end = 0;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    (Some(s[..end].to_string()), &s[end..])
}

pub fn parse_return_line(s: &str, force_tuple: bool) -> (AnnotationType, Option<String>, Option<String>) {
    let s = s.trim();
    if s.starts_with('(') {
        let mut cases: Vec<(Vec<TuplePosition>, Option<String>)> = Vec::new();
        let mut first_trailing: Option<&str> = None;
        let mut rem = s;
        loop {
            if !rem.starts_with('(') { break; }
            let mut depth = 0i32;
            let mut close_idx = None;
            for (i, c) in rem.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => { depth -= 1; if depth == 0 { close_idx = Some(i); break; } }
                    _ => {}
                }
            }
            let Some(end) = close_idx else { break; };
            let inner = &rem[1..end];
            let after = rem[end + 1..].trim_start();
            let parts = split_at_top_level(inner, ',');
            let positions = parse_tuple_positions(&parts, &mut TypeDepth::default());
            let (case_trailing, next_rem) = {
                let mut split = None;
                let bytes = after.as_bytes();
                for (i, &b) in bytes.iter().enumerate() {
                    if b == b'|' {
                        let rest = after[i + 1..].trim_start();
                        if rest.starts_with('(') { split = Some((i, rest)); break; }
                    }
                }
                match split {
                    Some((i, next)) => (after[..i].trim(), Some(next)),
                    None => (after, None),
                }
            };
            if cases.is_empty() { first_trailing = Some(after); }
            let desc = trailing_description(case_trailing);
            cases.push((positions, desc));
            match next_rem {
                Some(next) => rem = next,
                None => break,
            }
        }
        if cases.len() >= 2 {
            let members: Vec<AnnotationType> = cases.into_iter()
                .map(|(p, d)| AnnotationType::Tuple(p, d))
                .collect();
            return (AnnotationType::Union(members), None, None);
        }
        if let Some((positions, desc)) = cases.into_iter().next() {
            let trailing = first_trailing.unwrap_or("").trim();
            let is_tuple = positions.len() > 1
                || (!positions.is_empty() && (force_tuple || trailing.is_empty()));
            if is_tuple {
                return (AnnotationType::Tuple(positions, desc), None, None);
            }
        }
    }
    let (body, description) = split_legacy_desc(s);
    let type_only = extract_type_prefix(body);
    let trailing = body[type_only.len()..].trim();
    // LuaLS-style vararg return: a `...` token *after* the type marks the return
    // variadic. Both the bare `@return string ...` form and the named
    // `@return <type> ... <name>` form (used pervasively by Ketho's vendor
    // annotations, e.g. `@return any|nil ... captured` on `string.find`,
    // `@return number ... spellID`) collapse to `VarArgs(<type>)` so the
    // variadic tail fills the remaining return slots instead of one fixed slot.
    if trailing.starts_with("...") {
        return (AnnotationType::VarArgs(Box::new(parse_type(type_only))), None, description);
    }
    // LuaLS `<type> [name] [# description]`: whatever follows the name (or the
    // type, when there's no name) is the description, with or without the `#`.
    let name = extract_trailing_ident(trailing);
    let rest = match &name {
        Some(n) => &trailing[n.len()..],
        None => trailing,
    };
    let description = description.or_else(|| trailing_description(rest));
    (parse_type(type_only), name, description)
}

pub fn strip_return_description(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut end = s.len();
    for i in 0..bytes.len() {
        match bytes[i] {
            b'<' | b'(' => depth += 1,
            b'>' | b')' => depth = depth.saturating_sub(1),
            b'@' if depth == 0 && i > 0 && bytes[i - 1] == b' ' => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    s[..end].trim_end()
}

/// Find the start of an inline description marker in an annotation type body.
///
/// Always matches an unquoted `#`. When `match_at` is true, also matches a
/// whitespace-preceded `@` (the second LuaCATS description marker).
///
/// `match_at = false` (`find_hash_comment`): used by the `---|` continuation
/// path where an `@`-prefixed tail is a meaningful per-case description that
/// `parse_return_line` captures for tuple-union returns.
///
/// `match_at = true` (`find_inline_description`): used by [`leading_type`],
/// which cuts a `@type`/`@alias`/`@class`/`@cast` body at its marked
/// description before taking the type at its start.
fn find_description_marker(s: &str, match_at: bool) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = s.as_bytes();
    for (i, c) in s.char_indices() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return Some(i),
            '@' if match_at && !in_single && !in_double
                && i > 0 && bytes[i - 1].is_ascii_whitespace() => return Some(i),
            _ => {}
        }
    }
    None
}

pub(super) fn find_hash_comment(s: &str) -> Option<usize> {
    find_description_marker(s, false)
}

/// The description trailing an annotation's type (and name), without its
/// optional LuaCATS `#` / `@` marker (`@param x number # text` → `text`).
pub(super) fn trailing_description(s: &str) -> Option<String> {
    let s = s.trim();
    let s = s.strip_prefix(['#', '@']).unwrap_or(s).trim_start();
    (!s.is_empty()).then(|| s.to_string())
}

pub(super) fn find_inline_description(s: &str) -> Option<usize> {
    find_description_marker(s, true)
}

/// The complete type an annotation body starts with. Whatever follows it is a
/// description, as on `@param`/`@field`/`@return`, whether it starts with `#`,
/// `@`, `--` or nothing: `number FileID`, `number? the time …`,
/// `fun(): table[] -- https://…` and `string # note` all yield their type alone.
/// Empty when the body is only a description (`-- text`, `# text`).
pub fn leading_type(body: &str) -> &str {
    let body = find_inline_description(body).map_or(body, |i| &body[..i]).trim();
    if body.starts_with("--") {
        return "";
    }
    extract_type_prefix(body).trim()
}

/// What follows `part` in `s`, where `part` is a slice of `s` (as
/// [`leading_type`] returns); all of `s` when `part` is empty.
pub(super) fn text_after<'a>(s: &'a str, part: &str) -> &'a str {
    if part.is_empty() { return s; }
    &s[part.as_ptr() as usize - s.as_ptr() as usize + part.len()..]
}

/// The `name[: type]` entries a comma-separated annotation body starts with:
/// the type parameters of `@generic T, K: keyof T` and `@requires T: C`, an
/// `@event` payload's `count: number, name?: string`, the names of
/// `@correlated a, b`. As with `@class` parents, the list ends at the first
/// entry not followed by a comma and the rest of the line is a description:
/// `T -- the element type` and `K: string, V the value` end at `T` and `V`.
/// An entry's type is its [`leading_type`] up to the first top-level comma,
/// which starts the next entry even after a `fun` return
/// (`F: fun(): boolean, R` declares `R`); empty after a bare `:`, `None`
/// without a `:`.
pub fn name_type_list(body: &str) -> Vec<(&str, Option<&str>)> {
    let mut entries = Vec::new();
    let mut rem = body.trim_start();
    while !rem.starts_with("--") {
        let name_end = rem.find(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '#')).unwrap_or(rem.len());
        let name = &rem[..name_end];
        if name.is_empty() { break; }
        let mut after = rem[name_end..].trim_start();
        let ty = after.strip_prefix(':').map(|t| {
            let ty = leading_type(t);
            let ty = first_top_level_comma(ty).map_or(ty, |i| ty[..i].trim_end());
            after = text_after(t, ty);
            ty
        });
        entries.push((name, ty));
        match after.trim_start().strip_prefix(',') {
            Some(next) => rem = next.trim_start(),
            None => break,
        }
    }
    entries
}

/// The first comma in `s` outside brackets and quotes.
fn first_top_level_comma(s: &str) -> Option<usize> {
    let (mut depth, mut quote) = (0usize, None);
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '<' | '(' | '{' | '[') => depth += 1,
            (None, '>' | ')' | '}' | ']') => depth = depth.saturating_sub(1),
            (None, ',') if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

/// The whitespace-separated words of an annotation body that come before its
/// description (a `#`, `@` or `--` marker): `1 Event -- the events` →
/// `1`, `Event`. A tag reads the arguments it takes from the front, so an
/// unmarked description after them (`@narrows-arg 1 the frame`) is never read.
pub fn argument_words(body: &str) -> impl Iterator<Item = &str> {
    find_inline_description(body).map_or(body, |i| &body[..i])
        .split_whitespace()
        .take_while(|w| !w.starts_with("--"))
}

/// Parse a `@type` annotation body: its [`leading_type`], without the
/// description after it.
pub fn parse_type_annotation(body: &str) -> AnnotationType {
    parse_type(leading_type(body))
}

/// Parse a `@type` body into one type per assignment target: the LuaLS
/// multi-target `@type T1, T2` types `local a, b = ...` positionally. Like
/// `parse_multi_return_line`, the list continues only while a type is
/// immediately followed by a top-level comma, so a single type whose
/// description contains a comma stays one (`parse_type_annotation`). Empty for
/// a body with no type (empty, or only a description).
pub fn parse_type_annotation_list(body: &str) -> Vec<AnnotationType> {
    if leading_type(body).is_empty() { return Vec::new(); }
    let mut types = Vec::new();
    let mut rem = find_inline_description(body).map_or(body, |i| &body[..i]).trim();
    loop {
        let ty = extract_type_prefix(rem);
        if ty.trim().is_empty() || rem.starts_with("--") { break; }
        types.push(parse_type(ty.trim()));
        match rem[ty.len()..].trim_start().strip_prefix(',') {
            Some(next) => rem = next.trim_start(),
            None => break,
        }
    }
    if types.len() >= 2 { types } else { vec![parse_type_annotation(body)] }
}

pub fn extract_type_prefix(s: &str) -> &str {
    let mut depth = 0usize;
    let mut after_colon = false;
    let mut in_fun_ret = false;
    let mut after_comma = false;
    let mut after_pipe = false;
    let mut after_ampersand = false;
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let bytes = s.as_bytes();
    for (i, c) in s.char_indices() {
        match c {
            '"' if !in_single_quote => {
                in_double_quote = !in_double_quote;
                if !in_double_quote { after_colon = false; after_comma = false; after_pipe = false; after_ampersand = false; }
            }
            '\'' if !in_double_quote => {
                in_single_quote = !in_single_quote;
                if !in_single_quote { after_colon = false; after_comma = false; after_pipe = false; after_ampersand = false; }
            }
            _ if in_single_quote || in_double_quote => {}
            // A bracket inside a `fun` return list (`fun(): string[], number`)
            // doesn't end the list: `in_fun_ret` stays set for the commas after it.
            '<' | '(' | '{' | '[' => { depth += 1; after_colon = false; after_comma = false; after_pipe = false; after_ampersand = false; }
            '>' | ')' | '}' | ']' => {
                depth = depth.saturating_sub(1);
                after_colon = false;
                after_comma = false;
                after_pipe = false;
                after_ampersand = false;
                if depth == 0 && c == ')' {
                    let mut j = i + 1;
                    while j < bytes.len() && bytes[j] == b' ' { j += 1; }
                    if j < bytes.len() && bytes[j] == b':' {
                        in_fun_ret = true;
                    }
                }
            }
            '|' if depth == 0 => { after_colon = false; after_comma = false; after_pipe = true; after_ampersand = false; }
            '&' if depth == 0 => { after_colon = false; after_comma = false; after_pipe = false; after_ampersand = true; }
            ',' if depth == 0 && in_fun_ret => { after_comma = true; after_pipe = false; after_ampersand = false; }
            // A top-level comma outside a fun() return type is not part of any
            // valid type expression. Stop here so that `@return Frame?, string?`
            // (LuaLS-style comma-separated multi-return on a single line) correctly
            // yields `Frame?` as the type prefix rather than the invalid `Frame?,`.
            ',' if depth == 0 => { return &s[..i]; }
            ':' if depth == 0 => { after_colon = true; after_pipe = false; after_ampersand = false; }
            c if c.is_whitespace() && depth == 0 && !after_colon && !after_comma && !after_pipe && !after_ampersand => {
                // `keyof <target>` and `async fun(...)` are two-word types: don't
                // terminate on the space after the keyword.
                let before = s[..i].trim_end();
                let last_word = before
                    .rsplit(|ch: char| ch.is_whitespace() || ch == '&' || ch == '|')
                    .next().unwrap_or("");
                if last_word == "keyof" || (last_word == "async" && s[i..].trim_start().starts_with("fun(")) {
                    continue;
                }
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] == b' ' { j += 1; }
                // `fun(): T ...` — the function's last return, spelled variadic as in a
                // `@return` line.
                if in_fun_ret
                    && let Some(rest) = s.get(j..).and_then(|rest| rest.strip_prefix("..."))
                    && (rest.is_empty() || rest.starts_with(char::is_whitespace))
                {
                    return &s[..j + 3];
                }
                // `fun(...) : R` — a space before the return colon keeps the return type.
                let fun_return = in_fun_ret && before.ends_with(')') && bytes.get(j) == Some(&b':');
                if !(fun_return || matches!(bytes.get(j), Some(b'|' | b'&'))) {
                    return &s[..i];
                }
            }
            // Any run of spaces after `|`, `&`, `:` or a return-list `,` still
            // leads to the type that follows (`string |  number`).
            c if c.is_whitespace() => {}
            _ => { after_colon = false; after_comma = false; after_pipe = false; after_ampersand = false; }
        }
    }
    s
}

fn find_matching_bracket(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    for (i, c) in s.char_indices() {
        match c {
            '"' if !in_single_quote => { in_double_quote = !in_double_quote; }
            '\'' if !in_double_quote => { in_single_quote = !in_single_quote; }
            _ if in_single_quote || in_double_quote => {}
            '[' | '<' | '(' | '{' => depth += 1,
            ']' | '>' | ')' | '}' => {
                depth -= 1;
                if depth == 0 { return Some(i); }
            }
            _ => {}
        }
    }
    None
}

pub fn split_at_top_level(s: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let mut in_fun_ret = false;
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let bytes = s.as_bytes();
    for (i, c) in s.char_indices() {
        match c {
            '"' if !in_single_quote => { in_double_quote = !in_double_quote; }
            '\'' if !in_double_quote => { in_single_quote = !in_single_quote; }
            _ if in_single_quote || in_double_quote => {}
            '<' | '(' | '{' | '[' => { depth += 1; }
            '>' | ')' | '}' | ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 && c == ')' {
                    let mut j = i + 1;
                    while j < bytes.len() && bytes[j] == b' ' { j += 1; }
                    if j < bytes.len() && bytes[j] == b':' {
                        in_fun_ret = true;
                    }
                }
            }
            c if c == sep && depth == 0 && !in_fun_ret => {
                parts.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn split_legacy_desc(s: &str) -> (&str, Option<String>) {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut at_pos: Option<usize> = None;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'<' | b'(' => depth += 1,
            b'>' | b')' => depth = depth.saturating_sub(1),
            b'@' if depth == 0 && i > 0 && bytes[i - 1] == b' ' => {
                at_pos = Some(i);
                break;
            }
            _ => {}
        }
    }
    match at_pos {
        Some(p) => {
            let body = s[..p].trim_end();
            let desc = s[p + 1..].trim();
            let desc = if desc.is_empty() { None } else { Some(desc.to_string()) };
            (body, desc)
        }
        None => (s, None),
    }
}

fn extract_trailing_ident(s: &str) -> Option<String> {
    let first = s.split_whitespace().next().unwrap_or("");
    if first.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && first.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        Some(first.to_string())
    } else {
        None
    }
}

fn split_params(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0u32;
    let mut start = 0;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => { parts.push(&s[start..i]); start = i + 1; }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vararg_return_after_type_token() {
        // A `...` token after the type marks the return variadic, whether bare
        // (`string ...`) or named (`number ... spellID`). Ketho's vendor
        // annotations use the named form pervasively (e.g. the `...` capture
        // return on `string.find`, written `any|nil ... captured`); before the
        // fix the named form fell through to a single fixed return slot.
        for line in ["string ...", "number ... spellID", "any|nil ... captured"] {
            let (ty, _, _) = parse_return_line(line, false);
            assert!(matches!(ty, AnnotationType::VarArgs(_)), "{line:?} -> {ty:?}");
        }
        // Likewise in the other places a return list is written.
        let variadic = |at: &AnnotationType| matches!(at, AnnotationType::VarArgs(inner) if format_annotation_type(inner) == "T[K]");
        for line in ["number count, T[K] ...", "number, T[K] ... values", "number, ...T[K]"] {
            let entries = parse_multi_return_line(line).unwrap();
            assert!(entries.len() == 2 && variadic(&entries[1].0), "{line:?} -> {entries:?}");
        }
        for line in ["fun(): number, T[K] ...", "fun(): number, T[K] ... each row", "fun(): number, ...T[K] each row"] {
            let (ty, _, _) = parse_return_line(line, false);
            let AnnotationType::Fun(_, returns, _) = &ty else { panic!("{line:?} -> {ty:?}") };
            assert!(returns.len() == 2 && variadic(&returns[1]), "{line:?} -> {ty:?}");
        }
        let AnnotationType::Parameterized(_, args) = parse_type("Iter<fun(): number, T[K] ...>") else { panic!() };
        assert!(matches!(&args[0], AnnotationType::Fun(_, returns, _) if variadic(&returns[1])), "{args:?}");
        let (ty, _, _) = parse_return_line("(true, T[K] ...) | (false, string)", false);
        let AnnotationType::Union(cases) = &ty else { panic!("{ty:?}") };
        assert!(matches!(&cases[0], AnnotationType::Tuple(positions, _) if variadic(&positions[1].typ)), "{ty:?}");
        // A plain `<type> <name>` return is unaffected (not variadic).
        let (ty, name, _) = parse_return_line("number spellID", false);
        assert!(!matches!(ty, AnnotationType::VarArgs(_)), "plain return wrongly variadic: {ty:?}");
        assert_eq!(name.as_deref(), Some("spellID"));
    }

    #[test]
    fn return_description_markers_stripped() {
        // A `#` / `@` marker introduces the description; it isn't part of it.
        for line in ["number count, string label @ The label", "number count, string label # The label"] {
            let entries = parse_multi_return_line(line).unwrap();
            assert_eq!(entries[1].2.as_deref(), Some("The label"), "{line:?}");
        }
        let (ty, _, _) = parse_return_line("(true, number) @ Found | (false, nil) # Missing", false);
        let AnnotationType::Union(cases) = ty else { panic!("{ty:?}") };
        let descs: Vec<_> = cases.iter().map(|c| match c {
            AnnotationType::Tuple(_, desc) => desc.as_deref(),
            other => panic!("{other:?}"),
        }).collect();
        assert_eq!(descs, [Some("Found"), Some("Missing")]);
    }

    #[test]
    fn leading_type_drops_the_description() {
        for (body, ty) in [
            ("number FileID", "number"),
            ("number 1=IPv4, 2=IPv6", "number"),
            ("number [0.0 - 1.0]", "number"),
            ("string unique id of a unit (GUID)", "string"),
            ("number? the time at which it played", "number?"),
            ("number -- the count", "number"),
            ("number # the count", "number"),
            ("number#the count", "number"),
            ("number @ the count", "number"),
            ("fun(): table[] -- https://example.com", "fun(): table[]"),
            ("fun(x: number) : boolean whether it matched", "fun(x: number) : boolean"),
            ("fun(x: number) : boolean, string both", "fun(x: number) : boolean, string"),
            ("async fun(x: number): boolean the callback", "async fun(x: number): boolean"),
            ("keyof Foo the keys", "keyof Foo"),
            ("\"a b\" | \"c\" the choices", "\"a b\" | \"c\""),
            ("table<string, number> by name", "table<string, number>"),
            ("A & B -- both", "A & B"),
            // Extra spaces after `|`, `&`, a return colon or a return-list comma
            ("string |  number the key", "string |  number"),
            ("A &  B both", "A &  B"),
            ("fun(x: number):  string the text", "fun(x: number):  string"),
            ("fun(): string,  number both", "fun(): string,  number"),
            ("fun(): string, number ... each", "fun(): string, number ..."),
            ("fun(): string ...and so on", "fun(): string"),
            ("fun(): string\u{3000}the text", "fun(): string"),
            // A bracketed return doesn't end the return list
            ("fun(q: string): string[], number rows and count", "fun(q: string): string[], number"),
            ("fun(): table<string, number>, number by name", "fun(): table<string, number>, number"),
            ("-1 the sentinel", "-1"),
            ("-- only a description", ""),
            ("# only a description", ""),
            ("", ""),
        ] {
            assert_eq!(leading_type(body), ty, "{body:?}");
        }
        // The space before a `fun` return colon keeps the return type.
        let AnnotationType::Fun(_, returns, _) = parse_type_annotation("fun(x: number) : boolean the predicate") else { panic!() };
        assert_eq!(returns, [AnnotationType::Simple("boolean".to_string())]);
    }

    #[test]
    fn array_of_compound_type_round_trips() {
        for text in ["(Button & UIPanelButtonTemplate)[]", "(string | number)[]", "(fun(): number)[]", "Texture?[]", "Texture[]"] {
            let parsed = parse_type(text);
            assert!(matches!(parsed, AnnotationType::Array(_)), "{text:?} -> {parsed:?}");
            assert_eq!(format_annotation_type(&parsed), text);
        }
    }
}

