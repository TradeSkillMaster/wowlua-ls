use std::path::PathBuf;
use std::sync::Arc;

use wowlua_ls::analysis::{Analysis, AnalysisConfig};
use wowlua_ls::plugins::PluginEngine;
use wowlua_ls::pre_globals::PreResolvedGlobals;

fn analyze_with_plugins(lua_source: &str, plugin_paths: &[PathBuf]) -> Vec<(String, String)> {
    analyze_with_plugins_and_globals(lua_source, plugin_paths, PreResolvedGlobals::empty())
}

fn analyze_with_plugins_and_globals(lua_source: &str, plugin_paths: &[PathBuf], pre_globals: PreResolvedGlobals) -> Vec<(String, String)> {
    let tree = wowlua_ls::syntax::parser::parse(lua_source);
    let pre_globals = Arc::new(pre_globals);
    let mut analysis = Analysis::new_with_tree(
        &tree, pre_globals, AnalysisConfig::default(),
    );
    analysis.resolve_types();
    let result = analysis.into_result();

    let mut engine = PluginEngine::new(plugin_paths);
    let diags = engine.run_plugins(&result, lua_source, "test://file.lua", "file.lua", plugin_paths);
    diags.into_iter().map(|d| (d.code, d.message)).collect()
}

fn plugin_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/plugins")
        .join(name)
}

#[test]
fn plugin_basic_field_access() {
    let diags = analyze_with_plugins(
        r#"
local state = {
    cache = {},
    handler = nil,
    unused = nil,
}

local x = state.cache
state.handler = function() end
local y = state.missing
"#,
        &[plugin_path("basic_plugin.lua")],
    );

    // Should detect read of undeclared field "missing"
    let has_undeclared = diags.iter().any(|(code, msg)|
        code == "test-field-tracker" && msg.contains("undeclared") && msg.contains("missing")
    );
    assert!(has_undeclared, "expected undeclared field warning for 'missing', got: {diags:?}");

    // Should detect "unused" field as never used
    let has_unused = diags.iter().any(|(code, msg)|
        code == "test-field-tracker" && msg.contains("never used") && msg.contains("unused")
    );
    assert!(has_unused, "expected unused field hint for 'unused', got: {diags:?}");
}

#[test]
fn plugin_no_false_positives() {
    let diags = analyze_with_plugins(
        r#"
local state = {
    x = nil,
    y = nil,
}

state.x = 1
local a = state.x
state.y = "hello"
local b = state.y
"#,
        &[plugin_path("basic_plugin.lua")],
    );

    // All fields are both written and read — no diagnostics expected
    let relevant: Vec<_> = diags.iter()
        .filter(|(code, _)| code == "test-field-tracker")
        .collect();
    assert!(relevant.is_empty(), "expected no plugin diagnostics, got: {relevant:?}");
}

#[test]
fn plugin_sandbox_infinite_loop() {
    // A plugin with an infinite loop should not hang — it hits the instruction limit
    let diags = analyze_with_plugins("local x = 1\n", &[plugin_path("infinite_loop_plugin.lua")]);

    // Plugin should have failed (instruction limit), producing no diagnostics
    assert!(diags.is_empty(), "infinite loop plugin should produce no diagnostics, got: {diags:?}");
}

#[test]
fn plugin_invalid_return() {
    // Should not panic — invalid plugins are logged and skipped
    let engine = PluginEngine::new(&[plugin_path("invalid_plugin.lua")]);
    assert!(engine.plugin_codes().is_empty(), "invalid plugin should not load");
}

#[test]
fn plugin_new_quiet_loads_and_runs_like_new() {
    // The parallel `check` command builds engines via `new_quiet` (one per worker
    // thread, fully silent — the load logs are emitted once up front) to avoid the
    // log spam of `map_init` rebuilding an engine per rayon job. `new_quiet` must
    // load and run plugins exactly like `new` — only the per-plugin logging is
    // suppressed — so this guards against the refactor silently dropping plugin
    // loading on the check path.
    let path = plugin_path("basic_plugin.lua");

    let loud = PluginEngine::new(std::slice::from_ref(&path));
    let mut quiet = PluginEngine::new_quiet(std::slice::from_ref(&path));

    // Same plugins registered, regardless of logging.
    assert_eq!(loud.plugin_codes(), quiet.plugin_codes(),
        "new_quiet must register the same plugin codes as new");
    assert_eq!(quiet.plugin_codes(), vec!["test-field-tracker"],
        "new_quiet should load the basic plugin");

    // A quietly-built engine still actually runs plugins.
    let src = "local s = { used = nil }\nlocal a = s.missing\n";
    let tree = wowlua_ls::syntax::parser::parse(src);
    let mut analysis = Analysis::new_with_tree(
        &tree, Arc::new(PreResolvedGlobals::empty()), AnalysisConfig::default());
    analysis.resolve_types();
    let result = analysis.into_result();
    let diags = quiet.run_plugins(&result, src, "test://file.lua", "file.lua", std::slice::from_ref(&path));
    assert!(diags.iter().any(|d| d.code == "test-field-tracker"),
        "new_quiet engine should run plugins, got: {diags:?}");
}

#[test]
fn plugin_method_call_args() {
    // Test that method_calls() and args() work for the DBM-style pattern
    let diags = analyze_with_plugins(
        r#"
local obj = {}
obj:register("EVENT_A")
obj:register("EVENT_B")
"#,
        &[plugin_path("method_args_plugin.lua")],
    );

    let string_args: Vec<_> = diags.iter()
        .filter(|(code, _)| code == "test-method-args")
        .collect();
    assert_eq!(string_args.len(), 2, "expected 2 string arg warnings, got: {string_args:?}");
    assert!(string_args.iter().any(|(_, msg)| msg.contains("EVENT_A")));
    assert!(string_args.iter().any(|(_, msg)| msg.contains("EVENT_B")));
}

#[test]
fn plugin_bracket_access_counts_as_read() {
    let diags = analyze_with_plugins(
        r#"
local state = {
    names = {},
}
state.names["foo"] = "bar"
"#,
        &[plugin_path("basic_plugin.lua")],
    );

    // state.names["foo"] = ... should count as a read of "names" (dot access to get the table)
    let false_positive: Vec<_> = diags.iter()
        .filter(|(code, msg)| code == "test-field-tracker" && msg.contains("names"))
        .collect();
    assert!(false_positive.is_empty(), "bracket-indexed field should not be flagged: {false_positive:?}");
}

#[test]
fn plugin_tsm_private_pattern() {
    let tsm_plugin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../TradeSkillMaster/Tests/wowlua_private_plugin.lua");

    if !tsm_plugin.exists() {
        eprintln!("skipping: TSM plugin not found at {}", tsm_plugin.display());
        return;
    }

    let diags = analyze_with_plugins(
        r#"
local private = {
    db = nil,
    query = nil,
    timer = nil,
    unused = nil,
}

function private.OnLoad()
    private.db = CreateDB()
    private.query = private.db:NewQuery()
end

function private.OnUpdate()
    private.timer = GetTime()
    local x = private.missing
end

function private.NeverCalled()
end
"#,
        &[tsm_plugin],
    );

    // Should detect read of undeclared field "missing"
    let has_undeclared = diags.iter().any(|(code, msg)|
        code == "tsm-private" && msg.contains("undeclared") && msg.contains("missing")
    );
    assert!(has_undeclared, "expected undeclared field warning, got: {diags:?}");

    // Should detect "unused" field never used
    let has_unused = diags.iter().any(|(code, msg)|
        code == "tsm-private" && msg.contains("never used") && msg.contains("unused")
    );
    assert!(has_unused, "expected unused field hint, got: {diags:?}");

    // Should detect NeverCalled
    let has_uncalled = diags.iter().any(|(code, msg)|
        code == "tsm-private" && msg.contains("never called") && msg.contains("NeverCalled")
    );
    assert!(has_uncalled, "expected uncalled function hint, got: {diags:?}");

    // Should NOT flag db/query/timer (they're written and read)
    let false_positives: Vec<_> = diags.iter()
        .filter(|(code, msg)| code == "tsm-private" && (msg.contains("'db'") || msg.contains("'query'") || msg.contains("'timer'")))
        .collect();
    assert!(false_positives.is_empty(), "unexpected diagnostics on used fields: {false_positives:?}");
}

#[test]
fn plugin_dot_syntax_defs_and_calls() {
    let diags = analyze_with_plugins(
        r#"
local private = {
    db = nil,
}

function private.OnLoad()
    private.db = 1
end

function private.OnUpdate()
    private.OnLoad()
end

private.Cleanup()
"#,
        &[plugin_path("dot_syntax_plugin.lua")],
    );

    let relevant: Vec<_> = diags.iter()
        .filter(|(code, _)| code == "test-dot-syntax")
        .collect();

    // Should find 3 dot-syntax defs: OnLoad, OnUpdate, Cleanup (wait — Cleanup has no def)
    let defs: Vec<_> = relevant.iter()
        .filter(|(_, msg)| msg.starts_with("def: "))
        .collect();
    assert_eq!(defs.len(), 2, "expected 2 dot-syntax defs (OnLoad, OnUpdate), got: {defs:?}");
    assert!(defs.iter().any(|(_, msg)| msg.contains("OnLoad")), "missing OnLoad def: {defs:?}");
    assert!(defs.iter().any(|(_, msg)| msg.contains("OnUpdate")), "missing OnUpdate def: {defs:?}");

    // Should find 2 dot-syntax calls: OnLoad (called from OnUpdate) and Cleanup
    let calls: Vec<_> = relevant.iter()
        .filter(|(_, msg)| msg.starts_with("call: "))
        .collect();
    assert_eq!(calls.len(), 2, "expected 2 dot-syntax calls (OnLoad, Cleanup), got: {calls:?}");
    assert!(calls.iter().any(|(_, msg)| msg.contains("OnLoad")), "missing OnLoad call: {calls:?}");
    assert!(calls.iter().any(|(_, msg)| msg.contains("Cleanup")), "missing Cleanup call: {calls:?}");
}

#[test]
fn plugin_colon_calls_still_work() {
    // Verify colon-style calls are still captured after the dot-syntax expansion
    let diags = analyze_with_plugins(
        r#"
local obj = {}
obj:register("EVENT_A")
obj.configure("setting")
"#,
        &[plugin_path("dot_syntax_plugin.lua")],
    );

    let calls: Vec<_> = diags.iter()
        .filter(|(code, msg)| code == "test-dot-syntax" && msg.starts_with("call: "))
        .collect();
    assert_eq!(calls.len(), 2, "expected both colon and dot calls, got: {calls:?}");
    assert!(calls.iter().any(|(_, msg)| msg.contains("register")), "missing colon call: {calls:?}");
    assert!(calls.iter().any(|(_, msg)| msg.contains("configure")), "missing dot call: {calls:?}");
}

#[test]
fn plugin_find_event_declarations() {
    use wowlua_ls::annotations::EventDecl;
    use wowlua_ls::pre_globals::EventPayloadParam;

    let mut pg = PreResolvedGlobals::empty();
    pg.merge_events(&[
        EventDecl {
            event_type: "WowEvent".into(),
            event_name: "ENCOUNTER_END".into(),
            params: vec![
                EventPayloadParam {
                    name: "encounterID".into(),
                    type_name: "number".into(),
                    nilable: false,
                    description: Some("The encounter ID".into()),
                },
                EventPayloadParam {
                    name: "encounterName".into(),
                    type_name: "string".into(),
                    nilable: false,
                    description: None,
                },
            ],
            documentation: None,
            secret_when: Vec::new(),
            def_range: Some((100, 150)),
            def_path: Some(std::path::PathBuf::from("/tmp/events.lua")),
        },
        EventDecl {
            event_type: "WowEvent".into(),
            event_name: "PLAYER_LOGIN".into(),
            params: vec![],
            documentation: None,
            secret_when: Vec::new(),
            def_range: Some((200, 230)),
            def_path: Some(std::path::PathBuf::from("/tmp/events.lua")),
        },
        EventDecl {
            event_type: "FrameEvent".into(),
            event_name: "OnLoad".into(),
            params: vec![
                EventPayloadParam {
                    name: "self".into(),
                    type_name: "Frame".into(),
                    nilable: false,
                    description: None,
                },
            ],
            documentation: None,
            secret_when: Vec::new(),
            def_range: None,
            def_path: None,
        },
    ]);

    let diags = analyze_with_plugins_and_globals(
        "local x = 1\n",
        &[plugin_path("event_decl_plugin.lua")],
        pg,
    );

    let relevant: Vec<_> = diags.iter()
        .filter(|(code, _)| code == "test-event-decl")
        .collect();

    // Should find all 3 events
    let hints: Vec<_> = relevant.iter()
        .filter(|(_, msg)| msg.contains("/"))
        .collect();
    assert_eq!(hints.len(), 3, "expected 3 event declarations, got: {hints:?}");

    // Check specific events with params
    assert!(hints.iter().any(|(_, msg)|
        msg.contains("WowEvent/ENCOUNTER_END") && msg.contains("encounterID:number") && msg.contains("encounterName:string")
    ), "missing ENCOUNTER_END with params: {hints:?}");

    assert!(hints.iter().any(|(_, msg)|
        msg.contains("WowEvent/PLAYER_LOGIN")
    ), "missing PLAYER_LOGIN: {hints:?}");

    assert!(hints.iter().any(|(_, msg)|
        msg.contains("FrameEvent/OnLoad") && msg.contains("self:Frame")
    ), "missing OnLoad: {hints:?}");

    // Check source_uri is present for events with def_path
    assert!(hints.iter().any(|(_, msg)|
        msg.contains("ENCOUNTER_END") && msg.contains("from=file:///tmp/events.lua")
    ), "missing source_uri for ENCOUNTER_END: {hints:?}");

    // Check description propagation
    assert!(hints.iter().any(|(_, msg)|
        msg.contains("encounterID:number(The encounter ID)")
    ), "missing description for encounterID: {hints:?}");

    // Check type_name filter: should report wow_count=2
    let filter_msg = relevant.iter()
        .find(|(_, msg)| msg.starts_with("wow_count="));
    assert_eq!(filter_msg.map(|(_, m)| m.as_str()), Some("wow_count=2"),
        "type_name filter should return 2 WowEvent entries, got: {relevant:?}");
}

#[test]
fn plugin_comparison_range_is_the_comparison_not_definition() {
    // Regression: `param:comparisons()` must report the range of the comparison
    // expression itself. The IR carries no use-site range on SymbolRef/Literal
    // operands, so the old operand fallback resolved the param to its *definition*
    // site and the string literal to offset 0 — producing a range that spanned the
    // whole region between the param definition and the comparison (a giant underline).
    let src = r#"
local private = {}

---@param action string
function private.Handler(action)
    if action == "FOO" then
        return 1
    elseif action == "BAR" then
        return 2
    end
end
"#;

    let diags = analyze_with_plugins(src, &[plugin_path("comparison_range_plugin.lua")]);

    let relevant: Vec<_> = diags.iter()
        .filter(|(code, _)| code == "test-comparison-range")
        .collect();
    assert_eq!(relevant.len(), 2, "expected 2 comparison diagnostics, got: {relevant:?}");

    // Each message is "<literal>:<start>:<end>". The range must cover exactly the
    // `action == "LIT"` comparison text, not the param definition.
    for lit in ["FOO", "BAR"] {
        let needle = format!("action == \"{lit}\"");
        let start = src.find(&needle).expect("comparison text present") as u32;
        let end = start + needle.len() as u32;
        let expected = format!("{lit}:{start}:{end}");
        assert!(relevant.iter().any(|(_, msg)| *msg == expected),
            "expected comparison range {expected:?} for {lit}, got: {relevant:?}");
    }
}

#[test]
fn plugin_param_type_name() {
    let diags = analyze_with_plugins(
        r#"
local Handler = {}

---@param action ActionType
---@param count number
function Handler.OnAction(action, count)
end

function Handler.Untyped(x)
end

---@param callback? fun()
---@param tag string|nil
function Handler.Nilable(callback, tag)
end
"#,
        &[plugin_path("param_type_plugin.lua")],
    );

    let relevant: Vec<_> = diags.iter()
        .filter(|(code, _)| code == "test-param-type")
        .collect();

    // OnAction has two typed, non-nilable params
    assert!(relevant.iter().any(|(_, msg)| msg == "action:ActionType:N"),
        "expected action:ActionType:N, got: {relevant:?}");
    assert!(relevant.iter().any(|(_, msg)| msg == "count:number:N"),
        "expected count:number:N, got: {relevant:?}");

    // Untyped param should report nil for type_name, not nilable
    assert!(relevant.iter().any(|(_, msg)| msg == "x:nil:N"),
        "expected x:nil:N for untyped param, got: {relevant:?}");

    // @param callback? fun() — nilable via name suffix
    assert!(relevant.iter().any(|(_, msg)| msg == "callback:fun():Y"),
        "expected callback:fun():Y, got: {relevant:?}");

    // @param tag string|nil — nilable via type containing nil (formatted as string?)
    assert!(relevant.iter().any(|(_, msg)| msg == "tag:string?:Y"),
        "expected tag:string?:Y, got: {relevant:?}");
}

/// A scratch directory for plugin files a test writes itself.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wowlua_ls_plugin_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn analysis_of(lua_source: &str) -> wowlua_ls::analysis::AnalysisResult {
    let tree = wowlua_ls::syntax::parser::parse(lua_source);
    let mut analysis = Analysis::new_with_tree(
        &tree, Arc::new(PreResolvedGlobals::empty()), AnalysisConfig::default(),
    );
    analysis.resolve_types();
    analysis.into_result()
}

#[test]
fn plugin_cannot_write_files_through_package_loaded() {
    // The reported escape: `package.loaded.io` survived the old deny-list, so a
    // workspace's plugin could write files when the workspace was opened or
    // `check`ed.
    let dir = scratch_dir("escape");
    let target = dir.join("written.txt");
    let plugin = dir.join("lint.lua");
    std::fs::write(&plugin, format!(
        "local f = package.loaded.io.open({:?}, 'w')\nf:write('escaped')\nf:close()\nreturn {{ code = 'lint', run = function() end }}\n",
        target.to_string_lossy(),
    )).unwrap();

    let engine = PluginEngine::new(std::slice::from_ref(&plugin));
    assert!(engine.plugin_codes().is_empty(), "the plugin's top-level chunk should fail");
    assert!(!target.exists(), "the plugin wrote {}", target.display());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plugin_cannot_reach_any_escape_route() {
    let diags = analyze_with_plugins("local x = 1\n", &[plugin_path("escape_probe_plugin.lua")]);
    assert_eq!(diags, vec![("test-escape-probe".to_string(), "reached: ".to_string())]);
}

#[test]
fn plugin_bytecode_is_rejected() {
    // Lua 5.1 doesn't verify bytecode; a crafted binary chunk corrupts memory.
    let dir = scratch_dir("bytecode");
    let plugin = dir.join("compiled.lua");
    let lua = mlua::Lua::new();
    let bytecode: mlua::LuaString = lua
        .load(r#"return string.dump(function() return { code = "compiled", run = function() end } end)"#)
        .eval()
        .unwrap();
    std::fs::write(&plugin, &*bytecode.as_bytes()).unwrap();
    let engine = PluginEngine::new(std::slice::from_ref(&plugin));
    assert!(engine.plugin_codes().is_empty(), "a binary chunk should not load");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plugin_with_a_byte_order_mark_loads() {
    // Windows editors save one; it is never part of the code.
    let dir = scratch_dir("bom");
    let plugin = dir.join("bom.lua");
    std::fs::write(&plugin, b"\xEF\xBB\xBFreturn { code = 'bom', run = function() end }\n").unwrap();
    let engine = PluginEngine::new(std::slice::from_ref(&plugin));
    assert_eq!(engine.plugin_codes(), ["bom"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plugin_objects_only_work_during_their_run() {
    // Kept objects would otherwise pin a file's whole analysis snapshot (and
    // emit diagnostics into a finished run) for as long as the plugin likes.
    let src = "local state = {}\nlocal y = state.x\n";
    let result = analysis_of(src);
    let path = plugin_path("keeper_plugin.lua");
    let mut engine = PluginEngine::new(std::slice::from_ref(&path));
    let first = engine.run_plugins(&result, src, "test://file.lua", "file.lua", std::slice::from_ref(&path));
    assert!(first.is_empty(), "{first:?}");
    let second = engine.run_plugins(&result, src, "test://file.lua", "file.lua", std::slice::from_ref(&path));
    let messages: Vec<_> = second.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(messages, vec!["stale: false false false false false"]);
}

#[test]
fn plugins_do_not_share_globals() {
    let paths = [plugin_path("global_writer_plugin.lua"), plugin_path("global_reader_plugin.lua")];
    let diags = analyze_with_plugins("local x = 1\n", &paths);
    let messages: Vec<_> = diags.iter().map(|(_, m)| m.as_str()).collect();
    assert_eq!(messages, vec!["writer sees writer", "reader sees nil"]);
}

#[test]
fn plugin_diagnostics_are_capped() {
    let diags = analyze_with_plugins("local x = 1\n", &[plugin_path("flood_plugin.lua")]);
    assert_eq!(diags.len(), 1000);
    assert!(diags.iter().all(|(_, m)| m.len() == 4096), "messages should be cut to 4096 bytes");
}

#[test]
fn plugin_cannot_catch_the_instruction_limit() {
    let diags = analyze_with_plugins("local x = 1\n", &[plugin_path("caught_limit_plugin.lua")]);
    assert!(diags.is_empty(), "the run should fail despite the pcall, got: {diags:?}");
}

#[test]
fn plugin_code_length_is_capped() {
    let engine = PluginEngine::new(&[plugin_path("long_code_plugin.lua")]);
    assert!(engine.plugin_codes().is_empty(), "an over-long code should not load");
}

#[test]
fn plugin_files_must_be_small_regular_files() {
    // The config names the file, so it can name anything: a device that never
    // ends, a directory, or something too large to be a plugin.
    let dir = scratch_dir("not_a_file");
    let large = dir.join("large.lua");
    std::fs::write(&large, format!("return {{ code = 'large', run = function() end }}\n{}", "-- padding\n".repeat(110_000))).unwrap();
    let mut paths = vec![dir.clone(), large];
    if cfg!(unix) {
        paths.push(PathBuf::from("/dev/zero"));
    }
    let engine = PluginEngine::new(&paths);
    assert!(engine.plugin_codes().is_empty(), "{:?}", engine.plugin_codes());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plugin_that_runs_out_of_references_goes_on() {
    // Running out of mlua's reference slots is an error the plugin's `pcall`
    // catches, and the VM goes on working.
    let src = "local x = 1\n";
    let result = analysis_of(src);
    let path = plugin_path("crash_plugin.lua");
    let mut engine = PluginEngine::new(std::slice::from_ref(&path));
    for _ in 0..2 {
        let diags = engine.run_plugins(&result, src, "test://file.lua", "file.lua", std::slice::from_ref(&path));
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].message, "survived");
    }
}

#[test]
fn plugin_queries_answer_for_every_variable() {
    // Many file-scope tables, each read, written, called, given a method and
    // compared: the per-variable answers come from lookups built once per file.
    let mut src = String::new();
    for i in 0..200 {
        src.push_str(&format!(
            "Data{i} = {{ a = 1 }}\nData{i}.b = Data{i}.a\nData{i}:Run()\nfunction Data{i}.Handle(kind) if kind == \"x\" or kind ~= \"y\" then end end\n"
        ));
    }
    let diags = analyze_with_plugins(&src, &[plugin_path("var_census_plugin.lua")]);
    let messages: Vec<_> = diags.iter().map(|(_, m)| m.as_str()).collect();
    assert_eq!(messages, vec!["vars=200 reads=400 writes=400 calls=200 defs=200 comparisons=400"]);
}
