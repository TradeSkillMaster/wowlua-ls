pub mod prescan;
pub mod build_ir;
pub mod lower_expression;
pub mod narrowing;
pub mod guard_functions;
pub mod indexed_access;
pub mod secret_narrowing;
pub mod secret_context;
pub mod resolve;
pub mod resolve_call;
pub mod checks;
pub mod queries;
pub mod semantic_tokens;
pub mod deferred;
pub mod element_writes;
pub mod layered_map;
pub mod upvalues;
pub mod overrides;
pub mod declared_functions;
pub mod field_writes;
pub mod type_arguments;

#[cfg(test)]
mod proptests;

use crate::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use crate::ast::{AstNode, Block};
use crate::syntax::SyntaxNode;
use crate::syntax::tree::{SyntaxTree, NodeId};
use crate::types::*;
use crate::config::AllowedGlobals;
use crate::pre_globals::PreResolvedGlobals;
use crate::syntax::stack::ensure_sufficient_stack;

/// How deep expression resolution (the fixpoint's `resolve_expr` and the
/// queries' `resolve_expr_type_impl`) recurses before giving up. An expression's
/// IR is about as deep as its syntax tree, which the parser caps at
/// `MAX_SYNTAX_DEPTH`, so this leaves room for every expression the parser
/// builds; deeper recursion comes from resolution following one statement's
/// value into another's (`a2 = a1.x`, `a3 = a2.x`, …) and is cut off here. Each
/// step runs through `ensure_sufficient_stack`, so the limit bounds memory and
/// time, not the thread's stack.
pub const MAX_RESOLVE_DEPTH: usize = 2 * crate::syntax::parser::MAX_SYNTAX_DEPTH as usize;

/// Map a resolved `ValueType` back to its annotation-style type name (used when a
/// backtick `@return \`K\`` must materialize the bound type's name as a string
/// literal). Lives here rather than in `annotations` so the shared annotation
/// types never need to reach back into the analysis IR (`Ir`).
pub fn value_type_to_name(vt: &ValueType, ir: &Ir) -> Option<String> {
    match vt {
        ValueType::String(None) => Some("string".to_string()),
        ValueType::Number => Some("number".to_string()),
        ValueType::Boolean(None) => Some("boolean".to_string()),
        ValueType::Nil => Some("nil".to_string()),
        ValueType::Any => Some("any".to_string()),
        ValueType::Table(Some(idx)) => ir.table(*idx).class_name.clone(),
        ValueType::Table(None) => Some("table".to_string()),
        ValueType::Function(None) => Some("function".to_string()),
        _ => None,
    }
}

/// A tracked binary-op site for diagnostics (`invalid-op`, `redundant-or`/`redundant-and`).
#[derive(Debug, Clone, Copy)]
pub struct BinaryOpSite {
    pub expr_id: ExprId,
    /// Byte range of the full binary expression (used by `invalid-op`).
    pub expr_start: u32,
    pub expr_end: u32,
    /// Byte range of the operator token itself, e.g. the `or` keyword or `+` symbol
    /// (used by `redundant-or`/`redundant-and`).
    pub op_start: u32,
    pub op_end: u32,
}

/// How an [`AccessSite`] uses its receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessKind {
    /// `x.y` or `x[k]`, read.
    Index,
    /// `x:m(...)`.
    Method,
    /// `x(...)`.
    Call,
}

/// A value that is indexed or called, for `secret-access`.
#[derive(Debug, Clone, Copy)]
pub struct AccessSite {
    /// The indexed value, or the callee.
    pub receiver: ExprId,
    /// Byte range of the receiver expression.
    pub start: u32,
    pub end: u32,
    pub kind: AccessKind,
}

/// A tracked condition site for `redundant-condition` diagnostics.
/// Covers `if`/`elseif`/`while`/`repeat...until` conditions.
#[derive(Debug, Clone, Copy)]
pub struct ConditionSite {
    pub expr_id: ExprId,
    /// Byte range of the condition expression.
    pub start: u32,
    pub end: u32,
    /// Whether this is a loop condition (`while` or `repeat...until`).
    pub is_loop: bool,
    /// For `while` and `repeat...until` conditions, the loop body scope.
    /// A `while` condition is lowered in the parent scope, so `scope_at_offset`
    /// won't find the loop — this field bridges the gap.
    pub loop_scope: Option<ScopeIndex>,
    /// True when this condition belongs to an `if`/`elseif` chain whose
    /// `else` block always exits (calls `error()` or executes `return`).
    /// Used to suppress `redundant-condition` on "always true" conditions
    /// that are part of an exhaustive defensive type-check pattern.
    pub has_exit_else: bool,
}

/// Whether a recorded condition guards a loop (`while`/`repeat...until`) or an
/// `if`/`elseif` branch. Passed to [`Ir::record_condition_site`] in place of a
/// bare `is_loop` flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionKind {
    /// A `while` or `repeat...until` loop condition.
    Loop,
    /// An `if`/`elseif` branch condition.
    Branch,
}

/// Whether an `if`/`elseif` chain has a defensive exit-`else` (one whose block
/// always `error()`s or returns). Passed to [`Ir::record_condition_site`] in
/// place of a bare `has_exit_else` flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitElse {
    /// The chain has an `else` block that always exits.
    Present,
    /// No exit-`else` (or no `else` at all).
    Absent,
}

impl ExitElse {
    /// Build from the boolean result of an exit-`else` analysis.
    pub fn from_has_exit(has_exit_else: bool) -> Self {
        if has_exit_else { Self::Present } else { Self::Absent }
    }
}

// ── Call-site self_offset ───────────────────────────────────────────────────

pub fn call_self_offset(
    is_metamethod_call_func: bool,
    is_other_call_func: bool,
    is_constructor: bool,
    is_method_call: bool,
    has_self: bool,
    has_args: bool,
) -> usize {
    if (is_metamethod_call_func && has_args)
        || (is_other_call_func && has_self)
        || (is_constructor && has_self)
        || (is_method_call && (has_self || has_args)) { 1 } else { 0 }
}

// ── Scope-chain walking helpers ─────────────────────────────────────────────

pub fn ancestor_scopes(scopes: &[Scope], start: ScopeIndex) -> impl Iterator<Item = ScopeIndex> + '_ {
    let mut current = Some(start);
    std::iter::from_fn(move || {
        let si = current?;
        current = if si.val() < scopes.len() {
            scopes[si.val()].parent
        } else {
            None
        };
        Some(si)
    })
}

/// The event payload the `...` read in `scope` holds, from the innermost scope
/// `event_vararg_types` gives one. `...` belongs to the function reading it, so the
/// walk ends at that function's own scope: a callback nested in a handler's event
/// branch takes its own arguments, not the handler's payload.
pub fn event_varargs_at<'t>(
    scopes: &[Scope],
    event_vararg_types: &'t HashMap<ScopeIndex, Vec<ValueType>>,
    scope: ScopeIndex,
    is_function_scope: impl Fn(ScopeIndex) -> bool,
) -> Option<&'t Vec<ValueType>> {
    for s in ancestor_scopes(scopes, scope) {
        if let Some(types) = event_vararg_types.get(&s) {
            return Some(types);
        }
        if is_function_scope(s) {
            return None;
        }
    }
    None
}

/// The flavor narrowings of each scope, each in effect from an offset on: a
/// branch's guard narrows the branch from its condition, an early exit or an
/// `assert` only the code after it — the code before it runs on every flavor
/// the enclosing scope does.
#[derive(Clone, Debug, Default)]
pub struct ScopeFlavors(HashMap<ScopeIndex, Vec<(u32, u8)>>);

impl ScopeFlavors {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The mask in effect at `offset` in `scope` or the nearest ancestor scope
    /// narrowed there; `None` when no narrowing covers it.
    pub fn active_at(&self, scopes: &[Scope], scope: ScopeIndex, offset: u32) -> Option<u8> {
        ancestor_scopes(scopes, scope).find_map(|si| {
            self.0.get(&si)?.iter().rev().find(|&&(from, _)| from <= offset).map(|&(_, mask)| mask)
        })
    }

    /// Record `mask` as the flavors of `scope` from `from` on, replacing a
    /// narrowing from the same offset (which it was composed with).
    pub fn insert(&mut self, scope: ScopeIndex, from: u32, mask: u8) {
        let entries = self.0.entry(scope).or_default();
        match entries.binary_search_by_key(&from, |&(f, _)| f) {
            Ok(i) => entries[i].1 = mask,
            Err(i) => entries.insert(i, (from, mask)),
        }
    }
}

/// Enrichment rule for a class-annotated self-field. When the field's own LOCAL
/// (non-external) assignments `writes` ([`local_class_field_writes`]) agree on a
/// richer view of the class annotation `ann` ([`refined_class_view`]) — each but a
/// `nil` clearing the field is that view, as the cross-file harvest requires of a
/// field's calls — return it: it is assignable to `ann` (never a contradiction),
/// only more specific. This threads `AceDB:New`'s generic
/// `Defaults & AceDBObject-3.0` (the typed default-section shapes) through the
/// *defining* file, while other files keep the base `AceDBObject-3.0` the
/// cross-file funcall scanner registered (a field written the call directly
/// harvests it, `Ir::ensure_call_field_overlay`). Returns `None` when the field
/// isn't a class annotation, has no local assignment, or they don't agree on a
/// richer view.
pub(crate) fn enriched_class_field(ann: &ValueType, writes: &[ValueType], ir: &Ir) -> Option<ValueType> {
    let mut views = writes.iter().filter(|ty| **ty != ValueType::Nil).map(|ty| refined_class_view(ty, ann, ir));
    let view = views.next()??;
    views.all(|v| v.as_ref() == Some(&view)).then_some(view)
}

/// The writes [`enriched_class_field`] weighs: the LOCAL (non-external) ones among
/// a class-annotated field's assignment exprs (primary + extras), resolved by the
/// caller's own resolver — the mutable fixpoint `Analysis::resolve_expr` or the
/// read-only `resolve_expr_type_impl` — so the two engines share one rule. None for
/// a field that isn't a class, and a pure cross-file read resolves nothing.
pub(crate) fn local_class_field_writes(
    ann: &ValueType,
    exprs: impl Iterator<Item = ExprId>,
    resolve: impl FnMut(ExprId) -> Option<ValueType>,
) -> Vec<ValueType> {
    if !matches!(ann, ValueType::Table(Some(_))) {
        return Vec::new();
    }
    exprs.filter(|e| !e.is_external()).filter_map(resolve).collect()
}

/// `ty` as a richer view of the class `ann`: an intersection containing it, or
/// containing the class `ann` is an instance of (`Ir::instance_class`, for a
/// table holding the methods defined through a field), which `ann` then stands in
/// for; for a class itself, also a subclass of it (the narrower return an
/// overload picks) or a table standing for one object of it (a call's object,
/// `Ir::call_object_table`), or an intersection containing one.
pub(crate) fn refined_class_view(ty: &ValueType, ann: &ValueType, ir: &Ir) -> Option<ValueType> {
    let ValueType::Table(Some(class)) = ann else { return None };
    if let Some(instance_of) = ir.instance_class(ann) {
        let ValueType::Intersection(members) = ty else { return None };
        if members.contains(ann) {
            return Some(ty.clone());
        }
        if !members.contains(&instance_of) {
            return None;
        }
        let members = members.iter().map(|m| if *m == instance_of { ann.clone() } else { m.clone() });
        return Some(ValueType::Intersection(members.collect()));
    }
    let subclass = |m: &ValueType| {
        matches!(m, ValueType::Table(Some(t)) if !ir.same_class(*t, *class) && ir.is_subclass_of(*t, *class))
    };
    // A table standing for one object of the class (a call's object) is that
    // object's own view of it.
    let object = |m: &ValueType| {
        matches!(ir.instance_class(m), Some(ValueType::Table(Some(c))) if ir.same_class(c, *class))
    };
    match ty {
        ValueType::Table(Some(_)) if subclass(ty) || object(ty) => Some(ty.clone()),
        ValueType::Intersection(members) if members.iter().any(|m| m == ann || object(m) || subclass(m)) => Some(ty.clone()),
        _ => None,
    }
}

/// Whether the types of a `[k] = v` map's entries, `nil` aside, are of different
/// kinds — a settings map's (`{ [A] = false, [B] = 5 }`), which no key's read
/// should get the union of — rather than tables, records of differing shapes
/// included, or one type.
pub(crate) fn map_entries_differ(types: &[ValueType]) -> bool {
    let entries: Vec<&ValueType> = types.iter().filter(|t| !matches!(t, ValueType::Nil)).collect();
    entries.len() > 1 && !entries.iter().all(|t| matches!(t, ValueType::Table(_) | ValueType::TableShape(_)))
}

/// What the assignment exprs (primary + extras) of a field annotated `any` resolve
/// to, each resolved by the caller's own resolver — the fixpoint's
/// `resolve_field_access` and `resolve_deep_field_injections`, or the query side's
/// `refine_any_field_exprs` — so the engines share one rule ([`Self::into_types`]).
pub(crate) struct AnyFieldWrites {
    /// The `any` is the one the workspace scan inferred (`FieldInfo::scan_inferred`),
    /// not an author's.
    scan_inferred: bool,
    /// The field is assigned more than once (`FieldInfo::extra_exprs`).
    has_extras: bool,
    /// The types the writes resolved to, `any` and `nil` aside.
    types: Vec<ValueType>,
    /// One of `types` says more than "a table" (`Ir::is_shapeless_table_type`).
    informative: bool,
    /// One of this file's writes (the workspace scan's own exprs are external)
    /// resolved to `nil`, a `nil` literal (a reset the scan skips) aside.
    local_nil: bool,
    /// One of this file's writes resolved to `any`.
    local_any: bool,
    /// A write didn't resolve.
    unresolvable: bool,
    /// A write of the scan's `any` is being resolved (`t.f = t.f or X()` reading
    /// the field): unknown for now.
    unsettled: bool,
}

impl AnyFieldWrites {
    pub(crate) fn for_field(scan_inferred: bool, extras: &[ExprId]) -> Self {
        Self {
            scan_inferred,
            has_extras: !extras.is_empty(),
            types: Vec::new(),
            informative: false,
            local_nil: false,
            local_any: false,
            unresolvable: false,
            unsettled: false,
        }
    }

    pub(crate) fn add(&mut self, ir: &Ir, expr: ExprId, resolved: Option<ValueType>) {
        // A literal written to a field other files see (one the scan registered) is
        // its base type, as other files read it (`= false` reads `boolean`).
        let resolved = if self.scan_inferred { resolved.map(|vt| vt.widen_literals()) } else { resolved };
        match resolved {
            None => self.unresolvable = true,
            Some(ValueType::Nil) => {
                self.local_nil |= !expr.is_external() && !matches!(ir.expr(expr), Expr::Literal(ValueType::Nil));
            }
            // A `T[K]` a call leaves unbound is a value of any type, which the field holds
            // beside the others; another `any` is a write the file can't type.
            Some(ValueType::Any) if !ir.holds_unbound_access(expr) => self.local_any |= !expr.is_external(),
            Some(vt) => {
                self.informative |= !ir.is_shapeless_table_type(&vt);
                if !self.types.contains(&vt) {
                    self.types.push(vt);
                }
            }
        }
    }

    /// A write left out because it is being resolved.
    pub(crate) fn skip_in_progress(&mut self) {
        self.unsettled |= self.scan_inferred;
    }

    /// The field's types. An author's `any` yields to the types its writes resolve
    /// to, and stays beside them when a reassignment doesn't resolve. The `any` the
    /// workspace scan inferred yields to the writes that resolve, unless all they
    /// say is "a table" while another doesn't (`x or {}`, `x` unknown: every member
    /// read would be unknown); to `nil` when that is all they resolve to (a field
    /// this file only clears, or copies from a `nil` one); and to nothing while one
    /// of them is unsettled.
    pub(crate) fn into_types(self) -> Vec<ValueType> {
        let mut types = self.types;
        if !self.scan_inferred {
            if types.is_empty() || (self.unresolvable && self.has_extras) {
                types.push(ValueType::Any);
            }
        } else if !self.informative && !self.unsettled {
            if self.unresolvable || self.local_any {
                types = vec![ValueType::Any];
            } else if types.is_empty() {
                types.push(if self.local_nil { ValueType::Nil } else { ValueType::Any });
            }
        }
        types
    }
}

fn scope_set_contains<T: Eq + std::hash::Hash>(
    map: &HashMap<ScopeIndex, HashSet<T>>,
    scopes: &[Scope],
    key: &T,
    scope_idx: ScopeIndex,
) -> bool {
    ancestor_scopes(scopes, scope_idx)
        .any(|si| map.get(&si).is_some_and(|s| s.contains(key)))
}

fn scope_map_get<'a, K: Eq + std::hash::Hash>(
    map: &'a HashMap<ScopeIndex, HashMap<K, ValueType>>,
    scopes: &[Scope],
    key: &K,
    scope_idx: ScopeIndex,
) -> Option<&'a ValueType> {
    ancestor_scopes(scopes, scope_idx)
        .find_map(|si| map.get(&si)?.get(key))
}

// ── Narrowing tracking state ─────────────────────────────────────────────────

/// The thing a narrowing fact applies to: either a bare symbol (`x`) or a field
/// chain rooted at a symbol (`x.y.z`). `Eq`/`Hash` give exact matching for free —
/// narrowing `a.b` never matches `a.b.c` because the `Vec<String>` differs.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum NarrowTarget {
    Symbol(SymbolIndex),
    Field(SymbolIndex, Vec<String>),
}

/// Where a value a local can hold gets its type args
/// ([`Ir::copied_type_arg_sources`]).
pub enum TypeArgSource {
    /// The args a `---@type` or `@param` declares for the local it was copied from.
    Declared(Vec<ValueType>),
    /// A field read or call, which carries its own.
    Read(ExprId),
}

/// The type args every value of a local has, given each one's (`None` for a value
/// that is read from the local itself): none when two differ or one has none.
fn agreed_type_args(each: impl Iterator<Item = Option<Vec<ValueType>>>) -> Vec<ValueType> {
    let mut agreed: Vec<ValueType> = Vec::new();
    for args in each.flatten() {
        if args.is_empty() || !(agreed.is_empty() || agreed == args) {
            return Vec::new();
        }
        agreed = args;
    }
    agreed
}

/// What nil guards prove about the value read at one site
/// (`AnalysisResult::nil_guard_at`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NilGuard {
    Unguarded,
    /// `x ~= nil`, `if x.f then`: not nil.
    NonNil,
    /// `if x then` / `assert(x)` on a symbol: neither nil nor `false`.
    Truthy,
}

impl NilGuard {
    /// `vt` without the values the guard rules out.
    pub fn apply(self, vt: ValueType) -> ValueType {
        match self {
            NilGuard::Unguarded => vt,
            NilGuard::NonNil => vt.strip_nil(),
            NilGuard::Truthy => vt.strip_falsy(),
        }
    }
}

/// Which `NarrowingState` map a fact lives in, for `narrow_from_offset`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NarrowMap {
    Narrowed,
    FalsyNarrowed,
    TruthyNarrowed,
    TypeNarrowed,
    TypeStripped,
    TypeFiltered,
}

/// Type-narrowing facts produced by control-flow guards, grouped out of the
/// `Analysis`/`AnalysisResult` god-structs.
///
/// Convention: each map's name describes what the guard STRIPPED to produce the
/// narrowing, not what the value now is.
///   narrowed       — nil stripped (e.g. `x ~= nil`)
///   falsy_narrowed — nil AND false stripped (e.g. `if x then`); subset of `narrowed`
///   truthy_narrowed_symbols — truthy stripped → value IS `nil | false` (e.g. `if not x` / else of `if x`)
///   class_narrowed_symbols — equated to a class value (e.g. `x == ERROR.MAX`); value IS that class
///
/// `narrowed`/`falsy_narrowed`/`type_narrowed`/`type_stripped` are keyed by
/// `NarrowTarget`, collapsing the former separate `_symbols`/`_fields` map pairs.
/// The discrimination-only scratch maps (`truthy`/`class`/`num_compare`) and
/// `type_filtered_symbols` stay symbol-keyed (no field variant exists today).
///
/// Two lookup disciplines read these maps: ancestor-chain walk (the accessor
/// methods below, used by display + diagnostics) and exact-scope lookup
/// (`narrow_kind_for` for sibling tuple-union elimination, and the temporary
/// insert/restore protocol in `lower_expression.rs`).
#[derive(Default)]
pub struct NarrowingState {
    pub narrowed: HashMap<ScopeIndex, HashSet<NarrowTarget>>,
    pub falsy_narrowed: HashMap<ScopeIndex, HashSet<NarrowTarget>>,
    pub truthy_narrowed_symbols: HashMap<ScopeIndex, HashSet<SymbolIndex>>,
    pub class_narrowed_symbols: HashMap<ScopeIndex, HashMap<SymbolIndex, String>>,
    /// Symbols numerically compared against a literal bound (e.g. `if x > 1`).
    /// Used only for sibling tuple-union case elimination — does NOT strip nil
    /// from `x` itself. Stores the comparison oriented so `x <op> bound`.
    pub num_compare_narrowed_symbols: HashMap<ScopeIndex, HashMap<SymbolIndex, (crate::ast::Operator, String)>>,
    /// Replace-style type narrowing (e.g. `type(x) == "string"` → `string`).
    /// `NarrowTarget::Field` entries cover field chains (e.g. `self._state.field`)
    /// for literal boolean return discrimination on field-chain method calls.
    pub type_narrowed: HashMap<ScopeIndex, HashMap<NarrowTarget, ValueType>>,
    /// Strip-style type narrowing for the inverse type() guard
    /// (`if type(obj.f) == "table" then` → else-branch strips table).
    pub type_stripped: HashMap<ScopeIndex, HashMap<NarrowTarget, ValueType>>,
    /// Like `type_narrowed` but filters the union to keep matching types
    /// instead of replacing with a bare type. Used for type() guard then-branches
    /// to preserve specific types like `string[]` when narrowing by "table".
    pub type_filtered_symbols: HashMap<ScopeIndex, HashMap<SymbolIndex, ValueType>>,
    /// Cache for lazily-materialized type-narrowing versions.
    /// Maps (reference_scope, symbol) → version index pushed for that narrowing.
    pub type_narrows_version_cache: HashMap<(ScopeIndex, SymbolIndex), usize>,
    /// Byte offset from which a narrowing fact (one map's entry for one target)
    /// takes effect. An early-exit guard (`if not x then return end`) records its
    /// narrowing on the *enclosing* scope, but it only applies to code that follows
    /// the guard. Lowering needs no gate — the guard is recorded once its branch
    /// bodies are lowered (`build_ir::PendingExitNarrowing`) — but readers that run
    /// after analysis (hover, diagnostics) must go through the `*_at` accessors,
    /// which is all `AnalysisResult` exposes. Facts without an offset cover their
    /// whole scope.
    pub narrow_from_offset: HashMap<ScopeIndex, HashMap<(NarrowMap, NarrowTarget), u32>>,
    /// Field types a class guard proves for the rest of its own condition only
    /// (`t.f:IsObjectType("Button") and t.f:…`), by the byte range they hold in, an
    /// enclosing range before the ranges in it. Lowering has them in `type_narrowed`
    /// for the time it lowers that range.
    pub condition_narrowed: HashMap<NarrowTarget, Vec<(u32, u32, ValueType)>>,
    /// Symbols whose type-narrowing was overridden by a reassignment in a given scope.
    /// Checked (with scope-chain walk) to skip stale narrowing after assignment.
    /// Maps to the byte offset of the reassignment node.
    pub narrowing_overridden: HashMap<ScopeIndex, HashMap<SymbolIndex, u32>>,
    /// Post-assignment field narrowing: for each field chain assigned in a scope,
    /// records the RHS expression of the most recent assignment. At lowering time,
    /// subsequent field-access reads emit `Expr::AssignNarrow { inner, rhs }`,
    /// which conditionally strips nil only when the RHS resolves to a non-nil type.
    /// Tracked separately from `narrowed` (which represents guard-based, definitive
    /// narrowing) because the RHS may itself be nilable.
    pub field_assignment_narrowed: HashMap<ScopeIndex, HashMap<NarrowTarget, crate::types::ExprId>>,
    /// Symbols that were falsy-narrowed while still on their original version
    /// (before any reassignment). Used by backward param-type inference to
    /// distinguish truthiness tests on the original parameter (valid nil
    /// evidence) from tests on a reassigned version (not nil evidence for the
    /// parameter's type). Populated in `narrow_symbol_strip_falsy`.
    pub falsy_narrowed_pre_reassign: HashSet<SymbolIndex>,
    /// Truthiness implications established by `assert(not A or B)` (and the
    /// symmetric `assert(B or not A)`): when `A` is truthy, `B` must be truthy.
    /// Keyed by the scope the assert ran in; applied when `A` is later narrowed
    /// truthy in an `and`-chain guard. The recorded symbol versions guard against
    /// reassignment of either symbol between the assert and the use.
    pub assert_implications: HashMap<ScopeIndex, Vec<AssertImplication>>,
}

/// A truthiness implication `antecedent truthy ⟹ consequent truthy`, recorded
/// from an `assert(not A or B)` expression. See `NarrowingState::assert_implications`.
#[derive(Clone)]
pub struct AssertImplication {
    pub antecedent: SymbolIndex,
    pub antecedent_ver: usize,
    pub consequent: SymbolIndex,
    pub consequent_ver: usize,
}

impl NarrowingState {
    pub fn is_symbol_narrowed(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        scope_set_contains(&self.narrowed, scopes, &NarrowTarget::Symbol(sym_idx), scope_idx)
    }

    pub fn is_symbol_falsy_narrowed(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        scope_set_contains(&self.falsy_narrowed, scopes, &NarrowTarget::Symbol(sym_idx), scope_idx)
    }

    pub fn is_symbol_truthy_narrowed(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        scope_set_contains(&self.truthy_narrowed_symbols, scopes, &sym_idx, scope_idx)
    }

    pub fn get_type_narrowing(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> Option<&ValueType> {
        scope_map_get(&self.type_narrowed, scopes, &NarrowTarget::Symbol(sym_idx), scope_idx)
    }

    pub fn get_type_filtering(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> Option<&ValueType> {
        scope_map_get(&self.type_filtered_symbols, scopes, &sym_idx, scope_idx)
    }

    pub fn get_type_stripping(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> Option<&ValueType> {
        scope_map_get(&self.type_stripped, scopes, &NarrowTarget::Symbol(sym_idx), scope_idx)
    }

    pub fn get_field_type_narrowing(&self, scopes: &[Scope], sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex) -> Option<&ValueType> {
        scope_map_get(&self.type_narrowed, scopes, &NarrowTarget::Field(sym_idx, chain.to_vec()), scope_idx)
    }

    pub fn get_field_type_stripping(&self, scopes: &[Scope], sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex) -> Option<&ValueType> {
        scope_map_get(&self.type_stripped, scopes, &NarrowTarget::Field(sym_idx, chain.to_vec()), scope_idx)
    }

    /// True when `scope`'s `map` fact for `key` has not taken effect at `at_offset`.
    /// See `narrow_from_offset`.
    fn narrow_pending_at(&self, scope: ScopeIndex, map: NarrowMap, key: &NarrowTarget, at_offset: u32) -> bool {
        self.narrow_from_offset.get(&scope)
            .and_then(|m| m.get(&(map, key.clone())))
            .is_some_and(|&from| at_offset < from)
    }

    /// `get_field_type_narrowing` for a reader that knows the byte offset it is
    /// asking about; skips entries that only take effect later in the scope.
    pub fn get_field_type_narrowing_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex, at_offset: u32) -> Option<&ValueType> {
        let key = NarrowTarget::Field(sym_idx, chain.to_vec());
        if let Some((.., vt)) = self.condition_narrowed.get(&key).and_then(|ranges| {
            ranges.iter().rev().find(|(from, to, _)| (*from..=*to).contains(&at_offset))
        }) {
            return Some(vt);
        }
        ancestor_scopes(scopes, scope_idx).find_map(|si| {
            let vt = self.type_narrowed.get(&si)?.get(&key)?;
            (!self.narrow_pending_at(si, NarrowMap::TypeNarrowed, &key, at_offset)).then_some(vt)
        })
    }

    /// `is_field_chain_narrowed`, gated the same way as `get_field_type_narrowing_at`.
    pub fn is_field_chain_narrowed_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex, at_offset: u32) -> bool {
        let key = NarrowTarget::Field(sym_idx, chain.to_vec());
        ancestor_scopes(scopes, scope_idx).any(|si| {
            self.narrowed.get(&si).is_some_and(|s| s.contains(&key))
                && !self.narrow_pending_at(si, NarrowMap::Narrowed, &key, at_offset)
        })
    }

    /// The symbol accessors above, for a reader that knows the byte offset it is
    /// asking about: a fact recorded by an early exit only counts past the guard.
    /// Finds the nearest scope, from `scope_idx` outward, whose `kind` fact for
    /// `sym_idx` (`has` tests the map) is in effect at `at_offset`.
    fn symbol_fact_scope_at(&self, kind: NarrowMap, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32, has: impl Fn(ScopeIndex) -> bool) -> Option<ScopeIndex> {
        let target = NarrowTarget::Symbol(sym_idx);
        ancestor_scopes(scopes, scope_idx).find(|&si| has(si) && !self.narrow_pending_at(si, kind, &target, at_offset))
    }

    pub fn is_symbol_narrowed_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> bool {
        let key = NarrowTarget::Symbol(sym_idx);
        self.symbol_fact_scope_at(NarrowMap::Narrowed, scopes, sym_idx, scope_idx, at_offset,
            |si| self.narrowed.get(&si).is_some_and(|s| s.contains(&key))).is_some()
    }

    pub fn is_symbol_falsy_narrowed_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> bool {
        let key = NarrowTarget::Symbol(sym_idx);
        self.symbol_fact_scope_at(NarrowMap::FalsyNarrowed, scopes, sym_idx, scope_idx, at_offset,
            |si| self.falsy_narrowed.get(&si).is_some_and(|s| s.contains(&key))).is_some()
    }

    pub fn is_symbol_truthy_narrowed_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> bool {
        self.symbol_fact_scope_at(NarrowMap::TruthyNarrowed, scopes, sym_idx, scope_idx, at_offset,
            |si| self.truthy_narrowed_symbols.get(&si).is_some_and(|s| s.contains(&sym_idx))).is_some()
    }

    pub fn get_type_narrowing_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> Option<&ValueType> {
        let key = NarrowTarget::Symbol(sym_idx);
        let si = self.symbol_fact_scope_at(NarrowMap::TypeNarrowed, scopes, sym_idx, scope_idx, at_offset,
            |si| self.type_narrowed.get(&si).is_some_and(|m| m.contains_key(&key)))?;
        self.type_narrowed.get(&si)?.get(&key)
    }

    pub fn get_type_filtering_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> Option<&ValueType> {
        let si = self.symbol_fact_scope_at(NarrowMap::TypeFiltered, scopes, sym_idx, scope_idx, at_offset,
            |si| self.type_filtered_symbols.get(&si).is_some_and(|m| m.contains_key(&sym_idx)))?;
        self.type_filtered_symbols.get(&si)?.get(&sym_idx)
    }

    pub fn get_type_stripping_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> Option<&ValueType> {
        let key = NarrowTarget::Symbol(sym_idx);
        let si = self.symbol_fact_scope_at(NarrowMap::TypeStripped, scopes, sym_idx, scope_idx, at_offset,
            |si| self.type_stripped.get(&si).is_some_and(|m| m.contains_key(&key)))?;
        self.type_stripped.get(&si)?.get(&key)
    }

    /// Every narrowing fact recorded directly on `scope`, with its type for the
    /// maps that carry one.
    pub fn facts_in(&self, scope: ScopeIndex) -> HashMap<(NarrowMap, NarrowTarget), Option<ValueType>> {
        let mut out: HashMap<(NarrowMap, NarrowTarget), Option<ValueType>> = HashMap::default();
        for (kind, map) in [(NarrowMap::Narrowed, &self.narrowed), (NarrowMap::FalsyNarrowed, &self.falsy_narrowed)] {
            out.extend(map.get(&scope).into_iter().flatten().map(|t| ((kind, t.clone()), None)));
        }
        for (kind, map) in [(NarrowMap::TypeNarrowed, &self.type_narrowed), (NarrowMap::TypeStripped, &self.type_stripped)] {
            out.extend(map.get(&scope).into_iter().flatten().map(|(t, vt)| ((kind, t.clone()), Some(vt.clone()))));
        }
        out.extend(self.truthy_narrowed_symbols.get(&scope).into_iter().flatten()
            .map(|&s| ((NarrowMap::TruthyNarrowed, NarrowTarget::Symbol(s)), None)));
        out.extend(self.type_filtered_symbols.get(&scope).into_iter().flatten()
            .map(|(&s, vt)| ((NarrowMap::TypeFiltered, NarrowTarget::Symbol(s)), Some(vt.clone()))));
        out
    }

    /// Make the facts `scope` gained or changed since `before` take effect at
    /// `from_offset` for the `*_at` readers; unchanged facts keep their extent.
    pub fn gate_new_facts(&mut self, scope: ScopeIndex, before: &HashMap<(NarrowMap, NarrowTarget), Option<ValueType>>, from_offset: u32) {
        let new: Vec<(NarrowMap, NarrowTarget)> = self.facts_in(scope).into_iter()
            .filter(|(fact, vt)| before.get(fact) != Some(vt))
            .map(|(fact, _)| fact)
            .collect();
        if new.is_empty() { return; }
        let offsets = self.narrow_from_offset.entry(scope).or_default();
        for fact in new {
            offsets.insert(fact, from_offset);
        }
    }

    // NOTE: Field-chain lookups allocate a Vec<String> for the NarrowTarget key on
    // each call. A borrowed lookup key (via Borrow trait or NarrowTargetRef) could
    // avoid this if profiling shows these ancestor-scope walks as a hotspot.
    pub fn is_field_chain_narrowed(&self, scopes: &[Scope], sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex) -> bool {
        // Exact match only: narrowing `a.b` must NOT cascade to `a.b.c`.
        // The intermediate expression (`a.b`) already gets StripNil/StripFalsy
        // at its own lowering step; applying it again to the outer access
        // would incorrectly strip nil from the sub-field's declared type.
        // `NarrowTarget`'s `Eq` gives this exact-match for free.
        scope_set_contains(&self.narrowed, scopes, &NarrowTarget::Field(sym_idx, chain.to_vec()), scope_idx)
    }

    pub fn is_field_falsy_narrowed(&self, scopes: &[Scope], sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex) -> bool {
        scope_set_contains(&self.falsy_narrowed, scopes, &NarrowTarget::Field(sym_idx, chain.to_vec()), scope_idx)
    }

    /// Returns the RHS expr of the most recent assignment to this field chain
    /// (innermost scope wins). Used by lowering to emit `Expr::AssignNarrow`.
    pub fn get_field_assignment_narrow_rhs(&self, scopes: &[Scope], sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex) -> Option<crate::types::ExprId> {
        let key = NarrowTarget::Field(sym_idx, chain.to_vec());
        ancestor_scopes(scopes, scope_idx)
            .find_map(|si| self.field_assignment_narrowed.get(&si)?.get(&key).copied())
    }

    /// Whether a scope has a fresh narrowing entry for `sym_idx` (a re-narrowing
    /// after a reassignment override). Reads the merged `narrowed`/`falsy_narrowed`
    /// (Symbol entries) and `type_narrowed` (Symbol entries OR any Field rooted at `sym_idx`).
    fn has_fresh_narrowing(&self, si: ScopeIndex, sym_idx: SymbolIndex) -> bool {
        let sym = NarrowTarget::Symbol(sym_idx);
        self.narrowed.get(&si).is_some_and(|s| s.contains(&sym))
            || self.falsy_narrowed.get(&si).is_some_and(|s| s.contains(&sym))
            || self.type_narrowed.get(&si).is_some_and(|m| {
                // O(n) scan over type_narrowed keys; acceptable since narrowing maps
                // are typically small. A secondary index could avoid this if needed.
                m.contains_key(&sym) || m.keys().any(|t| matches!(t, NarrowTarget::Field(s, _) if *s == sym_idx))
            })
    }

    /// Scope-chain override check used during the mutable analysis phase.
    pub fn is_narrowing_overridden(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        let override_scope = ancestor_scopes(scopes, scope_idx)
            .find(|si| self.narrowing_overridden.get(si).is_some_and(|m| m.contains_key(&sym_idx)));
        let Some(override_scope) = override_scope else { return false; };
        if override_scope == scope_idx { return true; }
        // Override is in a strict ancestor. Check if any scope between here and the
        // override has a fresh narrowing entry (e.g. from a new `if x then` or
        // `type(x) == "t"` guard).
        for si in ancestor_scopes(scopes, scope_idx) {
            if si == override_scope { break; }
            if self.has_fresh_narrowing(si, sym_idx) {
                return false;
            }
        }
        true
    }

    /// Position-aware override check: returns true only if the override was set at or before `at_offset`.
    /// However, if any scope between the override and the querying scope (exclusive of
    /// the override scope, inclusive of the querying scope) has a fresh narrowing entry
    /// for the symbol, the override doesn't apply — the new guard re-establishes
    /// narrowing after the reassignment.
    pub fn is_narrowing_overridden_at(&self, scopes: &[Scope], sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> bool {
        let override_scope = ancestor_scopes(scopes, scope_idx)
            .find(|si| self.narrowing_overridden.get(si)
                .and_then(|m| m.get(&sym_idx))
                .is_some_and(|&off| off <= at_offset));
        let Some(override_scope) = override_scope else { return false; };
        if override_scope == scope_idx { return true; }
        for si in ancestor_scopes(scopes, scope_idx) {
            if si == override_scope { break; }
            if self.has_fresh_narrowing(si, sym_idx) {
                return false;
            }
        }
        true
    }
}

// ── Core IR database ─────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct Ir {
    pub framexml_enabled: bool,
    pub ext: Arc<PreResolvedGlobals>,
    // The 5 per-file arenas are private to the `analysis` module. Builders and
    // queries live in descendant modules (`build_ir`, `resolve`, `queries`, …) and
    // can still touch them, but post-build consumers *outside* `analysis`
    // (diagnostics in this crate; doc_gen, stub_gen, the LSP main loop, plugins in
    // higher crates) must read through the routing/iterator surface above
    // (`sym`/`func`/`expr`/`table`/`scope`, `local_*`, `get_symbol`,
    // `scope_at_offset`, `ancestor_scopes`, `scope0_*`) — the crate's `pub` API now.
    // Keep these fields private; do not widen them.
    scopes: Vec<Scope>,
    symbols: Vec<Symbol>,
    functions: Vec<Function>,
    tables: Vec<TableInfo>,
    exprs: Vec<Expr>,
    pub block_scopes: Vec<(u32, u32, ScopeIndex)>,
    /// `(symbol, version)` pairs whose version only refines the type for a
    /// control-flow region. Versions pushed by `push_type_narrowed_version` carry a
    /// fixed `resolved_type` and no `type_source`, so the expression-shape test in
    /// [`Self::is_narrowing_only_version`] can't classify them; without this a guard
    /// narrowing made inside a branch looks like a reassignment and escapes it.
    narrowing_only_versions: HashSet<(SymbolIndex, usize)>,
    /// `(symbol, version)` pairs whose version restores an earlier one after a
    /// narrowed `and`/`or` operand ([`Self::push_alias_version`]).
    restored_versions: HashSet<(SymbolIndex, usize)>,
    /// `TypeFilter` expressions a class guard (`x:IsObjectType("Button")`) put on a
    /// variable: where nothing types the variable, the guard's class is its type. An
    /// equality with a class-typed value isn't one — it proves the class, but not
    /// that the value has nothing more.
    class_guard_filters: HashSet<ExprId>,
    /// Versions writing a global a built-in stub declares, with the stub's
    /// symbol. See [`Self::stub_global_write`].
    stub_global_writes: HashMap<(SymbolIndex, usize), SymbolIndex>,
    /// Creation-order window `[from, to)` of versions that `version_for_scope`
    /// hides unless they were created in the queried scope. Set while an if-chain's
    /// early-exit narrowing is applied after its branch bodies were lowered, so the
    /// versions those bodies created don't become narrowing bases for the code
    /// after the chain.
    hidden_versions: Option<(u32, u32)>,
    /// Class name → table: the file's own `@class`es layered over `ext.classes`.
    pub classes: layered_map::LayeredMap<TableIndex>,
    /// Alias name → type: the file's own `@alias`es layered over `ext.aliases`.
    pub aliases: layered_map::LayeredMap<ValueType>,
    /// String-literal completion suggestions for "open" string-enum aliases
    /// (`@alias Foo string` + `---|"a"` lines) — both stub aliases imported from
    /// `ext` and file-local ones. The resolved type collapses `string | "literal"`
    /// to bare `string`, losing the completion values (see the mirror field on
    /// `PreResolvedGlobals`); they are kept here keyed by alias name for
    /// string-argument completion. Layered over `ext.alias_string_literals`.
    pub alias_string_literals: layered_map::LayeredMap<Vec<String>>,
    /// The raw `fun(...)` of each function alias this file declares, for the
    /// consumers that read a signature from an annotation (`extract_fun_sig`);
    /// `ext.alias_fun_types` holds the workspace's and stubs'.
    pub alias_fun_types: HashMap<String, crate::annotations::AnnotationType>,
    /// Raw annotation types and type params for parameterized aliases (e.g. @alias Foo<K,V> V[]).
    pub parameterized_aliases: HashMap<String, (Vec<String>, crate::annotations::AnnotationType)>,
    /// Per-param constraints for parameterized aliases (parallel to the type params
    /// in `parameterized_aliases`). `@alias Box<T: Frame>` records
    /// `[Some(("Frame", parsed_type))]`. Pre-parsed at registration time to avoid
    /// re-parsing on every use-site check.
    /// Used by `generic-constraint-mismatch` to enforce alias type-argument bounds.
    pub parameterized_alias_constraints: HashMap<String, Vec<Option<(String, crate::annotations::AnnotationType)>>>,
    /// Raw annotation types for aliases whose body is a tuple or union-of-tuples
    /// (new-style multi-return aliases, e.g. `@alias Result (true, T) | (false, string)`).
    /// Not stored in `aliases` because tuples don't have a single `ValueType`.
    /// Resolved at `@return Name` / `fun(): Name` use sites.
    pub tuple_form_aliases: HashMap<String, crate::annotations::AnnotationType>,
    pub string_literals: HashMap<ExprId, String>,
    pub number_literals: HashMap<ExprId, String>,
    /// Original boolean value of a bare boolean-literal table-constructor field,
    /// keyed by the *widened* expr id it was replaced with at lowering. A bare
    /// `{ok = true}` field widens to generic `boolean` (see `lower_expression`)
    /// so structurally-identical constructors converge in inferred unions; this
    /// map preserves the pre-widening value so an expected *literal* field type
    /// can still be compared precisely (mirrors `string_literals`/`number_literals`,
    /// which never lose their value because those families lower generic already).
    pub boolean_literals: HashMap<ExprId, bool>,
    pub table_ranges: HashMap<(u32, u32), TableIndex>,
    /// Per-file overlay: user-added fields on external tables (indices >= EXT_BASE).
    pub overlay_fields: HashMap<TableIndex, HashMap<String, FieldInfo>>,
    /// The nameless copy of each built table named after its builder class, which is
    /// what `built` in a `@return` type is there (`Analysis::built_generic_type`).
    pub nameless_built: HashMap<TableIndex, TableIndex>,
    /// Bracket-keyed field pairs `[key_expr] = value_expr` from table constructors.
    /// Stored per-table for deferred `table<K, V>` type inference in Phase 2.
    pub bracket_key_fields: HashMap<TableIndex, Vec<(ExprId, ExprId)>>,
    /// `@returns-enum` call → the table its string-literal arguments synthesize
    /// (`resolve_call.rs::try_returns_enum`). Memoized so the fixpoint reuses one
    /// table per call; also lets `undefined-field` treat `local E = MakeEnum(...)`
    /// as the closed record its equivalent table constructor would be.
    pub enum_call_tables: HashMap<ExprId, TableIndex>,
    /// Local `@class`/`@enum` tables declared over a string-literal call that the
    /// declared `@returns-enum` name chains didn't confirm (e.g. an aliased callee),
    /// keyed by the call's first argument offset. `try_returns_enum` fills the class
    /// from the call's table if the callee turns out to be `@returns-enum`.
    pub pending_enum_classes: HashMap<u32, TableIndex>,
    /// Bracket-indexed access sites for `nil-index` diagnostic.
    /// Each entry is (key_expr_id, key_start, key_end) covering both reads and writes.
    pub bracket_index_sites: Vec<(ExprId, u32, u32)>,
    /// Bracket-indexed table expression sites for `need-check-nil` diagnostic.
    /// Each entry is (bracket_expr_id, table_expr_id, base_start, base_end).
    /// `bracket_expr_id` is used for and-guard suppression lookup;
    /// `table_expr_id` resolves the base type to check for nil.
    pub bracket_table_sites: Vec<(ExprId, ExprId, u32, u32)>,
    /// The writes `t[k] = v` and, where `t` is no plain variable or its table isn't known
    /// at build time, `t.k = v`, which write an element if `t` is a map or list. Other
    /// `t.k = v` are only `field_assignments`.
    pub element_write_sites: Vec<ElementWriteSite>,
    /// Binary-op sites for `invalid-op` and `redundant-or`/`redundant-and` diagnostics.
    /// Covers arithmetic, concatenation, comparison (ordered and equality), and
    /// logical ops. Equality (`==`/`~=`) has no built-in consumer — it is recorded
    /// so the plugin query layer can recover a comparison's source range.
    pub binary_op_sites: Vec<BinaryOpSite>,
    /// Condition sites for `redundant-condition` diagnostics.
    /// Covers `if`/`elseif` and `while` conditions.
    pub condition_sites: Vec<ConditionSite>,
    /// Unary-op sites: `#` (for `invalid-op`, `need-check-nil`, and `secret-access`)
    /// and unary minus (for `secret-arithmetic`).
    /// Each entry is (unary_op_expr_id, start, end).
    pub unary_op_sites: Vec<(ExprId, u32, u32)>,
    /// Field reads, bracket reads, method calls, and calls, by receiver (for
    /// `secret-access`).
    pub access_sites: Vec<AccessSite>,
    /// Numeric `for` loop start/limit/step expressions (for `secret-comparison`).
    /// Each entry is (expr_id, start, end).
    pub numeric_for_bound_sites: Vec<(ExprId, u32, u32)>,
    /// `@cast` targets that named no variable when the cast was applied, so the
    /// cast has no effect (for `unknown-cast-variable`). Each entry is the name,
    /// its (start, end), and the scope the cast was applied in.
    pub unknown_cast_vars: Vec<(String, u32, u32, ScopeIndex)>,
    /// Source ranges for local @class declarations (class name → (start, end) byte offsets).
    pub class_def_ranges: HashMap<String, (u32, u32)>,
    /// Maps @class annotation byte offset → TableIndex for positional disambiguation
    /// when multiple `@class` declarations share the same name in one file.
    pub class_table_by_offset: HashMap<u32, TableIndex>,
    /// Symbols annotated with `@class` (class definitions) → the class each declares.
    /// Field assignments on these symbols define class fields, not inject foreign
    /// fields — `inject-field` skips them.
    pub class_def_symbols: HashMap<SymbolIndex, TableIndex>,
    /// Fields declared as ones an instance may leave unset (`---@field f? fun()`)
    /// whose type a function defined on the class's own table replaced
    /// (`place_function`): a table literal passed for the class needn't have
    /// them.
    pub omittable_functions: HashSet<(TableIndex, String)>,
    /// The declarations of the fields functions this file defines on them took the place
    /// of (`place_function`), for what is written there later.
    pub replaced_declarations: HashMap<(TableIndex, String), FieldInfo>,
    /// Symbols that are function parameters (from `Function.args`). Used by
    /// `is_open_literal_union_symbol` to restrict open-contract semantics to
    /// `@param` annotations (an open contract: caller can pass unlisted values),
    /// excluding `@type` annotations on locals (a closed assertion).
    pub param_symbols: HashSet<SymbolIndex>,
    /// Name-token start → declared version, for each parameter whose name repeats
    /// an earlier one in its list (see [`Function::param_version`]). Every other
    /// parameter declares version 0.
    pub repeated_param_versions: HashMap<u32, usize>,
    /// The `@param`s each method takes from the one it overrides (`overrides.rs`),
    /// which `Function::param_annotations` holds beside the ones written on it.
    pub inherited_params: HashMap<FunctionIndex, overrides::Inherited>,
    /// Symbols introduced by a lexical binding statement (`local` declaration,
    /// `local function`, for-loop variable, function parameter) — as opposed to
    /// implicit globals, which are created by [`Self::insert_or_version_symbol`].
    /// A lexical local's scope begins *after* its declaring statement, so
    /// [`Self::get_symbol_at`] hides such a symbol from reads that textually
    /// precede its declaration (a forward reference resolves to the outer/global
    /// binding, or is `undefined-global`). Implicit globals are excluded so a
    /// forward reference to a global assigned later in the file stays legal.
    pub local_decl_symbols: HashSet<SymbolIndex>,
    /// Source ranges for local @alias declarations (alias name → (start, end) byte offsets).
    pub alias_def_ranges: HashMap<String, (u32, u32)>,
    /// Monotonic counter for ordering scope and version creation. Used to prevent
    /// closure bodies from seeing variable versions created after the closure's scope.
    pub next_creation_order: u32,
    /// Table index for the `_G` global environment table. Field access on this table
    /// redirects to scope0 symbol lookup. Computed once at analysis construction.
    pub g_table_idx: Option<TableIndex>,
    pub field_assignments: Vec<FieldAssignment>,
    /// Writes to a field of a table field (`self.header.cells = ...`), read by
    /// the cross-file `@class` field harvest. See `SubFieldWrite`.
    pub sub_field_writes: Vec<SubFieldWrite>,
    /// The value each assignment target is written, by the start of the target's
    /// last name (`f` in `t.f = v`, `X` in `X = v`): what the cross-file slot
    /// harvest types a namespace or global field, or a global, by (`deferred.rs`).
    pub target_values: HashMap<u32, ExprId>,
    /// The operands of a write's `or` chain reading the target itself (`t.f` in
    /// `t.f = t.f or {}`, `DB` in `DB = DB or {}`): the value already there, no
    /// value the write gives it ([`Self::typed_operands`]).
    pub self_reads: HashSet<ExprId>,
    /// The version of a field write's root the write goes through, by the root's
    /// start: hover at a reassigned root keeps the declaration's version, while
    /// cross-file readers adopt this one (`AnalysisResult::adopt_write_root_versions`).
    pub write_root_versions: HashMap<u32, usize>,
    /// The scan's copy of each table of this file a file-level write exports
    /// (`ns.M = M`, see `ctor_overlays`): a field the file's table lacks, written
    /// by another file through the export, is read off the copy.
    pub exported_tables: HashMap<TableIndex, TableIndex>,
    /// The workspace class's own table each table of this file standing for the
    /// class is, by the file's table: a declaration of it (`---@class C` on a local),
    /// or a plain global table it defines that is the class by its name (a mixin,
    /// `FooMixin = {}`, an XML `mixin=` or `CreateFromMixins` makes one). A field the
    /// file's table lacks that the class's own table holds (an XML template's
    /// `parentKey` child, another file's write) is read off it.
    pub class_tables: HashMap<TableIndex, TableIndex>,
    /// The other way for this file's declarations of workspace classes: the
    /// workspace class's table to the file's own, in order (each `---@class C` on a
    /// local is a table of its own). A value of the class from another file (a
    /// harvested return, a list's element) holds the fields this file writes as its
    /// own do: a write through it lands on the file's table writing the field
    /// (`Ir::own_class_field`), which the file's harvest reads it by, as readers of
    /// the class do.
    pub class_stand_ins: HashMap<TableIndex, Vec<TableIndex>>,
    /// Set once the fixpoint and the passes after it have placed every write: from
    /// then on (hover, diagnostics, `crossfile-types`) a read through a workspace class
    /// of a field this file writes on its own table reads it there (`stand_in_field`).
    pub stand_ins_settled: bool,
    /// The assignment targets whose value an author annotation types (`---@type`,
    /// `---@class`), by the same offset, with the type it gives a field write where
    /// the build resolved one: the slot harvest gives the slot that type, the one
    /// the file reads (a function body's write, which the scan sees only exist),
    /// else leaves the slot the scan's.
    pub annotated_targets: HashMap<u32, Option<ValueType>>,
    /// Each field write target's name chain, root first, and scope: the field
    /// read there (its hover, a write's diagnostics) sees what other files write
    /// it once warmed (`warm_slot_write_targets`).
    pub field_write_targets: Vec<(ScopeIndex, Vec<String>)>,
    /// The table holding the methods defined through a field a call is assigned
    /// (`R.f = Call()` + `function R.f:m()`), by that call. See
    /// [`Self::call_object_table`].
    pub call_objects: HashMap<ExprId, TableIndex>,
    /// The table holding what files write on the global a call creates by name
    /// (`PreResolvedGlobals::call_global_instances`), by that call: the call's
    /// object is the global's, so a local it initializes reads those members as
    /// the global does (`deferred::with_instance_table`).
    pub created_global_instances: HashMap<ExprId, TableIndex>,
    /// What the call creating a global says of its object, by the table of what files
    /// write on it, for each one this file reads a field of ([`Self::note_instance_call`]).
    pub instance_calls: HashMap<TableIndex, deferred::InstanceCall>,
    /// What a read of a generic class's field binds the class's params to, by the
    /// read (`box.value` with `---@type Box<number>` and `---@field value T`:
    /// `number`; `bind_field_class_params`). The query-side resolver reads it,
    /// since a fixpoint pass that clears the expression cache leaves reads it
    /// doesn't revisit uncached.
    pub bound_field_reads: HashMap<ExprId, ValueType>,
    /// The type args a read of a field declared as a generic class with its
    /// declaring class's params carries, bound by the read's receiver
    /// (`---@field inner Box<T>` read through `Outer<number>`: `[number]`), for
    /// the query side (`get_type_args_for_expr`). Only for display: the fixpoint
    /// recomputes them, since the receiver's args may still refine.
    pub bound_field_type_args: HashMap<ExprId, Vec<ValueType>>,
    /// The generic classes each return slot of the file's functions declares with type
    /// args (`---@return Query<Row>`), with the args resolved.
    pub returned_class_args: HashMap<(FunctionIndex, usize), DeclaredClassArgs>,
    /// Calls whose object a `@narrows-arg` call changes in place (`local f =
    /// CreateFrame(...)` + `Mixin(f, M)`, or `t.f = CreateFrame(...)` +
    /// `Mixin(t.f, M)`), by the call's start: the last such call, whose type is
    /// the object's from then on (the cross-file call harvest reads it).
    pub narrowed_calls: HashMap<u32, ExprId>,
    /// Statement calls the build gave a narrowing of one of their arguments
    /// (`@narrows-arg`), with that argument's position among the call's arguments.
    /// A callee the build can't read (`LibStub("X"):Embed(t)`) is only a candidate:
    /// such a call resolves to the narrowed argument's own type unless it reaches a
    /// function narrowing that argument (`Analysis::narrowing_call_applies`).
    pub narrowing_calls: HashMap<ExprId, usize>,
    /// The [`Self::narrowing_calls`] whose callee the build couldn't read, only
    /// resolution: their versions stay volatile through the fixpoint, so a callee
    /// resolving late still narrows.
    pub narrowing_candidates: HashSet<ExprId>,
    /// Fields a narrowing call typed (`Mixin(self.x, M)`, `Lib:Embed(self.x)`) by
    /// their receiver table: the field reads `base & M` while its write holds only
    /// the base, which `field-type-mismatch` accepts.
    pub narrowed_fields: HashSet<(TableIndex, String)>,
    /// Class fields this file's view of the class types by the `---@type` on a write
    /// through one value of it (`local row = CreateFrame(...)`, `row.label = x ---@type
    /// T`). Reads take that type, but it declares nothing for the class's other values
    /// (`Self::declared_field`).
    pub cast_fields: HashSet<(TableIndex, String)>,
    pub call_resolutions: HashMap<ExprId, CallResolution>,
    /// The calls, one for each return slot, that return a `T[K]` of a generic they leave
    /// unbound (`CallResolution::unbound_generics`).
    pub unbound_access_calls: HashSet<ExprId>,
    /// The type args of the generic classes a workspace function returns, by return slot
    /// (empty: unknown), as its defining file infers them (`DeferredSig::return_type_args`).
    pub harvested_return_type_args: HashMap<FunctionIndex, Vec<Vec<ValueType>>>,
    pub and_guarded_call_exprs: HashSet<ExprId>,
    /// The callee of a method call on a field written before it (`t.f = function() end`
    /// then `t:f()`) → the value written, which the call runs: `need-check-nil` reads
    /// whether it may be nil, and a field declared a bare `function` takes its signature.
    /// Kept beside the callee, not wrapped around it as for a read (`Expr::AssignNarrow`):
    /// call resolution takes the receiver from the callee's own expression.
    pub assigned_method_callees: HashMap<ExprId, ExprId>,
    /// Every expression evaluated only under a short-circuit `and` chain's
    /// flavor guard (all exprs lowered for the RHS of `guard and rhs`), mapped
    /// to the effective flavor mask there (intersected across nested chains).
    /// Consult before `active_flavors_at`.
    pub and_guarded_flavor_exprs: HashMap<ExprId, u8>,
    /// Source ranges of those right operands with their chain's flavor mask, for
    /// queries that only have an offset (hover, inlay hints).
    pub and_guarded_flavor_ranges: Vec<(u32, u32, u8)>,
    /// Code guarded by `@secret-clears` / `@secret-restriction-guard` results
    /// (`secret_context.rs`).
    pub secret_context_regions: Vec<secret_context::SecretContextRegion>,
    /// Function body scopes, where secret context regions stop (filled after
    /// building when there are regions).
    pub function_body_scopes: HashSet<ScopeIndex>,
    pub and_guarded_nil_check_exprs: HashSet<ExprId>,
    pub assign_nil_check_bases: Vec<(ExprId, u32, u32)>,
    pub symbol_type_annotations: HashMap<SymbolIndex, ValueType>,
    /// The type an assignment's own `---@type` gives the version it writes, by symbol and
    /// version. A declaration's is in [`Self::symbol_type_annotations`].
    pub written_type_annotations: HashMap<(SymbolIndex, usize), ValueType>,
    /// Locals declared with `---@type T!` (lateinit). The resolved type is the
    /// nil-stripped inner, but the runtime value can start as nil and be
    /// initialized later, so `if not x then x = init() end` is not redundant.
    pub lateinit_symbols: HashSet<SymbolIndex>,
    /// The entry versions through which a function reads a local declared
    /// outside it, keyed by `(symbol, version)` (see `upvalues.rs`).
    pub upvalue_entries: HashMap<(SymbolIndex, usize), upvalues::UpvalueEntry>,
    /// The `BranchMerge`s typing `upvalue_entries`: unresolved, not `any`, while
    /// none of their writes has resolved.
    pub upvalue_merges: HashSet<ExprId>,
    /// Versions of a local that a `local` statement repeating its name in the
    /// same scope starts (see `insert_symbol`).
    pub local_redeclarations: HashSet<(SymbolIndex, usize)>,
    /// Tables of this file whose key type was inferred from keyed writes after
    /// their constructor (`set[k] = true`). Those keys don't limit the keys the
    /// table is read with, as a lookup with another key only misses, so they
    /// don't type a parameter used as one (backward param-type inference).
    pub write_keyed_tables: HashSet<TableIndex>,
    /// Scope in which each VarArgs expression was created (for event-param narrowing).
    pub varargs_scope: HashMap<ExprId, ScopeIndex>,
    /// The reads of a function's `...`, and the calls passing it on (`select(i, ...)`),
    /// typed by what it is declared to hold: nil all the same where the caller passes
    /// fewer values, like an element past a list's end.
    pub declared_vararg_reads: HashSet<ExprId>,
    /// Display alias for event type parameters. When a symbol's type is `String(None)`
    /// but originated from an event type alias (e.g. `FrameEvent`, `WowEvent`),
    /// this stores the alias name so hover shows `WowEvent` instead of `string`.
    /// Key is (SymbolIndex, version_index).
    pub event_type_display: HashMap<(SymbolIndex, usize), String>,
    /// Per-file override for the addon namespace table. When set (multi-addon
    /// workspace), this file uses its own addon's table instead of the global
    /// `ext.addon_table_idx`. Set via `AnalysisConfig::addon_table_override`.
    pub addon_table_override: Option<TableIndex>,
    /// This file's tables standing for the addon namespace: one per file-level
    /// `local _, ns = ...` / `select(2, ...)` (see [`Self::push_addon_ns_view`]).
    pub addon_ns_views: HashSet<TableIndex>,
    /// Addon folder name for typing the first file-level `...` vararg as a
    /// string literal (e.g. `"MyAddon"` instead of `string`).
    pub addon_folder_name: Option<String>,
    /// The analyzed file's path, as the workspace scan records it
    /// (`AnalysisConfig::file_path`).
    pub file_path: Option<std::path::PathBuf>,
    /// The [`crate::types::text_hash`] of the analyzed text: the version of the file
    /// the locations this analysis finds are offsets into
    /// (`ExternalLocation::analyzed_in`).
    pub source_hash: u64,
    /// Maps string-literal ExprIds to their `expression<C, R>` context.
    /// Populated during call resolution when a string arg matches an
    /// `expression<C, R>` parameter annotation.
    pub expression_args: HashMap<ExprId, ExpressionArg>,
    /// Functions that have synthesized return-only overloads (from correlated
    /// return inference). `Any` values in their overloads are unrefined
    /// placeholders, not the intended type.
    pub synthesized_overload_funcs: HashSet<FunctionIndex>,
    /// Maps table constructor indices to their expected class table indices.
    /// Populated during type resolution from `@type`, function call arguments,
    /// and bracket assignments on `table<K, V>` typed tables.
    pub tc_expected_class: HashMap<TableIndex, Vec<TableIndex>>,
    /// Subset of `tc_expected_class` keys whose constructor flows in as a *function
    /// argument* (Case 2). A plain table literal passed where a class with methods
    /// is expected cannot be a real instance (it lacks the methods that would be
    /// called on it), so `missing_fields` requires the class's methods for these —
    /// the strict counterpart of the lenient `@type`/assignment contexts, which
    /// keep the construct-then-Mixin idiom working.
    pub tc_arg_constructors: crate::collections::HashSet<TableIndex>,
    /// Subset of `tc_expected_class` keys expected to be an intersection
    /// (`---@param v A & B`): the constructor must satisfy every class it lists,
    /// not one of them as for a union.
    pub tc_intersection_constructors: crate::collections::HashSet<TableIndex>,
    /// Table constructor → the `@class` table its fields were merged into
    /// (`---@class Foo` / `local Foo = { … }`), recorded by
    /// `merge_runtime_fields_into_class`. Find-references/rename use it to tie a
    /// constructor key to the class field it defines.
    pub ctor_merged_class: HashMap<TableIndex, TableIndex>,
    /// Start offset of a `---@field` comment → the local class table it declares
    /// a field on. Find-references/rename use it to treat the annotation's name
    /// as a reference to that field.
    pub field_annotation_owner: HashMap<u32, TableIndex>,
    /// `(class table, field name)` pairs for placeholder class fields that were
    /// *synthesized from a table-constructor value* the annotation scan could only
    /// type coarsely — `any` for one it couldn't type (e.g. `---@class C` /
    /// `local c = { x = OTHER.field }`), bare `table` for a nested constructor
    /// (`{ sub = { ... } }`) — as opposed to a user-written `---@field x any` /
    /// `---@field x table` or a type on the entry itself (`---@type table`).
    /// Only these may be upgraded to the runtime constructor's real value in
    /// `merge_runtime_fields_into_class`; a declared type is kept. Populated in
    /// `prescan_classes_and_aliases`.
    pub ctor_placeholder_fields: crate::collections::HashSet<(TableIndex, String)>,
    /// Bracket assignments where the target table couldn't be resolved in Phase 1
    /// (e.g. `local NPCs = private.Data.NPCs; NPCs[1] = { ... }`). Deferred to
    /// Phase 2 where resolved_type is available. (root_name, scope_idx, val_expr)
    pub pending_bracket_assigns: Vec<(String, ScopeIndex, ExprId)>,
    /// This file's tables whose elements read `any` once nothing types them:
    /// those written to a field over the workspace scan's bare `table` for it
    /// (`type_scanned_fields_by_own_writes`, …), read as through the scan's
    /// type, and maps held in a field, which their writes don't type
    /// (`collect_deferred_element_writes`).
    pub unknown_element_tables: HashSet<TableIndex>,
    /// The member reads on each backward-inferred param that its inferred type
    /// lacks (`pin:OnReleased()` after passing `pin` where a `Frame` is expected),
    /// as their names' starts: the argument is more than that type, so
    /// `undefined-field` leaves them alone.
    pub reads_beyond_inferred_params: HashMap<SymbolIndex, Vec<u32>>,
    /// The `[k] = v` constructors among those written over the scan's type
    /// (`mark_unknown_element_tables`), or to a field other files read through the
    /// table-field harvest (`mark_harvested_field_maps`). Their writes type their
    /// elements only when they're of one kind (`map_entries_differ`): a settings map
    /// (`{ [A] = false, [B] = 5 }`) reads back as through the scan's `table`, as in
    /// other files, not as the union of every entry's type.
    pub scanned_field_maps: HashSet<TableIndex>,
    /// Bracket assignments into a table only a field holds (`self.items[k] = v`,
    /// or `l[k] = v` after `local l = self.items`): (table expr, key, value),
    /// resolved when the fixpoint starts (`collect_deferred_element_writes`) and
    /// kept for the class harvest (`deferred::accumulate_class_fields_in_file`).
    pub deferred_element_writes: Vec<(ExprId, ExprId, ExprId)>,
    /// The tables of this file each of its tables holds as elements, for the ones
    /// holding no other table: what a write through an element lands on (`t[k][j] = v`,
    /// `local e = t[k]; e.f[j] = v`). Found with the element writes
    /// (`collect_deferred_element_writes`).
    pub element_tables: HashMap<TableIndex, element_writes::ElementTables>,
    /// The tables this file builds empty as another's element (`t[k] = {}`), whose
    /// fields it may not all know.
    pub open_records: HashSet<TableIndex>,
    /// Per-file overlay of precise `Function`s for deferred (body-derived)
    /// external functions this file references. Populated lazily by the
    /// cross-file harvester (`ensure_overlay`): the value is the coarse external
    /// `Function` with its `return_annotations`/`overloads` replaced by the
    /// precise lifted types from the defining file's full analysis. `func()`
    /// consults this map first for external indices, so resolution, diagnostics,
    /// and hover all see the precise type without any `effective_*` plumbing.
    pub overlay: HashMap<FunctionIndex, Function>,
    /// Per-file overlay of precise `Symbol`s for external call-typed globals
    /// (`@creates-global` side-effect globals, `X = f(...)` globals) this file
    /// references. Populated lazily (`ensure_symbol_overlay`) by harvesting the
    /// call's resolved return type. The value is the coarse external `Symbol` with
    /// its last version's `resolved_type` replaced by the harvested type. `sym()`
    /// consults this map first for external indices, so resolution, diagnostics,
    /// hover, and completion all see the precise type.
    pub symbol_overlay: HashMap<SymbolIndex, Symbol>,
    /// The deferred call fields (by the table read and the field's coarse expr)
    /// `ensure_call_field_overlay` has consulted, so each is harvested once.
    pub call_fields_checked: HashSet<(TableIndex, ExprId)>,
    /// The workspace `@class` fields (by the table declaring them and the field's
    /// coarse expr) `ensure_field_overlay` has consulted, so each is harvested once.
    pub class_fields_checked: HashSet<(TableIndex, ExprId)>,
    /// The external functions `ensure_overlay` has consulted, so each signature is
    /// read once.
    pub signatures_checked: HashSet<FunctionIndex>,
    /// In a harvest analysis, the workspace functions this file defines by their
    /// external index, to their definitions here (`Ir::own_definition`), filled
    /// when the analysis starts resolving; `None` in a top-level analysis.
    pub own_definitions: Option<HashMap<FunctionIndex, FunctionIndex>>,
    /// The fields of this file's tables typed by its own writes over the type the
    /// workspace scan gave them (`type_scanned_fields_by_own_writes`), by the scanned
    /// field's coarse expr, for the table-field harvest (`harvest_table_fields`).
    pub scan_field_takeovers: HashMap<ExprId, (TableIndex, String)>,
    /// The deferred table fields (by the table read and the field's coarse expr)
    /// `ensure_table_field_overlay` has consulted, so each is harvested once.
    pub table_fields_checked: HashSet<(TableIndex, ExprId)>,
    /// The deferred slot fields (by the table read and the field's coarse expr)
    /// `ensure_slot_overlay` has consulted, so each is harvested once.
    pub slot_fields_checked: HashSet<(TableIndex, ExprId)>,
    /// The fields `ensure_built_field_overlay` has looked for, by the class's table.
    pub built_fields_checked: HashSet<(TableIndex, String)>,
    /// The fields (likewise) the call-field or table-field harvest typed, which
    /// the slot harvest leaves to them.
    pub harvest_refined_fields: HashSet<(TableIndex, ExprId)>,
    /// The fields (by their table) given members written onto their value: the ones
    /// this file writes (`Analysis::carry_own_sub_field_writes`), or, for a field it
    /// alone writes, the ones any of the class's files writes, through the harvest's
    /// carried type (`Analysis::fill_class_others`). A type inferred from the writes,
    /// never a constructor's contract (`missing-fields`).
    pub carried_fields: HashSet<(TableIndex, String)>,
    /// Of the `class_slots`, those (by primary write) this file writes on more than
    /// one of its copies of the class (`Self::class_copies`, and its overlay of the
    /// class) — of a class whose only Lua file this is, or one other files write too:
    /// the class and field, whose writes on all of them the field reads.
    pub class_peers: HashMap<ExprId, (TableIndex, String)>,
    /// Of the `class_peers`, those of a field only this file writes, which read a
    /// constructor's `nil` entry among the copies' writes too, as the class harvest
    /// reads them together (`deferred::accumulate_class_fields_in_file`).
    pub class_peers_with_nil: HashSet<ExprId>,
    /// For each slot field this file writes, by its workspace value: an expr typed
    /// by what the other files writing it write there, the file's own writes aside
    /// (`Ir::slot_field_other_writes`), or `None` when that is unknown.
    pub slot_others: HashMap<ExprId, Option<ExprId>>,
    /// The `@class` fields this file writes that other files write too, by the
    /// primary write of the file's copy: an expr typed by what the other files write
    /// there, or `None` when that says nothing — the field reads the file's own
    /// writes and those (`Analysis::fill_class_others`, `Ir::slot_union_exprs`).
    pub class_slots: HashMap<ExprId, Option<ExprId>>,
    /// Of `class_slots`, the fields only this file writes that read its writes over
    /// the scan's map of untyped elements (`deferred::table_past_own_writes`), with
    /// an expr typed by that map: what the field reads when a write makes the class
    /// harvest keep the map for other files (`Ir::slot_union_exprs`).
    pub own_map_slots: HashMap<ExprId, ExprId>,
    /// Of `own_map_slots`, those whose writes the fixpoint found to be a map of
    /// differing entries, where the table's element type may not be set yet
    /// (`Ir::writes_mixed_map`): they read the scan's map.
    pub own_map_kept: HashSet<ExprId>,
    /// Defining files this file harvested a deferred cross-file type from during
    /// analysis (a body-derived return, a `@creates-global`, a `@class` or table
    /// field, or a constructor generic type-arg — recorded by the `ensure_*_overlay` /
    /// field-type-args paths). The LSP uses it as a reverse dependency edge: when
    /// one of these files is edited in a way the coarse scan can't see (so no
    /// workspace rebuild fires), only the documents whose set contains the edited
    /// file are re-analyzed, instead of every open tab. Accumulated during resolve;
    /// nested harvest analyses record into their own (discarded) `Ir`.
    pub deferred_dep_files: crate::collections::HashSet<std::path::PathBuf>,
}

/// Metadata for a string literal argument annotated as `expression<C, R>`.
#[derive(Debug, Clone)]
pub struct ExpressionArg {
    /// Table indices whose fields are the expression's variables.
    /// Multiple indices when C is an intersection type (e.g. `expression<State & Builtins>`).
    pub table_idxs: Vec<TableIndex>,
    /// Optional expected return type from the `R` parameter.
    pub return_type: Option<ValueType>,
    /// Source range `(start, end)` of the string literal in the file.
    pub str_range: (u32, u32),
    /// True when the context type `C` contains a `self`/generic-param member that
    /// couldn't be bound to a concrete table, so `table_idxs` is only a partial view
    /// of the available fields. Hover/completion still use the resolved tables, but
    /// the `undefined-field`/return-type diagnostics must be suppressed to avoid
    /// false positives on fields supplied by the unresolved member.
    pub context_incomplete: bool,
}

/// Extract the inner content of a long-bracket block comment (`--[[...]]`, `--[=[...]=]`,
/// `--[==[...]==]`, etc.). Returns `None` if the text is not a valid long-bracket comment.
pub(super) fn block_comment_inner(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("--[")?;
    let level = rest.bytes().take_while(|&b| b == b'=').count();
    let rest = rest.get(level..)?;
    let rest = rest.strip_prefix('[')?;
    // Strip closing: ] + level*= + ]. Peel it off from the end rather than
    // splitting at a computed offset: an unterminated comment runs to the end of
    // the file, where `len - (level + 2)` can land inside a multi-byte character.
    let rest = rest.strip_suffix(']')?;
    let (rest, equals) = rest.split_at_checked(rest.len().checked_sub(level)?)?;
    if !equals.bytes().all(|b| b == b'=') {
        return None;
    }
    rest.strip_suffix(']')
}

/// Which writes type a slot field in a file writing it ([`Ir::slot_writes_choice`]),
/// each with the expr typing what the other files writing it write there, when known
/// ([`Ir::slot_others`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotWrites {
    /// The file's own writes, and the other files'.
    Own(Option<ExprId>),
    /// The other files' writes, else the scan's value for it.
    Scanned(Option<ExprId>),
}

/// The writes a field with `primary` and `extras` unions, given whether a `nil`
/// primary initializes it (`nil_primary`), and whether the primary is skipped. A
/// slot field's are [`Ir::slot_union_exprs`].
pub fn field_union_exprs(primary: ExprId, extras: &[ExprId], nil_primary: bool) -> (Vec<ExprId>, bool) {
    let skip_primary = !extras.is_empty() && nil_primary;
    let exprs = if skip_primary {
        extras.to_vec()
    } else {
        std::iter::once(primary).chain(extras.iter().copied()).collect()
    };
    (exprs, skip_primary)
}

/// Widens the types a field's writes give it (`types[from..]`) where one of them
/// didn't resolve and all the field is known to hold is a reset: the `nil`
/// initializer skipped for its reassignments (`skip_primary`), or the `nil` of the
/// writes that did resolve (`self.x = v` in one method, `self.x = nil` in another).
/// The field could hold any type.
pub fn widen_unknown_beside_reset(types: &mut Vec<ValueType>, from: usize, skip_primary: bool) {
    let written = &types[from..];
    let only_reset = !written.is_empty() && written.iter().all(|vt| matches!(vt, ValueType::Nil));
    if (skip_primary || only_reset) && !types.contains(&ValueType::Any) {
        types.push(ValueType::Any);
    }
}

/// Extract all `TableIndex` values reachable from a `ValueType`.
/// Handles both a plain `Table(Some(idx))` and a `Union` of tables.
/// Returns an empty vec for any other type.
pub(super) fn table_indices_from_type(vt: &ValueType) -> Vec<TableIndex> {
    match vt {
        ValueType::Table(Some(idx)) => vec![*idx],
        ValueType::Union(members) => members.iter().filter_map(|m| match m {
            ValueType::Table(Some(idx)) => Some(*idx),
            _ => None,
        }).collect(),
        _ => vec![],
    }
}

impl Ir {
    /// Read the cross-file index through `ext` in place of the one this IR was built
    /// against, display text included. `ext` must hold the same entries at the same
    /// indices: a rebuild of the same declarations that differs only in display text
    /// (doc comments, descriptions), as the LSP's display refresh makes. Anything
    /// else needs a new analysis.
    pub fn replace_ext(&mut self, ext: &Arc<PreResolvedGlobals>) {
        debug_assert_eq!(self.ext.arena_lens(), ext.arena_lens(), "replace_ext with an index of another shape");
        // This file's copies of the index's functions and fields (the harvest
        // overlays) carry the display text they were copied with.
        for (&idx, func) in &mut self.overlay {
            if idx.is_external() {
                func.take_display_text(ext.func(idx));
            }
        }
        for (&table_idx, fields) in &mut self.overlay_fields {
            if !table_idx.is_external() {
                continue;
            }
            let table = ext.table(table_idx);
            for (name, field) in fields.iter_mut() {
                if let Some(own) = table.fields.get(name) {
                    field.description.clone_from(&own.description);
                }
            }
        }
        self.classes.replace_ext(Arc::clone(ext));
        self.aliases.replace_ext(Arc::clone(ext));
        self.alias_string_literals.replace_ext(Arc::clone(ext));
        self.ext = Arc::clone(ext);
    }

    /// Record a condition expression for `redundant-condition` diagnostics.
    pub fn record_condition_site(&mut self, expr_id: ExprId, range: crate::syntax::tree::TextRange, kind: ConditionKind, exit_else: ExitElse) {
        self.condition_sites.push(ConditionSite {
            expr_id,
            start: u32::from(range.start()),
            end: u32::from(range.end()),
            is_loop: kind == ConditionKind::Loop,
            loop_scope: None,
            has_exit_else: exit_else == ExitElse::Present,
        });
    }

    /// Record a `while` or `repeat...until` condition with its loop body scope.
    pub fn record_loop_condition_site(&mut self, expr_id: ExprId, range: crate::syntax::tree::TextRange, loop_scope: ScopeIndex) {
        self.condition_sites.push(ConditionSite {
            expr_id,
            start: u32::from(range.start()),
            end: u32::from(range.end()),
            is_loop: true,
            loop_scope: Some(loop_scope),
            has_exit_else: false,
        });
    }

    /// Get the addon namespace table index for this file. Prefers the per-file
    /// override (set when multi-addon workspace isolation is active), falling
    /// back to the global addon table from `PreResolvedGlobals`.
    #[inline]
    pub fn addon_table_idx(&self) -> Option<TableIndex> {
        self.addon_table_override.or(self.ext.addon_table_idx)
    }

    /// Push a table for the addon namespace a file-level `...` binds (`local _,
    /// ns = ...`, `select(2, ...)`), seeded with the namespace's fields.
    pub(super) fn push_addon_ns_view(&mut self) -> TableIndex {
        let fields = match self.addon_table_idx() {
            Some(addon_idx) => self.ext.table(addon_idx).fields.clone(),
            None => HashMap::default(),
        };
        let table_idx = TableIndex(self.tables.len());
        self.tables.push(TableInfo { fields, ..Default::default() });
        self.addon_ns_views.insert(table_idx);
        table_idx
    }

    /// Whether an EXT-space function came from the precomputed WoW API stubs
    /// (vs. being a cross-file workspace global discovered in user code).
    /// Stub declarations have a placeholder empty body that must not be read
    /// as a confident nil return.
    #[inline]
    pub fn is_stub_function(&self, func_idx: FunctionIndex) -> bool {
        func_idx.is_external() && func_idx.ext_offset() < self.ext.stub_functions_end
    }

    /// Check if a table index represents the `_G` global environment table.
    /// Matches both the external `_G` symbol's table and per-file `@class _G`
    /// overlay tables that shadow it.
    #[inline]
    pub fn is_global_env(&self, table_idx: TableIndex) -> bool {
        self.g_table_idx == Some(table_idx)
            || self.table(table_idx).class_name.as_deref() == Some("_G")
    }

    /// The global `_G.name` reads: the file's own global of that name, else the
    /// workspace's or the stubs'. A file-level `local` of that name isn't one —
    /// `local error = _G.error` reads the global, not the local it declares.
    pub fn global_env_symbol(&self, name: &str) -> Option<SymbolIndex> {
        let id = SymbolIdentifier::Name(name.to_string());
        self.scopes[0].symbols.get(&id).copied()
            .filter(|sym| !self.local_decl_symbols.contains(sym))
            .or_else(|| self.ext.scope0_symbols.get(&id).copied())
    }

    /// Allocate the next creation_order value (monotonically increasing).
    pub fn next_order(&mut self) -> u32 {
        let order = self.next_creation_order;
        self.next_creation_order += 1;
        order
    }

    // Two-tier lookup: indices < EXT_BASE are local, >= EXT_BASE are external
    pub fn sym(&self, idx: SymbolIndex) -> &Symbol {
        if idx.is_external() {
            if let Some(s) = self.symbol_overlay.get(&idx) {
                return s;
            }
            self.ext.sym(idx)
        } else {
            &self.symbols[idx.val()]
        }
    }

    pub fn func(&self, idx: FunctionIndex) -> &Function {
        if idx.is_external() {
            if let Some(f) = self.overlay.get(&idx) {
                return f;
            }
            self.ext.func(idx)
        } else {
            &self.functions[idx.val()]
        }
    }

    /// The symbol version that `func`'s parameter `pos` declares. A name repeated
    /// in one parameter list is one symbol with a version per occurrence (see
    /// [`Function::param_version`]), so read parameters by position through this,
    /// not through `versions[0]`.
    pub fn param_decl_version(&self, func: &Function, pos: usize) -> Option<&SymbolVersion> {
        self.sym(*func.args.get(pos)?).versions.get(func.param_version(pos))
    }

    /// The declared type of `func`'s parameter `pos` (see [`Self::param_decl_version`]).
    pub fn param_decl_type(&self, func: &Function, pos: usize) -> Option<&ValueType> {
        self.param_decl_version(func, pos)?.resolved_type.as_ref()
    }

    /// Whether the intersection `isect` a version of local `sym` holds is the one
    /// the variable's declaration spells out: a `---@type` or `---@param`
    /// annotation, or an `--[[@as]]` cast on its initializer, each of which lowers
    /// to a `Literal` of that type, or of a union containing it when optional.
    /// Not one a call infers (a templated `CreateFrame`, `Mixin`), including
    /// through a later assignment of the variable. A table standing for the
    /// variable's own object (`Self::instance_class`) counts as its class.
    pub fn declares_intersection(&self, sym: SymbolIndex, isect: &ValueType) -> bool {
        if sym.is_external() { return false; }
        let Some(decl) = self.symbols[sym.val()].versions.first().and_then(|v| v.type_source) else { return false };
        let as_declared;
        let isect = match isect {
            ValueType::Intersection(members) if members.iter().any(|m| self.instance_class(m).is_some()) => {
                as_declared = ValueType::Intersection(members.iter()
                    .map(|m| self.instance_class(m).unwrap_or_else(|| m.clone()))
                    .collect());
                &as_declared
            }
            _ => isect,
        };
        match self.expr(decl) {
            Expr::Literal(ValueType::Union(members)) => members.contains(isect),
            Expr::Literal(declared) => declared == isect,
            _ => false,
        }
    }

    /// Mutable [`Self::param_decl_version`] for a local function (`None` when the
    /// parameter's symbol is external, which is immutable).
    pub(super) fn param_decl_version_mut(&mut self, func_idx: FunctionIndex, pos: usize) -> Option<&mut SymbolVersion> {
        let func = self.func(func_idx);
        let sym = *func.args.get(pos)?;
        if sym.is_external() { return None; }
        let ver = func.param_version(pos);
        self.symbols[sym.val()].versions.get_mut(ver)
    }

    /// The class constraint of a type variable `name` (e.g. `T` in
    /// `@generic T: C`), read from the generics of the local function that
    /// `param_sym` is a parameter of. Returns the constraint only when it
    /// resolves to a concrete class — so a `` `T` ``-bound argument (whose value
    /// is "a class name that is a subtype of C") can fall back to `C` as its best
    /// static type. Used by both backtick-generic resolution paths.
    pub fn type_var_class_constraint_for_param(
        &self,
        param_sym: SymbolIndex,
        name: &str,
    ) -> Option<ValueType> {
        if !self.param_symbols.contains(&param_sym) {
            return None;
        }
        let func = self.functions.iter().find(|f| f.args.contains(&param_sym))?;
        let constraint = func.generics.iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, c)| c.clone())?;
        matches!(constraint, ValueType::Table(Some(_))).then_some(constraint)
    }

    pub fn expr(&self, idx: ExprId) -> &Expr {
        if idx.is_external() {
            self.ext.expr(idx)
        } else {
            &self.exprs[idx.val()]
        }
    }

    /// Fallible two-tier expr lookup, routing EXT_BASE indices to `ext` exactly
    /// like `expr()` but tolerating a missing index.
    #[inline]
    pub fn try_expr(&self, idx: ExprId) -> Option<&Expr> {
        if idx.is_external() {
            self.ext.try_expr(idx)
        } else {
            self.exprs.get(idx.val())
        }
    }

    pub fn table(&self, idx: TableIndex) -> &TableInfo {
        if idx.is_external() {
            self.ext.table(idx)
        } else {
            &self.tables[idx.val()]
        }
    }

    // ── Read-only query surface (post-build consumers) ─────────────────────────
    // Diagnostics and queries must read the IR through these accessors rather than
    // indexing the raw arenas directly, so the EXT_BASE two-tier routing and the
    // overlay fallbacks above stay encapsulated. The `local_*` iterators walk only
    // the per-file (local) arena — external stub entries (>= EXT_BASE) live in
    // `self.ext` and are deliberately excluded, matching how diagnostics only ever
    // diagnose user code.

    /// Iterate the per-file symbol arena, pairing each symbol with its local `SymbolIndex`.
    #[inline]
    pub fn local_symbols(&self) -> impl Iterator<Item = (SymbolIndex, &Symbol)> {
        self.symbols.iter().enumerate().map(|(i, s)| (SymbolIndex::from(i), s))
    }

    /// Iterate the per-file function arena, pairing each function with its local `FunctionIndex`.
    #[inline]
    pub fn local_functions(&self) -> impl Iterator<Item = (FunctionIndex, &Function)> {
        self.functions.iter().enumerate().map(|(i, f)| (FunctionIndex::from(i), f))
    }

    /// The function this file defines whose definition starts at `start` — not
    /// one an annotation's `fun(...)` made (`DefNode::DUMMY`), which starts at 0
    /// like a definition at the top of the file.
    pub fn function_defined_at(&self, start: u32) -> Option<FunctionIndex> {
        self.local_functions()
            .find(|(_, f)| f.def_node.start == start && f.def_node != DefNode::DUMMY)
            .map(|(idx, _)| idx)
    }

    /// Iterate the per-file table arena, pairing each table with its local `TableIndex`.
    #[inline]
    pub fn local_tables(&self) -> impl Iterator<Item = (TableIndex, &TableInfo)> {
        self.tables.iter().enumerate().map(|(i, t)| (TableIndex::from(i), t))
    }

    /// Iterate the per-file expression arena, pairing each expr with its local `ExprId`.
    #[inline]
    pub fn local_exprs(&self) -> impl Iterator<Item = (ExprId, &Expr)> {
        self.exprs.iter().enumerate().map(|(i, e)| (ExprId::from(i), e))
    }

    // ── Position → ExprId recovery ─────────────────────────────────────────────
    // A query knows a byte offset or a syntax node's range; the fixpoint's
    // resolved-type cache is keyed by `ExprId`. Only two `Expr` variants carry a
    // source range back to the tree — `FunctionCall.call_range` and
    // `FieldAccess.field_range` — so these are the positions where a query can read
    // the fixpoint's result instead of re-deriving the type from the AST. Each
    // yields matches in lowering order, so a caller taking the first (or first with
    // a given `ret_index`) gets the same expr the older hand-rolled scans did.

    /// `FunctionCall` exprs whose whole-call span equals `range`.
    #[inline]
    pub fn call_exprs_at_range(&self, range: (u32, u32)) -> impl Iterator<Item = (ExprId, &Expr)> + '_ {
        self.local_exprs()
            .filter(move |&(_, e)| matches!(e, Expr::FunctionCall { call_range, .. } if *call_range == range))
    }

    /// `FunctionCall` exprs whose whole-call span starts at `offset`.
    #[inline]
    pub fn call_exprs_starting_at(&self, offset: u32) -> impl Iterator<Item = (ExprId, &Expr)> + '_ {
        self.local_exprs()
            .filter(move |&(_, e)| matches!(e, Expr::FunctionCall { call_range, .. } if call_range.0 == offset))
    }

    /// `FieldAccess` exprs whose field-name token range covers `offset`.
    #[inline]
    pub fn field_access_exprs_at(&self, offset: u32) -> impl Iterator<Item = (ExprId, &Expr)> + '_ {
        self.local_exprs().filter(move |&(_, e)| {
            matches!(e, Expr::FieldAccess { field_range: Some((s, end)), .. } if offset >= *s && offset < *end)
        })
    }

    /// Iterate the per-file scope arena, pairing each scope with its local `ScopeIndex`.
    /// (Used by the plugin query snapshot; most scope walking goes through
    /// `ancestor_scopes`/`scope_at_offset`.)
    #[inline]
    pub fn local_scopes(&self) -> impl Iterator<Item = (ScopeIndex, &Scope)> {
        self.scopes.iter().enumerate().map(|(i, s)| (ScopeIndex::from(i), s))
    }

    /// Iterate the file's own scope-0 (global/file-level) symbol bindings as
    /// `(name-id, SymbolIndex)`. Excludes the precomputed external `scope0_symbols`;
    /// callers that also want those chain `ext.scope0_symbols` explicitly (e.g. the
    /// `_G`-redirect completion path). Encapsulates the `scopes[0].symbols` access.
    #[inline]
    pub fn scope0_local_symbols(&self) -> impl Iterator<Item = (&SymbolIdentifier, SymbolIndex)> {
        self.scopes.first().into_iter().flat_map(|s| s.symbols.iter().map(|(id, &idx)| (id, idx)))
    }

    /// Look up `id` among the file's scope-0 (global) symbols, falling back to the
    /// precomputed external `scope0_symbols`. Does **not** consult framexml globals —
    /// callers that need those use `get_symbol`. Encapsulates the manual
    /// `scopes[0].symbols.get(..).or(ext.scope0_symbols.get(..))` pattern used by the
    /// `_G`-redirect / global-symbol resolution paths.
    #[inline]
    pub fn scope0_global_symbol(&self, id: &SymbolIdentifier) -> Option<SymbolIndex> {
        self.scopes.first()
            .and_then(|s| s.symbols.get(id).copied())
            .or_else(|| self.ext.scope0_symbols.get(id).copied())
    }

    /// Look up the external (cross-file) class table for a global `name`, returning
    /// its `TableIndex` only when `name` resolves to a `Table` whose `class_name`
    /// matches. Used to re-anchor a `Derived = CreateFromMixins(Base)` global to its
    /// own class table (which inherits the mixin parents) instead of the bare
    /// CreateFromMixins return type. Returns `None` for non-class globals.
    pub fn external_class_table_for(&self, name: &str) -> Option<TableIndex> {
        let class_idx = self.external_table_for(name)?;
        if self.ext.table(class_idx).class_name.as_deref() == Some(name) {
            return Some(class_idx);
        }
        None
    }

    /// Look up the external `Table` index a global `name` resolves to, whether or
    /// not the table carries a matching `class_name`. This is the class_name-agnostic
    /// core that backs `external_class_table_for` (which adds the `class_name == name`
    /// check on top); split out so the lookup can be reused without that constraint.
    pub fn external_table_for(&self, name: &str) -> Option<TableIndex> {
        let sym_idx = self.ext.scope0_symbols
            .get(&SymbolIdentifier::Name(name.to_string()))
            .copied()?;
        let ver = self.ext.sym(sym_idx).versions.last()?;
        match &ver.resolved_type {
            Some(ValueType::Table(Some(idx))) => Some(*idx),
            _ => None,
        }
    }

    /// The symbol a built-in stub declares the global `id` with (the WoW API, or a
    /// FrameXML global when those are visible), as `get_symbol` finds it at scope 0
    /// — never one only the workspace defines.
    pub(super) fn stub_global(&self, id: &SymbolIdentifier) -> Option<SymbolIndex> {
        self.ext.scope0_symbols.get(id)
            .or_else(|| self.ext.framexml_scope0_symbols.get(id).filter(|_| self.framexml_enabled))
            .copied()
            .filter(|sym| sym.ext_offset() < self.ext.stub_symbols_end)
    }

    /// Two-tier scope lookup. Routes EXT_BASE indices to `ext.scopes` exactly like
    /// `sym()`/`func()`/`table()` route their arenas.
    #[inline]
    pub fn scope(&self, idx: ScopeIndex) -> &Scope {
        if idx.is_external() {
            self.ext.scope(idx)
        } else {
            &self.scopes[idx.val()]
        }
    }

    /// Fallible two-tier scope lookup for callers that tolerate a missing scope.
    #[inline]
    pub fn try_scope(&self, idx: ScopeIndex) -> Option<&Scope> {
        if idx.is_external() {
            self.ext.try_scope(idx)
        } else {
            self.scopes.get(idx.val())
        }
    }

    /// Walk the local scope chain upward from `start` (inclusive). Encapsulates
    /// the per-file scope arena for post-build consumers.
    #[inline]
    pub fn ancestor_scopes(&self, start: ScopeIndex) -> impl Iterator<Item = ScopeIndex> + '_ {
        ancestor_scopes(&self.scopes, start)
    }

    /// Map dot-access fallback: for `m.x` on `table<K, V>`, return the value
    /// type. Gated to `is_explicit_map` so class field access returns None
    /// (preserving `undefined-field`).
    pub fn explicit_map_value_type(&self, table_indices: &[TableIndex]) -> Option<ValueType> {
        for &idx in table_indices {
            if self.table(idx).is_explicit_map
                && let Some(vt) = self.table(idx).value_type.clone() {
                    return Some(vt);
                }
        }
        None
    }

    /// True when `sym_idx` is a **function parameter** whose declared (version-0)
    /// type is an "open" literal union — a union of two or more string/number/bool
    /// literals (optionally with nil), such as `@param x "A"|"B"|"C"`.
    ///
    /// Only `@param` annotations are open contracts (the caller can pass a value
    /// outside the listed literals). A `@type` annotation on a local variable is a
    /// *closed assertion* (the user declares the value IS one of those), so after
    /// stripping "A" from `@type "A"|"B"`, `x == "B"` genuinely IS always true.
    pub fn is_open_literal_union_symbol(&self, sym_idx: SymbolIndex) -> bool {
        if !self.param_symbols.contains(&sym_idx) {
            return false;
        }
        let Some(ts) = self.sym(sym_idx).versions.first().and_then(|v| v.type_source) else {
            return false;
        };
        let Expr::Literal(ValueType::Union(members)) = self.expr(ts) else {
            return false;
        };
        let mut literal_count = 0;
        for m in members {
            match m {
                ValueType::String(Some(_))
                | ValueType::NumberLiteral(_)
                | ValueType::Boolean(Some(_)) => literal_count += 1,
                ValueType::Nil => {}
                _ => return false,
            }
        }
        literal_count >= 2
    }

    /// Deep check whether a type (or any nested table field / function
    /// param-return type) still contains an unresolved generic type variable.
    pub fn type_contains_type_variable_deep(&self, vt: &ValueType) -> bool {
        let mut visited: HashSet<TableIndex> = HashSet::default();
        self.type_contains_type_variable_deep_inner(vt, &mut visited, &[])
    }

    /// `bound`: the type params of the classes on the way to `vt`. A class's own
    /// type params in its members are bound by the type args a reference to it
    /// carries, not free generics.
    fn type_contains_type_variable_deep_inner(&self, vt: &ValueType, visited: &mut HashSet<TableIndex>, bound: &[String]) -> bool {
        match vt {
            // `T[K]` by its base: what `K` stands for, a call binds.
            ValueType::TypeVariable(name) => {
                let name = crate::types::split_indexed_access(name).map_or(name.as_str(), |(base, _)| base);
                !bound.iter().any(|b| b == name)
            }
            ValueType::Union(types) | ValueType::Intersection(types) => types.iter().any(|t| ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(t, visited, bound))),
            ValueType::Table(Some(idx)) => {
                if !visited.insert(*idx) { return false; }
                let t = self.table(*idx);
                let with_own: Vec<String>;
                let outer = bound;
                let bound = if t.class_type_params.is_empty() {
                    bound
                } else {
                    with_own = bound.iter().chain(&t.class_type_params).cloned().collect();
                    &with_own
                };
                // The args of a class are named where it is referred to, not by its own params.
                if let Some(instance) = &t.instance_of && instance.type_args.iter().any(|arg| ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(arg, visited, outer))) { return true; }
                if let Some(v) = &t.value_type && ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(v, visited, bound)) { return true; }
                if let Some(k) = &t.key_type && ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(k, visited, bound)) { return true; }
                t.fields.values().any(|fi| fi.annotation.as_ref().is_some_and(|a| ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(a, visited, bound))))
            }
            ValueType::Function(Some(idx)) => {
                let idx = *idx;
                (0..self.func(idx).args.len()).any(|i| {
                    self.param_decl_type(self.func(idx), i)
                        .is_some_and(|t| ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(t, visited, bound)))
                })
                || (0..self.func(idx).return_annotations.len()).any(|i| {
                    let ret = &self.func(idx).return_annotations[i];
                    ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(ret, visited, bound))
                })
            }
            ValueType::FunctionSig(shape) => {
                shape.params.iter().any(|p| ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(&p.ty, visited, bound)))
                || shape.returns.iter().any(|r| ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(r, visited, bound)))
            }
            ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => ensure_sufficient_stack(|| self.type_contains_type_variable_deep_inner(inner, visited, bound)),
            _ => false,
        }
    }

    pub fn get_symbol(&self, id: &SymbolIdentifier, scope_idx: ScopeIndex) -> Option<SymbolIndex> {
        self.get_symbol_impl(id, scope_idx, None)
    }

    /// Like `get_symbol` but skips a specific symbol index. Used when the
    /// query position is on the RHS of a `local x = x` statement so the
    /// freshly-defined local is bypassed in favor of the outer/global binding.
    /// `exclude` is always a local symbol (never external), so the external
    /// scope0 fallback paths don't need the check.
    pub fn get_symbol_excluding(&self, id: &SymbolIdentifier, scope_idx: ScopeIndex, exclude: SymbolIndex) -> Option<SymbolIndex> {
        self.get_symbol_impl(id, scope_idx, Some(exclude))
    }

    fn get_symbol_impl(&self, id: &SymbolIdentifier, scope_idx: ScopeIndex, exclude: Option<SymbolIndex>) -> Option<SymbolIndex> {
        self.get_symbol_where(id, scope_idx, |sym| exclude != Some(sym))
    }

    /// Shared scope-chain walk backing [`Self::get_symbol_impl`] and
    /// [`Self::get_symbol_at`]. Walks from `scope_idx` up the parent chain and
    /// returns the first symbol bound to `id` in a scope for which `accept`
    /// returns true; at scope 0 it also falls back to external globals
    /// (`ext.scope0_symbols`, then framexml). `accept` gates only the per-scope
    /// local match — the external scope-0 fallbacks are never filtered, since in
    /// both callers `accept` only ever rejects local (non-external) symbols.
    fn get_symbol_where(
        &self,
        id: &SymbolIdentifier,
        scope_idx: ScopeIndex,
        accept: impl Fn(SymbolIndex) -> bool,
    ) -> Option<SymbolIndex> {
        let mut scope_idx = Some(scope_idx);
        while let Some(si) = scope_idx {
            let scope_obj = if si.is_external() {
                self.ext.try_scope(si)?
            } else {
                self.scopes.get(si.val())?
            };
            if let Some(&sym) = scope_obj.symbols.get(id)
                && accept(sym) {
                    return Some(sym);
            }
            // At scope 0 (global), also check external globals
            if si.val() == 0 {
                if let Some(&sym) = self.ext.scope0_symbols.get(id) {
                    return Some(sym);
                }
                if self.framexml_enabled
                    && let Some(&sym) = self.ext.framexml_scope0_symbols.get(id) {
                        return Some(sym);
                    }
            }
            scope_idx = scope_obj.parent;
        }
        None
    }

    /// Position-aware variant of [`Self::get_symbol`]. A lexical local whose
    /// declaring statement textually *follows* `offset` is not yet in scope, so
    /// it is skipped and the lookup continues up the parent chain — matching
    /// Lua's rule that a local's scope begins after its `local` statement. This
    /// makes a name read *before* a same-name local declaration resolve to the
    /// outer/global binding (or nothing, i.e. `undefined-global`) rather than the
    /// later local. Globals and external symbols are never position-filtered: a
    /// forward reference to a global assigned later in the file is legal.
    pub fn get_symbol_at(&self, id: &SymbolIdentifier, scope_idx: ScopeIndex, offset: u32) -> Option<SymbolIndex> {
        self.get_symbol_where(id, scope_idx, |sym| !self.local_declared_after(sym, offset))
    }

    /// True when `sym` is a lexical local (see [`Ir::local_decl_symbols`]) whose
    /// earliest declaration begins strictly after `offset` — i.e. the local is
    /// not yet in scope at a read positioned at `offset`.
    fn local_declared_after(&self, sym: SymbolIndex, offset: u32) -> bool {
        if sym.is_external() || !self.local_decl_symbols.contains(&sym) {
            return false;
        }
        self.sym(sym)
            .versions
            .iter()
            .map(|v| v.def_node.start)
            .min()
            .is_some_and(|start| start > offset)
    }

    /// Look up the library table for a primitive type.
    /// In Lua, strings have a metatable with `__index = string`, so `s:match()`
    /// resolves to `string.match(s, ...)`.
    /// Currently only handles String; no other Lua type has an implicit metatable.
    pub fn library_table_for_type(&self, vt: &ValueType) -> Option<TableIndex> {
        // Only String has an implicit metatable in Lua. The allocation for
        // SymbolIdentifier::Name only happens when vt is String (narrow case).
        let lib_name = match vt {
            ValueType::String(_) | ValueType::CaseInsensitive(_) => "string",
            ValueType::Secret(inner) => return self.library_table_for_type(inner),
            _ => return None,
        };
        let sym_id = SymbolIdentifier::Name(lib_name.to_string());
        let sym_idx = self.scope0_global_symbol(&sym_id);
        let sym = self.sym(sym_idx?);
        match sym.versions.last()?.resolved_type.as_ref()? {
            ValueType::Table(Some(idx)) => Some(*idx),
            _ => None,
        }
    }

    /// Collect library table indices from a type, handling unions/intersections.
    /// Appends to `indices` so callers can combine with table indices.
    pub fn collect_library_table_indices(&self, vt: &ValueType, indices: &mut Vec<TableIndex>) {
        match vt {
            ValueType::Union(types) | ValueType::Intersection(types) => {
                for t in types {
                    if let Some(lib_idx) = self.library_table_for_type(t)
                        && !indices.contains(&lib_idx) {
                            indices.push(lib_idx);
                    }
                }
            }
            other => {
                if let Some(lib_idx) = self.library_table_for_type(other)
                    && !indices.contains(&lib_idx) {
                        indices.push(lib_idx);
                }
            }
        }
    }

    /// The first library table index for a type (unions/intersections handled),
    /// without the throwaway `Vec` of [`collect_library_table_indices`]. Used by
    /// receiver resolution when a primitive with an implicit metatable
    /// (string → string library) must resolve to its library table for
    /// hover/signature/completion lookups.
    ///
    /// [`collect_library_table_indices`]: Self::collect_library_table_indices
    pub fn first_library_table_index(&self, vt: &ValueType) -> Option<TableIndex> {
        match vt {
            ValueType::Union(types) | ValueType::Intersection(types) => {
                types.iter().find_map(|t| self.library_table_for_type(t))
            }
            other => self.library_table_for_type(other),
        }
    }

    pub fn push_expr(&mut self, expr: Expr) -> ExprId {
        self.exprs.push(expr);
        ExprId(self.exprs.len() - 1)
    }

    /// A table is "anonymous-empty" when it carries no user-visible information
    /// beyond being `table` — no class, no declared/inferred fields, no
    /// key/value map types, no parents or metatables. Multiple such indices
    /// produced by separate `{}` literals are display- and semantically
    /// equivalent and can be collapsed in a union.
    pub fn is_anonymous_empty_table(&self, idx: TableIndex) -> bool {
        let t = self.table(idx);
        t.class_name.is_none()
            && t.fields.is_empty()
            && t.array_fields.is_empty()
            && t.parent_classes.is_empty()
            && t.key_type.is_none()
            && t.value_type.is_none()
            && t.metatable.is_none()
            && t.metatable_index.is_none()
            && t.call_func.is_none()
            && t.built_table.is_none()
            && !t.enum_kind.is_enum()
    }

    /// Collapse structurally-equivalent `Table(Some(_))` members in a `Union`.
    /// Separate `{}` literals across branches produce distinct `TableIndex`
    /// values but render identically as `table`, so multiple such members
    /// collapse to a single representative. Class tables with the same
    /// `class_name` also collapse to the first occurrence. Anonymous tables
    /// with identical structural shape (same key_type/value_type and no
    /// named fields, parents, or metatables) also collapse — including bare
    /// `{}` tables which produce signature `(None, None)`. Applied after
    /// `ValueType::make_union` at union-producing sites (branch merge,
    /// function return aggregation, binary op resolve).
    pub fn dedupe_union_tables(&self, vt: ValueType) -> ValueType {
        let ValueType::Union(members) = vt else { return vt };
        let mut result: Vec<ValueType> = Vec::with_capacity(members.len());
        let mut seen_class_names: Vec<String> = Vec::new();
        // Structural string signatures for anonymous tables, computed
        // recursively so nested table types (e.g. `string[][]`) are compared
        // by structure rather than by index.
        let mut seen_anon_sigs: Vec<String> = Vec::new();
        for m in members {
            match &m {
                ValueType::Table(Some(idx)) => {
                    let t = self.table(*idx);
                    if let Some(cn) = t.class_name.clone() {
                        if seen_class_names.iter().any(|n| n == &cn) {
                            self.merge_instances(&mut result, *idx);
                            continue;
                        }
                        seen_class_names.push(cn);
                        result.push(m);
                    } else if let Some(sig) = self.anonymous_table_sig(t) {
                        if !seen_anon_sigs.contains(&sig) {
                            seen_anon_sigs.push(sig);
                            result.push(m);
                        }
                    } else if !result.contains(&m) {
                        result.push(m);
                    }
                }
                _ => {
                    if !result.contains(&m) {
                        result.push(m);
                    }
                }
            }
        }
        ValueType::make_union(result)
    }

    /// Take `idx`, of a class `members` has, into the one of them it stands with: the
    /// class without args unless both have the same (`TableInfo::instance_of`).
    fn merge_instances(&self, members: &mut [ValueType], idx: TableIndex) {
        let of = |idx: TableIndex| self.table(idx).instance_of.as_deref();
        let held = members.iter_mut().find_map(|m| match m {
            ValueType::Table(Some(held)) if self.same_class(*held, idx) => Some(held),
            _ => None,
        });
        if let Some(held) = held
            && let Some(class) = of(*held).or(of(idx)).map(|instance| instance.class)
            && !self.same_type(&ValueType::Table(Some(*held)), &ValueType::Table(Some(idx)))
        {
            *held = class;
        }
    }

    /// Returns a structural string signature for anonymous tables that carry
    /// no complex structure beyond key/value types. The signature is computed
    /// recursively so nested table references (e.g. `string[][]`) are compared
    /// by structure rather than by table index.
    fn anonymous_table_sig(&self, t: &TableInfo) -> Option<String> {
        if t.class_name.is_some()
            || !t.fields.is_empty()
            || !t.parent_classes.is_empty()
            || t.metatable.is_some()
            || t.metatable_index.is_some()
            || t.call_func.is_some()
            || t.built_table.is_some()
            || t.enum_kind.is_enum()
        {
            return None;
        }
        // Tables with array_fields but no resolved key/value types haven't been
        // processed yet — different unresolved tables could have different element
        // types, so we can't safely produce a signature.
        if !t.array_fields.is_empty() && t.key_type.is_none() && t.value_type.is_none() {
            return None;
        }
        let k = self.type_sig_str(t.key_type.as_ref(), 0);
        let v = self.type_sig_str(t.value_type.as_ref(), 0);
        Some(format!("{k}:{v}"))
    }

    /// Recursive structural string for a ValueType, used for dedup comparison.
    /// Resolves `Table(Some(idx))` to its contents instead of using the index.
    fn type_sig_str(&self, vt: Option<&ValueType>, depth: usize) -> String {
        if depth > 8 { return String::from("?"); }
        let Some(vt) = vt else { return String::from("_"); };
        let type_args = |args: &[ValueType]| {
            args.iter().map(|arg| self.type_sig_str(Some(arg), depth + 1)).collect::<Vec<_>>().join(",")
        };
        match vt {
            ValueType::Any => "any".into(),
            ValueType::Nil => "nil".into(),
            ValueType::Boolean(b) => match b {
                Some(true) => "true".into(),
                Some(false) => "false".into(),
                None => "boolean".into(),
            },
            ValueType::Number => "number".into(),
            ValueType::NumberLiteral(v) => format!("#{v}"),
            ValueType::String(Some(s)) => format!("\"{s}\""),
            ValueType::String(None) => "string".into(),
            ValueType::KeyOf(target) => format!("keyof {target}"),
            ValueType::Secret(inner) => format!("secret<{}>", self.type_sig_str(Some(inner), depth + 1)),
            ValueType::CaseInsensitive(inner) => format!("nocase<{}>", self.type_sig_str(Some(inner), depth + 1)),
            ValueType::Function(_) => "function".into(),
            ValueType::FunctionSig(shape) => {
                let params: Vec<String> = shape.params.iter()
                    .map(|p| self.type_sig_str(Some(&p.ty), depth + 1)).collect();
                let rets: Vec<String> = shape.returns.iter()
                    .map(|r| self.type_sig_str(Some(r), depth + 1)).collect();
                format!("fun({}):{}", params.join(","), rets.join(","))
            }
            ValueType::Userdata => "userdata".into(),
            ValueType::Thread => "thread".into(),
            ValueType::TypeVariable(name) => format!("${name}"),
            ValueType::OpaqueAlias(name, _) => format!("@{name}"),
            ValueType::Table(None) => "table".into(),
            ValueType::Table(Some(idx)) => {
                let t = self.table(*idx);
                if let Some(ref cn) = t.class_name {
                    return match &t.instance_of {
                        Some(instance) => format!("{cn}<{}>", type_args(&instance.type_args)),
                        None => cn.clone(),
                    };
                }
                let k = self.type_sig_str(t.key_type.as_ref(), depth + 1);
                let v = self.type_sig_str(t.value_type.as_ref(), depth + 1);
                format!("T({k},{v})")
            }
            ValueType::Union(members) => {
                let parts: Vec<String> = members.iter()
                    .map(|m| self.type_sig_str(Some(m), depth + 1))
                    .collect();
                format!("U({})", parts.join("|"))
            }
            ValueType::Intersection(members) => {
                let parts: Vec<String> = members.iter()
                    .map(|m| self.type_sig_str(Some(m), depth + 1))
                    .collect();
                format!("I({})", parts.join("&"))
            }
            ValueType::TableShape(shape) => {
                if let Some(instance) = &shape.instance_of {
                    return format!("{}<{}>", self.type_sig_str(vt.carried_class().as_ref(), depth + 1), type_args(&instance.type_args));
                }
                let parts: Vec<String> = shape.fields.iter()
                    .map(|(n, t)| format!("{}:{}", n, self.type_sig_str(Some(t), depth + 1)))
                    .collect();
                format!("S({{{}}})", parts.join(","))
            }
        }
    }

    /// Create a new symbol version whose type_source is `StripNil(previous_version)`.
    /// Returns the new version index, or `None` if the symbol is external.
    pub fn push_strip_nil_version(&mut self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> Option<usize> {
        if sym_idx.is_external() { return None; }
        let prev_ver = self.version_for_scope(sym_idx, scope_idx);
        let prev_ref = self.push_expr(Expr::SymbolRef(sym_idx, prev_ver));
        let stripped = self.push_expr(Expr::StripNil(prev_ref));
        let node = self.symbols[sym_idx.val()].versions[prev_ver].def_node;
        let order = self.next_order();
        let new_ver = self.symbols[sym_idx.val()].versions.len();
        self.symbols[sym_idx.val()].versions.push(SymbolVersion {
            def_node: node,
            type_source: Some(stripped),
            resolved_type: None,
            type_args: Vec::new(),
            created_in_scope: scope_idx,
            creation_order: order,
            original_type_source: None,
        });
        Some(new_ver)
    }

    /// Push a new symbol version whose type is identical to `base_ver` — used
    /// to "restore" a symbol after a scoped narrowing (e.g. the RHS of `and`)
    /// so later lookups via `version_for_scope` see the un-narrowed type.
    /// No-op for external symbols.
    pub fn push_alias_version(
        &mut self, sym_idx: SymbolIndex, base_ver: usize, scope_idx: ScopeIndex,
    ) {
        if sym_idx.is_external() { return; }
        // Restoring a restored version refers to what that one restored: a chain of
        // them would grow with every guard, past what the phase-1 lookups follow.
        let restored = match self.symbols[sym_idx.val()].versions[base_ver].type_source.map(|ts| self.expr(ts)) {
            Some(Expr::SymbolRef(s, v)) if *s == sym_idx && self.restored_versions.contains(&(sym_idx, base_ver)) => Some(*v),
            _ => None,
        };
        let base_ver = restored.unwrap_or(base_ver);
        self.restored_versions.insert((sym_idx, self.symbols[sym_idx.val()].versions.len()));
        let node = self.symbols[sym_idx.val()].versions[base_ver].def_node;
        let ref_expr = self.push_expr(Expr::SymbolRef(sym_idx, base_ver));
        let order = self.next_order();
        self.symbols[sym_idx.val()].versions.push(SymbolVersion {
            def_node: node,
            type_source: Some(ref_expr),
            resolved_type: None,
            type_args: Vec::new(),
            created_in_scope: scope_idx,
            creation_order: order,
            original_type_source: None,
        });
    }

    /// Create a new symbol version whose type_source is `OverloadNarrow(previous_version)`.
    /// Returns the new version index, or `None` if the symbol is external.
    pub fn push_overload_narrow_version(
        &mut self, sym_idx: SymbolIndex, scope_idx: ScopeIndex,
        func_expr: ExprId, ret_index: usize, narrowed: Vec<(usize, NarrowKind)>,
    ) -> Option<usize> {
        if sym_idx.is_external() { return None; }
        // Ancestors-only so that a narrowing version from a sibling branch scope
        // doesn't become the base for an outer-scope narrowing (which would chain
        // narrowings across branches and produce empty types when they disagree).
        let prev_ver = self.version_for_scope_ancestors_only(sym_idx, scope_idx);
        let prev_ref = self.push_expr(Expr::SymbolRef(sym_idx, prev_ver));
        let narrow_expr = self.push_expr(Expr::OverloadNarrow {
            inner: prev_ref,
            func_expr,
            ret_index,
            narrowed,
        });
        let node = self.symbols[sym_idx.val()].versions[prev_ver].def_node;
        let order = self.next_order();
        let new_ver = self.symbols[sym_idx.val()].versions.len();
        self.symbols[sym_idx.val()].versions.push(SymbolVersion {
            def_node: node,
            type_source: Some(narrow_expr),
            resolved_type: None,
            type_args: Vec::new(),
            created_in_scope: scope_idx,
            creation_order: order,
            original_type_source: None,
        });
        Some(new_ver)
    }

    pub(super) fn insert_scope(&mut self, parent: Option<ScopeIndex>) -> ScopeIndex {
        let order = self.next_order();
        self.scopes.push(Scope {
            parent,
            symbols: HashMap::default(),
            creation_order: order,
            is_loop: false,
        });
        ScopeIndex(self.scopes.len() - 1)
    }

    pub(super) fn insert_symbol(&mut self, id: SymbolIdentifier, scope_idx: ScopeIndex, node: DefNode) -> SymbolIndex {
        let order = self.next_order();
        let version = SymbolVersion {
            def_node: node,
            type_source: None,
            resolved_type: None,
            type_args: Vec::new(),
            created_in_scope: scope_idx,
            creation_order: order,
            original_type_source: None,
        };
        // Only add a version to existing symbols in the SAME scope (reassignment tracking).
        // Do NOT walk the parent scope chain — that would add versions to outer-scope
        // variables instead of shadowing them (e.g. function params with same name as outer locals).
        if let Some(&existing_symbol) = self.scopes[scope_idx.val()].symbols.get(&id)
            && !existing_symbol.is_external() {
                let versions = &mut self.symbols.get_mut(existing_symbol.val()).unwrap().versions;
                versions.push(version);
                let ver = versions.len() - 1;
                self.local_redeclarations.insert((existing_symbol, ver));
                return existing_symbol;
            }
        {
            self.symbols.push(Symbol {
                id: id.clone(),
                scope_idx,
                versions: vec![version],
                flavor_guard: 0,
                flavors: 0,
            });
            let symbol_idx = SymbolIndex(self.symbols.len() - 1);
            // Lexical local: its scope begins after this declaring statement, so
            // `get_symbol_at` can hide it from earlier reads. (`insert_or_version_symbol`'s
            // implicit-global path deliberately does not record here — forward global
            // references are legal.) Restricted to `Name` symbols: `insert_symbol`
            // also mints synthetic `FunctionRet` return slots, which are never
            // name-resolved and don't belong to the lexical-local set.
            if matches!(id, SymbolIdentifier::Name(_)) {
                self.local_decl_symbols.insert(symbol_idx);
            }
            let current_scope = self.scopes.get_mut(scope_idx.val()).unwrap();
            current_scope.symbols.insert(id, symbol_idx);
            symbol_idx
        }
    }

    /// Like `insert_symbol`, but walks the parent scope chain to find an existing symbol
    /// to version. Used for plain assignments (`x = expr`) where we want to add a version
    /// to the outer-scope variable rather than creating a new shadow symbol.
    pub(super) fn insert_or_version_symbol(&mut self, id: SymbolIdentifier, scope_idx: ScopeIndex, node: DefNode) -> SymbolIndex {
        self.insert_or_version_global(id, scope_idx, node, false)
    }

    /// [`Self::insert_or_version_symbol`]. A global it creates in a function
    /// (`in_function`) whose type is what every file writing it writes there
    /// (`PreResolvedGlobals::deferred_slot_globals`) holds that where none of this
    /// file's writes reaches — in another function, which may run after any file's
    /// write: it gets an entry version reading the workspace's, ahead of the write.
    pub(super) fn insert_or_version_global(&mut self, id: SymbolIdentifier, scope_idx: ScopeIndex, node: DefNode, in_function: bool) -> SymbolIndex {
        let order = self.next_order();
        let version = SymbolVersion {
            def_node: node,
            type_source: None,
            resolved_type: None,
            type_args: Vec::new(),
            created_in_scope: scope_idx,
            creation_order: order,
            original_type_source: None,
        };
        // Walk the scope chain to find an existing local symbol to add a version to.
        let mut si = Some(scope_idx);
        while let Some(s) = si {
            if s.is_external() { break; }
            if let Some(&existing_symbol) = self.scopes[s.val()].symbols.get(&id)
                && !existing_symbol.is_external() {
                    self.symbols.get_mut(existing_symbol.val()).unwrap().versions.push(version);
                    return existing_symbol;
                }
            si = self.scopes[s.val()].parent;
        }
        // No existing local found — create a new symbol (implicit global).
        // In Lua, assignment without `local` always creates a global, regardless
        // of nesting depth, so register the symbol in file scope (scope 0).
        let global_scope = ScopeIndex(0);
        let entry = self.ext.scope0_symbols.get(&id).copied()
            .filter(|ext_sym| in_function && self.ext.deferred_slot_globals.contains_key(ext_sym))
            .map(|ext_sym| SymbolVersion {
                type_source: Some(self.push_expr(Expr::SymbolRef(ext_sym, 0))),
                created_in_scope: global_scope,
                ..version.clone()
            });
        let mut versions = Vec::new();
        if let Some(entry) = entry {
            versions.push(entry);
            versions.push(SymbolVersion { creation_order: self.next_order(), ..version });
        } else {
            versions.push(version);
        }
        let has_entry = versions.len() > 1;
        self.symbols.push(Symbol {
            id: id.clone(),
            scope_idx: global_scope,
            versions,
            flavor_guard: 0,
            flavors: 0,
        });
        let symbol_idx = SymbolIndex(self.symbols.len() - 1);
        if has_entry {
            self.mark_narrowing_only_version(symbol_idx, 0);
        }
        self.scopes.get_mut(global_scope.val()).unwrap().symbols.insert(id, symbol_idx);
        symbol_idx
    }

    /// The [`Self::written_type_annotations`] of symbols no declaration types, whose
    /// table literals are held to them as a declaration's is.
    pub fn undeclared_written_types(&self) -> impl Iterator<Item = (SymbolIndex, usize, &ValueType)> {
        self.written_type_annotations.iter()
            .filter(|((symbol, _), _)| !self.symbol_type_annotations.contains_key(symbol))
            .map(|(&(symbol, version), ty)| (symbol, version, ty))
    }

    pub(super) fn set_type_source(&mut self, symbol_idx: SymbolIndex, expr_id: ExprId) {
        let symbol = &mut self.symbols[symbol_idx.val()];
        let version = symbol.versions.last_mut().expect("symbol must have at least one version");
        Self::replace_type_source(version, expr_id);
    }

    /// [`Self::set_type_source`] for the version a local function's parameter `pos`
    /// declares (see [`Self::param_decl_version`]).
    pub(super) fn set_param_type_source(&mut self, func_idx: FunctionIndex, pos: usize, expr_id: ExprId) {
        if let Some(version) = self.param_decl_version_mut(func_idx, pos) {
            Self::replace_type_source(version, expr_id);
        }
    }

    fn replace_type_source(version: &mut SymbolVersion, expr_id: ExprId) {
        if version.type_source.is_some() && version.original_type_source.is_none() {
            version.original_type_source = version.type_source;
        }
        version.type_source = Some(expr_id);
    }

    /// Resolve `@class` from preceding annotations or an inline `---@class` comment.
    /// Returns `(class_name, class_table_idx)` using offset-based disambiguation
    /// when multiple `@class` declarations share the same name.
    pub(super) fn resolve_class_annotation(
        &self,
        class: &Option<String>,
        class_comment_start: Option<u32>,
        assign_syntax: crate::syntax::SyntaxNode<'_>,
    ) -> Option<(String, TableIndex)> {
        let (name, offset) = if let Some(name) = class {
            (name.clone(), class_comment_start)
        } else if let Some((name, offset)) = crate::annotations::extract_inline_class_with_offset(assign_syntax) {
            (name, Some(offset))
        } else {
            return None;
        };
        let table_idx = offset
            .and_then(|off| self.class_table_by_offset.get(&off).copied())
            .or_else(|| self.classes.get(&name).copied())?;
        Some((name, table_idx))
    }

    pub(super) fn find_table_for_symbol(&self, root_name: &str, scope_idx: ScopeIndex) -> Option<TableIndex> {
        let symbol_idx = self.get_symbol(&SymbolIdentifier::Name(root_name.to_string()), scope_idx)?;
        self.version_table(&self.sym(symbol_idx).versions[self.version_for_scope(symbol_idx, scope_idx)])
    }

    fn version_table(&self, ver: &SymbolVersion) -> Option<TableIndex> {
        // Fallback: resolved_type (available during Phase 2 fixpoint loop,
        // handles field-chain-derived locals like `local x = ns.Data.NPCs`)
        ver.type_source.and_then(|e| self.find_table_index(e)).or(match ver.resolved_type {
            Some(ValueType::Table(idx)) => idx,
            _ => None,
        })
    }

    /// Whether every workspace definition of the global `name` is in this file.
    fn defines_global_alone(&self, name: &str) -> bool {
        let defs = self.ext.symbol_locations_for_name(name);
        self.file_path.as_ref().is_some_and(|path| !defs.is_empty() && defs.iter().all(|def| def.path == *path))
    }

    /// [`Self::find_table_for_symbol`] for the receiver of a field write, also
    /// seeing through a local bound to a field holding a known table (`local Foo =
    /// ns.Foo`). Without this, writes through such a local are deferred past the
    /// fixpoint, which has already resolved the file's reads of them.
    pub(super) fn find_write_receiver_table(&self, root_name: &str, scope_idx: ScopeIndex) -> Option<TableIndex> {
        self.find_receiver_table(root_name, scope_idx, true)
    }

    /// [`Self::find_write_receiver_table`] for a method definition, seeing through
    /// a field only to a table this file constructs. A method defined through a
    /// field typed as an instance (`---@field b1 Button`) or holding a cross-file
    /// table stays deferred to `resolve_deferred_field_assignments`, which keeps
    /// same-named methods on sibling instances apart.
    pub(super) fn find_method_receiver_table(&self, root_name: &str, scope_idx: ScopeIndex) -> Option<TableIndex> {
        self.find_receiver_table(root_name, scope_idx, false)
    }

    fn find_receiver_table(&self, root_name: &str, scope_idx: ScopeIndex, follow_declared: bool) -> Option<TableIndex> {
        let symbol_idx = self.get_symbol(&SymbolIdentifier::Name(root_name.to_string()), scope_idx)?;
        self.variable_receiver_table(root_name, symbol_idx, self.version_for_scope(symbol_idx, scope_idx), follow_declared)
    }

    /// [`Self::find_receiver_table`] for `version` of the variable `symbol_idx`, named `name`.
    pub(super) fn variable_receiver_table(&self, name: &str, symbol_idx: SymbolIndex, version: usize, follow_declared: bool) -> Option<TableIndex> {
        // A global only this file defines, not yet assigned where the write is built
        // (an event handler initializes it): its workspace table is a copy of this
        // file's own value, so the write waits for the fixpoint, which reaches that.
        if symbol_idx.is_external() && self.defines_global_alone(name) {
            return None;
        }
        let ver = &self.sym(symbol_idx).versions[version];
        ver.type_source
            .and_then(|type_source| self.find_receiver_table_index(type_source, follow_declared, 0))
            .or_else(|| self.version_table(ver))
    }

    /// [`Self::find_table_index`] following field reads for
    /// [`Self::find_receiver_table`]. A field resolves as the fixpoint reads it —
    /// its declared table, else the one table every write assigns — and a class to
    /// this file's table for it, the one the fixpoint types the methods' `self` as.
    /// Without `follow_declared`, the receiver's own field resolves only through
    /// its writes, and only to a table of this file.
    pub(super) fn find_receiver_table_index(&self, expr_id: ExprId, follow_declared: bool, depth: usize) -> Option<TableIndex> {
        // `ns.A = ns.A` makes a field read its own write.
        if depth > 8 {
            return None;
        }
        match self.expr(expr_id) {
            Expr::FieldAccess { table, field, .. } => {
                let base = self.find_receiver_table_index(*table, true, depth + 1)?;
                let fi = self.get_field(base, field)?;
                let idx = match &fi.annotation {
                    Some(ValueType::Table(Some(idx))) if follow_declared => *idx,
                    Some(_) => return None,
                    None => {
                        let mut writes = std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied())
                            .map(|e| self.find_receiver_table_index(e, follow_declared, depth + 1));
                        let first = writes.next()??;
                        if !writes.all(|w| w == Some(first)) {
                            return None;
                        }
                        first
                    }
                };
                let idx = self.table(idx).class_name.as_ref()
                    .and_then(|name| self.classes.get(name).copied())
                    .unwrap_or(idx);
                (follow_declared || !idx.is_external()).then_some(idx)
            }
            Expr::SymbolRef(sym_idx, ver_idx) => {
                let ver = &self.sym(*sym_idx).versions[*ver_idx];
                match ver.type_source {
                    Some(type_source) => self.find_receiver_table_index(type_source, follow_declared, depth + 1),
                    None => match &ver.resolved_type {
                        Some(ValueType::Table(Some(idx))) => Some(*idx),
                        _ => None,
                    },
                }
            }
            Expr::Grouped(inner)
            | Expr::StripNil(inner)
            | Expr::StripFalsy(inner)
            | Expr::AssignNarrow { inner, .. } => self.find_receiver_table_index(*inner, follow_declared, depth + 1),
            // `setmetatable(t, mt)` returns `t`: a write through the value it
            // initializes (`local Child = setmetatable({}, Base)`) lands on `t` at
            // build time, as one through `t` itself does. Deferred past the fixpoint,
            // `Child.__index = Child` would come after the fixpoint has read
            // `Child.__index` for `setmetatable({}, Child)` (through `Base`).
            // A call whose object holds what is defined through it
            // ([`Self::call_object_table`]) receives it there.
            Expr::FunctionCall { .. } => match self.setmetatable_target(expr_id) {
                Some(target) => self.find_receiver_table_index(target, follow_declared, depth + 1),
                None => match self.call_objects.get(&expr_id) {
                    Some(&object) if !follow_declared => Some(object),
                    _ => self.find_written_table(expr_id),
                },
            },
            _ => self.find_written_table(expr_id),
        }
    }

    /// The tables of this file an element write through `expr` (`tinsert(expr, v)`,
    /// `expr[k] = v`) stores into: the table `expr` holds, or for a field read
    /// (`self.items`, `private.list`) the tables the field's writes assign. Empty
    /// when `expr` may hold any other value (a `nil` write aside), including a
    /// field declaring a type, which types its elements instead.
    pub(super) fn element_write_tables(&self, expr: ExprId) -> Vec<TableIndex> {
        let mut tables = Vec::new();
        if !self.collect_element_write_tables(expr, 0, &mut tables, &mut Vec::new(), &mut Vec::new()) {
            tables.clear();
        }
        tables
    }

    /// Whether `key` appends to the field `target` reads (`t.f[#t.f + 1]`).
    pub(crate) fn appends_to(&self, key: ExprId, target: &(TableIndex, String)) -> bool {
        use crate::ast::Operator;
        matches!(self.expr(key), Expr::BinaryOp { op: Operator::Add, lhs, rhs }
            if matches!(self.expr(*lhs), Expr::UnaryOp { op: Operator::ArrayLength, operand }
                if self.field_read_target(*operand).as_ref() == Some(target))
            && self.number_literals.get(rhs).and_then(|n| n.parse::<f64>().ok()) == Some(1.0))
    }

    /// The field `expr` reads — `X.f`, or a local bound to one — as its
    /// receiver's table and the field's name.
    pub(crate) fn field_read_target(&self, expr: ExprId) -> Option<(TableIndex, String)> {
        let mut expr = expr;
        for depth in 0..8 {
            expr = match self.expr(expr) {
                Expr::FieldAccess { table, field, .. } => {
                    return self.find_receiver_table_index(*table, true, depth + 1).map(|base| (base, field.clone()));
                }
                Expr::SymbolRef(sym_idx, ver_idx) => self.sym(*sym_idx).versions[*ver_idx].type_source?,
                Expr::Grouped(inner)
                | Expr::StripNil(inner)
                | Expr::StripFalsy(inner)
                | Expr::AssignNarrow { inner, .. } => *inner,
                _ => return None,
            };
        }
        None
    }

    /// Whether an object of the class named `owner` may be the one `holder` describes: a
    /// class the other inherits from, or a `holder` that isn't a class.
    fn may_share_fields(&self, holder: TableIndex, owner: &str) -> bool {
        let Some(&owner) = self.classes.get(owner).or_else(|| self.ext.classes.get(owner)) else { return true };
        self.table(holder).class_name.is_none() || self.is_subclass_of(holder, owner) || self.is_subclass_of(owner, holder)
    }

    /// The tables of this file held in a field other files store elements into
    /// (`PreResolvedGlobals::element_stores`).
    pub(super) fn foreign_filled_tables(&self) -> HashSet<TableIndex> {
        let mut filled = HashSet::default();
        if self.ext.element_stores.is_empty() {
            return filled;
        }
        let own = self.tables.iter().enumerate().map(|(i, table)| (TableIndex(i), &table.fields));
        let overlaid = self.overlay_fields.iter().map(|(&table, fields)| (table, fields));
        for (holder, name, fi) in own.chain(overlaid).flat_map(|(table, fields)| fields.iter().map(move |(name, fi)| (table, name, fi))) {
            let Some(stores) = self.ext.element_stores.get(name) else { continue };
            let foreign = |store: &crate::pre_globals::ElementStore| {
                Some(store.file.as_path()) != self.file_path.as_deref()
                    && store.owner.as_ref().is_none_or(|owner| self.may_share_fields(holder, owner))
            };
            if !stores.iter().any(foreign) {
                continue;
            }
            for &write in std::iter::once(&fi.expr).chain(&fi.extra_exprs) {
                let mut values = vec![write];
                while let Some(value) = values.pop() {
                    match self.expr(self.ungrouped(value)) {
                        Expr::BinaryOp { op: crate::ast::Operator::Or, lhs, rhs } => values.extend([*lhs, *rhs]),
                        _ => filled.extend(self.find_table_index(value).filter(|table| !table.is_external())),
                    }
                }
            }
        }
        filled
    }

    /// Whether `expr` reads a field of another file's list: one the workspace scan
    /// typed no more than the table written there — the empty table of a field
    /// written `{}` (`deferred_table_fields`) or the bare `table` it parks on a
    /// `@class` field written `{}` — which a harvest types by the list the files
    /// writing it build. Its element type is what is stored into it, so a call
    /// storing into it (`tinsert(ns.list, v)`) adds an element, as into this file's
    /// lists, rather than checking the value against the elements.
    pub(super) fn reads_stored_list_field(&self, expr: ExprId) -> bool {
        let Some((base, field)) = self.field_read_target(expr) else { return false };
        self.get_field(base, &field).is_some_and(|fi| {
            fi.from_scan
                && fi.annotation_text.is_none()
                && fi.expr.is_external()
                && (self.ext.deferred_table_fields.contains_key(&fi.expr)
                    || fi.annotation.as_ref().is_some_and(|a| self.is_bare_scan_placeholder(a)))
        })
    }

    /// The function `expr` names, found without resolving it: a function
    /// definition, a field holding one (`table.insert`), or a symbol bound to
    /// either.
    pub(super) fn named_function(&self, expr: ExprId, depth: usize) -> Option<FunctionIndex> {
        if depth > 8 {
            return None;
        }
        match self.expr(expr) {
            Expr::FunctionDef(f) | Expr::Literal(ValueType::Function(Some(f))) => Some(*f),
            Expr::SymbolRef(sym_idx, ver_idx) => {
                let ver = &self.sym(*sym_idx).versions[*ver_idx];
                match (ver.type_source, &ver.resolved_type) {
                    (Some(type_source), _) => self.named_function(type_source, depth + 1),
                    (None, Some(ValueType::Function(Some(f)))) => Some(*f),
                    _ => None,
                }
            }
            Expr::FieldAccess { table, field, .. } => {
                let fi = self.find_receiver_table_index(*table, true, depth + 1)
                    .and_then(|base| self.get_field(base, field))?;
                match &fi.annotation {
                    Some(ValueType::Function(Some(f))) => Some(*f),
                    _ => self.named_function(fi.expr, depth + 1),
                }
            }
            _ => None,
        }
    }

    /// `expr` without the parentheses around it.
    pub(super) fn ungrouped(&self, mut expr: ExprId) -> ExprId {
        while let Expr::Grouped(inner) = self.expr(expr) {
            expr = *inner;
        }
        expr
    }

    /// Whether table `idx` takes its element type from the elements written into
    /// it: it isn't annotated, a `@class`, or built with positional elements.
    pub(super) fn element_type_from_writes(&self, idx: TableIndex) -> bool {
        let t = self.table(idx);
        !t.value_type_annotated && t.array_fields.is_empty() && t.class_name.is_none()
    }

    /// [`Self::element_write_tables`]: false when `expr` may hold a value that
    /// isn't one of this file's tables. `fields` and `merges` are the field reads
    /// and upvalue merges being expanded, which a write may read back.
    fn collect_element_write_tables(
        &self,
        expr: ExprId,
        depth: usize,
        tables: &mut Vec<TableIndex>,
        fields: &mut Vec<(TableIndex, String)>,
        merges: &mut Vec<ExprId>,
    ) -> bool {
        if depth > 8 {
            return false;
        }
        let next = match self.expr(expr) {
            Expr::Literal(ValueType::Nil) => return true,
            Expr::FieldAccess { table, field, .. } => {
                let Some(base) = self.find_receiver_table_index(*table, true, depth + 1) else {
                    return self.collect_element_field_tables(*table, field, depth, tables, fields, merges);
                };
                let Some(fi) = self.get_field(base, field).filter(|fi| fi.annotation.is_none()) else {
                    return false;
                };
                // A write reading the field it writes (`t.f = t.f or {}`) holds
                // nothing the field's other writes don't.
                let key = (base, field.clone());
                if fields.contains(&key) {
                    return true;
                }
                fields.push(key);
                let all = std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied())
                    .all(|write| self.collect_element_write_tables(write, depth + 1, tables, fields, merges));
                fields.pop();
                return all;
            }
            // `x or {}` holds what `x` does or the table it falls back to.
            Expr::BinaryOp { op: crate::ast::Operator::Or, lhs, rhs } => {
                return self.collect_element_write_tables(*rhs, depth + 1, tables, fields, merges)
                    && self.collect_element_write_tables(*lhs, depth + 1, tables, fields, merges);
            }
            // An upvalue read holds any value the file assigns the local.
            Expr::BranchMerge(members) if self.upvalue_merges.contains(&expr) => {
                if merges.contains(&expr) {
                    return true;
                }
                merges.push(expr);
                let all = members.iter()
                    .all(|&member| self.collect_element_write_tables(member, depth + 1, tables, fields, merges));
                merges.pop();
                return all;
            }
            Expr::SymbolRef(sym_idx, ver_idx) => {
                let source = self.sym(*sym_idx).versions[*ver_idx].type_source;
                // A local declared without a value holds nil.
                if source.is_none() && !sym_idx.is_external() && !self.param_symbols.contains(sym_idx) {
                    return true;
                }
                source
            }
            Expr::Grouped(inner)
            | Expr::StripNil(inner)
            | Expr::StripFalsy(inner)
            | Expr::AssignNarrow { inner, .. } => Some(*inner),
            // An element holds a table written into its table.
            Expr::BracketIndex { table, literal_key, .. } => {
                let mut held = Vec::new();
                return self.collect_element_write_tables(*table, depth + 1, &mut held, fields, merges)
                    && !held.is_empty()
                    && held.iter().all(|idx| self.collect_tables_under(*idx, literal_key.as_deref(), depth + 1, tables, fields, merges));
            }
            _ => None,
        };
        if let Some(next) = next {
            return self.collect_element_write_tables(next, depth + 1, tables, fields, merges);
        }
        let Some(idx) = self.find_written_table(expr).filter(|idx| !idx.is_external()) else {
            return false;
        };
        if !tables.contains(&idx) {
            tables.push(idx);
        }
        true
    }

    /// [`Self::collect_element_write_tables`] for the field `field` of an element of a
    /// table (`t[k].f`): what the tables written into it hold there.
    fn collect_element_field_tables(
        &self,
        element: ExprId,
        field: &str,
        depth: usize,
        tables: &mut Vec<TableIndex>,
        fields: &mut Vec<(TableIndex, String)>,
        merges: &mut Vec<ExprId>,
    ) -> bool {
        let mut records = Vec::new();
        if self.element_tables.is_empty()
            || !self.collect_element_write_tables(element, depth + 1, &mut records, fields, merges)
        {
            return false;
        }
        !records.is_empty() && records.iter().all(|&record| {
            let key = (record, field.to_string());
            if fields.contains(&key) {
                return true;
            }
            let Some(fi) = self.table(record).fields.get(field).filter(|fi| fi.annotation.is_none()) else { return false };
            fields.push(key);
            let all = std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied())
                .all(|write| self.collect_element_write_tables(write, depth + 1, tables, fields, merges));
            fields.pop();
            all
        })
    }

    /// [`Self::collect_element_write_tables`] for the elements of table `idx` — with
    /// `name`, for its field of that name (`t["name"]`).
    fn collect_tables_under(
        &self,
        idx: TableIndex,
        name: Option<&str>,
        depth: usize,
        tables: &mut Vec<TableIndex>,
        fields: &mut Vec<(TableIndex, String)>,
        merges: &mut Vec<ExprId>,
    ) -> bool {
        match name.and_then(|name| self.table(idx).fields.get(name)) {
            Some(fi) => {
                fi.annotation.is_none()
                    && std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied())
                        .all(|write| self.collect_element_write_tables(write, depth + 1, tables, fields, merges))
            }
            None => self.element_tables.get(&idx).and_then(|held| held.under(name)).is_some_and(|held| {
                for table in held {
                    if !tables.contains(&table) {
                        tables.push(table);
                    }
                }
                true
            }),
        }
    }

    /// Whether this file's writes of the external field `fi` type it here: a slot
    /// other files read the written values of, which the workspace scan typed —
    /// or only registered the existence of — without an annotation
    /// (`PreResolvedGlobals::deferred_slot_fields`).
    pub fn writes_type_field(&self, fi: &FieldInfo) -> bool {
        fi.annotation.is_none() && fi.annotation_text.is_none() && self.is_slot_primary(fi.expr)
    }

    /// Whether `class` is one the stubs declare for objects with methods (a frame, a
    /// library's widget), with no field of an author's here: such an object commonly has
    /// members its class doesn't, which a record an API returns (`SpellInfo`) doesn't.
    pub fn is_stub_object_class(&self, class: TableIndex) -> bool {
        let has_method = |idx: TableIndex| self.table(idx).fields.values()
            .any(|fi| matches!(fi.annotation, Some(ValueType::Function(_) | ValueType::FunctionSig(_))) || self.named_function(fi.expr, 0).is_some());
        self.table(class).class_name.as_ref().is_some_and(|name| {
            class.is_external() && !self.ext.deferred_class_field_paths.contains_key(name)
        }) && (has_method(class) || self.table(class).parent_classes.iter().copied().any(has_method))
    }

    /// Whether table `idx` holds named fields beside the elements this file writes into
    /// it under run-time keys (`state = { count = 0 }`, `state[k] = v`).
    pub fn holds_fields_and_elements(&self, idx: TableIndex) -> bool {
        let t = self.table(idx);
        !t.fields.is_empty() && t.constructor_bracket_count == 0 && self.write_keyed_tables.contains(&idx)
    }

    /// Whether a subclass of `class` has a field `name`.
    pub fn subclass_has_field(&self, class: TableIndex, name: &str) -> bool {
        self.ext.classes.values().chain(self.classes.values())
            .any(|&idx| idx != class && self.table(idx).fields.contains_key(name) && self.is_subclass_of(idx, class))
    }

    /// Whether the external field `fi` is one the workspace build only says exists
    /// (its `any`), which writes type in their own file.
    pub fn is_scan_any(&self, fi: &FieldInfo) -> bool {
        fi.annotation.is_none()
            && fi.annotation_text.is_none()
            && fi.expr.is_external()
            && matches!(self.ext.expr(fi.expr), Expr::Literal(ValueType::Any))
    }

    /// Whether this file's write `rhs` of the slot field `fi` (see
    /// [`Self::writes_type_field`]) types it here: unless it writes a named function
    /// over the function the workspace build holds there, whose signature crosses
    /// files on its own.
    pub fn write_types_slot(&self, fi: &FieldInfo, rhs: ExprId) -> bool {
        self.writes_type_field(fi)
            && (self.named_function(rhs, 0).is_none()
                || !matches!(self.ext.expr(fi.expr), Expr::Literal(ValueType::Function(Some(_)) | ValueType::FunctionSig(_))))
    }

    /// Whether `primary` is the table the workspace build holds at a field others
    /// fill (`App.Settings` written `CopyTable(...)` here, its entries elsewhere),
    /// carried in this file beside the file's own writes there (see
    /// [`Self::overlay_beside_scanned`]).
    pub fn is_container_primary(&self, primary: ExprId) -> bool {
        primary.is_external()
            && !self.is_slot_primary(primary)
            && matches!(self.ext.expr(primary), Expr::Literal(ValueType::Table(Some(t)))
                if t.is_external() && self.ext.table(*t).class_name.is_none() && !self.ext.table(*t).is_shapeless())
    }

    /// The field `fi` of an external table with this file's write `rhs` beside the
    /// workspace's value, where that still counts here: a slot other files type by what
    /// their files write, which this file's writes type past the scan's value, with the
    /// other files' ([`Self::write_types_slot`], [`Self::slot_union_exprs`]), or a table
    /// others fill ([`Self::is_container_primary`]), which stands where `rhs`, no table
    /// this file builds, says no more than a table (`App.Settings = CopyTable(...)`).
    pub(super) fn overlay_beside_scanned(&self, fi: &FieldInfo, rhs: ExprId) -> Option<FieldInfo> {
        let holds_container = || fi.annotation.is_none()
            && fi.annotation_text.is_none()
            && self.is_container_primary(fi.expr)
            && self.find_table_index(rhs).is_none();
        if !self.write_types_slot(fi, rhs) && !holds_container() {
            return None;
        }
        let mut fi = fi.clone();
        fi.extra_exprs.push(rhs);
        Some(fi)
    }

    /// Whether `ty` says nothing of a field a table stands at beyond being a table:
    /// a bare `table`, an untyped value, a table with nothing in it, or `nil`
    /// (a reset of the field).
    pub fn says_no_more_than_a_table(&self, ty: &ValueType) -> bool {
        match ty {
            ValueType::Table(None) | ValueType::Nil => true,
            ValueType::Table(Some(t)) => self.table(*t).is_shapeless(),
            ValueType::Union(members) => members.iter().all(|m| self.says_no_more_than_a_table(m)),
            other => other.contains_any(),
        }
    }

    /// Whether a field's primary write `primary` is the workspace scan's value for
    /// a slot other files read the written values of
    /// (`PreResolvedGlobals::deferred_slot_fields`), which a namespace field's copy
    /// in a file writing it carries (`ns.x = v`; see [`Self::slot_writes_choice`]).
    pub fn is_slot_primary(&self, primary: ExprId) -> bool {
        primary.is_external() && self.ext.deferred_slot_fields.contains_key(&primary)
    }

    /// Which writes type a field whose primary write is the scan's value for a slot
    /// ([`Self::is_slot_primary`]) in this file, which writes it too (`extras`;
    /// `resolve` types the primary, then each of this file's writes in order): its
    /// own once one resolves to a type other than a function or `any`, as past a
    /// `nil` initializer, or when it writes a function where the scan has none; the
    /// scan's when those that resolve are functions it typed, whose signatures cross
    /// files on their own, or say no more than `any`. `None` otherwise.
    pub fn slot_writes_choice(&self, primary: ExprId, extras: &[ExprId], mut resolve: impl FnMut(ExprId) -> Option<ValueType>) -> Option<SlotWrites> {
        if !self.is_slot_primary(primary) {
            return None;
        }
        let others = self.slot_others.get(&primary).copied().flatten();
        let scanned_function = resolve(primary).is_some_and(|ty| deferred::is_function_value(&ty) && !deferred::contains_untyped(&ty));
        let mut scanned = false;
        for &e in extras.iter().filter(|e| !e.is_external()) {
            match resolve(e) {
                Some(ty) if scanned_function && deferred::is_function_value(&ty) => scanned = true,
                Some(ty) if ty.contains_any() => {
                    if self.typed_operands(e, &mut resolve).is_empty() {
                        scanned = true;
                    } else {
                        return Some(SlotWrites::Own(others));
                    }
                }
                Some(_) => return Some(SlotWrites::Own(others)),
                // A write read while it resolves (`t.f = t.f or {}`): its other
                // operands, not the scan's placeholder.
                None if !self.typed_operands(e, &mut resolve).is_empty() => return Some(SlotWrites::Own(others)),
                None => {}
            }
        }
        scanned.then_some(SlotWrites::Scanned(others))
    }

    /// [`field_union_exprs`], for a field whose primary may be the scan's value for
    /// a slot ([`Self::slot_writes_choice`]): the other files' writes in place of
    /// the scan's, and the file's own past those saying no more than `any`, as the
    /// harvest takes them (`deferred::harvest_slots`).
    pub fn slot_union_exprs(&self, primary: ExprId, extras: &[ExprId], nil_primary: bool, mut resolve: impl FnMut(ExprId) -> Option<ValueType>) -> (Vec<ExprId>, bool) {
        // A `@class` field other files write too: the file's own writes saying more
        // than `any`, and the others' — unless all they say is `nil`, which the
        // harvest takes for nothing either (`deferred::gate_harvested_field`).
        if let Some(&others) = self.class_slots.get(&primary) {
            let mut writes: Vec<ExprId> = std::iter::once(primary).chain(extras.iter().copied())
                .filter(|e| !e.is_external())
                .collect();
            for e in self.class_peer_writes(primary) {
                if !writes.contains(&e) {
                    writes.push(e);
                }
            }
            // The scan's map, where the class harvest keeps it for other files: a
            // write that is a map of differing entries or says no more than a table
            // (`deferred::gate_class_fields`).
            if let Some(&scanned) = self.own_map_slots.get(&primary)
                && (self.own_map_kept.contains(&primary)
                    || writes.iter().any(|&e| self.writes_mixed_map(e) || resolve(e).is_some_and(|ty| self.is_shapeless_table_type(&ty))))
            {
                return (vec![scanned], false);
            }
            let mut own: Vec<ExprId> = writes.iter().flat_map(|&e| self.typed_operands(e, &mut resolve)).collect();
            // Past a write saying no more than `any`, tables saying no more than "a
            // table" say nothing either (`AnyFieldWrites`), when the others are all
            // such, or one is a list or map of typed elements: as the harvest drops
            // them (`deferred::gate_class_fields`).
            let untyped = writes.iter().any(|&e| resolve(e).is_none_or(|ty| ty.contains_any()));
            let shapeless = |ty: &ValueType| self.is_shapeless_table_type(ty);
            let typed_elements = |ty: &ValueType| match ty {
                ValueType::Table(Some(idx)) => self.table(*idx).value_type.as_ref().is_some_and(|v| !v.contains_any()),
                ValueType::TableShape(shape) => shape.value_type.as_ref().is_some_and(|v| !v.contains_any()),
                _ => false,
            };
            if untyped
                && (own.iter().all(|&e| resolve(e).is_some_and(|ty| shapeless(&ty)))
                    || own.iter().any(|&e| resolve(e).is_some_and(|ty| typed_elements(&ty))))
            {
                own.retain(|&e| !resolve(e).is_some_and(|ty| shapeless(&ty)));
            }
            self.drop_empty_beside_filled(&mut own, others, &mut resolve);
            let all = own.into_iter().chain(others).collect::<Vec<_>>();
            // Nothing saying more than `any` but resets: the workspace's value, as
            // other files read it.
            if primary.is_external() && all.iter().all(|&e| matches!(self.expr(e), Expr::Literal(ValueType::Nil))) {
                return (vec![primary], false);
            }
            if !all.iter().all(|&e| matches!(resolve(e), Some(ValueType::Nil))) {
                return (all, true);
            }
            // Resets beside a write of what the file can't type, where no other file's
            // writes say more than `any`: it holds that too.
            if untyped && others.is_none() && !all.is_empty() && self.class_peers.contains_key(&primary) {
                return (writes, true);
            }
        }
        if self.is_container_primary(primary) {
            // The workspace's table, unless this file's writes say more of the field.
            let own: Vec<ExprId> = extras.iter().copied().filter(|e| !e.is_external()).collect();
            return match own.iter().all(|&e| resolve(e).is_none_or(|ty| self.says_no_more_than_a_table(&ty))) {
                true => (vec![primary], false),
                false => (own, true),
            };
        }
        match self.slot_writes_choice(primary, extras, &mut resolve) {
            Some(SlotWrites::Scanned(others)) => (vec![others.unwrap_or(primary)], false),
            Some(SlotWrites::Own(others)) => {
                let mut own: Vec<ExprId> = extras.iter().flat_map(|&e| self.typed_operands(e, &mut resolve)).collect();
                self.drop_empty_beside_filled(&mut own, others, &mut resolve);
                (others.into_iter().chain(own).collect(), true)
            }
            None => self.written_union_exprs(primary, extras, nil_primary),
        }
    }

    /// Drop the empty tables among the writes `own` this file gives a slot whose `others`
    /// writers fill (`ns.timers = ns.timers or {}` in the file reading what another puts
    /// there): they say nothing beside its elements, as to the files writing neither.
    fn drop_empty_beside_filled(&self, own: &mut Vec<ExprId>, others: Option<ExprId>, mut resolve: impl FnMut(ExprId) -> Option<ValueType>) {
        if others.and_then(&mut resolve).is_some_and(|ty| deferred::holds_elements(&ty)) {
            own.retain(|&e| !resolve(e).is_some_and(|ty| self.is_shapeless_table_type(&ty)));
        }
    }

    /// [`field_union_exprs`], each write by the values it gives the field
    /// ([`Self::written_values`]): the writes of a field neither a slot nor a
    /// container.
    pub fn written_union_exprs(&self, primary: ExprId, extras: &[ExprId], nil_primary: bool) -> (Vec<ExprId>, bool) {
        // The workspace scan's `any` for a field this file writes says nothing
        // beside the file's writes.
        let scan_any = primary.is_external()
            && extras.iter().any(|e| !e.is_external())
            && matches!(self.ext.expr(primary), Expr::Literal(ValueType::Any));
        let (exprs, skip_primary) = field_union_exprs(primary, extras, nil_primary || scan_any);
        if self.self_reads.is_empty() {
            return (exprs, skip_primary);
        }
        let mut written = Vec::with_capacity(exprs.len());
        for e in exprs {
            self.written_values(e, &mut written);
        }
        (written, skip_primary)
    }

    /// The values the write `e` gives its target: `e`, or of an `or` chain reading
    /// the target itself (`t.f = t.f or {}`, [`Self::self_reads`]) its other
    /// operands, the value already there being what the target's other writes hold.
    pub fn written_values(&self, e: ExprId, out: &mut Vec<ExprId>) {
        let mut operands = Vec::new();
        self.or_operands(e, &mut operands);
        if !operands.iter().any(|o| self.self_reads.contains(o)) {
            out.push(e);
            return;
        }
        for o in operands {
            let chain = matches!(self.expr(o), Expr::Grouped(_) | Expr::BinaryOp { op: crate::ast::Operator::Or, .. });
            if !chain && !self.self_reads.contains(&o) {
                out.push(o);
            }
        }
    }

    /// Record the operands of the `or` chain `value` that read the target `names`
    /// (root first) it is written to ([`Self::self_reads`]), a global or a field
    /// of one, whose value there other writes hold — not a field of a local or
    /// parameter, whose value there its class may declare.
    pub(super) fn mark_self_reads(&mut self, names: &[String], value: ExprId) {
        let mut operands = Vec::new();
        self.or_operands(value, &mut operands);
        for operand in operands {
            if self.reads_path(operand, names) {
                self.self_reads.insert(operand);
            }
        }
    }

    /// Whether `expr` reads the name chain `names` (root first): `a.b.c` for
    /// `["a", "b", "c"]`.
    fn reads_path(&self, expr: ExprId, names: &[String]) -> bool {
        let Some((last, receiver)) = names.split_last() else { return false };
        match self.expr(expr) {
            Expr::FieldAccess { table, field, .. } => field == last && ensure_sufficient_stack(|| self.reads_path(*table, receiver)),
            Expr::SymbolRef(sym, _) if receiver.is_empty() => {
                matches!(&self.sym(*sym).id, SymbolIdentifier::Name(name) if name == last)
                    && (sym.is_external() || (self.sym(*sym).scope_idx == ScopeIndex(0) && !self.local_decl_symbols.contains(sym)))
            }
            _ => false,
        }
    }

    /// The operands of the `or` chain `expr` is (through parentheses), nested ones
    /// included, which [`Self::typed_operands`] may take in its place.
    pub fn or_operands(&self, expr: ExprId, out: &mut Vec<ExprId>) {
        match *self.expr(expr) {
            Expr::Grouped(inner) => {
                out.push(inner);
                ensure_sufficient_stack(|| self.or_operands(inner, out));
            }
            Expr::BinaryOp { op: crate::ast::Operator::Or, lhs, rhs } => {
                for operand in [lhs, rhs] {
                    out.push(operand);
                    ensure_sufficient_stack(|| self.or_operands(operand, out));
                }
            }
            _ => {}
        }
    }

    /// Whether `expr`, or an operand of the `or` chain it is, is a call returning a
    /// `T[K]` it leaves unbound ([`Self::unbound_access_calls`]).
    pub fn holds_unbound_access(&self, expr: ExprId) -> bool {
        if self.unbound_access_calls.is_empty() {
            return false;
        }
        let mut operands = vec![expr];
        self.or_operands(expr, &mut operands);
        operands.iter().any(|e| self.unbound_access_calls.contains(e))
    }

    /// The parts of the value `expr` that say more than `any`, as the slot harvest
    /// takes a write: the value itself, or of an `or` chain the operands that do
    /// (`t.f = t.f or {}`, the field read in its own write untyped or unresolved),
    /// else none. A `T[K]` a call leaves unbound counts too: the slot holds a value of
    /// any type beside the others.
    pub fn typed_operands(&self, expr: ExprId, resolve: &mut impl FnMut(ExprId) -> Option<ValueType>) -> Vec<ExprId> {
        if self.self_reads.contains(&expr) {
            return Vec::new();
        }
        let reads_itself = || {
            let mut operands = Vec::new();
            self.or_operands(expr, &mut operands);
            operands.iter().any(|e| self.self_reads.contains(e))
        };
        if resolve(expr).is_some_and(|ty| !ty.contains_any() || self.unbound_access_calls.contains(&expr)) && !reads_itself() {
            return vec![expr];
        }
        match *self.expr(expr) {
            Expr::Grouped(inner) => ensure_sufficient_stack(|| self.typed_operands(inner, resolve)),
            Expr::BinaryOp { op: crate::ast::Operator::Or, lhs, rhs } => {
                // `c and x or y`: where the `and` holds, the `or` gives `x`.
                let mut lhs = lhs;
                while let Expr::Grouped(inner) = *self.expr(lhs) {
                    lhs = inner;
                }
                if let Expr::BinaryOp { op: crate::ast::Operator::And, rhs: held, .. } = *self.expr(lhs) {
                    lhs = held;
                }
                let mut out = ensure_sufficient_stack(|| self.typed_operands(lhs, resolve));
                out.extend(ensure_sufficient_stack(|| self.typed_operands(rhs, resolve)));
                out
            }
            _ => Vec::new(),
        }
    }

    /// Whether `idx` is the table holding what files define or write through the
    /// object of a call the workspace build doesn't type (`TableInfo::placeholder`,
    /// `keep_call_field_methods`).
    pub fn is_call_object_members(&self, idx: TableIndex) -> bool {
        idx.is_external() && self.table(idx).placeholder
    }

    /// Whether `idx` is the table of what files write on a global a call creates
    /// (`PreResolvedGlobals::call_global_instances`) that the global's own
    /// definitions by name (`function MyFrame:Refresh()`) made, and so named.
    pub fn is_named_call_global_instance(&self, idx: TableIndex) -> bool {
        self.ext.is_call_global_instance(idx) && self.table(idx).class_name.is_some()
    }

    /// Whether this file makes the call creating the global whose object `instance` is
    /// part of ([`Self::created_global_instances`]).
    pub fn creates_instance(&self, instance: TableIndex) -> bool {
        self.created_global_instances.values().any(|&t| t == instance)
    }

    /// Whether `ty` says no more than "a table" (`table`, an empty shape, or another
    /// file's table with nothing in it here), which a read of a field through an
    /// intersection drops beside a member's specific table: the dual of
    /// `make_union`'s `table | T → table`. A table of this file isn't, empty or
    /// not: what the file writes into it after the fixpoint reaches the read
    /// through it.
    pub fn is_generic_table(&self, ty: &ValueType) -> bool {
        match ty {
            ValueType::Table(None) => true,
            ValueType::TableShape(shape) => shape.fields.is_empty() && shape.is_record(),
            ValueType::Table(Some(idx)) => idx.is_external()
                && self.table(*idx).is_shapeless()
                && self.overlay_fields.get(idx).is_none_or(|fields| fields.is_empty()),
            _ => false,
        }
    }

    /// `field_types`, what the members of an intersection read for a field, without
    /// the generic tables ([`Self::is_generic_table`]) when a specific one is there.
    pub fn narrow_intersection_field_types(&self, field_types: &mut Vec<ValueType>) {
        let specific = |t: &ValueType| matches!(t, ValueType::Table(Some(_)) | ValueType::TableShape(_)) && !self.is_generic_table(t);
        if field_types.iter().any(specific) && field_types.iter().any(|t| self.is_generic_table(t)) {
            field_types.retain(|t| !self.is_generic_table(t));
        }
    }

    /// `field_types`, what the members of an intersection read for a field, with a
    /// member's class giving way to a sibling's subclass of it: `{frame: Button} &
    /// AceGUIWidget` (whose `frame` is a `Frame`) reads `frame` as the `Button`. A
    /// member that reads the class joined with more (`Frame & {obj: AceGUIWidget}`)
    /// gives the rest to a sibling's subclass or the class itself (`Button & {obj:
    /// AceGUIWidget}`, `Frame & {obj: AceGUIWidget}`), and a class gives way to a
    /// subclass inside a sibling's intersection the same way.
    pub fn narrow_intersection_field_classes(&self, field_types: &mut Vec<ValueType>) {
        let class_of = |t: &ValueType| match t { ValueType::Table(Some(idx)) => Some(*idx), _ => None };
        // `is_subclass_of` holds for the class itself; a plain class only gives way
        // to a strict subclass, which keeps it from also giving way to the member
        // whose rest it takes.
        let narrows = |a: TableIndex, b: TableIndex| self.is_subclass_of(a, b) && !self.is_subclass_of(b, a);
        let plain: Vec<TableIndex> = field_types.iter().filter_map(class_of).collect();
        let joined: Vec<TableIndex> = field_types.iter()
            .filter_map(|t| match t { ValueType::Intersection(members) => Some(members), _ => None })
            .flatten()
            .filter_map(class_of)
            .collect();
        if plain.is_empty() || plain.len() + joined.len() < 2 {
            return;
        }
        // The members an intersection that gives way leaves to each subclass.
        let mut carried: Vec<(TableIndex, Vec<ValueType>)> = Vec::new();
        field_types.retain(|t| match t {
            ValueType::Table(Some(b)) => !plain.iter().chain(&joined).any(|&a| narrows(a, *b)),
            ValueType::Intersection(members) => {
                let narrowed = |m: &ValueType| class_of(m).is_some_and(|b| plain.iter().any(|&a| self.is_subclass_of(a, b)));
                if !members.iter().any(narrowed) {
                    return true;
                }
                let rest: Vec<ValueType> = members.iter().filter(|m| !narrowed(m)).cloned().collect();
                for &a in plain.iter().filter(|&&a| members.iter().filter_map(class_of).any(|b| self.is_subclass_of(a, b))) {
                    carried.push((a, rest.clone()));
                }
                false
            }
            _ => true,
        });
        for t in field_types.iter_mut() {
            let ValueType::Table(Some(a)) = *t else { continue };
            let mut members = vec![t.clone()];
            for m in carried.iter().filter(|(s, _)| *s == a).flat_map(|(_, rest)| rest) {
                if !members.contains(m) {
                    members.push(m.clone());
                }
            }
            if members.len() > 1 {
                *t = ValueType::Intersection(members);
            }
        }
    }

    /// Whether the author declares `field` (an `@field` or `---@type`) on one of `tables`
    /// other than the table of what files write on a global a call creates, or on an
    /// ancestor.
    pub fn declares_beside_instance(&self, tables: &[TableIndex], field: &str) -> bool {
        let declared_on = |t: TableIndex| self.table(t).fields.get(field)
            .is_some_and(|fi| fi.annotation.is_some() && !fi.scan_inferred());
        tables.iter().filter(|&&t| !self.ext.is_call_global_instance(t))
            .any(|&t| declared_on(t) || self.table(t).parent_classes.iter().any(|&p| declared_on(p)))
    }

    /// `tables`, the members a read of `field` looks in, without the table of what
    /// files write on a global a call creates (`deferred::with_instance_table`)
    /// where another member types the field: an author's `@field` or `---@type` on
    /// its class or an ancestor, as it does any slot, or anything at all while no
    /// other file's write types the instance's here (its existence `any`, or the
    /// table the build makes to hold deeper writes, which say nothing of its
    /// value). While a write of this file through a frame local is still to land
    /// (`pending`), the read waits for it, the instance's included. The instance
    /// holds the members the call's type doesn't.
    pub fn without_shadowed_instances(&self, tables: Vec<TableIndex>, field: &str, pending: bool) -> Vec<TableIndex> {
        if !tables.iter().any(|&t| self.ext.is_call_global_instance(t)) {
            return tables;
        }
        let others = || tables.iter().copied().filter(|&t| !self.ext.is_call_global_instance(t));
        let declared = self.declares_beside_instance(&tables, field);
        // A function defined on the global replaces the one its call's class has, for
        // every reader; in a file defining it, it is on that file's view of the class.
        let is_function = |fi: &FieldInfo| matches!(self.expr(fi.expr), Expr::FunctionDef(_));
        let defines = |t: TableIndex| if self.ext.is_call_global_instance(t) {
            self.table(t).fields.get(field).is_some_and(is_function)
        } else {
            self.get_field_direct(t, field).is_some_and(|fi| !fi.expr.is_external() && is_function(fi))
        };
        if !declared && tables.iter().any(|&t| self.ext.is_call_global_instance(t) && defines(t)) {
            return tables.iter().copied().filter(|&t| self.ext.is_call_global_instance(t) || defines(t)).collect();
        }
        let held = declared || pending || others().any(|t| self.get_field(t, field).is_some());
        if !held {
            return tables;
        }
        let typed_here = |t: TableIndex| self.overlay_fields.get(&t).is_some_and(|fields| fields.contains_key(field));
        let shadowed = |t: TableIndex| self.ext.is_call_global_instance(t) && (declared || pending || !typed_here(t));
        tables.iter().copied().filter(|&t| !shadowed(t)).collect()
    }

    /// A scan-fabricated bare `table` placeholder that is never an authoritative
    /// field type: either `Table(None)` (a parked bare `table` with no `TableInfo`
    /// to flag), or a `Table(Some(idx))` whose table carries [`TableInfo::placeholder`]
    /// — the existing "workspace-scan placeholder, parked because a call's return
    /// type couldn't be resolved" marker, set at the addon-namespace parking sites
    /// and consumed symmetrically by `is_table_subtype_impl`. The self-field/global
    /// scan parks one of these on a field whose only writer it couldn't type but is
    /// known to be a table (a `{}` constructor whose shape it couldn't capture, an
    /// addon-namespace funcall whose chain stayed unresolved), so it carries no shape
    /// and no author annotation and must never override an actual write type. (A
    /// fully type-unknown writer — a chained call that may return a non-table — parks
    /// `Any` instead, which is universally assignable.) A scan-inferred table that
    /// *does* carry a shape (an unflagged table with real fields) is not a placeholder.
    pub fn is_bare_scan_placeholder(&self, vt: &ValueType) -> bool {
        match vt {
            ValueType::Table(None) => true,
            ValueType::Table(Some(idx)) => self.table(*idx).placeholder,
            _ => false,
        }
    }

    /// Whether `vt` says no more than "a table": a bare `table`, or a shapeless one
    /// (`TableInfo::is_shapeless`, a `{}`) this file adds no fields to.
    /// Whether the first write of a field, `primary` (resolved to `primary_ty`), is
    /// an empty table (`C.pages = {}`): one only initializing the field, as a `nil`
    /// one does, when a later write replaces it with a table saying more
    /// (`self.pages = { general = … }`, [`Self::is_typed_table_type`]), which the
    /// class harvest drops beside it too (`deferred::gate_class_fields`).
    pub fn empty_table_initializer(&self, primary: ExprId, primary_ty: Option<&ValueType>) -> bool {
        !primary.is_external()
            && matches!(self.expr(primary), Expr::TableConstructor(_))
            && primary_ty.is_some_and(|ty| self.is_shapeless_table_type(ty))
    }

    /// Whether `vt` is a table saying more than "a table": fields or elements.
    pub fn is_typed_table_type(&self, vt: &ValueType) -> bool {
        match vt {
            ValueType::Table(Some(_)) => !self.is_shapeless_table_type(vt),
            ValueType::TableShape(_) => true,
            _ => false,
        }
    }

    pub fn is_shapeless_table_type(&self, vt: &ValueType) -> bool {
        match vt {
            ValueType::Table(None) => true,
            ValueType::Table(Some(idx)) => self.table(*idx).is_shapeless()
                && self.overlay_fields.get(idx).is_none_or(|fields| fields.is_empty()),
            _ => false,
        }
    }

    /// A table type the workspace scan gave a field that says no more than "a
    /// table": a bare placeholder (`is_bare_scan_placeholder`), or the empty
    /// anonymous table it builds for `ns.list = {}` when no file adds fields or
    /// elements to it — this file's included (`overlay_fields`).
    pub fn is_shapeless_scan_table(&self, vt: &ValueType) -> bool {
        self.is_bare_scan_placeholder(vt)
            || (matches!(vt, ValueType::Table(Some(idx)) if idx.is_external()) && self.is_shapeless_table_type(vt))
    }

    /// Whether writing `rhs` to field `fi` (`table.field`) types the field in this file over a
    /// type the workspace scan gave it that says no more than "a table"
    /// (`is_shapeless_scan_table`): `rhs` is a table this file builds (`writes_built_table`).
    pub(super) fn write_types_shapeless_scan_field(&self, fi: &FieldInfo, table: TableIndex, field: &str, rhs: ExprId) -> bool {
        fi.from_scan
            && fi.annotation_text.is_none()
            && fi.annotation.as_ref().is_some_and(|a| self.is_shapeless_scan_table(a))
            && self.writes_built_table(rhs, table, field)
    }

    /// When the placeholder the workspace scan left in `fi` stands for calls it
    /// couldn't type (`deferred_call_fields`) and some are this file's: the others,
    /// made in other files. This file's own writes of the field are the rest.
    pub(super) fn other_files_placeholder_calls(&self, fi: &FieldInfo) -> Option<Vec<deferred::DeferredCallField>> {
        let (Some(calls), Some(path)) = (self.ext.deferred_call_fields.get(&fi.expr), &self.file_path) else { return None };
        calls.iter().any(|call| call.path == *path)
            .then(|| calls.iter().filter(|call| call.path != *path).cloned().collect())
    }

    /// Whether the placeholder the workspace scan left in `fi` stands only for
    /// calls other files make (`deferred_call_fields`), which the call-field
    /// harvest types here: the field this file reads, not one it writes.
    pub(super) fn placeholder_calls_only_in_other_files(&self, fi: &FieldInfo) -> bool {
        let (Some(calls), Some(path)) = (self.ext.deferred_call_fields.get(&fi.expr), &self.file_path) else { return false };
        !calls.iter().any(|call| call.path == *path)
    }

    /// Record the tables of this file `writes` hold, written to a field over the
    /// workspace scan's type for it, in `unknown_element_tables`, and the maps among
    /// them in `scanned_field_maps`: a map whose entries' types differ gets no
    /// element type, the one its constructor's literals gave it included.
    pub(super) fn mark_unknown_element_tables(&mut self, writes: impl IntoIterator<Item = ExprId>) {
        for write in writes {
            if let Some(idx) = self.find_table_index(write).filter(|idx| !idx.is_external()) {
                self.unknown_element_tables.insert(idx);
                let t = &mut self.tables[idx.val()];
                if t.constructor_bracket_count > 0 {
                    self.scanned_field_maps.insert(idx);
                    if matches!(&t.value_type, Some(ValueType::Union(members)) if map_entries_differ(members)) {
                        t.key_type = None;
                        t.value_type = None;
                    }
                }
            }
        }
    }

    /// Whether `expr`, written to field `field` of table `table`, is a table this
    /// file builds (`{}`, `{ a, b }`, `{ x = 1 }`, `{ [k] = v }`), possibly through a
    /// local, or as the fallback of a lazy `t.field = t.field or {}`; any other
    /// `x or {}` holds what `x` does, saved data say.
    pub(super) fn writes_built_table(&self, expr: ExprId, table: TableIndex, field: &str) -> bool {
        let expr = match self.expr(expr) {
            Expr::BinaryOp { op: crate::ast::Operator::Or, lhs, rhs }
                if matches!(self.expr(*lhs), Expr::FieldAccess { table: receiver, field: read, .. }
                    if read == field && self.find_receiver_table_index(*receiver, true, 0) == Some(table)) => *rhs,
            _ => expr,
        };
        self.find_table_index(expr).is_some_and(|idx| {
            let t = self.table(idx);
            !idx.is_external()
                && t.class_name.is_none()
                && !t.value_type_annotated
        })
    }

    /// Whether `expr` is a `[k] = v` map whose entries' types differ
    /// (`map_entries_differ`), which types a field in other files no more than the
    /// scan's `table` (see `scanned_field_maps`).
    pub(crate) fn writes_mixed_map(&self, expr: ExprId) -> bool {
        self.find_table_index(expr).is_some_and(|idx| {
            let t = self.table(idx);
            t.constructor_bracket_count > 0
                && matches!(&t.value_type, Some(ValueType::Union(members)) if map_entries_differ(members))
        })
    }

    /// Whether a write to the external field `fi` is typed by its own value `rhs`
    /// rather than the field's annotation: a file-level write of a table over a
    /// type the workspace scan inferred (a bare `table` or an unnamed constructor
    /// shape) instead of one an author declared.
    pub(super) fn write_supersedes_scanned_type(&self, fi: &FieldInfo, rhs: ExprId, in_function: bool) -> bool {
        !in_function
            && fi.from_scan
            && match fi.annotation {
                Some(ValueType::Table(None)) => true,
                Some(ValueType::Table(Some(idx))) => self.table(idx).class_name.is_none(),
                _ => false,
            }
            && self.find_table_index(rhs).is_some()
    }

    /// Whether `t["key"] = v` writes an element of `t` (table `idx`) rather than
    /// a field: `t` is a map or array, whose entries its key/value types
    /// describe, and `key` doesn't name one of its fields (a read of `t["key"]`
    /// resolves such a field first).
    pub(super) fn is_element_write(&self, idx: TableIndex, key: &str) -> bool {
        let t = self.table(idx);
        (t.key_type.is_some() || t.value_type.is_some()) && !self.has_field(idx, key)
    }

    /// The local table a `setmetatable(t, mt)` call `expr_id` makes an instance of
    /// (`t`), for a value that declares a class: its entries are the class's, as a
    /// table constructor's are.
    pub(super) fn setmetatable_instance_table(&self, expr_id: ExprId) -> Option<TableIndex> {
        self.find_table_index(self.setmetatable_target(expr_id)?).filter(|t| !t.is_external())
    }

    /// The table argument `t` of a `setmetatable(t, mt)` call `expr_id`: the value
    /// the call returns. The callee may be a local bound to the global (`local
    /// setmetatable = setmetatable`).
    pub(super) fn setmetatable_target(&self, expr_id: ExprId) -> Option<ExprId> {
        let Expr::FunctionCall { func, args, ret_index: 0, .. } = self.expr(expr_id) else { return None };
        let smt = self.ext.setmetatable_func_idx?;
        let mut callee = *func;
        for _ in 0..8 {
            let Expr::SymbolRef(sym, ver) = self.expr(callee) else { return None };
            let version = self.sym(*sym).versions.get(*ver)?;
            if sym.is_external() {
                return (version.resolved_type == Some(ValueType::Function(Some(smt))))
                    .then(|| args.first().copied())
                    .flatten();
            }
            callee = version.type_source?;
        }
        None
    }

    pub(super) fn find_table_index(&self, expr_id: ExprId) -> Option<TableIndex> {
        self.value_table(expr_id, false)
    }

    /// [`Self::find_table_index`] for a value written through (a field-write chain's
    /// intermediate, a method's receiver, a table elements are stored into): also
    /// the table `t` of the
    /// `setmetatable(t, mt)` call that returns it, so `ns.Child = setmetatable({},
    /// Base)` takes `ns.Child.x = v` on that table, as `setmetatable(ns.Child, Base)`
    /// does. Not for a constructor checked against its declared type, which a
    /// `setmetatable` instance isn't: it reads the fields it lacks through `mt`.
    pub(super) fn find_written_table(&self, expr_id: ExprId) -> Option<TableIndex> {
        self.value_table(expr_id, true)
    }

    fn value_table(&self, expr_id: ExprId, through_setmetatable: bool) -> Option<TableIndex> {
        match self.expr(expr_id) {
            Expr::TableConstructor(idx) => Some(*idx),
            Expr::Literal(ValueType::Table(Some(idx))) => Some(*idx),
            Expr::SymbolRef(sym_idx, ver_idx) => {
                let sym_idx = *sym_idx;
                let ver_idx = *ver_idx;
                let ver = &self.sym(sym_idx).versions[ver_idx];
                if let Some(type_source) = ver.type_source {
                    ensure_sufficient_stack(|| self.value_table(type_source, through_setmetatable))
                } else {
                    // External symbols may not have type_source but have resolved_type
                    match &ver.resolved_type {
                        Some(ValueType::Table(Some(idx))) => Some(*idx),
                        _ => None,
                    }
                }
            }
            Expr::Grouped(inner)
            | Expr::StripNil(inner)
            | Expr::StripFalsy(inner)
            | Expr::AssignNarrow { inner, .. } => ensure_sufficient_stack(|| self.value_table(*inner, through_setmetatable)),
            // A narrowing call (`Mixin(t, M)`, `Lib:Embed(t)`) changes its argument
            // in place: the table is the argument's, written through as before.
            Expr::FunctionCall { args, .. } => {
                let arg = match self.narrowing_calls.get(&expr_id) {
                    Some(&arg) => *args.get(arg)?,
                    None if through_setmetatable => self.setmetatable_target(expr_id)?,
                    None => return None,
                };
                ensure_sufficient_stack(|| self.value_table(arg, through_setmetatable))
            }
            _ => None,
        }
    }

    /// The target a narrowing fact needs to apply to the value `expr_id` reads:
    /// the root symbol for a bare read (`x`), the exact chain for a field read
    /// (`x.a.b`). A fact about `x` says nothing about `x.a`.
    pub fn narrow_target(&self, expr_id: ExprId) -> Option<NarrowTarget> {
        let sym_idx = self.find_root_symbol(expr_id)?;
        // A merged version (`BranchMerge`), which `find_root_symbol` sees through
        // but the chain walk doesn't, reads the symbol itself.
        let chain = self.extract_field_chain(expr_id).map(|(_, chain)| chain).unwrap_or_default();
        Some(if chain.is_empty() { NarrowTarget::Symbol(sym_idx) } else { NarrowTarget::Field(sym_idx, chain) })
    }

    pub fn find_root_symbol(&self, expr_id: ExprId) -> Option<SymbolIndex> {
        match self.expr(expr_id) {
            Expr::SymbolRef(sym_idx, _) => Some(*sym_idx),
            Expr::FieldAccess { table, .. } => ensure_sufficient_stack(|| self.find_root_symbol(*table)),
            Expr::Grouped(inner) => ensure_sufficient_stack(|| self.find_root_symbol(*inner)),
            Expr::StripNil(inner) | Expr::StripFalsy(inner) => ensure_sufficient_stack(|| self.find_root_symbol(*inner)),
            Expr::AssignNarrow { inner, .. } => ensure_sufficient_stack(|| self.find_root_symbol(*inner)),
            Expr::BranchMerge(exprs) => exprs.first().and_then(|e| ensure_sufficient_stack(|| self.find_root_symbol(*e))),
            _ => None,
        }
    }

    /// Extract the full field chain from a nested FieldAccess expression.
    /// E.g. `FieldAccess(FieldAccess(SymRef(self), "_state"), "x")` → `(self, ["_state", "x"])`
    pub fn extract_field_chain(&self, expr_id: ExprId) -> Option<(SymbolIndex, Vec<String>)> {
        let mut fields = Vec::new();
        let mut current = expr_id;
        loop {
            match self.expr(current) {
                Expr::FieldAccess { table, field, .. } => {
                    fields.push(field.clone());
                    current = *table;
                }
                Expr::BracketIndex { table, literal_key: Some(key), .. } => {
                    fields.push(key.clone());
                    current = *table;
                }
                Expr::BracketIndex { table, key, literal_key: None, .. } => {
                    // Variable bracket key: extract the variable name for chain matching
                    if let Expr::SymbolRef(key_sym, _) = self.expr(*key)
                        && let SymbolIdentifier::Name(name) = &self.sym(*key_sym).id {
                        fields.push(name.clone());
                        current = *table;
                    } else {
                        return None;
                    }
                }
                Expr::SymbolRef(sym_idx, _) => {
                    fields.reverse();
                    return Some((*sym_idx, fields));
                }
                Expr::Grouped(inner) |
                Expr::StripNil(inner) |
                Expr::StripFalsy(inner) |
                Expr::TypeFilter(inner, _) => {
                    current = *inner;
                }
                Expr::AssignNarrow { inner, .. } => {
                    current = *inner;
                }
                _ => return None,
            }
        }
    }

    // ── Overlay-aware field lookups ──────────────────────────────────────────

    /// Look up a field on a table, checking per-file overlay first for external tables,
    /// then walking parent_classes for inherited fields, then metatable __index chain.
    pub fn resolve_constructor_func(&self, table_idx: TableIndex) -> Option<FunctionIndex> {
        let ctor_name = self.table(table_idx).constructors.iter().next().cloned()
            .or_else(|| {
                self.table(table_idx).parent_classes.clone().iter()
                    .find_map(|&p| self.table(p).constructors.iter().next().cloned())
            })?;
        let field = self.get_field(table_idx, &ctor_name)
            .or_else(|| self.table(table_idx).parent_classes.clone().iter()
                .find_map(|&p| self.get_field(p, &ctor_name)))?;
        if let Expr::FunctionDef(fi) = self.expr(field.expr) {
            Some(*fi)
        } else {
            None
        }
    }

    /// The class `ty` is an instance of, when it is an instance table: one holding
    /// the methods defined through a field (`function R.f:m()`), whose first parent
    /// is its class (`instance_parents` in `pre_globals`).
    pub fn instance_class(&self, ty: &ValueType) -> Option<ValueType> {
        let ValueType::Table(Some(idx)) = ty else { return None };
        let t = self.table(*idx);
        let &class = t.parent_classes.first()?;
        (t.class_name.is_some() && self.table(class).class_name == t.class_name).then_some(ValueType::Table(Some(class)))
    }

    /// The member of the intersection `ty` (`nil` aside) standing for one object
    /// (an instance table, [`Self::instance_class`]: a call's object) that holds
    /// the field `field` itself. Its own field is the object's: a class beside it
    /// would add the one its parents reach (`Button & Template`, whose template
    /// is a `Button`, reaches the file's view of `Button`, which every object of
    /// it shares), where in Lua an object's own field shadows its classes'.
    pub fn own_instance_member(&self, ty: &ValueType, field: &str) -> Option<TableIndex> {
        let ValueType::Intersection(members) = ty.strip_nil() else { return None };
        members.iter().find_map(|m| match m {
            ValueType::Table(Some(idx))
                if !idx.is_external()
                    && self.tables[idx.val()].fields.contains_key(field)
                    && self.instance_class(m).is_some() => Some(*idx),
            _ => None,
        })
    }

    /// The table to hold the methods defined through a field whose value `expr` is
    /// the result of a call (`R.f = Call()` + `function R.f:m()`), created on first
    /// use: the methods belong to the object that call returns, which the call
    /// then resolves to ([`Self::call_object_type`]).
    pub(super) fn call_object_table(&mut self, expr: ExprId) -> Option<TableIndex> {
        let call = self.value_call(expr)?;
        let next = TableIndex(self.tables.len());
        let object = *self.call_objects.entry(call).or_insert(next);
        if object == next {
            self.tables.push(TableInfo::default());
        }
        Some(object)
    }

    /// [`Self::call_object_table`] for a function defined through the name
    /// `root_name` (`function Derived:Init()`) whose value where `scope_idx` reads
    /// it is a call's result (`local Derived = CreateFromMixins(Base)`): what is
    /// defined through it belongs to the object the call returns, not to the
    /// table the call's type names, as through a field holding the call.
    pub(super) fn name_call_object(&mut self, root_name: &str, scope_idx: ScopeIndex) -> Option<TableIndex> {
        let symbol_idx = self.get_symbol(&SymbolIdentifier::Name(root_name.to_string()), scope_idx)?;
        if symbol_idx.is_external() {
            return None;
        }
        let ver = &self.sym(symbol_idx).versions[self.version_for_scope(symbol_idx, scope_idx)];
        let call = self.value_call(ver.type_source?)?;
        if self.setmetatable_target(call).is_some() || self.find_written_table(call).is_some() {
            return None;
        }
        self.call_object_table(call)
    }

    /// The call whose result the value `expr` is: the call itself, through
    /// parentheses and the locals it initializes.
    pub(super) fn value_call(&self, expr: ExprId) -> Option<ExprId> {
        let mut call = expr;
        for _ in 0..8 {
            match self.expr(call) {
                Expr::FunctionCall { .. } => return Some(call),
                Expr::Grouped(inner) => call = *inner,
                Expr::SymbolRef(sym_idx, ver_idx) if !sym_idx.is_external() => {
                    call = self.sym(*sym_idx).versions[*ver_idx].type_source?;
                }
                _ => return None,
            }
        }
        None
    }

    /// `ty`, the type of a call whose object holds methods (`object`, see
    /// [`Self::call_object_table`]), as that object: a class it is an instance of
    /// replaced by `object` made an instance of that class — as the workspace
    /// build keeps a field's methods (`keep_call_field_methods`) — and else its
    /// first table replaced by `object` reading the rest from it, as a copy of it
    /// (`CreateFromMixins(A, B)` is `object & B`, its own `Init` over `A`'s). A
    /// union of tables (`CreateFromMixins(cond and A or B)`) makes `object` read
    /// from each, in order, with the ones of a type unknown here (a bare `table`,
    /// a shape, `any`) beside it; another file's `{}` beside an instance (the
    /// empty shape the lift makes of it) has nothing to read, so a function
    /// returning one or the instance returns, here, the instance. An intersection
    /// without a table, or a table of a type unknown here (`any`, a generic, a
    /// shape), has `object` added. A call that may return nil still may. A type
    /// that is the object already (a call of a function returning the result of a
    /// call it is the object of) stays, and any other type (not a table) too.
    pub(super) fn call_object_type(&mut self, object: TableIndex, ty: &ValueType) -> ValueType {
        let with_nil = |object_ty: ValueType| {
            if ty.contains_nil() { ValueType::make_union(vec![object_ty, ValueType::Nil]) } else { object_ty }
        };
        // Another file's `{}`. A bare `table` is not one: it can stand for a table
        // whose members didn't cross (`{}` beside a frame the function writes
        // fields on), whose reads stay unchecked.
        let empty_record = |m: &ValueType| {
            matches!(m, ValueType::TableShape(shape) if shape.fields.is_empty() && shape.is_record())
        };
        let stripped = match ty.strip_nil() {
            ValueType::Union(members) => {
                let mut readable: Vec<ValueType> = members.iter().filter(|m| !empty_record(m)).cloned().collect();
                if readable.len() == 1 { readable.remove(0) } else { ValueType::Union(members) }
            }
            other => other,
        };
        let mut members = match stripped {
            ValueType::Intersection(members) => members,
            table @ ValueType::Table(_) => vec![table],
            ValueType::Union(members) => {
                // Each member's tables: an instance (`Frame & { … }`) is its own.
                let tables: Vec<&ValueType> = members.iter()
                    .flat_map(|m| match m {
                        ValueType::Intersection(inner) => inner.iter().collect(),
                        other => vec![other],
                    })
                    .collect();
                if !tables.iter().all(|m| matches!(m,
                    ValueType::Table(_) | ValueType::TableShape(_) | ValueType::Any | ValueType::TypeVariable(_)))
                {
                    return ty.clone();
                }
                if !tables.contains(&&ValueType::Table(Some(object))) && self.tables[object.val()].parent_classes.is_empty() {
                    let mut parents: Vec<TableIndex> = Vec::new();
                    for m in &tables {
                        let ValueType::Table(Some(table)) = m else { continue };
                        for parent in std::iter::once(*table).chain(self.table(*table).parent_classes.iter().copied()) {
                            if parent != object && !parents.contains(&parent) {
                                parents.push(parent);
                            }
                        }
                    }
                    self.tables[object.val()].parent_classes = parents;
                }
                // A table of a type unknown here (a bare `table`, another file's
                // record, `any`) can't be read from: it stays beside the object.
                let mut object_ty = vec![ValueType::Table(Some(object))];
                for m in tables {
                    if !matches!(m, ValueType::Table(Some(_))) && !empty_record(m) && !object_ty.contains(m) {
                        object_ty.push(m.clone());
                    }
                }
                return with_nil(if object_ty.len() == 1 { object_ty.remove(0) } else { ValueType::Intersection(object_ty) });
            }
            // A table whose type is unknown here (`CreateFromMixins(base)` of a
            // parameter, a generic's `T`, another file's record): the object beside it.
            other @ (ValueType::Any | ValueType::TypeVariable(_) | ValueType::TableShape(_)) => {
                return with_nil(ValueType::Intersection(vec![ValueType::Table(Some(object)), other]));
            }
            _ => return ty.clone(),
        };
        if members.contains(&ValueType::Table(Some(object))) {
            return ty.clone();
        }
        let class = members.iter().enumerate().find_map(|(i, m)| match m {
            ValueType::Table(Some(idx)) if *idx != object && self.table(*idx).class_name.is_some() => Some((i, *idx)),
            _ => None,
        });
        let copied = members.iter().enumerate().find_map(|(i, m)| match m {
            ValueType::Table(Some(idx)) if *idx != object => Some((i, *idx)),
            _ => None,
        });
        if let Some((i, class_idx)) = class {
            if self.tables[object.val()].class_name.is_none() {
                let class = self.table(class_idx);
                let class_name = class.class_name.clone();
                let mut parents = vec![class_idx];
                parents.extend(class.parent_classes.iter().copied().filter(|&p| p != class_idx));
                let t = &mut self.tables[object.val()];
                t.class_name = class_name;
                t.parent_classes = parents;
                t.metatable_index = Some(class_idx);
            }
            members[i] = ValueType::Table(Some(object));
        } else if let Some((i, copied)) = copied {
            if self.tables[object.val()].parent_classes.is_empty() {
                let mut parents = vec![copied];
                parents.extend(self.table(copied).parent_classes.iter().copied().filter(|&p| p != copied && p != object));
                self.tables[object.val()].parent_classes = parents;
            }
            members[i] = ValueType::Table(Some(object));
        } else {
            members.push(ValueType::Table(Some(object)));
        }
        with_nil(if members.len() == 1 { members.remove(0) } else { ValueType::Intersection(members) })
    }

    /// Whether `table` stands for a call's object ([`Self::call_object_table`]).
    pub fn is_call_object(&self, table: TableIndex) -> bool {
        self.call_objects.values().any(|&object| object == table)
    }

    pub fn get_field(&self, table_idx: TableIndex, field_name: &str) -> Option<&FieldInfo> {
        if let Some(fi) = self.get_field_direct(table_idx, field_name) {
            return Some(fi);
        }
        // Walk metatable __index chain with cycle detection
        let mut visited = HashSet::default();
        self.get_field_via_metatable(table_idx, field_name, &mut visited)
            .or_else(|| self.get_field(*self.exported_tables.get(&table_idx)?, field_name))
            .or_else(|| {
                // The class's own fields only: its frame parents' members aren't a
                // mixin's (see `mark_external_mixins_open`). Nor is an XML template's
                // `parentArray`, typed by the frames the template creates it with,
                // which the file building it appends others to.
                let class = *self.class_tables.get(&table_idx)?;
                self.overlay_fields.get(&class).and_then(|fields| fields.get(field_name))
                    .or_else(|| self.table(class).fields.get(field_name)
                        .filter(|fi| !self.is_xml_array(class, field_name, fi) && !self.is_table_placeholder(fi)))
            })
    }

    /// The field a write of `field_name` to `table_idx` is checked against: what
    /// [`Self::get_field`] reads, past a function defined there
    /// (`Self::replaced_declarations`) and a type only another write's `---@type` gave it
    /// (`Self::cast_fields`).
    pub fn declared_field(&self, table_idx: TableIndex, field_name: &str) -> Option<&FieldInfo> {
        if let Some(declared) = self.replaced_declarations.get(&(table_idx, field_name.to_string())) {
            return Some(declared);
        }
        let is_cast = |owner: TableIndex| self.cast_fields.contains(&(owner, field_name.to_string()));
        let owners = || std::iter::once(table_idx).chain(self.table(table_idx).parent_classes.iter().copied());
        if self.cast_fields.is_empty() || !owners().any(is_cast) {
            return self.get_field(table_idx, field_name);
        }
        owners().find_map(|owner| {
            let own = self.table(owner).fields.get(field_name);
            match (is_cast(owner), owner.is_external()) {
                (true, false) => None,
                // The workspace scan has the type of a write it saw, this one's too.
                (true, true) => own.filter(|f| !f.from_scan),
                (false, _) => self.overlay_fields.get(&owner).and_then(|fields| fields.get(field_name)).or(own),
            }
        })
    }

    /// The field `field_name` this file writes on its own table of the workspace
    /// class `table_idx` (`Self::class_stand_ins`), which a read through the class
    /// reads once the writes are settled (`Self::stand_ins_settled`).
    pub fn stand_in_field(&self, table_idx: TableIndex, field_name: &str) -> Option<&FieldInfo> {
        let local = self.own_class_field(table_idx, field_name)?;
        self.tables[local.val()].fields.get(field_name)
    }

    /// This file's tables of the workspace class `class`: its declarations of it
    /// (`Self::class_stand_ins`) and the constructors merged into them
    /// (`Self::ctor_merged_class`).
    pub fn class_copies(&self, class: TableIndex) -> impl Iterator<Item = TableIndex> + '_ {
        let tables = self.class_stand_ins.get(&class).map(Vec::as_slice).unwrap_or_default();
        let mut ctors: Vec<TableIndex> = self.ctor_merged_class.iter()
            .filter(|(_, merged)| tables.contains(merged))
            .map(|(&ctor, _)| ctor)
            .collect();
        ctors.sort_unstable();
        tables.iter().copied().chain(ctors)
    }

    /// The writes of the field `field_name` on each of this file's copies of the
    /// workspace class `class` (`Self::class_copies`, then its overlay of the class),
    /// the copies writing none left out. A constructor's `nil` entry only declares the
    /// field, as to the harvest (`accumulate_class_fields_in_file`).
    pub fn class_copy_writes(&self, class: TableIndex, field_name: &str) -> Vec<Vec<ExprId>> {
        self.class_copy_writes_of(class, field_name, false)
    }

    /// [`Self::class_copy_writes`], a constructor's `nil` entry among them when
    /// `with_nil`.
    pub fn class_copy_writes_of(&self, class: TableIndex, field_name: &str, with_nil: bool) -> Vec<Vec<ExprId>> {
        let declared_nil = |t: TableIndex, e: ExprId| {
            !with_nil && self.ctor_merged_class.contains_key(&t) && matches!(self.expr(e), Expr::Literal(ValueType::Nil))
        };
        let tables = self.class_copies(class).filter_map(|t| Some((t, self.tables[t.val()].fields.get(field_name)?)));
        let overlay = self.overlay_fields.get(&class).and_then(|m| m.get(field_name)).map(|fi| (class, fi));
        tables.chain(overlay)
            .map(|(t, fi)| std::iter::once(fi.expr).chain(fi.extra_exprs.iter().copied())
                .filter(|&e| !e.is_external() && !declared_nil(t, e))
                .collect::<Vec<_>>())
            .filter(|writes| !writes.is_empty())
            .collect()
    }

    /// Whether this file writes the field `field_name` of the workspace class `class`
    /// on more than one of its copies of the class, each holding writes the others
    /// lack (a constructor's entry, `nil` included, and a method's `self` write) —
    /// not copies sharing one field (a class declared more than once).
    pub fn writes_spread_over_copies(&self, class: TableIndex, field_name: &str) -> bool {
        let mut writes = self.class_copy_writes_of(class, field_name, true);
        for copy in &mut writes {
            copy.sort_unstable();
        }
        writes.sort_unstable();
        writes.dedup();
        writes.len() > 1
    }

    /// The writes on all of this file's copies of a class field whose primary write
    /// is `primary`, for one read off all of them (`Self::class_peers`).
    pub fn class_peer_writes(&self, primary: ExprId) -> Vec<ExprId> {
        let Some((class, field)) = self.class_peers.get(&primary) else { return Vec::new() };
        self.class_copy_writes_of(*class, field, self.class_peers_with_nil.contains(&primary)).into_iter().flatten().collect()
    }

    /// The first of this file's tables of the workspace class `class`
    /// (`Self::class_stand_ins`) writing its field `field_name`, when that is a
    /// field the scan typed (no method, no author's) the file doesn't write through
    /// the class itself.
    pub fn own_class_field(&self, class: TableIndex, field_name: &str) -> Option<TableIndex> {
        self.writing_stand_in(self.stand_ins_holding(class, field_name)?, field_name)
    }

    /// The table of this file a write of `field_name` through the workspace class
    /// `class` lands on (`Self::class_stand_ins`): the first of the file's tables of
    /// the class writing the field, else its first declaration of the class. `None`
    /// for a field those tables don't hold for the class (`Self::stands_in_for`).
    pub fn stand_in_target(&self, class: TableIndex, field_name: &str) -> Option<TableIndex> {
        let tables = self.stand_ins_holding(class, field_name)?;
        self.writing_stand_in(tables, field_name).or_else(|| tables.first().copied())
    }

    /// This file's tables of the workspace class `class`, when they hold its field
    /// `field_name` for it (`Self::stands_in_for`).
    fn stand_ins_holding(&self, class: TableIndex, field_name: &str) -> Option<&[TableIndex]> {
        let tables = self.class_stand_ins.get(&class)?;
        self.stands_in_for(class, field_name).then_some(tables.as_slice())
    }

    /// The first of `tables` writing its field `field_name`.
    fn writing_stand_in(&self, tables: &[TableIndex], field_name: &str) -> Option<TableIndex> {
        tables.iter().copied().find(|&local| self.tables[local.val()].fields.get(field_name).is_some_and(FieldInfo::written_in_file))
    }

    /// Whether this file's tables of the workspace class `class` hold its field
    /// `field_name` for it (`Self::class_stand_ins`): one the scan typed, or none at
    /// all, that the file doesn't write through the class itself.
    pub fn stands_in_for(&self, class: TableIndex, field_name: &str) -> bool {
        let writes_through_class = self.overlay_fields.get(&class).and_then(|m| m.get(field_name))
            .is_some_and(FieldInfo::written_in_file);
        if writes_through_class {
            return false;
        }
        let ext = &self.ext;
        let Some(class_name) = ext.try_table(class).and_then(|t| t.class_name.as_deref()) else { return false };
        ext.table(class).fields.get(field_name)
            .is_none_or(|fi| crate::analysis::deferred::class_field_scan_typed(fi, ext, class_name, field_name))
    }

    /// Whether the external field `fi` is the workspace scan's unannotated table for a
    /// write it couldn't type, which a declaration of its class doesn't take
    /// (`prescan`'s import, Filter 1) until a harvest types it.
    fn is_table_placeholder(&self, fi: &FieldInfo) -> bool {
        fi.annotation.is_none()
            && fi.annotation_type_raw.is_none()
            && fi.expr.is_external()
            && matches!(self.ext.expr(fi.expr), Expr::Literal(ValueType::Table(..)))
    }

    /// Whether the field `field_name` of the external class `class` (`fi`) is an XML
    /// template's `parentArray`: declared in an XML file, holding a list.
    fn is_xml_array(&self, class: TableIndex, field_name: &str, fi: &FieldInfo) -> bool {
        !fi.from_scan
            && matches!(fi.annotation, Some(ValueType::Table(Some(t))) if self.table(t).value_type.is_some() && self.table(t).fields.is_empty())
            && self.ext.field_locations.get(&class).and_then(|m| m.get(field_name))
                .is_some_and(|loc| loc.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")))
    }

    /// The start of the call whose object `expr` is: the call itself, or the one
    /// a `@narrows-arg` call in [`Self::narrowed_calls`] narrowed.
    pub(crate) fn narrowed_call_origin(&self, expr: ExprId) -> Option<u32> {
        if let Some((&origin, _)) = self.narrowed_calls.iter().find(|&(_, &call)| call == expr) {
            return Some(origin);
        }
        match self.expr(expr) {
            Expr::FunctionCall { call_range, ret_index: 0, .. } => Some(call_range.0),
            _ => None,
        }
    }

    /// Direct field lookup: overlay → own fields → parent_classes. No metatable fallback.
    fn get_field_direct(&self, table_idx: TableIndex, field_name: &str) -> Option<&FieldInfo> {
        if self.stand_ins_settled
            && let Some(fi) = self.stand_in_field(table_idx, field_name)
        {
            return Some(fi);
        }
        if table_idx.is_external()
            && let Some(fields) = self.overlay_fields.get(&table_idx)
                && let Some(fi) = fields.get(field_name) {
                    return Some(fi);
                }
        if let Some(fi) = self.table(table_idx).fields.get(field_name) {
            return Some(fi);
        }
        for &parent_idx in &self.table(table_idx).parent_classes {
            if parent_idx.is_external()
                && let Some(fields) = self.overlay_fields.get(&parent_idx)
                && let Some(fi) = fields.get(field_name)
            {
                return Some(fi);
            }
            if let Some(fi) = self.table(parent_idx).fields.get(field_name) {
                return Some(fi);
            }
        }
        None
    }

    /// Walk the metatable __index chain to find a field, with cycle detection.
    fn get_field_via_metatable(&self, table_idx: TableIndex, field_name: &str, visited: &mut HashSet<TableIndex>) -> Option<&FieldInfo> {
        if !visited.insert(table_idx) { return None; }
        let index_idx = self.table(table_idx).metatable_index?;
        // Check __index table's own fields + parents
        if let Some(fi) = self.get_field_direct(index_idx, field_name) {
            return Some(fi);
        }
        // Recurse into __index table's own metatable chain
        ensure_sufficient_stack(|| self.get_field_via_metatable(index_idx, field_name, visited))
    }

    /// Check if a field exists on a table (base, overlay, or inherited).
    pub fn has_field(&self, table_idx: TableIndex, field_name: &str) -> bool {
        self.get_field(table_idx, field_name).is_some()
    }

    /// [`Self::has_field`], not reading a field a table this file exports lacks
    /// off the export's copy ([`Self::exported_tables`]).
    pub fn has_field_unexported(&self, table_idx: TableIndex, field_name: &str) -> bool {
        self.get_field_direct(table_idx, field_name).is_some()
            || self.get_field_via_metatable(table_idx, field_name, &mut HashSet::default()).is_some()
    }

    /// Whether the local table `idx` is a constructor's record nothing writes into
    /// once built: its fields the constructor's entries, no element written under a
    /// run-time key. A key naming none of its fields reads any field's value or
    /// `nil` (`TableShape::closed`).
    pub fn is_closed_record(&self, idx: TableIndex) -> bool {
        let table = self.table(idx);
        table.constructor_field_count > 0
            && table.fields.len() == table.constructor_field_count
            && table.key_type.is_none()
            && table.value_type.is_none()
            && table.array_fields.is_empty()
            && !self.bracket_key_fields.contains_key(&idx)
            && !self.unknown_element_tables.contains(&idx)
            && table.fields.values().all(|fi| fi.extra_exprs.is_empty())
    }

    /// Whether the field `field_name` of this file's class table `table_idx` is
    /// the unannotated copy prescan made of an external parent's field, which no
    /// write of this file has replaced.
    pub fn is_inherited_copy(&self, table_idx: TableIndex, field_name: &str) -> bool {
        let table = self.table(table_idx);
        let Some(fi) = table.fields.get(field_name) else { return false };
        fi.expr.is_external()
            && fi.extra_exprs.is_empty()
            && fi.annotation.is_none()
            && table.parent_classes.iter().any(|&p| self.get_field(p, field_name).is_some_and(|pf| pf.expr == fi.expr))
    }

    /// Whether writing `value` to `field_name` through the class table `table_idx` is a
    /// write of a field a parent class declares (`@field`), which gives the class no
    /// field of its own, typed by the value. So it is where the declared type says all
    /// there is of a value (`ValueType::is_plain_value`); a subclass's table or function
    /// may be more than the parent declares (`self.frame = CreateFrame("Button")` for a
    /// `Frame`), and gives the class its own field. A later value of a list (`a.x, a.y =
    /// f()`) never does on another file's class.
    pub fn writes_inherited_field(&self, table_idx: TableIndex, field_name: &str, value: ExprId) -> bool {
        if self.table(table_idx).fields.contains_key(field_name)
            || self.overlay_fields.get(&table_idx).is_some_and(|fields| fields.contains_key(field_name))
        {
            return false;
        }
        let Some(field) = self.get_field(table_idx, field_name).filter(|f| !f.scan_inferred()) else { return false };
        let Some(declared) = &field.annotation else { return false };
        declared.is_plain_value(&|idx| self.table(idx).enum_kind)
            || *declared != ValueType::Any
                && table_idx.is_external()
                && matches!(self.expr(value), Expr::FunctionCall { ret_index: 1.., .. } | Expr::VarArgs(1.., _))
    }

    /// Collapse a field-type union by dropping any table member whose field set
    /// is subsumed by another table member's. A field assigned `ns.Mod = Mod`
    /// gets two table values for the same logical table: the coarse cross-file
    /// scan's body-blind view (only the methods defined as `function Mod:M`) and
    /// the per-file engine's precise view (those methods *plus* `self.x` fields
    /// written inside method bodies). Without this, hover shows a spurious
    /// `{... N fields} | {... M fields}` of one table.
    ///
    /// A member is dropped when another table member's field-name set is a strict
    /// superset of it (the richer view wins), or an equal set at a higher index
    /// (dedupes two identical-looking tables, keeping the later/precise one). Only
    /// concrete, non-empty (`Table(Some)` with fields) members are droppable: an
    /// empty placeholder table (e.g. a scan that couldn't resolve a generic
    /// return), a bare `table`, and non-table members are always kept — so mixed
    /// unions (`string | MyClass`, `table | MyClass`) and disjoint table unions
    /// (`{a} | {b}`) are preserved.
    pub fn collapse_subset_tables(&self, types: Vec<ValueType>) -> Vec<ValueType> {
        if types.len() < 2 { return types; }
        let sets: Vec<Option<HashSet<String>>> = types.iter().map(|t| match t {
            ValueType::Table(Some(idx)) => Some(self.table_field_name_set(*idx)),
            _ => None,
        }).collect();
        let keep: Vec<bool> = (0..types.len()).map(|i| {
            let Some(si) = sets[i].as_ref() else { return true };
            if si.is_empty() { return true; }
            // Keep i unless some other table member subsumes it.
            !(0..types.len()).any(|j| {
                if i == j { return false; }
                let Some(sj) = sets[j].as_ref() else { return false };
                si.is_subset(sj) && (sj.len() > si.len() || j > i)
            })
        }).collect();
        types.into_iter().zip(keep).filter_map(|(t, k)| k.then_some(t)).collect()
    }

    /// Field-name set of a table: own fields plus any per-file overlay fields.
    fn table_field_name_set(&self, idx: TableIndex) -> HashSet<String> {
        let mut names: HashSet<String> = self.table(idx).fields.keys().cloned().collect();
        if let Some(ov) = self.overlay_fields.get(&idx) {
            names.extend(ov.keys().cloned());
        }
        names
    }

    /// The names of the fields written to a table: its own and the file's, and those
    /// of the index's copy of a table the file exports, which other files write.
    pub fn written_field_names(&self, idx: TableIndex) -> HashSet<String> {
        let mut names = self.table_field_name_set(idx);
        if let Some(&copy) = self.exported_tables.get(&idx) {
            names.extend(self.table_field_name_set(copy));
        }
        names
    }

    /// The tables a `keyof` key set reads fields from: those of `sources`, their
    /// ancestors (`parent_classes`, transitively) and `built_table`s, each once.
    pub fn keyof_source_tables(&self, sources: &[KeyofSource]) -> Vec<TableIndex> {
        let mut out = Vec::new();
        let mut visited = HashSet::default();
        let mut stack: Vec<TableIndex> = sources.iter().filter_map(KeyofSource::table).collect();
        while let Some(t) = stack.pop() {
            if !visited.insert(t) { continue; }
            out.push(t);
            let table = self.table(t);
            stack.extend(table.parent_classes.iter().copied());
            stack.extend(table.built_table);
        }
        out
    }

    /// The key types of the dictionaries among the `keyof_source_tables` of `sources`
    /// (`Config & table<string, number>`): keys they have besides the named fields.
    /// `any` for one the file writes by key (`t[name] = f`) and has yet to type.
    pub fn keyof_index_types(&self, sources: &[KeyofSource]) -> Vec<ValueType> {
        self.keyof_source_tables(sources).into_iter()
            .filter_map(|t| {
                let written = self.bracket_key_fields.get(&t).is_some_and(|writes| !writes.is_empty());
                self.table(t).key_type.clone().or_else(|| written.then_some(ValueType::Any))
            })
            .collect()
    }

    /// The key names `keyof` a type of `sources` yields, sorted: every field name of its
    /// shapes and `keyof_source_tables`, including the fields this file adds to external ones
    /// (`function addon:Tick()` on a `NewAddon` object lands in `overlay_fields`).
    /// `__`-prefixed names are skipped, as in `collect_class_fields_impl`.
    pub fn keyof_key_names(&self, sources: &[KeyofSource]) -> Vec<String> {
        let shapes = sources.iter().filter_map(|source| match source {
            KeyofSource::Table(_) => None,
            KeyofSource::Shape(shape) => Some(shape),
        });
        let mut names: Vec<String> = self.keyof_source_tables(sources).into_iter()
            .flat_map(|t| self.table_field_name_set(t))
            .chain(shapes.flat_map(|shape| shape.fields.iter().map(|(name, _)| name.clone())))
            .filter(|n| !n.starts_with("__"))
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Checks whether any table in a (possibly union/intersection) type has a
    /// field with the given name where the predicate returns true.
    pub fn any_table_field_matches(
        &self, ty: &ValueType, field: &str,
        pred: impl Fn(&FieldInfo) -> bool + Copy,
    ) -> bool {
        match ty {
            ValueType::Table(Some(idx)) => self.get_field(*idx, field).is_some_and(pred),
            ValueType::Union(types) | ValueType::Intersection(types) => {
                types.iter().any(|t| self.any_table_field_matches(t, field, pred))
            }
            _ => false,
        }
    }

    /// Check if a table or any of its ancestors has the given accessor.
    pub fn has_accessor(&self, table_idx: TableIndex, name: &str) -> bool {
        self.get_accessor(table_idx, name).is_some()
    }

    /// Get accessor visibility from a table or its ancestors (recursive).
    pub fn get_accessor(&self, table_idx: TableIndex, name: &str) -> Option<crate::annotations::Visibility> {
        let mut visited = HashSet::default();
        self.get_accessor_recursive(table_idx, name, &mut visited)
    }

    fn get_accessor_recursive(&self, table_idx: TableIndex, name: &str, visited: &mut HashSet<TableIndex>) -> Option<crate::annotations::Visibility> {
        if !visited.insert(table_idx) {
            return None;
        }
        if let Some(&vis) = self.table(table_idx).accessors.get(name) {
            return Some(vis);
        }
        for &parent_idx in &self.table(table_idx).parent_classes {
            if let Some(vis) = ensure_sufficient_stack(|| self.get_accessor_recursive(parent_idx, name, visited)) {
                return Some(vis);
            }
        }
        None
    }

    /// Check whether a version created in `version_scope` is visible from `reference_scope`.
    /// A version is visible if its scope is an ancestor, descendant, or equal to the reference scope.
    /// Versions from sibling scopes (neither ancestor nor descendant) are NOT visible.
    pub fn is_scope_visible_from(&self, version_scope: ScopeIndex, reference_scope: ScopeIndex) -> bool {
        if version_scope == reference_scope { return true; }
        // Check if version_scope is an ancestor of reference_scope
        if ancestor_scopes(&self.scopes, reference_scope).skip(1).any(|s| s == version_scope) {
            return true;
        }
        // Check if version_scope is a descendant of reference_scope
        ancestor_scopes(&self.scopes, version_scope).skip(1).any(|s| s == reference_scope)
    }

    /// Find the latest version of a symbol that is visible from `scope_idx`.
    /// A version is visible if its scope is an ancestor, descendant, or equal to `scope_idx`.
    ///
    /// For versions created in an **ancestor** scope, an additional temporal check
    /// ensures the version was created **before** the querying scope. This prevents
    /// closure bodies (whose scope was created before an enclosing assignment) from
    /// seeing variable versions created by that assignment.
    ///
    /// Exception: versions in **loop** scopes (while/for/repeat bodies) are always
    /// visible to descendant scopes regardless of temporal ordering, because they
    /// represent state from previous iterations.
    pub fn version_for_scope(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> usize {
        // External symbols always have a single version; no branch filtering needed
        if sym_idx.is_external() {
            return self.ext.sym(sym_idx).versions.len() - 1;
        }
        let scope_order = self.scopes[scope_idx.val()].creation_order;
        let sym = &self.symbols[sym_idx.val()];
        for (i, ver) in sym.versions.iter().enumerate().rev() {
            if ver.created_in_scope == scope_idx {
                // Same scope: always visible
                return i;
            }
            if self.is_hidden_version(ver) {
                continue;
            }
            if self.is_scope_visible_from(ver.created_in_scope, scope_idx) {
                // Ancestor or descendant scope: check temporal ordering.
                // Only skip if the version was created in a strict ancestor and
                // was created AFTER the querying scope (i.e. the querying scope
                // is a closure whose scope existed before this version).
                // Exception: loop scopes — merge versions represent previous-iteration
                // state and must be visible to all inner scopes.
                if ver.creation_order > scope_order
                    && self.is_ancestor_scope(ver.created_in_scope, scope_idx)
                    && !self.scopes[ver.created_in_scope.val()].is_loop
                {
                    continue;
                }
                // Skip narrowing-only versions whose scope is a strict descendant.
                // These represent conditional refinements created inside a branch
                // (e.g. sibling OverloadNarrow from `if a then` narrowing `b`); a
                // query from the parent scope (textually after the branch) must
                // not see them. Real assignments inside a branch are handled by
                // BranchMerge, which pushes a merged version in the parent scope.
                if self.is_descendant_scope(ver.created_in_scope, scope_idx)
                    && self.is_narrowing_only_version(sym_idx, i)
                {
                    continue;
                }
                return i;
            }
        }
        // Fallback: always return version 0 (original definition)
        0
    }

    fn is_hidden_version(&self, ver: &SymbolVersion) -> bool {
        self.hidden_versions.is_some_and(|(from, to)| (from..to).contains(&ver.creation_order))
    }

    /// Hide the versions created in `[from, to)` from `version_for_scope`, or stop
    /// hiding with `None`. See `Ir::hidden_versions`.
    pub(super) fn set_hidden_versions(&mut self, window: Option<(u32, u32)>) {
        self.hidden_versions = window;
    }

    /// Number of versions of a local symbol, not counting hidden ones.
    pub(super) fn visible_version_count(&self, sym_idx: SymbolIndex) -> usize {
        self.symbols[sym_idx.val()].versions.iter().filter(|v| !self.is_hidden_version(v)).count()
    }

    /// Record that version `ver_idx` of `sym_idx` only refines the type for a
    /// control-flow region. See `Ir::narrowing_only_versions`.
    pub(super) fn mark_narrowing_only_version(&mut self, sym_idx: SymbolIndex, ver_idx: usize) {
        self.narrowing_only_versions.insert((sym_idx, ver_idx));
    }

    /// Record that version `ver_idx` of `sym_idx` writes the global the built-in
    /// stub symbol `stub` declares. See [`Self::stub_global_write`].
    pub(super) fn mark_stub_global_write(&mut self, sym_idx: SymbolIndex, ver_idx: usize, stub: SymbolIndex) {
        self.stub_global_writes.insert((sym_idx, ver_idx), stub);
    }

    /// The stub symbol declaring the global version `ver_idx` of `sym_idx` writes,
    /// whose type the version holds where its value resolves to `nil`
    /// (`Analysis::written_version_type`).
    pub(super) fn stub_global_write(&self, sym_idx: SymbolIndex, ver_idx: usize) -> Option<SymbolIndex> {
        self.stub_global_writes.get(&(sym_idx, ver_idx)).copied()
    }

    /// Whether version `ver_idx` of `sym_idx` was recorded narrowing-only
    /// ([`Self::mark_narrowing_only_version`]): a guard's, or an entry version.
    pub fn is_marked_narrowing_only(&self, sym_idx: SymbolIndex, ver_idx: usize) -> bool {
        self.narrowing_only_versions.contains(&(sym_idx, ver_idx))
    }

    /// True when version `ver_idx` of `sym_idx` is a synthetic narrowing-only
    /// version (OverloadNarrow, TypeFilter, CastRemove, a StripNil/StripFalsy
    /// that wraps a SymbolRef to the same symbol, or one recorded in
    /// `narrowing_only_versions`). These versions refine the type for a
    /// control-flow region rather than reassigning the symbol.
    /// Mirrors the predicate used by the BranchMerge pass in build_ir.
    ///
    /// `sym_idx` is only consulted in the StripNil/StripFalsy arms — those
    /// variants can also wrap non-narrowing payloads (FieldAccess, FunctionCall,
    /// etc. produced by a real assignment whose RHS was narrowed by control
    /// flow), so we check the inner SymbolRef points back to the same symbol.
    /// OverloadNarrow / TypeFilter / CastRemove are only produced by the
    /// narrowing machinery and always refer back to their own symbol, so they
    /// are always narrowing-only regardless of `sym_idx`.
    pub fn is_narrowing_only_version(&self, sym_idx: SymbolIndex, ver_idx: usize) -> bool {
        if self.narrowing_only_versions.contains(&(sym_idx, ver_idx)) {
            return true;
        }
        let sym = &self.symbols[sym_idx.val()];
        let Some(ts) = sym.versions[ver_idx].type_source else { return false; };
        match self.expr(ts) {
            Expr::OverloadNarrow { .. }
            | Expr::TypeFilter(..)
            | Expr::CastRemove(..) => true,
            Expr::StripNil(inner) | Expr::StripFalsy(inner) => {
                matches!(self.expr(*inner), Expr::SymbolRef(s, _) if *s == sym_idx)
            }
            Expr::AssignNarrow { inner, .. } => {
                matches!(self.expr(*inner), Expr::SymbolRef(s, _) if *s == sym_idx)
            }
            _ => false,
        }
    }

    /// The type args the value version `ver` of `sym_idx` holds carries for its
    /// class's params (`---@type Box<number>`), or a call it holds the return of
    /// (`call_type_args`). A version narrowing an earlier one (`b and b.value`,
    /// `if not b then return end`), or restoring it after one
    /// (`push_alias_version`), carries that one's.
    pub fn version_type_args<'a>(
        &'a self,
        sym_idx: SymbolIndex,
        mut ver: usize,
        call_type_args: &'a HashMap<ExprId, Vec<ValueType>>,
    ) -> Option<&'a Vec<ValueType>> {
        let sym = self.sym(sym_idx);
        loop {
            let version = sym.versions.get(ver)?;
            if !version.type_args.is_empty() {
                return Some(&version.type_args);
            }
            let src = version.type_source?;
            if let Some(args) = call_type_args.get(&src) {
                return Some(args);
            }
            let inner = match self.expr(src) {
                Expr::SymbolRef(..) => src,
                Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::StripTruthy(inner)
                | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _) => *inner,
                Expr::AssignNarrow { inner, .. } | Expr::OverloadNarrow { inner, .. } => *inner,
                _ => return None,
            };
            // Each step goes to an earlier version, so the walk ends.
            match self.expr(inner) {
                Expr::SymbolRef(s, prev) if *s == sym_idx && *prev < ver => ver = *prev,
                _ => return None,
            }
        }
    }

    /// What each value the version `ver` of `sym_idx` can hold gets its type args
    /// from, where `version_type_args` finds none: the reads, calls and declared
    /// locals it was copied from (`local q = self.q`, `local r = q`), one per
    /// branch or operand where several may have given it (`a or b`, the writes an
    /// upvalue can see). A `nil` says nothing. `None` when a value has no args to
    /// give, or the version doesn't hold a generic class.
    pub fn copied_type_arg_sources(
        &self,
        sym_idx: SymbolIndex,
        ver: usize,
        call_type_args: &HashMap<ExprId, Vec<ValueType>>,
    ) -> Option<Vec<TypeArgSource>> {
        let ty = self.sym(sym_idx).versions.get(ver)?.resolved_type.as_ref()?;
        if !self.holds_generic_class(ty) {
            return None;
        }
        let mut sources = Vec::new();
        let mut seen: HashSet<(SymbolIndex, usize)> = HashSet::from_iter([(sym_idx, ver)]);
        let mut pending = vec![self.sym(sym_idx).versions[ver].type_source?];
        while let Some(expr) = pending.pop() {
            if call_type_args.contains_key(&expr) {
                sources.push(TypeArgSource::Read(expr));
                continue;
            }
            match self.expr(expr) {
                Expr::SymbolRef(s, v) => {
                    if !seen.insert((*s, *v)) {
                        continue;
                    }
                    let version = self.sym(*s).versions.get(*v)?;
                    if !version.type_args.is_empty() {
                        sources.push(TypeArgSource::Declared(version.type_args.clone()));
                    } else if let Some(source) = version.type_source {
                        pending.push(source);
                    } else if !self.local_decl_symbols.contains(s) {
                        return None;
                    }
                }
                Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::StripTruthy(inner)
                | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _) | Expr::AssignNarrow { inner, .. } => pending.push(*inner),
                Expr::BranchMerge(values) => pending.extend(values),
                Expr::BinaryOp { op: crate::ast::Operator::Or, lhs, rhs } => pending.extend([*lhs, *rhs]),
                Expr::BinaryOp { op: crate::ast::Operator::And, rhs, .. } => pending.push(*rhs),
                Expr::Literal(ValueType::Nil | ValueType::Boolean(Some(false))) => {}
                Expr::FieldAccess { .. } => sources.push(TypeArgSource::Read(expr)),
                _ => return None,
            }
        }
        Some(sources)
    }

    /// The type args the calls written to a field (`self.pool = NewPool("Button")`)
    /// give its value: none where two writes give different ones, since a read may see
    /// either. A write whose args aren't known says nothing, nor one bound to `nil`: a
    /// value starting out empty (`self.stream = NewStream(function() return nil end)`)
    /// is given others later. Those of the other files writing it count too
    /// (`slot_others`, `class_slots`).
    pub fn written_type_args<'a>(
        &'a self,
        field: &FieldInfo,
        call_type_args: &'a HashMap<ExprId, Vec<ValueType>>,
    ) -> Option<&'a Vec<ValueType>> {
        let others = self.slot_others.get(&field.expr).or_else(|| self.class_slots.get(&field.expr)).copied().flatten();
        let mut called = false;
        let mut known: Vec<&Vec<ValueType>> = Vec::new();
        for write in std::iter::once(field.expr).chain(field.extra_exprs.iter().copied()).chain(others) {
            let Some(values) = self.write_type_args(write, call_type_args) else { continue };
            for (args, from_call) in values {
                if !args.contains(&ValueType::Nil) {
                    called |= from_call;
                    known.push(args);
                }
            }
        }
        let (&args, rest) = known.split_first()?;
        (called && rest.iter().all(|&other| other == args)).then_some(args)
    }

    /// The type args of each value the write `write` of a field may give it, and whether
    /// a call gives them: of an `and`/`or` chain (`self.pool = self.pool or NewPool()`),
    /// each operand, but for one reading the field back. `None` when one's aren't known.
    fn write_type_args<'a>(
        &'a self,
        write: ExprId,
        call_type_args: &'a HashMap<ExprId, Vec<ValueType>>,
    ) -> Option<Vec<(&'a Vec<ValueType>, bool)>> {
        let mut values = Vec::new();
        let mut pending = vec![write];
        while let Some(value) = pending.pop() {
            if let Some(args) = call_type_args.get(&value) {
                values.push((args, true));
                continue;
            }
            match self.expr(value) {
                Expr::Grouped(inner) => pending.push(*inner),
                Expr::BinaryOp { op: crate::ast::Operator::Or, lhs, rhs } => pending.extend([*lhs, *rhs]),
                Expr::BinaryOp { op: crate::ast::Operator::And, rhs, .. } => pending.push(*rhs),
                Expr::Literal(_) | Expr::TableConstructor(_) => {}
                Expr::SymbolRef(sym, ver) => values.push((self.version_type_args(*sym, *ver, call_type_args)?, false)),
                Expr::FieldAccess { table, field, .. } if value != write && self.writes_field_back(write, *table, field) => {}
                _ => return None,
            }
        }
        Some(values)
    }

    /// Whether the field written `write` is the one `table.field` reads
    /// (`self.pool = self.pool or NewPool()`).
    pub fn writes_field_back(&self, write: ExprId, table: ExprId, field: &str) -> bool {
        let Expr::SymbolRef(root, _) = *self.expr(table) else { return false };
        self.field_assignments.iter()
            .any(|fa| fa.actual_expr == write && fa.root_symbol == Some(root) && fa.field_name == field)
    }

    /// `ty` as the type of a value on its own: a generic class standing in another type
    /// for one with its args (`TableInfo::instance_of`: an element of `Query<Row>[]`) is
    /// the class, and its args come beside it. Members of a union of one class with
    /// different args are the class with none, as is one beside any other table: an
    /// object of a class inheriting it (`Ev<string> | NumberEv`) has args of its own.
    pub fn split_instance(&self, ty: ValueType) -> (ValueType, Vec<ValueType>) {
        // The class of an instance and its args. A map class's own key and value types
        // are in its table, which stays.
        let instance = |ty: &'_ ValueType| match ty {
            ValueType::Table(Some(idx)) => {
                let table = self.table(*idx);
                let instance = table.instance_of.as_deref()?;
                Some((if table.value_type.is_some() { *idx } else { instance.class }, instance.type_args.clone()))
            }
            ValueType::TableShape(shape) => shape.instance_of.as_deref().map(|instance| (instance.class, instance.type_args.clone())),
            _ => None,
        };
        match ty {
            ValueType::Union(ref members) | ValueType::Intersection(ref members) if members.iter().any(|m| instance(m).is_some()) => {
                let mut args: Option<Vec<ValueType>> = None;
                let mut agree = matches!(ty, ValueType::Union(_));
                let mut split = Vec::with_capacity(members.len());
                for member in members {
                    let member = match instance(member) {
                        Some((class, own)) => {
                            agree &= args.as_ref().is_none_or(|args| self.same_type_args(args, &own));
                            args = Some(own);
                            ValueType::Table(Some(class))
                        }
                        None => {
                            agree &= !matches!(member, ValueType::Table(_) | ValueType::TableShape(_) | ValueType::Intersection(_));
                            member.clone()
                        }
                    };
                    if !split.contains(&member) {
                        split.push(member);
                    }
                }
                agree &= split.iter().filter(|m| self.holds_generic_class(m)).count() == 1;
                let args = args.filter(|_| agree).unwrap_or_default();
                let ty = match (split.len(), &ty) {
                    (1, _) => split.remove(0),
                    (_, ValueType::Union(_)) => ValueType::Union(split),
                    _ => ValueType::Intersection(split),
                };
                (ty, args)
            }
            ValueType::Secret(inner) => {
                let (inner, args) = self.split_instance(*inner);
                (ValueType::secret_of(inner), args)
            }
            ty => match instance(&ty) {
                Some((class, args)) => (ValueType::Table(Some(class)), args),
                None => (ty, Vec::new()),
            },
        }
    }

    /// Whether `a` and `b` are the same type, a generic class with the same args
    /// standing for itself in two tables (another file's and this one's) included.
    pub(super) fn same_type(&self, a: &ValueType, b: &ValueType) -> bool {
        a == b || match (a, b) {
            (ValueType::Table(Some(a)), ValueType::Table(Some(b))) => self.same_class(*a, *b)
                && self.table(*a).instance_of.as_ref().zip(self.table(*b).instance_of.as_ref())
                    .is_some_and(|(a, b)| self.same_type_args(&a.type_args, &b.type_args)),
            _ => false,
        }
    }

    fn same_type_args(&self, a: &[ValueType], b: &[ValueType]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| crate::syntax::stack::ensure_sufficient_stack(|| self.same_type(a, b)))
    }

    /// Whether `ty` is, or has as a member, a class with type args
    /// (`TableInfo::instance_of`).
    pub(super) fn holds_instance(&self, ty: &ValueType) -> bool {
        match ty {
            ValueType::Table(Some(idx)) => self.table(*idx).instance_of.is_some(),
            ValueType::TableShape(shape) => shape.instance_of.is_some(),
            ValueType::Union(members) | ValueType::Intersection(members) => members.iter().any(|m| self.holds_instance(m)),
            _ => false,
        }
    }

    /// Type the parameter at `pos` of local function `func_idx` by `ty`, taken from a
    /// `fun(...)` type.
    pub(super) fn set_param_decl_type(&mut self, func_idx: FunctionIndex, pos: usize, ty: ValueType) {
        let (ty, args) = self.split_instance(ty);
        if let Some(version) = self.param_decl_version_mut(func_idx, pos) {
            version.resolved_type = Some(ty);
            version.type_args = args;
        }
    }

    /// Whether `ty` is a class with type params, or has one among its members.
    fn holds_generic_class(&self, ty: &ValueType) -> bool {
        match ty {
            ValueType::Table(Some(idx)) => !self.table(*idx).class_type_params.is_empty(),
            ValueType::Union(members) | ValueType::Intersection(members) => members.iter().any(|m| self.holds_generic_class(m)),
            _ => false,
        }
    }

    /// The type args a value typed by `at` carries for its class's params:
    /// `[number]` for `Box<number>`, `Box<number>?` or `Box<number>!`, and for a parameterized
    /// `@alias` the args of the class it stands for, in that class's order
    /// (`---@alias StrStore<V> Store<string, V>`: `StrStore<number>` carries
    /// `[string, number]`). `ext_first` looks aliases up as
    /// `Analysis::annotation_names_ext_first` says.
    pub fn class_type_arg_anns(
        &self,
        at: &crate::annotations::AnnotationType,
        ext_first: bool,
    ) -> Option<Vec<crate::annotations::AnnotationType>> {
        let (local, ext) = (&self.parameterized_aliases, &self.ext.parameterized_aliases);
        let (first, second) = if ext_first { (ext, local) } else { (local, ext) };
        let mut expanded: Option<crate::annotations::AnnotationType> = None;
        // Bounded: an alias may stand for another (or, malformed, for itself).
        for _ in 0..8 {
            let (base, args) = expanded.as_ref().unwrap_or(at).parameterized()?;
            if self.classes.contains_key(base) || self.ext.classes.contains_key(base) {
                return Some(args.to_vec());
            }
            // `secret<Box<number>>` is a `Box<number>`; its argument isn't the class's.
            if let ("secret", [inner]) = (base, args) {
                expanded = Some(inner.clone());
                continue;
            }
            let Some((type_params, body)) = first.get(base).or_else(|| second.get(base)) else {
                return Some(args.to_vec());
            };
            if type_params.len() != args.len() {
                return None;
            }
            expanded = Some(crate::annotations::substitute_alias_type_params(body, type_params, args));
        }
        None
    }

    fn is_ancestor_scope(&self, ancestor: ScopeIndex, descendant: ScopeIndex) -> bool {
        ancestor_scopes(&self.scopes, descendant).skip(1).any(|s| s == ancestor)
    }

    /// True iff `candidate` is a strict descendant of `outer` — symmetrical to
    /// `is_ancestor_scope`. The two are inverses: `is_descendant_scope(a, b)`
    /// is equivalent to `is_ancestor_scope(b, a)`.
    fn is_descendant_scope(&self, candidate: ScopeIndex, outer: ScopeIndex) -> bool {
        ancestor_scopes(&self.scopes, candidate).skip(1).any(|s| s == outer)
    }

    /// True iff `scope` equals `container` or is a descendant of it.
    /// Reflexive variant of `is_descendant_scope`.
    pub fn is_scope_eq_or_descendant(&self, scope: ScopeIndex, container: ScopeIndex) -> bool {
        scope == container || self.is_descendant_scope(scope, container)
    }

    /// Find the latest version of a symbol that was created in `scope_idx` or an ancestor scope.
    /// Unlike `version_for_scope`, this does NOT consider versions from descendant (child) scopes.
    /// Used by BranchMerge to find the pre-branch version without picking up child scope assignments.
    pub fn version_for_scope_ancestors_only(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> usize {
        if sym_idx.is_external() {
            return self.ext.sym(sym_idx).versions.len() - 1;
        }
        let sym = &self.symbols[sym_idx.val()];
        for (i, ver) in sym.versions.iter().enumerate().rev() {
            if ancestor_scopes(&self.scopes, scope_idx).any(|s| s == ver.created_in_scope) {
                return i;
            }
        }
        0
    }

    /// Like `version_for_scope_ancestors_only`, but skips versions whose
    /// `creation_order` exceeds the querying scope's order — i.e., versions
    /// created after the scope was entered (such as reassignments that appear
    /// textually after the narrowing branch).
    pub fn version_for_scope_ancestors_with_order(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> usize {
        if sym_idx.is_external() {
            return self.ext.sym(sym_idx).versions.len() - 1;
        }
        let scope_order = self.scopes[scope_idx.val()].creation_order;
        let sym = &self.symbols[sym_idx.val()];
        for (i, ver) in sym.versions.iter().enumerate().rev() {
            if ancestor_scopes(&self.scopes, scope_idx).any(|s| s == ver.created_in_scope) {
                // Skip versions created after the querying scope, unless
                // they're in the same scope (same-scope versions are always
                // visible, matching version_for_scope semantics).
                if ver.created_in_scope != scope_idx && ver.creation_order > scope_order {
                    continue;
                }
                return i;
            }
        }
        0
    }

    /// Insert a field into the overlay for an external table.
    pub fn insert_overlay_field(&mut self, table_idx: TableIndex, field_name: String, field_info: FieldInfo) {
        self.overlay_fields.entry(table_idx).or_default().insert(field_name, field_info);
    }

    /// The field `field_name` this file has `table_idx` hold: its own table's, or its
    /// overlay's of another file's.
    pub fn file_field(&self, table_idx: TableIndex, field_name: &str) -> Option<&FieldInfo> {
        if table_idx.is_external() {
            self.overlay_fields.get(&table_idx)?.get(field_name)
        } else {
            self.tables[table_idx.val()].fields.get(field_name)
        }
    }

    pub fn file_field_mut(&mut self, table_idx: TableIndex, field_name: &str) -> Option<&mut FieldInfo> {
        if table_idx.is_external() {
            self.get_overlay_field_mut(table_idx, field_name)
        } else {
            self.tables[table_idx.val()].fields.get_mut(field_name)
        }
    }

    pub fn insert_file_field(&mut self, table_idx: TableIndex, field_name: String, field_info: FieldInfo) {
        if table_idx.is_external() {
            self.insert_overlay_field(table_idx, field_name, field_info);
        } else {
            self.tables[table_idx.val()].fields.insert(field_name, field_info);
        }
    }

    /// Get a mutable reference to an overlay field.
    pub fn get_overlay_field_mut(&mut self, table_idx: TableIndex, field_name: &str) -> Option<&mut FieldInfo> {
        self.overlay_fields.get_mut(&table_idx)?.get_mut(field_name)
    }

    /// Add `write` to the field `field_name` of `table` (its own or a parent's)
    /// when the workspace scan typed it `any`, so this file's write types it
    /// (`AnyFieldWrites`), the build only says it exists ([`Self::is_scan_any`]), or
    /// it is a slot this file's writes type ([`Self::writes_type_field`]; not by a
    /// function, as on a path write): to the field itself when its table is this
    /// file's, else to the per-file overlay copy of it.
    pub(super) fn add_scan_any_field_write(&mut self, table: TableIndex, field_name: &str, write: ExprId) {
        let Some(owner) = std::iter::once(table).chain(self.table(table).parent_classes.iter().copied())
            .find(|&t| self.overlay_fields.get(&t).is_some_and(|fields| fields.contains_key(field_name))
                || self.table(t).fields.contains_key(field_name))
        else { return };
        let Some(mut fi) = self.get_field_direct(owner, field_name)
            .filter(|fi| {
                (fi.scan_inferred() && matches!(fi.annotation, Some(ValueType::Any)))
                    || self.is_scan_any(fi)
                    || (self.writes_type_field(fi) && self.named_function(write, 0).is_none())
            })
            .cloned()
        else { return };
        if !owner.is_external() {
            if let Some(own) = self.tables[owner.val()].fields.get_mut(field_name) {
                own.extra_exprs.push(write);
            }
        } else if let Some(overlay) = self.get_overlay_field_mut(owner, field_name) {
            overlay.extra_exprs.push(write);
        } else {
            fi.extra_exprs.push(write);
            self.insert_overlay_field(owner, field_name.to_string(), fi);
        }
    }

    // ── Methods shared by Analysis and AnalysisResult ────────────────────────

    pub fn scope_at_offset(&self, offset: impl Into<u32>) -> Option<ScopeIndex> {
        let off: u32 = offset.into();
        let mut best: Option<(u32, ScopeIndex)> = None; // (length, scope)
        for &(start, end, scope_idx) in &self.block_scopes {
            if start <= off && off < end {
                let len = end - start;
                match best {
                    None => best = Some((len, scope_idx)),
                    Some((best_len, _)) if len <= best_len => {
                        best = Some((len, scope_idx));
                    }
                    _ => {}
                }
            }
        }
        best.map(|(_, idx)| idx)
    }

    /// Whether `ty` names a generic of a function around `offset`.
    pub fn names_enclosing_generic(&self, ty: &ValueType, offset: u32) -> bool {
        let Some(scope) = self.scope_at_offset(offset) else { return false };
        self.local_functions().any(|(_, func)| {
            func.generic_constraints_raw.iter().any(|(name, _)| ty.mentions_type_variable(name))
                && self.is_scope_eq_or_descendant(scope, func.scope)
        })
    }

    /// The constraint of the generic `name` of the innermost function around `offset`
    /// that declares it. `None` for one without, or constrained to keys (`keyof X`).
    pub fn enclosing_generic_constraint(&self, name: &str, offset: u32) -> Option<ValueType> {
        let scope = self.scope_at_offset(offset)?;
        self.local_functions()
            .filter_map(|(_, func)| {
                let (_, constraint) = func.generics.iter().find(|(generic, _)| generic == name)?;
                self.is_scope_eq_or_descendant(scope, func.scope).then_some((func.scope, constraint))
            })
            .reduce(|best, other| if self.is_scope_eq_or_descendant(other.0, best.0) { other } else { best })
            .and_then(|(_, constraint)| constraint.clone())
            .filter(|constraint| !matches!(constraint, ValueType::KeyOf(_)))
    }

    pub fn function_name(&self, func_idx: FunctionIndex) -> Option<String> {
        for sym in &self.symbols {
            if let SymbolIdentifier::Name(name) = &sym.id {
                for ver in &sym.versions {
                    if let Some(ValueType::Function(Some(idx))) = &ver.resolved_type
                        && *idx == func_idx { return Some(name.clone()); }
                }
            }
        }
        for sym in self.ext.iter_symbols() {
            if let SymbolIdentifier::Name(name) = &sym.id {
                for ver in &sym.versions {
                    if let Some(ValueType::Function(Some(idx))) = &ver.resolved_type
                        && *idx == func_idx { return Some(name.clone()); }
                }
            }
        }
        None
    }

    /// Check if two table indices refer to the same class (possibly across local/external).
    pub fn same_class(&self, a: TableIndex, b: TableIndex) -> bool {
        if a == b { return true; }
        let a_name = self.table(a).class_name.as_deref();
        let b_name = self.table(b).class_name.as_deref();
        a_name.is_some() && a_name == b_name
    }

    /// Check if `child_idx` is the same class as or inherits from `parent_idx`.
    pub fn is_subclass_of(&self, child_idx: TableIndex, parent_idx: TableIndex) -> bool {
        let mut visited = HashSet::default();
        self.is_subclass_of_inner(child_idx, parent_idx, &mut visited)
    }

    fn is_subclass_of_inner(&self, child_idx: TableIndex, parent_idx: TableIndex, visited: &mut HashSet<TableIndex>) -> bool {
        if self.same_class(child_idx, parent_idx) { return true; }
        if !visited.insert(child_idx) { return false; }
        for &p in &self.table(child_idx).parent_classes {
            if ensure_sufficient_stack(|| self.is_subclass_of_inner(p, parent_idx, visited)) { return true; }
        }
        false
    }

    /// The type a value of type `vt` has where a guard proves it matches `guard`.
    /// A class guard keeps what is already known of the value: a subclass stays
    /// itself, a base class becomes the guard's class, and a class beside it under a
    /// common base (an addon's `MyFrame : Frame` that is a `Button`) is both, the
    /// guard's class first: a member is read from the first part that has it, and
    /// `MyFrame` has `Frame`'s version of what `Button` types more closely
    /// (`SetScript`). A
    /// union naming the class itself has it picked out, as a discriminated one does
    /// (`Row | SubRow` by a method telling them apart). Any other guard filters by
    /// shape (`ValueType::filter_type_with`).
    pub fn filter_type(&self, vt: &ValueType, guard: &ValueType) -> ValueType {
        let by_shape = || vt.filter_type_with(guard, &|idx| self.table(idx).enum_kind);
        let ValueType::Table(Some(class)) = guard else { return by_shape() };
        if self.table(*class).class_name.is_none() || self.table(*class).enum_kind.is_enum() {
            return by_shape();
        }
        let value = vt.strip_nil();
        let members = match &value {
            ValueType::Union(members) => members.as_slice(),
            single => std::slice::from_ref(single),
        };
        if members.iter().any(|m| matches!(m, ValueType::Table(Some(t)) if self.same_class(*t, *class))) {
            return by_shape();
        }
        let narrowed: Vec<ValueType> = members.iter().filter_map(|m| self.narrow_to_class(m, *class)).collect();
        if !narrowed.is_empty() {
            return ValueType::make_union(narrowed);
        }
        let parts = match members {
            [ValueType::Intersection(parts)] => parts.as_slice(),
            [single] => std::slice::from_ref(single),
            _ => return by_shape(),
        };
        if parts.iter().any(|p| matches!(p, ValueType::Table(Some(t)) if self.share_base_class(*t, *class))) {
            return ValueType::Intersection([guard].into_iter().chain(parts).cloned().collect());
        }
        by_shape()
    }

    /// Whether some class is a base of both `a` and `b`.
    fn share_base_class(&self, a: TableIndex, b: TableIndex) -> bool {
        let mut seen = HashSet::default();
        let mut pending = vec![a];
        while let Some(class) = pending.pop() {
            if !seen.insert(class) { continue; }
            if self.table(class).class_name.is_some() && self.is_subclass_of(b, class) { return true; }
            pending.extend(&self.table(class).parent_classes);
        }
        false
    }

    /// The type of a value read as `read` in a scope a guard narrowed it to
    /// `narrowed` in. The read can be narrower than an enclosing class guard says,
    /// by one in its own condition (`x:IsObjectType("Button") and f(x)`).
    pub fn narrowed_read_type(&self, read: &ValueType, narrowed: &ValueType) -> ValueType {
        match narrowed {
            ValueType::Table(Some(_)) => self.filter_type(read, narrowed),
            _ => narrowed.clone(),
        }
    }

    /// Record that the `TypeFilter` typing the last version of `sym` is a class
    /// guard's. See `Self::class_guard_filters`.
    pub(super) fn mark_class_guard_version(&mut self, sym: SymbolIndex) {
        if sym.is_external() { return; }
        if let Some(filter) = self.symbols[sym.val()].versions.last().and_then(|v| v.type_source) {
            self.class_guard_filters.insert(filter);
        }
    }

    /// Whether `expr` is a class guard's narrowing of a variable
    /// (`Self::mark_class_guard_version`).
    pub(super) fn is_class_guard_filter(&self, expr: ExprId) -> bool {
        self.class_guard_filters.contains(&expr)
    }

    /// `member` as an instance of `class`: itself when it already is one, `class`
    /// in place of the base classes it names, `None` when it names neither.
    fn narrow_to_class(&self, member: &ValueType, class: TableIndex) -> Option<ValueType> {
        let parts = match member {
            ValueType::Intersection(parts) => parts.as_slice(),
            single => std::slice::from_ref(single),
        };
        let table_of = |t: &ValueType| if let ValueType::Table(Some(i)) = t { Some(*i) } else { None };
        if parts.iter().filter_map(table_of).any(|t| self.is_subclass_of(t, class)) {
            return Some(member.clone());
        }
        let rest: Vec<ValueType> = parts.iter()
            .filter(|p| !table_of(p).is_some_and(|t| self.is_subclass_of(class, t)))
            .cloned().collect();
        if rest.len() == parts.len() {
            return None;
        }
        let class = ValueType::Table(Some(class));
        if rest.is_empty() {
            return Some(class);
        }
        Some(ValueType::Intersection([class].into_iter().chain(rest).collect()))
    }

    /// The class whose own table the variable `sym` (named `name`) is: the class a
    /// `---@class` declares on it, whatever its name (a widget constructor's
    /// `---@class MyWidget : AceGUIFrame` / `local widget = ...`), else a class this
    /// file declares that it is named after (`LibFoo` for `---@class LibFoo`). Fields
    /// read directly on the variable are judged as from inside that class; a
    /// differently named `---@type` handle is neither.
    pub fn variable_own_class(&self, sym: SymbolIndex, name: &str) -> Option<TableIndex> {
        if let Some(&class_idx) = self.class_def_symbols.get(&sym) {
            return Some(class_idx);
        }
        if self.class_def_ranges.contains_key(name) {
            return self.classes.get(name).copied();
        }
        None
    }

    /// Whether a field of visibility `vis` on `table_idx` is visible from inside any
    /// of the `viewers` classes: private from the class itself, protected also from
    /// its subclasses.
    pub fn visible_from(&self, vis: crate::annotations::Visibility, table_idx: TableIndex, viewers: &[Option<TableIndex>]) -> bool {
        use crate::annotations::Visibility;
        let mut viewers = viewers.iter().flatten();
        match vis {
            Visibility::Public => true,
            Visibility::Private => viewers.any(|&v| self.same_class(v, table_idx)),
            Visibility::Protected => viewers.any(|&v| self.is_subclass_of(v, table_idx)),
        }
    }

    /// Find the class table index of the nearest enclosing method.
    /// Walks up the AST from `node` to find `function Foo:Bar()` or
    /// `function Foo.bar()` / `function Foo.__accessor.bar()` and resolves `Foo`.
    pub fn find_enclosing_class(&self, node: &SyntaxNode<'_>) -> Option<TableIndex> {
        use crate::ast::{AstNode, FunctionDefinition};
        use crate::syntax::SyntaxKind;
        use crate::syntax::TextSize;

        let mut current = node.parent();
        while let Some(n) = current {
            if n.kind() == SyntaxKind::FunctionDefinition
                && let Some(func_def) = FunctionDefinition::cast(n)
                    && let Some(ident) = func_def.identifier() {
                        let names = ident.names();
                        if names.len() >= 2 {
                            let first_name_token = ident.syntax().children_with_tokens()
                                .filter_map(|it| it.into_token())
                                .find(|t| t.kind() == SyntaxKind::Name)?;
                            let offset = TextSize::from(u32::from(first_name_token.text_range().start()));
                            let scope_idx = self.scope_at_offset(offset)?;
                            let sym_idx = self.get_symbol(&SymbolIdentifier::Name(names[0].clone()), scope_idx)?;
                            let ver = self.sym(sym_idx).versions.last()?;
                            if let Some(ValueType::Table(Some(idx))) = &ver.resolved_type {
                                return Some(*idx);
                            }
                        }
                    }
            current = n.parent();
        }
        None
    }

    /// Check annotation type names for undefined types. Pure read-only check
    /// usable from both Analysis (build phase) and AnalysisResult (check phase).
    pub fn check_annotation_type_names(
        &self,
        at: &crate::annotations::AnnotationType,
        generics: &[(String, Option<String>)],
        start: usize,
        end: usize,
        diags: &mut Vec<crate::diagnostics::WowDiagnostic>,
    ) {
        use crate::annotations::AnnotationType;
        match at {
            AnnotationType::Simple(name) => {
                if generics.iter().any(|(g, _)| g == name) { return; }
                if generics.iter().any(|(_, c)| c.as_deref() == Some(name.as_str())) { return; }
                match name.as_str() {
                    "nil" | "boolean" | "bool" | "number" | "integer"
                    | "string" | "table" | "function" | "fun" | "any"
                    | "unknown" | "self" | "void" | "true" | "false"
                    | "built" | "..." | "userdata" | "thread" => return,
                    _ => {}
                }
                if name.starts_with("fun(") { return; }
                if let Some(parent) = name.strip_prefix("built:") {
                    self.check_annotation_type_names(
                        &AnnotationType::Simple(parent.to_string()),
                        generics, start, end, diags,
                    );
                    return;
                }
                if (name.starts_with('"') && name.ends_with('"'))
                    || (name.starts_with('\'') && name.ends_with('\''))
                { return; }
                if crate::annotations::is_number_literal(name) { return; }
                if self.classes.contains_key(name.as_str()) { return; }
                if self.aliases.contains_key(name.as_str()) { return; }
                if self.parameterized_aliases.contains_key(name.as_str()) { return; }
                if self.tuple_form_aliases.contains_key(name.as_str()) { return; }
                if self.ext.classes.contains_key(name.as_str()) { return; }
                if self.ext.aliases.contains_key(name.as_str()) { return; }
                if self.ext.parameterized_aliases.contains_key(name.as_str()) { return; }
                if self.ext.tuple_form_aliases.contains_key(name.as_str()) { return; }
                // Comma in type name = malformed `@return`; the malformed-annotation pass handles it.
                if name.contains(',') { return; }
                crate::diagnostics::UNDEFINED_DOC_NAME.emit(
                    diags,
                    format!("undefined type '{}'", name),
                    start,
                    end,
                );
            }
            AnnotationType::Union(parts) | AnnotationType::Intersection(parts) => {
                for p in parts {
                    self.check_annotation_type_names(p, generics, start, end, diags);
                }
            }
            AnnotationType::Array(inner)
            | AnnotationType::Backtick(inner)
            | AnnotationType::NonNil(inner) => {
                self.check_annotation_type_names(inner, generics, start, end, diags);
            }
            AnnotationType::VarArgs(inner) => {
                // `...M` names a variadic generic, declared under its dotted name
                // (`@generic ...M`).
                if let AnnotationType::Simple(name) = inner.as_ref()
                    && generics.iter().any(|(g, _)| g.strip_prefix("...") == Some(name.as_str()))
                {
                    return;
                }
                self.check_annotation_type_names(inner, generics, start, end, diags);
            }
            AnnotationType::Parameterized(base, args) => {
                // expression<C, R> is a built-in type; skip the base name check
                // and only validate the type arguments (class name and return type).
                if base == "expression" {
                    for arg in args {
                        self.check_annotation_type_names(arg, generics, start, end, diags);
                    }
                    return;
                }
                if base == "secret" {
                    if args.len() != 1 {
                        crate::diagnostics::MALFORMED_ANNOTATION.emit(
                            diags,
                            "secret<...> expects exactly one type argument".to_string(),
                            start,
                            end,
                        );
                    }
                    for arg in args {
                        self.check_annotation_type_names(arg, generics, start, end, diags);
                    }
                    return;
                }
                if base == "params" || base == "returns" {
                    // params<F> requires exactly 1 generic arg.
                    // returns<F> or returns<F, offset_param> requires 1-2 args;
                    // first must be a declared @generic, second (if present) is a param name.
                    let first_ok = args.first()
                        .is_some_and(|a| matches!(a, AnnotationType::Simple(name) if generics.iter().any(|(g, _)| g == name)));
                    // params<EventType> is also valid when EventType is a registered event type
                    let event_type_ok = base == "params" && !first_ok && args.len() == 1
                        && args.first().is_some_and(|a| matches!(a, AnnotationType::Simple(name) if self.ext.event_types.contains_key(name.as_str())));
                    let shape_ok = if base == "returns" {
                        first_ok && (args.len() == 1 || (args.len() == 2 && matches!(&args[1], AnnotationType::Simple(_))))
                    } else {
                        (first_ok || event_type_ok) && args.len() == 1
                    };
                    if !shape_ok {
                        let msg = if base == "returns" {
                            format!("{}<...> projection expects a declared @generic as first arg and an optional param name as second", base)
                        } else {
                            format!("{}<...> projection expects exactly one type-argument that names a declared @generic or a registered event type", base)
                        };
                        crate::diagnostics::MALFORMED_ANNOTATION.emit(
                            diags,
                            msg,
                            start,
                            end,
                        );
                    }
                    return;
                }
                self.check_annotation_type_names(
                    &AnnotationType::Simple(base.clone()), generics, start, end, diags,
                );
                for arg in args {
                    self.check_annotation_type_names(arg, generics, start, end, diags);
                }
                // Enforce `@alias Foo<T: Constraint>` type-argument bounds.
                self.check_parameterized_alias_constraints(base, args, generics, start, end, diags);
            }
            AnnotationType::Fun(params, returns, _) => {
                for p in params {
                    self.check_annotation_type_names(&p.typ, generics, start, end, diags);
                }
                for r in returns {
                    self.check_annotation_type_names(r, generics, start, end, diags);
                }
            }
            AnnotationType::TableLiteral(fields) => {
                for (_, ft) in fields {
                    self.check_annotation_type_names(ft, generics, start, end, diags);
                }
            }
            AnnotationType::IndexedAccess(base, key) => {
                // The base must be a declared generic; the key is a type to validate
                if !generics.iter().any(|(g, _)| g == base) {
                    self.check_annotation_type_names(
                        &AnnotationType::Simple(base.clone()), generics, start, end, diags,
                    );
                }
                self.check_annotation_type_names(key, generics, start, end, diags);
            }
            AnnotationType::Tuple(positions, _) => {
                for p in positions {
                    self.check_annotation_type_names(&p.typ, generics, start, end, diags);
                }
            }
            AnnotationType::KeyOf(target) => {
                // `keyof self` is always valid inside a method; otherwise the target
                // must be a declared generic or a known class.
                if target == crate::annotations::KEYOF_SELF_TARGET
                    || generics.iter().any(|(g, _)| g == target)
                    || self.classes.contains_key(target.as_str())
                    || self.ext.classes.contains_key(target.as_str())
                {
                    return;
                }
                crate::diagnostics::UNDEFINED_DOC_NAME.emit(
                    diags,
                    format!("undefined type '{}' in `keyof`", target),
                    start,
                    end,
                );
            }
        }
    }

    /// Enforce `@alias Foo<T: Constraint>` bounds at a `Foo<Arg>` use site: each
    /// type argument must satisfy its parameter's constraint. Emits
    /// `generic-constraint-mismatch`. Args that are unresolved type variables /
    /// generics, or types we can't statically resolve, are skipped (no false
    /// positives). Unlike classes, aliases are purely substituted, so this is the
    /// only place alias type-arg bounds are checked.
    fn check_parameterized_alias_constraints(
        &self,
        base: &str,
        args: &[crate::annotations::AnnotationType],
        generics: &[(String, Option<String>)],
        start: usize,
        end: usize,
        diags: &mut Vec<crate::diagnostics::WowDiagnostic>,
    ) {
        let template = self.parameterized_aliases.get(base)
            .or_else(|| self.ext.parameterized_aliases.get(base));
        let constraints = self.parameterized_alias_constraints.get(base)
            .or_else(|| self.ext.parameterized_alias_constraints.get(base));
        let (Some((type_params, _)), Some(constraints)) = (template, constraints) else { return };
        for (i, (arg, constraint)) in args.iter().zip(constraints.iter()).enumerate() {
            let Some((constraint_str, constraint_at)) = constraint else { continue };
            let Some(arg_vt) = self.resolve_annotation_type_for_check(arg, generics) else { continue };
            let Some(constraint_vt) = self.resolve_annotation_type_for_check(constraint_at, generics) else { continue };
            let actual = arg_vt.strip_nil();
            let is_pure_nil = matches!(actual, ValueType::Nil)
                || matches!(&actual, ValueType::Union(t) if t.is_empty());
            if is_pure_nil
                || (!actual.is_assignable_to(&constraint_vt)
                    && !is_table_subtype_impl(self, &[], &actual, &constraint_vt))
            {
                let param_name = type_params.get(i).map(|s| s.as_str()).unwrap_or("?");
                let actual_str = crate::annotations::format_annotation_type(arg);
                crate::diagnostics::GENERIC_CONSTRAINT_MISMATCH.emit(
                    diags,
                    format!(
                        "type `{}` does not satisfy constraint `{}` on generic `{}`",
                        actual_str, constraint_str, param_name
                    ),
                    start,
                    end,
                );
            }
        }
    }

    /// Resolve an annotation type to a `ValueType` for constraint checking,
    /// consulting both local and external class/alias tables. Returns `None` for
    /// type variables / unresolved generics (names appearing in `generics`) and
    /// for shapes we don't statically check (so the caller skips them rather than
    /// flagging a false positive). Used by both alias constraint enforcement and
    /// (via `AnalysisResult::resolve_annotation_type_simple`) class constraint /
    /// completion logic.
    fn resolve_annotation_type_for_check(
        &self,
        at: &crate::annotations::AnnotationType,
        generics: &[(String, Option<String>)],
    ) -> Option<ValueType> {
        use crate::annotations::AnnotationType;
        match at {
            AnnotationType::Simple(name) => {
                if generics.iter().any(|(g, _)| g == name) { return None; }
                match name.as_str() {
                    "number" | "integer" => Some(ValueType::Number),
                    "string" => Some(ValueType::String(None)),
                    "boolean" | "bool" => Some(ValueType::Boolean(None)),
                    "true" => Some(ValueType::Boolean(Some(true))),
                    "false" => Some(ValueType::Boolean(Some(false))),
                    "table" => Some(ValueType::Table(None)),
                    "function" | "fun" => Some(ValueType::Function(None)),
                    "any" | "unknown" => Some(ValueType::Any),
                    "nil" => Some(ValueType::Nil),
                    "userdata" => Some(ValueType::Userdata),
                    "thread" => Some(ValueType::Thread),
                    _ => {
                        if (name.starts_with('"') && name.ends_with('"'))
                            || (name.starts_with('\'') && name.ends_with('\''))
                        {
                            let s = name.trim_matches(|c| c == '"' || c == '\'');
                            return Some(ValueType::String(Some(s.to_string())));
                        }
                        if crate::annotations::is_number_literal(name) {
                            return Some(ValueType::NumberLiteral(name.clone()));
                        }
                        if let Some(&idx) = self.classes.get(name.as_str())
                            .or_else(|| self.ext.classes.get(name.as_str()))
                        {
                            return Some(ValueType::Table(Some(idx)));
                        }
                        self.aliases.get(name.as_str())
                            .or_else(|| self.ext.aliases.get(name.as_str()))
                            .cloned()
                    }
                }
            }
            AnnotationType::Union(parts) => {
                let vts: Vec<ValueType> = parts.iter()
                    .filter_map(|p| self.resolve_annotation_type_for_check(p, generics))
                    .collect();
                if vts.len() != parts.len() { return None; }
                Some(ValueType::make_union(vts))
            }
            AnnotationType::NonNil(inner) | AnnotationType::Backtick(inner) => {
                self.resolve_annotation_type_for_check(inner, generics)
            }
            AnnotationType::Parameterized(..) => {
                self.resolve_annotation_type_for_check(at.secret_arg()?, generics).map(ValueType::secret_of)
            }
            _ => None,
        }
    }
}

/// Whether a `local` statement or `local function` in `region` that ends
/// before `before` declares `name`.
fn declares_local_before(region: SyntaxNode, name: &str, before: crate::syntax::TextSize) -> bool {
    use crate::ast::{FunctionDefinition, LocalAssign};
    region.descendants()
        .filter(|node| node.text_range().end() <= before)
        .any(|node| {
            if let Some(local) = LocalAssign::cast(node) {
                local.name_list().is_some_and(|names| names.names().iter().any(|n| n == name))
            } else if let Some(func) = FunctionDefinition::cast(node) {
                func.is_local() && func.name().as_deref() == Some(name)
            } else {
                false
            }
        })
}

// ── Stored analysis output for LSP queries ───────────────────────────────────

/// Stored analysis output for LSP queries. No lifetime — can be persisted in Document.
/// Contains only the fields that query methods actually read.
pub struct AnalysisResult {
    pub ir: Ir,
    pub is_meta: bool,
    pub symbol_version_at: HashMap<u32, usize>,
    pub resolved_expr_cache: Vec<Option<ValueType>>,
    /// Type-narrowing facts from control-flow guards (see `NarrowingState`).
    pub narrowing: NarrowingState,
    pub call_type_args: HashMap<ExprId, Vec<ValueType>>,
    pub field_type_args_cache: HashMap<(TableIndex, String), Vec<ValueType>>,
    /// Class-level type-param substitutions (e.g. `T → string`) computed at each
    /// method call site, keyed by the method-name token's byte range. Used by
    /// hover to display concrete bound types in the method signature instead of
    /// the bare class type variable.
    pub method_decl_subs: HashMap<(u32, u32), HashMap<String, ValueType>>,
    pub referenced_symbols: HashSet<SymbolIndex>,
    pub inherited_constructors: HashSet<FunctionIndex>,
    pub function_owner_class: HashMap<FunctionIndex, String>,
    pub allowed_read_globals: AllowedGlobals,
    pub allowed_write_globals: AllowedGlobals,
    pub allow_slash_commands: bool,
    pub allow_binding_globals: bool,
    pub defclass_vars: HashMap<String, TableIndex>,
    pub safety_limit_hit: Option<String>,
    pub explicit_globals: HashSet<String>,
    pub scope_flavors: ScopeFlavors,
    pub project_flavors: u8,
    /// The addon's full *declared* flavor breadth (`config.addon_flavors_for`):
    /// `project_flavors` when set, else the nearest `.toc` `## Interface:`
    /// versions. Unlike `project_flavors` this is **not** used for
    /// `wrong-flavor-api`; it gates flavor-aware `deprecated` suppression and
    /// secret values, and is the guard base when no `flavors` are declared.
    /// 0 = no flavor signal at all.
    pub addon_flavors: u8,
    pub event_vararg_types: HashMap<ScopeIndex, Vec<ValueType>>,
    pub vararg_user_annotated_fns: HashSet<FunctionIndex>,
    /// Local function indices of methods registered as event handlers by string
    /// name (`self:RegisterEvent("E", "OnE")`), whose parameters are typed from the
    /// event payload. Their signature is dictated by the event system, so
    /// `missing-param-annotation` doesn't fire on them. Keys of the engine's
    /// `event_handler_method_payloads`.
    pub event_handler_methods: HashSet<FunctionIndex>,
    /// Diagnostic codes declared by loaded plugins (suppresses `unknown-diag-code`).
    pub plugin_diag_codes: Vec<String>,
    /// Lazy reverse-inheritance index: parent class table → direct subclasses
    /// (both local and external). Built on first access by `direct_subclasses()`
    /// and reused across diagnostic passes within the same `run_all` invocation.
    pub direct_subclasses_cache: OnceLock<HashMap<TableIndex, Vec<TableIndex>>>,
    /// See `Analysis::partly_built`.
    partly_built: HashMap<TableIndex, PartlyBuilt>,
}

/// What a file doesn't show of a type it builds (`Analysis::partly_built`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PartlyBuilt {
    /// It has a field whose name isn't written out.
    pub unnamed_field: bool,
    /// It was named from a builder the file doesn't show the start of
    /// (`shared:Extend("Row")`).
    pub unknown_base: bool,
}

impl std::ops::BitOr for PartlyBuilt {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self { unnamed_field: self.unnamed_field || other.unnamed_field, unknown_base: self.unknown_base || other.unknown_base }
    }
}

/// Whether a resolved type counts as unknown: no type, `any`, or `any?` (which
/// narrows to `any`). Shared by `check`'s type coverage and the `unknown-*`
/// diagnostics so the two always agree.
pub fn is_unknown_type(t: Option<&ValueType>) -> bool {
    match t {
        None | Some(ValueType::Any) => true,
        Some(ValueType::Union(members)) => members.iter().any(|m| matches!(m, ValueType::Any))
            && members.iter().all(|m| matches!(m, ValueType::Any | ValueType::Nil)),
        _ => false,
    }
}

/// Summary statistics from a single file's analysis, for the `check` command.
pub struct AnalysisStats {
    pub functions: usize,
    pub annotated_functions: usize,
    pub classes: usize,
    pub symbols: usize,
    pub resolved_symbols: usize,
}

impl AnalysisResult {
    /// Resolve every field write's root at the version the write goes through
    /// ([`Ir::write_root_versions`]), as the reads beside it do: what the write is to
    /// cross-file consumers (the slot harvest, `crossfile-types`).
    pub fn adopt_write_root_versions(&mut self) {
        for (&start, &version) in &self.ir.write_root_versions {
            self.symbol_version_at.entry(start).or_insert(version);
        }
    }

    /// Collect summary statistics for the `check` command.
    pub fn stats(&self) -> AnalysisStats {
        let functions = self.ir.functions.len();
        let annotated_functions = self.ir.functions.iter()
            .filter(|f| !f.param_annotations.is_empty() || !f.return_annotations.is_empty())
            .count();
        let classes = self.ir.classes.values().filter(|idx| !idx.is_external()).count();
        // Params/returns of functions the LS builds from `fun(...)` types have no source
        // location (so no `unknown-*` diagnostic can point at them), and the types they
        // carry are already counted where the user's code receives them.
        let synthesized: HashSet<SymbolIndex> = self.ir.functions.iter()
            .filter(|f| f.def_node == DefNode::DUMMY)
            .flat_map(|f| f.args.iter().chain(&f.rets).copied())
            .collect();
        let counted = || self.ir.symbols.iter().enumerate()
            .filter(|(i, _)| !synthesized.contains(&SymbolIndex(*i)))
            .map(|(_, s)| s);
        let symbols = counted().count();
        let resolved_symbols = counted()
            .filter(|s| !is_unknown_type(s.versions.last().and_then(|v| v.resolved_type.as_ref())))
            .count();
        AnalysisStats { functions, annotated_functions, classes, symbols, resolved_symbols }
    }

    // ── Delegators for two-tier lookups ──────────────────────────────────────

    #[inline] pub fn sym(&self, idx: SymbolIndex) -> &Symbol { self.ir.sym(idx) }
    #[inline] pub fn func(&self, idx: FunctionIndex) -> &Function { self.ir.func(idx) }
    #[inline] pub fn expr(&self, idx: ExprId) -> &Expr { self.ir.expr(idx) }
    #[inline] pub fn table(&self, idx: TableIndex) -> &TableInfo { self.ir.table(idx) }
    #[inline] pub fn scope(&self, idx: ScopeIndex) -> &Scope { self.ir.scope(idx) }
    #[inline] pub fn try_scope(&self, idx: ScopeIndex) -> Option<&Scope> { self.ir.try_scope(idx) }
    #[inline] pub fn local_symbols(&self) -> impl Iterator<Item = (SymbolIndex, &Symbol)> { self.ir.local_symbols() }
    #[inline] pub fn local_functions(&self) -> impl Iterator<Item = (FunctionIndex, &Function)> { self.ir.local_functions() }
    #[inline] pub fn local_tables(&self) -> impl Iterator<Item = (TableIndex, &TableInfo)> { self.ir.local_tables() }
    #[inline] pub fn local_exprs(&self) -> impl Iterator<Item = (ExprId, &Expr)> { self.ir.local_exprs() }
    #[inline] pub fn type_contains_type_variable_deep(&self, vt: &ValueType) -> bool { self.ir.type_contains_type_variable_deep(vt) }
    #[inline] pub fn get_symbol(&self, id: &SymbolIdentifier, scope_idx: ScopeIndex) -> Option<SymbolIndex> { self.ir.get_symbol(id, scope_idx) }
    #[inline] pub fn get_symbol_at(&self, id: &SymbolIdentifier, scope_idx: ScopeIndex, offset: u32) -> Option<SymbolIndex> { self.ir.get_symbol_at(id, scope_idx, offset) }
    #[inline] pub fn get_symbol_excluding(&self, id: &SymbolIdentifier, scope_idx: ScopeIndex, exclude: SymbolIndex) -> Option<SymbolIndex> { self.ir.get_symbol_excluding(id, scope_idx, exclude) }
    #[inline] pub fn get_field(&self, table_idx: TableIndex, field_name: &str) -> Option<&FieldInfo> { self.ir.get_field(table_idx, field_name) }
    #[inline] pub fn scope_at_offset(&self, offset: impl Into<u32>) -> Option<ScopeIndex> { self.ir.scope_at_offset(offset) }
    #[inline] pub fn same_class(&self, a: TableIndex, b: TableIndex) -> bool { self.ir.same_class(a, b) }
    #[inline] pub fn is_subclass_of(&self, child_idx: TableIndex, parent_idx: TableIndex) -> bool { self.ir.is_subclass_of(child_idx, parent_idx) }
    #[inline] pub fn find_enclosing_class(&self, node: &SyntaxNode<'_>) -> Option<TableIndex> { self.ir.find_enclosing_class(node) }
    #[inline] pub fn variable_own_class(&self, sym: SymbolIndex, name: &str) -> Option<TableIndex> { self.ir.variable_own_class(sym, name) }
    #[inline] pub fn visible_from(&self, vis: crate::annotations::Visibility, table_idx: TableIndex, viewers: &[Option<TableIndex>]) -> bool { self.ir.visible_from(vis, table_idx, viewers) }
    #[inline] pub fn function_name(&self, func_idx: FunctionIndex) -> Option<String> { self.ir.function_name(func_idx) }
    #[inline] pub fn resolved_expr_cache_get(&self, id: ExprId) -> Option<&ValueType> { self.resolved_expr_cache.get(id.val()).and_then(|v| v.as_ref()) }

    /// Defining files this analysis harvested a deferred cross-file type from
    /// (return / created-global / `@class` field / constructor type-arg). The LSP
    /// treats each as a reverse dependency edge: an edit to one of these files that
    /// the coarse scan can't see (no workspace rebuild) still re-analyzes this
    /// document. See `Ir::deferred_dep_files`.
    #[inline] pub fn deferred_dep_files(&self) -> &crate::collections::HashSet<std::path::PathBuf> { &self.ir.deferred_dep_files }

    pub fn is_meta(&self) -> bool {
        self.is_meta
    }

    /// Reverse-inheritance map: each class table index keys the list of its
    /// direct subclass tables (local + external). Computed lazily on first
    /// access and cached for the lifetime of the `AnalysisResult`. Used by the
    /// overridable-method check in `diagnostics::is_expr_truthiness_uncertain`
    /// to walk only the transitive subclasses of a given base instead of
    /// scanning every class in the workspace.
    ///
    /// A class can appear in both `ir.classes` (when the current file re-imports
    /// it as a local namespace alias) and `ir.ext.classes` (the workspace pool),
    /// so we dedupe the per-parent lists to keep BFS iteration linear.
    pub fn direct_subclasses(&self) -> &HashMap<TableIndex, Vec<TableIndex>> {
        self.direct_subclasses_cache.get_or_init(|| {
            let mut seen: HashMap<TableIndex, HashSet<TableIndex>> = HashMap::default();
            let mut map: HashMap<TableIndex, Vec<TableIndex>> = HashMap::default();
            let local = self.ir.classes.values().copied();
            let external = self.ir.ext.classes.values().copied();
            for table_idx in local.chain(external) {
                for &parent_idx in &self.table(table_idx).parent_classes {
                    if seen.entry(parent_idx).or_default().insert(table_idx) {
                        map.entry(parent_idx).or_default().push(table_idx);
                    }
                }
            }
            map
        })
    }

    #[inline] pub fn resolve_constructor_func(&self, table_idx: TableIndex) -> Option<FunctionIndex> { self.ir.resolve_constructor_func(table_idx) }

    pub fn resolve_class_constraint(&self, constraint_str: &str) -> Option<ValueType> {
        let parsed = crate::annotations::parse_type(constraint_str);
        self.resolve_annotation_type_simple(&parsed)
    }

    fn resolve_annotation_type_simple(&self, at: &crate::annotations::AnnotationType) -> Option<ValueType> {
        self.ir.resolve_annotation_type_for_check(at, &[])
    }

    pub fn is_symbol_narrowed_at(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> bool {
        self.narrowing.is_symbol_narrowed_at(&self.ir.scopes, sym_idx, scope_idx, at_offset)
    }

    pub fn is_symbol_falsy_narrowed_at(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> bool {
        self.narrowing.is_symbol_falsy_narrowed_at(&self.ir.scopes, sym_idx, scope_idx, at_offset)
    }

    pub fn is_symbol_truthy_narrowed_at(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> bool {
        self.narrowing.is_symbol_truthy_narrowed_at(&self.ir.scopes, sym_idx, scope_idx, at_offset)
    }

    pub fn get_type_narrowing_at(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> Option<&ValueType> {
        self.narrowing.get_type_narrowing_at(&self.ir.scopes, sym_idx, scope_idx, at_offset)
    }

    pub fn get_type_filtering_at(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> Option<&ValueType> {
        self.narrowing.get_type_filtering_at(&self.ir.scopes, sym_idx, scope_idx, at_offset)
    }

    pub fn get_type_stripping_at(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> Option<&ValueType> {
        self.narrowing.get_type_stripping_at(&self.ir.scopes, sym_idx, scope_idx, at_offset)
    }

    pub fn get_field_type_narrowing_at(&self, sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex, at_offset: u32) -> Option<&ValueType> {
        self.narrowing.get_field_type_narrowing_at(&self.ir.scopes, sym_idx, chain, scope_idx, at_offset)
    }

    pub fn is_field_chain_narrowed_at(&self, sym_idx: SymbolIndex, fields: &[String], scope_idx: ScopeIndex, at_offset: u32) -> bool {
        self.narrowing.is_field_chain_narrowed_at(&self.ir.scopes, sym_idx, fields, scope_idx, at_offset)
    }

    pub fn is_narrowing_overridden_at(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex, at_offset: u32) -> bool {
        self.narrowing.is_narrowing_overridden_at(&self.ir.scopes, sym_idx, scope_idx, at_offset)
    }

    /// What nil guards prove about the value `expr` reads at `at_offset`. A guard
    /// on a symbol covers the symbol only (`if x then` proves nothing about
    /// `x.f`); a field read needs a guard on its exact chain.
    pub fn nil_guard_at(&self, expr: ExprId, scope_idx: ScopeIndex, at_offset: u32) -> NilGuard {
        match self.ir.narrow_target(expr) {
            Some(NarrowTarget::Symbol(sym_idx)) if !self.is_narrowing_overridden_at(sym_idx, scope_idx, at_offset) => {
                if self.is_symbol_falsy_narrowed_at(sym_idx, scope_idx, at_offset) {
                    NilGuard::Truthy
                } else if self.is_symbol_narrowed_at(sym_idx, scope_idx, at_offset) {
                    NilGuard::NonNil
                } else {
                    NilGuard::Unguarded
                }
            }
            Some(NarrowTarget::Field(sym_idx, chain)) if self.is_field_chain_narrowed_at(sym_idx, &chain, scope_idx, at_offset) => NilGuard::NonNil,
            _ => NilGuard::Unguarded,
        }
    }

    /// The flavors code at `offset` in `scope_idx` runs under: the innermost
    /// flavor guard in effect there, else `flavor::guard_base`.
    pub fn active_flavors_at(&self, scope_idx: ScopeIndex, offset: u32) -> u8 {
        self.scope_flavors.active_at(&self.ir.scopes, scope_idx, offset)
            .unwrap_or(crate::flavor::guard_base(self.project_flavors, self.addon_flavors))
    }

    /// `active_flavors_at` for one expression at `offset`: the mask of an
    /// enclosing guarded `and` chain when it sits in one
    /// (`Ir::and_guarded_flavor_exprs`), else the scope's.
    pub fn active_flavors_for_expr(&self, expr: ExprId, scope_idx: ScopeIndex, offset: u32) -> u8 {
        self.ir.and_guarded_flavor_exprs.get(&expr).copied()
            .unwrap_or_else(|| self.active_flavors_at(scope_idx, offset))
    }

    /// Whether secret values apply to this file (the addon targets the retail
    /// client — retail or Forever — or declares no flavor). Otherwise `secret<T>`
    /// displays as plain `T` and no `secret-*` diagnostic fires.
    pub fn secrets_enabled(&self) -> bool {
        crate::flavor::guard_base(self.project_flavors, self.addon_flavors) & crate::flavor::SECRET_VALUE_FLAVORS != 0
    }

    /// The flavors the code at `offset` runs under: its scope's flavor guards,
    /// narrowed by any guarded `and` chain whose right operand contains it.
    pub fn active_flavors_at_offset(&self, offset: u32) -> u8 {
        let scoped = match self.scope_at_offset(offset) {
            Some(scope) => self.active_flavors_at(scope, offset),
            None => crate::flavor::guard_base(self.project_flavors, self.addon_flavors),
        };
        self.ir.and_guarded_flavor_ranges.iter()
            .filter(|&&(start, end, _)| (start..end).contains(&offset))
            .fold(scoped, |mask, &(_, _, chain_mask)| mask & chain_mask)
    }

    /// Whether the project declares `name` a global without a definition the
    /// analysis sees: config `globals.read`/`globals.write`, `.toc` `SavedVariables`,
    /// `_G` dynamic prefixes, XML-bound names, and `SLASH_*`/`BINDING_*` names
    /// when their toggles are on.
    pub fn is_allowed_global(&self, name: &str) -> bool {
        self.allowed_read_globals.contains(name)
            || self.allowed_write_globals.contains(name)
            || (self.allow_slash_commands && name.starts_with("SLASH_"))
            || (self.allow_binding_globals
                && (name.starts_with("BINDING_HEADER_") || name.starts_with("BINDING_NAME_")))
    }

    pub fn suppress_inject_field_on_g(&self, class_name: &str, field_name: &str, scope_idx: ScopeIndex) -> bool {
        if class_name != "_G" { return false; }
        if self.is_allowed_global(field_name) { return true; }
        self.ir.get_symbol(&SymbolIdentifier::Name(field_name.to_string()), scope_idx).is_some()
    }

}

/// Pending refinement of a single synthesized return-only overload slot.
/// Placeholder `ValueType::Any` is emitted at build time for non-literal
/// return positions; at resolve time, each still-unresolved `candidate` is
/// retried and — once it resolves — its type is folded into `resolved` and
/// the candidate is dropped. The slot is updated every time `resolved` grows,
/// so a candidate that never resolves (e.g. an unannotated extern with no
/// inferable return) doesn't block the contributions of its siblings.
#[derive(Debug, Clone)]
pub struct SynthOverloadRefinement {
    pub function_idx: FunctionIndex,
    pub overload_idx: usize,
    pub ret_pos: usize,
    /// Candidate ExprIds not yet resolved. Drained as they resolve.
    pub candidates: Vec<ExprId>,
    /// Already-resolved types (deduped), carried across fixpoint iterations.
    pub resolved: Vec<ValueType>,
}

/// A write landed on this file's view of the external class `class` through a
/// value that may hold one object of it (`Analysis::overlay_object_writes`).
pub struct OverlayObjectWrite {
    /// The value written.
    pub expr: ExprId,
    pub receiver: WriteReceiver,
    pub class: TableIndex,
    pub field: String,
    /// The written field's name chain (`b.text`), when known.
    pub ident: Option<(u32, u32)>,
}

/// What an [`OverlayObjectWrite`] writes through.
pub enum WriteReceiver {
    /// A local, at its version current at the write (`b.text = v`).
    Local(SymbolIndex, usize),
    /// A field of a table (`M.title.text = v`: `M`'s `title`).
    Field(TableIndex, String),
}

// ── Main struct ──────────────────────────────────────────────────────────────

/// A call's arguments without a type whose parameters name generics of the callee, and
/// those generics.
#[derive(Default)]
struct UntypedGenericArgs {
    args: Vec<ExprId>,
    generics: Vec<String>,
}

/// What a file adds to a list its constructor started (`Analysis::added_elements`).
#[derive(Default, Clone)]
struct AddedElements {
    /// The values written in brackets.
    values: Vec<ExprId>,
    /// The calls passing the list, by (call, argument position).
    calls: Vec<(ExprId, usize)>,
}

pub struct Analysis<'a> {
    pub tree: &'a SyntaxTree,
    pub ir: Ir,
    pub deep_field_injections: Vec<DeepFieldInjection>,
    /// The coarse scan's anonymous sub-table of a constructor this file writes
    /// (`ns.T = { … }`) → the local constructor table. An entry the scan typed
    /// as a placeholder reads from the twin (see `note_constructor_twin`).
    pub ctor_twins: HashMap<TableIndex, TableIndex>,
    /// The scan's anonymous copy of each table a file-level write of this file
    /// assigns (a constructor, `ns.T = { … }`, or an exported local table,
    /// `ns.M = M`), with the value written: once the file is built, the
    /// functions defined on it since are laid over the copy too
    /// (`overlay_written_functions`).
    pub ctor_overlays: Vec<(TableIndex, ExprId)>,
    pub deferred_field_assignments: Vec<FieldWrite>,
    /// The writes landed on this file's view of an external class through a value
    /// that may hold one object of it — a local (`b.text = v`) or a field
    /// (`M.title.text = v`) — which `split_shared_instance_fields` gives each
    /// object its own view of.
    pub overlay_object_writes: Vec<OverlayObjectWrite>,
    /// Field reads that waited on a write not typed yet: a scan placeholder's on a
    /// local the write reads (`Analysis::wait_on_local_write`), another's where the
    /// writes typed so far only reset the field. What is resolved through one stays
    /// pending and uncached, to take the write's type once it is typed.
    pub placeholder_waits: usize,
    /// `@narrows-arg` mixins applied to field targets (`Mixin(self.Child, M)`);
    /// resolved after the fixpoint by `resolve_deferred_field_mixins`.
    pub deferred_field_mixins: Vec<crate::types::DeferredFieldMixin>,
    // Metadata (written during build_ir, read during resolve+checks)
    pub defclass_vars: HashMap<String, TableIndex>,
    /// Type-narrowing facts from control-flow guards (see `NarrowingState`).
    pub narrowing: NarrowingState,
    pub type_of_aliases: HashMap<SymbolIndex, SymbolIndex>,
    /// Maps `local b = type(x) == "typename"` → (target_sym, type_name, is_positive).
    /// `is_positive` is true for `==`, false for `~=`.
    pub type_guard_aliases: HashMap<SymbolIndex, (SymbolIndex, String, bool)>,
    pub symbol_version_at: HashMap<u32, usize>, // token start offset → version_idx used at that point
    /// For each symbol, the SymbolRef sites (expression id + token offset) where it's referenced.
    /// Used by resolve-time narrowing to retroactively update `SymbolRef(_, _)` expressions
    /// and `symbol_version_at` entries whose scope lies within a newly-pushed narrowing
    /// version's scope subtree — so deferred narrowing propagates to pre-lowered references.
    pub sym_ref_sites: HashMap<SymbolIndex, Vec<(ExprId, u32)>>,
    pub referenced_symbols: HashSet<SymbolIndex>,
    pub functions_with_returns: HashSet<FunctionIndex>,
    /// Start offsets of the `@cast` comments applied so far: the scans before
    /// and after a statement can both reach one.
    pub applied_casts: HashSet<u32>,
    /// Dense cycle-detection bitmap for `resolve_expr`, indexed by `ExprId.val()`.
    /// Local expressions only (< EXT_BASE); external ones resolve via fast paths.
    pub resolving_exprs: Vec<bool>,
    pub resolve_depth: usize,
    pub resolve_work_count: usize,
    /// Dense cache for resolved expression types, indexed by `ExprId.val()`.
    /// Only caches local expressions (< EXT_BASE); external expressions resolve
    /// through fast paths (Literal, FunctionDef) and skip the cache.
    /// `None` = not yet cached; `Some(vt)` = cached resolved type.
    pub resolved_expr_cache: Vec<Option<ValueType>>,
    /// Set by `substitute_generics_deep` when a projection (returns<F>/params<F>)
    /// can't be resolved because the bound F's return type isn't available yet.
    /// Signals to the caller that the result is incomplete and should be retried.
    pub projection_deferred: bool,
    /// Memoizes the table index produced by `@builds-field` / `@built-name`
    /// operations at a given FunctionCall expression. Survives cache clears
    /// so that re-resolving the builder chain (after @built-name class
    /// discovery triggers a fixpoint restart) reuses the same tables
    /// instead of cloning fresh ones each iteration.
    pub builder_call_memo: HashMap<ExprId, TableIndex>,
    /// The built tables whose fields each built table took over: the one a
    /// `@builds-field` call added its field to, or those of the builders merged
    /// (`Analysis::earlier_built`).
    built_from: HashMap<TableIndex, Vec<TableIndex>>,
    /// The built tables that hold only some of the fields: of builders something else
    /// may have added to before what the file shows (`Analysis::builder_starts_here`), or
    /// given a field whose name isn't written out. A builder with no built table yet is
    /// here itself.
    partly_built: HashMap<TableIndex, PartlyBuilt>,
    /// The builder with the fields of all of several (`Analysis::merge_builders`), by
    /// their built tables.
    merged_builders: HashMap<Vec<TableIndex>, TableIndex>,
    /// Substituted type_args for generic function calls whose return annotation
    /// is `Parameterized("ClassName", [...])`. Populated during call resolution
    /// when generic inference succeeds. Consumed by `get_expr_type_args` to
    /// carry type arguments from a call's return to the assigned receiver, so
    /// that subsequent method calls on that receiver can re-substitute T.
    pub call_type_args: HashMap<ExprId, Vec<ValueType>>,
    /// The arguments that had no type yet when a call's generics were bound, where the
    /// parameter names a generic (keyed by func_expr): it has its constraint there, or
    /// nothing.
    untyped_generic_args: HashMap<ExprId, UntypedGenericArgs>,
    /// The calls resolved again once such an argument had a type
    /// (`Analysis::take_calls_of_typed_arguments`).
    retyped_argument_calls: HashSet<ExprId>,
    /// The expressions whose `call_type_args` come from the type they read
    /// (`Ir::split_instance`), not from a call's return.
    element_type_args: HashSet<ExprId>,
    /// Generic substitutions computed at each call site (keyed by func_expr).
    /// Used by `resolve_overload_narrow` to substitute implicit generics
    /// (pass-through param TypeVariables) during sibling narrowing.
    pub call_site_generic_subs: HashMap<ExprId, HashMap<String, ValueType>>,
    /// The call whose values a call's `returns<F>` stands for, by the outer call's callee
    /// expression (one per call site, shared by its return slots).
    projected_calls: HashMap<ExprId, resolve_call::ProjectedCall>,
    /// Cache of materialized field type args (Gap 1). Keyed by (enclosing
    /// table, field name); value is the resolved type-argument list.
    /// Populated lazily in `get_expr_type_args`'s FieldAccess branch so that
    /// repeated method calls on the same `@field foo X<fun(...)>` don't
    /// re-materialize a fresh `Function(Some(idx))` per call site. Transient
    /// (per-Analysis), not serialized — dies with IR rebuild.
    pub field_type_args_cache: HashMap<(TableIndex, String), Vec<ValueType>>,
    /// The type args of the reads a local was copied from, while
    /// `copied_version_type_args` works out one local's: `None` for a read being
    /// worked out, which may be read through the local (`node = node.next`), and for
    /// one whose args only such a read has (`copied_args_pending`).
    /// Without it, `node = c and node.left or node.right` a few times over would
    /// visit every path. Emptied after each local, as a read's args may refine.
    copied_read_args: HashMap<ExprId, Option<Vec<ValueType>>>,
    /// Set by `copied_version_type_args` when a local was copied only from reads
    /// still being worked out (`b = a.next`, asked for while working out `a = b.next`):
    /// it has no args to give yet, rather than none.
    copied_args_pending: bool,
    /// Class-level type-param substitutions (e.g. `T → string`) computed at each
    /// method call site, keyed by the method-name token's byte range. Carried to
    /// `AnalysisResult` so hover can show concrete bound types in the method
    /// signature instead of the bare class type variable.
    pub method_decl_subs: HashMap<(u32, u32), HashMap<String, ValueType>>,
    /// Multi-return sibling groups for return-only overload narrowing.
    /// Maps each symbol to the last group a statement assigned it in: the
    /// call's range and every (ret_index, SymbolIndex) it filled (including itself).
    pub multi_return_siblings: HashMap<SymbolIndex, MultiReturnGroup>,
    /// The last answer of each `and`/`or` chain guard collector (`narrowing::ChainPrefixCaches`).
    chain_prefixes: narrowing::ChainPrefixCaches,
    /// The `function a.b:m(...)` definitions in this file, found on first use:
    /// a call above a secret-guard wrapper runs before the build reaches it
    /// (`secret_narrowing.rs`).
    secret_wrapper_defs: std::cell::OnceCell<Vec<(Vec<String>, crate::ast::FunctionDefinition<'a>)>>,
    /// Deferred sibling narrowings for cross-file FieldAccess calls where the function
    /// can't be resolved at build time.
    /// Processed during the resolve fixpoint loop once the function type is available.
    pub deferred_sibling_narrowings: Vec<DeferredSiblingNarrowing>,
    /// Cached candidate set for pass-through overload propagation. Built once at
    /// the start of Phase 2 stall recovery; entries are removed as they gain
    /// overloads or are disqualified, avoiding a full function-list rescan.
    passthrough_candidates: Option<Vec<FunctionIndex>>,
    /// Calls receiving a local element-less table constructor as an argument:
    /// table → (call, argument position). Collected when the fixpoint starts,
    /// read by `call_element_writes`.
    table_call_args: HashMap<TableIndex, Vec<(ExprId, usize)>>,
    /// What's added later to the lists built with positional elements, which alone type
    /// them. Only the type args of an element are checked against it
    /// (`with_agreed_type_args`).
    added_elements: HashMap<TableIndex, AddedElements>,
    /// The functions written to fields (`view.onClick = function(row) end`).
    function_writes: Vec<declared_functions::FunctionWrite>,
    /// The type a function's `...` is declared to hold, by the function's scope.
    vararg_types: HashMap<ScopeIndex, ValueType>,
    /// [`Ir::foreign_filled_tables`], as the fixpoint starts.
    foreign_filled_tables: HashSet<TableIndex>,
    /// The (call, argument position) of each argument indexed in `table_call_args`.
    table_arg_calls: HashMap<ExprId, (ExprId, usize)>,
    /// The calls passing each table of `table_call_args` as an argument, which may fill
    /// it, read by `call_fills`.
    table_fill_calls: HashMap<TableIndex, Vec<(ExprId, usize)>>,
    /// `call_element_writes` per (call, argument position), kept once the call's
    /// callee and arguments have resolved.
    call_element_write_memo: HashMap<(ExprId, usize), Vec<ExprId>>,
    /// Set once the fixpoint has nothing left to try: reads that waited on
    /// element types or field writes that never resolved then take what they can
    /// (`Ir::unknown_element_tables`, a table's named fields, a field's resets).
    elements_settled: bool,
    /// Whether, since the expression cache was last cleared, a field read gave
    /// nothing because the writes typed so far only reset the field
    /// (`resolve_field_of`).
    reset_read_waited: bool,
    /// The keys and values of element writes that read the table they write into
    /// (`t[a] = t[b]`, `for _, v in ipairs(t) do t[v] = true end`), by that table.
    own_elements: HashSet<(TableIndex, ExprId)>,
    /// Set when a call's `table<K, V>` parameter can't bind `K` and `V` yet, the writes
    /// into its argument still to type it (`Analysis::awaits_elements`): the call waits.
    binding_awaits_elements: bool,
    /// The calls that waited on a variadic generic's argument with no type yet
    /// (`Mixin(f, M)` before `M` resolves), or on the field a `T[K]` they return
    /// names (`indexed_access_waits`), or on what the unannotated function a
    /// `returns<F>` stands for returns: the fixpoint and the deferred field
    /// writes go first, then they resolve again with `variadic_settled`, giving
    /// what never resolved `any`.
    variadic_waiting_calls: HashSet<ExprId>,
    /// Set by `indexed_access_type` when the type it gave isn't final.
    indexed_access_waits: bool,
    /// Set after the deferred field writes: a variadic generic's argument still
    /// untyped is `any` (`Mixin(f, mixin)` → `Frame & any`) rather than waiting.
    variadic_settled: bool,
    /// Deferred class-equality narrowings from `x == EXPR` / `x ~= EXPR` where EXPR
    /// can't be classified at build time. Each entry: (sym_idx, expr_id, scope_idx).
    /// Processed in resolve: if EXPR's type is a class table, narrow sym_idx to that class
    /// and propagate to multi-return siblings.
    pub deferred_class_eq_narrowings: Vec<(SymbolIndex, ExprId, ScopeIndex)>,
    /// Deferred event-param narrowings: (event_sym, string_literal, target_scope).
    /// Stored during build_ir when `event == "STRING"` is detected, processed during
    /// resolve after event_params has been propagated from overload contextual typing.
    pub deferred_event_narrowings: Vec<(SymbolIndex, String, ScopeIndex)>,
    /// For an inline callback typed by a `fun(event: E, ...params<E>)`, the index of
    /// the first argument past that signature's named ones: from there on the
    /// callback's named params, then its `...`, take the event's payload.
    pub event_payload_starts: HashMap<FunctionIndex, usize>,
    /// Groups of local variables that are always assigned together in if/elseif branches.
    /// When one is narrowed via nil guard, others should be narrowed too.
    pub correlated_locals: Vec<Vec<SymbolIndex>>,
    /// Implications established by early-return guards of the form
    /// `if A1 and ... and An and not B then return end`. Reaching past such a guard
    /// means its condition was false, i.e. `(A1 and ... and An) ⟹ B is non-nil`.
    /// Each entry: (antecedents, consequent, guard_scope). When every antecedent is
    /// later narrowed truthy within `guard_scope` or a descendant, the consequent is
    /// narrowed non-nil. Invalidated when any involved symbol is reassigned.
    pub guard_implications: Vec<(Vec<SymbolIndex>, SymbolIndex, ScopeIndex)>,
    /// Asymmetric narrowing: when the key symbol is narrowed non-nil, every derived
    /// symbol in the value list is also narrowed. Populated from `x = x or y`
    /// assignments — if `y` is known non-nil, `x` (just assigned `x or y`) is too.
    /// One-directional: narrowing `x` does NOT imply anything about `y`.
    pub or_coalesce_derivations: HashMap<SymbolIndex, Vec<SymbolIndex>>,
    /// The field-chain form of `or_coalesce_derivations`' `y = x and expr`:
    /// `y = t.f and expr`, so narrowing `y` narrows `t.f`. Each entry holds the
    /// chain's root symbol and its source names (`["t", "f"]`). Invalidated when
    /// `y` or the root is reassigned, or the chain (or a prefix) is written.
    pub and_field_derivations: HashMap<SymbolIndex, Vec<(SymbolIndex, Vec<String>)>>,
    /// Hoisted and-or sentinel: `assigned = (source and expr) or NUMBER_LITERAL`.
    /// When a NumCompare guard on the assigned variable excludes the literal value,
    /// the source variable is narrowed non-nil.
    /// Key: assigned_sym. Value: (source_sym, sentinel_f64).
    pub and_or_num_sentinel: HashMap<SymbolIndex, (SymbolIndex, f64)>,
    /// ExprIds lowered inside a conditionally-reached region of a function body —
    /// specifically the RHS of short-circuit `and`/`or`, and the body of
    /// if/elseif/else/while/repeat/for blocks. Used by backward param-type
    /// inference to downgrade baseline hints (which drive inference) to
    /// narrowing-only hints (which can only tighten an existing baseline) when
    /// the contributing expression may not execute on a given function call.
    /// Populated once during `build_ir` (an AST-level property) and read-only
    /// thereafter — no clearing between fixpoint iterations.
    pub conditionally_reached_exprs: HashSet<ExprId>,
    /// Symbols a plain `if not x then x = … end` (or `if x == nil then`) gives a
    /// default: a parameter defaulted so accepts nil, as one used `x or default`
    /// does (backward param-type inference).
    pub nil_defaulted_symbols: HashSet<SymbolIndex>,
    /// Conditions the code doesn't run on without, each with the value it must have:
    /// `assert`'s argument (true), and the condition of an `if` whose block ends in a
    /// `@noreturn` call (false).
    pub required_conditions: Vec<(ExprId, bool)>,
    /// Pending refinements for synthesized return-only overloads. Each entry
    /// points at one `overloads[overload_idx].returns[ret_pos]` slot that was
    /// emitted as `ValueType::Any` at build time because the return expression
    /// was not a literal. During resolve, the candidate expressions are
    /// resolved and their union replaces the placeholder. Entries are retained
    /// until every candidate resolves, and removed once the slot is refined.
    pub synth_return_overload_refinements: Vec<SynthOverloadRefinement>,
    // Tracks whether we are currently inside a function during build_ir (None = file scope)
    pub(super) current_func_id: Option<FunctionIndex>,
    // Whether the statement being built sits in a conditionally-executed block
    // (if/elseif/else, loop body), so a write in it may not be the one a later
    // read sees. Set per statement alongside `current_func_id`.
    pub(super) stmt_is_conditional: bool,
    // Set while resolving an annotation the file's author wrote, so a `{...}`
    // literal in it materializes as a declared shape (see `resolve_declared_annotation`)
    pub(super) declaring_shapes: bool,
    // Pending function bodies from inline function expressions (used during build_ir)
    pub(super) pending_blocks: Vec<(NodeId, ScopeIndex, Option<FunctionIndex>)>,
    // Build-time: the plain writes to each local, the names they write, and each
    // function body scope's function start (see `upvalues.rs`)
    pub(super) local_writes: HashMap<(u32, &'a str), upvalues::LocalWrites>,
    pub(super) local_written_names: HashSet<&'a str>,
    pub(super) function_starts: HashMap<ScopeIndex, u32>,
    // Build-time: per scope, the field chains written in a scope below it since
    // its own last write to them, each with the number (`field_writes_recorded`
    // when made) of the earliest such write; an if-chain merge carrying the writes
    // up settles them (`build_ir::process_pending_field_merges`)
    pub(super) unsettled_field_writes: HashMap<ScopeIndex, HashMap<NarrowTarget, usize>>,
    // Build-time: how many field writes `record_field_assignment_narrow` has recorded
    pub(super) field_writes_recorded: usize,
    // Config
    pub allowed_read_globals: AllowedGlobals,
    pub allowed_write_globals: AllowedGlobals,
    pub allow_slash_commands: bool,
    pub allow_binding_globals: bool,
    /// Declared target flavors for the project (see `crate::flavor`). Zero
    /// disables `wrong-flavor-api`; guards still narrow from `flavor::guard_base`.
    pub project_flavors: u8,
    /// The addon's full declared flavor breadth (see `AnalysisResult::addon_flavors`).
    pub addon_flavors: u8,
    /// Per-scope narrowings of the active flavor set. Scopes without one in
    /// effect inherit from their parent (walked at lookup time).
    pub scope_flavors: ScopeFlavors,
    /// Where the flavor narrowing being recorded takes effect when it narrows
    /// the guard's own scope: past the `if` of an early exit, or the `assert`.
    /// `None` while narrowing a branch, which takes effect at its condition.
    pub(super) flavor_exit_from: Option<u32>,
    /// Build-time: which variable/field flavor guards were inferred, so a later
    /// non-guard write can clear them.
    pub(super) inferred_flavor_guards: narrowing::InferredFlavorGuards,
    /// Build-time: the secret guards boolean variables currently hold, so a
    /// later truth test of one narrows as the guard call would.
    pub(super) stored_secret_guards: secret_narrowing::StoredSecretGuards,
    pub backward_param_types: bool,
    /// When true, functions without `@return` annotations whose return statements
    /// match a clear all-set-or-all-nil pattern get synthesized return-only
    /// overloads (so call sites get sibling narrowing). Off by default.
    pub correlated_return_overloads: bool,
    pub explicit_globals: HashSet<String>,
    pub implicit_protected_prefix: bool,
    /// Functions detected as inherited constructors (e.g. `__init` on a class
    /// that declares `@constructor __init`) but not explicitly `@constructor`.
    /// Used by post-resolution `constructor_return` diagnostic check.
    pub inherited_constructors: HashSet<FunctionIndex>,
    /// Maps function index → owning class name for methods defined with colon
    /// syntax on a `@class` table. Used by post-resolution `builds_field_not_self`
    /// and `return_self_class_name` checks.
    pub function_owner_class: HashMap<FunctionIndex, String>,
    pub is_meta: bool,
    /// Set when a safety limit is hit during resolution (iteration cap, table cap, depth cap).
    pub safety_limit_hit: Option<String>,
    /// Set while `finalize_any_branch_merges` runs: a branch merge then counts an
    /// `any` branch instead of skipping it.
    pub any_branches_settled: bool,
    /// Event-param narrowing: when an event param is narrowed to a string literal,
    /// per-position vararg types from the event payload are stored here.
    pub event_vararg_types: HashMap<ScopeIndex, Vec<ValueType>>,
    /// Functions whose `vararg_annotation` came from a user-written `@param ...`.
    /// Used to suppress redundant inlay hints (contextual propagation should show hints,
    /// but user annotations shouldn't be duplicated).
    pub vararg_user_annotated_fns: HashSet<FunctionIndex>,
    /// Named event-handler methods (registered by string name in a register-by-name
    /// call, e.g. `self:RegisterEvent("E", "OnE")`) mapped to the payload types
    /// projected onto their parameters and the positions of the params that were
    /// set. A method registered for two events with **differing** payloads is a
    /// conflict: its set params are reverted and it is recorded in
    /// `event_handler_method_conflicts`.
    pub event_handler_method_payloads: HashMap<FunctionIndex, (Vec<ValueType>, Vec<usize>)>,
    /// Named handler methods with conflicting payloads (see above) — left untyped.
    pub event_handler_method_conflicts: HashSet<FunctionIndex>,
    /// The params of each named handler method a registration typed (the leading
    /// signature params, `event`, and the payload ones), which a direct call of
    /// the method isn't checked against. A conflict reverts only the payload ones.
    pub event_handler_typed_params: HashMap<FunctionIndex, HashSet<usize>>,
    /// Cache of an event payload's resolved param types, keyed by
    /// `(event_type_name, event_name)`. Resolving `table<K,V>`/`T[]` payload
    /// param types materializes fresh `TableInfo` arena entries; caching keeps the
    /// same arena indices across fixpoint iterations so the by-value
    /// `claim_event_handler_method` idempotency check doesn't mistake a re-resolved
    /// payload for a conflicting one (and avoids per-iteration arena bloat).
    pub event_payload_type_cache: HashMap<(String, String), Vec<ValueType>>,
    /// While resolving an annotation declared in another file (an event payload's
    /// types), its names resolve against the workspace and stubs before this
    /// file's own classes and aliases.
    pub annotation_names_ext_first: bool,
    /// The parameterized aliases and map classes being instantiated, so a
    /// recursive one terminates.
    pub instantiations: crate::annotations::Instantiations,
}

/// Per-file analysis configuration bundling project-level settings.
pub struct AnalysisConfig {
    pub framexml_enabled: bool,
    pub allowed_read_globals: AllowedGlobals,
    pub allowed_write_globals: AllowedGlobals,
    pub allow_slash_commands: bool,
    pub allow_binding_globals: bool,
    pub project_flavors: u8,
    /// Addon's full declared flavor breadth (see `AnalysisResult::addon_flavors`).
    pub addon_flavors: u8,
    pub backward_param_types: bool,
    pub correlated_return_overloads: bool,
    pub implicit_protected_prefix: bool,
    /// Per-file addon namespace table override for multi-addon workspaces.
    /// When set, this file sees only its own addon's namespace table.
    pub addon_table_override: Option<TableIndex>,
    /// Addon folder name inferred from `.toc` file location or `addon_root` config.
    /// When set, the first file-level `...` vararg is typed as this string literal
    /// instead of plain `string`.
    pub addon_folder_name: Option<String>,
    /// The file's path, as the workspace scan records it: tells the writes the
    /// workspace registered for this file from other files' (`None`: unknown).
    pub file_path: Option<std::path::PathBuf>,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            framexml_enabled: true,
            allowed_read_globals: AllowedGlobals::default(),
            allowed_write_globals: AllowedGlobals::default(),
            allow_slash_commands: true,
            allow_binding_globals: true,
            project_flavors: 0,
            addon_flavors: 0,
            backward_param_types: true,
            correlated_return_overloads: true,
            implicit_protected_prefix: false,
            addon_table_override: None,
            addon_folder_name: None,
            file_path: None,
        }
    }
}

impl<'a> Analysis<'a> {
    /// Create a new Analysis from a pre-parsed tree.
    pub fn new_with_tree(
        tree: &'a SyntaxTree,
        pre_globals: Arc<PreResolvedGlobals>,
        config: AnalysisConfig,
    ) -> Analysis<'a> {
        crate::panics::inject("analysis", tree.source());
        let AnalysisConfig {
            framexml_enabled,
            allowed_read_globals,
            allowed_write_globals,
            allow_slash_commands,
            allow_binding_globals,
            project_flavors,
            addon_flavors,
            backward_param_types,
            correlated_return_overloads,
            implicit_protected_prefix,
            addon_table_override,
            addon_folder_name,
            file_path,
        } = config;

        // Compute _G table index from PreResolvedGlobals for field-to-global redirect
        let g_table_idx = pre_globals.scope0_symbols
            .get(&SymbolIdentifier::Name("_G".to_string()))
            .and_then(|&sym_idx| {
                let sym = pre_globals.sym(sym_idx);
                match sym.versions.last()?.resolved_type.as_ref()? {
                    ValueType::Table(Some(idx)) => Some(*idx),
                    _ => None,
                }
            });

        let classes = layered_map::LayeredMap::new(Arc::clone(&pre_globals), |e| &e.classes);
        let aliases = layered_map::LayeredMap::new(Arc::clone(&pre_globals), |e| &e.aliases);
        let alias_string_literals =
            layered_map::LayeredMap::new(Arc::clone(&pre_globals), |e| &e.alias_string_literals);
        let mut analysis = Analysis {
            tree,
            ir: Ir {
                framexml_enabled,
                ext: pre_globals,
                scopes: Vec::new(),
                symbols: Vec::new(),
                functions: Vec::new(),
                tables: Vec::new(),
                exprs: Vec::new(),
                block_scopes: Vec::new(),
                narrowing_only_versions: HashSet::default(),
                restored_versions: HashSet::default(),
                class_guard_filters: HashSet::default(),
                stub_global_writes: HashMap::default(),
                hidden_versions: None,
                classes,
                aliases,
                alias_string_literals,
                alias_fun_types: HashMap::default(),
                parameterized_aliases: HashMap::default(),
                parameterized_alias_constraints: HashMap::default(),
                tuple_form_aliases: HashMap::default(),
                string_literals: HashMap::default(),
                number_literals: HashMap::default(),
                boolean_literals: HashMap::default(),
                table_ranges: HashMap::default(),
                overlay_fields: HashMap::default(),
                nameless_built: HashMap::default(),
                bracket_key_fields: HashMap::default(),
                enum_call_tables: HashMap::default(),
                pending_enum_classes: HashMap::default(),
                bracket_index_sites: Vec::new(),
                bracket_table_sites: Vec::new(),
                element_write_sites: Vec::new(),
                binary_op_sites: Vec::new(),
                condition_sites: Vec::new(),
                unary_op_sites: Vec::new(),
                access_sites: Vec::new(),
                numeric_for_bound_sites: Vec::new(),
                unknown_cast_vars: Vec::new(),
                class_def_ranges: HashMap::default(),
                class_table_by_offset: HashMap::default(),
                class_def_symbols: HashMap::default(),
                omittable_functions: HashSet::default(),
                replaced_declarations: HashMap::default(),
                param_symbols: HashSet::default(),
                repeated_param_versions: HashMap::default(),
                inherited_params: HashMap::default(),
                local_decl_symbols: HashSet::default(),
                alias_def_ranges: HashMap::default(),
                next_creation_order: 0,
                g_table_idx,
                field_assignments: Vec::new(),
                sub_field_writes: Vec::new(),
                target_values: HashMap::default(),
                self_reads: HashSet::default(),
                write_root_versions: HashMap::default(),
                exported_tables: HashMap::default(),
                class_tables: HashMap::default(),
                class_stand_ins: HashMap::default(),
                stand_ins_settled: false,
                annotated_targets: HashMap::default(),
                field_write_targets: Vec::new(),
                call_objects: HashMap::default(),
                created_global_instances: HashMap::default(),
                instance_calls: HashMap::default(),
                bound_field_reads: HashMap::default(),
                bound_field_type_args: HashMap::default(),
                returned_class_args: HashMap::default(),
                narrowed_calls: HashMap::default(),
                narrowing_calls: HashMap::default(),
                narrowing_candidates: HashSet::default(),
                narrowed_fields: HashSet::default(),
                cast_fields: HashSet::default(),
                call_resolutions: HashMap::default(),
                unbound_access_calls: HashSet::default(),
                harvested_return_type_args: HashMap::default(),
                and_guarded_call_exprs: HashSet::default(),
                assigned_method_callees: HashMap::default(),
                and_guarded_flavor_exprs: HashMap::default(),
                and_guarded_flavor_ranges: Vec::new(),
                secret_context_regions: Vec::new(),
                function_body_scopes: HashSet::default(),
                and_guarded_nil_check_exprs: HashSet::default(),
                assign_nil_check_bases: Vec::new(),
                symbol_type_annotations: HashMap::default(),
                written_type_annotations: HashMap::default(),
                lateinit_symbols: HashSet::default(),
                upvalue_entries: HashMap::default(),
                upvalue_merges: HashSet::default(),
                local_redeclarations: HashSet::default(),
                write_keyed_tables: HashSet::default(),
                varargs_scope: HashMap::default(),
                declared_vararg_reads: HashSet::default(),
                event_type_display: HashMap::default(),
                addon_table_override,
                addon_ns_views: HashSet::default(),
                addon_folder_name,
                file_path,
                source_hash: crate::types::text_hash(tree.source()),
                expression_args: HashMap::default(),
                synthesized_overload_funcs: HashSet::default(),
                tc_expected_class: HashMap::default(),
                tc_arg_constructors: crate::collections::HashSet::default(),
                tc_intersection_constructors: crate::collections::HashSet::default(),
                ctor_merged_class: HashMap::default(),
                field_annotation_owner: HashMap::default(),
                ctor_placeholder_fields: crate::collections::HashSet::default(),
                pending_bracket_assigns: Vec::new(),
                deferred_element_writes: Vec::new(),
                element_tables: HashMap::default(),
                open_records: HashSet::default(),
                unknown_element_tables: HashSet::default(),
                reads_beyond_inferred_params: HashMap::default(),
                scanned_field_maps: HashSet::default(),
                overlay: HashMap::default(),
                symbol_overlay: HashMap::default(),
                call_fields_checked: HashSet::default(),
                class_fields_checked: HashSet::default(),
                signatures_checked: HashSet::default(),
                own_definitions: None,
                scan_field_takeovers: HashMap::default(),
                table_fields_checked: HashSet::default(),
                slot_fields_checked: HashSet::default(),
                built_fields_checked: HashSet::default(),
                harvest_refined_fields: HashSet::default(),
                carried_fields: HashSet::default(),
                class_peers: HashMap::default(),
                class_peers_with_nil: HashSet::default(),
                slot_others: HashMap::default(),
                class_slots: HashMap::default(),
                own_map_slots: HashMap::default(),
                own_map_kept: HashSet::default(),
                deferred_dep_files: crate::collections::HashSet::default(),
            },
            deep_field_injections: Vec::new(),
            ctor_twins: HashMap::default(),
            ctor_overlays: Vec::new(),
            deferred_field_assignments: Vec::new(),
            overlay_object_writes: Vec::new(),
            placeholder_waits: 0,
            deferred_field_mixins: Vec::new(),
            referenced_symbols: HashSet::default(),
            functions_with_returns: HashSet::default(),
            applied_casts: HashSet::default(),
            resolving_exprs: Vec::new(),
            resolve_depth: 0,
            resolve_work_count: 0,
            resolved_expr_cache: Vec::new(),
            projection_deferred: false,
            builder_call_memo: HashMap::default(),
            built_from: HashMap::default(),
            partly_built: HashMap::default(),
            merged_builders: HashMap::default(),
            call_type_args: HashMap::default(),
            untyped_generic_args: HashMap::default(),
            retyped_argument_calls: HashSet::default(),
            element_type_args: HashSet::default(),
            call_site_generic_subs: HashMap::default(),
            projected_calls: HashMap::default(),
            field_type_args_cache: HashMap::default(),
            copied_read_args: HashMap::default(),
            copied_args_pending: false,
            method_decl_subs: HashMap::default(),
            multi_return_siblings: HashMap::default(),
            chain_prefixes: narrowing::ChainPrefixCaches::default(),
            secret_wrapper_defs: std::cell::OnceCell::new(),
            deferred_sibling_narrowings: Vec::new(),
            passthrough_candidates: None,
            table_call_args: HashMap::default(),
            added_elements: HashMap::default(),
            function_writes: Vec::new(),
            vararg_types: HashMap::default(),
            foreign_filled_tables: HashSet::default(),
            table_arg_calls: HashMap::default(),
            table_fill_calls: HashMap::default(),
            call_element_write_memo: HashMap::default(),
            elements_settled: false,
            reset_read_waited: false,
            own_elements: HashSet::default(),
            binding_awaits_elements: false,
            variadic_waiting_calls: HashSet::default(),
            indexed_access_waits: false,
            variadic_settled: false,
            deferred_class_eq_narrowings: Vec::new(),
            deferred_event_narrowings: Vec::new(),
            correlated_locals: Vec::new(),
            guard_implications: Vec::new(),
            or_coalesce_derivations: HashMap::default(),
            and_field_derivations: HashMap::default(),
            and_or_num_sentinel: HashMap::default(),
            conditionally_reached_exprs: HashSet::default(),
            nil_defaulted_symbols: HashSet::default(),
            required_conditions: Vec::new(),
            synth_return_overload_refinements: Vec::new(),
            defclass_vars: HashMap::default(),
            narrowing: NarrowingState::default(),
            type_of_aliases: HashMap::default(),
            type_guard_aliases: HashMap::default(),
            symbol_version_at: HashMap::default(),
            sym_ref_sites: HashMap::default(),
            current_func_id: None,
            stmt_is_conditional: false,
            declaring_shapes: false,
            pending_blocks: Vec::new(),
            local_writes: HashMap::default(),
            local_written_names: HashSet::default(),
            function_starts: HashMap::default(),
            unsettled_field_writes: HashMap::default(),
            field_writes_recorded: 0,
            allowed_read_globals,
            allowed_write_globals,
            allow_slash_commands,
            allow_binding_globals,
            project_flavors,
            addon_flavors,
            scope_flavors: ScopeFlavors::default(),
            flavor_exit_from: None,
            inferred_flavor_guards: Default::default(),
            stored_secret_guards: Default::default(),
            backward_param_types,
            correlated_return_overloads,
            explicit_globals: HashSet::default(),
            implicit_protected_prefix,
            inherited_constructors: HashSet::default(),
            function_owner_class: HashMap::default(),
            is_meta: false,
            safety_limit_hit: None,
            any_branches_settled: false,
            event_vararg_types: HashMap::default(),
            event_payload_starts: HashMap::default(),
            vararg_user_annotated_fns: HashSet::default(),
            event_handler_method_payloads: HashMap::default(),
            event_handler_method_conflicts: HashSet::default(),
            event_handler_typed_params: HashMap::default(),
            event_payload_type_cache: HashMap::default(),
            annotation_names_ext_first: false,
            instantiations: Default::default(),
        };
        // The file's root scope is scope 0. Create it before prescan, which
        // materializes annotation `fun(...)` types into functions with scopes.
        analysis.ir.insert_scope(None);
        analysis.prescan_classes_and_aliases();
        analysis.prescan_defclass_calls();
        analysis.build_ir();
        analysis.make_nil_tested_inherited_params_optional();
        analysis.type_scanned_fields_by_own_writes();
        analysis.mark_harvested_field_maps();
        analysis.share_duplicate_class_fields();
        analysis.ir.index_function_body_scopes();
        analysis.mark_external_mixins_open();
        analysis.inject_preresolved();
        analysis
    }

    /// Get the root SyntaxNode for tree traversal.
    pub fn root(&self) -> SyntaxNode<'a> {
        SyntaxNode::new_root(self.tree)
    }

    // ── Delegators for two-tier lookups (zero call-site changes needed) ──────

    #[inline] pub fn sym(&self, idx: SymbolIndex) -> &Symbol { self.ir.sym(idx) }
    #[inline] pub fn func(&self, idx: FunctionIndex) -> &Function { self.ir.func(idx) }
    #[inline] pub fn expr(&self, idx: ExprId) -> &Expr { self.ir.expr(idx) }
    #[inline] pub fn table(&self, idx: TableIndex) -> &TableInfo { self.ir.table(idx) }
    #[inline] pub fn type_contains_type_variable_deep(&self, vt: &ValueType) -> bool { self.ir.type_contains_type_variable_deep(vt) }
    #[inline] pub fn get_symbol(&self, id: &SymbolIdentifier, scope_idx: ScopeIndex) -> Option<SymbolIndex> { self.ir.get_symbol(id, scope_idx) }
    #[inline] pub fn get_field(&self, table_idx: TableIndex, field_name: &str) -> Option<&FieldInfo> { self.ir.get_field(table_idx, field_name) }

    // ── Forwarding stubs for methods now living on AnalysisResult ────────────
    // These are called by resolve.rs, resolve_call.rs, build_ir.rs, and narrowing.rs
    // during the mutable Analysis phase.

    pub(super) fn is_table_subtype(&self, actual: &ValueType, expected: &ValueType) -> bool {
        is_table_subtype_impl(&self.ir, &self.resolved_expr_cache[..], actual, expected)
    }

    pub(super) fn type_involves_type_variable(&self, vt: &ValueType) -> bool {
        type_involves_type_variable_impl(&self.ir, vt)
    }

    pub(super) fn class_has_field(&self, table_idx: TableIndex, field_name: &str) -> bool {
        class_has_field_impl(&self.ir, table_idx, field_name)
    }

    /// [`AnalysisResult::block_always_exits`] for a block about to be lowered
    /// (an `if` branch is checked before its body is) that runs in `scope`: a
    /// call leaves it when every function the call may run is `@noreturn`.
    pub(super) fn block_always_exits(&self, block: &Block, scope: ScopeIndex) -> bool {
        self.block_always_exits_in(block, block.syntax(), scope)
    }

    /// [`Self::block_always_exits`] for a block inside `region`, the code not
    /// lowered yet. `scope` doesn't hold the locals `region` declares, so a
    /// call whose name one of them declares before it isn't taken to leave.
    pub(super) fn block_always_exits_in(&self, block: &Block, region: SyntaxNode, scope: ScopeIndex) -> bool {
        AnalysisResult::block_always_exits(block, &|call| {
            self.call_never_returns(call, scope) && !call.identifier()
                .and_then(|ident| ident.names().into_iter().next())
                .is_none_or(|root| declares_local_before(region, &root, call.syntax().text_range().start()))
        })
    }

    /// [`Self::block_always_exits`] for a block already lowered: each call is
    /// looked up in the scope it runs in.
    pub(super) fn lowered_block_always_exits(&self, block: &Block) -> bool {
        AnalysisResult::block_always_exits(block, &|call| {
            self.ir.scope_at_offset(call.syntax().text_range().start())
                .is_some_and(|scope| self.call_never_returns(call, scope))
        })
    }

    /// Whether every function `call`, looked up from `scope`, may run is
    /// `@noreturn` (and it runs one).
    fn call_never_returns(&self, call: &crate::ast::FunctionCall, scope: ScopeIndex) -> bool {
        let callees = self.callees(call, scope);
        !callees.is_empty() && callees.iter().all(|&func| self.func(func).noreturn)
    }

    pub fn dump(&self) {
        println!("Symbols:");
        for symbol in self.ir.symbols.iter() {
            println!("    {:?} (scope_idx: {:?}):", &symbol.id, &symbol.scope_idx);
            for version in &symbol.versions {
                println!("        def: {:?}, source: {:?}, resolved: {:?}",
                    version.def_node, version.type_source, version.resolved_type);
            }
        }
        println!("Functions:");
        for (i, func) in self.ir.functions.iter().enumerate() {
            println!("    [{}] {:?}", i, func);
        }
        println!("Tables:");
        for (i, table) in self.ir.tables.iter().enumerate() {
            let class_label = table.class_name.as_deref().unwrap_or("");
            println!("    [{}] {} fields: {:?}", i, class_label, table.fields.keys().collect::<Vec<_>>());
        }
        if !self.ir.classes.is_empty() {
            println!("Classes:");
            for (name, table_idx) in self.ir.classes.iter() {
                println!("    {} -> table[{}]", name, table_idx);
            }
        }
        if !self.ir.aliases.is_empty() {
            println!("Aliases:");
            for (name, vt) in self.ir.aliases.iter() {
                println!("    {} -> {:?}", name, vt);
            }
        }
    }

    pub fn is_symbol_narrowed(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        self.narrowing.is_symbol_narrowed(&self.ir.scopes, sym_idx, scope_idx)
    }

    pub fn is_symbol_falsy_narrowed(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        self.narrowing.is_symbol_falsy_narrowed(&self.ir.scopes, sym_idx, scope_idx)
    }

    pub fn is_symbol_truthy_narrowed(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        self.narrowing.is_symbol_truthy_narrowed(&self.ir.scopes, sym_idx, scope_idx)
    }

    pub fn get_type_narrowing(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> Option<&ValueType> {
        self.narrowing.get_type_narrowing(&self.ir.scopes, sym_idx, scope_idx)
    }

    pub fn get_field_type_narrowing(&self, sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex) -> Option<&ValueType> {
        self.narrowing.get_field_type_narrowing(&self.ir.scopes, sym_idx, chain, scope_idx)
    }

    pub fn get_field_type_stripping(&self, sym_idx: SymbolIndex, chain: &[String], scope_idx: ScopeIndex) -> Option<&ValueType> {
        self.narrowing.get_field_type_stripping(&self.ir.scopes, sym_idx, chain, scope_idx)
    }

    pub fn get_type_filtering(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> Option<&ValueType> {
        self.narrowing.get_type_filtering(&self.ir.scopes, sym_idx, scope_idx)
    }

    pub fn is_narrowing_overridden(&self, sym_idx: SymbolIndex, scope_idx: ScopeIndex) -> bool {
        self.narrowing.is_narrowing_overridden(&self.ir.scopes, sym_idx, scope_idx)
    }

    pub fn is_field_chain_narrowed(&self, sym_idx: SymbolIndex, fields: &[String], scope_idx: ScopeIndex) -> bool {
        self.narrowing.is_field_chain_narrowed(&self.ir.scopes, sym_idx, fields, scope_idx)
    }

    pub fn is_field_falsy_narrowed(&self, sym_idx: SymbolIndex, fields: &[String], scope_idx: ScopeIndex) -> bool {
        self.narrowing.is_field_falsy_narrowed(&self.ir.scopes, sym_idx, fields, scope_idx)
    }

    pub fn get_field_assignment_narrow_rhs(&self, sym_idx: SymbolIndex, fields: &[String], scope_idx: ScopeIndex) -> Option<crate::types::ExprId> {
        self.narrowing.get_field_assignment_narrow_rhs(&self.ir.scopes, sym_idx, fields, scope_idx)
    }

    /// Look up the active flavor mask at `scope_idx` by walking ancestor
    /// scopes for the first explicit override; falls back to
    /// `flavor::guard_base` (declared flavors, else the `.toc` breadth, else
    /// `IMPLICIT_FLAVORS`, every flavor but Forever).
    pub fn active_flavors_at(&self, scope_idx: ScopeIndex, offset: u32) -> u8 {
        self.scope_flavors.active_at(&self.ir.scopes, scope_idx, offset)
            .unwrap_or(crate::flavor::guard_base(self.project_flavors, self.addon_flavors))
    }

    /// Narrow the active flavor set in `scope_idx` from offset `from` on to the
    /// intersection of `new_mask` with whatever is already active there. Used by
    /// flavor guards; the guards applied to one scope (an `and` chain's
    /// operands, successive early exits) compose.
    pub fn narrow_scope_flavors(&mut self, scope_idx: ScopeIndex, from: u32, new_mask: u8) {
        let effective = self.active_flavors_at(scope_idx, from) & new_mask;
        self.scope_flavors.insert(scope_idx, from, effective);
    }

    /// Remove `exclude_mask` from the active flavor set in `scope_idx` from
    /// offset `from` on — used for else-branches of flavor comparisons and
    /// early exits.
    pub fn exclude_scope_flavors(&mut self, scope_idx: ScopeIndex, from: u32, exclude_mask: u8) {
        let effective = self.active_flavors_at(scope_idx, from) & !exclude_mask;
        self.scope_flavors.insert(scope_idx, from, effective);
    }

    pub fn into_result(self) -> AnalysisResult {
        AnalysisResult {
            ir: self.ir,
            is_meta: self.is_meta,
            symbol_version_at: self.symbol_version_at,
            resolved_expr_cache: self.resolved_expr_cache,
            narrowing: self.narrowing,
            call_type_args: self.call_type_args,
            field_type_args_cache: self.field_type_args_cache,
            method_decl_subs: self.method_decl_subs,
            referenced_symbols: self.referenced_symbols,
            inherited_constructors: self.inherited_constructors,
            partly_built: self.partly_built,
            function_owner_class: self.function_owner_class,
            allowed_read_globals: self.allowed_read_globals,
            allowed_write_globals: self.allowed_write_globals,
            allow_slash_commands: self.allow_slash_commands,
            allow_binding_globals: self.allow_binding_globals,
            defclass_vars: self.defclass_vars,
            safety_limit_hit: self.safety_limit_hit,
            explicit_globals: self.explicit_globals,
            scope_flavors: self.scope_flavors,
            project_flavors: self.project_flavors,
            addon_flavors: self.addon_flavors,
            event_vararg_types: self.event_vararg_types,
            vararg_user_annotated_fns: self.vararg_user_annotated_fns,
            event_handler_methods: self.event_handler_method_payloads.keys().copied().collect(),
            plugin_diag_codes: Vec::new(),
            direct_subclasses_cache: OnceLock::new(),
        }
    }
}

// ── Free functions shared by Analysis and AnalysisResult ──────────────────────
// These implement the core logic for subtype checking, type-variable detection,
// and class field lookup. Both `Analysis` (mutable phase) and `AnalysisResult`
// (immutable diagnostic/query phase) delegate to these.

pub fn type_involves_type_variable_impl(ir: &Ir, vt: &ValueType) -> bool {
    match vt {
        ValueType::TypeVariable(_) => true,
        ValueType::Table(Some(idx)) => {
            let table = ir.table(*idx);
            table.value_type.as_ref().is_some_and(|v| type_involves_type_variable_impl(ir, v))
                || table.key_type.as_ref().is_some_and(|k| type_involves_type_variable_impl(ir, k))
        }
        ValueType::Function(Some(idx)) => {
            let func = ir.func(*idx);
            func.return_annotations.iter().any(|r| type_involves_type_variable_impl(ir, r))
                || func.args.iter().any(|&sym_idx| {
                    ir.sym(sym_idx).versions.last()
                        .and_then(|v| v.resolved_type.as_ref())
                        .is_some_and(|t| type_involves_type_variable_impl(ir, t))
                })
                || func.overloads.iter().any(|o| {
                    o.params.iter().any(|p| p.typ.as_ref().is_some_and(|t| type_involves_type_variable_impl(ir, t)))
                        || o.returns.iter().any(|r| type_involves_type_variable_impl(ir, r))
                })
        }
        ValueType::Union(types) => types.iter().any(|t| type_involves_type_variable_impl(ir, t)),
        _ => false,
    }
}

pub fn class_has_field_impl(ir: &Ir, table_idx: TableIndex, field_name: &str) -> bool {
    let mut to_check = vec![table_idx];
    let mut visited = crate::collections::HashSet::default();
    while let Some(idx) = to_check.pop() {
        if !visited.insert(idx) { continue; }
        let table = ir.table(idx);
        if table.fields.contains_key(field_name) { return true; }
        if let Some(bt) = table.built_table
            && ir.table(bt).fields.contains_key(field_name) { return true; }
        to_check.extend_from_slice(&table.parent_classes);
    }
    false
}

/// Extract the set of string literal names from a string-literal union key type.
/// Returns `Some(keys)` when every member of the key type is a string literal
/// (`String(Some(s))`), or when the key type itself is a single string literal.
/// Returns `None` if any member is a non-literal (e.g. bare `String(None)`).
fn extract_string_literal_keys(key_type: &ValueType) -> Option<HashSet<String>> {
    match key_type {
        ValueType::String(Some(s)) => {
            let mut set = HashSet::default();
            set.insert(s.clone());
            Some(set)
        }
        ValueType::Union(types) if !types.is_empty() => {
            let mut set = HashSet::default();
            for t in types {
                set.extend(extract_string_literal_keys(t)?);
            }
            Some(set)
        }
        ValueType::CaseInsensitive(inner) => extract_string_literal_keys(inner),
        _ => None,
    }
}

pub fn is_table_subtype_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    actual: &ValueType,
    expected: &ValueType,
) -> bool {
    if let Some(class) = actual.carried_class() {
        return is_table_subtype_impl(ir, resolved_expr_cache, &class, expected);
    }
    if let Some(class) = expected.carried_class() {
        return is_table_subtype_impl(ir, resolved_expr_cache, actual, &class);
    }
    match (actual, expected) {
        // Opaque aliases: different names are never assignable
        (ValueType::OpaqueAlias(a, _), ValueType::OpaqueAlias(b, _)) if a != b => false,
        // Unwrap opaques and delegate to inner type
        (ValueType::OpaqueAlias(_, inner), exp) => is_table_subtype_impl(ir, resolved_expr_cache, inner, exp),
        (act, ValueType::OpaqueAlias(_, inner)) => is_table_subtype_impl(ir, resolved_expr_cache, act, inner),
        // Secrecy is transparent to assignability (see `ValueType::is_assignable_to`).
        (ValueType::Secret(inner), exp) => is_table_subtype_impl(ir, resolved_expr_cache, inner, exp),
        (act, ValueType::Secret(inner)) => is_table_subtype_impl(ir, resolved_expr_cache, act, inner),
        // A literal the game reads without regard to case is the member it matches
        // (see `ValueType::is_assignable_to`).
        (act, ValueType::CaseInsensitive(inner)) => is_table_subtype_impl(ir, resolved_expr_cache, &act.fold_case_to(inner), inner),
        (ValueType::CaseInsensitive(inner), exp) => is_table_subtype_impl(ir, resolved_expr_cache, inner, exp),
        // Number enum <-> number: @enum types with numeric values are integers at runtime
        (ValueType::Table(Some(a)), ValueType::Number) if ir.table(*a).enum_kind == EnumKind::Number => true,
        (ValueType::Number, ValueType::Table(Some(b))) if ir.table(*b).enum_kind == EnumKind::Number => true,
        // NumberLiteral → number enum (annotation-sourced number literals, e.g. from
        // @type 0 or tuple-union cases).  Reverse direction (NumberEnum → NumberLiteral)
        // is already covered by NumberEnum → Number (above) + Number → NumberLiteral
        // (in is_assignable_to), so only this direction is needed here.
        (ValueType::NumberLiteral(_), ValueType::Table(Some(b))) if ir.table(*b).enum_kind == EnumKind::Number => true,
        // String enum <-> string: @enum types with string values are strings at runtime.
        // The enum-to-string direction keeps String(None) (only a generic string, not a
        // specific literal, may widen to "any string enum").
        // The string-to-enum direction uses String(_) to cover both String(None) (generic
        // string) and String(Some("literal")) (specific string literal from an @alias
        // expansion such as `MyAlias = "a" | "b"`).  This means any string literal is
        // accepted as a string enum value regardless of whether it is actually declared in
        // the enum — the LS does not perform member-value checking for string enums.
        // Known limitation: catching `"wrong_value" → StringEnum` mismatches would require
        // comparing the literal against the enum's declared field values.
        (ValueType::Table(Some(a)), ValueType::String(None)) if ir.table(*a).enum_kind == EnumKind::String => true,
        (ValueType::String(_), ValueType::Table(Some(b))) if ir.table(*b).enum_kind == EnumKind::String => true,
        (ValueType::Table(Some(a)), ValueType::Table(Some(b))) => {
            if ir.is_subclass_of(*a, *b) { return true; }
            let at = ir.table(*a);
            let bt = ir.table(*b);
            // Workspace-scan placeholder tables accept any table value.  These
            // arise when a function call return type couldn't be resolved during
            // cross-file scanning (e.g. variadic generics on CreateFromMixins).
            if bt.placeholder {
                return true;
            }
            // A `Derived = CreateFromMixins(Base)` open mixin is a dynamic
            // runtime-field-receiving instance — accept it wherever a table is
            // expected (e.g. `Base.Init(self)` passing the derived to the base's
            // inferred-self shape), mirroring the `undefined-field` permissiveness.
            if at.open_mixin {
                return true;
            }
            // Enum-like value-type compatibility: when the expected type is a class
            // with @field [string] V (directly or inherited), actual type V is
            // considered assignable. This is an intentional loosening for the common
            // enum pattern where @param x MyEnum accepts MyEnum.MEMBER (which
            // resolves to EnumValue). It also loosens container patterns like
            // @class Pool with @field [string] Widget — a Widget would be accepted
            // where a Pool is expected — but this is acceptable since the pattern
            // is almost exclusively used for enum-like types in practice.
            // Uses is_subclass_of (not recursive is_table_subtype_impl) to avoid
            // infinite recursion from circular value_type chains.
            if bt.class_name.is_some() {
                let vt = bt.value_type.as_ref().or_else(|| {
                    bt.parent_classes.iter()
                        .find_map(|&p| ir.table(p).value_type.as_ref())
                });
                if let Some(vt) = vt
                    && (actual.is_assignable_to(vt)
                        || matches!((actual, vt), (ValueType::Table(Some(a_idx)), ValueType::Table(Some(v_idx))) if ir.is_subclass_of(*a_idx, *v_idx)))
                {
                    return true;
                }
            }
            // A plain table literal structurally matches a `@class` when it
            // provides all the class's required fields (positional elements
            // providing `[N]` ones). An empty `{}` provides them when the class
            // has none.
            if at.class_name.is_none() && bt.class_name.is_some()
                && (!at.fields.is_empty() || !at.array_fields.is_empty()
                    || (at.key_type.is_none() && at.value_type.is_none())
                    || ir.write_keyed_tables.contains(a))
                && fields_structurally_match_impl(ir, resolved_expr_cache, *a, *b) {
                    return true;
                }
            // `table<string_literal_keys, V>` → @class structural match.
            // A dictionary annotated as `table<"r"|"g"|"b"|"a", number>` is
            // structurally assignable to a class whose required fields are all
            // covered by those literal key names and whose types are compatible
            // with the dictionary's value type.
            if at.class_name.is_none() && at.fields.is_empty() && bt.class_name.is_some()
                && let (Some(key_type), Some(val_type)) = (&at.key_type, &at.value_type)
                && let Some(keys) = extract_string_literal_keys(key_type)
            {
                let expected_fields = collect_class_fields_impl(ir, resolved_expr_cache, *b);
                let all_match = expected_fields.iter().all(|(field_name, field_type, lateinit)| {
                    if keys.contains(field_name.as_str()) {
                        val_type.is_assignable_to(field_type)
                            || is_table_subtype_impl(ir, resolved_expr_cache, val_type, field_type)
                    } else {
                        // A string-keyed dict is a data form, never a methods-bearing
                        // instance, so the class's methods are not required to be
                        // "covered" by the dict's keys — only its data fields.
                        *lateinit
                            || matches!(field_type, ValueType::Union(types) if types.contains(&ValueType::Nil))
                            || matches!(field_type, ValueType::Function(_) | ValueType::FunctionSig(_))
                    }
                });
                if all_match {
                    return true;
                }
            }
            if at.class_name.is_some() && bt.class_name.is_none()
                && let (Some(bk), Some(bv)) = (&bt.key_type, &bt.value_type)
            {
                if matches!(bk, ValueType::TypeVariable(_)) || matches!(bv, ValueType::TypeVariable(_)) {
                    return true;
                }
                let (ak, av) = if at.key_type.is_some() {
                    (at.key_type.clone(), at.value_type.clone())
                } else if !at.fields.is_empty() {
                    let field_types: Vec<ValueType> = at.fields.values()
                        .filter_map(|f| f.annotation.clone().or_else(|| {
                            match ir.expr(f.expr) {
                                Expr::Literal(vt) => Some(vt.clone()),
                                Expr::FunctionDef(idx) => Some(ValueType::Function(Some(*idx))),
                                Expr::TableConstructor(idx) => Some(ValueType::Table(Some(*idx))),
                                _ => resolved_expr_cache.get(f.expr.val()).and_then(|v| v.clone()),
                            }
                        }))
                        .collect();
                    (Some(ValueType::String(None)), Analysis::union_of(field_types))
                } else {
                    (None, None)
                };
                if let (Some(ak), Some(av)) = (&ak, &av) {
                    return (ak.is_assignable_to(bk) || is_table_subtype_impl(ir, resolved_expr_cache, ak, bk))
                        && (av.is_assignable_to(bv) || is_table_subtype_impl(ir, resolved_expr_cache, av, bv));
                }
            }
            // A class instance structurally matches an anonymous table shape
            // (`Frame & {obj: T}`) when it has each of the shape's fields — its own,
            // an ancestor's, or one this file writes onto it — with an assignable
            // type. An optional field may be absent.
            if at.class_name.is_some() && bt.class_name.is_none()
                && bt.key_type.is_none() && bt.value_type.is_none() && !bt.fields.is_empty()
                && class_matches_shape_impl(ir, resolved_expr_cache, *a, *b)
            {
                return true;
            }
            if at.class_name.is_none() && bt.class_name.is_none() {
                if bt.key_type.is_none() && bt.value_type.is_none()
                    && !bt.fields.values().any(|f| f.annotation_type_raw.is_some()) {
                    return true;
                }
                if at.key_type.is_none() && at.value_type.is_none()
                    && at.array_fields.is_empty()
                    && bt.key_type.is_some()
                {
                    return true;
                }
                let (ak, av) = if at.key_type.is_some() {
                    (at.key_type.clone(), at.value_type.clone())
                } else if !at.array_fields.is_empty() {
                    let mut types: Vec<ValueType> = Vec::new();
                    let mut resolved_count = 0usize;
                    for &field_expr in &at.array_fields {
                        let vt = match ir.expr(field_expr) {
                            Expr::Literal(vt) => Some(vt.clone()),
                            _ => resolved_expr_cache.get(field_expr.val())
                                .and_then(|v| v.clone()),
                        };
                        if let Some(vt) = vt {
                            resolved_count += 1;
                            if !types.contains(&vt) {
                                types.push(vt);
                            }
                        }
                    }
                    if resolved_count < at.array_fields.len() {
                        return true;
                    }
                    (Some(ValueType::Number), Analysis::union_of(types))
                } else {
                    (None, None)
                };
                if let (Some(ak), Some(av), Some(bk), Some(bv)) =
                    (&ak, &av, &bt.key_type, &bt.value_type)
                {
                    // A table this file fills, often for unrelated contents, holds some
                    // of what is written into it at a time.
                    if ir.write_keyed_tables.contains(a) {
                        let fits = |ty: &ValueType| ty.is_assignable_to(bv) || is_table_subtype_impl(ir, resolved_expr_cache, ty, bv);
                        return ir.key_kinds(ak).meets(ir.key_kinds(bk))
                            && match av {
                                ValueType::Union(members) => members.iter().any(fits),
                                held => fits(held),
                            };
                    }
                    return (ak.is_assignable_to(bk) || is_table_subtype_impl(ir, resolved_expr_cache, ak, bk))
                        && (av.is_assignable_to(bv) || is_table_subtype_impl(ir, resolved_expr_cache, av, bv));
                }
                if !bt.fields.is_empty()
                    && fields_structurally_match_impl(ir, resolved_expr_cache, *a, *b) {
                        return true;
                    }
            }
            false
        }
        // Union decomposition: String(_) and NumberLiteral(_) need this to reach the
        // String → StringEnum and NumberLiteral → NumberEnum rules (above) when the
        // expected type is a union like `MyEnum?` (Union(EnumTable, Nil)).
        (ValueType::Table(Some(_)) | ValueType::Number | ValueType::NumberLiteral(_) | ValueType::String(_), ValueType::Union(types)) => {
            types.iter().any(|t| is_table_subtype_impl(ir, resolved_expr_cache, actual, t))
        }
        (ValueType::Intersection(actuals), ValueType::Intersection(expecteds)) => {
            expecteds.iter().all(|e| actuals.iter().any(|a|
                a.is_assignable_to(e) || is_table_subtype_impl(ir, resolved_expr_cache, a, e)))
        }
        (ValueType::Intersection(types), expected) => {
            types.iter().any(|t| t.is_assignable_to(expected) || is_table_subtype_impl(ir, resolved_expr_cache, t, expected))
        }
        (actual, ValueType::Intersection(types)) => {
            types.iter().all(|t| actual.is_assignable_to(t) || is_table_subtype_impl(ir, resolved_expr_cache, actual, t))
        }
        (ValueType::Union(types), expected) => {
            // When the union contains both hash-map tables (non-number keys) and
            // array-compatible members, tolerate the hash-map members. In Lua,
            // hash entries and sequential entries coexist on the same table, so
            // `table<K,V>|T[]` passed as an array param is valid.
            let expected_is_array = matches!(expected, ValueType::Table(Some(idx)) if {
                let et = ir.table(*idx);
                et.key_type.as_ref() == Some(&ValueType::Number) || !et.array_fields.is_empty()
            });
            let has_array_compatible = expected_is_array && types.iter().any(|t|
                t.is_assignable_to(expected) || is_table_subtype_impl(ir, resolved_expr_cache, t, expected));
            types.iter().all(|t| {
                if t.is_assignable_to(expected) || is_table_subtype_impl(ir, resolved_expr_cache, t, expected) {
                    return true;
                }
                if has_array_compatible
                    && let ValueType::Table(Some(idx)) = t
                {
                    let tbl = ir.table(*idx);
                    if tbl.key_type.is_some()
                        && !matches!(tbl.key_type.as_ref(), Some(k) if k.is_assignable_to(&ValueType::Number))
                    {
                        return true;
                    }
                }
                false
            })
        }
        _ => false,
    }
}

pub fn fields_structurally_match_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    actual_idx: TableIndex,
    expected_idx: TableIndex,
) -> bool {
    check_fields_impl(ir, resolved_expr_cache, actual_idx, expected_idx).is_empty()
}

thread_local! {
    /// The [`class_matches_shape_impl`] checks running on this thread, by IR (the
    /// indices are per file).
    static SHAPE_CHECKS: std::cell::RefCell<HashSet<(*const Ir, TableIndex, TableIndex)>> =
        std::cell::RefCell::new(HashSet::default());
}

/// Removes its [`SHAPE_CHECKS`] entry on drop, including on unwind.
struct ShapeCheck((*const Ir, TableIndex, TableIndex));

impl Drop for ShapeCheck {
    fn drop(&mut self) {
        SHAPE_CHECKS.with(|checks| checks.borrow_mut().remove(&self.0));
    }
}

/// Whether instances of class `class_idx` have every field the anonymous shape
/// `shape_idx` declares (see `is_table_subtype_impl`).
fn class_matches_shape_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    class_idx: TableIndex,
    shape_idx: TableIndex,
) -> bool {
    // The fields' types can lead back to this same check (a class and a shape that
    // name each other): one already running holds, as for any recursive type.
    let key = (std::ptr::from_ref(ir), class_idx, shape_idx);
    if !SHAPE_CHECKS.with(|checks| checks.borrow_mut().insert(key)) {
        return true;
    }
    let _running = ShapeCheck(key);
    let resolve = |expr| queries::resolve_expr_type_impl(ir, resolved_expr_cache, expr, &mut HashSet::default(), 0);
    ir.table(shape_idx).fields.iter().all(|(name, expected)| {
        let Some(expected_type) = expected.annotation.clone().or_else(|| resolve(expected.expr)) else { return true };
        let optional = expected.lateinit || expected_type.contains_nil();
        let fits = |t: &ValueType| t.is_assignable_to(&expected_type)
            || is_table_subtype_impl(ir, resolved_expr_cache, t, &expected_type);
        match ir.get_field(class_idx, name) {
            Some(actual) => match &actual.annotation {
                Some(declared) => fits(declared),
                // A field this file writes (`frame.obj = widget`) holds whichever of
                // its values the instance was given, if any.
                None => optional || std::iter::once(actual.expr).chain(actual.extra_exprs.iter().copied())
                    .any(|e| resolve(e).is_none_or(|t| fits(&t))),
            },
            None => optional,
        }
    })
}

/// How far a table literal is from one member of a union it was checked against, for
/// choosing the member to describe, as `(fields off, wrong-typed fields)`, compared in
/// that order: the member fewest of the literal's fields miss or contradict, and of
/// those the one it gives fewer wrong types. A tagged union's discriminant counts like
/// any field — `{ type = "launcher", icon = "x" }` contradicts the `type: "data source"`
/// member and lacks its `text`, but only lacks the launcher's `OnClick` — and a member
/// the literal gives one wrong value still beats one whose fields it has none of.
pub fn mismatch_rank(details: &[StructuralMismatchDetail]) -> (usize, usize) {
    let wrong = details.iter().filter(|d| matches!(d, StructuralMismatchDetail::WrongType { .. })).count();
    (details.len(), wrong)
}

pub fn structural_mismatch_details_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    actual: &ValueType,
    expected: &ValueType,
) -> Option<Vec<StructuralMismatchDetail>> {
    let (actual_idx, expected_idx) = match (actual, expected) {
        (ValueType::Table(Some(a)), ValueType::Table(Some(b))) => (*a, *b),
        // Optional / multi-class unions (e.g. `Class?` = `Class | nil`): describe
        // the mismatch against the class member the literal best matches, mirroring
        // `missing_fields.rs::check_missing_fields_union`. This keeps the "missing
        // field" / "wrong type" suffix on type-mismatch messages for optional class
        // parameters, not just bare ones.
        (ValueType::Table(Some(a)), ValueType::Union(types)) => {
            let mut best: Option<Vec<StructuralMismatchDetail>> = None;
            for t in types {
                let ValueType::Table(Some(b)) = t else { continue };
                if ir.table(*a).class_name.is_some() || ir.table(*b).class_name.is_none() { continue; }
                let details = check_fields_impl(ir, resolved_expr_cache, *a, *b);
                // A fully-satisfied member means the literal is assignable to the
                // union — no mismatch to describe.
                if details.is_empty() { return None; }
                if best.as_ref().is_none_or(|d| mismatch_rank(&details) < mismatch_rank(d)) {
                    best = Some(details);
                }
            }
            return best;
        }
        // An intersection (`A & B`): the literal must satisfy each class member.
        (ValueType::Table(Some(a)), ValueType::Intersection(members)) => {
            if ir.table(*a).class_name.is_some() { return None; }
            let details: Vec<StructuralMismatchDetail> = members.iter()
                .filter_map(|m| match m {
                    ValueType::Table(Some(b)) if ir.table(*b).class_name.is_some() => Some(*b),
                    _ => None,
                })
                .flat_map(|b| check_fields_impl(ir, resolved_expr_cache, *a, b))
                .collect();
            return (!details.is_empty()).then_some(details);
        }
        _ => return None,
    };
    let at = ir.table(actual_idx);
    let bt = ir.table(expected_idx);
    if at.class_name.is_some() || bt.class_name.is_none() {
        return None;
    }
    let details = check_fields_impl(ir, resolved_expr_cache, actual_idx, expected_idx);
    if details.is_empty() { return None; }
    Some(details)
}

/// The literal type a source literal expression is checked as against `expected`.
/// String and number literals lower to the generic `string`/`number`, their value
/// kept in `string_literals`/`number_literals` (a constructor's bare booleans are
/// widened too, their value kept in `boolean_literals`), and the generic type
/// accepts every literal of its family. Where `expected` names literals of the
/// expression's family (`"a" | "b"`, `1 | 2 | 3`, `true`), the value is checked as
/// the literal it is — a number as the member it equals by value, as that member
/// is written (`1.0` and `0x1` are the member `1`), else as its own spelling.
/// `None` for any other expression or expected type, and for a number that can't
/// be read as one.
pub fn source_literal_type(ir: &Ir, mut expr: ExprId, expected: &ValueType) -> Option<ValueType> {
    while let Expr::Grouped(inner) = ir.expr(expr) { expr = *inner; }
    let literal_members = || {
        let mut members = Vec::new();
        expected_literal_members(expected, &mut members);
        members
    };
    if let Some(s) = ir.string_literals.get(&expr) {
        literal_members().iter().any(|m| matches!(m, ValueType::String(Some(_))))
            .then(|| ValueType::String(Some(s.clone())))
    } else if let Some(n) = ir.number_literals.get(&expr) {
        let members = literal_members();
        let mut numbers = members.iter()
            .filter_map(|m| match m { ValueType::NumberLiteral(s) => Some(s.as_str()), _ => None })
            .peekable();
        numbers.peek()?;
        let value = resolve::parse_num_literal_str(n)?;
        let mut equal = None;
        for member in numbers {
            if resolve::parse_num_literal_str(member)? == value { equal = equal.or(Some(member)); }
        }
        Some(ValueType::NumberLiteral(equal.unwrap_or(n).to_string()))
    } else if let Some(&b) = ir.boolean_literals.get(&expr) {
        literal_members().iter().any(|m| matches!(m, ValueType::Boolean(Some(_))))
            .then_some(ValueType::Boolean(Some(b)))
    } else {
        None
    }
}

/// The literal members of an expected type, through unions, intersections and
/// the wrappers a value's literal passes through (opaque aliases, secrecy, case).
fn expected_literal_members<'a>(vt: &'a ValueType, out: &mut Vec<&'a ValueType>) {
    match vt {
        ValueType::String(Some(_)) | ValueType::NumberLiteral(_) | ValueType::Boolean(Some(_)) => out.push(vt),
        ValueType::Union(types) | ValueType::Intersection(types) => {
            for t in types { expected_literal_members(t, out); }
        }
        ValueType::OpaqueAlias(_, inner) | ValueType::Secret(inner) | ValueType::CaseInsensitive(inner) => {
            expected_literal_members(inner, out);
        }
        _ => {}
    }
}

fn check_fields_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    actual_idx: TableIndex,
    expected_idx: TableIndex,
) -> Vec<StructuralMismatchDetail> {
    let expected_fields = collect_class_fields_impl(ir, resolved_expr_cache, expected_idx);
    let at = ir.table(actual_idx);
    let mut details = Vec::new();
    for (field_name, expected_type, lateinit) in &expected_fields {
        let is_optional = matches!(expected_type, ValueType::Union(types) if types.contains(&ValueType::Nil));
        // `None` => field absent; `Some(None)` => present but type unresolvable
        // (treated as OK); `Some(Some(t))` => present with a known type.
        match actual_field_type_impl(ir, resolved_expr_cache, at, field_name) {
            Some(Some(actual_type)) => {
                // Literal-precision refinement: when the expected field type names
                // literals and the actual field is a *bare* literal constructor
                // value, that value was widened to the generic type at lowering
                // (so structurally-identical constructors converge in inferred
                // unions). Recover the precise literal and compare it instead —
                // one outside the expected set is a genuine mismatch that the
                // widened generic type would hide. A field with an explicit
                // `---@type` is a deliberate assertion, honored by the generic path,
                // and one written again since (`{ level = 0 }`, then
                // `t.level = compute()`) no longer holds its constructor value.
                if let Some(actual_lit) = at.fields.get(field_name)
                    .filter(|f| f.annotation.is_none() && f.extra_exprs.is_empty())
                    .and_then(|f| source_literal_type(ir, f.expr, expected_type))
                {
                    if !actual_lit.is_assignable_to(expected_type)
                        && !is_table_subtype_impl(ir, resolved_expr_cache, &actual_lit, expected_type)
                    {
                        details.push(StructuralMismatchDetail::WrongType {
                            field: field_name.clone(),
                            expected: expected_type.clone(),
                            actual: actual_lit,
                        });
                    }
                } else if actual_type != ValueType::Nil
                    && !actual_type.is_assignable_to(expected_type)
                    && !is_table_subtype_impl(ir, resolved_expr_cache, &actual_type, expected_type)
                {
                    details.push(StructuralMismatchDetail::WrongType {
                        field: field_name.clone(),
                        expected: expected_type.clone(),
                        actual: actual_type,
                    });
                }
            }
            Some(None) => {}
            None => {
                if !is_optional && !lateinit && !may_hold_field(ir, resolved_expr_cache, actual_idx, field_name, expected_type) {
                    details.push(StructuralMismatchDetail::Missing { field: field_name.clone() });
                }
            }
        }
    }
    details
}

/// Whether table `idx` may hold a field `name` of type `expected` that isn't among its
/// fields: this file fills it under run-time keys (`copy[k] = v`) with values of which
/// one fits, or builds it empty as another table's element (`Ir::open_records`).
fn may_hold_field(ir: &Ir, resolved_expr_cache: &[Option<ValueType>], idx: TableIndex, name: &str, expected: &ValueType) -> bool {
    if ir.open_records.contains(&idx) {
        return true;
    }
    if name.starts_with('[') || !ir.write_keyed_tables.contains(&idx)
        || !ir.table(idx).key_type.as_ref().is_some_and(|key| ir.key_kinds(key).meets(KeyKinds::STRING))
    {
        return false;
    }
    let fits = |ty: &ValueType| ty.is_assignable_to(expected) || is_table_subtype_impl(ir, resolved_expr_cache, ty, expected);
    ir.element_under(idx, KeyKinds::STRING).is_some_and(|held| match &held {
        ValueType::Union(members) => members.iter().any(fits),
        held => fits(held),
    })
}

/// Resolve the type an actual table supplies for an expected field name.
///
/// Outer `None` means the field is absent; `Some(None)` means it is present but
/// its type couldn't be resolved (treated as a match); `Some(Some(t))` carries
/// the resolved type. First checks named fields, then — for integer-index
/// expected fields written as `[N]` (e.g. the `{ [1]: T }` table-literal form) —
/// falls back to the actual table's positional element, since in Lua `{ x }` is
/// `{ [1] = x }`.
fn actual_field_type_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    at: &crate::types::TableInfo,
    field_name: &str,
) -> Option<Option<ValueType>> {
    let expr_type = |expr_id: ExprId| -> Option<ValueType> {
        match ir.expr(expr_id) {
            Expr::Literal(vt) => Some(vt.clone()),
            Expr::FunctionDef(idx) => Some(ValueType::Function(Some(*idx))),
            Expr::TableConstructor(idx) => Some(ValueType::Table(Some(*idx))),
            _ => resolved_expr_cache.get(expr_id.val()).and_then(|v| v.clone()),
        }
    };
    if let Some(actual_field) = at.fields.get(field_name) {
        return Some(actual_field.annotation.clone().or_else(|| expr_type(actual_field.expr)));
    }
    // Integer-index expected field `[N]`: satisfy from the array's positional
    // element, or from a numeric-keyed map's value type.
    if let Some(n) = field_name.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n >= 1)
    {
        if let Some(&elem) = at.array_fields.get(n - 1) {
            return Some(expr_type(elem));
        }
        if at.value_type.is_some()
            && at.key_type.as_ref().is_none_or(|k| ValueType::Number.is_assignable_to(k))
        {
            return Some(at.value_type.clone());
        }
    }
    None
}

/// The type a read of a field takes after a write of `written` to it, where `declared`
/// is what the field's declaration leaves (`Expr::AssignNarrow`): the declaration, but
/// a bare `function` says nothing of the signature, which the function written gives.
fn declared_over_written(declared: ValueType, written: impl FnOnce() -> Option<ValueType>) -> ValueType {
    if !is_bare_function(&declared) {
        return declared;
    }
    written().filter(|ty| matches!(ty, ValueType::Function(Some(_)) | ValueType::FunctionSig(_))).unwrap_or(declared)
}

/// `function` or `function?`: a declared function of unknown signature.
fn is_bare_function(ty: &ValueType) -> bool {
    match ty {
        ValueType::Function(None) => true,
        ValueType::Union(members) => members.contains(&ValueType::Function(None))
            && members.iter().all(|m| matches!(m, ValueType::Function(None) | ValueType::Nil)),
        _ => false,
    }
}

pub enum StructuralMismatchDetail {
    Missing { field: String },
    WrongType { field: String, expected: ValueType, actual: ValueType },
}

/// The fields of class `table_idx`, its parents' included, each with its type and
/// whether a table literal may leave it out whatever its type (a lateinit field, an
/// [`Ir::omittable_functions`] one).
pub fn collect_class_fields_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    table_idx: TableIndex,
) -> Vec<(String, ValueType, bool)> {
    let mut result = Vec::new();
    let mut visited = HashSet::default();
    collect_class_fields_inner_impl(ir, resolved_expr_cache, table_idx, &mut result, &mut visited);
    result
}

fn collect_class_fields_inner_impl(
    ir: &Ir,
    resolved_expr_cache: &[Option<ValueType>],
    table_idx: TableIndex,
    result: &mut Vec<(String, ValueType, bool)>,
    visited: &mut HashSet<TableIndex>,
) {
    if !visited.insert(table_idx) { return; }
    let table = ir.table(table_idx);
    for &parent_idx in &table.parent_classes {
        ensure_sufficient_stack(|| collect_class_fields_inner_impl(ir, resolved_expr_cache, parent_idx, result, visited));
    }
    if let Some(bt_idx) = table.built_table {
        ensure_sufficient_stack(|| collect_class_fields_inner_impl(ir, resolved_expr_cache, bt_idx, result, visited));
    }
    for (name, field) in &table.fields {
        if name.starts_with("__") { continue; }
        let field_type = field.annotation.clone().or_else(|| {
            match ir.expr(field.expr) {
                Expr::Literal(vt) => Some(vt.clone()),
                Expr::FunctionDef(func_idx) => Some(ValueType::Function(Some(*func_idx))),
                Expr::TableConstructor(idx) => Some(ValueType::Table(Some(*idx))),
                _ => resolved_expr_cache.get(field.expr.val())
                    .and_then(|v| v.clone()),
            }
        });
        if let Some(ft) = field_type {
            // A function the class defines for a field its parent lets go unset.
            let fills_inherited = || field.annotation_type_raw.is_none()
                && field.annotation_text.is_none()
                && matches!(ft, ValueType::Function(_) | ValueType::FunctionSig(_))
                && result.iter().any(|(n, ty, omittable)| n == name && (*omittable || ty.contains_nil()));
            let omittable = field.lateinit
                || ir.omittable_functions.contains(&(table_idx, name.clone()))
                || fills_inherited();
            result.retain(|(n, _, _)| n != name);
            result.push((name.clone(), ft, omittable));
        }
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;

    fn analyze(src: &str) -> AnalysisResult {
        let tree = crate::syntax::parser::Parser::new(src).parse();
        let mut analysis = Analysis::new_with_tree(&tree, Arc::new(PreResolvedGlobals::empty()), AnalysisConfig::default());
        analysis.resolve_types();
        analysis.into_result()
    }

    /// The params/returns of a function materialized from a `fun(...)` type are not
    /// source symbols, so `check`'s type coverage doesn't count them.
    #[test]
    fn coverage_skips_synthesized_function_symbols() {
        let ar = analyze("---@type fun(a: any): any\nlocal f\nlocal n = 1\n");
        assert!(ar.local_functions().any(|(_, f)| f.def_node == DefNode::DUMMY && !f.args.is_empty()));
        let stats = ar.stats();
        assert_eq!((stats.symbols, stats.resolved_symbols), (2, 2));
    }

    /// `any?` is as unknown as `any` — the `unknown-*` diagnostics report it, so
    /// the coverage count must not treat it as resolved.
    #[test]
    fn coverage_counts_optional_any_as_unresolved() {
        let stats = analyze("---@type any?\nlocal maybe = nil\nlocal n = 1\n").stats();
        assert_eq!((stats.symbols, stats.resolved_symbols), (2, 1));
    }
}

#[cfg(test)]
mod block_comment_tests {
    use super::*;

    #[test]
    fn block_comment_inner_strips_matching_brackets() {
        assert_eq!(block_comment_inner("--[[@as Окно]]"), Some("@as Окно"));
        assert_eq!(block_comment_inner("--[==[@as 日本]==]"), Some("@as 日本"));
        assert_eq!(block_comment_inner("--[[]]"), Some(""));
        assert_eq!(block_comment_inner("--[=[]=]"), Some(""));
        assert_eq!(block_comment_inner("--[==[x]=]"), None);
        assert_eq!(block_comment_inner("--[[]"), None);
        assert_eq!(block_comment_inner("-- plain"), None);
    }

    /// An unterminated block comment runs to the end of the file, so it can end
    /// in a multi-byte character where the closing bracket would be.
    #[test]
    fn block_comment_inner_rejects_unterminated_comment_ending_mid_character() {
        assert_eq!(block_comment_inner("--[[@as any Ж]"), None);
        assert_eq!(block_comment_inner("--[[@as any 日]"), None);
        assert_eq!(block_comment_inner("--[=[@as any 𝔸]"), None);
        assert_eq!(block_comment_inner("--[[Ж"), None);
        assert_eq!(block_comment_inner("--[==[Ж]"), None);
    }

    /// The same comment in a file: the build reads `@as` casts from it, and hover
    /// reads the annotation word under the cursor from it. Both panicked.
    #[test]
    fn unterminated_as_cast_ending_in_multibyte_character_analyses() {
        let src = "local cast = 5 --[[@as any Ж]";
        let tree = crate::syntax::parser::Parser::new(src).parse();
        let mut analysis = Analysis::new_with_tree(&tree, Arc::new(PreResolvedGlobals::empty()), AnalysisConfig::default());
        analysis.resolve_types();
        let result = analysis.into_result();
        result.run_diagnostics(&tree);
        assert!(result.hover_at(&tree, src.find("any").unwrap() as u32).is_none());
    }
}

#[cfg(test)]
mod element_write_tests {
    use super::*;

    /// A lazy `t.f = t.f or {}` writes the list or record it falls back to;
    /// another value's `x or {}` holds what `x` does (saved data, say), so it
    /// doesn't type the field like a table this file builds.
    #[test]
    fn or_fallback_is_a_written_table_only_for_lazy_init() {
        let src = "local T = {}\n\
                   function T:Queue() self.queue = self.queue or {} end\n\
                   function T:Load(saved) self.options = saved.options or {} end\n";
        let tree = crate::syntax::parser::Parser::new(src).parse();
        let mut analysis = Analysis::new_with_tree(&tree, Arc::new(PreResolvedGlobals::empty()), AnalysisConfig::default());
        analysis.resolve_types();
        let result = analysis.into_result();
        let written = |field: &str| {
            let fa = result.ir.field_assignments.iter().find(|fa| fa.field_name == field).expect("field write");
            result.ir.writes_built_table(fa.actual_expr, fa.table_idx, field)
        };
        assert!(written("queue"));
        assert!(!written("options"));
    }
}

