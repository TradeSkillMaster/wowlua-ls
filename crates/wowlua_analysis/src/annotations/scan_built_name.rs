use crate::collections::{HashMap, HashSet};
use crate::ast::{Assign, AstNode, Block, Expression, FunctionCall, FunctionDefinition, GroupedExpression, Identifier, LocalAssign};
use crate::pre_globals::annotation_type_references_type_params;
use crate::syntax::{SyntaxKind, SyntaxNode};
use super::{
    AnnotationType, ClassDecl, ParamInfo,
    default_visibility_for_name,
};
use super::annotation_scanning::{ExternalGlobal, ExternalGlobalKind, func_path};
use super::function_locals::{FunctionBinding, FunctionLocals};
use super::scan_index::ScanDecls;

struct BuildsFieldInfo {
    param_idx: usize,
    field_type: AnnotationType,
    generics: Vec<(String, Option<String>)>,
    params: Vec<ParamInfo>,
}

/// The table a method is defined on (`Schema`, `ns.Schema`), which its class is known by
/// here: the class's own name where they are the same.
fn owner_path(g: &ExternalGlobal) -> String {
    let mut owner = g.name.clone();
    if let ExternalGlobalKind::Method(path, _, _) = &g.kind {
        // Not the parts of a class (`Schema.__private`).
        for segment in path.iter().take_while(|segment| !segment.starts_with("__")) {
            owner.push('.');
            owner.push_str(segment);
        }
    }
    owner
}

/// The first class a return type names.
fn returned_class(ty: &AnnotationType) -> Option<&str> {
    match ty {
        AnnotationType::Simple(name) | AnnotationType::Parameterized(name, _) => {
            (!matches!(name.as_str(), "self" | "nil" | "built") && !name.starts_with("built:")).then_some(name)
        }
        AnnotationType::Union(members) => members.iter().find_map(returned_class),
        AnnotationType::NonNil(inner) => returned_class(inner),
        _ => None,
    }
}

/// The builders: the classes with `@builds-field` methods, their own or inherited.
struct Builders {
    /// Each one's lineage, the classes it takes its methods from: itself, then its
    /// ancestors, nearest first.
    lineages: HashMap<String, Vec<String>>,
}

impl Builders {
    fn new(decls: &ScanDecls<'_>) -> Self {
        let mut parents: HashMap<String, Vec<String>> = decls.annotated()
            .filter(|g| g.builds_field.is_some())
            .map(|g| (owner_path(g), Vec::new()))
            .collect();
        if parents.is_empty() {
            return Self { lineages: HashMap::default() };
        }
        // The class of a table in another (`---@class RowSchema` on `ns.RowSchema = {}`),
        // which the methods defined on the table return, has that table's methods.
        for g in decls.annotated() {
            let owner = owner_path(g);
            if owner != g.name
                && parents.contains_key(&owner)
                && let Some(class) = g.returns.first().and_then(returned_class)
                && !parents.contains_key(class)
            {
                parents.insert(class.to_string(), vec![owner]);
            }
        }
        // `Schema<T>` as a parent is `Schema`.
        let class_of = |parent: &str| parent.split('<').next().unwrap_or(parent).trim().to_string();
        let mut known = 0;
        while parents.len() > known {
            known = parents.len();
            for class in decls.classes() {
                for parent in class.parents.iter().map(|parent| class_of(parent)) {
                    if parents.contains_key(&parent) && parent != class.name {
                        let of = parents.entry(class.name.to_string()).or_default();
                        if !of.contains(&parent) {
                            of.push(parent);
                        }
                    }
                }
            }
        }
        let lineages = parents.keys().map(|class| {
            let mut lineage = vec![class.clone()];
            let mut next = 0;
            while next < lineage.len() {
                for parent in parents.get(&lineage[next]).into_iter().flatten() {
                    if !lineage.contains(parent) {
                        lineage.push(parent.clone());
                    }
                }
                next += 1;
            }
            (class.clone(), lineage)
        }).collect();
        Self { lineages }
    }

    fn contains(&self, class: &str) -> bool {
        self.lineages.contains_key(class)
    }

    /// The class of the builder a `@built-name` function starts: the one it returns,
    /// which for a factory (`function Factory.Make(name)` returning a `Schema`) isn't the
    /// one it is a member of, else its own (`@return self`, or a return naming no builder
    /// where its own class is one).
    fn started_by(&self, g: &ExternalGlobal) -> String {
        let owner = owner_path(g);
        match g.returns.first().and_then(returned_class) {
            Some(class) if self.contains(class) || !self.contains(&owner) => class.to_string(),
            _ => owner,
        }
    }

    /// Whether `ty` is a builder: `self`, or one of the classes.
    fn returned_by(&self, ty: &AnnotationType) -> bool {
        match ty {
            AnnotationType::Simple(name) | AnnotationType::Parameterized(name, _) => name == "self" || self.contains(name),
            AnnotationType::Union(members) | AnnotationType::Intersection(members) => members.iter().any(|ty| self.returned_by(ty)),
            AnnotationType::NonNil(inner) => self.returned_by(inner),
            _ => false,
        }
    }
}

/// The `@built-name` class names' positions, keyed by the methods' class: the
/// classes whose factories (functions returning one) build a named class too. Not the
/// class of a method starting another class's builder.
fn class_init_built_name(decls: &ScanDecls<'_>, builders: &Builders) -> HashMap<String, usize> {
    let mut class_init_built_name: HashMap<String, usize> = HashMap::default();
    for g in decls.annotated() {
        if let Some(idx) = g.built_name
            && matches!(&g.kind, ExternalGlobalKind::Method(_, _, _))
        {
            let (class, owner) = (builders.started_by(g), owner_path(g));
            if class == owner || builders.lineages.get(&class).is_some_and(|lineage| lineage.contains(&owner)) {
                class_init_built_name.insert(class, idx);
            }
        }
    }
    class_init_built_name
}

/// The class a factory returns among `classes`: its first return's.
fn factory_class<'r>(returns: &'r [AnnotationType], classes: &HashMap<String, usize>) -> Option<&'r str> {
    match returns.first() {
        Some(AnnotationType::Simple(name)) if classes.contains_key(name) => Some(name),
        _ => None,
    }
}

/// Build the `built_name_funcs` map from all globals. Shared between `DefclassContext`
/// and `BuiltNameContext` to avoid duplicating this logic.
pub fn build_built_name_map(decls: &ScanDecls<'_>) -> HashMap<String, usize> {
    built_name_map(decls, &Builders::new(decls))
}

fn built_name_map(decls: &ScanDecls<'_>, builders: &Builders) -> HashMap<String, usize> {
    let mut built_name_funcs: HashMap<String, usize> = HashMap::default();
    for g in decls.annotated() {
        let Some(idx) = g.built_name else { continue };
        let Some(path) = func_path(g) else { continue };
        built_name_funcs.insert(path, idx);
    }
    let class_init_built_name = class_init_built_name(decls, builders);
    if !class_init_built_name.is_empty() {
        // Not a method adding a field, which returns its builder (`@return Schema`).
        let adds_field: HashSet<String> = decls.annotated().filter(|g| g.builds_field.is_some()).filter_map(func_path).collect();
        for f in decls.returns().filter(|f| !f.built_name && !adds_field.contains(&*f.path)) {
            if let Some(schema_class) = factory_class(f.returns, &class_init_built_name) {
                built_name_funcs.entry(f.path.into_owned()).or_insert(class_init_built_name[schema_class]);
            }
        }
    }
    built_name_funcs
}

/// Pre-built lookup tables for built-name scanning, constructed once from all_globals
/// and reused across multiple files.
pub struct BuiltNameContext {
    built_name_funcs: HashMap<String, usize>,
    /// The functions of `built_name_funcs`, by the last name of their path.
    by_last_name: HashMap<String, Vec<String>>,
    func_path_to_schema: HashMap<String, String>,
    builds_field_funcs: HashMap<String, BuildsFieldInfo>,
    schema_built_parent: HashMap<String, String>,
    /// Each builder class's lineage ([`Builders::lineages`]).
    lineages: HashMap<String, Vec<String>>,
    /// The functions annotated `@built-name`, without the factories returning a builder.
    naming: HashSet<String>,
    /// The `@built-extends` functions.
    extending: HashSet<String>,
    /// The builder classes' methods returning something else than a builder
    /// (`@return built`), which a chain goes on from with another object.
    leaving: HashSet<String>,
}

impl BuiltNameContext {
    pub fn new(decls: &ScanDecls<'_>) -> Self {
        let builders = Builders::new(decls);
        let mut func_path_to_schema: HashMap<String, String> = HashMap::default();
        for g in decls.annotated().filter(|g| g.built_name.is_some()) {
            let Some(path) = func_path(g) else { continue };
            func_path_to_schema.insert(path, builders.started_by(g));
        }
        // Also propagate schema mapping for factory functions that return a schema class
        let class_init_built_name = class_init_built_name(decls, &builders);
        if !class_init_built_name.is_empty() {
            for f in decls.returns().filter(|f| !f.built_name) {
                if let Some(schema_class) = factory_class(f.returns, &class_init_built_name) {
                    func_path_to_schema.entry(f.path.into_owned()).or_insert_with(|| schema_class.to_string());
                }
            }
        }

        let built_name_funcs = built_name_map(decls, &builders);
        let mut by_last_name: HashMap<String, Vec<String>> = HashMap::default();
        for path in built_name_funcs.keys() {
            let last_name = path.rsplit('.').next().unwrap_or(path);
            by_last_name.entry(last_name.to_string()).or_default().push(path.clone());
        }

        let mut builds_field_funcs: HashMap<String, BuildsFieldInfo> = HashMap::default();
        for g in decls.annotated() {
            let Some((param_idx, field_type)) = g.builds_field.clone() else { continue };
            let Some(method_path) = func_path(g) else { continue };
            builds_field_funcs.insert(method_path, BuildsFieldInfo {
                param_idx,
                field_type,
                generics: g.generics.clone(),
                params: g.params.clone(),
            });
        }

        let mut schema_built_parent: HashMap<String, String> = HashMap::default();
        for g in decls.annotated() {
            if !matches!(&g.kind, ExternalGlobalKind::Method(_, _, _)) { continue; }
            for rt in &g.returns {
                if let AnnotationType::Simple(s) = rt
                    && let Some(parent) = s.strip_prefix("built:") {
                        schema_built_parent.entry(owner_path(g)).or_insert_with(|| parent.to_string());
                    }
            }
        }

        let leaving = if builders.lineages.is_empty() { HashSet::default() } else {
            decls.returns()
                .filter(|f| f.path.strip_suffix(f.leaf).and_then(|owner| owner.strip_suffix('.')).is_some_and(|owner| builders.contains(owner)))
                .filter(|f| f.returns.first().is_some_and(|ty| !builders.returned_by(ty)))
                .map(|f| f.path.into_owned())
                .collect()
        };
        let naming = decls.annotated().filter(|g| g.built_name.is_some()).filter_map(func_path).collect();
        let extending = decls.annotated().filter(|g| g.built_extends).filter_map(func_path).collect();

        Self { built_name_funcs, by_last_name, func_path_to_schema, builds_field_funcs, schema_built_parent, lineages: builders.lineages, naming, extending, leaving }
    }

    /// The path of the method `name` of builder class `class` that `known` holds, the
    /// class's own or the nearest inherited one.
    fn method_path(&self, class: &str, name: &str, known: impl Fn(&str) -> bool) -> Option<String> {
        match self.lineages.get(class) {
            Some(lineage) => lineage.iter().map(|class| format!("{class}.{name}")).find(|path| known(path)),
            None => Some(format!("{class}.{name}")).filter(|path| known(path)),
        }
    }

    /// The `@return built : Parent` of the class's methods.
    fn built_parent(&self, class: &str) -> Option<&String> {
        match self.lineages.get(class) {
            Some(lineage) => lineage.iter().find_map(|class| self.schema_built_parent.get(class)),
            None => self.schema_built_parent.get(class),
        }
    }

    /// The `@built-name` function a call of `names` (`Schema.New`) starts a chain with,
    /// the class of the builder it starts, and whether the call spells its path out.
    fn starting_function(&self, names: &[String]) -> Option<(&str, Option<&str>, bool)> {
        let called = names.join(".");
        if let Some((path, _)) = self.built_name_funcs.get_key_value(&called) {
            return Some((path, self.func_path_to_schema.get(path).map(String::as_str), true));
        }
        // A namespaced or aliased call (`Foo.Schema.Create`, `Foo.Bar.Create` for
        // `Schema.Create`): of the functions of its last name, the one it spells the most
        // of, then the longest path (then the last), whatever order they were declared in.
        let (leaf, owner) = names.split_last()?;
        if owner.is_empty() { return None; }
        let spelled = |path: &str| path.rsplit('.').zip(names.iter().rev()).take_while(|(a, b)| a == b).count();
        let path = self.by_last_name.get(leaf)?.iter().max_by_key(|path| (spelled(path), path.len(), path.as_str()))?;
        let class = self.func_path_to_schema.get(path).map(String::as_str);
        // A subclass calling the function it inherits starts a builder of its own.
        if let Some((subclass, lineage)) = self.lineages.get_key_value(&owner.join("."))
            && class.is_some_and(|class| lineage.iter().any(|c| c == class))
        {
            return Some((path, Some(subclass), true));
        }
        Some((path, class, false))
    }

    pub fn is_empty(&self) -> bool {
        self.built_name_funcs.is_empty()
    }
}

/// Scan a file for calls to functions with `@built-name`, extracting the class name
/// from the specified string literal argument. Returns empty `ClassDecl` entries so the
/// name is registered in `PreResolvedGlobals` for cross-file annotation resolution.
pub fn scan_built_name_calls(root: SyntaxNode<'_>, decls: &ScanDecls<'_>, implicit_protected_prefix: bool) -> Vec<ClassDecl> {
    let ctx = BuiltNameContext::new(decls);
    scan_built_name_calls_with_context(root, &ctx, implicit_protected_prefix)
}

/// Like `scan_built_name_calls`, but uses a pre-built `BuiltNameContext` to avoid
/// rebuilding lookup tables from all_globals on every call.
pub fn scan_built_name_calls_with_context(root: SyntaxNode<'_>, ctx: &BuiltNameContext, implicit_protected_prefix: bool) -> Vec<ClassDecl> {
    if ctx.built_name_funcs.is_empty() { return Vec::new(); }

    /// The call `node`'s value is called on: `node`, or what's in its parentheses.
    fn called_on(node: SyntaxNode<'_>) -> Option<FunctionCall<'_>> {
        let mut node = node;
        while let Some(group) = GroupedExpression::cast(node) {
            node = group.get_expression()?.syntax();
        }
        FunctionCall::cast(node)
    }

    /// Whether `node` is a call another one is made on (`Schema.New("Row")` in
    /// `Schema.New("Row"):Commit()`), which a walk from that one reaches.
    fn continues_chain(node: SyntaxNode<'_>) -> bool {
        let mut node = node;
        if !matches!(node.kind(), SyntaxKind::FunctionCall | SyntaxKind::MethodCall) {
            return false;
        }
        while let Some(group) = node.parent().filter(|parent| parent.kind() == SyntaxKind::GroupedExpression) {
            node = group;
        }
        node.parent().is_some_and(|parent| parent.kind() == SyntaxKind::MethodCall
            || Identifier::cast(parent).is_some() && parent.parent().is_some_and(|outer| outer.kind() == SyntaxKind::FunctionCall))
    }

    /// The calls of the chain ending in `call`, in the order they run, each with the
    /// names it is called by.
    fn chain_calls(call: FunctionCall<'_>) -> Vec<(FunctionCall<'_>, Vec<String>)> {
        let mut calls = Vec::new();
        let mut next = Some(call);
        while let Some(call) = next {
            let Some(ident) = call.identifier() else { break };
            calls.push((call, ident.names()));
            next = ident.syntax().children().find_map(called_on);
        }
        calls.reverse();
        calls
    }

    /// The text of the string literal at `args[position]`, counted from 1, and its range.
    fn string_arg(args: &[Expression<'_>], position: usize) -> Option<(String, (u32, u32))> {
        let Some(Expression::Literal(lit)) = position.checked_sub(1).and_then(|idx| args.get(idx)) else { return None };
        let range = lit.syntax().text_range();
        let text = lit.get_string()?.trim_matches(|c| c == '"' || c == '\'').to_string();
        Some((text, (u32::from(range.start()), u32::from(range.end()))))
    }

    /// Whether `call` is a statement outside functions, or the value one assigns.
    fn is_file_statement(call: SyntaxNode<'_>) -> bool {
        let statement = call.parent().is_some_and(|parent| match parent.kind() {
            SyntaxKind::ExpressionList => parent.parent().is_some_and(|stmt| LocalAssign::cast(stmt).is_some() || Assign::cast(stmt).is_some()),
            _ => Block::cast(parent).is_some(),
        });
        statement && !call.ancestors().any(|node| FunctionDefinition::cast(node).is_some())
    }

    struct BuiltField {
        name: String,
        typ: AnnotationType,
        range: (u32, u32),
        /// The chain adding it, by its start.
        chain: u32,
    }

    /// A type a `@built-name` call names, as the calls on its builder fill it.
    struct BuiltType<'c> {
        name: String,
        name_range: (u32, u32),
        /// The class of its builder.
        builder: Option<&'c str>,
        parents: Vec<String>,
        fields: Vec<BuiltField>,
        /// Whether its first call is one to a `@built-name` function, by its path or by
        /// what is called on it. A call sharing only its last name (`cache:Get("x")` for
        /// `Schema.Get`) may be of another function.
        certain: bool,
    }

    impl BuiltType<'_> {
        /// Add `field`, whose type replaces what the same chain gave it before. Of
        /// chains that give it different types (one per branch) the scan can't say
        /// which holds: the harvest types it by all of them.
        fn add(&mut self, field: BuiltField) {
            match self.fields.iter_mut().find(|known| known.name == field.name) {
                Some(known) if known.chain == field.chain => *known = field,
                Some(known) if known.typ != field.typ => {
                    known.typ = untyped(matches!((&known.typ, &field.typ), (AnnotationType::NonNil(_), AnnotationType::NonNil(_))));
                }
                Some(_) => {}
                None => self.fields.push(field),
            }
        }

        fn add_parents(&mut self, parents: impl IntoIterator<Item = String>) {
            for parent in parents {
                if parent != self.name && !self.parents.contains(&parent) {
                    self.parents.push(parent);
                }
            }
        }
    }

    /// The type of a field the engine is to type, which the class field harvest asks in
    /// the defining file.
    fn untyped(lateinit: bool) -> AnnotationType {
        let any = AnnotationType::Simple("any".to_string());
        if lateinit { AnnotationType::NonNil(Box::new(any)) } else { any }
    }

    /// The builders a file keeps in a variable or a field, by the index of the type each
    /// builds.
    #[derive(Default)]
    struct KeptBuilders<'a> {
        /// The file's locals, collected once a chain is found.
        locals: Option<FunctionLocals<'a>>,
        /// By the range of the chain ending in the builder.
        by_chain: HashMap<(u32, u32), usize>,
        /// By the local (an index into its `call_locals`), once assigned again.
        by_local: HashMap<usize, Option<usize>>,
        /// By the path of the global or field (`private.schema`).
        by_path: HashMap<String, usize>,
    }

    impl<'a> KeptBuilders<'a> {
        fn binding(&mut self, root: SyntaxNode<'a>, name: SyntaxNode<'a>) -> Option<FunctionBinding> {
            self.locals.get_or_insert_with(|| FunctionLocals::collect_with_file_locals(root)).root_binding(name)
        }

        /// What the builder that `owner` (a call's names without its last) names builds.
        fn builder(&mut self, root: SyntaxNode<'a>, call: SyntaxNode<'a>, owner: &[String]) -> Option<usize> {
            if self.by_chain.is_empty() || owner.is_empty() { return None; }
            match self.binding(root, call) {
                Some(FunctionBinding::Call(local)) if owner.len() == 1 => match self.by_local.get(&local) {
                    Some(built) => *built,
                    None => {
                        let range = self.locals.as_ref()?.call_locals[local].call.syntax().text_range();
                        self.by_chain.get(&(u32::from(range.start()), u32::from(range.end()))).copied()
                    }
                },
                Some(FunctionBinding::Other) if owner.len() == 1 => None,
                _ => self.by_path.get(&owner.join(".")).copied(),
            }
        }

        /// Record that the chain ending in `call` leaves a builder of `built`, or none,
        /// where the file keeps it.
        fn keep(&mut self, root: SyntaxNode<'a>, call: SyntaxNode<'a>, built: Option<usize>) {
            if let Some(built) = built {
                let range = call.text_range();
                self.by_chain.insert((u32::from(range.start()), u32::from(range.end())), built);
            }
            if self.by_chain.is_empty() { return; }
            let Some(assign) = call.parent().and_then(|values| values.parent()).and_then(Assign::cast) else { return };
            let Some([target]) = assign.variable_list().map(|list| list.identifiers()).as_deref().and_then(|targets| <&[Identifier; 1]>::try_from(targets).ok()).copied() else { return };
            let path = target.names();
            match self.binding(root, target.syntax()) {
                Some(FunctionBinding::Call(local)) if path.len() == 1 => { self.by_local.insert(local, built); }
                Some(FunctionBinding::Other) if path.len() == 1 => {}
                _ => match built {
                    Some(built) => { self.by_path.insert(path.join("."), built); }
                    None => { self.by_path.remove(&path.join(".")); }
                },
            }
        }
    }

    /// Extract the generic name from a backtick annotation, searching inside unions.
    fn find_backtick_generic_name(ann: &AnnotationType) -> Option<&str> {
        match ann {
            AnnotationType::Backtick(inner) => {
                if let AnnotationType::Simple(name) = inner.as_ref() {
                    Some(name.as_str())
                } else {
                    None
                }
            }
            AnnotationType::Union(members) => members.iter().find_map(find_backtick_generic_name),
            AnnotationType::NonNil(inner) => find_backtick_generic_name(inner),
            _ => None,
        }
    }

    /// `field_type` with the function's generics as a string argument naming a class
    /// binds them, or `any` where the call binds one another way (an argument's type):
    /// the engine's to say, which the class field harvest asks in the defining file.
    fn resolve_builds_field_generics(
        field_type: &AnnotationType,
        generics: &[(String, Option<String>)],
        params: &[ParamInfo],
        call_args: &[Expression],
    ) -> AnnotationType {
        if generics.is_empty() {
            return field_type.clone();
        }
        // Build substitution map: generic_name → class_name from backtick params
        let mut subs: HashMap<String, String> = HashMap::default();
        for (gen_name, _) in generics {
            // Find param with Backtick(Simple(gen_name)) type, including inside unions
            for (i, param) in params.iter().enumerate() {
                if let Some(name) = find_backtick_generic_name(&param.typ)
                    && name == gen_name {
                        // Get the string literal at this arg position
                        if let Some(Expression::Literal(lit)) = call_args.get(i)
                            && let Some(s) = lit.get_string() {
                                subs.insert(gen_name.clone(), s.trim_matches(|c| c == '"' || c == '\'').to_string());
                            }
                    }
            }
        }
        let unbound: Vec<String> = generics.iter().map(|(name, _)| name).filter(|name| !subs.contains_key(*name)).cloned().collect();
        if annotation_type_references_type_params(field_type, &unbound) {
            return untyped(matches!(field_type, AnnotationType::NonNil(_)));
        }
        substitute_annotation_generics(field_type, &subs)
    }

    /// Substitute generic type param names in an AnnotationType.
    fn substitute_annotation_generics(at: &AnnotationType, subs: &HashMap<String, String>) -> AnnotationType {
        match at {
            AnnotationType::Simple(name) => {
                if let Some(replacement) = subs.get(name) {
                    AnnotationType::Simple(replacement.clone())
                } else {
                    at.clone()
                }
            }
            AnnotationType::Union(types) => {
                AnnotationType::Union(types.iter().map(|t| substitute_annotation_generics(t, subs)).collect())
            }
            AnnotationType::Array(inner) => {
                AnnotationType::Array(Box::new(substitute_annotation_generics(inner, subs)))
            }
            AnnotationType::Parameterized(name, args) => {
                AnnotationType::Parameterized(name.clone(), args.iter().map(|t| substitute_annotation_generics(t, subs)).collect())
            }
            AnnotationType::NonNil(inner) => {
                AnnotationType::NonNil(Box::new(substitute_annotation_generics(inner, subs)))
            }
            AnnotationType::Intersection(types) => {
                AnnotationType::Intersection(types.iter().map(|t| substitute_annotation_generics(t, subs)).collect())
            }
            _ => at.clone(),
        }
    }

    let mut types: Vec<BuiltType> = Vec::new();
    let mut kept = KeptBuilders::default();
    for call in root.descendants().filter(|node| !continues_chain(*node)).filter_map(FunctionCall::cast) {
        let chain = u32::from(call.syntax().text_range().start());
        // The type the chain is building, by its index in `types`.
        let mut building: Option<usize> = None;
        for (step, (call_node, names)) in chain_calls(call).into_iter().enumerate() {
            let Some((leaf, owner)) = names.split_last() else { building = None; continue };
            let args = || call_node.arguments().map(|args| args.expressions()).unwrap_or_default();
            if step == 0 {
                building = kept.builder(root, call_node.syntax(), owner);
            } else if !owner.is_empty() {
                // Called on a field of what the call before returned.
                building = None;
            }
            if let Some(idx) = building {
                let Some(class) = types[idx].builder else { continue };
                if let Some(path) = ctx.method_path(class, leaf, |path| ctx.naming.contains(path)) {
                    types[idx].certain = true;
                    let Some((name, name_range)) = string_arg(&args(), ctx.built_name_funcs[&path]) else { building = None; continue };
                    let from = &types[idx];
                    let extends = ctx.extending.contains(&path);
                    let mut built = BuiltType { name, name_range, builder: from.builder, parents: Vec::new(), fields: Vec::new(), certain: true };
                    if extends {
                        built.add_parents([from.name.clone()]);
                    } else {
                        built.add_parents(from.parents.iter().cloned());
                        built.fields.extend(from.fields.iter().map(|f| BuiltField { name: f.name.clone(), typ: f.typ.clone(), range: f.range, chain }));
                    }
                    built.add_parents(ctx.built_parent(class).cloned());
                    building = Some(types.len());
                    types.push(built);
                } else if let Some(path) = ctx.method_path(class, leaf, |path| ctx.builds_field_funcs.contains_key(path)) {
                    types[idx].certain = true;
                    let info = &ctx.builds_field_funcs[&path];
                    let args = args();
                    if let Some((name, range)) = string_arg(&args, info.param_idx) {
                        let typ = resolve_builds_field_generics(&info.field_type, &info.generics, &info.params, &args);
                        types[idx].add(BuiltField { name, typ, range, chain });
                    }
                } else if ctx.method_path(class, leaf, |path| ctx.leaving.contains(path)).is_some() {
                    building = None;
                }
            } else if (step == 0 || !owner.is_empty())
                && let Some((path, builder, exact)) = ctx.starting_function(&names)
                && let Some((name, name_range)) = string_arg(&args(), ctx.built_name_funcs[path])
            {
                let mut built = BuiltType {
                    name, name_range, builder, parents: Vec::new(), fields: Vec::new(),
                    certain: exact || is_file_statement(call.syntax()),
                };
                built.add_parents(builder.and_then(|class| ctx.built_parent(class)).cloned());
                building = Some(types.len());
                types.push(built);
            }
        }
        kept.keep(root, call.syntax(), building);
    }

    // One name built by several chains (in the branches of a flavor check) has the
    // fields of all.
    let mut merged: Vec<BuiltType> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::default();
    for built in types.into_iter().filter(|built| built.certain) {
        if let Some(&first) = by_name.get(&built.name) {
            built.fields.into_iter().for_each(|field| merged[first].add(field));
            merged[first].add_parents(built.parents);
        } else {
            by_name.insert(built.name.clone(), merged.len());
            merged.push(built);
        }
    }

    let mut results: Vec<ClassDecl> = Vec::with_capacity(merged.len());
    for BuiltType { name, name_range, parents, fields: built_fields, .. } in merged {
        let field_ranges = built_fields.iter().map(|field| (field.name.clone(), field.range)).collect();
        let fields = built_fields.into_iter()
            .map(|field| {
                let visibility = default_visibility_for_name(&field.name, implicit_protected_prefix);
                (field.name, field.typ, visibility)
            })
            .collect();
        results.push(ClassDecl {
            name,
            type_params: Vec::new(),
            type_param_constraints: Vec::new(),
            parents,
            fields,
            accessors: Vec::new(),
            overloads: Vec::new(),
            generics: Vec::new(),
            constructor_methods: Vec::new(),
            constraint_type_arg_subs: Vec::new(),
            field_built_names: HashMap::default(),
            is_enum: false,
            is_key_enum: false,
            correlated_groups: Vec::new(),
            def_range: Some(name_range),
            def_path: None,
            field_ranges,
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
            onload: Default::default(),
            built: true,
        });
    }
    results
}

#[cfg(test)]
mod tests {
    use crate::annotations::{AnnotationType, ParamInfo};
    use crate::annotations::annotation_scanning::{ExternalGlobal, ExternalGlobalKind};
    use crate::annotations::{ScanDecls, StubScanIndex};
    use crate::syntax::SyntaxNode;
    use super::scan_built_name_calls;

    fn make_external_global(name: &str, kind: ExternalGlobalKind) -> ExternalGlobal {
        ExternalGlobal::for_test(name, kind)
    }

    fn parse_tree(text: &str) -> crate::syntax::tree::SyntaxTree {
        crate::syntax::parser::parse(text)
    }

    #[test]
    fn scan_built_name_detects_chain_method_change() {
        let mut create_method = make_external_global("Schema", ExternalGlobalKind::Method(Vec::new(), "Create".to_string(), true));
        create_method.built_name = Some(1);
        create_method.params = vec![ParamInfo { name: "name".into(), typ: AnnotationType::Simple("string".into()), optional: false, description: None }];
        create_method.returns = vec![AnnotationType::Simple("Schema".into())];

        let mut add_optional = make_external_global("Schema", ExternalGlobalKind::Method(Vec::new(), "AddOptionalField".to_string(), true));
        add_optional.builds_field = Some((1, AnnotationType::Union(vec![
            AnnotationType::Simple("string".into()),
            AnnotationType::Simple("nil".into()),
        ])));
        add_optional.params = vec![ParamInfo { name: "name".into(), typ: AnnotationType::Simple("string".into()), optional: false, description: None }];
        add_optional.returns = vec![AnnotationType::Simple("Schema".into())];

        let mut add_required = make_external_global("Schema", ExternalGlobalKind::Method(Vec::new(), "AddRequiredField".to_string(), true));
        add_required.builds_field = Some((1, AnnotationType::Simple("string".into())));
        add_required.params = vec![ParamInfo { name: "name".into(), typ: AnnotationType::Simple("string".into()), optional: false, description: None }];
        add_required.returns = vec![AnnotationType::Simple("Schema".into())];

        let globals = vec![create_method, add_optional, add_required];
        let stubs = StubScanIndex::default();
        let decls = ScanDecls::new(&stubs, &globals, std::iter::empty());

        let tree_a = parse_tree(r#"local tbl = Schema:Create("MyState"):AddOptionalField("name")"#);
        let root_a = SyntaxNode::new_root(&tree_a);
        let result_a = scan_built_name_calls(root_a, &decls, false);

        let tree_b = parse_tree(r#"local tbl = Schema:Create("MyState"):AddRequiredField("name")"#);
        let root_b = SyntaxNode::new_root(&tree_b);
        let result_b = scan_built_name_calls(root_b, &decls, false);

        assert_eq!(result_a.len(), 1, "should discover MyState from chain A");
        assert_eq!(result_b.len(), 1, "should discover MyState from chain B");
        assert_eq!(result_a[0].name, "MyState");
        assert_eq!(result_b[0].name, "MyState");

        assert_ne!(result_a[0].fields, result_b[0].fields,
            "different builder methods must produce different ClassDecl fields");

        assert_eq!(result_a[0].fields.len(), 1);
        assert_eq!(result_a[0].fields[0].0, "name");
        assert!(matches!(&result_a[0].fields[0].1, AnnotationType::Union(_)),
            "AddOptionalField should produce a union type (string | nil)");

        assert_eq!(result_b[0].fields.len(), 1);
        assert_eq!(result_b[0].fields[0].0, "name");
        assert!(matches!(&result_b[0].fields[0].1, AnnotationType::Simple(s) if s == "string"),
            "AddRequiredField should produce a simple string type");
    }
}
