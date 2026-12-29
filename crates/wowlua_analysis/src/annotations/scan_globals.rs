use crate::collections::{HashMap, HashSet};
use std::path::Path;
use crate::ast::{AstNode, Assign, BinaryExpression, Block, Statement, Expression, ExpressionList, FunctionCall, Operator,
    LocalAssign, FunctionDefinition, ForCountLoop, ForInLoop, ParameterList};
use crate::syntax::SyntaxKind;
use crate::syntax::{SyntaxNode, NodeOrToken};
use super::{
    AnnotationType, ParamInfo, Visibility, STRING_INDEX_ENTRY, ANY_INDEX_ENTRY,
    extract_annotations, default_visibility_for_name,
};
use super::annotation_types::{parse_overload, OverloadSig};
use super::function_locals::{FunctionBinding, FunctionLocals, is_call_local_key};
use super::annotation_scanning::{
    ADDON_NS_NAME, CallArgRefs, CtorField, ExternalGlobal, ExternalGlobalKind, FieldValueKind, InferredTypeCategory,
    is_select_varargs, collect_statements_recursive, infer_type_category, receiver_name,
    build_var_to_class, funcall_has_chained_receiver,
};
use crate::syntax::stack::ensure_sufficient_stack;

/// First string-literal argument of `call`'s (outer) argument list — used as a
/// class-name hint for defclass resolution (`DefineClass("X")`).
///
/// Returns `None` for a chained receiver (`Inner("X"):Outer(...)`): the outer
/// method transforms the type, so the inner string names the *receiver*, not the
/// field's class (`LibStub("CallbackHandler-1.0"):New()` yields a registry, not
/// the library). Forwarding it would let the class-name fallback in
/// `build_on_stubs` mis-resolve the field to that receiver class. The guard lives
/// here so both sites feeding this hint stay consistent: the direct
/// `ns.field = call()` path and the `local x = call(); ns.field = x` forwarding
/// path (`local_call_origins`). (The sibling `local x = getter():M("Class")` case,
/// where the *local itself* is mis-typed as the class, is guarded separately at the
/// `class_vars` defclass-heuristic site.)
fn first_string_literal_arg(call: &FunctionCall<'_>) -> Option<String> {
    if funcall_has_chained_receiver(call) {
        return None;
    }
    call.arguments().and_then(|al| {
        let args = al.expressions();
        if let Some(Expression::Literal(lit)) = args.first() {
            lit.get_string().map(|s| s.trim_matches(|c| c == '"' || c == '\'').to_string())
        } else {
            None
        }
    })
}

/// Every argument's value when all of a call's arguments are string literals
/// (the members of an `@returns-enum` call), else empty.
fn literal_call_args(call: &FunctionCall<'_>) -> Vec<String> {
    super::annotation_scanning::string_literal_call(call)
        .map(|c| c.args.into_iter().map(|(value, _)| value).collect())
        .unwrap_or_default()
}

/// For the `Ident("Name"):Method(...)` idiom — a plain (non-colon) call on a
/// string literal, itself invoked with a colon method — return `(Name, Method)`.
/// This is the ubiquitous LibStub / registry-accessor pattern
/// (`LibStub("AceLocale-3.0"):GetLocale(...)`): the receiver `Lib("Name")` is the
/// class named by its string-literal argument, so the field's type is `Method`'s
/// return on class `Name`. Returning `[Name, Method]` lets `resolve_funcall_chain`
/// walk class `Name` to method `Method` and recover the precise return type — and
/// because the chain *starts from the string* (never a global function name), it
/// sidesteps the trailing-method-name-shadows-a-global mis-resolution that makes
/// the general chained-receiver case unrecoverable.
///
/// Tightly shaped to that idiom: the receiver must be the *direct* receiver of the
/// outer method call AND itself a bare `Ident(...)` call (no colon, no further
/// nested receiver) with a string-literal first argument. Any other chained form
/// (`Foo():M()`, `A:B("x"):M()`, `Lib("x").field:M()`, `Lib("x")[k]:M()`) returns
/// `None` and stays unresolvable: for the wrapped-navigation forms the field's type
/// is `M`'s return on the type of `x.field` / `x[k]` (often unknown), NOT on the
/// library, so resolving it as `Lib("x"):M()` would assert a wrong concrete type.
/// A bogus `Name` (not actually a class) simply fails the chain walk and falls to
/// the refineable placeholder.
pub(crate) fn string_keyed_receiver_method(call: &FunctionCall<'_>) -> Option<(String, String)> {
    let ident = call.identifier()?;
    if !ident.is_call_to_self() {
        return None;
    }
    let method = ident.names().last()?.clone();
    // The receiver is the first non-argument child of the outer MethodCall node. It
    // must cast *directly* to a `FunctionCall` — do NOT use `nested_receiver_call`,
    // whose fallback descends through a wrapping `DotAccess`/`BracketAccess` to an
    // inner call and would silently drop the navigation (mis-resolving
    // `Lib("x").field:M()` as `Lib("x"):M()`). A `DotAccess`/`BracketAccess` prefix
    // fails the cast and bails.
    let recv = ident.syntax().children()
        .find(|child| ExpressionList::cast(*child).is_none())
        .and_then(FunctionCall::cast)?;
    let recv_ident = recv.identifier()?;
    if recv_ident.is_call_to_self() || nested_receiver_call(&recv).is_some() {
        return None;
    }
    let recv_class = extract_first_string_arg(&recv)?;
    Some((recv_class, method))
}

/// The canonicalized callee name-chain AND the defclass string-arg hint to record
/// for a `field = call(...)` / `X = call(...)` RHS. Both are empty/`None` when the
/// receiver is itself a call (`Foo():M()`) or the callee has no name identifier
/// (`(cond and F1 or F2)(...)`) — except the `Lib("Name"):Method(...)` idiom, which
/// resolves to the chain `[Name, Method]` (see [`string_keyed_receiver_method`]).
///
/// For a general chained receiver `ident.names()` collapses to just the trailing
/// method name, dropping the receiver — that bare name then mis-resolves in
/// `resolve_funcall_chain` as a *global* function of the same name (e.g. the WoW
/// API global `GetLocale()` shadowing an AceLocale `:GetLocale()` method,
/// yielding a bogus `string`). An anonymous callee has no usable name at all.
/// Either way an empty chain makes `resolve_funcall_chain` bail, so the field
/// falls to the refineable table placeholder and per-file resolution supplies the
/// precise type.
///
/// The string-arg hint (`first_string_literal_arg`, the `DefineClass("X")`
/// class-name heuristic) is paired here so it is returned ONLY alongside a
/// non-empty chain: `first_string_literal_arg`'s own guard suppresses chained
/// receivers but NOT the anonymous-callee case, so returning it unconditionally
/// would let `(cond and F1 or F2)("Class")` mis-type the field to `Class` via the
/// class-name fallback in `build_on_stubs`. A genuine named-defclass call
/// (`DefineClass("X")`) keeps its hint.
///
/// The chain root is canonicalized to the addon-namespace sentinel / declared
/// class / local-type name ([`FileNames::renamed`]), a field alias's to its path
/// ([`collect_field_aliases`]), so cross-file resolution can find it.
fn scan_funcall_callee(call: &FunctionCall<'_>, file_names: &FileNames<'_>) -> (Vec<String>, Option<String>) {
    if funcall_has_chained_receiver(call) {
        // The `Lib("Name"):Method(...)` idiom is recoverable: emit `[Name, Method]`
        // so build_on_stubs walks class `Name` to `Method`. All other chained
        // receivers stay unresolvable (empty chain → refineable placeholder).
        if let Some((recv_class, method)) = string_keyed_receiver_method(call) {
            return (vec![recv_class, method], None);
        }
        return (Vec::new(), None);
    }
    let mut names = call.identifier().map(|ident| ident.names()).unwrap_or_default();
    if names.is_empty() {
        return (Vec::new(), None);
    }
    if let Some((path, decl)) = file_names.field_aliases.get(&names[0])
        && u32::from(call.syntax().text_range().start()) >= *decl
    {
        names.splice(0..1, path.iter().cloned());
    }
    (file_names.renamed(names), first_string_literal_arg(call))
}

/// How the file's names read in other files: the renames of a root
/// ([`Self::renamed`]), and every name the file declares `local`.
struct FileNames<'a> {
    addon_ns_var: Option<&'a str>,
    class_vars: &'a HashMap<String, String>,
    local_type_vars: &'a HashMap<String, String>,
    /// Every `local` the file declares, with or without an initializer.
    locals: &'a HashSet<String>,
    /// The `locals` declared once as the global of the same name (`local
    /// CreateFrame = CreateFrame`) and never assigned again: that global stands in
    /// for them.
    global_aliases: &'a HashSet<String>,
    /// The `locals` bound to a field path ([`collect_field_aliases`]).
    field_aliases: &'a FieldAliases,
    /// The `class_vars` a call names by its string argument (`local w =
    /// F("Name")`): what the file writes through them is the class's only if the
    /// callee's declaration names a class by that argument, which the build
    /// decides (`settle_call_classes`). No value is typed by it in a workspace
    /// (`ExternalGlobal::inferred_type`).
    call_classes: &'a HashSet<String>,
}

impl FileNames<'_> {
    /// Whether `root`, as written, is a file local no rename covers — not the
    /// addon namespace, nor a `@class` or `@type` local the scan spells by its
    /// class or type, nor an alias of the same-named global: a same-named global
    /// must not stand in for it.
    fn is_unrenamed_local(&self, root: &str) -> bool {
        self.locals.contains(root)
            && !self.global_aliases.contains(root)
            && self.addon_ns_var != Some(root)
            && !self.class_vars.contains_key(root)
            && !self.local_type_vars.contains_key(root)
    }

    /// Whether a callee rooted at `root`, as written, is a file local's that no
    /// rename covers ([`Self::is_unrenamed_local`]) nor a field alias spells by its
    /// path ([`scan_funcall_callee`]): a same-named global must not type it.
    fn is_local_callee_root(&self, root: &str) -> bool {
        self.is_unrenamed_local(root) && !self.field_aliases.contains_key(root)
    }

    /// Whether `call`'s callee is rooted at a file local ([`Self::is_local_callee_root`]).
    fn local_callee(&self, call: &FunctionCall<'_>) -> bool {
        !funcall_has_chained_receiver(call)
            && call.identifier()
                .and_then(|ident| ident.names().into_iter().next())
                .is_some_and(|root| self.is_local_callee_root(&root))
    }

    /// Whether other files can look up the value `names` reads: not rooted at a
    /// file local no rename covers, nor at a class a call's string argument names.
    fn names_global(&self, names: &[String]) -> bool {
        names.first().is_some_and(|root| !self.call_classes.contains(root) && !self.is_unrenamed_local(root))
    }

    /// `names` with its root spelled as other files see it ([`Self::renamed_root`]).
    fn renamed(&self, mut names: Vec<String>) -> Vec<String> {
        if let Some(root) = names.first_mut() {
            *root = self.renamed_root(root);
        }
        names
    }

    /// `root` spelled as other files see it: the addon namespace's sentinel, a
    /// `@class` local's class, a `@type` local's type.
    fn renamed_root(&self, root: &str) -> String {
        if self.addon_ns_var == Some(root) {
            ADDON_NS_NAME.to_string()
        } else if let Some(cn) = self.class_vars.get(root) {
            cn.clone()
        } else if let Some(type_name) = self.local_type_vars.get(root) {
            type_name.clone()
        } else {
            root.to_string()
        }
    }

    /// The [`CallArgRefs`] of `call`: each argument that is a name or a field path
    /// other files can look up, renamed.
    fn arg_refs(&self, call: &FunctionCall<'_>) -> CallArgRefs {
        self.arg_refs_except(call, |_| false)
    }

    /// [`Self::arg_refs`], without the arguments `local` says a function declares.
    fn arg_refs_except(&self, call: &FunctionCall<'_>, local: impl Fn(&crate::ast::Identifier<'_>) -> bool) -> CallArgRefs {
        let Some(args) = call.arguments() else { return Vec::new() };
        let receiver = call.identifier().is_some_and(|ident| ident.is_call_to_self());
        let mut refs: CallArgRefs = receiver.then_some(None).into_iter().collect();
        refs.extend(args.expressions().into_iter().map(|arg| match arg {
            Expression::Identifier(ident) if !ident.has_non_string_bracket_in_chain() && !ident.has_prefix_expr_base() && !local(&ident) => {
                let names = ident.names();
                self.names_global(&names).then(|| self.renamed(names))
            }
            _ => None,
        }));
        if refs.iter().all(Option::is_none) {
            refs.clear();
        }
        refs
    }
}

/// What a call site in the file can see: how its names read in other files, and
/// the calls its locals were assigned. Types a call-valued table-constructor
/// entry from its callee.
struct CalleeScope<'a> {
    names: &'a FileNames<'a>,
    /// The call each local was assigned whose return the file doesn't declare.
    local_call_origins: &'a HashMap<String, FieldValueKind>,
    /// That call's callee root as written, before the renames (none for a chained
    /// receiver).
    local_call_roots: &'a HashMap<String, String>,
}

impl CalleeScope<'_> {
    /// `call` as a [`FieldValueKind::FunctionCall`] with its callee chain renamed
    /// like the file's other call sites, so the workspace build can type it from
    /// the callee's return — or `Unknown` when the callee is a file-local no rename
    /// covers.
    fn call_kind(&self, call: &FunctionCall<'_>) -> FieldValueKind {
        if self.names.local_callee(call) {
            return FieldValueKind::Unknown;
        }
        let (chain, first_string_arg) = scan_funcall_callee(call, self.names);
        FieldValueKind::FunctionCall {
            callee: chain,
            first_string_arg,
            literal_args: literal_call_args(call),
            arg_refs: self.names.arg_refs(call),
        }
    }

    /// The call the local `ident` names was assigned, as [`Self::call_kind`]
    /// gives it: a reference to the local is typed from the callee's return the
    /// way the call itself is.
    fn local_call(&self, ident: &crate::ast::Identifier<'_>) -> Option<FieldValueKind> {
        if ident.has_non_string_bracket_in_chain() || ident.has_prefix_expr_base() {
            return None;
        }
        let [name] = ident.names().try_into().ok()?;
        if self.local_call_roots.get(&name).is_some_and(|root| self.names.is_local_callee_root(root)) {
            return None;
        }
        self.local_call_origins.get(&name).cloned()
    }
}

/// How the scan types a call in a function body: as a field write at file level
/// types one, where the function declares none of the names it uses (a callee
/// rooted at a file local keeps no chain, [`FileNames::local_callee`]). A callee
/// rooted at a name the function declares is untyped (`Unknown`), except a call
/// local's whose call names a class (`f:CreateTexture()` after `local f =
/// CreateFrame("Frame")`), read through that class as a file local's is; an
/// argument such a name roots is no reference.
struct BodyCalls<'a> {
    names: &'a FileNames<'a>,
    locals: &'a FunctionLocals<'a>,
}

impl BodyCalls<'_> {
    fn call_kind(&self, call: &FunctionCall<'_>) -> FieldValueKind {
        let (mut callee, first_string_arg) = scan_funcall_callee(call, self.names);
        if !funcall_has_chained_receiver(call) && let Some(ident) = call.identifier() {
            match self.locals.root_binding(ident.syntax()) {
                // Through a local a call initializes (`f:CreateTexture()`): a call,
                // which its file types.
                Some(FunctionBinding::Call(i)) if !self.locals.call_locals[i].rebound => callee.clear(),
                Some(_) => return FieldValueKind::Unknown,
                None if self.names.local_callee(call) => callee.clear(),
                None => {}
            }
        }
        FieldValueKind::FunctionCall {
            callee,
            first_string_arg,
            literal_args: literal_call_args(call),
            arg_refs: self.names.arg_refs_except(call, |ident| self.locals.root_binding(ident.syntax()).is_some()),
        }
    }
}

/// What a field write in a function body records about its value when it is a
/// call, or a local a call initializes (see `written_value` in
/// [`scan_file_globals_with_synth`]).
struct WrittenValue {
    kind: FieldValueKind,
    returns: Vec<AnnotationType>,
    /// `ExternalGlobal::inferred_type`.
    inferred: Option<AnnotationType>,
    /// `ExternalGlobal::assigned_call_local`.
    call_local: Option<String>,
    /// `ExternalGlobal::assigned_call_offset`.
    call_offset: Option<u32>,
}

/// The class a local `call` initializes may be (`call_classes`): the one its
/// string argument names (`DefineClass("Name")`, `CreateFrame("Frame")`), which
/// the build takes only when the callee's declaration names a class by it.
/// A chained receiver is allowed only for the string-keyed navigation idiom
/// (`Base:From("Lib"):IncludeClassType("Name")` — every hop is `:Method("name")`,
/// so the local genuinely becomes the named class). An instance transform
/// (`getter():asType("Name")`) has a hop that yields a runtime instance rather
/// than a named class, so its outer string is just a parameter.
/// A first argument naming a local the file binds once to a string (`strings`,
/// `NewLibrary(MAJOR, 1)` after `local MAJOR = "Lib"`) names it too, as the
/// per-file engine reads a backtick argument through that local.
fn call_named_class(call: &FunctionCall<'_>, strings: &HashMap<String, String>) -> Option<String> {
    if funcall_has_chained_receiver(call) && !chain_is_string_keyed_navigation(call) {
        return None;
    }
    extract_string_arg_from_call_chain(call).or_else(|| extract_first_string_arg(call)).or_else(|| {
        let arg = call.arguments()?.expressions().into_iter().next()?;
        let [name]: [String; 1] = named_value(&arg)?.names().try_into().ok()?;
        strings.get(&name).cloned()
    })
}

/// The identifier `expr` is when it names a value — not an element of one (`t[k]`)
/// nor a member of an expression (`(e).f`), whose key `names()` drops.
fn named_value<'a>(expr: &Expression<'a>) -> Option<crate::ast::Identifier<'a>> {
    match expr {
        Expression::Identifier(ident) if !ident.has_non_string_bracket_in_chain() && !ident.has_prefix_expr_base() => Some(*ident),
        _ => None,
    }
}

/// Unwrap `and`/`or` chains to the effective operand for type inference.
/// `a and b` evaluates to `b` when `a` is truthy, so the effective type is `b`.
/// `a or b` evaluates to `b` when `a` is falsy (the defensive-init pattern
/// `x = x or fallback`), so `b` is the best hint for the field's type.
pub(crate) fn unwrap_logical_chain<'a>(mut expr: Expression<'a>) -> Expression<'a> {
    loop {
        if let Expression::BinaryExpression(ref bin) = expr
            && matches!(bin.kind(), Operator::And | Operator::Or)
        {
            let terms = bin.get_terms();
            if terms.len() == 2 {
                expr = terms[1];
                continue;
            }
        }
        return expr;
    }
}

/// Collect every name bound as a local *anywhere* in the file: `local` declarations,
/// `local function` names, function parameters (named and anonymous), and for-loop
/// variables — including those inside function bodies. Used to decide whether a bare
/// `X = ...` assignment nested in a function body is a genuine implicit global creation
/// (name absent from this set) or just a reassignment of a function-scoped local.
///
/// This is a deliberate file-wide over-approximation: if a name is *ever* a local in
/// the file, an assignment to it is treated as a local write and not registered as a
/// cross-file global. That conservatively avoids leaking function locals as phantom
/// globals at the cost of occasionally missing a genuine global that shadows a same-named
/// local elsewhere — the safe direction for the coarse cross-file scan.
fn collect_all_local_names(root: &SyntaxNode<'_>) -> HashSet<String> {
    let mut locals: HashSet<String> = HashSet::default();
    for node in root.descendants() {
        locals.extend(local_bindings(node));
    }
    locals
}

/// The globals the file assigns a table constructor by name (`X = { ... }`, `X = X
/// or {}`, `_G.X = {}`), anywhere: names no `local` anywhere in the file (`locals`)
/// binds.
fn collect_table_globals(root: &SyntaxNode<'_>, locals: &HashSet<String>) -> HashSet<String> {
    let mut globals: HashSet<String> = HashSet::default();
    for node in root.descendants() {
        let Some(Statement::Assign(assign)) = Statement::cast(node) else { continue };
        let (Some(var_list), Some(values)) = (assign.variable_list(), assign.expression_list()) else { continue };
        let values = values.expressions();
        for (ident, value) in var_list.identifiers().iter().zip(values) {
            if ident.has_non_string_bracket_tail() || ident.has_prefix_expr_base()
                || !matches!(unwrap_logical_chain(value), Expression::TableConstructor(_))
            {
                continue;
            }
            match ident.names().as_slice() {
                [name] if !locals.contains(name) => { globals.insert(name.clone()); }
                [g, name] if g == "_G" => { globals.insert(name.clone()); }
                _ => {}
            }
        }
    }
    globals
}

/// [`classify_ctor_entry`] for a constructor a function body writes: a call is typed
/// as the body's calls are ([`BodyCalls`]), and a name, which may be one the function
/// declares, not at all.
fn classify_body_ctor_entry(field: SyntaxNode<'_>, value: &Expression<'_>, scope: &CalleeScope<'_>, body_calls: &BodyCalls<'_>) -> FieldValueKind {
    match value {
        Expression::TableConstructor(tc) => FieldValueKind::Table(
            ctor_entry_kinds(tc, |field, value| ensure_sufficient_stack(|| classify_body_ctor_entry(field, value, scope, body_calls)))
                .into_iter()
                .map(|f| (f.name, f.kind))
                .collect(),
        ),
        Expression::FunctionCall(call) if constructor_entry_type(field, value).is_none() => body_calls.call_kind(call),
        _ => classify_expression_value_kind(value, scope),
    }
}

/// The names `node` binds as locals (`local`/`local function`/params/for-vars).
pub(super) fn local_bindings(node: SyntaxNode<'_>) -> Vec<String> {
    match node.kind() {
        SyntaxKind::LocalAssignStatement => LocalAssign::cast(node)
            .and_then(|assign| assign.name_list())
            .map(|name_list| name_list.names())
            .unwrap_or_default(),
        SyntaxKind::FunctionDefinition => FunctionDefinition::cast(node)
            .filter(|func| func.is_local())
            .and_then(|func| func.name())
            .into_iter().collect(),
        SyntaxKind::ParameterList => ParameterList::cast(node)
            .map(|params| params.parameters())
            .unwrap_or_default(),
        SyntaxKind::ForCountLoop => ForCountLoop::cast(node)
            .and_then(|for_loop| for_loop.name())
            .into_iter().collect(),
        SyntaxKind::ForInLoop => ForInLoop::cast(node)
            .and_then(|for_loop| for_loop.name_list())
            .map(|name_list| name_list.names())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// A local aliasing a field path (`local Foo = ns.Foo`) or its root: the path, root first,
/// and the offset of the declaration.
type FieldAliases = HashMap<String, (Vec<String>, u32)>;

/// Locals bound to the addon namespace, a `@class` table or a field path under one
/// (`local N = ns`, `local Foo = ns.Foo`, `local Sub = Foo.Sub`), once in the whole file and
/// never reassigned, so a method defined or a field written through one belongs
/// to that path (see [`expand_field_alias`]). So is a local declared without a
/// value and assigned the path in one branch, whatever else it is assigned in
/// the others but nowhere outside that `if` (`local lib; if ns.Lib then lib =
/// ns.Lib else lib = LibStub(...) end`): what is written through it after that
/// may be the path's.
fn collect_field_aliases(
    stmts: &[Statement<'_>],
    root: &SyntaxNode<'_>,
    addon_ns_var: Option<&str>,
    class_vars: &HashMap<String, String>,
    local_type_vars: &HashMap<String, String>,
) -> FieldAliases {
    let path_of = |name: &String, ident: &crate::ast::Identifier<'_>| {
        if class_vars.contains_key(name) || local_type_vars.contains_key(name)
            || ident.has_non_string_bracket_in_chain() || ident.has_prefix_expr_base()
        {
            return None;
        }
        Some(ident.names()).filter(|path| !path.is_empty())
    };
    let declared_empty: HashSet<String> = stmts.iter().filter_map(|stmt| {
        let Statement::LocalAssign(assign) = stmt else { return None };
        let [name]: [String; 1] = assign.name_list()?.names().try_into().ok()?;
        assign.expression_list().is_none_or(|exprs| exprs.expressions().is_empty()).then_some(name)
    }).collect();
    // (name, path, offset, for one bound in a branch the `if` holding it)
    let candidates: Vec<(String, Vec<String>, u32, Option<SyntaxNode<'_>>)> = stmts.iter().filter_map(|stmt| {
        let (names, exprs, branch) = match stmt {
            Statement::LocalAssign(assign) => (assign.name_list()?.names(), assign.expression_list()?.expressions(), None),
            Statement::Assign(assign) => {
                let idents = assign.variable_list()?.identifiers();
                let [ident] = idents.as_slice() else { return None };
                if ident.has_non_string_bracket_tail() || ident.has_prefix_expr_base() {
                    return None;
                }
                let branch = assign.syntax().ancestors().find(|a| a.kind() == SyntaxKind::IfChain).unwrap_or(assign.syntax());
                (ident.names(), assign.expression_list()?.expressions(), Some(branch))
            }
            _ => return None,
        };
        let ([name], [Expression::Identifier(ident)]) = (names.as_slice(), exprs.as_slice()) else { return None };
        if branch.is_some() && !declared_empty.contains(name) {
            return None;
        }
        let path = path_of(name, ident)?;
        Some((name.clone(), path, u32::from(stmt.syntax().text_range().start()), branch))
    }).collect();
    let mut aliases = FieldAliases::default();
    if candidates.is_empty() {
        return aliases;
    }
    // `names()` drops a non-string bracket key and a prefix-expression base, so
    // `Foo[1] = v` and `(e).Foo = v` read as `Foo` without rebinding it.
    let reassigned = |node: SyntaxNode<'_>| -> Vec<String> {
        Assign::cast(node).and_then(|assign| assign.variable_list())
            .map(|vl| vl.identifiers().iter()
                .filter(|ident| !ident.has_non_string_bracket_tail() && !ident.has_prefix_expr_base())
                .map(|ident| ident.names())
                .filter(|names| names.len() == 1).flatten().collect())
            .unwrap_or_default()
    };
    let mut bindings: HashMap<String, usize> = HashMap::default();
    let mut declarations: HashMap<String, usize> = HashMap::default();
    for node in root.descendants() {
        for name in local_bindings(node) {
            *declarations.entry(name.clone()).or_default() += 1;
            *bindings.entry(name).or_default() += 1;
        }
        for name in reassigned(node) {
            *bindings.entry(name).or_default() += 1;
        }
    }
    let branch_bound = |name: &String| candidates.iter().filter(|(n, .., branch)| branch.is_some() && n == name).count();
    for (name, mut path, offset, branch) in candidates.iter().cloned() {
        // A local bound in a branch is assigned nowhere outside the `if` holding it.
        let bound = match branch {
            Some(branch) => declarations.get(&name) == Some(&1)
                && branch_bound(&name) == 1
                && bindings.get(&name).copied() == Some(1 + branch.descendants().map(|n| reassigned(n).iter().filter(|r| **r == name).count()).sum::<usize>()),
            None => bindings.get(&name) == Some(&1),
        };
        if !bound {
            continue;
        }
        if let Some((root_path, _)) = aliases.get(&path[0]) {
            path.splice(0..1, root_path.iter().cloned());
        } else if addon_ns_var != Some(path[0].as_str()) && !class_vars.contains_key(&path[0]) {
            continue;
        }
        aliases.insert(name, (path, offset));
    }
    aliases
}

/// Rewrite a name chain rooted at a field alias (`Foo.x`, given `local Foo =
/// ns.Foo`) to the aliased path (`ns.Foo.x`) when `offset` follows the alias.
fn expand_field_alias(names: &mut Vec<String>, aliases: &FieldAliases, offset: u32) {
    if names.len() >= 2
        && let Some((path, decl)) = aliases.get(&names[0])
        && offset >= *decl
    {
        names.splice(0..1, path.iter().cloned());
    }
}

/// Locals bound once in the whole file, at file level, to a global (`local MT =
/// MyAddon`, `local MT = _G.MyAddon`), never reassigned: the global, and the
/// offset of the declaration. A function defined through one is the global's, as
/// one defined by its name is (`Method`), and so is a field written
/// (`ExternalGlobalKind::ForeignField`).
type GlobalAliases = HashMap<String, (String, u32)>;

fn collect_global_aliases(stmts: &[Statement<'_>], root: &SyntaxNode<'_>, locals: &HashSet<String>) -> GlobalAliases {
    let candidates: Vec<(String, String, u32)> = stmts.iter().filter_map(|stmt| {
        let Statement::LocalAssign(assign) = stmt else { return None };
        let names = assign.name_list()?.names();
        let exprs = assign.expression_list()?.expressions();
        let ([name], [Expression::Identifier(ident)]) = (names.as_slice(), exprs.as_slice()) else { return None };
        if ident.has_non_string_bracket_in_chain() || ident.has_prefix_expr_base() {
            return None;
        }
        let global = match ident.names().as_slice() {
            // `local _G = _G`: its fields are the globals.
            [g] if g == "_G" => return None,
            [global] if global == name || !locals.contains(global) => global.clone(),
            // `_G.X` / `_G["X"]` is the global whatever the file's locals are.
            [g, global] if g == "_G" && !locals.contains(g) => global.clone(),
            _ => return None,
        };
        Some((name.clone(), global, u32::from(assign.syntax().text_range().start())))
    }).collect();
    let mut aliases = GlobalAliases::default();
    if candidates.is_empty() {
        return aliases;
    }
    let bindings = name_bindings(root);
    for (name, global, offset) in candidates {
        // An assignment above the declaration is the global's (`X = {}`, `local X = X`).
        let bound = bindings.get(&name).is_some_and(|b| b.declarations == 1 && b.assignments.iter().all(|&at| at < offset));
        if bound {
            aliases.insert(name, (global, offset));
        }
    }
    aliases
}

/// Where a file binds a name ([`name_bindings`]).
#[derive(Default)]
struct NameBindings {
    /// How many `local`s, parameters, loop variables and `local function`s declare it.
    declarations: usize,
    /// The offsets of the assignments of the bare name.
    assignments: Vec<u32>,
}

/// The bindings of each name anywhere in the file.
fn name_bindings(root: &SyntaxNode<'_>) -> HashMap<String, NameBindings> {
    let mut bindings: HashMap<String, NameBindings> = HashMap::default();
    for node in root.descendants() {
        let reassigned: Vec<String> = Assign::cast(node).and_then(|assign| assign.variable_list())
            .map(|vl| vl.identifiers().iter()
                .filter(|ident| !ident.has_non_string_bracket_tail() && !ident.has_prefix_expr_base())
                .map(|ident| ident.names())
                .filter(|names| names.len() == 1).flatten().collect())
            .unwrap_or_default();
        for name in local_bindings(node) {
            bindings.entry(name).or_default().declarations += 1;
        }
        for name in reassigned {
            bindings.entry(name).or_default().assignments.push(u32::from(node.text_range().start()));
        }
    }
    bindings
}

/// The global a field write rooted at `root` at `offset` writes through a global
/// alias (`MT.x = v` after `local MT = MyAddon`).
fn aliased_global<'g>(aliases: &'g GlobalAliases, root: &str, offset: u32) -> Option<&'g str> {
    aliases.get(root).filter(|(_, decl)| offset >= *decl).map(|(global, _)| global.as_str())
}

/// The existence-only write of the field `names` (root first) through a global
/// another file may build (`ExternalGlobalKind::ForeignField`), at `stmt` (the
/// assignment, or the function definition defining the field).
fn foreign_field_global(names: &[String], stmt: SyntaxNode<'_>, ident: &crate::ast::Identifier<'_>, in_function: bool, annotated: bool, source_path: Option<std::path::PathBuf>) -> ExternalGlobal {
    let range = stmt.text_range();
    let (name_start, name_end) = ident.syntax().descendants_with_tokens()
        .filter_map(|c| match c {
            NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => {
                let r = t.text_range();
                Some((u32::from(r.start()), u32::from(r.end())))
            }
            _ => None,
        })
        .last()
        .unwrap_or((u32::from(range.start()), u32::from(range.end())));
    let intermediates = names[1..names.len() - 1].to_vec();
    let field = names[names.len() - 1].clone();
    ExternalGlobal {
        source_path,
        def_start: u32::from(range.start()),
        def_end: u32::from(range.end()),
        name_start,
        name_end,
        in_function,
        annotated,
        ..ExternalGlobal::bare(names[0].clone(), ExternalGlobalKind::ForeignField(intermediates, field))
    }
}

/// Whether an author annotation types target `index` of `assign`, whose value is
/// `value`: a `---@type` (preceding, trailing or inline) for it, or a `---@class`
/// on the first, as the build reads one for the write (`ExternalGlobal::annotated`).
fn target_annotated(assign: &Assign<'_>, index: usize, value: Option<&Expression<'_>>) -> bool {
    super::annotation_scanning::AssignTargetTypes::new(assign.syntax()).get(index, value).is_some()
        || (index == 0 && extract_annotations(assign.syntax()).class.is_some())
}

/// Extract the kinds of a table constructor's entries for `FieldValueKind::Table`
/// (see [`ctor_entry_kinds`]).
fn extract_table_field_kinds(tc: &crate::ast::TableConstructor<'_>, scope: &CalleeScope<'_>) -> Vec<(String, FieldValueKind)> {
    ctor_entry_kinds(tc, |field, value| classify_ctor_entry(field, value, scope))
        .into_iter()
        .map(|f| (f.name, f.kind))
        .collect()
}

/// [`extract_table_field_kinds`] for a global's constructor, each entry with its
/// key range for go-to-definition.
fn extract_ctor_fields(tc: &crate::ast::TableConstructor<'_>, scope: &CalleeScope<'_>) -> Vec<CtorField> {
    ctor_entry_kinds(tc, |field, value| classify_ctor_entry(field, value, scope))
        .into_iter()
        .map(|f| CtorField { kind: nil_entries_unknown(f.kind), ..f })
        .collect()
}

/// The [`named_ctor_entry`]s of a table constructor, each of the kind `classify`
/// gives it, then its [`index_entry`] (a literal's value dropped).
fn ctor_entry_kinds<'a>(
    tc: &crate::ast::TableConstructor<'a>,
    mut classify: impl FnMut(SyntaxNode<'a>, &Expression<'a>) -> FieldValueKind,
) -> Vec<CtorField> {
    fn without_values(kind: FieldValueKind) -> FieldValueKind {
        match kind {
            FieldValueKind::String(_) => FieldValueKind::String(None),
            FieldValueKind::Number(_) => FieldValueKind::Number(None),
            FieldValueKind::Table(entries) => FieldValueKind::Table(
                entries.into_iter().map(|(name, kind)| (name, without_values(kind))).collect(),
            ),
            other => other,
        }
    }
    fn join(a: FieldValueKind, b: FieldValueKind) -> FieldValueKind {
        match (a, b) {
            (FieldValueKind::Table(a), FieldValueKind::Table(b)) => {
                join_fields(a, b, join).map_or(FieldValueKind::Unknown, FieldValueKind::Table)
            }
            (a, b) if a == b => a,
            _ => FieldValueKind::Unknown,
        }
    }
    let mut entries = Vec::new();
    let (mut keyed, mut other) = (false, false);
    for field in tc.fields() {
        let Some((name, value, range)) = named_ctor_entry(&field) else {
            other = true;
            continue;
        };
        keyed |= field.kind().is_none();
        entries.push(CtorField { name, kind: classify(field.syntax(), &value), range });
    }
    let elements = entries.iter()
        .filter(|f| f.kind != FieldValueKind::Nil)
        .map(|f| without_values(f.kind.clone()));
    if let Some((name, kind)) = index_entry(other && !entries.is_empty(), keyed, elements, FieldValueKind::Unknown, join) {
        entries.push(CtorField { name: name.to_string(), kind, range: (0, 0) });
    }
    entries
}

/// The index entry of a table constructor's shape, typing its dynamic reads: with
/// named entries and entries no shape carries (`other`: positional ones, another
/// `[key]`), the [`ANY_INDEX_ENTRY`] of `unknown`, so the named entries' types
/// don't stand in for the others; with `["k"] = v` entries (`keyed`), the
/// [`STRING_INDEX_ENTRY`] of its named entries' types (`elements`, `k = v` and
/// `["k"] = v` alike, a `nil` one, which clears its key, left out) joined: equal
/// ones, records of the same fields field by field, else `unknown`. None for a
/// record. A constructor with no named entries has no shape: its table stays a
/// plain `table`.
fn index_entry<T>(
    other: bool,
    keyed: bool,
    elements: impl Iterator<Item = T>,
    unknown: T,
    join: impl Fn(T, T) -> T,
) -> Option<(&'static str, T)> {
    if other {
        return Some((ANY_INDEX_ENTRY, unknown));
    }
    if !keyed {
        return None;
    }
    Some((STRING_INDEX_ENTRY, elements.reduce(join)?))
}

/// Two records' fields `a` and `b` joined field by field with `join`, when they
/// name the same fields.
fn join_fields<T>(a: Vec<(String, T)>, mut b: Vec<(String, T)>, join: impl Fn(T, T) -> T + Copy) -> Option<Vec<(String, T)>> {
    if a.len() != b.len() {
        return None;
    }
    a.into_iter()
        .map(|(name, x)| {
            let (_, y) = b.swap_remove(b.iter().position(|(n, _)| *n == name)?);
            Some((name, join(x, y)))
        })
        .collect()
}

/// A constructor entry's name, value and key range when it sets a named field:
/// `name = v`, or `["name"] = v`, which sets the same field. Positional entries
/// and any other `[key]` have none.
fn named_ctor_entry<'a>(field: &crate::ast::Field<'a>) -> Option<(String, Expression<'a>, (u32, u32))> {
    let (name, value, key) = match field.kind() {
        Some(crate::ast::FieldKind::Named { name, value }) => {
            let key = field.syntax().children_with_tokens()
                .find_map(|c| match c {
                    NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => Some(t.text_range()),
                    _ => None,
                })
                .unwrap_or_else(|| field.syntax().text_range());
            (name, value, key)
        }
        Some(crate::ast::FieldKind::Positional(_)) => return None,
        None => {
            let node = field.syntax();
            let name = crate::ast::extract_bracket_string_key(node)?;
            let mut exprs = node.children().filter_map(Expression::cast);
            let key = exprs.next()?.syntax().text_range();
            (name, exprs.next()?, key)
        }
    };
    Some((name, value, (u32::from(key.start()), u32::from(key.end()))))
}

/// The kind of one named table-constructor entry (`field`, whose value is
/// `value`). A call the value classifier can't type keeps its callee
/// ([`CalleeScope::call_kind`]), as does a reference to a local assigned one
/// ([`CalleeScope::local_call`]), unless the entry declares its own type — a
/// declared entry is never a placeholder.
fn classify_ctor_entry(field: SyntaxNode<'_>, value: &Expression<'_>, scope: &CalleeScope<'_>) -> FieldValueKind {
    match (classify_expression_value_kind(value, scope), value) {
        (FieldValueKind::Unknown, Expression::FunctionCall(call))
            if constructor_entry_type(field, value).is_none() => scope.call_kind(call),
        (FieldValueKind::Unknown, Expression::Identifier(ident))
            if constructor_entry_type(field, value).is_none() => scope.local_call(ident).unwrap_or(FieldValueKind::Unknown),
        (kind, _) => kind,
    }
}

/// The type a table-constructor entry declares: a `---@type T` on the entry, a
/// `---@class C` declaring the table it holds, else a `--[[@as T]]` cast on its
/// value.
pub(super) fn constructor_entry_type(field: SyntaxNode<'_>, value: &Expression<'_>) -> Option<AnnotationType> {
    super::annotation_scanning::extract_inline_type_from_node(field)
        .or_else(|| matches!(value, Expression::TableConstructor(_))
            .then(|| super::extract_class_from_field_comments(field).map(|(class_name, _)| AnnotationType::Simple(class_name)))
            .flatten())
        .or_else(|| super::annotation_scanning::extract_inline_as(value.syntax()))
}

/// A `key = nil` constructor entry declares a field assigned later (often inside a
/// function the scan doesn't type), so it is existence-only, not `nil`: typing it
/// `nil` makes every cross-file use a false `cannot-call` / `type-mismatch`.
fn nil_entries_unknown(kind: FieldValueKind) -> FieldValueKind {
    match kind {
        FieldValueKind::Nil => FieldValueKind::Unknown,
        FieldValueKind::Table(fields) => FieldValueKind::Table(
            fields.into_iter().map(|(name, kind)| (name, nil_entries_unknown(kind))).collect(),
        ),
        other => other,
    }
}

/// Like [`classify_expression_value_kind`], but resolves a bare single-name
/// identifier leaf to a known local scalar's kind (`lfr = TIER_LFR` with
/// `local TIER_LFR = 1` → `Number`) via `scalars`, and recurses into nested table
/// constructors doing the same. Used to capture the accumulated shape of a plain
/// local data table (`local C = {}` then `C.tiers = { lfr = TIER_LFR }`) so it
/// survives cross-file instead of collapsing to a bare `table`.
fn classify_value_kind_resolving_scalars(
    expr: &Expression<'_>,
    scalars: &HashMap<String, FieldValueKind>,
    scope: &CalleeScope<'_>,
) -> FieldValueKind {
    if let Some(kind) = classify_literal_value_kind(expr) {
        return kind;
    }
    match expr {
        Expression::TableConstructor(tc) => FieldValueKind::Table(
            ctor_entry_kinds(tc, |_, value| ensure_sufficient_stack(|| classify_value_kind_resolving_scalars(value, scalars, scope)))
                .into_iter()
                .map(|f| (f.name, f.kind))
                .collect(),
        ),
        Expression::Identifier(ident) => {
            let names = ident.names();
            if names.len() == 1
                && let Some(kind) = scalars.get(&names[0])
            {
                return kind.clone();
            }
            FieldValueKind::Unknown
        }
        _ => classify_expression_value_kind(expr, scope),
    }
}

/// Map a scalar [`FieldValueKind`] (number/string/boolean) to its `@type`-equivalent
/// `AnnotationType`, so a literal-assigned local (`local N = 1`) can carry a concrete
/// type across files when referenced as a namespace field value. Non-scalar kinds
/// (tables, functions, nil, refs, unknown) return `None` — they have no single simple
/// type and are handled through their own value-kind paths.
fn scalar_kind_to_annotation(kind: &FieldValueKind) -> Option<AnnotationType> {
    match kind {
        FieldValueKind::Number(_) => Some(AnnotationType::Simple("number".to_string())),
        FieldValueKind::String(_) => Some(AnnotationType::Simple("string".to_string())),
        FieldValueKind::Boolean => Some(AnnotationType::Simple("boolean".to_string())),
        _ => None,
    }
}

/// Classify a literal expression (including negated number literals) into a `FieldValueKind`,
/// preserving literal values (string text, number text) when available.
fn classify_literal_value_kind(expr: &Expression<'_>) -> Option<FieldValueKind> {
    match expr {
        Expression::Literal(lit) => {
            if let Some(s) = lit.get_string() { Some(FieldValueKind::String(Some(s))) }
            else if lit.get_bool().is_some() { Some(FieldValueKind::Boolean) }
            else if let Some(n) = lit.get_number() { Some(FieldValueKind::Number(Some(n))) }
            else if lit.is_nil() { Some(FieldValueKind::Nil) }
            else { None }
        }
        Expression::UnaryExpression(u) if matches!(u.kind(), crate::ast::Operator::Subtract) => {
            super::annotation_scanning::extract_number_from_expr(expr)
                .map(|n| FieldValueKind::Number(Some(n)))
        }
        _ => None,
    }
}

/// Classify any expression into a `FieldValueKind`, using the shared
/// `infer_type_category` for operator-to-type mappings. Falls back to
/// `classify_literal_value_kind` first to preserve literal values (e.g. string
/// text, number text), then to `infer_type_category` for expression shapes, and
/// finally handles `Table`/`Function` structurally.
fn classify_expression_value_kind(expr: &Expression<'_>, scope: &CalleeScope<'_>) -> FieldValueKind {
    // Try literal classification first to preserve exact values.
    if let Some(kind) = classify_literal_value_kind(expr) {
        return kind;
    }
    // Delegate to the shared helper for operator-based inference. Table and
    // Function are handled structurally below (Table needs recursive sub-field
    // extraction; Function is a simple tag).
    if let Some(cat) = infer_type_category(expr) {
        return match cat {
            InferredTypeCategory::String => FieldValueKind::String(None),
            InferredTypeCategory::Number => FieldValueKind::Number(None),
            InferredTypeCategory::Boolean => FieldValueKind::Boolean,
            InferredTypeCategory::Nil => FieldValueKind::Nil,
            InferredTypeCategory::Function => FieldValueKind::Function,
            // For tables we need recursive field extraction, handled below.
            InferredTypeCategory::Table => {
                if let Expression::TableConstructor(tc) = expr {
                    FieldValueKind::Table(extract_table_field_kinds(tc, scope))
                } else {
                    FieldValueKind::Unknown
                }
            }
        };
    }
    FieldValueKind::Unknown
}

/// Extract parent class names from a `CreateFromMixins(Base1, Base2, …)` call.
/// Returns an empty vec for any other callee. Each identifier argument whose
/// name resolves to a known class variable contributes a parent name.
fn extract_mixin_parents(
    call: &FunctionCall<'_>,
    callee_names: &[String],
    class_vars: &HashMap<String, String>,
) -> Vec<String> {
    if callee_names.len() != 1 || callee_names[0] != "CreateFromMixins" {
        return Vec::new();
    }
    let Some(arg_list) = call.arguments() else { return Vec::new() };
    let mut parents = Vec::new();
    for arg in arg_list.expressions() {
        if let Expression::Identifier(ident) = &arg {
            let arg_names = ident.names();
            if arg_names.len() == 1 {
                let resolved = class_vars.get(&arg_names[0])
                    .cloned()
                    .unwrap_or_else(|| arg_names[0].clone());
                parents.push(resolved);
            }
        }
    }
    parents
}

/// Tag the entries from `span.0` on, written through the call local `span.1`
/// whose call names a class (`ExternalGlobal::through_local`).
fn tag_writes_through(globals: &mut [ExternalGlobal], span: Option<(usize, String)>) {
    if let Some((start, local)) = span {
        for g in &mut globals[start..] {
            g.through_local = Some(local.clone());
        }
    }
}

/// Emit an `ExternalGlobal` as a Method on the namespace/class, resolving
/// visibility from the function's own annotation or the field name convention.
/// When `addon_assigned_fields` is Some, also tracks the field for local-table-
/// method flush (caller passes Some only when `is_addon_root && names.len() == 2`).
fn push_method_global(
    globals: &mut Vec<ExternalGlobal>,
    canonical_name: String,
    mut base: ExternalGlobal,
    field_name: &str,
    intermediates: Vec<String>,
    implicit_protected_prefix: bool,
    addon_assigned_fields: Option<&mut HashSet<String>>,
) {
    let visibility = if base.visibility != Visibility::Public {
        base.visibility
    } else {
        default_visibility_for_name(field_name, implicit_protected_prefix)
    };
    base.name = canonical_name;
    base.kind = ExternalGlobalKind::Method(intermediates, field_name.to_string(), false);
    base.visibility = visibility;
    globals.push(base);
    if let Some(fields) = addon_assigned_fields {
        fields.insert(field_name.to_string());
    }
}

/// The signature of the function `assign` writes, its value `value` a literal or the
/// name of a local one with a captured signature (`sigs`): that function's, under the
/// assignment's own doc comment, `@flavor` guard and `@deprecated`.
fn assigned_function(
    assign: &Assign<'_>,
    value: Expression<'_>,
    sigs: &HashMap<String, ExternalGlobal>,
    path: Option<&std::path::Path>,
) -> Option<ExternalGlobal> {
    if let Expression::Function(func) = &value {
        return Some(build_func_external(func, assign.syntax(), false, path));
    }
    let names = named_value(&value)?.names();
    let [name] = names.as_slice() else { return None };
    let mut sig = sigs.get(name)?.clone();
    let annotations = extract_annotations(assign.syntax());
    if annotations.doc.is_some() { sig.doc = annotations.doc; }
    if annotations.flavor_guard != 0 { sig.flavor_guard = annotations.flavor_guard; }
    sig.deprecated |= annotations.deprecated;
    Some(sig)
}

/// What a file's locals tell the scan about the value a name holds, for typing
/// a field assigned it (`ns.f = name`) in other files.
struct LocalValues<'a> {
    /// The renames and call origins of the file's locals.
    scope: &'a CalleeScope<'a>,
    local_type_annotations: &'a HashMap<String, AnnotationType>,
    local_return_types: &'a HashMap<String, AnnotationType>,
    local_literal_types: &'a HashMap<String, AnnotationType>,
    local_functions: &'a HashSet<String>,
    local_function_sigs: &'a HashMap<String, ExternalGlobal>,
    local_tables: &'a HashSet<String>,
    local_table_field_kinds: &'a HashMap<String, Vec<CtorField>>,
    local_table_ctors: &'a HashMap<String, crate::ast::TableConstructor<'a>>,
}

impl LocalValues<'_> {
    /// The value kind of a field assigned the identifier `names`.
    fn kind(&self, names: Vec<String>) -> FieldValueKind {
        match names.len() {
            0 => FieldValueKind::Unknown,
            1 if self.local_functions.contains(&names[0]) => FieldValueKind::Function,
            // Carry the local table's shape so `data.constants = constants`
            // exposes `constants`'s fields cross-file, not a bare `table`.
            1 if self.local_tables.contains(&names[0]) => FieldValueKind::Table(self.table_shape(&names[0])),
            // Local was assigned from a function call whose return type isn't known
            // locally — forward the call origin so build_on_stubs can resolve the
            // return type cross-file. Any other single name (e.g. a local or global)
            // is preserved so cross-file resolution can look it up in scope0
            // symbols / stubs.
            1 => self.scope.local_call_origins.get(&names[0]).cloned().unwrap_or(FieldValueKind::FieldRef(names)),
            // Canonicalize root for field references (e.g. Util.FRAME → Banking.Util.FRAME)
            _ => FieldValueKind::FieldRef(self.scope.names.renamed(names)),
        }
    }

    /// The fields of the local table `name`: its constructor's entries, as a
    /// global constructor's ([`extract_ctor_fields`]), then those written on it
    /// (`name.k = v`, captured above), the last write winning.
    fn table_shape(&self, name: &str) -> Vec<(String, FieldValueKind)> {
        self.table_fields(name).into_iter().map(|f| (f.name, f.kind)).collect()
    }

    /// [`Self::table_shape`], each field with the range of its key.
    fn table_fields(&self, name: &str) -> Vec<CtorField> {
        let mut fields = self.local_table_ctors.get(name)
            .map(|tc| extract_ctor_fields(tc, self.scope))
            .unwrap_or_default();
        for write in self.local_table_field_kinds.get(name).into_iter().flatten() {
            match fields.iter_mut().find(|f| f.name == write.name) {
                Some(slot) => slot.kind = write.kind.clone(),
                None => fields.push(write.clone()),
            }
        }
        fields
    }

    /// The type the author declares the local `name`, which a field assigned it
    /// is declared: its `---@class`, or its `---@type` (a compound one — union,
    /// `table<K,V>`, shape — included).
    fn declared_type(&self, name: &str) -> Option<AnnotationType> {
        let names = self.scope.names;
        if let Some(class_name) = names.class_vars.get(name).filter(|_| !names.call_classes.contains(name)) {
            Some(AnnotationType::Simple(class_name.clone()))
        } else if let Some(type_name) = names.local_type_vars.get(name) {
            Some(AnnotationType::Simple(type_name.clone()))
        } else {
            self.local_type_annotations.get(name).cloned()
        }
    }

    /// The type the scan reads off what the local `name` holds, which no author
    /// declares (`ExternalGlobal::inferred_type`): the class its call names by a
    /// string argument (`call_classes`), a same-file function's `@return` through
    /// the call it is initialized with, a literal.
    fn inferred_type(&self, name: &str) -> Option<AnnotationType> {
        let names = self.scope.names;
        if let Some(class_name) = names.class_vars.get(name).filter(|_| names.call_classes.contains(name)) {
            Some(AnnotationType::Simple(class_name.clone()))
        } else if let Some(ret_type) = self.local_return_types.get(name) {
            Some(ret_type.clone())
        } else {
            self.local_literal_types.get(name).cloned()
        }
    }

    /// Whether a constructor entry referencing `names` is typed as a field write:
    /// not one rooted at a file local no rename covers
    /// ([`FileNames::is_unrenamed_local`]: an untyped local, a local table, which
    /// the entry exports instead, or one assigned a call, which the entry's own
    /// kind carries), nor at a class a call's string argument names (`call_classes`).
    fn reference_types(&self, names: &[String]) -> bool {
        self.scope.names.names_global(names)
    }
}

/// Which of a table constructor's entries [`CtorEntryScan::push`] emits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CtorEntries {
    /// Its functions: a class's own constructor, whose other entries the class
    /// declaration types (`enrich_classes_with_constructor_fields`).
    Methods,
    /// Functions and references: a field's constructor, whose shape annotation
    /// carries the entries declaring their own type.
    References,
    /// Those and the entries declaring their own type: a global's constructor.
    All,
    /// All of an exported local table's, its functions methods of the table the
    /// export writes (`ExternalGlobal::export_method`).
    Exported,
}

/// How many fields one local table is carried to at most ([`CtorEntryScan::export`]):
/// a table several constructors share is carried at each, and a chain of such
/// tables would multiply them.
const MAX_LOCAL_TABLE_EXPORTS: usize = 64;

/// A field a local table is exported to ([`CtorEntryScan::export`]).
struct TableExport {
    owner: String,
    path: Vec<String>,
    /// The call local the owner is the class of (`ExternalGlobal::through_local`).
    through_local: Option<String>,
}

/// Emits a file's table-constructor entries as the field writes they amount to
/// (see [`Self::push`]), and records where the file exports its local tables.
struct CtorEntryScan<'a> {
    locals: &'a LocalValues<'a>,
    owned_path: Option<&'a Path>,
    implicit_protected_prefix: bool,
    /// The fields each local table is exported to: its methods are those tables'
    /// ([`Self::export`]).
    exports: HashMap<String, Vec<TableExport>>,
    /// The locals of `exports`, in the order they were first exported.
    exported_locals: Vec<String>,
    /// The call local whose class owns what the statement being scanned writes
    /// (`ExternalGlobal::through_local`).
    through_local: Option<String>,
}

impl CtorEntryScan<'_> {
    /// Emit the entries of the table constructor `tc`, assigned to `owner`'s
    /// `path`, as the field writes they amount to (`X.k = v`) — nested
    /// constructors' entries under their own key — where the constructor's own
    /// scan could only type them coarsely: a function as a method (its signature
    /// crosses files, and an unannotated body's returns are harvested lazily,
    /// instead of a bare `function`); a reference typed as `X.k = name` is, a
    /// local table exported there; and an entry declaring its own type. Which of
    /// them, `entries` decides; a class's constructor covers only `k = v`
    /// entries, as the class declaration does, the others `["k"] = v` entries
    /// too, as their shapes do.
    fn push(&mut self, globals: &mut Vec<ExternalGlobal>, entries: CtorEntries, owner: &str, path: &[String], tc: &crate::ast::TableConstructor<'_>) {
        for field in tc.fields() {
            if entries == CtorEntries::Methods && !matches!(field.kind(), Some(crate::ast::FieldKind::Named { .. })) {
                continue;
            }
            let Some((name, value, key)) = named_ctor_entry(&field) else { continue };
            if let Some(declared) = constructor_entry_type(field.syntax(), &value) {
                // The class declaration types a class constructor's own entries, not
                // those of the tables it nests.
                if matches!(entries, CtorEntries::All | CtorEntries::Exported) || !path.is_empty() && entries == CtorEntries::Methods {
                    globals.push(self.write(owner, path, name, FieldValueKind::Unknown, vec![declared], key));
                }
                continue;
            }
            match &value {
                Expression::Function(func) => {
                    let base = build_func_external(func, field.syntax(), false, self.owned_path);
                    self.push_method(globals, entries, owner, path, &name, ExternalGlobal { name_start: key.0, name_end: key.1, ..base });
                }
                Expression::Identifier(ident) if entries != CtorEntries::Methods
                    && !ident.has_non_string_bracket_in_chain()
                    && !ident.has_prefix_expr_base() =>
                {
                    let names = ident.names();
                    if let [local] = names.as_slice()
                        && let Some(sig) = self.locals.local_function_sigs.get(local)
                    {
                        self.push_method(globals, entries, owner, path, &name, sig.clone());
                    } else if let [local] = names.as_slice()
                        && let Some(declared) = self.locals.declared_type(local)
                    {
                        globals.push(self.write(owner, path, name, self.locals.kind(names), vec![declared], key));
                    } else if let [local] = names.as_slice()
                        && !self.locals.scope.names.call_classes.contains(local)
                        && let Some(inferred) = self.locals.inferred_type(local)
                    {
                        let write = self.write(owner, path, name, self.locals.kind(names), Vec::new(), key);
                        globals.push(ExternalGlobal { inferred_type: Some(inferred), ..write });
                    } else if let [local] = names.as_slice()
                        && self.locals.local_tables.contains(local)
                    {
                        let mut entry_path = path.to_vec();
                        entry_path.push(name.clone());
                        globals.push(self.write(owner, path, name, self.locals.kind(names.clone()), Vec::new(), key));
                        self.export(globals, &names[0], owner, &entry_path, Some(CtorEntries::Exported));
                    } else if self.locals.reference_types(&names) {
                        globals.push(self.write(owner, path, name, self.locals.kind(names), Vec::new(), key));
                    }
                }
                Expression::TableConstructor(nested) if super::extract_class_from_field_comments(field.syntax()).is_none() => {
                    let mut nested_path = path.to_vec();
                    nested_path.push(name);
                    ensure_sufficient_stack(|| self.push(globals, entries, owner, &nested_path, nested));
                }
                _ => {}
            }
        }
    }

    /// Record the local table `local` as exported to `owner`'s field at `path`,
    /// whose table its methods are (emitted by [`Self::push_exported_methods`]
    /// once the file is scanned), and emit its constructor's `entries` there — at
    /// [`MAX_LOCAL_TABLE_EXPORTS`] fields at most.
    fn export(&mut self, globals: &mut Vec<ExternalGlobal>, local: &str, owner: &str, path: &[String], entries: Option<CtorEntries>) {
        let fields = self.exports.entry(local.to_string()).or_default();
        // Already exported there, or inside a table it is exported to: an entry
        // naming it in its own constructor would export it again one level down,
        // without end.
        if fields.len() >= MAX_LOCAL_TABLE_EXPORTS || fields.iter().any(|e| e.owner == owner && path.starts_with(&e.path)) {
            return;
        }
        if fields.is_empty() {
            self.exported_locals.push(local.to_string());
        }
        fields.push(TableExport { owner: owner.to_string(), path: path.to_vec(), through_local: self.through_local.clone() });
        if let Some(entries) = entries
            && let Some(tc) = self.locals.local_table_ctors.get(local)
        {
            self.push(globals, entries, owner, path, tc);
        }
    }

    /// The methods defined on each exported local table (`methods`, by local),
    /// as methods of the table it is exported to.
    fn push_exported_methods(&self, globals: &mut Vec<ExternalGlobal>, methods: &HashMap<String, Vec<ExternalGlobal>>) {
        for local in &self.exported_locals {
            let Some(local_methods) = methods.get(local) else { continue };
            for export in &self.exports[local] {
                for method in local_methods {
                    let ExternalGlobalKind::Method(intermediates, method_name, is_colon) = &method.kind else { continue };
                    let mut method_path = export.path.clone();
                    method_path.extend(intermediates.iter().cloned());
                    globals.push(ExternalGlobal {
                        name: export.owner.clone(),
                        kind: ExternalGlobalKind::Method(method_path, method_name.clone(), *is_colon),
                        export_method: true,
                        through_local: export.through_local.clone(),
                        ..method.clone()
                    });
                }
            }
        }
    }

    fn push_method(&self, globals: &mut Vec<ExternalGlobal>, entries: CtorEntries, owner: &str, path: &[String], name: &str, method: ExternalGlobal) {
        let method = ExternalGlobal { ctor_method: true, export_method: entries == CtorEntries::Exported, ..method };
        push_method_global(globals, owner.to_string(), method, name, path.to_vec(), self.implicit_protected_prefix, None);
    }

    /// The field write `owner.path.field = <value>` a constructor entry (its key at
    /// `key`) amounts to, of kind `kind` and type `returns`.
    fn write(&self, owner: &str, path: &[String], field: String, kind: FieldValueKind, returns: Vec<AnnotationType>, key: (u32, u32)) -> ExternalGlobal {
        let visibility = default_visibility_for_name(&field, self.implicit_protected_prefix);
        ExternalGlobal {
            name: owner.to_string(),
            kind: ExternalGlobalKind::TableField(path.to_vec(), field, kind),
            params: Vec::new(), returns, return_names: Vec::new(), return_descriptions: Vec::new(), overloads: Vec::new(),
            doc: None, deprecated: false, deprecated_message: None, nodiscard: false, noreturn: false, constructor: false,
            visibility, generics: Vec::new(),
            defclass: None, defclass_parent: None, source_path: self.owned_path.map(Path::to_path_buf),
            def_start: key.0, def_end: key.1,
            builds_field: None, built_name: None, built_extends: false, type_narrows: None, type_narrows_class: None,
            string_value: None, number_value: None,
            is_override: false,
            is_meta: false,
            see: Vec::new(),
            flavors: 0, flavor_guard: 0,
            implicit_nil_return: false,
            narrows_arg: None,
            stores_into: None,
            creates_global: None,
            generates_events: None,
            callback_event_arg: None,
            requires: Vec::new(),
            body_derived_returns: false,
            self_param: None,
            deferred_call_type: false,
            assigned_call_offset: None,
            extra_call_offsets: Vec::new(),
            assigned_call_local: None,
            through_local: None,
            through_callee: None,
            through_alias: false,
            moved_from_local: false,
            enum_members: false,
            inferred_type: None,
            in_function: false,
            ctor_fields: Vec::new(),
            declares_class: false,
            declared_type: false,
            annotated: false,
            ctor_method: false,
            export_method: false,
            name_start: key.0, name_end: key.1,
            mixin_parents: Vec::new(),
            returns_class_name: false,
            returns_enum: false,
            secret: None,
            inferred_guard: None,
            filled_params: Vec::new(),
        }
    }
}

// ── Body-return bareness (workspace scan) ───────────────────────────────────

/// Walk a function body and record one `is_bare` flag per return statement
/// (`true` when the return has no expressions / empty expression list). Descends
/// into control-flow blocks (if/else/do/while/for/repeat) but NOT into nested
/// function definitions (their returns belong to a different function). This is
/// the *only* body-return information the workspace scanner records — the precise
/// return types and correlated overloads are inferred lazily by the per-file
/// harvest (`resolve_deferred_sig`).
fn collect_return_bareness(block: &Block<'_>, out: &mut Vec<bool>) {
    for stmt in block.statements() {
        match &stmt {
            Statement::Return(ret) => {
                let is_bare = ret.expression_list()
                    .map(|el| el.expressions().is_empty())
                    .unwrap_or(true);
                out.push(is_bare);
            }
            Statement::If(chain) => {
                for branch in chain.if_branches() {
                    if let Some(inner) = branch.block() { ensure_sufficient_stack(|| collect_return_bareness(&inner, out)); }
                }
                if let Some(eb) = chain.else_branch()
                    && let Some(inner) = eb.block() { ensure_sufficient_stack(|| collect_return_bareness(&inner, out)); }
            }
            Statement::Do(g) => {
                if let Some(inner) = g.block() { ensure_sufficient_stack(|| collect_return_bareness(&inner, out)); }
            }
            Statement::While(w) => {
                if let Some(inner) = w.block() { ensure_sufficient_stack(|| collect_return_bareness(&inner, out)); }
            }
            Statement::Repeat(r) => {
                if let Some(inner) = r.block() { ensure_sufficient_stack(|| collect_return_bareness(&inner, out)); }
            }
            Statement::ForCountLoop(f) => {
                if let Some(inner) = f.block() { ensure_sufficient_stack(|| collect_return_bareness(&inner, out)); }
            }
            Statement::ForInLoop(f) => {
                if let Some(inner) = f.block() { ensure_sufficient_stack(|| collect_return_bareness(&inner, out)); }
            }
            _ => {}
        }
    }
}

/// Build a complete [`ExternalGlobal`] capturing a function definition's
/// signature: params (merged with `@param` annotations), explicit `@return`
/// types and `@overload`s, `@deprecated`/`@nodiscard`/visibility/generics/etc.,
/// and the function's byte range. When the function has no `@return`, the body
/// is classified by return-statement bareness only (driving `is_body_derived`
/// for deferred membership and `implicit_nil_return`); its precise body-derived
/// return types and correlated overloads are resolved lazily by the per-file
/// harvest, not here.
///
/// The returned global has placeholder `name` (empty) and `kind`
/// ([`ExternalGlobalKind::Function`]); callers override them via struct-update
/// syntax (`ExternalGlobal { name, kind, ..base }`) to emit the function as a
/// top-level global, a method on a table/namespace, or a namespace field
/// assigned a local function (`ns.f = f`).
fn build_func_external(
    func: &crate::ast::FunctionDefinition<'_>,
    anno_node: SyntaxNode<'_>,
    is_colon: bool,
    owned_path: Option<&std::path::Path>,
) -> ExternalGlobal {
    // Annotations may live on an enclosing statement rather than the function
    // node itself (e.g. `---@param ...\nlocal f = function() end`), so the
    // caller specifies which node to scan for `---@` comments.
    let mut annotations = extract_annotations(anno_node);
    let overloads: Vec<OverloadSig> = annotations.overloads.iter()
        .filter_map(|s| parse_overload(s)).collect();
    // When the function has no `@return` annotation, classify its body returns
    // by *bareness only*.  We deliberately do NOT infer coarse return types or
    // synthesize return-only overloads here: the lazy, memoized per-file harvest
    // (`resolve_deferred_sig`) is the single source of truth for body-derived
    // return types and overloads.  This pass only records enough to drive the
    // deferred membership set and `implicit_nil_return`:
    //   - `is_body_derived` (any value-returning statement) → deferred function
    //   - `implicit_nil_return` (no return statements, or all bare returns)
    let body_return_bareness = if annotations.returns.is_empty() {
        func.block().map(|body| {
            let mut out = Vec::new();
            collect_return_bareness(&body, &mut out);
            out
        })
    } else {
        None
    };
    // Implicit nil return: every return in the body is bare (no expressions),
    // or the body has no return statements at all (`all` over an empty iter).
    let implicit_nil_return = body_return_bareness.as_ref()
        .is_some_and(|b| b.iter().all(|&is_bare| is_bare));
    // Body-derived (deferred): at least one return statement yields a value.
    // Its precise return types/overloads are resolved lazily, not here.
    let is_body_derived = body_return_bareness.as_ref()
        .is_some_and(|b| b.iter().any(|&is_bare| !is_bare));
    let range = func.syntax().text_range();
    let def_start = u32::from(range.start());
    let def_end = u32::from(range.end());
    // Find the first Name token for precise diagnostic positioning.
    let (name_start, name_end) = func.syntax().children_with_tokens()
        .find_map(|c| match c {
            NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => {
                let r = t.text_range();
                Some((u32::from(r.start()), u32::from(r.end())))
            }
            _ => None,
        })
        .unwrap_or((def_start, def_end));
    // Merge @param annotations with actual parameter names.
    let params = if let Some(param_list) = func.params() {
        let actual_params: Vec<String> = param_list.parameters().into_iter()
            .filter(|n| !is_colon || n != "self")
            .collect();
        let mut ps: Vec<ParamInfo> = actual_params.iter()
            .map(|n| {
                if let Some(ann) = annotations.params.iter().find(|p| &p.name == n) {
                    ann.clone()
                } else {
                    ParamInfo { name: n.clone(), typ: AnnotationType::Simple(String::new()), optional: false, description: None }
                }
            })
            .collect();
        if param_list.ellipsis() {
            if let Some(ann) = annotations.params.iter().find(|p| p.name == "...") {
                ps.push(ann.clone());
            } else {
                ps.push(ParamInfo { name: "...".to_string(), typ: AnnotationType::Simple(String::new()), optional: false, description: None });
            }
        }
        ps
    } else if !annotations.params.is_empty() {
        std::mem::take(&mut annotations.params)
    } else { Vec::new() };
    let secret = annotations.secret_meta();
    ExternalGlobal {
        name: String::new(),
        kind: ExternalGlobalKind::Function,
        params,
        returns: annotations.returns,
        return_names: annotations.return_names,
        return_descriptions: annotations.return_descriptions,
        overloads,
        doc: annotations.doc,
        deprecated: annotations.deprecated,
        deprecated_message: annotations.deprecated_message,
        nodiscard: annotations.nodiscard,
        noreturn: annotations.noreturn,
        constructor: annotations.constructor,
        visibility: annotations.visibility,
        generics: annotations.generics,
        defclass: annotations.defclass,
        defclass_parent: annotations.defclass_parent,
        source_path: owned_path.map(|p| p.to_path_buf()),
        def_start,
        def_end,
        builds_field: annotations.builds_field,
        built_name: annotations.built_name,
        built_extends: annotations.built_extends,
        type_narrows: annotations.type_narrows,
        type_narrows_class: annotations.type_narrows_class,
        string_value: None,
        number_value: None,
        is_override: false,
        is_meta: false,
        see: annotations.see,
        flavors: 0,
        flavor_guard: annotations.flavor_guard,
        implicit_nil_return,
        narrows_arg: annotations.narrows_arg,
        stores_into: annotations.stores_into,
        creates_global: annotations.creates_global,
        generates_events: annotations.generates_events,
        callback_event_arg: annotations.callback_event_arg,
        requires: annotations.requires,
        body_derived_returns: is_body_derived,
        self_param: is_colon.then(|| annotations.params.iter().find(|p| p.name == "self").cloned()).flatten(),
        deferred_call_type: false,
        assigned_call_offset: None,
        extra_call_offsets: Vec::new(),
        assigned_call_local: None,
        through_local: None,
        through_callee: None,
        through_alias: false,
        moved_from_local: false,
        enum_members: false,
        inferred_type: None,
        in_function: false,
        ctor_fields: Vec::new(),
        declares_class: false,
        declared_type: false,
        annotated: false,
        ctor_method: false,
        export_method: false,
        name_start,
        name_end,
        mixin_parents: Vec::new(),
        returns_class_name: annotations.returns_class_name,
        returns_enum: annotations.returns_enum,
        secret,
        inferred_guard: crate::analysis::guard_functions::infer_guard(func, is_colon),
        filled_params: crate::analysis::element_writes::infer_filled_params(func, is_colon),
    }
}

/// Harvest methods defined as `function <local>:Method()` / `function <local>.Method()`
/// where `<local>` is a `@class`-annotated local, when the definition sits *inside a
/// function body*. The coarse scan and the self-field scanners drive off
/// `collect_statements_recursive`, which flattens control-flow but deliberately does
/// not descend into function bodies — so the common "a factory types a local and hangs
/// methods on it" idiom
///
/// ```lua
/// function Module:InitButton(button)
///     --- @class Btn : Button
///     local button = button;
///     function button:RegisterSpell(id) ... end   -- nested in InitButton's body
/// end
/// ```
///
/// never contributes `Btn`'s methods to the cross-file class table. Call sites that
/// reach a `Btn` instance through a `table<K, V>` / class-field receiver resolve to that
/// (external) class table — not the per-file live table `build_ir` harvests these onto —
/// and then false-positive `undefined-field` on the method (both same-file and
/// cross-file). This walk fills that gap so the two representations agree.
///
/// Scoping is lexical: each function body inherits its enclosing scopes' `@class`-typed
/// locals, minus any shadowed by the function's own parameters, plus the locals it
/// declares. Emission is gated on being inside a function body (`in_body`), keeping it
/// disjoint from the coarse pass (top-level + control-flow) so no method is emitted
/// twice.
fn scan_nested_typed_local_methods(
    block: &Block<'_>,
    inherited: &HashMap<String, String>,
    in_body: bool,
    owned_path: Option<&Path>,
    out: &mut Vec<ExternalGlobal>,
) {
    let mut stmts = Vec::new();
    collect_statements_recursive(block, &mut stmts);

    // Nothing is emitted or recursed into except at a `FunctionDefinition`; a body with
    // none needs no scope, so skip the annotation-parsing `build_var_to_class` pass.
    if !stmts.iter().any(|s| matches!(s, Statement::FunctionDefinition(_))) {
        return;
    }

    // This scope's `@class`-typed locals: inherited (enclosing) + declared here. A local
    // declared in this body shadows an enclosing name — drop the inherited entry (as the
    // param removal below does), then re-insert the body's own `@class`-typed locals so a
    // retype like `local x = x --[[@class C]]` still establishes `x`.
    let mut scope = inherited.clone();
    for stmt in &stmts {
        match stmt {
            Statement::LocalAssign(a) => {
                if let Some(nl) = a.name_list() {
                    for n in nl.names() { scope.remove(&n); }
                }
            }
            Statement::FunctionDefinition(f) if f.is_local() => {
                if let Some(n) = f.name() { scope.remove(&n); }
            }
            _ => {}
        }
    }
    for (name, class) in build_var_to_class(&stmts) {
        scope.insert(name, class);
    }

    for stmt in &stmts {
        let Statement::FunctionDefinition(func) = stmt else { continue };
        if in_body
            && let Some(ident) = func.identifier() {
                let names = ident.names();
                if names.len() >= 2
                    && let Some(class_name) = scope.get(&names[0]) {
                        let is_colon = ident.is_call_to_self();
                        let intermediates: Vec<String> = names[1..names.len() - 1].to_vec();
                        let method_name = names[names.len() - 1].clone();
                        let base = build_func_external(func, func.syntax(), is_colon, owned_path);
                        out.push(ExternalGlobal {
                            name: class_name.clone(),
                            kind: ExternalGlobalKind::Method(intermediates, method_name, is_colon),
                            ..base
                        });
                    }
            }
        if let Some(body) = func.block() {
            // A parameter shadows an enclosing `@class`-typed local of the same name,
            // so a `function <param>:M()` inside the body is not on that outer class.
            let mut child = scope.clone();
            if let Some(pl) = func.params() {
                for p in pl.parameters() {
                    child.remove(&p);
                }
            }
            ensure_sufficient_stack(|| scan_nested_typed_local_methods(&body, &child, true, owned_path, out));
        }
    }
}

// ── Dynamic global prefix scanning ──────────────────────────────────────────

/// Minimum length for a string literal in `_G["PREFIX"..k]` to be considered
/// a valid dynamic global prefix. Short prefixes risk masking real
/// `undefined-global` diagnostics.
const MIN_DYNAMIC_PREFIX_LEN: usize = 3;

/// Check if a bracket-access node has `_G` as its base expression.
fn is_g_bracket_access(node: SyntaxNode<'_>) -> bool {
    for child in node.children_with_tokens() {
        match &child {
            NodeOrToken::Token(t) if t.kind() == SyntaxKind::LeftSquareBracket => break,
            NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name && t.text() == "_G" => {
                return true;
            }
            NodeOrToken::Node(n) if n.kind() == SyntaxKind::NameRef => {
                for c in n.children_with_tokens() {
                    if let NodeOrToken::Token(t) = c
                        && t.kind() == SyntaxKind::Name
                        && t.text() == "_G"
                    {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Scan a file for `_G["PREFIX" .. k] = value` patterns and return glob patterns
/// like `"PREFIX*"` for each detected prefix. These patterns are added as
/// workspace-wide allowed globals so that reads of `PREFIX<anything>` in other
/// files don't false-positive as `undefined-global`.
///
/// Detection is deliberately conservative:
///
/// - Only `_G[<concat>]` on the LHS of an assignment is recognized.
/// - The concatenation must have a string literal operand of at least 3 chars.
/// - Fully dynamic writes (`_G[k] = v` with no literal part) are ignored.
pub fn scan_dynamic_global_prefixes(root: SyntaxNode<'_>) -> Vec<String> {
    let Some(block) = Block::cast(root) else { return Vec::new(); };
    let mut all_stmts = Vec::new();
    collect_statements_recursive(&block, &mut all_stmts);

    let mut seen = crate::collections::HashSet::default();
    let mut prefixes = Vec::new();
    for stmt in &all_stmts {
        if let Statement::Assign(assign) = stmt
            && let Some(var_list) = assign.variable_list()
        {
            for ident in var_list.identifiers() {
                if ident.syntax().kind() != SyntaxKind::BracketAccess {
                    continue;
                }
                if !is_g_bracket_access(ident.syntax()) {
                    continue;
                }
                if let Some((literal, is_prefix)) = crate::ast::extract_bracket_concat_string_literal(ident.syntax())
                    && literal.len() >= MIN_DYNAMIC_PREFIX_LEN
                {
                    let pattern = if is_prefix {
                        format!("{}*", literal)
                    } else {
                        format!("*{}", literal)
                    };
                    if seen.insert(pattern.clone()) {
                        prefixes.push(pattern);
                    }
                }
            }
        }
    }
    prefixes
}

// ── Global declaration scanning ─────────────────────────────────────────────

/// Whether a file scan synthesizes correlated return-only overloads for
/// unannotated multi-return functions (driven by
/// `inference.correlated_return_overloads`). Travels with [`ProtectedPrefix`]
/// as a pair from the LSP scan wrappers down to [`scan_file_globals_with_synth`]
/// in place of a bare `bool`, so the two flags can't be silently swapped.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CorrelatedReturns {
    /// Synthesize correlated return-only overloads.
    Synthesize,
    /// Leave them unsynthesized.
    Skip,
}

impl CorrelatedReturns {
    /// Build from a config-derived `inference.correlated_return_overloads` flag.
    pub fn from_enabled(enabled: bool) -> Self {
        if enabled { Self::Synthesize } else { Self::Skip }
    }
}

/// Whether an `_`-prefixed field/name defaults to `@protected` visibility
/// (driven by `inference.implicit_protected_prefix`). Travels with
/// [`CorrelatedReturns`] as a pair; [`scan_file_globals_with_synth`] is the
/// deepest signature carrying the pair — below it the flag is threaded as a
/// lone `bool` (`implicit_protected_prefix`) through the per-element scanners,
/// so the enum boundary stops there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProtectedPrefix {
    /// `_name` is implicitly `@protected`.
    Implicit,
    /// Visibility comes only from explicit annotations.
    Explicit,
}

impl ProtectedPrefix {
    /// Build from a config-derived `inference.implicit_protected_prefix` flag.
    pub fn from_enabled(enabled: bool) -> Self {
        if enabled { Self::Implicit } else { Self::Explicit }
    }
    pub fn is_implicit(self) -> bool {
        matches!(self, Self::Implicit)
    }
}

pub fn scan_file_globals(root: SyntaxNode<'_>, source_path: Option<&Path>) -> Vec<ExternalGlobal> {
    scan_file_globals_with_synth(root, source_path, CorrelatedReturns::Synthesize, ProtectedPrefix::Explicit, &CreatesGlobalMap::default()).0
}

/// Variant of [`scan_file_globals`] retaining the per-file
/// [`CorrelatedReturns`] flag in its signature for caller compatibility.
/// The flag no longer affects workspace scanning: correlated return-only
/// overloads (and all body-derived return types) are now synthesized lazily by
/// the per-file harvest (`resolve_deferred_sig`), which reads
/// `inference.correlated_return_overloads` directly from the file's config. The
/// parameter is therefore unused here.
/// Returns `(globals, addon_ns_class_name)`.
/// `addon_ns_class_name` is `Some(class_name)` when the addon namespace variable
/// (the second value from `...`) also has a `@class` annotation, establishing a
/// relationship between the addon namespace table and a named class.
pub fn scan_file_globals_with_synth(
    root: SyntaxNode<'_>,
    source_path: Option<&Path>,
    _correlated_returns: CorrelatedReturns,
    protected_prefix: ProtectedPrefix,
    creates_global_specs: &CreatesGlobalMap,
) -> (Vec<ExternalGlobal>, Option<String>) {
    // `protected_prefix` travels as part of the swap-prone pair down to here;
    // below this point it's threaded as a plain `bool` through the per-element
    // scanners, so unwrap it once.
    let implicit_protected_prefix = protected_prefix.is_implicit();
    let owned_path = source_path.map(|p| p.to_path_buf());
    let Some(block) = Block::cast(root) else { return (Vec::new(), None); };

    let mut addon_ns_var: Option<String> = None;
    for stmt in block.statements() {
        if let Statement::LocalAssign(assign) = &stmt
            && let (Some(name_list), Some(expr_list)) = (assign.name_list(), assign.expression_list()) {
                let names = name_list.names();
                let exprs = expr_list.expressions();
                if names.len() >= 2 && exprs.len() == 1 && matches!(exprs[0], Expression::VarArgs(_)) {
                    addon_ns_var = Some(names[1].clone());
                    break;
                }
                // local ns = select(2, ...)
                if !names.is_empty() && exprs.len() == 1
                    && let Some(n) = is_select_varargs(&exprs[0])
                        && n == 2 {
                            addon_ns_var = Some(names[0].clone());
                            break;
                        }
            }
    }

    let mut all_stmts = Vec::new();
    collect_statements_recursive(&block, &mut all_stmts);
    // The variables each `for` loop binds, with the range of its body: a write
    // through one there (`for db in pairs(registry) do db.x = f end`) is the loop's
    // local, never a global's field.
    let loop_scopes: Vec<(Vec<String>, u32, u32)> = all_stmts.iter().filter_map(|stmt| {
        let (names, body) = match stmt {
            Statement::ForInLoop(f) => (f.name_list()?.names(), f.block()?),
            Statement::ForCountLoop(f) => (vec![f.name()?], f.block()?),
            _ => return None,
        };
        let range = body.syntax().text_range();
        Some((names, u32::from(range.start()), u32::from(range.end())))
    }).collect();
    let loop_bound = |name: &str, offset: u32| loop_scopes.iter()
        .any(|(names, start, end)| (*start..*end).contains(&offset) && names.iter().any(|n| n == name));

    // Track local aliases to known tables (e.g. `local str = string`, `local tab = table`)
    let mut local_aliases: HashMap<String, String> = HashMap::default();
    // Track local variables assigned table constructors (e.g. `local Locale = {}`)
    let mut local_tables: HashSet<String> = HashSet::default();
    // The constructor each local table is declared with, whose entries an export
    // (`ns.M = M`) carries. A name declared or assigned again has none: the table
    // exported may be another one.
    let mut local_table_ctors: HashMap<String, crate::ast::TableConstructor<'_>> = HashMap::default();
    let mut rebound_locals: HashSet<String> = HashSet::default();
    // Track local functions (e.g. `local function Foo()` or `local Foo = function()`)
    let mut local_functions: HashSet<String> = HashSet::default();
    // Track ALL local variable names so we can skip field/method assignments on
    // non-class, non-table locals (e.g. `local frame = CreateFrame(...); frame.x = 1`
    // should not create a phantom global class "frame").
    let mut local_vars: HashSet<String> = HashSet::default();
    // Byte offset of the *first* `local X` declaration for each name. A plain
    // `X = ...` assignment is only a reassignment of that local (not an implicit
    // global) if it appears at or after the local comes into scope. Tracking the
    // earliest declaration offset lets a genuine global assignment that *precedes*
    // a later same-named `local X` (e.g. `X = 100` then `local X = X`) still be
    // recognized as a global.
    let mut first_local_offset: HashMap<String, u32> = HashMap::default();
    // Track local variables annotated with @class (e.g. local LibTSMCore = {} ---@class LibTSMCore)
    let mut class_vars: HashMap<String, String> = HashMap::default();
    // The `class_vars` locals whose call names their class by a string argument
    // (`local X = DefineClass("Name")`, below).
    let mut call_classes: HashSet<String> = HashSet::default();
    let string_locals = super::scan_defclass::file_string_locals(&block);
    // The function each of them calls (`ExternalGlobal::through_callee`).
    let mut through_callees: HashMap<String, String> = HashMap::default();
    // Where the call initializing each unannotated local declared and assigned once
    // starts: a field or global the local is assigned to is harvested from it
    // (`assigned_call_offset`).
    let mut call_offsets: HashMap<String, u32> = HashMap::default();
    // Track locals with @type annotations so field assignments on them are emitted
    // under the annotated class name (cross-file overlay tracking).
    let mut local_type_vars: HashMap<String, String> = HashMap::default();
    // Track locals assigned a scalar literal (`local MONK = 10`) so enum-style field
    // values referencing them (`classes = { MONK = MONK }`) resolve to the scalar
    // kind when capturing a plain local table's cross-file shape below.
    let mut local_scalar_kinds: HashMap<String, FieldValueKind> = HashMap::default();
    // Track each single-name local's value type so a later `ns.Field = local`
    // carries the real type cross-file — without this the field-assignment RHS
    // degrades to a bare `FieldRef`/`Table` value-kind that cross-file resolution
    // can only type as `any` (a local isn't a scope0 global it can look up) or a
    // shapeless `table`. Split by provenance so precedence matches LuaLS: an
    // explicit `@type` (any form — unions, `table<K,V>`, `{...}` shapes) overrides
    // inference, while a bare scalar-literal inference is the lowest-priority guess.
    let mut local_type_annotations: HashMap<String, AnnotationType> = HashMap::default();
    let mut local_literal_types: HashMap<String, AnnotationType> = HashMap::default();
    for stmt in &all_stmts {
        if let Statement::LocalAssign(assign) = stmt
            && let (Some(name_list), Some(expr_list)) = (assign.name_list(), assign.expression_list()) {
                let names = name_list.names();
                let exprs = expr_list.expressions();
                let decl_offset: u32 = assign.syntax().text_range().start().into();
                for name in &names {
                    if !local_vars.insert(name.clone()) {
                        rebound_locals.insert(name.clone());
                    }
                    first_local_offset.entry(name.clone()).or_insert(decl_offset);
                    call_offsets.remove(name);
                }
                if names.len() == 1 && exprs.len() == 1 {
                    if let Expression::Identifier(ident) = &exprs[0] {
                        let rhs_names = ident.names();
                        if rhs_names.len() == 1 {
                            local_aliases.insert(names[0].clone(), rhs_names[0].clone());
                        }
                    }
                    if let Expression::TableConstructor(tc) = &exprs[0] {
                        local_tables.insert(names[0].clone());
                        local_table_ctors.insert(names[0].clone(), *tc);
                    }
                    if matches!(&exprs[0], Expression::Function(_)) {
                        local_functions.insert(names[0].clone());
                    }
                    if let Some(kind) = classify_literal_value_kind(&exprs[0]) {
                        local_scalar_kinds.insert(names[0].clone(), kind);
                    }
                }

                // @class annotation (preceding or inline trailing comment)
                let annotations = extract_annotations(assign.syntax());
                let class_name = annotations.class
                    .or_else(|| super::extract_inline_class(assign.syntax()));
                if let ([name], [Expression::FunctionCall(call)]) = (names.as_slice(), exprs.as_slice())
                    && class_name.is_none()
                    && annotations.var_type.is_none()
                    && first_local_offset.get(name) == Some(&decl_offset)
                {
                    call_offsets.insert(name.clone(), u32::from(call.syntax().text_range().start()));
                }
                if let Some(class_name) = class_name {
                    if names.len() == 1 {
                        class_vars.insert(names[0].clone(), class_name);
                    } else if names.len() >= 2 {
                        // @class on multi-assignment annotates the first variable
                        // (e.g. `---@class Lib \n local Lib, oldMinor = LibStub:NewLibrary(...)`)
                        // Also handle addon namespace in last position.
                        if addon_ns_var.as_deref() == Some(names.last().unwrap().as_str()) {
                            class_vars.insert(names.last().unwrap().clone(), class_name.clone());
                        }
                        class_vars.insert(names[0].clone(), class_name);
                    }
                } else if names.len() == 1 && !class_vars.contains_key(&names[0]) {
                    // @type annotation → track as local_type_vars for overlay field emission.
                    // Also populate class_vars when the variable name matches the type name
                    // (e.g. `---@type Glider \n local Glider = ns.GliderUI`), so methods
                    // defined on the local are associated with the class cross-file.
                    // Only Simple types (and the Simple member of Intersection) are matched.
                    let type_name = match &annotations.var_type {
                        Some(AnnotationType::Simple(s)) => Some(s.clone()),
                        Some(AnnotationType::Intersection(members)) => {
                            members.iter().find_map(|m| {
                                if let AnnotationType::Simple(s) = m { Some(s.clone()) } else { None }
                            })
                        }
                        _ => None,
                    };
                    if let Some(type_name) = type_name {
                        if names[0] == type_name {
                            class_vars.insert(names[0].clone(), type_name.clone());
                        }
                        local_type_vars.insert(names[0].clone(), type_name);
                    }
                    // Defclass-style calls: `local X = Y:Init("ClassName")` or `local X = DefineClass("ClassName")`.
                    if exprs.len() == 1
                        && let Expression::FunctionCall(call) = &exprs[0]
                        && let Some(cn) = call_named_class(call, &string_locals)
                    {
                        class_vars.insert(names[0].clone(), cn);
                        call_classes.insert(names[0].clone());
                        if let Some(callee) = call.identifier().and_then(|ident| ident.names().pop()) {
                            through_callees.insert(names[0].clone(), callee);
                        }
                    }
                }
                // Record the local's value type for cross-file `ns.Field = local`
                // resolution. An explicit `@type` (any form — carries unions /
                // structured types the narrower `local_type_vars` drops) is an
                // annotation and outranks inference; a bare scalar literal
                // (`local N = 1` → `number`) is the lowest-priority fallback.
                if names.len() == 1 {
                    if let Some(vt) = &annotations.var_type {
                        local_type_annotations.insert(names[0].clone(), vt.clone());
                    } else if let Some(simple) = local_scalar_kinds.get(&names[0]).and_then(scalar_kind_to_annotation) {
                        local_literal_types.insert(names[0].clone(), simple);
                    }
                }
            }
        if let Statement::FunctionDefinition(func) = stmt
            && func.is_local()
            && let Some(name) = func.name() {
                let decl_offset: u32 = func.syntax().text_range().start().into();
                first_local_offset.entry(name.clone()).or_insert(decl_offset);
                if !local_vars.insert(name.clone()) {
                    rebound_locals.insert(name.clone());
                }
                local_functions.insert(name);
            }
        // A call local assigned again holds another value than its initializer's.
        if let Statement::Assign(assign) = stmt
            && let Some(var_list) = assign.variable_list()
        {
            for ident in var_list.identifiers() {
                if !ident.has_prefix_expr_base() && !ident.has_non_string_bracket_tail()
                    && let [name] = ident.names().as_slice()
                {
                    call_offsets.remove(name);
                    rebound_locals.insert(name.clone());
                }
            }
        }
        // Track @class annotations on global assignments (e.g. `---@class Foo\nMyMixin = {}`)
        // so that methods defined on the global are emitted under the class name.
        // Also handles `local name, AddOn = ... \n ---@class Foo \n AddOn = LibStub(...)`:
        // the variable is in local_vars but still needs class_vars tracking for field routing.
        if let Statement::Assign(assign) = stmt
            && let (Some(var_list), Some(expr_list)) = (assign.variable_list(), assign.expression_list()) {
                let idents = var_list.identifiers();
                let exprs = expr_list.expressions();
                if idents.len() == 1 && exprs.len() == 1 {
                    let names = idents[0].names();
                    if names.len() == 1 {
                        let annotations = extract_annotations(assign.syntax());
                        let class_name = annotations.class
                            .or_else(|| super::extract_inline_class(assign.syntax()));
                        if let Some(class_name) = class_name {
                            class_vars.insert(names[0].clone(), class_name);
                        }
                    }
                }
            }
    }

    // A `@class`/`@type` local's export crosses files as its type instead.
    local_table_ctors.retain(|name, _| {
        !rebound_locals.contains(name) && !class_vars.contains_key(name) && !local_type_annotations.contains_key(name)
    });

    let field_aliases = collect_field_aliases(
        &all_stmts, &root, addon_ns_var.as_deref(), &class_vars, &local_type_vars,
    );
    let global_alias_roots = collect_global_aliases(&all_stmts, &root, &local_vars);

    // Track return types of same-file function definitions (e.g. `---@return Foo \n function X.bar()`)
    // so that `local x = X.bar(); Class.field = x` propagates `Foo` as the field type cross-file.
    let mut func_return_types: HashMap<String, AnnotationType> = HashMap::default();
    for stmt in &all_stmts {
        if let Statement::FunctionDefinition(func) = stmt {
            if func.is_local() { continue; }
            let Some(ident) = func.identifier() else { continue };
            let func_names = ident.names();
            if func_names.is_empty() { continue; }
            let annotations = extract_annotations(func.syntax());
            if let Some(ret) = annotations.returns.into_iter().next()
                && !matches!(&ret, AnnotationType::Simple(s) if s.is_empty()) {
                    func_return_types.insert(func_names.join("."), ret);
            }
        }
    }

    // Every `local` the file declares — `local_vars` plus the forward declarations
    // without an initializer it skips — so a table-constructor entry calling one
    // isn't typed from a same-named global.
    let mut callee_locals = local_vars.clone();
    for stmt in &all_stmts {
        if let Statement::LocalAssign(assign) = stmt
            && assign.expression_list().is_none()
            && let Some(name_list) = assign.name_list()
        {
            callee_locals.extend(name_list.names());
        }
    }
    let global_aliases: HashSet<String> = all_stmts.iter()
        .filter_map(|stmt| match stmt {
            Statement::LocalAssign(assign) => Some(assign),
            _ => None,
        })
        .flat_map(|assign| {
            let names = assign.name_list().map(|list| list.names()).unwrap_or_default();
            let exprs = assign.expression_list().map(|list| list.expressions()).unwrap_or_default();
            names.into_iter().zip(exprs).filter_map(|(name, expr)| match expr {
                Expression::Identifier(ident) if !ident.has_prefix_expr_base() && !ident.has_non_string_bracket_in_chain()
                    && matches!(ident.names().as_slice(), [global] if *global == name) => Some(name),
                _ => None,
            }).collect::<Vec<_>>()
        })
        .filter(|name| !rebound_locals.contains(name))
        .collect();
    let file_names = FileNames {
        addon_ns_var: addon_ns_var.as_deref(),
        class_vars: &class_vars,
        local_type_vars: &local_type_vars,
        locals: &callee_locals,
        global_aliases: &global_aliases,
        field_aliases: &field_aliases,
        call_classes: &call_classes,
    };

    // Track local variable return types from annotated function calls
    let mut local_return_types: HashMap<String, AnnotationType> = HashMap::default();
    // Track local variables assigned from function calls whose return type isn't known
    // locally (e.g. stub/external methods), as the `FieldValueKind::FunctionCall` that a
    // `ns.Field = localVar` export forwards instead of a FieldRef, letting build_on_stubs
    // resolve the return type.
    let mut local_call_origins: HashMap<String, FieldValueKind> = HashMap::default();
    let mut local_call_roots: HashMap<String, String> = HashMap::default();
    for stmt in &all_stmts {
        if let Statement::LocalAssign(assign) = stmt
            && let (Some(name_list), Some(expr_list)) = (assign.name_list(), assign.expression_list()) {
                let names = name_list.names();
                let exprs = expr_list.expressions();
                if names.len() == 1 && exprs.len() == 1
                    && let Expression::FunctionCall(call) = &exprs[0]
                    && let Some(call_ident) = call.identifier() {
                        let call_names = call_ident.names();
                        // A `@class` local is exported as its class. Its call is still
                        // recorded when every argument is a string literal, as a call
                        // class's always is (`F("Name", ...)` may return an instance of
                        // `Name`, or a `@returns-enum` table, `apply_enum_call_globals`).
                        let literal_args = literal_call_args(call);
                        let class_typed = class_vars.contains_key(&names[0]) && !call_classes.contains(&names[0]);
                        if !call_names.is_empty() && (!class_typed || !literal_args.is_empty()) {
                            let func_key = call_names.join(".");
                            if !class_vars.contains_key(&names[0]) && let Some(ret_type) = func_return_types.get(&func_key) {
                                local_return_types.insert(names[0].clone(), ret_type.clone());
                            } else {
                                // Return type not known from same-file definitions; store the
                                // call origin so build_on_stubs can resolve it. `scan_funcall_callee`
                                // empties the chain (and drops the string-arg hint) for a chained
                                // receiver (`local x = LibStub("X"):M()`) so the forwarded origin
                                // can't mis-resolve as a same-named global.
                                let (callee_chain, first_string_arg) = scan_funcall_callee(call, &file_names);
                                if !funcall_has_chained_receiver(call) {
                                    local_call_roots.insert(names[0].clone(), call_names[0].clone());
                                }
                                local_call_origins.insert(
                                    names[0].clone(),
                                    FieldValueKind::FunctionCall {
                                        callee: callee_chain,
                                        first_string_arg,
                                        literal_args,
                                        arg_refs: file_names.arg_refs(call),
                                    },
                                );
                            }
                        }
                    }
            }
    }

    let callee_scope = CalleeScope {
        names: &file_names,
        local_call_origins: &local_call_origins,
        local_call_roots: &local_call_roots,
    };

    // Capture the accumulated shape of plain local data tables (`local C = {}` then
    // `C.tiers = {...}; C.classes = {...}` — often inside a `do ... end`) so that
    // assigning such a table to a typed/namespace field (`data.constants = C`) carries
    // C's fields cross-file instead of degrading to a bare `table`. Only plain locals
    // are captured: a local annotated `@class`/`@type` (or the addon ns) already crosses
    // files as its named type via the `returns` path at the field-assignment site, so its
    // `Table` value-kind is never consulted. Nested inline constructors recurse; a
    // single-name scalar-constant leaf resolves through `local_scalar_kinds`.
    let mut local_table_field_kinds: HashMap<String, Vec<CtorField>> = HashMap::default();
    for stmt in &all_stmts {
        if let Statement::Assign(assign) = stmt
            && let (Some(var_list), Some(expr_list)) = (assign.variable_list(), assign.expression_list())
        {
            let idents = var_list.identifiers();
            let exprs = expr_list.expressions();
            if idents.len() != 1 || exprs.len() != 1 { continue; }
            // Skip element writes (`C.items[i] = x`) and parenthesized-base writes:
            // `names()` drops a non-string bracket key, so `C.items[1] = "foo"` would
            // otherwise be mis-recorded as a scalar write to the field `items` itself,
            // clobbering its real `table` type cross-file. String-bracket writes
            // (`C["items"] = x`) are not dropped and stay captured.
            if idents[0].has_non_string_bracket_tail() || idents[0].has_prefix_expr_base() { continue; }
            let names = idents[0].names();
            if names.len() != 2 { continue; }
            let root = &names[0];
            if !local_tables.contains(root)
                || class_vars.contains_key(root)
                || local_type_vars.contains_key(root)
                || addon_ns_var.as_deref() == Some(root.as_str())
            { continue; }
            let field = names[1].clone();
            let kind = classify_value_kind_resolving_scalars(&exprs[0], &local_scalar_kinds, &callee_scope);
            let key = idents[0].syntax().descendants_with_tokens()
                .filter_map(|c| c.into_token().filter(|t| t.kind() == SyntaxKind::Name))
                .last()
                .map_or((0, 0), |t| (u32::from(t.text_range().start()), u32::from(t.text_range().end())));
            let entry = local_table_field_kinds.entry(root.clone()).or_default();
            // Last write wins, preserving first-seen field order.
            if let Some(slot) = entry.iter_mut().find(|f| f.name == field) {
                slot.kind = kind;
                slot.range = key;
            } else {
                entry.push(CtorField { name: field, kind, range: key });
            }
        }
    }

    // Capture full signatures of local functions (both `local function f()` and
    // `local f = function()`) keyed by name. Assigning a local function to a
    // namespace/class field (`ns.f = f`) then re-uses the captured signature so
    // the params/returns survive cross-file, instead of degrading to a bare
    // `function` type. Body-derived return types are NOT captured here — they
    // are resolved lazily by the per-file harvest at call time.
    let mut local_function_sigs: HashMap<String, ExternalGlobal> = HashMap::default();
    for stmt in &all_stmts {
        match stmt {
            Statement::FunctionDefinition(func) if func.is_local() => {
                if let Some(name) = func.name() {
                    local_function_sigs.insert(name, build_func_external(
                        func, func.syntax(), false, owned_path.as_deref(),
                    ));
                }
            }
            Statement::LocalAssign(assign) => {
                if let (Some(name_list), Some(expr_list)) = (assign.name_list(), assign.expression_list()) {
                    let names = name_list.names();
                    let exprs = expr_list.expressions();
                    if names.len() == 1 && exprs.len() == 1
                        && let Expression::Function(fd) = &exprs[0] {
                            local_function_sigs.insert(names[0].clone(), build_func_external(
                                fd, assign.syntax(), false, owned_path.as_deref(),
                            ));
                        }
                }
            }
            _ => {}
        }
    }

    let local_values = LocalValues {
        scope: &callee_scope,
        local_type_annotations: &local_type_annotations,
        local_return_types: &local_return_types,
        local_literal_types: &local_literal_types,
        local_functions: &local_functions,
        local_function_sigs: &local_function_sigs,
        local_tables: &local_tables,
        local_table_field_kinds: &local_table_field_kinds,
        local_table_ctors: &local_table_ctors,
    };
    let mut ctor_entries = CtorEntryScan {
        locals: &local_values,
        owned_path: owned_path.as_deref(),
        implicit_protected_prefix,
        exports: HashMap::default(),
        exported_locals: Vec::new(),
        through_local: None,
    };

    // Named globals created as a side effect of calling functions annotated with
    // `@creates-global` (e.g. WoW's `CreateFrame(type, "Name")` creates `_G.Name`).
    // Annotation-driven so no specific function names are hard-coded here; the
    // spec map is sourced from the stub globals' `creates_global` field. Collected
    // first so they win initial registration in build_on_stubs over a same-named
    // assignment whose RHS type is less precise. See `scan_created_globals`.
    let mut globals = scan_created_globals(root, creates_global_specs, source_path);

    // Track field names assigned on the addon table in this file (e.g. ns.LibTSMApp = ...)
    // Used to gate 3-part chains so we don't inject fields onto unrelated external classes
    let mut addon_assigned_fields: HashSet<String> = HashSet::default();
    // Buffer methods defined on local tables (e.g. function Locale.GetTable())
    // so they can be emitted where the local table is exported (ns.Locale = Locale)
    let mut local_table_methods: HashMap<String, Vec<ExternalGlobal>> = HashMap::default();
    // Where a method defined or a field written through a root at `offset` goes,
    // the same for `function M.f()` and `M.f = v`: through a plain local table,
    // only where the table is exported (`local_table_methods`, its shape); through
    // the addon namespace or a `@class`/`@type` local, to its renamed root
    // (`FileNames::renamed_root`); through any other local, nowhere. A name
    // written before its first `local` is a global, and one a `for` loop binds is
    // that loop's local in its body (`loop_bound`).
    let local_at = |root: &str, offset: u32| first_local_offset.get(root).is_some_and(|&lo| offset >= lo);
    let renamed_local = |root: &str| {
        addon_ns_var.as_deref() == Some(root) || class_vars.contains_key(root) || local_type_vars.contains_key(root)
    };
    let plain_local_table = |root: &str, offset: u32| {
        !loop_bound(root, offset) && local_at(root, offset) && local_tables.contains(root) && !renamed_local(root)
    };
    let unrouted_local = |root: &str, offset: u32| {
        loop_bound(root, offset) || (local_at(root, offset) && !local_tables.contains(root) && !renamed_local(root))
    };

    // Where the entries the statement being scanned writes through a call-class local
    // start, and the local (`tag_writes_through`).
    let mut through_span: Option<(usize, String)> = None;
    for stmt in &all_stmts {
        tag_writes_through(&mut globals, through_span.take());
        ctor_entries.through_local = None;
        match stmt {
            Statement::FunctionDefinition(func) => {
                // Parser2 emits simple function names as bare Name tokens (no Identifier node).
                // Fall back to func.name() when identifier() returns None.
                let (mut names, is_colon_opt) = if let Some(ident) = func.identifier() {
                    (ident.names(), Some(ident.is_call_to_self()))
                } else if let Some(name) = func.name() {
                    (vec![name], Some(false))
                } else {
                    continue;
                };
                // Redirect _G.func to a top-level global (matches build_ir.rs behavior)
                if names.len() >= 2 && names[0] == "_G" && !local_vars.contains(&names[0]) {
                    names.remove(0);
                }
                expand_field_alias(&mut names, &field_aliases, func.syntax().text_range().start().into());
                let is_colon = is_colon_opt.unwrap_or(false);
                {
                    let base = build_func_external(
                        func, func.syntax(), is_colon, owned_path.as_deref(),
                    );
                    // Local functions are file-scoped, not cross-file globals
                    // (multi-name branch needs no check — Lua syntax forbids `local function a.b()`)
                    if names.len() == 1 && !func.is_local() {
                        globals.push(ExternalGlobal { name: names[0].clone(), ..base });
                    } else if names.len() >= 2 {
                        let root_name = &names[0];
                        let method_name = &names[names.len() - 1];
                        let intermediates: Vec<String> = names[1..names.len()-1].to_vec();
                        let func_offset: u32 = func.syntax().text_range().start().into();
                        // Through a local bound to a global (`local MT = _G.MyAddon`):
                        // the global's method.
                        if let Some(global) = aliased_global(&global_alias_roots, root_name, func_offset)
                            && !renamed_local(root_name)
                            && !loop_bound(root_name, func_offset)
                        {
                            if func.identifier().is_some_and(|ident| !ident.has_non_string_bracket_in_chain()) {
                                globals.push(ExternalGlobal {
                                    name: global.to_string(),
                                    kind: ExternalGlobalKind::Method(intermediates, method_name.clone(), is_colon),
                                    through_alias: true,
                                    ..base
                                });
                            }
                            continue;
                        }
                        if unrouted_local(root_name, func_offset) {
                            continue;
                        }
                        if call_classes.contains(root_name) {
                            through_span = Some((globals.len(), root_name.clone()));
                        }
                        // Buffer methods defined on a local table (any depth) until the
                        // scan knows where the table is exported: `push_exported_methods`
                        // emits them there, `function Db.A:Foo()` + `ns.Sub.Db = Db` as
                        // `ns.Sub.Db.A:Foo()`.
                        if plain_local_table(root_name, func_offset) {
                            local_table_methods.entry(root_name.clone()).or_default().push(ExternalGlobal {
                                kind: ExternalGlobalKind::Method(intermediates.clone(), method_name.clone(), is_colon),
                                ..base.clone()
                            });
                        } else if intermediates.is_empty()
                            || !local_at(root_name, func_offset)
                            || addon_ns_var.as_deref() == Some(root_name.as_str())
                            || class_vars.contains_key(root_name)
                        {
                            // A `@type` local's deeper path is dropped, as a field write's is.
                            globals.push(ExternalGlobal {
                                name: file_names.renamed_root(root_name),
                                kind: ExternalGlobalKind::Method(intermediates, method_name.clone(), is_colon),
                                ..base
                            });
                        }
                    }
                }
            }
            Statement::Assign(assign) => {
                if let (Some(var_list), Some(expr_list)) = (assign.variable_list(), assign.expression_list()) {
                    let idents = var_list.identifiers();
                    let exprs = expr_list.expressions();
                    if idents.len() == 1 && exprs.len() == 1 {
                        // A field/index write through a parenthesized/prefix-expression
                        // base (e.g. `(A or B).field = v`) collapses `names()` to the
                        // trailing field/key name; it mutates a member of the evaluated
                        // prefix, not a bare global, so never register it as one
                        // (matches build_ir.rs's skip of the same shape).
                        if idents[0].has_prefix_expr_base() { continue; }
                        let mut names = idents[0].names();
                        // Redirect _G.field to a top-level global (matches build_ir.rs behavior)
                        let mut was_g_redirect = false;
                        if names.len() >= 2 && names[0] == "_G" && !local_vars.contains(&names[0]) {
                            names.remove(0);
                            was_g_redirect = true;
                        }
                        // A plain `value = ...` assignment to a name that is declared as a
                        // local *earlier in the file* is a reassignment of that local, not an
                        // implicit global creation — skip it so locals don't leak as phantom
                        // globals. A global assignment that *precedes* a later same-named
                        // `local X` (e.g. `X = 100` then `local X = X`, common in FrameXML
                        // money constants) is still a genuine global, so compare offsets.
                        // (An explicit `_G.value = ...` write still creates a global.)
                        if names.len() == 1 && !was_g_redirect {
                            let assign_offset: u32 = assign.syntax().text_range().start().into();
                            if first_local_offset.get(&names[0])
                                .is_some_and(|&local_off| assign_offset >= local_off)
                                || loop_bound(&names[0], assign_offset)
                            {
                                continue;
                            }
                        }
                        if names.len() == 1 {
                            // Skip bracket-element writes on a bare name (`asdf[2] = 2`):
                            // these write to an element OF `asdf`, not to `asdf` itself, so
                            // they do NOT create the global `asdf` (indexing it reads it,
                            // erroring at runtime if nil). Registering it here would mask the
                            // `undefined-global` on the base read. Mirrors the `>= 2` branch's
                            // identical skip for `ns.field[123] = true`.
                            if idents[0].has_non_string_bracket_tail() { continue; }
                            let range = assign.syntax().text_range();
                            let effective = unwrap_logical_chain(exprs[0]);
                            // A bare global assigned a function literal
                            // (`X = function() ... end`) is a global function.
                            // Emit it as a real Function (with params/returns
                            // harvested from the literal) so it routes through
                            // the function-registration pass, which runs before
                            // the variable pass and therefore wins over a
                            // same-named `X = nil` — the FrameXML idiom
                            // `X = nil; do X = function() end end` that otherwise
                            // leaves the global typed `nil` (false `cannot-call`).
                            if let Expression::Function(fd) = &effective {
                                let base = build_func_external(fd, assign.syntax(), false, owned_path.as_deref());
                                globals.push(ExternalGlobal { name: names[0].clone(), ..base });
                                continue;
                            }
                            // A global assigned a plain local table is that table, as
                            // one assigned its constructor is: its shape and, once the
                            // file is scanned, its methods (`CtorEntryScan::export`).
                            let exported = named_value(&effective).and_then(|ident| match ident.names().as_slice() {
                                [local] if plain_local_table(local, u32::from(range.start())) => Some(local.clone()),
                                _ => None,
                            });
                            // A global assigned a local a call initializes is that call.
                            let call_local = named_value(&effective).and_then(|ident| match ident.names().as_slice() {
                                [local] if call_offsets.contains_key(local) && local_at(local, u32::from(range.start())) => {
                                    local_call_origins.get(local).map(|origin| (local.clone(), origin.clone()))
                                }
                                _ => None,
                            });
                            let (kind, string_value, number_value, mixin_parents) = if let Some(vk) = classify_literal_value_kind(&effective) {
                                let sv = if let Expression::Literal(lit) = &effective {
                                    lit.get_string().map(|s| s.trim_matches(|c| c == '"' || c == '\'').to_string())
                                } else { None };
                                let nv = super::annotation_scanning::extract_number_from_expr(&effective);
                                (ExternalGlobalKind::Variable(vk), sv, nv, Vec::new())
                            } else if let Some((_, origin)) = &call_local {
                                (ExternalGlobalKind::Variable(origin.clone()), None, None, Vec::new())
                            } else { match &effective {
                                Expression::TableConstructor(_) => (ExternalGlobalKind::Table, None, None, Vec::new()),
                                Expression::Identifier(_) if exported.is_some() => (ExternalGlobalKind::Table, None, None, Vec::new()),
                                // (`Expression::Function` is handled by the early branch above.)
                                Expression::Identifier(_) if named_value(&effective).is_none() => {
                                    (ExternalGlobalKind::Variable(FieldValueKind::Unknown), None, None, Vec::new())
                                }
                                Expression::Identifier(ident) => {
                                    let mut rhs_names = ident.names();
                                    // Canonicalize the root of a field reference (e.g. Enum.BagIndex.Backpack)
                                    if rhs_names.len() >= 2 {
                                        if addon_ns_var.as_deref() == Some(rhs_names[0].as_str()) {
                                            rhs_names[0] = ADDON_NS_NAME.to_string();
                                        } else if let Some(cn) = class_vars.get(&rhs_names[0]) {
                                            rhs_names[0] = cn.clone();
                                        } else if let Some(type_name) = local_type_vars.get(&rhs_names[0]) {
                                            rhs_names[0] = type_name.clone();
                                        } else if let Some(alias) = local_aliases.get(&rhs_names[0]) {
                                            rhs_names[0] = alias.clone();
                                        }
                                    }
                                    if rhs_names.len() == 2 {
                                        (ExternalGlobalKind::FieldRef(rhs_names[0].clone(), rhs_names[1].clone()), None, None, Vec::new())
                                    } else if rhs_names.is_empty() {
                                        (ExternalGlobalKind::Variable(FieldValueKind::Unknown), None, None, Vec::new())
                                    } else {
                                        (ExternalGlobalKind::Variable(FieldValueKind::FieldRef(rhs_names)), None, None, Vec::new())
                                    }
                                }
                                Expression::FunctionCall(call) => {
                                    // The `Lib("Name"):Method(...)` idiom resolves to `[Name, Method]`;
                                    // any other chained receiver (`Foo():M()`) or anonymous callee
                                    // yields an empty chain / no string-arg hint, so neither can
                                    // mis-resolve as a same-named global (see scan_funcall_callee).
                                    let (callee_names, first_string_arg) = scan_funcall_callee(call, &file_names);
                                    let mp = extract_mixin_parents(call, &callee_names, &class_vars);
                                    // No build binds a global's call from its arguments.
                                    let kind = FieldValueKind::FunctionCall {
                                        callee: callee_names,
                                        first_string_arg,
                                        literal_args: literal_call_args(call),
                                        arg_refs: Vec::new(),
                                    };
                                    (ExternalGlobalKind::Variable(kind), None, None, mp)
                                }
                                Expression::BinaryExpression(bin) => {
                                    let vk = match bin.kind() {
                                        Operator::Concatenate => FieldValueKind::String(None),
                                        op if op.is_arithmetic() => FieldValueKind::Number(None),
                                        op if op.is_comparison() => FieldValueKind::Boolean,
                                        _ => FieldValueKind::Unknown,
                                    };
                                    (ExternalGlobalKind::Variable(vk), None, None, Vec::new())
                                }
                                Expression::UnaryExpression(un) => {
                                    let vk = match un.kind() {
                                        Operator::ArrayLength | Operator::Subtract => FieldValueKind::Number(None),
                                        Operator::Not => FieldValueKind::Boolean,
                                        _ => FieldValueKind::Unknown,
                                    };
                                    (ExternalGlobalKind::Variable(vk), None, None, Vec::new())
                                }
                                _ => (ExternalGlobalKind::Variable(FieldValueKind::Unknown), None, None, Vec::new()),
                            }};
                            // Extract @type or @class annotation for the variable: one on
                            // the statement, or after a `nil` it declares the global with
                            // (`X = nil ---@type T`), the only type that write gives it.
                            let annotations = extract_annotations(assign.syntax());
                            let declares_class = class_vars.contains_key(&names[0]);
                            let declared_nil = matches!(&effective, Expression::Literal(lit) if lit.is_nil());
                            let returns: Vec<AnnotationType> = if let Some(class_name) = class_vars.get(&names[0]) {
                                vec![AnnotationType::Simple(class_name.clone())]
                            } else {
                                annotations.var_type
                                    .or_else(|| declared_nil.then(|| super::annotation_scanning::AssignTargetTypes::new(assign.syntax()).get(0, exprs.first())).flatten())
                                    .into_iter().collect()
                            };
                            // An unannotated call's resolved return type is harvested
                            // as the global's type; a constructor's named entries
                            // become the global table's fields.
                            let assigned_call_local = call_local.map(|(local, _)| local).filter(|_| returns.is_empty());
                            let assigned_call_offset = match &effective {
                                Expression::FunctionCall(call) if returns.is_empty() => {
                                    Some(u32::from(call.syntax().text_range().start()))
                                }
                                _ => assigned_call_local.as_ref().and_then(|local| call_offsets.get(local)).copied(),
                            };
                            let ctor_fields = match (&effective, &exported) {
                                (Expression::TableConstructor(tc), _) => extract_ctor_fields(tc, &callee_scope),
                                (_, Some(local)) => local_values.table_fields(local),
                                _ => Vec::new(),
                            };
                            // Name-token range for precise navigation. Uses the LAST
                            // Name token so a redirected `_G.X = ...` points at the
                            // trailing `X`, not the leading `_G`; a bare `X = ...` has a
                            // single Name token, so this is unchanged. When the write
                            // was redirected from `_G.X`, narrow the def range to the
                            // same span so go-to-definition / find-usages lands on `X`
                            // rather than on `_G` at the start of the statement.
                            let (ns, ne) = idents[0].syntax().descendants_with_tokens()
                                .filter_map(|c| match c {
                                    NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => {
                                        let r = t.text_range();
                                        Some((u32::from(r.start()), u32::from(r.end())))
                                    }
                                    _ => None,
                                })
                                .last()
                                .unwrap_or((u32::from(range.start()), u32::from(range.end())));
                            let (def_s, def_e) = if was_g_redirect {
                                (ns, ne)
                            } else {
                                (u32::from(range.start()), u32::from(range.end()))
                            };
                            globals.push(ExternalGlobal {
                                name: names[0].clone(), kind,
                                params: Vec::new(), returns, return_names: Vec::new(), return_descriptions: Vec::new(), overloads: Vec::new(),
                                doc: None, deprecated: false, deprecated_message: None, nodiscard: false, noreturn: false, constructor: false,
                                visibility: Visibility::Public, generics: Vec::new(),
                                defclass: None, defclass_parent: None, source_path: owned_path.clone(),
                                def_start: def_s, def_end: def_e,
                                builds_field: None, built_name: None, built_extends: false, type_narrows: None, type_narrows_class: None,
                                string_value, number_value,
                                is_override: false,
                                is_meta: false,
                                see: Vec::new(),
                                flavors: 0, flavor_guard: crate::analysis::narrowing::assignment_flavor_guard(annotations.flavor_guard, exprs.first()),
                                implicit_nil_return: false,
                                narrows_arg: None,
                                stores_into: None,
                                creates_global: None,
                                generates_events: None,
                                callback_event_arg: None,
                                requires: Vec::new(),
                                body_derived_returns: false,
                                self_param: None,
                                deferred_call_type: false,
                                assigned_call_offset,
                                extra_call_offsets: Vec::new(),
                                assigned_call_local,
                                through_local: None,
                                through_callee: None,
                                through_alias: false,
                                moved_from_local: false,
                                enum_members: false,
                                inferred_type: None,
                                in_function: false,
                                ctor_fields,
                                declares_class,
                                declared_type: false,
                                annotated: false,
                                ctor_method: false,
                                export_method: false,
                                name_start: ns, name_end: ne,
                                mixin_parents,
                                returns_class_name: false,
                                returns_enum: false,
                                secret: None,
                                inferred_guard: None,
                                filled_params: Vec::new(),
                            });
                            // A constructor's entries: a class's methods, or the global's own
                            // table's entries.
                            if let Expression::TableConstructor(tc) = &effective {
                                match class_vars.get(&names[0]) {
                                    Some(class_name) => ctor_entries.push(&mut globals, CtorEntries::Methods, class_name, &[], tc),
                                    None => ctor_entries.push(&mut globals, CtorEntries::All, &names[0], &[], tc),
                                }
                            } else if let Some(local) = &exported {
                                match class_vars.get(&names[0]) {
                                    Some(class_name) => ctor_entries.export(&mut globals, local, class_name, &[], Some(CtorEntries::Methods)),
                                    None => ctor_entries.export(&mut globals, local, &names[0], &[], Some(CtorEntries::Exported)),
                                }
                            }
                        } else if names.len() >= 2 {
                            // Skip bracket-element writes (e.g. `ns.field[123] = true`):
                            // these write to an element OF the table, not to the field itself.
                            if idents[0].has_non_string_bracket_tail() { continue; }
                            expand_field_alias(&mut names, &field_aliases, assign.syntax().text_range().start().into());
                            let root_name = &names[0];
                            let is_addon_root = addon_ns_var.as_deref() == Some(root_name.as_str());
                            let assign_offset: u32 = assign.syntax().text_range().start().into();
                            if let Some(global) = aliased_global(&global_alias_roots, root_name, assign_offset)
                                && !renamed_local(root_name)
                                && !field_aliases.contains_key(root_name)
                                && !loop_bound(root_name, assign_offset)
                            {
                                if idents[0].has_non_string_bracket_in_chain() {
                                    continue;
                                }
                                let mut names = names.clone();
                                names[0] = global.to_string();
                                match assigned_function(assign, unwrap_logical_chain(exprs[0]), &local_function_sigs, owned_path.as_deref()) {
                                    // A function is the global's method, with its signature.
                                    Some(base) => {
                                        let intermediates = names[1..names.len() - 1].to_vec();
                                        let base = ExternalGlobal { through_alias: true, ..base };
                                        push_method_global(&mut globals, names[0].clone(), base, &names[names.len() - 1], intermediates, implicit_protected_prefix, None);
                                    }
                                    None => globals.push(foreign_field_global(&names, assign.syntax(), &idents[0], false, target_annotated(assign, 0, exprs.first()), owned_path.clone())),
                                }
                                continue;
                            }
                            if unrouted_local(root_name, assign_offset) {
                                continue;
                            }
                            if call_classes.contains(root_name) {
                                through_span = Some((globals.len(), root_name.clone()));
                                ctor_entries.through_local = Some(root_name.clone());
                            }
                            // Drop 3+ part chains for local non-class variables to avoid
                            // fabricating sub-tables on e.g. local Frame instances.
                            // Allow: addon-ns roots, local @class vars, and non-local
                            // (global) roots — build_on_stubs/mod.rs decides whether to
                            // create sub-tables based on class vs non-class status via
                            // `is_deep_class_global()`. This trades some extra entries
                            // (global class roots emit deep chains that are later skipped)
                            // for simpler filter logic here — the downstream guard is the
                            // single source of truth for class-global deep-path suppression.
                            if names.len() >= 3 && !is_addon_root && local_vars.contains(root_name) && !class_vars.contains_key(root_name)
                                && first_local_offset.get(root_name).is_some_and(|&lo| assign_offset >= lo)
                            { continue; }
                            let intermediates: Vec<String> = names[1..names.len()-1].to_vec();
                            let field_name = names[names.len()-1].clone();
                            let canonical_name = file_names.renamed_root(root_name);
                            let annotations = extract_annotations(assign.syntax());
                            // Unwrap `and`/`or` chains so `ns.B = X and X.Y`
                            // infers from the effective operand (Y), not the whole chain.
                            let effective = unwrap_logical_chain(exprs[0]);
                            let assigned_ident = named_value(&effective);
                            let value_kind = if let Some(vk) = classify_literal_value_kind(&effective) {
                                vk
                            } else { match &effective {
                                Expression::TableConstructor(tc) => FieldValueKind::Table(extract_table_field_kinds(tc, &callee_scope)),
                                Expression::Function(_) => FieldValueKind::Function,
                                Expression::FunctionCall(call) => {
                                    // `scan_funcall_callee` resolves the `Lib("Name"):Method(...)`
                                    // idiom to the `[Name, Method]` chain, but drops the chain (and
                                    // the defclass string-arg hint) for any other chained receiver
                                    // (`Foo():M()`) or an anonymous callee
                                    // (`(cond and F1 or F2)("Class")`), either of which would
                                    // otherwise mis-resolve as a same-named global / mis-type the
                                    // field to the string-named class. A genuine named-defclass
                                    // call (`DefineClass("X")`) keeps its hint, also through a file
                                    // local, whose chain alone is dropped; builder chains
                                    // rooted at a named object (`Schema:AddField("x"):...`) still
                                    // resolve via the callee chain through the fixpoint.
                                    let (mut callee_names, first_string_arg) = scan_funcall_callee(call, &file_names);
                                    if file_names.local_callee(call) {
                                        callee_names.clear();
                                    }
                                    FieldValueKind::FunctionCall {
                                        callee: callee_names,
                                        first_string_arg,
                                        literal_args: literal_call_args(call),
                                        arg_refs: file_names.arg_refs(call),
                                    }
                                }
                                Expression::Identifier(_) => assigned_ident
                                    .map_or(FieldValueKind::Unknown, |ident| local_values.kind(ident.names())),
                                Expression::BinaryExpression(bin) => {
                                    match bin.kind() {
                                        Operator::Concatenate => FieldValueKind::String(None),
                                        op if op.is_arithmetic() => FieldValueKind::Number(None),
                                        op if op.is_comparison() => FieldValueKind::Boolean,
                                        _ => FieldValueKind::Unknown,
                                    }
                                }
                                Expression::UnaryExpression(un) => {
                                    match un.kind() {
                                        Operator::ArrayLength | Operator::Subtract => FieldValueKind::Number(None),
                                        Operator::Not => FieldValueKind::Boolean,
                                        _ => FieldValueKind::Unknown,
                                    }
                                }
                                _ => FieldValueKind::Unknown,
                            }};
                            let returns = if let Some(ref var_type) = annotations.var_type {
                                vec![var_type.clone()]
                            } else if let Some(ref class_name) = annotations.class {
                                // @enum Name or @class Name above a field assignment
                                vec![AnnotationType::Simple(class_name.clone())]
                            } else if let Expression::TableConstructor(tc) = &effective {
                                extract_table_literal_annotation(tc)
                                    .map_or_else(Vec::new, |tl| vec![tl])
                            } else if let Some(ident) = assigned_ident {
                                match ident.names().as_slice() {
                                    [name] => local_values.declared_type(name).into_iter().collect(),
                                    _ => Vec::new(),
                                }
                            } else { Vec::new() };
                            // What the scan reads off an undeclared local assigned,
                            // which only the stub blob's build types the field by.
                            let inferred_type = match assigned_ident.map(|ident| ident.names()).as_deref() {
                                Some([name]) if returns.is_empty() => local_values.inferred_type(name),
                                _ => None,
                            };
                            let declared_type = annotations.var_type.is_some();
                            // The call whose type in this file types the field in other
                            // files (a template frame's `Frame & Template`): an
                            // unannotated right-hand side, or the call initializing the
                            // local assigned.
                            let assigned_call_local = match assigned_ident.map(|ident| ident.names()).as_deref() {
                                Some([local]) if call_offsets.contains_key(local)
                                    && local_at(local, assign_offset)
                                    && annotations.var_type.is_none()
                                    && annotations.class.is_none()
                                    && returns.is_empty() => Some(local.clone()),
                                _ => None,
                            };
                            let assigned_call_offset = match &effective {
                                Expression::FunctionCall(call) if returns.is_empty() => {
                                    Some(u32::from(call.syntax().text_range().start()))
                                }
                                _ => assigned_call_local.as_ref().and_then(|local| call_offsets.get(local)).copied(),
                            };
                            // A field of a plain local table, which only the table's
                            // exports carry (`ns.M = M`): a function written to it is a
                            // method of the table, as one defined `function M.f()` is.
                            let local_table_root = plain_local_table(root_name, assign_offset);
                            // A function (a literal, or a local one by name) is a method on
                            // the namespace/class, so its full signature (params/returns/etc.)
                            // is preserved cross-file, matching `function ns.field(...)`.
                            // Otherwise the field would degrade to a bare `function` type.
                            if let Some(base) = assigned_function(assign, effective, &local_function_sigs, owned_path.as_deref()) {
                                let track = if is_addon_root && names.len() == 2 {
                                    Some(&mut addon_assigned_fields)
                                } else { None };
                                let methods = if local_table_root {
                                    local_table_methods.entry(root_name.clone()).or_default()
                                } else { &mut globals };
                                push_method_global(
                                    methods, canonical_name, base,
                                    &field_name, intermediates, implicit_protected_prefix, track,
                                );
                                continue;
                            }
                            // Any other value written to a plain local table's field is
                            // part of the table's shape (`LocalValues::table_shape`).
                            if local_table_root {
                                continue;
                            }
                            // A constructor's entries belong to the table it builds: the
                            // field's own (an anonymous one, whose type the constructor
                            // is), or the class a `---@class` makes it. Emitted after the
                            // field's write, whose coarse entries they replace.
                            let ctor = match effective {
                                _ if annotations.var_type.is_some() => None,
                                Expression::TableConstructor(tc) => Some(tc),
                                _ => None,
                            };
                            // A local table exported to the field (`ns.M = M`) is the
                            // field's table: its methods are, and its constructor's entries
                            // (all of them: its shape carries no declared entry) — a
                            // class's, only its functions, under `---@class`; none of the
                            // entries under a declared `---@type`.
                            let exported = match assigned_ident.map(|ident| ident.names()).as_deref() {
                                Some([local]) if plain_local_table(local, assign_offset) => Some(local.clone()),
                                _ => None,
                            };
                            let owner = canonical_name.clone();
                            let range = assign.syntax().text_range();
                            // An explicit inline `@private`/`@protected` on the field
                            // assignment wins; otherwise fall back to the name convention.
                            let field_visibility = if annotations.visibility != Visibility::Public {
                                annotations.visibility
                            } else {
                                default_visibility_for_name(&field_name, implicit_protected_prefix)
                            };
                            globals.push(ExternalGlobal {
                                name: canonical_name,
                                kind: ExternalGlobalKind::TableField(intermediates, field_name.clone(), value_kind),
                                params: Vec::new(), returns, return_names: Vec::new(), return_descriptions: Vec::new(), overloads: Vec::new(),
                                doc: annotations.doc, deprecated: false, deprecated_message: None, nodiscard: false, noreturn: false, constructor: false,
                                visibility: field_visibility, generics: Vec::new(),
                                defclass: None, defclass_parent: None, source_path: owned_path.clone(),
                                def_start: u32::from(range.start()), def_end: u32::from(range.end()),
                                builds_field: None, built_name: None, built_extends: false, type_narrows: None, type_narrows_class: None,
                                string_value: None, number_value: None,
                                is_override: false,
                                is_meta: false,
                                see: Vec::new(),
                                flavors: 0, flavor_guard: crate::analysis::narrowing::assignment_flavor_guard(annotations.flavor_guard, exprs.first()),
                                implicit_nil_return: false,
                                narrows_arg: None,
                                stores_into: None,
                                creates_global: None,
                                generates_events: None,
                                callback_event_arg: None,
                                requires: Vec::new(),
                                body_derived_returns: false,
                                self_param: None,
                                deferred_call_type: false,
                                assigned_call_offset,
                                extra_call_offsets: Vec::new(),
                                assigned_call_local,
                                through_local: None,
                                through_callee: None,
                                through_alias: false,
                                moved_from_local: false,
                                enum_members: false,
                                inferred_type,
                                in_function: false,
                                ctor_fields: Vec::new(),
                                declares_class: false,
                                declared_type,
                                annotated: false,
                                ctor_method: false,
                                export_method: false,
                                name_start: u32::from(range.start()),
                                name_end: u32::from(range.end()),
                                mixin_parents: Vec::new(),
                                returns_class_name: false,
                                returns_enum: false,
                                secret: None,
                                inferred_guard: None,
                                filled_params: Vec::new(),
                            });
                            match (ctor, &annotations.class) {
                                (Some(tc), Some(class_name)) => ctor_entries.push(&mut globals, CtorEntries::Methods, class_name, &[], &tc),
                                (Some(tc), None) => ctor_entries.push(&mut globals, CtorEntries::References, &owner, &names[1..], &tc),
                                (None, _) => {}
                            }
                            match (exported, &annotations.class) {
                                (Some(local), Some(class_name)) => {
                                    ctor_entries.export(&mut globals, &local, class_name, &[], Some(CtorEntries::Methods));
                                }
                                (Some(local), None) => {
                                    let entries = annotations.var_type.is_none().then_some(CtorEntries::Exported);
                                    ctor_entries.export(&mut globals, &local, &owner, &names[1..], entries);
                                }
                                (None, _) => {}
                            }
                            // Track the addon ns's depth-2 fields this file assigns (see
                            // `addon_assigned_fields`).
                            if is_addon_root && names.len() == 2 {
                                addon_assigned_fields.insert(field_name.clone());
                            }
                        }
                    }
                }
            }
            // `---@class C` on `local X = { ... }`: the constructor's function
            // entries are C's methods.
            Statement::LocalAssign(assign) => {
                if let (Some(name_list), Some(expr_list)) = (assign.name_list(), assign.expression_list())
                    && let ([name], [Expression::TableConstructor(tc)]) = (name_list.names().as_slice(), expr_list.expressions().as_slice())
                    && let Some(class_name) = class_vars.get(name)
                {
                    ctor_entries.push(&mut globals, CtorEntries::Methods, class_name, &[], tc);
                }
            }
            _ => {}
        }
    }

    tag_writes_through(&mut globals, through_span.take());

    // Flush buffered local table methods onto the tables they are exported as.
    // The local root is rewritten to the export's owner and its path prepended to
    // the buffered intermediates — e.g. `function Db.A.B:Foo()` buffered with
    // path=["A","B"], once flushed via `ns.Sub.Db = Db`, becomes a Method under the
    // addon ns with path=["Sub","Db","A","B"], which walk_deep_path then resolves
    // as `ns.Sub.Db.A.B:Foo()` (auto-creating any missing intermediate sub-tables).
    ctor_entries.push_exported_methods(&mut globals, &local_table_methods);

    // Register the *existence* of namespace/class fields assigned only from
    // inside function bodies. The scan above walks only top-level + control-flow
    // statements (via `collect_statements_recursive`), because the coarse
    // cross-file scan cannot reliably *type* values produced inside functions
    // (locals, `Mixin`'d frames, chained builder results, etc.) — committing a
    // wrong concrete type there causes worse false positives than it fixes. But
    // a field assigned to the addon namespace / a `@class` table from within a
    // function (e.g. `ns.CurrentFont = GetFont()` in an event handler) is still
    // a real field; never registering it makes every *read* of it elsewhere
    // false-positive as `undefined-field`.
    //
    // So we emit an existence-only entry (`FieldValueKind::Unknown`, no type)
    // for each such field. The build's Unknown-field pass registers an
    // otherwise-absent field as `any` (the honest "unknown") with no annotation —
    // enough to suppress `undefined-field` on reads without fabricating a shape
    // (so no `field-type-mismatch` on the write, no spurious `undefined-field` on
    // its own sub-fields, and — unlike a bare `table` — no false `type-mismatch`
    // when the field's value is passed to a typed parameter, nor `cannot-call`
    // when it is invoked) — and *skips* fields that already carry a precise type
    // or methods, so this never clobbers a better definition. Multi-target
    // assignments (`a.x, a.y = f()`) are handled uniformly by iterating every
    // LHS target.
    // Names bound as locals (incl. params and for-vars) anywhere in the file —
    // used to tell a genuine implicit-global write nested in a function body from
    // a reassignment of a function-scoped local. Computed lazily on the first
    // candidate so files without any in-function/multi-target writes pay nothing.
    let mut all_local_names: Option<HashSet<String>> = None;
    // Per-file variable/last-segment → `@class` map, mirroring what the
    // typed/bare self-field scanners use to gate a colon method's receiver.
    // Built lazily only when a deeply-nested `self.field = ...` needs it.
    let mut self_field_var_to_class: Option<HashMap<String, String>> = None;
    // Dotted paths of table-constructor keys (`NS.sel = { encounterIndex = … }`),
    // used to keep a forwarded-identifier write to such a structurally-defined
    // data field from being promoted to callable-or-unknown. Built lazily on the
    // first non-`self` identifier-RHS field write.
    // The globals the file assigns a table, whose fields a function body writing
    // them registers. Built lazily on the first field write on another root.
    let mut table_globals: Option<HashSet<String>> = None;
    // A field a function body writes a call, or a local a call initializes there
    // (`local f = CreateFrame(...)`), is typed as one written at file level: from
    // the call, which other files harvest (`assigned_call_offset`). What the body
    // writes through such a local, and the methods it defines on it, are the
    // object's: keyed by the local, they follow it to the fields it is assigned
    // to below (`move_written_members`).
    let function_locals = FunctionLocals::collect(root);
    let body_calls = BodyCalls { names: &file_names, locals: &function_locals };
    let call_local_kinds: Vec<FieldValueKind> = function_locals.call_locals.iter()
        .map(|local| body_calls.call_kind(&local.call))
        .collect();
    let written_value = |assign: &Assign<'_>, value: Expression<'_>| -> Option<WrittenValue> {
        enum Source<'s> { Call(FunctionCall<'s>), CallLocal(usize), FileLocal(String) }
        let source = match value {
            Expression::FunctionCall(call) => Source::Call(call),
            _ => {
                let ident = named_value(&value)?;
                let [local]: [String; 1] = ident.names().try_into().ok()?;
                if function_locals.root_binding(ident.syntax()).is_some() {
                    Source::CallLocal(function_locals.call_local_root(ident.syntax())?)
                } else if call_offsets.contains_key(&local) && local_at(&local, u32::from(assign.syntax().text_range().start())) {
                    Source::FileLocal(local)
                } else {
                    return None;
                }
            }
        };
        let annotations = extract_annotations(assign.syntax());
        let declared: Vec<AnnotationType> = annotations.var_type.into_iter()
            .chain(annotations.class.map(AnnotationType::Simple))
            .take(1)
            .collect();
        let undeclared = declared.is_empty();
        let call_start = |call: &FunctionCall<'_>| u32::from(call.syntax().text_range().start());
        Some(match source {
            Source::Call(call) => {
                let kind = body_calls.call_kind(&call);
                let typed = matches!(kind, FieldValueKind::FunctionCall { .. });
                if !typed && undeclared {
                    return None;
                }
                let call_offset = (typed && undeclared).then(|| call_start(&call));
                WrittenValue { kind, returns: declared, inferred: None, call_local: None, call_offset }
            }
            Source::CallLocal(i) => {
                let local = &function_locals.call_locals[i];
                let kind = call_local_kinds[i].clone();
                let call_offset = (undeclared && matches!(kind, FieldValueKind::FunctionCall { .. })).then(|| call_start(&local.call));
                WrittenValue { kind, returns: declared, inferred: None, call_local: undeclared.then(|| local.key.clone()), call_offset }
            }
            // As the scan above types `t.f = local` at file level.
            Source::FileLocal(local) => {
                let returns: Vec<AnnotationType> = if undeclared { local_values.declared_type(&local).into_iter().collect() } else { declared };
                let inferred = returns.is_empty().then(|| local_values.inferred_type(&local)).flatten();
                let call_local = (undeclared && returns.is_empty()).then(|| local.clone());
                let call_offset = call_local.as_ref().and_then(|local| call_offsets.get(local)).copied();
                WrittenValue { kind: local_values.kind(vec![local]), returns, inferred, call_local, call_offset }
            }
        })
    };
    for node in root.descendants() {
        if let Some(func) = FunctionDefinition::cast(node) {
            // `function f:m()` through a call local: a method of the call's object.
            if let Some(ident) = func.identifier()
                && let Some(i) = function_locals.call_local_root(ident.syntax())
                && let [_, path @ .., name] = ident.names().as_slice()
            {
                let key = &function_locals.call_locals[i].key;
                let is_colon = ident.is_call_to_self();
                let base = build_func_external(&func, func.syntax(), is_colon, owned_path.as_deref());
                globals.push(ExternalGlobal {
                    name: key.clone(),
                    kind: ExternalGlobalKind::Method(path.to_vec(), name.clone(), is_colon),
                    through_local: Some(key.clone()),
                    ..base
                });
            } else if !func.is_local()
                && node.ancestors().skip(1).any(|a| a.kind() == SyntaxKind::FunctionDefinition)
                && let Some(ident) = func.identifier()
                && addon_ns_var.is_some()
            {
                // `function ns.M.f()` inside a function (an initializer defining it):
                // its existence, as a function value written there is. The file's
                // harvest types it (a slot).
                let mut names = ident.names();
                expand_field_alias(&mut names, &field_aliases, node.text_range().start().into());
                if let [root, path @ .., name] = names.as_slice()
                    && addon_ns_var.as_deref() == Some(root.as_str())
                {
                    let range = func.syntax().text_range();
                    let (name_start, name_end) = ident.syntax().descendants_with_tokens()
                        .filter_map(|c| match c {
                            NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => Some((u32::from(t.text_range().start()), u32::from(t.text_range().end()))),
                            _ => None,
                        })
                        .last()
                        .unwrap_or((u32::from(range.start()), u32::from(range.end())));
                    globals.push(ExternalGlobal {
                        source_path: owned_path.clone(),
                        def_start: u32::from(range.start()),
                        def_end: u32::from(range.end()),
                        name_start,
                        name_end,
                        in_function: true,
                        ..ExternalGlobal::bare(ADDON_NS_NAME.to_string(), ExternalGlobalKind::TableField(path.to_vec(), name.clone(), FieldValueKind::Function))
                    });
                }
            }
            continue;
        }
        let Some(Statement::Assign(assign)) = Statement::cast(node) else { continue };
        let Some(var_list) = assign.variable_list() else { continue };
        let idents = var_list.identifiers();
        // The main loop already precisely handles single-target, top-level (and
        // control-flow) writes. We only need to fill the gaps it leaves: writes
        // nested inside a function body, and multi-target assignments
        // (`a.x, a.y = ...`), which it does not scan at all.
        let in_function = node.ancestors().any(|a| a.kind() == SyntaxKind::FunctionDefinition);
        if !in_function && idents.len() < 2 { continue; }
        // Per-target RHS, so a field assigned a function literal can be registered
        // callable (`FieldValueKind::Function`) rather than existence-only `any` —
        // preserving the precise callable type for hover/completion.
        let rhs_exprs = assign.expression_list().map(|el| el.expressions()).unwrap_or_default();
        for (target_idx, ident) in idents.iter().enumerate() {
            // Skip bracket-element writes (`ns.field[123] = ...`): those write to
            // an element of the field, not to the field itself.
            if ident.has_non_string_bracket_tail() { continue; }
            // Skip field/index writes through a parenthesized/prefix-expression base
            // (`(A or B).field = ...`): they target a member of the evaluated prefix,
            // not a bare global, even though `names()` collapses to the trailing name.
            if ident.has_prefix_expr_base() { continue; }
            let mut names = ident.names();
            let call_root = function_locals.call_local_root(ident.syntax())
                .filter(|_| !ident.has_non_string_bracket_in_chain());
            // Redirect `_G.field` to a top-level global (matches build_ir.rs).
            let mut was_g_redirect = false;
            if call_root.is_none() {
                if names.len() >= 2 && names[0] == "_G" && !local_vars.contains(&names[0]) {
                    names.remove(0);
                    was_g_redirect = true;
                }
                expand_field_alias(&mut names, &field_aliases, node.text_range().start().into());
            }
            // Single-name write: a bare `X = ...` (or `_G.X = ...`). The main loop
            // only catches these at top level / control flow, so a global created
            // inside a function body (e.g. a saved-variable global initialized in an
            // event handler) is otherwise never registered, making every cross-file
            // *read* of it false-positive as `undefined-global`. Register an
            // existence-only entry (no type) so reads resolve, mirroring the
            // Unknown-field treatment below. A bare name that is a local *anywhere*
            // in the file is a local reassignment, not a global — skip it (an
            // explicit `_G.X = ...` write is always a global, so it bypasses the
            // local check).
            // Extract the last Name token range from the identifier for precise
            // go-to-definition navigation (highlights just the name, not the
            // whole assignment statement).
            let last_name_range = ident.syntax().descendants_with_tokens()
                .filter_map(|c| match c {
                    NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => Some(t.text_range()),
                    _ => None,
                })
                .last();
            if names.len() == 1 {
                let name = &names[0];
                if !was_g_redirect {
                    let locals = all_local_names
                        .get_or_insert_with(|| collect_all_local_names(&root));
                    if locals.contains(name) { continue; }
                }
                let range = assign.syntax().text_range();
                let (ns, ne) = last_name_range
                    .map(|r| (u32::from(r.start()), u32::from(r.end())))
                    .unwrap_or((u32::from(range.start()), u32::from(range.end())));
                // A `_G.X = ...` redirect defines `X`; narrow the def range to the
                // `X` name token so navigation lands there, not on the leading `_G`.
                let (def_s, def_e) = if was_g_redirect {
                    (ns, ne)
                } else {
                    (u32::from(range.start()), u32::from(range.end()))
                };
                // A global a function initializes with a constructor (a saved
                // variable: `DB = DB or { ... }` in an event handler) is that table,
                // as at file level, with the entries a scan of the body can type.
                let (kind, ctor_fields) = match rhs_exprs.get(target_idx).map(|value| unwrap_logical_chain(*value)) {
                    Some(Expression::TableConstructor(tc)) => {
                        let entries = ctor_entry_kinds(&tc, |field, value| classify_body_ctor_entry(field, value, &callee_scope, &body_calls));
                        (ExternalGlobalKind::Table, entries.into_iter().map(|f| CtorField { kind: nil_entries_unknown(f.kind), ..f }).collect())
                    }
                    _ => (ExternalGlobalKind::Variable(FieldValueKind::Unknown), Vec::new()),
                };
                globals.push(ExternalGlobal {
                    name: name.clone(),
                    kind,
                    params: Vec::new(), returns: Vec::new(), return_names: Vec::new(), return_descriptions: Vec::new(), overloads: Vec::new(),
                    doc: None, deprecated: false, deprecated_message: None, nodiscard: false, noreturn: false, constructor: false,
                    visibility: Visibility::Public, generics: Vec::new(),
                    defclass: None, defclass_parent: None, source_path: owned_path.clone(),
                    def_start: def_s, def_end: def_e,
                    builds_field: None, built_name: None, built_extends: false, type_narrows: None, type_narrows_class: None,
                    string_value: None, number_value: None,
                    is_override: false,
                    is_meta: false,
                    see: Vec::new(),
                    flavors: 0, flavor_guard: 0,
                    implicit_nil_return: false,
                    narrows_arg: None,
                    stores_into: None,
                    creates_global: None,
                    generates_events: None,
                    callback_event_arg: None,
                    requires: Vec::new(),
                    body_derived_returns: false,
                    self_param: None,
                    deferred_call_type: false,
                    assigned_call_offset: None,
                    extra_call_offsets: Vec::new(),
                    assigned_call_local: None,
                    through_local: None,
                    through_callee: None,
                    through_alias: false,
                    moved_from_local: false,
                    enum_members: false,
                    inferred_type: None,
                    in_function: false,
                    ctor_fields,
                    declares_class: false,
                    declared_type: false,
                    annotated: false,
                    ctor_method: false,
                    export_method: false,
                    name_start: ns,
                    name_end: ne,
                    mixin_parents: Vec::new(),
                    returns_class_name: false,
                    returns_enum: false,
                    secret: None,
                    inferred_guard: None,
                    filled_params: Vec::new(),
                });
                continue;
            }
            if names.len() < 2 { continue; }
            let root_name = &names[0];
            let mut global_root = false;
            let mut foreign_root = false;
            let canonical_name = if let Some(i) = call_root {
                function_locals.call_locals[i].key.clone()
            } else if addon_ns_var.as_deref() == Some(root_name.as_str()) {
                ADDON_NS_NAME.to_string()
            } else if let Some(class_name) = class_vars.get(root_name) {
                class_name.clone()
            } else if let Some(type_name) = local_type_vars.get(root_name) {
                type_name.clone()
            } else if root_name == "self" {
                // `self.field = ...` inside a colon method. Resolve `self` to the
                // enclosing colon method's receiver so the field is registered
                // (existence-only) on that table. This fills the gap left by the
                // typed/funcall/bare self-field scanners (annotation_scanning.rs),
                // which only fire when the receiver is a recognized local @class —
                // they miss mixin tables (`Foo = {}` promoted to a class only via an
                // XML `mixin=` / `Mixin()` reference), whose self-field writes would
                // otherwise read as `undefined-field` cross-file. Walk outward to the
                // nearest *colon method*, skipping any anonymous or named non-colon
                // wrapper functions in between — `self` closes over the enclosing
                // colon method's `self` through both (e.g.
                // `self:On("x", function() self.y = 1 end)` and
                // `function Helpers.run() self.y = 1 end` nested in a method).
                let Some(func_ident) = node.ancestors()
                    .filter_map(FunctionDefinition::cast)
                    .filter_map(|fd| fd.identifier())
                    .find(|id| id.is_call_to_self())
                else { continue };
                let func_names = func_ident.names();
                if func_names.len() < 2 { continue; }
                let receiver = receiver_name(&func_names).to_string();
                if addon_ns_var.as_deref() == Some(receiver.as_str()) {
                    // `self` is the addon namespace (typed via its `@class`).
                    // Register on the namespace table; `merge_addon_ns_into_classes`
                    // forwards it to the class table where reads resolve. The
                    // typed/funcall/bare self-field scanners miss this because
                    // `build_var_to_class` only maps single-name `@class` assigns,
                    // not the `local _, ns = ... ---@class Foo` namespace pattern.
                    ADDON_NS_NAME.to_string()
                } else if class_vars.contains_key(&receiver)
                    || local_type_vars.contains_key(&receiver)
                {
                    // Covered by the self-field scanners via ClassDecl.fields;
                    // emitting here would be a filtered no-op, so skip.
                    continue;
                } else {
                    // Mixin path. `self` is keyed by the receiver's single (leaf)
                    // name, so the field lands on whichever class/table later
                    // resolves to that name. That is only safe when the leaf
                    // unambiguously identifies the table `self` refers to:
                    //   • a *single-name* receiver (`function Mixin:M()`) is the
                    //     method's own root, so the leaf *is* that table — the
                    //     plain-global mixin pattern (`DataProviderMixin = {}`
                    //     promoted to a class only via an XML `mixin=` / `Mixin()`
                    //     reference), which is invisible to the typed/bare scanners
                    //     and the whole reason this path exists; or
                    //   • a *deeply-nested* receiver (`function A.B.C:M()`) whose
                    //     leaf names a recognized `@class` — matching the
                    //     typed/bare self-field scanners, which key cross-file
                    //     classes by their single name via `var_to_class`.
                    // A deeply-nested receiver whose leaf is *not* a known class
                    // would key by a bare name that can collide with an unrelated
                    // same-named global (the field would land on the wrong table),
                    // so skip it rather than misattribute. A function-scoped local
                    // can't be a cross-file mixin table either.
                    let locals = all_local_names.get_or_insert_with(|| collect_all_local_names(&root));
                    // A method defined through a local bound to a global
                    // (`local MT = _G.MyAddon`, `function MT:m()`): `self` is the
                    // global, whose field this is, as written through the local.
                    if func_names.len() == 2
                        && !class_vars.contains_key(&receiver)
                        && !local_type_vars.contains_key(&receiver)
                        && let Some(global) = aliased_global(&global_alias_roots, &receiver, u32::from(func_ident.syntax().text_range().start()))
                    {
                        if !ident.has_non_string_bracket_in_chain() {
                            let mut names = names.clone();
                            names[0] = global.to_string();
                            globals.push(foreign_field_global(&names, assign.syntax(), ident, in_function, target_annotated(&assign, target_idx, rhs_exprs.get(target_idx)), owned_path.clone()));
                        }
                        continue;
                    }
                    if locals.contains(&receiver) {
                        // A local table the file exports (`ns.Viewer = Viewer`): its
                        // methods are the export's (`push_exported_methods`), and so are
                        // the fields they write through `self` — their existence, which
                        // the files writing them type (the slot harvest).
                        if func_names.len() == 2
                            && !ident.has_non_string_bracket_in_chain()
                            && let Some(exports) = ctor_entries.exports.get(&receiver)
                        {
                            for export in exports {
                                let mut export_names = vec![export.owner.clone()];
                                export_names.extend(export.path.iter().cloned());
                                export_names.extend(names[1..].iter().cloned());
                                globals.push(foreign_field_global(&export_names, assign.syntax(), ident, in_function, target_annotated(&assign, target_idx, rhs_exprs.get(target_idx)), owned_path.clone()));
                            }
                        }
                        continue;
                    }
                    if func_names.len() == 2 {
                        receiver
                    } else if let Some(class_name) = self_field_var_to_class
                        .get_or_insert_with(|| build_var_to_class(&all_stmts))
                        .get(&receiver)
                        .cloned()
                    {
                        class_name
                    } else {
                        continue;
                    }
                }
            } else if let Some(global) = aliased_global(&global_alias_roots, root_name, u32::from(node.text_range().start())) {
                // Through a local bound to a global (`local MT = MyAddon`).
                foreign_root = true;
                global.to_string()
            } else if table_globals
                .get_or_insert_with(|| collect_table_globals(&root, all_local_names.get_or_insert_with(|| collect_all_local_names(&root))))
                .contains(root_name)
            {
                // A field of a table global the file builds (a saved variable it
                // initializes in an event handler) written a call, as at file
                // level. Not of a global only another file or the game defines (a
                // Blizzard frame).
                global_root = true;
                root_name.clone()
            } else if !all_local_names.get_or_insert_with(|| collect_all_local_names(&root)).contains(root_name) {
                // A global the file neither declares nor builds: another file's table,
                // if a workspace file builds one.
                foreign_root = true;
                root_name.clone()
            } else {
                // Not a known namespace/class root (e.g. a function-local table):
                // the coarse scan can't attribute the field, so skip.
                continue;
            };
            let intermediates: Vec<String> = names[1..names.len()-1].to_vec();
            let field_name = names[names.len()-1].clone();
            // A function-literal RHS registers callable so calls on the field
            // (`self.cb()`) don't false-positive as `cannot-call`. A call, or a local
            // a call initializes, is typed as at file level (`written_value`).
            // Everything else (a forwarded value, a table constructor, a literal)
            // stays existence-only as `any`: its file's harvest types it.
            let written = match (idents.len(), rhs_exprs.as_slice()) {
                (1, [value]) => written_value(&assign, unwrap_logical_chain(*value)),
                _ => None,
            };
            // A field of a table global the file builds, written a value the scan
            // doesn't type, exists as one through another file's global would.
            if foreign_root || (global_root && written.is_none()) {
                // An element's field (`G.list[i].f = v`) is no field of the list.
                if ident.has_non_string_bracket_in_chain() {
                    continue;
                }
                let mut names = names.clone();
                names[0] = canonical_name;
                globals.push(foreign_field_global(&names, assign.syntax(), ident, in_function, target_annotated(&assign, target_idx, rhs_exprs.get(target_idx)), owned_path.clone()));
                continue;
            }
            let existence_kind = match rhs_exprs.get(target_idx) {
                Some(Expression::Function(_)) => FieldValueKind::Function,
                _ => FieldValueKind::Unknown,
            };
            let (field_value_kind, returns, inferred_type, assigned_call_local, assigned_call_offset) = match written {
                Some(WrittenValue { kind, returns, inferred, call_local, call_offset }) => (kind, returns, inferred, call_local, call_offset),
                None => (existence_kind, Vec::new(), None, None, None),
            };
            let range = assign.syntax().text_range();
            let (ns, ne) = last_name_range
                .map(|r| (u32::from(r.start()), u32::from(r.end())))
                .unwrap_or((u32::from(range.start()), u32::from(range.end())));
            let through_local = match call_root {
                Some(i) => Some(function_locals.call_locals[i].key.clone()),
                None => call_classes.contains(root_name).then(|| root_name.clone()),
            };
            let annotated = returns.is_empty() && target_annotated(&assign, target_idx, rhs_exprs.get(target_idx));
            globals.push(ExternalGlobal {
                name: canonical_name,
                kind: ExternalGlobalKind::TableField(intermediates, field_name, field_value_kind),
                params: Vec::new(), returns, return_names: Vec::new(), return_descriptions: Vec::new(), overloads: Vec::new(),
                doc: None, deprecated: false, deprecated_message: None, nodiscard: false, noreturn: false, constructor: false,
                visibility: Visibility::Public, generics: Vec::new(),
                defclass: None, defclass_parent: None, source_path: owned_path.clone(),
                def_start: u32::from(range.start()), def_end: u32::from(range.end()),
                builds_field: None, built_name: None, built_extends: false, type_narrows: None, type_narrows_class: None,
                string_value: None, number_value: None,
                is_override: false,
                is_meta: false,
                see: Vec::new(),
                flavors: 0, flavor_guard: 0,
                implicit_nil_return: false,
                narrows_arg: None,
                stores_into: None,
                creates_global: None,
                generates_events: None,
                callback_event_arg: None,
                requires: Vec::new(),
                body_derived_returns: false,
                self_param: None,
                deferred_call_type: false,
                assigned_call_offset,
                extra_call_offsets: Vec::new(),
                assigned_call_local,
                through_local,
                through_callee: None,
                through_alias: false,
                moved_from_local: false,
                enum_members: false,
                inferred_type,
                in_function,
                ctor_fields: Vec::new(),
                declares_class: false,
                declared_type: false,
                annotated,
                ctor_method: false,
                export_method: false,
                name_start: ns,
                name_end: ne,
                mixin_parents: Vec::new(),
                returns_class_name: false,
                returns_enum: false,
                secret: None,
                inferred_guard: None,
                filled_params: Vec::new(),
            });
        }
    }

    // Methods hung on `@class`-typed locals *inside* function bodies (the coarse
    // scan above only reaches top-level + control-flow statements).
    scan_nested_typed_local_methods(&block, &HashMap::default(), false, owned_path.as_deref(), &mut globals);

    // A call local never leaves its file, so what was written through it moves here.
    if let std::borrow::Cow::Owned(moved) = move_written_members(&globals, |g| g.through_local.as_deref().is_some_and(is_call_local_key)) {
        globals = moved;
    }
    // What was written through a call-class local, or assigned it, with the function
    // its call calls, whose declaration decides whether the local is the class.
    for g in &mut globals {
        let local = g.through_local.as_ref().or(g.assigned_call_local.as_ref());
        if let Some(callee) = local.and_then(|local| through_callees.get(local)) {
            g.through_callee = Some(callee.clone());
        }
    }

    globals.extend(scan_element_stores(root, owned_path.as_deref(), &class_vars));

    let addon_ns_class = addon_ns_var.as_ref()
        .and_then(|var| class_vars.get(var))
        .cloned();
    (globals, addon_ns_class)
}

/// What a local holds where it may be a field's table or a function: the name chains it
/// is given, within the code that sees it.
struct LocalChains {
    visible: std::ops::Range<u32>,
    chains: Vec<Vec<String>>,
}

/// The names of the fields whose tables the file stores elements into, once per callee
/// (`ExternalGlobalKind::ElementStore`), also through a local bound to the field or the
/// callee. By name alone: whose field it is, and what is stored, isn't looked at beyond
/// skipping values that can't be an object, save for a method's own (`self.items[1] = v`),
/// whose class `class_vars` may give.
fn scan_element_stores(root: SyntaxNode<'_>, source_path: Option<&Path>, class_vars: &HashMap<String, String>) -> Vec<ExternalGlobal> {
    let chain = |expr: &Expression<'_>| match expr {
        Expression::Identifier(ident) if ident.is_name_chain() && !ident.has_non_string_bracket_tail() => Some(ident.names()),
        _ => None,
    };
    let is_object = |value: &Expression<'_>| !matches!(value, Expression::Literal(_) | Expression::Function(_) | Expression::TableConstructor(_));
    let mut locals: HashMap<String, Vec<LocalChains>> = HashMap::default();
    // `s = view.items`, of a local declared before.
    let mut assigned: Vec<(String, u32, Vec<String>)> = Vec::new();
    let mut stores: Vec<(SyntaxNode<'_>, Vec<String>, Vec<String>)> = Vec::new();
    for node in root.descendants() {
        let start = u32::from(node.text_range().start());
        if let Some(assign) = LocalAssign::cast(node) {
            let Some(names) = assign.name_list() else { continue };
            let values = assign.expression_list().map(|values| values.expressions()).unwrap_or_default();
            // It is seen from the end of its statement to the end of the block.
            let block_end = node.parent().map_or(u32::MAX, |block| u32::from(block.text_range().end()));
            for (i, name) in names.names().into_iter().enumerate() {
                locals.entry(name).or_default().push(LocalChains {
                    visible: u32::from(node.text_range().end())..block_end,
                    chains: values.get(i).and_then(chain).into_iter().collect(),
                });
            }
        } else if let Some(assign) = Assign::cast(node) {
            let (Some(targets), Some(values)) = (assign.variable_list(), assign.expression_list()) else { continue };
            let values = values.expressions();
            for (i, target) in targets.identifiers().iter().enumerate() {
                if !target.is_name_chain() { continue; }
                if target.has_non_string_bracket_tail() {
                    if values.get(i).or(values.last()).is_some_and(is_object) {
                        stores.push((node, target.names(), Vec::new()));
                    }
                } else if let [local] = target.names().as_slice()
                    && let Some(chain) = values.get(i).and_then(chain)
                {
                    assigned.push((local.clone(), start, chain));
                }
            }
        } else if let Some(call) = FunctionCall::cast(node)
            && node.kind() != SyntaxKind::MethodCall
            && let Some(args) = call.arguments().map(|args| args.expressions())
            && let [table, .., value] = args.as_slice()
            && is_object(value)
            && let Some(table) = chain(table)
            && let Some(callee) = call.identifier().filter(|callee| callee.is_name_chain())
        {
            stores.push((node, table, callee.names()));
        }
    }
    // The binding of `name` at `at`: the last to start of those seen there.
    let binding = |locals: &HashMap<String, Vec<LocalChains>>, name: &str, at: u32| {
        locals.get(name)?.iter().enumerate()
            .filter(|(_, local)| local.visible.contains(&at))
            .max_by_key(|(_, local)| local.visible.start)
            .map(|(i, _)| i)
    };
    for (name, at, chain) in assigned {
        if let Some(i) = binding(&locals, &name, at) {
            locals.get_mut(&name).expect("a bound local")[i].chains.push(chain);
        }
    }
    let through_local = |names: Vec<String>, at: u32| match names.as_slice() {
        [local] => match binding(&locals, local, at) {
            Some(i) if !locals[local][i].chains.is_empty() => locals[local][i].chains.clone(),
            _ => vec![names],
        },
        _ => vec![names],
    };
    // The class whose method `node` is in: its `self` is an object of it.
    let own_class = |node: SyntaxNode<'_>| {
        let method = node.ancestors().filter_map(FunctionDefinition::cast)
            .find_map(|func| {
                let names = func.identifier().filter(|name| name.is_call_to_self()).map(|name| name.names());
                let takes_self = names.is_some() || func.params().is_some_and(|params| params.parameters().iter().any(|p| p == "self"));
                takes_self.then_some(names)
            })??;
        let [receiver, _] = method.as_slice() else { return None };
        class_vars.get(receiver).cloned()
    };
    let mut found: Vec<(String, Vec<String>, Option<String>)> = Vec::new();
    for (node, table, callee) in stores {
        let at = u32::from(node.text_range().start());
        let callees = through_local(callee, at);
        for mut table in through_local(table, at) {
            let Some(field) = table.pop().filter(|_| !table.is_empty()) else { continue };
            let owner = if table == ["self"] { own_class(node) } else { None };
            found.extend(callees.iter().map(|callee| (field.clone(), callee.clone(), owner.clone())));
        }
    }
    found.sort_unstable();
    found.dedup();
    found.into_iter()
        .map(|(field, callee, owner)| ExternalGlobal {
            source_path: source_path.map(Path::to_path_buf),
            ..ExternalGlobal::bare(String::new(), ExternalGlobalKind::ElementStore { field, callee, owner })
        })
        .collect()
}

/// Walk a function call chain to find the outermost colon-call with a string literal first argument.
/// For `Y:Init("ClassName")` returns `Some("ClassName")`.
/// For `Y:From("Z"):Include("ClassName")` returns `Some("ClassName")` (outermost call's arg).
/// Only matches colon-calls (`:Method(...)`) to avoid false positives on dot-calls like `Enum.New(...)`.
/// Returns None if no matching call is found.
fn extract_string_arg_from_call_chain(call: &FunctionCall<'_>) -> Option<String> {
    // Check if this call uses colon syntax (method call)
    let ident = call.identifier()?;
    let is_colon = ident.is_call_to_self();
    if is_colon
        && let Some(arg_list) = call.arguments() {
            let args = arg_list.expressions();
            if let Some(Expression::Literal(lit)) = args.first()
                && let Some(s) = lit.get_string() {
                    let name = s.trim_matches(|c| c == '"' || c == '\'').to_string();
                    if !name.is_empty() {
                        return Some(name);
                    }
                }
        }
    // Check nested call in the identifier (for method chains)
    let nested = ident.syntax().children().find_map(FunctionCall::cast)?;
    ensure_sufficient_stack(|| extract_string_arg_from_call_chain(&nested))
}

/// The nested *receiver* call of `call`, if any — the call whose result `call` is
/// invoked on. Descends through grouping nodes (`(expr)`) so a parenthesized
/// receiver like `(getReg()):asType(...)` still reaches `getReg()`, and skips the
/// argument list so a call passed as an *argument* is never mistaken for the
/// receiver. Returns `None` when the receiver is a bare name / dotted path (the
/// chain's root) — or when there is no receiver (a plain `f(...)` call).
fn nested_receiver_call<'a>(call: &FunctionCall<'a>) -> Option<FunctionCall<'a>> {
    let ident = call.identifier()?;
    ident.syntax().children().find_map(|child| {
        if ExpressionList::cast(child).is_some() {
            return None; // argument list, not the receiver
        }
        FunctionCall::cast(child).or_else(|| child.descendants().find_map(FunctionCall::cast))
    })
}

/// Whether a (possibly chained) receiver is the "navigate to a class by name"
/// idiom: every call in the chain is a colon method-call taking a string-literal
/// first argument, bottoming out at a bare name
/// (`Base:From("Lib"):IncludeClassType("Class")`).
///
/// This is the signal that the defclass-local heuristic below may bind the local
/// to the class named by the outer string. It deliberately rejects instance
/// transforms — `getReg():asType("Class")` and `h:getReg():asType("Class")` —
/// where an intermediate call yields a runtime instance (no string key) and the
/// outer string is merely a parameter, not a class the local becomes. Classifying
/// by call *form* alone (`is_call_to_self`) can't separate those from navigation:
/// both are `name:m():m()`. Requiring a string-literal key on *every* hop is what
/// distinguishes name-navigation from instance access. The coarse scanner has no
/// callee `@return`/`@generic` type info, so this syntactic key check stands in for
/// "the method returns the class it was passed the name of".
fn chain_is_string_keyed_navigation(call: &FunctionCall<'_>) -> bool {
    let Some(ident) = call.identifier() else { return false };
    // This hop must be `:Method("name-literal")`.
    if !ident.is_call_to_self() || extract_first_string_arg(call).is_none() {
        return false;
    }
    match nested_receiver_call(call) {
        Some(nested) => ensure_sufficient_stack(|| chain_is_string_keyed_navigation(&nested)),
        None => true, // reached the bare-name root
    }
}

/// Extract the first string literal argument from a plain (non-colon) function call.
/// For `DefineClass("MyComp")` returns `Some("MyComp")`.
/// Used alongside `extract_string_arg_from_call_chain` to populate `class_vars`
/// for locals assigned from factory-style function calls.
fn extract_first_string_arg(call: &FunctionCall<'_>) -> Option<String> {
    let arg_list = call.arguments()?;
    let args = arg_list.expressions();
    if let Some(Expression::Literal(lit)) = args.first()
        && let Some(s) = lit.get_string() {
            let name = s.trim_matches(|c| c == '"' || c == '\'').to_string();
            if !name.is_empty() {
                return Some(name);
            }
        }
    None
}

/// Extract a non-empty string literal value from an expression, stripping quotes.
fn string_literal_value(expr: &Expression<'_>) -> Option<String> {
    if let Expression::Literal(lit) = expr {
        let s = lit.get_string()?.trim_matches(|c| c == '"' || c == '\'').to_string();
        if !s.is_empty() { return Some(s); }
    }
    None
}

/// Map of function name → [`CreatesGlobalSpec`]. Built from stub globals'
/// `creates_global` field via [`build_creates_global_map`] and threaded into the
/// global scanner so the set of "creates a named global" functions is
/// annotation-driven, not hard-coded.
pub type CreatesGlobalMap = HashMap<String, super::CreatesGlobalSpec>;

/// Build a [`CreatesGlobalMap`] from a slice of globals (typically the stub
/// globals), collecting those that carry a `@creates-global` annotation.
pub fn build_creates_global_map(globals: &[ExternalGlobal]) -> CreatesGlobalMap {
    globals.iter()
        .filter_map(|g| g.creates_global.as_ref().map(|cg| (g.name.clone(), cg.clone())))
        .collect()
}

/// Name chains of the `@returns-enum` functions among `globals`, as a call site
/// spells them (`function EnumUtil.MakeEnum` → `["EnumUtil", "MakeEnum"]`). Matched
/// against the callee of a string-literal call the annotation scan recorded for a
/// `@class`/`@enum` declaration ([`super::EnumCallDecl`]).
pub fn build_returns_enum_paths<'a>(globals: impl IntoIterator<Item = &'a ExternalGlobal>) -> HashSet<Vec<String>> {
    globals.into_iter()
        .filter(|g| g.returns_enum)
        .filter_map(|g| match &g.kind {
            ExternalGlobalKind::Function => Some(vec![g.name.clone()]),
            ExternalGlobalKind::Method(path, method, _) => {
                Some(std::iter::once(&g.name).chain(path).chain(std::iter::once(method)).cloned().collect())
            }
            _ => None,
        })
        .collect()
}

/// `globals` with every value assigned from an `@returns-enum` call (callee in
/// `returns_enum_paths`, all arguments string literals) rewritten to what its
/// equivalent table constructor scans to: a field `X.f = MakeEnum("A", "B")`
/// becomes `X.f = { A = 1, B = 2 }`, and a global `X = MakeEnum("A", "B")` becomes
/// `X = {}` plus the writes `X.A = 1`, `X.B = 2`. An explicit `@type`/`@class`
/// annotation keeps governing the value. Borrowed unchanged when nothing applies.
/// Runs in the global build, which (unlike the file scan) knows the stubs.
pub fn apply_enum_call_globals<'a>(
    globals: &'a [ExternalGlobal],
    returns_enum_paths: &HashSet<Vec<String>>,
) -> std::borrow::Cow<'a, [ExternalGlobal]> {
    let enum_members = |g: &ExternalGlobal| -> Option<Vec<(String, FieldValueKind)>> {
        let (ExternalGlobalKind::Variable(FieldValueKind::FunctionCall { callee, literal_args, .. })
            | ExternalGlobalKind::TableField(_, _, FieldValueKind::FunctionCall { callee, literal_args, .. })) = &g.kind
        else { return None };
        if literal_args.is_empty() || !returns_enum_paths.contains(callee) { return None; }
        // An explicit annotation keeps governing the value; the class the scan reads
        // off an exported local (`F("Name", ...)` naming `Name`) is replaced.
        if !g.returns.is_empty() { return None; }
        let mut members: Vec<(String, FieldValueKind)> = Vec::new();
        for (i, name) in literal_args.iter().enumerate() {
            let value = FieldValueKind::Number(Some((i + 1).to_string()));
            // A repeated name keeps its last position, as `tInvert` does at runtime.
            match members.iter_mut().find(|(n, _)| n == name) {
                Some(member) => member.1 = value,
                None => members.push((name.clone(), value)),
            }
        }
        Some(members)
    };
    if !globals.iter().any(|g| enum_members(g).is_some()) {
        return std::borrow::Cow::Borrowed(globals);
    }
    let mut out = Vec::with_capacity(globals.len());
    for g in globals {
        let Some(members) = enum_members(g) else {
            out.push(g.clone());
            continue;
        };
        if let ExternalGlobalKind::TableField(path, field, _) = &g.kind {
            let kind = ExternalGlobalKind::TableField(path.clone(), field.clone(), FieldValueKind::Table(members));
            out.push(ExternalGlobal { kind, returns: Vec::new(), inferred_type: None, enum_members: true, ..g.clone() });
        } else {
            out.push(ExternalGlobal { kind: ExternalGlobalKind::Table, returns: Vec::new(), inferred_type: None, ..g.clone() });
            for (name, value) in members {
                let kind = ExternalGlobalKind::TableField(Vec::new(), name, value);
                out.push(ExternalGlobal { kind, returns: Vec::new(), inferred_type: None, enum_members: true, ..g.clone() });
            }
        }
    }
    std::borrow::Cow::Owned(out)
}

/// How many fields deep [`settle_call_classes`] follows a local assigned to a
/// field of another (`a.b = w`), whose members follow it there in turn.
const MAX_INSTANCE_MOVE_DEPTH: usize = 8;

/// A local of a file, as `(source_path, name)`.
type FileLocal<'g> = (Option<&'g Path>, &'g str);

/// The generic a backtick-typed parameter (`` `T` ``) binds, when `generics`
/// declares it.
fn backtick_generic<'a>(param: &'a AnnotationType, generics: &[&str]) -> Option<&'a str> {
    match param {
        AnnotationType::Backtick(inner) => match inner.as_ref() {
            AnnotationType::Simple(name) if generics.contains(&name.as_str()) => Some(name),
            _ => None,
        },
        AnnotationType::Union(members) => members.iter().find_map(|m| backtick_generic(m, generics)),
        AnnotationType::NonNil(inner) => backtick_generic(inner, generics),
        _ => None,
    }
}

/// Whether a signature names a class by an argument: a backtick-typed parameter
/// binding a generic it returns (`` @param name `T` `` with `@return T`), which
/// the per-file engine types the call as the class the argument names. Only a
/// return that is the generic itself counts (`T`, `T?`, `T & U`), not one built
/// from it (`T[]`, `Pool<T>`, `fun(): T`): such a call returns no instance of it.
pub fn signature_names_class<'a>(generics: &[&str], params: impl IntoIterator<Item = &'a AnnotationType>, returns: &[AnnotationType]) -> bool {
    params.into_iter().filter_map(|p| backtick_generic(p, generics)).any(|t| returns.iter().any(|r| returns_generic(r, t)))
}

/// Whether the return `ret` is the generic `t` itself: bare, or a member of a
/// union, an intersection or a non-nil assertion.
fn returns_generic(ret: &AnnotationType, t: &str) -> bool {
    match ret {
        AnnotationType::Simple(name) => name == t,
        AnnotationType::Union(members) | AnnotationType::Intersection(members) => members.iter().any(|m| returns_generic(m, t)),
        AnnotationType::NonNil(inner) => returns_generic(inner, t),
        _ => false,
    }
}

/// The names the workspace's functions are called by whose declarations name a
/// class by an argument ([`signature_names_class`]) or define one (`@defclass`),
/// and of its callable classes whose call does.
pub fn class_naming_functions(globals: &[ExternalGlobal], classes: &[super::ClassDecl]) -> HashSet<String> {
    let mut names: HashSet<String> = HashSet::default();
    for g in globals {
        let name = match &g.kind {
            ExternalGlobalKind::Function => g.name.rsplit(['.', ':']).next().unwrap_or(&g.name),
            ExternalGlobalKind::Method(_, name, _) => name.as_str(),
            _ => continue,
        };
        let generics: Vec<&str> = g.generics.iter().map(|(n, _)| n.as_str()).collect();
        if g.defclass.is_some()
            || signature_names_class(&generics, g.params.iter().map(|p| &p.typ), &g.returns)
            || g.overloads.iter().any(|o| signature_names_class(&generics, o.params.iter().map(|p| &p.typ), &o.returns))
        {
            names.insert(name.to_string());
        }
    }
    for class in classes {
        let generics: Vec<&str> = class.generics.iter().map(|(n, _)| n.as_str()).collect();
        if class.overloads.iter().any(|o| signature_names_class(&generics, o.params.iter().map(|p| &p.typ), &o.returns)) {
            names.insert(class.name.clone());
        }
    }
    names
}

/// Settle what the file writes through a local whose call names a class by its
/// string argument (`local w = F("Name", ...)`, scanned as written on `Name`,
/// `ExternalGlobal::through_local`): it is that class's where the callee's
/// declaration names a class by the argument (`DefineClass("Name")`,
/// `LibStub("Lib")`), which `names_class(class, callee)` says. Elsewhere
/// (`UnitName("player")`, or `CreateFrame("Frame")`, which returns an instance of
/// a built-in class) the call's object holds it, so it goes to the fields the
/// local is assigned to (`t.f = w`, `assigned_call_local`), as if written `t.f.x
/// = v`. The scan can't tell these apart: it runs before the declarations of the
/// functions it calls are known. Nothing here types a value: a field assigned the
/// local is its file's to type (the call it is, harvested).
pub fn settle_call_classes<'g>(
    globals: &'g [ExternalGlobal],
    names_class: impl Fn(&str, Option<&str>) -> bool,
) -> std::borrow::Cow<'g, [ExternalGlobal]> {
    move_written_members(globals, |g| g.through_local.is_some() && !names_class(&g.name, g.through_callee.as_deref()))
}

/// Move what was written through a local (`ExternalGlobal::through_local`), the
/// entries `moves` picks, to the fields the local is assigned to (see
/// [`settle_call_classes`]).
fn move_written_members<'g>(
    globals: &'g [ExternalGlobal],
    moves: impl Fn(&ExternalGlobal) -> bool,
) -> std::borrow::Cow<'g, [ExternalGlobal]> {
    let mut members: HashMap<FileLocal<'g>, Vec<&'g ExternalGlobal>> = HashMap::default();
    for g in globals {
        if moves(g)
            && let Some(local) = &g.through_local
        {
            members.entry((g.source_path.as_deref(), local.as_str())).or_default().push(g);
        }
    }
    if members.is_empty() {
        return std::borrow::Cow::Borrowed(globals);
    }
    let mut moved = MovedMembers { members, expanding: Vec::new(), targets: HashMap::default() };
    let mut out = Vec::with_capacity(globals.len());
    for g in globals {
        if moves(g) {
            continue;
        }
        out.push(g.clone());
        if let Some(local) = &g.assigned_call_local {
            moved.push_at(g, (g.source_path.as_deref(), local.as_str()), &mut out);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// What [`settle_call_classes`] moves: the members written through each local,
/// to the fields it is assigned to.
struct MovedMembers<'g> {
    members: HashMap<FileLocal<'g>, Vec<&'g ExternalGlobal>>,
    /// The locals whose members are being moved, outermost first, with the field
    /// path they go to: one of them assigned again inside (`child.owner = frame`)
    /// is that same object, a reference to that field rather than another to copy.
    expanding: Vec<(FileLocal<'g>, Vec<String>)>,
    /// How many fields each local's members went to, at most
    /// `MAX_LOCAL_TABLE_EXPORTS` as for a local table: locals holding one another
    /// would otherwise unfold into every path.
    targets: HashMap<FileLocal<'g>, usize>,
}

impl<'g> MovedMembers<'g> {
    /// Push the members of `local`, which the field write `export` assigns (`t.f =
    /// w`), as writes of that field (`t.f.x = v`), then theirs for a local one of
    /// them assigns in turn.
    fn push_at(&mut self, export: &ExternalGlobal, local: FileLocal<'g>, out: &mut Vec<ExternalGlobal>) {
        let ExternalGlobalKind::TableField(path, field, _) = &export.kind else { return };
        let Some(members) = self.members.get(&local).cloned() else { return };
        if self.expanding.len() >= MAX_INSTANCE_MOVE_DEPTH {
            return;
        }
        let targets = self.targets.entry(local).or_default();
        if *targets >= MAX_LOCAL_TABLE_EXPORTS {
            return;
        }
        *targets += 1;
        let mut prefix = path.clone();
        prefix.push(field.clone());
        self.expanding.push((local, std::iter::once(export.name.clone()).chain(prefix.iter().cloned()).collect()));
        for member in members {
            let kind = match &member.kind {
                ExternalGlobalKind::Method(inner, name, is_colon) => {
                    ExternalGlobalKind::Method(prefix.iter().chain(inner).cloned().collect(), name.clone(), *is_colon)
                }
                ExternalGlobalKind::TableField(inner, name, value) => {
                    ExternalGlobalKind::TableField(prefix.iter().chain(inner).cloned().collect(), name.clone(), value.clone())
                }
                _ => continue,
            };
            let mut write = ExternalGlobal {
                name: export.name.clone(),
                kind,
                through_local: export.through_local.clone(),
                moved_from_local: true,
                ..member.clone()
            };
            let Some(next) = member.assigned_call_local.as_deref().map(|next| (member.source_path.as_deref(), next)) else {
                out.push(write);
                continue;
            };
            if let Some((_, enclosing)) = self.expanding.iter().find(|(l, _)| *l == next) {
                if let ExternalGlobalKind::TableField(_, _, value) = &mut write.kind {
                    *value = FieldValueKind::FieldRef(enclosing.clone());
                }
                out.push(ExternalGlobal { returns: Vec::new(), assigned_call_offset: None, assigned_call_local: None, ..write });
                continue;
            }
            out.push(write.clone());
            ensure_sufficient_stack(|| self.push_at(&write, next, out));
        }
        self.expanding.pop();
    }
}

/// Scan a file for calls to `@creates-global` functions and return the implicit
/// named globals they create as a side effect (e.g. WoW's
/// `CreateFrame(type, "Name")` creates `_G.Name`). Registering these eliminates
/// false `undefined-global` at read sites in other files (mirrors how
/// `xml_scan.rs` registers `name=` frames as `ExternalGlobal`). Returns an empty
/// vec when `specs` is empty (no `@creates-global` functions known).
pub fn scan_created_globals(
    root: SyntaxNode<'_>,
    specs: &CreatesGlobalMap,
    source_path: Option<&Path>,
) -> Vec<ExternalGlobal> {
    let mut out = Vec::new();
    if specs.is_empty() { return out; }
    let owned_path = source_path.map(|p| p.to_path_buf());
    // Walk every call in the file (not just top-level statements): a named global
    // is created wherever the call runs — inside an init function body, as a
    // nested call argument (`AceEvent:Embed(CreateFrame(...))`), etc.
    for node in root.descendants() {
        let Some(call) = FunctionCall::cast(node) else { continue };
        if let Some(name) = extract_created_global(&call, specs) {
            // The callee is always a plain global name (e.g. CreateFrame), so no
            // addon_ns / class_vars normalization is needed.
            let callee_names = call.identifier().map(|id| id.names()).unwrap_or_default();
            let range = call.syntax().text_range();
            // No explicit `returns`: the global is marked `deferred_call_type` so
            // its type is harvested from the creating call's *resolved* return
            // type (`def_start` locates the call in `source_path`). This yields the
            // full type — including any template/mixin intersection a `CreateFrame`
            // call produces — instead of a coarse annotation-reconstructed type.
            out.push(ExternalGlobal {
                name,
                kind: ExternalGlobalKind::Variable(FieldValueKind::FunctionCall {
                    callee: callee_names,
                    first_string_arg: None,
                    literal_args: Vec::new(),
                    arg_refs: Vec::new(),
                }),
                params: Vec::new(),
                returns: Vec::new(),
                return_names: Vec::new(),
                return_descriptions: Vec::new(),
                overloads: Vec::new(),
                doc: None,
                deprecated: false,
                deprecated_message: None,
                nodiscard: false,
                noreturn: false,
                constructor: false,
                visibility: Visibility::Public,
                generics: Vec::new(),
                defclass: None,
                defclass_parent: None,
                source_path: owned_path.clone(),
                def_start: u32::from(range.start()),
                def_end: u32::from(range.end()),
                builds_field: None,
                built_name: None,
                built_extends: false,
                type_narrows: None,
                type_narrows_class: None,
                string_value: None,
                number_value: None,
                is_override: false,
                is_meta: false,
                see: Vec::new(),
                flavors: 0,
                flavor_guard: 0,
                implicit_nil_return: false,
                narrows_arg: None,
                stores_into: None,
                creates_global: None,
                generates_events: None,
                callback_event_arg: None,
                requires: Vec::new(),
                body_derived_returns: false,
                self_param: None,
                deferred_call_type: true,
                assigned_call_offset: None,
                extra_call_offsets: Vec::new(),
                assigned_call_local: None,
                through_local: None,
                through_callee: None,
                through_alias: false,
                moved_from_local: false,
                enum_members: false,
                inferred_type: None,
                in_function: false,
                ctor_fields: Vec::new(),
                declares_class: false,
                declared_type: false,
                annotated: false,
                ctor_method: false,
                export_method: false,
                name_start: u32::from(range.start()),
                name_end: u32::from(range.end()),
                mixin_parents: Vec::new(),
                returns_class_name: false,
                returns_enum: false,
                secret: None,
                inferred_guard: None,
                filled_params: Vec::new(),
            });
        }
    }
    if !out.is_empty() {
        push_created_global_functions(root, specs, source_path, &mut out);
    }
    out
}

/// Push the functions the file defines on the globals its calls create, through the
/// local such a call initializes (`local f = CreateFrame("Frame", "MyFrame")`, then
/// `function f:Refresh()` or `f.Refresh = function`), as if defined by the global's
/// name. The fields written through the local aren't: the file's harvest carries them
/// on the call's type (`PreResolvedGlobals::deferred_call_globals`).
fn push_created_global_functions(
    root: SyntaxNode<'_>,
    specs: &CreatesGlobalMap,
    source_path: Option<&Path>,
    out: &mut Vec<ExternalGlobal>,
) {
    let locals = FunctionLocals::collect_with_file_locals(root);
    let created: Vec<Option<String>> = locals.call_locals.iter()
        .map(|local| extract_created_global(&local.call, specs))
        .collect();
    if created.iter().all(Option::is_none) {
        return;
    }
    // The global and the member `ident` (`f.Refresh`) names on it.
    let member = |ident: &crate::ast::Identifier<'_>| {
        let global = created[locals.call_local_root(ident.syntax())?].clone()?;
        let [_, name]: [String; 2] = ident.names().try_into().ok()?;
        (!ident.has_non_string_bracket_in_chain()).then_some((global, name))
    };
    for node in root.descendants() {
        let (ident, func, statement) = if let Some(func) = FunctionDefinition::cast(node) {
            let Some(ident) = func.identifier() else { continue };
            (ident, func, node)
        } else if let Some(assign) = Assign::cast(node)
            && let (Some(targets), Some(values)) = (assign.variable_list(), assign.expression_list())
            && let [ident] = targets.identifiers().as_slice()
            && let [Expression::Function(func)] = values.expressions().as_slice()
            && !ident.has_prefix_expr_base()
        {
            (*ident, *func, node)
        } else {
            continue;
        };
        if let Some((name, method)) = member(&ident) {
            let is_colon = ident.is_call_to_self();
            out.push(ExternalGlobal {
                name,
                kind: ExternalGlobalKind::Method(Vec::new(), method, is_colon),
                ..build_func_external(&func, statement, is_colon, source_path)
            });
        }
    }
}

/// The statement `call` is the only value of: its right-hand side, or the effective
/// operand of an `and`/`or` chain there ([`unwrap_logical_chain`]) — where the main
/// scan takes an `assigned_call_offset` from.
fn statement_valued_by<'a>(call: &FunctionCall<'a>) -> Option<Statement<'a>> {
    let mut node = call.syntax();
    let mut parent = node.parent();
    while let Some(p) = parent
        && let Some(bin) = BinaryExpression::cast(p)
        && matches!(bin.kind(), Operator::And | Operator::Or)
        && bin.get_terms().get(1).is_some_and(|rhs| rhs.syntax().text_range() == node.text_range())
    {
        node = p;
        parent = p.parent();
    }
    let expr_list = parent.and_then(ExpressionList::cast)?;
    if expr_list.expressions().len() != 1 {
        return None;
    }
    Statement::cast(expr_list.syntax().parent()?)
}

/// The names of the one target `call` is assigned to ([`statement_valued_by`]).
fn assigned_target(call: &FunctionCall<'_>) -> Option<Vec<String>> {
    let Some(Statement::Assign(assign)) = statement_valued_by(call) else { return None };
    let idents = assign.variable_list()?.identifiers();
    let [ident] = idents.as_slice() else { return None };
    if ident.has_prefix_expr_base() || ident.has_non_string_bracket_tail() {
        return None;
    }
    Some(ident.names())
}

/// Whether `call` is the value a single-target `name = ...` (or `_G.name = ...`)
/// assignment gives the global.
pub(crate) fn call_assigns_global(call: &FunctionCall<'_>, name: &str) -> bool {
    let Some(mut names) = assigned_target(call) else { return false };
    if names.len() == 2 && names[0] == "_G" {
        names.remove(0);
    }
    names.len() == 1 && names[0] == name
}

/// Whether `call` is the value a single-target `t.field = ...` write, or a table
/// constructor's `field = ...` entry, gives `field`.
pub(crate) fn call_assigns_field(call: &FunctionCall<'_>, field: &str) -> bool {
    assigned_target(call).is_some_and(|names| names.len() >= 2 && names.last().is_some_and(|n| n == field))
        || call.syntax().parent().and_then(crate::ast::Field::cast).and_then(|entry| named_ctor_entry(&entry))
            .is_some_and(|(name, value, _)| name == field && value.syntax().text_range() == call.syntax().text_range())
}

/// Whether `call` is the right operand of an `and` in the `and`/`or` chain
/// [`statement_valued_by`] walks: the value assigned is not the call's alone (`t.f =
/// a and Call()` may be `a`'s falsy value).
pub(crate) fn call_and_operand(call: &FunctionCall<'_>) -> bool {
    let mut node = call.syntax();
    while let Some(p) = node.parent()
        && let Some(bin) = BinaryExpression::cast(p)
        && matches!(bin.kind(), Operator::And | Operator::Or)
        && bin.get_terms().get(1).is_some_and(|rhs| rhs.syntax().text_range() == node.text_range())
    {
        if matches!(bin.kind(), Operator::And) {
            return true;
        }
        node = p;
    }
    false
}

/// Whether `call` initializes `local name = ...`.
pub(crate) fn call_initializes_local(call: &FunctionCall<'_>, name: &str) -> bool {
    matches!(statement_valued_by(call), Some(Statement::LocalAssign(local))
        if local.name_list().is_some_and(|list| list.names() == [name]))
}

/// If `call` invokes a `@creates-global` function (per `specs`) with a
/// string-literal at the name parameter, return the created global's name (e.g.
/// `CreateFrame("Button", "X")` → `Some("X")`). The global's *type* is not
/// derived here — it is harvested from the call's resolved return type. A name with
/// `$parent` in it is no global's: the game puts the parent frame's name there, so
/// frames of one literal name are different globals.
pub(crate) fn extract_created_global(call: &FunctionCall<'_>, specs: &CreatesGlobalMap) -> Option<String> {
    let ident = call.identifier()?;
    if ident.is_call_to_self() { return None; }
    let names = ident.names();
    if names.len() != 1 { return None; }
    let spec = specs.get(&names[0])?;
    let args = call.arguments()?.expressions();
    // 1-based index into the argument list.
    string_literal_value(args.get(spec.name_param.checked_sub(1)?)?)
        .filter(|name| !name.to_ascii_lowercase().contains("$parent"))
}

/// Extract named fields from a table constructor as a `TableLiteral` annotation.
/// Returns `None` if the table has no named fields.  Used by the global scanner
/// and bare self-field scanner to preserve table shape across files.
/// Positional entries and any `[key]` other than a string literal are skipped:
/// only the fields [`named_ctor_entry`] names map to `TableLiteral` entries, then
/// its [`index_entry`].
pub fn extract_table_literal_annotation(tc: &crate::ast::TableConstructor<'_>) -> Option<AnnotationType> {
    let mut fields = Vec::new();
    // Whether each field's type is a map element: not a `nil` entry's.
    let mut elements = Vec::new();
    let (mut keyed, mut other) = (false, false);
    for field in tc.fields() {
        if let Some((name, value, _)) = named_ctor_entry(&field) {
            // Check for per-field ---@type annotation first (preceding-line or trailing)
            let field_type = if let Some(at) = constructor_entry_type(field.syntax(), &value) {
                at
            } else {
                match &value {
                    Expression::TableConstructor(nested) => {
                        ensure_sufficient_stack(|| extract_table_literal_annotation(nested))
                            .unwrap_or_else(|| AnnotationType::Simple("table".into()))
                    }
                    // Typed by its shape (an operator's result, `a == b`, too), as a
                    // `---@class` constructor's entries are. `key = nil` declares a
                    // field assigned later: untyped (see `nil_entries_unknown`).
                    _ => super::infer_expression_type(&value)
                        .filter(|t| !matches!(t, AnnotationType::Simple(name) if name == "nil"))
                        .unwrap_or_else(|| AnnotationType::Simple("any".into())),
                }
            };
            keyed |= field.kind().is_none();
            elements.push(!matches!(&value, Expression::Literal(lit) if lit.is_nil()));
            fields.push((name, field_type));
        } else {
            other = true;
        }
    }
    if fields.is_empty() {
        return None;
    }
    fn join(a: AnnotationType, b: AnnotationType) -> AnnotationType {
        match (a, b) {
            (AnnotationType::TableLiteral(a), AnnotationType::TableLiteral(b)) => {
                join_fields(a, b, join).map_or_else(|| AnnotationType::Simple("any".into()), AnnotationType::TableLiteral)
            }
            (a, b) if a == b => a,
            _ => AnnotationType::Simple("any".into()),
        }
    }
    let element_types = fields.iter().zip(&elements).filter(|(_, element)| **element).map(|((_, t), _)| t.clone());
    if let Some((name, element)) = index_entry(other, keyed, element_types, AnnotationType::Simple("any".into()), join) {
        fields.push((name.to_string(), element));
    }
    Some(AnnotationType::TableLiteral(fields))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A forwarded-identifier write in a function registers its field existence-
    /// only (`Unknown`, the build's `any`), a constructor's data key and a
    /// callback holder alike: their files' harvests type them.
    #[test]
    fn forwarded_writes_are_existence_only() {
        let src = "\
local _, ns = ...
ns.sel = { encounterIndex = SENTINEL, combatIndex = SENTINEL }
function ns.setup(data)
    ns.sel.encounterIndex = data.index
    ns.OnClick = data.handler
end
";
        let tree = crate::syntax::parser::parse(src);
        let root = SyntaxNode::new_root(&tree);
        let globals = scan_file_globals(root, None);

        // The in-function writes, registered after the constructor's entries.
        let field_kind = |field: &str| -> Option<&FieldValueKind> {
            globals.iter().rev().find_map(|g| match &g.kind {
                ExternalGlobalKind::TableField(_, name, kind) if name == field => Some(kind),
                _ => None,
            })
        };

        for field in ["encounterIndex", "OnClick"] {
            assert!(
                matches!(field_kind(field), Some(FieldValueKind::Unknown)),
                "{field}: a forwarded value is existence-only, got {:?}",
                field_kind(field),
            );
        }
    }

    fn scan(src: &str) -> Vec<super::ExternalGlobal> {
        let tree = crate::syntax::parser::parse(src);
        let root = SyntaxNode::new_root(&tree);
        scan_file_globals(root, Some(Path::new("test.lua")))
    }

    // A `_G.X = ...` explicit-global write records its definition (and name)
    // range at the trailing `X` token, not the whole `_G.X = ...` statement
    // (which starts at `_G`). Otherwise go-to-definition / find-usages resolves
    // to `_G` at offset 0 — the IntelliJ bug where navigation jumped to the top
    // of the file / showed `_G`'s usages instead of the global's.
    #[test]
    fn g_dot_global_def_range_is_the_name_token() {
        // `_G.` occupies bytes 0..3, `Thingy` bytes 3..9.
        let g = scan("_G.Thingy = {}\n");
        let g = g.iter().find(|g| g.name == "Thingy").expect("global Thingy");
        assert_eq!((g.def_start, g.def_end), (3, 9), "def range = `Thingy` token");
        assert_eq!((g.name_start, g.name_end), (3, 9), "name range = `Thingy` token");
    }

    // The same narrowing applies to a `_G.X = ...` write nested in a function
    // body, which is registered (existence-only) by the descendants pass rather
    // than the main statement loop.
    #[test]
    fn g_dot_global_in_function_def_range_is_the_name_token() {
        // `function f() ` is bytes 0..13, `_G.` bytes 13..16, `Thingy` bytes 16..22.
        let g = scan("function f() _G.Thingy = {} end\n");
        let g = g.iter().find(|g| g.name == "Thingy").expect("global Thingy");
        assert_eq!((g.def_start, g.def_end), (16, 22), "def range = `Thingy` token");
        assert_eq!((g.name_start, g.name_end), (16, 22), "name range = `Thingy` token");
    }

    // A bare `X = ...` global is unchanged: its name already sits at the
    // statement start, so the def range stays the whole statement.
    #[test]
    fn bare_global_def_range_unchanged() {
        // `Thingy` bytes 0..6, statement `Thingy = {}` bytes 0..11.
        let g = scan("Thingy = {}\n");
        let g = g.iter().find(|g| g.name == "Thingy").expect("global Thingy");
        assert_eq!((g.def_start, g.def_end), (0, 11), "def range = whole statement");
        assert_eq!((g.name_start, g.name_end), (0, 6), "name range = `Thingy` token");
    }

    // A local table held by others' constructors is carried to each field holding
    // it, but at most `MAX_LOCAL_TABLE_EXPORTS` of them: a chain of tables each
    // holding the next twice reaches the last through 2^n paths.
    #[test]
    fn shared_local_table_exports_are_bounded() {
        let mut src = String::from("local _, ns = ...\nlocal T8 = { leaf = 1 }\nfunction T8:Leaf() end\n");
        for i in (0..8).rev() {
            src.push_str(&format!("local T{i} = {{ a = T{0}, b = T{0} }}\n", i + 1));
        }
        src.push_str("ns.Root = T0\n");
        let leaf_methods = scan(&src).iter()
            .filter(|g| matches!(&g.kind, ExternalGlobalKind::Method(_, name, _) if name == "Leaf"))
            .count();
        assert_eq!(leaf_methods, MAX_LOCAL_TABLE_EXPORTS);
    }

    // Children pointing back at the frame they belong to (`child.owner = frame`)
    // hold that frame: a reference to the field its members moved to, not another
    // copy of them under every child, which unfolded exponentially.
    #[test]
    fn call_class_back_references_refer_to_the_enclosing_field() {
        let mut src = String::from("local _, ns = ...\nlocal frame = CreateFrame(\"Frame\")\nframe.title = \"x\"\n");
        for i in 0..20 {
            src.push_str(&format!("local child{i} = CreateFrame(\"Frame\", nil, frame)\nchild{i}.owner = frame\nframe.child{i} = child{i}\n"));
        }
        src.push_str("ns.Main = frame\n");
        let globals = scan(&src);
        let moved = settle_call_classes(&globals, |class, _| class != "Frame");
        assert!(moved.len() < 2 * globals.len(), "{} entries from {}", moved.len(), globals.len());
        let owner = moved.iter().find_map(|g| match &g.kind {
            ExternalGlobalKind::TableField(path, field, kind) if field == "owner" && path == &["Main", "child3"] => Some(kind),
            _ => None,
        });
        assert!(
            matches!(owner, Some(FieldValueKind::FieldRef(names)) if names == &[ADDON_NS_NAME, "Main"]),
            "`ns.Main.child3.owner` refers to `ns.Main`, got {owner:?}",
        );
    }
}
