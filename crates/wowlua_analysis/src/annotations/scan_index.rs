//! What the workspace scans read of the declarations they scan against, so the
//! language server doesn't keep the built-in stubs' declarations.
//!
//! The call scans (`@defclass`, `@built-name`, `@generates-events`), the self-field
//! scans, type hierarchy and the incremental warm's reverse-dependency graph read
//! very little of the ~160K stub globals and ~28K stub classes: the few globals
//! carrying an annotation a scan acts on, each function's declared returns, and
//! each class's name, parents and fields. [`StubScanIndex`] is that, built by the
//! stub generator and stored in the blob in place of the declarations.
//! [`ScanDecls`] reads it and a workspace's own declarations as one sequence,
//! stubs first: the order the scans read the declarations in when they held both.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use crate::collections::{HashMap, HashSet};
use super::{AliasDecl, AnnotationType, ClassDecl, Visibility};
use super::annotation_scanning::{ExternalGlobal, ExternalGlobalKind, func_path};

/// What the workspace scans read of the built-in stubs' declarations. Built when
/// the stubs are generated, so a scan reading more of a declaration, or a change
/// to [`read_by_scans`] or [`reverse_dependencies`], needs the blob regenerated.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct StubScanIndex {
    /// The stub globals a scan acts on by annotation ([`read_by_scans`]), whole.
    pub annotated: Vec<ExternalGlobal>,
    /// Each stub function declaring returns, in declaration order.
    pub returns: Vec<StubFunctionReturns>,
    /// Each stub class declaration, in declaration order.
    pub classes: Vec<StubClass>,
    /// The files the classes' [`StubClass::site`]s index.
    pub class_paths: Vec<PathBuf>,
    /// The reverse-dependency edges among the stub declarations
    /// ([`reverse_dependencies`]).
    pub referrers: Referrers,
}

/// A stub function's path ([`func_path`]) and declared returns.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct StubFunctionReturns {
    pub path: String,
    /// Where in `path` the function's own name starts.
    leaf_start: u32,
    pub returns: Vec<AnnotationType>,
    /// Whether the function is `@built-name`.
    pub built_name: bool,
}

/// What the scans read of a stub `@class` declaration.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct StubClass {
    pub name: String,
    pub parents: Vec<String>,
    pub fields: Vec<(String, AnnotationType, Visibility)>,
    pub constructor_methods: Vec<String>,
    pub ctor_function_entries: HashSet<String>,
    /// Where the declaration is: an index into [`StubScanIndex::class_paths`] and
    /// its byte range there.
    pub site: Option<(u32, u32, u32)>,
}

/// Whether a scan acts on `g` by one of its annotations: `@defclass`,
/// `@built-name`, `@builds-field`, `@generates-events`, `@callback-event-arg`,
/// `@creates-global`, `@returns-enum`, or a `built:` return.
pub fn read_by_scans(g: &ExternalGlobal) -> bool {
    g.defclass.is_some()
        || g.built_name.is_some()
        || g.builds_field.is_some()
        || g.generates_events.is_some()
        || g.callback_event_arg.is_some()
        || g.creates_global.is_some()
        || g.returns_enum
        || g.returns.iter().any(|r| matches!(r, AnnotationType::Simple(s) if s.starts_with("built:")))
}

impl StubScanIndex {
    /// The index of the stubs' declarations `globals` and `classes`.
    pub fn new(globals: &[ExternalGlobal], classes: &[ClassDecl]) -> Self {
        // The stub sources' fields the scan only registers are typed as it reads
        // them (`ClassDecl::inferred_field_types`): no harvest types them.
        let classes = &*super::type_inferred_class_fields(classes);
        let returns = globals.iter()
            .filter(|g| !g.returns.is_empty())
            .filter_map(|g| {
                let path = func_path(g)?;
                let leaf = function_leaf(g);
                Some(StubFunctionReturns {
                    leaf_start: u32::try_from(path.len() - leaf.len()).expect("a function path fits in u32"),
                    path,
                    returns: g.returns.clone(),
                    built_name: g.built_name.is_some(),
                })
            })
            .collect();
        let mut class_paths = Vec::new();
        let mut path_ids: HashMap<&Path, u32> = HashMap::default();
        let stub_classes = classes.iter().map(|c| {
            let site = match (&c.def_path, c.def_range) {
                (Some(path), Some((start, end))) => {
                    let id = *path_ids.entry(path).or_insert_with(|| {
                        class_paths.push(path.clone());
                        u32::try_from(class_paths.len() - 1).expect("a stub file count fits in u32")
                    });
                    Some((id, start, end))
                }
                _ => None,
            };
            StubClass {
                name: c.name.clone(),
                parents: c.parents.clone(),
                fields: c.fields.clone(),
                constructor_methods: c.constructor_methods.clone(),
                ctor_function_entries: c.ctor_function_entries.clone(),
                site,
            }
        }).collect();
        Self {
            annotated: globals.iter().filter(|g| read_by_scans(g)).cloned().collect(),
            returns,
            classes: stub_classes,
            class_paths,
            referrers: Referrers::new(&reverse_dependencies(classes, std::iter::empty(), globals)),
        }
    }

    /// Visit every source-file path the index holds.
    pub fn for_each_path_mut(&mut self, mut f: impl FnMut(&mut PathBuf)) {
        for global in &mut self.annotated {
            global.source_path.iter_mut().for_each(&mut f);
        }
        self.class_paths.iter_mut().for_each(f);
    }

    /// Where the first declaration of each stub class that records one is: its
    /// file and byte range.
    pub fn class_sites(&self) -> HashMap<&str, (&Path, u32, u32)> {
        let mut sites = HashMap::default();
        for class in &self.classes {
            if let Some((path, start, end)) = class.site {
                sites.entry(class.name.as_str()).or_insert((self.class_paths[path as usize].as_path(), start, end));
            }
        }
        sites
    }
}

/// The name a call to function `g` ends in: a method's own name, a function's last
/// segment.
fn function_leaf(g: &ExternalGlobal) -> &str {
    match &g.kind {
        ExternalGlobalKind::Method(_, method, _) => method,
        _ => g.name.split('.').next_back().unwrap_or(&g.name),
    }
}

/// The reverse-dependency graph of a set of declarations: each type name → the
/// declarations that reference it. E.g. a class `Foo` with a field typed `Bar`
/// produces an edge `Bar → Foo`, so when `Bar` changes we know `Foo` is affected
/// even though `Foo`'s own source may not mention `Bar` by name in a way the
/// textual filter would catch. Used to expand the set of changed declarations
/// into the full set of declarations whose resolved types could shift.
pub fn reverse_dependencies<'a>(
    classes: impl IntoIterator<Item = &'a ClassDecl>,
    aliases: impl IntoIterator<Item = &'a AliasDecl>,
    globals: impl IntoIterator<Item = &'a ExternalGlobal>,
) -> HashMap<String, HashSet<String>> {
    let mut rev: HashMap<String, HashSet<String>> = HashMap::default();
    for c in classes {
        let mut names = HashSet::default();
        super::class_referenced_names(c, &mut names);
        for r in names {
            if r != c.name {
                rev.entry(r).or_default().insert(c.name.clone());
            }
        }
    }
    for a in aliases {
        let mut names = HashSet::default();
        super::collect_referenced_type_names(&a.typ, &mut names);
        for r in names {
            if r != a.name {
                rev.entry(r).or_default().insert(a.name.clone());
            }
        }
    }
    // Globals: if a global function's @param/@return references a class/alias,
    // files calling that global (mentioning its name) must be re-analyzed when
    // the referenced declaration changes.
    for g in globals {
        let mut names = HashSet::default();
        super::global_referenced_names(g, &mut names);
        for r in names {
            if r != g.name {
                rev.entry(r).or_default().insert(g.name.clone());
            }
        }
    }
    rev
}

/// A reverse-dependency graph ([`reverse_dependencies`]) laid out flat: each name
/// once, and each name's referrers as indices into the names.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Referrers {
    /// Every name the graph joins, sorted.
    names: Vec<String>,
    /// The referrers of `names[i]` are `referrers[starts[i]..starts[i + 1]]`.
    starts: Vec<u32>,
    referrers: Vec<u32>,
}

impl Referrers {
    pub fn new(graph: &HashMap<String, HashSet<String>>) -> Self {
        let mut names: Vec<&str> = graph.keys().chain(graph.values().flatten()).map(String::as_str).collect();
        names.sort_unstable();
        names.dedup();
        let index = |name: &str| u32::try_from(names.binary_search(&name).expect("every graph name is listed")).expect("a name count fits in u32");
        let mut starts = Vec::with_capacity(names.len() + 1);
        let mut referrers = Vec::new();
        for name in &names {
            starts.push(u32::try_from(referrers.len()).expect("an edge count fits in u32"));
            if let Some(of) = graph.get(*name) {
                let first = referrers.len();
                referrers.extend(of.iter().map(|r| index(r)));
                referrers[first..].sort_unstable();
            }
        }
        starts.push(u32::try_from(referrers.len()).expect("an edge count fits in u32"));
        Self { names: names.into_iter().map(String::from).collect(), starts, referrers }
    }

    /// The names of the declarations that reference `name`.
    pub fn of(&self, name: &str) -> impl Iterator<Item = &str> {
        let range = match self.names.binary_search_by(|n| n.as_str().cmp(name)) {
            Ok(i) => self.starts[i] as usize..self.starts[i + 1] as usize,
            Err(_) => 0..0,
        };
        self.referrers[range].iter().map(|&r| self.names[r as usize].as_str())
    }
}

/// The declarations a scan reads: the stubs' index and a workspace's own
/// declarations, stubs first.
pub struct ScanDecls<'a> {
    stubs: &'a StubScanIndex,
    /// The workspace globals a scan reads: those [`read_by_scans`] or declaring returns.
    globals: Vec<&'a ExternalGlobal>,
    classes: Vec<&'a ClassDecl>,
}

/// A function declaring returns, as the scans read it.
pub struct FunctionReturns<'a> {
    /// Its path ([`func_path`]).
    pub path: Cow<'a, str>,
    /// The name a call to it ends in: a method's own name, a function's last segment.
    pub leaf: &'a str,
    pub returns: &'a [AnnotationType],
    /// Whether it is `@built-name`.
    pub built_name: bool,
}

/// A class declaration, as the scans read it.
#[derive(Clone, Copy)]
pub struct ClassView<'a> {
    pub name: &'a str,
    pub parents: &'a [String],
    pub fields: &'a [(String, AnnotationType, Visibility)],
    pub constructor_methods: &'a [String],
    pub ctor_function_entries: &'a HashSet<String>,
}

impl<'a> From<&'a ClassDecl> for ClassView<'a> {
    fn from(c: &'a ClassDecl) -> Self {
        Self {
            name: &c.name,
            parents: &c.parents,
            fields: &c.fields,
            constructor_methods: &c.constructor_methods,
            ctor_function_entries: &c.ctor_function_entries,
        }
    }
}

impl<'a> From<&'a StubClass> for ClassView<'a> {
    fn from(c: &'a StubClass) -> Self {
        Self {
            name: &c.name,
            parents: &c.parents,
            fields: &c.fields,
            constructor_methods: &c.constructor_methods,
            ctor_function_entries: &c.ctor_function_entries,
        }
    }
}

impl<'a> ScanDecls<'a> {
    pub fn new(
        stubs: &'a StubScanIndex,
        globals: impl IntoIterator<Item = &'a ExternalGlobal>,
        classes: impl IntoIterator<Item = &'a ClassDecl>,
    ) -> Self {
        Self {
            stubs,
            globals: globals.into_iter().filter(|g| read_by_scans(g) || !g.returns.is_empty()).collect(),
            classes: classes.into_iter().collect(),
        }
    }

    /// The globals a scan acts on by annotation ([`read_by_scans`]).
    pub fn annotated(&self) -> impl Iterator<Item = &'a ExternalGlobal> {
        self.stubs.annotated.iter().chain(self.globals.iter().copied().filter(|g| read_by_scans(g)))
    }

    /// The functions declaring returns.
    pub fn returns(&self) -> impl Iterator<Item = FunctionReturns<'a>> {
        let stubs = self.stubs.returns.iter().map(|r| FunctionReturns {
            path: Cow::Borrowed(r.path.as_str()),
            leaf: &r.path[r.leaf_start as usize..],
            returns: &r.returns,
            built_name: r.built_name,
        });
        let workspace = self.globals.iter().copied().filter(|g| !g.returns.is_empty()).filter_map(|g| {
            Some(FunctionReturns {
                path: Cow::Owned(func_path(g)?),
                leaf: function_leaf(g),
                returns: &g.returns,
                built_name: g.built_name.is_some(),
            })
        });
        stubs.chain(workspace)
    }

    /// The class declarations.
    pub fn classes(&self) -> impl Iterator<Item = ClassView<'a>> {
        self.stubs.classes.iter().map(ClassView::from).chain(self.classes.iter().copied().map(ClassView::from))
    }

    /// Every class's name.
    pub fn class_names(&self) -> HashSet<String> {
        self.classes().map(|c| c.name.to_string()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn referrers_hold_the_graph() {
        let mut graph: HashMap<String, HashSet<String>> = HashMap::default();
        graph.entry("Frame".into()).or_default().extend(["Button".to_string(), "CreateFrame".to_string()]);
        graph.entry("Button".into()).or_default().insert("CheckButton".into());
        let referrers = Referrers::new(&graph);
        for (name, expected) in &graph {
            let mut got: Vec<&str> = referrers.of(name).collect();
            got.sort_unstable();
            let mut want: Vec<&str> = expected.iter().map(String::as_str).collect();
            want.sort_unstable();
            assert_eq!(got, want, "{name}");
        }
        assert_eq!(referrers.of("CheckButton").count(), 0, "a name only referring has no referrers");
        assert_eq!(referrers.of("Texture").count(), 0, "a name outside the graph has none");
    }
}
