//! No input can abort the process through recursion depth. Long expression
//! chains, deep nesting and deeply nested annotation types run through the
//! workspace scan, the per-file analysis, the diagnostics and every query on a
//! thread with a 1 MB stack — the Windows main thread's, the smallest the
//! language server or `check` runs on — where a walk recursing on the thread's
//! own stack would overflow long before the depths here. Chains within the
//! parser's limit analyze as usual; past it, `safety-limit` reports where the
//! analysis stops.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wowlua_ls::analysis::queries::{CallSnippets, Snippets, TablePaths};
use wowlua_ls::analysis::{Analysis, AnalysisConfig};
use wowlua_ls::annotations::MAX_TYPE_DEPTH;
use wowlua_ls::config::ProjectConfigs;
use wowlua_ls::diagnostics::unused_function::{collect_file_references, OwnFunctionKeys};
use wowlua_ls::lsp;
use wowlua_ls::pre_globals::PreResolvedGlobals;
use wowlua_ls::syntax::parser::{MAX_NESTING_DEPTH, MAX_SYNTAX_DEPTH};
use wowlua_ls::types::InlayHintConfig;

/// The Windows main thread's stack.
const SMALL_STACK: usize = 1024 * 1024;

/// What the analysis of `deep.lua` reported.
struct Outcome {
    /// `(code, 1-based line, message)` of each diagnostic.
    diagnostics: Vec<(String, usize, String)>,
    /// The hover type of `local x`, where the file declares one.
    x_type: Option<String>,
}

impl Outcome {
    fn safety_limits(&self) -> Vec<&(String, usize, String)> {
        self.diagnostics.iter().filter(|(code, _, _)| code == "safety-limit").collect()
    }
}

/// Run `deep.lua` (and `use.lua`, reading the globals it defines) through the
/// workspace scan and build, the analysis, the diagnostics and the queries, on a
/// thread with `SMALL_STACK`. Without the stub database: nothing here depends on
/// it, and its globals make every completion query slow.
fn analyze_on_small_stack(name: &str, deep: String) -> Outcome {
    let name = name.to_string();
    std::thread::Builder::new()
        .name(format!("deep-{name}"))
        .stack_size(SMALL_STACK)
        .spawn(move || analyze(&name, &deep))
        .unwrap()
        .join()
        .unwrap_or_else(|_| panic!("analysis panicked"))
}

fn analyze(name: &str, deep: &str) -> Outcome {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("wowlua_ls_deep_{}_{name}_{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deep_path = dir.join("deep.lua");
    let use_path = dir.join("use.lua");
    std::fs::write(&deep_path, deep).unwrap();
    std::fs::write(&use_path, "local y = Deep\nlocal z = DeepTable and DeepTable.f\nprint(y, z)\n").unwrap();

    let mut configs = ProjectConfigs::default();
    let scan = lsp::scan_workspace(std::slice::from_ref(&dir), &mut configs);
    let mut aliases = scan.aliases;
    wowlua_ls::annotations::register_event_type_aliases(&mut aliases, &scan.events);
    let mut pg = PreResolvedGlobals::build(
        &scan.globals, &scan.classes, &aliases, false, &scan.addon_ns_class_files, &scan.callable_classes,
    );
    pg.merge_events(&scan.events);
    pg.set_project_configs(Arc::new(configs.clone()));
    let pg = Arc::new(pg);

    analyze_file(&use_path, &pg, &configs, false);
    let outcome = analyze_file(&deep_path, &pg, &configs, true);
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

fn analyze_file(path: &Path, pg: &Arc<PreResolvedGlobals>, configs: &ProjectConfigs, position_queries: bool) -> Outcome {
    let text = std::fs::read_to_string(path).unwrap();
    let tree = wowlua_ls::syntax::parser::parse(&text);
    let config = AnalysisConfig {
        addon_folder_name: configs.addon_name_for(path),
        file_path: Some(PathBuf::from(path)),
        ..AnalysisConfig::default()
    };
    let mut analysis = Analysis::new_with_tree(&tree, Arc::clone(pg), config);
    analysis.resolve_types();
    let result = analysis.into_result();

    let numbers = line_numbers::LinePositions::from(text.as_str());
    let line_of = |offset: usize| numbers.from_offset(offset).0.0 as usize + 1;
    let diagnostics = result.run_diagnostics(&tree).into_iter()
        .map(|d| (d.code.to_string(), line_of(d.start), d.message))
        .collect();

    // Whole-file queries.
    let len = text.len() as u32;
    // The hint categories on by default.
    let hints = InlayHintConfig {
        parameter_names: true, variable_types: true, function_return_types: true,
        for_variable_types: true, parameter_types: false, chained_return_types: false,
    };
    result.semantic_tokens(&tree);
    result.inlay_hints(&tree, (0, len), hints);
    result.document_symbols(&tree);
    result.code_lens();
    result.code_lens_targets(&tree);
    result.path_accesses(&tree, &TablePaths::default());
    collect_file_references(&result, &OwnFunctionKeys::default());

    // Position queries at offsets spread over the file, inside the deep code.
    let offsets = (0..16).map(|i| (len as u64 * i / 16) as u32).filter(|_| position_queries);
    for offset in offsets {
        result.hover_at(&tree, offset);
        result.definitions_at(&tree, offset);
        result.type_definitions_at(&tree, offset);
        result.completions_at(&tree, offset, &text, Snippets::Disabled, CallSnippets::Disabled);
        result.signature_help_at(&tree, offset);
        result.references_at(&tree, offset, true);
        result.document_highlights_at(&tree, offset);
        result.linked_editing_ranges_at(&tree, offset);
        result.prepare_rename_at(&tree, offset);
        result.call_hierarchy_item_at(&tree, offset);
        result.type_hierarchy_class_at(&tree, offset);
        result.resolve_field_chain_at(&tree, offset);
    }

    let x_type = text.find("local x ")
        .and_then(|at| result.hover_at(&tree, (at + "local ".len()) as u32))
        .map(|hover| hover.type_str.trim_start_matches("(local) x: ").to_string());
    Outcome { diagnostics, x_type }
}

fn join(n: usize, separator: &str, term: impl Fn(usize) -> String) -> String {
    (1..=n).map(term).collect::<Vec<_>>().join(separator)
}

/// Long left-associative chains, the shape generated and minified code takes,
/// within the parser's limit: analyzed whole, with no `safety-limit`.
#[test]
fn long_chains_analyze_whole() {
    let n = MAX_SYNTAX_DEPTH as usize - 100;
    let cases = [
        ("sum", format!("local a = 1\nlocal x = {}\nprint(x)\n", join(n, " + ", |_| "a".into())), "number"),
        ("sum of groups", format!(
            "local w = {{}}\nlocal x = {}\nprint(x)\n",
            join(n, " + ", |i| format!("(w[{i}] or 0)")),
        ), "number"),
        ("comparisons", format!(
            "local a = 1\nlocal x = {}\nprint(x)\n",
            join(n, " or ", |i| format!("a == {i}")),
        ), "boolean"),
        ("calls", format!("local function f() return f end\nlocal x = f{}\nprint(x)\n", "()".repeat(n)), ""),
        ("global", format!("Deep = {}\n", join(n, " + ", |_| "1".into())), ""),
    ];
    for (name, source, x_type) in cases {
        let outcome = analyze_on_small_stack(name, source);
        assert!(outcome.safety_limits().is_empty(), "{name}: {:?}", outcome.safety_limits());
        if !x_type.is_empty() {
            assert_eq!(outcome.x_type.as_deref(), Some(x_type), "{name}");
        }
    }
}

/// Chains some editor features handle in time quadratic in their length or
/// worse — field, index and method links each resolved from the chain's root
/// again, an `and` chain of one symbol narrowing it again for every operand —
/// so shorter, to keep the test fast; still deeper than a walk left on the
/// thread's stack survives.
#[test]
fn long_chains_of_lookups_analyze_whole() {
    let n = 500;
    let cases = [
        ("and", format!("local a = true\nlocal x = {}\nprint(x)\n", join(n, " and ", |_| "a".into())), "true"),
        ("fields", format!("local t = {{}}\nlocal x = t{}\nprint(x)\n", ".a".repeat(n)), ""),
        ("indexes", format!("local t = {{}}\nlocal x = t{}\nprint(x)\n", "[1]".repeat(n)), ""),
        ("methods", format!(
            "local t = {{}}\nfunction t:m() return self end\nlocal x = t{}\nprint(x)\n",
            ":m()".repeat(n),
        ), ""),
        ("global field", format!(
            "DeepTable = {{}}\nlocal t = {{}}\nDeepTable.f = t{}\nt{} = 1\n",
            ".a".repeat(n), ".a".repeat(n),
        ), ""),
    ];
    for (name, source, x_type) in cases {
        let outcome = analyze_on_small_stack(name, source);
        assert!(outcome.safety_limits().is_empty(), "{name}: {:?}", outcome.safety_limits());
        if !x_type.is_empty() {
            assert_eq!(outcome.x_type.as_deref(), Some(x_type), "{name}");
        }
    }
}

/// Chains as conditions, which narrowing takes apart operand by operand — an
/// `if`'s then-branch for `and`, its else-branch for `or`, early exits, loop
/// conditions, `assert` — and chains repeating one guard, which narrow the
/// symbol once rather than once per earlier operand (whose IR grew with the
/// square of the chain's length, past the per-file index space).
#[test]
fn long_chains_in_conditions_analyze_whole() {
    let n = 1_500;
    let and = join(n, " and ", |_| "a".into());
    let or = join(n, " or ", |i| format!("a == {i}"));
    let cases = [
        ("if and", format!("local a = 1\nif {and} then print(a) end\n")),
        ("if or else", format!("local a = 1\nif {or} then print(a) else print(1) end\n")),
        ("elseif", format!("local a = 1\nif a == 0 then print(0) elseif {and} then print(a) end\n")),
        ("while", format!("local a = 1\nwhile {and} do print(a) end\n")),
        ("early exit", format!("local a = 1\nif {and} then return end\nprint(a)\n")),
        ("not", format!("local a = 1\nif not ({and}) then print(1) else print(a) end\n")),
        ("until", format!("local a = 1\nrepeat print(a) until {or}\n")),
        ("assert", format!("local a = 1\nassert({and})\nprint(a)\n")),
        ("repeated guard", format!("local a\nlocal x = {}\nprint(x)\n", join(n, " or ", |_| "not a".into()))),
        ("repeated nil test", format!("local a\nif {} then return end\nprint(a)\n", join(n, " or ", |_| "a == nil".into()))),
    ];
    for (name, source) in cases {
        let outcome = analyze_on_small_stack(name, source);
        assert!(outcome.safety_limits().is_empty(), "{name}: {:?}", outcome.safety_limits());
    }
}

/// A walk over a generic class's fields, whose type args each step takes from the
/// one before, works each step out once rather than once per path to it.
#[test]
fn branching_walks_of_a_generic_class_analyze_whole() {
    let class = "---@class Tree<T>\n---@field left Tree<T>\n---@field right Tree<T>\n---@field value T\n\
        ---@type Tree<number>\nlocal n\nlocal c, m = 1\n";
    let walks = [
        ("walk-if", "if c then n = n.left else n = n.right end\n"),
        ("walk-or", "n = c and n.left or n.right\n"),
        ("walk-upvalue", "local function f() n = n.left or n.right end\nf()\n"),
        ("walk-mutual", "local function f() m = n.left n = m.right end\nf()\n"),
    ];
    for (name, step) in walks {
        let outcome = analyze_on_small_stack(name, format!("{class}{}local x = n.value\n", step.repeat(40)));
        assert!(outcome.safety_limits().is_empty(), "{name}: {:?}", outcome.safety_limits());
        assert_eq!(outcome.x_type.as_deref(), Some("number"), "{name}");
    }
}

/// Past the parser's limit the rest of a chain is left out, and `safety-limit`
/// reports it on the chain's line, not at the top of the file; the code before
/// and after still analyzes.
#[test]
fn chains_past_the_limit_report_where_analysis_stops() {
    let n = MAX_SYNTAX_DEPTH as usize + 1_000;
    let cases = [
        ("sum", format!("local a = 1\n\nlocal x = {}\nprint(x)\n", join(n, " + ", |_| "a".into()))),
        ("comparisons", format!("local a = 1\n\nlocal x = {}\nprint(x)\n", join(n, " or ", |i| format!("a == {i}")))),
        ("calls", format!("local function f() return f end\n\nlocal x = f{}\nprint(x)\n", "()".repeat(n))),
    ];
    for (name, source) in cases {
        let outcome = analyze_on_small_stack(name, source);
        let limits = outcome.safety_limits();
        assert_eq!(limits.len(), 1, "{name}: {:?}", outcome.diagnostics);
        assert_eq!(limits[0].1, 3, "{name}: reported on the chain's line");
        assert!(limits[0].2.contains("too long"), "{name}: {}", limits[0].2);
        // `x` holds the part of the chain that was analyzed, and is used below.
        assert!(outcome.x_type.is_some(), "{name}");
        assert!(!outcome.diagnostics.iter().any(|(code, _, _)| code == "unused-local"), "{name}: {:?}", outcome.diagnostics);
    }
}

/// Nesting past the parser's limit: Lua 5.1 refuses nesting past 200 levels,
/// so no code the game loads gets here, but none of it may abort the process.
#[test]
fn deep_nesting_reports_where_analysis_stops() {
    let n = 2 * MAX_NESTING_DEPTH as usize;
    let cases = [
        ("parentheses", format!("local x = {}1{}\nprint(x)\n", "(".repeat(n), ")".repeat(n))),
        ("calls", format!("local function f(v) return v end\nlocal x = {}1{}\nprint(x)\n", "f(".repeat(n), ")".repeat(n))),
        ("tables", format!("local x = {}1{}\nprint(x)\n", "{a = ".repeat(n), "}".repeat(n))),
        ("not", format!("local x = {}true\nprint(x)\n", "not ".repeat(n))),
        ("concatenation", format!("local a = 'a'\nlocal x = {}\nprint(x)\n", join(n, " .. ", |_| "a".into()))),
        ("functions", format!("local x = {}1{}\nprint(x)\n", "function() return ".repeat(n), " end".repeat(n))),
        ("blocks", format!("local x = 1\n{}print(x){}\n", "if x then do\n".repeat(n), "\nend end".repeat(n))),
    ];
    for (name, source) in cases {
        let outcome = analyze_on_small_stack(name, source);
        assert_eq!(outcome.safety_limits().len(), 1, "{name}: {:?}", outcome.diagnostics);
    }
}

/// Nesting just within the parser's limit analyzes without a `safety-limit`.
#[test]
fn nesting_within_the_limit_analyzes() {
    // `if x then do` is two block levels and five tree nodes deep.
    let n = MAX_NESTING_DEPTH as usize / 10;
    let cases = [
        ("parentheses", format!("local x = {}1{}\nprint(x)\n", "(".repeat(n), ")".repeat(n)), "number"),
        ("concatenation", format!("local a = 'a'\nlocal x = {}\nprint(x)\n", join(n, " .. ", |_| "a".into())), "string"),
        ("functions", format!("local x = {}1{}\nprint(x)\n", "function() return ".repeat(n), " end".repeat(n)), ""),
        ("blocks", format!("local x = 1\n{}print(x){}\n", "if x then do\n".repeat(n), "\nend end".repeat(n)), ""),
    ];
    for (name, source, x_type) in cases {
        let outcome = analyze_on_small_stack(name, source);
        assert!(outcome.safety_limits().is_empty(), "{name}: {:?}", outcome.safety_limits());
        if !x_type.is_empty() {
            assert_eq!(outcome.x_type.as_deref(), Some(x_type), "{name}");
        }
    }
}

/// An annotation type nested past `MAX_TYPE_DEPTH` — a comment alone — reads as
/// `any` past that depth and is reported by `malformed-annotation` on its line.
#[test]
fn deeply_nested_annotation_types_are_cut_off() {
    let nest = |n: usize, open: &str, close: &str| format!("{}number{}", open.repeat(n), close.repeat(n));
    let deep = 10 * MAX_TYPE_DEPTH as usize;
    let cases = [
        ("functions", nest(deep, "fun(a: ", ")")),
        ("tables", nest(deep, "table<string, ", ">")),
        ("shapes", nest(deep, "{a: ", "}")),
        ("parentheses", nest(deep, "(", ")")),
        ("arrays", format!("number{}", "[]".repeat(deep))),
        ("optionals", format!("number{}", "?".repeat(deep))),
    ];
    for (name, ty) in cases {
        let source = format!(
            "---@alias DeepAlias {ty}\n\n---@type {ty}\nlocal x\n---@param p {ty}\n---@return {ty}\nlocal function f(p) return p end\nprint(x, f)\n",
        );
        let outcome = analyze_on_small_stack(name, source);
        let lines: Vec<usize> = outcome.diagnostics.iter()
            .filter(|(code, _, _)| code == "malformed-annotation")
            .map(|(_, line, _)| *line)
            .collect();
        assert_eq!(lines, [1, 3, 5, 6], "{name}: {:?}", outcome.diagnostics);
    }

    // Within the limit, no report.
    let ty = nest(MAX_TYPE_DEPTH as usize / 2 - 1, "fun(a: ", ")");
    let outcome = analyze_on_small_stack("functions within", format!("---@type {ty}\nlocal x\nprint(x)\n"));
    assert!(outcome.diagnostics.iter().all(|(code, _, _)| code != "malformed-annotation"), "{:?}", outcome.diagnostics);
}

