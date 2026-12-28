use super::*;

/// What the stubs already say about one function, gathered by
/// `StubFunctionDocs::scan` from the `---` block preceding each definition.
#[derive(Default)]
struct StubFunctionDoc {
    /// Some definition already declares a `@return`, so no inferred override is emitted.
    has_return: bool,
    /// The first definition's block that carries an annotation tag. The inferred
    /// override replaces the definition wholesale, so this is re-emitted on it to
    /// keep the typed `@param`s, `@generic`s and description.
    doc_lines: Vec<String>,
}

/// Function-definition key shared by the stub scan and the inferred names:
/// `Table:Method` and `Table.Method` name the same field.
fn stub_function_key(name: &str) -> String {
    name.replace(':', ".")
}

/// What the stubs say about each function they define, keyed by `stub_function_key`.
pub(in crate::stub_gen) struct StubFunctionDocs(HashMap<String, StubFunctionDoc>);

impl StubFunctionDocs {
    /// Scan all `.lua` files under `dirs` for function definitions (`Name`,
    /// `Table.Field`, `Table:Method`) and record their preceding `---` blocks.
    /// Scanned before any `InferredReturns.lua` is written: a function that file
    /// types is still one the stubs leave without a `@return`.
    pub(in crate::stub_gen) fn scan(dirs: &[&Path]) -> Self {
        fn tag(line: &str) -> Option<&str> {
            crate::annotations::strip_line_annotation_prefix(line)?.split_whitespace().next()
        }
        let func_re = regex_lite::Regex::new(r"^function\s+([A-Za-z_]\w*(?:[.:][A-Za-z_]\w*)*)\s*\(").unwrap();
        let mut docs: HashMap<String, StubFunctionDoc> = HashMap::default();
        for dir in dirs {
            let mut lua_files = Vec::new();
            collect_lua_paths(dir, &mut lua_files);
            lua_files.sort();
            for path in &lua_files {
                let Ok(content) = std::fs::read_to_string(path) else { continue };
                let lines: Vec<&str> = content.lines().map(str::trim).collect();
                for (i, line) in lines.iter().enumerate() {
                    let Some(cap) = func_re.captures(line) else { continue };
                    let start = lines[..i].iter().rposition(|l| !l.starts_with("---")).map_or(0, |p| p + 1);
                    let block = &lines[start..i];
                    let doc = docs.entry(stub_function_key(&cap[1])).or_default();
                    doc.has_return |= block.iter().any(|l| tag(l) == Some("return"));
                    if doc.doc_lines.is_empty() && block.iter().any(|l| tag(l).is_some()) {
                        doc.doc_lines = block.iter().map(|l| l.to_string()).collect();
                    }
                }
            }
        }
        Self(docs)
    }

    fn get(&self, name: &str) -> Option<&StubFunctionDoc> {
        self.0.get(&stub_function_key(name))
    }
}


/// The synthesized generic type variables (`T1`, `T2`, …) a formatted inferred
/// type names: the analysis engine makes them of parameters a function returns
/// as passed or a returned call's generic binds (`Mixin(f, mixin); return f`).
/// The stub declares the ones a parameter of the function holds
/// (`InferredReturn::generics`); any other (a returned function's own,
/// `fun(_, k: T1): T1?`) would be an UNBINDABLE type variable resolving to
/// `never`/unknown at every use site (a leaked `fun(): T1?` iterator turning
/// `for i in it()` into `i: never`), so no inferred return is emitted for it.
pub(in crate::stub_gen) fn synthetic_generic_names(s: &str) -> impl Iterator<Item = &str> {
    // Split on identifier boundaries and keep each token that is `T` followed by
    // one-or-more digits and nothing else — matching `T1` / `T1?` / `Foo<T1>`
    // while rejecting `Table`, `T`, `T3D`, and `TT1`.
    s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| tok.strip_prefix('T').is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())))
}

/// Extract return types and parameter names from a resolved function.
/// Returns `None` if inference produced nothing useful (empty, all any/nil).
pub(in crate::stub_gen) fn extract_inferred_return(
    ar: &crate::analysis::AnalysisResult,
    func: &crate::types::Function,
    namespace: Option<&str>,
) -> Option<InferredReturn> {
    use crate::types::SymbolIdentifier;

    let return_types: Vec<String> = if !func.return_annotations.is_empty() {
        func.return_annotations.iter()
            .map(|vt| ar.format_type_depth(vt, 1))
            .collect()
    } else if let Some(class_name) =
        namespace.filter(|ns| ar.inferred_return_matches_class(func, ns))
    {
        // Static factory (`Namespace.Create*`) whose returned table is structurally
        // an instance of the `@class Namespace` — emit the nominal class name so a
        // `@param p Namespace` accepts the result, instead of an anonymous shape.
        vec![class_name.to_string()]
    } else {
        ar.format_inferred_returns(func, 1)
    };

    // `any & any` (a call combining types it couldn't resolve) says no more than `any`.
    let untyped = |t: &str| t.split(['&', '|']).map(str::trim).all(|m| matches!(m, "any" | "?" | "nil"));
    if return_types.is_empty() || return_types.iter().all(|t| untyped(t)) {
        return None;
    }

    // A synthesized generic (`T1`, …) the returns name is declared on the stub
    // with the parameter holding it, so calls bind it by their argument. One no
    // parameter of this function holds (a returned function's own) would be
    // unbindable: skip rather than ship a `never`-producing stub.
    let mut generics: Vec<(String, String)> = Vec::new();
    for name in return_types.iter().flat_map(|t| synthetic_generic_names(t)) {
        if generics.iter().any(|(g, _)| g == name) { continue; }
        if !func.generics.iter().any(|(g, _)| g == name) { return None; }
        let pos = (0..func.args.len()).find(|&i| {
            matches!(ar.ir.param_decl_type(func, i), Some(crate::types::ValueType::TypeVariable(n)) if n == name)
        })?;
        let SymbolIdentifier::Name(param) = &ar.ir.sym(func.args[pos]).id else { return None };
        generics.push((name.to_string(), param.clone()));
    }

    let mut params: Vec<String> = func.args.iter().filter_map(|&arg_idx| {
        if arg_idx.is_external() { return None; }
        Some(match &ar.ir.sym(arg_idx).id {
            SymbolIdentifier::Name(n) => n.clone(),
            _ => "_".to_string(),
        })
    }).collect();
    // `func.args` holds only the named parameters; a trailing `...` is tracked
    // separately on `is_vararg`. Re-append it so the emitted stub keeps the
    // vararg (e.g. `GenerateClosure(f, ...)`, `LinkUtil.FormatLink(t, d, ...)`,
    // `DataProviderMixin:Remove(...)`) — otherwise callers passing extra args
    // get a spurious `redundant-parameter`.
    if func.is_vararg {
        params.push("...".to_string());
    }

    let secret_unless = return_types.iter().any(|t| t.contains("secret<"))
        .then(|| returned_secret_exemption(ar, func))
        .flatten();
    let provisional = returns_untyped_call(ar, func);
    // A body like `return string.match(...)` tail-calls a function whose return
    // is itself unbounded (vararg). The per-file engine treats such a return as
    // open-ended (no over-destructure warning), but a frozen single-slot stub
    // loses that — so emit a matching `...T` vararg return for the generated stub.
    let returns = match tail_call_vararg_elem(ar, func, &return_types) {
        Some(elem) => vec![format!("...{elem}")],
        None => return_types,
    };

    Some(InferredReturn { params, returns, generics, secret_unless, provisional })
}

/// Whether a value `func` returns comes from a call to a stub function that gives
/// nothing here (no return, `nil`): a FrameXML function another file
/// defines, whose return a later round may infer (`return ""` beside
/// `return NameUtil.FormatName(unit)` reads `string?` until it does), or one
/// whose stub is a shared placeholder (`error(PROJECT_IMPL_REQUIRED); return nil`)
/// a flavor's file overrides. Followed back through `func`'s locals, operators,
/// narrowings and branch merges.
fn returns_untyped_call(ar: &crate::analysis::AnalysisResult, func: &crate::types::Function) -> bool {
    use crate::types::{Expr, ValueType};
    let (start, end) = (func.def_node.start, func.def_node.end);
    let mut pending: Vec<crate::types::ExprId> = func.rets.iter()
        .flat_map(|&ret| ar.ir.sym(ret).versions.iter().filter_map(|v| v.type_source))
        .collect();
    let mut seen: HashSet<crate::types::ExprId> = HashSet::default();
    while let Some(expr) = pending.pop() {
        if expr.is_external() || !seen.insert(expr) { continue; }
        match ar.ir.expr(expr) {
            Expr::SymbolRef(sym, ver) if !sym.is_external() => {
                if let Some(version) = ar.ir.sym(*sym).versions.get(*ver)
                    && version.def_node.start >= start && version.def_node.end <= end
                    && let Some(source) = version.type_source
                {
                    pending.push(source);
                }
            }
            Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner)
            | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _)
            | Expr::OverloadNarrow { inner, .. } => pending.push(*inner),
            Expr::BranchMerge(values) => pending.extend(values),
            Expr::BinaryOp { lhs, rhs, .. } => pending.extend([*lhs, *rhs]),
            Expr::UnaryOp { operand, .. } => pending.push(*operand),
            Expr::FunctionCall { func: callee, .. } => {
                let Some(ValueType::Function(Some(callee))) = ar.resolve_expr_type(*callee).map(ValueType::into_strip_opaque) else {
                    continue;
                };
                if callee.is_external()
                    && ar.ir.func(callee).return_annotations.iter().all(|t| matches!(t, ValueType::Nil))
                    && ar.resolve_expr_type(expr).is_none_or(|t| matches!(t, ValueType::Nil))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// The `@secret-unless` exemption `func`'s secret returns keep: every secret
/// value it returns comes from calls exempting the values one argument takes
/// (`UnitName(unit)`, never secret for `"player"`), each passing `func`'s own
/// parameter there as received. A call of `func` passing one of the values all
/// of those calls exempt then returns no secret either (`GetUnitName("player")`),
/// and a later round's wrapper of `func` keeps the exemption in turn. The
/// returned values are followed back through `func`'s locals, operators,
/// narrowings and branch merges; a secret from anything else (an exemption on
/// another parameter, a call without one, a field, an upvalue, a reassigned
/// parameter) leaves the returns secret for every argument: `None`.
fn returned_secret_exemption(
    ar: &crate::analysis::AnalysisResult,
    func: &crate::types::Function,
) -> Option<crate::secrets::SecretExemption> {
    use crate::types::{Expr, ValueType};
    // Whether `expr` may hold a secret; one of no known type is followed as though
    // it might, except an untyped parameter, which holds what the call passes.
    let secret = |expr: crate::types::ExprId| match ar.resolve_expr_type(expr) {
        Some(t) => t.has_secret(),
        None => !matches!(ar.ir.expr(unwrap_narrowing(ar, expr)), Expr::SymbolRef(sym, _) if func.args.contains(sym)),
    };
    let (start, end) = (func.def_node.start, func.def_node.end);
    let mut pending: Vec<crate::types::ExprId> = func.rets.iter()
        .flat_map(|&ret| ar.ir.sym(ret).versions.iter().filter_map(|v| v.type_source))
        .collect();
    let mut seen: HashSet<crate::types::ExprId> = HashSet::default();
    let mut exemption: Option<crate::secrets::SecretExemption> = None;
    while let Some(expr) = pending.pop() {
        if expr.is_external() || !seen.insert(expr) || !secret(expr) { continue; }
        match ar.ir.expr(expr) {
            Expr::SymbolRef(sym, ver) => {
                if sym.is_external() { return None; }
                let version = ar.ir.sym(*sym).versions.get(*ver)?;
                // A local of `func`'s own, not an upvalue or a global.
                if version.def_node.start < start || version.def_node.end > end { return None; }
                pending.push(version.type_source?);
            }
            Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner)
            | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _)
            | Expr::OverloadNarrow { inner, .. } => pending.push(*inner),
            Expr::BranchMerge(values) => pending.extend(values),
            Expr::BinaryOp { lhs, rhs, .. } => pending.extend([*lhs, *rhs]),
            Expr::UnaryOp { operand, .. } => pending.push(*operand),
            Expr::FunctionCall { func: callee, args, is_method_call, .. } => {
                let ValueType::Function(Some(callee)) = ar.resolve_expr_type(*callee)?.into_strip_opaque() else {
                    return None;
                };
                let unless = ar.ir.func(callee).secret.as_ref()?.unless.as_ref()?;
                // A secret argument's secrecy can reach the result (`@secret-args tainted`).
                if args.iter().any(|&arg| secret(arg)) { return None; }
                let arg = *args.get(ar.ir.param_position(callee, &unless.param, *is_method_call)?)?;
                let param = received_parameter(ar, func, arg)?;
                exemption = Some(match exemption {
                    None => crate::secrets::SecretExemption { param, values: unless.values.clone() },
                    Some(mut found) if found.param == param => {
                        found.values.retain(|value| unless.values.contains(value));
                        if found.values.is_empty() { return None; }
                        found
                    }
                    Some(_) => return None,
                });
            }
            _ => return None,
        }
    }
    exemption
}

/// `expr` without the narrowings wrapped around it (`StripFalsy(unit)` passing
/// `unit` past `if not unit then return end`), which leave its value as it is.
fn unwrap_narrowing(ar: &crate::analysis::AnalysisResult, mut expr: crate::types::ExprId) -> crate::types::ExprId {
    use crate::types::Expr;
    while let Expr::Grouped(inner) | Expr::StripNil(inner) | Expr::StripFalsy(inner)
        | Expr::CastRemove(inner, _) | Expr::TypeFilter(inner, _) | Expr::OverloadNarrow { inner, .. } = ar.ir.expr(expr)
    {
        expr = *inner;
    }
    expr
}

/// The name of `func`'s parameter that `arg` reads as received: its declared
/// version, or a narrowing or merge of nothing else.
fn received_parameter(
    ar: &crate::analysis::AnalysisResult,
    func: &crate::types::Function,
    arg: crate::types::ExprId,
) -> Option<String> {
    use crate::types::{Expr, SymbolIdentifier};
    let Expr::SymbolRef(sym, ver) = ar.ir.expr(unwrap_narrowing(ar, arg)) else { return None };
    let pos = func.args.iter().position(|a| a == sym)?;
    let declared = func.param_version(pos);
    let mut versions = vec![*ver];
    let mut seen: HashSet<usize> = HashSet::default();
    while let Some(ver) = versions.pop() {
        if ver == declared || !seen.insert(ver) { continue; }
        let mut sources = vec![ar.ir.sym(*sym).versions.get(ver)?.type_source?];
        while let Some(source) = sources.pop() {
            match ar.ir.expr(source) {
                Expr::SymbolRef(s, v) if s == sym => versions.push(*v),
                Expr::StripNil(inner) | Expr::StripFalsy(inner) | Expr::TypeFilter(inner, _)
                | Expr::CastRemove(inner, _) | Expr::OverloadNarrow { inner, .. } => sources.push(*inner),
                Expr::BranchMerge(values) => sources.extend(values),
                _ => return None,
            }
        }
    }
    match &ar.ir.sym(*sym).id {
        SymbolIdentifier::Name(name) => Some(name.clone()),
        _ => None,
    }
}

/// When `func`'s body is a single tail call `return f(...)` whose callee `f` has
/// an unbounded (vararg) return, returns the vararg element type. The defining
/// file's engine reports this function's arity as open-ended (a tail call may
/// yield more values than the one inferred slot, see `destructure_arity`), so the
/// generated stub must carry a `...T` vararg return to stay consistent — otherwise
/// a cross-file `local a, b = f()` over-destructure false-positives. Returns
/// `None` for any non-tail-call or fixed-arity-callee body (those keep their
/// precise inferred returns).
fn tail_call_vararg_elem(
    ar: &crate::analysis::AnalysisResult,
    func: &crate::types::Function,
    return_types: &[String],
) -> Option<String> {
    use crate::types::{SymbolIdentifier, Expr, ValueType};

    // Only the collapsed single-slot case (a multi-slot inference is already precise).
    if return_types.len() != 1 { return None; }
    if func.rets.is_empty() { return None; }

    // Every return must be a lone slot-0 `FunctionCall(ret_index 0)` to a vararg
    // callee. Requiring slot 0 on every `rets` entry also rejects multi-value
    // returns (`return a, b` emits a slot-1 FunctionRet) and non-tail-call returns
    // — each return statement contributes exactly one slot-0 symbol.
    for &sym_idx in &func.rets {
        let sym = ar.ir.sym(sym_idx);
        let SymbolIdentifier::FunctionRet(_, 0) = sym.id else { return None };
        let ver = sym.versions.first()?;
        let Expr::FunctionCall { func: callee_expr, ret_index: 0, .. } = ar.ir.expr(ver.type_source?)
        else { return None };
        let callee_idx = match ar.resolved_expr_cache_get(*callee_expr)?.clone().into_strip_opaque() {
            ValueType::Function(Some(idx)) => idx,
            ValueType::Union(types) | ValueType::Intersection(types) => {
                types.into_iter().find_map(|t| match t {
                    ValueType::Function(Some(idx)) => Some(idx),
                    _ => None,
                })?
            }
            _ => return None,
        };
        let callee = ar.ir.func(callee_idx);
        let unbounded = callee.has_vararg_return
            || callee.overloads.iter().any(|o| !o.is_return_only && o.has_vararg_tail);
        if !unbounded { return None; }
    }

    // Use the inferred slot-0 type as the vararg element (drop a trailing `?` —
    // the vararg tail itself is optional, so per-slot nilability is redundant).
    let elem = return_types[0].trim_end_matches('?').trim();
    if elem.is_empty() || elem == "any" || elem == "nil" { return None; }
    Some(elem.to_string())
}

/// The lines of wow-ui-source that shadow a stub declaration, commented out
/// before the engine runs over the source against the stubs (`strip`), so it
/// resolves those names from the stubs, which have their `@class` / `@return`
/// annotations.
struct StubShadowing {
    /// A top-level global assignment: the source's
    /// `TreeDataProviderMixin = CreateFromMixins(CallbackRegistryMixin)` would
    /// collapse the stubs' class to the chain root, and
    /// `AnchorUtil.CreateAnchor = GenerateClosure(CreateAndInitFromMixin, AnchorMixin)`
    /// would shadow the stubs' typed `@return AnchorMixin`. Matches any column-0
    /// uppercase assignment regardless of scope nesting, which is acceptable for
    /// FrameXML: it indents code inside function bodies/do-end blocks, so a
    /// column-0 uppercase assignment is reliably a top-level definition.
    global_assign: regex_lite::Regex,
    /// A file-local derived mixin, `local Derived = CreateFromMixins(Base);` on
    /// one line, which the annotated copy of the file declares
    /// `@class Derived : Base`. The engine types the local as its own copy of the
    /// base, not the stubs' class, so `CreateAndInitFromMixin(Derived)` returned
    /// the base. Only a name the stubs declare as a class and a global is
    /// commented out; any other local stays the file's own.
    local_mixin: regex_lite::Regex,
}

impl StubShadowing {
    fn new(global_assign: &str) -> Self {
        Self {
            global_assign: regex_lite::Regex::new(global_assign).unwrap(),
            local_mixin: regex_lite::Regex::new(
                r"^local\s+([A-Za-z_]\w*)\s*=\s*CreateFromMixins\s*\([\w\s,.]*\)\s*;?\s*(?:--.*)?$",
            ).unwrap(),
        }
    }

    fn strip(&self, raw: &str, pre_globals: &crate::pre_globals::PreResolvedGlobals) -> String {
        raw.lines()
            .map(|line| {
                if self.global_assign.is_match(line) || self.shadows_stub_mixin(line, pre_globals) {
                    format!("--{line}")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn shadows_stub_mixin(&self, line: &str, pre_globals: &crate::pre_globals::PreResolvedGlobals) -> bool {
        let Some(cap) = self.local_mixin.captures(line) else { return false };
        let name = &cap[1];
        let id = crate::types::SymbolIdentifier::Name(name.to_string());
        pre_globals.classes.contains_key(name)
            && (pre_globals.scope0_symbols.contains_key(&id) || pre_globals.framexml_scope0_symbols.contains_key(&id))
    }
}

/// The most rounds [`infer_fxml_returns_to_fixpoint`] runs: one per link of the
/// longest chain of FrameXML functions returning each other's calls across files.
const MAX_INFERENCE_ROUNDS: usize = 10;

/// [`infer_fxml_return_types`], round after round, until a round types no function
/// the rounds before it didn't. Each file is analyzed on its own against the stubs,
/// so a function returning a call to a FrameXML function another file defines
/// (`GetUnitName` returning `NameUtil.FormatUnitNameForDisplay(...)`) reads that
/// function's return from the stubs, which carry it only once a round has inferred
/// it into `InferredReturns.lua`: each round types one more link of such a chain.
///
/// A function a round types keeps that type: analyzed again against the stubs the
/// later rounds build, it would read its callees and fields back from their
/// inferred stub text, which says less than the engine did (`{... 5 fields}`
/// reads `table`). A provisional type ([`InferredReturn::provisional`]: one of its
/// returned values comes from a callee no round has typed yet) is held back and
/// inferred again by the next round, until a round types nothing more; then the
/// held ones are added as they are, and the rounds go on for their callers.
///
/// `rebuild` takes the `InferredReturns.lua` text of the returns inferred so far
/// and returns the stubs built with it, which the next round analyzes against.
pub(in crate::stub_gen) fn infer_fxml_returns_to_fixpoint(
    ui_source_dir: &Path,
    mut pre_globals: std::sync::Arc<crate::pre_globals::PreResolvedGlobals>,
    needs_return: &HashSet<String>,
    util_table_names: &HashSet<String>,
    docs: &StubFunctionDocs,
    mut rebuild: impl FnMut(&str) -> std::sync::Arc<crate::pre_globals::PreResolvedGlobals>,
) -> HashMap<String, InferredReturn> {
    let mut inferred: HashMap<String, InferredReturn> = HashMap::default();
    let mut held: HashMap<String, InferredReturn> = HashMap::default();
    for round in 1..=MAX_INFERENCE_ROUNDS {
        if round > 1 {
            pre_globals = rebuild(&generate_inferred_return_stubs(&inferred, docs));
        }
        let mut settled = 0;
        for (name, ret) in infer_fxml_return_types(ui_source_dir, pre_globals.clone(), needs_return, util_table_names) {
            if inferred.contains_key(&name) { continue; }
            if ret.provisional {
                held.insert(name, ret);
            } else {
                held.remove(&name);
                inferred.insert(name, ret);
                settled += 1;
            }
        }
        log::info!("  Round {round}: return types inferred for {settled} more functions ({} provisional)", held.len());
        if settled == 0 {
            if held.is_empty() {
                return inferred;
            }
            inferred.extend(held.drain());
        }
    }
    log::warn!("  Still inferring return types after {MAX_INFERENCE_ROUNDS} rounds; stopping there");
    inferred.extend(held);
    inferred
}

/// Run the analysis engine on FrameXML Lua source files to infer return types
/// for global functions that lack `@return` annotations in the vendor stubs.
///
/// This is strictly more powerful than regex-based pattern matching — it catches
/// `CreateFromMixins`, `setmetatable` factories, tail calls through annotated
/// functions, and any other pattern the type inference engine handles.
pub(in crate::stub_gen) fn infer_fxml_return_types(
    ui_source_dir: &Path,
    pre_globals: std::sync::Arc<crate::pre_globals::PreResolvedGlobals>,
    needs_return: &HashSet<String>,
    util_table_names: &HashSet<String>,
) -> HashMap<String, InferredReturn> {
    use rayon::prelude::*;
    use crate::analysis::{Analysis, AnalysisConfig};
    use crate::ast::{AstNode, FunctionDefinition};
    use crate::syntax::SyntaxNode;
    use crate::types::{SymbolIdentifier, ValueType};

    if needs_return.is_empty() && util_table_names.is_empty() {
        return HashMap::default();
    }

    let interface_dir = ui_source_dir.join("Interface");
    if !interface_dir.is_dir() {
        return HashMap::default();
    }

    let mut lua_files = Vec::new();
    collect_lua_paths(&interface_dir, &mut lua_files);

    // Top-level global assignments `GlobalName = expr` and dotted field
    // assignments `GlobalName.Field = expr`.
    let shadowing = StubShadowing::new(r"^[A-Z]\w+(?:\.\w+)*\s*=\s");

    // Pre-filter regex: quickly check if a file contains any global function
    // or table method definition (column-0 `function Name(` or `function Name.`
    // or `function Name:`).  Files without this pattern can't define any
    // function we care about, avoiding expensive analysis.
    let func_def_re = regex_lite::Regex::new(r"(?m)^function [A-Z]").unwrap();

    // Analyze files in parallel — each file gets its own Analysis instance
    // with a shared (Arc) copy of PreResolvedGlobals.  The filter + analysis
    // runs in a single pass to avoid double file reads.
    let per_file_results: Vec<Vec<(String, InferredReturn)>> = lua_files.par_iter().map(|path| {
        let Ok(raw_content) = std::fs::read_to_string(path) else { return vec![] };

        // Quick pre-filter: skip files with no global function definitions.
        if !func_def_re.is_match(&raw_content) {
            return vec![];
        }

        let content = shadowing.strip(&raw_content, &pre_globals);

        let tree = crate::syntax::parser::parse(&content);
        let mut analysis = Analysis::new_with_tree(&tree, pre_globals.clone(), AnalysisConfig::default());
        analysis.resolve_types();
        let ar = analysis.into_result();

        // Walk scope 0 symbols to find global function definitions.
        if ar.ir.local_scopes().next().is_none() {
            return vec![];
        }
        let mut file_results = Vec::new();
        for (sym_id, sym_idx) in ar.ir.scope0_local_symbols() {
            let SymbolIdentifier::Name(name) = sym_id else { continue };
            if !needs_return.contains(name) {
                continue;
            }
            // External symbols don't exist in per-file ir.symbols — bail out.
            if sym_idx.is_external() {
                continue;
            }
            let sym = ar.ir.sym(sym_idx);
            let Some(ver) = sym.versions.first() else { continue };
            let Some(ref resolved) = ver.resolved_type else { continue };
            let ValueType::Function(Some(func_idx)) = resolved else { continue };
            if func_idx.is_external() {
                continue;
            }
            let func = ar.ir.func(*func_idx);
            if let Some(inferred) = extract_inferred_return(&ar, func, None) {
                file_results.push((name.clone(), inferred));
            }
        }

        // Walk all local functions to find utility table methods (dotted/coloned
        // names like `function AnchorUtil.CreateAnchorFromPoint(...)`).
        if !util_table_names.is_empty() {
            for (_func_idx, func) in ar.ir.local_functions() {
                let Some(node_id) = func.def_node.node_id else { continue };
                let syntax_node = SyntaxNode { tree: &tree, id: node_id };
                let Some(func_def) = FunctionDefinition::cast(syntax_node) else { continue };
                let Some(ident) = func_def.identifier() else { continue };
                let names = ident.names();
                if names.len() < 2 { continue; }
                if !util_table_names.contains(&names[0]) { continue; }
                let Some((method_name, table_path)) = names.split_last() else { continue };
                // A method defined through a nested table (`function Ns.Sub:M()`)
                // belongs to that table, not to `Ns`.
                let table_name = table_path.join(".");

                // Only dot-methods (`Ns.Create*`) are static-factory candidates
                // whose anonymous return shape may collapse to `@class Ns`.
                let is_colon = ident.is_call_to_self();
                let namespace = (!is_colon).then_some(table_name.as_str());
                if let Some(inferred) = extract_inferred_return(&ar, func, namespace) {
                    let sep = if is_colon { ":" } else { "." };
                    file_results.push((format!("{table_name}{sep}{method_name}"), inferred));
                }
            }
        }

        file_results
    }).collect();

    per_file_results.into_iter().flatten().collect()
}


/// Discover undeclared field accesses on known stub classes by analyzing
/// wow-ui-source Lua files via **structural matching**.
///
/// When a variable is untyped (`any` or unresolved) — common for callback
/// parameters in Blizzard's source — field accesses are grouped by variable
/// name and matched against known class field sets.  If enough of a
/// variable's accessed fields are declared on a single class (≥ 3 or ≥ 25%,
/// whichever is larger), the remaining undeclared fields are attributed to
/// that class.  This catches runtime fields like `TooltipDataLine.gemIcon`
/// that are populated by C++ (via `TooltipUtil.SurfaceArgs`) but read in Lua
/// without type annotations.
///
/// Returns a map from class name → set of undeclared field names.
pub(in crate::stub_gen) fn discover_runtime_fields(
    ui_source_dir: &Path,
    pre_globals: std::sync::Arc<crate::pre_globals::PreResolvedGlobals>,
) -> HashMap<String, HashSet<String>> {
    use rayon::prelude::*;
    use crate::analysis::{Analysis, AnalysisConfig};
    use crate::types::{Expr, ValueType};

    let interface_dir = ui_source_dir.join("Interface");
    if !interface_dir.is_dir() {
        return HashMap::default();
    }

    let mut lua_files = Vec::new();
    collect_lua_paths(&interface_dir, &mut lua_files);

    // Build class → declared field names maps from pre_globals.
    // Include own fields + direct parent fields (one level).  Grandparent+
    // fields are not walked — this is fine for the small data structures we
    // target (e.g. TooltipDataLine has no deep inheritance), and avoids the
    // complexity of a transitive closure over the full class hierarchy.
    //
    // Two maps are built:
    //  - `class_field_map`: ALL declared field names (data + methods). Used only
    //    to skip re-emitting a field the matched class already declares.
    //  - `class_data_field_map`: only fields carrying an explicit type annotation
    //    (`@field`), which excludes methods (`function C:M()` fields have no
    //    annotation). Structural matching scores overlap against THIS map so a
    //    variable's method-name accesses (`Enable`/`GetName`/`Show`/…) can't
    //    match a behavioural class (e.g. a fictional `LibObj`) on generic
    //    widget-method collisions and drag its whole field set — including real
    //    typed methods like `RegisterEvent` — onto that class as `any?`.
    // `builtin_method_names` collects every field name that is a method on some
    // builtin class (a function-valued field with no `@field` annotation, e.g.
    // `function C:M()`). Emitting any of these as a discovered `@field M any?`
    // would shadow the real typed method (e.g. degrading an inherited
    // `RegisterEvent` to `any?`), so they are never emitted — a runtime field
    // populated by C++ is data, never a method. The structural guess also skips
    // `untyped_field_names`: every field without an annotation, the data the
    // scan found on a builtin class as well as its methods.
    let mut builtin_method_names: HashSet<String> = HashSet::default();
    let mut untyped_field_names: HashSet<String> = HashSet::default();
    let (class_field_map, class_data_field_map): (
        HashMap<String, HashSet<String>>,
        HashMap<String, HashSet<String>>,
    ) = {
        let mut all: HashMap<String, HashSet<String>> = HashMap::default();
        let mut data: HashMap<String, HashSet<String>> = HashMap::default();
        // Collect one table's fields into both maps, gating the data map on an
        // explicit type annotation and recording annotation-less fields in
        // `untyped_field_names`, the functions among them in `builtin_method_names`.
        let mut collect = |name: &str, table: &crate::types::TableInfo, methods: &mut HashSet<String>, untyped: &mut HashSet<String>| {
            let all_set = all.entry(name.to_string()).or_default();
            for field_name in table.fields.keys() {
                all_set.insert(field_name.clone());
            }
            let data_set = data.entry(name.to_string()).or_default();
            for (field_name, fi) in &table.fields {
                if fi.annotation.is_some() {
                    data_set.insert(field_name.clone());
                    continue;
                }
                untyped.insert(field_name.clone());
                if matches!(pre_globals.expr(fi.expr), Expr::FunctionDef(_) | Expr::Literal(ValueType::Function(_))) {
                    methods.insert(field_name.clone());
                }
            }
        };
        for (class_name, &table_idx) in &pre_globals.classes {
            let Some(table) = pre_globals.try_table(table_idx) else { continue };
            collect(class_name, table, &mut builtin_method_names, &mut untyped_field_names);
            // Include parent class fields (for structural matching accuracy)
            for &parent_idx in &table.parent_classes {
                if !parent_idx.is_external() { continue; }
                let Some(parent) = pre_globals.try_table(parent_idx) else { continue };
                collect(class_name, parent, &mut builtin_method_names, &mut untyped_field_names);
            }
        }
        (all, data)
    };
    // Only consider classes with ≥ 3 declared DATA fields (enough for meaningful
    // matching; method-only classes are never matched).
    let matchable_classes: Vec<(&String, &HashSet<String>)> = class_data_field_map.iter()
        .filter(|(_, fields)| fields.len() >= 3)
        .collect();
    // Each class's name and its direct parents' (whose fields its maps hold).
    let class_and_parent_names: HashMap<&str, HashSet<String>> = pre_globals.classes.iter()
        .map(|(name, &table_idx)| {
            let mut names: HashSet<String> = HashSet::from_iter([name.clone()]);
            if let Some(table) = pre_globals.try_table(table_idx) {
                names.extend(table.parent_classes.iter()
                    .filter_map(|&parent| pre_globals.try_table(parent)?.class_name.clone()));
            }
            (name.as_str(), names)
        })
        .collect();

    // Same source cleanup as infer_fxml_return_types, over undotted globals.
    let shadowing = StubShadowing::new(r"^[A-Z]\w+\s*=\s");

    // Authoritative runtime-field writes onto a class-typed global, e.g.
    // `EncounterJournal.instanceID = ...`. The receiver is itself a known
    // @class by name, so (unlike the structural heuristic below) the field can
    // be registered directly. Matches a single-level `Name.field = ` write at
    // line start; `=[^=]` rejects `==`/`>=`/`<=` comparisons; a nested
    // `a.b.c = ` write doesn't match (no `=` follows `field`).
    let class_field_write_re =
        regex_lite::Regex::new(r"^\s*([A-Z][A-Za-z0-9_]*)\.([A-Za-z_]\w*)\s*=[^=]").unwrap();

    let per_file: Vec<HashMap<String, HashSet<String>>> = lua_files.par_iter().map(|path| {
        let Ok(raw_content) = std::fs::read_to_string(path) else { return HashMap::default() };

        let content = shadowing.strip(&raw_content, &pre_globals);

        let tree = crate::syntax::parser::parse(&content);
        let mut analysis = Analysis::new_with_tree(&tree, pre_globals.clone(), AnalysisConfig::default());
        analysis.resolve_types();
        let ar = analysis.into_result();

        let mut discovered: HashMap<String, HashSet<String>> = HashMap::default();

        // ── Structural matching for any-typed variables ──
        // Group field accesses by variable NAME (not index) so that parameters
        // with the same name across different functions in the same file are
        // merged.  E.g. all `lineData` params in TooltipDataRules.lua contribute
        // their accessed fields to a single group.
        let mut any_var_fields: HashMap<String, HashSet<String>> = HashMap::default();
        for (_, expr) in ar.ir.local_exprs() {
            let Expr::FieldAccess { table, field, .. } = expr else { continue };
            let table_type = ar.resolve_expr_type(*table);
            // Include both Any and None (unresolved) — untyped function
            // parameters resolve to None, not Any — and a type variable: a
            // parameter the engine made a generic of its function (`mixin: T1`)
            // holds whatever its callers pass, as untyped as before.
            match &table_type {
                None | Some(ValueType::Any | ValueType::TypeVariable(_)) => {}
                _ => continue,
            }
            // Check if the table expression is a simple variable reference
            if let Expr::SymbolRef(sym_idx, _) = ar.ir.expr(*table) {
                if sym_idx.is_external() { continue; }
                let sym = ar.ir.sym(*sym_idx);
                if let crate::types::SymbolIdentifier::Name(ref name) = sym.id {
                    any_var_fields.entry(name.clone()).or_default().insert(field.clone());
                }
            }
        }

        // The fields each variable hands to `self`'s same-named field in a method
        // (`self.swatchFunc = info.swatchFunc`), with the method's class.
        let copied = fields_copied_onto_self(crate::syntax::SyntaxNode::new_root(&tree));

        // Match each variable name's field set against known classes
        for (var_name, accessed_fields) in &any_var_fields {
            if accessed_fields.len() < 3 { continue; }
            // Find the class with the highest overlap.  Require at least 3
            // matching declared fields, or ⌊25%⌋ of the accessed field count
            // (whichever is larger).  For small field sets (3–11 fields) the
            // floor is always 3; the 25% rule only kicks in at 13+ fields.
            // This prevents false matches from variables that access dozens of
            // unrelated fields and accidentally overlap with a large class.
            let min_overlap = 3.max(accessed_fields.len() / 4);
            let mut best: Option<(&str, usize)> = None; // (class_name, overlap_count)
            for (class_name, declared_fields) in &matchable_classes {
                // Skip large frame/mixin classes (> 50 declared fields) —
                // they have so many fields that incidental overlaps are common.
                // Data structures we're targeting (like TooltipDataLine) have
                // few declared fields.
                if declared_fields.len() > 50 { continue; }
                let overlap = accessed_fields.iter()
                    .filter(|f| declared_fields.contains(f.as_str()))
                    .count();
                if overlap >= min_overlap {
                    let dominated = match &best {
                        None => true,
                        Some((_, prev)) => overlap > *prev,
                        // Tiebreak alphabetically for determinism
                    };
                    let tied = matches!(&best, Some((_, prev)) if overlap == *prev);
                    if dominated || (tied && class_name.as_str() < best.unwrap().0) {
                        best = Some((class_name, overlap));
                    }
                }
            }
            if let Some((class_name, _overlap)) = best {
                // A variable matching the class whose method copies its fields
                // onto `self` (or a class inheriting that method's) on those
                // fields is that class's input, not one of it — nor of another
                // class, which its other fields would then be guessed onto: the
                // options table a color picker's setup copies gave the frame its
                // `r`/`g`/`b`.
                let receivers = class_and_parent_names.get(class_name);
                let copied_onto_class = |field: &String| copied.get(var_name)
                    .is_some_and(|c| c.iter().any(|(f, receiver)| f == field && receivers.is_some_and(|r| r.contains(receiver))));
                let support = accessed_fields.iter()
                    .filter(|f| class_data_field_map[class_name].contains(f.as_str()) && !copied_onto_class(f))
                    .count();
                if support < min_overlap { continue; }
                let declared = &class_field_map[class_name];
                for field in accessed_fields {
                    // Never emit an untyped field name (a method would shadow the
                    // typed method) or a field the class already declares.
                    if !declared.contains(field) && !untyped_field_names.contains(field) {
                        discovered.entry(class_name.to_string())
                            .or_default()
                            .insert(field.clone());
                    }
                }
            }
        }

        // ── Field writes onto frames created from a template ──
        // `local slot = self.slotPool:Acquire(); slot.itemID = id`: the engine knows the
        // template, so its frames' fields need no guess.
        for write in ar.ir.field_assignments.iter().filter(|write| !write.is_method_def) {
            if builtin_method_names.contains(&write.field_name) { continue; }
            let Some(frame) = write.root_symbol.filter(|sym| !sym.is_external()) else { continue };
            for version in &ar.ir.sym(frame).versions {
                if let Some(template) = version.resolved_type.as_ref()
                    .and_then(|ty| template_lacking(&ar, ty, &write.field_name, path))
                {
                    discovered.entry(template).or_default().insert(write.field_name.clone());
                }
            }
        }

        // ── Authoritative field writes onto class-typed globals ──
        // `EncounterJournal.instanceID = ...` — the receiver name is itself a
        // registered @class, so register the written field directly (as `any?`),
        // skipping fields the class (or its direct parents) already declare.
        for line in raw_content.lines() {
            let Some(caps) = class_field_write_re.captures(line) else { continue };
            let class = caps.get(1).unwrap().as_str();
            let field = caps.get(2).unwrap().as_str();
            let Some(declared) = class_field_map.get(class) else { continue };
            if declared.contains(field) || builtin_method_names.contains(field) { continue; }
            discovered.entry(class.to_string()).or_default().insert(field.to_string());
        }

        discovered
    }).collect();

    // Merge per-file results
    let mut all: HashMap<String, HashSet<String>> = HashMap::default();
    for file_result in per_file {
        for (class, fields) in file_result {
            all.entry(class).or_default().extend(fields);
        }
    }

    all
}


/// The class of the XML template a frame is created from, given its type (`Button &
/// RowTemplate`) and the file of Blizzard's writing `field` on it, when no stub class it
/// is declares `field`. None for a template of another addon, where the vendored
/// annotations say whose it is: what one screen keeps on a shared template's frame
/// (`UIPanelButtonTemplate`) isn't the template's.
fn template_lacking(ar: &crate::analysis::AnalysisResult, ty: &crate::types::ValueType, field: &str, file: &Path) -> Option<String> {
    use crate::types::ValueType;
    let ValueType::Intersection(members) = ty.strip_nil() else { return None };
    let mut pending = Vec::new();
    for member in members.iter().rev() {
        let ValueType::Table(Some(idx)) = member else { return None };
        pending.push(*idx);
    }
    let addon_of = |path: &Path| {
        let mut parts = path.components();
        parts.find(|part| part.as_os_str() == "AddOns")?;
        Some(parts.next()?.as_os_str().to_owned())
    };
    // The nearest first: a template before those it inherits.
    let mut template: Option<(&String, &Path)> = None;
    let mut visited = HashSet::default();
    let mut next = 0;
    while let Some(&idx) = pending.get(next) {
        next += 1;
        if !visited.insert(idx) { continue; }
        let table = ar.table(idx);
        // The file's own writes are what the stubs lack.
        if idx.is_external() && table.fields.contains_key(field) {
            return None;
        }
        template = template.or_else(|| {
            let class = table.class_name.as_ref()?;
            let declared_in = ar.ir.ext.class_locations.get(class)?.path.as_path();
            let name = declared_in.file_name()?.to_str()?;
            (name == "FrameXMLTemplates.lua" || name.ends_with(".xml.annotated.lua")).then_some((class, declared_in))
        });
        pending.extend(table.parent_classes.iter().copied());
    }
    let (template, declared_in) = template?;
    addon_of(declared_in).is_none_or(|addon| addon_of(file) == Some(addon)).then(|| template.clone())
}

/// The fields each variable of a file, by name, hands to `self`'s same-named
/// field in a `:` method (`function M:Setup(info) self.swatchFunc =
/// info.swatchFunc end`), each with the method's receiver (`M`).
fn fields_copied_onto_self(root: crate::syntax::SyntaxNode<'_>) -> HashMap<String, Vec<(String, String)>> {
    use crate::ast::{AstNode, Expression, FunctionDefinition, Statement};
    let mut copied: HashMap<String, Vec<(String, String)>> = HashMap::default();
    for node in root.descendants() {
        let Some(Statement::Assign(assign)) = Statement::cast(node) else { continue };
        let (Some(targets), Some(values)) = (assign.variable_list(), assign.expression_list()) else { continue };
        for (target, value) in targets.identifiers().iter().zip(values.expressions()) {
            let Expression::Identifier(source) = value else { continue };
            if target.has_non_string_bracket_in_chain() || source.has_non_string_bracket_in_chain() {
                continue;
            }
            let (target_names, source_names) = (target.names(), source.names());
            let ([receiver, field], [var, read]) = (target_names.as_slice(), source_names.as_slice()) else { continue };
            if receiver != "self" || var == "self" || field != read {
                continue;
            }
            // `self` is the nearest enclosing `:` method's receiver.
            let Some(method) = node.ancestors()
                .filter_map(FunctionDefinition::cast)
                .filter_map(|f| f.identifier())
                .find(|id| id.is_call_to_self())
            else { continue };
            let names = method.names();
            if let [.., class, _] = names.as_slice() {
                copied.entry(var.clone()).or_default().push((field.clone(), class.clone()));
            }
        }
    }
    copied
}

/// The members in `members` (class → names) that the class doesn't declare, on
/// itself or an ancestor, in `pre_globals`.
pub(in crate::stub_gen) fn undeclared_members(
    members: &HashMap<String, Vec<String>>,
    pre_globals: &crate::pre_globals::PreResolvedGlobals,
) -> HashMap<String, HashSet<String>> {
    members.iter().filter_map(|(class, names)| {
        let table = pre_globals.classes.get(class).and_then(|&idx| pre_globals.try_table(idx))?;
        let declares = |name: &str| table.fields.contains_key(name) || table.parent_classes.iter()
            .any(|&p| pre_globals.try_table(p).is_some_and(|t| t.fields.contains_key(name)));
        let undeclared: HashSet<String> = names.iter().filter(|n| !declares(n)).cloned().collect();
        (!undeclared.is_empty()).then(|| (class.clone(), undeclared))
    }).collect()
}

/// Generate partial `@class` stubs for runtime fields discovered from
/// wow-ui-source analysis.  Each undeclared field is emitted as `any?`
/// (optional, untyped) since the fields are conditionally populated at
/// runtime and their types can't be reliably inferred from usage alone.
/// `onload` holds the members a template's `<OnLoad>` handler assigns, which
/// every frame created from it has: `any`.
pub(in crate::stub_gen) fn generate_inferred_field_stubs(
    discovered: &HashMap<String, HashSet<String>>,
    onload: &HashMap<String, HashSet<String>>,
) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    writeln!(out, "---@meta _").unwrap();
    writeln!(out, "-- Runtime fields discovered from wow-ui-source (auto-generated by analysis engine)").unwrap();
    writeln!(out).unwrap();

    let mut classes: Vec<&String> = discovered.keys().chain(onload.keys()).collect();
    classes.sort();
    classes.dedup();
    let none = HashSet::default();
    for class in &classes {
        let assigned = onload.get(*class).unwrap_or(&none);
        let mut sorted_fields: Vec<&String> = discovered.get(*class).unwrap_or(&none).iter().chain(assigned).collect();
        sorted_fields.sort();
        sorted_fields.dedup();
        writeln!(out, "---@class {}", class).unwrap();
        for field in &sorted_fields {
            let optional = if assigned.contains(*field) { "" } else { "?" };
            writeln!(out, "---@field {} any{}", field, optional).unwrap();
        }
        writeln!(out).unwrap();
    }

    log::info!("  InferredFields: {} classes, {} total fields ({} assigned by template OnLoad handlers)",
        classes.len(),
        discovered.values().map(|f| f.len()).sum::<usize>(),
        onload.values().map(|f| f.len()).sum::<usize>());
    out
}


/// The class fields of the stub sources that a write in their code gives
/// (`self.SetPoint = self.SetPointOverride` in a mixin's method, an instance's or a
/// `---@class` local's write) and that the scan only registers: it reads no type off
/// the written values (`any`, no `ClassDecl::inferred_field_types` saying more), and
/// no declaration of the class or of an ancestor declares the field: an author's
/// type is authoritative over a harvested one, and a class's untyped field yields to
/// an ancestor's declaration (`strip_untyped_fields_shadowing_typed_ancestors`). A
/// workspace's class harvest types such fields; the stub sources have none, so
/// [`harvest_stub_class_fields`] does.
pub(in crate::stub_gen) fn untyped_class_fields(classes: &[crate::annotations::ClassDecl]) -> HashSet<(String, String)> {
    use crate::annotations::AnnotationType;
    let is_any = |ty: &AnnotationType| matches!(ty, AnnotationType::Simple(name) if name == "any");
    // Each class's parents, and the fields its declarations declare rather than the
    // scan registering them from a write.
    let mut parents: HashMap<&str, Vec<&str>> = HashMap::default();
    let mut declared: HashMap<&str, HashSet<&str>> = HashMap::default();
    for class in classes {
        parents.entry(&class.name).or_default().extend(class.parents.iter().map(String::as_str));
        declared.entry(&class.name).or_default().extend(class.fields.iter()
            .filter(|(name, _, _)| !class.bare_inferred_field_names.contains(name))
            .map(|(name, _, _)| name.as_str()));
    }
    let declared_by_class_or_ancestor = |class: &str, field: &str| {
        let mut pending = vec![class];
        let mut seen: HashSet<&str> = HashSet::default();
        while let Some(name) = pending.pop() {
            if !seen.insert(name) {
                continue;
            }
            if declared.get(name).is_some_and(|fields| fields.contains(field)) {
                return true;
            }
            pending.extend(parents.get(name).into_iter().flatten().copied());
        }
        false
    };
    classes.iter()
        .flat_map(|class| class.fields.iter()
            .filter(|(name, ty, _)| class.bare_inferred_field_names.contains(name)
                && is_any(ty)
                && class.inferred_field_types.get(name).is_none_or(is_any)
                && !declared_by_class_or_ancestor(&class.name, name))
            .map(|(name, _, _)| (class.name.clone(), name.clone())))
        .collect()
}

/// What the writes of one class field give it in the stub sources' code.
#[derive(Default)]
struct HarvestedWrites {
    /// Each typed write's annotation, in file and write order, without repeats.
    types: Vec<crate::annotations::AnnotationType>,
    /// A write the engine types as nothing the stub blob can declare (a table the
    /// file builds, a generic function): the field stays untyped.
    inexpressible: bool,
}

impl HarvestedWrites {
    fn absorb(&mut self, other: HarvestedWrites) {
        self.inexpressible |= other.inexpressible;
        for ty in other.types {
            if !self.types.contains(&ty) {
                self.types.push(ty);
            }
        }
    }

    /// The field's type: the union of its writes, a `nil` one keeping it optional,
    /// when it says more than `any` (the class harvest's gate). A write the engine
    /// can't resolve says nothing, as in the class harvest.
    fn field_type(self) -> Option<crate::annotations::AnnotationType> {
        use crate::annotations::AnnotationType;
        if self.inexpressible {
            return None;
        }
        let mut members: Vec<AnnotationType> = Vec::new();
        for ty in self.types {
            let flat = match ty {
                AnnotationType::Union(inner) => inner,
                other => vec![other],
            };
            for member in flat {
                if !members.contains(&member) {
                    members.push(member);
                }
            }
        }
        let simple = |m: &AnnotationType, name: &str| matches!(m, AnnotationType::Simple(s) if s == name);
        if members.iter().any(|m| simple(m, "any")) || members.iter().all(|m| simple(m, "nil")) {
            return None;
        }
        // `nil` last, as `T?` reads.
        members.sort_by_key(|m| simple(m, "nil"));
        Some(if members.len() == 1 { members.remove(0) } else { AnnotationType::Union(members) })
    }
}

/// The annotation the stub blob declares a value of the engine's type `ty` (in the
/// analysis `ar` of a stub source) with, or `None` when it has none: a table only
/// the file has, a shape, a generic function. A function is written as its
/// definition declares it (its `@param`s and `@return`s, untyped where it has
/// none), so a field holding a method reads as that method does in the blob; a
/// function nested in a signature reads `function`.
fn harvested_annotation(
    ar: &crate::analysis::AnalysisResult,
    ty: &crate::types::ValueType,
    nested: bool,
) -> Option<crate::annotations::AnnotationType> {
    use crate::annotations::{AnnotationType, ParamInfo};
    use crate::types::{SymbolIdentifier, ValueType};
    let simple = |name: &str| Some(AnnotationType::Simple(name.to_string()));
    match ty {
        ValueType::Any => simple("any"),
        ValueType::Nil => simple("nil"),
        ValueType::Boolean(_) => simple("boolean"),
        ValueType::Number | ValueType::NumberLiteral(_) => simple("number"),
        ValueType::String(_) | ValueType::CaseInsensitive(_) => simple("string"),
        ValueType::Userdata => simple("userdata"),
        ValueType::Thread => simple("thread"),
        ValueType::Table(None) => simple("table"),
        ValueType::Table(Some(idx)) => {
            let name = ar.ir.table(*idx).class_name.as_ref()?;
            ar.ir.ext.classes.contains_key(name).then(|| AnnotationType::Simple(name.clone()))
        }
        ValueType::Function(None) => simple("function"),
        ValueType::Function(Some(_)) if nested => simple("function"),
        ValueType::Function(Some(idx)) => {
            let func = ar.ir.func(*idx);
            if !func.generics.is_empty() {
                return None;
            }
            let mut params: Vec<ParamInfo> = func.args.iter().enumerate().map(|(i, &arg)| ParamInfo {
                name: match &ar.ir.sym(arg).id {
                    SymbolIdentifier::Name(name) => name.clone(),
                    _ => "_".to_string(),
                },
                typ: func.param_annotations.get(i).cloned().unwrap_or_else(|| AnnotationType::Simple(String::new())),
                optional: func.param_optional.get(i).copied().unwrap_or(false),
                description: None,
            }).collect();
            if let Some(vararg) = func.vararg_annotation.as_ref().filter(|_| func.is_vararg) {
                params.push(ParamInfo { name: "...".to_string(), typ: vararg.clone(), optional: false, description: None });
            }
            let returns = if func.return_annotations_raw.is_empty() {
                ar.inferred_return_types(func).iter()
                    .map(|ret| harvested_annotation(ar, &ret.widen_literals(), true).unwrap_or_else(|| AnnotationType::Simple("any".to_string())))
                    .collect()
            } else {
                func.return_annotations_raw.clone()
            };
            Some(AnnotationType::Fun(params, returns, func.is_vararg))
        }
        ValueType::Union(members) => members.iter()
            .map(|member| harvested_annotation(ar, member, nested))
            .collect::<Option<Vec<_>>>()
            .map(AnnotationType::Union),
        _ => None,
    }
}

/// Whether the stub source `text` is a declaration file (`---@meta`), whose
/// leading comments say so: no code of it writes a field.
fn declares_meta(text: &str) -> bool {
    text.lines()
        .map(str::trim)
        .take_while(|line| line.is_empty() || line.starts_with("--"))
        .filter_map(crate::annotations::strip_line_annotation_prefix)
        .any(|tag| tag.split_whitespace().next() == Some("meta"))
}

/// Type the stub sources' class fields `fields` ([`untyped_class_fields`]) from what
/// their code writes there: the engine runs over every stub source with code (the
/// annotated FrameXML) against `pre_globals`, as a workspace's class harvest runs
/// over the class's files, and each field takes the union of the types it gives
/// the written values across files (`self.SetPoint = self.SetPointOverride` reads
/// as the override method). A field it gives no more than `any` is left out.
pub(in crate::stub_gen) fn harvest_stub_class_fields(
    paths: &[PathBuf],
    pre_globals: std::sync::Arc<crate::pre_globals::PreResolvedGlobals>,
    fields: &HashSet<(String, String)>,
) -> HashMap<(String, String), crate::annotations::AnnotationType> {
    use rayon::prelude::*;
    use crate::analysis::{Analysis, AnalysisConfig};

    if fields.is_empty() {
        return HashMap::default();
    }
    let mut paths: Vec<&PathBuf> = paths.iter()
        .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("lua")))
        .collect();
    paths.sort();
    paths.dedup();
    let per_file: Vec<Vec<((String, String), HarvestedWrites)>> = paths.par_iter().map(|path| {
        let Ok(text) = crate::syntax::read_source_file(path) else { return Vec::new() };
        if declares_meta(&text) {
            return Vec::new();
        }
        let tree = crate::syntax::parser::parse(&text);
        let config = AnalysisConfig { file_path: Some(path.to_path_buf()), ..AnalysisConfig::default() };
        let mut analysis = Analysis::new_with_tree(&tree, pre_globals.clone(), config);
        analysis.resolve_types();
        let ar = analysis.into_result();
        let mut writes: Vec<((String, String), HarvestedWrites)> = Vec::new();
        for fa in &ar.ir.field_assignments {
            if fa.is_method_def {
                continue;
            }
            let Some(class) = ar.ir.table(fa.table_idx).class_name.as_ref() else { continue };
            let key = (class.clone(), fa.field_name.clone());
            if !fields.contains(&key) {
                continue;
            }
            let Some(ty) = ar.resolve_expr_type(fa.actual_expr) else { continue };
            let write = match harvested_annotation(&ar, &ty.widen_literals(), false) {
                Some(ty) => HarvestedWrites { types: vec![ty], inexpressible: false },
                None => HarvestedWrites { types: Vec::new(), inexpressible: true },
            };
            match writes.iter_mut().find(|(k, _)| *k == key) {
                Some((_, field)) => field.absorb(write),
                None => writes.push((key, write)),
            }
        }
        writes
    }).collect();

    let mut by_field: HashMap<(String, String), HarvestedWrites> = HashMap::default();
    for (key, write) in per_file.into_iter().flatten() {
        by_field.entry(key).or_default().absorb(write);
    }
    by_field.into_iter()
        .filter_map(|(key, writes)| Some((key, writes.field_type()?)))
        .collect()
}

/// Give each class field `harvested` types ([`harvest_stub_class_fields`]) that type
/// in `classes`, which the stub blob's build takes for it
/// (`ClassDecl::inferred_field_types`). Returns how many fields it typed.
pub(in crate::stub_gen) fn apply_harvested_class_fields(
    classes: &mut [crate::annotations::ClassDecl],
    harvested: &HashMap<(String, String), crate::annotations::AnnotationType>,
) -> usize {
    let mut typed = 0;
    for class in classes {
        for (name, _, _) in &class.fields {
            if !class.bare_inferred_field_names.contains(name) {
                continue;
            }
            if let Some(ty) = harvested.get(&(class.name.clone(), name.clone())) {
                class.inferred_field_types.insert(name.clone(), ty.clone());
                typed += 1;
            }
        }
    }
    typed
}


/// Generate override stubs for FrameXML functions whose return types were
/// inferred by the analysis engine.  Only emits stubs for functions whose
/// existing stub definition lacks a `@return` annotation, and carries that
/// definition's annotation block over so the override doesn't drop its typed
/// parameters.
pub(in crate::stub_gen) fn generate_inferred_return_stubs(
    inferred: &HashMap<String, InferredReturn>,
    docs: &StubFunctionDocs,
) -> String {
    if inferred.is_empty() {
        return "---@meta _\n".to_string();
    }

    let mut lines = vec![
        "---@meta _".to_string(),
        "-- FrameXML function return types (auto-inferred by analysis engine)".to_string(),
        String::new(),
    ];
    // A stub block typing a parameter a synthesized generic is of (or declaring
    // that generic itself) leaves the generic unbound at calls: no inferred return.
    let declares_generic_param = |doc: &StubFunctionDoc, info: &InferredReturn| {
        info.generics.iter().any(|(generic, param)| doc.doc_lines.iter().any(|line| {
            let Some(content) = crate::annotations::strip_line_annotation_prefix(line) else { return false };
            let mut words = content.split_whitespace();
            match words.next() {
                Some("param") => words.next().is_some_and(|name| name.trim_end_matches('?') == param),
                Some("generic") => words.flat_map(|w| w.split([',', ':'])).any(|w| w == generic),
                _ => false,
            }
        }))
    };
    let mut names: Vec<&String> = inferred.keys()
        .filter(|n| !docs.get(n).is_some_and(|d| d.has_return || declares_generic_param(d, &inferred[*n])))
        .collect();
    names.sort();
    for name in &names {
        let info = &inferred[*name];
        if let Some(doc) = docs.get(name) {
            lines.extend(doc.doc_lines.iter().cloned());
        }
        if !info.generics.is_empty() {
            let generics: Vec<&str> = info.generics.iter().map(|(generic, _)| generic.as_str()).collect();
            lines.push(format!("---@generic {}", generics.join(", ")));
            // Optional, as the parameter was untyped: a call may still omit it
            // (Blizzard's own UI calls some of these with fewer arguments).
            for (generic, param) in &info.generics {
                lines.push(format!("---@param {param}? {generic}"));
            }
        }
        if let Some(unless) = &info.secret_unless {
            lines.push(format!("---@secret-unless {} {}", unless.param, unless.values.join(" ")));
        }
        for ret in &info.returns {
            lines.push(format!("---@return {ret}"));
        }
        let params_str = info.params.join(", ");
        lines.push(format!("function {name}({params_str}) end"));
        lines.push(String::new());
    }
    log::info!("  InferredReturns: {} functions with inferred return types ({} skipped, already annotated)",
        names.len(), inferred.len() - names.len());
    lines.join("\n") + "\n"
}


/// Generate stub annotations for FrameXML utility tables and mixin classes.
///
/// For mixin tables (those with colon methods): emits `@class` + methods, the class
/// declaring the mixins it inherits a left-out method from (`UtilTableInfo::parents`).
/// For utility tables (dot methods only): emits table + functions.
/// For `GenerateClosure(CreateAndInitFromMixin, Mixin)` factories: emits `@return Mixin`
/// with params copied from `Mixin:Init()` if found.
///
/// Tables whose name appears in `existing_names` are skipped to avoid conflicting
/// with hand-written overrides that provide richer type annotations.
/// Returns `(lua_content, generated_names)` where `generated_names` is the set
/// of table names that were actually emitted (passed the dedup filter).
pub(in crate::stub_gen) fn generate_framexml_utility_stubs(
    util_tables: &HashMap<String, UtilTableInfo>,
    existing_names: &HashSet<String>,
) -> (String, HashSet<String>) {
    use std::fmt::Write;
    let mut out = String::new();
    writeln!(out, "---@meta _").unwrap();
    writeln!(out, "-- FrameXML utility tables and mixins (auto-generated from wow-ui-source)").unwrap();
    writeln!(out, "-- For type-refined versions, add an override in stubs/overrides/.").unwrap();
    writeln!(out).unwrap();

    // Sort alphabetically for deterministic output.
    let mut names: Vec<&String> = util_tables.keys()
        .filter(|name| !existing_names.contains(name.as_str()))
        .collect();
    names.sort();

    let mut count = 0usize;
    let mut generated_names = HashSet::default();

    for name in &names {
        let info = &util_tables[*name];

        if !info.parents.is_empty() {
            writeln!(out, "---@class {name} : {}", info.parents.join(", ")).unwrap();
        } else if info.is_mixin {
            writeln!(out, "---@class {name}").unwrap();
        }
        // All generated tables (mixin and non-mixin) need a global declaration
        // so addon code referencing these names doesn't get `undefined-global`.
        // GlobalVariables.lua excludes names with generated utility stubs.
        if !info.methods.is_empty() || !info.factory_closures.is_empty() || info.is_mixin || !info.parents.is_empty() {
            writeln!(out, "{name} = {{}}").unwrap();
        }

        // Emit methods sorted for determinism.
        let mut methods = info.methods.clone();
        methods.sort_by(|a, b| a.name.cmp(&b.name));
        for method in &methods {
            let params_str = method.params.join(", ");
            let sep = if method.is_method { ":" } else { "." };
            writeln!(out, "function {name}{sep}{}({params_str}) end", method.name).unwrap();
        }

        // Emit factory closures with @return and Init params.
        let mut factories = info.factory_closures.clone();
        factories.sort_by(|a, b| a.field_name.cmp(&b.field_name));
        for factory in &factories {
            // Skip if the factory function itself is already defined in overrides.
            let factory_fqn = format!("{name}.{}", factory.field_name);
            if existing_names.contains(&factory_fqn) {
                continue;
            }
            let params_str = find_init_params(util_tables, &factory.mixin_name);
            writeln!(out, "---@return {}", factory.mixin_name).unwrap();
            writeln!(out, "function {name}.{}({params_str}) end", factory.field_name).unwrap();
        }

        writeln!(out).unwrap();
        generated_names.insert((*name).clone());
        count += 1;
    }

    log::info!("  FrameXMLUtilities: {} utility tables/mixins generated", count);
    (out, generated_names)
}


/// Look up the `Init()` method's params for a mixin, to use for factory closures.
pub(in crate::stub_gen) fn find_init_params(util_tables: &HashMap<String, UtilTableInfo>, mixin_name: &str) -> String {
    if let Some(info) = util_tables.get(mixin_name)
        && let Some(init) = info.methods.iter().find(|m| m.name == "Init" && m.is_method)
    {
        return init.params.join(", ");
    }
    "...".to_string()
}

// ── Classic stubs generation (replaces generate_classic_stubs.py) ──────────────


/// Scan FrameXML Lua files for field/method assignments on known frame globals.
/// Returns a map of frame_name → sorted list of (field_name, type_string).
///
/// `mixin_to_frames` maps a mixin table name (e.g. `SpellBookFrameMixin`) to the
/// frames that mix it in via `<Frame mixin="...">`. When the scanner encounters
/// `function MixinName:method(...)` (or `MixinName.field = ...`), the resulting
/// field is attributed to every frame in that list, matching how Blizzard's
/// runtime `Mixin()` helper copies methods onto the instance.
pub(in crate::stub_gen) fn scan_framexml_lua_fields(
    ui_source_dirs: &[PathBuf],
    frame_names: &HashSet<String>,
    mixin_to_frames: &HashMap<String, Vec<String>>,
) -> HashMap<String, Vec<(String, String)>> {
    use rayon::prelude::*;
    // Per-frame field accumulator: frame_name → (field_name → type_str)
    let mut acc: HashMap<String, HashMap<String, String>> = HashMap::default();

    // 1. Field assignment: FrameName.field = rhs
    let field_re = regex_lite::Regex::new(
        r"(?m)^\s*([A-Z]\w+)\.(\w+)\s*=\s*(.+?)\s*$"
    ).unwrap();
    // 2. Method definition: function FrameName:method(...)
    let method_re = regex_lite::Regex::new(
        r"(?m)^\s*function\s+([A-Z]\w+):(\w+)\s*\("
    ).unwrap();
    // 3. Dot function definition: function FrameName.func(...)
    let dot_func_re = regex_lite::Regex::new(
        r"(?m)^\s*function\s+([A-Z]\w+)\.(\w+)\s*\("
    ).unwrap();
    // 4. PanelTemplates_SetNumTabs(FrameName, count) → injects .numTabs, .selectedTab
    //    Anchored to line start to avoid matching inside comments.
    let panel_tabs_re = regex_lite::Regex::new(
        r"(?m)^\s*PanelTemplates_SetNumTabs\s*\(\s*([A-Z]\w+)\s*,"
    ).unwrap();

    // Flatten all .lua files across every dir into one path list, preserving
    // dir order then `collect_lua_paths` order within each dir — the exact same
    // total order the nested serial loop visited. No sort: `par_iter` + `collect`
    // preserves this order so the sequential first-wins fold below is byte-identical.
    let mut lua_files = Vec::new();
    for dir in ui_source_dirs {
        let interface_dir = dir.join("Interface");
        if !interface_dir.is_dir() {
            continue;
        }
        collect_lua_paths(&interface_dir, &mut lua_files);
    }

    // Scan each file into a local per-frame accumulator in parallel, then fold
    // the locals into `acc` in path order with the same first-wins semantics.
    let partials: Vec<HashMap<String, HashMap<String, String>>> = lua_files
        .par_iter()
        .map(|path| {
            let mut local: HashMap<String, HashMap<String, String>> = HashMap::default();
            let Ok(content) = std::fs::read_to_string(path) else { return local };

            for cap in field_re.captures_iter(&content) {
                let name = cap.get(1).unwrap().as_str();
                let field = cap.get(2).unwrap().as_str();
                let rhs = cap.get(3).unwrap().as_str();
                let ftype = infer_rhs_type(rhs);
                attribute_field(&mut local, name, field, &ftype,
                    frame_names, mixin_to_frames);
            }

            for cap in method_re.captures_iter(&content) {
                let name = cap.get(1).unwrap().as_str();
                let method = cap.get(2).unwrap().as_str();
                attribute_field(&mut local, name, method, "function",
                    frame_names, mixin_to_frames);
            }

            for cap in dot_func_re.captures_iter(&content) {
                let name = cap.get(1).unwrap().as_str();
                let func = cap.get(2).unwrap().as_str();
                attribute_field(&mut local, name, func, "function",
                    frame_names, mixin_to_frames);
            }

            for cap in panel_tabs_re.captures_iter(&content) {
                let name = cap.get(1).unwrap().as_str();
                if !frame_names.contains(name) { continue; }
                let fields = local.entry(name.to_string()).or_default();
                fields.entry("numTabs".to_string())
                    .or_insert_with(|| "number".to_string());
                fields.entry("selectedTab".to_string())
                    .or_insert_with(|| "number".to_string());
            }
            local
        })
        .collect();

    for partial in partials {
        for (name, fields) in partial {
            let dst = acc.entry(name).or_default();
            for (field, ftype) in fields {
                dst.entry(field).or_insert(ftype);
            }
        }
    }

    // Convert to sorted Vec per frame
    acc.into_iter()
        .map(|(name, fields)| {
            let mut sorted: Vec<(String, String)> = fields.into_iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            (name, sorted)
        })
        .collect()
}


/// Record `field` of type `ftype` on `name` if it's a tracked frame, and on
/// every frame that mixes in `name` via `<Frame mixin="name">`. Existing field
/// types win — first writer keeps the slot.
pub(in crate::stub_gen) fn attribute_field(
    acc: &mut HashMap<String, HashMap<String, String>>,
    name: &str,
    field: &str,
    ftype: &str,
    frame_names: &HashSet<String>,
    mixin_to_frames: &HashMap<String, Vec<String>>,
) {
    if frame_names.contains(name) {
        acc.entry(name.to_string())
            .or_default()
            .entry(field.to_string())
            .or_insert_with(|| ftype.to_string());
    }
    if let Some(target_frames) = mixin_to_frames.get(name) {
        for frame in target_frames {
            if frame_names.contains(frame) {
                acc.entry(frame.clone())
                    .or_default()
                    .entry(field.to_string())
                    .or_insert_with(|| ftype.to_string());
            }
        }
    }
}


/// Infer a conservative type from a Lua RHS expression.
pub(in crate::stub_gen) fn infer_rhs_type(rhs: &str) -> String {
    let rhs = rhs.trim();
    // Strip trailing Lua comment
    let rhs = rhs.split("--").next().unwrap_or("").trim_end();

    if rhs.is_empty() || rhs == "nil" {
        return "any".to_string();
    }
    if rhs == "true" || rhs == "false" {
        return "boolean".to_string();
    }
    if rhs.starts_with("function") {
        return "function".to_string();
    }
    if rhs.starts_with('"') || rhs.starts_with('\'') || rhs.starts_with("[[") {
        return "string".to_string();
    }
    if rhs.starts_with('{') {
        return "table".to_string();
    }
    // Numeric literal
    let first = rhs.as_bytes()[0];
    if first.is_ascii_digit()
        || (first == b'-' && rhs.len() > 1 && rhs.as_bytes()[1].is_ascii_digit())
    {
        return "number".to_string();
    }

    "any".to_string()
}

// ── Classic stubs generation ──────────────────────────────────────────────────


/// Scan all .lua files under `Interface/` for top-level global constant assignments only.
/// Returns name → (type, value_literal).
///
/// Use `scan_interface_lua_combined` when you also need global function names, to avoid
/// a second traversal of the same directory tree.
pub(in crate::stub_gen) fn scan_framexml_constants(ui_source_dir: &Path) -> HashMap<String, (String, String)> {
    scan_interface_lua_combined(ui_source_dir).0
}


/// Scan FrameXML Lua source files for utility table and mixin definitions.
///
/// Discovers three patterns from column-0 definitions:
/// - `function Table.Method(params)` — dot methods on utility tables
/// - `function Table:Method(params)` — colon methods on mixin classes
/// - `Table.Field = GenerateClosure(CreateAndInitFromMixin, Mixin)` — factory closures
///
/// Returns a map of table name → discovered methods/factories. Tables with at least
/// one colon method are flagged as mixins (emitted as `@class` during generation).
/// Tables with no methods and no factory closures are pruned.
///
/// **Caller is responsible for ordering `ui_source_dirs` by priority** (retail first,
/// then classic flavors). The cross-file fold below is first-writer-wins, so listing
/// retail first keeps retail method signatures authoritative while classic branches
/// contribute only mixins/methods absent from retail (e.g. classic-only UI like
/// `AuctionPostMixin`). A method retail's table inherits from the mixins it is built
/// from (`CreateFromMixins`) is not absent: classic defines
/// `VignettePinMixin:OnMouseEnter` on the class itself, retail inherits it from
/// `VignettePinBaseMixin`, and the classic copy would shadow the inherited method.
/// Ketho's stubs are retail-only, so scanning the classic clones here is the sole
/// source of classic mixin/template method coverage.
pub(in crate::stub_gen) fn scan_framexml_utility_tables(ui_source_dirs: &[&Path]) -> HashMap<String, UtilTableInfo> {
    use rayon::prelude::*;

    let dot_func_re = regex_lite::Regex::new(
        r"(?m)^function\s+([A-Z]\w+)\.(\w+)\s*\(([^)]*)\)"
    ).unwrap();
    let colon_method_re = regex_lite::Regex::new(
        r"(?m)^function\s+([A-Z]\w+):(\w+)\s*\(([^)]*)\)"
    ).unwrap();
    let factory_re = regex_lite::Regex::new(
        r"(?m)^([A-Z]\w+)\.(\w+)\s*=\s*GenerateClosure\s*\(\s*CreateAndInitFromMixin\s*,\s*([A-Z]\w+)\s*\)"
    ).unwrap();
    // `Table = CreateFromMixins(A, B)` / `Table = Mixin({}, A, B)`: the mixins copied
    // into the table, up to an inline table argument (`CreateFromMixins(A, { … })`).
    let mixin_parents_re = regex_lite::Regex::new(
        r"(?m)^([A-Z]\w+)\s*=\s*(?:CreateFromMixins\s*\(|Mixin\s*\(\s*\{\s*\}\s*,)([^){]*)"
    ).unwrap();

    // Collect Lua files across every branch in priority order. Retail dirs listed
    // first win the first-writer-wins fold for any method defined in multiple branches.
    // The first branch's files are `lua_files[..first_branch_files]`.
    let mut lua_files = Vec::new();
    let mut first_branch_files = 0;
    for (i, dir) in ui_source_dirs.iter().enumerate() {
        let interface_dir = dir.join("Interface");
        if interface_dir.is_dir() {
            collect_lua_paths(&interface_dir, &mut lua_files);
        }
        if i == 0 {
            first_branch_files = lua_files.len();
        }
    }
    if lua_files.is_empty() {
        return HashMap::default();
    }

    // Scan each file into a local map in parallel, then fold with the same
    // dedup semantics (rayon preserves path order in collect). Each file also
    // yields its tables' mixin parents.
    type Partial = (HashMap<String, UtilTableInfo>, Vec<(String, Vec<String>)>);
    let partials: Vec<Partial> = lua_files.par_iter().map(|path| {
        let mut tables: HashMap<String, UtilTableInfo> = HashMap::default();
        let mut parents = Vec::new();
        let Ok(content) = std::fs::read_to_string(path) else { return (tables, parents) };

        for cap in mixin_parents_re.captures_iter(&content) {
            // Global mixins only (capitalized, as `Table` is): never a local table.
            let mixins: Vec<String> = cap[2].split(',')
                .map(str::trim)
                .filter(|m| m.starts_with(|c: char| c.is_ascii_uppercase())
                    && m.chars().all(|c| c.is_alphanumeric() || c == '_'))
                .map(str::to_string)
                .collect();
            if !mixins.is_empty() {
                parents.push((cap[1].to_string(), mixins));
            }
        }

        for cap in dot_func_re.captures_iter(&content) {
            let table_name = cap.get(1).unwrap().as_str();
            let method_name = cap.get(2).unwrap().as_str();
            let params_raw = cap.get(3).unwrap().as_str();
            let params = parse_param_list(params_raw);

            let info = tables.entry(table_name.to_string()).or_default();
            // Avoid duplicate methods (same method defined across multiple classic/retail branches).
            if !info.methods.iter().any(|m| m.name == method_name && !m.is_method) {
                info.methods.push(UtilMethod {
                    name: method_name.to_string(),
                    params,
                    is_method: false,
                });
            }
        }

        for cap in colon_method_re.captures_iter(&content) {
            let table_name = cap.get(1).unwrap().as_str();
            let method_name = cap.get(2).unwrap().as_str();
            let params_raw = cap.get(3).unwrap().as_str();
            let params = parse_param_list(params_raw);

            let info = tables.entry(table_name.to_string()).or_default();
            info.is_mixin = true;
            if !info.methods.iter().any(|m| m.name == method_name && m.is_method) {
                info.methods.push(UtilMethod {
                    name: method_name.to_string(),
                    params,
                    is_method: true,
                });
            }
        }

        for cap in factory_re.captures_iter(&content) {
            let table_name = cap.get(1).unwrap().as_str();
            let field_name = cap.get(2).unwrap().as_str();
            let mixin_name = cap.get(3).unwrap().as_str();

            let info = tables.entry(table_name.to_string()).or_default();
            if !info.factory_closures.iter().any(|f| f.field_name == field_name) {
                info.factory_closures.push(FactoryClosure {
                    field_name: field_name.to_string(),
                    mixin_name: mixin_name.to_string(),
                });
            }
        }

        (tables, parents)
    }).collect();

    // The first branch's mixin parents, and the method names each of its tables defines.
    let mut first_parents: HashMap<String, Vec<String>> = HashMap::default();
    let mut first_methods: HashMap<String, HashSet<String>> = HashMap::default();
    for (file_tables, file_parents) in &partials[..first_branch_files] {
        for (name, mixins) in file_parents {
            let list = first_parents.entry(name.clone()).or_default();
            for mixin in mixins {
                if !list.contains(mixin) {
                    list.push(mixin.clone());
                }
            }
        }
        for (name, info) in file_tables {
            first_methods.entry(name.clone()).or_default().extend(info.methods.iter().map(|m| m.name.clone()));
        }
    }
    // Whether the first branch's `table` gets `method` from a mixin it is built from.
    let inherited_in_first_branch = |table: &str, method: &str| -> bool {
        let mut visited: HashSet<&str> = HashSet::from_iter([table]);
        let mut stack: Vec<&str> = first_parents.get(table).into_iter().flatten().map(String::as_str).collect();
        while let Some(mixin) = stack.pop() {
            if !visited.insert(mixin) {
                continue;
            }
            if first_methods.get(mixin).is_some_and(|methods| methods.contains(method)) {
                return true;
            }
            stack.extend(first_parents.get(mixin).into_iter().flatten().map(String::as_str));
        }
        false
    };

    let mut tables: HashMap<String, UtilTableInfo> = HashMap::default();
    // Persistent seen-sets per table name: track which (name, is_method) pairs and
    // factory-closure field names have already been added across all partials.
    // Avoids O(n²) linear scans of the accumulated Vec on each insert.
    let mut seen_methods: HashMap<String, HashSet<(String, bool)>> = HashMap::default();
    let mut seen_closures: HashMap<String, HashSet<String>> = HashMap::default();
    for (i, (partial, _)) in partials.into_iter().enumerate() {
        let later_branch = i >= first_branch_files;
        for (table_name, src) in partial {
            let info = tables.entry(table_name.clone()).or_default();
            // OR-merge: a table with colon methods in ANY branch becomes a mixin.
            // In theory a retail dot-only namespace could be promoted if classic adds a
            // colon method, but in practice no such table exists across the three branches.
            info.is_mixin |= src.is_mixin;
            // Cross-file dedup: first file that defines a (name, is_method) pair
            // wins. Prevents duplicate @field stubs when the same method appears in
            // multiple FrameXML files. (The per-file loop does not perform this dedup
            // — it is new behavior introduced in the fold.)
            let methods_seen = seen_methods.entry(table_name.clone()).or_default();
            for m in src.methods {
                let key = (m.name.clone(), m.is_method);
                if methods_seen.contains(&key) {
                    continue;
                }
                if later_branch && inherited_in_first_branch(&table_name, &m.name) {
                    if info.parents.is_empty() {
                        info.parents = first_parents[&table_name].clone();
                    }
                    continue;
                }
                methods_seen.insert(key);
                info.methods.push(m);
            }
            // Cross-file dedup: first file that defines a factory closure wins.
            let closures_seen = seen_closures.entry(table_name).or_default();
            for f in src.factory_closures {
                if closures_seen.insert(f.field_name.clone()) {
                    info.factory_closures.push(f);
                }
            }
        }
    }

    // Prune tables with no methods and no factory closures. A table whose methods
    // were all left out for its parents to provide is kept, for its class to declare them.
    tables.retain(|_, info| !info.methods.is_empty() || !info.factory_closures.is_empty() || !info.parents.is_empty());

    tables
}


/// Parse a comma-separated parameter list from a function signature.
pub(in crate::stub_gen) fn parse_param_list(raw: &str) -> Vec<String> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    raw.split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}



