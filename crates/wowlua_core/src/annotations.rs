//! Shared annotation **type definitions** (the data model only).
//!
//! These live in the core crate — below `analysis` — because the IR types in
//! [`crate::types`] embed them (e.g. raw `@return`/`@param` annotation types on
//! `Function`). The annotation *parsing* and *scanning* logic stays in the
//! higher `annotations` module, which re-exports these names so existing
//! `crate::annotations::AnnotationType` paths keep resolving.

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum AnnotationType {
    Simple(String),
    Union(Vec<AnnotationType>),
    Array(Box<AnnotationType>),                  // T[], integer[]
    Parameterized(String, Vec<AnnotationType>),  // table<K, V>
    Backtick(Box<AnnotationType>),               // `T` — infer from string literal as class name
    Fun(Vec<ParamInfo>, Vec<AnnotationType>, bool), // fun(x: T): R — params, returns, is_vararg
    NonNil(Box<AnnotationType>),                 // T! — non-nil assertion / lateinit
    Intersection(Vec<AnnotationType>),            // T & U — intersection of types
    TableLiteral(Vec<(String, AnnotationType)>),  // {field: type, ...} — anonymous table shape
    VarArgs(Box<AnnotationType>),                // ...T — variadic return expansion
    IndexedAccess(String, Box<AnnotationType>),  // T[K] — indexed access type
    /// `keyof X` — a string that is one of `X`'s field/method names. `X` is
    /// `self` (the call receiver, resolved per call site) or a class/generic
    /// name. Resolves to a union of `X`'s key string-literals; a non-key literal
    /// is a type-mismatch, and go-to-definition/hover on the literal jump to the
    /// named field. Composes in intersections (`FrameEvent & keyof self`).
    KeyOf(String),
    /// `(T1 name1, T2 name2, ...)` — multi-value return tuple. Only valid in
    /// return position (top-level of `@return`, inside `fun(): ...`, as an
    /// `@alias` body). The optional `description` is per-case text from the
    /// trailing comment on the tuple's line (e.g. `(true, number) success`).
    /// A `Union` whose members are all `Tuple` is a correlated tuple-union
    /// (`(true, number) | (false, nil)`).
    Tuple(Vec<TuplePosition>, Option<String>),
}

impl AnnotationType {
    /// A parameterized annotation, bare, optional or non-nil, as its name and type
    /// args: `("Box", [number])` for `Box<number>`, `Box<number>?`,
    /// `Box<number> | nil` and `Box<number>!`.
    pub fn parameterized(&self) -> Option<(&str, &[AnnotationType])> {
        let mut at = self;
        loop {
            at = match at {
                AnnotationType::Parameterized(base, args) => return Some((base, args)),
                AnnotationType::NonNil(inner) => inner,
                AnnotationType::Union(members) => match members.as_slice() {
                    [inner, AnnotationType::Simple(nil)] | [AnnotationType::Simple(nil), inner] if nil == "nil" => inner,
                    _ => return None,
                },
                _ => return None,
            };
        }
    }

    /// The `T` of a `secret<T>` annotation (retail secret values); any other
    /// arity is malformed (reported by `malformed-annotation`).
    pub fn secret_arg(&self) -> Option<&AnnotationType> {
        match self {
            AnnotationType::Parameterized(base, args) if base == "secret" => match args.as_slice() {
                [inner] => Some(inner),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether a `secret<…>` appears at the top level or as a union member.
    pub fn contains_secret(&self) -> bool {
        match self {
            AnnotationType::Union(members) => members.iter().any(AnnotationType::contains_secret),
            other => other.secret_arg().is_some(),
        }
    }

    /// The annotation with `secret<T>` replaced by `T`, at the top level and in
    /// union members.
    pub fn without_secret(&self) -> AnnotationType {
        match self {
            AnnotationType::Union(members) => {
                AnnotationType::Union(members.iter().map(AnnotationType::without_secret).collect())
            }
            other => other.secret_arg().cloned().unwrap_or_else(|| other.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TuplePosition {
    pub typ: AnnotationType,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ParamInfo {
    pub name: String,
    pub typ: AnnotationType,
    pub optional: bool,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub enum Visibility {
    #[default]
    Public,
    Private,
    Protected,
}

/// Sentinel target name for `keyof self` — resolved against the call's
/// receiver table rather than another bound generic. See
/// `CallResolution::resolve_keyof_target`.
pub const KEYOF_SELF_TARGET: &str = "self";

/// The type variable `built` is inside a `@return` type (`Table<built>`): one of the
/// function's generics, which each call binds to its receiver's built type.
pub const BUILT_GENERIC: &str = "built";
