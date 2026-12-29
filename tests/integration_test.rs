// Several tests inspect `WorkspaceEdit.changes`, a `HashMap` keyed by
// `lsp_types::Uri`. `Uri` carries an interior-mutability hash cache (a `Cell`)
// but is never mutated while used as a key, so clippy's `mutable_key_type`
// warning is a false positive here.
#![allow(clippy::mutable_key_type)]

use wowlua_ls::collections::HashSet;
use std::sync::{Arc, LazyLock};

use wowlua_ls::analysis::{Analysis, AnalysisConfig, AnalysisResult};
use wowlua_ls::analysis::queries::{CallSnippets, Snippets};
use wowlua_ls::annotations;
use wowlua_ls::config::ProjectConfigs;
use wowlua_ls::lsp;
use wowlua_ls::pre_globals::PreResolvedGlobals;
use wowlua_ls::syntax::SyntaxNode;
use wowlua_ls::syntax::tree::SyntaxTree;
use wowlua_ls::types::{self, CodeLensKind, CodeLensTarget, DefinitionResult, DocumentSymbolEntry, DocumentSymbolKind, InlayHintConfig, InlayHintData};

/// Shared PreResolvedGlobals for all --with-stubs tests.
/// Built exactly once across the entire test suite.
static STUB_GLOBALS: LazyLock<Arc<PreResolvedGlobals>> = LazyLock::new(|| {
    let stubs = lsp::load_precomputed_stubs()
        .expect("Precomputed stubs not found — run `cargo run -- regenerate-stubs` first");
    Arc::new(stubs.pre_globals)
});

/// Configuration for running annotation tests on a Lua file.
struct TestConfig<'a> {
    lua_file: &'a str,
    /// Load the WoW API stubs. A `scan_dir` workspace is then layered onto them
    /// (`build_on_stubs`, the language server's build). Without stubs it is built
    /// on its own (`build`, the stub blob's build), and onto the stubs too.
    with_stubs: bool,
    scan_dir: Option<&'a str>,
}

/// The globals a test file is analyzed against.
#[derive(Clone, Copy, Debug)]
enum Globals {
    Empty,
    Stubs,
    /// `scan_dir` built on its own by `PreResolvedGlobals::build`.
    ColdWorkspace,
    /// `scan_dir` layered onto the stubs by `PreResolvedGlobals::build_on_stubs`.
    StubWorkspace,
}

/// Run annotation-based tests on a Lua file.
///
/// Supported annotation fields (separated by double-space):
///   hover: TYPE       — expected hover type; exact match when both sides are single-line,
///                       prefix match when actual is multi-line (class fields, return types).
///                       Use \n escapes in the assertion to write a full multi-line expectation.
///   doc: TEXT         — expected substring in the hover doc payload
///                       (`doc: !TEXT` asserts the doc does NOT contain TEXT)
///   links: A, B       — the hover's clickable types (`hover_type_links`), exactly
///                       and in order; `links: none` asserts it has none
///   def: local|external|None — expected definition location
///   sig: LABEL        — expected active signature label (prefix match)
///   diag: CODE|none   — expected diagnostic code on the code line, or "none"
///                       Optional message match: `diag: CODE ~substring`
///   refs: L:C, L:C    — expected reference locations
///   highlight: L:C, L:C — expected documentHighlight locations (include_declaration=true)
///   comp: a, b, c     — expected completion items
fn run_annotation_tests(config: &TestConfig) {
    let runs: &[Globals] = match (config.with_stubs, config.scan_dir.is_some()) {
        (false, false) => &[Globals::Empty],
        (true, false) => &[Globals::Stubs],
        // The language server only ever runs the stub-based build, so a workspace
        // fixture runs it even when it doesn't need the stubs.
        (false, true) => &[Globals::ColdWorkspace, Globals::StubWorkspace],
        (true, true) => &[Globals::StubWorkspace],
    };
    for &globals in runs {
        run_annotation_tests_against(config, globals);
    }
}

fn run_annotation_tests_against(config: &TestConfig, globals: Globals) {
    let contents = std::fs::read_to_string(config.lua_file)
        .unwrap_or_else(|e| panic!("Failed to read {}: {}", config.lua_file, e));

    let lines: Vec<&str> = contents.lines().collect();
    let mut test_count = 0;
    let mut failures: Vec<String> = Vec::new();

    // Compute file path and load config BEFORE building pre_globals so the config
    // is available for both build() and build_on_stubs().
    let file_path = if std::path::Path::new(config.lua_file).is_absolute() {
        std::path::PathBuf::from(config.lua_file)
    } else {
        std::env::current_dir().unwrap_or_default().join(config.lua_file)
    };
    let mut project_configs = ProjectConfigs::default();
    if let Some(parent) = std::path::Path::new(config.lua_file).parent() {
        let abs_parent = if parent.is_absolute() {
            parent.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(parent)
        };
        project_configs.try_load(&abs_parent);
        project_configs.try_load_toc(&abs_parent);
    }

    // Build pre_globals.
    // Normalize scan_dir to absolute so config entries from scan_workspace
    // match the absolute file_path (mirrors real LSP which uses absolute URIs).
    let abs_scan_dir = config.scan_dir.map(|d| {
        let p = std::path::PathBuf::from(d);
        if p.is_absolute() { p } else { std::env::current_dir().unwrap_or_default().join(p) }
    });
    let implicit_protected_prefix = project_configs.implicit_protected_prefix_for(&file_path);
    let pre_globals = match globals {
        Globals::Empty => Arc::new(PreResolvedGlobals::empty()),
        Globals::Stubs => STUB_GLOBALS.clone(),
        Globals::StubWorkspace => {
            let dir = abs_scan_dir.as_ref().expect("a workspace build scans scan_dir");
            // Pass the stub `@creates-global` specs (but empty stub globals/classes,
            // to keep defclass/built-name scan behavior unchanged) so that named
            // globals from e.g. `CreateFrame(type, "Name")` are detected — mirroring
            // the LSP, which scans with stubs available.
            let scan = lsp::scan_workspace_with_stubs(std::slice::from_ref(dir), &mut project_configs, &annotations::StubScanIndex::default(), STUB_GLOBALS.creates_global_specs());
            let (sc, mut sa, sg, ans, se, ws_callable) = (scan.classes, scan.aliases, scan.globals, scan.addon_ns_class_files, scan.events, scan.callable_classes);
            wowlua_ls::annotations::register_event_type_aliases(&mut sa, &se);
            let stub_pre = &*STUB_GLOBALS;
            let mut pg = PreResolvedGlobals::build_on_stubs(stub_pre, &sg, &sc, &sa, implicit_protected_prefix, &ans, &ws_callable);
            pg.merge_events(&se);
            pg.merge_callback_registries(&scan.callback_registries, &scan.string_consts);
            pg.register_callback_consumer_methods(&sg);
            build_per_addon_tables_from_globals(&mut pg, &sg, &ans, &project_configs);
            // Attach project configs so the cross-file deferred harvester honors
            // per-file inference flags (mirrors the LSP server's WorkspaceState).
            pg.set_project_configs(Arc::new(project_configs.clone()));
            Arc::new(pg)
        }
        Globals::ColdWorkspace => {
            let dir = abs_scan_dir.as_ref().expect("a workspace build scans scan_dir");
            let scan = lsp::scan_workspace(std::slice::from_ref(dir), &mut project_configs);
            let (sc, mut sa, sg, ans, se, ws_callable) = (scan.classes, scan.aliases, scan.globals, scan.addon_ns_class_files, scan.events, scan.callable_classes);
            wowlua_ls::annotations::register_event_type_aliases(&mut sa, &se);
            if sc.is_empty() && sg.is_empty() && se.is_empty() && sa.is_empty() {
                Arc::new(PreResolvedGlobals::empty())
            } else {
                let mut pg = PreResolvedGlobals::build(&sg, &sc, &sa, implicit_protected_prefix, &ans, &ws_callable);
                pg.merge_events(&se);
                pg.merge_callback_registries(&scan.callback_registries, &scan.string_consts);
                pg.register_callback_consumer_methods(&sg);
                build_per_addon_tables_from_globals(&mut pg, &sg, &ans, &project_configs);
                // Attach project configs so the cross-file deferred harvester honors
                // per-file inference flags (mirrors the LSP server's WorkspaceState).
                pg.set_project_configs(Arc::new(project_configs.clone()));
                Arc::new(pg)
            }
        }
    };

    // Parse and analyze ONCE
    let tree = wowlua_ls::syntax::parser::parse(&contents);
    let root = SyntaxNode::new_root(&tree);
    let suppressions = annotations::scan_diagnostic_directives(root);
    let addon_table_override = pre_globals.addon_table_for_root(project_configs.addon_root_for(&file_path));
    let mut analysis = Analysis::new_with_tree(
        &tree, pre_globals, AnalysisConfig {
            framexml_enabled: project_configs.framexml_enabled_for(&file_path),
            allowed_read_globals: project_configs.allowed_read_globals_for(&file_path),
            allowed_write_globals: project_configs.allowed_write_globals_for(&file_path),
            allow_slash_commands: project_configs.allow_slash_commands_for(&file_path),
            allow_binding_globals: project_configs.allow_binding_globals_for(&file_path),
            project_flavors: project_configs.flavors_for(&file_path),
            addon_flavors: project_configs.addon_flavors_for(&file_path),
            backward_param_types: project_configs.backward_param_types_for(&file_path),
            correlated_return_overloads: project_configs.correlated_return_overloads_for(&file_path),
            implicit_protected_prefix: project_configs.implicit_protected_prefix_for(&file_path),
            addon_table_override,
            addon_folder_name: project_configs.addon_name_for(&file_path),
            file_path: Some(file_path.clone()),
        },
    );
    analysis.resolve_types();
    let result = analysis.into_result();

    // Collect diagnostics once. Apply the same default-off filter the LSP server
    // uses so tests exercise the real publish path — default-disabled codes
    // (e.g. need-check-nil) must be opted in via an adjacent .wowluarc.json
    // `diagnostics.enable` entry.
    let numbers = line_numbers::LinePositions::from(contents.as_str());
    let disabled = project_configs.disabled_diagnostics_for(&file_path);
    let is_library_file = project_configs.is_library(&file_path);
    let diag_lines = if is_library_file {
        Vec::new()
    } else {
        collect_diagnostics_inprocess(&tree, &result, &suppressions, &numbers, &disabled)
    };

    // Collect semantic tokens once (indexed by byte offset).
    let sem_tokens = result.semantic_tokens(&tree);

    // Collect inlay hints (all categories enabled) if config has hints enabled.
    let inlay_hints: Vec<InlayHintData> = if project_configs.hint_enable_for(&file_path) {
        let hint_config = InlayHintConfig {
            parameter_names: project_configs.hint_parameter_names_for(&file_path),
            variable_types: project_configs.hint_variable_types_for(&file_path),
            function_return_types: project_configs.hint_function_return_types_for(&file_path),
            for_variable_types: project_configs.hint_for_variable_types_for(&file_path),
            parameter_types: project_configs.hint_parameter_types_for(&file_path),
            chained_return_types: project_configs.hint_chained_return_types_for(&file_path),
        };
        result.inlay_hints(&tree, (0, contents.len() as u32), hint_config)
    } else {
        Vec::new()
    };

    // Collect code lens targets once, respecting config.
    let cl_config = project_configs.code_lens_config_for(&file_path);
    let code_lens_targets: Vec<CodeLensTarget> = if cl_config.references {
        result.code_lens_targets(&tree)
    } else {
        Vec::new()
    };
    let code_lenses = if cl_config.implementations || cl_config.overrides {
        result.code_lens().into_iter().filter(|l| match &l.kind {
            CodeLensKind::Implementations { .. } => cl_config.implementations,
            CodeLensKind::Overrides { .. } => cl_config.overrides,
        }).collect()
    } else {
        Vec::new()
    };

    // Track which lines have been covered by a `diag:` assertion so we can
    // detect unasserted diagnostics after the annotation loop.
    let mut diag_asserted_lines: HashSet<u32> = HashSet::default();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if !trimmed.starts_with("--") { continue; }
        let after_dashes = &trimmed[2..];
        let stripped = after_dashes.trim_start();
        if !stripped.starts_with('^') { continue; }
        let col = line.find('^').unwrap() + 1; // 1-based column

        // Find the code line: closest non-annotation, non-empty line above
        let mut code_line_num = i; // 0-based
        loop {
            if code_line_num == 0 { break; }
            code_line_num -= 1;
            let cl = lines[code_line_num].trim();
            if !cl.is_empty() && (!cl.starts_with("--") || cl.starts_with("---@") || cl.starts_with("--- @") || cl.starts_with("--[[@") || cl == "---") { break; }
        }
        let code_line_1based = code_line_num + 1;

        // Parse expectations
        let caret_offset = after_dashes.find('^').unwrap();
        let caret_end = after_dashes[caret_offset..].find(|c| c != '^').map_or(after_dashes.len(), |n| caret_offset + n);
        let annotation = after_dashes[caret_end..].trim();
        let expected_hover = extract_field(annotation, "hover:");
        let expected_doc = extract_field(annotation, "doc:");
        let expected_links = extract_field(annotation, "links:");
        let expected_def = extract_field(annotation, "def:");
        let expected_defs = extract_field(annotation, "defs:");
        let expected_typedef = extract_field(annotation, "typedef:");
        let expected_typedefs = extract_field(annotation, "typedefs:");
        let expected_sig = extract_field(annotation, "sig:");
        let expected_diag = extract_field(annotation, "diag:");
        let expected_refs = extract_field(annotation, "refs:");
        let expected_linked = extract_field(annotation, "linked:");
        let expected_comp = extract_field(annotation, "comp:");
        let expected_tok = extract_field(annotation, "tok:");
        let expected_highlight = extract_field(annotation, "highlight:");
        let expected_hint = extract_field(annotation, "hint:");
        let expected_lens = extract_field(annotation, "lens:");

        if expected_hover.is_none() && expected_doc.is_none() && expected_links.is_none() && expected_def.is_none()
            && expected_defs.is_none()
            && expected_typedef.is_none() && expected_typedefs.is_none() && expected_sig.is_none()
            && expected_diag.is_none()
            && expected_refs.is_none() && expected_linked.is_none()
            && expected_comp.is_none() && expected_tok.is_none()
            && expected_highlight.is_none() && expected_hint.is_none()
            && expected_lens.is_none()
        {
            continue;
        }

        test_count += 1;

        // For diag-only annotations, we don't need to query at a specific offset
        if let Some(expected_diag) = &expected_diag
            && expected_hover.is_none() && expected_links.is_none()
            && expected_def.is_none() && expected_typedef.is_none() && expected_sig.is_none()
            && expected_refs.is_none() && expected_linked.is_none()
            && expected_comp.is_none() && expected_highlight.is_none()
            && expected_tok.is_none() && expected_hint.is_none() && expected_lens.is_none()
        {
            collect_asserted_lines(code_line_1based, &lines, &mut diag_asserted_lines);
            check_diagnostic(
                config.lua_file, i, code_line_1based,
                expected_diag, &diag_lines, &mut failures, &lines,
            );
            continue;
        }

        let offset = types::position_to_offset(&contents, (code_line_1based - 1) as u32, (col - 1) as u32);
        let location = format!("{}:{}:{}", config.lua_file, code_line_1based, col);

        // Check hover
        if let Some(expected) = &expected_hover {
            let actual = match result.hover_at(&tree, offset) {
                Some(hover) => {
                    // Trim each line to match old test-query behavior where
                    // continuation lines (e.g. "  -> boolean") were trimmed.
                    // Note: this means indentation differences in hover output
                    // are not tested — an intentional trade-off so that test
                    // annotations don't need to exactly reproduce leading spaces.
                    hover.type_str.lines()
                        .map(|l| l.trim())
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                None => "<missing>".to_string(),
            };
            // Expand \n escape sequences in the assertion and trim each line
            // to match the actual hover processing (which trims every line).
            let expected_resolved = expected.replace("\\n", "\n")
                .lines()
                .map(|l| l.trim())
                .collect::<Vec<_>>()
                .join("\n");
            // Matching rules:
            // - If the expected assertion is multi-line (contains \n): exact match.
            //   The test author deliberately wrote out the full hover, so it must match.
            // - If the actual hover is multi-line but the expectation is single-line:
            //   prefix match. Tests that assert just the opening line of a class or
            //   function hover (e.g. "(local) x: Foo {") intentionally omit fields.
            // - Both single-line: exact match. This is the critical case that catches
            //   type differences like "number" vs "number?" or "string" vs "string | table".
            let matches = if expected_resolved.contains('\n') {
                actual == expected_resolved
            } else if actual.contains('\n') {
                actual.starts_with(&expected_resolved)
            } else {
                actual == expected_resolved
            };
            if !matches {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    hover expected: {}\n    hover actual:   {}",
                    config.lua_file, i + 1, location, expected_resolved, actual
                ));
            }
        }

        // Check hover doc payload (substring match; `!` prefix = must NOT contain)
        if let Some(expected) = &expected_doc {
            let actual = match result.hover_at(&tree, offset) {
                Some(hover) => hover.doc.unwrap_or_default().text,
                None => "<missing>".to_string(),
            };
            if let Some(negated) = expected.strip_prefix('!') {
                if actual.contains(negated) {
                    failures.push(format!(
                        "  {}:{} (queried at {})\n    doc must NOT contain: {}\n    doc actual:   {}",
                        config.lua_file, i + 1, location, negated, actual
                    ));
                }
            } else if !actual.contains(expected) {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    doc expected: {}\n    doc actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check the hover's clickable types (exact list, in order)
        if let Some(expected) = &expected_links {
            let actual = match result.hover_at(&tree, offset) {
                Some(hover) => {
                    let names: Vec<String> = result.hover_type_links(&hover.type_str)
                        .into_iter().map(|link| link.name).collect();
                    if names.is_empty() { "none".to_string() } else { names.join(", ") }
                }
                None => "<missing>".to_string(),
            };
            if actual != *expected {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    links expected: {}\n    links actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check definition
        if let Some(expected) = &expected_def {
            let actual = match result.definition_at(&tree, offset) {
                Some(DefinitionResult::Local(range)) => {
                    let start = numbers.from_offset(u32::from(range.start()) as usize);
                    format!("local {}:{}", start.0.0 + 1, start.1 + 1)
                }
                Some(DefinitionResult::External(loc)) => {
                    format!("external {}", loc.path.display())
                }
                None => "None".to_string(),
            };
            let matches = match expected.as_str() {
                "local" => actual.starts_with("local"),
                "external" => actual.starts_with("external"),
                "None" => actual == "None",
                other if other.starts_with("external ") => actual.starts_with(other),
                other if other.starts_with("local ") => actual.starts_with(other),
                other => actual == other,
            };
            if !matches {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    def expected: {}\n    def actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check definition count (multi-result go-to-definition). Value is the
        // expected number of distinct definition sites returned by definitions_at.
        if let Some(expected) = &expected_defs {
            let defs = result.definitions_at(&tree, offset);
            let actual = defs.len();
            let expected_n: usize = expected.trim().parse().unwrap_or_else(|_| {
                panic!("defs: expects a number, got {expected:?}")
            });
            if actual != expected_n {
                let detail: Vec<String> = defs.iter().map(|d| match d {
                    DefinitionResult::Local(range) => {
                        let start = numbers.from_offset(u32::from(range.start()) as usize);
                        format!("local {}:{}", start.0.0 + 1, start.1 + 1)
                    }
                    DefinitionResult::External(loc) => format!("external {}", loc.path.display()),
                }).collect();
                failures.push(format!(
                    "  {}:{} (queried at {})\n    defs expected: {}\n    defs actual:   {} [{}]",
                    config.lua_file, i + 1, location, expected_n, actual, detail.join(", ")
                ));
            }
        }

        // Check type definition
        if let Some(expected) = &expected_typedef {
            let actual = match result.type_definition_at(&tree, offset) {
                Some(DefinitionResult::Local(range)) => {
                    let start = numbers.from_offset(u32::from(range.start()) as usize);
                    format!("local {}:{}", start.0.0 + 1, start.1 + 1)
                }
                Some(DefinitionResult::External(loc)) => {
                    format!("external {}", loc.path.display())
                }
                None => "None".to_string(),
            };
            let matches = match expected.as_str() {
                "local" => actual.starts_with("local"),
                "external" => actual.starts_with("external"),
                "None" => actual == "None",
                other if other.starts_with("external ") => actual.starts_with(other),
                other if other.starts_with("local ") => actual.starts_with(other),
                other => actual == other,
            };
            if !matches {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    typedef expected: {}\n    typedef actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check type-definition count (multi-result go-to-type-definition).
        if let Some(expected) = &expected_typedefs {
            let actual = result.type_definitions_at(&tree, offset).len();
            let expected_n: usize = expected.trim().parse().unwrap_or_else(|_| {
                panic!("typedefs: expects a number, got {expected:?}")
            });
            if actual != expected_n {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    typedefs expected: {}\n    typedefs actual:   {}",
                    config.lua_file, i + 1, location, expected_n, actual
                ));
            }
        }

        // Check signature
        if let Some(expected) = &expected_sig {
            match result.signature_help_at(&tree, offset) {
                Some(sig) => {
                    let active_idx = sig.active_signature.unwrap_or(0) as usize;
                    if let Some(s) = sig.signatures.get(active_idx) {
                        let label = &s.label;
                        if label != expected.as_str() && !label.starts_with(expected.as_str()) {
                            failures.push(format!(
                                "  {}:{} (queried at {})\n    sig expected: {}\n    sig actual:   {}",
                                config.lua_file, i + 1, location, expected, label
                            ));
                        }
                    } else {
                        failures.push(format!(
                            "  {}:{} (queried at {})\n    sig expected: {}\n    sig actual:   <no active signature>",
                            config.lua_file, i + 1, location, expected
                        ));
                    }
                }
                None => {
                    failures.push(format!(
                        "  {}:{} (queried at {})\n    sig expected: {}\n    sig actual:   <none>",
                        config.lua_file, i + 1, location, expected
                    ));
                }
            }
        }

        // Check diagnostic (if combined with other fields)
        if let Some(expected) = &expected_diag {
            collect_asserted_lines(code_line_1based, &lines, &mut diag_asserted_lines);
            check_diagnostic(
                config.lua_file, i, code_line_1based,
                expected, &diag_lines, &mut failures, &lines,
            );
        }

        // Check references
        if let Some(expected) = &expected_refs {
            let actual = match result.references_at(&tree, offset, true) {
                Some(locations) => {
                    let mut ref_strs: Vec<String> = locations.iter().map(|r| {
                        let start = numbers.from_offset(u32::from(r.start()) as usize);
                        format!("{}:{}", start.0.0 + 1, start.1 + 1)
                    }).collect();
                    ref_strs.sort();
                    ref_strs.join(", ")
                }
                None => "None".to_string(),
            };
            let parse_refs = |s: &str| -> Vec<String> {
                let mut refs: Vec<String> = s.split(',')
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty())
                    .collect();
                refs.sort();
                refs
            };
            let expected_refs = parse_refs(expected);
            let actual_refs = parse_refs(&actual);
            if expected_refs != actual_refs {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    refs expected: {}\n    refs actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check document highlight (control-flow keyword groups + reference highlighting)
        if let Some(expected) = &expected_highlight {
            let actual = match result.document_highlights_at(&tree, offset) {
                Some(highlights) => {
                    let mut ref_strs: Vec<String> = highlights.iter().map(|(r, _kind)| {
                        let start = numbers.from_offset(u32::from(r.start()) as usize);
                        format!("{}:{}", start.0.0 + 1, start.1 + 1)
                    }).collect();
                    ref_strs.sort();
                    ref_strs.join(", ")
                }
                None => "None".to_string(),
            };
            let parse_refs = |s: &str| -> Vec<String> {
                let mut refs: Vec<String> = s.split(',')
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty())
                    .collect();
                refs.sort();
                refs
            };
            let expected_hl = parse_refs(expected);
            let actual_hl = parse_refs(&actual);
            if expected_hl != actual_hl {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    highlight expected: {}\n    highlight actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check linked editing ranges
        if let Some(expected) = &expected_linked {
            let actual = match result.linked_editing_ranges_at(&tree, offset) {
                Some(ranges) => {
                    let mut ref_strs: Vec<String> = ranges.iter().map(|r| {
                        let start = numbers.from_offset(u32::from(r.start()) as usize);
                        format!("{}:{}", start.0.0 + 1, start.1 + 1)
                    }).collect();
                    ref_strs.sort();
                    ref_strs.join(", ")
                }
                None => "none".to_string(),
            };
            let parse_refs = |s: &str| -> Vec<String> {
                let mut refs: Vec<String> = s.split(',')
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty())
                    .collect();
                refs.sort();
                refs
            };
            let expected_parsed = parse_refs(expected);
            let actual_parsed = parse_refs(&actual);
            if expected_parsed != actual_parsed {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    linked expected: {}\n    linked actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check semantic token classification
        if let Some(expected) = &expected_tok {
            let offset_u32 = offset;
            let hit = sem_tokens.iter().find(|t| {
                offset_u32 >= t.start && offset_u32 < t.start + t.length
            });
            let actual = match hit {
                Some(t) => format_sem_token(t.token_type, t.modifiers),
                None => "none".to_string(),
            };
            let expected_norm = normalize_tok(expected);
            let actual_norm = normalize_tok(&actual);
            if expected_norm != actual_norm {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    tok expected: {}\n    tok actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check inlay hint
        if let Some(expected) = &expected_hint {
            let hit = inlay_hints.iter().find(|h| h.position == offset);
            let actual = match hit {
                Some(h) => h.label.clone(),
                None => "none".to_string(),
            };
            if actual.trim() != expected.trim() {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    hint expected: {}\n    hint actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check code lens
        if let Some(expected) = &expected_lens {
            let code_line_start = types::position_to_offset(&contents, (code_line_1based - 1) as u32, 0);
            let code_line_end = types::position_to_offset(&contents, code_line_1based as u32, 0);

            // Check "N usages" targets (function name matching)
            let target_hit = code_lens_targets.iter().find(|t| {
                t.def_start >= code_line_start && t.def_start < code_line_end
            });

            // Check "N implementations" / "overrides" lenses
            let impl_hits: Vec<String> = code_lenses.iter()
                .filter(|l| l.range_start <= code_line_start && code_line_start < l.range_end)
                .map(|l| match &l.kind {
                    CodeLensKind::Implementations { count, .. } => {
                        if *count == 1 { "1 implementation".to_string() }
                        else { format!("{} implementations", count) }
                    }
                    CodeLensKind::Overrides { parent_class, .. } => {
                        format!("overrides {}", parent_class)
                    }
                })
                .collect();

            let mut all_hits: Vec<String> = Vec::new();
            if let Some(t) = target_hit {
                all_hits.push(t.name.clone());
            }
            all_hits.extend(impl_hits);
            let actual = if all_hits.is_empty() {
                "none".to_string()
            } else {
                all_hits.join(", ")
            };
            if actual.trim() != expected.trim() {
                failures.push(format!(
                    "  {}:{} (queried at {})\n    lens expected: {}\n    lens actual:   {}",
                    config.lua_file, i + 1, location, expected, actual
                ));
            }
        }

        // Check completions
        if let Some(expected) = &expected_comp {
            if *expected == "none" {
                if let Some(completions) = result.completions_at(&tree, offset, &contents, Snippets::Disabled, CallSnippets::Disabled)
                    && !completions.is_empty() {
                        let actual_items: Vec<&str> = completions.iter()
                            .take(10)
                            .map(|c| c.label.as_str())
                            .collect();
                        failures.push(format!(
                            "  {}:{} (queried at {})\n    comp expected: none\n    comp actual:   {}",
                            config.lua_file, i + 1, location,
                            actual_items.join(", ")
                        ));
                    }
            } else {
                match result.completions_at(&tree, offset, &contents, Snippets::Disabled, CallSnippets::Disabled) {
                    Some(completions) => {
                        let mut actual_items: Vec<&str> = completions.iter()
                            .take(50)
                            .map(|c| c.label.as_str())
                            .filter(|s| *s != "...")
                            .collect();
                        actual_items.sort_unstable();
                        let mut expected_items: Vec<&str> = expected.split(',')
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .collect();
                        expected_items.sort_unstable();
                        if actual_items != expected_items {
                            failures.push(format!(
                                "  {}:{} (queried at {})\n    comp expected: {}\n    comp actual:   {}",
                                config.lua_file, i + 1, location, expected,
                                actual_items.join(", ")
                            ));
                        }
                    }
                    None => {
                        failures.push(format!(
                            "  {}:{} (queried at {})\n    comp expected: {}\n    comp actual:   <none>",
                            config.lua_file, i + 1, location, expected
                        ));
                    }
                }
            }
        }
    }

    // Fail on any diagnostic not covered by a `diag:` assertion (syntax errors
    // are still exempted — they are structural parse failures whose codes are
    // free-form messages that can't be suppressed via `---@diagnostic disable`).
    for (line, code, msg, is_syntax_error) in &diag_lines {
        if !is_syntax_error && !diag_asserted_lines.contains(line) {
            failures.push(format!(
                "  {}:{}\n    unasserted diagnostic: {} ({})\n    add `-- ^ diag: {}` or suppress with `---@diagnostic disable: {}`",
                config.lua_file, line, code, msg, code, code
            ));
        }
    }

    if !failures.is_empty() {
        panic!(
            "\n{} test(s) failed out of {} in {} ({:?}):\n{}",
            failures.len(), test_count, config.lua_file, globals, failures.join("\n")
        );
    }

    assert!(test_count > 0, "No test annotations found in {}", config.lua_file);
    eprintln!("  {} ({:?}) passed {} annotation tests", config.lua_file, globals, test_count);
}

/// Format a semantic token (type_index, modifiers_bitset) back into its legend names.
fn format_sem_token(type_index: u32, modifiers: u32) -> String {
    use wowlua_ls::analysis::semantic_tokens::{SEMANTIC_TOKEN_MODIFIERS, SEMANTIC_TOKEN_TYPES};
    let type_name = SEMANTIC_TOKEN_TYPES
        .get(type_index as usize)
        .copied()
        .unwrap_or("<unknown>");
    let mut parts: Vec<&str> = vec![type_name];
    for (bit, name) in SEMANTIC_TOKEN_MODIFIERS.iter().enumerate() {
        if modifiers & (1u32 << bit) != 0 {
            parts.push(name);
        }
    }
    parts.join(" ")
}

/// Sort whitespace-separated tokens so "function defaultLibrary" matches "defaultLibrary function".
fn normalize_tok(s: &str) -> Vec<String> {
    let mut parts: Vec<String> = s.split_whitespace().map(|t| t.to_string()).collect();
    parts.sort();
    parts
}

/// Known field prefixes used in test annotations.
/// Keep in sync with the `extract_field` call sites above and the annotation
/// format documented in CLAUDE.md ("Supported fields: hover:, def:, …").
const FIELD_PREFIXES: &[&str] = &[
    "hover:", "doc:", "links:", "def:", "defs:", "typedef:", "typedefs:", "sig:", "diag:", "refs:",
    "linked:", "comp:", "tok:", "highlight:", "hint:", "lens:",
];

/// Extract value for a field like "hover: x: number" from an annotation string.
/// Fields are separated by double-space followed by a known field prefix.
/// Plain double-spaces inside values (e.g. `\n  ->` in multiline hovers) are
/// preserved.
fn extract_field(s: &str, prefix: &str) -> Option<String> {
    // Find positions where "  " acts as a field separator: it must be followed
    // (after optional whitespace) by a known field prefix.
    let mut split_positions: Vec<usize> = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b' ' && bytes[i + 1] == b' ' {
            let after = &s[i + 2..];
            let trimmed = after.trim_start();
            if FIELD_PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
                split_positions.push(i);
                // Skip past the separator so 3+ consecutive spaces don't
                // produce overlapping matches (which would cause start > end
                // panics when building segments).
                i += 2;
                continue;
            }
        }
        i += 1;
    }

    // Build segments from the split positions.
    let mut segments = Vec::new();
    let mut start = 0;
    for &pos in &split_positions {
        segments.push(&s[start..pos]);
        start = pos + 2; // skip the "  " separator
    }
    segments.push(&s[start..]);

    for segment in segments {
        let trimmed = segment.trim();
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some(rest.trim().to_string());
        }
    }
    None
}

/// Collect all diagnostics from in-process analysis.
/// Returns vec of (1-based line number, diagnostic code, message, is_syntax_error).
fn collect_diagnostics_inprocess(
    tree: &SyntaxTree,
    analysis: &AnalysisResult,
    suppressions: &[wowlua_ls::annotations::DiagnosticSuppression],
    numbers: &line_numbers::LinePositions,
    disabled: &HashSet<String>,
) -> Vec<(u32, String, String, bool)> {
    let mut diags = Vec::new();
    // Syntax errors are still testable via `diag:` assertions but are excluded
    // from the unasserted diagnostic check — they are structural parse failures
    // (always visible in the editor) and their codes are free-form messages that
    // can't be suppressed via `---@diagnostic disable`. Depth-limit errors come
    // from `run_diagnostics`, as `safety-limit`.
    for e in tree.errors.iter().filter(|e| e.kind == wowlua_ls::syntax::tree::ParseErrorKind::Syntax) {
        let start = numbers.from_offset(e.start as usize);
        let start_line = start.0.0;
        if !lsp::diagnostics::is_suppressed("syntax", start_line, suppressions) {
            diags.push((start_line + 1, e.message.clone(), e.message.clone(), true));
        }
    }
    for d in analysis.run_diagnostics(tree) {
        if disabled.contains(d.code) { continue; }
        let start = numbers.from_offset(d.start);
        let start_line = start.0.0;
        if !lsp::diagnostics::is_suppressed(d.code, start_line, suppressions) {
            diags.push((start_line + 1, d.code.to_string(), d.message.clone(), false));
        }
    }
    diags
}

/// Collect all lines associated with a code line: the code line itself, any
/// `---@` annotation lines immediately above, and any `--[[` block-comment
/// annotation lines immediately below (e.g. `--[[@cast ...]]`).
fn associated_lines(code_line_1based: usize, source_lines: &[&str]) -> Vec<u32> {
    let mut lines = vec![code_line_1based as u32];
    // Walk upward through ---@ annotation lines
    let mut ln = code_line_1based;
    while ln > 1 {
        ln -= 1;
        let text = source_lines[ln - 1].trim();
        if text.starts_with("---@") || text.starts_with("--- @") {
            lines.push(ln as u32);
        } else if text.is_empty() || text.starts_with("---") {
            continue;
        } else {
            break;
        }
    }
    // Walk downward through empty lines, assertion comments, and --[[ block-comment
    // annotation lines (e.g. --[[@cast ...]]).
    let mut ln = code_line_1based;
    while ln < source_lines.len() {
        ln += 1;
        let text = source_lines[ln - 1].trim();
        if text.starts_with("--[[") {
            lines.push(ln as u32);
        } else if text.is_empty() {
            continue;
        } else if text.starts_with("--") && text[2..].trim_start().starts_with('^') {
            // Skip assertion comment lines (-- ^ ...)
            continue;
        } else {
            break;
        }
    }
    lines
}

/// Record all lines covered by a `diag:` assertion at `code_line_1based`
/// into the exhaustive-check set.
fn collect_asserted_lines(code_line_1based: usize, source_lines: &[&str], set: &mut HashSet<u32>) {
    for line in associated_lines(code_line_1based, source_lines) {
        set.insert(line);
    }
}

/// Check a diag: annotation against collected diagnostics.
/// Also checks annotation lines (---@) immediately above the code line,
/// since diagnostics may appear on the annotation rather than the code.
///
/// Supports optional message substring matching: `diag: type-mismatch ~missing field`
/// checks that the code is `type-mismatch` AND the message contains `missing field`.
fn check_diagnostic(
    lua_file: &str,
    annotation_line: usize,
    code_line_1based: usize,
    expected: &str,
    diag_lines: &[(u32, String, String, bool)],
    failures: &mut Vec<String>,
    source_lines: &[&str],
) {
    let check_lines = associated_lines(code_line_1based, source_lines);
    let diags_on_line: Vec<(&str, &str)> = diag_lines.iter()
        .filter(|(l, _, _, _)| check_lines.contains(l))
        .map(|(_, code, msg, _)| (code.as_str(), msg.as_str()))
        .collect();
    let codes_on_line: Vec<&str> = diags_on_line.iter().map(|(c, _)| *c).collect();

    // Parse expected: "code ~message_substring" or just "code"
    let (expected_code, expected_msg) = if let Some(idx) = expected.find(" ~") {
        (&expected[..idx], Some(&expected[idx + 2..]))
    } else {
        (expected, None)
    };

    if expected_code == "none" {
        if !diags_on_line.is_empty() {
            failures.push(format!(
                "  {}:{}\n    diag expected: none\n    diag actual:   {:?}",
                lua_file, annotation_line + 1, codes_on_line
            ));
        }
    } else if let Some(msg_pattern) = expected_msg {
        if let Some((_, msg)) = diags_on_line.iter().find(|(c, _)| *c == expected_code) {
            if !msg.contains(msg_pattern) {
                failures.push(format!(
                    "  {}:{}\n    diag expected message containing: {}\n    diag actual message:   {}",
                    lua_file, annotation_line + 1, msg_pattern, msg
                ));
            }
        } else {
            failures.push(format!(
                "  {}:{}\n    diag expected: {}\n    diag actual:   {:?}",
                lua_file, annotation_line + 1, expected_code,
                if codes_on_line.is_empty() { vec!["<none>"] } else { codes_on_line }
            ));
        }
    } else if !codes_on_line.contains(&expected_code) {
        failures.push(format!(
            "  {}:{}\n    diag expected: {}\n    diag actual:   {:?}",
            lua_file, annotation_line + 1, expected_code,
            if codes_on_line.is_empty() { vec!["<none>"] } else { codes_on_line }
        ));
    }
}

// ---------------------------------------------------------------------------
// Test functions
// ---------------------------------------------------------------------------

#[test]
fn type_definition() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/type-definition.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn integration_basic() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/integration.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn see_annotation() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/see.lua",
        with_stubs: true,
        scan_dir: None,
    });
    run_annotation_tests(&TestConfig {
        lua_file: "tests/see-comments-only.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn inline_link() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/inline-link.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn integration_stubs() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/integration_stubs.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn table_missing_separator() {
    // A table with a deliberately missing separator must not emit spurious
    // create-global/undefined-global on the fields after it (exhaustive
    // checking enforces the absence; the syntax error itself is exempt).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/table-missing-separator.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn wrong_arity_stubs() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/wrong-arity-stubs.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn or_polyfill() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/or-polyfill.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn stub_global_write() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/stub-global-write.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn overlay_param_reassign() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/overlay-param-reassign.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn mixin_data_params() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/mixin-data-params.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn multi_flavor_arity() {
    // A flavor-split addon defines the same namespaced function / colon method
    // with different arities in mutually-exclusive `Source_*` dirs. The merged
    // workspace keeps one definition and drops the unannotated duplicate, so
    // `call_arity` must skip arity checks for the function rather than flag the
    // other flavor's call sites (the reported Auctionator `GetInfoText` bug).
    // Negative controls assert single-definition and same-arity-duplicate
    // functions are still arity-checked.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-flavor-arity/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/multi-flavor-arity"),
    });
}

#[test]
fn framexml_missing_globals() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/framexml-missing-globals.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn framexml_templates() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/framexml-templates.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn annotations() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/annotations.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn opaque_alias() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/opaque-alias.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn case_insensitive_alias() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/case-insensitive-alias.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn case_insensitive_stub_strings() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/case-insensitive-strings.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn overloads() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/overloads.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn callback_self_open_mixin_receiver() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callback-self-mixin/main.lua",
        with_stubs: true,
        scan_dir: Some("tests/callback-self-mixin"),
    });
}

#[test]
fn array_element_supertype() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/array-element-supertype.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn list_element_inference() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/list-element-inference.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn keyed_element_inference() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/keyed-element-inference.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn call_result_writes() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/call-result-writes.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn declared_element_writes() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/declared-element-writes.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn reassigned_type_annotation() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/reassigned-type-annotation.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn declared_element_writes_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/declared-element-writes-crossfile/use.lua",
        with_stubs: true,
        scan_dir: Some("tests/declared-element-writes-crossfile"),
    });
}

#[test]
fn keyed_element_checks() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/keyed-element-checks/checks.lua",
        with_stubs: true,
        scan_dir: Some("tests/keyed-element-checks"),
    });
}

// Tables filled by `t[key] = value` read alike in the file filling them and in others.
#[test]
fn keyed_element_crossfile() {
    for lua_file in [
        "tests/keyed-element-crossfile/defs.lua",
        "tests/keyed-element-crossfile/early.lua",
        "tests/keyed-element-crossfile/reader.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/keyed-element-crossfile"),
        });
    }
}

#[test]
fn keyed_elements_agree_across_files() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["crossfile-types", "tests/keyed-element-crossfile"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run crossfile-types");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains(", 0 of which disagree"), "{report}");
}

#[test]
fn list_element_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/list-element-crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/list-element-crossfile"),
    });
}

#[test]
fn list_element_class_field_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/list-element-crossfile/holder_reader.lua",
        with_stubs: true,
        scan_dir: Some("tests/list-element-crossfile"),
    });
}

#[test]
fn list_element_declared_fields() {
    for lua_file in [
        "tests/list-element-crossfile/stack_proc.lua",
        "tests/list-element-crossfile/stack_reader.lua",
        "tests/list-element-crossfile/authored_user.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/list-element-crossfile"),
        });
    }
}

#[test]
fn list_element_class_field() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/list-element-crossfile/holder.lua",
        with_stubs: true,
        scan_dir: Some("tests/list-element-crossfile"),
    });
}

#[test]
fn list_element_namespace_fields() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/list-element-crossfile/ns_lists.lua",
        with_stubs: true,
        scan_dir: Some("tests/list-element-crossfile"),
    });
}

// Lists built on the addon namespace, a global table, or a `@class`'s static field
// read their elements in other files; another file adding to one isn't checked
// against the elements the building file stores.
#[test]
fn list_element_namespace_crossfile() {
    for lua_file in [
        "tests/namespace-lists/reader.lua",
        "tests/namespace-lists/clear.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/namespace-lists"),
        });
    }
}

#[test]
fn list_element_namespace_fields_crossfile() {
    for lua_file in [
        "tests/list-element-crossfile/ns_lists_reader.lua",
        "tests/list-element-crossfile/holder_counts.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/list-element-crossfile"),
        });
    }
}

// Two addon roots building a same-named namespace list: each addon's files read
// only its own elements.
#[test]
fn list_element_multi_addon() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-lists/AddonA/read.lua",
        with_stubs: true,
        scan_dir: Some("tests/multi-addon-lists"),
    });
}

#[test]
fn list_element_ace_addon_fields() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace-addon-lists/addon.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace-addon-lists"),
    });
}

#[test]
fn ace_addon_variable_name_lists() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace-addon-lists/VarAddon/core.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace-addon-lists"),
    });
}

/// A workspace `PreResolvedGlobals` for `dir` scanned with the stub declarations,
/// which the annotation harness's scan leaves out (so it knows the stubs'
/// `@defclass` factories), and the project configs the scan loaded.
fn scan_with_stub_decls(dir: &std::path::Path) -> (Arc<PreResolvedGlobals>, Arc<ProjectConfigs>) {
    let stubs = lsp::load_precomputed_stubs().expect("precomputed stubs");
    let mut project_configs = ProjectConfigs::default();
    let scan = lsp::scan_workspace_with_stubs(
        &[dir.to_path_buf()], &mut project_configs, &stubs.scan_index,
        STUB_GLOBALS.creates_global_specs(),
    );
    let mut sa = scan.aliases;
    wowlua_ls::annotations::register_event_type_aliases(&mut sa, &scan.events);
    let mut pg = PreResolvedGlobals::build_on_stubs(
        &STUB_GLOBALS, &scan.globals, &scan.classes, &sa, false, &scan.addon_ns_class_files, &scan.callable_classes,
    );
    pg.merge_events(&scan.events);
    let configs = Arc::new(project_configs);
    pg.set_project_configs(Arc::clone(&configs));
    (Arc::new(pg), configs)
}

/// The hovers of `locals` in `path`, and its `type-mismatch` / `undefined-field`
/// warnings, analyzed against `pg`.
fn scan_hovers_and_warnings(
    pg: &Arc<PreResolvedGlobals>,
    configs: &ProjectConfigs,
    path: &std::path::Path,
    locals: &[&str],
) -> (Vec<String>, Vec<String>) {
    let text = std::fs::read_to_string(path).unwrap();
    let tree = wowlua_ls::syntax::parser::parse(&text);
    let config = AnalysisConfig { addon_folder_name: configs.addon_name_for(path), ..AnalysisConfig::default() };
    let mut a = Analysis::new_with_tree(&tree, Arc::clone(pg), config);
    a.resolve_types();
    let result = a.into_result();
    let hovers = locals.iter().map(|local| {
        let offset = (text.find(&format!("local {local} ")).unwrap() + "local ".len()) as u32;
        result.hover_at(&tree, offset).expect("hover on the local").type_str
    }).collect();
    let warnings = result.run_diagnostics(&tree).into_iter()
        .filter(|d| matches!(d.code, "type-mismatch" | "undefined-field"))
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    (hovers, warnings)
}

#[test]
fn ace_addon_scan_classes() {
    // A `NewAddon` addon's class comes from the workspace scan, which only knows
    // the `@defclass` factory when it scans with the stub declarations.
    let dir = std::fs::canonicalize("tests/ace-addon-lists").unwrap();
    let (pg, configs) = scan_with_stub_decls(&dir);
    let analyze = |file: &str, locals: &[&str]| scan_hovers_and_warnings(&pg, &configs, &dir.join(file), locals);

    // A global addon: its `self.items` list is typed by the file's inserts,
    // and `self.counts` by its keyed writes.
    let (hovers, _) = analyze("global_addon.lua", &["first", "count"]);
    assert!(hovers[0].starts_with("(local) first: AceGlobalItem"), "{}", hovers[0]);
    assert_eq!(hovers[1], "(local) count: number");

    // An addon named by the file's `...` is its folder's class in every file: the
    // fields its methods write are read in `module.lua` with their types, and
    // an authored field keeps its declared type.
    let (hovers, warnings) = analyze("VarAddon/module.lua", &["tracked", "label"]);
    assert!(hovers[0].starts_with("(local) tracked: VarListItem"), "{}", hovers[0]);
    assert_eq!(hovers[1], "(local) label: string");
    assert!(warnings.is_empty(), "{warnings:?}");
    let (_, warnings) = analyze("VarAddon/core.lua", &[]);
    assert!(warnings.is_empty(), "{warnings:?}");

    // Without a known addon, `NewAddon(addonName, "AceEvent-3.0")` creates no
    // class: the library name after the addon's isn't its class.
    let (_, warnings) = analyze("variable_name.lua", &[]);
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn ace_addon_constructor_entry() {
    // A class's constructor entry holding `NewAddon(...)` named by the addon's
    // `...` is that addon class in every file, its `@defclass` parents and mixins
    // included, and so are the modules it names through a local.
    let dir = std::fs::canonicalize("tests/value-fields-crossfile/HubAddon").unwrap();
    let (pg, configs) = scan_with_stub_decls(&dir);
    let analyze = |file: &str, locals: &[&str]| scan_hovers_and_warnings(&pg, &configs, &dir.join(file), locals);

    let (hovers, warnings) = analyze("Main.lua", &["addon", "widgets", "enabled"]);
    assert!(hovers[0].starts_with("(local) addon: HubAddon {"), "{}", hovers[0]);
    assert!(hovers[1].starts_with("(local) widgets: Widgets {"), "{}", hovers[1]);
    assert_eq!(hovers[2], "(local) enabled: boolean");
    assert!(warnings.is_empty(), "{warnings:?}");
    let (hovers, warnings) = analyze("HubAddon.lua", &["preset"]);
    assert!(hovers[0].starts_with("(local) preset: Widgets {"), "{}", hovers[0]);
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn ace_addon_method_fields() {
    // The fields a created class's methods write exist in other files, but not on
    // a library class a mixin name was mistaken for, and not over an ancestor's.
    let dir = std::fs::canonicalize("tests/ace-addon-scan").unwrap();
    let (pg, configs) = scan_with_stub_decls(&dir);
    let analyze = |file: &str, locals: &[&str]| scan_hovers_and_warnings(&pg, &configs, &dir.join(file), locals);

    let (_, warnings) = analyze("other_addon.lua", &[]);
    assert_eq!(warnings, ["undefined-field: undefined field 'secretList' on class 'OtherScanAddon'"]);

    let (hovers, _) = analyze("module_reader.lua", &["libs", "baseName"]);
    assert_eq!(hovers, ["(local) libs: string[]", "(local) baseName: string?"]);
}

/// A data file whose own IR has more entries than the 1,000,000 that used to
/// separate a file's local indices from the stub ones. Past that boundary its
/// later entries were read as unrelated stub entries: wrong hovers, then an
/// index-out-of-bounds panic analyzing the file or any file reading its exports.
#[test]
fn file_ir_larger_than_a_million_entries() {
    const ROWS: usize = 120_000;
    let tmp_root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("large_ir");
    std::fs::create_dir_all(&tmp_root).unwrap();
    let mut source = String::from("local _, ns = ...\nns.DB = {\n");
    for i in 0..ROWS {
        source.push_str(&format!("\t{{{}, 2, 3, 4, 5, 6, 7, 8}},\n", i % 1000));
    }
    // The file's last locals, so their entries are the ones furthest past the boundary.
    source.push_str(&format!("}}\nlocal last = ns.DB[{ROWS}]\nlocal lastFirst = last[1]\nprint(lastFirst)\n"));
    std::fs::write(tmp_root.join("Data.lua"), &source).unwrap();
    std::fs::write(
        tmp_root.join("Reader.lua"),
        "local _, ns = ...\nlocal row = ns.DB[5]\nlocal first = row[1]\nprint(first)\n",
    ).unwrap();

    let (pg, configs) = scan_with_stub_decls(&tmp_root);
    let analyze = |file: &str| {
        let path = tmp_root.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        let tree = wowlua_ls::syntax::parser::parse(&text);
        let config = AnalysisConfig { addon_folder_name: configs.addon_name_for(&path), ..AnalysisConfig::default() };
        let mut a = Analysis::new_with_tree(&tree, Arc::clone(&pg), config);
        a.resolve_types();
        let result = a.into_result();
        (text, tree, result)
    };
    let hovers = |(text, tree, result): &(String, SyntaxTree, AnalysisResult), locals: &[&str]| -> Vec<String> {
        locals.iter().map(|local| {
            let offset = (text.find(&format!("local {local} ")).unwrap() + "local ".len()) as u32;
            result.hover_at(tree, offset).expect("hover on the local").type_str
        }).collect()
    };

    let data = analyze("Data.lua");
    let data_exprs = data.2.local_exprs().count();
    assert!(data_exprs > 1_000_000, "the fixture no longer outgrows the old boundary: {data_exprs} exprs");
    assert_eq!(hovers(&data, &["last", "lastFirst"]), ["(local) last: number[]", "(local) lastFirst: number"]);
    // Freed before the reader's analysis builds the file's IR a second time.
    drop(data);

    // Reading the data file's export analyzes it again, through the workspace build.
    let reader = analyze("Reader.lua");
    assert_eq!(hovers(&reader, &["row", "first"]), ["(local) row: number[]", "(local) first: number"]);
    let reader_diags: Vec<String> = reader.2.run_diagnostics(&reader.1).into_iter()
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert_eq!(reader_diags, Vec::<String>::new());
}

#[test]
fn path_accesses_key_a_field_alike_in_every_file() {
    // However a file reaches a field (the addon namespace, a local alias,
    // `self`, a class-typed parameter, a global or `_G`, a table the file
    // stores, a mixin on a frame), `path_accesses` keys its reads and writes
    // by one path: the one `crossfile-types` compares the field's types across
    // files on, and a member a class inherits by the class declaring it.
    // Receivers no other file reaches, or whose type is unknown or built in,
    // have none.
    let dir = std::fs::canonicalize("tests/crossfile-types").unwrap();
    let (pg, configs) = scan_with_stub_decls(&dir);
    let ext_paths = wowlua_ls::analysis::queries::ext_table_paths(&pg);
    let mut keys: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = Default::default();
    let mut displays: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = Default::default();
    for file in ["settings.lua", "reader.lua"] {
        let path = dir.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        let tree = wowlua_ls::syntax::parser::parse(&text);
        let config = AnalysisConfig { addon_folder_name: configs.addon_name_for(&path), ..AnalysisConfig::default() };
        let mut a = Analysis::new_with_tree(&tree, Arc::clone(&pg), config);
        a.resolve_types();
        let mut result = a.into_result();
        result.adopt_write_root_versions();
        for access in result.path_accesses(&tree, &ext_paths) {
            let name: String = text[access.offset as usize..].chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let key = match access.path {
                Ok(path) => path.to_string(),
                Err(kind) => format!("{kind:?}"),
            };
            displays.entry(name.clone()).or_default().insert(access.display);
            keys.entry(name).or_default().insert(if access.write { format!("{key} (write)") } else { key });
        }
    }
    let expect = |name: &str, want: &[&str]| {
        let got: Vec<&str> = keys[name].iter().map(String::as_str).collect();
        assert_eq!(got, want, "accesses of `{name}`");
    };
    expect("Settings", &["<ns>.Settings", "<ns>.Settings (write)"]);
    expect("threshold", &["<ns>.Settings.threshold", "<ns>.Settings.threshold (write)"]);
    expect("GetThreshold", &["<ns>.Settings.GetThreshold", "<ns>.Settings.GetThreshold (write)"]);
    expect("Reset", &["<ns>.Settings.Reset", "<ns>.Settings.Reset (write)"]);
    expect("entries", &["Ledger.entries"]);
    expect("Count", &["Ledger.Count (write)"]);
    expect("label", &["<ns>.items[].label", "<ns>.items[].label (write)"]);
    expect("FixtureAddonDB", &["FixtureAddonDB", "FixtureAddonDB (write)"]);
    expect("scale", &["FixtureAddonDB.profile.scale", "FixtureAddonDB.profile.scale (write)"]);
    expect("size", &["FileLocal", "FileLocal (write)"]);
    expect("anything", &["Untyped"]);
    expect("Show", &["BuiltIn"]);
    expect("After", &["BuiltIn"]);
    // Members found on a mixin applied to a built-in instance, read or written.
    expect("Refresh", &["FixtureMixin.Refresh", "FixtureMixin.Refresh (write)"]);
    expect("count", &["FixtureMixin.count", "FixtureMixin.count (write)"]);
    // `_G.FixtureFlags` is the global, showing the global's type.
    expect("FixtureFlags", &["FixtureFlags", "FixtureFlags (write)"]);
    expect("verbose", &["FixtureFlags.verbose", "FixtureFlags.verbose (write)"]);
    assert_eq!(displays["FixtureFlags"].iter().collect::<Vec<_>>(), ["{…}"]);
    // Inherited members through a `FixturePanel : FixtureBase` parameter.
    expect("Reload", &["FixtureBase.Reload", "FixtureBase.Reload (write)"]);
    expect("reloaded", &["FixtureBase.reloaded", "FixtureBase.reloaded (write)"]);
    // A map's entries, declared on the field (`---@type table<K, V>`), show its
    // element type where its constructor writes them and where they are read.
    expect("Slots", &["<ns>.Slots", "<ns>.Slots (write)"]);
    assert_eq!(displays["Slots"].iter().collect::<Vec<_>>(), ["table<string, FixtureSlot>"]);
    expect("first", &["<ns>.Slots.first", "<ns>.Slots.first (write)"]);
    assert_eq!(displays["first"].iter().collect::<Vec<_>>(), ["\"left\" | \"right\""]);
}

#[test]
fn deep_inheritance() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deep-inheritance.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn signature_help() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/signature-help.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn libsharedmedia_types() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/libsharedmedia-types.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn pcall_sibling_narrow() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/pcall-sibling-narrow.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn diagnostics() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/diagnostics/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn invalid_op() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/diagnostics/invalid_op.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn nil_table_key() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/diagnostics/nil_table_key.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn fun_param_bivariance() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/diagnostics/fun_param_bivariance.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn generics() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/generics.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn generics_projections() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/generics-projections.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn generics_projections_e2e() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/generics-projections-e2e.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn later_value_fields() {
    // Fields written past an assignment's last expression (`t.a, t.b = f()`), in the
    // file writing them and in another.
    for lua_file in ["defs.lua", "user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file: &format!("tests/later-value-fields/{lua_file}"),
            with_stubs: true,
            scan_dir: Some("tests/later-value-fields"),
        });
    }
}

/// A field write means the same whether the build knows the variable's class (`---@type`)
/// or only the fixpoint does (a call's result), so one body of writes is run as each.
#[test]
fn field_writes() {
    let files = ["typed.lua", "called.lua", "typed_own.lua", "called_own.lua"].map(|f| format!("tests/field-writes/{f}"));
    let bodies = files.each_ref().map(|f| {
        let text = std::fs::read_to_string(f).unwrap();
        text.split_once("-- ───").unwrap_or_else(|| panic!("{f} has no line above its writes")).1.to_string()
    });
    for (file, body) in files.iter().zip(&bodies) {
        assert_eq!(body, &bodies[0], "{file} makes other writes than {}", files[0]);
        run_annotation_tests(&TestConfig { lua_file: file, with_stubs: true, scan_dir: Some("tests/field-writes") });
    }
}

/// A `---@type` declares the field on the table itself, and a function is one value of
/// the field on a value of a class.
#[test]
fn field_write_casts_and_functions() {
    for lua_file in ["tests/field-writes/casts.lua", "tests/field-writes/functions.lua"] {
        run_annotation_tests(&TestConfig { lua_file, with_stubs: true, scan_dir: Some("tests/field-writes") });
    }
}

#[test]
fn field_write_injection() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/field-writes/inject.lua",
        with_stubs: true,
        scan_dir: Some("tests/field-writes"),
    });
}

#[test]
fn inherited_field_write() {
    // A write through a class to a field its parent class declares keeps the declared
    // type, in the classes' file and in another.
    for lua_file in ["defs.lua", "user.lua", "cast.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file: &format!("tests/inherited-field-write/{lua_file}"),
            with_stubs: true,
            scan_dir: Some("tests/inherited-field-write"),
        });
    }
}

#[test]
fn projected_calls() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/projected-calls.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn event_register_by_name() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/event-register-by-name/handler.lua",
        with_stubs: false,
        scan_dir: Some("tests/event-register-by-name"),
    });
}

#[test]
fn call_func_generics() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/call-func-generics.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn deep_annotation_type() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deep-annotation-type.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn requires_misuse() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/requires-misuse.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn keyof_indexed_access() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/keyof-indexed-access.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn keyof_variadic_crossfile() {
    for lua_file in ["tests/keyof-variadic/defs.lua", "tests/keyof-variadic/user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/keyof-variadic"),
        });
    }
}

// A `T[K]` whose `T` nothing binds is `any` inside what a call returns, and stays open
// where the calling generic function or class has yet to bind it.
#[test]
fn unbound_indexed_access() {
    for lua_file in ["tests/unbound-indexed-access/defs.lua", "tests/unbound-indexed-access/user.lua", "tests/unbound-indexed-access/tables.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/unbound-indexed-access"),
        });
    }
}

// `Table<U>` given a `Table<Row>` binds `U` to `Row`, in every type argument position
// and through inheritance; `self<T & U>` joins row types, whose fields are all keys.
#[test]
fn generic_class_argument() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/generic-class-argument/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/generic-class-argument"),
    });
    run_annotation_tests(&TestConfig {
        lua_file: "tests/generic-class-argument/local.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn document_highlight() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/document-highlight.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn redundant_logical() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/redundant-logical/redundant-logical.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn redundant_condition() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/redundant-condition/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn redundant_condition_type_guard() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/redundant-condition-type-guard/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn redundant_condition_flavor() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/redundant-condition-flavor/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn redundant_condition_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/redundant-condition-crossfile/test.lua",
        with_stubs: false,
        scan_dir: Some("tests/redundant-condition-crossfile"),
    });
}

#[test]
fn references() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/references.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn references_globals() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/references-globals.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn linked_editing_ranges() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/linked-editing.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

/// Exercises the cross-file find-references flow that the LSP handler runs
/// in `find_references_across_workspace`: resolve the target on one file, then
/// search a sibling file's analysis (built from the same `PreResolvedGlobals`).
/// Also covers `include_declaration=false` cross-file filtering and the
/// `strict_shadow` rename rule that rejects bare `local X = ...` shadows.
#[test]
fn crossfile_references() {
    let defs_path = "tests/crossfile/references_defs.lua";
    let user_path = "tests/crossfile/references_user.lua";
    let shadow_path = "tests/crossfile/references_shadow.lua";
    let defs_text = std::fs::read_to_string(defs_path).unwrap();
    let user_text = std::fs::read_to_string(user_path).unwrap();
    let shadow_text = std::fs::read_to_string(shadow_path).unwrap();

    // Build pre_globals for the scan_dir, matching run_annotation_tests.
    let mut project_configs = ProjectConfigs::default();
    let scan = lsp::scan_workspace(
        &[std::path::PathBuf::from("tests/crossfile")], &mut project_configs,
    );
    let (sc, sa, sg, ans, se, ws_callable) = (scan.classes, scan.aliases, scan.globals, scan.addon_ns_class_files, scan.events, scan.callable_classes);
    let mut pre_globals_val = PreResolvedGlobals::build(&sg, &sc, &sa, false, &ans, &ws_callable);
    pre_globals_val.merge_events(&se);
    let pre_globals = Arc::new(pre_globals_val);

    let analyze = |text: &str| -> (wowlua_ls::syntax::tree::SyntaxTree, AnalysisResult) {
        let tree = wowlua_ls::syntax::parser::parse(text);
        let mut a = Analysis::new_with_tree(
            &tree, Arc::clone(&pre_globals), AnalysisConfig {
                framexml_enabled: false,
                ..AnalysisConfig::default()
            },
        );
        a.resolve_types();
        let r = a.into_result();
        (tree, r)
    };
    let (defs_tree, defs_result) = analyze(&defs_text);
    let (user_tree, user_result) = analyze(&user_text);
    let (shadow_tree, shadow_result) = analyze(&shadow_text);

    let collect = |target: &wowlua_ls::analysis::queries::ReferenceTarget,
                   include_declaration: bool,
                   strict_shadow: bool|
     -> Vec<(String, u32, u32)> {
        let mut out = Vec::new();
        for (label, tree, text, result) in [
            ("defs", &defs_tree, defs_text.as_str(), &defs_result),
            ("user", &user_tree, user_text.as_str(), &user_result),
            ("shadow", &shadow_tree, shadow_text.as_str(), &shadow_result),
        ] {
            let refs = result.references_for_target(tree, target, include_declaration, strict_shadow);
            let numbers = line_numbers::LinePositions::from(text);
            for r in refs {
                let start = numbers.from_offset(u32::from(r.start()) as usize);
                out.push((label.to_string(), start.0.0 + 1, (start.1 as u32) + 1));
            }
        }
        out.sort();
        out
    };
    let find_refs = |target| collect(target, true, false);

    // Click on `GlobalRefFn` at a CALL site in user (line 3 col 11 — the `G`). Here
    // the reference is a pure consumer, so the target is cross-file directly.
    let user_offset = types::position_to_offset(&user_text, 2, 10);
    let target = user_result.reference_target_at(&user_tree, user_offset)
        .expect("expected a reference target at GlobalRefFn call");
    assert!(target.is_cross_file(), "GlobalRefFn at call site should be cross-file");
    let refs = find_refs(&target);
    assert!(refs.contains(&("defs".into(), 11, 10)), "missing defs def: {:?}", refs);
    assert!(refs.contains(&("user".into(), 3, 11)), "missing user call 1: {:?}", refs);
    assert!(refs.contains(&("user".into(), 4, 11)), "missing user call 2: {:?}", refs);
    // Permissive find-refs *includes* the shadowing local in references_shadow.lua
    // so the user can see the name collision. Rename will drop it (tested below).
    assert!(refs.iter().any(|(f, _, _)| f == "shadow"), "find-refs should include shadow file: {:?}", refs);

    // `include_declaration=false` on the same target should strip the def-site name
    // token in defs (col 10 of line 11) while keeping call sites.
    let refs = collect(&target, false, false);
    assert!(!refs.contains(&("defs".into(), 11, 10)), "def should be filtered when include_declaration=false: {:?}", refs);
    assert!(refs.contains(&("user".into(), 3, 11)), "call sites must remain: {:?}", refs);

    // `strict_shadow=true` (rename path) rejects the bare `local GlobalRefFn = 5` in
    // references_shadow.lua — we must not rewrite an unrelated file-local binding.
    let refs = collect(&target, true, true);
    assert!(!refs.iter().any(|(f, _, _)| f == "shadow"),
        "strict_shadow should reject bare `local GlobalRefFn` in shadow file: {:?}", refs);
    // Defs-file def is still reachable under strict_shadow because `function X() end`
    // isn't a `local` declaration.
    assert!(refs.contains(&("defs".into(), 11, 10)), "strict_shadow must still hit defs def: {:?}", refs);

    // Click on `GlobalRefFn` at the DEFINITION site in defs (line 11 col 10). The
    // target is file-local (defs owns the global), but `promote_to_cross_file` lifts
    // it to the workspace-wide symbol so consumer call sites are reachable.
    let defs_offset = types::position_to_offset(&defs_text, 10, 9);
    let target_local = defs_result.reference_target_at(&defs_tree, defs_offset)
        .expect("expected a reference target at GlobalRefFn definition");
    let xfile = defs_result.promote_to_cross_file(&target_local)
        .expect("definition site of a global should promote to cross-file");
    let refs = find_refs(&xfile);
    assert!(refs.contains(&("user".into(), 3, 11)), "promoted target missed user call 1: {:?}", refs);
    assert!(refs.contains(&("user".into(), 4, 11)), "promoted target missed user call 2: {:?}", refs);

    // Click on `Greet` in defs (line 7 col 24 — the `G` of `Greet`). This is a field
    // on `RefCrossClass`, which is workspace-registered via @class — cross-file.
    let greet_offset = types::position_to_offset(&defs_text, 6, 23);
    let target = defs_result.reference_target_at(&defs_tree, greet_offset)
        .expect("expected a reference target at Greet definition");
    // Greet on a local-@class table may or may not be cross-file at the def site;
    // normalize via promote_to_cross_file and search with the result either way.
    let search_target = if target.is_cross_file() {
        target.clone()
    } else {
        defs_result.promote_to_cross_file(&target)
            .unwrap_or_else(|| panic!("failed to promote Greet to cross-file"))
    };
    let refs = find_refs(&search_target);
    assert!(refs.contains(&("user".into(), 10, 15)), "missing user Greet call: {:?}", refs);

    // Click on `name` in user at line 11 col 15 (the `n` of `obj.name`). The field is
    // declared on the @class in defs and should cross-file back to the declaration.
    let name_use_offset = types::position_to_offset(&user_text, 10, 14);
    let target = user_result.reference_target_at(&user_tree, name_use_offset)
        .expect("expected a reference target at obj.name");
    assert!(target.is_cross_file(), "name (field on @class RefCrossClass) should be cross-file");
    let refs = find_refs(&target);
    assert!(refs.contains(&("user".into(), 11, 15)), "missing user name use: {:?}", refs);
    // The `self.name` access inside `RefCrossClass:Greet()` in defs (line 8 col 26)
    // must be reached cross-file — locks in the field-arm shadow-acceptance that
    // promotes a local @class table to its EXT_BASE+ counterpart.
    assert!(refs.contains(&("defs".into(), 8, 26)),
        "cross-file name search should hit defs self.name access: {:?}", refs);
    // The `---@field name string` declaration in defs (line 4 col 11) is renamed
    // with the field, and a rename can start there.
    assert!(refs.contains(&("defs".into(), 4, 11)),
        "cross-file name search should hit the defs @field name: {:?}", refs);
    let field_ann_offset = types::position_to_offset(&defs_text, 3, 10);
    let (_, ann_name) = defs_result.prepare_rename_at(&defs_tree, field_ann_offset)
        .expect("@field name should be renameable");
    assert_eq!(ann_name, "name");
    let target = defs_result.reference_target_at(&defs_tree, field_ann_offset)
        .expect("expected a reference target at the @field name");
    let search_target = defs_result.promote_to_cross_file(&target)
        .expect("@field of a @class should promote to cross-file");
    assert_eq!(find_refs(&search_target), refs);
    // It's the declaration: dropped when the declaration isn't requested.
    assert!(!collect(&search_target, false, false).contains(&("defs".into(), 4, 11)));

    // Union-receiver regression: find-references on `RefUnionB:Shared` (the SECOND
    // member of the `RefUnionA|RefUnionB` union at the `u:Shared()` call site). The
    // field-chain resolver returns only the first union member (RefUnionA), so
    // without union-member matching the call site would be missed. Click the def
    // site in defs (line 30, col 20 — the `S` of `Shared`) and promote to cross-file.
    let union_def_offset = types::position_to_offset(&defs_text, 29, 19);
    let target = defs_result.reference_target_at(&defs_tree, union_def_offset)
        .expect("expected a reference target at RefUnionB:Shared definition");
    let search_target = if target.is_cross_file() {
        target.clone()
    } else {
        defs_result.promote_to_cross_file(&target)
            .unwrap_or_else(|| panic!("failed to promote RefUnionB:Shared to cross-file"))
    };
    let refs = find_refs(&search_target);
    assert!(refs.contains(&("user".into(), 18, 7)),
        "find-references on RefUnionB:Shared must reach the union-receiver call u:Shared(): {:?}", refs);
    // The def site itself is still reported.
    assert!(refs.contains(&("defs".into(), 30, 20)),
        "find-references on RefUnionB:Shared must include its definition: {:?}", refs);

    // A `@class` field defined by its constructor key (`{ label = "x" }`, line 37
    // col 24) is renameable there, and both ends reach each other cross-file.
    let key_offset = types::position_to_offset(&defs_text, 36, 23);
    let (_, key_name) = defs_result.prepare_rename_at(&defs_tree, key_offset)
        .expect("constructor key should be renameable");
    assert_eq!(key_name, "label");
    let target = defs_result.reference_target_at(&defs_tree, key_offset)
        .expect("expected a reference target at the constructor key");
    let search_target = defs_result.promote_to_cross_file(&target)
        .expect("constructor key of a @class should promote to cross-file");
    let expected = vec![("defs".to_string(), 37, 24), ("user".to_string(), 24, 19)];
    assert_eq!(find_refs(&search_target), expected);
    let use_offset = types::position_to_offset(&user_text, 23, 18);
    let target = user_result.reference_target_at(&user_tree, use_offset)
        .expect("expected a reference target at ctorObj.label");
    assert_eq!(find_refs(&target), expected);
}

#[test]
fn need_check_nil() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/need-check-nil/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn need_check_nil_overloads() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/need-check-nil/overloads.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn upvalue_writes() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/upvalue-writes/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn type_guard() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/type-guard.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn lateinit() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/lateinit/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

// A local copied from a field, call, parameter or other local keeps its type args.
#[test]
fn copied_type_args() {
    for lua_file in ["tests/copied-type-args/defs.lua", "tests/copied-type-args/user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/copied-type-args"),
        });
    }
}

// The type args of a generic class's value written to a field or global, or returned,
// without an annotation, read from other files.
#[test]
fn written_type_args_crossfile() {
    for lua_file in ["tests/written-type-args/defs.lua", "tests/written-type-args/second.lua", "tests/written-type-args/user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/written-type-args"),
        });
    }
}

// Functions written where a type declares one: its parameters type theirs.
#[test]
fn declared_functions() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/declared-functions/test.lua",
        with_stubs: true,
        scan_dir: Some("tests/declared-functions"),
    });
    run_annotation_tests(&TestConfig {
        lua_file: "tests/declared-functions/varargs.lua",
        with_stubs: true,
        scan_dir: Some("tests/declared-functions"),
    });
}

// The type args of a generic class inside another type (`Query<Row>[]`,
// `fun(q: Query<Row>)`, a list another file fills).
#[test]
fn nested_type_args() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/nested-type-args/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/nested-type-args"),
    });
    // The loops use the stubs' `ipairs` and `pairs`.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/nested-type-args/loops.lua",
        with_stubs: true,
        scan_dir: Some("tests/nested-type-args"),
    });
}

// The type args of a generic class behind `!` (`Query<Row>!`), read in the file
// declaring the field and from another.
#[test]
fn lateinit_type_args() {
    for lua_file in ["tests/lateinit-type-args/defs.lua", "tests/lateinit-type-args/user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/lateinit-type-args"),
        });
    }
}

#[test]
fn access_modifiers() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/access-modifiers/access-modifiers.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn namespace_privacy() {
    // A global @class namespace table may initialize and use its own private/
    // protected fields at file scope in the file that declares the class; a
    // local @type handle to that class stays strict.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/namespace-privacy/lib.lua",
        with_stubs: false,
        scan_dir: Some("tests/namespace-privacy"),
    });
}

#[test]
fn defclass_protected_completion() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/defclass-protected-completion/module.lua",
        with_stubs: false,
        scan_dir: Some("tests/defclass-protected-completion"),
    });
}

#[test]
fn semantic_tokens() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/semantic-tokens.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn crossfile_semantic_tokens() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/semantic_tokens_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn expression_deferred_field_harvest() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/expression-deferred-harvest/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/expression-deferred-harvest"),
    });
}

#[test]
fn expression_builder_module_field_refines() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/expression-deferred-harvest/builder_module_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/expression-deferred-harvest"),
    });
    run_annotation_tests(&TestConfig {
        lua_file: "tests/expression-deferred-harvest/local_read_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/expression-deferred-harvest"),
    });
}

#[test]
fn multi_definition() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-definition/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/multi-definition"),
    });
}

#[test]
fn stub_override() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/stub-override/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/stub-override"),
    });
}

#[test]
fn callback_registry_generates_events() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callback-events/defs.lua",
        with_stubs: true,
        scan_dir: Some("tests/callback-events"),
    });
}

#[test]
fn callback_registry_generates_events_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callback-events/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/callback-events"),
    });
}

#[test]
fn callback_registry_generates_events_workspace_synth() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callback-events/synth.lua",
        with_stubs: true,
        scan_dir: Some("tests/callback-events"),
    });
}

#[test]
fn returns_enum_workspace_factory() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/returns-enum/defs.lua",
        with_stubs: true,
        scan_dir: Some("tests/returns-enum"),
    });
}

#[test]
fn returns_enum_enumutil() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/returns-enum/enumutil.lua",
        with_stubs: true,
        scan_dir: Some("tests/returns-enum"),
    });
}

#[test]
fn returns_enum_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/returns-enum/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/returns-enum"),
    });
}

#[test]
fn local_call_object() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/local-call-object.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn local_call_object_crossfile() {
    // A local derived mixin exported to other files crosses with what is defined
    // through it and what it copies (the language server's build harvests the
    // namespace slot).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/local-call-object-crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/local-call-object-crossfile"),
    });
}

#[test]
fn local_call_object_defining_file() {
    // The defining file reads its own exports as other files do.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/local-call-object-crossfile/defs.lua",
        with_stubs: true,
        scan_dir: Some("tests/local-call-object-crossfile"),
    });
}

#[test]
fn callback_registry_event_validation() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callback-registry/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/callback-registry"),
    });
}

#[test]
fn keyof_self_navigation_and_validation() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/keyof/widget.lua",
        with_stubs: false,
        scan_dir: Some("tests/keyof"),
    });
}

#[test]
fn callback_registry_multi_addon_scoping() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callback-multi-addon/AddonA/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/callback-multi-addon"),
    });
}

#[test]
fn ace3_addon_inherits_instance_methods() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/addon.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace3"),
    });
}

#[test]
fn ace3_newaddon_embeds_library_varargs() {
    // scan_dir is None (per-file, full stubs in pre_globals): the harness feeds
    // the workspace scan *empty* stub globals, so a defclass factory like NewAddon
    // isn't recognized at scan time — the embedding is exercised by the per-file
    // engine (resolve-time Path A) against the real AceAddon stub. The cross-file
    // scan path is covered by scan_defclass.rs's unit tests.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/newaddon_embed.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn library_embed_narrows_target() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/library-embed/core.lua",
        with_stubs: true,
        scan_dir: Some("tests/library-embed"),
    });
}

#[test]
fn library_embed_crosses_files() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/library-embed/reader.lua",
        with_stubs: true,
        scan_dir: Some("tests/library-embed"),
    });
}

#[test]
fn ace3_register_event_handler_typing() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/events.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace3"),
    });
}

#[test]
fn ace3_string_handler_names() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/callbacks.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace3"),
    });
}

#[test]
fn ace3_module_inherits_addon_methods() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/module.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace3"),
    });
}

#[test]
fn ace3_locale_default_newlocale_non_nil() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/locale.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace3"),
    });
}

#[test]
fn ace3_db_new_threads_typed_defaults() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/db.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace3"),
    });
}

#[test]
fn acegui_widget_registration() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/acegui/widget.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn acegui_builtin_widgets() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/acegui/builtin.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn ace3_db_self_field_completion_gathers_all_members() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/self_db.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace3"),
    });
}

// Two sibling addon roots (`addon_root: true`): a `ns.db.<sub>` write in one must
// not leak into the other's `ns.db` sub-field completion (the shared combined
// sub-table is keyed only by field name), and an `@type Foo[]` field written
// `ns.x = {}` must keep its array type through per-addon table isolation.
#[test]
fn multi_addon_subfield_subtable_isolation() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-subfield/AddonA/core.lua",
        with_stubs: true,
        scan_dir: Some("tests/multi-addon-subfield"),
    });
}

#[test]
fn ace3_locale_ns_field_not_global_getlocale() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ace3/locale_ns.lua",
        with_stubs: true,
        scan_dir: Some("tests/ace3"),
    });
}

#[test]
fn coarse_scan_anonymous_callee_no_defclass_hint() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/coarse-anon-callee/main.lua",
        with_stubs: true,
        scan_dir: Some("tests/coarse-anon-callee"),
    });
}

#[test]
fn callbackhandler_field_chained_generic_call() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callbackhandler-field/callbackhandler.lua",
        with_stubs: true,
        scan_dir: Some("tests/callbackhandler-field"),
    });
}

#[test]
fn callbackhandler_field_indirect_chained_getter() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callbackhandler-field/indirect_chained_getter.lua",
        with_stubs: true,
        scan_dir: Some("tests/callbackhandler-field"),
    });
}

#[test]
fn callbackhandler_field_chained_navigation_getter() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/callbackhandler-field/chained_navigation_getter.lua",
        with_stubs: true,
        scan_dir: Some("tests/callbackhandler-field"),
    });
}

#[test]
fn crossfile_addon_table() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/file_b.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn class_field_order_crossfile() {
    // A class's hover in another file lists its fields in the order the declaring
    // file defines them, then the members this file adds, then a third file's.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-field-order/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/class-field-order"),
    });
}

#[test]
fn class_field_order_partial_class() {
    // A class declared in two files lists the first declaring file's fields
    // first, read from another file or from the second declaring file. Stub
    // build only: the cold build records one declaration per class (the last).
    for lua_file in ["tests/class-field-order/partial_user.lua", "tests/class-field-order/z_partial.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/class-field-order"),
        });
    }
}

// Class hovers over stub parents, whose listings are too long to assert whole.
// A frame of a workspace class keeps its `@field` descriptions. A field one file
// writes on a frame goes on `Frame`'s overlay, which reads of any frame class
// consult; another frame class's hover still leaves it out, as completion does.
#[test]
fn class_field_order_stub_parents() {
    let dir = std::env::current_dir().unwrap().join("tests/class-field-order");
    let (pg, configs) = scan_with_stub_decls(&dir);
    let (hovers, _) = scan_hovers_and_warnings(&pg, &configs, &dir.join("stubs_user.lua"), &["panel", "frameButton"]);
    assert!(hovers[0].contains("Collapse: fun(self: xforderpanel), -- Folds the panel."), "{}", hovers[0]);
    assert!(hovers[1].contains("frameButton: Button {"), "{}", hovers[1]);
    assert!(!hovers[1].contains("injectedThing"), "{}", hovers[1]);
}

#[test]
fn crossfile_doc_comments() {
    // A class's doc comment, its `@field` descriptions, and a function's
    // `@param`/`@return` descriptions show in hover from another file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/doc_comments_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

/// A hover's clickable types (`links:`): the classes and aliases, declared in
/// this file or another, its signature names in type position.
#[test]
fn hover_type_links() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/hover_links_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn redundant_logical_crossfile_method_override() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/redundant-logical-crossfile/method_override_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/redundant-logical-crossfile"),
    });
}

#[test]
fn crossfile_addon_table_select() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/file_c.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_infunc_field() {
    // Namespace fields assigned only from inside function bodies (single-target,
    // multi-target, deep-chain, and a complex/mixin-style value) must register
    // existence-only so cross-file reads don't false-positive as undefined-field.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/infunc_field_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_bare_local_field() {
    // A top-level `@class` field assigned a bare local that can't be typed
    // cross-file (`Util.Library = lib` where `lib = LibStub("Name-1.0")`, or a
    // plain `FieldRef` to a local) must still register existence-only (typed
    // `any`) so cross-file reads don't false-positive as undefined-field — and
    // `any`, not bare `table`, so downstream call/string uses don't trip
    // cannot-call/type-mismatch. Needs stubs for the LibStub heuristic-misfire case.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/bare_local_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_select_field_access() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/file_d.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_field() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_field_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_field_renamed() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_field_renamed_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_field_funcall() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_field_funcall_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_field_bare() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_field_bare_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_field_param() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_field_param_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_field_deep() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_field_deep_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_field_chain() {
    // The lib's own analysis types the chained field (the class field harvest),
    // which only the language server's build runs.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_field_chain_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_field_libstub_idiom() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/self-field-libstub-crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/self-field-libstub-crossfile"),
    });
}

#[test]
fn self_field_libstub_idiom_defining_file_keeps_typed_defaults() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/self-field-libstub-crossfile/lib.lua",
        with_stubs: true,
        scan_dir: Some("tests/self-field-libstub-crossfile"),
    });
}

// A method defined through a nested path under a `@class` root
// (`function Root.API.v1.Get()`) lands on that nested table — in the defining file
// and across files, on both the cold and the stub-based workspace build — instead
// of being flattened onto the class.
#[test]
fn class_deep_method_same_file() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-deep-method-crossfile/defs.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-deep-method-crossfile"),
    });
}

#[test]
fn class_deep_method_crossfile() {
    for lua_file in ["tests/class-deep-method-crossfile/user.lua", "tests/class-deep-method-crossfile/redeclare.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/class-deep-method-crossfile"),
        });
    }
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-deep-method-crossfile/ctor_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-deep-method-crossfile"),
    });
}

// Fields of the addon namespace and of plain global tables, written anywhere (in a
// function, through an alias, in two files building one table, in locale files
// sharing a global) with any value, read in another file as their files type them.
#[test]
fn slot_fields_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/slot-fields/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/slot-fields"),
    });
}

// A `---@type` on a namespace field's write in a method (`self.db = SavedDB`), which
// the scan sees only exist, types the field in the other files, also where they
// write fields through it; and another addon's file-level `for db in ...` loop
// writing through its variable makes no class `db` that field could take, nor a
// global of a loop variable it assigns (`tests/annotated-field-write`).
#[test]
fn annotated_method_field_write_crossfile() {
    for lua_file in ["tests/annotated-field-write/multi-root/Addon/user.lua", "tests/annotated-field-write/multi-root/Addon/loopvars.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/annotated-field-write/multi-root"),
        });
    }
    run_annotation_tests(&TestConfig {
        lua_file: "tests/annotated-field-write/single/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/annotated-field-write/single"),
    });
}

// A function this file writes to a field declared as one that may be unset
// (`---@field func? fun()`) leaves the declaration standing, whether the class is
// this file's or another's.
#[test]
fn optional_function_field_writes() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/optional-function-field/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
    run_annotation_tests(&TestConfig {
        lua_file: "tests/optional-function-field/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/optional-function-field"),
    });
}

// Workspace globals written in several files and functions — saved variables reset
// elsewhere, a value stored from an unannotated parameter, a map the scan sees only
// the keys of, a mixin global assigned another mixin — and tables built in functions
// or filled from other files, read alike in every file: a writer shows the other
// files' writes beside its own (also where it never reads the field), and each
// write still shows the value it writes.
#[test]
fn slot_globals_crossfile() {
    for lua_file in [
        "tests/slot-globals/reader.lua",
        "tests/slot-globals/config.lua",
        "tests/slot-globals/slash.lua",
        "tests/slot-globals/rates.lua",
        "tests/slot-globals/cache.lua",
        "tests/slot-globals/counter_write.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/slot-globals"),
        });
    }
}

// Slots written in the corpus's harder shapes, read alike in every file, the
// writers' own included: fields defaulted in place (`t.f = t.f or {}`) and
// rewritten on a global an initializer builds, a global declared by a `---@type`
// after its `nil` initializer, namespace fields an author types `table`, an addon
// namespace two files declare a class each, a library field written through a
// local bound to it in one branch, empty or a call's bare `table` there while
// other files fill it (no alias once rebound after the `if`), and such a table
// reset to `nil`.
#[test]
fn slot_writers_crossfile() {
    for lua_file in [
        "tests/slot-writers/saved_init.lua",
        "tests/slot-writers/saved_reader.lua",
        "tests/slot-writers/test_ui.lua",
        "tests/slot-writers/tables.lua",
        "tests/slot-writers/tables_reader.lua",
        "tests/slot-writers/ns_settings.lua",
        "tests/slot-writers/lib.lua",
        "tests/slot-writers/lib_pools.lua",
        "tests/slot-writers/relib_reader.lua",
        "tests/slot-writers/panel.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/slot-writers"),
        });
    }
}

// `@class` fields and the fields of plain mixin tables an XML template names, typed
// by the files writing them and read alike in every file (inversion slice 2): a
// mixin's file reading its template's `parentKey` children and other files reading
// what its methods write, two flavor files writing one mixin's fields, a class
// several files declare reading a field one of them writes, through a receiver a
// condition narrows too. The class field harvest only runs on the language
// server's build.
#[test]
fn slot_classes_crossfile() {
    for lua_file in [
        "tests/slot-classes/view.lua",
        "tests/slot-classes/derived.lua",
        "tests/slot-classes/scan_modern.lua",
        "tests/slot-classes/scan_legacy.lua",
        "tests/slot-classes/core_reader.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/slot-classes"),
        });
    }
}

// `crossfile-types` finds no path of `tests/slot-classes` whose type differs
// between the files reading and writing it.
#[test]
fn slot_classes_agree_across_files() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["crossfile-types", "tests/slot-classes"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run crossfile-types");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains(", 0 of which disagree"), "{report}");
}

// `@class` fields typed alike in the files writing and reading them where the
// writes go through something other than the class's own declaration: the
// return of a function another of the class's files defines, the class's global
// in a function body, a call field with members written through it, members
// written onto a field's value (also one a constructor entry only declares, one
// a statement initializes to nil, and through two declarations of the class), a
// value of the class another file gives, a class declared more than once in a
// file, and a local table exported to the namespace. They need the stubs'
// `CreateFrame`.
#[test]
fn class_writers_crossfile() {
    for lua_file in [
        "tests/class-writers/runner_reader.lua",
        "tests/class-writers/popup_frame.lua",
        "tests/class-writers/popup_reader.lua",
        "tests/class-writers/panel.lua",
        "tests/class-writers/panel_reader.lua",
        "tests/class-writers/peer_panel.lua",
        "tests/class-writers/peer_panel_reader.lua",
        "tests/class-writers/mod_core.lua",
        "tests/class-writers/mod_test.lua",
        "tests/class-writers/mod_reader.lua",
        "tests/class-writers/clock.lua",
        "tests/class-writers/clock_reader.lua",
        "tests/class-writers/viewer_reader.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/class-writers"),
        });
    }
}

// Fields other files write on frames a call creates by name, a mixin global an
// author declares a class of another name that an XML template names as its
// mixin, and a namespace class's field holding a frame with methods defined
// through it, read alike in every file. They need the stubs' `CreateFrame` and
// `CreateFromMixins`.
#[test]
fn slot_frames_crossfile() {
    for lua_file in [
        "tests/slot-frames/main_frame.lua",
        "tests/slot-frames/copy_frame.lua",
        "tests/slot-frames/slider_user.lua",
        "tests/slot-frames/button.lua",
        "tests/slot-frames/gear.lua",
        "tests/slot-frames/castbar_core.lua",
        "tests/slot-frames/castbar_frames.lua",
        "tests/slot-frames/castbar_hide.lua",
        "tests/slot-frames/castbar_user.lua",
        "tests/slot-frames/options_main.lua",
        "tests/slot-frames/options_user.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/slot-frames"),
        });
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["crossfile-types", "tests/slot-frames"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run crossfile-types");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains(", 0 of which disagree"), "{report}");
    // A method of the frame's declared class that a file defines through the global
    // is one definition, not one of the class and another of the global.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["dump-types", "tests/slot-frames", "--with-stubs"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run dump-types");
    let hovers = String::from_utf8_lossy(&output.stdout);
    let hover = hovers.lines().find(|l| l.starts_with("options_main.lua:2:16 ")).unwrap_or_default();
    assert_eq!(hover.matches("LoadAndShow(").count(), 1, "{hover}");
}

// Functions defined through a file-level local alias of a global table, of the addon
// namespace or of a class keep their annotations in other files (issue #70). Needs
// the stubs for the `@secret-guard` case.
#[test]
fn global_alias_methods_crossfile() {
    for lua_file in [
        "tests/global-alias-methods/other_name.lua",
        "tests/global-alias-methods/user.lua",
        "tests/global-alias-methods/value_user.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/global-alias-methods"),
        });
    }
}

// A global a call creates keeps the call's type beside the methods and fields files
// give it by name (issue #71), and the functions given it through the local holding
// it (`local f = CreateFrame("Frame", "Name")`) keep their annotations in other files.
// Needs the stubs' `CreateFrame`.
#[test]
fn call_global_methods_crossfile() {
    for lua_file in [
        "tests/call-global-methods/frame.lua",
        "tests/call-global-methods/library.lua",
        "tests/call-global-methods/extra.lua",
        "tests/call-global-methods/local_frame.lua",
        "tests/call-global-methods/user.lua",
        "tests/call-global-methods/open.lua",
        "tests/call-global-methods/open_alias.lua",
        "tests/call-global-methods/open_user.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/call-global-methods"),
        });
    }
}

// Find References and Rename reach every use of a method of a global a call creates,
// from its definition and from any use, in every file, and no same-named method of
// another such global.
#[test]
fn call_global_methods_references() {
    let dir = std::path::Path::new("tests/call-global-methods");
    let pg = fresh_workspace_globals(dir);
    let files: Vec<(&str, String, wowlua_ls::syntax::tree::SyntaxTree, AnalysisResult)> =
        ["frame.lua", "extra.lua", "local_frame.lua", "user.lua", "open.lua", "open_user.lua"].into_iter().map(|file| {
            let text = std::fs::read_to_string(dir.join(file)).unwrap();
            let tree = wowlua_ls::syntax::parser::parse(&text);
            let mut a = Analysis::new_with_tree(&tree, Arc::clone(&pg), AnalysisConfig::default());
            a.resolve_types();
            let result = a.into_result();
            (file, text, tree, result)
        }).collect();
    // Each method's uses, written with the receiver they have there.
    let methods: [(&str, &[(&str, &str)]); 5] = [
        ("Refresh", &[
            ("frame.lua", "CallFrame:Refresh("), ("extra.lua", "self:Refresh(true"), ("extra.lua", "self:Refresh(count"),
            ("user.lua", "\nCallFrame:Refresh("), ("user.lua", "CallFrameAlias:Refresh("),
        ]),
        ("Extra", &[
            ("frame.lua", "self:Extra("), ("frame.lua", "\nCallFrame:Extra("), ("extra.lua", "CallFrame:Extra("),
            ("user.lua", "CallFrame:Extra("),
        ]),
        ("Refresh", &[("local_frame.lua", "F:Refresh("), ("user.lua", "\nCallLocalFrame:Refresh(")]),
        ("Set", &[("local_frame.lua", "block:Set(n"), ("user.lua", "CallBlockOne:Set(")]),
        // One replacing the frame's own.
        ("Hide", &[("open.lua", "CallOverride:Hide(extra"), ("open.lua", "\nCallOverride:Hide("), ("open_user.lua", "\nCallOverride:Hide(")]),
    ];
    for (method, uses) in methods {
        let mut expected: Vec<(&str, u32)> = uses.iter().map(|(file, use_)| {
            let (_, text, ..) = files.iter().find(|(f, ..)| f == file).unwrap();
            let at = text.find(use_).unwrap_or_else(|| panic!("{use_:?} in {file}"));
            (*file, (at + use_.find(method).unwrap()) as u32)
        }).collect();
        expected.sort_unstable();
        for &(from, offset) in &expected {
            let (_, _, tree, result) = files.iter().find(|(f, ..)| *f == from).unwrap();
            let target = result.reference_target_at(tree, offset).expect("a reference target");
            let target = result.promote_to_cross_file(&target).unwrap_or(target);
            let mut found: Vec<(&str, u32)> = files.iter().flat_map(|(file, _, tree, result)| {
                result.references_for_target(tree, &target, true, true).into_iter().map(|r| (*file, u32::from(r.start())))
            }).collect();
            found.sort_unstable();
            assert_eq!(found, expected, "{method} from {from}:{offset}: {target:?}");
        }
    }
}

// A frame a function body creates by name, which writes a member through its
// local that another file clears: the creating file keeps reading its own writes
// (the other file's lone `nil` says nothing, as for a plain global's field), and
// the clearing file reads what the creating file writes there.
#[test]
fn slot_frame_clear_crossfile() {
    for lua_file in [
        "tests/slot-frame-clear/binding_frame.lua",
        "tests/slot-frame-clear/binding_reset.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/slot-frame-clear"),
        });
    }
}

// Entries of constructors — a `@class` instance a function builds with
// `setmetatable`, one whose metatable names the class, a global's own `@class`
// constructor and the tables it nests, an entry declaring a class, two flavor files
// building one table, a locale table filled through an alias, a record other files
// fill under run-time keys — read in other files as the file writing them types
// them. The class harvest exists in the language server's build only, and the
// entries need the stubs' `setmetatable` and `CreateFrame`.
#[test]
fn ctor_entry_slots_crossfile() {
    for lua_file in [
        "tests/slot-ctor-entries/mod_user.lua",
        "tests/slot-ctor-entries/panel_user.lua",
        "tests/slot-ctor-entries/scan_user.lua",
        "tests/slot-ctor-entries/events_user.lua",
        "tests/slot-ctor-entries/locales_user.lua",
        "tests/slot-ctor-entries/hub_user.lua",
        "tests/slot-ctor-entries/boss_user.lua",
        "tests/slot-ctor-entries/opts_store.lua",
        "tests/slot-ctor-entries/opts_user.lua",
        "tests/slot-ctor-entries/mix_user.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/slot-ctor-entries"),
        });
    }
}

// `crossfile-types` finds no path of `tests/slot-ctor-entries` or
// `tests/slot-fields` whose type differs between the files reading and writing
// it: a constructor's key shows the field as the files reading it do.
#[test]
fn ctor_entry_slots_agree_across_files() {
    for dir in ["tests/slot-ctor-entries", "tests/slot-fields"] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
            .args(["crossfile-types", dir])
            .env("RUST_LOG", "error")
            .output()
            .expect("run crossfile-types");
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(report.contains(", 0 of which disagree"), "{report}");
    }
}

// The class scanners register a field a literal, a parameter or a constructor is
// written to without typing it: the class harvest types it, in every file
// (inversion slice 5, `tests/class-scan-literals`). A file reading a field its own
// constructor writes reads that write in its own harvest; an `@enum`'s entries stay
// its values; an empty table a later record replaces only initializes the field;
// the fields the addon's `@class` methods write through `self` are the addon's.
#[test]
fn class_scan_literals_crossfile() {
    for (lua_file, with_stubs) in [
        ("tests/class-scan-literals/timer_user.lua", true),
        ("tests/class-scan-literals/widget_user.lua", true),
        ("tests/class-scan-literals/colors_user.lua", false),
        ("tests/class-scan-literals/canvas.lua", false),
        ("tests/class-scan-literals/bar_options.lua", true),
        ("tests/class-scan-literals/pool.lua", true),
        ("tests/class-scan-literals/pool_user.lua", true),
        ("tests/class-scan-literals/addon_core.lua", true),
        ("tests/class-scan-literals/addon_utils.lua", true),
        ("tests/class-scan-literals/table_defs.lua", false),
        ("tests/class-scan-literals/table_user.lua", false),
        ("tests/class-scan-literals/lines.lua", true),
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs,
            scan_dir: Some("tests/class-scan-literals"),
        });
    }
}

// `crossfile-types` reports no path whose type differs between files in
// `tests/class-scan-literals`.
#[test]
fn class_scan_literals_agree_across_files() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["crossfile-types", "tests/class-scan-literals"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run crossfile-types");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains(", 0 of which disagree"), "{report}");
}

// A function's signature reads alike in the file defining it and the files
// calling it: the implicit `self`, backward-inferred parameters, `@param self`,
// `@return built:`, function values a mixin stores on `self`, and methods defined
// through another file's class (`tests/slot-signatures`).
#[test]
fn slot_signatures_crossfile() {
    // Stub build only: its frames come from the stubs, and the cold build keeps the
    // table methods walked into when a later write declares a class of the field
    // (`nested.lua`'s `SigWarper`), so their receiver is that table there.
    for lua_file in ["tests/slot-signatures/reader.lua", "tests/slot-signatures/helpers.lua", "tests/slot-signatures/reader2.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/slot-signatures"),
        });
    }
}

// `crossfile-types` finds no path of `tests/slot-signatures` whose type differs
// between the files reading and writing it.
#[test]
fn slot_signatures_agree_across_files() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["crossfile-types", "tests/slot-signatures"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run crossfile-types");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains(", 0 of which disagree"), "{report}");
}

// A method's unannotated parameters take the types the method it overrides declares:
// through several levels, accessors, generics and overloads, by a parameter of the
// same name at the same position, in the defining file and in its callers
// (`tests/override-params`).
#[test]
fn override_params_take_the_overridden_methods_types() {
    for lua_file in ["tests/override-params/child.lua", "tests/override-params/use.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/override-params"),
        });
    }
}

// The same, overriding the stubs' widget methods and a mixin's.
#[test]
fn override_params_of_widget_and_mixin_methods() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/override-params/frames.lua",
        with_stubs: true,
        scan_dir: Some("tests/override-params"),
    });
}

// `crossfile-types` finds no path of `tests/override-params` whose type differs
// between the files reading and writing it.
#[test]
fn override_params_agree_across_files() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["crossfile-types", "tests/override-params"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run crossfile-types");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains(", 0 of which disagree"), "{report}");
}

// `crossfile-types` finds no path of `tests/slot-writers` whose type differs
// between the files reading and writing it.
#[test]
fn slot_writers_agree_across_files() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["crossfile-types", "tests/slot-writers"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run crossfile-types");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains(", 0 of which disagree"), "{report}");
}

// `crossfile-types` finds no path of `tests/slot-globals` whose type differs
// between the files reading and writing it.
#[test]
fn slot_globals_agree_across_files() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .args(["crossfile-types", "tests/slot-globals"])
        .env("RUST_LOG", "error")
        .output()
        .expect("run crossfile-types");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains(", 0 of which disagree"), "{report}");
}

// A table a file exports, read in that file through its local: a field another
// file writes through the export. The writer reaches it through a local alias of
// the namespace field, which only the language server's build (`build_on_stubs`)
// registers the field of.
#[test]
fn slot_fields_exported_local() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/slot-fields/owner.lua",
        with_stubs: true,
        scan_dir: Some("tests/slot-fields"),
    });
}

// Global table constructors' entries, and methods defined through a field assigned
// a call (`R.f = Call()` + `function R.f:m()`), read the same from the cold `build`
// the stub blob comes from as from `build_on_stubs`.
#[test]
fn global_tables_both_builds() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/global-tables-both-builds/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/global-tables-both-builds"),
    });
}

// Methods defined via `function <@class-typed-local>:Method()` inside a function body
// join the class's cross-file method set (harvested by the coarse scan, which does not
// otherwise descend into function bodies). Without this, a call site reaching an
// instance through a `table<K, V>` / class-field receiver — which resolves to the
// external class table — false-positives `undefined-field` on the method, both in the
// defining file and across files.
#[test]
fn nested_class_method_same_file() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/nested-class-method-crossfile/def.lua",
        with_stubs: true,
        scan_dir: Some("tests/nested-class-method-crossfile"),
    });
}

#[test]
fn nested_class_method_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/nested-class-method-crossfile/use.lua",
        with_stubs: true,
        scan_dir: Some("tests/nested-class-method-crossfile"),
    });
}

// A NON-`@class` local re-declaration that shadows an enclosing `@class`-typed name must
// drop it from scope, so a method defined on the shadowing local is not mis-attributed to
// the outer class (masking a real `undefined-field`).
#[test]
fn nested_class_method_shadowing_local() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/nested-class-method-crossfile/shadow.lua",
        with_stubs: true,
        scan_dir: Some("tests/nested-class-method-crossfile"),
    });
}

#[test]
fn self_field_chain_scalar() {
    // Regression: a chained-funcall self-field whose chain returns a scalar
    // (`self.x = GetFrame():GetHeight()` -> number) must be parked existence-only
    // as `any`, not a guessed `table`. Cross-file, the `table` placeholder leaked
    // into reads and false-positived as `type-mismatch` when the field's value
    // was passed to a `number` parameter. Needs stubs (Frame:GetHeight,
    // C_NamePlate.SetNamePlateSize).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/self-field-chain-scalar/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/self-field-chain-scalar"),
    });
}

#[test]
fn self_field_argnested() {
    // Regression: a `self.x = select(3, UnitClass(...))` write whose argument
    // nests a call must route to the funcall scanner (precise scalar type), not
    // be misclassified as a chained receiver and parked existence-only as `any`.
    // A genuinely-chained receiver still parks as `any`.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/self-field-argnested/mod.lua",
        with_stubs: true,
        scan_dir: Some("tests/self-field-argnested"),
    });
}

#[test]
fn self_field_chained_class() {
    // Regression: a chained-receiver self-field (`self.db = GetLib(..):New()`)
    // inside a method of a local `@class` is parked by the workspace scan as an
    // existence-only `any` placeholder on the class. The query-time resolver
    // (hover/completion/definition) must refine that placeholder from the in-file
    // assignment — matching the diagnostics engine — so it resolves to the
    // chain's concrete return class instead of `any`. Before the fix the `@class`
    // on the receiver degraded the field to `any`; a plain local table resolved
    // it correctly. The two paths are now consistent.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/self-field-chained-class/mod.lua",
        with_stubs: true,
        scan_dir: Some("tests/self-field-chained-class"),
    });
}

#[test]
fn crossfile_class_field_gets() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/class_field_gets_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_class_ctor_fields() {
    // Test that @class table constructor fields are visible cross-file
    // (not just @field annotations).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/class_ctor_fields_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
    // Only the workspace build harvests a call-valued entry's type from its file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/class_ctor_calls_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_global_class_fields() {
    // Regression (MacroToolkit): a global that is also a `@class` (the
    // `Foo = select(2, ...)` addon-namespace idiom), with fields written across
    // files. Fields whose value shape the coarse scan can't capture —
    // positional/bracket-keyed/empty table literals and a bare reference to a
    // resolved class-typed global — must resolve cross-file, not false-positive as
    // `undefined-field` (they were dropped as speculative placeholders by the
    // prescan overlay-import filter). Also checks a nil-clear of an inferred table
    // field is not a `field-type-mismatch`.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/global-class-fields/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/global-class-fields"),
    });
}

#[test]
fn crossfile_local_table_shape() {
    // Test that a plain local data table built up via scattered `C.x = ...` writes
    // and assigned to a @class field (`data.constants = C`) carries its accumulated
    // shape cross-file instead of degrading to a bare `table`.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/local_table_shape_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_defclass() {
    // `_helper` carries the field its file writes onto the value (the class field
    // harvest), which only the language server's build runs.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
    // Also test the defining file: self type and field injection
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_component.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
    // Test non-local assignment with chained calls: ns.X = DefineClass("X"):AddDep("y")
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_assign.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_defclass_parent() {
    // Test @defclass T : P pattern: __super typed as specific parent class
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_parent_child.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_alias_constraint() {
    // Test @alias Foo<T: Constraint> bound enforcement across files.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/alias_constraint_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_rhs_propagate() {
    // Test that child class assignments propagate concrete RHS types
    // to fields inherited as `any` from the parent class.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/rhs_propagate_child.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_rhs_propagate_deep() {
    // Test that RHS propagation works through deep hierarchies
    // (grandchild overrides field set as any in grandparent).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/rhs_propagate_deep.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_rhs_propagate_ctor_child() {
    // Test that RHS propagation works when the parent's any-typed field
    // was discovered by the defclass constructor scan (same file as the
    // defclass call) and propagated to the child's own external table.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/rhs_propagate_ctor_child.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_defclass_overlay() {
    // Regression test: @class overlay with @field on a defclass-derived class
    // must NOT lose __super from defclass inheritance.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_overlay_child.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_defclass_class_overlay() {
    // Regression: @class annotation that re-declares a defclass-created class
    // must not lose the constructor registration from @constructor __init on ObjBase.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_class_overlay_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_class_overlay_lib.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_deep_chain() {
    // Deep cross-file chains (4+ parts) rooted at the addon namespace:
    // ns.A.B.C[.D] = expr and function ns.A.B.C:Method() with auto-created
    // intermediate sub-tables.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/deep_chain_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

// `@correlated` field groups narrow a class's fields in files other than the
// one declaring it: on its subclasses, with the groups of every declaration,
// and in a file that declares the class again.
#[test]
fn correlated_fields_crossfile() {
    for lua_file in ["user.lua", "redeclare.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file: &format!("tests/correlated-fields-crossfile/{lua_file}"),
            with_stubs: false,
            scan_dir: Some("tests/correlated-fields-crossfile"),
        });
    }
}

// Fields written through a nested path under a `@class` global
// (`Root.Config.scale = 2`) reach other files, on both the cold and the
// stub-based workspace build.
#[test]
fn class_deep_field_crossfile() {
    for lua_file in ["user.lua", "replace_user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file: &format!("tests/class-deep-field-crossfile/{lua_file}"),
            with_stubs: false,
            scan_dir: Some("tests/class-deep-field-crossfile"),
        });
    }
    // Only the workspace build harvests an entry's type from its file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-deep-field-crossfile/replace_harvest_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-deep-field-crossfile"),
    });
    // The cold build leaves `Root.Util = {}` unannotated, so a file re-declaring
    // the class doesn't import it there.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-deep-field-crossfile/overlay.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-deep-field-crossfile"),
    });
}

// A generic class's `@field value T` read in another file through a receiver that
// binds its params (`---@type XFieldValue<boolean>`, a `@field` of that type, a
// parent binding) reads the bound type.
#[test]
fn generic_field_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/generic-field-crossfile/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/generic-field-crossfile"),
    });
    // The scan types a `@defclass` constructor's field only with the stubs.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/generic-field-crossfile/stream_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/generic-field-crossfile"),
    });
}

// A field written through a `@class` constructor entry that a later file replaces
// (`Root.Integration = {}`) is re-applied to the replacement; go-to-definition
// still lands on its own write, not on the replacing one.
#[test]
fn class_deep_field_replaced_entry_gotodef() {
    let dir = "tests/class-deep-field-crossfile/replaced-entry";
    let user_text = std::fs::read_to_string(format!("{dir}/module_user.lua")).unwrap();
    let pre_globals = crossfile_pre_globals_with_stubs(dir);
    let tree = wowlua_ls::syntax::parser::parse(&user_text);
    let mut analysis = Analysis::new_with_tree(&tree, Arc::clone(&pre_globals), AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();
    let offset = user_text.find("Module").unwrap() as u32;
    let Some(DefinitionResult::External(loc)) = result.definition_at(&tree, offset) else {
        panic!("expected an external definition for `Module`");
    };
    assert!(loc.path.ends_with("integration_a_module.lua"), "wrong file: {:?}", loc.path);
}

// Writes through a field typed as a class (`---@type Foo` on `ns.state`, or on a
// local `@class`'s field) don't retype the members `Foo` declares, in the
// defining file and others, on both the cold and the stub-based workspace build:
// a member `Foo` declares as a class keeps what is written through it, and a
// reference to a member (`ns.stepsAlias = ns.state.steps`) takes its declared type.
#[test]
fn typed_field_instance_crossfile() {
    for lua_file in ["defs.lua", "user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file: &format!("tests/typed-field-instance-crossfile/{lua_file}"),
            with_stubs: false,
            scan_dir: Some("tests/typed-field-instance-crossfile"),
        });
    }
}

// Go-to-definition on such a member reaches the class's `@field`, not a write,
// including a member that holds what was written through it (`inner`); a member
// only written (`inner.extra`) reaches its write.
#[test]
fn typed_field_instance_gotodef() {
    let dir = "tests/typed-field-instance-crossfile";
    let user_text = std::fs::read_to_string(format!("{dir}/user.lua")).unwrap();
    let defs_text = std::fs::read_to_string(format!("{dir}/defs.lua")).unwrap();
    let pre_globals = crossfile_pre_globals_with_stubs(dir);
    let tree = wowlua_ls::syntax::parser::parse(&user_text);
    let mut analysis = Analysis::new_with_tree(&tree, Arc::clone(&pre_globals), AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();
    for (read, prefix, site) in [
        ("ns.state.steps", "ns.state.", "---@field steps"),
        ("ns.state.inner.extra", "ns.state.", "---@field inner"),
        ("ns.state.inner.extra", "ns.state.inner.", "ns.state.inner.extra = true"),
    ] {
        let offset = (user_text.find(read).unwrap() + prefix.len()) as u32;
        let Some(DefinitionResult::External(loc)) = result.definition_at(&tree, offset) else {
            panic!("expected an external definition at `{prefix}` in `{read}`");
        };
        assert!(loc.path.ends_with("defs.lua"), "wrong file: {:?}", loc.path);
        assert!(defs_text[loc.start as usize..].starts_with(site), "wrong site for `{read}`: {:?}", &defs_text[loc.start as usize..]);
    }
}

// A field both a Lua `@class` and an XML frame of the same name declare goes to the
// `@field`, in the Lua file: the XML class merges into the Lua one, and the field
// kept the `@field`'s offset but took the XML file's path, landing past the end of
// the XML. A field only the XML declares goes to its element in the XML.
#[test]
fn xml_annotated_class_gotodef() {
    let dir = "tests/xml-annotated-class";
    let user_text = std::fs::read_to_string(format!("{dir}/user.lua")).unwrap();
    let pre_globals = crossfile_pre_globals_with_stubs(dir);
    let tree = wowlua_ls::syntax::parser::parse(&user_text);
    let mut analysis = Analysis::new_with_tree(&tree, Arc::clone(&pre_globals), AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();
    for (read, file, site) in [
        ("AnnotatedPanel.Content", "panel.lua", "---@field Content"),
        ("AnnotatedPanel.CloseButton", "frames.xml", r#"<Button parentKey="CloseButton" />"#),
    ] {
        let offset = (user_text.find(read).unwrap() + "AnnotatedPanel.".len()) as u32;
        let Some(DefinitionResult::External(loc)) = result.definition_at(&tree, offset) else {
            panic!("expected an external definition for `{read}`");
        };
        assert!(loc.path.ends_with(file), "wrong file for `{read}`: {:?}", loc.path);
        let text = std::fs::read_to_string(format!("{dir}/{file}")).unwrap();
        let site_start = text.find(site).unwrap();
        assert!(
            (site_start..=site_start + site.len()).contains(&(loc.start as usize)),
            "wrong site for `{read}`: offset {} in {file}", loc.start,
        );
    }
}

#[test]
fn crossfile_include() {
    // Test :Include("ClassName") resolves to the class type
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/include_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
    // Test dot-call class_vars filtering and field assignment
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/include_component.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn overlay_fields() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/overlay.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn crossfile_overlay() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/overlay_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_frame_overlay() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/frame_overlay_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_sibling_method() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/sibling_method_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_class_callret_field() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/class_callret_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_class_field_pipeline() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/class_field_pipeline_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/class_field_pipeline_lib.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_subfield_clone() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/subfield_clone_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_funcall_return() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/funcall_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_generic_funcall_no_false_positive() {
    // Stub-based build only: the cold build parks an untyped call's namespace field
    // as a placeholder table, which the defining file's write joins.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/generic_funcall_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

// The writing file tells the calls the workspace registered for a field as its own
// by its path: an edit shifting the call keeps its type there until the workspace
// is rebuilt, and the same text analyzed as another file reads the type the
// writing file on disk gives the field.
#[test]
fn crossfile_own_call_field_by_path() {
    let dir = std::env::current_dir().unwrap().join("tests/crossfile");
    let pg = fresh_workspace_globals(&dir);
    let path = dir.join("generic_funcall_user.lua");
    let text = std::fs::read_to_string(&path).unwrap();
    let hover_other = |text: &str, file_path: std::path::PathBuf| -> String {
        let tree = wowlua_ls::syntax::parser::parse(text);
        let offset = (text.find("ns.Other").unwrap() + "ns.".len()) as u32;
        let config = AnalysisConfig { file_path: Some(file_path), ..AnalysisConfig::default() };
        let mut a = Analysis::new_with_tree(&tree, Arc::clone(&pg), config);
        a.resolve_types();
        a.into_result().hover_at(&tree, offset).expect("hover on ns.Other").type_str
    };
    let shifted = hover_other(&format!("-- an edit above the write\n{text}"), path);
    assert!(shifted.starts_with("(field) Other: MixinA"), "{shifted}");
    let other = hover_other(&text, dir.join("other_file.lua"));
    assert!(other.starts_with("(field) Other: MixinA"), "{other}");
}

// A field of a class with one Lua file, which writes fields onto the field's value,
// reads there as its writes type it: carrying those fields would harvest the file
// itself, a second analysis of it on every edit.
#[test]
fn carried_class_field_writer_no_self_harvest() {
    let dir = std::env::current_dir().unwrap().join("tests/carried-fields");
    let pg = fresh_workspace_globals(&dir);
    let path = dir.join("panel.lua");
    let text = std::fs::read_to_string(&path).unwrap();
    let tree = wowlua_ls::syntax::parser::parse(&text);
    let config = AnalysisConfig { file_path: Some(path), ..AnalysisConfig::default() };
    let mut a = Analysis::new_with_tree(&tree, Arc::clone(&pg), config);
    a.resolve_types();
    drop(a.into_result());
    assert_eq!(pg.deferred_harvests.analyses(), 0);
}

// A field one file writes reads there with the fields another file of its class
// writes onto its value, so an edit to that file reaches the writing file.
#[test]
fn carried_class_field_writer_depends_on_class_files() {
    let dir = std::env::current_dir().unwrap().join("tests/carried-fields");
    let pg = fresh_workspace_globals(&dir);
    let path = dir.join("table_a.lua");
    let text = std::fs::read_to_string(&path).unwrap();
    let tree = wowlua_ls::syntax::parser::parse(&text);
    let offset = (text.rfind("local hdr").unwrap() + "local ".len()) as u32;
    let hover = || {
        let config = AnalysisConfig { file_path: Some(path.clone()), ..AnalysisConfig::default() };
        let mut a = Analysis::new_with_tree(&tree, Arc::clone(&pg), config);
        a.resolve_types();
        let result = a.into_result();
        (result.hover_at(&tree, offset).expect("hover on hdr").type_str, result.deferred_dep_files().clone())
    };
    let (before, deps) = hover();
    assert!(before.contains("extra: number"), "{before}");
    let other = dir.join("table_b.lua");
    assert!(deps.contains(&other), "{deps:?}");
    let edited = std::fs::read_to_string(&other).unwrap().replace("= 5", "= \"five\"");
    pg.document_overrides.write().unwrap().insert(other.clone(), edited);
    pg.invalidate_deferred_for_file(&other);
    let (after, _) = hover();
    assert!(after.contains("extra: string"), "{after}");
}

#[test]
fn ns_module_shape_no_union() {
    // The language server's build: the fields the module's methods write through
    // `self` are namespace slots, which only it harvests.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ns-module-shape/module.lua",
        with_stubs: true,
        scan_dir: Some("tests/ns-module-shape"),
    });
}

#[test]
fn crossfile_ns_alias_funcall() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/ns_alias_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn ns_class_alias() {
    for lua_file in ["tests/ns-class-alias/defs.lua", "tests/ns-class-alias/user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/ns-class-alias"),
        });
    }
}

#[test]
fn crossfile_ns_alias_field_readback() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/ns_alias_field_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_chain() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/chain_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_ns_method_chain() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/ns_method_chain_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_defclass_false_chain() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_false_chain_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_ref_schema() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_ref_schema_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn built_type_arg() {
    for lua_file in ["tests/built-type-arg/defs.lua", "tests/built-type-arg/user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/built-type-arg"),
        });
    }
}

#[test]
fn type_arg_fields() {
    for lua_file in ["tests/type-arg-fields/user.lua", "tests/type-arg-fields/local.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/type-arg-fields"),
        });
    }
}

#[test]
fn built_type_crossfile() {
    for lua_file in ["tests/built-type-crossfile/defs.lua", "tests/built-type-crossfile/user.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: Some("tests/built-type-crossfile"),
        });
    }
}

#[test]
fn crossfile_built_name_wrapper() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/built_name_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_built_name_assign() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/built_name_assign.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_dot_colon() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/dot_colon_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_do_block() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/do_block_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn undefined_global() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/undefined-global.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn allowed_globals() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/allowed-globals/test.lua",
        with_stubs: true,
        scan_dir: Some("tests/allowed-globals"),
    });
}

// A field write through a parenthesized prefix base (`(A or B).field = v`)
// must not register the trailing field name as a phantom cross-file global.
// This exercises the scan_globals.rs *descendants-pass* guard specifically:
// defs.lua's writes are inside a function body and a multi-target assignment,
// which the main statement loop never scans, so only the descendants-pass
// guard prevents the leak. user.lua reads the names bare and asserts they
// stay `undefined-global` (the top-level single-target cases are covered
// by allowed_globals above + build_ir.rs).
#[test]
fn create_global_prefix_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/create-global-prefix-crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/create-global-prefix-crossfile"),
    });
}

#[test]
fn slash_commands_disabled() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/slash-commands-disabled/test.lua",
        with_stubs: true,
        scan_dir: Some("tests/slash-commands-disabled"),
    });
}

#[test]
fn binding_globals_disabled() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/binding-globals-disabled/test.lua",
        with_stubs: true,
        scan_dir: Some("tests/binding-globals-disabled"),
    });
}

#[test]
fn saved_variables() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/saved-variables/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn saved_variables_subdirectory() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/saved-variables/SubModule/nested.lua",
        with_stubs: true,
        scan_dir: Some("tests/saved-variables"),
    });
}

#[test]
fn saved_variables_sibling_addons() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/saved-variables-siblings/Main_Options/Options.lua",
        with_stubs: true,
        scan_dir: Some("tests/saved-variables-siblings"),
    });
}

#[test]
fn saved_variables_sibling_load_on_demand_addon() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/saved-variables-siblings/Main/Core.lua",
        with_stubs: true,
        scan_dir: Some("tests/saved-variables-siblings"),
    });
}

#[test]
fn saved_variables_keep_root_config() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/saved-variables/root-config/Addon/test.lua",
        with_stubs: true,
        scan_dir: Some("tests/saved-variables/root-config"),
    });
}

#[test]
fn unused_vararg() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/unused-vararg/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn backward_inference() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/backward-inference.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn backward_inference_disabled() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/backward-inference-disabled/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn correlated_return_inference() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/correlated-return-inference/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn correlated_return_inference_disabled() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/correlated-return-inference-disabled/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn backward_inference_string_methods() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/backward-inference-string-methods.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn crossfile_backward_inference() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/backward_inference_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn unknown_types() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/unknown-types/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

// A class declared with `@field`s and again, bare, on a constructor: the
// constructor's entries take the declared types (no `unknown-field-type`), in
// the defining files and in another file, on both builds.
#[test]
fn class_redeclared_ctor() {
    for with_stubs in [false, true] {
        for file in ["ctor", "reader", "samefile", "single", "generic", "generic_ctor"] {
            run_annotation_tests(&TestConfig {
                lua_file: &format!("tests/class-redeclared-ctor/{file}.lua"),
                with_stubs,
                scan_dir: Some("tests/class-redeclared-ctor"),
            });
        }
    }
    // Only the workspace build harvests a constructor entry's type from its file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-redeclared-ctor/reader_child.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-redeclared-ctor"),
    });
    // Its frames come from the stubs.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-redeclared-ctor/widget.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-redeclared-ctor"),
    });
}

#[test]
fn framexml_disabled() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/framexml-disabled/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_classic_only() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/classic-only/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_multi_flavor() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/multi-flavor/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_wow_project_guard() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/wow-project-guard/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_early_exit() {
    // An early exit or `assert` narrows the code after it, never the code above.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/early-exit/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_annotation_guard() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/annotation-guard/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_boolean_guard() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/boolean-guard/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_boolean_guard_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/boolean-guard-crossfile/test.lua",
        with_stubs: true,
        scan_dir: Some("tests/flavor-filter/boolean-guard-crossfile"),
    });
}

#[test]
fn flavor_filter_no_config() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/no-config/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_invalid_annotation() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/invalid-annotation/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_suppression() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/suppression/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_toc_suffix() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-suffix/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_toc_per_line() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-per-line/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

// Per-line directive in the wiki-documented SUFFIX position
// (`File.lua [AllowLoadGameType ...]`). Regression: the suffix form was
// previously discarded, so a `mainline`-tagged file fell back to the addon's
// full flavor breadth and falsely warned on retail-only APIs.
#[test]
fn flavor_filter_toc_per_line_suffix_mainline() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-per-line-suffix/Retail.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_toc_per_line_suffix_classic() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-per-line-suffix/Classic.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_toc_intersect() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-intersect/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_toc_header_restrict() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-header-restrict/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

// `ExcludeLoadGameType`, the inverse of `AllowLoadGameType`, in both the per-line
// and header positions.
#[test]
fn flavor_filter_toc_exclude_per_line_retail() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-exclude/Retail.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_toc_exclude_per_line_classic() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-exclude/Classic.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_toc_exclude_header() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-exclude-header/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

// Excluding one game type must not take the others sharing its flavor bit with
// it (`mists` vs the rest of Classic).
#[test]
fn flavor_filter_toc_exclude_partial() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/toc-exclude-partial/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

// WoW Forever: `_Camelot.toc` takes Forever away from `_Mainline.toc`, and a
// `_Mainline`-listed file counts toward Forever only once the addon declares it.
#[test]
fn flavor_filter_forever_toc_forever_only() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/forever-toc/Forever.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_forever_toc_retail_only() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/forever-toc/Retail.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_forever_toc_shared() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/forever-toc/Shared.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_forever_undeclared() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/forever-undeclared/Retail.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn flavor_filter_forever_config() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/flavor-filter/forever-config/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

// Flavor-aware `deprecated`: a retail-sourced `@deprecated` API that is still
// live on a flavor the addon targets must not be flagged there.
#[test]
fn deprecated_flavor_retail_config() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/retail-config/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_classic_config() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/classic-config/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_multi_flavor() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/multi-flavor/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_toc_interface() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/toc-interface/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_toc_multi_version() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/toc-multi-version/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_toc_retail() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/toc-retail/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_toc_forever() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/toc-forever/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_no_flavor() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/no-flavor/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_workspace_deprecated() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/workspace-deprecated/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn deprecated_flavor_workspace_deprecated_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/deprecated-flavor/workspace-deprecated-crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/deprecated-flavor/workspace-deprecated-crossfile"),
    });
}

#[test]
fn circle_doc_class() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/circle-doc-class.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn undefined_field() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/undefined-field.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn nil_index() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/nil-index/nil-index.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn bracket_field_leak() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/repro_bracket_field_leak.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn accessor_modifiers() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/accessor-modifiers.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn funcall_access() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/funcall-access.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn builder_pattern() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/builder-pattern/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn undefined_doc_class() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/undefined-doc-class.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn undefined_doc_name() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/undefined-doc-name.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn undefined_doc_name_meta() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/undefined-doc-name-meta.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn meta_annotation_integrity() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/meta-annotation-integrity.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn return_overloads() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/return-overloads.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn tuple_union_returns() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/tuple-union-returns.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn luals_annotations() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/luals-annotations.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn annotation_trailing_text() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/annotation-trailing-text.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn multi_return_inference() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-return-inference.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn multi_return_inference_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-return-inference-crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/multi-return-inference-crossfile"),
    });
}

#[test]
fn luals_diag_codes() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/luals-diag-codes.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn cast_and_as() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/cast.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn non_ascii_annotations() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/non-ascii-annotations.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn crossfile_defclass_static_field() {
    // Test builder chain assigned to external defclass class field (static field),
    // and inject-field suppression for top-level assignments.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_static_field.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_inject_classname_field() {
    // Regression test: field assignments on a @class : Frame where the field name
    // coincides with a WoW class name (e.g. "Background") should not trigger
    // inject-field. The workspace scan second pass must not create false
    // field_existed_at_build entries that cause inconsistent diagnostics.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/inject_classname_field.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_from_scan_filter() {
    // Regression test: workspace-scanned string/number field assignments must
    // not suppress inject-field when the local class has @field annotations.
    // The from_scan flag on FieldInfo ensures prescan.rs filters these out.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/from_scan_filter_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_nested_enum() {
    // Test nested enum pattern: defclass with nested table constructors
    // creates sub-tables with fields typed from index signature.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/nested_enum_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_nested_enum_xref() {
    // Test go-to-definition on defclass enum fields from another file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/nested_enum_xref.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_built_extends_substitution() {
    // Test that when a child class overrides a parent's @built-name field via expression
    // statement, inherited constructor field types are substituted with the child's built type.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/extends_child.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn annotation_completion() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/annotation-completion.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn string_literal_completion() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/string-literal-completion.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn string_enum_alias() {
    // Open string-enum alias (`@alias Name string` + `---|"literal"` lines):
    // completions offer the enumerated values while any string stays assignable.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/string-enum-alias.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn string_enum_alias_shadow() {
    // Redefining a stub open string-enum alias to a non-string type clears the
    // imported completion literals instead of leaving them stale.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/string-enum-alias-shadow.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn constructor_completion() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/constructor-completion.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn bracket_index_completion() {
    // Member completion on a bracket-indexed receiver (`x[i]:m` / `x[i].f`).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/bracket-index-completion.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn backtick_generic_completion() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/backtick-generic-completion.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn type_narrows() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/type-narrows.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn guard_functions() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/guard-functions.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn isobjecttype_narrows() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/isobjecttype-narrows.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn getobjecttype_narrows() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/getobjecttype-narrows.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn union_field_narrow() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/union-field-narrow.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn and_or_alias_narrow() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/and-or-alias-narrow.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn early_exit_narrow_scope() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/early-exit-narrow-scope.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn structural_subtype() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/structural-subtype.lua",
        with_stubs: true,
        scan_dir: None,
    });
}


#[test]
fn syntax_coverage() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/syntax-coverage.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn file_level_return() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/file-level-return.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn file_level_return_typed() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/file-level-return-typed.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn count_down_loop() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/count-down-loop.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn noreturn() {
    // `error` is `@noreturn` through its stub tag.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/noreturn.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn noreturn_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/noreturn-crossfile/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/noreturn-crossfile"),
    });
}

#[test]
fn infinite_loop() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/infinite-loop.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn incomplete_signature_doc() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/incomplete-signature-doc/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn missing_annotation() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/missing-annotation/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn missing_annotation_escape() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/missing-annotation/escape.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn incomplete_signature_doc_meta() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/incomplete-signature-doc-meta/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn stylistic() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/stylistic.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn not_precedence() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/not-precedence.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn parse_error_recovery() {
    // Verify the parser + analysis pipeline doesn't panic on malformed Lua.
    // Each case exercises a different error recovery path in the parser.
    let cases: &[(&str, &str)] = &[
        ("if_without_then", "if true\nend"),
        ("while_without_do", "while true\nend"),
        ("unclosed_function", "local function unclosed()\n  local x = 1\n"),
        ("missing_rhs", "local y =\n"),
        ("keyword_as_expr", "local z = end"),
        ("unclosed_paren", "local a = (1 + 2"),
        ("dot_without_name", "local t = {}\nt.\n"),
        ("bad_table_constructor", "local tbl = { 1 2 3 }"),
        ("unterminated_string", "local s = \"hello"),
        ("double_equals_assign", "local x == 5"),
        ("empty_input", ""),
        ("only_comments", "-- just a comment\n-- another comment"),
        ("nested_error", "if true then\n  if false\n  end\nend"),
        ("return_outside_fn", "return 42"),
        ("multiple_errors", "local a =\nlocal b =\nif true\nend"),
    ];
    for (name, source) in cases {
        let tree = wowlua_ls::syntax::parser::parse(source);
        let pre_globals = Arc::new(PreResolvedGlobals::empty());
        let mut analysis = Analysis::new_with_tree(
            &tree, pre_globals, AnalysisConfig::default(),
        );
        analysis.resolve_types();
        eprintln!("  parse_error_recovery: {name} ok");
    }
}

#[test]
fn convergence() {
    // Regression test: 60 functions in reverse dependency order require the
    // inner fixpoint loop to converge within the 50-iteration outer cap.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/convergence.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn literal_bool_ret() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/literal-bool-ret.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn correlated_locals() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/correlated-locals.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn crossfile_xtype() {
    // Cross-file @class field access via @type annotation
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/xtype_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_inherit() {
    // Cross-file @class inheritance (non-defclass, plain annotation)
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/inherit_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_global_class() {
    // Cross-file @class on a global assignment should merge with class definition
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/global_class_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_table_kv() {
    // Cross-file @field table<K,V> and `table<K,V>` class parents: bracket access
    // and method calls
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/table_kv_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn annotation_positions() {
    // One annotation type, inline or through an alias, resolves the same in every
    // position, in its declaring file and in another, on both workspace builds
    for lua_file in ["tests/annotation-positions/defs.lua", "tests/annotation-positions/user.lua"] {
        for with_stubs in [false, true] {
            run_annotation_tests(&TestConfig {
                lua_file,
                with_stubs,
                scan_dir: Some("tests/annotation-positions"),
            });
        }
    }
}

#[test]
fn crossfile_ns_bracket_comp() {
    // Cross-file bracket assignment completions on namespace table<K,V>
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/ns_bracket_comp_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_ns_typed_table() {
    // Cross-file @type table<K,V> on addon namespace fields (no @class)
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/ns_typed_table_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_table_shape() {
    // Table literal shape preserved on namespace field assignment
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/table_shape_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_inline_type_field() {
    // Per-field ---@type annotations in table constructors preserved cross-file
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/inline_type_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_incremental_table() {
    // Incrementally-built table fields: constructor provides some fields,
    // later statements add more. Must not emit field-type-mismatch on
    // the initial constructor.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/incremental_table_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
    // Also verify from the defining file's perspective (exercises the
    // from_scan skip in field_type_mismatch Phase 1).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/incremental_table_lib.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_bracket_write() {
    // Bracket-access writes (ns.field[key] = val) should not override field type
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/bracket_write_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_alias() {
    // Cross-file @alias usage in @type, @param, and function calls
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/alias_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_generic_class() {
    // Class-level generics: type params inherited by colon methods,
    // params<F>/returns<F> projections, alias expansion, covariant returns
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/generic_class_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_pool_generic() {
    // Generic type_args propagation through field-assignment chains
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/pool_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_fun_param_mismatch() {
    // Cross-file fun() param type structural check (Function(None) → FunctionSig enrichment)
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/fun_param_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_globals() {
    // Cross-file global variable and function type inference
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/global_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn dynamic_global_prefix() {
    // _G["PREFIX"..k] = v pattern: workspace scanner detects the prefix
    // and allows reads of PREFIX* globals in other files.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/dynamic-global-prefix/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/dynamic-global-prefix"),
    });
}

#[test]
fn crossfile_body_returns() {
    // Cross-file body-inferred return types (no @return annotations)
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/body_return_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_class_members() {
    // A module's or class's members read from another file have the type their
    // own file gives them: `[k] = v` data maps (a map of mixed entries stays
    // `table`), a getter returning an empty table or a map, a map declared with
    // alias names, fields a base class writes (read as conditions, write targets
    // and keys too), and namespace data read where nothing else resolves it.
    for lua_file in [
        "tests/crossfile-class-members/catalog.lua",
        "tests/crossfile-class-members/catalog_user.lua",
        "tests/crossfile-class-members/input_sub.lua",
        "tests/crossfile-class-members/constants_user.lua",
        "tests/crossfile-class-members/maps.lua",
        "tests/crossfile-class-members/maps_user.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/crossfile-class-members"),
        });
    }
}

#[test]
fn declared_type_text_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/declared-type-text/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/declared-type-text"),
    });
}

#[test]
fn crossfile_class_field_types() {
    // A runtime `self.x = <expr>` field on a cross-file `@class` whose coarse scan
    // type decayed to `any` is upgraded on read to the definition-site type
    // (the `any`-only slice of the lossless-cross-file work): a class instance
    // (`CFT_Bar`), a primitive (`number`), and — crucially — a field cleared to nil
    // elsewhere keeps its nilability (`CFT_Bar?`), not a spurious non-optional type.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/class_field_type_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_table_field_types() {
    // A top-level `Class.field = <call>` whose callee the coarse cross-file scan can't
    // follow parks a bare `Table(None)` placeholder (NOT `any`) — the `table`->precise
    // slice. Like the `any` placeholder it carries no author annotation, so sharpening
    // it can't regress `field-type-mismatch`. `built` upgrades `table` -> the class
    // (`TFT_Widget`, whose method then resolves), and `num` upgrades `table` -> a
    // primitive (`number`), proving the harvest reads the real RHS type. An explicit
    // `@field x table` and `callable_or_unknown` stay coarse (excluded by
    // `field_is_coarse_placeholder`).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/table_field_type_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_nondecl_field_types() {
    // A runtime `self.x = <expr>` field written by a method in a file that does NOT
    // declare the `@class` (`function ns.NDF_Owner:Build() self.widget = ... end`): the
    // write targets the *external* class table, so the harvest reaches it only via the
    // class's assigning-file index (every file that assigns the class's fields, not just
    // its declaring files) plus external-table matching. Upgrades `any` -> the class
    // (`NDF_Widget`), `any` -> `number`, carries nilability across the external path
    // (`NDF_Widget?`), and warms a co-located sibling class (`NDF_Helper.tag`) whose
    // field is assigned in that same non-declaring file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/nondecl_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_funcall_field_types() {
    // A *funcall* self-field (`self.x = SomeCall()`) written by a method in a file that
    // does NOT declare the `@class` and has no typed/bare field for it. Unlike a
    // typed/bare self-field (recorded in `field_paths`), a funcall self-field becomes an
    // `ExternalGlobalKind::TableField` *global*, so its assigning file reaches the
    // harvest only because `build_on_stubs::finish` also indexes every `ws_globals`
    // TableField writer of a workspace class. Upgrades the coarse placeholder to the
    // class (`FNF_Widget`, whose method then resolves) and to `number`. Fails on revert
    // (both fields stay a bare `table`).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/funcall_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_partial_class_field_types() {
    // A `@class (partial)` split across two files: the field harvester must re-analyze
    // EVERY declaring file (not just the first-seen one) and union each field's RHS
    // types. `fromB` is assigned only in the second partial-decl file (would stay `any`
    // under the old single-file behavior), and `shared` is assigned a class in one file
    // and cleared to nil in another (its nilability is only visible by unioning both
    // declaring files → `PCS_Bar?`, never a spurious non-optional type).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/partial_class_split_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

/// Cross-file `PreResolvedGlobals` for the workspace `dir`, built on the stubs
/// (mirrors `run_annotation_tests`' `with_stubs` + `scan_dir` path).
fn crossfile_pre_globals_with_stubs(dir: &str) -> Arc<PreResolvedGlobals> {
    let mut project_configs = ProjectConfigs::default();
    let scan = lsp::scan_workspace_with_stubs(
        &[std::path::PathBuf::from(dir)], &mut project_configs, &annotations::StubScanIndex::default(), STUB_GLOBALS.creates_global_specs(),
    );
    let (sc, mut sa, sg, ans, se, ws_callable) =
        (scan.classes, scan.aliases, scan.globals, scan.addon_ns_class_files, scan.events, scan.callable_classes);
    wowlua_ls::annotations::register_event_type_aliases(&mut sa, &se);
    let mut pg = PreResolvedGlobals::build_on_stubs(&STUB_GLOBALS, &sg, &sc, &sa, false, &ans, &ws_callable);
    pg.merge_events(&se);
    // The deferred harvester reads per-file inference flags from project configs.
    pg.set_project_configs(Arc::new(project_configs));
    Arc::new(pg)
}

#[test]
fn crossfile_class_field_type_invalidation() {
    // When the *defining* file changes in a way the coarse workspace scan can't see
    // (the field's precise type changes while its coarse type stays `any`), the
    // harvested cross-file field type must be recomputed. The demand-driven memo is
    // dropped by `invalidate_deferred_for_file`; the consumer records the defining
    // file in `deferred_dep_files` so the LSP knows which docs to re-analyze.
    let user_text = std::fs::read_to_string("tests/crossfile/class_field_type_user.lua").unwrap();
    let pre_globals = crossfile_pre_globals_with_stubs("tests/crossfile");

    let tree = wowlua_ls::syntax::parser::parse(&user_text);
    // `local p = r.plain` — hover the `plain` field token.
    let offset = (user_text.find("r.plain").unwrap() + "r.".len()) as u32;
    let hover_plain = |pg: &Arc<PreResolvedGlobals>| -> String {
        let mut a = Analysis::new_with_tree(&tree, Arc::clone(pg), AnalysisConfig::default());
        a.resolve_types();
        a.into_result().hover_at(&tree, offset).expect("hover on r.plain").type_str
    };

    // First analysis reads the on-disk defs (`self.plain = gBar`, `gBar: CFT_Bar`).
    let result0 = {
        let mut a = Analysis::new_with_tree(&tree, Arc::clone(&pre_globals), AnalysisConfig::default());
        a.resolve_types();
        a.into_result()
    };
    let ty0 = result0.hover_at(&tree, offset).expect("hover on r.plain").type_str;
    assert!(ty0.contains("CFT_Bar"), "baseline: r.plain should be CFT_Bar, got {ty0:?}");

    // The consumer recorded the defining file as a deferred dependency.
    let defs_path = result0.deferred_dep_files().iter()
        .find(|p| p.ends_with("class_field_type_defs.lua"))
        .cloned()
        .expect("consumer must record the defining file as a deferred dependency");

    // Simulate an edit to the defining file that changes the field's PRECISE type
    // (`plain` now resolves to `number`) while leaving its coarse scan type `any` —
    // so no workspace rebuild would fire. The override feeds the harvester the new
    // text without touching disk or the (already-built) coarse scan.
    let edited_defs = "\
local addonName, ns = ...
---@class CFT_Bar
local Bar = {}
ns.CFT_Bar = Bar
function Bar:Ping() end
---@class CFT_Reg
local Reg = {}
ns.CFT_Reg = Reg
function Reg:Init()
    self.plain = 42
end
";
    pre_globals.document_overrides.write().unwrap().insert(defs_path.clone(), edited_defs.to_string());

    // Without invalidation the memo is stale: the consumer still sees `CFT_Bar`.
    let ty_stale = hover_plain(&pre_globals);
    assert!(ty_stale.contains("CFT_Bar"),
        "before invalidation the memo is stale (expected CFT_Bar), got {ty_stale:?}");

    // Invalidating the defining file drops its memo entries; the next read
    // re-harvests the edited content and sees the new precise type.
    pre_globals.invalidate_deferred_for_file(&defs_path);
    let ty_fresh = hover_plain(&pre_globals);
    assert!(ty_fresh.contains("number") && !ty_fresh.contains("CFT_Bar"),
        "after invalidation r.plain should be number, got {ty_fresh:?}");
}

/// A fresh workspace `PreResolvedGlobals` for `dir` (stubs + scan), so each call
/// starts with no deferred harvests.
fn fresh_workspace_globals(dir: &std::path::Path) -> Arc<PreResolvedGlobals> {
    let mut project_configs = ProjectConfigs::default();
    let scan = lsp::scan_workspace_with_stubs(
        &[dir.to_path_buf()], &mut project_configs, &annotations::StubScanIndex::default(), STUB_GLOBALS.creates_global_specs(),
    );
    let (sc, mut sa, sg, ans, se, ws_callable) =
        (scan.classes, scan.aliases, scan.globals, scan.addon_ns_class_files, scan.events, scan.callable_classes);
    wowlua_ls::annotations::register_event_type_aliases(&mut sa, &se);
    let mut pg = PreResolvedGlobals::build_on_stubs(&STUB_GLOBALS, &sg, &sc, &sa, false, &ans, &ws_callable);
    pg.merge_events(&se);
    pg.set_project_configs(Arc::new(project_configs));
    Arc::new(pg)
}

/// The hover of the local declared on the last line of `dir`/`reader`, analyzed
/// against `pg`.
fn last_local_hover(pg: &Arc<PreResolvedGlobals>, dir: &std::path::Path, reader: &str) -> String {
    let text = std::fs::read_to_string(dir.join(reader)).unwrap();
    let offset = (text.rfind("local ").unwrap() + "local ".len()) as u32;
    let tree = wowlua_ls::syntax::parser::parse(&text);
    let mut a = Analysis::new_with_tree(&tree, Arc::clone(pg), AnalysisConfig::default());
    a.resolve_types();
    a.into_result().hover_at(&tree, offset).expect("hover on the reader's local").type_str
}

#[test]
fn deferred_harvest_independent_of_harvest_order() {
    // A cross-file deferred type must not depend on which harvest happened to run
    // first — under parallel analysis, on thread timing. Each reader is analyzed on a
    // cold memo and again after another reader warmed it:
    //   - `alpha.lua` and `beta.lua` read each other's body-inferred returns, so a
    //     harvest of beta harvests alpha with its read of beta cut;
    //   - `widget.lua`'s `GetOffset` returns a field of its own class, whose harvest
    //     re-analyzes `widget.lua`: a back-edge, which reads the file's own writes of
    //     the field whether or not the field was harvested first (reading that memo
    //     entry once made the return `number` only then);
    //   - a harvest of `Owner` also accumulates the co-located `Helper`, but with
    //     `owner_lib.lua` in progress, which `Helper:Init` reads — so that result must
    //     not be kept for `Helper` (it used to be, making `amount` a bare `table`).
    let dir = std::path::Path::new("tests/deferred-harvest-order");
    for (warm_first, reader, expected) in [
        ("reads_beta.lua", "reads_alpha.lua", "(local) description: string"),
        ("reads_field.lua", "reads_method.lua", "(local) offset: number"),
        ("reads_owner.lua", "reads_helper.lua", "(local) amount: number"),
    ] {
        let cold = last_local_hover(&fresh_workspace_globals(dir), dir, reader);
        let pg = fresh_workspace_globals(dir);
        last_local_hover(&pg, dir, warm_first);
        let warm = last_local_hover(&pg, dir, reader);
        assert_eq!(
            (cold.as_str(), warm.as_str()),
            (expected, expected),
            "{reader}: (cold, after {warm_first})",
        );
    }
}

#[test]
fn deferred_harvest_dense_cycle_is_linear() {
    // Each of the 18 files' un-annotated `Get` reads the next three files' `Get`, so a
    // search through the cycle reaches every file under a different set of files in
    // progress along every path. The cycle must be harvested as one unit: each file
    // analyzed once for discovery and once per round, not once per path.
    let dir = std::path::Path::new("tests/deferred-dense-cycle");
    let pg = fresh_workspace_globals(dir);
    assert_eq!(last_local_hover(&pg, dir, "reader.lua"), "(local) got: any");
    let analyses = pg.deferred_harvests.analyses();
    assert!(analyses <= 5 * 18, "{analyses} harvest analyses for an 18-file cycle");
}

#[test]
fn deferred_harvest_missed_edge_cycle_once() {
    // Each module reads the core cycle, directly or through a helper reading it, and
    // the core reads every module back, but only through the registry's returns,
    // which a discovery analysis cuts. A module's harvest reads the core as
    // harvested before it, so the core cycle is harvested once, not again for each
    // module in progress.
    let dir = std::path::Path::new("tests/deferred-missed-edge");
    let pg = fresh_workspace_globals(dir);
    assert_eq!(last_local_hover(&pg, dir, "reader.lua"), "(local) got: number");
    let analyses = pg.deferred_harvests.analyses();
    assert!(analyses <= 3 * 12, "{analyses} harvest analyses for a 12-file workspace");
}

#[test]
fn crossfile_split_frame_fields() {
    // A field another file's class declares as `Frame`, assigned a frame whose
    // own field another frame of the file writes too, reads that frame — its own
    // view of the field, and the `any` its unknown template adds — not the bare
    // declared class (`refined_class_view` taking a call's object as its class).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/split_frame_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_split_frame_globals() {
    // Two frames of one class written the same field in one file, created under
    // global names: each global keeps its own frame's fields in other files
    // (the created-global harvest reading a per-frame table as its class).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/split_frame_global_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_frame_factory_overlay() {
    // A cross-file factory returning a Frame with extra fields injected on the
    // instance (`frame.DropDown = ...`) carries those fields cross-file as an
    // inline `TableShape` member (`Frame & { DropDown: ... }`): no false
    // `undefined-field`, and the injected fields resolve, hover, and complete
    // with their precise types. A plain factory in its own file keeps the bare
    // `Frame` class (the per-file overlay carries no fields there).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/frame_factory_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_frame_factory_overlay_gotodef() {
    // Go-to-definition on a cross-file injected field — carried by the
    // `Frame & { ... }` TableShape — jumps to the field's *assignment site* in
    // the factory's defining file, for both `recv.field = …` (assignment-style)
    // and `function recv:Method()` (method-style, incl. on the method call). The
    // location precision is what the annotation harness's `def: external` can't
    // assert (it only checks the result is external).
    let user_text = std::fs::read_to_string("tests/crossfile/frame_factory_user.lua").unwrap();
    let defs_text = std::fs::read_to_string("tests/crossfile/frame_factory_defs.lua").unwrap();
    let pre_globals = crossfile_pre_globals_with_stubs("tests/crossfile");

    let tree = wowlua_ls::syntax::parser::parse(&user_text);
    let mut analysis = Analysis::new_with_tree(&tree, Arc::clone(&pre_globals), AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let defs_lines = line_numbers::LinePositions::from(defs_text.as_str());
    // Each case: (byte offset of the field token in the user file, the substring
    // in the defs file whose line is the expected definition target).
    let assert_jumps = |query_at: usize, defs_needle: &str| {
        let def = result.definition_at(&tree, query_at as u32)
            .unwrap_or_else(|| panic!("expected a definition at offset {query_at}"));
        let DefinitionResult::External(loc) = def else {
            panic!("expected an External definition at offset {query_at}");
        };
        assert!(loc.path.ends_with("frame_factory_defs.lua"), "wrong file: {:?}", loc.path);
        let got_line = defs_lines.from_offset(loc.start as usize).0.0 + 1;
        let want_line = defs_lines.from_offset(defs_text.find(defs_needle).unwrap()).0.0 + 1;
        assert_eq!(got_line, want_line, "jumped to defs line {got_line}, expected {want_line} ({defs_needle:?})");
    };

    // Assignment-style: `dropdown.DropDown` → `frame.DropDown = dropdown`.
    assert_jumps(user_text.find("dropdown.DropDown:SetWidth").unwrap() + "dropdown.".len(), "frame.DropDown = dropdown");
    // Method-style, via the method *call*: `dropdown:SetValue(1)` → `function frame:SetValue`.
    assert_jumps(user_text.find("dropdown:SetValue(1)").unwrap() + "dropdown:".len(), "function frame:SetValue");
    // Injected through a local alias (`local f2 = frame; f2.Aliased = …`):
    // `aliased.Aliased` → the aliased write site.
    assert_jumps(user_text.find("aliased.Aliased:SetShown").unwrap() + "aliased.".len(), "f2.Aliased = CreateFrame");
}

#[test]
fn ctor_instance_fields_crossfile() {
    // The fields a constructor sets on a `setmetatable` instance are its class's
    // fields in every file.
    for lua_file in [
        "tests/ctor-instance-fields/user.lua",
        "tests/ctor-instance-fields/defs.lua",
        "tests/ctor-instance-fields/annotated.lua",
        "tests/ctor-instance-fields/factories.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: true,
            scan_dir: Some("tests/ctor-instance-fields"),
        });
    }
}

#[test]
fn ctor_instance_fields_crossfile_gotodef() {
    // A constructor's instance field is defined where the constructor sets it: an
    // entry at its key, a later write at the field it writes.
    let user_text = std::fs::read_to_string("tests/ctor-instance-fields/user.lua").unwrap();
    let defs_text = std::fs::read_to_string("tests/ctor-instance-fields/defs.lua").unwrap();
    let pre_globals = crossfile_pre_globals_with_stubs("tests/ctor-instance-fields");

    let tree = wowlua_ls::syntax::parser::parse(&user_text);
    let mut analysis = Analysis::new_with_tree(&tree, Arc::clone(&pre_globals), AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let assert_jumps = |user_needle: &str, defs_needle: &str| {
        let query_at = user_text.find(user_needle).unwrap() + "h.".len();
        let Some(DefinitionResult::External(loc)) = result.definition_at(&tree, query_at as u32) else {
            panic!("expected an external definition for {user_needle:?}");
        };
        assert!(loc.path.ends_with("defs.lua"), "wrong file: {:?}", loc.path);
        assert_eq!(loc.start as usize, defs_text.find(defs_needle).unwrap(), "{user_needle:?} jumped elsewhere");
    };
    assert_jumps("h.count", "count = 0");
    assert_jumps("h.size", "size = 1");
}

#[test]
fn crossfile_inferred_field_return() {
    // Cross-file lazy resolution of a body-inferred, class-typed field-access
    // return (no @return). The coarse scan yields `any`; the deferred resolver
    // recovers the precise class type for the cross-file caller.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/inferred_field_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_inferred_chain() {
    // Multi-hop cross-file lazy resolution: a no-@return method whose body returns
    // another file's deferred method result. The resolver recurses across files to
    // recover the precise class type (HopWidget?) through both hops.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/hop_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_inferred_cycle() {
    // Mutually-recursive deferred methods across files. The in-progress file guard
    // breaks the back-edge so resolution converges to the coarse `any` fallback
    // instead of looping forever.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/cycle_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_correlated_cases() {
    // Cross-file correlated return "cases": the lazy resolver harvests the precise
    // synthesized return-only overloads so a cross-file caller's hover shows
    // `(number, number)` / `(nil, nil)` (not coarse `(any, any)`), and sibling
    // narrowing reads the same precise overloads.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/correlated_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_merge_narrow() {
    // Regression: cross-file (deferred) correlated sibling narrowing must flow
    // through the post-block BranchMerge. The narrowed `lastIndex` is `number`
    // at the merge point, so `lastIndex - firstIndex` emits no `invalid-op`.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/merge_narrow_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_type_narrows() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/type_narrows_crossfile_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_guard_functions() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/guard_functions_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_dedup_unannotated() {
    // Unannotated duplicate method defs should not create spurious overloads
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/dedup_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_tail_call_returns() {
    // Cross-file tail-call wrapper: no false unbalanced-assignments
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/tail_call_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn tail_call_overload_forwarding() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/tail-call-overloads.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn crossfile_global_ref_field() {
    // Stub function assigned to table field should preserve function type cross-file
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/global_ref_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_callable_field() {
    // Callable class (setmetatable + __call) through table field should not trigger cannot-call
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/callable_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_self_type_field() {
    // `self` in a @field type resolves to the declaring class across files
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/self_type_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_field_fun_completion() {
    // @field fun() types from workspace-scanned classes should be fully materialized,
    // enabling string literal completions and call resolution
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/field_fun_comp_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_and_chain() {
    // And-chaining on addon namespace fields should infer RHS type (not union)
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/and_chain_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_or_chain() {
    // Or-chaining defensive init (`ns.X = ns.X or function()`) resolves as function
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/or_chain_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_local_func_field() {
    // Local function assigned to addon namespace field resolves as function, not table
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/local_func_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_func_literal_field() {
    // Function literal directly assigned to addon namespace field preserves signature
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/func_literal_field_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_local_func_no_leak() {
    // Local function must not leak as a cross-file global
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/local_func_no_leak_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_local_var_no_leak() {
    // A reassigned local variable must not leak as a cross-file global
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/local_var_no_leak_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_infunc_global() {
    // A global created via a bare `X = ...` assignment *inside a function body*
    // must be registered cross-file (no undefined-global false positive on
    // reads), while a function-scoped local reassigned in the same body must
    // still NOT leak as a global.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/infunc_global_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_global_before_local_shadow() {
    // A global assigned before a same-named `local X = X` shadow must still be
    // recognized as a cross-file global (FrameXML money-constant pattern).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/global_before_local_shadow_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_access() {
    // Cross-file private/protected field access diagnostics
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/access_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_return_overload_narrowing() {
    // Cross-file return-only overload sibling narrowing
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/retoverload_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_return_overload_guarded_siblings() {
    // Cross-file tuple-union sibling narrowing where BOTH siblings are directly
    // guarded (truthy early-exit + nil early-exit). The surviving sibling must
    // still narrow to the single compatible tuple-union case and pass a typed
    // parameter without a false-positive type-mismatch. Regression for the
    // deferred-narrowing path skipping doubly-guarded siblings.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/retoverload_guard_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_numlit_tuple_narrowing() {
    // Cross-file number-literal tuple-union narrowing: a `(.., ..) | (0, nil, nil)`
    // return whose failure case is discriminated by the literal `0`. A
    // `if total > 1 and topTime then` guard drops the `0` case (NumCompare on
    // slot 0 + truthy on slot 2), narrowing both siblings to their success types.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/numlit_tuple_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_return_overload_synth() {
    // Cross-file sibling narrowing for SYNTHESIZED correlated return-only
    // overloads (unannotated function whose body matches the bare-return +
    // final multi-return pattern). The call site resolves through
    // PreResolvedGlobals, so synthesis has to happen during workspace scan —
    // the per-file IR synthesis can't reach a cross-file FunctionIndex.
    // Also covers `@return`-suppression (annotated function in the same lib
    // must NOT pick up synthesized overloads).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/retoverload_synth_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn correlated_return_inference_disabled_crossfile() {
    // Workspace-scan synthesis must respect the per-file
    // `inference.correlated_return_overloads` flag. The adjacent
    // `.wowluarc.json` disables synthesis; without the gating, the cross-file
    // call would still pick up synthesized overloads (the per-file flag only
    // gates IR-level synthesis, which doesn't reach external FunctionIndex).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/correlated-return-inference-disabled-crossfile/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/correlated-return-inference-disabled-crossfile"),
    });
}

#[test]
fn crossfile_defclass_subtype() {
    // Test passing a @defclass-created class as argument where parent class is expected.
    // Uses with_stubs: true to exercise build_on_stubs() (the LSP path),
    // not PreResolvedGlobals::build() (the CLI path without stubs).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/defclass_subtype_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_ns_class_field_propagation() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/ns_class_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_ns_class_bare_access() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/ns_class_bare_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_ns_class_field_on_bare_ns() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ns-class-field/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/ns-class-field"),
    });
}

#[test]
fn crossfile_ns_mixin_class_name() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/ns_mixin_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn metatable_type_inference() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/metatable-type-i.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

// A `setmetatable` constructor's writes of the fields its class declares take the
// declared types, through the workspace build: `unknown-field-type` (opted in)
// only on a field the class doesn't declare, which stays an `inject-field`.
#[test]
fn metatable_instance_fields() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/metatable-instance-fields/ctor.lua",
        with_stubs: true,
        scan_dir: Some("tests/metatable-instance-fields"),
    });
}

/// The workspace scan must process files in a canonical order regardless of
/// what `read_dir` hands back, because the order of classes/aliases/globals
/// fed into `PreResolvedGlobals::build_on_stubs` affects duplicate-class
/// precedence and downstream type resolution.
///
/// This test pins down the invariant directly by staging a temp directory
/// with files whose creation order is the reverse of their lexical order —
/// on filesystems where `read_dir` preserves creation order (ext4 with
/// dir_index disabled, apfs, ntfs, etc.), the raw enumeration would hand
/// them back in reverse. The scanner must still emit globals in lexically
/// sorted `source_path` order.
///
/// Plain same-process cross-run equality is too weak to catch this —
/// `read_dir` is often stable within a single mount for the lifetime of a
/// process, so repeating the scan N times doesn't exercise the sort.
#[test]
fn workspace_scan_is_sorted_regardless_of_fs_order() {
    use std::fs;
    use std::path::PathBuf;

    // Unique temp dir per test invocation.
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let tmp_root: PathBuf = std::env::temp_dir().join(format!("wowlua_ls_scanorder_{pid}_{nanos}"));
    fs::create_dir_all(&tmp_root).unwrap();

    // Create files in REVERSE lexical order. On most filesystems, a later
    // `read_dir` will return them in the same creation order, so the
    // un-sorted path iteration would visit `z_last.lua` before `a_first.lua`.
    let names = ["z_last.lua", "m_middle.lua", "a_first.lua"];
    for name in names {
        let path = tmp_root.join(name);
        // Each file defines a unique global function so the scan produces a
        // per-file global entry with a `source_path` we can inspect.
        let global_name = name.strip_suffix(".lua").unwrap().replace('_', "");
        fs::write(&path, format!("function Global_{global_name}() end\n")).unwrap();
    }

    let mut configs = ProjectConfigs::default();
    let scan = lsp::scan_workspace(std::slice::from_ref(&tmp_root), &mut configs);
    let globals = scan.globals;

    let seen_paths: Vec<PathBuf> = globals
        .iter()
        .filter_map(|g| g.source_path.as_ref())
        .filter(|p| p.starts_with(&tmp_root))
        .cloned()
        .collect();

    // Expected lexical order: a_first < m_middle < z_last.
    let expected: Vec<PathBuf> = ["a_first.lua", "m_middle.lua", "z_last.lua"]
        .iter()
        .map(|n| tmp_root.join(n))
        .collect();

    // Cleanup before assert so a failure doesn't leave stale temp files.
    let _ = fs::remove_dir_all(&tmp_root);

    assert_eq!(seen_paths, expected, "scan should visit files in lexical order");
}

#[test]
fn shebang_file_skipped_by_workspace_scan() {
    let mut configs = ProjectConfigs::default();
    let dir = std::path::PathBuf::from("tests");
    let scan = lsp::scan_workspace(&[dir], &mut configs);
    let (classes, globals) = (scan.classes, scan.globals);
    for g in &globals {
        assert!(
            g.source_path.as_ref().is_none_or(|p| !p.ends_with("shebang.lua")),
            "shebang.lua should be skipped by workspace scan, but found global '{}'",
            g.name
        );
    }
    for c in &classes {
        assert!(
            c.def_path.as_ref().is_none_or(|p| !p.ends_with("shebang.lua")),
            "shebang.lua should be skipped by workspace scan, but found class '{}'",
            c.name
        );
    }
}

#[test]
fn shebang_file_produces_no_diagnostics_via_check() {
    let text = std::fs::read_to_string("tests/shebang.lua").unwrap();
    assert!(wowlua_ls::has_shebang(&text), "test file should have a shebang");

    // Parsing it without the shebang check WOULD produce syntax errors —
    // confirms the skip is meaningful.
    let tree = wowlua_ls::syntax::parser::parse(&text);
    assert!(!tree.errors.is_empty(), "shebang file should produce parse errors if not skipped");
}

/// Belt-and-suspenders: same-input scans must produce identical class/alias/
/// global sequences by (name, def_path). This is weaker than a full Debug
/// equality check (HashMap-valued fields like `ClassDecl.field_ranges` have
/// non-deterministic Debug order but don't affect downstream resolution), but
/// it catches regressions that shuffle the order of discovered entries —
/// which *is* what leaks into `PreResolvedGlobals::build_on_stubs`.
#[test]
fn workspace_scan_is_stable_across_invocations() {
    fn fingerprint_classes(cs: &[annotations::ClassDecl]) -> Vec<(String, Option<std::path::PathBuf>)> {
        cs.iter().map(|c| (c.name.clone(), c.def_path.clone())).collect()
    }
    fn fingerprint_aliases(al: &[annotations::AliasDecl]) -> Vec<(String, Option<std::path::PathBuf>)> {
        al.iter().map(|a| (a.name.clone(), a.def_path.clone())).collect()
    }
    fn fingerprint_globals(gs: &[annotations::ExternalGlobal]) -> Vec<(String, Option<std::path::PathBuf>)> {
        gs.iter().map(|g| (g.name.clone(), g.source_path.clone())).collect()
    }

    let mut configs = ProjectConfigs::default();
    let scan = lsp::scan_workspace(
        &[std::path::PathBuf::from("tests/crossfile")],
        &mut configs,
    );
    let (classes, aliases, globals) = (scan.classes, scan.aliases, scan.globals);
    let c_fp = fingerprint_classes(&classes);
    let a_fp = fingerprint_aliases(&aliases);
    let g_fp = fingerprint_globals(&globals);
    for _ in 0..4 {
        let mut configs2 = ProjectConfigs::default();
        let scan2 = lsp::scan_workspace(
            &[std::path::PathBuf::from("tests/crossfile")],
            &mut configs2,
        );
        assert_eq!(c_fp, fingerprint_classes(&scan2.classes), "class discovery order changed between scans");
        assert_eq!(a_fp, fingerprint_aliases(&scan2.aliases), "alias discovery order changed between scans");
        assert_eq!(g_fp, fingerprint_globals(&scan2.globals), "global discovery order changed between scans");
    }
}

#[test]
fn event_hover() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/event-hover/test.lua",
        with_stubs: false,
        scan_dir: Some("tests/event-hover"),
    });
}

#[test]
fn hover_doc_preserves_line_breaks() {
    // Regression: a multi-line `---` doc comment must keep the author's line
    // structure in the (Markdown) hover instead of collapsing onto one line.
    // Adjacent lines get a Markdown hard break ("  \n"); a blank `---` line
    // becomes a paragraph break ("\n\n").
    let src = "\
local Locale = {}
---Gets the locale table.
---Test 2
---
---Test 3
---@return table
function Locale.GetTable() end
";
    let (tree, result) = analyze_source_with_tree(src);
    let offset = src.find("GetTable").unwrap() as u32;
    let hover = result.hover_at(&tree, offset).expect("hover on GetTable");
    assert_eq!(
        hover.doc.as_deref(),
        Some("Gets the locale table.  \nTest 2  \n\nTest 3"),
    );
}

#[test]
fn hover_doc_drops_command_link_only_line() {
    // A doc line that is *only* a (non-lua-doc) command: link strips to empty
    // and must drop out entirely, not leave a spurious paragraph break — so the
    // two real lines stay adjacent. (Authored blank `---` lines, keyed off the
    // pre-strip content, are still kept as paragraph breaks.)
    let src = "\
local M = {}
---First line.
---[click](command:foo.bar)
---Second line.
---@return number
function M.f() end
";
    let (tree, result) = analyze_source_with_tree(src);
    let offset = src.find("M.f").unwrap() as u32 + 2; // the `f`
    let hover = result.hover_at(&tree, offset).expect("hover on M.f");
    assert_eq!(hover.doc.as_deref(), Some("First line.  \nSecond line."));
}

/// Build per-addon namespace tables from scanned globals when addon roots are configured.
/// Mirrors the logic in WorkspaceState::rebuild() for the test harness.
fn build_per_addon_tables_from_globals(
    pg: &mut PreResolvedGlobals,
    globals: &[wowlua_ls::annotations::ExternalGlobal],
    addon_ns_class_files: &wowlua_ls::collections::HashMap<std::path::PathBuf, String>,
    configs: &ProjectConfigs,
) {
    use wowlua_ls::collections::HashMap;
    let addon_roots = configs.addon_roots();
    if addon_roots.is_empty() { return; }
    let mut file_addon_roots: HashMap<std::path::PathBuf, std::path::PathBuf> = HashMap::default();
    for g in globals {
        if let Some(ref path) = g.source_path
            && let Some(root) = configs.addon_root_for(path) {
                file_addon_roots.insert(path.clone(), root.to_path_buf());
            }
    }
    let per_addon_class_names = configs.group_addon_ns_classes_by_root(addon_ns_class_files);
    pg.build_per_addon_tables(&file_addon_roots, &per_addon_class_names, globals);
}

#[test]
fn repeated_analysis_infers_the_same_type() {
    // Regression: analysing the same source twice used to produce different
    // types, because a dynamic `t[key]` unions the field types of `t` by walking
    // a hash map whose iteration order was reseeded per map. That flipped the
    // union's member order — and, when it changed which expression the fixpoint
    // resolved first, whether the type resolved at all — so the same binary
    // reported a diagnostic on one run and not the next.
    let src = "\
local registry = {
    alpha = 1,
    bravo = \"two\",
    charlie = true,
    delta = {},
    echo = 5.5,
}
local function pick(key)
    return registry[key]
end
local picked = pick(\"alpha\")
";
    let offset = src.rfind("picked").unwrap() as u32;
    let first = {
        let (tree, result) = analyze_source_with_tree(src);
        result.hover_at(&tree, offset).expect("hover on picked").type_str
    };
    assert!(first.contains('|'), "expected a union, got `{first}`");
    for _ in 0..8 {
        let (tree, result) = analyze_source_with_tree(src);
        let again = result.hover_at(&tree, offset).expect("hover on picked").type_str;
        assert_eq!(again, first, "inferred type differs between analyses of the same source");
    }
}

fn analyze_source_with_tree(source: &str) -> (wowlua_ls::syntax::tree::SyntaxTree, AnalysisResult) {
    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(
        &tree,
        pre_globals,
        AnalysisConfig {
            framexml_enabled: false,
            allowed_read_globals: Default::default(),
            allowed_write_globals: Default::default(),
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
        },
    );
    analysis.resolve_types();
    let result = analysis.into_result();
    (tree, result)
}

fn find_sym<'a>(symbols: &'a [DocumentSymbolEntry], name: &str) -> &'a DocumentSymbolEntry {
    symbols.iter().find(|s| s.name == name)
        .unwrap_or_else(|| panic!("symbol '{}' not found in {:?}", name,
            symbols.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()))
}

// Regression: a class-type-param constraint violation on a `@param` must
// underline only the parameter's name token, not the entire enclosing function
// definition (which `def_node` spans).
#[test]
fn generic_constraint_mismatch_narrows_to_param_token() {
    let src = "\
---@class Animal
local Animal = {}

---@class Cage<T: Animal>
local Cage = {}

---@param thecage Cage<number>
function UseCage(thecage) end
";
    let (tree, analysis) = analyze_source_with_tree(src);
    let diag = analysis.run_diagnostics(&tree).into_iter()
        .find(|d| d.code == "generic-constraint-mismatch")
        .expect("expected a generic-constraint-mismatch diagnostic");
    let span = &src[diag.start..diag.end];
    assert_eq!(
        span, "thecage",
        "diagnostic should underline just the parameter token, got {:?}", span
    );
}

#[test]
fn call_hierarchy() {
    let text = std::fs::read_to_string("tests/call-hierarchy.lua").unwrap();
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let tree = wowlua_ls::syntax::parser::parse(&text);
    let mut a = Analysis::new_with_tree(
        &tree, Arc::clone(&pre_globals), AnalysisConfig::default(),
    );
    a.resolve_types();
    let result = a.into_result();

    // call_hierarchy_item_at: cursor on `helper` definition (line 14, 0-indexed)
    let offset = types::position_to_offset(&text, 13, 16);
    let (func_idx, display) = result.call_hierarchy_item_at(&tree, offset)
        .expect("should find call hierarchy item at `helper` definition");
    assert_eq!(display, "helper");

    // call_hierarchy_item_at: cursor on method definition `CHFoo:greet`
    let offset = types::position_to_offset(&text, 5, 15);
    let (greet_idx, greet_display) = result.call_hierarchy_item_at(&tree, offset)
        .expect("should find call hierarchy item at `CHFoo:greet`");
    assert_eq!(greet_display, "CHFoo:greet");

    // call_hierarchy_display_name: method vs function
    let helper_display = result.call_hierarchy_display_name(func_idx, "helper");
    assert_eq!(helper_display, "helper");
    let greet_display2 = result.call_hierarchy_display_name(greet_idx, "greet");
    assert_eq!(greet_display2, "CHFoo:greet");

    // outgoing_calls: `caller_a` calls `helper` twice
    let offset = types::position_to_offset(&text, 17, 16);
    let (caller_a_idx, _) = result.call_hierarchy_item_at(&tree, offset)
        .expect("should find caller_a");
    let outgoing = result.outgoing_calls_from_function(caller_a_idx);
    assert_eq!(outgoing.len(), 1, "caller_a calls one distinct function: {:?}",
        outgoing.iter().map(|o| &o.name).collect::<Vec<_>>());
    assert_eq!(outgoing[0].name, "helper");
    assert_eq!(outgoing[0].call_ranges.len(), 2, "helper is called twice in caller_a");

    // outgoing_calls: `nested_example` calls helper + caller_a directly,
    // but NOT the helper(50) inside the inner anonymous function
    let offset = types::position_to_offset(&text, 26, 16);
    let (nested_idx, _) = result.call_hierarchy_item_at(&tree, offset)
        .expect("should find nested_example");
    let outgoing = result.outgoing_calls_from_function(nested_idx);
    let names: Vec<&str> = outgoing.iter().map(|o| o.name.as_str()).collect();
    assert!(names.contains(&"helper"), "nested_example should call helper directly: {:?}", names);
    assert!(names.contains(&"caller_a"), "nested_example should call caller_a: {:?}", names);
    let helper_calls: Vec<_> = outgoing.iter().filter(|o| o.name == "helper").collect();
    assert_eq!(helper_calls.len(), 1, "helper should be grouped once in nested_example");
    assert_eq!(helper_calls[0].call_ranges.len(), 1,
        "only the direct helper(40) call, not the nested helper(50)");

    // outgoing_calls: `CHFoo:wave` calls `self:greet`
    let offset = types::position_to_offset(&text, 9, 15);
    let (wave_idx, wave_display) = result.call_hierarchy_item_at(&tree, offset)
        .expect("should find CHFoo:wave");
    assert_eq!(wave_display, "CHFoo:wave");
    let outgoing = result.outgoing_calls_from_function(wave_idx);
    assert_eq!(outgoing.len(), 1, "wave calls one function: {:?}",
        outgoing.iter().map(|o| &o.name).collect::<Vec<_>>());
    assert_eq!(outgoing[0].name, "CHFoo:greet");

    // call_sites_for_function: `helper` is called 5 times total
    let sites = result.call_sites_for_function(func_idx);
    assert_eq!(sites.len(), 5, "helper is called 5 times total: {:?}",
        sites.iter().map(|s| s.call_range).collect::<Vec<_>>());

    // Verify enclosing functions are correct
    let caller_a_sites: Vec<_> = sites.iter()
        .filter(|s| s.enclosing_func == Some(caller_a_idx))
        .collect();
    assert_eq!(caller_a_sites.len(), 2, "2 calls to helper inside caller_a");
    let nested_sites: Vec<_> = sites.iter()
        .filter(|s| s.enclosing_func == Some(nested_idx))
        .collect();
    assert_eq!(nested_sites.len(), 1, "1 direct call to helper inside nested_example");

    // enclosing_function_at: offset inside caller_b body
    let offset = types::position_to_offset(&text, 23, 4);
    let enc = result.enclosing_function_at(offset);
    assert!(enc.is_some(), "should find enclosing function at helper(30) in caller_b");
    let enc_display = result.call_hierarchy_display_name(enc.unwrap(), "caller_b");
    assert_eq!(enc_display, "caller_b");
}

#[test]
fn type_hierarchy() {
    let text = std::fs::read_to_string("tests/type-hierarchy.lua").unwrap();
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let tree = wowlua_ls::syntax::parser::parse(&text);
    let mut a = Analysis::new_with_tree(
        &tree, Arc::clone(&pre_globals), AnalysisConfig::default(),
    );
    a.resolve_types();
    let result = a.into_result();

    // Cursor on "THAnimal" in `---@class THAnimal` (line 3, 0-indexed: "---@class THAnimal")
    // The comment is on line 2 (0-indexed). The class name starts at offset 10 ("---@class ").
    let offset = types::position_to_offset(&text, 2, 10);
    let class_name = result.type_hierarchy_class_at(&tree, offset)
        .expect("should find class name at ---@class THAnimal");
    assert_eq!(class_name, "THAnimal");

    // Cursor on "THDog" in `---@class THDog: THAnimal`
    let offset = types::position_to_offset(&text, 5, 10);
    let class_name = result.type_hierarchy_class_at(&tree, offset)
        .expect("should find class name at ---@class THDog");
    assert_eq!(class_name, "THDog");

    // Cursor on "THAnimal" in `---@class THDog: THAnimal` (the parent reference)
    let offset = types::position_to_offset(&text, 5, 17);
    let class_name = result.type_hierarchy_class_at(&tree, offset)
        .expect("should find parent class name THAnimal in annotation");
    assert_eq!(class_name, "THAnimal");

    // Cursor on "THAnimal" in `    ---@type THAnimal` (line 15, 0-indexed)
    // "    ---@type " is 13 chars, so "T" of "THAnimal" is at column 13.
    let offset = types::position_to_offset(&text, 15, 13);
    let class_name = result.type_hierarchy_class_at(&tree, offset)
        .expect("should find class name in ---@type annotation");
    assert_eq!(class_name, "THAnimal");

    // Not on a class: cursor on a keyword should return None
    let offset = types::position_to_offset(&text, 3, 0); // "local"
    assert!(result.type_hierarchy_class_at(&tree, offset).is_none(),
        "should return None when cursor is not on a class name");
}

#[test]
fn inlay_hints() {
    for lua_file in ["tests/inlay-hints/inlay_hints.lua", "tests/inlay-hints/top_of_file.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file,
            with_stubs: false,
            scan_dir: None,
        });
    }
}

#[test]
fn document_symbols() {
    let (tree, result) = analyze_source_with_tree(r#"
---@class MyClass
local MyClass = {}

---@param x number
---@return string
function MyClass:DoThing(x)
    return tostring(x)
end

function MyClass.StaticHelper()
end

local function helper()
end

MY_GLOBAL = 42

---@class AnotherClass
local AnotherClass = {}

function AnotherClass:Run()
end
"#);
    let symbols = result.document_symbols(&tree);

    // Should have top-level entries for: MyClass, AnotherClass, helper, MY_GLOBAL
    let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"MyClass"), "missing MyClass, got: {:?}", names);
    assert!(names.contains(&"AnotherClass"), "missing AnotherClass, got: {:?}", names);
    assert!(names.contains(&"helper"), "missing helper, got: {:?}", names);
    assert!(names.contains(&"MY_GLOBAL"), "missing MY_GLOBAL, got: {:?}", names);

    // MyClass should be a Class with method children
    let my_class = find_sym(&symbols, "MyClass");
    assert_eq!(my_class.kind, DocumentSymbolKind::Class);
    let child_names: Vec<&str> = my_class.children.iter().map(|c| c.name.as_str()).collect();
    assert!(child_names.contains(&"DoThing"), "MyClass missing DoThing, got: {:?}", child_names);
    assert!(child_names.contains(&"StaticHelper"), "MyClass missing StaticHelper, got: {:?}", child_names);

    // DoThing should be Method, StaticHelper should be Function
    let do_thing = find_sym(&my_class.children, "DoThing");
    assert_eq!(do_thing.kind, DocumentSymbolKind::Method);
    let static_helper = find_sym(&my_class.children, "StaticHelper");
    assert_eq!(static_helper.kind, DocumentSymbolKind::Function);

    // AnotherClass should also be a Class with Run as a method
    let another = find_sym(&symbols, "AnotherClass");
    assert_eq!(another.kind, DocumentSymbolKind::Class);
    assert!(another.children.iter().any(|c| c.name == "Run"),
        "AnotherClass missing Run, got: {:?}", another.children.iter().map(|c| c.name.as_str()).collect::<Vec<_>>());

    // helper should be a Function
    assert_eq!(find_sym(&symbols, "helper").kind, DocumentSymbolKind::Function);

    // MY_GLOBAL should be a Variable
    assert_eq!(find_sym(&symbols, "MY_GLOBAL").kind, DocumentSymbolKind::Variable);

    // Symbols should be sorted by position
    let positions: Vec<u32> = symbols.iter().map(|s| s.range_start()).collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(positions, sorted, "symbols should be sorted by file position");

    // Function detail should include signature info with return type
    let detail = do_thing.detail.as_ref().expect("DoThing should have detail");
    assert!(detail.contains("DoThing"), "detail should contain name, got: {}", detail);
    assert!(detail.contains("x: number"), "detail should contain param type, got: {}", detail);
    assert!(detail.contains("string"), "detail should contain return type, got: {}", detail);
}

#[test]
fn document_symbols_deprecated() {
    let (tree, result) = analyze_source_with_tree(r#"
---@class Svc
local Svc = {}

---@deprecated Use NewMethod instead
function Svc:OldMethod()
end

function Svc:NewMethod()
end
"#);
    let symbols = result.document_symbols(&tree);
    let svc = find_sym(&symbols, "Svc");
    let old = find_sym(&svc.children, "OldMethod");
    assert!(old.deprecated, "OldMethod should be deprecated");
    let new = find_sym(&svc.children, "NewMethod");
    assert!(!new.deprecated, "NewMethod should not be deprecated");
}

#[test]
fn document_symbols_class_no_methods() {
    let (tree, result) = analyze_source_with_tree(r#"
---@class EmptyClass
local EmptyClass = {}
"#);
    let symbols = result.document_symbols(&tree);
    let cls = find_sym(&symbols, "EmptyClass");
    assert_eq!(cls.kind, DocumentSymbolKind::Class);
    assert!(cls.children.is_empty(), "empty class should have no children");
}

#[test]
fn document_symbols_non_class_table() {
    let (tree, result) = analyze_source_with_tree(r#"
local MyAddon = {}

function MyAddon:OnEvent(event)
end

function MyAddon.Init()
end
"#);
    let symbols = result.document_symbols(&tree);
    let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"MyAddon"), "missing MyAddon, got: {:?}", names);
    let addon = find_sym(&symbols, "MyAddon");
    let child_names: Vec<&str> = addon.children.iter().map(|c| c.name.as_str()).collect();
    assert!(child_names.contains(&"OnEvent"), "MyAddon missing OnEvent, got: {:?}", child_names);
    assert!(child_names.contains(&"Init"), "MyAddon missing Init, got: {:?}", child_names);
    let on_event = find_sym(&addon.children, "OnEvent");
    assert_eq!(on_event.kind, DocumentSymbolKind::Method);
    let init = find_sym(&addon.children, "Init");
    assert_eq!(init.kind, DocumentSymbolKind::Function);
}

#[test]
fn document_symbols_nested_blocks() {
    let (tree, result) = analyze_source_with_tree(r#"
local function outer()
    local function inner()
        local x = 1
    end
    if true then
        for i = 1, 10 do
            local y = i
        end
    else
        while false do
            break
        end
    end
end
"#);
    let symbols = result.document_symbols(&tree);
    let outer = find_sym(&symbols, "outer");
    assert_eq!(outer.kind, DocumentSymbolKind::Function);

    // Nested function should be a child of outer
    let inner = find_sym(&outer.children, "inner");
    assert_eq!(inner.kind, DocumentSymbolKind::Function);

    // if branch should be a child of outer
    let if_block = outer.children.iter().find(|c| c.name.starts_with("if")).unwrap();
    assert_eq!(if_block.kind, DocumentSymbolKind::Block);

    // for loop should be a child of the if branch
    let for_block = if_block.children.iter().find(|c| c.name.starts_with("for")).unwrap();
    assert_eq!(for_block.kind, DocumentSymbolKind::Block);
    assert!(for_block.name.contains("i"), "for block name should contain loop var, got: {}", for_block.name);

    // else branch should be a child of outer
    let else_block = outer.children.iter().find(|c| c.name == "else").unwrap();
    assert_eq!(else_block.kind, DocumentSymbolKind::Block);

    // while loop should be a child of else
    let while_block = else_block.children.iter().find(|c| c.name.starts_with("while")).unwrap();
    assert_eq!(while_block.kind, DocumentSymbolKind::Block);
}

#[test]
fn document_symbols_range_encompasses_children() {
    // Regression: parent symbol range must encompass all children for sticky scroll
    let (tree, result) = analyze_source_with_tree(r#"
---@class Svc
local Svc = {}

function Svc:Alpha()
    local x = 1
end

function Svc:Beta()
    local y = 2
end
"#);
    let symbols = result.document_symbols(&tree);
    let svc = find_sym(&symbols, "Svc");
    assert_eq!(svc.kind, DocumentSymbolKind::Class);
    assert!(!svc.children.is_empty(), "Svc should have children");

    // The class range must extend to at least the end of its last method child
    let max_child_end = svc.children.iter().map(|c| c.range_end()).max().unwrap();
    assert!(svc.range_end() >= max_child_end,
        "class range end ({}) must be >= last child end ({})", svc.range_end(), max_child_end);
}

#[test]
fn document_symbols_non_class_table_range_encompasses_children() {
    // Non-@class table with methods: range must cover methods for sticky scroll
    let (tree, result) = analyze_source_with_tree(r#"
local MyAddon = {}

function MyAddon:Init()
end

function MyAddon:Run()
    for i = 1, 10 do
        print(i)
    end
end
"#);
    let symbols = result.document_symbols(&tree);
    let addon = find_sym(&symbols, "MyAddon");
    assert!(!addon.children.is_empty(), "MyAddon should have children");

    let max_child_end = addon.children.iter().map(|c| c.range_end()).max().unwrap();
    assert!(addon.range_end() >= max_child_end,
        "table range end ({}) must be >= last child end ({})", addon.range_end(), max_child_end);
}

#[test]
fn workspace_symbol_search() {
    use lsp_types::SymbolKind;

    let mut configs = ProjectConfigs::default();
    let scan_dir = std::env::current_dir().unwrap().join("tests/workspace-symbol");
    let scan = lsp::scan_workspace(
        &[scan_dir],
        &mut configs,
    );
    let (classes, aliases, globals, addon_ns, events, ws_callable) = (scan.classes, scan.aliases, scan.globals, scan.addon_ns_class_files, scan.events, scan.callable_classes);
    let implicit_protected = false;
    let mut pg = PreResolvedGlobals::build(&globals, &classes, &aliases, implicit_protected, &addon_ns, &ws_callable);
    pg.merge_events(&events);
    let pre = Arc::new(pg);

    // Search for a global function
    let results = lsp::search_workspace_symbols("GlobalHelper", &pre);
    assert!(!results.is_empty(), "expected GlobalHelper in workspace symbols");
    let func = results.iter().find(|s| s.name == "GlobalHelper").expect("GlobalHelper not found");
    assert_eq!(func.kind, SymbolKind::FUNCTION);

    // Search for a global variable
    let results = lsp::search_workspace_symbols("GLOBAL_VERSION", &pre);
    let var = results.iter().find(|s| s.name == "GLOBAL_VERSION").expect("GLOBAL_VERSION not found");
    assert_eq!(var.kind, SymbolKind::VARIABLE);

    // Search for a class
    let results = lsp::search_workspace_symbols("MyWidget", &pre);
    let cls = results.iter().find(|s| s.name == "MyWidget" && s.kind == SymbolKind::CLASS)
        .expect("MyWidget class not found");
    assert_eq!(cls.kind, SymbolKind::CLASS);

    // Search for a method by qualified name
    let results = lsp::search_workspace_symbols("Show", &pre);
    let method = results.iter().find(|s| s.name == "MyWidget:Show")
        .expect("MyWidget:Show not found");
    assert_eq!(method.kind, SymbolKind::METHOD);
    assert_eq!(method.container_name.as_deref(), Some("MyWidget"));

    // Case-insensitive matching
    let results = lsp::search_workspace_symbols("mywidget", &pre);
    assert!(results.iter().any(|s| s.name == "MyWidget"), "case-insensitive class search failed");

    // Empty query matches everything
    let results = lsp::search_workspace_symbols("", &pre);
    assert!(results.len() >= 4, "empty query should return all workspace symbols, got {}", results.len());

    // Results are sorted by name
    let names: Vec<&str> = results.iter().map(|s| s.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "results should be sorted by name");

    // Verify no duplicate class entries (class-typed globals vs @class declarations)
    let class_count = results.iter().filter(|s| s.name == "MyWidget").count();
    assert_eq!(class_count, 1, "MyWidget should appear exactly once, not duplicated");

    // Stub symbols should not appear (test without stubs, so stub_symbols_end == 0,
    // but verify no entries with non-absolute paths leaked through)
    for s in &results {
        assert!(s.location.uri.as_str().starts_with("file:///"),
            "all locations should be absolute file:// URIs, got: {:?}", s.location.uri);
    }
}

#[test]
fn workspace_symbol_with_stubs_excludes_api() {
    use lsp_types::SymbolKind;

    let mut configs = ProjectConfigs::default();
    let scan_dir = std::env::current_dir().unwrap().join("tests/workspace-symbol");
    let scan = lsp::scan_workspace(
        &[scan_dir],
        &mut configs,
    );
    let (classes, aliases, globals, addon_ns, events, ws_callable) = (scan.classes, scan.aliases, scan.globals, scan.addon_ns_class_files, scan.events, scan.callable_classes);
    let stub_pre = &*STUB_GLOBALS;
    let implicit_protected = false;
    let mut pg = PreResolvedGlobals::build_on_stubs(stub_pre, &globals, &classes, &aliases, implicit_protected, &addon_ns, &ws_callable);
    pg.merge_events(&events);
    let pre = Arc::new(pg);

    // Our workspace function should appear
    let results = lsp::search_workspace_symbols("GlobalHelper", &pre);
    assert!(results.iter().any(|s| s.name == "GlobalHelper"),
        "workspace function should appear with stubs loaded");

    // Stub API functions (e.g. CreateFrame) should NOT appear
    let results = lsp::search_workspace_symbols("CreateFrame", &pre);
    assert!(!results.iter().any(|s| s.name == "CreateFrame"),
        "stub API function CreateFrame should be excluded from workspace symbols");

    // Stub classes (e.g. Frame) should NOT appear
    let results = lsp::search_workspace_symbols("Frame", &pre);
    let frame_classes: Vec<_> = results.iter()
        .filter(|s| s.name == "Frame" && s.kind == SymbolKind::CLASS)
        .collect();
    assert!(frame_classes.is_empty(),
        "stub class Frame should be excluded from workspace symbols");

    // Our workspace classes should still appear
    let results = lsp::search_workspace_symbols("MyWidget", &pre);
    assert!(results.iter().any(|s| s.name == "MyWidget" && s.kind == SymbolKind::CLASS),
        "workspace class MyWidget should appear with stubs loaded");

    // And their methods
    let results = lsp::search_workspace_symbols("Show", &pre);
    assert!(results.iter().any(|s| s.name == "MyWidget:Show" && s.kind == SymbolKind::METHOD),
        "workspace method MyWidget:Show should appear with stubs loaded");
}

#[test]
fn code_lens() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/code-lens.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn code_lens_disabled() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/code-lens-disabled/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

/// Regression: code lens "N usages" for a class method that is only defined
/// (never called) was showing "1 usage" because the definition-site Name token
/// was not filtered out for `ReferenceTarget::Field` when `include_declaration`
/// was false.
#[test]
fn code_lens_field_usage_excludes_declaration() {
    let src = r#"
---@class Widget
local Widget = {}

function Widget:doStuff()
    return 1
end

-- doStuff is never called — usage count should be 0
"#;
    let tree = wowlua_ls::syntax::parser::parse(src);
    let empty_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, empty_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let targets = result.code_lens_targets(&tree);
    let target = targets.iter().find(|t| t.name == "doStuff")
        .expect("doStuff should be a code lens target");

    // Simulate what code lens resolve does: find references with include_declaration=false
    let ref_target = result.reference_target_at(&tree, target.name_offset)
        .expect("should resolve reference target at doStuff");
    let refs = result.references_for_target(&tree, &ref_target, false, false);
    assert!(
        refs.is_empty(),
        "doStuff has no callers, but references_for_target(include_declaration=false) returned {} results",
        refs.len()
    );

    // With include_declaration=true, should find exactly 1 (the definition)
    let refs_with_decl = result.references_for_target(&tree, &ref_target, true, false);
    assert_eq!(
        refs_with_decl.len(), 1,
        "doStuff definition should appear once with include_declaration=true"
    );
}

#[test]
fn code_lens_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/code_lens_child.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn call_hierarchy_crossfile_outgoing() {
    let user_path = "tests/crossfile/call_hierarchy_user.lua";
    let user_text = std::fs::read_to_string(user_path).unwrap();

    // Build pre_globals with stubs + workspace scan (mirrors real LSP path).
    let mut project_configs = ProjectConfigs::default();
    let scan_dir = std::env::current_dir().unwrap().join("tests/crossfile");
    let scan = lsp::scan_workspace(
        &[scan_dir], &mut project_configs,
    );
    let (sc, sa, sg, ans, se, ws_callable) = (scan.classes, scan.aliases, scan.globals, scan.addon_ns_class_files, scan.events, scan.callable_classes);
    let stub_pre = &*STUB_GLOBALS;
    let mut pre_globals_val = PreResolvedGlobals::build_on_stubs(stub_pre, &sg, &sc, &sa, false, &ans, &ws_callable);
    pre_globals_val.merge_events(&se);
    let pre_globals = Arc::new(pre_globals_val);

    // Analyze the user file.
    let tree = wowlua_ls::syntax::parser::parse(&user_text);
    let mut a = Analysis::new_with_tree(
        &tree, Arc::clone(&pre_globals), AnalysisConfig::default(),
    );
    a.resolve_types();
    let result = a.into_result();

    // Find the `DoWork` function (line 5, 0-indexed).
    let offset = types::position_to_offset(&user_text, 4, 10);
    let (do_work_idx, display) = result.call_hierarchy_item_at(&tree, offset)
        .expect("should find call hierarchy item at `DoWork`");
    assert_eq!(display, "DoWork");

    // Get outgoing calls from DoWork.
    let outgoing = result.outgoing_calls_from_function(do_work_idx);
    let names: Vec<&str> = outgoing.iter().map(|o| o.name.as_str()).collect();

    // Cross-file workspace functions should appear in outgoing calls with correct names.
    assert!(names.contains(&"CHLib:Double"),
        "outgoing should include CHLib:Double, got: {:?}", names);
    assert!(names.contains(&"CHLib.GetLen"),
        "outgoing should include CHLib.GetLen, got: {:?}", names);
    assert!(names.contains(&"GlobalAdd"),
        "outgoing should include GlobalAdd, got: {:?}", names);
    assert!(names.contains(&"UtilLib.GetLength"),
        "outgoing should include UtilLib.GetLength, got: {:?}", names);

    // Verify function_locations is populated for external outgoing calls.
    // This mirrors what handle_outgoing_calls does in the LSP handler.
    for call in &outgoing {
        assert!(pre_globals.has_function_location(call.func_idx),
            "function_locations should have entry for '{}' (idx={})",
            call.name, call.func_idx);
    }
}

#[test]
fn multi_addon_namespace_isolation_shared_p() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-shared/AddonP/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-shared"),
    });
}

#[test]
fn multi_addon_namespace_isolation_shared_q() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-shared/AddonQ/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-shared"),
    });
}

// Two `@class`-annotated namespaces (`U_NS`/`V_NS`) each assign a same-named
// `Util` field a differently-typed `@class` local (`U_Util`/`V_Util`). The
// combined addon-ns table collapses a field NAME to a single type; the per-addon
// build must instead take each addon's OWN write type so `ns.Util` resolves to
// its own `X_Util` on the `X_NS` class (not the sibling's). The `_u` file also
// covers that a namespace *method* with a `@return` keeps its function field
// type (not re-typed to its return type by the isolation pass).
#[test]
fn multi_addon_ns_field_type_isolation_u() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield/AddonU/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield"),
    });
}

#[test]
fn multi_addon_ns_field_type_isolation_v() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield/AddonV/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield"),
    });
}

// The `ns.Util = Util` assignment (the `field-type-mismatch` regression) lives in
// the `shared.lua` files, not `user.lua` — and `run_annotation_tests` only
// diagnostic-checks its `lua_file`. Target the `shared.lua` files directly so a
// re-leaked sibling type would fire `field-type-mismatch` there and fail (the
// harness checks diagnostics exhaustively; these files assert none).
#[test]
fn multi_addon_ns_field_type_isolation_shared_u() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield/AddonU/shared.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield"),
    });
}

#[test]
fn multi_addon_ns_field_type_isolation_shared_v() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield/AddonV/shared.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield"),
    });
}

// One addon root types a namespace field (a `@class` local, an inline `---@class`,
// a `---@type`) that its sibling writes a plain table, in both directions. The
// combined namespace table holds the typed write's type; the sibling's copy must be
// typed by its own writes, or its write is checked against the other addon's type
// (`field-type-mismatch`, `missing-fields`) and its reads take that type. A sibling
// filling its own same-named table from other files (`util.lua`, `more.lua`) keeps
// those members, which stay off the typed addon's class; two declarations in one
// addon keep what it writes through the field; a nested addon root (`Plugin/`)
// types only its own copy. The `data.lua`/`util.lua`/`more.lua` files are
// diagnostic-checked (their writes), the `user.lua` files' hovers check each addon
// reads its own types.
#[test]
fn multi_addon_ns_field_literal_beside_typed_a_data() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield-literal/AddonA/data.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield-literal"),
    });
}

#[test]
fn multi_addon_ns_field_literal_beside_typed_a_user() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield-literal/AddonA/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield-literal"),
    });
}

#[test]
fn multi_addon_ns_field_literal_beside_typed_b_data() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield-literal/AddonB/data.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield-literal"),
    });
}

#[test]
fn multi_addon_ns_field_literal_beside_typed_b_user() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield-literal/AddonB/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield-literal"),
    });
}

#[test]
fn multi_addon_ns_field_literal_beside_typed_a_more() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield-literal/AddonA/more.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield-literal"),
    });
}

#[test]
fn multi_addon_ns_field_literal_beside_typed_b_util() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield-literal/AddonB/util.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield-literal"),
    });
}

#[test]
fn multi_addon_ns_field_literal_beside_typed_nested_root() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-nsfield-literal/AddonB/Plugin/list.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-nsfield-literal"),
    });
}

// A pure `@class`/`@field` addon (no runtime `ns.x = ...` writes) emits no
// global, so its root must be seeded into the per-addon set from the declared
// class names — otherwise it gets no isolated table and re-leaks the combined one.
#[test]
fn multi_addon_namespace_isolation_classonly_e() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-classonly/AddonE/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-classonly"),
    });
}

#[test]
fn multi_addon_namespace_isolation_classonly_f() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-classonly/AddonF/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-classonly"),
    });
}

// Two isolated roots sharing one `@class` name map to a single shared table;
// the cross-addon-leak strip must run once against the union of claimants so it
// never erases either addon's exclusive fields.
#[test]
fn multi_addon_shared_class_name_g() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-sharedclass/AddonG/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-sharedclass"),
    });
}

#[test]
fn multi_addon_shared_class_name_h() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-sharedclass/AddonH/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-sharedclass"),
    });
}

#[test]
fn multi_addon_shared_class_name_unrelated_i() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-sharedclass/AddonI/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-sharedclass"),
    });
}

#[test]
fn multi_addon_namespace_method_receiver() {
    // A method defined through AddonA's namespace takes AddonA's namespace as its
    // `self`, not the combined table holding AddonB's fields too.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon-receivers/AddonA/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon-receivers"),
    });
}

#[test]
fn multi_addon_namespace_isolation() {
    // AddonA should see its own namespace fields but NOT AddonB's
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon/AddonA/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon"),
    });
}

#[test]
fn multi_addon_namespace_isolation_b() {
    // AddonB should see its own namespace fields but NOT AddonA's
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon/AddonB/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon"),
    });
}

#[test]
fn multi_addon_class_isolation_c() {
    // AddonC uses @class on its namespace — should see its own fields but NOT AddonD's
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon/AddonC/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon"),
    });
}

#[test]
fn multi_addon_class_isolation_d() {
    // AddonD uses @class on its namespace — should see its own fields but NOT AddonC's
    run_annotation_tests(&TestConfig {
        lua_file: "tests/multi-addon/AddonD/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/multi-addon"),
    });
}

#[test]
fn crossfile_duplicate_method_overload() {
    // Two function definitions with different @param annotations (AceConsole:Print pattern)
    // should synthesize overloads so the varargs fallback is available at call sites.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/dupmethod_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_bare_vararg_method() {
    // A cross-file method with a bare `...` (no `@param ...` type) must hover
    // with a plain `...`, not `...: ` — the workspace scan's empty annotation
    // sentinel for the vararg slot must be treated as absent.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/bare_vararg_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_meta_types() {
    // Types (@alias, @class) defined in a @meta file should not produce
    // undefined-doc-name warnings when used in other files.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/meta_types_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_local_to_ns_field() {
    // Local variable assigned from function call, then assigned to namespace field,
    // should propagate the function call's return type cross-file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/local_to_ns_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_vararg_class_enum() {
    // @class on reassignment of vararg-destructured local (local name, AddOn = ...)
    // should still track class_vars so @enum fields are visible cross-file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/vararg_class_enum_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn crossfile_string_enum_alias_union() {
    // Regression: cross-file string enum's enum_kind must be finalized to String
    // so that EnumType | StringAlias is assignable to EnumType (no type-mismatch).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/crossfile/string_enum_alias_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/crossfile"),
    });
}

#[test]
fn expression_type() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/expression-type/test.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn xml_frames() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/xml-frames/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/xml-frames"),
    });
}

#[test]
fn self_field_mixin() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/self-field-mixin/consumer.lua",
        with_stubs: true,
        scan_dir: Some("tests/self-field-mixin"),
    });
}

#[test]
fn field_self_or_assign() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/field-self-or-assign.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn inherited_field_harvest() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/inherited-field-harvest/sub.lua",
        with_stubs: true,
        scan_dir: Some("tests/inherited-field-harvest"),
    });
}

#[test]
fn constructor_twin() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/constructor-twin/consts.lua",
        with_stubs: true,
        scan_dir: Some("tests/constructor-twin"),
    });
}

#[test]
fn constructor_call_entries_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/constructor-twin/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/constructor-twin"),
    });
}

#[test]
fn ctor_entries_crossfile() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ctor-entries/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/ctor-entries"),
    });
}

#[test]
fn ctor_entries_defining_file() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ctor-entries/defs.lua",
        with_stubs: true,
        scan_dir: Some("tests/ctor-entries"),
    });
}

#[test]
fn ctor_entries_cold_build() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/ctor-entries/cold_user.lua",
        with_stubs: false,
        scan_dir: Some("tests/ctor-entries"),
    });
}

#[test]
fn ctor_entries_defining_file_reads_own_methods() {
    // The defining file reads its constructor's methods from its own definitions,
    // so it never harvests itself to type them (`overlay_ctor_functions`), nor the
    // methods it defines on a local table after exporting it.
    let dir = std::path::Path::new("tests/ctor-entries");
    let pg = fresh_workspace_globals(dir);
    assert_eq!(last_local_hover(&pg, dir, "defs.lua"), "(local) label: string");
    assert_eq!(pg.deferred_harvests.analyses(), 0);
}

#[test]
fn map_dot_access() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/map-dot-access.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn field_hover_fallback() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/field-hover-fallback.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

// `Mixin(self.field, M)` augments a field's type with the mixin (`Frame & M`) so
// the mixin's methods resolve on every read of the field (same-method and from
// sibling methods), the same outcome the plain-local `Mixin(f, M)` form gives.
// Three cases:
//   host.lua      — addon-ns mixin table (no `@class`), same-file cross-method
//   classhost.lua — `@class` mixin, same-file cross-method
//   reader.lua    — `Mixin(tbl.field, M)` on a function-local table
#[test]
fn mixin_self_field_addon_ns() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/mixin-self-field/host.lua",
        with_stubs: true,
        scan_dir: Some("tests/mixin-self-field"),
    });
}

#[test]
fn mixin_self_field_class() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/mixin-self-field/classhost.lua",
        with_stubs: true,
        scan_dir: Some("tests/mixin-self-field"),
    });
}

#[test]
fn mixin_self_field_local_table() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/mixin-self-field/reader.lua",
        with_stubs: true,
        scan_dir: Some("tests/mixin-self-field"),
    });
}

#[test]
fn self_field_mixin_collision() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/self-field-mixin-collision/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/self-field-mixin-collision"),
    });
}

#[test]
fn self_field_scan_placeholder() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/self-field-scan-placeholder/mod.lua",
        with_stubs: true,
        scan_dir: Some("tests/self-field-scan-placeholder"),
    });
}

#[test]
fn mixin_self_frame() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/mixin-self-frame/mixins.lua",
        with_stubs: true,
        scan_dir: Some("tests/mixin-self-frame"),
    });
}

#[test]
fn createframe_named() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/createframe-named/reader.lua",
        with_stubs: true,
        scan_dir: Some("tests/createframe-named"),
    });
}

#[test]
fn assigned_globals_crossfile() {
    // Workspace globals assigned a call, a reference, or a table constructor keep
    // their type in other files (the `build_on_stubs` global build).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/assigned-globals-crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/assigned-globals-crossfile"),
    });
}

#[test]
fn assigned_globals_ctor_entry_gotodef() {
    // Go-to-definition on a global table's constructor entry read cross-file lands
    // on the entry's key (the annotation harness's `def: external` only checks
    // that the result is external).
    let user_text = std::fs::read_to_string("tests/assigned-globals-crossfile/user.lua").unwrap();
    let defs_text = std::fs::read_to_string("tests/assigned-globals-crossfile/defs.lua").unwrap();
    let pre_globals = crossfile_pre_globals_with_stubs("tests/assigned-globals-crossfile");
    let tree = wowlua_ls::syntax::parser::parse(&user_text);
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let query_at = user_text.find("Options.Title").unwrap() + "Options.".len();
    let Some(DefinitionResult::External(loc)) = result.definition_at(&tree, query_at as u32) else {
        panic!("expected an external definition for `Options.Title`");
    };
    assert!(loc.path.ends_with("defs.lua"), "wrong file: {:?}", loc.path);
    let key_at = defs_text.find("Title = ").unwrap();
    assert_eq!((loc.start as usize, loc.end as usize), (key_at, key_at + "Title".len()));
}

/// Hover of `local <name>` in `user_src` (analyzed against the workspace `dir`)
/// before and after `edit` rewrites `defs_file` as an unsaved buffer: no rebuild,
/// just the deferred-harvest invalidation such an edit triggers, so the recorded
/// call offsets go stale.
fn hover_before_after_defs_edit(
    dir: &str,
    defs_file: &str,
    user_src: &str,
    name: &str,
    edit: impl Fn(&str) -> String,
) -> (String, String) {
    let pre_globals = crossfile_pre_globals_with_stubs(dir);
    let tree = wowlua_ls::syntax::parser::parse(user_src);
    let offset = (user_src.find(&format!("local {name}")).unwrap() + "local ".len()) as u32;
    let analyze = || {
        let mut a = Analysis::new_with_tree(&tree, Arc::clone(&pre_globals), AnalysisConfig::default());
        a.resolve_types();
        a.into_result()
    };
    let before = analyze();
    let defs_path = before.deferred_dep_files().iter()
        .find(|p| p.ends_with(std::path::Path::new(dir).join(defs_file)))
        .cloned()
        .unwrap_or_else(|| panic!("the reader must record {defs_file} as a deferred dependency"));
    let text = std::fs::read_to_string(&defs_path).unwrap();
    let edited = edit(&text);
    assert_ne!(edited, text);
    pre_globals.document_overrides.write().unwrap().insert(defs_path.clone(), edited);
    pre_globals.invalidate_deferred_for_file(&defs_path);
    let hover = |r: &wowlua_ls::analysis::AnalysisResult| r.hover_at(&tree, offset).expect("hover").type_str;
    (hover(&before), hover(&analyze()))
}

/// Insert a comment line at the top of `text` that moves the call starting at
/// `earlier` to where the call starting at `later` was.
fn shift_call_onto(text: &str, earlier: &str, later: &str) -> String {
    let distance = text.find(later).unwrap() - text.find(earlier).unwrap();
    format!("--{}\n{text}", "x".repeat(distance - 3))
}

#[test]
fn assigned_global_harvest_survives_call_arg_edit() {
    // Editing only a call's arguments (here its template) leaves the coarse scan
    // unchanged, so no rebuild re-records where the call is. The re-harvest must
    // still find the call — by its start offset, which such an edit keeps — and
    // pick up the new type.
    let (before, after) = hover_before_after_defs_edit(
        "tests/assigned-globals-crossfile", "defs.lua", "local row = RowFrame\n", "row",
        |text| text.replace(r#"UIParent, "AssignedRowTemplate")"#, r#"UIParent, "BackdropTemplate")"#),
    );
    assert!(before.contains("Frame & AssignedRowTemplate"), "baseline: got {before:?}");
    assert!(after.contains("BackdropTemplate") && !after.contains("AssignedRowTemplate"),
        "after the argument edit: got {after:?}");
}

#[test]
fn assigned_global_harvest_rejects_a_shifted_call() {
    // An edit above a call shifts it without a rebuild; if another call then sits
    // at the stale offset, the harvest must not take its type: `RowFrame`'s call
    // moved onto `MainFrameName`'s is not `MainFrameName`'s value.
    let (before, after) = hover_before_after_defs_edit(
        "tests/assigned-globals-crossfile", "defs.lua", "local name = MainFrameName\n", "name",
        |text| shift_call_onto(text, r#"CreateFrame("Frame", nil, UIParent"#, r#"CreateFrame("Frame"):GetName()"#),
    );
    assert!(before.contains("string"), "baseline: got {before:?}");
    // Untyped until a rebuild records where the call moved: the workspace build
    // types no call.
    assert!(!after.contains("AssignedRowTemplate"), "after the shift: got {after:?}");
}

#[test]
fn created_global_harvest_rejects_a_shifted_call() {
    // Same for a `@creates-global` global: the `CreateFrame(..., "MyAddonFrame")`
    // call shifted onto `MyAddonGameFont`'s creating call doesn't create it.
    let (before, after) = hover_before_after_defs_edit(
        "tests/createframe-named", "creator.lua", "local font = MyAddonGameFont\n", "font",
        |text| shift_call_onto(text, r#"CreateFrame("Frame", "MyAddonFrame""#, r#"CreateFont("MyAddonGameFont")"#),
    );
    assert!(before.contains("Font"), "baseline: got {before:?}");
    assert!(!after.contains("Frame"), "after the shift: got {after:?}");
}

#[test]
fn call_fields_crossfile() {
    // Fields written a call keep the call's type in other files where it refines
    // the coarse class: a frame created from a template is `Frame & Template`.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/call-fields-crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/call-fields-crossfile"),
    });
}

#[test]
fn call_fields_class_namespace() {
    // Read through a namespace typed as a class the reader declares too, whose
    // table holds its own copies of the fields.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/call-fields-crossfile/class_user.lua",
        with_stubs: true,
        scan_dir: Some("tests/call-fields-crossfile"),
    });
}

#[test]
fn call_fields_multi_addon() {
    // `addonRoot` gives each addon its own copy of the namespace table.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/call-fields-multi-addon/AddonA/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/call-fields-multi-addon"),
    });
}

#[test]
fn infunc_call_fields_crossfile() {
    // Fields a function body writes a call are typed in other files as file-level
    // writes are, with what the function writes through a frame local and a mixin
    // applied to it; the defining file reads them the same way.
    for lua_file in ["user.lua", "defs.lua"] {
        run_annotation_tests(&TestConfig {
            lua_file: &format!("tests/infunc-call-fields/{lua_file}"),
            with_stubs: true,
            scan_dir: Some("tests/infunc-call-fields"),
        });
    }
}

#[test]
fn value_fields_crossfile() {
    // Fields written a call, an operator expression or a constructor, in a class's
    // constructor, a function body or a method, read in other files as the writing
    // file reads them, and the writing file reads its own writes.
    for lua_file in [
        "consts_user.lua", "toolkit_main.lua",
        "toolkit_user.lua", "bossmod.lua", "bossmod_user.lua", "saved_init.lua", "saved_user.lua",
        "gearview_user.lua", "store_user.lua", "frames.lua", "frames_user.lua",
        "locale_user.lua", "locale_reader.lua", "node_info_user.lua", "node_log.lua", "lazy_panel.lua",
        "deferred_child.lua", "untyped_writes.lua", "class_local_resets.lua", "class_local_frame_child.lua",
        "round_toolkit.lua", "round_toolkit_user.lua", "round_iconlib.lua", "round_classnaming_user.lua",
        "round_locals_user.lua", "round_locals_list.lua", "round_locals_shared.lua", "round_listing_user.lua",
        "round_stub_roots_user.lua", "round_class_listing_user.lua", "round_literals.lua",
        "round_literals_user.lua",
    ] {
        run_annotation_tests(&TestConfig {
            lua_file: &format!("tests/value-fields-crossfile/{lua_file}"),
            with_stubs: true,
            scan_dir: Some("tests/value-fields-crossfile"),
        });
    }
}

#[test]
fn frame_factory_locals_crossfile() {
    // A local a frame factory initializes is an instance of the frame type its
    // first argument names: what is written through it stays on it and follows it
    // to the fields it is assigned to, and a global assigned it is the call's frame.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/frame-factory-locals/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/frame-factory-locals"),
    });
}

#[test]
fn frame_factory_locals_defining_file() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/frame-factory-locals/defs.lua",
        with_stubs: true,
        scan_dir: Some("tests/frame-factory-locals"),
    });
}

#[test]
fn call_fields_defining_file() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/call-fields-crossfile/defs.lua",
        with_stubs: true,
        scan_dir: Some("tests/call-fields-crossfile"),
    });
}

#[test]
fn call_fields_defining_file_reads_own_writes() {
    // The defining file types the fields from its own writes, without harvesting
    // itself.
    let dir = std::path::Path::new("tests/call-fields-crossfile");
    let pg = fresh_workspace_globals(dir);
    let hover = last_local_hover(&pg, dir, "defs.lua");
    assert!(hover.starts_with("(local) ownRow: Frame & CallFieldRowTemplate"), "got {hover:?}");
    assert_eq!(pg.deferred_harvests.analyses(), 0);
}

#[test]
fn call_field_harvest_survives_call_arg_edit() {
    // A template edit leaves the coarse scan unchanged, so no rebuild: the re-harvest
    // still finds the call — the field's own, or the one initializing its local.
    for (user_src, name, template_call) in [
        ("local _, ns = ...\nlocal row = ns.Row\n", "row", r#"ns.Row = CreateFrame("Frame", nil, UIParent, "CallFieldRowTemplate")"#),
        ("local _, ns = ...\nlocal panel = ns.Panel\n", "panel", r#"local panel = CreateFrame("Frame", nil, UIParent, "CallFieldRowTemplate")"#),
    ] {
        let (before, after) = hover_before_after_defs_edit(
            "tests/call-fields-crossfile", "defs.lua", user_src, name,
            |text| text.replace(template_call, &template_call.replace("CallFieldRowTemplate", "CallFieldOtherTemplate")),
        );
        assert!(before.contains("Frame & CallFieldRowTemplate"), "{name} baseline: got {before:?}");
        assert!(after.contains("Frame & CallFieldOtherTemplate"), "{name} after the argument edit: got {after:?}");
    }
}

#[test]
fn call_field_harvest_rejects_a_shifted_call() {
    // An edit above shifts `ns.Row`'s call onto `ns.Other`'s, and `panel`'s onto
    // `other`'s: neither assigns what the read field is written, so the field keeps
    // its coarse `Frame` rather than taking the other template.
    for (user_src, name, earlier, later) in [
        (
            "local _, ns = ...\nlocal other = ns.Other\n", "other",
            r#"CreateFrame("Frame", nil, UIParent, "CallFieldRowTemplate")"#,
            r#"CreateFrame("Frame", nil, UIParent, "CallFieldOtherTemplate")"#,
        ),
        ("local _, ns = ...\nlocal otherPanel = ns.OtherPanel\n", "otherPanel", "local panel = CreateFrame", "local other = CreateFrame"),
    ] {
        let (before, after) = hover_before_after_defs_edit(
            "tests/call-fields-crossfile", "defs.lua", user_src, name,
            |text| shift_call_onto(text, earlier, later),
        );
        assert!(before.contains("Frame & CallFieldOtherTemplate"), "{name} baseline: got {before:?}");
        assert!(!after.contains("CallFieldRowTemplate"), "{name} after the shift: got {after:?}");
    }
}

#[test]
fn mixin_parentkey() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/mixin-parentkey/derived.lua",
        with_stubs: true,
        scan_dir: Some("tests/mixin-parentkey"),
    });
}

#[test]
fn mixin_parentkey_reader() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/mixin-parentkey/reader.lua",
        with_stubs: true,
        scan_dir: Some("tests/mixin-parentkey"),
    });
}

#[test]
fn branch_local_version() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/branch-local-version.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

// ── Quick-fix code action tests ──────────────────────────────────────────────

/// Build a parsed+analyzed document from Lua source text.
fn build_analysis_for_quickfix(src: &str) -> (SyntaxTree, AnalysisResult) {
    let tree = wowlua_ls::syntax::parser::parse(src);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(
        &tree, pre_globals, wowlua_ls::analysis::AnalysisConfig::default(),
    );
    analysis.resolve_types();
    let result = analysis.into_result();
    (tree, result)
}

/// Apply a single TextEdit to a string and return the modified text.
fn apply_text_edit(text: &str, edit: &lsp_types::TextEdit) -> String {
    let start = types::position_to_offset(text, edit.range.start.line, edit.range.start.character) as usize;
    let end   = types::position_to_offset(text, edit.range.end.line,   edit.range.end.character)   as usize;
    format!("{}{}{}", &text[..start], &edit.new_text, &text[end..])
}

/// Find the first LSP diagnostic with a given code by running analysis diagnostics.
fn find_lsp_diagnostic(
    src: &str,
    tree: &SyntaxTree,
    analysis: &AnalysisResult,
    code: &str,
) -> Option<lsp_types::Diagnostic> {
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range};
    let numbers = line_numbers::LinePositions::from(src);
    analysis.run_diagnostics(tree).into_iter()
        .find(|d| d.code == code)
        .map(|d| {
            let s = numbers.from_offset(d.start);
            let e = numbers.from_offset(d.end);
            lsp_types::Diagnostic {
                range: Range {
                    start: Position { line: s.0.0, character: s.1 as u32 },
                    end:   Position { line: e.0.0, character: e.1 as u32 },
                },
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(NumberOrString::String(d.code.to_string())),
                source: Some("wowlua_ls".to_string()),
                message: d.message.clone(),
                ..Default::default()
            }
        })
}

/// Get the first text edit from the first quick-fix code action for `diag`.
fn first_quick_fix_edit(
    src: &str,
    tree: &SyntaxTree,
    analysis: &AnalysisResult,
    diag: &lsp_types::Diagnostic,
) -> Option<lsp_types::TextEdit> {
    use lsp_types::{CodeActionOrCommand, Uri};
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, diag, Some((tree, analysis)), None);
    let action = actions.into_iter().find_map(|a| {
        if let CodeActionOrCommand::CodeAction(ca) = a { Some(ca) } else { None }
    })?;
    let changes = action.edit?.changes?;
    let edits = changes.into_values().next()?;
    edits.into_iter().next()
}

#[test]
fn quick_fix_prefix_underscore() {
    let src = "local foo = 5\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "unused-local")
        .expect("expected unused-local diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    assert_eq!(apply_text_edit(src, &edit), "local _foo = 5\n",
        "prefix-with-_ should insert '_' before the variable name");
}

#[test]
fn quick_fix_add_field_declaration() {
    // @type instance gets inject-field on undeclared field assignment.
    // @class-annotated variables (class definitions) do NOT get inject-field.
    let src = "---@class QFBox\n---@field id number\nlocal QFBox = {}\n---@type QFBox\nlocal box = {}\nbox.label = \"hello\"\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "inject-field")
        .expect("expected inject-field diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@field label"), "should insert ---@field label");
    // The new @field should appear right after the ---@class line
    let class_line_idx = result.lines().position(|l| l.trim_start().starts_with("---@class QFBox"))
        .expect("---@class QFBox not found");
    let next_line = result.lines().nth(class_line_idx + 1).unwrap_or("");
    assert!(next_line.starts_with("---@field label"),
        "new @field should be on the line immediately after ---@class, got: {:?}", next_line);
}

#[test]
fn quick_fix_generate_annotations_param() {
    // One param annotated, one not — incomplete-signature-doc fires on the missing param.
    let src = "---@param x number\nfunction add(x, y) return x + y end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "incomplete-signature-doc")
        .expect("expected incomplete-signature-doc diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@param y"), "should add ---@param y annotation");
    // The annotation should be inserted before the function definition line
    let func_line_idx = result.lines().position(|l| l.starts_with("function add"))
        .expect("function add not found");
    assert!(func_line_idx > 0, "there should be lines before function add");
    let before = result.lines().nth(func_line_idx - 1).unwrap_or("");
    assert!(before.contains("---@"), "line before function should be an annotation, got: {:?}", before);
}

#[test]
fn quick_fix_add_local_declaration() {
    // Construct a synthetic undefined-global diagnostic for a name that has an assignment in the file.
    let src = "function init()\n    myVar = 42\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range, Uri};
    let diag = lsp_types::Diagnostic {
        range: Range {
            start: Position { line: 0, character: 0 },
            end:   Position { line: 0, character: 0 },
        },
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(NumberOrString::String("undefined-global".to_string())),
        source: Some("wowlua_ls".to_string()),
        message: "undefined global 'myVar'".to_string(),
        ..Default::default()
    };
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let action = actions.into_iter().find_map(|a| {
        if let lsp_types::CodeActionOrCommand::CodeAction(ca) = a { Some(ca) } else { None }
    }).expect("expected a quick fix action");
    let changes = action.edit.unwrap().changes.unwrap();
    let edits: Vec<_> = changes.into_values().next().unwrap();
    assert_eq!(edits.len(), 1);
    let result = apply_text_edit(src, &edits[0]);
    assert!(result.contains("local myVar"), "should insert 'local' before the assignment");
}

#[test]
fn quick_fix_remove_trailing_space() {
    let src = "local _x = 1   \n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "trailing-space")
        .expect("expected trailing-space diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    assert_eq!(apply_text_edit(src, &edit), "local _x = 1\n",
        "should delete the trailing whitespace run");
}

#[test]
fn quick_fix_add_field_from_undefined_read() {
    // Reading an undeclared field on a locally-declared @class instance offers to
    // add the missing `---@field`. The field type is `any` (a read gives no RHS to
    // infer from), and the annotation lands right under the `---@class` line.
    let src = "---@class QFReadBox\n---@field id? number\nlocal QFReadBox = {}\n---@type QFReadBox\nlocal box = {}\nlocal _v = box.missing\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "undefined-field")
        .expect("expected undefined-field diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@field missing any"),
        "should insert `---@field missing any`, got: {result:?}");
    // The new @field must sit immediately after the ---@class line.
    let class_line_idx = result.lines().position(|l| l.trim_start().starts_with("---@class QFReadBox"))
        .expect("---@class QFReadBox not found");
    assert!(result.lines().nth(class_line_idx + 1).unwrap_or("").starts_with("---@field missing"),
        "new @field should be on the line right after ---@class");
}

#[test]
fn quick_fix_add_allowed_global_to_config() {
    use lsp_types::{CodeActionOrCommand, DiagnosticSeverity, NumberOrString, Position, Range, Uri};
    let src = "local _x = SomeAddonGlobal\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    // Synthetic undefined-global diagnostic (the empty test stubs carry no config).
    let diag = lsp_types::Diagnostic {
        range: Range {
            start: Position { line: 0, character: 11 },
            end:   Position { line: 0, character: 25 },
        },
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(NumberOrString::String("undefined-global".to_string())),
        source: Some("wowlua_ls".to_string()),
        message: "undefined global 'SomeAddonGlobal'".to_string(),
        ..Default::default()
    };
    let config_uri: Uri = "file:///proj/.wowluarc.json".parse().unwrap();
    let ctx = lsp::ConfigEditContext {
        uri: config_uri.clone(),
        existing_text: "{\n    \"globals\": {\n        \"read\": [\"Existing\"]\n    }\n}\n".to_string(),
    };
    let uri: Uri = "file:///proj/test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), Some(&ctx));

    // The config fix targets the .wowluarc.json URI (not the .lua file).
    let config_edit = actions.iter().find_map(|a| {
        let CodeActionOrCommand::CodeAction(ca) = a else { return None };
        let edits = ca.edit.as_ref()?.changes.as_ref()?.get(&config_uri)?;
        edits.first().cloned()
    }).expect("expected a quick fix editing the config file");

    // (JSON validity across all config shapes is covered by the code_actions.rs
    // unit tests; here we just confirm the wiring produces the expected splice.)
    let result = apply_text_edit(&ctx.existing_text, &config_edit);
    assert!(result.contains("\"SomeAddonGlobal\", \"Existing\""),
        "global prepended to the read list, existing entry preserved: {result}");
}

#[test]
fn quick_fix_remove_redundant_argument() {
    let src = "local function f(a) return a end\nf(1, 2)\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "redundant-parameter")
        .expect("expected redundant-parameter diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag).expect("expected a quick fix");
    assert_eq!(apply_text_edit(src, &edit), "local function f(a) return a end\nf(1)\n",
        "should delete the extra argument and its comma");
}

#[test]
fn quick_fix_add_nil_argument() {
    let src = "---@param a number\nlocal function f(a) return a end\nf()\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "missing-parameter")
        .expect("expected missing-parameter diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag).expect("expected a quick fix");
    assert_eq!(apply_text_edit(src, &edit), "---@param a number\nlocal function f(a) return a end\nf(nil)\n",
        "should insert a nil argument into the empty call");
}

#[test]
fn quick_fix_remove_redundant_return() {
    let src = "local function f()\n    return\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "redundant-return")
        .expect("expected redundant-return diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag).expect("expected a quick fix");
    assert_eq!(apply_text_edit(src, &edit), "local function f()\nend\n",
        "should remove the whole redundant-return line");
}

#[test]
fn quick_fix_remove_extra_values_assignment() {
    let src = "local _x = 1, 2\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "redundant-value")
        .expect("expected redundant-value diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag).expect("expected a quick fix");
    assert_eq!(apply_text_edit(src, &edit), "local _x = 1\n",
        "should drop the surplus value and its comma");
}

#[test]
fn quick_fix_remove_extra_return_values() {
    let src = "---@return number\nlocal function f() return 1, 2 end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "redundant-return-value")
        .expect("expected redundant-return-value diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag).expect("expected a quick fix");
    assert_eq!(apply_text_edit(src, &edit), "---@return number\nlocal function f() return 1 end\n",
        "should drop the surplus return value");
}

#[test]
fn quick_fix_not_precedence_offers_both_parenthesizations() {
    let src = "local _x = not 1 == 2\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "not-precedence")
        .expect("expected not-precedence diagnostic");
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let cmp = find_action_edit(&actions, "comparison").expect("wrap-comparison action");
    assert_eq!(apply_text_edit(src, cmp), "local _x = not (1 == 2)\n");
    let not = find_action_edit(&actions, "around `not`").expect("wrap-not action");
    assert_eq!(apply_text_edit(src, not), "local _x = (not 1) == 2\n");
}

#[test]
fn quick_fix_count_down_loop_adds_step() {
    let src = "for i = 10, 1 do local _ = i end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "count-down-loop")
        .expect("expected count-down-loop diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag).expect("expected a quick fix");
    assert_eq!(apply_text_edit(src, &edit), "for i = 10, 1, -1 do local _ = i end\n",
        "should insert an explicit -1 step");
}

#[test]
fn quick_fix_create_global_local_and_config() {
    use lsp_types::{CodeActionOrCommand, Uri};
    let src = "MyNewGlobal = 5\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "create-global")
        .expect("expected create-global diagnostic");
    let config_uri: Uri = "file:///proj/.wowluarc.json".parse().unwrap();
    let ctx = lsp::ConfigEditContext { uri: config_uri.clone(), existing_text: "{}\n".to_string() };
    let uri: Uri = "file:///proj/test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), Some(&ctx));

    // Fix 1: localize the assignment (targets the .lua file).
    let local_edit = actions.iter().find_map(|a| {
        let CodeActionOrCommand::CodeAction(ca) = a else { return None };
        ca.edit.as_ref()?.changes.as_ref()?.get(&uri)?.first().cloned()
    }).expect("expected a local-declaration fix");
    assert_eq!(apply_text_edit(src, &local_edit), "local MyNewGlobal = 5\n");

    // Fix 2: record it as an allowed write-global (targets the config file).
    let config_edit = actions.iter().find_map(|a| {
        let CodeActionOrCommand::CodeAction(ca) = a else { return None };
        ca.edit.as_ref()?.changes.as_ref()?.get(&config_uri)?.first().cloned()
    }).expect("expected a config write-global fix");
    let out = apply_text_edit(&ctx.existing_text, &config_edit);
    assert!(out.contains("\"write\"") && out.contains("MyNewGlobal"),
        "should add to globals.write: {out}");
}

#[test]
fn quick_fix_create_global_localizes_the_flagged_write() {
    // The fix declares the write the diagnostic flags, not the first text match
    // for `name =` — an earlier table key or field write of the same name would
    // otherwise become `{ local name = 1 }` / `t.local name = 1`.
    for (src, expected) in [
        ("local info = { name = 1 }\nname = 5\nreturn info\n",
         "local info = { name = 1 }\nlocal name = 5\nreturn info\n"),
        ("local t = {}\nt.name = 1\nname = 5\nreturn t\n",
         "local t = {}\nt.name = 1\nlocal name = 5\nreturn t\n"),
        ("local t = {}\nt[1] = { name = 1 }; name = 5\nreturn t\n",
         "local t = {}\nt[1] = { name = 1 }; local name = 5\nreturn t\n"),
    ] {
        let (tree, analysis) = build_analysis_for_quickfix(src);
        let diag = find_lsp_diagnostic(src, &tree, &analysis, "create-global")
            .unwrap_or_else(|| panic!("expected create-global in {src:?}"));
        let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
            .unwrap_or_else(|| panic!("expected a quick fix for {src:?}"));
        assert_eq!(apply_text_edit(src, &edit), expected);
    }
}

#[test]
fn quick_fix_create_global_skips_multi_target_write() {
    // `local` before the second target of `a, G = …` isn't valid Lua, so no
    // local-declaration fix is offered there.
    let src = "local a\na, NewMultiGlobal = 1, 2\nreturn a\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "create-global")
        .expect("expected create-global diagnostic");
    assert!(first_quick_fix_edit(src, &tree, &analysis, &diag).is_none(),
        "no local-declaration fix for a multi-target assignment");
}

#[test]
fn quick_fix_wrong_flavor_api_wraps_in_guard() {
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range, Uri};
    // wrong-flavor-api needs flavored stubs + project flavors to fire naturally,
    // which the empty test harness lacks; drive make_flavor_guard_action with a
    // synthetic diagnostic (it only needs the tree + message).
    let src = "C_Foo.Bar()\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = lsp_types::Diagnostic {
        range: Range {
            start: Position { line: 0, character: 0 },
            end:   Position { line: 0, character: 11 },
        },
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(NumberOrString::String("wrong-flavor-api".to_string())),
        source: Some("wowlua_ls".to_string()),
        message: "API 'C_Foo.Bar' not available in flavor 'Classic' (available in: Retail)".to_string(),
        ..Default::default()
    };
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let edit = find_action_edit(&actions, "Guard with").expect("expected a flavor guard fix");
    assert_eq!(apply_text_edit(src, edit),
        "if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then\n    C_Foo.Bar()\nend\n");
}

#[test]
fn quick_fix_wrong_flavor_api_guard_follows_active_flavors() {
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range, Uri};
    use wowlua_ls::flavor::{FLAVOR_CLASSIC, FLAVOR_CLASSIC_ERA, FLAVOR_FOREVER, FLAVOR_RETAIL};
    // The guard keeps each flavor the call runs under that has the API, one
    // `WOW_PROJECT_*` constant per flavor, so it never names a flavor the
    // project doesn't target.
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let guard_for = |src: &str, project_flavors: u8, missing: &str, available: &str| {
        let tree = wowlua_ls::syntax::parser::parse(src);
        let config = AnalysisConfig { project_flavors, ..Default::default() };
        let mut analysis = Analysis::new_with_tree(&tree, Arc::new(PreResolvedGlobals::empty()), config);
        analysis.resolve_types();
        let analysis = analysis.into_result();
        let (line, character) = src.lines().enumerate()
            .find_map(|(i, l)| l.find("C_Foo.Bar()").map(|c| (i as u32, c as u32)))
            .unwrap();
        let diag = lsp_types::Diagnostic {
            range: Range {
                start: Position { line, character },
                end:   Position { line, character: character + 11 },
            },
            severity: Some(DiagnosticSeverity::WARNING),
            code: Some(NumberOrString::String("wrong-flavor-api".to_string())),
            source: Some("wowlua_ls".to_string()),
            message: format!("API 'C_Foo.Bar' not available in flavor '{missing}' (available in: {available})"),
            ..Default::default()
        };
        let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
        find_action_edit(&actions, "Guard with").map(|edit| apply_text_edit(src, edit))
    };
    let call = "C_Foo.Bar()\n";
    let wrapped = |condition: &str| Some(format!("if {condition} then\n    C_Foo.Bar()\nend\n"));
    let not_classic = FLAVOR_RETAIL | FLAVOR_CLASSIC_ERA | FLAVOR_FOREVER;

    // Forever reports `WOW_PROJECT_CAMELOT`: an API on the retail client needs
    // both constants when the project targets Forever, `WOW_PROJECT_MAINLINE`
    // alone when it doesn't.
    assert_eq!(guard_for(call, not_classic, "Classic Era", "Retail, Forever"),
        wrapped("WOW_PROJECT_ID == WOW_PROJECT_MAINLINE or WOW_PROJECT_ID == WOW_PROJECT_CAMELOT"));
    assert_eq!(guard_for(call, FLAVOR_RETAIL | FLAVOR_CLASSIC, "Classic", "Retail, Forever"),
        wrapped("WOW_PROJECT_ID == WOW_PROJECT_MAINLINE"));
    assert_eq!(guard_for(call, FLAVOR_RETAIL | FLAVOR_FOREVER, "Retail", "Forever"),
        wrapped("WOW_PROJECT_ID == WOW_PROJECT_CAMELOT"));
    assert_eq!(guard_for(call, not_classic, "Retail", "Classic, Classic Era, Forever"),
        wrapped("WOW_PROJECT_ID == WOW_PROJECT_CLASSIC or WOW_PROJECT_ID == WOW_PROJECT_CAMELOT"));
    // An enclosing guard narrows the flavors the call runs under.
    let guarded = "if WOW_PROJECT_ID ~= WOW_PROJECT_CLASSIC then\n    C_Foo.Bar()\nend\n";
    assert_eq!(guard_for(guarded, not_classic, "Forever", "Retail, Classic Era").as_deref(),
        Some("if WOW_PROJECT_ID ~= WOW_PROJECT_CLASSIC then\n    if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then\n        C_Foo.Bar()\n    end\nend\n"));
    // No one constant covers the rolling Classic flavor.
    assert_eq!(guard_for(call, FLAVOR_RETAIL | FLAVOR_CLASSIC, "Retail", "Classic, Classic Era"), None);
}

#[test]
fn quick_fix_guard_wrap_follows_the_file_indent() {
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range, Uri};
    // Both guard fixes share one wrap helper, which indents with the file's own
    // unit — here a tab, not the four spaces an unindented file gets.
    let src = "local function f()
	C_Foo.Bar()
end
";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = lsp_types::Diagnostic {
        range: Range {
            start: Position { line: 1, character: 1 },
            end:   Position { line: 1, character: 12 },
        },
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(NumberOrString::String("wrong-flavor-api".to_string())),
        source: Some("wowlua_ls".to_string()),
        message: "API 'C_Foo.Bar' not available in flavor 'Classic' (available in: Retail)".to_string(),
        ..Default::default()
    };
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let edit = find_action_edit(&actions, "Guard with").expect("expected a flavor guard fix");
    assert_eq!(apply_text_edit(src, edit),
        "local function f()
	if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then
		C_Foo.Bar()
	end
end
");
}

#[test]
fn quick_fix_wrong_flavor_api_shared_line_wraps_inline() {
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range, Uri};
    // Another statement shares the line: the flagged call must be wrapped inline
    // so the preceding `doStuff()` is neither duplicated nor pulled into the guard.
    let src = "doStuff(); C_Foo.Bar()\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = lsp_types::Diagnostic {
        range: Range {
            start: Position { line: 0, character: 11 },
            end:   Position { line: 0, character: 22 },
        },
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(NumberOrString::String("wrong-flavor-api".to_string())),
        source: Some("wowlua_ls".to_string()),
        message: "API 'C_Foo.Bar' not available in flavor 'Classic' (available in: Retail)".to_string(),
        ..Default::default()
    };
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let edit = find_action_edit(&actions, "Guard with").expect("expected a flavor guard fix");
    assert_eq!(apply_text_edit(src, edit),
        "doStuff(); if WOW_PROJECT_ID == WOW_PROJECT_MAINLINE then C_Foo.Bar() end\n");
}

#[test]
fn quick_fix_wrong_flavor_api_skips_local_declaration() {
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range, Uri};
    // Wrapping a `local` declaration would move `x` into the guard's scope and
    // break later references, so the guard fix is withheld here.
    let src = "local x = C_Foo.Bar()\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = lsp_types::Diagnostic {
        range: Range {
            start: Position { line: 0, character: 10 },
            end:   Position { line: 0, character: 21 },
        },
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(NumberOrString::String("wrong-flavor-api".to_string())),
        source: Some("wowlua_ls".to_string()),
        message: "API 'C_Foo.Bar' not available in flavor 'Classic' (available in: Retail)".to_string(),
        ..Default::default()
    };
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    assert!(find_action_edit(&actions, "Guard with").is_none(),
        "should not offer a flavor guard for a local declaration");
}

#[test]
fn quick_fix_secret_wraps_statement_in_guard() {
    let src = "---@type secret<number>\nlocal hp\nif hp > 0 then\n    doStuff()\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "secret-comparison")
        .expect("expected a secret-comparison diagnostic");
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let edit = find_action_edit(&actions, "Guard with `canaccessvalue(hp)`").expect("expected a secret guard fix");
    assert_eq!(apply_text_edit(src, edit),
        "---@type secret<number>\nlocal hp\nif canaccessvalue(hp) then\n    if hp > 0 then\n        doStuff()\n    end\nend\n");
}

#[test]
fn quick_fix_secret_guards_every_flagged_operand() {
    // Two distinct possibly-secret operands in one statement need the plural guard.
    let src = "---@type secret<number>\nlocal hp\n---@type secret<number>\nlocal maxHp\nif hp > 0 and maxHp > 0 then end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "secret-comparison")
        .expect("expected a secret-comparison diagnostic");
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let edit = find_action_edit(&actions, "Guard with `canaccessallvalues`").expect("expected a secret guard fix");
    assert!(apply_text_edit(src, edit).contains("if canaccessallvalues(hp, maxHp) then\n    if hp > 0 and maxHp > 0 then end\nend"),
        "unexpected fix: {}", apply_text_edit(src, edit));
}

#[test]
fn quick_fix_secret_guards_an_operand_whose_report_was_folded() {
    // `mp * 2` is folded into the report on `mp + 1` above it, but the guard
    // around its own statement still has to cover it.
    let src = "---@type secret<number>\nlocal hp\n---@type secret<number>\nlocal mp\nprint(mp + 1)\nprint(hp > 0, mp * 2)\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "secret-comparison")
        .expect("expected a secret-comparison diagnostic");
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let edit = find_action_edit(&actions, "Guard with `canaccessallvalues`").expect("expected a secret guard fix");
    assert!(apply_text_edit(src, edit).contains("if canaccessallvalues(hp, mp) then\n    print(hp > 0, mp * 2)\nend"),
        "unexpected fix: {}", apply_text_edit(src, edit));
}

#[test]
fn quick_fix_secret_guards_field_chain_with_file_indent() {
    // The operand is a field chain, and the file indents with two spaces.
    let src = "---@class Card\n---@field total secret<number>\nlocal card\nlocal function f()\n  card.total = card.total\n  if card.total > 0 then end\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "secret-comparison")
        .expect("expected a secret-comparison diagnostic");
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    let edit = find_action_edit(&actions, "Guard with `canaccessvalue(card.total)`").expect("expected a secret guard fix");
    assert!(apply_text_edit(src, edit).contains("  if canaccessvalue(card.total) then\n    if card.total > 0 then end\n  end"),
        "unexpected fix: {}", apply_text_edit(src, edit));
}

#[test]
fn quick_fix_secret_withheld_when_an_operand_is_not_yet_in_scope() {
    // The guard is emitted before the wrapped statement, so an operand declared
    // inside it has no name there — naming it would test a nil global.
    let src = "---@type secret<number>\nlocal hp\nif hp > 0 then\n    ---@type secret<number>\n    local inner\n    if inner > 0 then end\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "secret-comparison")
        .expect("expected a secret-comparison diagnostic");
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_quick_fixes(&uri, src, &diag, Some((&tree, &analysis)), None);
    assert!(find_action_edit(&actions, "Guard with").is_none(),
        "should not name an operand declared inside the wrapped statement");
}

#[test]
fn quick_fix_secret_withheld_for_local_and_call_operands() {
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    // Wrapping a `local` declaration would move the name into the guard's scope.
    let local_src = "---@type secret<number>\nlocal hp\nlocal pct = hp / 2\n";
    let (tree, analysis) = build_analysis_for_quickfix(local_src);
    let diag = find_lsp_diagnostic(local_src, &tree, &analysis, "secret-arithmetic")
        .expect("expected a secret-arithmetic diagnostic");
    let actions = lsp::compute_quick_fixes(&uri, local_src, &diag, Some((&tree, &analysis)), None);
    assert!(find_action_edit(&actions, "Guard with").is_none(),
        "should not offer a guard for a local declaration");

    // A call result has no name the guard could repeat.
    let call_src = "---@return secret<number>\nlocal function GetHp() return 1 end\nif GetHp() > 0 then end\n";
    let (tree, analysis) = build_analysis_for_quickfix(call_src);
    let diag = find_lsp_diagnostic(call_src, &tree, &analysis, "secret-comparison")
        .expect("expected a secret-comparison diagnostic");
    let actions = lsp::compute_quick_fixes(&uri, call_src, &diag, Some((&tree, &analysis)), None);
    assert!(find_action_edit(&actions, "Guard with").is_none(),
        "should not offer a guard for a call-expression operand");

    // A `return` would fall out of the function instead of running guarded.
    let return_src = "---@type secret<number>\nlocal hp\nlocal function f() return hp * 2 end\n";
    let (tree, analysis) = build_analysis_for_quickfix(return_src);
    let diag = find_lsp_diagnostic(return_src, &tree, &analysis, "secret-arithmetic")
        .expect("expected a secret-arithmetic diagnostic");
    let actions = lsp::compute_quick_fixes(&uri, return_src, &diag, Some((&tree, &analysis)), None);
    assert!(find_action_edit(&actions, "Guard with").is_none(),
        "should not offer a guard for a return statement");
}

#[test]
fn quick_fix_as_cast_type_mismatch() {
    let src = "---@param x number\nfunction foo(x) end\nfoo(\"hello\")\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "type-mismatch")
        .expect("expected type-mismatch diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("\"hello\" --[[@as number]]"),
        "should insert @as cast after the argument, got: {:?}", result);
}

#[test]
fn quick_fix_as_cast_array_type() {
    let src = "---@param x string[]\nfunction bar(x) end\nbar(42)\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "type-mismatch")
        .expect("expected type-mismatch diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("42 --[=[@as string[]]=]"),
        "should use long-bracket form for array types, got: {:?}", result);
}

#[test]
fn quick_fix_as_cast_return_mismatch() {
    let src = "---@return number\nfunction baz() return \"oops\" end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "return-mismatch")
        .expect("expected return-mismatch diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("\"oops\" --[[@as number]]"),
        "should insert @as cast after the return expression, got: {:?}", result);
}

#[test]
fn quick_fix_as_cast_field_type_mismatch() {
    let src = "---@class QFWidget\n---@field name string\nlocal QFWidget = {}\n---@type QFWidget\nlocal w = {}\nw.name = 42\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "field-type-mismatch")
        .expect("expected field-type-mismatch diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("42 --[[@as string]]"),
        "should insert @as cast after the field assignment value, got: {:?}", result);
}

#[test]
fn quick_fix_as_cast_assign_type_mismatch() {
    let src = "---@type number\nlocal x = 5\nx = \"hello\"\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "assign-type-mismatch")
        .expect("expected assign-type-mismatch diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("\"hello\" --[[@as number]]"),
        "should insert @as cast after the assigned value, got: {:?}", result);
}

#[test]
fn quick_fix_nil_coalesce_number_concat() {
    // `num` is number?; concatenating it triggers invalid-op.
    let src = "local num = nil ---@type number?\nlocal text = \"n: \"..num\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "invalid-op")
        .expect("expected invalid-op diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("\"n: \"..(num or 0)"),
        "should wrap nilable number operand with `(num or 0)`, got: {:?}", result);
}

#[test]
fn quick_fix_nil_coalesce_string_concat() {
    // `s` is string?; concatenating it triggers invalid-op.
    let src = "local s = nil ---@type string?\nlocal text = \"x\"..s\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "invalid-op")
        .expect("expected invalid-op diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("\"x\"..(s or \"\")"),
        "should wrap nilable string operand with `(s or \"\")`, got: {:?}", result);
}

#[test]
fn quick_fix_nil_coalesce_arithmetic() {
    // `n` is number?; arithmetic on it triggers invalid-op.
    let src = "local n = nil ---@type number?\nlocal y = n + 1\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "invalid-op")
        .expect("expected invalid-op diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("(n or 0) + 1"),
        "should wrap nilable number operand with `(n or 0)`, got: {:?}", result);
}

// ── "Fix all in this file" bulk code action tests ─────────────────────────

/// Find all LSP diagnostics with a given code.
fn find_all_lsp_diagnostics(
    src: &str,
    tree: &SyntaxTree,
    analysis: &AnalysisResult,
    code: &str,
) -> Vec<lsp_types::Diagnostic> {
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range};
    let numbers = line_numbers::LinePositions::from(src);
    analysis.run_diagnostics(tree).into_iter()
        .filter(|d| d.code == code)
        .map(|d| {
            let s = numbers.from_offset(d.start);
            let e = numbers.from_offset(d.end);
            lsp_types::Diagnostic {
                range: Range {
                    start: Position { line: s.0.0, character: s.1 as u32 },
                    end:   Position { line: e.0.0, character: e.1 as u32 },
                },
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(NumberOrString::String(d.code.to_string())),
                source: Some("wowlua_ls".to_string()),
                message: d.message.clone(),
                ..Default::default()
            }
        })
        .collect()
}

/// Apply a sequence of TextEdits to a string.
///
/// **Contract**: edits must be sorted in descending position order (bottom-to-top,
/// i.e. later file positions first). Applying them in that order ensures each
/// edit's byte positions are still valid when it is processed, because no earlier
/// (higher) edit has shifted the bytes yet. `merge_edits_for_fix_all` guarantees
/// this ordering for all edits it produces.
fn apply_text_edits(text: &str, edits: &[lsp_types::TextEdit]) -> String {
    let mut result = text.to_string();
    for edit in edits {
        let start = types::position_to_offset(&result, edit.range.start.line, edit.range.start.character) as usize;
        let end   = types::position_to_offset(&result, edit.range.end.line,   edit.range.end.character)   as usize;
        result = format!("{}{}{}", &result[..start], &edit.new_text, &result[end..]);
    }
    result
}

#[test]
fn fix_all_unused_local_two_instances() {
    let src = "local foo = 1\nlocal bar = 2\nreturn 0\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let all_diags = find_all_lsp_diagnostics(src, &tree, &analysis, "unused-local");
    assert_eq!(all_diags.len(), 2, "expected 2 unused-local diagnostics");

    use lsp_types::Uri;
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &all_diags, Some((&tree, &analysis)), None);

    // There should be a "Fix all 'unused-local'" bulk action.
    let bulk = actions.iter().find_map(|a| {
        if let lsp_types::CodeActionOrCommand::CodeAction(ca) = a {
            if ca.title.contains("Fix all 'unused-local'") { Some(ca) } else { None }
        } else {
            None
        }
    }).expect("expected a 'Fix all unused-local' bulk action");

    assert!(bulk.title.contains("2 occurrences"), "title should mention 2 occurrences, got: {:?}", bulk.title);
    assert_eq!(bulk.is_preferred, Some(false));

    let changes = bulk.edit.as_ref().unwrap().changes.as_ref().unwrap();
    let edits = changes.values().next().unwrap();
    let result = apply_text_edits(src, edits);
    assert!(result.contains("local _foo"), "should prefix foo with _");
    assert!(result.contains("local _bar"), "should prefix bar with _");
}

#[test]
fn fix_all_unused_local_one_instance_no_bulk() {
    // Only one instance — no bulk action should be generated.
    let src = "local foo = 1\nreturn 0\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let all_diags = find_all_lsp_diagnostics(src, &tree, &analysis, "unused-local");
    assert_eq!(all_diags.len(), 1);

    use lsp_types::Uri;
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &all_diags, Some((&tree, &analysis)), None);

    let bulk = actions.iter().find(|a| {
        if let lsp_types::CodeActionOrCommand::CodeAction(ca) = a {
            ca.title.contains("Fix all")
        } else {
            false
        }
    });
    assert!(bulk.is_none(), "should not emit 'Fix all' action for a single instance");
}

#[test]
fn fix_all_type_mismatch_two_instances() {
    let src = "---@param n number\nfunction f(n) end\nf(\"a\")\nf(\"b\")\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let all_diags = find_all_lsp_diagnostics(src, &tree, &analysis, "type-mismatch");
    assert_eq!(all_diags.len(), 2, "expected 2 type-mismatch diagnostics");

    use lsp_types::Uri;
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &all_diags, Some((&tree, &analysis)), None);

    let bulk = actions.iter().find_map(|a| {
        if let lsp_types::CodeActionOrCommand::CodeAction(ca) = a {
            if ca.title.contains("Fix all 'type-mismatch'") { Some(ca) } else { None }
        } else {
            None
        }
    }).expect("expected a 'Fix all type-mismatch' bulk action");

    assert!(bulk.title.contains("2 occurrences"));
    let changes = bulk.edit.as_ref().unwrap().changes.as_ref().unwrap();
    let edits = changes.values().next().unwrap();
    let result = apply_text_edits(src, edits);
    // Both arguments should have @as casts inserted.
    assert!(result.contains("\"a\" --[[@as number]]"), "got: {:?}", result);
    assert!(result.contains("\"b\" --[[@as number]]"), "got: {:?}", result);
}

// ── Refactor: combine @return lines into a single-line tuple return ──────────

/// Run `compute_code_actions` with the cursor at (line, col) and return the
/// "Combine into single-line tuple return" action's first edit, if offered.
fn combine_returns_edit_at(
    src: &str,
    tree: &SyntaxTree,
    analysis: &AnalysisResult,
    line: u32,
    col: u32,
) -> Option<lsp_types::TextEdit> {
    use lsp_types::{CodeActionOrCommand, Position, Range, Uri};
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let range = Range {
        start: Position { line, character: col },
        end:   Position { line, character: col },
    };
    let actions = lsp::compute_code_actions(&uri, src, range, &[], Some((tree, analysis)), None);
    let action = actions.into_iter().find_map(|a| {
        if let CodeActionOrCommand::CodeAction(ca) = a
            && ca.title == "Combine into single-line tuple return" { return Some(ca); }
        None
    })?;
    let changes = action.edit?.changes?;
    changes.into_values().next()?.into_iter().next()
}

#[test]
fn combine_returns_cursor_on_function() {
    let src = "---@return boolean success\n---@return number? numInvalidItems\n---@return number? numChangedOperations\nfunction Foo() return true end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    // Cursor on the function definition line (line 3).
    let edit = combine_returns_edit_at(src, &tree, &analysis, 3, 0)
        .expect("expected a combine-returns action");
    let result = apply_text_edit(src, &edit);
    assert!(
        result.contains("---@return (boolean success, number? numInvalidItems, number? numChangedOperations)"),
        "got: {:?}", result
    );
    // The three separate @return lines are gone.
    assert_eq!(result.matches("---@return").count(), 1, "got: {:?}", result);
    assert!(result.contains("function Foo()"), "function should be preserved");
}

#[test]
fn combine_returns_cursor_on_comment() {
    let src = "---@return boolean success\n---@return number? count\nfunction Foo() return true, 1 end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    // Cursor on the second @return comment line (line 1).
    let edit = combine_returns_edit_at(src, &tree, &analysis, 1, 5)
        .expect("expected a combine-returns action when cursor is on a @return line");
    let result = apply_text_edit(src, &edit);
    assert!(
        result.contains("---@return (boolean success, number? count)"),
        "got: {:?}", result
    );
}

#[test]
fn combine_returns_preserves_indentation() {
    let src = "    ---@return boolean a\n    ---@return number b\n    local f = function() return true, 1 end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let edit = combine_returns_edit_at(src, &tree, &analysis, 0, 8)
        .expect("expected a combine-returns action");
    let result = apply_text_edit(src, &edit);
    assert!(
        result.contains("    ---@return (boolean a, number b)"),
        "indentation should be preserved, got: {:?}", result
    );
}

#[test]
fn combine_returns_drops_descriptions() {
    let src = "---@return boolean success the op worked\n---@return number count number of items\nfunction Foo() return true, 1 end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let edit = combine_returns_edit_at(src, &tree, &analysis, 0, 0)
        .expect("expected a combine-returns action");
    let result = apply_text_edit(src, &edit);
    assert!(
        result.contains("---@return (boolean success, number count)"),
        "trailing prose descriptions should be dropped, got: {:?}", result
    );
}

#[test]
fn combine_returns_single_return_no_action() {
    let src = "---@return boolean success\nfunction Foo() return true end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    assert!(
        combine_returns_edit_at(src, &tree, &analysis, 1, 0).is_none(),
        "a single @return line should not offer the combine action"
    );
}

#[test]
fn combine_returns_non_contiguous_no_action() {
    // A @param interrupts the @return run, so the run above the function is a
    // single line and no combine action is offered.
    let src = "---@return boolean a\n---@param x number\n---@return number b\nfunction f(x) return true, x end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    assert!(
        combine_returns_edit_at(src, &tree, &analysis, 3, 0).is_none(),
        "non-contiguous @return lines should not be combined"
    );
}

#[test]
fn combine_returns_variadic_no_action() {
    // A variadic `...T` return has special fill-remaining-slots semantics that
    // cannot be expressed in the tuple shorthand — bail out.
    let src = "---@return boolean success\n---@return ...string items\nfunction Foo() return true end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    assert!(
        combine_returns_edit_at(src, &tree, &analysis, 2, 0).is_none(),
        "variadic @return should prevent the combine action"
    );
}

// ── Source action: generate annotation stubs ─────────────────────────────────

/// Helper: call `make_generate_annotation_stubs_source_action` with the cursor
/// on line `line` (0-based), character `col` (0-based).
fn generate_stubs_at(
    src: &str,
    tree: &SyntaxTree,
    analysis: &AnalysisResult,
    line: u32,
    col: u32,
) -> Option<lsp_types::CodeAction> {
    use lsp_types::Uri;
    let uri: Uri = "file:///test.lua".parse().unwrap();
    let cursor_offset = types::position_to_offset(src, line, col);
    lsp::make_generate_annotation_stubs_source_action(&uri, src, cursor_offset, Some((tree, analysis)))
}

#[test]
fn source_action_generate_stubs_no_annotations() {
    // Function with no annotations at all — action should insert all @param + @return stubs.
    let src = "local function greet(name, count)\n    return name\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let action = generate_stubs_at(src, &tree, &analysis, 0, 10)
        .expect("expected source action for unannotated function");
    assert_eq!(action.kind, Some(lsp_types::CodeActionKind::SOURCE),
        "kind should be SOURCE");
    let edit = action.edit.unwrap().changes.unwrap()
        .into_values().next().unwrap()
        .into_iter().next().unwrap();
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@param name"), "should add @param name");
    assert!(result.contains("---@param count"), "should add @param count");
    assert!(result.contains("---@return"), "should add @return");
    // Annotations should appear before the function definition line
    let func_line_idx = result.lines().position(|l| l.contains("function greet"))
        .expect("function greet not found");
    assert!(func_line_idx > 0);
    let before = result.lines().nth(func_line_idx - 1).unwrap_or("");
    assert!(before.contains("---@"), "line before function should be annotation, got: {:?}", before);
}

#[test]
fn source_action_generate_stubs_writes_plain_returned_frame() {
    // A factory writing fields on its frame shows `Frame & { … }` (as other files read
    // it), but the generated `@return` is the plain class: a `{… N fields}` shape has no
    // annotation syntax.
    let src = "function MakeBox()\n    local f = CreateFrame(\"Frame\")\n    f.a, f.b, f.c, f.d, f.e = 1, 2, 3, 4, 5\n    return f\nend\n";
    let tree = wowlua_ls::syntax::parser::parse(src);
    let config = AnalysisConfig { file_path: Some("/tmp/box.lua".into()), ..AnalysisConfig::default() };
    let mut a = Analysis::new_with_tree(&tree, Arc::clone(&STUB_GLOBALS), config);
    a.resolve_types();
    let analysis = a.into_result();
    let hover = analysis.hover_at(&tree, 10).expect("hover on MakeBox").type_str;
    assert!(hover.contains("-> Frame & {"), "{hover}");
    let action = generate_stubs_at(src, &tree, &analysis, 0, 10).expect("source action for MakeBox");
    let edit = action.edit.unwrap().changes.unwrap().into_values().next().unwrap().into_iter().next().unwrap();
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@return Frame\n"), "{result}");
}

#[test]
fn source_action_generate_stubs_declares_inferred_generics() {
    // A parameter the analysis made generic (`mixin: T1`, bound by the `Mixin` call
    // whose object the function returns) is declared with the `@generic` the
    // generated `@param` and `@return` lines name, so applying them leaves no
    // undefined type behind.
    let src = "local function MakePanel(parent, mixin)\n    local f = CreateFrame(\"Frame\", nil, parent)\n    Mixin(f, mixin)\n    return f\nend\n";
    let tree = wowlua_ls::syntax::parser::parse(src);
    let config = AnalysisConfig { file_path: Some("/tmp/panel.lua".into()), ..AnalysisConfig::default() };
    let mut a = Analysis::new_with_tree(&tree, Arc::clone(&STUB_GLOBALS), config);
    a.resolve_types();
    let analysis = a.into_result();
    let action = generate_stubs_at(src, &tree, &analysis, 0, 16).expect("source action for MakePanel");
    let edit = action.edit.unwrap().changes.unwrap().into_values().next().unwrap().into_iter().next().unwrap();
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@generic T1\n"), "{result}");
    assert!(result.contains("---@param mixin T1\n"), "{result}");
    assert!(result.contains("---@return Frame & T1\n"), "{result}");
}

#[test]
fn source_action_generate_stubs_writes_inherited_params() {
    // An override's parameters are written as the overridden method declares them,
    // with the `@generic`s they name.
    let src = "---@class SaBase\nlocal SaBase = {}\n\
        ---@generic T: table\n---@param item T\n---@param list T[]\n---@param width? number\n---@param ... string\n\
        function SaBase:Add(item, list, width, ...) end\n\
        ---@class SaChild: SaBase\nlocal SaChild = {}\n\
        function SaChild:Add(item, list, width, ...)\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let action = generate_stubs_at(src, &tree, &analysis, 10, 10).expect("expected source action for the override");
    let edit = action.edit.unwrap().changes.unwrap().into_values().next().unwrap().into_iter().next().unwrap();
    assert_eq!(edit.new_text, "---@generic T: table\n---@param item T\n---@param list T[]\n---@param width? number\n---@param ... string\n");
}

#[test]
fn source_action_generate_stubs_repeats_no_generic_of_an_override() {
    // A class's type parameters and the `@generic`s written on the override are
    // declared already.
    let src = "---@class SgBase<T>\nlocal SgBase = {}\n\
        ---@generic V: table\n---@param obj T\n---@param item V\n---@param list V[]\n\
        function SgBase:Add(obj, item, list) end\n\
        ---@class SgChild<T>: SgBase<T>\nlocal SgChild = {}\n\
        ---@generic V: table\n---@param item V\nfunction SgChild:Add(obj, item, list)\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let action = generate_stubs_at(src, &tree, &analysis, 11, 10).expect("expected source action for the override");
    let edit = action.edit.unwrap().changes.unwrap().into_values().next().unwrap().into_iter().next().unwrap();
    assert_eq!(edit.new_text, "---@param obj T\n---@param list V[]\n");
}

#[test]
fn source_action_generate_stubs_skips_self() {
    // Method with implicit self — @param self should not be generated.
    let src = "---@class Greeter\nlocal Greeter = {}\nfunction Greeter:say(msg)\n    return msg\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let action = generate_stubs_at(src, &tree, &analysis, 2, 10)
        .expect("expected source action for method");
    let edit = action.edit.unwrap().changes.unwrap()
        .into_values().next().unwrap()
        .into_iter().next().unwrap();
    let result = apply_text_edit(src, &edit);
    assert!(!result.contains("@param self"), "should not generate @param self");
    assert!(result.contains("---@param msg"), "should add @param msg");
}

#[test]
fn source_action_generate_stubs_fully_annotated_no_action() {
    // Fully annotated function — no action should be offered.
    let src = "---@param x number\n---@return number\nfunction double(x)\n    return x * 2\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let action = generate_stubs_at(src, &tree, &analysis, 2, 0);
    assert!(action.is_none(), "should not offer action when fully annotated");
}

#[test]
fn source_action_generate_stubs_partial_annotations() {
    // Function with one param annotated and one not — only add the missing one.
    let src = "---@param x number\nfunction add(x, y)\n    return x + y\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let action = generate_stubs_at(src, &tree, &analysis, 1, 0)
        .expect("expected source action for partially annotated function");
    let edit = action.edit.unwrap().changes.unwrap()
        .into_values().next().unwrap()
        .into_iter().next().unwrap();
    let result = apply_text_edit(src, &edit);
    // The original @param x annotation must remain exactly once — not duplicated.
    let x_count = result.lines().filter(|l| l.contains("---@param x")).count();
    assert_eq!(x_count, 1, "should keep original @param x exactly once, found {} occurrences", x_count);
    assert!(result.contains("---@param y"), "should add missing @param y");
}

#[test]
fn source_action_generate_stubs_cursor_inside_body() {
    // Cursor inside the function body (not on the `function` keyword line) should still work.
    let src = "local function compute(val)\n    local result = val * 2\n    return result\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    // cursor on the `local result` line (line 1)
    let action = generate_stubs_at(src, &tree, &analysis, 1, 4)
        .expect("expected source action when cursor is inside function body");
    let edit = action.edit.unwrap().changes.unwrap()
        .into_values().next().unwrap()
        .into_iter().next().unwrap();
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@param val"), "should add @param val");
}

#[test]
fn source_action_generate_stubs_void_function_no_return() {
    // Function that doesn't return a value — no @return stub should be generated.
    let src = "local function setup(name)\n    print(name)\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let action = generate_stubs_at(src, &tree, &analysis, 0, 0)
        .expect("expected source action for void function with unannotated param");
    let edit = action.edit.unwrap().changes.unwrap()
        .into_values().next().unwrap()
        .into_iter().next().unwrap();
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@param name"), "should add @param name");
    // The function doesn't return, so @return any should not appear.
    assert!(!result.contains("---@return any"), "should not add @return for void function");
}

#[test]
fn source_action_generate_stubs_vararg() {
    // Function declaring `...` with no @param annotation — action should generate `---@param ... any`.
    let src = "local function forward(...)\n    return ...\nend\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let action = generate_stubs_at(src, &tree, &analysis, 0, 0)
        .expect("expected source action for vararg function");
    let edit = action.edit.unwrap().changes.unwrap()
        .into_values().next().unwrap()
        .into_iter().next().unwrap();
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("---@param ... any"), "should add ---@param ... any for varargs");
}

#[test]
fn quick_fix_fill_missing_fields_single() {
    // Single missing field: `hp` is missing, `name` is present.
    // Use ---@type annotation (same pattern as diagnostics/test.lua mf4) to trigger missing-fields.
    let src = concat!(
        "---@class QFEntity\n",
        "---@field name string\n",
        "---@field hp number\n",
        "---@type QFEntity\n",
        "local e = { name = \"bob\" }\n",
    );
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "missing-fields")
        .expect("expected missing-fields diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("hp = 0"), "should insert hp placeholder, got: {:?}", result);
    // The original `name` field should be present exactly once (not duplicated).
    assert!(result.contains("name = \"bob\""), "original field should be preserved, got: {:?}", result);
    assert_eq!(result.matches("name = ").count(), 1, "should not duplicate name field, got: {:?}", result);
}

#[test]
fn quick_fix_fill_missing_fields_multiple() {
    // Multiple missing fields: `hp` and `tag` are missing.
    let src = concat!(
        "---@class QFUnit\n",
        "---@field name string\n",
        "---@field hp number\n",
        "---@field tag string\n",
        "---@type QFUnit\n",
        "local u = { name = \"alice\" }\n",
    );
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "missing-fields")
        .expect("expected missing-fields diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("hp = 0"), "should insert hp placeholder, got: {:?}", result);
    assert!(result.contains("tag = \"\""), "should insert tag placeholder, got: {:?}", result);
}

#[test]
fn quick_fix_fill_missing_fields_type_placeholders() {
    // Verify placeholders are type-appropriate.
    let src = concat!(
        "---@class QFTyped\n",
        "---@field s string\n",
        "---@field n number\n",
        "---@field b boolean\n",
        "---@field t table\n",
        "---@type QFTyped\n",
        "local qt = { s = \"x\" }\n",
    );
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "missing-fields")
        .expect("expected missing-fields diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("n = 0"), "number placeholder should be 0, got: {:?}", result);
    assert!(result.contains("b = false"), "boolean placeholder should be false, got: {:?}", result);
    assert!(result.contains("t = {}"), "table placeholder should be {{}}, got: {:?}", result);
}

#[test]
fn quick_fix_fill_missing_fields_multiline_table() {
    // Missing field in a table already laid out across multiple lines.
    let src = concat!(
        "---@class QFMulti\n",
        "---@field x number\n",
        "---@field y number\n",
        "---@type QFMulti\n",
        "local m = {\n",
        "    x = 1,\n",
        "}\n",
    );
    let (tree, analysis) = build_analysis_for_quickfix(src);
    let diag = find_lsp_diagnostic(src, &tree, &analysis, "missing-fields")
        .expect("expected missing-fields diagnostic");
    let edit = first_quick_fix_edit(src, &tree, &analysis, &diag)
        .expect("expected a quick fix");
    let result = apply_text_edit(src, &edit);
    assert!(result.contains("y = 0"), "should insert y placeholder, got: {:?}", result);
    // The closing brace should still be on its own line.
    let lines: Vec<&str> = result.lines().collect();
    let brace_line = lines.iter().position(|l| l.trim() == "}").expect("closing brace not found");
    assert!(brace_line > 0, "closing brace should not be on the first line");
}

/// Regression test for a fuzz-discovered timeout: garbled Lua nesting unclosed
/// `local a, b = f(function() ...` calls. Each extra assignment target used to
/// lower the call's arguments again, closure bodies included, so every nesting
/// level doubled the IR until resolve_types() hit its work limit. The arguments
/// are now lowered once, so the input analyzes without hitting a safety limit.
#[test]
fn fuzz_resolve_work_limit() {
    // The fuzz input triggers deep recursion in lower_expression (nested table
    // constructors), so run on a thread with a larger stack to avoid overflow
    // in debug builds.
    let result = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let src = std::fs::read_to_string("tests/fuzz-resolve-work-limit.lua")
                .expect("fuzz reproducer file missing");
            let tree = wowlua_ls::syntax::parser::parse(&src);
            let pre_globals = Arc::new(PreResolvedGlobals::empty());
            let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
            analysis.resolve_types();
            let result = analysis.into_result();
            let diags = result.run_diagnostics(&tree);
            diags.iter().any(|d| d.code == "safety-limit")
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(!result, "nested multi-target calls should not exhaust a safety limit");
}

/// `t.x = t.x or v` reads the field through the previous write's `AssignNarrow`.
/// The read-only resolver once resolved each narrowing's value with a fresh
/// cycle set, so an unannotated field re-entered all its (unresolvable) writes
/// at every narrowing: exponential in the number of writes.
#[test]
fn chained_field_write_reads_terminate() {
    let mut src = String::from("local t = {}\n");
    for i in 0..12 {
        src.push_str(&format!("t.x = t.x or Undef{i}\n"));
    }
    src.push_str("print(t.x)\n");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (tree, result) = analyze_source(&src);
        let _ = result.run_diagnostics(&tree);
        let _ = tx.send(());
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_secs(60)).is_ok(),
        "diagnostics for chained field writes did not finish within 60s",
    );
}

fn analyze_source(src: &str) -> (SyntaxTree, AnalysisResult) {
    let tree = wowlua_ls::syntax::parser::parse(src);
    let mut analysis = Analysis::new_with_tree(&tree, Arc::new(PreResolvedGlobals::empty()), AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();
    (tree, result)
}

/// Unterminated strings typed mid-edit used to panic (and kill the language
/// server): stripping delimiters sliced through a trailing multi-byte character,
/// and narrowing sliced a lone `"` compared in an `if` condition as `[1..0]`.
#[test]
fn unterminated_strings_do_not_panic() {
    let sources = [
        "L = {}\nL[\"Hello\"] = [[你",
        "local x = [[a€",
        "local y = [==[€€",
        "local s = 'café",
        "local x\nif x == \"\nthen end\n",
    ];
    for src in sources {
        let (tree, result) = analyze_source(src);
        result.run_diagnostics(&tree);
        result.semantic_tokens(&tree);
    }
}

/// Content offsets in an `expression<C, R>` string come from its opener: an
/// unterminated long-bracket string has no closer to balance the math against.
#[test]
fn unterminated_expression_string_offsets() {
    let src = "---@class Ctx\n---@field level number\n\n---@param expr expression<Ctx, boolean>\nfunction Check(expr) end\n\nCheck([==[level > 1";
    let (tree, result) = analyze_source(src);
    let level = src.rfind("level").unwrap() as u32;
    let tokens = result.semantic_tokens(&tree);
    assert!(
        tokens.iter().any(|t| t.start == level && t.length == 5),
        "expected a token for `level` at {level}, got starts {:?}",
        tokens.iter().map(|t| t.start).collect::<Vec<_>>(),
    );
}

#[test]
fn bracket_access_string_literal_union_key() {
    // Bracket access with a string literal union key should resolve to the union of
    // matching field types (deduplicated), not a redundant `table | table | ... | nil`.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/bracket-access-union-key.lua",
        with_stubs: false,
        scan_dir: None,
    });
}

#[test]
fn toc_parser_and_diagnostics() {
    use wowlua_ls::toc;
    use std::path::Path;

    let toc_path = "tests/toc/test.toc";
    let text = std::fs::read_to_string(toc_path).unwrap();
    let doc = toc::parse_toc(&text);

    // Parser: correct number of lines
    assert!(!doc.lines.is_empty());

    // Check first line is a Header with key "Interface"
    match &doc.lines[0] {
        toc::TocLine::Header { key, value, .. } => {
            assert_eq!(key, "Interface");
            assert_eq!(value, "110100");
        }
        _ => panic!("Expected Header on line 1"),
    }

    // Diagnostics
    let toc_dir = Path::new(toc_path).parent().unwrap();
    let abs_toc_dir = std::env::current_dir().unwrap().join(toc_dir);
    let diags = toc::diagnostics::run_diagnostics(&doc, &abs_toc_dir);

    // Should have: toc-nonexistent-file (NonExistent.lua), toc-duplicate-header (Title),
    // toc-unknown-header (BogusField)
    let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
    assert!(codes.contains(&"toc-nonexistent-file"), "Missing toc-nonexistent-file, got: {:?}", codes);
    assert!(codes.contains(&"toc-duplicate-header"), "Missing toc-duplicate-header, got: {:?}", codes);
    assert!(codes.contains(&"toc-unknown-header"), "Missing toc-unknown-header, got: {:?}", codes);
    // Should NOT have missing-interface (it's present)
    assert!(!codes.contains(&"toc-missing-interface"), "Unexpected toc-missing-interface");
}

#[test]
fn toc_hover() {
    use wowlua_ls::toc;

    let text = "## Interface: 110100\n## AllowLoadGameType: mainline\n";
    let doc = toc::parse_toc(text);

    // Hover on "Interface" key
    let hover = toc::queries::hover_at(&doc, 5).unwrap();
    assert!(hover.type_str.contains("Interface"), "Expected Interface in hover, got: {}", hover.type_str);
    assert!(hover.doc.is_some());

    // Hover on interface value "110100"
    let hover = toc::queries::hover_at(&doc, 15).unwrap();
    assert!(hover.type_str.contains("War Within"), "Expected expansion name, got: {}", hover.type_str);

    // Hover on game type value "mainline"
    let hover = toc::queries::hover_at(&doc, 43).unwrap();
    assert!(hover.type_str.contains("Retail"), "Expected Retail, got: {}", hover.type_str);
}

#[test]
fn toc_completions() {
    use wowlua_ls::toc;

    let text = "## Interface: 110100\n## AllowLoadGameType: \n";
    let doc = toc::parse_toc(text);

    // Completions for field names (on empty header)
    let comps = toc::queries::completions_at(&doc, text, 24, None);
    // Should include Title but not Interface (already present)
    assert!(comps.iter().any(|c| c.label == "Title"), "Expected Title in completions");
    assert!(!comps.iter().any(|c| c.label == "Interface"), "Interface should not appear (already present)");

    // Completions for AllowLoadGameType values
    let comps = toc::queries::completions_at(&doc, text, 43, None);
    assert!(comps.iter().any(|c| c.label == "mainline"), "Expected mainline in value completions");
    assert!(comps.iter().any(|c| c.label == "cata"), "Expected cata in value completions");
}

#[test]
fn toc_definition() {
    use wowlua_ls::toc;
    let text = "existing.lua\n";
    let doc = toc::parse_toc(text);
    let toc_dir = std::env::current_dir().unwrap().join("tests/toc");

    // Go-to-definition on "existing.lua" should resolve
    let def = toc::queries::definition_at(&doc, 3, &toc_dir);
    assert!(def.is_some(), "Expected definition to resolve for existing.lua");
    assert!(def.unwrap().ends_with("existing.lua"));

    // Non-existent file should return None
    let text2 = "nonexistent.lua\n";
    let doc2 = toc::parse_toc(text2);
    let def2 = toc::queries::definition_at(&doc2, 3, &toc_dir);
    assert!(def2.is_none());
}

#[test]
fn snippet_suppressed_when_parens_follow() {
    // When swapping a function name in an existing call like `oldFunc(x)` → `newFunc(x)`,
    // completions should NOT insert a snippet with new parens/params because the `(`
    // already follows the cursor.
    let source = "local function greet(name) end\ngre(\"hi\")\n";
    // Cursor is at offset 34, right after "gre" and before "("
    let cursor = 34u32;
    assert_eq!(source.as_bytes()[cursor as usize], b'(');

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    // With snippets=true but '(' follows cursor: snippets should be suppressed
    let items = result.completions_at(&tree, cursor, source, Snippets::Enabled, CallSnippets::Enabled).unwrap();
    let greet = items.iter().find(|c| c.label == "greet").expect("should find 'greet'");
    // insert_text should be plain label (no parens/params snippet)
    assert!(
        greet.insert_text.as_ref().is_none_or(|t| !t.contains('(')),
        "snippet should be suppressed when '(' follows cursor, got: {:?}",
        greet.insert_text
    );
    assert!(
        greet.insert_text_format != Some(lsp_types::InsertTextFormat::SNIPPET),
        "insert_text_format should not be SNIPPET when '(' follows cursor"
    );

    // Sanity check: when cursor is NOT followed by '(', snippets should still work.
    // Use the same source but position the cursor in the first call (which has '(' after
    // the function name, but here we test with snippets=false as baseline).
    // The real validation that snippets work without '(' is covered by the annotation
    // completion tests (which pass snippets=false and verify label-based completions).
}

#[test]
fn snippet_omits_trailing_optional_params() {
    // When completing a function call, trailing optional parameters should not
    // get placeholder tab stops in the snippet.
    let source = "---@param x number\n---@param y? string\n---@param z? boolean\nlocal function greet(x, y, z) end\nprint(gre)\n";
    // Cursor right after "gre", before the closing ")"
    let cursor = source.find("(gre)").unwrap() as u32 + 4;
    assert_eq!(source.as_bytes()[(cursor - 1) as usize], b'e');

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result.completions_at(&tree, cursor, source, Snippets::Enabled, CallSnippets::Enabled).unwrap();
    let greet = items.iter().find(|c| c.label == "greet").expect("should find 'greet'");
    let snippet = greet.insert_text.as_ref().expect("should have snippet");
    // Only required param `x` should appear; optional `y` and `z` should be omitted
    assert_eq!(snippet, "greet(${1:x})", "trailing optional params should be omitted, got: {}", snippet);
}

#[test]
fn completion_tags_deprecated_method() {
    // A `@deprecated` method surfaces the LSP DEPRECATED completion tag so
    // editors strike it through in the popup; a non-deprecated sibling does not.
    let source = "\
---@class AceHook-3.0
AceHook = {}
---@deprecated Use :SecureHookScript instead
function AceHook:HookScript(frame, script, handler) end
function AceHook:SecureHookScript(frame, script, handler) end
AceHook:";
    let cursor = source.len() as u32;

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result
        .completions_at(&tree, cursor, source, Snippets::Disabled, CallSnippets::Disabled)
        .unwrap();

    let hook = items.iter().find(|c| c.label == "HookScript").expect("should find 'HookScript'");
    assert_eq!(
        hook.tags.as_deref(),
        Some(&[lsp_types::CompletionItemTag::DEPRECATED][..]),
        "deprecated method should carry the DEPRECATED completion tag"
    );

    let secure = items.iter().find(|c| c.label == "SecureHookScript").expect("should find 'SecureHookScript'");
    assert!(
        secure.tags.is_none(),
        "non-deprecated method should not be tagged, got: {:?}",
        secure.tags
    );
}

#[test]
fn completion_tags_deprecated_global_by_bare_name() {
    // The DEPRECATED completion tag also applies to a deprecated global
    // function completed by bare name (scope path), not just member access.
    let source = "\
---@deprecated
local function oldHelper() end
local function newHelper() end
old";
    let cursor = source.len() as u32;

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result
        .completions_at(&tree, cursor, source, Snippets::Disabled, CallSnippets::Disabled)
        .unwrap();
    let old = items.iter().find(|c| c.label == "oldHelper").expect("should find 'oldHelper'");
    assert_eq!(
        old.tags.as_deref(),
        Some(&[lsp_types::CompletionItemTag::DEPRECATED][..]),
        "deprecated global function should carry the DEPRECATED completion tag"
    );
}

#[test]
fn call_snippets_disabled_inserts_plain_name() {
    // With `completion.callSnippets` disabled (call_snippets=false), completing a function
    // name must insert just the name — no `foo(${1:x})` parameter auto-fill — even though
    // general snippet support (snippets=true) is on.
    let source = "---@param x number\nlocal function greet(x) end\nprint(gre)\n";
    let cursor = source.find("(gre)").unwrap() as u32 + 4;
    assert_eq!(source.as_bytes()[(cursor - 1) as usize], b'e');

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    // snippets=true (client supports them, general snippets enabled) but call_snippets=false.
    let items = result.completions_at(&tree, cursor, source, Snippets::Enabled, CallSnippets::Disabled).unwrap();
    let greet = items.iter().find(|c| c.label == "greet").expect("should find 'greet'");
    assert!(
        greet.insert_text.as_ref().is_none_or(|t| !t.contains('(')),
        "call snippet should be suppressed when callSnippets is disabled, got: {:?}",
        greet.insert_text
    );
    assert!(
        greet.insert_text_format != Some(lsp_types::InsertTextFormat::SNIPPET),
        "insert_text_format should not be SNIPPET when callSnippets is disabled"
    );

    // Sanity: with call_snippets=true the parameter auto-fill is still produced.
    let items = result.completions_at(&tree, cursor, source, Snippets::Enabled, CallSnippets::Enabled).unwrap();
    let greet = items.iter().find(|c| c.label == "greet").expect("should find 'greet'");
    assert_eq!(
        greet.insert_text.as_deref(),
        Some("greet(${1:x})"),
        "call snippet should be present when callSnippets is enabled"
    );
    assert_eq!(greet.insert_text_format, Some(lsp_types::InsertTextFormat::SNIPPET));
}

#[test]
fn snippet_keeps_optional_before_required() {
    // Optional params that are NOT trailing (i.e., a required param follows) should still appear.
    let source = "---@param x? number\n---@param y string\nlocal function greet(x, y) end\nprint(gre)\n";
    let cursor = source.find("(gre)").unwrap() as u32 + 4;

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result.completions_at(&tree, cursor, source, Snippets::Enabled, CallSnippets::Enabled).unwrap();
    let greet = items.iter().find(|c| c.label == "greet").expect("should find 'greet'");
    let snippet = greet.insert_text.as_ref().expect("should have snippet");
    // Both params should appear since optional `x` is not trailing
    assert_eq!(snippet, "greet(${1:x}, ${2:y})", "non-trailing optional params should be kept, got: {}", snippet);
}

#[test]
fn snippet_all_optional_becomes_no_snippet() {
    // If all params are optional, the snippet should be omitted (plain label).
    let source = "---@param x? number\n---@param y? string\nlocal function greet(x, y) end\nprint(gre)\n";
    let cursor = source.find("(gre)").unwrap() as u32 + 4;

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result.completions_at(&tree, cursor, source, Snippets::Enabled, CallSnippets::Enabled).unwrap();
    let greet = items.iter().find(|c| c.label == "greet").expect("should find 'greet'");
    // No snippet — plain completion with just parens added by the editor
    assert!(
        greet.insert_text.is_none(),
        "all-optional params should produce no snippet, got: {:?}",
        greet.insert_text
    );
}

#[test]
fn snippet_method_trailing_optional_with_self() {
    // Colon-method completion should skip self AND trim trailing optional params.
    let source = "---@class Foo\nlocal Foo = {}\n---@param x number\n---@param y? string\nfunction Foo:bar(x, y) end\nFoo:ba\nprint(Foo)\n";
    // Cursor right after "ba" in "Foo:ba"
    let cursor = source.find(":ba\n").unwrap() as u32 + 3;
    assert_eq!(source.as_bytes()[(cursor - 1) as usize], b'a');

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = Arc::new(PreResolvedGlobals::empty());
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result.completions_at(&tree, cursor, source, Snippets::Enabled, CallSnippets::Enabled).unwrap();
    let bar = items.iter().find(|c| c.label == "bar").expect("should find 'bar'");
    let snippet = bar.insert_text.as_ref().expect("should have snippet");
    // self is skipped (colon syntax), trailing optional `y` is trimmed, only `x` remains
    assert_eq!(snippet, "bar(${1:x})", "method snippet should skip self and trim trailing optional, got: {}", snippet);
}

#[test]
fn library_dirs_user() {
    // User file should see types from library directory
    run_annotation_tests(&TestConfig {
        lua_file: "tests/library-dirs/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/library-dirs"),
    });
}

#[test]
fn library_dirs_suppressed() {
    // Library file should have diagnostics suppressed
    run_annotation_tests(&TestConfig {
        lua_file: "tests/library-dirs/libs/helper.lua",
        with_stubs: false,
        scan_dir: Some("tests/library-dirs"),
    });
}

#[test]
fn string_literal_completion_no_doubled_quote() {
    // Regression: accepting a string literal completion must not produce a
    // doubled closing quote (e.g. "Recipe"" instead of "Recipe").
    let src = "---@class SLCItem\n---@field kind \"Recipe\"|\"Mount\"\nlocal item ---@type SLCItem\nif item.kind == \"\" then end\n";
    let (tree, analysis) = build_analysis_for_quickfix(src);

    // Cursor is between the two quotes of "" — byte offset of the closing "
    let empty_str_pos = src.find("\"\" then").unwrap();
    let offset = (empty_str_pos + 1) as u32; // after the opening "

    let items = analysis.completions_at(&tree, offset, src, Snippets::Disabled, CallSnippets::Disabled)
        .expect("expected string literal completions");
    let recipe = items.iter().find(|i| i.label == "Recipe")
        .expect("expected 'Recipe' completion");

    // Extract replace_start/replace_end from data
    use wowlua_ls::analysis::queries::{DATA_REPLACE_START, DATA_REPLACE_END};
    let data = recipe.data.as_ref().unwrap();
    let replace_start = data.get(DATA_REPLACE_START).unwrap().as_u64().unwrap() as u32;
    let replace_end = data.get(DATA_REPLACE_END).unwrap().as_u64().unwrap() as u32;

    // Simulate the text_edit that main_loop.rs would construct
    let new_text = recipe.insert_text.as_ref().unwrap();
    let result = format!(
        "{}{}{}",
        &src[..replace_start as usize],
        new_text,
        &src[replace_end as usize..],
    );
    assert!(
        result.contains("\"Recipe\" then"),
        "completion should produce single closing quote, got: {}",
        result,
    );
    assert!(
        !result.contains("\"Recipe\"\""),
        "completion must not produce doubled closing quote, got: {}",
        result,
    );
}

#[test]
fn library_dirs_relative_escape_user() {
    // A relative `../shared` library path that escapes the workspace root must
    // still pull in its globals/types into user files.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/library-dirs-relative-escape/addon/user.lua",
        with_stubs: false,
        scan_dir: Some("tests/library-dirs-relative-escape/addon"),
    });
}

#[test]
fn library_dirs_relative_escape_suppressed() {
    // The escaped library file is scanned for types but has diagnostics
    // suppressed (the exhaustive harness fails if any fire).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/library-dirs-relative-escape/shared/lib.lua",
        with_stubs: false,
        scan_dir: Some("tests/library-dirs-relative-escape/addon"),
    });
}

// ── Disable-directive merging (no duplicate comments) ────────────────────────

/// Helper: create a fake LSP diagnostic at the given line/col range with the given code.
fn make_lsp_diag(code: &str, start_line: u32, start_char: u32, end_line: u32, end_char: u32) -> lsp_types::Diagnostic {
    use lsp_types::{DiagnosticSeverity, NumberOrString, Position, Range};
    lsp_types::Diagnostic {
        range: Range {
            start: Position { line: start_line, character: start_char },
            end: Position { line: end_line, character: end_char },
        },
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(NumberOrString::String(code.to_string())),
        source: Some("wowlua_ls".to_string()),
        message: "test".to_string(),
        ..Default::default()
    }
}

/// Extract the text edit from a named code action.
fn find_action_edit<'a>(
    actions: &'a [lsp_types::CodeActionOrCommand],
    title_contains: &str,
) -> Option<&'a lsp_types::TextEdit> {
    actions.iter().find_map(|a| {
        if let lsp_types::CodeActionOrCommand::CodeAction(ca) = a
            && ca.title.contains(title_contains) {
                let changes = ca.edit.as_ref()?.changes.as_ref()?;
                return changes.values().next()?.first();
            }
        None
    })
}

#[test]
fn disable_line_merges_into_existing_directive() {
    let src = "local x = foo.bar ---@diagnostic disable-line: undefined-field\n";
    let diag = make_lsp_diag("redundant-or", 0, 10, 0, 17);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `redundant-or` on this line")
        .expect("should have disable-line action");
    let result = apply_text_edit(src, edit);
    // Should append to existing directive, not create a new one
    assert!(
        result.contains("---@diagnostic disable-line: undefined-field, redundant-or"),
        "expected merged directive, got: {:?}", result,
    );
    assert_eq!(
        result.matches("---@diagnostic disable-line:").count(), 1,
        "should have exactly one disable-line directive",
    );
}

#[test]
fn disable_line_no_duplicate_when_code_already_present() {
    let src = "local x = foo.bar ---@diagnostic disable-line: undefined-field\n";
    let diag = make_lsp_diag("undefined-field", 0, 10, 0, 17);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `undefined-field` on this line")
        .expect("should have disable-line action");
    let result = apply_text_edit(src, edit);
    // Code is already present — should not duplicate
    assert_eq!(result, src, "should be unchanged when code already present");
}

#[test]
fn disable_next_line_merges_into_existing_directive() {
    let src = "---@diagnostic disable-next-line: undefined-field\nlocal x = foo.bar\n";
    let diag = make_lsp_diag("redundant-or", 1, 10, 1, 17);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `redundant-or` for this line (above)")
        .expect("should have disable-next-line action");
    let result = apply_text_edit(src, edit);
    assert!(
        result.contains("---@diagnostic disable-next-line: undefined-field, redundant-or"),
        "expected merged directive, got: {:?}", result,
    );
    // Should NOT have inserted a second line
    assert_eq!(
        result.matches("---@diagnostic disable-next-line:").count(), 1,
        "should have exactly one disable-next-line directive",
    );
}

#[test]
fn disable_next_line_no_duplicate_when_code_already_present() {
    let src = "---@diagnostic disable-next-line: undefined-field\nlocal x = foo.bar\n";
    let diag = make_lsp_diag("undefined-field", 1, 10, 1, 17);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `undefined-field` for this line (above)")
        .expect("should have disable-next-line action");
    let result = apply_text_edit(src, edit);
    assert_eq!(result, src, "should be unchanged when code already present");
}

#[test]
fn disable_next_line_merges_indented_directive() {
    let src = "function foo()\n    ---@diagnostic disable-next-line: undefined-field\n    local x = bar.baz\nend\n";
    let diag = make_lsp_diag("redundant-or", 2, 14, 2, 21);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `redundant-or` for this line (above)")
        .expect("should have disable-next-line action");
    let result = apply_text_edit(src, edit);
    assert!(
        result.contains("    ---@diagnostic disable-next-line: undefined-field, redundant-or"),
        "expected merged indented directive, got: {:?}", result,
    );
    assert_eq!(
        result.matches("---@diagnostic disable-next-line:").count(), 1,
        "should have exactly one disable-next-line directive",
    );
}

#[test]
fn disable_file_merges_into_existing_directive() {
    let src = "---@diagnostic disable: unused-local\nlocal x = foo.bar\n";
    let diag = make_lsp_diag("undefined-field", 1, 10, 1, 17);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `undefined-field` for this file")
        .expect("should have disable-file action");
    let result = apply_text_edit(src, edit);
    assert!(
        result.contains("---@diagnostic disable: unused-local, undefined-field"),
        "expected merged directive, got: {:?}", result,
    );
    assert_eq!(
        result.matches("---@diagnostic disable:").count(), 1,
        "should have exactly one file-level disable directive (not counting disable-line/disable-next-line)",
    );
}

#[test]
fn disable_file_merges_directive_after_comment_header() {
    // Directive on line 2 (after a comment block) — should still be found and merged.
    let src = "--- My addon module\n--- License: MIT\n---@diagnostic disable: unused-local\nlocal x = foo.bar\n";
    let diag = make_lsp_diag("undefined-field", 3, 10, 3, 17);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `undefined-field` for this file")
        .expect("should have disable-file action");
    let result = apply_text_edit(src, edit);
    assert!(
        result.contains("---@diagnostic disable: unused-local, undefined-field"),
        "expected merged directive on line 2, got: {:?}", result,
    );
    // Should NOT have inserted at line 0
    assert!(
        result.starts_with("--- My addon module"),
        "should preserve comment header, got: {:?}", result,
    );
}

#[test]
fn disable_file_skips_directive_inside_code() {
    // A disable directive that appears AFTER code lines should not be merged into;
    // a new file-level directive should be inserted at line 0 instead.
    let src = "local x = 1\n---@diagnostic disable: unused-local\nlocal y = foo.bar\n";
    let diag = make_lsp_diag("undefined-field", 2, 10, 2, 17);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `undefined-field` for this file")
        .expect("should have disable-file action");
    let result = apply_text_edit(src, edit);
    // Should insert a NEW directive at line 0, not merge into the one after code
    assert!(
        result.starts_with("---@diagnostic disable: undefined-field\n"),
        "expected new directive at line 0, got: {:?}", result,
    );
    // The original scoped directive should be untouched
    assert!(
        result.contains("---@diagnostic disable: unused-local\n"),
        "original scoped directive should be preserved, got: {:?}", result,
    );
}

#[test]
fn disable_file_no_duplicate_when_code_already_present() {
    let src = "---@diagnostic disable: undefined-field\nlocal x = foo.bar\n";
    let diag = make_lsp_diag("undefined-field", 1, 10, 1, 17);
    let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
    let actions = lsp::compute_code_actions(&uri, src, Default::default(), &[diag], None, None);
    let edit = find_action_edit(&actions, "Disable `undefined-field` for this file")
        .expect("should have disable-file action");
    let result = apply_text_edit(src, edit);
    assert_eq!(result, src, "should be unchanged when code already present");
}

/// Helper: detect external globals by sort_text prefix (same logic as main_loop.rs).
fn has_external_globals(items: &[lsp_types::CompletionItem]) -> bool {
    items.iter().any(|item| {
        item.sort_text.as_ref()
            .is_some_and(|s| s.starts_with('2') || s.starts_with('3'))
    })
}

#[test]
fn scope_completion_external_globals_sort_text() {
    // A short prefix matching WoW API globals should produce items with
    // sort_text "2*"/"3*" (external globals), which main_loop.rs uses to
    // set isIncomplete=true and force re-query.
    let source = "print(Cr)\n";
    // Cursor right after "Cr", on the ')' — same pattern as snippet tests
    let cursor = source.find("Cr)").unwrap() as u32 + 2;
    assert_eq!(source.as_bytes()[cursor as usize], b')');

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = STUB_GLOBALS.clone();
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result.completions_at(&tree, cursor, source, Snippets::Disabled, CallSnippets::Disabled)
        .expect("should return completions for prefix 'Cr'");

    // External globals like "CreateFrame" should appear with sort_text "2*"
    assert!(has_external_globals(&items), "short prefix should include external globals");

    let ext = items.iter().find(|c| c.label == "CreateFrame")
        .expect("should find 'CreateFrame' in completions");
    assert!(
        ext.sort_text.as_ref().unwrap().starts_with('2'),
        "external global should have sort_text starting with '2', got: {:?}",
        ext.sort_text,
    );
}

#[test]
fn scope_completion_local_only_no_external_globals() {
    // When the prefix is specific enough to match only a local variable,
    // no external globals should be present → isIncomplete would be false
    // and the client won't fuzzy-match stale globals.
    let source = "local myUniqueDesigns = 1\nprint(myUniqueDesign)\n";
    let cursor = source.find("myUniqueDesign)").unwrap() as u32 + 14;
    assert_eq!(source.as_bytes()[cursor as usize], b')');

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = STUB_GLOBALS.clone();
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result.completions_at(&tree, cursor, source, Snippets::Disabled, CallSnippets::Disabled)
        .expect("should return completions for prefix 'myUniqueDesign'");

    // Only the local should match; no external globals
    assert!(!has_external_globals(&items), "specific local prefix should not include external globals");
    assert_eq!(items.len(), 1, "should only match the one local variable");
    assert_eq!(items[0].label, "myUniqueDesigns");
    assert!(
        items[0].sort_text.as_ref().unwrap().starts_with('0'),
        "local variable should have sort_text starting with '0', got: {:?}",
        items[0].sort_text,
    );
}

#[test]
fn scope_completion_locals_sort_before_globals() {
    // When both locals and globals match the same prefix, locals must sort
    // first (sort_text "0*") before globals (sort_text "2*") so the
    // relevant local appears at the top of the completion list.
    let source = "local CreateWidget = 1\nprint(Create)\n";
    let cursor = source.find("Create)").unwrap() as u32 + 6;
    assert_eq!(source.as_bytes()[cursor as usize], b')');

    let tree = wowlua_ls::syntax::parser::parse(source);
    let pre_globals = STUB_GLOBALS.clone();
    let mut analysis = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();

    let items = result.completions_at(&tree, cursor, source, Snippets::Disabled, CallSnippets::Disabled)
        .expect("should return completions for prefix 'Create'");

    // Both the local and external globals should be present
    let local_item = items.iter().find(|c| c.label == "CreateWidget")
        .expect("should find local 'CreateWidget'");
    assert!(
        local_item.sort_text.as_ref().unwrap().starts_with('0'),
        "local should sort first (prefix '0')",
    );
    assert!(has_external_globals(&items), "should include external globals like CreateFrame");

    // First item after sorting should be the local
    assert_eq!(items[0].label, "CreateWidget", "local should be first in sorted order");
}

/// The names of the workspace functions the cross-file `unused-function` check
/// finds in `dir`, built on the stubs.
fn unused_function_names(dir: &str) -> std::collections::BTreeSet<String> {
    use wowlua_ls::diagnostics::unused_function::{
        collect_file_references, find_unused_workspace_functions, scanned_function_keys_by_file,
        OwnFunctionKeys, WorkspaceReferences,
    };

    let scan_dir = std::env::current_dir().unwrap().join(dir);
    let mut project_configs = ProjectConfigs::default();
    project_configs.try_load(&scan_dir);

    let stubs = lsp::load_precomputed_stubs().expect("precomputed stubs");
    let scan = lsp::scan_workspace_with_stubs(
        std::slice::from_ref(&scan_dir), &mut project_configs, &stubs.scan_index, STUB_GLOBALS.creates_global_specs(),
    );
    let (sc, mut sa, sg, ans, se, ws_callable) = (
        scan.classes, scan.aliases, scan.globals,
        scan.addon_ns_class_files, scan.events, scan.callable_classes,
    );
    wowlua_ls::annotations::register_event_type_aliases(&mut sa, &se);
    let implicit_protected_prefix = project_configs.implicit_protected_prefix_for(&scan_dir);
    // Build on stubs so WoW API classes (e.g. GameTooltip) resolve — needed for
    // the stub|workspace union-receiver regression (CustomTip:AddDoubleLine).
    // This makes this test slower than `PreResolvedGlobals::build`, but the
    // non-stub path is still exercised by the other unused-function assertions
    // that don't involve stub types.
    let mut pg = PreResolvedGlobals::build_on_stubs(
        &STUB_GLOBALS, &sg, &sc, &sa, implicit_protected_prefix, &ans, &ws_callable,
    );
    pg.merge_events(&se);
    build_per_addon_tables_from_globals(&mut pg, &sg, &ans, &project_configs);
    let pre_globals = Arc::new(pg);

    // Analyze each file, collect reference data.
    let own_functions = scanned_function_keys_by_file(&sg);
    let mut file_refs = WorkspaceReferences::default();
    for entry in std::fs::read_dir(&scan_dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lua") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let tree = wowlua_ls::syntax::parser::parse(&text);
        let addon_table_override = pre_globals.addon_table_for_root(project_configs.addon_root_for(&path));
        let mut analysis = Analysis::new_with_tree(
            &tree,
            pre_globals.clone(),
            AnalysisConfig {
                allowed_read_globals: project_configs.allowed_read_globals_for(&path),
                allowed_write_globals: project_configs.allowed_write_globals_for(&path),
                addon_table_override,
                addon_folder_name: project_configs.addon_name_for(&path),
                ..Default::default()
            },
        );
        analysis.resolve_types();
        let result = analysis.into_result();
        let no_functions = OwnFunctionKeys::default();
        let own = own_functions.get(&path).unwrap_or(&no_functions);
        let ref_data = collect_file_references(&result, own);
        file_refs.set(path, ref_data);
    }

    let unused = find_unused_workspace_functions(
        &sg,
        &pre_globals,
        &file_refs,
        &project_configs,
    );
    unused.into_iter().map(|u| u.name).collect()
}

#[test]
fn test_unused_function_cross_file() {
    let unused_names = unused_function_names("tests/unused-function");

    // UnusedGlobal and UnusedAssignFunc should be flagged.
    assert!(
        unused_names.contains("UnusedGlobal"),
        "UnusedGlobal should be flagged as unused, got: {:?}", unused_names,
    );
    assert!(
        unused_names.contains("UnusedAssignFunc"),
        "UnusedAssignFunc should be flagged as unused, got: {:?}", unused_names,
    );

    // UsedGlobal and UsedAssignFunc should NOT be flagged (referenced from user.lua).
    assert!(
        !unused_names.contains("UsedGlobal"),
        "UsedGlobal should not be flagged",
    );
    assert!(
        !unused_names.contains("UsedAssignFunc"),
        "UsedAssignFunc should not be flagged",
    );

    // _IgnoredGlobal should NOT be flagged (underscore prefix).
    assert!(
        !unused_names.contains("_IgnoredGlobal"),
        "_IgnoredGlobal should not be flagged (underscore prefix)",
    );

    // RecursiveGlobal should NOT be flagged (locally referenced via self-recursion).
    assert!(
        !unused_names.contains("RecursiveGlobal"),
        "RecursiveGlobal should not be flagged (self-recursive)",
    );

    // Method functions: unused methods should be flagged.
    assert!(
        unused_names.contains("NS.UnusedMethod"),
        "NS.UnusedMethod should be flagged as unused, got: {:?}", unused_names,
    );
    assert!(
        unused_names.contains("NS:UnusedColonMethod"),
        "NS:UnusedColonMethod should be flagged as unused, got: {:?}", unused_names,
    );

    // Used methods should NOT be flagged.
    assert!(
        !unused_names.contains("NS.UsedMethod"),
        "NS.UsedMethod should not be flagged",
    );
    assert!(
        !unused_names.contains("NS:UsedColonMethod"),
        "NS:UsedColonMethod should not be flagged",
    );

    // Underscore-prefixed methods should NOT be flagged.
    assert!(
        !unused_names.contains("NS._IgnoredMethod"),
        "NS._IgnoredMethod should not be flagged (underscore prefix)",
    );

    // A table constructor's function entries are not flagged.
    assert!(
        !unused_names.iter().any(|n| n.contains("OnUnusedEvent")),
        "a constructor's function entry should not be flagged, got: {:?}", unused_names,
    );

    // Union-receiver regression: calling widget:Process() on AlphaWidget|BetaWidget
    // must count as a reference to BOTH classes' Process methods, not just the first.
    // The interface detection (2+ tables defining the same method name) covers this.
    assert!(
        !unused_names.contains("AlphaWidget:Process"),
        "AlphaWidget:Process should not be flagged — called via union-typed receiver",
    );
    assert!(
        !unused_names.contains("BetaWidget:Process"),
        "BetaWidget:Process should not be flagged — called via union-typed receiver",
    );

    // Stub|workspace union-receiver regression: calling tip:AddDoubleLine() on
    // GameTooltip|CustomTip must count as a reference to CustomTip's method, even
    // though the GameTooltip stub method wins the call resolution. Interface
    // detection cannot save this case (it ignores stub methods), so this exercises
    // the union-member reference tracking directly.
    assert!(
        !unused_names.contains("CustomTip:AddDoubleLine"),
        "CustomTip:AddDoubleLine should not be flagged — called via GameTooltip|CustomTip receiver, got: {:?}", unused_names,
    );
    // The genuinely-unused sibling method on the same class IS still flagged.
    assert!(
        unused_names.contains("CustomTip:UnusedTipMethod"),
        "CustomTip:UnusedTipMethod should be flagged as unused, got: {:?}", unused_names,
    );

    // Function-as-value: local assignment.
    assert!(
        !unused_names.contains("NS.FuncAsValueMethod"),
        "NS.FuncAsValueMethod should not be flagged — assigned to a local in user.lua",
    );
    // Function-as-value: passed as a callback argument (the original TSM false-positive).
    assert!(
        !unused_names.contains("NS.FuncAsArgMethod"),
        "NS.FuncAsArgMethod should not be flagged — passed as an argument in user.lua",
    );
    // Function-as-value: stored in a table constructor field.
    assert!(
        !unused_names.contains("NS.FuncInTableMethod"),
        "NS.FuncInTableMethod should not be flagged — stored in a table constructor in user.lua",
    );

    // Method called on a function return value (factory pattern).
    assert!(
        !unused_names.contains("Worker:Run"),
        "Worker:Run should not be flagged — called via w:Run() on a factory return value in user.lua, got: {:?}", unused_names,
    );
    // Worker:UnusedWorkerMethod IS unused (no references).
    assert!(
        unused_names.contains("Worker:UnusedWorkerMethod"),
        "Worker:UnusedWorkerMethod should be flagged as unused, got: {:?}", unused_names,
    );

    // Method called on class instance from table<K,V> field via local function.
    assert!(
        !unused_names.contains("Processor:Execute"),
        "Processor:Execute should not be flagged — called via p:Execute() on a local function return in user.lua, got: {:?}", unused_names,
    );
    // IsValid is called inside GetProcessor (a local function in user.lua).
    assert!(
        !unused_names.contains("Processor:IsValid"),
        "Processor:IsValid should not be flagged — called inside GetProcessor in user.lua, got: {:?}", unused_names,
    );
    assert!(
        unused_names.contains("Processor:UnusedProcessorMethod"),
        "Processor:UnusedProcessorMethod should be flagged as unused, got: {:?}", unused_names,
    );

    // Dynamic dispatch via a keyof-constrained generic: the method is named only
    // by the string literal `"DynamicMethod"` passed to disp:CallMethod(...). This
    // is a genuine reference and must not be flagged (the original TSM
    // `publisher:CallMethod(obj, "MethodName")` false-positive).
    assert!(
        !unused_names.contains("Dispatched:DynamicMethod"),
        "Dispatched:DynamicMethod should not be flagged — referenced by a string literal passed to a keyof-constrained generic, got: {:?}", unused_names,
    );
    assert!(
        !unused_names.contains("Dispatched:LaterDynamicMethod"),
        "Dispatched:LaterDynamicMethod should not be flagged — named by a later argument of a variadic keyof generic, got: {:?}", unused_names,
    );
    // The sibling method never named anywhere IS still flagged — dynamic-dispatch
    // tracking doesn't blanket-suppress the whole class.
    assert!(
        unused_names.contains("Dispatched:UnusedDynamicMethod"),
        "Dispatched:UnusedDynamicMethod should be flagged as unused, got: {:?}", unused_names,
    );

    // Register-by-name event handler (issue #58): HandlerHost.OnThing is defined and
    // registered in the SAME file (user.lua) via the string "OnThing" passed to a
    // direct `keyof T` parameter of EventRegistrar.Register. It must not be flagged.
    assert!(
        !unused_names.contains("HandlerHost.OnThing"),
        "HandlerHost.OnThing should not be flagged — registered by string name via a keyof T parameter, got: {:?}", unused_names,
    );
    // The sibling method never registered anywhere IS still flagged.
    assert!(
        unused_names.contains("HandlerHost.UnusedHostMethod"),
        "HandlerHost.UnusedHostMethod should be flagged as unused, got: {:?}", unused_names,
    );

    // Ace3 handlers named by string (issue #64): AceTimer's Schedule*Timer and
    // AceDB's RegisterCallback (incl. the omitted-method form) against the real stubs.
    for name in [
        "TimerAddon:OnTick", "TimerAddon:OnRepeat", "TimerAddon:RefreshConfig",
        "TimerAddon:OnProfileReset", "listener.OnNewProfile",
    ] {
        assert!(
            !unused_names.contains(name),
            "{name} should not be flagged — named by a string handler argument in ace3_callbacks.lua, got: {:?}", unused_names,
        );
    }
    for name in ["TimerAddon:UnusedTimerAddonMethod", "listener.UnusedListenerFunc"] {
        assert!(
            unused_names.contains(name),
            "{name} should be flagged as unused, got: {:?}", unused_names,
        );
    }

    // A local table exported to two fields (`exported_twice.lua`) is one function
    // per definition: called through one export, it isn't reported through the
    // other, and its never-called method is reported once, not exempted as an
    // interface two tables define.
    for name in ["Exported.Init", "registry.exported.Init"] {
        assert!(
            !unused_names.contains(name),
            "{name} should not be flagged — called through ns.Exported, got: {:?}", unused_names,
        );
    }
    assert!(
        unused_names.contains("Exported.NeverCalled"),
        "Exported.NeverCalled should be flagged as unused, got: {:?}", unused_names,
    );

    // Interface detection only covers methods taking `self`: a static function
    // sharing its name with another module's is still flagged.
    assert!(
        unused_names.contains("QueryModuleB.CreateQuery"),
        "QueryModuleB.CreateQuery should be flagged — a static function isn't a duck-typed interface method, got: {:?}", unused_names,
    );
    assert!(
        !unused_names.contains("QueryModuleA.CreateQuery"),
        "QueryModuleA.CreateQuery should not be flagged — called in user.lua",
    );
    for name in ["PollerA:IsReady", "PollerB:IsReady", "PollerA.Describe", "PollerB.Describe"] {
        assert!(
            !unused_names.contains(name),
            "{name} should not be flagged — shared `self` method called through an untyped receiver, got: {:?}", unused_names,
        );
    }

    // References from the defining file resolve to its file-local copy of the method.
    assert!(
        !unused_names.contains("NS.CalledInDefiningFile"),
        "NS.CalledInDefiningFile should not be flagged — called in defs.lua, got: {:?}", unused_names,
    );
    assert!(
        !unused_names.contains("NS.StoredInDefiningFile"),
        "NS.StoredInDefiningFile should not be flagged — stored in a table constructor in defs.lua, got: {:?}", unused_names,
    );
    assert!(
        unused_names.contains("NS.BracketDefinedUnused"),
        "NS.BracketDefinedUnused should be flagged — its `NS[\"...\"] = function` definition is not a reference, got: {:?}", unused_names,
    );
    assert!(
        !unused_names.contains("NS:DefinedInTwoFiles"),
        "NS:DefinedInTwoFiles should not be flagged — user.lua calls its own copy, got: {:?}", unused_names,
    );
    // A call resolving to a synthetic function (a `fun()`-typed param) has a dummy
    // definition offset of 0, which must not match a method defined at byte 0.
    assert!(
        unused_names.contains("NS.DefinedAtFileStartUnused"),
        "NS.DefinedAtFileStartUnused should be flagged — the `cb()` call is not a reference to it, got: {:?}", unused_names,
    );
    // A static function sharing the name doesn't make a `self` method an interface.
    assert!(
        unused_names.contains("ResetWidget:Reset"),
        "ResetWidget:Reset should be flagged — the only other `Reset` is static, got: {:?}", unused_names,
    );
    assert!(
        unused_names.contains("SettingsStore.Reset"),
        "SettingsStore.Reset should be flagged, got: {:?}", unused_names,
    );
}

/// Functions the game or a library calls by name aren't unused: callbacks a parent
/// class declares, event-named methods, XML handlers and bindings, `.toc` headers.
#[test]
fn unused_function_callbacks() {
    let unused: Vec<String> = unused_function_names("tests/unused-function-callbacks").into_iter().collect();
    assert_eq!(unused, [
        "AnnotatedAddon:UnusedAnnotatedMethod",
        "CallbackFrameMixin.Expanded",
        "CallbackFrameMixin:UnusedMixinMethod",
        "CallbackModule:UnusedModuleMethod",
        "Callbacks_UnusedOnCompartmentLeave",
        "Callbacks_UnusedOnHide",
        "Factory.Create",
        "GlobalObject:UnusedGlobalObjectMethod",
        "ObjectClass:UnusedObjectClassMethod",
        "Panels.UnusedPanelFunction",
        "PlainTable:OnDisable",
        "Plugin:UnusedDeclaredOnSelf",
        "SpacerFrame:UnusedSpacerMethod",
        "UnusedNamespaceFunction",
        "UnusedReassignedMethod",
        "core.UnusedFieldMethod",
        "events.UNUSED_NOT_AN_EVENT",
        "object.UnusedObjectMethod",
        "object.UnusedOtherFileMethod",
    ]);
}

#[test]
fn class_shadows_builtin() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-shadows-builtin.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn class_shadows_builtin_crossfile() {
    // Cross-file record collision: a workspace @class reusing a stub class name with
    // its own @field contract, used as a `@type table<K, CVarInfo>` field on a @class
    // table (resolved against the external class set). missing-fields must scope the
    // required set to the workspace's declared fields — no false positive — and the
    // warning fires. Two files declare the class to exercise additive partial-class
    // merging. Needs --with-stubs + scan_dir (the build_on_stubs path).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-shadows-crossfile/defs.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-shadows-crossfile"),
    });
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-shadows-crossfile/partial.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-shadows-crossfile"),
    });
}

#[test]
fn class_shadows_builtin_library_additive() {
    // A `library` file reusing a stub class name merges ADDITIVELY onto the built-in
    // (the stub table is never replaced), so the stub Frame keeps SetPoint (no
    // undefined-field) and the library's field is visible on top. This guarantees a
    // suppressed-origin file can't silently strip a built-in type from other files.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/class-shadows-library/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/class-shadows-library"),
    });
}

#[test]
fn secrets_stubs() {
    // Secret values from the generated retail stubs: taint, exemptions, hover
    // Secrecy sections, guards, and diagnostics on API results.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/stubs.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_annotations() {
    // Secret-value rules through user annotations: `secret<T>` types,
    // propagation, `@secret-guard` narrowing forms, `@secret-args`/`@secret-unless`,
    // and every `secret-*` diagnostic with guarded negatives.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/annotations.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_crossfile() {
    // `@secret-*` metadata and secret return/field types declared in another file.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/crossfile/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/secrets/crossfile"),
    });
}

#[test]
fn secrets_classic_flavor() {
    // A Classic-only project: secret types display plain and no `secret-*` fires.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/classic/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_multi_flavor() {
    // Retail + Classic: secret diagnostics fire, except inside Classic-only flavor guards.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/multi-flavor/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_guards_no_config() {
    // No config and no .toc: flavor guards (`WOW_PROJECT_ID`, `@flavor-narrows`)
    // still scope the diagnostics (they narrow from `flavor::guard_base`).
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/guards-no-config/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_guards_context() {
    // `@secret-clears` / `@secret-restriction-guard` guards (`C_Secrets`,
    // `C_RestrictedActions`, `InCombatLockdown`) clear the predicates they cover.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/guards-context/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_toc_classic() {
    // No config; the .toc `## Interface:` line says Classic Era → secrets off.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/toc-classic/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_toc_multi_interface() {
    // No config; the .toc declares Retail + Classic Era → secrets on, guard-scoped.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/toc-multi-interface/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_toc_suffix() {
    // The file is listed only in a `_Vanilla` .toc → per-file Classic Era → secrets off.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/toc-suffix/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

#[test]
fn secrets_toc_xml_include_classic() {
    // A file only the Classic TOCs load, through an XML `<Include>` chain → secrets off.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/toc-xml-include/Core/Prototype_Classic.lua",
        with_stubs: true,
        scan_dir: Some("tests/secrets/toc-xml-include"),
    });
}

#[test]
fn secrets_toc_xml_include_retail() {
    // A file only the retail TOC loads, through its XML → secrets on.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/toc-xml-include/Core/Prototype.lua",
        with_stubs: true,
        scan_dir: Some("tests/secrets/toc-xml-include"),
    });
}

#[test]
fn secrets_toc_xml_include_shared() {
    // A file every TOC loads through XML → every flavor, secrets on, guard-scoped.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/toc-xml-include/Plugins/Shared.lua",
        with_stubs: true,
        scan_dir: Some("tests/secrets/toc-xml-include"),
    });
}

#[test]
fn secrets_toc_forever() {
    // `## Interface: 16001` → Forever, which runs the retail client → secrets on.
    run_annotation_tests(&TestConfig {
        lua_file: "tests/secrets/toc-forever/test.lua",
        with_stubs: true,
        scan_dir: None,
    });
}

// A literal-only `@alias` redeclaration (`--- | "value"` lines) extends the stub's
// or another file's alias of that name rather than replacing it.
#[test]
fn alias_redeclaration_extends_literals() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/alias-extend/user.lua",
        with_stubs: true,
        scan_dir: Some("tests/alias-extend"),
    });
}

#[test]
fn alias_redeclaration_extends_literals_in_declaring_file() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/alias-extend/widgets.lua",
        with_stubs: true,
        scan_dir: Some("tests/alias-extend"),
    });
}

#[test]
fn alias_redeclaration_extends_workspace_aliases() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/alias-extend/literals.lua",
        with_stubs: true,
        scan_dir: Some("tests/alias-extend"),
    });
}

#[test]
fn alias_redeclaration_extends_workspace_aliases_without_stubs() {
    run_annotation_tests(&TestConfig {
        lua_file: "tests/alias-extend/literals.lua",
        with_stubs: false,
        scan_dir: Some("tests/alias-extend"),
    });
}
