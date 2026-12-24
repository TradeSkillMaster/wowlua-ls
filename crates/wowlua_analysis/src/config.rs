use crate::collections::{HashMap, HashSet};
use crate::syntax::UnreadableFile;
use crate::xml_scan::XmlCalls;
use std::path::{Component, Path, PathBuf};

use lsp_types::DiagnosticSeverity;
use serde::Deserialize;

mod report;
pub use report::{ConfigProblem, ConfigReport, InEffect, LoadFailure, CONFIG_FILE_NAME};
use report::Step;

/// Returns true if the string contains glob metacharacters (`*` or `?`).
fn is_glob_pattern(s: &str) -> bool {
    s.contains('*') || s.contains('?')
}

/// Match a name against a glob pattern supporting `*` (any chars) and `?` (single char).
fn glob_match(pattern: &str, text: &str) -> bool {
    let (mut px, mut tx) = (0usize, 0usize);
    let (mut star_px, mut star_tx) = (usize::MAX, 0usize);
    let (pbytes, tbytes) = (pattern.as_bytes(), text.as_bytes());
    while tx < tbytes.len() {
        if px < pbytes.len() && (pbytes[px] == b'?' || pbytes[px] == tbytes[tx]) {
            px += 1;
            tx += 1;
        } else if px < pbytes.len() && pbytes[px] == b'*' {
            star_px = px;
            star_tx = tx;
            px += 1;
        } else if star_px != usize::MAX {
            px = star_px + 1;
            star_tx += 1;
            tx = star_tx;
        } else {
            return false;
        }
    }
    while px < pbytes.len() && pbytes[px] == b'*' {
        px += 1;
    }
    px == pbytes.len()
}

/// Match a path against a glob pattern supporting `*` (any chars within a segment),
/// `?` (single non-separator char), and `**` (zero or more directory segments).
fn path_glob_match(pattern: &str, path: &str) -> bool {
    let pat_segs: Vec<&str> = pattern.split('/').collect();
    let path_segs: Vec<&str> = path.split('/').collect();
    path_glob_match_segs(&pat_segs, &path_segs)
}

fn path_glob_match_segs(pat_segs: &[&str], path_segs: &[&str]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star_pi, mut star_si) = (usize::MAX, 0);
    while si < path_segs.len() {
        if pi < pat_segs.len() && pat_segs[pi] == "**" {
            star_pi = pi;
            star_si = si;
            pi += 1;
        } else if pi < pat_segs.len() && glob_match(pat_segs[pi], path_segs[si]) {
            pi += 1;
            si += 1;
        } else if star_pi != usize::MAX {
            pi = star_pi + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < pat_segs.len() && pat_segs[pi] == "**" {
        pi += 1;
    }
    pi == pat_segs.len()
}

/// Holds both exact global names and glob patterns for efficient matching.
#[derive(Clone, Debug, Default)]
pub struct AllowedGlobals {
    exact: HashSet<String>,
    patterns: Vec<String>,
}

impl AllowedGlobals {
    pub fn contains(&self, name: &str) -> bool {
        if self.exact.contains(name) {
            return true;
        }
        self.patterns.iter().any(|p| glob_match(p, name))
    }

    pub fn extend_from_strings(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            if is_glob_pattern(&name) {
                self.patterns.push(name);
            } else {
                self.exact.insert(name);
            }
        }
    }

    pub fn extend(&mut self, other: &AllowedGlobals) {
        self.exact.extend(other.exact.iter().cloned());
        for p in &other.patterns {
            if !self.patterns.iter().any(|existing| existing == p) {
                self.patterns.push(p.clone());
            }
        }
    }
}

/// A single parsed `.wowluarc.json` file.
#[derive(Clone, Default, Debug)]
pub struct ProjectConfig {
    pub ignore: Vec<String>,
    /// Relative library patterns that stay within the workspace (scanned by the
    /// normal downward traversal, diagnostics suppressed).
    pub library_relative: Vec<String>,
    /// Library directories outside the config's own (`../shared`), resolved against
    /// it: absolute paths, scanned as external scan targets (diagnostics suppressed).
    pub library_absolute: Vec<String>,
    pub disabled_diagnostics: HashSet<String>,
    pub enabled_diagnostics: HashSet<String>,
    pub severity_overrides: HashMap<String, DiagnosticSeverity>,
    pub framexml: Option<bool>,
    pub allowed_read_globals: AllowedGlobals,
    pub allowed_write_globals: AllowedGlobals,
    /// Declared target flavors for this project. Empty means flavor filtering
    /// is disabled (backward compat for projects without a `flavors` key).
    pub flavors: u8,
    pub allow_slash_commands: Option<bool>,
    pub allow_binding_globals: Option<bool>,
    pub backward_param_types: Option<bool>,
    pub correlated_return_overloads: Option<bool>,
    pub implicit_protected_prefix: Option<bool>,
    pub hint_enable: Option<bool>,
    pub hint_parameter_names: Option<bool>,
    pub hint_variable_types: Option<bool>,
    pub hint_function_return_types: Option<bool>,
    pub hint_for_variable_types: Option<bool>,
    pub hint_parameter_types: Option<bool>,
    pub hint_chained_return_types: Option<bool>,
    pub code_lens_enable: Option<bool>,
    pub code_lens_references: Option<bool>,
    pub code_lens_implementations: Option<bool>,
    pub code_lens_overrides: Option<bool>,
    /// When true, this directory is treated as a separate addon root with its own
    /// addon namespace (`local _, ns = ...`). Files under different addon roots
    /// get isolated namespace tables.
    pub addon_root: bool,
    /// Lua diagnostic plugin scripts. Paths are relative to the `.wowluarc.json` directory.
    pub plugins: Vec<PathBuf>,
    /// Whether to emit LSP snippet completions (InsertTextFormat::Snippet). Default: true.
    pub completion_snippets: Option<bool>,
    /// Whether to auto-fill a function's parameters (e.g. `foo(${1:a}, ${2:b})`) when
    /// completing a function name. Independent of `completion_snippets`, which also gates
    /// annotation-tag snippets. Default: true.
    pub completion_call_snippets: Option<bool>,
    /// Whether to auto-insert `end`/`until` when Enter is pressed after a block-opening
    /// keyword. Default: true.
    pub auto_insert_end: Option<bool>,
}


/// Lexically normalize a path by collapsing `.` and `..` components without
/// touching the filesystem (so symlinks are preserved — important for vendored
/// libraries pulled in via symlink). A `..` above the root is a no-op (you
/// can't `cd` above `/`); a leading `..` with no preceding normal component
/// on a relative path is kept as-is.
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out: Vec<Component> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.last(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !matches!(out.last(), Some(Component::RootDir | Component::Prefix(_))) {
                    out.push(comp);
                }
            }
            c => out.push(c),
        }
    }
    out.iter().collect()
}

/// The file `path` names in an addon: a TOC line, an XML `file` or a config's
/// `plugins` or `library` entry, each relative to the directory `dir` of the file it is in.
/// `None` for a path from a root or a drive, which none of them can be. Joined
/// to `dir`, one would replace it, and `//server/share/x` would have Windows
/// connect to a server the addon chose, with the user's credentials.
pub fn addon_file_path(dir: &Path, path: &str) -> Option<PathBuf> {
    let rooted = path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':');
    (!rooted).then(|| dir.join(path))
}

/// `path` with a leading Windows drive letter (`c:`) uppercased.
fn upper_drive(path: &str) -> String {
    let mut path = path.to_string();
    if path.as_bytes().get(1) == Some(&b':') && path.as_bytes()[0].is_ascii_alphabetic() {
        path[..1].make_ascii_uppercase();
    }
    path
}

/// Check if a path matches any of the given patterns.
/// Supports glob patterns (`*`, `?`, `**`), directory prefixes (`Libs/`),
/// and exact prefix matching.
fn matches_path_patterns(patterns: &[String], path: &Path) -> bool {
    let raw = path.to_string_lossy();
    // Normalize backslashes so patterns using `/` match on Windows.
    let path_str = raw.replace('\\', "/");
    let path_str: &str = &path_str;
    for pattern in patterns {
        if is_glob_pattern(pattern) {
            if path_glob_match(pattern, path_str) {
                return true;
            }
        } else if pattern.ends_with('/') {
            // Directory prefix: "Libs/" matches "Libs/foo.lua", "Libs/bar/baz.lua"
            if path_str.starts_with(pattern.as_str()) {
                return true;
            }
            // Also match without trailing slash as a component prefix
            let without_slash = &pattern[..pattern.len() - 1];
            if path_str == without_slash || path_str.starts_with(&format!("{}/", without_slash)) {
                return true;
            }
        } else {
            // Exact prefix match on path components
            if path_str == pattern.as_str() || path_str.starts_with(&format!("{}/", pattern)) {
                return true;
            }
        }
    }
    false
}

/// Directory names that are ignored by default, with or without any
/// `.wowluarc.json` configuration. These never hold WoW addon code that ships
/// in-game, so the scanner prunes them everywhere.
///
/// `.github/` holds GitHub repository metadata and CI/build tooling — build
/// scripts run by the *standalone* Lua interpreter, where `io`/`os`/etc. are
/// real standard-library globals rather than the WoW sandbox. Analyzing them as
/// WoW Lua produces false `undefined-global` diagnostics, so they are skipped by
/// default.
const DEFAULT_IGNORED_DIRS: &[&str] = &[".github"];

/// True if `name` is the name of a directory ignored by default
/// (see [`DEFAULT_IGNORED_DIRS`]). Used to prune a directory *entry* during the
/// scan walk by its own name — which can't false-match a default-ignored
/// segment that sits *above* the scanned workspace.
fn is_default_ignored_component(name: &std::ffi::OsStr) -> bool {
    DEFAULT_IGNORED_DIRS.iter().any(|d| name == std::ffi::OsStr::new(d))
}

/// True if any component of `path` is a built-in default-ignored directory
/// (see [`DEFAULT_IGNORED_DIRS`]).
///
/// Callers MUST pass a path already anchored to the workspace (e.g. the
/// config-relative remainder from `strip_prefix(config_dir)`), never a raw
/// absolute path: a default-ignored segment *above* the workspace (say a
/// project living under `…/.github/AddOns/MyAddon/`) would otherwise match on
/// every file and silently prune the entire workspace. For the unanchored
/// (no-config) walk, match a directory entry by its own name via
/// [`is_default_ignored_component`] instead.
fn is_default_ignored(path: &Path) -> bool {
    use std::path::Component;
    path.components()
        .any(|c| matches!(c, Component::Normal(seg) if is_default_ignored_component(seg)))
}

impl ProjectConfig {
    /// Check if a relative path should be ignored based on this config's ignore patterns.
    pub fn is_ignored(&self, relative_path: &Path) -> bool {
        matches_path_patterns(&self.ignore, relative_path)
    }

    /// Check if a relative path is a library path (scanned but diagnostics suppressed).
    pub fn is_library(&self, relative_path: &Path) -> bool {
        matches_path_patterns(&self.library_relative, relative_path)
    }

    /// Check if an absolute file path matches any absolute library patterns.
    /// A Windows drive letter names the same drive in either case, and the two
    /// sides spell it differently — an entry as it was typed, a document's path
    /// as its URI gives it (uppercase) — so the drive is compared uppercased. An entry
    /// can have `\\` between names there, which patterns are matched without.
    pub fn matches_absolute_library(&self, absolute_path: &Path) -> bool {
        if self.library_absolute.is_empty() { return false; }
        let patterns: Vec<String> = self.library_absolute.iter()
            .map(|p| if cfg!(windows) { upper_drive(&p.replace('\\', "/")) } else { upper_drive(p) })
            .collect();
        let path = upper_drive(&absolute_path.to_string_lossy());
        matches_path_patterns(&patterns, Path::new(&path))
    }

    /// Return absolute paths from library entries (external scan directories).
    pub fn absolute_library_dirs(&self) -> Vec<PathBuf> {
        self.library_absolute.iter()
            .map(|p| PathBuf::from(p.trim_end_matches('/')))
            .collect()
    }
}

/// All `.wowluarc.json` configs discovered in the workspace, keyed by directory.
/// Supports hierarchical lookup: subdirectory configs layer on top of parent configs.
#[derive(Clone, Default, Debug)]
pub struct ProjectConfigs {
    /// (directory containing .wowluarc.json, parsed config)
    entries: Vec<(PathBuf, ProjectConfig)>,
    /// Per-file flavor masks derived from TOC file listings. A file listed only
    /// in a flavor-specific TOC (e.g. `_Mainline.toc`) gets that flavor's mask.
    /// Files listed in multiple TOCs get the union. Intersected with the
    /// project-level `flavors` from `.wowluarc.json` in `flavors_for()`.
    toc_file_flavors: HashMap<PathBuf, u8>,
    /// Directories that contain at least one `.toc` file. Used to infer the
    /// addon folder name for file-level `...` vararg typing.
    toc_directories: HashSet<PathBuf>,
    /// Per-addon-directory flavor mask derived from `.toc` `## Interface:`
    /// version numbers (union across the dir's TOCs). Unlike `toc_file_flavors`
    /// this keeps `FLAVOR_ALL` entries and is keyed by directory, since it is
    /// the addon's *declared* flavor breadth — used by `addon_flavors_for`
    /// (flavor-aware `deprecated`), and by `flavors_for` only to tell whether
    /// the addon declares Forever.
    toc_interface_flavors: HashMap<PathBuf, u8>,
    /// `.toc` `SavedVariables` / `SavedVariablesPerCharacter` names of every addon
    /// folder in the workspace. The client defines them as plain globals, which every
    /// loaded addon reads and writes (an options addon resetting its main addon's
    /// database, an addon loading its archive addon and initializing that one's), so
    /// they're allowed in every file, not just those under the declaring `.toc`. Kept
    /// out of `entries` so an addon folder without its own `.wowluarc.json` still
    /// inherits the nearest config.
    toc_saved_variables: AllowedGlobals,
    /// Workspace-wide dynamic global prefix patterns detected from
    /// `_G["PREFIX"..k] = v` assignments in scanned files. Merged into
    /// both `allowed_read_globals_for` and `allowed_write_globals_for` so
    /// that reads of `PREFIX<anything>` across the workspace don't
    /// false-positive as `undefined-global`.
    dynamic_global_prefixes: AllowedGlobals,
    /// Global names that XML binds: mixin table names from `mixin=`/`secureMixin=`
    /// attributes and handler function names from `<On* function="...">` attributes.
    /// Merged into both `allowed_read_globals_for` and `allowed_write_globals_for`.
    xml_bound_globals: AllowedGlobals,
    /// What XML script handlers and key bindings call ([`Self::xml_calls`]).
    xml_calls: XmlCalls,
    /// The global functions `.toc` files name for the addon compartment.
    toc_functions: HashSet<String>,
    /// The `.wowluarc.json` and `.toc` files found but not read, whose settings
    /// the rest is without.
    unreadable: Vec<UnreadableFile>,
    /// What each `.wowluarc.json` found had wrong with it, those that failed to
    /// load included: one report per file.
    reports: Vec<ConfigReport>,
    /// Each folder's config from before a reload ([`Self::keep_previous`]): what
    /// the folder keeps when its `.wowluarc.json` now fails to load.
    previous: HashMap<PathBuf, ProjectConfig>,
}


impl ProjectConfigs {
    /// Try to load a `.wowluarc.json` from `dir` and add it to the collection,
    /// with its report ([`Self::reports`]). Returns true if a config was found and
    /// loaded. One that fails to load, or can't be read ([`Self::unreadable_files`]),
    /// leaves `dir` the config it had before a reload ([`Self::keep_previous`]),
    /// else none, so its files follow the
    /// nearest config above it (which a walk down the tree has loaded already) or
    /// the defaults.
    pub fn try_load(&mut self, dir: &Path) -> bool {
        let (config, mut report) = match load_config_file(dir) {
            Ok(None) => return false,
            Ok(Some(LoadedConfig { config, report })) => (config, Some(report)),
            Err(unreadable) => {
                self.note_unreadable(unreadable);
                (None, None)
            }
        };
        let config = match config {
            Some(config) => Some(config),
            None => {
                let kept = self.previous.get(dir).cloned();
                if let Some(failure) = report.as_mut().and_then(|report| report.failure.as_mut()) {
                    failure.in_effect = match (&kept, self.nearest_entry(&dir.join(CONFIG_FILE_NAME))) {
                        (Some(_), _) => InEffect::Previous,
                        (None, Some((parent, _))) => InEffect::Parent(parent.clone()),
                        (None, None) => InEffect::Defaults,
                    };
                }
                kept
            }
        };
        if let Some(report) = report {
            self.reports.retain(|known| known.path != report.path);
            self.reports.push(report);
        }
        match config {
            Some(config) => {
                self.entries.push((dir.to_path_buf(), config));
                true
            }
            None => false,
        }
    }

    /// Record `file` as found but unreadable, once: a `library` directory inside a
    /// workspace root is walked twice.
    fn note_unreadable(&mut self, file: UnreadableFile) {
        if !self.unreadable.contains(&file) {
            self.unreadable.push(file);
        }
    }

    /// The `.wowluarc.json` and `.toc` files [`Self::try_load`] and
    /// [`Self::try_load_toc`] found but couldn't read.
    pub fn unreadable_files(&self) -> &[UnreadableFile] {
        &self.unreadable
    }

    /// Have a reload into `self` keep `before`'s config for each folder whose
    /// `.wowluarc.json` now fails to load: a mistake while editing one leaves the
    /// settings as they were, rather than reverting the folder to the defaults.
    pub fn keep_previous(&mut self, before: &ProjectConfigs) {
        self.previous = before.entries.iter().cloned().collect();
    }

    /// What each `.wowluarc.json` loaded had wrong with it, in load order.
    pub fn reports(&self) -> &[ConfigReport] {
        &self.reports
    }

    /// Scan `.toc` files in `dir` for `SavedVariables` / `SavedVariablesPerCharacter`
    /// (allowed read+write globals for every file). Also parses TOC file
    /// listings to derive per-file flavor masks from filename suffixes,
    /// `AllowLoadGameType` headers, and per-line `[AllowLoadGameType]` directives.
    pub fn try_load_toc(&mut self, dir: &Path) {
        let toc_data = parse_toc_files(dir);

        if toc_data.has_toc {
            self.toc_directories.insert(dir.to_path_buf());
        }

        if toc_data.interface_flavor != 0 {
            self.toc_interface_flavors.insert(dir.to_path_buf(), toc_data.interface_flavor);
        }

        self.toc_saved_variables.extend_from_strings(toc_data.saved_variables);

        self.toc_functions.extend(toc_data.functions);

        self.toc_file_flavors.extend(toc_data.file_flavors);

        for file in toc_data.unreadable {
            self.note_unreadable(file);
        }
    }

    /// Register workspace-wide dynamic global prefix patterns detected from
    /// `_G["PREFIX"..k] = v` assignments. These are merged into both read and
    /// write allowed globals for all files.
    pub fn set_dynamic_global_prefixes(&mut self, prefixes: Vec<String>) {
        self.dynamic_global_prefixes = AllowedGlobals::default();
        self.dynamic_global_prefixes.extend_from_strings(prefixes);
    }

    /// Register global names bound by XML: mixin table names from `mixin=`/
    /// `secureMixin=` and handler function names from `<On* function="...">`.
    pub fn set_xml_bound_globals(&mut self, names: impl IntoIterator<Item = String>) {
        self.xml_bound_globals = AllowedGlobals::default();
        self.xml_bound_globals.extend_from_strings(names);
    }

    /// Register what XML script handlers and key bindings call.
    pub fn set_xml_calls(&mut self, calls: XmlCalls) {
        self.xml_calls = calls;
    }

    /// What XML script handlers and key bindings call.
    pub fn xml_calls(&self) -> &XmlCalls {
        &self.xml_calls
    }

    /// Whether a `.toc` file names the global function `name` for the client to
    /// call (`## AddonCompartmentFunc:`).
    pub fn toc_calls_global(&self, name: &str) -> bool {
        self.toc_functions.contains(name)
    }

    /// Check if a path is ignored. Built-in default-ignored directories (e.g.
    /// `.github/`, see [`is_default_ignored`]) are skipped with or without a
    /// config. Otherwise isolated: only the nearest ancestor config's `ignore`
    /// patterns apply (checked relative to that config's directory). Files listed
    /// in the nearest config's `plugins` are never ignored.
    pub fn is_ignored(&self, absolute_path: &Path) -> bool {
        let Some((config_dir, config)) = self.nearest_entry(absolute_path) else {
            // No nearest config: best-effort. Match a built-in default-ignored
            // directory by its own name only, so the walk prunes e.g. a `.github`
            // entry when it reaches it, without a `.github` segment *above* the
            // scan root (which is present in every entry's absolute path)
            // silently pruning the whole workspace.
            return absolute_path
                .file_name()
                .is_some_and(is_default_ignored_component);
        };
        // Never ignore files that are configured as plugins in the nearest config
        for p in &config.plugins {
            if config_dir.join(p) == absolute_path {
                return false;
            }
        }
        // Built-in default-ignored dirs and the config's own `ignore` patterns
        // are both checked on the config-relative remainder, so a default-ignored
        // segment above the workspace can never prune real addon code.
        absolute_path.strip_prefix(config_dir)
            .map(|relative| is_default_ignored(relative) || config.is_ignored(relative))
            .unwrap_or(false)
    }

    /// Check if a path is a library path (scanned but diagnostics suppressed).
    /// Unlike other diagnostics-affecting settings, `library` is inherited
    /// downward: relative patterns from *any* ancestor config apply, not just
    /// the nearest. See CLAUDE.md nested-config policy for rationale.
    pub fn is_library(&self, absolute_path: &Path) -> bool {
        for (config_dir, config) in &self.entries {
            // Absolute library patterns from any config (external scan targets).
            if config.matches_absolute_library(absolute_path) {
                return true;
            }
            // Relative patterns from any ancestor config (the file is under that
            // config's directory and matches its relative library patterns).
            if let Ok(relative) = absolute_path.strip_prefix(config_dir)
                && config.is_library(relative) {
                return true;
            }
        }
        false
    }

    /// Collect all absolute library directory paths from all configs.
    /// These are external directories that should be scanned for types.
    pub fn external_library_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let mut seen = crate::collections::HashSet::default();
        for (_, config) in &self.entries {
            for dir in config.absolute_library_dirs() {
                if seen.insert(dir.clone()) {
                    dirs.push(dir);
                }
            }
        }
        dirs
    }

    /// Plugin paths applicable to a file. Isolated: only the nearest ancestor
    /// config's `plugins` apply (no inheritance from parent configs).
    pub fn plugins_for(&self, file_path: &Path) -> Vec<PathBuf> {
        self.nearest_config(file_path)
            .map(|config| config.plugins.clone())
            .unwrap_or_default()
    }

    /// Collect all unique plugin paths across all configs in the workspace.
    pub fn all_plugins(&self) -> Vec<PathBuf> {
        let mut seen = crate::collections::HashSet::default();
        let mut result = Vec::new();
        for (_, config) in &self.entries {
            for p in &config.plugins {
                if seen.insert(p.clone()) {
                    result.push(p.clone());
                }
            }
        }
        result
    }

    /// Get effective disabled diagnostics for a file.
    /// Isolated: starts from `DEFAULT_DISABLED_CODES`, then applies only the
    /// nearest ancestor config's `disable` list (unioned in) and `enable` list
    /// (removed). Parent configs do not contribute.
    pub fn disabled_diagnostics_for(&self, file_path: &Path) -> HashSet<String> {
        let mut result: HashSet<String> = crate::diagnostics::DEFAULT_DISABLED_CODES
            .iter()
            .map(|s| s.to_string())
            .collect();

        if let Some(config) = self.nearest_config(file_path) {
            result.extend(config.disabled_diagnostics.iter().cloned());
            for code in &config.enabled_diagnostics {
                result.remove(code);
            }
        }
        result
    }

    /// Get effective framexml setting for a file.
    /// Isolated: only the nearest config's `framexml` value counts. Default `true`.
    pub fn framexml_enabled_for(&self, file_path: &Path) -> bool {
        self.nearest_bool(file_path, |c| c.framexml, true)
    }

    /// Get effective severity overrides for a file.
    /// Isolated: only the nearest config's severity map applies.
    pub fn severity_overrides_for(&self, file_path: &Path) -> HashMap<String, DiagnosticSeverity> {
        self.nearest_config(file_path)
            .map(|config| config.severity_overrides.clone())
            .unwrap_or_default()
    }

    /// Get effective allowed read globals for a file.
    /// Isolated: only the nearest config's read globals apply, plus the TOC
    /// `SavedVariables` of every addon folder in the workspace.
    pub fn allowed_read_globals_for(&self, file_path: &Path) -> AllowedGlobals {
        let mut result = self.nearest_config(file_path)
            .map(|c| c.allowed_read_globals.clone())
            .unwrap_or_default();
        self.extend_implicit_globals(&mut result);
        result
    }

    /// Get effective allowed write globals for a file.
    /// Isolated: only the nearest config's write globals, plus the TOC
    /// `SavedVariables` of every addon folder in the workspace.
    pub fn allowed_write_globals_for(&self, file_path: &Path) -> AllowedGlobals {
        let mut result = self.nearest_config(file_path)
            .map(|c| c.allowed_write_globals.clone())
            .unwrap_or_default();
        self.extend_implicit_globals(&mut result);
        result
    }

    /// Globals allowed for both reads and writes without any config entry: TOC
    /// `SavedVariables`, `_G` prefixes, and XML-bound names.
    fn extend_implicit_globals(&self, result: &mut AllowedGlobals) {
        result.extend(&self.toc_saved_variables);
        result.extend(&self.dynamic_global_prefixes);
        result.extend(&self.xml_bound_globals);
    }

    /// Get effective flavor mask for a file. Isolated: the nearest config's
    /// `flavors` value is the project-level mask (0 if unset, even when a parent
    /// declares flavors). If the file also has a TOC-derived flavor mask (from
    /// being listed in a flavor-specific TOC), the two are intersected. Returns 0
    /// if the nearest config declares no flavors (disables flavor filtering).
    ///
    /// Without a config, Forever counts only for an addon whose `.toc` lists a
    /// Forever `## Interface:` version: the client loads mainline-family TOCs and
    /// files there too (`_Mainline`, `mainline`, `[Family]`), but an addon that
    /// never declares Forever doesn't target it. One that does is held to the
    /// flavors its `## Interface:` lines declare.
    pub fn flavors_for(&self, file_path: &Path) -> u8 {
        use crate::flavor::{FLAVOR_FOREVER, IMPLICIT_FLAVORS};
        let project_flavors = self.nearest_config(file_path)
            .map(|c| c.flavors)
            .unwrap_or(0);

        let Some(&toc_flavors) = self.toc_file_flavors.get(file_path) else {
            return project_flavors;
        };
        if project_flavors != 0 {
            return project_flavors & toc_flavors;
        }
        let interface = self.toc_interface_flavors_for(file_path);
        if interface & FLAVOR_FOREVER != 0 {
            return toc_flavors & interface;
        }
        // Loading on every implicit flavor is no restriction, as a `FLAVOR_ALL`
        // entry would be.
        match toc_flavors & IMPLICIT_FLAVORS {
            IMPLICIT_FLAVORS => 0,
            m => m,
        }
    }

    /// The addon's full *declared* flavor breadth for a file, used by flavor-aware
    /// `deprecated`, secret values, and `flavor::guard_base` (not `wrong-flavor-api`).
    ///
    /// Prefers an explicit declaration — `flavors_for` (`.wowluarc.json`
    /// `flavors` intersected with a flavor-specific TOC) — and otherwise falls
    /// back to the `## Interface:` versions of the nearest ancestor `.toc`. That
    /// fallback is what lets a config-less multi-flavor addon (e.g. one whose
    /// only flavor signal is `## Interface: 120005, 11508`) be recognized as
    /// targeting Classic so a retail-only deprecation isn't flagged there.
    /// Returns 0 when there is no flavor signal at all (no config, no `.toc`).
    pub fn addon_flavors_for(&self, file_path: &Path) -> u8 {
        let declared = self.flavors_for(file_path);
        if declared != 0 {
            return declared;
        }
        self.toc_interface_flavors_for(file_path)
    }

    /// The `## Interface:` flavors of the nearest ancestor directory whose TOCs
    /// declare any. Keyed by directory (not by listed file) so files pulled in via
    /// XML includes or nested loaders still resolve to their addon's breadth.
    fn toc_interface_flavors_for(&self, file_path: &Path) -> u8 {
        let mut dir = file_path.parent();
        while let Some(d) = dir {
            if let Some(&mask) = self.toc_interface_flavors.get(d) {
                return mask;
            }
            dir = d.parent();
        }
        0
    }

    pub fn backward_param_types_for(&self, file_path: &Path) -> bool {
        self.nearest_bool(file_path, |c| c.backward_param_types, true)
    }

    pub fn correlated_return_overloads_for(&self, file_path: &Path) -> bool {
        self.nearest_bool(file_path, |c| c.correlated_return_overloads, true)
    }

    pub fn implicit_protected_prefix_for(&self, file_path: &Path) -> bool {
        self.nearest_bool(file_path, |c| c.implicit_protected_prefix, false)
    }

    pub fn allow_slash_commands_for(&self, file_path: &Path) -> bool {
        self.nearest_bool(file_path, |c| c.allow_slash_commands, true)
    }

    pub fn allow_binding_globals_for(&self, file_path: &Path) -> bool {
        self.nearest_bool(file_path, |c| c.allow_binding_globals, true)
    }

    pub fn hint_enable_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.hint_enable, true)
    }

    pub fn hint_parameter_names_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.hint_parameter_names, true)
    }

    pub fn hint_variable_types_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.hint_variable_types, true)
    }

    pub fn hint_function_return_types_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.hint_function_return_types, false)
    }

    pub fn hint_for_variable_types_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.hint_for_variable_types, true)
    }

    pub fn hint_parameter_types_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.hint_parameter_types, false)
    }

    pub fn hint_chained_return_types_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.hint_chained_return_types, false)
    }

    pub fn code_lens_config_for(&self, file_path: &Path) -> crate::types::CodeLensConfig {
        let enabled = self.deepest_bool(file_path, |c| c.code_lens_enable, true);
        crate::types::CodeLensConfig {
            references: enabled && self.deepest_bool(file_path, |c| c.code_lens_references, true),
            implementations: enabled && self.deepest_bool(file_path, |c| c.code_lens_implementations, true),
            overrides: enabled && self.deepest_bool(file_path, |c| c.code_lens_overrides, true),
        }
    }

    /// Get the addon root directory for a file. Returns the deepest ancestor
    /// directory whose `.wowluarc.json` has `addon_root: true`, or `None` if
    /// no such config exists (entire workspace is one addon). Deepest-wins
    /// so that a nested addon (e.g. `Addons/SubAddon/`) takes precedence
    /// over a parent that also declares `addon_root: true`.
    pub fn addon_root_for(&self, file_path: &Path) -> Option<&Path> {
        let mut ancestors: Vec<&(PathBuf, ProjectConfig)> = self.entries.iter()
            .filter(|(dir, config)| config.addon_root && file_path.starts_with(dir))
            .collect();
        ancestors.sort_by_key(|(dir, _)| dir.components().count());
        ancestors.last().map(|(dir, _)| dir.as_path())
    }

    /// Return all directories that are addon roots.
    pub fn addon_roots(&self) -> Vec<&Path> {
        self.entries.iter()
            .filter(|(_, config)| config.addon_root)
            .map(|(dir, _)| dir.as_path())
            .collect()
    }

    /// Group addon namespace `@class` names by their addon root directory.
    pub fn group_addon_ns_classes_by_root(
        &self,
        addon_ns_class_files: &crate::collections::HashMap<PathBuf, String>,
    ) -> crate::collections::HashMap<PathBuf, crate::collections::HashSet<String>> {
        let mut per_addon: crate::collections::HashMap<PathBuf, crate::collections::HashSet<String>> = crate::collections::HashMap::default();
        for (file_path, class_name) in addon_ns_class_files {
            if let Some(root) = self.addon_root_for(file_path) {
                per_addon
                    .entry(root.to_path_buf())
                    .or_default()
                    .insert(class_name.clone());
            }
        }
        per_addon
    }

    /// Infer the addon folder name for a file. Returns the directory name
    /// of the addon root (from `addon_root` config or `.toc` file location).
    /// This is used to type the first file-level `...` vararg as a string literal.
    pub fn addon_name_for(&self, file_path: &Path) -> Option<String> {
        // 1. Explicit addon_root config takes priority
        if let Some(root) = self.addon_root_for(file_path) {
            return root.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string());
        }
        // 2. Walk ancestors looking for a directory with .toc files.
        //    Bound the walk to the shallowest known project root (entries dir)
        //    so we don't traverse all the way to `/` on deep paths.
        let project_root = self.entries.iter()
            .filter(|(dir, _)| file_path.starts_with(dir))
            .min_by_key(|(dir, _)| dir.components().count())
            .map(|(dir, _)| dir.as_path());
        let mut dir = file_path.parent();
        while let Some(d) = dir {
            if self.toc_directories.contains(d) {
                return d.file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.to_string());
            }
            if project_root.is_some_and(|root| d == root) {
                break;
            }
            dir = d.parent();
        }
        None
    }

    /// Returns whether snippet completions are enabled for the given file (default: true).
    pub fn completion_snippets_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.completion_snippets, true)
    }

    /// Returns whether function-call parameter auto-fill is enabled for the given file (default: true).
    pub fn completion_call_snippets_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.completion_call_snippets, true)
    }

    /// Returns whether auto-insert `end`/`until` on Enter is enabled for the given file (default: true).
    pub fn auto_insert_end_for(&self, file_path: &Path) -> bool {
        self.deepest_bool(file_path, |c| c.auto_insert_end, true)
    }

    fn deepest_bool(&self, file_path: &Path, field: fn(&ProjectConfig) -> Option<bool>, default: bool) -> bool {
        let mut best: Option<(usize, bool)> = None;
        for (dir, config) in &self.entries {
            if file_path.starts_with(dir) && let Some(val) = field(config) {
                let depth = dir.components().count();
                if best.is_none_or(|(d, _)| depth > d) {
                    best = Some((depth, val));
                }
            }
        }
        best.map_or(default, |(_, val)| val)
    }

    /// The single nearest (deepest) ancestor config for a file, or `None` if no
    /// discovered config directory is an ancestor. Used for *isolated* settings
    /// (those that affect diagnostics), where only the nearest config applies and
    /// unset keys fall back to hardcoded defaults rather than inheriting from a
    /// parent config. See the "Hierarchy behavior" section of the configuration
    /// docs for the isolate-vs-inherit policy.
    fn nearest_config(&self, file_path: &Path) -> Option<&ProjectConfig> {
        self.nearest_entry(file_path).map(|(_, config)| config)
    }

    /// The directory of the nearest ancestor `.wowluarc.json` for `file_path`
    /// (i.e. the directory that *contains* the config file, not the file itself).
    /// `None` when no config governs the path. Used by the "add to allowed
    /// globals" quick fix to locate the config file to edit.
    pub fn nearest_config_dir(&self, file_path: &Path) -> Option<&Path> {
        self.nearest_entry(file_path).map(|(dir, _)| dir.as_path())
    }

    /// The nearest ancestor config entry (directory + config) for a path.
    fn nearest_entry(&self, file_path: &Path) -> Option<&(PathBuf, ProjectConfig)> {
        self.entries.iter()
            .filter(|(dir, _)| file_path.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count())
    }

    /// Like `deepest_bool` but *isolated*: only the nearest config's value counts,
    /// with no parent fallback. Unset → `default`.
    fn nearest_bool(&self, file_path: &Path, field: fn(&ProjectConfig) -> Option<bool>, default: bool) -> bool {
        self.nearest_config(file_path).and_then(field).unwrap_or(default)
    }
}

// Config keys are camelCase. `#[serde(alias = "…")]` on the multi-word keys keeps
// the pre-camelCase snake_case spelling working so existing `.wowluarc.json` files
// don't silently break.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawConfig {
    /// The JSON Schema an editor validates the file against; nothing to the server.
    #[serde(rename = "$schema")]
    _schema: Option<serde_json::Value>,
    ignore: Option<Vec<String>>,
    library: Option<Vec<String>>,
    diagnostics: Option<RawDiagnosticsConfig>,
    framexml: Option<bool>,
    globals: Option<RawGlobalsConfig>,
    flavors: Option<Vec<String>>,
    inference: Option<RawInferenceConfig>,
    hint: Option<RawHintConfig>,
    code_lens: Option<RawCodeLensConfig>,
    completion: Option<RawCompletionConfig>,
    #[serde(alias = "addon_root")]
    addon_root: Option<bool>,
    plugins: Option<Vec<String>>,
    editor: Option<RawEditorConfig>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawCompletionConfig {
    snippets: Option<bool>,
    call_snippets: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawDiagnosticsConfig {
    disable: Option<Vec<String>>,
    enable: Option<Vec<String>>,
    severity: Option<HashMap<String, String>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawGlobalsConfig {
    read: Option<Vec<String>>,
    write: Option<Vec<String>>,
    #[serde(alias = "allow_slash_commands")]
    allow_slash_commands: Option<bool>,
    #[serde(alias = "allow_binding_globals")]
    allow_binding_globals: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawInferenceConfig {
    #[serde(alias = "backward_param_types")]
    backward_param_types: Option<bool>,
    #[serde(alias = "correlated_return_overloads")]
    correlated_return_overloads: Option<bool>,
    #[serde(alias = "implicit_protected_prefix")]
    implicit_protected_prefix: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawHintConfig {
    enable: Option<bool>,
    parameter_names: Option<bool>,
    variable_types: Option<bool>,
    function_return_types: Option<bool>,
    for_variable_types: Option<bool>,
    parameter_types: Option<bool>,
    chained_return_types: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawCodeLensConfig {
    enable: Option<bool>,
    references: Option<bool>,
    implementations: Option<bool>,
    overrides: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawEditorConfig {
    auto_insert_end: Option<bool>,
}

fn parse_severity(s: &str) -> Option<DiagnosticSeverity> {
    match s {
        "error" => Some(DiagnosticSeverity::ERROR),
        "warning" => Some(DiagnosticSeverity::WARNING),
        "info" | "information" => Some(DiagnosticSeverity::INFORMATION),
        "hint" => Some(DiagnosticSeverity::HINT),
        _ => None,
    }
}

struct TocParseResult {
    saved_variables: HashSet<String>,
    /// The global functions the `AddonCompartmentFunc*` headers name.
    functions: HashSet<String>,
    file_flavors: HashMap<PathBuf, u8>,
    has_toc: bool,
    /// Union of the dir's TOC `## Interface:` version flavors. Kept even when
    /// `FLAVOR_ALL` (a multi-version addon imposes no restriction for flavor
    /// filtering, but its breadth still matters for flavor-aware `deprecated`).
    interface_flavor: u8,
    /// The dir's TOC files that couldn't be read.
    unreadable: Vec<UnreadableFile>,
}

/// Extract the flavor suffix from a TOC filename stem. Returns `(base_name, suffix,
/// flavor_mask)` if the stem ends with a known suffix like `_Mainline`, otherwise
/// returns `None`.
fn extract_toc_suffix(stem: &str) -> Option<(&str, &str, u8)> {
    let (base, suffix) = stem.rsplit_once('_')?;
    if base.is_empty() {
        return None;
    }
    let mask = crate::flavor::parse_toc_suffix(suffix)?;
    Some((base, suffix, mask))
}

/// Parse all `.toc` files in a directory. Extracts:
/// - `SavedVariables` / `SavedVariablesPerCharacter` global names
/// - `AddonCompartmentFunc*` global function names
/// - Per-file flavor masks derived from TOC filename suffixes,
///   `## AllowLoadGameType:` headers, and `[AllowLoadGameType]` per-line directives
fn parse_toc_files(dir: &Path) -> TocParseResult {
    let mut saved_variables = HashSet::default();
    let mut functions = HashSet::default();
    let mut interface_flavor = 0u8;

    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return TocParseResult { saved_variables, functions, file_flavors: HashMap::default(), has_toc: false, interface_flavor: 0, unreadable: Vec::new() },
    };

    // Collect all TOC files, classifying them by base addon name and suffix.
    struct TocEntry {
        text: String,
        base_name: String,
        /// `(suffix, its flavors)`; None = unsuffixed (base) TOC.
        suffix: Option<(String, u8)>,
    }
    let mut toc_entries: Vec<TocEntry> = Vec::new();
    let mut unreadable = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "toc") {
            continue;
        }
        // As the game reads it: past a byte order mark, which would otherwise hide
        // a header on the first line, and whatever its bytes.
        let text = match crate::syntax::read_source_file(&path) {
            Ok(t) => t,
            Err(e) => {
                unreadable.extend(UnreadableFile::from_error(&path, &e));
                continue;
            }
        };

        let stem = match path.file_stem().and_then(|s| s.to_str()) {
            Some(s) => s,
            None => continue,
        };

        let (base_name, suffix) = match extract_toc_suffix(stem) {
            Some((base, suffix, mask)) => (base.to_string(), Some((suffix.to_string(), mask))),
            None => (stem.to_string(), None),
        };

        // Extract SavedVariables from all TOC files
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("##") {
                let rest = rest.trim_start();
                let value = if let Some(v) = rest.strip_prefix("SavedVariablesPerCharacter:") {
                    Some(v)
                } else {
                    rest.strip_prefix("SavedVariables:")
                };
                if let Some(names) = value {
                    saved_variables.extend(crate::flavor::split_toc_list(names).map(str::to_string));
                }
                if let Some((key, value)) = rest.split_once(':')
                    && matches!(key.trim_end(), "AddonCompartmentFunc" | "AddonCompartmentFuncOnEnter" | "AddonCompartmentFuncOnLeave")
                {
                    functions.insert(value.trim().to_string());
                }
                // `## Interface:` (or flavor-specific `## Interface-Classic:` etc.) —
                // union the version numbers' flavors. Parsing the numbers makes
                // this header-variant-agnostic.
                if let Some((key, value)) = rest.split_once(':')
                    && crate::flavor::is_interface_header(key.trim_end())
                {
                    interface_flavor |= crate::flavor::parse_interface_flavors(value);
                }
            }
        }

        toc_entries.push(TocEntry { text, base_name, suffix });
    }

    // Group TOCs by base addon name to compute effective flavors.
    // For each addon, determine which flavors are claimed by suffixed TOCs,
    // then assign the base (unsuffixed) TOC the remaining flavors.
    let mut groups: HashMap<String, Vec<usize>> = HashMap::default();
    for (i, entry) in toc_entries.iter().enumerate() {
        groups.entry(entry.base_name.clone()).or_default().push(i);
    }

    let mut file_flavors: HashMap<PathBuf, u8> = HashMap::default();

    for indices in groups.values() {
        // Compute union of all suffix flavors for this addon group
        let mut suffix_union = 0u8;
        for &i in indices {
            if let Some((_, sf)) = &toc_entries[i].suffix {
                suffix_union |= sf;
            }
        }

        for &i in indices {
            let entry = &toc_entries[i];

            // Effective flavor for this TOC: suffixed TOCs use their suffix flavor,
            // minus the flavors a more specific sibling TOC takes (`_Camelot` over
            // `_Mainline`); the base TOC covers all flavors NOT claimed by any suffix.
            // A sibling for the same game type (`_Forever` beside `_Camelot`)
            // takes nothing from it.
            let toc_flavor = match &entry.suffix {
                Some((suffix, sf)) => {
                    let siblings = indices.iter()
                        .filter_map(|&j| toc_entries[j].suffix.as_ref())
                        .map(|(s, _)| s.as_str())
                        .filter(|s| !crate::flavor::same_game_type(s, suffix));
                    let flavor = sf & !crate::flavor::flavors_claimed_by_toc_suffixes(siblings);
                    if flavor == 0 {
                        continue;
                    }
                    flavor
                }
                None => {
                    let remaining = crate::flavor::FLAVOR_ALL & !suffix_union;
                    if remaining == 0 {
                        // All flavors covered by suffixed TOCs — base TOC files
                        // aren't loaded on any flavor, so skip them.
                        continue;
                    }
                    remaining
                }
            };

            // Parse ## Allow/ExcludeLoadGameType headers and file listings. A repeated
            // header appends to the list, so exclusion names accumulate like a file
            // line's (see `parse_file_line_directives`).
            let mut allow_load_mask = 0u8;
            let mut exclude_load_names = String::new();
            let mut file_lines: Vec<(PathBuf, u8)> = Vec::new();

            for line in entry.text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    if let Some(rest) = line.strip_prefix("##") {
                        let rest = rest.trim_start();
                        if let Some(value) = rest.strip_prefix("AllowLoadGameType:") {
                            allow_load_mask |= crate::flavor::parse_game_type_list(value);
                        } else if let Some(value) = rest.strip_prefix("ExcludeLoadGameType:") {
                            exclude_load_names.push(' ');
                            exclude_load_names.push_str(value);
                        }
                    }
                    continue;
                }

                // Parse optional [Allow/ExcludeLoadGameType ...] directives on file lines
                let (file_str, line_flavor) = parse_file_line_directives(line);

                let file_str = file_str.trim();
                if file_str.is_empty() {
                    continue;
                }

                // Expand [Family] / [Game] variables into per-flavor file entries
                let normalized = file_str.replace('\\', "/");
                expand_toc_path_variables(dir, &normalized, line_flavor, &mut file_lines);
            }

            // Intersect TOC suffix flavor with the Allow/ExcludeLoadGameType headers
            let effective_toc_flavor = crate::flavor::apply_load_game_type(
                toc_flavor,
                allow_load_mask,
                crate::flavor::parse_excluded_flavors(&exclude_load_names),
            );

            if effective_toc_flavor == 0 {
                continue;
            }

            // Accumulate per-file flavors (union across TOCs that list the file).
            // A listed `.xml` loads its `<Script>`s and `<Include>`s on the same
            // flavors, so those files get the line's mask too.
            for (path, line_flavor) in file_lines {
                let effective = effective_toc_flavor & line_flavor;
                if effective == 0 {
                    continue;
                }
                let mut loaded = vec![path];
                let mut seen = HashSet::default();
                while let Some(path) = loaded.pop() {
                    if !seen.insert(path.clone()) {
                        continue;
                    }
                    if is_xml_path(&path) {
                        loaded.extend(xml_included_paths(&path));
                    }
                    *file_flavors.entry(path).or_insert(0) |= effective;
                }
            }
        }
    }

    // Don't store entries where the effective flavor is FLAVOR_ALL — no restriction
    file_flavors.retain(|_, v| *v != crate::flavor::FLAVOR_ALL);

    TocParseResult { saved_variables, functions, file_flavors, has_toc: !toc_entries.is_empty(), interface_flavor, unreadable }
}

fn is_xml_path(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml"))
}

/// The files `xml` loads (`<Script file>` and `<Include file>`), resolved
/// against its directory. Empty when it can't be read.
fn xml_included_paths(xml: &Path) -> Vec<PathBuf> {
    let Ok(text) = crate::syntax::read_source_file(xml) else { return Vec::new() };
    let dir = xml.parent().unwrap_or(Path::new(""));
    crate::xml_scan::xml_loaded_files(&text).into_iter()
        .filter_map(|file| {
            let file = file.replace('\\', "/");
            let path = addon_file_path(dir, &file)?;
            // Collapse a `..` the include climbs with, leaving the directory's
            // own spelling (the one the TOC-listed paths have) alone otherwise.
            let climbs = Path::new(&file).components().any(|c| matches!(c, Component::ParentDir | Component::CurDir));
            Some(if climbs { normalize_lexically(&path) } else { path })
        })
        .collect()
}

/// Expand `[Family]` and `[Game]` variables in a TOC file path. Each expansion
/// value maps to a flavor mask. For paths without variables, emits a single entry.
/// Only includes expansions whose resolved file exists on disk.
///
/// `line_flavor` is the set of flavors the line loads on, as returned by
/// `parse_file_line_directives`: `FLAVOR_ALL` when the line carries no game-type
/// condition, 0 when its conditions leave nothing. It is intersected with each
/// expansion's own flavor, so passing 0 to mean "unrestricted" would silently
/// drop every expansion.
fn expand_toc_path_variables(
    dir: &Path,
    path_str: &str,
    line_flavor: u8,
    out: &mut Vec<(PathBuf, u8)>,
) {
    let Some(written) = addon_file_path(dir, path_str) else { return };
    if let Some(start) = path_str.find("[Family]") {
        let prefix = &path_str[..start];
        let suffix = &path_str[start + 8..];
        for &(value, flavor) in crate::flavor::FAMILY_EXPANSIONS {
            let expanded = format!("{}{}{}", prefix, value, suffix);
            let absolute = dir.join(&expanded);
            if absolute.exists() {
                let combined = line_flavor & flavor;
                if combined != 0 {
                    out.push((absolute, combined));
                }
            }
        }
    } else if let Some(start) = path_str.find("[Game]") {
        let prefix = &path_str[..start];
        let suffix = &path_str[start + 6..];
        for &(value, flavor) in crate::flavor::GAME_EXPANSIONS {
            let expanded = format!("{}{}{}", prefix, value, suffix);
            let absolute = dir.join(&expanded);
            if absolute.exists() {
                let combined = line_flavor & flavor;
                if combined != 0 {
                    out.push((absolute, combined));
                }
            }
        }
    } else {
        out.push((written, line_flavor));
    }
}

/// Parse inline `[...]` directives out of a TOC file line. Load *conditions*
/// (`[AllowLoadGameType ...]`, `[ExcludeLoadGameType ...]`, `[AllowLoadTextLocale
/// ...]`, `[AllowLoad ...]`, …) may appear before or after the path — anywhere on
/// the line — and are stripped; only the two game-type conditions contribute to
/// the returned flavor mask (the others restrict on locale/environment, not
/// flavor). Path *variables* (`[Family]`, `[Game]`, `[TextLocale]`) are part of
/// the path and are kept for later expansion. Returns `(remaining_file_path,
/// flavors_the_line_loads_on)`; the mask is `FLAVOR_ALL` when no game-type
/// condition is present and 0 when the conditions exclude every flavor.
fn parse_file_line_directives(line: &str) -> (String, u8) {
    let mut path = String::new();
    let mut allow_mask = 0u8;
    // Exclusion names accumulate: two separate conditions on one line exclude the
    // union of their game types, which `parse_excluded_flavors` can only see if
    // it resolves them together (a flavor bit survives until every type behind it
    // is listed, so OR-ing two independently parsed masks under-excludes).
    let mut exclude_names = String::new();
    let mut rest = line;

    while let Some(bracket_start) = rest.find('[') {
        let Some(rel_end) = rest[bracket_start..].find(']') else {
            break; // unterminated '[' — keep the remainder verbatim
        };
        let bracket_end = bracket_start + rel_end;
        let directive = rest[bracket_start + 1..bracket_end].trim();
        let keyword = directive.split_whitespace().next().unwrap_or("");
        if crate::flavor::is_toc_path_variable(keyword) {
            // `[Family]`/`[Game]`/`[TextLocale]`: part of the path — keep verbatim.
            path.push_str(&rest[..=bracket_end]);
        } else {
            // A load condition — strip it, keeping the surrounding path text.
            path.push_str(&rest[..bracket_start]);
            let args = directive[keyword.len()..].trim_start();
            match keyword {
                "AllowLoadGameType" => allow_mask |= crate::flavor::parse_game_type_list(args),
                "ExcludeLoadGameType" => {
                    exclude_names.push(' ');
                    exclude_names.push_str(args);
                }
                _ => {}
            }
        }
        rest = &rest[bracket_end + 1..];
    }
    path.push_str(rest);

    let exclude_mask = crate::flavor::parse_excluded_flavors(&exclude_names);
    let flavors = crate::flavor::apply_load_game_type(crate::flavor::FLAVOR_ALL, allow_mask, exclude_mask);
    (path.trim().to_string(), flavors)
}

/// Parse `.toc` files in a directory for `SavedVariables` and
/// `SavedVariablesPerCharacter` declarations. Returns the set of global names.
pub fn parse_toc_saved_variables(dir: &Path) -> HashSet<String> {
    parse_toc_files(dir).saved_variables
}

/// Try to load a `.wowluarc.json` from a directory. Returns None if not found,
/// or if it fails to load.
pub fn load_if_exists(dir: &Path) -> Option<ProjectConfig> {
    load_config_file(dir).ok().flatten().and_then(|loaded| loaded.config)
}

/// A `.wowluarc.json` loaded: its settings, unless it failed to load, and what
/// is wrong with it.
pub struct LoadedConfig {
    pub config: Option<ProjectConfig>,
    pub report: ConfigReport,
}

/// Load the `.wowluarc.json` in `dir`: `None` when there is none; an error when
/// it is there but can't be read.
pub fn load_config_file(dir: &Path) -> Result<Option<LoadedConfig>, UnreadableFile> {
    let path = dir.join(CONFIG_FILE_NAME);
    let text = match crate::syntax::read_text_file(&path) {
        Ok(text) => text,
        Err(e) => return UnreadableFile::from_error(&path, &e).map_or(Ok(None), Err),
    };
    let mut report = ConfigReport::new(path, text);
    let (raw, spans) = report::parse_config::<RawConfig>(&mut report);
    let config = match raw {
        Some(raw) => Some(config_from_raw(dir, raw, &spans, &mut report)),
        None => {
            if let Some(failure) = &report.failure {
                log::warn!(
                    "failed to load {}: {} (line {})",
                    report.path.display(), failure.problem.message, report.line_of(failure.problem.start),
                );
            }
            None
        }
    };
    Ok(Some(LoadedConfig { config, report }))
}

/// The settings `raw` (parsed from `report`'s text, whose values `spans`
/// locates) gives the config in `dir`, recording in `report` those that do
/// nothing.
fn config_from_raw(dir: &Path, raw: RawConfig, spans: &report::Spans, report: &mut ConfigReport) -> ProjectConfig {

    let ignore = raw.ignore.unwrap_or_default();
    // The path a `setting` entry names, reporting one that isn't relative.
    let mut relative_path = |setting: &str, index: usize, entry: &str| {
        let path = addon_file_path(dir, entry);
        if path.is_none() {
            report.warn(
                spans.value(&[Step::key(setting), Step::Index(index)]).unwrap_or(0..0),
                format!("'{entry}' is an absolute path ({setting} paths are relative to this file's directory)"),
            );
        }
        path
    };
    // Partition `library` entries into patterns (matched against
    // workspace-relative paths, reached by the downward directory scan) and
    // external directories (explicitly scanned): a path that *escapes* the config
    // directory (e.g. `../shared`), which that scan doesn't reach.
    let mut library_relative: Vec<String> = Vec::new();
    let mut library_absolute: Vec<String> = Vec::new();
    let normalized_dir = normalize_lexically(dir);
    for (index, entry) in raw.library.unwrap_or_default().into_iter().enumerate() {
        let Some(path) = relative_path("library", index, &entry) else { continue };
        let resolved = normalize_lexically(&path);
        if resolved.starts_with(&normalized_dir) {
            // Stays within the workspace subtree: keep as a relative pattern.
            library_relative.push(entry);
        } else {
            // Escapes the workspace: scan it as an external directory.
            library_absolute.push(resolved.to_string_lossy().into_owned());
        }
    }
    let plugins: Vec<PathBuf> = raw.plugins.unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| Some(relative_path("plugins", index, &entry)?.components().collect::<PathBuf>()))
        .collect();

    let diag = raw.diagnostics.unwrap_or_default();
    let mut code_list = |list: &str, codes: Vec<String>| -> HashSet<String> {
        for (index, code) in codes.iter().enumerate() {
            let path = [Step::key("diagnostics"), Step::key(list), Step::Index(index)];
            report.name_code(code.clone(), spans.value(&path).unwrap_or(0..0));
        }
        codes.into_iter().collect()
    };
    let disabled_diagnostics = code_list("disable", diag.disable.unwrap_or_default());
    let enabled_diagnostics = code_list("enable", diag.enable.unwrap_or_default());
    let mut severity_overrides = HashMap::default();
    if let Some(map) = diag.severity {
        for (code, sev_str) in map {
            let path = [Step::key("diagnostics"), Step::key("severity"), Step::Key(code.clone())];
            report.name_code(code.clone(), spans.key(&path).unwrap_or(0..0));
            if let Some(sev) = parse_severity(&sev_str) {
                severity_overrides.insert(code, sev);
            } else {
                report.warn(
                    spans.value(&path).unwrap_or(0..0),
                    format!("unknown severity '{sev_str}' (the severities are error, warning, info and hint)"),
                );
            }
        }
    }

    let glob = raw.globals.unwrap_or_default();
    let mut allowed_read_globals = AllowedGlobals::default();
    allowed_read_globals.extend_from_strings(glob.read.unwrap_or_default());
    let mut allowed_write_globals = AllowedGlobals::default();
    allowed_write_globals.extend_from_strings(glob.write.unwrap_or_default());
    let allow_slash_commands = glob.allow_slash_commands;
    let allow_binding_globals = glob.allow_binding_globals;

    let flavors = raw.flavors.map(|names| {
        for (index, name) in names.iter().enumerate() {
            if crate::flavor::parse_flavor_name(name).is_none() {
                report.warn(
                    spans.value(&[Step::key("flavors"), Step::Index(index)]).unwrap_or(0..0),
                    format!("unknown flavor '{name}' (the flavors are retail, classic, classic_era and forever)"),
                );
            }
        }
        crate::flavor::parse_flavor_list(&names)
    }).unwrap_or(0);

    let inference = raw.inference;
    let backward_param_types = inference.as_ref().and_then(|i| i.backward_param_types);
    let correlated_return_overloads = inference.as_ref().and_then(|i| i.correlated_return_overloads);
    let implicit_protected_prefix = inference.and_then(|i| i.implicit_protected_prefix);

    let hint = raw.hint;
    let hint_enable = hint.as_ref().and_then(|h| h.enable);
    let hint_parameter_names = hint.as_ref().and_then(|h| h.parameter_names);
    let hint_variable_types = hint.as_ref().and_then(|h| h.variable_types);
    let hint_function_return_types = hint.as_ref().and_then(|h| h.function_return_types);
    let hint_for_variable_types = hint.as_ref().and_then(|h| h.for_variable_types);
    let hint_parameter_types = hint.as_ref().and_then(|h| h.parameter_types);
    let hint_chained_return_types = hint.and_then(|h| h.chained_return_types);

    let cl = raw.code_lens;
    let code_lens_enable = cl.as_ref().and_then(|c| c.enable);
    let code_lens_references = cl.as_ref().and_then(|c| c.references);
    let code_lens_implementations = cl.as_ref().and_then(|c| c.implementations);
    let code_lens_overrides = cl.and_then(|c| c.overrides);

    let completion_snippets = raw.completion.as_ref().and_then(|c| c.snippets);
    let completion_call_snippets = raw.completion.and_then(|c| c.call_snippets);
    let auto_insert_end = raw.editor.and_then(|e| e.auto_insert_end);

    ProjectConfig {
        ignore, library_relative, library_absolute,
        disabled_diagnostics, enabled_diagnostics, severity_overrides,
        framexml: raw.framexml, allowed_read_globals, allowed_write_globals,
        allow_slash_commands, allow_binding_globals, flavors,
        backward_param_types,
        correlated_return_overloads,
        implicit_protected_prefix,
        hint_enable, hint_parameter_names, hint_variable_types,
        hint_function_return_types, hint_for_variable_types, hint_parameter_types,
        hint_chained_return_types,
        code_lens_enable, code_lens_references, code_lens_implementations,
        code_lens_overrides,
        addon_root: raw.addon_root.unwrap_or(false),
        plugins,
        completion_snippets,
        completion_call_snippets,
        auto_insert_end,
    }
}

/// Load a `.wowluarc.json` from a directory. Returns default if not found.
#[cfg(test)]
fn load(dir: &Path) -> ProjectConfig {
    load_if_exists(dir).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_ignore(patterns: &[&str]) -> ProjectConfig {
        ProjectConfig {
            ignore: patterns.iter().map(|s| s.to_string()).collect(),
            ..ProjectConfig::default()
        }
    }

    #[test]
    fn test_directory_ignore_with_trailing_slash() {
        let config = config_with_ignore(&["Libs/"]);
        assert!(config.is_ignored(Path::new("Libs/LibStub.lua")));
        assert!(config.is_ignored(Path::new("Libs/AceAddon/AceAddon.lua")));
        assert!(!config.is_ignored(Path::new("Core/init.lua")));
        assert!(!config.is_ignored(Path::new("LibsExtra/foo.lua")));
    }

    #[test]
    fn test_directory_ignore_without_trailing_slash() {
        let config = config_with_ignore(&["Libs"]);
        assert!(config.is_ignored(Path::new("Libs/LibStub.lua")));
        assert!(config.is_ignored(Path::new("Libs/AceAddon/AceAddon.lua")));
        assert!(!config.is_ignored(Path::new("Core/init.lua")));
        assert!(!config.is_ignored(Path::new("LibsExtra/foo.lua")));
    }

    #[test]
    fn test_multiple_patterns() {
        let config = config_with_ignore(&["Libs/", "External/", "vendor"]);
        assert!(config.is_ignored(Path::new("Libs/foo.lua")));
        assert!(config.is_ignored(Path::new("External/bar.lua")));
        assert!(config.is_ignored(Path::new("vendor/baz.lua")));
        assert!(!config.is_ignored(Path::new("src/main.lua")));
    }

    #[test]
    fn test_exact_file_match() {
        let config = config_with_ignore(&["test.lua"]);
        assert!(config.is_ignored(Path::new("test.lua")));
        assert!(!config.is_ignored(Path::new("other.lua")));
    }

    #[test]
    fn test_empty_ignore() {
        let config = config_with_ignore(&[]);
        assert!(!config.is_ignored(Path::new("anything.lua")));
    }

    #[test]
    fn test_default_ignore_github_helper() {
        // `is_default_ignored` matches `.github` as any component of an
        // already-anchored (workspace-relative) path.
        assert!(is_default_ignored(Path::new(".github")));
        assert!(is_default_ignored(Path::new(".github/scripts/build-tool.lua")));
        // Nested anywhere in the tree, not just at the workspace root.
        assert!(is_default_ignored(Path::new("Sub/.github/x.lua")));

        // Ordinary addon files are never pruned.
        assert!(!is_default_ignored(Path::new("Core.lua")));
        assert!(!is_default_ignored(Path::new("Modules/Foo.lua")));

        // `.github` must be a whole path *component* — substring or look-alike
        // names must NOT match, or we'd wrongly exclude real addon code.
        assert!(!is_default_ignored(Path::new("github/foo.lua")));
        assert!(!is_default_ignored(Path::new(".githubextra/foo.lua")));
        assert!(!is_default_ignored(Path::new("my.github.lua")));
        assert!(!is_default_ignored(Path::new(".github-backup/Core.lua")));

        // The directory-name helper used by the no-config walk prune.
        use std::ffi::OsStr;
        assert!(is_default_ignored_component(OsStr::new(".github")));
        assert!(!is_default_ignored_component(OsStr::new("Core.lua")));
        assert!(!is_default_ignored_component(OsStr::new(".githubextra")));
    }

    #[test]
    fn test_default_ignore_github_no_config() {
        // With no `.wowluarc.json` anywhere (the common case for addons), the
        // walk prunes a `.github` *directory entry* by its own name when it
        // reaches it. This is the path the corpus `check` runs exercise.
        let configs = ProjectConfigs::default();
        assert!(configs.is_ignored(Path::new("/addons/MyAddon/.github")));
        assert!(configs.is_ignored(Path::new("/addons/MyAddon/Sub/.github")));
        // Ordinary entries are scanned.
        assert!(!configs.is_ignored(Path::new("/addons/MyAddon/Core.lua")));
        assert!(!configs.is_ignored(Path::new("/addons/MyAddon/Modules")));

        // Regression: a `.github` segment *above* the scan root must NOT prune
        // real addon files below it. A project living under a directory named
        // `.github` would otherwise be silently zeroed out (no diagnostics).
        assert!(!configs.is_ignored(Path::new("/work/.github/AddOns/MyAddon/Core.lua")));
        assert!(!configs.is_ignored(Path::new("/work/.github/AddOns/MyAddon/Modules")));
    }

    #[test]
    fn test_default_ignore_github_with_config() {
        // The built-in default coexists with a project config: `.github` is
        // ignored by default, the config's own `ignore` patterns still apply,
        // and ordinary files remain scanned.
        let root = std::env::temp_dir().join("wowlua_ls_test_github_default");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".wowluarc.json"), r#"{"ignore": ["Vendor/"]}"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);

        assert!(configs.is_ignored(&root.join(".github/scripts/build-tool.lua")));
        assert!(configs.is_ignored(&root.join("Sub/.github/x.lua")));
        assert!(configs.is_ignored(&root.join("Vendor/lib.lua")));
        assert!(!configs.is_ignored(&root.join("Core/init.lua")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_default_ignore_github_config_under_github_ancestor() {
        // A configured project whose root itself lives under a `.github`
        // ancestor: the default-ignore is checked on the config-relative
        // remainder, so the ancestor `.github` does not leak in and prune the
        // workspace. Only the project's own `.github` subtree is ignored.
        let root = std::env::temp_dir()
            .join("wowlua_ls_test_gh_ancestor")
            .join(".github")
            .join("MyAddon");
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("wowlua_ls_test_gh_ancestor"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".wowluarc.json"), "{}").unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);

        // Real files under the project are scanned despite the `.github`
        // ancestor in their absolute path.
        assert!(!configs.is_ignored(&root.join("Core.lua")));
        assert!(!configs.is_ignored(&root.join("Modules/Foo.lua")));
        // The project's own `.github` subtree is still ignored.
        assert!(configs.is_ignored(&root.join(".github/build-tool.lua")));

        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("wowlua_ls_test_gh_ancestor"));
    }

    fn config_with_library(patterns: &[&str]) -> ProjectConfig {
        let (rel, abs): (Vec<String>, Vec<String>) = patterns.iter()
            .map(|s| s.to_string())
            .partition(|p| !Path::new(p).is_absolute());
        ProjectConfig {
            library_relative: rel,
            library_absolute: abs,
            ..ProjectConfig::default()
        }
    }

    /// A document's path has its drive letter uppercase (from its URI), whatever
    /// case the `library` entry has it in, and the reverse.
    #[test]
    fn absolute_library_drive_letter_in_either_case() {
        let config = ProjectConfig {
            library_absolute: vec!["c:/WoW/SharedLibs".to_string(), "D:/Other/".to_string()],
            ..ProjectConfig::default()
        };
        assert!(config.matches_absolute_library(Path::new("C:/WoW/SharedLibs/LibFoo/LibFoo.lua")));
        assert!(config.matches_absolute_library(Path::new(r"C:\WoW\SharedLibs\LibFoo\LibFoo.lua")));
        assert!(config.matches_absolute_library(Path::new("c:/WoW/SharedLibs/LibFoo.lua")));
        assert!(config.matches_absolute_library(Path::new("d:/Other/x.lua")));
        assert!(!config.matches_absolute_library(Path::new("C:/WoW/Other/x.lua")));
        assert!(!config.matches_absolute_library(Path::new("E:/WoW/SharedLibs/x.lua")));
    }

    #[test]
    fn test_library_directory_prefix() {
        let config = config_with_library(&["Libs/"]);
        assert!(config.is_library(Path::new("Libs/LibStub.lua")));
        assert!(config.is_library(Path::new("Libs/AceAddon/AceAddon.lua")));
        assert!(!config.is_library(Path::new("Core/init.lua")));
        assert!(!config.is_library(Path::new("LibsExtra/foo.lua")));
    }

    #[test]
    fn test_library_glob_pattern() {
        let config = config_with_library(&["External/**/*.lua"]);
        assert!(config.is_library(Path::new("External/foo.lua")));
        assert!(config.is_library(Path::new("External/sub/bar.lua")));
        assert!(!config.is_library(Path::new("src/main.lua")));
    }

    #[test]
    fn test_library_does_not_affect_ignore() {
        let config = config_with_library(&["Libs/"]);
        // library patterns should not cause is_ignored to return true
        assert!(!config.is_ignored(Path::new("Libs/LibStub.lua")));
    }

    #[test]
    fn test_library_absolute_path() {
        let config = config_with_library(&["/usr/share/lua/libs/"]);
        // Absolute patterns should match via matches_absolute_library
        assert!(config.matches_absolute_library(Path::new("/usr/share/lua/libs/foo.lua")));
        assert!(config.matches_absolute_library(Path::new("/usr/share/lua/libs/sub/bar.lua")));
        assert!(!config.matches_absolute_library(Path::new("/other/path/foo.lua")));
        // Relative is_library should NOT match absolute patterns
        assert!(!config.is_library(Path::new("libs/foo.lua")));
    }

    #[test]
    fn test_library_absolute_dirs() {
        let config = config_with_library(&["Libs/", "/usr/share/lua/libs/", "/opt/wow-libs"]);
        let abs_dirs = config.absolute_library_dirs();
        assert_eq!(abs_dirs.len(), 2);
        assert_eq!(abs_dirs[0], PathBuf::from("/usr/share/lua/libs"));
        assert_eq!(abs_dirs[1], PathBuf::from("/opt/wow-libs"));
    }

    #[test]
    fn test_library_mixed_relative_and_absolute() {
        let config = config_with_library(&["Libs/", "/external/libs/"]);
        // Relative patterns still work
        assert!(config.is_library(Path::new("Libs/foo.lua")));
        assert!(!config.is_library(Path::new("src/main.lua")));
        // Absolute patterns match via matches_absolute_library
        assert!(config.matches_absolute_library(Path::new("/external/libs/bar.lua")));
    }

    #[test]
    fn test_configs_is_library_nested_config_subtree() {
        // A vendored library inside the declared library subtree carries its
        // own .wowluarc.json. The parent's library marking must still win.
        let mut configs = ProjectConfigs::default();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let root = std::env::temp_dir().join(format!(
            "wowlua_ls_test_nested_lib_{}",
            std::process::id()
        ));
        let _cleanup = Cleanup(root.clone());
        let nested = root.join("Libraries/VendoredLib");
        let _ = std::fs::create_dir_all(&nested);
        std::fs::write(root.join(".wowluarc.json"), r#"{
            "library": ["Libraries"]
        }"#).unwrap();
        std::fs::write(nested.join(".wowluarc.json"), r#"{
            "diagnostics": { "enable": ["need-check-nil"] }
        }"#).unwrap();
        configs.try_load(&root);
        configs.try_load(&nested);
        assert!(configs.is_library(&nested.join("Core/Cell.lua")));
        assert!(configs.is_library(&root.join("Libraries/Other.lua")));
        assert!(!configs.is_library(&root.join("Core/Init.lua")));
    }

    #[test]
    fn test_normalize_lexically() {
        assert_eq!(normalize_lexically(Path::new("/a/b/../c")), PathBuf::from("/a/c"));
        assert_eq!(normalize_lexically(Path::new("/a/./b")), PathBuf::from("/a/b"));
        assert_eq!(normalize_lexically(Path::new("/a/b/c/../../d")), PathBuf::from("/a/d"));
        // A leading `..` with nothing to pop on a relative path is preserved.
        assert_eq!(normalize_lexically(Path::new("../shared")), PathBuf::from("../shared"));
        // `..` above root is a no-op — can't go above `/`.
        assert_eq!(normalize_lexically(Path::new("/../foo")), PathBuf::from("/foo"));
        assert_eq!(normalize_lexically(Path::new("/a/../../b")), PathBuf::from("/b"));
    }

    #[test]
    fn test_library_relative_escape_becomes_external() {
        // A relative `../shared` library path that escapes the config directory
        // is resolved against it and treated as an external (absolute) library
        // dir, while in-tree relative patterns stay relative.
        struct Cleanup(PathBuf);
        impl Drop for Cleanup { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let root = std::env::temp_dir().join(format!(
            "wowlua_ls_test_lib_escape_{}",
            std::process::id()
        ));
        let _cleanup = Cleanup(root.clone());
        let addon = root.join("addon");
        let _ = std::fs::create_dir_all(&addon);
        std::fs::write(addon.join(".wowluarc.json"), r#"{
            "library": ["libs/", "../shared"]
        }"#).unwrap();
        let config = load_if_exists(&addon).expect("config should load");

        // In-tree pattern stays relative.
        assert_eq!(config.library_relative, vec!["libs/".to_string()]);
        // Escaping pattern resolves to the sibling `shared` dir (no `..`).
        let shared = normalize_lexically(&root.join("shared"));
        assert_eq!(config.library_absolute, vec![shared.to_string_lossy().into_owned()]);

        // The resolved external dir is reported for scanning and matches its files.
        let mut configs = ProjectConfigs::default();
        configs.try_load(&addon);
        assert!(configs.external_library_dirs().contains(&shared));
        assert!(configs.is_library(&shared.join("lib.lua")));
    }

    #[test]
    fn test_external_library_dirs() {
        let mut configs = ProjectConfigs::default();
        let dir = std::env::temp_dir().join("wowlua_ls_test_ext_lib");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "library": ["Libs/", "../shared/wow-libs/"]
        }"#).unwrap();
        configs.try_load(&dir);
        let ext_dirs = configs.external_library_dirs();
        assert_eq!(ext_dirs.len(), 1);
        assert_eq!(ext_dirs[0], std::env::temp_dir().join("shared/wow-libs"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_missing_file() {
        let config = load(Path::new("/nonexistent/path"));
        assert!(config.ignore.is_empty());
        assert!(config.disabled_diagnostics.is_empty());
        assert!(config.severity_overrides.is_empty());
    }

    #[test]
    fn test_parse_severity() {
        assert_eq!(parse_severity("error"), Some(DiagnosticSeverity::ERROR));
        assert_eq!(parse_severity("warning"), Some(DiagnosticSeverity::WARNING));
        assert_eq!(parse_severity("info"), Some(DiagnosticSeverity::INFORMATION));
        assert_eq!(parse_severity("information"), Some(DiagnosticSeverity::INFORMATION));
        assert_eq!(parse_severity("hint"), Some(DiagnosticSeverity::HINT));
        assert_eq!(parse_severity("bogus"), None);
    }

    #[test]
    fn test_load_full_config() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_config");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "ignore": ["Libs/", "External/"],
            "diagnostics": {
                "disable": ["unused-local", "inject-field"],
                "severity": {
                    "undefined-global": "error",
                    "unused-function": "warning"
                }
            }
        }"#).unwrap();

        let config = load(&dir);
        assert_eq!(config.ignore, vec!["Libs/", "External/"]);
        assert!(config.disabled_diagnostics.contains("unused-local"));
        assert!(config.disabled_diagnostics.contains("inject-field"));
        assert_eq!(config.disabled_diagnostics.len(), 2);
        assert_eq!(config.severity_overrides.get("undefined-global"), Some(&DiagnosticSeverity::ERROR));
        assert_eq!(config.severity_overrides.get("unused-function"), Some(&DiagnosticSeverity::WARNING));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_library_config() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_config_library");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "library": ["Libs/", "External/"]
        }"#).unwrap();

        let config = load(&dir);
        assert_eq!(config.library_relative, vec!["Libs/", "External/"]);
        assert!(config.is_library(Path::new("Libs/foo.lua")));
        assert!(config.is_library(Path::new("External/bar.lua")));
        assert!(!config.is_library(Path::new("src/main.lua")));
        // library should not affect ignore
        assert!(!config.is_ignored(Path::new("Libs/foo.lua")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_partial_config() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_config_partial");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join(".wowluarc.json"), r#"{"ignore": ["vendor/"]}"#).unwrap();

        let config = load(&dir);
        assert_eq!(config.ignore, vec!["vendor/"]);
        assert!(config.disabled_diagnostics.is_empty());
        assert!(config.severity_overrides.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_empty_config() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_config_empty");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join(".wowluarc.json"), "{}").unwrap();

        let config = load(&dir);
        assert!(config.ignore.is_empty());
        assert!(config.disabled_diagnostics.is_empty());
        assert!(config.severity_overrides.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hierarchical_ignore() {
        let root = std::env::temp_dir().join("wowlua_ls_test_hier");
        let sub = root.join("SubAddon");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();

        // Root ignores "Libs/" and "Shared/"
        std::fs::write(root.join(".wowluarc.json"), r#"{"ignore": ["Libs/", "Shared/"]}"#).unwrap();
        // SubAddon ignores "Generated/"
        std::fs::write(sub.join(".wowluarc.json"), r#"{"ignore": ["Generated/"]}"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);
        configs.try_load(&sub);

        // Root config ignores Libs/ at root level
        assert!(configs.is_ignored(&root.join("Libs/foo.lua")));
        // SubAddon config ignores Generated/ relative to SubAddon
        assert!(configs.is_ignored(&sub.join("Generated/data.lua")));
        // Isolated: SubAddon does NOT inherit root's ignore patterns, so a
        // "Shared/" path under SubAddon is NOT ignored even though the root
        // config ignores "Shared/".
        assert!(!configs.is_ignored(&sub.join("Shared/bar.lua")));
        // Root/Generated is NOT ignored (only SubAddon has that rule)
        assert!(!configs.is_ignored(&root.join("Generated/stuff.lua")));
        // Normal files not ignored
        assert!(!configs.is_ignored(&root.join("Core/init.lua")));
        assert!(!configs.is_ignored(&sub.join("Core/init.lua")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_hierarchical_diagnostics() {
        let root = std::env::temp_dir().join("wowlua_ls_test_hier_diag");
        let sub = root.join("SubAddon");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();

        // Root disables "unused-local", sets "undefined-global" to error
        std::fs::write(root.join(".wowluarc.json"), r#"{
            "diagnostics": {
                "disable": ["unused-local"],
                "severity": {"undefined-global": "error", "inject-field": "warning"}
            }
        }"#).unwrap();
        // SubAddon additionally disables "inject-field", overrides "undefined-global" to hint
        std::fs::write(sub.join(".wowluarc.json"), r#"{
            "diagnostics": {
                "disable": ["inject-field"],
                "severity": {"undefined-global": "hint"}
            }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);
        configs.try_load(&sub);

        // Root file: only root config applies
        let root_disabled = configs.disabled_diagnostics_for(&root.join("init.lua"));
        assert!(root_disabled.contains("unused-local"));
        assert!(!root_disabled.contains("inject-field"));

        let root_severity = configs.severity_overrides_for(&root.join("init.lua"));
        assert_eq!(root_severity.get("undefined-global"), Some(&DiagnosticSeverity::ERROR));

        // SubAddon file: isolated — only the sub config applies, nothing inherited
        // from root.
        let sub_disabled = configs.disabled_diagnostics_for(&sub.join("main.lua"));
        assert!(!sub_disabled.contains("unused-local")); // NOT inherited from root
        assert!(sub_disabled.contains("inject-field")); // from sub

        let sub_severity = configs.severity_overrides_for(&sub.join("main.lua"));
        assert_eq!(sub_severity.get("undefined-global"), Some(&DiagnosticSeverity::HINT)); // sub's own
        assert_eq!(sub_severity.get("inject-field"), None); // NOT inherited from root

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_framexml_enabled_for() {
        let root = std::env::temp_dir().join("wowlua_ls_test_framexml");
        let lib = root.join("Lib");
        let ui = root.join("UI");
        let data = root.join("Data");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        // Root disables framexml
        std::fs::write(root.join(".wowluarc.json"), r#"{"framexml": false}"#).unwrap();
        // UI re-enables framexml
        std::fs::write(ui.join(".wowluarc.json"), r#"{"framexml": true}"#).unwrap();
        // Data has its own config but does NOT set framexml
        std::fs::write(data.join(".wowluarc.json"), r#"{"globals": {"read": ["X"]}}"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);
        configs.try_load(&ui);
        configs.try_load(&data);

        // Root files: framexml disabled
        assert!(!configs.framexml_enabled_for(&root.join("init.lua")));
        // Lib files: no own config → nearest is root → false
        assert!(!configs.framexml_enabled_for(&lib.join("util.lua")));
        // UI files: framexml re-enabled
        assert!(configs.framexml_enabled_for(&ui.join("panel.lua")));
        // Data files: isolated — Data's own config doesn't set framexml, so it
        // falls back to the DEFAULT (true), NOT to root's false.
        assert!(configs.framexml_enabled_for(&data.join("tables.lua")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_framexml_default_true() {
        // No config at all — framexml defaults to true
        let configs = ProjectConfigs::default();
        assert!(configs.framexml_enabled_for(Path::new("/some/path/file.lua")));
    }

    #[test]
    fn test_globals_config() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_globals");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "globals": {
                "read": ["LibStub", "AceDB"],
                "write": ["MyAddonDB"]
            }
        }"#).unwrap();

        let config = load(&dir);
        assert!(config.allowed_read_globals.contains("LibStub"));
        assert!(config.allowed_read_globals.contains("AceDB"));
        assert!(config.allowed_write_globals.contains("MyAddonDB"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hierarchical_globals() {
        let root = std::env::temp_dir().join("wowlua_ls_test_hier_globals");
        let sub = root.join("SubAddon");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();

        std::fs::write(root.join(".wowluarc.json"), r#"{
            "globals": { "read": ["LibStub"], "write": ["RootGlobal"] }
        }"#).unwrap();
        std::fs::write(sub.join(".wowluarc.json"), r#"{
            "globals": { "read": ["AceDB"], "write": ["SubGlobal"] }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);
        configs.try_load(&sub);

        // Root file: only root globals
        let root_read = configs.allowed_read_globals_for(&root.join("init.lua"));
        assert!(root_read.contains("LibStub"));
        assert!(!root_read.contains("AceDB"));

        // Sub file: isolated — only the sub config's globals, NOT root's.
        let sub_read = configs.allowed_read_globals_for(&sub.join("main.lua"));
        assert!(!sub_read.contains("LibStub")); // NOT inherited from root
        assert!(sub_read.contains("AceDB"));

        let sub_write = configs.allowed_write_globals_for(&sub.join("main.lua"));
        assert!(!sub_write.contains("RootGlobal")); // NOT inherited from root
        assert!(sub_write.contains("SubGlobal"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_default_disabled_no_config() {
        // With no config present, the default-disabled codes are reported as disabled.
        let configs = ProjectConfigs::default();
        let disabled = configs.disabled_diagnostics_for(Path::new("/some/file.lua"));
        for code in crate::diagnostics::DEFAULT_DISABLED_CODES {
            assert!(disabled.contains(*code), "default code {} should be disabled", code);
        }
    }

    #[test]
    fn test_enable_reenables_default_disabled() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_enable_default");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "diagnostics": { "enable": ["implicit-nil-return"] }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);

        let disabled = configs.disabled_diagnostics_for(&dir.join("main.lua"));
        // `implicit-nil-return` was re-enabled.
        assert!(!disabled.contains("implicit-nil-return"));
        // The other default-disabled code remains disabled.
        assert!(disabled.contains("need-check-nil"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_user_disable_unions_with_defaults() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_disable_union");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "diagnostics": { "disable": ["unused-local"] }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);

        let disabled = configs.disabled_diagnostics_for(&dir.join("main.lua"));
        // User-disabled code
        assert!(disabled.contains("unused-local"));
        // Default-disabled codes also still present
        for code in crate::diagnostics::DEFAULT_DISABLED_CODES {
            assert!(disabled.contains(*code));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_backward_param_types_default_true() {
        let configs = ProjectConfigs::default();
        assert!(configs.backward_param_types_for(Path::new("/some/file.lua")));
    }

    #[test]
    fn test_backward_param_types_disabled() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_backward_disable");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "inference": { "backwardParamTypes": false }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);
        assert!(!configs.backward_param_types_for(&dir.join("main.lua")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_correlated_return_overloads_default_true() {
        let configs = ProjectConfigs::default();
        assert!(configs.correlated_return_overloads_for(Path::new("/some/file.lua")));
    }

    #[test]
    fn test_correlated_return_overloads_disabled() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_correlated_disable");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "inference": { "correlatedReturnOverloads": false }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);
        assert!(!configs.correlated_return_overloads_for(&dir.join("main.lua")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_isolated_child_does_not_inherit_parent_disable() {
        let root = std::env::temp_dir().join("wowlua_ls_test_hier_enable");
        let sub = root.join("SubAddon");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();

        // Parent disables `inject-field`.
        std::fs::write(root.join(".wowluarc.json"), r#"{
            "diagnostics": { "disable": ["inject-field"] }
        }"#).unwrap();
        // Child has its own config that disables something else and does NOT
        // mention `inject-field`.
        std::fs::write(sub.join(".wowluarc.json"), r#"{
            "diagnostics": { "disable": ["undefined-global"] }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);
        configs.try_load(&sub);

        let root_disabled = configs.disabled_diagnostics_for(&root.join("init.lua"));
        assert!(root_disabled.contains("inject-field"));

        // Isolated: the child's config fully replaces the parent's. `inject-field`
        // is NOT inherited as disabled; the child's own `undefined-global` is.
        let sub_disabled = configs.disabled_diagnostics_for(&sub.join("main.lua"));
        assert!(!sub_disabled.contains("inject-field"));
        assert!(sub_disabled.contains("undefined-global"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_plugins_isolated_child_blocks_parent() {
        let root = std::env::temp_dir().join("wowlua_ls_test_plugins_iso");
        let sub = root.join("Sub");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();

        // Parent declares a plugin.
        std::fs::write(root.join(".wowluarc.json"), r#"{
            "plugins": ["my_plugin.lua"]
        }"#).unwrap();
        // Child has its own config but does NOT mention plugins.
        std::fs::write(sub.join(".wowluarc.json"), r#"{
            "framexml": false
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);
        configs.try_load(&sub);

        // Root file sees the parent's plugin.
        let root_plugins = configs.plugins_for(&root.join("init.lua"));
        assert_eq!(root_plugins.len(), 1);

        // Isolated: the child config blocks the parent's plugins — no plugins run.
        let sub_plugins = configs.plugins_for(&sub.join("main.lua"));
        assert!(sub_plugins.is_empty(), "child config should block parent plugins");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_implicit_protected_prefix_default_false() {
        let configs = ProjectConfigs::default();
        assert!(!configs.implicit_protected_prefix_for(Path::new("/some/file.lua")));
    }

    #[test]
    fn test_implicit_protected_prefix_enabled() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_ipp_enable");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "inference": { "implicitProtectedPrefix": true }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);
        assert!(configs.implicit_protected_prefix_for(&dir.join("main.lua")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_implicit_protected_prefix_hierarchical() {
        let root = std::env::temp_dir().join("wowlua_ls_test_ipp_hier");
        let sub = root.join("SubAddon");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();

        std::fs::write(root.join(".wowluarc.json"), r#"{
            "inference": { "implicitProtectedPrefix": true }
        }"#).unwrap();
        std::fs::write(sub.join(".wowluarc.json"), r#"{
            "inference": { "implicitProtectedPrefix": false }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);
        configs.try_load(&sub);

        assert!(configs.implicit_protected_prefix_for(&root.join("init.lua")));
        assert!(!configs.implicit_protected_prefix_for(&sub.join("main.lua")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_camel_case_keys_parse() {
        // The canonical config spelling for multi-word keys is camelCase.
        let dir = std::env::temp_dir().join("wowlua_ls_test_camel_keys");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "addonRoot": true,
            "globals": {
                "allowSlashCommands": false,
                "allowBindingGlobals": false
            },
            "inference": {
                "backwardParamTypes": false,
                "correlatedReturnOverloads": false,
                "implicitProtectedPrefix": true
            }
        }"#).unwrap();

        let config = load(&dir);
        assert!(config.addon_root);
        assert_eq!(config.allow_slash_commands, Some(false));
        assert_eq!(config.allow_binding_globals, Some(false));
        assert_eq!(config.backward_param_types, Some(false));
        assert_eq!(config.correlated_return_overloads, Some(false));
        assert_eq!(config.implicit_protected_prefix, Some(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_legacy_snake_case_keys_still_parse() {
        // The schema switched from snake_case to camelCase for multi-word keys.
        // `#[serde(alias = "…")]` keeps the old spelling working so existing
        // `.wowluarc.json` files don't silently stop applying.
        let dir = std::env::temp_dir().join("wowlua_ls_test_legacy_snake");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "addon_root": true,
            "globals": {
                "allow_slash_commands": false,
                "allow_binding_globals": false
            },
            "inference": {
                "backward_param_types": false,
                "correlated_return_overloads": false,
                "implicit_protected_prefix": true
            }
        }"#).unwrap();

        let config = load(&dir);
        assert!(config.addon_root);
        assert_eq!(config.allow_slash_commands, Some(false));
        assert_eq!(config.allow_binding_globals, Some(false));
        assert_eq!(config.backward_param_types, Some(false));
        assert_eq!(config.correlated_return_overloads, Some(false));
        assert_eq!(config.implicit_protected_prefix, Some(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_addon_flavors_from_toc_interface() {
        use crate::flavor::{FLAVOR_RETAIL, FLAVOR_CLASSIC, FLAVOR_CLASSIC_ERA};
        let root = std::env::temp_dir().join("wowlua_ls_test_addon_flavors");
        let sub = root.join("Source/Sub");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();

        // Multi-version TOC, no `.wowluarc.json` — the `## Interface:` line is the
        // only flavor signal (the real Auctionator / UtilityHub shape).
        std::fs::write(root.join("MyAddon.toc"), "\
## Interface: 120005, 50503, 11508
## Title: MyAddon
").unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load_toc(&root);

        // A deeply-nested file with no closer flavor signal resolves to the
        // addon's TOC breadth by walking up to the nearest ancestor TOC dir.
        assert_eq!(
            configs.addon_flavors_for(&sub.join("File.lua")),
            FLAVOR_RETAIL | FLAVOR_CLASSIC | FLAVOR_CLASSIC_ERA,
        );

        // An explicit `.wowluarc.json` `flavors` wins over the Interface fallback.
        std::fs::write(root.join(".wowluarc.json"), r#"{ "flavors": ["classic_era"] }"#).unwrap();
        let mut configs2 = ProjectConfigs::default();
        configs2.try_load(&root);
        configs2.try_load_toc(&root);
        assert_eq!(configs2.addon_flavors_for(&sub.join("File.lua")), FLAVOR_CLASSIC_ERA);

        // No TOC and no config anywhere → no flavor signal at all.
        let bare = std::env::temp_dir().join("wowlua_ls_test_addon_flavors_bare");
        let _ = std::fs::remove_dir_all(&bare);
        std::fs::create_dir_all(&bare).unwrap();
        let configs3 = ProjectConfigs::default();
        assert_eq!(configs3.addon_flavors_for(&bare.join("File.lua")), 0);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn test_addon_flavors_from_flavor_specific_interface() {
        use crate::flavor::{FLAVOR_RETAIL, FLAVOR_CLASSIC, FLAVOR_CLASSIC_ERA};
        let root = std::env::temp_dir().join("wowlua_ls_test_addon_flavors_typed");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // Packager-style `## Interface-<Type>:` lines count like `## Interface:`.
        std::fs::write(root.join("MyAddon.toc"), "\
## Interface: 120005
## Interface-Classic: 11508
## interface-cata: 40402
").unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load_toc(&root);
        assert_eq!(
            configs.addon_flavors_for(&root.join("File.lua")),
            FLAVOR_RETAIL | FLAVOR_CLASSIC | FLAVOR_CLASSIC_ERA,
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_parse_toc_saved_variables() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_parse");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("MyAddon.toc"), "\
## Interface: 110002
## Title: MyAddon
## SavedVariables: MyAddonDB, MyAddonStatsDB
## SavedVariablesPerCharacter: MyAddonCharDB
## Notes: Test addon
").unwrap();

        let vars = parse_toc_saved_variables(&dir);
        assert!(vars.contains("MyAddonDB"));
        assert!(vars.contains("MyAddonStatsDB"));
        assert!(vars.contains("MyAddonCharDB"));
        assert_eq!(vars.len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_toc_multiple_files() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_multi");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Addon.toc"), "## SavedVariables: AddonDB\n").unwrap();
        std::fs::write(dir.join("Addon_Options.toc"), "## SavedVariables: AddonOptionsDB\n").unwrap();

        let vars = parse_toc_saved_variables(&dir);
        assert!(vars.contains("AddonDB"));
        assert!(vars.contains("AddonOptionsDB"));
        assert_eq!(vars.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_toc_whitespace_variations() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_ws");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Test.toc"), "\
## SavedVariables: SpaceBefore , SpaceAfter,NoSpaces, ExtraSpaces
##SavedVariablesPerCharacter: NoSpaceAfterHash
## SavedVariables: SpaceSeparated  TabSeparated\tLast
").unwrap();

        let vars = parse_toc_saved_variables(&dir);
        assert!(vars.contains("SpaceBefore"));
        assert!(vars.contains("SpaceAfter"));
        assert!(vars.contains("NoSpaces"));
        assert!(vars.contains("ExtraSpaces"));
        assert!(vars.contains("NoSpaceAfterHash"));
        assert!(vars.contains("SpaceSeparated"));
        assert!(vars.contains("TabSeparated"));
        assert!(vars.contains("Last"));
        assert_eq!(vars.len(), 8);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_toc_no_toc_files() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_none");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("readme.txt"), "not a toc file\n").unwrap();

        let vars = parse_toc_saved_variables(&dir);
        assert!(vars.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_toc_no_saved_variables() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_nosv");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Addon.toc"), "\
## Interface: 110002
## Title: Addon With No Saved Variables
").unwrap();

        let vars = parse_toc_saved_variables(&dir);
        assert!(vars.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_globals_merge_with_wowluarc() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_merge");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "globals": { "read": ["LibStub"] }
        }"#).unwrap();
        std::fs::write(dir.join("Addon.toc"), "## SavedVariables: AddonDB\n").unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);
        configs.try_load_toc(&dir);

        let read = configs.allowed_read_globals_for(&dir.join("main.lua"));
        assert!(read.contains("LibStub"), "wowluarc read global preserved");
        assert!(read.contains("AddonDB"), "toc SavedVariables merged as read");

        let write = configs.allowed_write_globals_for(&dir.join("main.lua"));
        assert!(write.contains("AddonDB"), "toc SavedVariables merged as write");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_globals_reach_nested_wowluarc() {
        let root = std::env::temp_dir().join("wowlua_ls_test_toc_nested_config");
        let sub = root.join("Sub");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("Addon.toc"), "## SavedVariables: AddonDB\n").unwrap();
        std::fs::write(sub.join(".wowluarc.json"), r#"{
            "globals": { "read": ["SubRead"] }
        }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&root);
        configs.try_load_toc(&root);
        configs.try_load(&sub);
        configs.try_load_toc(&sub);

        // Documented in docs/reference/configuration.md "Hierarchy behavior":
        // a nested config still sees its addon folder's SavedVariables.
        let read = configs.allowed_read_globals_for(&sub.join("x.lua"));
        assert!(read.contains("SubRead"), "nested config read global applies");
        assert!(read.contains("AddonDB"), "ancestor toc SavedVariables reach a nested config as read");

        let write = configs.allowed_write_globals_for(&sub.join("x.lua"));
        assert!(write.contains("AddonDB"), "ancestor toc SavedVariables reach a nested config as write");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_toc_globals_reach_sibling_addon_folders() {
        // A repository holding an addon and its load-on-demand companions: each
        // declares its own saved variables, which the client defines as plain
        // globals, and the others write them (an options addon resetting the main
        // addon's database, the main addon initializing its archive addon's).
        let root = std::env::temp_dir().join("wowlua_ls_test_toc_siblings");
        let main = root.join("Main");
        let options = root.join("Main_Options");
        let archive = root.join("Main_Archive");
        let _ = std::fs::remove_dir_all(&root);
        for dir in [&main, &options, &archive] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(main.join("Main.toc"), "## SavedVariables: MainDB\n## SavedVariablesPerCharacter: MainCharDB\n").unwrap();
        std::fs::write(options.join("Main_Options.toc"), "## Dependencies: Main\n").unwrap();
        std::fs::write(archive.join("Main_Archive_Vanilla.toc"), "## SavedVariables: MainArchive\n").unwrap();
        std::fs::write(options.join(".wowluarc.json"), r#"{ "globals": { "write": ["OptionsOnly"] } }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        for dir in [&root, &main, &options, &archive] {
            configs.try_load(dir);
            configs.try_load_toc(dir);
        }

        let in_options = options.join("Options.lua");
        let write = configs.allowed_write_globals_for(&in_options);
        assert!(write.contains("MainDB") && write.contains("MainCharDB"), "sibling's SavedVariables written from its options addon");
        assert!(write.contains("OptionsOnly"), "the folder's own config still applies");
        let read = configs.allowed_read_globals_for(&in_options);
        assert!(read.contains("MainArchive"), "sibling's SavedVariables read");

        let in_main = main.join("Core").join("Core.lua");
        let write = configs.allowed_write_globals_for(&in_main);
        assert!(write.contains("MainArchive"), "the archive addon's SavedVariables written from the main addon");
        assert!(!write.contains("OptionsOnly"), "another folder's config stays isolated");
        assert!(!write.contains("Undeclared"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_toc_globals_without_wowluarc() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_standalone");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Addon.toc"), "## SavedVariables: StandaloneDB\n").unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);
        configs.try_load_toc(&dir);

        let read = configs.allowed_read_globals_for(&dir.join("main.lua"));
        assert!(read.contains("StandaloneDB"));

        let write = configs.allowed_write_globals_for(&dir.join("main.lua"));
        assert!(write.contains("StandaloneDB"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- TOC file flavor tests ---

    #[test]
    fn test_extract_toc_suffix() {
        use crate::flavor::{FLAVOR_RETAIL, FLAVOR_CLASSIC, FLAVOR_CLASSIC_ERA, FLAVOR_FOREVER};
        assert_eq!(extract_toc_suffix("MyAddon_Mainline"), Some(("MyAddon", "Mainline", FLAVOR_RETAIL | FLAVOR_FOREVER)));
        assert_eq!(extract_toc_suffix("MyAddon_Classic"), Some(("MyAddon", "Classic", FLAVOR_CLASSIC | FLAVOR_CLASSIC_ERA)));
        assert_eq!(extract_toc_suffix("MyAddon_Vanilla"), Some(("MyAddon", "Vanilla", FLAVOR_CLASSIC_ERA)));
        assert_eq!(extract_toc_suffix("MyAddon_Cata"), Some(("MyAddon", "Cata", FLAVOR_CLASSIC)));
        assert_eq!(extract_toc_suffix("MyAddon_Camelot"), Some(("MyAddon", "Camelot", FLAVOR_FOREVER)));
        assert_eq!(extract_toc_suffix("MyAddon_Options"), None);
        assert_eq!(extract_toc_suffix("MyAddon"), None);
        // Multi-word addon names
        assert_eq!(extract_toc_suffix("My_Addon_Mainline"), Some(("My_Addon", "Mainline", FLAVOR_RETAIL | FLAVOR_FOREVER)));
    }

    #[test]
    fn test_toc_suffix_flavor_basic() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_flavor_basic");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Mainline TOC lists retail-only files
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "\
## Interface: 110002
RetailOnly.lua
Shared.lua
").unwrap();
        // Vanilla TOC lists classic-era-only files
        std::fs::write(dir.join("MyAddon_Vanilla.toc"), "\
## Interface: 11503
ClassicOnly.lua
Shared.lua
").unwrap();

        let result = parse_toc_files(&dir);
        // Forever loads `_Mainline` TOCs too (see `flavors_for` for when it counts).
        assert_eq!(*result.file_flavors.get(&dir.join("RetailOnly.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);
        assert_eq!(*result.file_flavors.get(&dir.join("ClassicOnly.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC_ERA);
        // Shared.lua is in both TOCs: retail | forever | classic_era
        assert_eq!(*result.file_flavors.get(&dir.join("Shared.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER | crate::flavor::FLAVOR_CLASSIC_ERA);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_base_covers_remaining_flavors() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_flavor_base");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Base TOC (no suffix)
        std::fs::write(dir.join("MyAddon.toc"), "BaseFile.lua\n").unwrap();
        // Mainline suffix covers retail
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "RetailFile.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        // RetailFile.lua → the mainline family: retail + forever
        assert_eq!(*result.file_flavors.get(&dir.join("RetailFile.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);
        // BaseFile.lua → classic + classic_era (all remaining)
        assert_eq!(*result.file_flavors.get(&dir.join("BaseFile.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_all_flavors_covered_no_restriction() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_flavor_all");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // All three flavors have TOCs listing the same file
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "Everywhere.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Classic.toc"), "Everywhere.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        // classic covers classic+classic_era, mainline covers retail → union = ALL
        // FLAVOR_ALL entries are pruned (no restriction needed)
        assert!(!result.file_flavors.contains_key(&dir.join("Everywhere.lua")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_specific_suffix_beats_family() {
        use crate::flavor::{FLAVOR_RETAIL, FLAVOR_CLASSIC, FLAVOR_CLASSIC_ERA, FLAVOR_FOREVER};
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_specific_suffix");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Forever loads `_Camelot` over `_Mainline`; Classic Era loads `_Vanilla`
        // over `_Classic`. `_Mists` leaves TBC/Wrath/Cata on `_Classic`.
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "## Interface: 120100\nRetail.lua\nShared.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Camelot.toc"), "## Interface: 16001\nForever.lua\nShared.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Classic.toc"), "## Interface: 50503\nClassic.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Vanilla.toc"), "## Interface: 11508\nVanilla.lua\n").unwrap();
        std::fs::write(dir.join("Other_Classic.toc"), "OtherClassic.lua\n").unwrap();
        std::fs::write(dir.join("Other_Mists.toc"), "OtherMists.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        let flavors = |f: &str| *result.file_flavors.get(&dir.join(f)).unwrap();
        assert_eq!(flavors("Retail.lua"), FLAVOR_RETAIL);
        assert_eq!(flavors("Forever.lua"), FLAVOR_FOREVER);
        assert_eq!(flavors("Shared.lua"), FLAVOR_RETAIL | FLAVOR_FOREVER);
        assert_eq!(flavors("Classic.lua"), FLAVOR_CLASSIC);
        assert_eq!(flavors("Vanilla.lua"), FLAVOR_CLASSIC_ERA);
        assert_eq!(flavors("OtherClassic.lua"), FLAVOR_CLASSIC | FLAVOR_CLASSIC_ERA);
        assert_eq!(flavors("OtherMists.lua"), FLAVOR_CLASSIC);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_forever_counts_once_declared() {
        use crate::flavor::{FLAVOR_RETAIL, FLAVOR_CLASSIC, FLAVOR_CLASSIC_ERA, FLAVOR_FOREVER};
        let root = std::env::temp_dir().join("wowlua_ls_test_toc_forever_declared");
        let _ = std::fs::remove_dir_all(&root);
        let (plain, declared, configured) = (root.join("Plain"), root.join("Declared"), root.join("Configured"));
        for dir in [&plain, &declared, &configured] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("MyAddon_Vanilla.toc"), "## Interface: 11508\nShared.lua\n").unwrap();
            // A separate addon name, so its unsuffixed TOC covers every flavor.
            std::fs::write(dir.join("Lib.toc"), "## Interface: 50503\nNotForever.lua [ExcludeLoadGameType camelot]\n").unwrap();
        }
        // An addon that never lists a Forever interface version doesn't target
        // Forever, even though Forever would load its `_Mainline` TOC.
        std::fs::write(plain.join("MyAddon_Mainline.toc"), "## Interface: 120100\nRetail.lua\nShared.lua\n").unwrap();
        std::fs::write(declared.join("MyAddon_Mainline.toc"), "## Interface: 120100, 16001\nRetail.lua\nShared.lua\n").unwrap();
        std::fs::write(configured.join("MyAddon_Mainline.toc"), "## Interface: 120100\nRetail.lua\nShared.lua\n").unwrap();
        std::fs::write(configured.join(".wowluarc.json"), r#"{ "flavors": ["retail", "forever"] }"#).unwrap();

        let mut configs = ProjectConfigs::default();
        for dir in [&plain, &declared, &configured] {
            configs.try_load(dir);
            configs.try_load_toc(dir);
        }

        assert_eq!(configs.flavors_for(&plain.join("Retail.lua")), FLAVOR_RETAIL);
        assert_eq!(configs.flavors_for(&plain.join("Shared.lua")), FLAVOR_RETAIL | FLAVOR_CLASSIC_ERA);
        // Every flavor but Forever, in an addon without Forever: no restriction.
        assert_eq!(configs.flavors_for(&plain.join("NotForever.lua")), 0);
        assert_eq!(configs.addon_flavors_for(&plain.join("Unlisted.lua")),
                   FLAVOR_RETAIL | FLAVOR_CLASSIC | FLAVOR_CLASSIC_ERA);

        assert_eq!(configs.flavors_for(&declared.join("Retail.lua")), FLAVOR_RETAIL | FLAVOR_FOREVER);
        assert_eq!(configs.flavors_for(&declared.join("Shared.lua")),
                   FLAVOR_RETAIL | FLAVOR_FOREVER | FLAVOR_CLASSIC_ERA);
        assert_eq!(configs.flavors_for(&declared.join("NotForever.lua")),
                   FLAVOR_RETAIL | FLAVOR_CLASSIC | FLAVOR_CLASSIC_ERA);
        assert_eq!(configs.addon_flavors_for(&declared.join("Unlisted.lua")),
                   FLAVOR_RETAIL | FLAVOR_CLASSIC | FLAVOR_CLASSIC_ERA | FLAVOR_FOREVER);

        // A `flavors` config naming Forever opts in by itself.
        assert_eq!(configs.flavors_for(&configured.join("Retail.lua")), FLAVOR_RETAIL | FLAVOR_FOREVER);
        assert_eq!(configs.flavors_for(&configured.join("Shared.lua")), FLAVOR_RETAIL | FLAVOR_FOREVER);

        // A Retail + Forever addon replacing a file on Forever: the file runs on
        // Retail alone, not on the Classic flavors the addon never declares.
        let mainline = root.join("Mainline");
        std::fs::create_dir_all(&mainline).unwrap();
        std::fs::write(mainline.join("MyAddon.toc"),
            "## Interface: 120100, 16001\nConstants.lua [ExcludeLoadGameType camelot]\nCore.lua [AllowLoadGameType mainline]\n").unwrap();
        let mut configs = ProjectConfigs::default();
        configs.try_load_toc(&mainline);
        assert_eq!(configs.flavors_for(&mainline.join("Constants.lua")), FLAVOR_RETAIL);
        assert_eq!(configs.flavors_for(&mainline.join("Core.lua")), FLAVOR_RETAIL | FLAVOR_FOREVER);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_toc_camelot_path_variables() {
        use crate::flavor::{FLAVOR_RETAIL, FLAVOR_FOREVER};
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_camelot_vars");
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["Standard", "Camelot", "Mainline"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
            std::fs::write(dir.join(sub).join("Init.lua"), "").unwrap();
        }
        // On Forever `[Game]` is `Camelot` and `[Family]` is `Mainline`, so a
        // `_Camelot` TOC loads `Mainline/` files.
        std::fs::write(dir.join("MyAddon_Camelot.toc"), "## Interface: 16001\n[Game]/Init.lua\n[Family]/Init.lua\n").unwrap();
        std::fs::write(dir.join("Other.toc"), "[Game]/Init.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        assert_eq!(*result.file_flavors.get(&dir.join("Camelot/Init.lua")).unwrap(), FLAVOR_FOREVER);
        assert_eq!(*result.file_flavors.get(&dir.join("Standard/Init.lua")).unwrap(), FLAVOR_RETAIL);
        assert_eq!(*result.file_flavors.get(&dir.join("Mainline/Init.lua")).unwrap(), FLAVOR_FOREVER);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_forever_alias() {
        use crate::flavor::{FLAVOR_RETAIL, FLAVOR_FOREVER};
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_forever_alias");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Forever")).unwrap();
        std::fs::write(dir.join("Forever").join("Init.lua"), "").unwrap();
        // The client accepts `forever` wherever it accepts `camelot`: the TOC
        // suffix, `[Game]`, and game type lists.
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "## Interface: 120100\nRetail.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Forever.toc"),
            "## Interface: 16001\n[Game]/Init.lua\nShared.lua [ExcludeLoadGameType forever]\n").unwrap();
        std::fs::write(dir.join("Other.toc"), "## Interface: 120100\nOther.lua [AllowLoadGameType standard, forever]\n").unwrap();

        let result = parse_toc_files(&dir);
        let flavors = |f: &str| *result.file_flavors.get(&dir.join(f)).unwrap();
        assert_eq!(flavors("Retail.lua"), FLAVOR_RETAIL);
        assert_eq!(flavors("Forever/Init.lua"), FLAVOR_FOREVER);
        assert_eq!(result.file_flavors.get(&dir.join("Shared.lua")), None);
        assert_eq!(flavors("Other.lua"), FLAVOR_RETAIL | FLAVOR_FOREVER);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_camelot_and_forever_suffixes_together() {
        use crate::flavor::{FLAVOR_RETAIL, FLAVOR_FOREVER};
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_camelot_and_forever");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // One addon shipping both spellings of Forever's TOC: neither takes
        // Forever away from the other.
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "## Interface: 120100\nRetail.lua\nShared.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Camelot.toc"), "## Interface: 16001\nForever.lua\nShared.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Forever.toc"), "## Interface: 16001\nForever.lua\nShared.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        let flavors = |f: &str| *result.file_flavors.get(&dir.join(f)).unwrap();
        assert_eq!(flavors("Retail.lua"), FLAVOR_RETAIL);
        assert_eq!(flavors("Forever.lua"), FLAVOR_FOREVER);
        assert_eq!(flavors("Shared.lua"), FLAVOR_RETAIL | FLAVOR_FOREVER);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_allow_load_game_type_header() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_allow_header");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Classic TOC but restricted to vanilla only via header
        std::fs::write(dir.join("MyAddon_Classic.toc"), "\
## AllowLoadGameType: vanilla
VanillaOnly.lua
").unwrap();

        let result = parse_toc_files(&dir);
        // _Classic suffix = classic | classic_era, intersect with vanilla = classic_era
        assert_eq!(*result.file_flavors.get(&dir.join("VanillaOnly.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC_ERA);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_per_line_allow_load_game_type() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_allow_line");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Base TOC (covers all flavors) with per-line restriction
        std::fs::write(dir.join("MyAddon.toc"), "\
NormalFile.lua
[AllowLoadGameType mainline] RetailOnly.lua
[AllowLoadGameType vanilla, cata] MixedFile.lua
").unwrap();

        let result = parse_toc_files(&dir);
        // NormalFile: all flavors → not stored (FLAVOR_ALL pruned)
        assert!(!result.file_flavors.contains_key(&dir.join("NormalFile.lua")));
        // RetailOnly: the mainline family (retail + forever)
        assert_eq!(*result.file_flavors.get(&dir.join("RetailOnly.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);
        // MixedFile: vanilla (classic_era) + cata (classic)
        assert_eq!(*result.file_flavors.get(&dir.join("MixedFile.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_exclude_load_game_type() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_exclude");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // `ExcludeLoadGameType` is the inverse of `AllowLoadGameType`, both as a
        // header and as a per-line directive (space-separated, as Blizzard writes it).
        std::fs::write(dir.join("MyAddon.toc"), "\
## ExcludeLoadGameType: vanilla
Everywhere.lua
RetailOnly.lua [ExcludeLoadGameType classic]
").unwrap();

        let result = parse_toc_files(&dir);
        // Header excludes classic_era → retail + classic + forever
        assert_eq!(*result.file_flavors.get(&dir.join("Everywhere.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_FOREVER);
        // Per-line `classic` also covers classic_era → only retail + forever are left
        assert_eq!(*result.file_flavors.get(&dir.join("RetailOnly.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_repeated_load_game_type_headers_append() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_repeated_headers");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("Allow.toc"), "\
## AllowLoadGameType: vanilla
## AllowLoadGameType: cata
Allowed.lua
").unwrap();
        // Neither line alone excludes every Classic game type; together they do.
        std::fs::write(dir.join("Exclude.toc"), "\
## ExcludeLoadGameType: tbc, wrath
## ExcludeLoadGameType: cata mists
Excluded.lua
").unwrap();

        let result = parse_toc_files(&dir);
        assert_eq!(*result.file_flavors.get(&dir.join("Allowed.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA);
        assert_eq!(*result.file_flavors.get(&dir.join("Excluded.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_CLASSIC_ERA | crate::flavor::FLAVOR_FOREVER);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_suffix_allow_load_game_type() {
        // The wiki-documented syntax lists the directive AFTER the file path:
        //   File.lua [AllowLoadGameType mainline]
        // Regression: this form was previously discarded, leaving the file with
        // no flavor restriction so wrong-flavor-api fired on every flavor.
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_suffix_allow");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("MyAddon.toc"), "\
Display/AuraFromItem.lua [AllowLoadGameType mainline]
Display/AuraIconRetail.lua [AllowLoadGameType mainline]
Display/AuraIconClassic.lua [AllowLoadGameType classic]
").unwrap();

        let result = parse_toc_files(&dir);
        // mainline → retail + forever
        assert_eq!(*result.file_flavors.get(&dir.join("Display/AuraFromItem.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);
        assert_eq!(*result.file_flavors.get(&dir.join("Display/AuraIconRetail.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);
        // classic → classic | classic_era
        assert_eq!(*result.file_flavors.get(&dir.join("Display/AuraIconClassic.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_subdirectory_paths() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_subdir");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("MyAddon_Mainline.toc"), "\
Core/Init.lua
UI\\Panel.lua
").unwrap();

        let result = parse_toc_files(&dir);
        assert_eq!(*result.file_flavors.get(&dir.join("Core/Init.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);
        // Backslash paths are normalized to forward slashes
        assert_eq!(*result.file_flavors.get(&dir.join("UI/Panel.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_addon_file_path_stays_relative() {
        let dir = Path::new("/addons/MyAddon");
        assert_eq!(addon_file_path(dir, "Core/Init.lua"), Some(dir.join("Core/Init.lua")));
        assert_eq!(addon_file_path(dir, "../Shared/Init.lua"), Some(dir.join("../Shared/Init.lua")));
        for rooted in ["//server/share/a.lua", r"\\server\share\a.lua", "/a.lua", r"\a.lua", "C:/a.lua", "c:a.lua"] {
            assert_eq!(addon_file_path(dir, rooted), None, "{rooted}");
        }
    }

    /// A TOC line or XML `file` from a root names nothing the client loads, so it
    /// isn't looked up: on Windows, `\\server\share` would connect to the server.
    #[test]
    fn test_toc_and_xml_paths_from_a_root_are_not_followed() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_rooted_paths");
        let _ = std::fs::remove_dir_all(&dir);
        let (addon, outside) = (dir.join("MyAddon"), dir.join("Outside"));
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("outside.xml"), r#"<Ui><Script file="Loaded.lua"/></Ui>"#).unwrap();
        std::fs::write(outside.join("File_Mainline.lua"), "").unwrap();
        let outside_path = outside.to_string_lossy();
        std::fs::write(addon.join("MyAddon_Vanilla.toc"),
            format!("Init.lua\nmodules.xml\n{outside_path}/outside.xml\n{outside_path}/File_[Family].lua\n")).unwrap();
        std::fs::write(addon.join("modules.xml"),
            format!(r#"<Ui><Script file="Core.lua"/><Include file="{outside_path}/outside.xml"/></Ui>"#)).unwrap();

        let mut files: Vec<_> = parse_toc_files(&addon).file_flavors.into_keys().collect();
        files.sort();
        assert_eq!(files, [addon.join("Core.lua"), addon.join("Init.lua"), addon.join("modules.xml")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_config_paths_are_relative_to_the_config() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_config_paths");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = r#"["own", "/abs/a", "C:/abs/b", "\\\\server.invalid\\share\\c", "../shared/d"]"#;
        let text = format!(r#"{{ "library": {paths}, "plugins": {paths} }}"#);
        std::fs::write(dir.join(CONFIG_FILE_NAME), &text).unwrap();
        let loaded = load_config_file(&dir).unwrap().unwrap();
        let config = loaded.config.unwrap();
        assert_eq!(config.plugins, [dir.join("own"), dir.join("../shared/d")]);
        assert_eq!(config.library_relative, ["own"]);
        assert_eq!(config.absolute_library_dirs(), [std::env::temp_dir().join("shared/d")]);
        // Each refused entry is reported where it is written.
        let reported: Vec<_> = loaded.report.warnings(&[]).iter().map(|w| &text[w.start..w.end]).collect();
        let refused = [r#""/abs/a""#, r#""C:/abs/b""#, r#""\\\\server.invalid\\share\\c""#];
        assert_eq!(reported, [refused, refused].concat());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_xml_includes_carry_flavor() {
        use crate::flavor::{FLAVOR_CLASSIC, FLAVOR_CLASSIC_ERA, FLAVOR_FOREVER, FLAVOR_RETAIL};
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_xml_includes");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Core")).unwrap();
        std::fs::create_dir_all(dir.join("Plugins")).unwrap();
        std::fs::create_dir_all(dir.join("Shared")).unwrap();

        // The retail TOC and the Classic ones each list their own XML; both
        // include the plugins' XML.
        std::fs::write(dir.join("MyAddon.toc"), "## Interface: 120001\nInit.lua\nmodules.xml\n").unwrap();
        std::fs::write(dir.join("MyAddon_Vanilla.toc"), "## Interface: 11508\nmodules_Classic.xml\n").unwrap();
        std::fs::write(dir.join("MyAddon_Mists.toc"), "## Interface: 50503\nmodules_Classic.xml\n").unwrap();
        std::fs::write(dir.join("modules.xml"), r#"<Ui>
<!--@do-not-package@-->
<Include file="Core\modules.xml"/>
<Include file="Plugins\modules.xml"/>
<!--@end-do-not-package@-->
<!-- <Script file="Commented.lua"/> -->
</Ui>"#).unwrap();
        std::fs::write(dir.join("modules_Classic.xml"), r#"<Ui>
<Include file="Core\modules_Classic.xml"/>
<Include file="Plugins\modules.xml"/>
</Ui>"#).unwrap();
        std::fs::write(dir.join("Core/modules.xml"), r#"<Ui><Script file="Prototype.lua"/><Script file="Core.lua"/></Ui>"#).unwrap();
        std::fs::write(dir.join("Core/modules_Classic.xml"), r#"<Ui><Script file="Prototype_Classic.lua"/><Script file="Core.lua"/></Ui>"#).unwrap();
        // A `..` path, a `<Script>` with an element body, and an include cycle.
        std::fs::write(dir.join("Plugins/modules.xml"), r#"<Ui>
<Script file="Bars.lua"></Script>
<Include file="..\Shared\shared.xml"/>
</Ui>"#).unwrap();
        std::fs::write(dir.join("Shared/shared.xml"), r#"<Ui><Script file="Util.lua"/><Include file="..\Plugins\modules.xml"/></Ui>"#).unwrap();

        let result = parse_toc_files(&dir);
        let flavor = |p: &str| result.file_flavors.get(&dir.join(p)).copied();
        let classic = FLAVOR_CLASSIC | FLAVOR_CLASSIC_ERA;
        // The unsuffixed TOC loads on the retail client: Retail and Forever.
        let mainline = FLAVOR_RETAIL | FLAVOR_FOREVER;
        assert_eq!(flavor("Init.lua"), Some(mainline), "listed by the retail TOC");
        assert_eq!(flavor("Core/Prototype.lua"), Some(mainline), "through the retail XML");
        assert_eq!(flavor("Core/Prototype_Classic.lua"), Some(classic), "through the Classic XML");
        // Loaded by every TOC (through both XMLs): no restriction, so no entry.
        assert_eq!(flavor("Core/Core.lua"), None);
        assert_eq!(flavor("Plugins/Bars.lua"), None);
        assert_eq!(flavor("Shared/Util.lua"), None);
        assert_eq!(flavor("Commented.lua"), None, "a commented-out element loads nothing");

        let mut configs = ProjectConfigs::default();
        configs.try_load_toc(&dir);
        assert_eq!(configs.flavors_for(&dir.join("Core/Prototype_Classic.lua")), classic);
        assert_eq!(configs.addon_flavors_for(&dir.join("Core/Prototype.lua")), FLAVOR_RETAIL);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_xml_loaded_files() {
        let files = crate::xml_scan::xml_loaded_files(r#"<Ui xmlns="http://www.blizzard.com/wow/ui/">
<Script file="A.lua"/>
<Include file=" Sub\b.xml "/>
<Script>print("inline")</Script>
<Frame name="F"><Scripts><OnLoad>self:Hide()</OnLoad></Scripts></Frame>
<!-- <Include file="Off.xml"/> -->
</Ui>"#);
        assert_eq!(files, ["A.lua", "Sub\\b.xml"]);
    }

    #[test]
    fn test_toc_separate_addons_with_suffix() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_separate");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // "MyAddon" and "MyAddon_Options" are separate addon base names
        std::fs::write(dir.join("MyAddon.toc"), "Core.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "Retail.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Options.toc"), "Options.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Options_Mainline.toc"), "OptionsRetail.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        // MyAddon base → remaining after Mainline = classic + classic_era
        assert_eq!(*result.file_flavors.get(&dir.join("Core.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA);
        // MyAddon_Mainline → retail + forever
        assert_eq!(*result.file_flavors.get(&dir.join("Retail.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);
        // MyAddon_Options base → remaining after Options_Mainline = classic + classic_era
        assert_eq!(*result.file_flavors.get(&dir.join("Options.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA);
        // MyAddon_Options_Mainline → retail + forever
        assert_eq!(*result.file_flavors.get(&dir.join("OptionsRetail.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_flavors_intersect_with_project_config() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_intersect");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Project config declares classic_era only
        std::fs::write(dir.join(".wowluarc.json"), r#"{"flavors": ["classic_era"]}"#).unwrap();
        // Mainline TOC lists a retail file
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "RetailFile.lua\n").unwrap();
        // Base TOC lists a shared file
        std::fs::write(dir.join("MyAddon.toc"), "SharedFile.lua\n").unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);
        configs.try_load_toc(&dir);

        // RetailFile: project(classic_era) & toc(retail) = 0 → empty intersection
        assert_eq!(configs.flavors_for(&dir.join("RetailFile.lua")), 0);
        // SharedFile: project(classic_era) & toc(classic|classic_era) = classic_era
        assert_eq!(configs.flavors_for(&dir.join("SharedFile.lua")),
                   crate::flavor::FLAVOR_CLASSIC_ERA);
        // File not in any TOC: uses project flavors only
        assert_eq!(configs.flavors_for(&dir.join("Unknown.lua")),
                   crate::flavor::FLAVOR_CLASSIC_ERA);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_flavors_without_project_config() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_no_project");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // No .wowluarc.json — TOC flavors stand alone
        std::fs::write(dir.join("MyAddon_Mainline.toc"), "RetailFile.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Vanilla.toc"), "VanillaFile.lua\n").unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load(&dir);
        configs.try_load_toc(&dir);

        assert_eq!(configs.flavors_for(&dir.join("RetailFile.lua")),
                   crate::flavor::FLAVOR_RETAIL);
        assert_eq!(configs.flavors_for(&dir.join("VanillaFile.lua")),
                   crate::flavor::FLAVOR_CLASSIC_ERA);
        // File not in any TOC: no project flavors, no TOC → 0 (disabled)
        assert_eq!(configs.flavors_for(&dir.join("Unknown.lua")), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_file_line_directives() {
        let parse = parse_file_line_directives;
        // No game-type condition: the line loads on every flavor.
        assert_eq!(parse("Normal.lua"), ("Normal.lua".to_string(), crate::flavor::FLAVOR_ALL));
        // Prefix form (directive before the path)
        assert_eq!(parse("[AllowLoadGameType mainline] Retail.lua"),
                   ("Retail.lua".to_string(), crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER));
        assert_eq!(parse("[AllowLoadGameType standard] Standard.lua"),
                   ("Standard.lua".to_string(), crate::flavor::FLAVOR_RETAIL));
        assert_eq!(parse("Forever.lua [AllowLoadGameType camelot]"),
                   ("Forever.lua".to_string(), crate::flavor::FLAVOR_FOREVER));
        assert_eq!(parse("[AllowLoadGameType vanilla, cata] Mixed.lua"),
                   ("Mixed.lua".to_string(), crate::flavor::FLAVOR_CLASSIC_ERA | crate::flavor::FLAVOR_CLASSIC));
        // Suffix form (the wiki-documented syntax: path first, directive after)
        assert_eq!(parse("Display/AuraIconRetail.lua [AllowLoadGameType mainline]"),
                   ("Display/AuraIconRetail.lua".to_string(), crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER));
        assert_eq!(parse("Display/AuraIconClassic.lua [AllowLoadGameType classic]"),
                   ("Display/AuraIconClassic.lua".to_string(),
                    crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA));
        assert_eq!(parse("VanillaOrTBC.lua [AllowLoadGameType vanilla, tbc]"),
                   ("VanillaOrTBC.lua".to_string(),
                    crate::flavor::FLAVOR_CLASSIC_ERA | crate::flavor::FLAVOR_CLASSIC));
        // Suffix directive with a [Family] path variable preserved for expansion
        assert_eq!(parse("Locale/[Family].lua [AllowLoadGameType mainline]"),
                   ("Locale/[Family].lua".to_string(), crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER));

        // `ExcludeLoadGameType` is the inverse: everything but the listed types.
        // Blizzard's own TOCs separate these with spaces rather than commas.
        // `vanilla tbc wrath` still loads on Cata and Mists, so Classic survives.
        assert_eq!(parse("TableBuilder.lua [ExcludeLoadGameType vanilla tbc wrath]"),
                   ("TableBuilder.lua".to_string(),
                    crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_FOREVER));
        // Excluding one of the game types sharing the Classic bit changes nothing.
        assert_eq!(parse("PetCollection.lua [ExcludeLoadGameType mists]"),
                   ("PetCollection.lua".to_string(), crate::flavor::FLAVOR_ALL));
        assert_eq!(parse("[ExcludeLoadGameType mainline] NoRetail.lua"),
                   ("NoRetail.lua".to_string(),
                    crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA));
        // Both conditions on one line: the exclusion is applied to the allow-list.
        assert_eq!(parse("Both.lua [AllowLoadGameType classic] [ExcludeLoadGameType vanilla]"),
                   ("Both.lua".to_string(), crate::flavor::FLAVOR_CLASSIC));
        // Two exclusions on one line resolve together, not as separate masks.
        assert_eq!(parse("Split.lua [ExcludeLoadGameType vanilla tbc] [ExcludeLoadGameType wrath cata mists]"),
                   ("Split.lua".to_string(), crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER));
        // Blizzard's shape for a file Forever replaces with its own copy.
        assert_eq!(parse("[Family]\\Constants.lua [ExcludeLoadGameType camelot]"),
                   ("[Family]\\Constants.lua".to_string(),
                    crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA));

        // Non-flavor conditions are stripped but don't restrict the flavor mask,
        // in either position.
        assert_eq!(parse("Strings.lua [AllowLoadTextLocale enUS, frFR]"),
                   ("Strings.lua".to_string(), crate::flavor::FLAVOR_ALL));
        assert_eq!(parse("[AllowLoad ingame] InGameOnly.lua"),
                   ("InGameOnly.lua".to_string(), crate::flavor::FLAVOR_ALL));
        // Path variables (Family/Game/TextLocale) are kept in the path.
        assert_eq!(parse("[Game]Data.lua"), ("[Game]Data.lua".to_string(), crate::flavor::FLAVOR_ALL));
        assert_eq!(parse("Localization/[TextLocale].lua"),
                   ("Localization/[TextLocale].lua".to_string(), crate::flavor::FLAVOR_ALL));
        // A flavor condition combined with a locale condition on one line: the
        // path is recovered and only the game-type mask is applied.
        assert_eq!(parse("Core.lua [AllowLoadGameType mainline] [AllowLoadTextLocale enUS]"),
                   ("Core.lua".to_string(), crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER));
    }

    #[test]
    fn test_toc_comments_and_blank_lines_skipped() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_comments");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("MyAddon_Mainline.toc"), "\
## Interface: 110002
## Title: MyAddon

# This is a comment
Real.lua

# Another comment
").unwrap();

        let result = parse_toc_files(&dir);
        assert_eq!(result.file_flavors.len(), 1);
        assert!(result.file_flavors.contains_key(&dir.join("Real.lua")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_game_variable_expansion() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_game_var");
        let _ = std::fs::remove_dir_all(&dir);
        let compat = dir.join("Compat");
        std::fs::create_dir_all(compat.join("Standard")).unwrap();
        std::fs::create_dir_all(compat.join("Vanilla")).unwrap();
        std::fs::create_dir_all(compat.join("Cata")).unwrap();

        // Create the actual Lua files that the expansion will resolve to
        std::fs::write(compat.join("Standard/Init.lua"), "").unwrap();
        std::fs::write(compat.join("Vanilla/Init.lua"), "").unwrap();
        std::fs::write(compat.join("Cata/Init.lua"), "").unwrap();

        // Base TOC uses [Game] variable
        std::fs::write(dir.join("MyAddon.toc"), "Compat/[Game]/Init.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        assert_eq!(*result.file_flavors.get(&compat.join("Standard/Init.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL);
        assert_eq!(*result.file_flavors.get(&compat.join("Vanilla/Init.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC_ERA);
        assert_eq!(*result.file_flavors.get(&compat.join("Cata/Init.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_family_variable_expansion() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_family_var");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Mainline")).unwrap();
        std::fs::create_dir_all(dir.join("Classic")).unwrap();

        std::fs::write(dir.join("Mainline/Compat.lua"), "").unwrap();
        std::fs::write(dir.join("Classic/Compat.lua"), "").unwrap();

        std::fs::write(dir.join("MyAddon.toc"), "[Family]/Compat.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        // Forever's `[Family]` is `Mainline`.
        assert_eq!(*result.file_flavors.get(&dir.join("Mainline/Compat.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER);
        assert_eq!(*result.file_flavors.get(&dir.join("Classic/Compat.lua")).unwrap(),
                   crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_toc_game_variable_missing_files_skipped() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_toc_game_missing");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Standard")).unwrap();

        // Only Standard exists on disk — Vanilla/Cata don't
        std::fs::write(dir.join("Standard/Init.lua"), "").unwrap();

        std::fs::write(dir.join("MyAddon.toc"), "[Game]/Init.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        // Only Standard expansion is included
        assert_eq!(result.file_flavors.len(), 1);
        assert_eq!(*result.file_flavors.get(&dir.join("Standard/Init.lua")).unwrap(),
                   crate::flavor::FLAVOR_RETAIL);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_glob_match_star() {
        assert!(glob_match("SLASH_*", "SLASH_FOO"));
        assert!(glob_match("SLASH_*", "SLASH_"));
        assert!(!glob_match("SLASH_*", "NOTSLASH_FOO"));
        assert!(glob_match("*Mixin", "MyAddonMixin"));
        assert!(glob_match("*Mixin", "Mixin"));
        assert!(!glob_match("*Mixin", "MixinExtra"));
        assert!(glob_match("My*Mixin", "MyAddonMainMixin"));
        assert!(glob_match("My*Mixin", "MyMixin"));
        assert!(!glob_match("My*Mixin", "TheirMixin"));
    }

    #[test]
    fn test_glob_match_question() {
        assert!(glob_match("Addon?DB", "AddonXDB"));
        assert!(!glob_match("Addon?DB", "AddonDB"));
        assert!(!glob_match("Addon?DB", "AddonXYDB"));
    }

    #[test]
    fn test_glob_match_combined() {
        assert!(glob_match("*", "anything"));
        assert!(glob_match("*", ""));
        assert!(glob_match("?", "x"));
        assert!(!glob_match("?", ""));
        assert!(!glob_match("?", "xy"));
        assert!(glob_match("a*b*c", "abc"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
    }

    #[test]
    fn test_path_glob_match_star() {
        assert!(path_glob_match("External/*.lua", "External/foo.lua"));
        assert!(!path_glob_match("External/*.lua", "External/sub/foo.lua"));
        assert!(!path_glob_match("External/*.lua", "Other/foo.lua"));
    }

    #[test]
    fn test_path_glob_match_double_star() {
        assert!(path_glob_match("Libs/**/*.lua", "Libs/foo.lua"));
        assert!(path_glob_match("Libs/**/*.lua", "Libs/bar/baz.lua"));
        assert!(path_glob_match("Libs/**/*.lua", "Libs/a/b/c.lua"));
        assert!(!path_glob_match("Libs/**/*.lua", "Other/foo.lua"));
    }

    #[test]
    fn test_path_glob_match_double_star_prefix() {
        assert!(path_glob_match("**/*.lua", "foo.lua"));
        assert!(path_glob_match("**/*.lua", "a/b/foo.lua"));
        assert!(!path_glob_match("**/*.lua", "foo.txt"));
    }

    #[test]
    fn test_ignore_glob_patterns() {
        let config = config_with_ignore(&["External/*.lua", "Libs/**/*.lua"]);
        assert!(config.is_ignored(Path::new("External/foo.lua")));
        assert!(!config.is_ignored(Path::new("External/sub/foo.lua")));
        assert!(config.is_ignored(Path::new("Libs/foo.lua")));
        assert!(config.is_ignored(Path::new("Libs/bar/baz.lua")));
        assert!(!config.is_ignored(Path::new("src/main.lua")));
    }

    #[test]
    fn test_ignore_normalizes_backslashes() {
        // On Windows, Path::to_string_lossy() produces backslashes.
        // Construct a raw string with backslashes to simulate this.
        let config = config_with_ignore(&["Libs/**/*.lua", "External/"]);
        // Glob pattern with backslash path
        assert!(config.is_ignored(Path::new("Libs\\foo.lua")));
        assert!(config.is_ignored(Path::new("Libs\\bar\\baz.lua")));
        // Prefix pattern with backslash path
        assert!(config.is_ignored(Path::new("External\\foo.lua")));
    }

    #[test]
    fn test_allowed_globals_with_patterns() {
        let mut ag = AllowedGlobals::default();
        ag.extend_from_strings(vec![
            "ExactName".to_string(),
            "Prefix*".to_string(),
            "?Single".to_string(),
        ]);
        assert!(ag.contains("ExactName"));
        assert!(ag.contains("PrefixFoo"));
        assert!(ag.contains("Prefix"));
        assert!(ag.contains("XSingle"));
        assert!(!ag.contains("NotMatched"));
        assert!(!ag.contains("Single")); // ? requires exactly one char
    }

    #[test]
    fn test_globals_config_with_patterns() {
        let dir = std::env::temp_dir().join("wowlua_ls_test_glob_globals");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{
            "globals": {
                "read": ["ExactRead", "Patterned*Read"],
                "write": ["ExactWrite", "Addon?DB"]
            }
        }"#).unwrap();

        let config = load(&dir);
        assert!(config.allowed_read_globals.contains("ExactRead"));
        assert!(config.allowed_read_globals.contains("PatternedFooRead"));
        assert!(config.allowed_read_globals.contains("PatternedRead"));
        assert!(!config.allowed_read_globals.contains("PatternedFooWrite"));
        assert!(config.allowed_write_globals.contains("ExactWrite"));
        assert!(config.allowed_write_globals.contains("AddonXDB"));
        assert!(!config.allowed_write_globals.contains("AddonDB"));
        assert!(!config.allowed_write_globals.contains("AddonXYDB"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fresh directory for a test's files.
    fn fresh_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wowlua_ls_test_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `text` as UTF-16LE with its byte order mark, as Windows PowerShell writes it.
    fn utf16le(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        bytes
    }

    /// A TOC is read as the game reads it: a header on the first line, past a byte
    /// order mark, counts, and a byte that isn't UTF-8 (a Latin-1 `é`) doesn't cost
    /// the file.
    #[test]
    fn toc_is_read_past_a_bom_and_bytes_that_are_not_utf8() {
        let dir = fresh_dir("toc_encodings");
        std::fs::write(dir.join("MyAddon.toc"), b"\xEF\xBB\xBF## Interface: 11503\n## Title: Caf\xE9\n## SavedVariables: MyAddonDB\nShared.lua\n").unwrap();
        std::fs::write(dir.join("MyAddon_Mainline.toc"), b"\xEF\xBB\xBF## SavedVariablesPerCharacter: CharDB\n## Author: Jos\xE9\nRetail.lua\n").unwrap();

        let result = parse_toc_files(&dir);
        assert_eq!(result.saved_variables, HashSet::from_iter(["MyAddonDB".to_string(), "CharDB".to_string()]));
        assert_ne!(result.interface_flavor & crate::flavor::FLAVOR_CLASSIC_ERA, 0, "the first line's `## Interface:`");
        assert_eq!(result.file_flavors.get(&dir.join("Retail.lua")), Some(&(crate::flavor::FLAVOR_RETAIL | crate::flavor::FLAVOR_FOREVER)));
        assert_eq!(result.file_flavors.get(&dir.join("Shared.lua")), Some(&(crate::flavor::FLAVOR_CLASSIC | crate::flavor::FLAVOR_CLASSIC_ERA)));
        assert!(result.unreadable.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A UTF-16 TOC isn't read as UTF-8 garbage: it is reported, with why.
    #[test]
    fn utf16_toc_is_reported_unreadable() {
        let dir = fresh_dir("toc_utf16");
        std::fs::write(dir.join("MyAddon.toc"), utf16le("## SavedVariables: MyAddonDB\nFile.lua\n")).unwrap();
        std::fs::write(dir.join("Other.toc"), "## SavedVariables: OtherDB\n").unwrap();

        let mut configs = ProjectConfigs::default();
        configs.try_load_toc(&dir);
        assert_eq!(configs.unreadable_files(), [crate::syntax::UnreadableFile {
            path: dir.join("MyAddon.toc"),
            reason: "it is saved as UTF-16; save it as UTF-8".to_string(),
        }]);
        assert!(configs.toc_saved_variables.contains("OtherDB"));
        assert!(!configs.toc_saved_variables.contains("MyAddonDB"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A config with a byte order mark, in UTF-16, or with a byte that isn't UTF-8
    /// is read; one that can't be read is reported.
    #[test]
    fn config_is_read_in_any_encoding_and_reported_when_it_cannot_be() {
        let root = fresh_dir("config_encodings");
        let cases: [(&str, Vec<u8>, &str); 3] = [
            ("bom", b"\xEF\xBB\xBF{\"ignore\": [\"Vendor/\"]}".to_vec(), "Vendor/"),
            ("utf16", utf16le("{\"ignore\": [\"Vendor/\"]}"), "Vendor/"),
            ("latin1", b"{\"ignore\": [\"Vend\xE9r/\"]}".to_vec(), "Vend\u{FFFD}r/"),
        ];
        let mut configs = ProjectConfigs::default();
        for (name, bytes, ignored) in &cases {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".wowluarc.json"), bytes).unwrap();
            assert!(configs.try_load(&dir), "{name}");
            assert_eq!(load(&dir).ignore, [ignored.to_string()], "{name}");
        }
        assert!(configs.unreadable_files().is_empty());

        // No config is nothing to report; one that can't be read (here, a directory)
        // is.
        let none = root.join("none");
        std::fs::create_dir_all(&none).unwrap();
        assert!(!configs.try_load(&none));
        assert!(configs.unreadable_files().is_empty());
        let unreadable = root.join("unreadable");
        std::fs::create_dir_all(unreadable.join(".wowluarc.json")).unwrap();
        assert!(!configs.try_load(&unreadable));
        let [reported] = configs.unreadable_files() else { panic!("one unreadable config") };
        assert_eq!(reported.path, unreadable.join(".wowluarc.json"));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Every key the JSON Schema documents (`editors/vscode/wowluarc.schema.json`,
    /// which editors validate configs against) loads without an unknown-setting
    /// warning, the deprecated snake_case spellings too, each in place of its
    /// camelCase one. (Not the reverse: a key added to `RawConfig` must be added
    /// to the schema by hand.)
    #[test]
    fn test_schema_keys_are_known_settings() {
        /// A value for `node` setting each key it documents: the deprecated
        /// spellings when `legacy`, else the current ones.
        fn sample(node: &serde_json::Value, defs: &serde_json::Value, legacy: bool) -> serde_json::Value {
            let node = match node.get("$ref").and_then(|r| r.as_str()) {
                Some(reference) => &defs[reference.rsplit('/').next().unwrap()],
                None => node,
            };
            if let Some(properties) = node.get("properties").and_then(|p| p.as_object()) {
                let deprecated = |value: &serde_json::Value| value.get("deprecated").and_then(|d| d.as_bool()) == Some(true);
                let camel = |key: &str| key.split('_').enumerate()
                    .map(|(i, word)| if i == 0 { word.to_string() } else { word[..1].to_uppercase() + &word[1..] })
                    .collect::<String>();
                let replaced = |key: &str| properties.iter().any(|(other, value)| deprecated(value) && camel(other) == key);
                return serde_json::Value::Object(properties.iter()
                    .filter(|(key, value)| if deprecated(value) { legacy } else { !(legacy && replaced(key)) })
                    .map(|(key, value)| (key.clone(), sample(value, defs, legacy)))
                    .collect());
            }
            match node.get("type").and_then(|t| t.as_str()) {
                Some("boolean") => serde_json::Value::Bool(true),
                Some("array") => serde_json::json!([]),
                Some("object") => serde_json::json!({}),
                _ => serde_json::json!("x"),
            }
        }
        let schema_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../editors/vscode/wowluarc.schema.json");
        let schema: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(schema_path).unwrap()).unwrap();
        let current = sample(&schema, &schema["$defs"], false);
        assert!(current.get("$schema").is_some() && current["hint"].get("parameterNames").is_some(), "{current}");
        let legacy = sample(&schema, &schema["$defs"], true);
        assert!(legacy.get("addon_root").is_some() && legacy.get("addonRoot").is_none(), "{legacy}");

        let dir = std::env::temp_dir().join(format!("wowlua_schema_keys_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for config in [current, legacy] {
            std::fs::write(dir.join(".wowluarc.json"), serde_json::to_string_pretty(&config).unwrap()).unwrap();
            let loaded = load_config_file(&dir).unwrap().unwrap();
            assert!(loaded.report.failure.is_none(), "{:?} in {config}", loaded.report.failure);
            assert_eq!(loaded.report.warnings(&[]), Vec::new(), "{config}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder whose config fails to load keeps the config it had before the
    /// reload, else has none (its files follow the config above it, or the
    /// defaults), and its report says which.
    #[test]
    fn test_failed_load_keeps_previous_config() {
        let root = std::env::temp_dir().join(format!("wowlua_failed_load_{}", std::process::id()));
        let sub = root.join("Sub");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join(".wowluarc.json"), r#"{ "ignore": ["Sub/Gen/"] }"#).unwrap();
        std::fs::write(sub.join(".wowluarc.json"), r#"{ "ignore": ["Old/"] }"#).unwrap();
        let load = |before: Option<&ProjectConfigs>| {
            let mut configs = ProjectConfigs::default();
            if let Some(before) = before {
                configs.keep_previous(before);
            }
            configs.try_load(&root);
            configs.try_load(&sub);
            configs
        };
        let in_effect = |configs: &ProjectConfigs| {
            configs.reports().iter().find(|r| r.path == sub.join(".wowluarc.json")).unwrap().failure.as_ref().map(|f| f.in_effect.clone())
        };
        let good = load(None);
        assert_eq!(in_effect(&good), None);

        std::fs::write(sub.join(".wowluarc.json"), r#"{ "ignore": ["New/"], }"#).unwrap();
        let kept = load(Some(&good));
        assert_eq!(in_effect(&kept), Some(InEffect::Previous));
        assert!(kept.is_ignored(&sub.join("Old/a.lua")));
        assert!(!kept.is_ignored(&sub.join("Gen/a.lua")));
        // Kept again by the reload after that.
        let kept_again = load(Some(&kept));
        assert!(kept_again.is_ignored(&sub.join("Old/a.lua")));

        let fresh = load(None);
        assert_eq!(in_effect(&fresh), Some(InEffect::Parent(root.clone())));
        assert!(!fresh.is_ignored(&sub.join("Old/a.lua")));
        assert!(fresh.is_ignored(&sub.join("Gen/a.lua")), "the config above applies");

        std::fs::write(root.join(".wowluarc.json"), "nope").unwrap();
        assert_eq!(in_effect(&load(None)), Some(InEffect::Defaults));
        let _ = std::fs::remove_dir_all(&root);
    }
}
