use super::*;

/// Run the full stubs regeneration pipeline.
/// A stub source the scan couldn't read would be missing from the blob: each is a
/// source error, so the run stops before writing.
fn note_unreadable_stubs(unreadable: &[crate::syntax::UnreadableFile], source_errors: &mut Vec<String>) {
    for file in unreadable {
        let error = format!("{}: unreadable ({})", file.path.display(), file.reason);
        if !source_errors.contains(&error) {
            source_errors.push(error);
        }
    }
}

/// The declarations a scan of the stub sources finds, readied for the build.
struct ScannedStubs {
    classes: Vec<crate::annotations::ClassDecl>,
    aliases: Vec<crate::annotations::AliasDecl>,
    globals: Vec<crate::annotations::ExternalGlobal>,
    events: Vec<crate::annotations::EventDecl>,
}

impl ScannedStubs {
    fn scan(
        paths: &[PathBuf],
        override_set: &HashSet<PathBuf>,
        flavor_map: &HashMap<String, u8>,
        source_errors: &mut Vec<String>,
    ) -> Self {
        let scan_result = crate::lsp::scan_paths_with_overrides(paths, override_set, None, &crate::annotations::StubScanIndex::default(), &crate::annotations::CreatesGlobalMap::default());
        note_unreadable_stubs(&scan_result.unreadable, source_errors);
        let (mut classes, mut aliases, mut globals, events) =
            (scan_result.classes, scan_result.aliases, scan_result.globals, scan_result.events);
        // Retype mixin-object parameters (colorRGB, ItemLocation, …) to their data type
        // so data-reading C APIs accept plain tables while methods-typed params stay strict.
        remap_mixin_data_params(&mut globals, &mut classes);

        // Apply flavor bitmask data derived from BlizzardInterfaceResources branch diffs
        apply_flavor_data(&mut globals, flavor_map);

        // Filter out addon-namespace globals from FrameXML files — those are
        // FrameXML-internal and should not leak into user addon namespaces — and the
        // fields its function bodies write on other files' tables, which aren't the
        // stubs' to declare.
        globals.retain(|g| g.name != crate::annotations::ADDON_NS_NAME && !is_workspace_only(g));

        // Register event type aliases (e.g. FrameEvent → string) before building
        // PreResolvedGlobals so that aliases referencing event types (e.g. WowEvent →
        // FrameEvent from BlizzardType.lua) can resolve during the build phase.
        crate::annotations::register_event_type_aliases(&mut aliases, &events);
        Self { classes, aliases, globals, events }
    }

    fn build(&self) -> crate::pre_globals::PreResolvedGlobals {
        let mut pre_globals = crate::pre_globals::PreResolvedGlobals::build_stub_blob(&self.globals, &self.classes, &self.aliases);
        pre_globals.merge_events(&self.events);
        pre_globals
    }
}

pub fn regenerate_stubs() {
    // FrameXML analysis can recurse deeply; 16 MB avoids stack overflow on
    // default 2 MB threads.
    rayon::ThreadPoolBuilder::new()
        .stack_size(16 * 1024 * 1024)
        .build_global()
        .unwrap_or_else(|e| log::warn!("rayon global pool already initialized: {e}"));

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // stubs/ lives at the workspace root, two levels up from this crate.
    let stubs_dir = manifest_dir.join("../../stubs");
    let overrides_dir = stubs_dir.join("overrides");
    let output_path = stubs_dir.join("precomputed.bin.zst");

    // Track per-source data collection failures. Each source validates its output
    // and appends an error if the count is suspiciously low (likely a network failure).
    // Checked at the end alongside aggregate thresholds before writing blobs.
    let mut source_errors: Vec<String> = Vec::new();

    // [TIMING] instrumentation — phase!("name") logs elapsed since the previous checkpoint.
    let timing_total = std::time::Instant::now();
    let mut timing_last = std::time::Instant::now();
    macro_rules! phase {
        ($name:expr) => {{
            let now = std::time::Instant::now();
            log::debug!("[TIMING] {:<40} {:>8.2}s", $name, now.duration_since(timing_last).as_secs_f64());
            #[allow(unused_assignments)]
            { timing_last = now; }
        }};
    }

    // Kick off clone-independent network fetches up front so they overlap with the git clones
    // below (which take ~15s and otherwise block everything). Joined later at their use sites.
    let wiki_names_handle = std::thread::spawn(fetch_wiki_function_names);
    let global_csvs_handle = std::thread::spawn(fetch_global_csvs);

    // Every BlizzardInterfaceResources file is read at the commit its branch points to now,
    // which provenance records.
    let resource_commits = ResourceCommits::resolve().unwrap_or_else(|e| {
        log::error!("Could not resolve BlizzardInterfaceResources branches: {e}");
        std::process::exit(1);
    });
    for (branch, commit) in resource_commits.iter() {
        log::info!("Resolved BlizzardInterfaceResources {branch} commit: {commit}");
    }

    // Step 1: Shallow-clone vscode-wow-api into the persistent clones cache.
    // Cached clones are reused across runs (updated via `git fetch`) unless
    // WOWLUA_LS_REFRESH_CLONES is set. tmp_dir holds throwaway scratch dirs only.
    // If WOWLUA_LS_KETHO_CLONE env var points to an existing clone, use it directly.
    let tmp_dir = std::env::temp_dir().join("wowlua-ls-stub-gen");
    let clones_dir = cache_dir().join("clones");
    let refresh_clones = std::env::var_os("WOWLUA_LS_REFRESH_CLONES").is_some();
    let clone_dir = if let Ok(existing) = std::env::var("WOWLUA_LS_KETHO_CLONE") {
        let p = PathBuf::from(existing);
        if !p.is_dir() {
            log::error!(
                "WOWLUA_LS_KETHO_CLONE path does not exist or is not a directory: {}",
                p.display()
            );
            std::process::exit(1);
        }
        log::info!("Using existing clone at {}", p.display());
        p
    } else {
        let _ = std::fs::create_dir_all(&clones_dir);
        let d = clones_dir.join("vscode-wow-api");

        log::info!("Shallow-cloning vscode-wow-api @ {VSCODE_WOW_API_BRANCH}...");

        if !ensure_shallow_clone(VSCODE_WOW_API_REPO, VSCODE_WOW_API_BRANCH, &d, refresh_clones) {
            log::error!("git clone failed");
            std::process::exit(1);
        }
        d
    };

    let rev_parse = std::process::Command::new("git")
        .current_dir(&clone_dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("Failed to run git rev-parse");
    if !rev_parse.status.success() {
        log::error!("git rev-parse HEAD failed");
        std::process::exit(1);
    }
    let vscode_wow_api_commit = String::from_utf8(rev_parse.stdout)
        .expect("Invalid UTF-8 from git rev-parse")
        .trim()
        .to_string();
    log::info!("Resolved vscode-wow-api commit: {vscode_wow_api_commit}");

    // Init submodules within the cloned repo (FramexmlAnnotations → Annotations/FrameXML).
    // `--force` discards the previous run's in-place rewrites, which the superproject's
    // `reset --hard` doesn't reach and which would otherwise be applied twice.
    let status = git_network_command(HTTP_STALL_TIMEOUT)
        .current_dir(&clone_dir)
        .args(["submodule", "update", "--init", "--recursive", "--force", "--depth", "1"])
        .status()
        .expect("Failed to run git submodule update");
    if !status.success() {
        log::error!("git submodule update failed");
        std::process::exit(1);
    }
    phase!("clone vscode-wow-api + submodules");
    // Build a virtual stubs directory structure for scanning:
    // We need the clone's Annotations + overrides + generated stubs
    let scan_tmp = tmp_dir.join("scan-stubs");
    let _ = std::fs::remove_dir_all(&scan_tmp);
    std::fs::create_dir_all(&scan_tmp).unwrap();

    // For filtering existing names, we need the clone's Lua annotations + overrides
    // Build a combined view
    let combined_stubs = tmp_dir.join("combined-stubs");
    let _ = std::fs::remove_dir_all(&combined_stubs);
    std::fs::create_dir_all(&combined_stubs).unwrap();

    // Symlink clone Annotations and overrides into combined dir
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(clone_dir.join("Annotations"), combined_stubs.join("Annotations"));
        let _ = std::os::unix::fs::symlink(&overrides_dir, combined_stubs.join("overrides"));
    }
    #[cfg(not(unix))]
    {
        // On non-unix, just copy
        copy_dir_recursive(&clone_dir.join("Annotations"), &combined_stubs.join("Annotations"));
        copy_dir_recursive(&overrides_dir, &combined_stubs.join("overrides"));
    }

    // Step 2: Clone wow-ui-source branches. The non-retail clones feed the
    // pipeline's "classic" side (`classic_ui_dirs`), which Forever shares.
    log::info!("Cloning wow-ui-source branches...");
    let mut classic_ui_branches: Vec<(&'static str, PathBuf)> = Vec::new();
    let mut classic_branch_flavors = Vec::new();
    for &branch in NON_RETAIL_UI_BRANCHES {
        let dest = clones_dir.join(format!("wow-ui-source-{branch}"));
        if ensure_shallow_clone(WOW_UI_SOURCE_REPO, branch, &dest, refresh_clones) {
            log::info!("  Cloned {branch}");
            classic_branch_flavors.push(match branch {
                "classic_era" => crate::flavor::FLAVOR_CLASSIC_ERA,
                "classic" => crate::flavor::FLAVOR_CLASSIC,
                "forever" => crate::flavor::FLAVOR_FOREVER,
                other => {
                    log::warn!("Unrecognized NON_RETAIL_UI_BRANCHES entry '{other}' — frame flavor mask will be 0");
                    0
                }
            });
            classic_ui_branches.push((branch, dest));
        } else {
            log::error!("could not clone branch {branch}");
            source_errors.push(format!("wow-ui-source {branch}: clone failed"));
        }
    }
    let classic_ui_dirs: Vec<PathBuf> = classic_ui_branches.iter().map(|(_, dir)| dir.clone()).collect();
    let retail_ui_dir = clones_dir.join("wow-ui-source-live");
    let has_retail_ui = ensure_shallow_clone(WOW_UI_SOURCE_REPO, "live", &retail_ui_dir, refresh_clones);
    if has_retail_ui {
        log::info!("  Cloned live (retail)");
    } else {
        log::warn!("could not clone live branch");
    }
    phase!("clone wow-ui-source (4 branches)");

    // Capture wow-ui-source branch commits for provenance tracking.
    let mut ui_source_commits: Vec<(String, String)> = Vec::new();
    if has_retail_ui && let Some(commit) = git_head_commit(&retail_ui_dir) {
        ui_source_commits.push(("live".to_string(), commit));
    }
    for (branch, dir) in &classic_ui_branches {
        if let Some(commit) = git_head_commit(dir) {
            ui_source_commits.push((branch.to_string(), commit));
        }
    }

    // Build all_ui_dirs + branch_flavors: classic branches + retail (for XML frame extraction)
    let mut all_ui_dirs: Vec<PathBuf> = classic_ui_dirs.clone();
    let mut branch_flavors: Vec<u8> = classic_branch_flavors;
    if has_retail_ui {
        all_ui_dirs.push(retail_ui_dir.clone());
        branch_flavors.push(crate::flavor::FLAVOR_RETAIL);
    }

    // Step 2b: Parse Blizzard APIDocumentationGenerated directly from wow-ui-source
    let blizzard_docs = if has_retail_ui {
        log::info!("Parsing Blizzard APIDocumentationGenerated (retail)...");
        parse_blizzard_api_docs(&retail_ui_dir)
    } else {
        source_errors.push("Blizzard APIDocumentation: no retail wow-ui-source clone".to_string());
        BlizzardApiDocs { functions: Vec::new(), events: Vec::new(), structures: Vec::new(), script_objects: Vec::new(), predicates: Vec::new() }
    };
    if blizzard_docs.functions.len() < 500 {
        source_errors.push(format!("Blizzard API functions: {} (expected ≥500)", blizzard_docs.functions.len()));
    }
    phase!("parse_blizzard_api_docs (retail)");

    // Step 2b1: Retail's tooltip data accessors, GameTooltip methods FrameXML defines in
    // Lua. Retail's WidgetAPI.lua lists only C methods, so the classic-only diff below
    // needs these to know retail has them.
    let tooltip_accessors = if has_retail_ui {
        collect_tooltip_accessors(&retail_ui_dir, &blizzard_docs)
    } else {
        Vec::new()
    };
    log::info!("  Tooltip data accessors: {} documented", tooltip_accessors.len());
    if tooltip_accessors.len() < 50 {
        source_errors.push(format!("Tooltip data accessors: {} (expected ≥50)", tooltip_accessors.len()));
    }

    // Step 2c: Fetch BlizzardInterfaceResources lists (all 4 branches), compute classic API
    // diff, derive retail global name universe, and compute flavor bitmasks from branch presence.
    log::info!("Fetching BlizzardInterfaceResources and computing branch diffs...");
    let mut branch_data = fetch_branch_resources(
        &combined_stubs,
        &documented_functions(&blizzard_docs),
        &documented_widget_methods(&blizzard_docs),
        &tooltip_accessor_keys(&tooltip_accessors),
        &resource_commits,
    );
    for resource in &branch_data.empty_resources {
        source_errors.push(format!("BlizzardInterfaceResources {resource}: empty (fetch failed)"));
    }
    let mut classic_diff = branch_data.classic_diff;
    let class_re = regex_lite::Regex::new(r"---@class\s+(\w+)").unwrap();
    classic_diff.override_classes = get_existing_names_with(&overrides_dir, &class_re, &[]);
    phase!("fetch_branch_resources (HTTP)");

    // Step 2d: Extract retail constants and enumerations from wow-ui-source.
    // Constants → GlobalVariables.lua values; enumerations → BlizzardEnums.lua.
    // Also collect extra global names from FrameXML source (constants + standalone functions)
    // that are not in BlizzardInterfaceResources but are accessible to addons at runtime.
    //
    // retail_api_doc and retail_fxml_consts are also threaded into generate_classic_stubs
    // so collect_classic_only_constants can diff against retail without a second scan.
    let (global_constants, retail_enums, extra_fxml_globals, retail_api_doc, retail_fxml_consts, fxml_func_names) = if has_retail_ui {
        log::info!("Extracting retail constants and enums from APIDocumentation + FrameXML...");
        let api_doc = parse_api_doc_dir(&retail_ui_dir);
        // Single Interface/ tree walk: collect both constant assignments and standalone
        // global function definitions rather than making two separate traversals.
        let (fxml_consts, fxml_funcs) = scan_interface_lua_combined(&retail_ui_dir);
        let mut constants: HashMap<String, i64> = HashMap::default();
        // Chain FrameXML first so APIDocumentation values win on duplicates.
        for (name, (typ, val)) in fxml_consts.iter().chain(api_doc.constants.iter()) {
            if typ == "number" {
                if let Ok(v) = val.parse::<i64>() {
                    constants.insert(name.clone(), v);
                } else if let Some(hex) = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X"))
                    && let Ok(v) = i64::from_str_radix(hex, 16) {
                    constants.insert(name.clone(), v);
                }
            }
        }
        log::info!("  Extracted {} numeric constants, {} enumerations", constants.len(), api_doc.enums.len());

        // Collect ALL FrameXML constant names (not just numeric) and standalone function names.
        // These supplement BlizzardInterfaceResources/FrameXML.lua which only lists functions
        // that Blizzard explicitly chose to publish (e.g. ENABLE_COLORBLIND_MODE and
        // FramePool_HideAndClearAnchors are absent from the resources list).
        log::info!("  Discovered {} standalone FrameXML global functions", fxml_funcs.len());
        let mut extra: HashSet<String> = fxml_consts.keys().cloned().collect();
        extra.extend(fxml_funcs.iter().cloned());

        let enums = api_doc.enums.clone();
        (constants, enums, extra, Some(api_doc), fxml_consts, fxml_funcs)
    } else {
        (HashMap::default(), HashMap::default(), HashSet::default(), None, HashMap::default(), HashSet::default())
    };
    phase!("extract retail constants/enums (FrameXML walk)");

    // Step 2e: Scan FrameXML utility tables (AnchorUtil, EnumUtil, ScrollUtil, etc.)
    // and their mixin classes. These are FrameXML-defined (not in Blizzard's
    // APIDocumentationGenerated or Ketho's stubs) but used by addon code.
    let fxml_util_tables = {
        // Scan retail first (authoritative method signatures win the first-writer-wins
        // fold), then the classic flavor clones so classic-only mixins/utility tables
        // — absent from Ketho's retail-only stubs — are also discovered.
        let mut util_dirs: Vec<&Path> = Vec::new();
        if has_retail_ui {
            util_dirs.push(retail_ui_dir.as_path());
        }
        util_dirs.extend(classic_ui_dirs.iter().map(|p| p.as_path()));
        if util_dirs.is_empty() {
            HashMap::default()
        } else {
            log::info!("Scanning FrameXML utility tables and mixins across {} branch(es)...", util_dirs.len());
            let tables = scan_framexml_utility_tables(&util_dirs);
            log::info!("  Discovered {} utility tables/mixins with methods", tables.len());
            tables
        }
    };
    phase!("scan FrameXML utility tables");

    // Step 3: Generate global stubs (from BlizzardInterfaceResources + FrameXML globals).
    // Extend the retail name universe with names discovered directly from wow-ui-source.
    // This catches globals that Blizzard defined in FrameXML but omitted from their
    // published resource files (GlobalAPI.lua / FrameXML.lua).
    let extended_retail_names: HashSet<String> = if extra_fxml_globals.is_empty() {
        branch_data.retail_all_names.clone()
    } else {
        log::info!("  Supplementing {} BlizzardInterfaceResources names with {} extra FrameXML globals",
            branch_data.retail_all_names.len(), extra_fxml_globals.len());
        branch_data.retail_all_names.union(&extra_fxml_globals).cloned().collect()
    };
    log::info!("Generating global stubs...");
    // Pass the actual annotation directories directly in addition to combined_stubs, so that
    // names defined in compat.lua (e.g. `strmatch = str.match`) are reliably excluded from
    // GlobalVariables.lua even if symlink traversal in combined_stubs is unreliable.
    let annotations_dir = clone_dir.join("Annotations");
    if !annotations_dir.exists() {
        log::warn!("annotations_dir does not exist: {} — GlobalVariables dedup may be incomplete", annotations_dir.display());
    }
    let extra_dirs = vec![annotations_dir.as_path(), overrides_dir.as_path()];
    let global_csvs = global_csvs_handle
        .join()
        .expect("wago CSV fetch thread panicked")
        .unwrap_or_else(|e| {
            log::error!("{e}");
            std::process::exit(1);
        });
    // Generate FrameXML utility table stubs (AnchorUtil, EnumUtil, ScrollUtil, etc.)
    // before GlobalVariables so the actual generated names can be excluded.
    // Use dedup that skips .annotated.lua files — those are full Blizzard source code
    // that defines utility table names but can't express factory closure return types.
    // Proper vendor stubs (Core/) and overrides still prevent duplicate generation.
    let fxml_dedup = get_existing_names_skip_annotated(&combined_stubs, ALL_GENERATED_FILES);
    let (fxml_util_lua, fxml_generated_names) = generate_framexml_utility_stubs(&fxml_util_tables, &fxml_dedup);

    // Exclude FrameXML utility table names from GlobalVariables.lua — they get proper
    // method stubs in FrameXMLUtilities.lua. Without this exclusion, GlobalVariables
    // emits `---@type any\nName = nil` which overrides the method definitions.
    // Uses the actual generated names (post-dedup) so the exclusion is consistent.
    let globals_for_gvars: HashSet<String> = if fxml_generated_names.is_empty() {
        extended_retail_names.clone()
    } else {
        extended_retail_names.iter()
            .filter(|name| !fxml_generated_names.contains(name.as_str()))
            .cloned()
            .collect()
    };
    let (global_strings_lua, global_vars_lua, global_colors_lua) = generate_global_stubs(
        &globals_for_gvars,
        &global_constants,
        &combined_stubs,
        &extra_dirs,
        &global_csvs,
    );
    phase!("generate_global_stubs (join wago CSV + CPU)");

    // Vendor stubs from clone (Core + FrameXML)
    let vendor_dirs = [
        clone_dir.join("Annotations/Core"),
        clone_dir.join("Annotations/FrameXML"),
    ];
    let vendor_dir_paths: Vec<PathBuf> = vendor_dirs.to_vec();

    // Step 4: Collect all wiki page names from the three passes, then batch-fetch once
    log::info!("Collecting wiki page names...");
    let mut wiki_names = match wiki_names_handle.join().expect("wiki function names fetch thread panicked") {
        Ok(names) => {
            if names.len() < 1000 {
                source_errors.push(format!("wiki function names: {} (expected ≥1000)", names.len()));
            }
            names
        }
        Err(e) => {
            source_errors.push(format!("wiki function names: {e}"));
            Vec::new()
        }
    };
    phase!("join wiki_function_names (overlapped w/ clones)");
    // Other clients' signatures of a function (`GetTalentInfo/Classic`) become its overloads
    // below; their pages are still fetched with the rest.
    let variant_pages = take_variant_pages(&mut wiki_names);
    let widget_methods = collect_widget_enrichment_methods(&vendor_dir_paths);
    let unannotated = widget_methods.iter().filter(|m| m.required_params.is_empty()).count();
    log::info!("  Widget methods needing enrichment: {unannotated}");
    log::info!("  Annotated widget methods with required params: {}", widget_methods.len() - unannotated);

    let mut all_wiki_names: HashSet<String> = HashSet::default();
    all_wiki_names.extend(classic_diff.missing.iter().cloned());
    all_wiki_names.extend(wiki_names.iter().cloned());
    all_wiki_names.extend(variant_pages.iter().map(|(_, page)| page.clone()));
    all_wiki_names.extend(widget_methods.iter().map(|m| m.api_name.clone()));
    // Fetch wiki pages for classic-only widget methods (e.g. "GameTooltip_SetTradeSkillItem")
    all_wiki_names.extend(
        classic_diff.missing_widget_methods.iter()
            .map(|(t, m)| format!("{t}_{m}"))
    );
    // Also fetch wiki pages for retail API globals — catches functions that exist
    // but aren't categorized on the wiki (e.g. InCombatLockdown, GetText).
    all_wiki_names.extend(branch_data.retail_api_names.iter().cloned());
    let all_wiki_names_vec: Vec<String> = all_wiki_names.into_iter().collect();

    let (wiki_pages, wiki_redirects, wiki_doc_paths) = if !all_wiki_names_vec.is_empty() {
        log::info!("Batch-fetching {} wiki pages...", all_wiki_names_vec.len());
        let (pages, redirects, doc_paths) = fetch_wiki_pages(&all_wiki_names_vec);
        log::info!("  Got {} wiki pages, {} redirects", pages.len(), redirects.len());
        if pages.is_empty() {
            source_errors.push("wiki pages: empty (export fetch failed)".to_string());
        }
        (pages, redirects, doc_paths)
    } else {
        (HashMap::default(), HashMap::default(), HashMap::default())
    };
    phase!("fetch_wiki_pages (HTTP, batch)");

    // Supplement wiki category names with retail API globals not in any wiki category.
    // Functions with wiki pages get full annotations; those without get bare stubs.
    let wiki_names_set: HashSet<&str> = wiki_names.iter().map(|s| s.as_str()).collect();
    let mut retail_extras: Vec<String> = branch_data.retail_api_names.iter()
        .filter(|name| !wiki_names_set.contains(name.as_str()))
        .cloned()
        .collect();
    // retail_api_names is a HashSet, so iteration order is nondeterministic. Sort the
    // appended tail so WikiGlobals.lua bare-stub order is stable across runs.
    retail_extras.sort();
    let retail_with_wiki = retail_extras.iter().filter(|n| wiki_pages.contains_key(n.as_str())).count();
    let retail_without_wiki = retail_extras.len() - retail_with_wiki;
    if !retail_extras.is_empty() {
        log::info!("  Supplemented wiki names with {} retail API globals ({} with wiki pages, {} bare stubs)",
            retail_extras.len(), retail_with_wiki, retail_without_wiki);
        wiki_names.extend(retail_extras);
    }

    // LE_* constant values for the classic stubs, from LuaEnum.lua. classic_era covers
    // Classic-only constants and its values win where branches overlap (e.g.
    // LE_EXPANSION_CLASSIC); live adds retail-only ones such as LE_EXPANSION_SHADOWLANDS,
    // and forever its own additions. The live file also feeds the Enum.* and Constants
    // stubs below.
    log::info!("Fetching LuaEnum.lua (classic_era + live + forever)...");
    let mut le_values: HashMap<String, i64> = HashMap::default();
    let mut live_lua_enum = String::new();
    for branch in ["classic_era", "live", "forever"] {
        match resource_commits.fetch(branch, "LuaEnum.lua") {
            Ok(text) => {
                for (name, val) in parse_lua_enum_le_values(&text) {
                    le_values.entry(name).or_insert(val);
                }
                if branch == "live" {
                    live_lua_enum = text;
                }
            }
            Err(e) => source_errors.push(format!("LuaEnum.lua ({branch}): fetch failed — {e}")),
        }
    }

    // Step 4a: Generate classic stubs (wiki + constant/enum + LE_* + XML frames).
    // Also returns the full union of classic enum data (classic_enum_union) so the
    // enum-merge step below can add classic-exclusive field names into retail enums
    // without a second traversal of the classic API doc directories.
    log::info!("Generating classic stubs...");
    let (mut classic_lua, classic_enum_union, frame_flavor_map) = generate_classic_stubs(
        &classic_diff,
        &wiki_pages,
        &wiki_redirects,
        &wiki_doc_paths,
        &classic_ui_dirs,
        retail_api_doc.as_ref(),
        &retail_fxml_consts,
        &le_values,
        &all_ui_dirs,
        &branch_flavors,
    );
    // Merge frame flavor data into the main flavor map so apply_flavor_data
    // picks up Variable-kind frame globals (CraftCreateButton, etc.).
    branch_data.flavor_map.extend(frame_flavor_map);
    phase!("generate_classic_stubs (LE_*, XML, fields walks)");

    // Step 4b: Enrich widget stubs with wiki-scraped annotations
    log::info!("Enriching widget stubs with wiki annotations...");
    enrich_widget_stubs(&widget_methods, &wiki_pages, &wiki_redirects);

    // Build set of known enum names for Blizzard type resolution (bare name → Enum.*)
    let known_enum_names: HashSet<String> = retail_enums.keys().cloned().collect();

    // Step 4b0: Widen GameTooltip's tooltip data accessors to the C_TooltipInfo getters
    // retail forwards them to. Runs after the enrichment above, which inserts at line
    // indices recorded before the wiki fetch.
    if let Err(e) = apply_tooltip_accessor_signatures(&clone_dir.join("Annotations/Core/Widget"), &tooltip_accessors, &known_enum_names) {
        source_errors.push(format!("Tooltip data accessors: {e}"));
    }

    // Step 4b0a: Widen Ketho's functions to the arguments and returns other clients have,
    // before the secret-value annotations below, which cover the added returns too.
    let classic_docs: Vec<BlizzardApiDocs> = classic_ui_dirs.iter().map(|dir| parse_blizzard_api_docs(dir)).collect();
    let mut client_docs = vec![(crate::flavor::FLAVOR_RETAIL, &blizzard_docs)];
    client_docs.extend(branch_flavors.iter().copied().zip(&classic_docs));
    let client_signatures = client_signatures(&client_docs, &branch_data.flavor_map, &wiki_pages, &known_enum_names);
    if let Err(e) = widen_dir_to_client_signatures(&clone_dir.join("Annotations/Core"), &client_signatures) {
        source_errors.push(e);
    }

    // Step 4b1: Secret-value annotations from the retail docs' secrecy keys, applied
    // to Ketho's vendor stubs (which drop those keys) and later to our generated files.
    log::info!("Applying secret-value annotations...");
    let secret_table_types = get_existing_names_with(&clone_dir.join("Annotations"), &class_re, &[]);
    // Structures the docs reference without defining (e.g. `AuraData`) are described
    // field by field, secrecy included, only on the wiki's `Structure <Name>` pages.
    let wiki_structure_names = undefined_structure_names(&blizzard_docs, &wiki_pages);
    let wiki_structures: Vec<BlizzardStructure> = fetch_wiki_structure_pages(&wiki_structure_names)
        .iter()
        .filter_map(|(name, text)| parse_wiki_structure(name, text))
        .collect();
    log::info!(
        "  Wiki structures: parsed {} of {} undefined structure page(s): {}",
        wiki_structures.len(), wiki_structure_names.len(), wiki_structure_names.join(", "),
    );
    if !wiki_structure_names.is_empty() && wiki_structures.is_empty() {
        source_errors.push(format!("Wiki structure pages: 0 of {} parsed (fetch failed?)", wiki_structure_names.len()));
    }
    let secret_index = build_secret_index(&blizzard_docs, &wiki_structures, &secret_table_types);
    if has_retail_ui && secret_index.is_empty() {
        source_errors.push("Secret-value index: empty (expected secrecy keys in retail APIDocumentation)".to_string());
    }
    apply_secret_annotations_to_dir(&clone_dir.join("Annotations/Core"), &secret_index);
    // The Lua library isn't in Blizzard's documentation; its numeric parameters
    // get their policy from their own annotated types.
    apply_lua_number_args_to_dir(&clone_dir.join("Annotations/Core/Lua"));
    // String enums the client compares without regard to case.
    if let Err(e) = apply_case_insensitive_aliases_to_dir(&clone_dir.join("Annotations/Core")) {
        source_errors.push(e);
    }
    // A FrameXML frame's own mixins over its intrinsic and the templates it inherits,
    // as the game applies them.
    match apply_template_mixin_order_to_dir(&clone_dir.join("Annotations/FrameXML")) {
        Ok(reordered) if reordered < MIN_TEMPLATE_MIXIN_REORDERS => source_errors.push(format!(
            "Template mixin order: {reordered} FrameXML class(es) reordered (expected ≥{MIN_TEMPLATE_MIXIN_REORDERS}; is each .xml.annotated.lua still beside its .xml?)"
        )),
        Ok(reordered) => log::info!("  Template mixin order: {reordered} FrameXML class(es) reordered"),
        Err(e) => source_errors.push(e),
    }

    // Step 4b2: Collect the final set of (class, method) pairs from Ketho's vendor stubs
    // (after wiki enrichment). Used to filter ScriptObject stubs to only new methods.
    let existing_widget_methods = collect_existing_widget_methods(&vendor_dir_paths);
    log::info!("  Existing vendor widget methods: {}", existing_widget_methods.len());

    // Step 4c: Generate CVar alias (replaces Ketho's CVar.lua)
    log::info!("Generating CVar alias from BlizzardInterfaceResources...");
    let cvar_lua = fetch_and_generate_cvar_stubs(&resource_commits);
    if cvar_lua.is_empty() {
        source_errors.push("CVar alias: empty (fetch failed)".to_string());
    }
    phase!("enrich widgets + CVar fetch (HTTP)");

    // Step 5: Collect existing names from vendor annotations + overrides for deduplication.
    // Generated stubs only fill gaps where richer hand-written annotations don't exist.
    // Exclude vendor files we generate replacements for from the dedup set.
    // Generated file names (BlizzardEnums.lua, Constants.lua, etc.) are intentionally
    // absent — they only exist in the generated output directory, not in vendor/overrides.
    // Also scan the annotation directories directly (same fix as generate_global_stubs)
    // so that names like `strmatch = str.match` from compat.lua are reliably excluded
    // even if symlink traversal in combined_stubs is unreliable.
    let mut existing_for_dedup = get_existing_names(&combined_stubs, ALL_GENERATED_FILES);
    for dir in &extra_dirs {
        let extra = get_existing_names(dir, ALL_GENERATED_FILES);
        existing_for_dedup.extend(extra);
    }

    // Step 5a: Generate wiki-documented global stubs, skipping functions already in vendor stubs.
    //
    // `wiki_names` are the members of the wiki's API-function categories — every entry has its
    // own `API <Name>` page, which means the bare global is real even when Blizzard has since
    // moved the canonical form under a C_* namespace. Two large families land here:
    //   * deprecated-but-present retail aliases (e.g. IsAddOnLoaded, GetItemInfo) that still
    //     resolve at runtime alongside their C_AddOns.* / C_Item.* replacements, and
    //   * legacy bare globals that remain the live API on Classic/Era while retail exposes only
    //     the namespaced form (e.g. GetContainerItemInfo vs C_Container.GetContainerItemInfo).
    // We previously dropped any wiki name whose bare form was absent from retail's GlobalAPI.lua
    // but had a C_* twin in the API docs. That regex-free heuristic mistook both families for
    // dead aliases and silently deleted ~200 real globals, producing false `undefined-global`
    // across addons that call the bare forms. Since a wiki API page is itself the evidence the
    // bare global exists, dedup against vendor stubs is the only filter applied here. The stubs
    // default to FLAVOR_ALL (none of these bare names appear in any branch's GlobalAPI.lua, so
    // `apply_flavor_data` adds no mask) — i.e. available on every flavor, never a false
    // `wrong-flavor-api`, while remaining usable under the Classic/Era mask where they're current.
    log::info!("Generating wiki-documented global stubs...");
    let wiki_names_filtered: Vec<String> = wiki_names
        .into_iter()
        .filter(|name| !existing_for_dedup.contains(name))
        .collect();
    log::info!("  Wiki names after dedup: {} (filtered from vendor stubs)", wiki_names_filtered.len());
    let mut wiki_globals_lua = generate_wiki_stubs(&wiki_names_filtered, &wiki_pages, &wiki_redirects, &wiki_doc_paths);

    // Step 5a1: The alternate-version pages' signatures, as overloads of the function in
    // every stub defining it — a generated one, Ketho's, or (below) the one Blizzard's
    // documentation gives — since a function the wiki and Ketho both define reads as
    // Ketho's (an override is curated).
    let variant_overloads = variant_page_overloads(&variant_pages, &wiki_pages, &wiki_redirects, &wiki_doc_paths);
    let mut vendor_files: Vec<PathBuf> = Vec::new();
    for dir in &vendor_dir_paths {
        collect_lua_paths(dir, &mut vendor_files);
    }
    vendor_files.sort();
    let mut placed_variants: HashSet<&String> = HashSet::default();
    for (base, overloads) in &variant_overloads {
        for text in [&mut wiki_globals_lua, &mut classic_lua] {
            if let Some(new) = insert_function_overloads(text, base, overloads) {
                *text = new;
                placed_variants.insert(base);
            }
        }
    }
    for path in &vendor_files {
        let Ok(mut content) = std::fs::read_to_string(path) else { continue };
        let mut changed = false;
        for (base, overloads) in &variant_overloads {
            if let Some(new) = insert_function_overloads(&content, base, overloads) {
                changed |= new != content;
                content = new;
                placed_variants.insert(base);
            }
        }
        if changed && let Err(e) = std::fs::write(path, content) {
            source_errors.push(format!("{}: writing alternate-version overloads failed — {e}", path.display()));
        }
    }
    log::info!("  Alternate-version pages: {} giving {} function(s) overloads", variant_pages.len(), variant_overloads.len());

    // Step 5b: Write generated stubs to temp dir for scanning
    let gen_dir = scan_tmp.join("generated");
    std::fs::create_dir_all(&gen_dir).unwrap();
    std::fs::write(gen_dir.join("GlobalStrings.lua"), &global_strings_lua).unwrap();
    std::fs::write(gen_dir.join("GlobalVariables.lua"), &global_vars_lua).unwrap();
    std::fs::write(gen_dir.join("GlobalColors.lua"), &global_colors_lua).unwrap();
    std::fs::write(gen_dir.join("ClassicGlobals.lua"), &classic_lua).unwrap();
    std::fs::write(gen_dir.join("WikiGlobals.lua"), &wiki_globals_lua).unwrap();
    std::fs::write(gen_dir.join("CVars.lua"), &cvar_lua).unwrap();
    std::fs::write(gen_dir.join("FrameXMLUtilities.lua"), &fxml_util_lua).unwrap();
    log::info!("  Existing names for dedup: {}", existing_for_dedup.len());

    let mut blizzard_api_lua = generate_blizzard_api_stubs(&blizzard_docs, &existing_for_dedup, &known_enum_names);
    if let Some(text) = widen_to_client_signatures(&blizzard_api_lua, &client_signatures) {
        blizzard_api_lua = text;
    }
    let mut variant_bases: Vec<&String> = variant_overloads.keys().collect();
    variant_bases.sort();
    for base in variant_bases {
        if let Some(text) = insert_function_overloads(&blizzard_api_lua, base, &variant_overloads[base]) {
            blizzard_api_lua = text;
        } else if !placed_variants.contains(base) {
            log::info!("  No generated or vendor stub defines {base}; its alternate-version pages add nothing");
        }
    }
    std::fs::write(gen_dir.join("BlizzardAPI.lua"), &blizzard_api_lua).unwrap();

    let blizzard_structures_lua = generate_blizzard_structure_stubs(&blizzard_docs, &existing_for_dedup, &known_enum_names);
    std::fs::write(gen_dir.join("BlizzardStructures.lua"), &blizzard_structures_lua).unwrap();

    // Generate ScriptObject widget method stubs for new frame methods not yet in Ketho's stubs
    log::info!("Generating ScriptObject widget method stubs...");
    let script_object_lua = generate_scriptobject_method_stubs(&blizzard_docs, &known_enum_names, &existing_widget_methods, &secret_table_types);
    std::fs::write(gen_dir.join("ScriptObjectMethods.lua"), &script_object_lua).unwrap();

    phase!("gen wiki/blizzard stubs");

    // Enums: merge APIDocumentation enums with LuaEnum.lua categories, replacing Ketho's Enum.lua.
    // APIDocumentation has 825 enums; LuaEnum.lua fills ~120 gaps (shop, housing, etc.).
    let lua_enum_cats = parse_lua_enum_categories(&live_lua_enum);
    let mut all_enums = lua_enum_cats;
    // APIDocumentation enums take precedence over LuaEnum.lua
    for (name, fields) in retail_enums {
        all_enums.insert(name, fields);
    }

    // Merge classic-exclusive enum field names into enums that already exist in the
    // combined retail/LuaEnum set.  Classic uses different names for some members
    // vs retail (e.g. ItemQuality.Standard/Good vs Common/Uncommon), so addons
    // that target both flavors get undefined-field diagnostics.  We union the
    // field names: add classic names that are absent from the retail version so
    // both flavors type-check cleanly.  Classic-only enums (not in retail at all)
    // continue to be handled by generate_classic_stubs.
    //
    // classic_enum_union was already computed inside generate_classic_stubs — no
    // second traversal of the classic API doc directories is needed here.
    {
        let mut merged_count = 0usize;
        for (enum_name, extra_fields) in &classic_enum_union {
            if let Some(existing) = all_enums.get_mut(enum_name) {
                let present: HashSet<&str> = existing.iter().map(|(n, _)| n.as_str()).collect();
                let to_add: Vec<(String, i64)> = extra_fields.iter()
                    .filter(|(n, _)| !present.contains(n.as_str()))
                    .map(|(n, v)| (n.clone(), *v))
                    .collect();
                merged_count += to_add.len();
                existing.extend(to_add);
            }
        }
        if merged_count > 0 {
            log::info!("  Merged {merged_count} classic-exclusive field name(s) into shared retail enums");
        }
    }

    log::info!("  Combined Enum.* sources: {} total", all_enums.len());
    if all_enums.len() < 500 {
        source_errors.push(format!("Enum.* stubs: {} (expected ≥500)", all_enums.len()));
    }
    let blizzard_enums_lua = generate_blizzard_enum_stubs(&all_enums, &existing_for_dedup);
    std::fs::write(gen_dir.join("BlizzardEnums.lua"), &blizzard_enums_lua).unwrap();

    // Constants: extract Constants.* sub-tables from LuaEnum.lua
    let constants_tables = parse_constants_tables(&live_lua_enum);
    if constants_tables.len() < 20 {
        source_errors.push(format!("Constants sub-tables: {} (expected ≥20)", constants_tables.len()));
    }
    let constants_lua = generate_constants_stubs(&constants_tables);
    std::fs::write(gen_dir.join("Constants.lua"), &constants_lua).unwrap();

    // Events: Blizzard APIDocumentation events (with payloads) plus FrameXML-only
    // events that aren't in APIDocumentation and so lack payload annotations, but
    // are still real, registrable events — emit those with an empty payload so
    // they're recognized as valid FrameEvents. Two FrameXML sources:
    //   1. Ketho's Event.lua `FrameEvent` alias (curated name list).
    //   2. `RegisterEvent("X")` / `RegisterUnitEvent("X", ...)` calls harvested
    //      directly from the wow-ui-source clones — these catch events (e.g.
    //      CRAFT_SHOW, GLYPH_ADDED, UNIT_HEALTH_FREQUENT, login/store/VAS events)
    //      that neither APIDocumentation nor Ketho's curated list includes.
    let event_lua_path = clone_dir.join("Annotations/Core/Data/Event.lua");
    let mut extra_event_names = std::fs::read_to_string(&event_lua_path)
        .map(|c| parse_event_alias_names(&c))
        .unwrap_or_default();
    if extra_event_names.is_empty() {
        source_errors.push("FrameEvent alias names from Event.lua: 0 (expected >0)".to_string());
    }
    let registered_events = scan_registered_events(&all_ui_dirs);
    log::info!("  Harvested {} RegisterEvent names from wow-ui-source", registered_events.len());
    if registered_events.len() < 50 {
        source_errors.push(format!("RegisterEvent names from wow-ui-source: {} (expected ≥50)", registered_events.len()));
    }
    extra_event_names.extend(registered_events);
    let blizzard_events_lua = generate_blizzard_event_stubs(&blizzard_docs, &known_enum_names, &extra_event_names);
    std::fs::write(gen_dir.join("BlizzardEvents.lua"), &blizzard_events_lua).unwrap();
    apply_secret_annotations_to_dir(&gen_dir, &secret_index);

    // FrameXML template classes. The vendored FramexmlAnnotations declares the retail
    // templates of its own snapshot, minus most Glue and Store UI ones; every branch's
    // XML fills in the rest, retail first.
    let any_class_re = regex_lite::Regex::new(r"---\s*@class\s+(?:\([^)]*\)\s*)?(\w+)").unwrap();
    let mut declared_classes = get_existing_names_with(&clone_dir.join("Annotations"), &any_class_re, &[]);
    declared_classes.extend(get_existing_names_with(&overrides_dir, &any_class_re, &[]));
    declared_classes.extend(get_existing_names_with(&gen_dir, &any_class_re, &[]));
    let mut template_branches: Vec<(&str, &Path)> = Vec::new();
    if has_retail_ui {
        template_branches.push(("live", retail_ui_dir.as_path()));
    }
    template_branches.extend(classic_ui_branches.iter().map(|(branch, dir)| (*branch, dir.as_path())));
    let (templates_lua, templates_found, templates_emitted, template_onload_members) =
        generate_template_stubs(&template_branches, &declared_classes);
    log::info!("  FrameXML templates: {templates_found} found, {templates_emitted} emitted");
    if templates_found < MIN_FRAMEXML_TEMPLATES {
        source_errors.push(format!("FrameXML templates: {templates_found} (expected ≥{MIN_FRAMEXML_TEMPLATES})"));
    }
    std::fs::write(gen_dir.join("FrameXMLTemplates.lua"), &templates_lua).unwrap();
    phase!("generate FrameXML template classes");

    // Step 6: Collect all stub file paths for scanning
    log::info!("Scanning stubs...");
    let mut override_set = crate::collections::HashSet::default();

    // Collect override stems (to determine which vendor files to skip)
    let mut override_stems = HashSet::default();
    {
        let mut override_paths = Vec::new();
        collect_lua_paths(&overrides_dir, &mut override_paths);
        for p in &override_paths {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                override_stems.insert(stem.to_string());
            }
        }
    }

    // Fail loudly if an override *file* stem shadows more than one vendor file (a
    // stem is not a unique key across the vendor tree, so a colliding override
    // would silently drop unrelated vendor content). Run this before adding the
    // skip-directive stems below: those have no backing override file and are
    // *meant* to shadow every vendor file with their stem (we regenerate that
    // data from upstream), so a multi-match is intended, not a collision.
    check_override_stem_collisions(&vendor_dirs, &override_stems);

    // Skip Ketho's vendor files that we now generate from upstream sources
    override_stems.insert("Wiki".to_string());
    override_stems.insert("Event".to_string());
    override_stems.insert("Enum".to_string());
    override_stems.insert("CVar".to_string());

    let mut paths = collect_stub_scan_paths(&vendor_dirs, &gen_dir, &overrides_dir, &override_stems, &mut override_set);

    phase!("write generated stubs + enum/constants merge");
    let mut stubs = ScannedStubs::scan(&paths, &override_set, &branch_data.flavor_map, &mut source_errors);
    phase!("scan_paths_with_overrides (pass 1)");

    // Step 6: Build PreResolvedGlobals (Pass 1 — used for FrameXML return type inference)
    log::info!("Building PreResolvedGlobals (pass 1)...");
    let mut pre_globals = stubs.build();
    phase!("PreResolvedGlobals::build (pass 1)");

    // Step 6c: Infer return types for FrameXML functions by running the analysis engine
    // on the raw Blizzard source files against the Pass 1 stubs. This catches factory
    // functions (CreateFromMixins), setmetatable patterns, tail calls through annotated
    // functions, and any other pattern the type inference engine handles.
    if has_retail_ui {
        log::info!("Inferring FrameXML function return types via analysis engine...");
        // Use the FrameXML function name set directly — these are functions defined
        // in the FrameXML Lua source (not C-level APIs) that we can analyze.
        log::info!("  {} FrameXML global function definitions to analyze", fxml_func_names.len());

        let util_table_names: HashSet<String> = fxml_util_tables.keys().cloned().collect();
        let pre_globals_arc = std::sync::Arc::new(pre_globals);
        // What the stubs say about each function, before any inferred return is written.
        // The generated files count too: e.g. GlobalColors.lua defines CreateColor with
        // @return colorRGBA, which the FrameXML source body would override.
        let docs = StubFunctionDocs::scan(&[&combined_stubs, &gen_dir]);
        let inferred_returns_path = gen_dir.join("InferredReturns.lua");
        override_set.insert(inferred_returns_path.clone());

        // The rounds after the first analyze against the Pass 1 stubs plus the
        // returns inferred so far (InferredFields isn't written yet).
        let inferred = infer_fxml_returns_to_fixpoint(
            &retail_ui_dir,
            pre_globals_arc.clone(),
            &fxml_func_names,
            &util_table_names,
            &docs,
            |inferred_returns_lua| {
                std::fs::write(&inferred_returns_path, inferred_returns_lua).unwrap();
                let paths = collect_stub_scan_paths(&vendor_dirs, &gen_dir, &overrides_dir, &override_stems, &mut override_set);
                std::sync::Arc::new(ScannedStubs::scan(&paths, &override_set, &branch_data.flavor_map, &mut source_errors).build())
            },
        );
        log::info!("  Inferred return types for {} functions", inferred.len());
        phase!("infer_fxml_return_types");

        // Step 6d: Discover undeclared field accesses on stub classes by analyzing
        // Blizzard's own wow-ui-source Lua code.  This catches runtime fields
        // populated by C++ (e.g. TooltipUtil.SurfaceArgs) that are absent from
        // APIDocumentationGenerated and vendor stubs.
        log::info!("Discovering runtime fields from wow-ui-source...");
        let onload_fields = undeclared_members(&template_onload_members, &pre_globals_arc);
        let discovered_fields = discover_runtime_fields(
            &retail_ui_dir,
            pre_globals_arc,
        );
        phase!("discover_runtime_fields");

        // Generate override stubs with @return annotations (carrying over the
        // stub definitions' annotation blocks) and re-scan.
        let inferred_returns_lua = generate_inferred_return_stubs(&inferred, &docs);
        std::fs::write(&inferred_returns_path, &inferred_returns_lua).unwrap();

        let inferred_fields_lua = generate_inferred_field_stubs(&discovered_fields, &onload_fields);
        let inferred_fields_path = gen_dir.join("InferredFields.lua");
        std::fs::write(&inferred_fields_path, &inferred_fields_lua).unwrap();
        // NOT added to override_set: InferredFields uses partial `@class`
        // declarations that must MERGE with the existing class definition.
        // Override-set membership would cause them to replace the class instead.

        // Pass 2: re-scan all stubs (including InferredReturns/InferredFields) and rebuild.
        log::info!("Re-scanning stubs with inferred returns (pass 2)...");
        paths = collect_stub_scan_paths(&vendor_dirs, &gen_dir, &overrides_dir, &override_stems, &mut override_set);
        stubs = ScannedStubs::scan(&paths, &override_set, &branch_data.flavor_map, &mut source_errors);
        phase!("scan_paths_with_overrides (pass 2)");

        log::info!("Building PreResolvedGlobals (pass 2)...");
        pre_globals = stubs.build();
        phase!("PreResolvedGlobals::build (pass 2)");
    }

    // Step 6e: Type the class fields the stub sources' code writes and the scan only
    // registers (`self.SetPoint = self.SetPointOverride` in a mixin's method) by what
    // the engine gives the written values: the inversion's class harvest, which no
    // workspace runs over the stub sources (`ClassDecl::inferred_field_types`).
    let untyped_fields = untyped_class_fields(&stubs.classes);
    let harvested = harvest_stub_class_fields(&paths, std::sync::Arc::new(pre_globals), &untyped_fields);
    let typed_fields = apply_harvested_class_fields(&mut stubs.classes, &harvested);
    log::info!("  Class fields typed from the stub sources' writes: {typed_fields} of {} untyped", untyped_fields.len());
    phase!("harvest_stub_class_fields");
    pre_globals = stubs.build();
    phase!("PreResolvedGlobals::build (harvested class fields)");

    // Drop untyped fields scanned from full-source `.annotated.lua` bodies (e.g.
    // Vector2DMixin's `self.x = x` in SetXY) that shadow a concretely-typed
    // inherited field, so the parent's authored type resolves instead of `any`.
    let stripped = pre_globals.strip_untyped_fields_shadowing_typed_ancestors();
    if !stripped.is_empty() {
        log::info!("  Stripped {} untyped field(s) shadowing typed ancestors", stripped.len());
        for (class, field) in &stripped {
            log::debug!("    {class}.{field}");
        }
    }
    // A class reads the field a parent declares (a template's `KeyValue`) over one an
    // earlier parent (its own mixin, ranked first) only holds untyped.
    let adopted = pre_globals.adopt_declared_fields_over_untyped_parents();
    if !adopted.is_empty() {
        log::info!("  Gave {} class field(s) the declaration a parent makes over an untyped one", adopted.len());
        for (class, field) in &adopted {
            log::debug!("    {class}.{field}");
        }
    }

    log::info!("  Event types: {} types, {} total events",
        pre_globals.event_types.len(),
        pre_globals.event_types.values().map(|m| m.len()).sum::<usize>());

    // The blob keeps only what the workspace scans read of the declarations.
    let (global_count, class_count) = (stubs.globals.len(), stubs.classes.len());
    let mut blob = crate::pre_globals::PrecomputedStubs {
        pre_globals,
        scan_index: crate::annotations::StubScanIndex::new(&stubs.globals, &stubs.classes),
    };
    drop(stubs);

    // Step 7: Embed every stub file the blob references for go-to-def, and rewrite
    // each path to its embedded-file key so no path from this machine (clone cache,
    // temp dir, checkout) ships in the blob.
    log::info!("Embedding stub file contents for go-to-definition...");
    let mut referenced_paths: HashSet<PathBuf> = HashSet::default();
    blob.for_each_path_mut(|path| {
        referenced_paths.insert(path.clone());
    });

    // Sorted, so the files blob's entry order doesn't follow the insertion order
    // (which follows the absolute paths' hashes).
    let mut stub_file_contents = std::collections::BTreeMap::new();
    let mut path_keys: HashMap<PathBuf, String> = HashMap::default();
    let mut file_read_failures = 0usize;
    for abs_path in referenced_paths {
        let rel = make_relative_path(&abs_path, &clone_dir, &overrides_dir, &gen_dir).unwrap_or_else(|| {
            panic!("Stub file {} is outside the vendor/overrides/generated roots, so its absolute path would ship in the blob", abs_path.display())
        });
        match std::fs::read_to_string(&abs_path) {
            Ok(content) => {
                stub_file_contents.insert(rel.clone(), content);
            }
            Err(e) => {
                file_read_failures += 1;
                log::warn!("Could not read stub file for go-to-def: {}: {e}", abs_path.display());
            }
        }
        path_keys.insert(abs_path, rel);
    }
    if file_read_failures > 0 {
        log::error!("{file_read_failures} stub file(s) could not be read for go-to-definition embedding");
    }
    blob.for_each_path_mut(|path| *path = PathBuf::from(&path_keys[path]));

    let file_count = stub_file_contents.len();

    // Check per-source data collection failures first.
    if !source_errors.is_empty() {
        for e in &source_errors {
            log::error!("Data source failure: {e}");
        }
        panic!(
            "Stub regeneration aborted — {} data source(s) failed or returned insufficient data. \
             This usually indicates a network failure or upstream repo structure change. \
             Check the log output above for errors.",
            source_errors.len(),
        );
    }

    // Validate aggregate counts — catch truncated blobs from partial failures
    // that individual source checks might not cover.
    validate_stub_counts(
        blob.pre_globals.symbols_len(),
        blob.pre_globals.functions_len(),
        blob.pre_globals.tables_len(),
        file_count,
        global_count,
        class_count,
    );

    // Step 8a: Serialize both blobs, and refuse to write them if either still holds
    // one of this machine's directories: a path field `for_each_path_mut` doesn't
    // visit would ship it.
    log::info!("Serializing stub file contents ({file_count} files)...");
    let files_encoded = bincode::serialize(&stub_file_contents).expect("bincode serialize files failed");
    log::info!("  Uncompressed: {:.1} MB", files_encoded.len() as f64 / 1_048_576.0);
    log::info!("Serializing main stubs...");
    let encoded = bincode::serialize(&blob).expect("bincode serialize failed");
    log::info!("  Uncompressed: {:.1} MB", encoded.len() as f64 / 1_048_576.0);
    let generation_dirs = [clone_dir.as_path(), clones_dir.as_path(), tmp_dir.as_path(), overrides_dir.as_path()];
    for (name, bytes) in [("precomputed-files.bin.zst", &files_encoded), ("precomputed.bin.zst", &encoded)] {
        if let Some(dir) = find_generation_dir(bytes, &generation_dirs) {
            panic!("{name} would contain the generation path {}; add the field holding it to PrecomputedStubs::for_each_path_mut", dir.display());
        }
    }

    // Step 8b: Compress and write the stub file contents blob
    let files_compressed = zstd::encode_all(files_encoded.as_slice(), 9).expect("zstd compress files failed");
    log::info!("  Compressed files blob: {:.1} MB", files_compressed.len() as f64 / 1_048_576.0);
    phase!("embed file contents + serialize/compress files blob");

    // Prepend version header (4 bytes) before the zstd payload
    let mut files_output = Vec::with_capacity(4 + files_compressed.len());
    files_output.extend_from_slice(&crate::pre_globals::BLOB_VERSION.to_le_bytes());
    files_output.extend_from_slice(&files_compressed);

    let files_output_path = stubs_dir.join("precomputed-files.bin.zst");
    std::fs::write(&files_output_path, &files_output).unwrap();
    log::info!("Files blob written to: {} ({:.1} MB)", files_output_path.display(), files_output.len() as f64 / 1_048_576.0);

    // Step 8c: Compress the main stubs blob (without file contents)
    log::info!("Compressing with zstd...");
    let compressed = zstd::encode_all(encoded.as_slice(), 9).expect("zstd compress failed");
    log::info!("  Compressed:   {:.1} MB", compressed.len() as f64 / 1_048_576.0);

    // Prepend magic + version header (8 bytes) before the zstd payload
    let mut output = Vec::with_capacity(8 + compressed.len());
    output.extend_from_slice(&crate::pre_globals::BLOB_MAGIC.to_le_bytes());
    output.extend_from_slice(&crate::pre_globals::BLOB_VERSION.to_le_bytes());
    output.extend_from_slice(&compressed);

    // Step 9: Write provenance + blob
    let mut header = format!(
        concat!(
            "# wowlua-ls precomputed stubs\n",
            "# Generated: {}\n",
            "# Source: {} @ {}\n",
        ),
        utc_now_iso8601(),
        VSCODE_WOW_API_REPO,
        vscode_wow_api_commit,
    );
    for (branch, commit) in &ui_source_commits {
        header.push_str(&format!("# Source: {} @ {} (branch: {})\n", WOW_UI_SOURCE_REPO, commit, branch));
    }
    for (branch, commit) in resource_commits.iter() {
        header.push_str(&format!("# Source: {} @ {} (branch: {})\n", BLIZZARD_RESOURCES_REPO, commit, branch));
    }
    header.push_str(&format!(
        "# Symbols: {}, Functions: {}, Tables: {}\n# Embedded source files: {}\n",
        blob.pre_globals.symbols_len(),
        blob.pre_globals.functions_len(),
        blob.pre_globals.tables_len(),
        file_count,
    ));

    let provenance_path = stubs_dir.join("precomputed-provenance.txt");
    std::fs::write(&provenance_path, &header).unwrap();
    log::info!("Provenance written to: {}", provenance_path.display());

    std::fs::write(&output_path, &output).unwrap();
    log::info!("Blob written to: {} ({:.1} MB)", output_path.display(), output.len() as f64 / 1_048_576.0);

    phase!("serialize/compress main blob + write");

    // Cleanup scratch dirs only — the persistent clones cache (clones_dir) is kept for reuse.
    log::info!("Cleaning up temp dir...");
    let _ = std::fs::remove_dir_all(&tmp_dir);

    log::debug!("[TIMING] {:<40} {:>8.2}s", "TOTAL", timing_total.elapsed().as_secs_f64());
    log::info!("Done!");
}

/// A write that only says another file's table is written into
/// (`ExternalGlobalKind::ForeignField`, `ElementStore`).
fn is_workspace_only(g: &crate::annotations::ExternalGlobal) -> bool {
    matches!(g.kind, crate::annotations::ExternalGlobalKind::ForeignField(..) | crate::annotations::ExternalGlobalKind::ElementStore { .. })
}
