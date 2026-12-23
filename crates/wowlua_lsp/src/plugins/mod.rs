mod bridge;
mod pattern;
mod query;
mod sandbox;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp_types::DiagnosticSeverity;
use mlua::prelude::*;

use crate::analysis::AnalysisResult;

/// A diagnostic emitted by a Lua plugin (owned code string, unlike built-in WowDiagnostic).
#[derive(Debug, Clone)]
pub struct PluginDiagnostic {
    pub code: String,
    pub message: String,
    pub severity: DiagnosticSeverity,
    pub start: usize,
    pub end: usize,
}

/// A loaded plugin: its own sandboxed VM, holding the validated return
/// table's `run` function.
struct LoadedPlugin {
    code: String,
    sandbox: sandbox::Sandbox,
    run_fn: LuaRegistryKey,
    source_path: PathBuf,
    /// Consecutive failure count. Plugin is disabled after MAX_FAILURES.
    failures: usize,
}

const MAX_FAILURES: usize = 5;
/// Longest diagnostic `code` a plugin may declare, in bytes.
const MAX_CODE_BYTES: usize = 64;
/// Largest plugin file loaded, in bytes.
const MAX_SOURCE_BYTES: u64 = 1024 * 1024;
/// Bytes of a plugin's error message kept in the log.
const MAX_LOGGED_ERROR_BYTES: usize = 2048;

/// The plugin engine: the loaded plugins for a workspace, each in its own VM.
pub struct PluginEngine {
    plugins: Vec<LoadedPlugin>,
}

impl PluginEngine {
    /// Create a new plugin engine, loading plugin files from the given paths.
    /// Each successfully loaded plugin is logged at info level and each load
    /// failure at warn level.
    pub fn new(plugin_paths: &[PathBuf]) -> Self {
        Self::build(plugin_paths, true)
    }

    /// Like [`new`](Self::new) but **fully silent** — neither successful loads
    /// nor load failures are logged. The parallel `check` command builds one
    /// engine per rayon worker thread, so it logs the plugin set exactly once up
    /// front via [`new`](Self::new) (see `cli/check.rs`) and builds the per-thread
    /// engines with this; otherwise a load *failure* would be re-warned — and each
    /// success re-logged — once per worker thread, re-introducing log spam.
    pub fn new_quiet(plugin_paths: &[PathBuf]) -> Self {
        Self::build(plugin_paths, false)
    }

    /// `log_messages` gates *all* per-plugin logging (both the success info line
    /// and the failure warning) so a quiet build is symmetric — see `new_quiet`.
    fn build(plugin_paths: &[PathBuf], log_messages: bool) -> Self {
        let mut plugins = Vec::new();

        for path in plugin_paths {
            match Self::load_plugin(path) {
                Ok(plugin) => {
                    if log_messages {
                        log::info!("loaded plugin '{}' from {}", plugin.code, path.display());
                    }
                    plugins.push(plugin);
                }
                Err(e) => {
                    if log_messages {
                        log::warn!("failed to load plugin {}: {}", path.display(), e);
                    }
                }
            }
        }

        PluginEngine { plugins }
    }

    /// Reload a plugin file (e.g. after file change notification).
    pub fn reload(&mut self, path: &Path) {
        // Find and replace the existing plugin, or append if new.
        match Self::load_plugin(path) {
            Ok(plugin) => {
                let code = plugin.code.clone();
                if let Some(existing) = self.plugins.iter_mut().find(|p| p.source_path == path) {
                    *existing = plugin;
                    log::info!("reloaded plugin '{}' from {}", code, path.display());
                } else {
                    log::info!("loaded new plugin '{}' from {}", code, path.display());
                    self.plugins.push(plugin);
                }
            }
            Err(e) => {
                log::warn!("failed to reload plugin {}: {}", path.display(), e);
            }
        }
    }

    fn load_plugin(path: &Path) -> Result<LoadedPlugin, String> {
        let source = read_source(path)?;

        let sandbox = sandbox::Sandbox::new()
            .map_err(|e| format!("cannot create the plugin VM: {e}"))?;
        // The chunk and any metamethods on the table it returns are plugin code.
        let (code, run_key) = sandbox.guarded(|lua| {
            let table = match sandbox.eval_chunk(&source, &path.to_string_lossy())? {
                LuaValue::Table(table) => table,
                other => return Ok(Err(format!("plugin must return a table, got {}", other.type_name()))),
            };
            let Ok(code) = table.get::<String>("code") else {
                return Ok(Err("plugin must have a 'code' field (string)".to_string()));
            };
            let Ok(run_fn) = table.get::<LuaFunction>("run") else {
                return Ok(Err("plugin must have a 'run' function".to_string()));
            };
            Ok(Ok((code, lua.create_registry_value(run_fn)?)))
        }).map_err(|e| truncate_for_log(&e))??;

        if code.is_empty() {
            return Err("'code' must not be empty".into());
        }
        if code.len() > MAX_CODE_BYTES {
            return Err(format!("'code' must be at most {MAX_CODE_BYTES} bytes"));
        }

        Ok(LoadedPlugin {
            code,
            sandbox,
            run_fn: run_key,
            source_path: path.to_path_buf(),
            failures: 0,
        })
    }

    /// Run all loaded plugins against a single file's analysis result.
    /// Returns plugin diagnostics. Never panics — plugin errors are logged and skipped.
    pub fn run_plugins(
        &mut self,
        analysis: &AnalysisResult,
        source: &str,
        file_uri: &str,
        file_name: &str,
        allowed: &[PathBuf],
    ) -> Vec<PluginDiagnostic> {
        let analysis = Arc::new(query::AnalysisSnapshot::from_result(analysis));
        let mut all_diags = Vec::new();

        for plugin in &mut self.plugins {
            if plugin.failures >= MAX_FAILURES {
                continue; // disabled after too many consecutive failures
            }
            // Plugins are isolated per-file: only run those declared by the
            // file's nearest config (matched by source path).
            if !allowed.contains(&plugin.source_path) {
                continue;
            }

            match Self::run_single_plugin(plugin, &analysis, source, file_uri, file_name) {
                Ok(diags) => {
                    plugin.failures = 0; // reset on success
                    all_diags.extend(diags);
                }
                Err(e) => {
                    let e = truncate_for_log(&e);
                    plugin.failures += 1;
                    if plugin.sandbox.crashed() {
                        plugin.failures = MAX_FAILURES;
                        log::error!("plugin '{}' disabled on {}: {}", plugin.code, file_name, e);
                    } else if plugin.failures >= MAX_FAILURES {
                        log::error!(
                            "plugin '{}' disabled after {} consecutive failures: {}",
                            plugin.code, MAX_FAILURES, e
                        );
                    } else {
                        log::warn!(
                            "plugin '{}' failed on {}: {}",
                            plugin.code, file_name, e
                        );
                    }
                }
            }
        }

        all_diags
    }

    fn run_single_plugin(
        plugin: &LoadedPlugin,
        analysis: &Arc<query::AnalysisSnapshot>,
        source: &str,
        file_uri: &str,
        file_name: &str,
    ) -> Result<Vec<PluginDiagnostic>, String> {
        let run = bridge::RunScope::new(bridge::RunData {
            snap: analysis.clone(),
            source: source.to_string(),
            file_uri: file_uri.to_string(),
            file_name: file_name.to_string(),
            plugin_code: plugin.code.clone(),
            diags: Vec::new(),
            dropped: 0,
        });
        let result = plugin.sandbox.guarded(|lua| {
            let run_fn: LuaFunction = lua.registry_value(&plugin.run_fn)?;
            let ctx = lua.create_userdata(bridge::LuaFileContext::new(run.clone()))?;
            run_fn.call::<()>(ctx)
        });
        // End the run before looking at the result, so nothing the plugin kept
        // from it outlives it.
        let data = run.finish();
        result?;
        let data = data.ok_or("plugin run ended twice")?;
        if data.dropped > 0 {
            log::warn!(
                "plugin '{}' emitted more than {} diagnostics on {}; dropped {}",
                plugin.code, bridge::MAX_DIAGNOSTICS, file_name, data.dropped
            );
        }
        Ok(data.diags)
    }

    /// Returns the set of diagnostic codes declared by loaded plugins.
    pub fn plugin_codes(&self) -> Vec<&str> {
        self.plugins.iter().map(|p| p.code.as_str()).collect()
    }
}

/// A plugin file's contents, past a byte order mark (never content, and a syntax
/// error to the VM). The path comes from the workspace's config, so it may name
/// anything: only a regular file of at most `MAX_SOURCE_BYTES` is read
/// (`/dev/zero` would never end, and opening a FIFO blocks).
fn read_source(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = std::fs::metadata(path).map_err(|e| format!("cannot read file: {e}"))?;
    if !metadata.is_file() {
        return Err("not a regular file".into());
    }
    let mut source = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut source))
        .map_err(|e| format!("cannot read file: {e}"))?;
    if source.len() as u64 > MAX_SOURCE_BYTES {
        return Err(format!("larger than {} KiB", MAX_SOURCE_BYTES / 1024));
    }
    if source.starts_with(b"\xEF\xBB\xBF") {
        source.drain(..3);
    }
    Ok(source)
}

/// A plugin's error message, cut to `MAX_LOGGED_ERROR_BYTES` (it can carry a
/// string of the plugin's choosing).
fn truncate_for_log(message: &str) -> String {
    if message.len() <= MAX_LOGGED_ERROR_BYTES {
        return message.to_string();
    }
    let mut cut = MAX_LOGGED_ERROR_BYTES;
    while !message.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}… [{} more bytes]", &message[..cut], message.len() - cut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{Analysis, AnalysisConfig};
    use crate::pre_globals::PreResolvedGlobals;

    #[test]
    fn plugin_that_crashes_its_vm_is_disabled() {
        // A Rust panic inside the VM would otherwise unwind out of `run_plugins`
        // and take the language server's main loop down with it.
        let path = std::env::temp_dir().join(format!("wowlua_ls_crash_plugin_{}.lua", std::process::id()));
        std::fs::write(&path, r#"return { code = "test-crash", run = function(ctx)
            pcall(boom)
            ctx:warn({ start = 0, ["end"] = 1 }, "survived")
        end }"#).unwrap();
        let mut engine = PluginEngine::new(std::slice::from_ref(&path));
        let _ = std::fs::remove_file(&path);
        engine.plugins[0].sandbox.add_panicking_function();

        let src = "local x = 1\n";
        let tree = crate::syntax::parser::parse(src);
        let mut analysis = Analysis::new_with_tree(&tree, Arc::new(PreResolvedGlobals::empty()), AnalysisConfig::default());
        analysis.resolve_types();
        let result = analysis.into_result();
        for _ in 0..2 {
            let diags = engine.run_plugins(&result, src, "test://file.lua", "file.lua", std::slice::from_ref(&path));
            assert!(diags.is_empty(), "{diags:?}");
            assert_eq!(engine.plugins[0].failures, MAX_FAILURES);
        }
    }
}
