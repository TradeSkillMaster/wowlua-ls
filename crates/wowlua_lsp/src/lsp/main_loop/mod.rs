
pub(super) use std::collections::BTreeMap;
use crate::collections::{HashMap, HashSet};
use crate::syntax::UnreadableFile;
pub(super) use std::error::Error;
pub(super) use std::path::{Path, PathBuf};
pub(super) use std::str::FromStr;
pub(super) use std::sync::atomic::{AtomicU64, Ordering};
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use std::time::{Duration, Instant};
pub(super) use lsp_types::{
    notification, request, ClientCapabilities, GotoDefinitionResponse, InitializeParams,
    Hover, HoverContents, Location, LocationLink, MarkupContent, MarkupKind, NumberOrString, Position,
    ProgressParams, Range, ServerCapabilities, SignatureHelp, SignatureInformation,
    ParameterInformation, ParameterLabel, WorkDoneProgress, WorkDoneProgressBegin,
    WorkDoneProgressEnd, WorkDoneProgressReport,
    CodeAction, CodeActionKind, CodeActionOptions, CodeActionOrCommand,
    CodeActionProviderCapability,
    DocumentHighlight, DocumentHighlightKind,
    DocumentSymbol, DocumentSymbolResponse, SymbolTag,
    FoldingRange, FoldingRangeProviderCapability,
    SelectionRangeProviderCapability,
    LinkedEditingRangeServerCapabilities, LinkedEditingRanges,
    SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokens,
    SemanticTokensFullOptions, SemanticTokensLegend, SemanticTokensOptions,
    SemanticTokensRangeResult, SemanticTokensResult, SemanticTokensServerCapabilities,
    CallHierarchyItem, CallHierarchyIncomingCall, CallHierarchyOutgoingCall,
    CallHierarchyServerCapability, SymbolInformation, SymbolKind, WorkspaceSymbolResponse,
    CodeLens, Command, TypeHierarchyItem,
    DiagnosticOptions, DiagnosticServerCapabilities,
    DocumentOnTypeFormattingOptions,
    DocumentDiagnosticReport, DocumentDiagnosticReportResult, FullDocumentDiagnosticReport,
    RelatedFullDocumentDiagnosticReport,
    WorkspaceDiagnosticReport, WorkspaceDiagnosticReportResult,
    WorkspaceDocumentDiagnosticReport, WorkspaceFullDocumentDiagnosticReport,
};
pub(super) use lsp_types::{PositionEncodingKind, TextDocumentSyncCapability, TextDocumentSyncKind};

pub(super) use lsp_server::{Connection, ExtractError, Message, Notification, Request, RequestId, Response};

pub(super) use crate::annotations::{AnnotationType, ExternalGlobal, ExternalGlobalKind, ClassDecl, AliasDecl, EventDecl, ScanResult, DiagnosticSuppression, TypedSelfField, scan_all_annotations, scan_diagnostic_directives, scan_built_name_calls, DefclassContext, BuiltNameContext, scan_defclass_calls_with_context, scan_built_name_calls_with_context, StubScanIndex, ScanDecls, ClassView};
pub(super) use crate::annotations::scan_index::StubClass;
pub(super) use crate::types::{DefinitionResult, DocumentSymbolKind, InlayHintConfig, InlayHintKindTag, SymbolIdentifier, SymbolIndex, ValueType};
pub(super) use crate::pre_globals::PreResolvedGlobals;
pub(super) use crate::analysis::{Analysis, AnalysisConfig, AnalysisResult};
pub(super) use crate::analysis::queries::{HighlightKind, ReferenceTarget};
pub(super) use crate::analysis::queries::{CallSnippets, Snippets};
pub(super) use crate::analysis::semantic_tokens::{
    RawSemanticToken, SEMANTIC_TOKEN_MODIFIERS, SEMANTIC_TOKEN_TYPES,
};
pub(super) use crate::ast::{AstNode, BinaryExpression};
pub(super) use crate::syntax::tree::{NodeId, SyntaxTree};
pub(super) use crate::syntax::SyntaxKind;
pub(super) use crate::lsp::diagnostics;
pub(super) use crate::lsp::uri::{abs_path_to_uri, uri_file_name, uri_to_abs_path};

mod code_actions;
mod config_problems;
mod conversions;
mod crossfile;
mod diagnostics_handlers;
mod file_watcher;
mod handlers;
mod hierarchy;
mod isolation;
mod locations;
mod memory;
mod rebuild;
mod refactor;
mod scan;
mod selection_thread;
mod semantic_token_encoding;
mod state;
mod stub_loading;
mod unreadable;
mod watchdog;

use config_problems::*;
use conversions::*;
use crossfile::*;
use diagnostics_handlers::*;
use handlers::*;
use hierarchy::*;
use isolation::{contain, display_path, Task};
use locations::*;
use rebuild::*;
use refactor::*;
use scan::*;
use semantic_token_encoding::*;
use state::*;
use stub_loading::*;

pub use scan::{scan_workspace, scan_workspace_with_stubs, scan_paths_with_overrides};
pub use stub_loading::{load_precomputed_stubs, load_precomputed_stubs_or_exit, stub_materialize_dir, StubLoadError};
pub use hierarchy::{search_workspace_symbols};
pub use memory::{set_allocator_hooks, AllocatorHooks};
pub use code_actions::{compute_quick_fixes, compute_code_actions, make_generate_annotation_stubs_source_action, ConfigEditContext};

/// Whether the negotiated position encoding is UTF-8 (byte offsets).
/// Set once during initialization; defaults to false (UTF-16) if not set.
static USE_UTF8_POSITIONS: OnceLock<bool> = OnceLock::new();
static FOLDING_LINE_FOLDING_ONLY: OnceLock<bool> = OnceLock::new();
static FOLDING_COLLAPSED_TEXT: OnceLock<bool> = OnceLock::new();

pub fn use_utf8() -> bool {
    *USE_UTF8_POSITIONS.get().unwrap_or(&false)
}

/// Whether the client only folds whole lines and ignores folding-range
/// start/end character (VS Code sets this). False ⇒ a character-precise client
/// such as JetBrains, which can fold a block's closer inline.
pub fn folding_line_only() -> bool {
    *FOLDING_LINE_FOLDING_ONLY.get().unwrap_or(&false)
}

/// Whether the client supports a custom `collapsedText` placeholder on folding
/// ranges (VS Code does), letting a line-folding client surface the closer.
pub fn folding_collapsed_text() -> bool {
    *FOLDING_COLLAPSED_TEXT.get().unwrap_or(&false)
}

/// Maps stale analysis byte offsets (relative to `Document::text`) into
/// `pending_text` coordinates so inlay hints stay stable during edits.
#[derive(Clone, Debug, PartialEq)]
enum PendingEditMap {
    /// Single contiguous edit: content before `start` and from `old_end` onward
    /// is identical (modulo a byte shift of `delta`).  Hints in `[start, old_end)`
    /// fall inside the replaced region and are dropped.
    Single { start: usize, old_end: usize, delta: isize },
    /// Multiple or compounded edits: only content before `safe_prefix` is known
    /// to be identical; everything else is dropped.
    Prefix(usize),
}

/// Holds a parsed document and its cached analysis.
struct Document {
    /// The text that `tree` and `analysis` were built from.
    /// Always consistent with `tree`/`analysis` — never updated without re-parsing.
    text: String,
    /// New text from `didChange` that hasn't been analyzed yet.
    /// Consumed by Phase 2 (interactive requests) or Phase 4 (debounced reanalysis).
    pending_text: Option<String>,
    tree: Option<SyntaxTree>,
    analysis: Option<AnalysisResult>,
    /// Parsed TOC document (for `.toc` files only).
    toc: Option<crate::toc::TocDocument>,
    /// Cached plugin diagnostics from the last analysis cycle, served by pull handlers.
    plugin_diags: Vec<diagnostics::PluginDiag>,
    /// True if the text has changed since the last full analysis cycle (Phase 4).
    dirty: bool,
    /// Workspace generation that `analysis` was built against. When this is less
    /// than `WorkspaceState::ws_generation`, the analysis is stale and must be
    /// rebuilt even if no new text arrived for this document.
    ws_generation: u64,
    /// Line adjustment from pending edits: (min_edit_line, max_edit_line, net_line_delta).
    /// Used to shift stale diagnostic positions when serving from cached analysis.
    /// Diagnostics inside the edit zone (min..=max) are dropped because the shift
    /// model can't determine their correct position; diagnostics below max are
    /// shifted by net_line_delta.
    pending_line_delta: Option<(u32, u32, i32)>,
    /// Byte-level edit mapping for translating stale inlay hint positions into
    /// `pending_text` coordinates.  See [`PendingEditMap`].
    pending_edit_map: Option<PendingEditMap>,
    /// Last-published diagnostics for this document, cached to avoid
    /// recomputing all ~40 diagnostic passes on every `didChange` push or
    /// `textDocument/diagnostic` pull request.  Populated by Phase 4 pushes,
    /// didOpen pushes, and the pull handler; used by didChange line-shifting
    /// for push-only clients.
    cached_diagnostics: Option<Vec<lsp_types::Diagnostic>>,
    /// Sequence number stamped on each stub/meta didOpen so background analysis
    /// results can be matched to the correct open generation. Zero for non-stub
    /// documents.
    stub_open_seq: u64,
    /// Set when a caught panic cost the document its analysis (`isolation.rs`).
    failure: Option<Failure>,
    /// A Lua document the project's `ignore` patterns exclude: not analyzed, but
    /// following edits (its text in `text`, and in `document_overrides` like any
    /// open Lua file's), so a config change that un-ignores it analyzes the text
    /// the editor shows (`reanalyze_open_documents`).
    ignored: bool,
}

/// What a caught panic cost a document, which has no tree or analysis since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    /// Analyzing `text` panicked. Edits still apply, and the next one analyzes it
    /// again.
    Analysis,
    /// Applying an edit panicked, so `text` may not be what the editor shows:
    /// edits are ignored until the editor opens the document again.
    Edit,
}

impl Document {
    /// A Lua document holding `text` whose analysis panicked ([`Failure::Analysis`]).
    fn failed(text: String, ws_generation: u64) -> Self {
        Document {
            text,
            pending_text: None,
            tree: None,
            analysis: None,
            toc: None,
            plugin_diags: Vec::new(),
            dirty: false,
            ws_generation,
            pending_line_delta: None,
            pending_edit_map: None,
            cached_diagnostics: None,
            stub_open_seq: 0,
            failure: Some(Failure::Analysis),
            ignored: false,
        }
    }

    /// A Lua document holding `text` that the project ignores ([`Self::ignored`]).
    fn ignored_lua(text: String, ws_generation: u64) -> Self {
        Document { failure: None, ignored: true, ..Document::failed(text, ws_generation) }
    }

    /// Whether edits to the document are applied: a Lua document analyzed, waiting
    /// on its background analysis (`stub_open_seq`), ignored, or whose analysis
    /// panicked.
    fn follows_lua_edits(&self) -> bool {
        match self.failure {
            Some(Failure::Edit) => false,
            Some(Failure::Analysis) => true,
            None => self.analysis.is_some() || self.stub_open_seq != 0 || self.ignored,
        }
    }

    /// Whether `text` (with `pending_text`) is what the editor shows, which handlers
    /// that edit it from its text alone check: not after an edit to it couldn't be
    /// applied ([`Failure::Edit`]).
    fn has_editor_text(&self) -> bool {
        self.failure != Some(Failure::Edit)
    }

    /// Drop what the document was analyzed and edited into after an edit to it
    /// couldn't be applied ([`Failure::Edit`]): it answers nothing until the editor
    /// opens it again. `text` stays, as the last text the server knew, which
    /// closing it compares with the file on disk; nothing else reads it.
    fn lose_track(&mut self) {
        self.pending_text = None;
        self.tree = None;
        self.analysis = None;
        self.plugin_diags.clear();
        self.dirty = false;
        self.pending_line_delta = None;
        self.pending_edit_map = None;
        self.cached_diagnostics = None;
        self.toc = None;
        self.failure = Some(Failure::Edit);
        // Nor is it kept for a rescan to analyze if the config un-ignores it.
        self.ignored = false;
    }
}

/// Cached workspace diagnostics: (generation, vec of (uri_string, diagnostics)).
type CachedWsDiagnostics = (u64, Vec<(String, Vec<lsp_types::Diagnostic>)>);

/// Cross-file-only diagnostics keyed by URI string.
type CrossfileDiagnostics = HashMap<String, Vec<lsp_types::Diagnostic>>;

/// The cross-file `unused-function` check (`crossfile.rs`). Each file's references
/// are kept, by names an index rebuild doesn't change, until the file is analyzed
/// again — by a warm, or, for an open document, by its own re-analysis — so the
/// check reruns whenever any file's change, rather than only after a full warm.
#[derive(Default)]
struct CrossfileState {
    /// Every workspace file's references.
    references: crate::diagnostics::unused_function::WorkspaceReferences,
    /// A full warm recorded every file's references. Until one has, a function
    /// referenced only by files not recorded yet would be reported.
    complete: bool,
    /// Workspace files whose references aren't recorded because analyzing them
    /// panicked (`isolation.rs`). Until they are, the check doesn't run either.
    unknown: HashSet<PathBuf>,
    /// The scanned buffer and generation each open document's references were
    /// collected from. They follow the document's buffer, which can have changed
    /// since a warm read it.
    open_stamps: HashMap<PathBuf, (Arc<str>, u64)>,
    /// The references or the index changed since the check last ran.
    stale: bool,
    /// Each file's unused functions `cached_crossfile_diagnostics` shows.
    shown: HashMap<PathBuf, FileUnused>,
    /// Results are being converted into diagnostics on a background thread.
    in_flight: bool,
    /// Convert every file's results next time, not only the changed ones: a full
    /// warm follows a configuration change (a disabled code, a severity).
    reconvert_all: bool,
}

/// A file's unused functions, located in the text its latest scan read: the
/// editor buffer it was scanned from, else (`None`) the file on disk.
#[derive(Clone, Debug, Default)]
struct FileUnused {
    functions: Vec<crate::diagnostics::unused_function::UnusedWorkspaceFunction>,
    buffer: Option<Arc<str>>,
}

impl PartialEq for FileUnused {
    fn eq(&self, other: &Self) -> bool {
        self.functions == other.functions
            && match (&self.buffer, &other.buffer) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (a, b) => a.is_none() && b.is_none(),
            }
    }
}

/// The files a warm analyzes, as their latest scans read them: an open file from
/// the editor buffer it was last scanned from, any other from disk. Those scans
/// locate each file's own functions in that text (`own_functions`), which the
/// cross-file references of the file name by definition offset.
struct WarmFiles {
    paths: Vec<PathBuf>,
    buffers: HashMap<PathBuf, Arc<str>>,
    own_functions: HashMap<PathBuf, crate::diagnostics::unused_function::OwnFunctionKeys>,
}

/// The cross-file references a warm collected, from each file it analyzed.
struct WarmReferences {
    /// It analyzed every workspace file: one it lacks has left the workspace.
    full: bool,
    files: Vec<(PathBuf, crate::diagnostics::unused_function::FileReferences)>,
    /// The files whose analysis panicked: still in the workspace, they keep the
    /// references recorded for them before.
    kept: Vec<PathBuf>,
}

struct WorkspaceState {
    /// Primary workspace root (first of `roots`), used for URI↔path resolution
    /// and single-root config lookups. `None` only when there is no workspace
    /// folder.
    root: Option<PathBuf>,
    /// All workspace roots to scan (the union of `rootUri` and `workspaceFolders`,
    /// as `workspace/didChangeWorkspaceFolders` changes them since). A
    /// multi-folder workspace scans every entry so cross-file types resolve in
    /// each folder; the full-rescan path (`rescan_workspace_from_disk`) reuses this.
    roots: Vec<PathBuf>,
    // Shared via Arc so background warm workers can hold a cheap clone without
    // deep-copying the (potentially large) per-directory config map. Mutated only
    // during full scans (init / config reload) by building a fresh value and
    // swapping in a new Arc.
    configs: Arc<crate::config::ProjectConfigs>,
    /// What the workspace scans read of the built-in stub declarations, which
    /// aren't kept (see [`ScanDecls`]).
    stub_scan: StubScanIndex,
    /// Cached stubs-only PreResolvedGlobals, built once at startup.
    /// Used as the base for incremental workspace rebuilds.
    stub_pre_globals: Arc<PreResolvedGlobals>,
    ws_file_globals: HashMap<PathBuf, Vec<ExternalGlobal>>,
    ws_file_classes: HashMap<PathBuf, Vec<ClassDecl>>,
    ws_file_aliases: HashMap<PathBuf, Vec<AliasDecl>>,
    ws_file_defclasses: HashMap<PathBuf, Vec<ClassDecl>>,
    ws_file_events: HashMap<PathBuf, Vec<crate::annotations::EventDecl>>,
    /// Per-file callback registries + the string-array event-list constants they
    /// reference (`Receiver:GenerateCallbackEvents(...)`). Merged into
    /// `pre_globals.callback_registries` for completion + `unknown-callback-event`.
    ws_file_callback_registries: HashMap<PathBuf, Vec<crate::annotations::CallbackRegistryDecl>>,
    ws_file_string_consts: HashMap<PathBuf, Vec<crate::annotations::StringArrayConstDecl>>,
    /// Per-file typed + bare self-field scan results (self.field = expr in methods).
    ws_file_self_fields: HashMap<PathBuf, Vec<crate::annotations::TypedSelfField>>,
    /// Per-file funcall self-field globals (self.field = SomeCall() in methods).
    ws_file_self_field_globals: HashMap<PathBuf, Vec<ExternalGlobal>>,
    /// The editor buffer an open document's `ws_file_*` entries were scanned from:
    /// the text their positions are offsets into. A file absent here was scanned
    /// from disk.
    ws_file_scanned_buffers: HashMap<PathBuf, Arc<str>>,
    pre_globals: Arc<PreResolvedGlobals>,
    /// Open documents' current text (unsaved edits included), keyed by path.
    /// Outlives each rebuilt `pre_globals`, which shares it so cross-file
    /// harvests read open files from here instead of disk.
    document_overrides: Arc<std::sync::RwLock<HashMap<PathBuf, String>>>,
    /// Every workspace file's globals, rebuilt only when a file's exported globals
    /// actually change.
    cached_ws_globals: Vec<ExternalGlobal>,
    /// Every workspace file's classes, rebuilt like `cached_ws_globals`.
    cached_ws_classes: Vec<ClassDecl>,
    /// Cached: whether any globals have @defclass
    cached_needs_defclass: bool,
    /// Cached: whether any globals have @built-name
    cached_needs_built_name: bool,
    /// Cached defclass function names (method name portion only) for quick text checks.
    /// If a file's text doesn't contain any of these names, skip the expensive scan.
    cached_defclass_func_names: Vec<String>,
    /// Cached built-name function names for quick text checks.
    cached_built_name_func_names: Vec<String>,
    /// Cached `@generates-events` method spec map (leaf method name → spec), for the
    /// incremental callback-registry re-scan without rebuilding it from all globals.
    cached_generates_events_methods: HashMap<String, crate::annotations::GeneratesEventsSpec>,
    /// Per-file dynamic global prefix patterns detected from `_G["PREFIX"..k] = v`.
    ws_file_dynamic_prefixes: HashMap<PathBuf, Vec<String>>,
    /// Per-file class name associated with the addon namespace variable (from @class on select(2,...)).
    ws_file_addon_ns_class: HashMap<PathBuf, String>,
    /// Per-file class names where `setmetatable(ClassName, { __call = ... })` was detected.
    ws_file_callable_classes: HashMap<PathBuf, HashSet<String>>,
    /// Union of all per-file callable class names, rebuilt by `rebuild_caches`.
    cached_callable_classes: HashSet<String>,
    plugin_engine: Option<crate::plugins::PluginEngine>,
    /// Monotonically increasing counter bumped on every workspace rebuild, and
    /// when other files' view of a file changes without one. Used to invalidate
    /// `cached_ws_diagnostics`. Advance it only with `bump_generation`.
    ws_generation: u64,
    /// Cached diagnostics for unopened workspace files, keyed by URI string.
    /// Populated lazily on first `workspace/diagnostic` request and invalidated
    /// when `ws_generation` changes (i.e. workspace is rebuilt).
    cached_ws_diagnostics: Option<CachedWsDiagnostics>,
    /// The closed files the client's `workspace/diagnostic` pulls hold a report
    /// for. A client keeps what it was told about a file a later response leaves
    /// out, so one that has left the workspace (deleted, ignored, or in a folder
    /// removed from it) is sent an empty report.
    workspace_reported: HashSet<String>,
    /// The `workspace/diagnostic` request held until a closed file's diagnostics
    /// differ from the ones the client holds (see [`HeldPull`]).
    held_workspace_pull: Option<HeldPull>,
    /// Closed files whose next `workspace/diagnostic` report is sent whatever
    /// `resultId` the client holds for them, because what it shows may not be
    /// that report: a file it had open. VS Code records a workspace report's id
    /// without showing the report while it tracks the file as a document, and
    /// drops its last document pull once the tab has closed, so it can go on
    /// showing the diagnostics of an edit discarded on close.
    workspace_resend: HashSet<String>,
    /// Cross-file-only diagnostics (`unused-function`), keyed by URI string.
    /// Separate from `cached_ws_diagnostics`, which holds per-file ones only, so
    /// both kinds of file append them without duplicating per-file diagnostics
    /// that share the same code string.
    cached_crossfile_diagnostics: CrossfileDiagnostics,
    /// What the cross-file `unused-function` check knows (see [`CrossfileState`]).
    crossfile: CrossfileState,
    /// True while a background warm (`spawn_warm`) is computing closed-file
    /// diagnostics. When set, `handle_workspace_diagnostic` serves the prior
    /// (stale) cache instead of synchronously recomputing — the in-flight warm
    /// will deliver fresh results via a second diagnostic refresh. This keeps the
    /// main loop responsive instead of blocking on a full re-analysis.
    warm_in_flight: bool,
    /// Set by `handle_workspace_diagnostic` when the cache is stale but we
    /// don't want to block the main loop with a synchronous warm, and when other
    /// files' view of a file changed outside Phase 4 (`reconcile_closed_files`,
    /// `drop_harvests_from`). The main loop checks this flag and spawns a
    /// background warm instead.
    pending_lazy_warm: bool,
    /// Shared mirror of `ws_generation` readable by in-flight background warm
    /// threads. Bumped with it (`bump_generation`) so a warm whose
    /// target generation no longer matches can abort early instead of running a
    /// full ~24s re-analysis to completion only to have its result discarded.
    /// This keeps rapid edits (each forcing a rebuild) from stacking up
    /// CPU-saturating warms that starve the single-threaded main loop.
    live_generation: Arc<AtomicU64>,
    /// Per-generation cache of cross-file reference results in *unopened* workspace
    /// files, shared by every cross-file reference query
    /// (`find_references_across_workspace`). Code-lens "N usages" resolves the same
    /// lenses repeatedly (scroll/repaint) and a single batch resolves dozens of
    /// distinct lenses — without this each resolve re-read, re-parsed, and
    /// re-`resolve_types`'d every matching file from disk, blocking the
    /// single-threaded loop for seconds (the reported IntelliJ stalls). Keyed by
    /// `ws_generation`; self-invalidates on rebuild. Lives behind `Mutex` (not
    /// `RefCell`) so `WorkspaceState` stays `Sync` for the rayon closures elsewhere
    /// that capture `&WorkspaceState`. Only locked on the main loop thread.
    xfile_ref_cache: std::sync::Mutex<XfileRefCache>,
    /// Paths of open documents edited since their declarations were last
    /// reconciled into the `ws_file_*` scan maps. Set on `didChange`; cleared
    /// wherever the sequential path *finalizes* the doc — the top of the Phase-4
    /// per-doc loop (covers the normal-Lua, TOC, stub, ignored, and
    /// non-workspace branches, several of which skip `maybe_rebuild_workspace`
    /// entirely) and `didOpen` — and removed on `didClose`. The parallel batch
    /// fast-path (`try_batch_analyze`) bails when any dirty doc is in this set,
    /// routing the whole set to the sequential path that runs the full rebuild
    /// check. Clearing must NOT live only inside `maybe_rebuild_workspace`: it
    /// early-returns for files the workspace doesn't read and is skipped for
    /// TOC/stub/ignored docs, so an entry for such a file would leak and permanently force
    /// it off the batch fast-path once a later rebuild re-dirties it.
    /// `pending_text.is_some()` alone is NOT a reliable "was edited" signal: the
    /// Phase 2 interactive re-analysis (completion/signatureHelp, which IntelliJ
    /// fires while typing) consumes `pending_text` but leaves the doc dirty, so an
    /// edit that changed only self-fields / defclass fields / callbacks (which the
    /// batch's own `would_rebuild` check does not scan for) would otherwise be
    /// batched with no rebuild and no deferred-cache invalidation, leaving cross-
    /// file consumers stale until the file is reopened.
    edited_uris: HashSet<PathBuf>,
    /// Set by every `rebuild()` — in Phase 4 or outside it (didOpen, didClose,
    /// watched files, a rescan). The main loop turns it into a refresh of every
    /// kind, code lenses included: a rebuild changes what each open document shows.
    rebuilt_since_refresh: bool,
    /// Set when a file's display text changed and nothing else other files read
    /// from it did: its doc comments, `@param` and `@return` descriptions, `@return`
    /// names, `@see` and `@field` descriptions, a class's or `@event`'s doc comment. The main loop
    /// then rebuilds the cross-file index on a background thread and swaps it in
    /// under the open documents' analyses instead of redoing them
    /// (`install_display_refresh`). A rebuild, which has the new text, clears it.
    display_refresh_wanted: bool,
    /// True while that background build runs.
    display_refresh_in_flight: bool,
    /// Workspace files whose text changed since the cross-file index was built,
    /// without a rebuild: the index's positions in them are stale, so what was
    /// harvested from them since may have missed what it looked for. A display
    /// refresh, which brings fresh positions, drops those harvests again.
    changed_since_build: HashSet<PathBuf>,
    /// [`content_hash`] of the disk text the cross-file state last took a closed
    /// file from (on `didClose` or a watched-file change), so a watched-file event
    /// that changes nothing — the save just before a close — is skipped. A full
    /// rescan, which takes every closed file from disk, clears them.
    closed_file_hashes: HashMap<PathBuf, u64>,
    /// [`disk_hash`] of each scan input (`.wowluarc.json`, `.xml`, `.toc`) whose
    /// change set off the last rescan, as that rescan read it, so a second report
    /// of the same save (`didSave` and a watched-file change) doesn't rescan
    /// again. A full rescan reads every input from disk, so it clears them.
    rescanned_input_hashes: HashMap<PathBuf, u64>,
    /// The workspace files that couldn't be read, and why — the ones the last full
    /// scan found, and closed files taken from disk since — which the main loop
    /// tells the user about (`unreadable.rs`).
    unreadable: HashMap<PathBuf, String>,
    /// The client's workspace folders (with `rootUri`), nested ones included:
    /// what `roots` is pruned from, kept so that removing a folder that contains
    /// another leaves the other one scanned.
    folders: Vec<PathBuf>,
    /// What the client was last told about the config files (`config_problems.rs`).
    config_notices: ConfigNotices,
    /// The server's own watch over `roots`, for a client that can't report changes
    /// on disk (`file_watcher.rs`).
    file_watcher: Option<file_watcher::FileWatcher>,
}

/// Generation-scoped store backing [`WorkspaceState::xfile_ref_cache`]. Holds
/// results, not analyses: a cached analysis costs ~100x its source, so caching
/// them grew the server by up to ~0.9 GB on a large workspace. Cleared within a
/// generation by `invalidate_xfile_refs` when an unopened file's text may change.
#[derive(Default)]
pub(super) struct XfileRefCache {
    pub(super) generation: u64,
    pub(super) entries: HashMap<XfileRefKey, Arc<XfileRefs>>,
}

/// A cross-file reference query as the unopened files see it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct XfileRefKey {
    pub(super) target: ReferenceTarget,
    pub(super) include_declaration: bool,
    pub(super) strict_shadow: bool,
}

/// One query's matches in the workspace files that were unopened when it ran.
pub(super) struct XfileRefs {
    /// `(file, its matches)` for each matching file, in search order.
    pub(super) files: Vec<(PathBuf, Vec<Location>)>,
    /// The files naming the target that couldn't be searched: analyzing them
    /// panicked (`isolation.rs`).
    pub(super) unsearched: Vec<PathBuf>,
}

/// Entry cap for [`XfileRefCache`] within one generation; past it the cache restarts.
pub(super) const XFILE_REF_CACHE_MAX_ENTRIES: usize = 4096;

/// All inputs a workspace-diagnostic warm needs, snapshotted as owned / `Arc`
/// data so the warm can run on a background thread (see `spawn_warm`). The
/// `generation` is the `ws_generation` at snapshot time; results are discarded
/// if the workspace has since advanced.
struct WarmInputs {
    generation: u64,
    files: WarmFiles,
    pre_globals: Arc<PreResolvedGlobals>,
    configs: Arc<crate::config::ProjectConfigs>,
    plugin_codes: Vec<String>,
    affected: Option<HashSet<String>>,
    prior: Option<Vec<(String, Vec<lsp_types::Diagnostic>)>>,
    /// Shared live generation (see `WorkspaceState::live_generation`). The warm
    /// aborts early once this no longer equals `generation` — a newer rebuild
    /// has superseded it, so its result would be discarded anyway.
    live_generation: Arc<AtomicU64>,
    /// True for the first warm spawned at startup. Skips the settle delay since
    /// there's no edit burst to debounce.
    is_initial: bool,
}

/// Output of a background warm: the computed closed-file diagnostics tagged with
/// the generation they were computed against.
struct WarmResult {
    generation: u64,
    /// `None` when the warm panicked outside any one file's analysis: the
    /// closed-file diagnostics shown so far stay.
    diagnostics: Option<Vec<(String, Vec<lsp_types::Diagnostic>)>>,
    /// The cross-file references of the files it analyzed; `None` when it was
    /// cancelled or panicked.
    references: Option<WarmReferences>,
}

/// Output of a background stub-file parse + analysis, used to patch a
/// previously-empty document entry once the work completes off-thread.
struct StubAnalysisResult {
    uri_key: String,
    /// Sequence number from the didOpen that spawned this work. Must match the
    /// document's `stub_open_seq` for the result to be installed — a mismatch
    /// means the file was closed and reopened (or replaced) in the interim and
    /// this result is stale.
    open_seq: u64,
    /// `None` when the analysis panicked.
    analyzed: Option<(SyntaxTree, AnalysisResult)>,
}

/// Channels for spawning background stub-file analysis from notification handlers.
struct BackgroundChannels {
    stub_tx: crossbeam_channel::Sender<StubAnalysisResult>,
    wake_tx: crossbeam_channel::Sender<()>,
    /// Monotonic counter for stamping each stub didOpen so stale results from
    /// a close+reopen cycle can be rejected by the drain loop.
    stub_open_counter: AtomicU64,
}

#[derive(Default)]
pub struct WorkspaceScanResult {
    pub classes: Vec<ClassDecl>,
    pub aliases: Vec<AliasDecl>,
    pub globals: Vec<ExternalGlobal>,
    pub addon_ns_class_files: HashMap<PathBuf, String>,
    pub events: Vec<crate::annotations::EventDecl>,
    pub callable_classes: HashSet<String>,
    pub dynamic_global_prefixes: Vec<String>,
    /// Callback registries (`Receiver:GenerateCallbackEvents(...)`) and the
    /// string-array constants their event lists reference. Drive event-name
    /// completion + the `unknown-callback-event` diagnostic.
    pub callback_registries: Vec<crate::annotations::CallbackRegistryDecl>,
    pub string_consts: Vec<crate::annotations::StringArrayConstDecl>,
    pub xml_bound_names: HashSet<String>,
    /// What XML script handlers and key bindings call.
    pub xml_calls: crate::xml_scan::XmlCalls,
    /// The files the scan found but couldn't read: what they declare is missing.
    pub unreadable: Vec<UnreadableFile>,
}

struct CachedFileScan {
    /// The text pass 1 scanned (an open file's editor buffer, else the file on
    /// disk), which pass 2 parses again. Its tree isn't kept: every file's tree
    /// held until pass 2 is many times the size of the source.
    text: String,
    scan: ScanResult,
    file_globals: Vec<ExternalGlobal>,
    addon_ns_class: Option<String>,
    dynamic_global_prefixes: Vec<String>,
}

#[derive(Default)]
struct DirectoryScanResult {
    file_globals: HashMap<PathBuf, Vec<ExternalGlobal>>,
    file_classes: HashMap<PathBuf, Vec<ClassDecl>>,
    file_aliases: HashMap<PathBuf, Vec<AliasDecl>>,
    file_defclasses: HashMap<PathBuf, Vec<ClassDecl>>,
    file_events: HashMap<PathBuf, Vec<crate::annotations::EventDecl>>,
    addon_ns_class: HashMap<PathBuf, String>,
    file_callable_classes: HashMap<PathBuf, HashSet<String>>,
    /// Per-file typed + bare self-field scan results (self.field = expr in methods).
    file_self_fields: HashMap<PathBuf, Vec<crate::annotations::TypedSelfField>>,
    /// Per-file funcall self-field globals (self.field = SomeCall() in methods).
    file_self_field_globals: HashMap<PathBuf, Vec<ExternalGlobal>>,
    /// Per-file dynamic global prefix patterns from `_G["PREFIX"..k] = v` assignments.
    file_dynamic_prefixes: HashMap<PathBuf, Vec<String>>,
    /// Per-file callback registries and string-array constants (see [`WorkspaceScanResult`]).
    file_callback_registries: HashMap<PathBuf, Vec<crate::annotations::CallbackRegistryDecl>>,
    file_string_consts: HashMap<PathBuf, Vec<crate::annotations::StringArrayConstDecl>>,
    /// Global names bound by XML (mixin table names, handler function names).
    xml_bound_names: HashSet<String>,
    /// What XML script handlers and key bindings call.
    xml_calls: crate::xml_scan::XmlCalls,
    /// The files the scan found but couldn't read (see [`WorkspaceScanResult`]).
    unreadable: Vec<UnreadableFile>,
}

/// Intermediate result from Pass 1 of workspace scanning (no stubs dependency).
struct ScanPass1Result {
    results: Vec<(PathBuf, CachedFileScan)>,
    xml_results: Vec<(PathBuf, crate::xml_scan::XmlScanResult)>,
    unreadable: Vec<UnreadableFile>,
}

fn send_progress(connection: &Connection, token: &NumberOrString, value: WorkDoneProgress) {
    let _ = connection.sender.send(Message::Notification(Notification::new(
        "$/progress".to_string(),
        ProgressParams { token: token.clone(), value: lsp_types::ProgressParamsValue::WorkDone(value) },
    )));
}

/// Begin a work-done progress for the background workspace-diagnostic warm
/// (the cross-file re-check that runs off the main loop after edits/rebuilds).
/// No-op when the client doesn't support progress or a warm progress is already
/// active — successive coalesced warms share one progress span so the spinner
/// stays up continuously instead of flickering between them.
fn begin_warm_progress(
    connection: &Connection,
    progress_counter: &mut i32,
    supports_progress: bool,
    token_slot: &mut Option<NumberOrString>,
    file_count: usize,
) {
    if !supports_progress || token_slot.is_some() {
        return;
    }
    let token = NumberOrString::Number(*progress_counter);
    *progress_counter += 1;
    let create_req = Request::new(
        RequestId::from(*progress_counter),
        "window/workDoneProgress/create".to_string(),
        lsp_types::WorkDoneProgressCreateParams { token: token.clone() },
    );
    let _ = connection.sender.send(Message::Request(create_req));
    // The warm fans out over the whole workspace in parallel, so there's no
    // single "current file" — report the file count as the detail instead.
    let detail = (file_count > 0).then(|| {
        format!("{file_count} file{}", if file_count == 1 { "" } else { "s" })
    });
    send_progress(connection, &token, WorkDoneProgress::Begin(WorkDoneProgressBegin {
        title: "wowlua_ls: Checking diagnostics".to_string(),
        message: detail,
        percentage: None,
        cancellable: Some(false),
    }));
    *token_slot = Some(token);
}

/// End the background-warm progress span if one is active.
fn end_warm_progress(connection: &Connection, token_slot: &mut Option<NumberOrString>) {
    if let Some(token) = token_slot.take() {
        send_progress(connection, &token, WorkDoneProgress::End(WorkDoneProgressEnd {
            message: Some("Ready".to_string()),
        }));
    }
}

/// Every workspace folder from the client's initialize params, which the
/// workspace roots are pruned from ([`prune_nested_roots`]).
///
/// `rootUri` is deprecated (LSP 3.6+) in favor of `workspaceFolders`, and a
/// workspace can legitimately have **several** folders (the IntelliJ platform
/// attaches additional projects as extra `workspaceFolders`, and a file in an
/// unscanned folder gets every cross-file type reported undefined). Return the
/// union of `rootUri` and all `workspaceFolders`, deduplicated, with the primary
/// (`rootUri`, else the first folder) first so it can serve as `ws.root` for
/// path resolution. An empty result means the client sent neither.
fn workspace_folder_paths(
    root_uri: Option<&lsp_types::Uri>,
    workspace_folders: Option<&[lsp_types::WorkspaceFolder]>,
) -> Vec<PathBuf> {
    let candidates = root_uri
        .and_then(uri_to_abs_path)
        .into_iter()
        .chain(
            workspace_folders
                .into_iter()
                .flatten()
                .filter_map(|folder| uri_to_abs_path(&folder.uri)),
        );
    let mut folders: Vec<PathBuf> = Vec::new();
    for path in candidates {
        if !folders.contains(&path) {
            folders.push(path);
        }
    }
    folders
}

/// Drop any root nested inside another root. The ancestor's recursive scan
/// already covers the nested subtree, and `is_workspace_source` still finds a nested
/// file under the retained ancestor — so pruning avoids walking (and re-running
/// the non-idempotent `configs.try_load`/`try_load_toc` on) the overlapping
/// subtree twice. Order of the surviving roots is preserved.
fn prune_nested_roots(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let all = roots.clone();
    let mut pruned = roots;
    pruned.retain(|r| !all.iter().any(|other| other != r && r.starts_with(other)));
    pruned
}

pub fn start_ls()  -> Result<(), Box<dyn Error + Sync + Send>> {
    log::info!("Starting wowlua_ls {}", crate::lsp::VERSION);
    // Create the transport. Includes the stdio (stdin and stdout) versions but this could
    // also be implemented to use sockets or HTTP.
    let (connection, _io_threads) = Connection::stdio();

    // Run the server
    let (id, mut params) = connection.initialize_start()?;
    usable_initialize_params(&mut params);

    // lsp-types 0.97 has a bug: it declares the workspace diagnostic capability
    // field as "diagnostic" (singular) but the LSP 3.17 spec and vscode-languageclient
    // use "diagnostics" (plural). Extract refreshSupport from raw JSON before
    // deserialization consumes the value.
    let supports_diagnostic_refresh_raw = params
        .get("capabilities")
        .and_then(|c| c.get("workspace"))
        .and_then(|w| w.get("diagnostics"))
        .and_then(|d| d.get("refreshSupport"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let init_params: InitializeParams = serde_json::from_value(params)?;
    let client_capabilities: ClientCapabilities = init_params.capabilities;

    // Neovim's pull-diagnostic implementation has a dual-namespace problem
    // (see .claude/NEOVIM_DIAGNOSTICS.md): when workspace_diagnostics is true,
    // Neovim only calls workspace/diagnostic on refresh and skips per-buffer
    // textDocument/diagnostic re-pulls. Enable workspace_diagnostics only for
    // clients that handle it correctly (VS Code).
    let is_neovim = init_params.client_info.as_ref()
        .is_some_and(|info| info.name.to_lowercase().contains("neovim"));
    log::info!("Client: {:?}, diagnostic_refresh: {}, workspace_diagnostics: {}",
        init_params.client_info.as_ref().map(|i| &i.name),
        supports_diagnostic_refresh_raw, !is_neovim);

    let supports_progress = client_capabilities.window
        .as_ref()
        .and_then(|w| w.work_done_progress)
        .unwrap_or(false);

    // Negotiate position encoding: prefer UTF-8 (byte offsets match our IR),
    // fall back to UTF-16 (the LSP spec default) when the client doesn't
    // advertise UTF-8 support.
    let client_encodings = client_capabilities.general
        .as_ref()
        .and_then(|g| g.position_encodings.as_ref());
    let utf8_supported = client_encodings
        .map(|encs| encs.contains(&PositionEncodingKind::UTF8))
        .unwrap_or(false);
    let _ = USE_UTF8_POSITIONS.set(utf8_supported);
    let negotiated_encoding = if utf8_supported {
        PositionEncodingKind::UTF8
    } else {
        PositionEncodingKind::UTF16
    };
    log::info!("Position encoding: {:?}", negotiated_encoding);

    // Folding-range rendering depends on what the client supports: a
    // line-folding-only client (VS Code) ignores start/end character, while a
    // character-precise client (JetBrains) can fold a block's closer inline.
    // `collapsedText` support lets a line-folding client still surface the
    // closer in the placeholder. See `folding_range::compute_folding_ranges`.
    let folding_caps = client_capabilities.text_document
        .as_ref()
        .and_then(|td| td.folding_range.as_ref());
    let folding_line_only = folding_caps
        .and_then(|f| f.line_folding_only)
        .unwrap_or(false);
    let folding_collapsed_text = folding_caps
        .and_then(|f| f.folding_range.as_ref())
        .and_then(|fr| fr.collapsed_text)
        .unwrap_or(false);
    let _ = FOLDING_LINE_FOLDING_ONLY.set(folding_line_only);
    let _ = FOLDING_COLLAPSED_TEXT.set(folding_collapsed_text);
    log::info!(
        "Folding: line_folding_only={}, collapsed_text={}",
        folding_line_only, folding_collapsed_text
    );

    let server_capabilities = ServerCapabilities {
        position_encoding: Some(negotiated_encoding),
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::INCREMENTAL)),
        definition_provider: Some(lsp_types::OneOf::Left(true)),
        type_definition_provider: Some(lsp_types::TypeDefinitionProviderCapability::Simple(true)),
        hover_provider: Some(lsp_types::HoverProviderCapability::Simple(true)),
        completion_provider: Some(lsp_types::CompletionOptions {
            trigger_characters: Some(vec![".".to_string(), ":".to_string(), "@".to_string(), "\"".to_string()]),
            resolve_provider: Some(true),
            ..lsp_types::CompletionOptions::default()
        }),
        signature_help_provider: Some(lsp_types::SignatureHelpOptions {
            trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
            retrigger_characters: Some(vec![",".to_string()]),
            ..lsp_types::SignatureHelpOptions::default()
        }),
        references_provider: Some(lsp_types::OneOf::Left(true)),
        document_highlight_provider: Some(lsp_types::OneOf::Left(true)),
        rename_provider: Some(lsp_types::OneOf::Right(lsp_types::RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        code_action_provider: Some(CodeActionProviderCapability::Options(CodeActionOptions {
            code_action_kinds: Some(vec![CodeActionKind::QUICKFIX, CodeActionKind::SOURCE, CodeActionKind::REFACTOR_EXTRACT]),
            ..Default::default()
        })),
        document_symbol_provider: Some(lsp_types::OneOf::Left(true)),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        selection_range_provider: Some(SelectionRangeProviderCapability::Simple(true)),
        linked_editing_range_provider: Some(LinkedEditingRangeServerCapabilities::Simple(true)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: SEMANTIC_TOKEN_TYPES.iter().map(|s| SemanticTokenType::new(s)).collect(),
                    token_modifiers: SEMANTIC_TOKEN_MODIFIERS.iter().map(|s| SemanticTokenModifier::new(s)).collect(),
                },
                range: Some(true),
                full: Some(SemanticTokensFullOptions::Bool(true)),
                ..SemanticTokensOptions::default()
            },
        )),
        call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
        inlay_hint_provider: Some(lsp_types::OneOf::Left(true)),
        workspace_symbol_provider: Some(lsp_types::OneOf::Left(true)),
        code_lens_provider: Some(lsp_types::CodeLensOptions {
            resolve_provider: Some(true),
        }),
        diagnostic_provider: Some(DiagnosticServerCapabilities::Options(DiagnosticOptions {
            identifier: Some("wowlua-ls".to_string()),
            inter_file_dependencies: true,
            // Must be false for Neovim — see .claude/NEOVIM_DIAGNOSTICS.md.
            // VS Code needs true to populate the Problems panel for unopened files.
            workspace_diagnostics: !is_neovim,
            work_done_progress_options: Default::default(),
        })),
        document_on_type_formatting_provider: Some(DocumentOnTypeFormattingOptions {
            first_trigger_character: "\n".to_string(),
            more_trigger_character: None,
        }),
        // Folders added to an open workspace are scanned, and removed ones dropped
        // (`workspace/didChangeWorkspaceFolders`).
        workspace: Some(lsp_types::WorkspaceServerCapabilities {
            workspace_folders: Some(lsp_types::WorkspaceFoldersServerCapabilities {
                supported: Some(true),
                change_notifications: Some(lsp_types::OneOf::Left(true)),
            }),
            file_operations: None,
        }),
        ..ServerCapabilities::default()
    };

    // `lsp_types::ServerCapabilities` (0.97) lacks `type_hierarchy_provider`, so
    // inject it manually into the serialized capabilities object.
    let mut capabilities_value = serde_json::to_value(&server_capabilities)
        .unwrap_or_default();
    if let serde_json::Value::Object(ref mut map) = capabilities_value {
        map.insert("typeHierarchyProvider".to_string(), serde_json::Value::Bool(true));
    }
    let initialize_data = serde_json::json!({
        "capabilities": capabilities_value,
        "serverInfo": {
            "name": "wowlua_ls",
            "version": crate::lsp::VERSION
        }
    });

    connection.initialize_finish(id, initialize_data)?;

    // Decouple from stdin backpressure NOW, before the synchronous workspace scan
    // below — not just before `main_loop`. That scan (Pass 1 + Pass 2 + rebuild) is
    // single-threaded and, on a large workspace or a slow network FS (e.g. a Windows
    // client scanning WSL files over `\\wsl.localhost`), runs for tens of seconds
    // during which the main thread calls neither `recv()` nor anything else — so
    // without the pump draining stdin the client eventually deadlocks and the editor
    // freezes for the whole scan (see `buffered_input_connection` for the mechanism).
    // Safe here because everything between the handshake and `main_loop` only *sends*
    // on `connection.sender`; nothing reads the receiver until `main_loop`.
    let connection = buffered_input_connection(connection);

    let supports_watched_files = client_capabilities.workspace
        .as_ref()
        .and_then(|w| w.did_change_watched_files.as_ref())
        .and_then(|d| d.dynamic_registration)
        .unwrap_or(false);
    if supports_watched_files {
        let registration = lsp_types::Registration {
            id: "wowluarc-watcher".to_string(),
            method: "workspace/didChangeWatchedFiles".to_string(),
            register_options: Some(serde_json::to_value(
                lsp_types::DidChangeWatchedFilesRegistrationOptions {
                    watchers: file_watchers(),
                }
            ).unwrap()),
        };
        let register_req = Request::new(
            RequestId::from("register-file-watchers".to_string()),
            "client/registerCapability".to_string(),
            lsp_types::RegistrationParams {
                registrations: vec![registration],
            },
        );
        let _ = connection.sender.send(Message::Request(register_req));
    }

    let progress_token = NumberOrString::String("wowlua_ls/loading".to_string());
    if supports_progress {
        let create_req = Request::new(
            RequestId::from(0),
            "window/workDoneProgress/create".to_string(),
            lsp_types::WorkDoneProgressCreateParams { token: progress_token.clone() },
        );
        let _ = connection.sender.send(Message::Request(create_req));
        send_progress(&connection, &progress_token, WorkDoneProgress::Begin(WorkDoneProgressBegin {
            title: "wowlua_ls: Loading".to_string(),
            message: Some("Loading stubs and scanning workspace...".to_string()),
            percentage: Some(0),
            cancellable: Some(false),
        }));
    }

    // Workspace roots from client. `rootUri` is deprecated (LSP 3.6+) in favor of
    // `workspaceFolders`, and a workspace may have several folders — the IntelliJ
    // platform LSP client (PhpStorm) attaches additional projects as extra
    // `workspaceFolders`. Scanning only one root leaves every cross-file type in
    // the other folders reported as undefined, so scan them all. `workspace_root`
    // is the primary (first) root, kept for path resolution.
    #[allow(deprecated)]
    let workspace_folders = workspace_folder_paths(
        init_params.root_uri.as_ref(),
        init_params.workspace_folders.as_deref(),
    );
    let workspace_roots: Vec<PathBuf> = prune_nested_roots(workspace_folders.clone());
    let workspace_root: Option<PathBuf> = workspace_roots.first().cloned();
    if workspace_roots.is_empty() {
        log::warn!(
            "No workspace root resolved from rootUri or workspaceFolders; \
             cross-file analysis (classes, globals) will be unavailable"
        );
    } else if workspace_roots.len() > 1 {
        log::info!("Scanning {} workspace folders: {:?}", workspace_roots.len(), workspace_roots);
    }

    // A client that can't report changes on disk has the server watch for them,
    // from before the scan so none made during it is missed.
    let file_watcher = if supports_watched_files {
        None
    } else {
        file_watcher::FileWatcher::start().map(|mut watcher| {
            watcher.watch(&workspace_roots);
            watcher
        })
    };

    // Overlap stubs loading with workspace scan Pass 1 (parse + scan).
    // Pass 1 doesn't need stubs; only Pass 2 (defclass/built-name) does.
    let stubs_handle = std::thread::spawn(load_stubs);
    // Pre-warm the stub file contents blob (used by go-to-definition on external
    // symbols). Without this, the first go-to-definition pays a multi-second
    // decompression penalty. The OnceLock inside handles synchronization. When an
    // editor plugin has redirected the materialize dir (JetBrains), this also
    // eagerly writes every stub file there so the IDE can navigate into it.
    std::thread::spawn(stub_loading::eager_materialize_stub_files);

    // Workspace scan Pass 1: file discovery + parse + annotation scan (no stubs dependency)
    let mut configs = crate::config::ProjectConfigs::default();
    let scan_start = std::time::Instant::now();
    let scan_pass1 = if workspace_roots.is_empty() {
        None
    } else {
        Some(scan_directory_pass1(&workspace_roots, &mut configs, &HashMap::default()))
    };

    // Join stubs (should be done or nearly done — Pass 1 overlapped with stubs load)
    let (stub_scan, stub_pre_globals) =
        stubs_handle.join().expect("stubs loading thread panicked (note: stubs errors call process::exit, so this indicates an unexpected panic)");
    // From here until startup ends, freed memory goes straight back to the OS (see
    // `memory`), starting with what the stub decode and pass 1 left.
    memory::release_memory(None);
    memory::purge_promptly(true);

    // Complete workspace scan: process results + Pass 2 (defclass/built-name, needs stubs)
    let scan_result = if let Some(pass1) = scan_pass1 {
        complete_directory_scan(pass1, &stub_scan, stub_pre_globals.creates_global_specs(), &configs)
    } else {
        DirectoryScanResult::default()
    };
    if !scan_result.file_dynamic_prefixes.is_empty() {
        let all_prefixes = scan::collect_all_dynamic_prefixes(&scan_result.file_dynamic_prefixes);
        configs.set_dynamic_global_prefixes(all_prefixes);
    }
    if !scan_result.xml_bound_names.is_empty() {
        configs.set_xml_bound_globals(scan_result.xml_bound_names.clone());
    }
    configs.set_xml_calls(scan_result.xml_calls.clone());
    let scan_files = scan_result.file_globals.len();
    log::debug!("Scanned workspace in {:.1?} ({} files)", scan_start.elapsed(), scan_files);

    if supports_progress {
        send_progress(&connection, &progress_token, WorkDoneProgress::Report(WorkDoneProgressReport {
            message: Some("Building index...".to_string()),
            percentage: Some(75),
            cancellable: Some(false),
        }));
    }

    let mut ws = WorkspaceState {
        root: workspace_root,
        roots: workspace_roots,
        configs: Arc::new(configs),
        stub_scan,
        stub_pre_globals,
        ws_file_globals: scan_result.file_globals,
        ws_file_classes: scan_result.file_classes,
        ws_file_aliases: scan_result.file_aliases,
        ws_file_defclasses: scan_result.file_defclasses,
        ws_file_events: scan_result.file_events,
        ws_file_callback_registries: scan_result.file_callback_registries,
        ws_file_string_consts: scan_result.file_string_consts,
        ws_file_self_fields: scan_result.file_self_fields,
        ws_file_self_field_globals: scan_result.file_self_field_globals,
        // Nothing is open yet: every file was scanned from disk.
        ws_file_scanned_buffers: HashMap::default(),
        ws_file_dynamic_prefixes: scan_result.file_dynamic_prefixes,
        pre_globals: Arc::new(PreResolvedGlobals::empty()),
        document_overrides: Arc::default(),
        cached_ws_globals: Vec::new(),
        cached_ws_classes: Vec::new(),
        cached_needs_defclass: false,
        cached_needs_built_name: false,
        cached_defclass_func_names: Vec::new(),
        cached_built_name_func_names: Vec::new(),
        cached_generates_events_methods: HashMap::default(),
        ws_file_addon_ns_class: scan_result.addon_ns_class,
        ws_file_callable_classes: scan_result.file_callable_classes,
        cached_callable_classes: HashSet::default(),
        plugin_engine: None,
        ws_generation: 0,
        cached_ws_diagnostics: None,
        workspace_reported: HashSet::default(),
        held_workspace_pull: None,
        workspace_resend: HashSet::default(),
        cached_crossfile_diagnostics: HashMap::default(),
        crossfile: CrossfileState::default(),
        warm_in_flight: false,
        pending_lazy_warm: false,
        live_generation: Arc::new(AtomicU64::new(0)),
        xfile_ref_cache: std::sync::Mutex::new(XfileRefCache::default()),
        edited_uris: HashSet::default(),
        rebuilt_since_refresh: false,
        display_refresh_wanted: false,
        display_refresh_in_flight: false,
        changed_since_build: HashSet::default(),
        closed_file_hashes: HashMap::default(),
        rescanned_input_hashes: HashMap::default(),
        unreadable: scan_result.unreadable.into_iter().map(|file| (file.path, file.reason)).collect(),
        folders: workspace_folders,
        config_notices: ConfigNotices::default(),
        file_watcher,
    };
    let plugin_paths = ws.configs.all_plugins();
    if !plugin_paths.is_empty() {
        ws.plugin_engine = Some(crate::plugins::PluginEngine::new(&plugin_paths));
    }
    ws.rebuild_caches();
    let rebuild_start = std::time::Instant::now();
    ws.rebuild();
    log::debug!("Rebuilt workspace index in {:.1?}", rebuild_start.elapsed());
    // The scan's parallel parse/scan scratch is garbage now.
    memory::release_memory(None);

    // The workspace-diagnostic cache is warmed on a background thread by
    // `main_loop` immediately after it starts (see the `spawn_warm` call there).
    // It used to be warmed synchronously HERE, before the request loop began —
    // but on large workspaces that blocked every incoming request (hover, code
    // actions, per-file diagnostics) for the full multi-second warm, so the
    // editor appeared frozen right after opening a project. The pull handler
    // serves stale/empty results without blocking while the warm runs, and a
    // diagnostic refresh re-pull picks up the fresh cache once it completes.

    if supports_progress {
        send_progress(&connection, &progress_token, WorkDoneProgress::End(WorkDoneProgressEnd {
            message: Some("Ready".to_string()),
        }));
    }

    // Check if client supports refresh requests (server→client) so Phase 4
    // can ask the editor to re-request code lenses, semantic tokens, and
    // inlay hints after analysis completes.
    let supports_code_lens_refresh = client_capabilities.workspace
        .as_ref()
        .and_then(|w| w.code_lens.as_ref())
        .and_then(|c| c.refresh_support)
        .unwrap_or(false);
    let supports_semantic_tokens_refresh = client_capabilities.workspace
        .as_ref()
        .and_then(|w| w.semantic_tokens.as_ref())
        .and_then(|s| s.refresh_support)
        .unwrap_or(false);
    let supports_inlay_hint_refresh = client_capabilities.workspace
        .as_ref()
        .and_then(|w| w.inlay_hint.as_ref())
        .and_then(|i| i.refresh_support)
        .unwrap_or(false);
    let supports_diagnostic_refresh = supports_diagnostic_refresh_raw;
    let client_snippet_support = client_capabilities.text_document
        .as_ref()
        .and_then(|td| td.completion.as_ref())
        .and_then(|c| c.completion_item.as_ref())
        .and_then(|ci| ci.snippet_support)
        .unwrap_or(false);
    let definition_link_support = client_capabilities.text_document
        .as_ref()
        .and_then(|td| td.definition.as_ref())
        .and_then(|d| d.link_support)
        .unwrap_or(false);
    let type_definition_link_support = client_capabilities.text_document
        .as_ref()
        .and_then(|td| td.type_definition.as_ref())
        .and_then(|d| d.link_support)
        .unwrap_or(false);

    contain(None, Task::Other("reporting what's wrong with the config files".to_string()), || {
        report_config_problems(&connection, &mut ws);
    });

    // Stdin backpressure was already decoupled right after the handshake (see
    // `buffered_input_connection`), so the initial scan above ran without stalling
    // the client. The main loop just keeps reading from that same buffered receiver.
    main_loop(connection, ws, ClientSupport {
        progress: supports_progress,
        code_lens_refresh: supports_code_lens_refresh,
        semantic_tokens_refresh: supports_semantic_tokens_refresh,
        inlay_hint_refresh: supports_inlay_hint_refresh,
        diagnostic_refresh: supports_diagnostic_refresh,
        snippets: client_snippet_support,
        definition_link_support,
        type_definition_link_support,
    })
}

/// Interpose an unbounded in-process buffer, drained by a dedicated thread,
/// between lsp-server's stdin reader and the main loop.
///
/// lsp-server's stdio transport uses a zero-capacity rendezvous channel
/// (`bounded(0)`): its reader thread parks on `reader_sender.send(msg)` until
/// the main loop calls `recv()`. Our request loop is single-threaded, so while
/// it is busy in a long analysis it calls neither `recv()` nor anything else —
/// the reader stays parked mid-handoff and **stops reading stdin**. The OS stdin
/// pipe then fills as the client keeps sending requests, and the client's write
/// to our stdin blocks. In an lsp4j client (IntelliJ) that blocked write is
/// performed while holding the lock its own response-reader needs, so the client
/// deadlocks against itself and the editor UI freezes — observed as repeated
/// multi-second "no response from the server" stalls that can become permanent.
///
/// The pump thread continuously moves messages from the real reader into an
/// unbounded buffer (`in_tx.send` never blocks), so the reader's handoff always
/// completes immediately and stdin is drained regardless of what the main loop
/// is doing. The main loop reads from the buffer instead; the real (rendezvous)
/// sender is kept as-is so outbound responses — including the shutdown reply —
/// remain synchronously flushed.
///
/// The pump also routes selectionRange requests to their own thread (see
/// `selection_thread`), which answers them while the main loop is busy. Handing
/// that thread the work, rather than answering here, keeps the pump from ever
/// waiting on the outbound channel: it must never stop draining stdin.
///
/// And it respells every message's `file:` URIs canonically first
/// ([`canonicalize_uris`]), so neither reader sees a client's own spelling.
fn buffered_input_connection(connection: Connection) -> Connection {
    let Connection { sender, receiver: real_rx } = connection;
    let (in_tx, in_rx) = crossbeam_channel::unbounded::<Message>();
    let selection = selection_thread::SelectionThread::spawn(sender.clone());
    std::thread::Builder::new()
        .name("lsp-in-pump".to_string())
        .spawn(move || {
            // Ends when the real reader disconnects (stdin EOF on shutdown) or
            // the main loop drops the buffered receiver.
            for mut msg in real_rx {
                // Before anything reads it: the selection thread keys documents by URI too.
                canonicalize_uris(&mut msg);
                let Some(msg) = selection.route(msg) else { continue };
                if in_tx.send(msg).is_err() {
                    break;
                }
            }
        })
        .expect("spawn lsp input pump thread");
    Connection { sender, receiver: in_rx }
}

/// Respell the `file:` URIs of a message from the client canonically (see
/// `lsp/uri.rs`): the server compares URIs as strings, and the client's spelling
/// of a file can differ from its own, or be one lsp-types can't parse.
fn canonicalize_uris(msg: &mut Message) {
    match msg {
        Message::Request(req) => crate::lsp::uri::canonicalize_message_uris(&mut req.params),
        Message::Notification(not) => crate::lsp::uri::canonicalize_message_uris(&mut not.params),
        Message::Response(_) => {}
    }
}

/// Make the `initialize` params readable: their URIs canonical, and a root whose
/// URI still doesn't parse dropped rather than failing the handshake, which would
/// end the server. A client that sends a path (`C:\Addons`) there, or a URI of no
/// kind lsp-types reads, gets the other roots it sent, or none.
fn usable_initialize_params(params: &mut serde_json::Value) {
    crate::lsp::uri::canonicalize_message_uris(params);
    let parses = |uri: &serde_json::Value| uri.as_str().is_some_and(|uri| lsp_types::Uri::from_str(uri).is_ok());
    if let Some(root) = params.get_mut("rootUri").filter(|root| !root.is_null() && !parses(root)) {
        log::warn!("Ignoring the workspace root {root}: not a URI");
        *root = serde_json::Value::Null;
    }
    if let Some(folders) = params.get_mut("workspaceFolders").and_then(serde_json::Value::as_array_mut) {
        folders.retain(|folder| {
            let usable = folder.get("uri").is_some_and(parses);
            if !usable {
                log::warn!("Ignoring the workspace folder {folder}: no URI");
            }
            usable
        });
    }
}

/// Client capability flags negotiated during initialization.
#[derive(Default)]
struct ClientSupport {
    progress: bool,
    code_lens_refresh: bool,
    semantic_tokens_refresh: bool,
    inlay_hint_refresh: bool,
    diagnostic_refresh: bool,
    snippets: bool,
    /// The client accepts `LocationLink[]` (not just `Location[]`) for
    /// `textDocument/definition` — its `definition.linkSupport` capability. When
    /// set, go-to-definition returns links carrying an `originSelectionRange`
    /// (matches sumneko's shape).
    definition_link_support: bool,
    /// As [`Self::definition_link_support`], for `textDocument/typeDefinition`.
    type_definition_link_support: bool,
}

fn main_loop(
    connection: Connection,
    mut ws: WorkspaceState,
    client: ClientSupport,
) -> Result<(), Box<dyn Error + Sync + Send>> {
    let mut documents: HashMap<String, Document> = HashMap::default();
    let mut progress_counter: i32 = 1; // 0 is used by the startup loading token

    // Spawn the main-loop watchdog so a stalled analysis or request self-reports
    // in the server log (naming the file/method) instead of only manifesting as
    // client-side "no response from the server" timeouts.
    watchdog::spawn_watchdog();
    // Tracks when the last textDocument/didChange was processed. Used to implement
    // a proper debounce: diagnostics are only published after DEBOUNCE_MS of quiet
    // time since the LAST change, not just since the start of the current loop
    // iteration. Without this, typing slower than DEBOUNCE_MS/char (deliberate or
    // slow typing) triggers a full analysis cycle per character.
    let mut last_dirty_at: Option<Instant> = None;
    const DEBOUNCE_MS: u64 = 400;

    // Background warm channels (Option 1). `warm_rx` carries the computed
    // closed-file diagnostics; `wake_rx` is a separate, content-free signal that
    // unblocks the main loop's `select!` so it loops back and drains `warm_rx`.
    // Keeping them separate avoids the result being consumed by the wake check.
    let (warm_tx, warm_rx) = crossbeam_channel::unbounded::<WarmResult>();
    let (wake_tx, wake_rx) = crossbeam_channel::unbounded::<()>();
    // Display refreshes (see `WorkspaceState::display_refresh_wanted`): the
    // cross-file index rebuilt on a background thread, installed by the drain below.
    let (display_tx, display_rx) = crossbeam_channel::unbounded::<DisplayRefreshResult>();
    // The cross-file `unused-function` results converted into diagnostics on a
    // background thread (`crossfile.rs`), installed by the drain below.
    let (crossfile_tx, crossfile_rx) = crossbeam_channel::unbounded::<CrossfileConversion>();
    // A second rebuild during a warm stores its scope here instead of spawning a
    // concurrent worker; the pending warm is launched when the in-flight one
    // returns (results coalesce). Successive scopes are merged, so two
    // incremental changes still produce an incremental re-warm rather than
    // falling back to full. The in-flight flag itself lives on
    // `ws.warm_in_flight` so request handlers can consult it.
    let mut pending_rewarm: Option<RebuildScope> = None;
    // Active work-done progress span for the in-flight background warm, if any.
    // Held across coalesced warms (a `pending_rewarm` that spawns immediately on
    // completion keeps the same span) and ended only once no warm is in flight.
    let mut warm_progress_token: Option<NumberOrString> = None;

    // Coalesced server→client `workspace/*/refresh` requests (see `OwedRefresh`).
    // A workspace-rebuild storm on project load cascades through several Phase 4
    // cycles, each of which would otherwise fire its own refresh burst. LSP4IJ
    // (IntelliJ) submits one non-blocking read action per open editor for every
    // refresh and errors once 32 pile up, so we merge the burst and flush it once
    // the workspace goes idle (below).
    let mut owed_refresh = OwedRefresh::default();
    // Nothing is open yet, so the startup build owes the editor no refresh.
    ws.rebuilt_since_refresh = false;

    // Background stub-file analysis channel. Stub files are parsed + analyzed
    // off the main thread so large generated files (e.g. ClassicGlobals.lua,
    // 2.4 MB) don't block the LSP loop. Results are drained at the top of
    // each loop iteration and patched into the document map. The sequence
    // counter stamps each didOpen so stale results from a close+reopen cycle
    // are rejected.
    let (stub_tx, stub_rx) = crossbeam_channel::unbounded::<StubAnalysisResult>();
    let bg = BackgroundChannels {
        stub_tx,
        wake_tx: wake_tx.clone(),
        stub_open_counter: AtomicU64::new(0),
    };

    // Kick off the initial workspace-diagnostic warm on a background thread so
    // the loop can serve requests immediately. This replaces the old
    // synchronous startup warm (which blocked all requests until it finished).
    // While the warm is in flight, `handle_workspace_diagnostic` serves the
    // stale/empty cache without recomputing; when it lands, the top-of-loop
    // drain installs the result and sends a diagnostic refresh so the editor
    // re-pulls the now-complete workspace diagnostics.
    //
    // Startup ends once that warm has landed, at the first edit, or here without a
    // warm: freed memory goes back to the OS after the allocator's usual delay
    // again (see `memory`).
    let mut initial_warm_pending = false;
    if client.diagnostic_refresh && !ws.ws_file_globals.is_empty() {
        let mut inputs = ws.warm_inputs(None);
        inputs.is_initial = true;
        let file_count = inputs.files.paths.len();
        ws.warm_in_flight = true;
        spawn_warm(inputs, warm_tx.clone(), wake_tx.clone());
        begin_warm_progress(&connection, &mut progress_counter, client.progress, &mut warm_progress_token, file_count);
        initial_warm_pending = true;
    } else {
        memory::purge_promptly(false);
    }

    // Caught panics reported to the user so far (`isolation.rs`), and the files
    // that couldn't be read (`unreadable.rs`).
    let mut reported_panics = isolation::Reported::default();
    let mut reported_unreadable = HashSet::default();

    // Changes on disk the server's own file watcher saw (`file_watcher.rs`), each
    // a `workspace/didChangeWatchedFiles` notification handled as the client's.
    let mut watched_rx = ws.file_watcher.as_ref()
        .map_or_else(crossbeam_channel::never, file_watcher::FileWatcher::changes);

    loop {
        // Tell the user about the panics caught since the last iteration, here or
        // in a background pass, and the files found unreadable. Every iteration
        // ends back here before blocking.
        isolation::report_caught(&connection, &ws.roots, &mut reported_panics);
        unreadable::report_unreadable(&connection, &ws, &mut reported_unreadable);

        // Drain any completed background warms. A result whose generation still
        // matches the live workspace is installed into the cache and triggers a
        // second diagnostic refresh (#2) so pull-model clients re-request the now
        // up-to-date closed-file diagnostics. Stale results (a newer rebuild has
        // since advanced `ws_generation`) are discarded.
        while let Ok(res) = warm_rx.try_recv() {
            ws.warm_in_flight = false;
            if res.generation == ws.ws_generation {
                // Rebuilds and batch analysis leading up to this warm ran on the global
                // pool. Only for a warm that ran: a cancelled one (superseded mid-edit,
                // so `should_cancel()` fired before `compute`) left nothing to release,
                // and the broadcast would block this single-threaded loop mid-burst.
                memory::release_memory(None);
                // A warm that panicked keeps the entries from before, as current:
                // marking them stale would only start another warm to panic.
                let diagnostics = match res.diagnostics {
                    Some(diagnostics) => diagnostics,
                    None => ws.cached_ws_diagnostics.take().map(|(_, entries)| entries).unwrap_or_default(),
                };
                ws.cached_ws_diagnostics = Some((res.generation, diagnostics));
                answer_held_pull(&connection, &documents, &mut ws);
                // The files it analyzed (every one, for a full warm) replace their
                // references; the cross-file check reruns once the loop is idle.
                if let Some(references) = res.references {
                    install_warm_references(&mut ws, references);
                }
                if client.diagnostic_refresh {
                    queue_refresh(&mut owed_refresh, false, false, false, true);
                }
            } else {
                log::debug!(
                    "Discarding stale warm (gen {} != {})",
                    res.generation, ws.ws_generation
                );
            }
            // The initial warm has landed, or a rebuild superseded it.
            if std::mem::take(&mut initial_warm_pending) {
                memory::purge_promptly(false);
            }
            // If edits landed while the warm ran, launch a fresh one now for the
            // current workspace state, preserving the merged scope so incremental
            // changes don't fall back to a full warm unnecessarily.
            if let Some(scope) = pending_rewarm.take() {
                if !ws.warm_in_flight {
                    let affected: Option<HashSet<String>> = match &scope {
                        RebuildScope::Incremental(names) if !names.is_empty() => {
                            Some(ws.affected_names(names.clone()))
                        }
                        _ => None,
                    };
                    let inputs = ws.warm_inputs(affected);
                    let file_count = inputs.files.paths.len();
                    ws.warm_in_flight = true;
                    spawn_warm(inputs, warm_tx.clone(), wake_tx.clone());
                    // A coalesced warm took over; keep the existing progress span.
                    begin_warm_progress(&connection, &mut progress_counter, client.progress, &mut warm_progress_token, file_count);
                } else {
                    // Shouldn't happen (we just cleared warm_in_flight above),
                    // but defensively put the scope back.
                    pending_rewarm = Some(scope);
                }
            }
        }
        // The warm completed and nothing re-spawned one — end the progress span.
        // Skip when a lazy warm is about to take over so begin_warm_progress
        // (which no-ops on an existing token) reuses the span without flicker.
        if !ws.warm_in_flight && !ws.pending_lazy_warm {
            end_warm_progress(&connection, &mut warm_progress_token);
        }

        // Install a finished display refresh, then start one if display text
        // changed since (one at a time: edits during a build start the next).
        while let Ok(res) = display_rx.try_recv() {
            install_display_refresh(res, &mut documents, &mut ws, &client);
        }
        if ws.display_refresh_wanted && !ws.display_refresh_in_flight {
            spawn_display_refresh(&mut ws, display_tx.clone(), wake_tx.clone());
        }

        // Show the cross-file `unused-function` diagnostics a conversion produced.
        while let Ok(conversion) = crossfile_rx.try_recv() {
            if install_crossfile_conversion(&mut ws, conversion) {
                answer_held_pull(&connection, &documents, &mut ws);
                if client.diagnostic_refresh {
                    queue_refresh(&mut owed_refresh, false, false, false, true);
                }
            }
        }

        // A held pull waits on a warm of the current workspace, which no further
        // pull would ask for.
        if ws.held_workspace_pull.is_some()
            && !ws.warm_in_flight
            && ws.cached_ws_diagnostics.as_ref().is_none_or(|(generation, _)| *generation != ws.ws_generation)
        {
            ws.pending_lazy_warm = true;
        }
        // Spawn a background warm if handle_workspace_diagnostic deferred one.
        // This replaces the old synchronous warm_ws_diagnostic_cache() call that
        // blocked the main loop for 10+ seconds on large workspaces.
        if ws.pending_lazy_warm && !ws.warm_in_flight {
            ws.pending_lazy_warm = false;
            log::debug!("Spawning deferred background warm (full)");
            let inputs = ws.warm_inputs(None);
            let file_count = inputs.files.paths.len();
            ws.warm_in_flight = true;
            spawn_warm(inputs, warm_tx.clone(), wake_tx.clone());
            begin_warm_progress(&connection, &mut progress_counter, client.progress, &mut warm_progress_token, file_count);
        }

        // Drain completed background stub analyses and patch into documents.
        let mut drained_meta_uris: Vec<lsp_types::Uri> = Vec::new();
        while let Ok(res) = stub_rx.try_recv() {
            // Only install if the document is still open and the sequence
            // number matches the didOpen that spawned this work. A mismatch
            // means the file was closed and reopened in the interim.
            if let Some(doc) = documents.get_mut(&res.uri_key)
                && doc.stub_open_seq == res.open_seq
                && doc.analysis.is_none()
                && doc.failure.is_none()
            {
                let Some((tree, analysis)) = res.analyzed else {
                    doc.failure = Some(Failure::Analysis);
                    continue;
                };
                let is_meta = analysis.is_meta();
                doc.tree = Some(tree);
                doc.analysis = Some(analysis);
                // Stub files stay silent, but `@meta` files now surface
                // annotation type-integrity diagnostics (undefined type/class
                // references). The didOpen fast-path routes these to background
                // analysis and returns before publishing, so publishing has to
                // happen here once the analysis lands.
                if is_meta
                    && let Ok(uri) = lsp_types::Uri::from_str(&res.uri_key)
                    && !is_stub_path(&uri)
                {
                    drained_meta_uris.push(uri);
                }
            }
        }
        if !drained_meta_uris.is_empty() {
            if client.diagnostic_refresh {
                // Pull-model clients (VS Code) re-request textDocument/diagnostic
                // on a refresh; the initial post-didOpen pull returned nothing
                // because analysis wasn't ready yet.
                queue_refresh(&mut owed_refresh, false, false, false, true);
            } else {
                // Push-only clients (Neovim) get an explicit publish.
                for uri in &drained_meta_uris {
                    if let Some(doc) = documents.get_mut(&uri.to_string()) {
                        push_fresh_diagnostics(&connection, uri, doc, &ws);
                    }
                }
            }
        }

        if std::mem::take(&mut ws.rebuilt_since_refresh) {
            queue_refresh(
                &mut owed_refresh,
                client.code_lens_refresh,
                client.semantic_tokens_refresh,
                client.inlay_hint_refresh,
                client.diagnostic_refresh,
            );
        }
        let has_dirty = documents.values().any(|d| d.dirty);

        // Once no document awaits analysis, record the open documents' references
        // and rerun the cross-file `unused-function` check if anything changed.
        if !has_dirty {
            refresh_open_references(&documents, &mut ws);
            update_crossfile(&mut ws, &crossfile_tx, &wake_tx);
        }

        // Flush coalesced refresh requests once the workspace is idle — no dirty
        // docs remain to re-analyze, so the (re)analysis storm that queued them
        // has drained and the server can promptly answer the resulting re-pulls.
        // Holding refreshes until this point collapses a rebuild storm's several
        // Phase 4 bursts into a single set of workspace/*/refresh requests, which
        // keeps LSP4IJ (IntelliJ) from piling up >32 concurrent per-editor read
        // actions. See `OwedRefresh` / `queue_refresh`.
        if !has_dirty && owed_refresh.any() {
            let owed = std::mem::take(&mut owed_refresh);
            send_refresh_requests(
                &connection, &mut progress_counter,
                owed.code_lens, owed.semantic_tokens, owed.inlay_hint, owed.diagnostic,
            );
        }

        // If documents need re-analysis, compute how long to wait based on when
        // the last change arrived. This ensures the debounce timer resets on every
        // keystroke regardless of typing speed — we always wait DEBOUNCE_MS after
        // the last change before publishing diagnostics.
        // A `wake_rx` signal (background warm finished) yields `None` so the loop
        // body runs with an empty batch and falls back to the top-of-loop drain
        // on the next iteration.
        let mut disconnected = false;
        let mut watcher_gone = false;
        let first = if has_dirty {
            let debounce = Duration::from_millis(DEBOUNCE_MS);
            let remaining = last_dirty_at
                .map(|t| debounce.saturating_sub(t.elapsed()))
                .unwrap_or(debounce);
            crossbeam_channel::select! {
                recv(connection.receiver) -> msg => match msg {
                    Ok(m) => Some(m),
                    Err(_) => { disconnected = true; None }
                },
                recv(wake_rx) -> _ => None,
                recv(watched_rx) -> msg => msg.map_err(|_| watcher_gone = true).ok(),
                default(remaining) => None,
            }
        } else {
            last_dirty_at = None;
            crossbeam_channel::select! {
                recv(connection.receiver) -> msg => match msg {
                    Ok(m) => Some(m),
                    Err(_) => { disconnected = true; None }
                },
                recv(wake_rx) -> _ => None,
                recv(watched_rx) -> msg => msg.map_err(|_| watcher_gone = true).ok(),
            }
        };
        if disconnected {
            break;
        }
        if watcher_gone {
            watched_rx = crossbeam_channel::never();
        }

        // Drain all additional pending messages without blocking
        let batch: Vec<Message> = if let Some(first) = first {
            std::iter::once(first)
                .chain(connection.receiver.try_iter())
                .collect()
        } else {
            Vec::new()
        };

        // Partition into requests and notifications
        let mut requests: Vec<Request> = Vec::new();
        let mut notifications: Vec<Notification> = Vec::new();

        for msg in batch {
            match msg {
                Message::Request(req) => {
                    if req.method == "shutdown" {
                        let resp = Response::new_ok(req.id, ());
                        let _ = connection.sender.send(Message::Response(resp));
                        return Ok(());
                    }
                    requests.push(req);
                }
                // Responses to server→client requests (e.g. workspace/codeLens/refresh,
                // window/workDoneProgress/create) are intentionally ignored.
                Message::Response(_) => {}
                Message::Notification(not) => notifications.push(not),
            }
        }

        // Phase 1: Process notifications first (didOpen, didClose, didSave,
        // didChange) so that doc.text is up-to-date before serving requests.
        // This preserves the LSP ordering guarantee: didChange arrives before
        // the completion/hover request that depends on the updated text.
        //
        // Reset the debounce timer when a didChange is in this batch so that
        // the next recv_timeout is measured from the most recent user edit.
        let has_did_change = notifications.iter().any(|n| n.method == "textDocument/didChange");
        // Typing ends startup: it analyzes the file at every keystroke, each of
        // which would pay for returning memory to the OS at once (see `memory`).
        if has_did_change && std::mem::take(&mut initial_warm_pending) {
            memory::purge_promptly(false);
        }
        for not in notifications {
            let _wg = watchdog::WorkGuard::new(format!(
                "notification {} {}", not.method,
                watchdog::message_uri(&not.params).unwrap_or_default(),
            ));
            serve_notification(&connection, &mut documents, &mut ws, not, &client, &mut progress_counter, &bg);
        }
        if has_did_change {
            last_dirty_at = Some(Instant::now());
        }

        // Phase 2: Re-analyze the document of each completion or signatureHelp
        // request, so the response reflects the trigger character the user just
        // typed. A document is analyzed at most once per loop iteration: the first
        // such request consumes its pending text, and the batch's other requests
        // on it then read the fresh analysis too. Requests on other documents
        // (hover, semanticTokens, inlayHint, codeLens, diagnostic) serve from
        // cached analysis built on the previous text version — positions are
        // consistent because doc.text/tree/analysis haven't been updated yet
        // (didChange stores edits in pending_text only). Phase 4's debounced
        // cycle brings everything up to date.
        //
        // Skip the workspace rebuild on this hot path — it costs ~200ms on
        // large projects (e.g. 1000+ classes / 5000+ globals) and blocks
        // the completion response. Keep `dirty=true` so Phase 4's debounced
        // cycle still runs `maybe_rebuild_workspace` and marks other docs dirty
        // once the user pauses typing.
        analyze_current_text_for(&requests, &mut documents, &ws);

        // Phase 3: Handle all requests (now with up-to-date text and analysis
        // for the requested documents).
        for req in requests {
            let _wg = watchdog::WorkGuard::new(format!(
                "request {} {}", req.method,
                watchdog::message_uri(&req.params).unwrap_or_default(),
            ));
            serve_request(&connection, &mut documents, &mut ws, req, &client);
        }

        // Phase 4: Re-analyze any dirty documents once the debounce
        // period has elapsed since the last didChange.  Previously this
        // checked `!got_message` (no messages arrived during the wait),
        // but that prevented Phase 4 from ever firing when the client
        // sends continuous requests (e.g. Neovim sending semanticTokens,
        // inlayHint, codeLens while idle in insert mode).  Now we check
        // actual elapsed time so Phase 4 runs even if non-edit messages
        // are still arriving.
        let debounce_elapsed = last_dirty_at
            .map(|t| t.elapsed() >= Duration::from_millis(DEBOUNCE_MS))
            .unwrap_or(true);
        let debounce_expired = has_dirty && debounce_elapsed && !has_did_change;
        let dirty_uris: Vec<String> = if debounce_expired {
            documents.iter()
                .filter(|(_, doc)| doc.dirty)
                .map(|(uri, _)| uri.clone())
                .collect()
        } else {
            Vec::new()
        };

        if !dirty_uris.is_empty() {
            let phase4_start = std::time::Instant::now();
            log::debug!("Phase 4: reanalyzing {} dirty documents", dirty_uris.len());
            let has_analysis_work = client.progress;
            let analysis_token = if has_analysis_work {
                let token = NumberOrString::Number(progress_counter);
                progress_counter += 1;
                let create_req = Request::new(
                    RequestId::from(progress_counter),
                    "window/workDoneProgress/create".to_string(),
                    lsp_types::WorkDoneProgressCreateParams { token: token.clone() },
                );
                let _ = connection.sender.send(Message::Request(create_req));
                // Detail line: the file name when a single document is dirty,
                // else a count (Phase 4 may re-analyze many files at once).
                let progress_detail = match dirty_uris.as_slice() {
                    [only] => uri_file_name(only),
                    uris => Some(format!("{} files", uris.len())),
                };
                send_progress(&connection, &token, WorkDoneProgress::Begin(WorkDoneProgressBegin {
                    title: "wowlua_ls: Analyzing".to_string(),
                    message: progress_detail,
                    percentage: None,
                    cancellable: Some(false),
                }));
                Some(token)
            } else {
                None
            };

            // Try parallel batch analysis when many files are dirty (e.g. initial load).
            // This avoids analyzing 20+ files sequentially at ~100ms each.
            //
            // Process in small chunks and drain pending interactive requests
            // between chunks. A single rayon batch over all dirty docs blocks the
            // (single-threaded) main loop for its entire duration — on a large
            // workspace a Full rebuild marks every OPEN document dirty, so editing
            // one file froze hover/code-actions for seconds while all the others
            // were re-analyzed. Chunking bounds that stall to roughly one chunk's
            // analysis time: between chunks `drain_pending_requests` applies the
            // edits that arrived and answers the editor's requests, a completion
            // from its document's latest text.
            // ~400ms per chunk at ~100ms/file; keeps drain latency sub-second
            const BATCH_CHUNK: usize = 4;
            let did_batch = if dirty_uris.len() >= 3 {
                let mut all_ok = true;
                let gen_before = ws.ws_generation;
                for chunk in dirty_uris.chunks(BATCH_CHUNK) {
                    // Serve any requests that arrived since the last chunk so the
                    // editor stays responsive instead of waiting out the whole batch.
                    if drain_pending_requests(&connection, &mut documents, &mut ws, &client, &mut progress_counter, &bg, &mut last_dirty_at) {
                        return Ok(());
                    }
                    // A notification may have triggered a workspace rebuild,
                    // bumping ws_generation and rebuilding pre_globals. Already-
                    // processed chunks used the old state; bail to the sequential
                    // path which handles rebuilds natively.
                    if ws.ws_generation != gen_before {
                        all_ok = false;
                        break;
                    }
                    // A file that would trigger a workspace rebuild makes the batch
                    // bail (no side effects); fall back to the sequential path for
                    // the remaining still-dirty docs, which handles rebuilds safely.
                    let batch_ok = {
                        let _wg = watchdog::WorkGuard::new(format!(
                            "phase4 batch analyze ({} files)", chunk.len()
                        ));
                        try_batch_analyze(chunk, &mut documents, &ws)
                    };
                    if !batch_ok {
                        all_ok = false;
                        break;
                    }
                }
                all_ok
            } else {
                false
            };

            // Track whether a workspace rebuild occurred so we can warm the
            // closed-file diagnostics afterward (cross-file state changed).
            // The batch path (try_batch_analyze) never rebuilds — it falls
            // back to sequential when a rebuild would be needed.
            let mut had_workspace_rebuild = false;
            // Accumulate the union of rebuild scopes across all files processed in
            // this Phase 4 cycle. Drives the incremental vs full warm decision: a
            // single Full anywhere forces a full warm, otherwise the union of all
            // changed declaration names is used to compute the affected closure.
            let mut warm_scope = RebuildScope::None;

            if !did_batch {
                // Sequential fallback: process one file at a time, checking for messages between each.
                for uri_str in &dirty_uris {
                    if drain_pending_requests(&connection, &mut documents, &mut ws, &client, &mut progress_counter, &bg, &mut last_dirty_at) {
                        return Ok(());
                    }

                    // Remove the document to take ownership of tree/analysis
                    // (SyntaxTree doesn't impl Clone). We always re-insert below.
                    // A drained message may have closed it or left it clean.
                    let Some(doc) = documents.remove(uri_str) else { continue };
                    if !doc.dirty {
                        documents.insert(uri_str.clone(), doc);
                        continue;
                    }
                    // Parse the URI + path once — reused for the edited-flag clear,
                    // the TOC branch, and all downstream analysis (avoids re-parsing
                    // per dirty doc on the warm hot path).
                    let uri = match lsp_types::Uri::from_str(uri_str) {
                        Ok(u) => u,
                        Err(e) => {
                            log::error!("Invalid URI {uri_str}: {e}");
                            documents.insert(uri_str.clone(), doc);
                            continue;
                        }
                    };
                    let file_path = uri_to_abs_path(&uri).unwrap_or_default();
                    // Every branch below finalizes this dirty doc (re-inserts it
                    // clean), so it no longer needs the sequential rebuild path — clear
                    // its edited flag HERE, not inside `maybe_rebuild_workspace`, which
                    // some of those branches skip (TOC / stub / ignored) and which
                    // early-returns for files the workspace doesn't read. Clearing only there
                    // would leak the entry and permanently force such docs off the
                    // batch-warm fast-path for the rest of the session.
                    let was_edited = !file_path.as_os_str().is_empty() && ws.edited_uris.remove(&file_path);
                    // TOC documents: re-parse as TOC and skip the Lua pipeline.
                    if doc.toc.is_some() {
                        let text = doc.pending_text.unwrap_or(doc.text);
                        let toc = crate::toc::parse_toc(&text);
                        documents.insert(uri_str.clone(), Document { text, pending_text: None, analysis: None, tree: None, toc: Some(toc), plugin_diags: Vec::new(), dirty: false, ws_generation: ws.ws_generation, pending_line_delta: None, pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false });
                        continue;
                    }
                    {
                        let _wg = watchdog::WorkGuard::new(format!("phase4 analyze {uri_str}"));

                        // If pending_text is None, Phase 2 already parsed+analyzed
                        // the current text — we can reuse the cached tree and
                        // potentially skip re-analysis entirely.
                        let has_new_text = doc.pending_text.is_some();
                        let text = doc.pending_text.unwrap_or(doc.text);

                        if is_ignored_uri(&uri, &ws.configs) {
                            documents.insert(uri_str.clone(), Document::ignored_lua(text, ws.ws_generation));
                            continue;
                        }

                        // A panic costs the document its analysis: it is kept with
                        // its text, analyzed again when it changes. A rebuild that
                        // ran before the panic still counts.
                        let mut rebuild_scope = RebuildScope::None;
                        let path = (!file_path.as_os_str().is_empty()).then_some(file_path.as_path());
                        let analyzed = contain(path, Task::Analysis, || {
                            // Reuse the cached tree when no new text arrived since
                            // Phase 2's parse. Otherwise re-parse the new text.
                            let tree = if has_new_text {
                                parse_lua(&text)
                            } else {
                                doc.tree.unwrap_or_else(|| parse_lua(&text))
                            };

                            // A stub has nothing to rescan. A `@meta` file the workspace
                            // reads is rescanned like any other source — what it declares
                            // is what other files read — and a file the workspace doesn't
                            // read (a stub not recognized by path among them) rescans
                            // nothing (`update_file_scan`).
                            if !is_stub_path(&uri) {
                                let root = crate::syntax::SyntaxNode::new_root(&tree);
                                rebuild_scope = maybe_rebuild_workspace(&uri, root, &mut ws);
                            }
                            let rebuilt = rebuild_scope.is_rebuild();

                            // If no new text, workspace didn't rebuild for THIS file,
                            // and the analysis was built against the current workspace
                            // generation, Phase 2's analysis is still valid.
                            let ws_stale = doc.ws_generation < ws.ws_generation;
                            let mut result = if !has_new_text && !rebuilt && !ws_stale {
                                doc.analysis.unwrap_or_else(|| analyze_lua_parsed(
                                    &uri, &ws.pre_globals, &ws.configs, &tree,
                                ))
                            } else {
                                analyze_lua_parsed(
                                    &uri, &ws.pre_globals, &ws.configs, &tree,
                                )
                            };
                            result.plugin_diag_codes = ws.plugin_codes();

                            let plugin_diags = ws.run_plugins(&result, tree.source(), &uri, &file_path);
                            (tree, result, plugin_diags)
                        });
                        let rebuilt = rebuild_scope.is_rebuild();
                        let doc = match analyzed {
                            Some((tree, result, plugin_diags)) => Document { text, pending_text: None, analysis: Some(result), tree: Some(tree), toc: None, plugin_diags, dirty: false, ws_generation: ws.ws_generation, pending_line_delta: None, pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false },
                            None => Document::failed(text, ws.ws_generation),
                        };
                        documents.insert(uri_str.clone(), doc);
                        if rebuilt {
                            had_workspace_rebuild = true;
                            warm_scope = warm_scope.merge(rebuild_scope);
                            if let Some(ref token) = analysis_token {
                                send_progress(&connection, token, WorkDoneProgress::Report(WorkDoneProgressReport {
                                    message: Some("Rebuilding workspace...".to_string()),
                                    percentage: None,
                                    cancellable: Some(false),
                                }));
                            }
                            // Mark all other open documents as dirty so they get
                            // re-analyzed with updated pre_globals. Don't reanalyze
                            // them inline — that blocks the main loop and starves
                            // incoming requests. The next Phase 4 cycle will pick
                            // them up with proper request draining between files.
                            for (other_uri, other_doc) in documents.iter_mut() {
                                if other_uri != uri_str && other_doc.analysis.is_some() {
                                    other_doc.dirty = true;
                                }
                            }
                        } else if was_edited {
                            // Content changed (Phase 2 may already have consumed the
                            // edit's pending text) but the coarse workspace scan didn't, so
                            // no rebuild fired (a rebuild would drop the whole deferred
                            // memo and dirty every open doc). A deferred cross-file type
                            // harvested FROM this file — a body-derived return, a
                            // @creates-global, a @class field, or a constructor generic
                            // type-arg — may now be stale. Drop this file's deferred memo
                            // entries and re-analyze only the open documents that actually
                            // harvested from it (their `deferred_dep_files` contains this
                            // path), instead of every open tab.
                            ws.pre_globals.invalidate_deferred_for_file(&file_path);
                            ws.changed_since_build.insert(file_path.clone());
                            let mut marked_dependent = false;
                            for (other_uri, other_doc) in documents.iter_mut() {
                                if other_uri != uri_str
                                    && other_doc.analysis.as_ref()
                                        .is_some_and(|a| a.deferred_dep_files().contains(&file_path))
                                {
                                    other_doc.dirty = true;
                                    marked_dependent = true;
                                }
                            }
                            // Bump the generation so the marked dependents actually re-run
                            // (Phase 4 treats an equal generation as "analysis still valid").
                            // Unlike a rebuild this dirties only true dependents, not all tabs.
                            if marked_dependent {
                                ws.bump_generation();
                            }
                        }
                    }
                }
            }

            // Warm the workspace diagnostic cache after a rebuild so closed-file
            // `workspace/diagnostic` pulls are cache hits. This runs on a
            // background thread (Option 1): the open buffer is refreshed
            // immediately below (refresh #1, served live from `doc.analysis`),
            // and when the warm finishes the top-of-loop drain installs its
            // result and sends refresh #2 for the closed files. The main loop is
            // never blocked on the ~1-2s full re-analysis.
            if had_workspace_rebuild && client.diagnostic_refresh && !ws.ws_file_globals.is_empty() {
                if ws.warm_in_flight {
                    // A warm is already running for an earlier generation. Don't
                    // spawn a concurrent worker — coalesce by re-warming once it
                    // returns (the drain at the top of the loop honors this).
                    // Merge the scope so successive incremental changes stay
                    // incremental rather than falling back to full.
                    pending_rewarm = Some(match pending_rewarm.take() {
                        Some(prev) => prev.merge(warm_scope),
                        None => warm_scope,
                    });
                } else {
                    // Compute the affected-file closure for an incremental warm:
                    // expand the changed declaration names through the
                    // reverse-dependency graph (built AFTER rebuild so it reflects
                    // new state). A Full scope (or an empty incremental set,
                    // treated as "unknown") warms every file.
                    let affected: Option<HashSet<String>> = match &warm_scope {
                        RebuildScope::Incremental(names) if !names.is_empty() => {
                            Some(ws.affected_names(names.clone()))
                        }
                        _ => None,
                    };
                    log::debug!(
                        "Spawning background warm ({})",
                        match &affected {
                            Some(a) => format!("incremental, {} affected names", a.len()),
                            None => "full".to_string(),
                        }
                    );
                    let inputs = ws.warm_inputs(affected);
                    let file_count = inputs.files.paths.len();
                    ws.warm_in_flight = true;
                    spawn_warm(inputs, warm_tx.clone(), wake_tx.clone());
                    begin_warm_progress(&connection, &mut progress_counter, client.progress, &mut warm_progress_token, file_count);
                }
            }

            log::debug!("Phase 4 complete in {:.1?}", phase4_start.elapsed());
            if let Some(ref token) = analysis_token {
                send_progress(&connection, token, WorkDoneProgress::End(WorkDoneProgressEnd {
                    message: Some("Ready".to_string()),
                }));
            }

            // Ask the editor to re-pull diagnostics, inlay hints, and semantic
            // tokens after Phase 4 reanalysis.  Inlay hints are shifted and
            // semantic tokens are suppressed while the document has pending edits
            // (to prevent stale positions causing visual jumps / wrong
            // highlights), so a refresh is needed to restore them once
            // re-analysis completes.  Code lenses only need a refresh after
            // workspace rebuilds (cross-file state), which the loop queues for
            // every rebuild (`rebuilt_since_refresh`).  These are queued, not sent
            // now: the loop flushes the merged set once no dirty docs remain
            // (see the idle-flush above) so a rebuild storm collapses to one
            // refresh burst.
            queue_refresh(
                &mut owed_refresh,
                false, client.semantic_tokens_refresh,
                client.inlay_hint_refresh,
                client.diagnostic_refresh,
            );

            // Push diagnostics after Phase 4 for push-only clients.
            // Pull-model clients (Neovim, VS Code) get fresh diagnostics
            // via the workspace/diagnostic/refresh request above, which
            // triggers them to re-pull textDocument/diagnostic. Pushing
            // publishDiagnostics as well would cause doubled diagnostics
            // because push and pull use separate namespaces in Neovim.
            if !client.diagnostic_refresh {
                for uri_str in &dirty_uris {
                    if let Ok(uri) = lsp_types::Uri::from_str(uri_str)
                        && let Some(doc) = documents.get_mut(uri_str)
                        // Skip if a didChange arrived during Phase 4 processing
                        // (via drain_pending_requests). That handler already pushed
                        // line-shifted diagnostics; overwriting with unshifted
                        // Phase 4 positions would briefly show wrong locations.
                        && doc.pending_line_delta.is_none()
                    {
                        push_fresh_diagnostics(&connection, &uri, doc, &ws);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Server→client `workspace/*/refresh` requests owed to the editor, coalesced so
/// a burst collapses into a single set of requests. LSP4IJ (IntelliJ) submits one
/// non-blocking read action per open editor for *each* refresh and errors ("Too
/// many non-blocking read actions submitted at once") once 32 pile up, so firing
/// several refreshes back-to-back — as a workspace-rebuild storm on project load
/// did — is what triggered that error. The kinds are merged here and flushed once
/// the workspace goes idle, bounding the concurrent read-action count.
#[derive(Default, Clone, Copy)]
struct OwedRefresh {
    code_lens: bool,
    semantic_tokens: bool,
    inlay_hint: bool,
    diagnostic: bool,
}

impl OwedRefresh {
    fn any(self) -> bool {
        self.code_lens || self.semantic_tokens || self.inlay_hint || self.diagnostic
    }
}

/// Merge refresh kinds into the owed set. The main loop flushes them (via
/// [`send_refresh_requests`]) the next time no dirty documents remain, so several
/// bursts queued during a re-analysis storm collapse into one. See [`OwedRefresh`].
fn queue_refresh(
    owed: &mut OwedRefresh,
    code_lens: bool,
    semantic_tokens: bool,
    inlay_hint: bool,
    diagnostic: bool,
) {
    owed.code_lens |= code_lens;
    owed.semantic_tokens |= semantic_tokens;
    owed.inlay_hint |= inlay_hint;
    owed.diagnostic |= diagnostic;
}

/// Send workspace refresh requests (server→client) so the editor re-requests
/// code lenses, semantic tokens, inlay hints, and diagnostics with fresh data.
fn send_refresh_requests(
    connection: &Connection,
    progress_counter: &mut i32,
    code_lens: bool,
    semantic_tokens: bool,
    inlay_hint: bool,
    diagnostic: bool,
) {
    if code_lens {
        *progress_counter += 1;
        let req = Request::new(
            RequestId::from(*progress_counter),
            "workspace/codeLens/refresh".to_string(),
            serde_json::Value::Null,
        );
        let _ = connection.sender.send(Message::Request(req));
    }
    if semantic_tokens {
        *progress_counter += 1;
        let req = Request::new(
            RequestId::from(*progress_counter),
            "workspace/semanticTokens/refresh".to_string(),
            serde_json::Value::Null,
        );
        let _ = connection.sender.send(Message::Request(req));
    }
    if inlay_hint {
        *progress_counter += 1;
        let req = Request::new(
            RequestId::from(*progress_counter),
            "workspace/inlayHint/refresh".to_string(),
            serde_json::Value::Null,
        );
        let _ = connection.sender.send(Message::Request(req));
    }
    if diagnostic {
        *progress_counter += 1;
        let req = Request::new(
            RequestId::from(*progress_counter),
            "workspace/diagnostic/refresh".to_string(),
            serde_json::Value::Null,
        );
        let _ = connection.sender.send(Message::Request(req));
    }
}

/// Handle the messages that arrived while Phase 4 re-analyzes files, so the
/// editor isn't kept waiting for the whole cycle. Like a main-loop batch: each
/// notification is applied as it is read, then Phase 2 runs for the requests and
/// they are answered — a completion typed meanwhile from the text its edit left.
/// An applied `didChange` restarts the debounce. Returns whether the client asked
/// to shut down.
fn drain_pending_requests(
    connection: &Connection,
    documents: &mut HashMap<String, Document>,
    ws: &mut WorkspaceState,
    client: &ClientSupport,
    progress_counter: &mut i32,
    bg: &BackgroundChannels,
    last_dirty_at: &mut Option<Instant>,
) -> bool {
    let mut requests = Vec::new();
    for msg in connection.receiver.try_iter() {
        match msg {
            Message::Request(req) if req.method == "shutdown" => {
                let _ = connection.sender.send(Message::Response(Response::new_ok(req.id, ())));
                return true;
            }
            Message::Request(req) => requests.push(req),
            Message::Notification(not) => {
                if not.method == "textDocument/didChange" {
                    *last_dirty_at = Some(Instant::now());
                }
                serve_notification(connection, documents, ws, not, client, progress_counter, bg);
            }
            Message::Response(_) => {}
        }
    }
    analyze_current_text_for(&requests, documents, ws);
    for req in requests {
        serve_request(connection, documents, ws, req, client);
    }
    false
}

/// Handle a notification. A panic it doesn't contain itself (as it does each
/// file's analysis and each edit) is logged and reported against its document.
fn serve_notification(
    connection: &Connection,
    documents: &mut HashMap<String, Document>,
    ws: &mut WorkspaceState,
    not: Notification,
    client: &ClientSupport,
    progress_counter: &mut i32,
    bg: &BackgroundChannels,
) {
    let path = isolation::message_path(&not.params);
    let task = Task::Other(format!("handling {}", not.method));
    contain(path.as_deref(), task, || {
        handle_notification(connection, documents, ws, not, &None, client, progress_counter, bg);
    });
}

/// Answer a request. A panic costs only its response: it is answered with an
/// error, and logged and reported against its document.
fn serve_request(
    connection: &Connection,
    documents: &mut HashMap<String, Document>,
    ws: &mut WorkspaceState,
    req: Request,
    client: &ClientSupport,
) {
    let id = req.id.clone();
    let method = req.method.clone();
    let path = isolation::message_path(&req.params);
    if contain(path.as_deref(), Task::Request(method.clone()), || handle_request(connection, documents, ws, req, client)).is_none() {
        let file = path.map(|path| format!(" for {}", path.display())).unwrap_or_default();
        let message = format!("wowlua_ls hit an internal error answering {method}{file}; see the language server's log");
        let _ = connection.sender.send(Message::Response(Response::new_err(id, lsp_server::ErrorCode::RequestFailed as i32, message)));
    }
}

/// Phase 2: analyze the unapplied text (`pending_text`) of the document each
/// completion or signatureHelp request reads, since they answer the trigger
/// character the user just typed. Every other request is served from the
/// analysis of the previous text until Phase 4 catches up. The documents stay
/// dirty: Phase 4 still rebuilds the workspace and publishes diagnostics once
/// typing pauses. Publishing here, mid-keystroke, would make warnings flicker,
/// and skipping the rebuild keeps it off the completion's latency.
fn analyze_current_text_for(requests: &[Request], documents: &mut HashMap<String, Document>, ws: &WorkspaceState) {
    for req in requests {
        if !matches!(req.method.as_str(), "textDocument/completion" | "textDocument/signatureHelp") {
            continue;
        }
        let Some(uri_str) = req.params.get("textDocument")
            .and_then(|td| td.get("uri"))
            .and_then(|uri| uri.as_str())
        else { continue };
        // No pending text once its current text has been analyzed.
        let Some(doc) = documents.get(uri_str) else { continue };
        if doc.toc.is_some() { continue; }
        let Some(text) = doc.pending_text.clone() else { continue };
        let Ok(uri) = lsp_types::Uri::from_str(uri_str) else { continue };
        let _wg = watchdog::WorkGuard::new(format!("analyze (interactive) {uri_str}"));
        let path = uri_to_abs_path(&uri);
        let doc = match contain(path.as_deref(), Task::Analysis, || {
            let tree = parse_lua(&text);
            let analysis = analyze_lua_parsed(&uri, &ws.pre_globals, &ws.configs, &tree);
            (tree, analysis)
        }) {
            Some((tree, analysis)) => Document { text, pending_text: None, analysis: Some(analysis), tree: Some(tree), toc: None, plugin_diags: Vec::new(), dirty: true, ws_generation: ws.ws_generation, pending_line_delta: None, pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false },
            // Still dirty, so Phase 4 scans the edit for the workspace (and finds
            // the analysis panics too).
            None => Document { dirty: true, ..Document::failed(text, ws.ws_generation) },
        };
        documents.insert(uri_str.to_string(), doc);
    }
}

fn send_response(connection: &Connection, id: RequestId, result: &impl serde::Serialize) {
    let Ok(result) = serde_json::to_value(result) else { return };
    let resp = Response { id, result: Some(result), error: None };
    let _ = connection.sender.send(Message::Response(resp));
}

fn with_doc_at_position<F, R>(
    documents: &HashMap<String, Document>,
    uri: &lsp_types::Uri,
    position: Position,
    f: F,
) -> Option<R>
where
    F: FnOnce(&Document, &SyntaxTree, &AnalysisResult, u32) -> Option<R>,
{
    let doc = documents.get(&uri.to_string())?;
    let tree = doc.tree.as_ref()?;
    let analysis = doc.analysis.as_ref()?;
    let offset = crate::lsp::lsp_position_to_offset(&doc.text, position.line, position.character, use_utf8());
    f(doc, tree, analysis, offset)
}

/// Access a TOC document at a given position, consuming pending text if needed.
fn with_toc_doc_at_position<F, R>(
    documents: &mut HashMap<String, Document>,
    uri: &lsp_types::Uri,
    position: Position,
    f: F,
) -> Option<R>
where
    F: FnOnce(&crate::toc::TocDocument, &str, u32) -> Option<R>,
{
    let uri_str = uri.to_string();
    // Consume pending_text for TOC docs on-demand (they're cheap to re-parse)
    if let Some(doc) = documents.get_mut(&uri_str)
        && doc.toc.is_some()
        && let Some(new_text) = doc.pending_text.take()
    {
        let toc = crate::toc::parse_toc(&new_text);
        doc.text = new_text;
        doc.toc = Some(toc);
        doc.dirty = false;
    }
    let doc = documents.get(&uri_str)?;
    let toc = doc.toc.as_ref()?;
    let offset = crate::lsp::lsp_position_to_offset(&doc.text, position.line, position.character, use_utf8());
    f(toc, &doc.text, offset)
}

/// Re-scan a file's workspace globals and rebuild PreResolvedGlobals if they changed.
/// Takes a pre-parsed syntax root to avoid double-parsing.
/// Returns true if a rebuild occurred.
/// Outcome of `maybe_rebuild_workspace`, describing how much of the workspace
/// diagnostic cache needs to be re-warmed.
enum RebuildScope {
    /// No semantic change — no rebuild happened.
    None,
    /// A rebuild happened and the change is limited to the named declarations
    /// (classes/globals/aliases). The warm can be incremental: only files in the
    /// reverse-dependency closure of these names need re-analysis.
    Incremental(HashSet<String>),
    /// A rebuild happened but the change isn't cleanly name-diffable (defclass /
    /// self-field / event changes). The whole workspace must be re-warmed.
    Full,
}

fn cast_req<R>(req: Request) -> Result<(RequestId, R::Params), ExtractError<Request>>
where
    R: lsp_types::request::Request,
    R::Params: serde::de::DeserializeOwned,
{
    req.extract(R::METHOD)
}

fn cast_not<N>(not: Notification) -> Result<N::Params, ExtractError<Notification>>
where
    N: lsp_types::notification::Notification,
    N::Params: serde::de::DeserializeOwned,
{
    not.extract(N::METHOD)
}

/// Placeholder name inserted into the document for the extracted variable.
const EXTRACTED_VAR_NAME: &str = "newVar";
/// Placeholder name inserted into the document for the extracted function.
const EXTRACTED_FUNC_NAME: &str = "newFunction";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::{AnnotationType, Visibility};

    fn empty_class(name: &str) -> ClassDecl {
        ClassDecl::for_test(name)
    }

    fn tok(start: u32, length: u32) -> RawSemanticToken {
        RawSemanticToken { start, length, token_type: 0, modifiers: 0 }
    }

    // Regression: clients that send only `workspaceFolders` and omit the
    // deprecated `rootUri` (the IntelliJ platform LSP client / PhpStorm), or that
    // attach a second project as an extra folder, must still get every root
    // scanned. Without this the startup scan covered zero or only one root and
    // cross-file classes/types in the unscanned folders were reported undefined.
    #[test]
    fn workspace_roots_union_root_uri_and_folders() {
        let resolve_workspace_roots = |root_uri, folders| prune_nested_roots(workspace_folder_paths(root_uri, folders));
        let folder = |p: &str| lsp_types::WorkspaceFolder {
            uri: lsp_types::Uri::from_str(&format!("file://{p}")).unwrap(),
            name: p.rsplit('/').next().unwrap().to_string(),
        };
        let pb = PathBuf::from;

        // rootUri absent, one folder -> that folder is the single root.
        let folders = vec![folder("/tmp/MyAddon")];
        assert_eq!(resolve_workspace_roots(None, Some(&folders)), vec![pb("/tmp/MyAddon")]);

        // Multiple folders (attached project) -> all scanned, order preserved.
        let two = vec![folder("/tmp/MyAddon"), folder("/tmp/OtherAddon")];
        assert_eq!(
            resolve_workspace_roots(None, Some(&two)),
            vec![pb("/tmp/MyAddon"), pb("/tmp/OtherAddon")],
        );

        // rootUri present -> primary (first), then any additional folders, deduped
        // (the folder equal to rootUri is not repeated).
        let root_uri = lsp_types::Uri::from_str("file:///tmp/MyAddon").unwrap();
        assert_eq!(
            resolve_workspace_roots(Some(&root_uri), Some(&two)),
            vec![pb("/tmp/MyAddon"), pb("/tmp/OtherAddon")],
        );

        // rootUri not among the folders -> it leads, folders follow.
        let other_root = lsp_types::Uri::from_str("file:///tmp/Root").unwrap();
        assert_eq!(
            resolve_workspace_roots(Some(&other_root), Some(&folders)),
            vec![pb("/tmp/Root"), pb("/tmp/MyAddon")],
        );

        // A folder nested inside the rootUri ancestor is pruned — the ancestor's
        // scan covers it and is_workspace_source still accepts its files. Prevents walking
        // the overlapping subtree (and re-running configs.try_load) twice.
        let nested = vec![folder("/tmp/Root/Sub")];
        assert_eq!(
            resolve_workspace_roots(Some(&other_root), Some(&nested)),
            vec![pb("/tmp/Root")],
        );
        // Sibling-prefix paths are NOT nested (component-wise, not string prefix).
        let sibling = vec![folder("/tmp/RootTwo")];
        assert_eq!(
            resolve_workspace_roots(Some(&other_root), Some(&sibling)),
            vec![pb("/tmp/Root"), pb("/tmp/RootTwo")],
        );

        // Neither set -> no roots.
        assert!(resolve_workspace_roots(None, None).is_empty());
    }

    // A file under any workspace root is a workspace source, so the incremental
    // rebuild (`maybe_rebuild_workspace`) fires for edits in an attached second
    // folder. Outside every root, only a file the scan read is.
    #[test]
    fn workspace_source_under_any_root_or_scanned() {
        let mut ws = WorkspaceState::for_test(None);
        ws.roots = vec![PathBuf::from("/tmp/FirstAddon"), PathBuf::from("/tmp/SecondAddon")];
        let in_second = Path::new("/tmp/SecondAddon/Config/config.lua");
        assert!(is_workspace_source(in_second, &ws));
        // Outside every root -> rejected, unless the scan read it.
        let outside = Path::new("/tmp/Elsewhere/x.lua");
        assert!(!is_workspace_source(outside, &ws));
        ws.ws_file_globals.insert(outside.to_path_buf(), Vec::new());
        assert!(is_workspace_source(outside, &ws));
        // No roots -> nothing unscanned is.
        ws.roots.clear();
        assert!(!is_workspace_source(in_second, &ws));
    }

    // The scan also walks `library` folders outside the roots, so a file created
    // in one since is a workspace source too; an ignored file under a root isn't.
    #[test]
    fn workspace_source_in_library_outside_root_but_not_ignored() {
        let dir = std::env::temp_dir().join(format!("wowlua_ws_source_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let addon = dir.join("Addon");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::create_dir_all(dir.join("Types")).unwrap();
        std::fs::write(addon.join(".wowluarc.json"), r#"{ "library": ["../Types"], "ignore": ["Build"] }"#).unwrap();
        let mut ws = WorkspaceState::for_test(Some(addon.clone()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);

        assert!(is_workspace_source(&addon.join("New.lua"), &ws));
        assert!(is_workspace_source(&dir.join("Types").join("New.lua"), &ws));
        assert!(!is_workspace_source(&dir.join("Elsewhere").join("New.lua"), &ws));
        assert!(!is_workspace_source(&addon.join("Build").join("New.lua"), &ws));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // Regression: refresh requests must *merge* into one owed set, not overwrite.
    // A workspace-rebuild storm queues several bursts across consecutive Phase 4
    // cycles (rebuild path: code-lens+semantic+inlay+diag; non-rebuild path:
    // semantic+inlay+diag; warm/meta path: diag only). The loop flushes
    // `owed_refresh` exactly once when the workspace goes idle, so every kind
    // queued during the storm has to survive in that single set — collapsing what
    // would otherwise be N separate refresh bursts and keeping LSP4IJ (IntelliJ)
    // from piling up >32 concurrent per-editor read actions.
    #[test]
    fn queue_refresh_merges_into_single_owed_set() {
        // A kind never queued stays unset (no spurious refresh).
        let mut only_diag = OwedRefresh::default();
        queue_refresh(&mut only_diag, false, false, false, true);
        assert!(only_diag.diagnostic);
        assert!(!only_diag.code_lens && !only_diag.semantic_tokens && !only_diag.inlay_hint);

        // Several bursts across a rebuild storm accumulate into one owed set.
        let mut owed = OwedRefresh::default();
        assert!(!owed.any(), "nothing queued yet");
        queue_refresh(&mut owed, false, true, true, true); // non-rebuild Phase 4
        queue_refresh(&mut owed, false, false, false, true); // warm completion
        queue_refresh(&mut owed, true, true, true, true); // rebuild Phase 4 adds code lens
        assert!(owed.code_lens && owed.semantic_tokens && owed.inlay_hint && owed.diagnostic);

        // The idle flush drains the set; the next storm starts clean.
        let flushed = std::mem::take(&mut owed);
        assert!(flushed.any());
        assert!(!owed.any(), "owed reset after flush");
    }

    #[test]
    fn encode_delta_same_line_and_across_newlines() {
        //  col:   0         1
        //         0123456789012345
        //  ln 0:  local a = b
        //         ^5     ^1   ^1
        //  ln 1:  print(a)
        //         ^5
        let text = "local a = b\nprint(a)\n";
        let raw = vec![
            tok(0, 5),   // "local" line 0 col 0
            tok(6, 1),   // "a"     line 0 col 6
            tok(10, 1),  // "b"     line 0 col 10
            tok(12, 5),  // "print" line 1 col 0
            tok(18, 1),  // "a"     line 1 col 6
        ];
        let out = encode_semantic_tokens(&raw, text);
        let got: Vec<_> = out.data.iter()
            .map(|t| (t.delta_line, t.delta_start, t.length))
            .collect();
        assert_eq!(got, vec![
            (0, 0, 5),  // "local" — first token
            (0, 6, 1),  // "a"     — same line, +6 cols
            (0, 4, 1),  // "b"     — same line, +4 cols
            (1, 0, 5),  // "print" — next line, reset to col 0
            (0, 6, 1),  // "a"     — same line, +6 cols
        ]);
    }

    // Guards a `debug_assert!`, which is compiled out under `cargo test
    // --release` (debug-assertions off), so only run when assertions are present.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "semantic tokens out of order")]
    fn encode_panics_on_unsorted_tokens() {
        let text = "abcdef";
        let raw = vec![tok(2, 1), tok(0, 1)];
        let _ = encode_semantic_tokens(&raw, text);
    }

    /// Regression: `WorkspaceState::rebuild` used to merge defclass-discovered data
    /// into a matching `@class` overlay but drop `field_built_names`. That map
    /// carries per-subclass `@built-name` overrides (e.g. `_STATE_SCHEMA →
    /// SubclassState`), and losing it meant pre_globals Pass 3c couldn't
    /// substitute the subclass's built type into inherited fields — so field
    /// access on the subclass's schema (like `self._state.selectedGroup`)
    /// resolved against the parent's schema and missed diagnostics.
    #[test]
    fn merge_preserves_all_defclass_data_into_overlay() {
        let overlay = ClassDecl {
            fields: vec![("shared".to_string(), AnnotationType::Simple("string".to_string()), Visibility::Public)],
            ..empty_class("Child")
        };
        let defclass = ClassDecl {
            parents: vec!["Parent".to_string()],
            fields: vec![
                ("shared".to_string(), AnnotationType::Simple("number".to_string()), Visibility::Public),
                ("new".to_string(), AnnotationType::Simple("boolean".to_string()), Visibility::Public),
            ],
            constraint_type_arg_subs: vec![("Class".to_string(), vec!["Parent".to_string()])],
            field_built_names: HashMap::from_iter([("_SCHEMA".to_string(), "ChildSchema".to_string())]),
            field_ranges: HashMap::from_iter([("_SCHEMA".to_string(), (10u32, 20u32))]),
            field_paths: HashMap::from_iter([("_SCHEMA".to_string(), PathBuf::from("child.lua"))]),
            ..empty_class("Child")
        };

        let merged = merge_defclass_into_overlays(vec![overlay], &[], vec![&defclass]);
        assert_eq!(merged.len(), 1, "colliding-name entry should merge, not duplicate");
        let child = &merged[0];

        assert_eq!(
            child.field_built_names.get("_SCHEMA").map(|s| s.as_str()),
            Some("ChildSchema"),
            "field_built_names must survive the merge (Pass 3c substitution depends on this)",
        );
        assert!(child.parents.contains(&"Parent".to_string()));
        assert_eq!(child.constraint_type_arg_subs, vec![("Class".to_string(), vec!["Parent".to_string()])]);
        assert_eq!(child.field_ranges.get("_SCHEMA"), Some(&(10u32, 20u32)));
        assert_eq!(child.field_paths.get("_SCHEMA"), Some(&PathBuf::from("child.lua")));

        // On field name collision, overlay wins (explicit @field annotation beats defclass-inferred type).
        let shared = child.fields.iter().find(|(n, _, _)| n == "shared").expect("shared field must exist");
        assert!(matches!(&shared.1, AnnotationType::Simple(s) if s == "string"),
            "overlay field type must win on name collision");
        assert!(child.fields.iter().any(|(n, _, _)| n == "new"), "non-colliding defclass field must be added");
    }

    /// End-to-end go-to-definition wiring for FrameEvents. `test-query` only prints
    /// the raw ExternalLocation path; the actual LSP path runs through
    /// `LocationResolver`, which reads the embedded file-contents blob and
    /// returns None if the file key is missing. This asserts both a documented event
    /// (UNIT_AURA, from APIDocumentation with payload) and a payload-less
    /// FrameXML-only event (CRAFT_SHOW) have an event_location pointing at an
    /// embedded file, and that `LocationResolver` actually produces a
    /// navigable location.
    #[test]
    fn frame_event_definition_resolves_through_embedded_blob() {
        let stubs = match load_precomputed_stubs() {
            Ok(s) => s,
            Err(_) => return, // No embedded stubs in this build configuration — skip.
        };
        let pre = &stubs.pre_globals;
        let contents = stub_file_contents();

        for event in ["UNIT_AURA", "CRAFT_SHOW"] {
            let loc = pre
                .event_locations
                .get("FrameEvent")
                .and_then(|m| m.get(event))
                .unwrap_or_else(|| panic!("no event_location for {event}"));

            let key = loc.path.to_string_lossy();
            assert!(
                contents.contains_key(key.as_ref()),
                "embedded file blob is missing key {key:?} for event {event} — go-to-definition would silently return None",
            );

            let def = LocationResolver::default().resolve(loc, pre);
            assert!(
                def.is_some(),
                "LocationResolver returned None for {event} (path {key:?})",
            );
        }
    }

    /// Type hierarchy on a built-in class resolves its declaration through the
    /// embedded blob, like go-to-definition: stub class paths are embedded-file
    /// keys, not files on disk, so reading them directly found nothing.
    #[test]
    fn stub_class_type_hierarchy_item_resolves_through_embedded_blob() {
        let Ok(stubs) = load_precomputed_stubs() else { return };
        let mut ws = WorkspaceState::for_test(None);
        ws.pre_globals = Arc::new(stubs.pre_globals);
        ws.stub_scan = stubs.scan_index;

        let item = build_type_hierarchy_item_for_class("Frame", &HashMap::default(), &ws)
            .expect("the built-in Frame class must yield a type hierarchy item");
        let path = uri_to_abs_path(&item.uri).expect("item URI is a file path");
        assert!(path.starts_with(stub_materialize_dir()), "item must point at the materialized stub file, got {path:?}");
        let text = std::fs::read_to_string(&path).unwrap();
        let line = text.lines().nth(item.range.start.line as usize).unwrap_or_default();
        assert_eq!(line.split_whitespace().take(2).collect::<Vec<_>>(), ["---@class", "Frame"], "range must cover the declaration, got {line:?}");
    }

    /// A hover's link to a built-in type opens the materialized stub file at the
    /// type's declaration, as go-to-definition does.
    #[test]
    fn hover_links_reach_stub_declarations() {
        let Ok(stubs) = load_precomputed_stubs() else { return };
        let mut ws = WorkspaceState::for_test(None);
        ws.pre_globals = Arc::new(stubs.pre_globals);
        ws.stub_scan = stubs.scan_index;

        let uri = lsp_types::Uri::from_str("file:///tmp/wowlua-hover-links-test/Frame.lua").unwrap();
        for (class, text) in [
            ("Frame", "local frame = CreateFrame(\"Frame\")\n"),
            ("GameTooltip", "---@type GameTooltip\nlocal frame = nil\n"),
        ] {
            let (tree, analysis) = analyze_lua(&uri, text, &ws.pre_globals, &ws.configs);
            let hover = analysis.hover_at(&tree, text.find("frame").unwrap() as u32).expect("hover on the local");
            let documents = HashMap::default();
            let value = match lua_hover(&hover, &analysis, &uri, text, &documents).contents {
                HoverContents::Markup(markup) => markup.value,
                other => panic!("expected markdown, got {other:?}"),
            };

            let links = value.rsplit_once("Go to: ").expect("the hover has links").1;
            let (_, url) = links.split_once(&format!("[`{class}`](")).unwrap_or_else(|| panic!("{class} is linked: {links}"));
            let (url, _) = url.split_once(')').unwrap();
            let (file, line) = url.rsplit_once("#L").unwrap();
            let path = uri_to_abs_path(&lsp_types::Uri::from_str(file).unwrap()).expect("a file URI");
            assert!(path.starts_with(stub_materialize_dir()), "{class} must link into the materialized stubs, got {path:?}");
            let stub_text = std::fs::read_to_string(&path).unwrap();
            let line: usize = line.parse().unwrap();
            let declaration = stub_text.lines().nth(line - 1).unwrap_or_default();
            assert_eq!(declaration.split_whitespace().take(2).collect::<Vec<_>>(), ["---@class", class], "got {declaration:?}");
        }
    }

    /// A `@see` naming a built-in function links to its line in the materialized stubs.
    #[test]
    fn hover_see_links_reach_stub_functions() {
        let Ok(stubs) = load_precomputed_stubs() else { return };
        let mut ws = WorkspaceState::for_test(None);
        ws.pre_globals = Arc::new(stubs.pre_globals);
        ws.stub_scan = stubs.scan_index;

        let uri = lsp_types::Uri::from_str("file:///tmp/wowlua-hover-links-test/See.lua").unwrap();
        let text = "--- @see CreateFrame\n--- @see assert\nlocal function make() end\n";
        let (tree, analysis) = analyze_lua(&uri, text, &ws.pre_globals, &ws.configs);
        let hover = analysis.hover_at(&tree, text.find("make").unwrap() as u32).expect("hover on the function");
        let HoverContents::Markup(markup) = lua_hover(&hover, &analysis, &uri, text, &HashMap::default()).contents else {
            panic!("expected markdown");
        };
        for name in ["CreateFrame", "assert"] {
            let (_, url) = markup.value.split_once(&format!("@*see* [`{name}`](")).unwrap_or_else(|| panic!("{name} is linked: {}", markup.value));
            let (file, line) = url.split_once(')').unwrap().0.rsplit_once("#L").unwrap();
            let path = uri_to_abs_path(&lsp_types::Uri::from_str(file).unwrap()).expect("a file URI");
            let stub_text = std::fs::read_to_string(&path).unwrap();
            let declaration = stub_text.lines().nth(line.parse::<usize>().unwrap() - 1).unwrap_or_default();
            assert!(declaration.contains(&format!("function {name}(")), "got {declaration:?}");
        }
    }

    /// Another file's `@see` can name a FrameXML function, as this file's own can.
    #[test]
    fn hover_see_links_reach_framexml_from_another_file() {
        let Ok(stubs) = load_precomputed_stubs() else { return };
        let tmp = std::env::temp_dir().join(format!("wowlua_hover_see_framexml_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("defs.lua"), "---@see GameTooltip_Hide\nfunction SeeFrameXml() end\n").unwrap();
        let user = tmp.join("user.lua");
        let text = "SeeFrameXml()\n";
        std::fs::write(&user, text).unwrap();
        let mut ws = WorkspaceState::for_test(Some(tmp.clone()));
        ws.stub_pre_globals = Arc::new(stubs.pre_globals);
        ws.stub_scan = stubs.scan_index;
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let uri = abs_path_to_uri(&user).unwrap();
        let (tree, analysis) = analyze_lua(&uri, text, &ws.pre_globals, &ws.configs);
        let hover = analysis.hover_at(&tree, 2).expect("hover on the call");
        let HoverContents::Markup(markup) = lua_hover(&hover, &analysis, &uri, text, &HashMap::default()).contents else {
            panic!("expected markdown");
        };
        assert!(markup.value.contains("@*see* [`GameTooltip_Hide`]("), "{}", markup.value);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Call hierarchy from a prepared item: the incoming/outgoing requests find the
    /// function again from the offset the item stores, which was the definition's
    /// start (where nothing resolves), so both always came back empty. An outgoing
    /// call into a built-in function reaches its stub declaration through the
    /// embedded blob, like go-to-definition.
    #[test]
    fn call_hierarchy_expands_local_and_stub_calls() {
        let Ok(stubs) = load_precomputed_stubs() else { return };
        let mut ws = WorkspaceState::for_test(None);
        ws.pre_globals = Arc::new(stubs.pre_globals);
        ws.stub_scan = stubs.scan_index;

        let uri = lsp_types::Uri::from_str("file:///tmp/wowlua-call-hierarchy-test/Caller.lua").unwrap();
        let text = "local function Helper()\n  return 1\nend\n\nlocal function Build()\n  Helper()\n  return CreateFrame(\"Frame\")\nend\n";
        let (tree, analysis) = analyze_lua(&uri, text, &ws.pre_globals, &ws.configs);
        // Items as `textDocument/prepareCallHierarchy` builds them.
        let item_for = |name: &str| {
            let (func_idx, display) = analysis.call_hierarchy_item_at(&tree, text.find(name).unwrap() as u32).unwrap();
            build_call_hierarchy_item(&analysis, func_idx, &display, &uri, text, Some(&tree)).unwrap()
        };
        let (helper, build) = (item_for("Helper"), item_for("Build"));
        let mut documents = HashMap::default();
        documents.insert(uri.to_string(), Document { analysis: Some(analysis), tree: Some(tree), ..pending_stub_doc(text, 0) });

        let incoming = handle_incoming_calls(&helper, &documents, &ws).unwrap();
        assert!(incoming.iter().any(|call| call.from.name == "Build"), "Helper is called from Build");

        let outgoing = handle_outgoing_calls(&build, &documents).unwrap();
        assert!(outgoing.iter().any(|call| call.to.name == "Helper"), "Build calls Helper");
        let target = &outgoing.iter().find(|call| call.to.name == "CreateFrame").expect("Build calls CreateFrame").to;
        let path = uri_to_abs_path(&target.uri).expect("target URI is a file path");
        assert!(path.starts_with(stub_materialize_dir()), "target must be the materialized stub file, got {path:?}");
        let stub_text = std::fs::read_to_string(&path).unwrap();
        let line = stub_text.lines().nth(target.range.start.line as usize).unwrap_or_default();
        assert!(line.starts_with("function CreateFrame("), "range must cover the declaration, got {line:?}");
        let data = target.data.as_ref().expect("target carries data");
        assert_eq!(data["uri"].as_str(), Some(target.uri.as_str()));
        // Like a local item's, the target's offset is the function name.
        let offset = data["offset"].as_u64().expect("target offset") as usize;
        assert!(stub_text[offset..].starts_with("CreateFrame("), "offset must be the name");
    }

    /// The item of a global function another workspace file declares points at
    /// its name, so it expands like any other. The language server's own build of
    /// the workspace index once left the name out, pointing the item at
    /// `function`, so asking for its callers answered nothing.
    #[test]
    fn call_hierarchy_expands_workspace_functions() {
        let dir = std::env::temp_dir().join(format!("wowlua_call_hierarchy_ws_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (main, lib) = (dir.join("Main.lua"), dir.join("Lib.lua"));
        std::fs::write(&main, "function MainRun()\n    print(LibGreet(\"you\"))\nend\n").unwrap();
        std::fs::write(&lib, "function LibGreet(name)\n    return name\nend\n").unwrap();
        let ws = build_ws_for_dir(&dir);
        let (main_uri, main_doc) = open_doc(&ws, &main);
        let (lib_uri, lib_doc) = open_doc(&ws, &lib);
        let (analysis, tree) = (main_doc.analysis.as_ref().unwrap(), main_doc.tree.as_ref().unwrap());
        let (func_idx, display) = analysis.call_hierarchy_item_at(tree, main_doc.text.find("MainRun").unwrap() as u32).unwrap();
        let run = build_call_hierarchy_item(analysis, func_idx, &display, &main_uri, &main_doc.text, Some(tree)).unwrap();
        let mut documents = HashMap::default();
        documents.insert(main_uri.to_string(), main_doc);
        documents.insert(lib_uri.to_string(), lib_doc);

        let outgoing = handle_outgoing_calls(&run, &documents).unwrap();
        let greet = &outgoing.iter().find(|call| call.to.name == "LibGreet").expect("MainRun calls LibGreet").to;
        assert_eq!(greet.uri, lib_uri);
        let offset = greet.data.as_ref().unwrap()["offset"].as_u64().unwrap() as usize;
        assert!(documents[lib_uri.as_str()].text[offset..].starts_with("LibGreet("), "the item's offset is the name");
        let incoming = handle_incoming_calls(greet, &documents, &ws).unwrap();
        let callers: Vec<&str> = incoming.iter().map(|call| call.from.name.as_str()).collect();
        assert_eq!(callers, vec!["MainRun"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pending_stub_doc(text: &str, stub_open_seq: u64) -> Document {
        Document {
            text: text.to_string(),
            pending_text: None,
            analysis: None,
            tree: None,
            toc: None,
            plugin_diags: Vec::new(),
            dirty: false,
            ws_generation: 0,
            pending_line_delta: None,
            pending_edit_map: None,
            cached_diagnostics: None,
            stub_open_seq,
            failure: None,
            ignored: false,
        }
    }

    /// Regression: stub / `@meta` files opened via go-to-definition are parsed +
    /// analyzed on a background thread, leaving `analysis: None` until it lands.
    /// A navigation request that arrives first — IntelliJ fires them eagerly the
    /// instant the file opens — used to fall through `with_doc_at_position` to an
    /// empty result, surfacing as "Cannot find declaration to go to" when doing
    /// go-to-definition WITHIN the stub file. `ensure_stub_doc_analyzed` analyzes
    /// such a doc synchronously on demand so the query gets a real answer.
    #[test]
    fn ensure_stub_doc_analyzed_warms_pending_background_stub() {
        let ws = WorkspaceState::for_test(None);
        let uri = lsp_types::Uri::from_str("file:///tmp/wowlua-ls-stubs/Test.lua").unwrap();
        let text = "local x = 1\nlocal y = x\n";
        // A stub-path file never publishes, so these are inert here (the publish
        // branch is gated on `!is_stub_path`); they just satisfy the signature.
        let (connection, _client_conn) = Connection::memory();
        let client = ClientSupport::default();

        // A pending background stub doc (stub_open_seq != 0, analysis None) is
        // warmed in place.
        let mut documents = HashMap::default();
        documents.insert(uri.to_string(), pending_stub_doc(text, 7));
        ensure_stub_doc_analyzed(&connection, &mut documents, &uri, &ws, &client);
        let doc = &documents[&uri.to_string()];
        assert!(doc.analysis.is_some(), "pending stub doc must be analyzed on demand");
        assert!(doc.tree.is_some(), "pending stub doc must be parsed on demand");

        // And go-to-definition WITHIN the stub file now resolves: the `x` in
        // `local y = x` points back to the `local x` definition.
        let tree = doc.tree.as_ref().unwrap();
        let analysis = doc.analysis.as_ref().unwrap();
        let use_offset = text.find("x\n").unwrap() as u32;
        let def = analysis.definition_at(tree, use_offset);
        assert!(
            matches!(def, Some(DefinitionResult::Local(_))),
            "navigation within the warmed stub file must resolve to the local definition",
        );

        // Shebang / ignored docs carry analysis None with stub_open_seq == 0 on
        // purpose — they must be left untouched.
        let mut documents = HashMap::default();
        documents.insert(uri.to_string(), pending_stub_doc(text, 0));
        ensure_stub_doc_analyzed(&connection, &mut documents, &uri, &ws, &client);
        assert!(
            documents[&uri.to_string()].analysis.is_none(),
            "non-background docs (stub_open_seq == 0) must not be analyzed",
        );
    }

    /// Regression: an editor (e.g. IntelliJ) that scopes the language server to
    /// project files navigates INTO a stub file — outside the project, under the
    /// temp stubs dir — without sending `didOpen`, so the document is never
    /// tracked. A nested go-to-definition then found no document and returned an
    /// empty result ("Cannot find declaration to go to"). `ensure_stub_doc_analyzed`
    /// now materializes the on-disk stub file on demand so navigation resolves.
    #[test]
    fn ensure_stub_doc_analyzed_materializes_untracked_stub_from_disk() {
        let ws = WorkspaceState::for_test(None);
        let (connection, _client_conn) = Connection::memory();
        let client = ClientSupport::default();

        // Write a stub file on disk under the (version-scoped) materialize dir so
        // `is_stub_path` recognizes it — mirroring what `LocationResolver`
        // does on the prior go-to-def that brought the user into the file.
        let dir = stub_materialize_dir().join("synth_nav_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Nav.lua");
        let text = "local x = 1\nlocal y = x\n";
        std::fs::write(&path, text).unwrap();
        let uri = abs_path_to_uri(&path).unwrap();

        // No tracked document at all — the untracked-stub case.
        let mut documents = HashMap::default();
        ensure_stub_doc_analyzed(&connection, &mut documents, &uri, &ws, &client);

        let doc = documents
            .get(&uri.to_string())
            .expect("untracked stub doc must be materialized on demand");
        assert!(doc.analysis.is_some(), "materialized stub doc must be analyzed");
        assert!(doc.tree.is_some(), "materialized stub doc must be parsed");

        // Go-to-definition WITHIN the stub file resolves: `x` in `local y = x`
        // points back to the `local x` definition.
        let tree = doc.tree.as_ref().unwrap();
        let analysis = doc.analysis.as_ref().unwrap();
        let use_offset = text.find("x\n").unwrap() as u32;
        let def = analysis.definition_at(tree, use_offset);
        assert!(
            matches!(def, Some(DefinitionResult::Local(_))),
            "navigation within the materialized stub file must resolve",
        );
        let _ = std::fs::remove_file(&path);

        // A non-stub untracked path must NOT be synthesized (only stub paths
        // qualify — user project files are delivered via didOpen). Point at a
        // real, readable file OUTSIDE the stub dir so `read_to_string` would
        // succeed — this isolates `is_stub_path` as the sole reason for
        // rejection (a non-existent path would be blocked by the failing read
        // regardless of the gate).
        let user_dir = std::env::temp_dir().join("wowlua-ls-notstub_nav_test");
        std::fs::create_dir_all(&user_dir).unwrap();
        let user_path = user_dir.join("Main.lua");
        std::fs::write(&user_path, text).unwrap();
        let user_uri = abs_path_to_uri(&user_path).unwrap();
        assert!(!is_stub_path(&user_uri), "test setup: path must be outside the stub dir");

        let mut documents = HashMap::default();
        ensure_stub_doc_analyzed(&connection, &mut documents, &user_uri, &ws, &client);
        assert!(
            documents.is_empty(),
            "a readable non-stub untracked path must not be materialized",
        );
        let _ = std::fs::remove_file(&user_path);
    }

    /// Regression: a user `@meta` file's annotation type-integrity diagnostics
    /// must be published even when the synchronous `ensure_stub_doc_analyzed`
    /// install wins the race against the background-analysis drain. For a
    /// push-only client this path is the ONLY publish opportunity — the drain
    /// then skips (analysis already installed), so without this a push client
    /// would see nothing until the first edit marked the doc dirty.
    #[test]
    fn ensure_stub_doc_analyzed_publishes_meta_diagnostics_for_push_client() {
        let ws = WorkspaceState::for_test(None);
        // Non-stub user path so the publish branch is not gated out by is_stub_path.
        let path = std::env::temp_dir().join("wowlua-ls-meta-test").join("types.lua");
        let uri = abs_path_to_uri(&path).unwrap();
        // A dead type nested inside `table<K, V>` on a @field — the reported case.
        let text = "---@meta\n---@class Foo\n---@field bad table<integer, DeadMetaType>\n";

        // Push-only client (diagnostic_refresh == false via Default).
        let client = ClientSupport::default();
        let (server, client_side) = Connection::memory();

        let mut documents = HashMap::default();
        documents.insert(uri.to_string(), pending_stub_doc(text, 3));
        ensure_stub_doc_analyzed(&server, &mut documents, &uri, &ws, &client);

        assert!(
            documents[&uri.to_string()].analysis.is_some(),
            "pending @meta doc must be analyzed on demand",
        );

        // The synchronous install must publish the diagnostic itself.
        let msg = client_side.receiver.try_recv()
            .expect("push-only client must receive a publishDiagnostics notification");
        let Message::Notification(not) = msg else { panic!("expected a notification, got {msg:?}") };
        assert_eq!(not.method, "textDocument/publishDiagnostics");
        let json = serde_json::to_string(&not.params).unwrap();
        assert!(json.contains("undefined-doc-name"), "expected undefined-doc-name, got: {json}");
        assert!(json.contains("DeadMetaType"), "expected the dead type name, got: {json}");
    }

    /// Regression: `cached_built_name_func_names` only included direct @built-name
    /// function names (like `__init`), missing wrapper functions that return a class
    /// with @built-name on its method. When `didOpen` fired for a file using a wrapper
    /// (e.g. `CreateStateSchema` instead of `__init`), the text filter incorrectly
    /// cleared previous defclass scan results, losing the built class.
    #[test]
    fn rebuild_caches_includes_wrapper_func_names_for_built_name() {
        fn make_global(name: &str, kind: ExternalGlobalKind) -> ExternalGlobal {
            ExternalGlobal {
                name: name.to_string(),
                kind,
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
                source_path: None,
                def_start: 0,
                def_end: 0,
                builds_field: None,
                built_name: None,
                built_extends: false,
                type_narrows: None,
                type_narrows_class: None,
                returns_class_name: false,
                returns_enum: false,
                secret: None,
                inferred_guard: None,
                filled_params: Vec::new(),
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
                name_start: 0,
                name_end: 0,
                mixin_parents: Vec::new(),
            }
        }

        // Method SchemaClass.__private:__init with @built-name 1
        let mut init_method = make_global(
            "SchemaClass",
            ExternalGlobalKind::Method(vec!["__private".to_string()], "__init".to_string(), true),
        );
        init_method.built_name = Some(1);

        // Wrapper function Reactive.CreateStateSchema that returns SchemaClass
        let mut wrapper = make_global(
            "Reactive.CreateStateSchema",
            ExternalGlobalKind::Function,
        );
        wrapper.returns = vec![AnnotationType::Simple("SchemaClass".to_string())];

        // A builder on a table in another (`Lib.Rows = {}`, of class `RowSchema`), and a
        // wrapper returning it.
        let nested = |name: &str| ExternalGlobalKind::Method(vec!["Rows".to_string()], name.to_string(), false);
        let mut define = make_global("Lib", nested("Define"));
        define.built_name = Some(1);
        define.returns = vec![AnnotationType::Simple("RowSchema".to_string())];
        let mut add = make_global("Lib", nested("AddText"));
        add.builds_field = Some((1, AnnotationType::Simple("string".to_string())));
        let mut make_rows = make_global("MakeRows", ExternalGlobalKind::Function);
        make_rows.returns = vec![AnnotationType::Simple("RowSchema".to_string())];

        let mut ws = WorkspaceState::for_test(None);
        ws.stub_scan = StubScanIndex::new(&[init_method, wrapper, define, add, make_rows], &[]);
        ws.rebuild_caches();
        for name in ["Define", "MakeRows"] {
            assert!(ws.cached_built_name_func_names.contains(&name.to_string()), "{name}: {:?}", ws.cached_built_name_func_names);
        }

        // Must include both the direct method name AND the wrapper function name
        assert!(
            ws.cached_built_name_func_names.contains(&"__init".to_string()),
            "direct @built-name method name must be included: {:?}",
            ws.cached_built_name_func_names,
        );
        assert!(
            ws.cached_built_name_func_names.contains(&"CreateStateSchema".to_string()),
            "wrapper function returning a @built-name class must be included: {:?}",
            ws.cached_built_name_func_names,
        );
    }

    /// A defclass-discovered class with no matching `@class` overlay (and no
    /// matching stub) must be pushed as a new entry rather than dropped.
    #[test]
    fn merge_pushes_defclass_entry_without_overlay() {
        let defclass = ClassDecl {
            field_built_names: HashMap::from_iter([("key".to_string(), "BuiltType".to_string())]),
            ..empty_class("OrphanChild")
        };

        let merged = merge_defclass_into_overlays(Vec::new(), &[], vec![&defclass]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].name, "OrphanChild");
        assert_eq!(
            merged[0].field_built_names.get("key").map(|s| s.as_str()),
            Some("BuiltType"),
        );
    }

    #[test]
    fn is_stub_path_detects_temp_stubs() {
        // Version-scoped materialize dir (matches what `LocationResolver`
        // hands the editor), not the bare `wowlua-ls-stubs` base.
        let tmp_dir = stub_materialize_dir();
        let stub_file = tmp_dir
            .join("vendor")
            .join("Annotations")
            .join("FrameXML")
            .join("GameTooltip.lua.annotated.lua");
        let uri = abs_path_to_uri(&stub_file).unwrap();
        assert!(is_stub_path(&uri), "temp stub path should be detected");
    }

    #[test]
    fn is_stub_path_detects_dev_stubs() {
        let dev_stubs = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../stubs")
            .join("overrides")
            .join("foo.lua");
        let uri = abs_path_to_uri(&dev_stubs).unwrap();
        assert!(is_stub_path(&uri), "dev stubs path should be detected");
    }

    #[test]
    fn is_stub_path_rejects_user_files() {
        let user_file = std::env::temp_dir().join("my-addon").join("Main.lua");
        let uri = abs_path_to_uri(&user_file).unwrap();
        assert!(!is_stub_path(&uri), "user file should not be detected as stub");
    }

    // -- PendingEditMap::compose_single tests --

    #[test]
    fn compose_sequential_single_char_inserts() {
        // Type 'a' at position 10 → Single { 10, 10, +1 }
        // Type 'b' at position 11 (end of replacement) → should extend to delta +2
        let result = PendingEditMap::compose_single(10, 10, 1, 11, 11, 1);
        assert_eq!(result, PendingEditMap::Single { start: 10, old_end: 10, delta: 2 });

        // Type 'c' at position 12 → delta +3
        let result = PendingEditMap::compose_single(10, 10, 2, 12, 12, 1);
        assert_eq!(result, PendingEditMap::Single { start: 10, old_end: 10, delta: 3 });
    }

    #[test]
    fn compose_replacement_within_existing_region() {
        // Original: replaced 3 chars at [10,13) with 3 chars → delta 0, pt_end=13
        // New edit: replace [11,12) (1 char inside replacement) with "XY" (2 chars)
        let result = PendingEditMap::compose_single(10, 13, 0, 11, 12, 2);
        // old_end unchanged (edit is contained), delta +1
        assert_eq!(result, PendingEditMap::Single { start: 10, old_end: 13, delta: 1 });
    }

    #[test]
    fn compose_edit_extending_past_replacement() {
        // Inserted 1 char at 10 → Single { 10, 10, +1 }, pt_end=11
        // Delete 3 chars at [10,13) — extends 2 chars past pt_end into shifted region
        let result = PendingEditMap::compose_single(10, 10, 1, 10, 13, 0);
        // extra = 13 - 11 = 2, new_oe = 10 + 2 = 12
        // new_repl_len = 0 + 0 + 0 = 0, new_d = 0 - 2 = -2
        assert_eq!(result, PendingEditMap::Single { start: 10, old_end: 12, delta: -2 });
    }

    #[test]
    fn compose_edit_exactly_at_pt_end() {
        // Replaced [10,12) with 4 chars → delta +2, pt_end=14
        // Insert 1 char at position 14 (exactly at pt_end boundary)
        let result = PendingEditMap::compose_single(10, 12, 2, 14, 14, 1);
        assert_eq!(result, PendingEditMap::Single { start: 10, old_end: 12, delta: 3 });
    }

    #[test]
    fn compose_edit_before_start_downgrades_to_prefix() {
        // Single { 10, 10, +1 }
        // Edit at position 5 (before start) → must downgrade
        let result = PendingEditMap::compose_single(10, 10, 1, 5, 5, 1);
        assert_eq!(result, PendingEditMap::Prefix(5));
    }

    #[test]
    fn compose_edit_after_pt_end_with_gap_downgrades_to_prefix() {
        // Single { 10, 10, +1 }, pt_end=11
        // Edit at position 20 (gap between 11 and 20) → must downgrade
        let result = PendingEditMap::compose_single(10, 10, 1, 20, 20, 1);
        assert_eq!(result, PendingEditMap::Prefix(10));
    }

    #[test]
    fn compose_backspace_undoes_insertion() {
        // Inserted 'a' at 10 → Single { 10, 10, +1 }, pt_end=11
        // Delete [10,11) (backspace the inserted char)
        let result = PendingEditMap::compose_single(10, 10, 1, 10, 11, 0);
        // Net zero change
        assert_eq!(result, PendingEditMap::Single { start: 10, old_end: 10, delta: 0 });
    }

    // ── Extract Variable / Extract Function tests ─────────────────────────────

    /// Run full analysis (all three phases) on a snippet and return the results.
    fn analyse(text: &str) -> (crate::syntax::tree::SyntaxTree, AnalysisResult) {
        use std::sync::Arc;
        let tree = crate::syntax::parser::parse(text);
        let pre_globals = Arc::new(PreResolvedGlobals::empty());
        let mut a = Analysis::new_with_tree(&tree, pre_globals, AnalysisConfig::default());
        a.resolve_types();
        let result = a.into_result();
        (tree, result)
    }

    #[test]
    fn get_line_indentation_no_indent() {
        assert_eq!(get_line_indentation("local x = 1", 0), "");
    }

    #[test]
    fn get_line_indentation_with_spaces() {
        let text = "function foo()\n    local x = 1\nend";
        // offset 19 is inside "    local x = 1"
        assert_eq!(get_line_indentation(text, 19), "    ");
    }

    #[test]
    fn reindent_block_shifts_indentation() {
        let body = "    x = 1\n    y = 2\n";
        let result = reindent_block(body, "    ", "        ");
        assert_eq!(result, "        x = 1\n        y = 2\n");
    }

    #[test]
    fn reindent_block_preserves_blank_lines() {
        let body = "    x = 1\n\n    y = 2\n";
        let result = reindent_block(body, "    ", "        ");
        assert!(result.contains("\n\n"), "blank line must be preserved");
    }

    #[test]
    fn find_complete_statements_finds_both_statements() {
        let text = "local x = 1\nlocal y = 2\n";
        let tree = crate::syntax::parser::parse(text);
        // Select both statements (trim trailing newline so the block's end
        // offset is ≥ sel_end).
        let sel_end = text.trim_end().len() as u32;
        let result = find_complete_statements_range(&tree, 0, sel_end);
        assert!(result.is_some(), "should find statements");
        let (s, e) = result.unwrap();
        assert_eq!(s, 0);
        assert_eq!(e, sel_end);
    }

    #[test]
    fn find_complete_statements_returns_none_for_empty_selection() {
        let text = "local x = 1\n";
        let tree = crate::syntax::parser::parse(text);
        // A zero-length selection contains no complete statements
        let result = find_complete_statements_range(&tree, 5, 5);
        assert!(result.is_none());
    }

    #[test]
    fn range_contains_return_finds_return_stmt() {
        let text = "function foo()\n  return 1\nend";
        let tree = crate::syntax::parser::parse(text);
        // The return statement is inside the function body
        assert!(range_contains_return(&tree, 0, text.len() as u32));
    }

    #[test]
    fn range_contains_return_false_when_no_return() {
        let text = "local x = 1\nlocal y = 2\n";
        let tree = crate::syntax::parser::parse(text);
        assert!(!range_contains_return(&tree, 0, text.len() as u32));
    }

    #[test]
    fn find_outer_vars_detects_outer_local() {
        // `x` is defined before the selection; the selection uses it.
        let text = "local x = 1\nlocal y = x + 1\n";
        let (tree, analysis) = analyse(text);
        // Selection covers the second statement: "local y = x + 1"
        let sel_start = text.find("local y").unwrap() as u32;
        let sel_end = text.len() as u32;
        let params = find_outer_variables_used_in_range(&tree, &analysis, sel_start, sel_end);
        assert!(params.contains(&"x".to_string()), "x should be a param: {params:?}");
        assert!(!params.contains(&"y".to_string()), "y is defined in selection, not a param");
    }

    #[test]
    fn find_defined_in_range_detects_local_used_after() {
        let text = "local x = 1\nlocal y = 2\nprint(y)\n";
        let (tree, analysis) = analyse(text);
        // Selection covers the second statement: "local y = 2"
        let sel_start = text.find("local y").unwrap() as u32;
        let sel_end = (text.find("print").unwrap()) as u32;
        let returns = find_variables_defined_in_range_used_after(
            &tree, &analysis, sel_start, sel_end, text.len() as u32,
        );
        assert!(returns.contains(&"y".to_string()), "y is used after selection: {returns:?}");
    }

    #[test]
    fn find_defined_in_range_excludes_not_used_after() {
        // `y` is defined in the selection but never used after it.
        let text = "local x = 1\nlocal y = 2\n";
        let (tree, analysis) = analyse(text);
        let sel_start = text.find("local y").unwrap() as u32;
        let sel_end = text.len() as u32;
        let returns = find_variables_defined_in_range_used_after(
            &tree, &analysis, sel_start, sel_end, text.len() as u32,
        );
        assert!(!returns.contains(&"y".to_string()), "y is not used after selection: {returns:?}");
    }

    #[test]
    // `WorkspaceEdit.changes` is keyed by `lsp_types::Uri`, whose interior hash
    // cache trips `mutable_key_type`; the key is never mutated here.
    #[allow(clippy::mutable_key_type)]
    fn extract_variable_action_produced_for_subexpression() {
        let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
        let text = "local z = 1 + 2\n";
        let tree = crate::syntax::parser::parse(text);
        // Select "1 + 2" (chars 10–15)
        let range = lsp_types::Range {
            start: lsp_types::Position { line: 0, character: 10 },
            end:   lsp_types::Position { line: 0, character: 15 },
        };
        let action = make_extract_variable_action(&uri, text, range, &tree);
        assert!(action.is_some(), "should offer Extract Variable for a sub-expression");
        let a = action.unwrap();
        let edits = a.edit.unwrap().changes.unwrap();
        let edits = edits.values().next().unwrap();
        // Two edits: insert declaration + replace expression.
        assert_eq!(edits.len(), 2);
        assert!(edits[0].new_text.contains(EXTRACTED_VAR_NAME));
        assert!(edits[0].new_text.contains("1 + 2"));
        assert_eq!(edits[1].new_text, EXTRACTED_VAR_NAME);
    }

    #[test]
    fn extract_variable_not_offered_for_full_statement() {
        let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
        let text = "local x = 1\n";
        let tree = crate::syntax::parser::parse(text);
        // Select the entire statement
        let range = lsp_types::Range {
            start: lsp_types::Position { line: 0, character: 0 },
            end:   lsp_types::Position { line: 0, character: 11 },
        };
        let action = make_extract_variable_action(&uri, text, range, &tree);
        assert!(action.is_none(), "should not offer Extract Variable for a full statement");
    }

    #[test]
    fn extract_function_not_offered_when_selection_contains_return() {
        let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
        let text = "function outer()\n  local x = 1\n  return x\nend\n";
        let (tree, analysis) = analyse(text);
        // Select the two inner statements (local x and return x)
        let sel_start = text.find("  local x").unwrap();
        let sel_end = text.find("end").unwrap();
        let range = lsp_types::Range {
            start: lsp_types::Position { line: 1, character: 0 },
            end:   lsp_types::Position { line: 3, character: 0 },
        };
        let _ = (sel_start, sel_end); // used for clarity above
        let action = make_extract_function_action(&uri, text, range, &tree, &analysis);
        assert!(action.is_none(), "should not offer Extract Function when selection contains return");
    }

    /// Regression: adding an `@event` annotation to a file must trigger
    /// `ws.rebuild()` so the event type alias is merged into PreResolvedGlobals.
    /// Previously `events_changed` was checked for `rebuild_caches()` but
    /// missing from the `rebuild()` condition, causing undefined-type warnings
    /// until a full VS Code reload.
    #[test]
    fn event_annotation_change_triggers_rebuild() {
        let lua_source = concat!(
            "---@event MyEvent \"SOMETHING_HAPPENED\"\n",
            "---@param id number\n",
        );
        let tree = crate::syntax::parser::parse(lua_source);
        let root = crate::syntax::SyntaxNode::new_root(&tree);

        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));

        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let scope = maybe_rebuild_workspace(&uri, root, &mut ws);
        assert!(scope.is_rebuild(), "adding @event must trigger workspace rebuild");
        // Event changes are hard to name-diff, so they force a Full warm.
        assert!(matches!(scope, RebuildScope::Full), "event change must yield a Full rebuild scope");
        assert!(ws.ws_generation > 0, "ws_generation must be bumped after rebuild");

        // File's events must be stored for future change detection.
        let stored_events = ws.ws_file_events.get(&PathBuf::from("/project/test.lua"));
        assert!(stored_events.is_some(), "events must be stored in ws_file_events");
        let events = stored_events.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_name, "SOMETHING_HAPPENED");

        // A second call with identical source must NOT rebuild.
        let tree2 = crate::syntax::parser::parse(lua_source);
        let root2 = crate::syntax::SyntaxNode::new_root(&tree2);
        let gen_before = ws.ws_generation;
        let scope2 = maybe_rebuild_workspace(&uri, root2, &mut ws);
        assert!(!scope2.is_rebuild(), "identical source must not trigger rebuild");
        assert!(matches!(scope2, RebuildScope::None), "no change must yield RebuildScope::None");
        assert_eq!(ws.ws_generation, gen_before, "ws_generation must not change");
    }

    /// Regression: in a multi-folder workspace, an edit to a file in a
    /// NON-primary root must still trigger a workspace rebuild. Before the fix
    /// `uri_to_path` only accepted files under the single primary root, so
    /// `maybe_rebuild_workspace` returned `None` for attached-project files and
    /// their cross-file classes never refreshed on edit.
    #[test]
    fn edit_in_secondary_workspace_root_triggers_rebuild() {
        let lua_source = "---@class SecondFolderClass\nlocal C = {}\n";
        let tree = crate::syntax::parser::parse(lua_source);
        let root = crate::syntax::SyntaxNode::new_root(&tree);

        // Primary root is /primary; the edited file is under the attached /secondary.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/primary")));
        ws.roots = vec![PathBuf::from("/primary"), PathBuf::from("/secondary")];

        let uri: lsp_types::Uri = "file:///secondary/types.lua".parse().unwrap();
        let scope = maybe_rebuild_workspace(&uri, root, &mut ws);
        assert!(scope.is_rebuild(), "edit in a secondary workspace root must trigger a rebuild");
        assert!(
            ws.ws_file_classes.contains_key(&PathBuf::from("/secondary/types.lua")),
            "the secondary-root file's classes must be registered",
        );
    }

    /// Regression: files with no @event annotations must not trigger an infinite
    /// rebuild loop. Previously, empty events were removed from ws_file_events,
    /// and is_none_or() treated the missing entry as "changed", causing every
    /// no-event file to trigger a rebuild on every scan.
    #[test]
    fn no_event_file_does_not_trigger_infinite_rebuild() {
        let lua_source = "local x = 1\n";
        let tree = crate::syntax::parser::parse(lua_source);
        let root = crate::syntax::SyntaxNode::new_root(&tree);

        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));

        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let file_path = PathBuf::from("/project/test.lua");

        // Pre-populate globals/classes/aliases so only the events path is tested.
        // (Without this, globals_changed is true because the file isn't in the map yet.)
        let (mut globals, _) = crate::annotations::scan_file_globals_with_synth(root, Some(&file_path), crate::annotations::CorrelatedReturns::Skip, crate::annotations::ProtectedPrefix::Explicit, &crate::annotations::CreatesGlobalMap::default());
        let scan_pre = crate::annotations::scan_all_annotations(root);
        super::scan::mark_meta_globals(&mut globals, scan_pre.has_meta);
        ws.ws_file_globals.insert(file_path.clone(), globals);
        ws.ws_file_classes.insert(file_path.clone(), scan_pre.classes);
        ws.ws_file_aliases.insert(file_path.clone(), scan_pre.aliases);

        // First call: file has no events, events map has no entry → must not rebuild.
        // With the bug, is_none_or(None) returned true → events_changed → infinite loop.
        let scope = maybe_rebuild_workspace(&uri, root, &mut ws);
        assert!(!scope.is_rebuild(), "file with no events must not trigger rebuild");

        // Second call must also be stable (no infinite loop).
        let tree2 = crate::syntax::parser::parse(lua_source);
        let root2 = crate::syntax::SyntaxNode::new_root(&tree2);
        let scope2 = maybe_rebuild_workspace(&uri, root2, &mut ws);
        assert!(!scope2.is_rebuild(), "repeated scan of no-event file must not trigger rebuild");
    }

    #[test]
    // `WorkspaceEdit.changes` is keyed by `lsp_types::Uri`, whose interior hash
    // cache trips `mutable_key_type`; the key is never mutated here.
    #[allow(clippy::mutable_key_type)]
    fn extract_function_produces_edits_for_simple_statements() {
        let uri: lsp_types::Uri = "file:///test.lua".parse().unwrap();
        // Simple two-statement snippet at file scope (no enclosing function).
        let text = "local a = 1\nlocal b = 2\nprint(a, b)\n";
        let (tree, analysis) = analyse(text);
        // Select the first two statements
        let range = lsp_types::Range {
            start: lsp_types::Position { line: 0, character: 0 },
            end:   lsp_types::Position { line: 2, character: 0 },
        };
        let action = make_extract_function_action(&uri, text, range, &tree, &analysis);
        assert!(action.is_some(), "should offer Extract Function");
        let a = action.unwrap();
        assert_eq!(a.kind, Some(lsp_types::CodeActionKind::REFACTOR_EXTRACT));
        let edits = a.edit.unwrap().changes.unwrap();
        let edits = edits.values().next().unwrap();
        assert_eq!(edits.len(), 2, "expected insert + replace edits");
        // The inserted function should contain the extracted function name.
        assert!(edits[0].new_text.contains(EXTRACTED_FUNC_NAME),
            "inserted text should contain function name: {}", edits[0].new_text);
    }

    // ---- Incremental-warm building blocks (Part A) ----

    fn ext_global(name: &str) -> ExternalGlobal {
        ExternalGlobal {
            name: name.to_string(),
            kind: ExternalGlobalKind::Function,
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
            source_path: None,
            def_start: 0,
            def_end: 0,
            builds_field: None,
            built_name: None,
            built_extends: false,
            type_narrows: None,
            type_narrows_class: None,
            returns_class_name: false,
            returns_enum: false,
            secret: None,
            inferred_guard: None,
            filled_params: Vec::new(),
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
            name_start: 0,
            name_end: 0,
            mixin_parents: Vec::new(),
        }
    }

    fn alias_decl(name: &str, typ: AnnotationType) -> AliasDecl {
        AliasDecl {
            name: name.to_string(),
            type_params: Vec::new(),
            type_param_constraints: Vec::new(),
            typ,
            def_range: None,
            def_path: None,
            is_opaque: false,
            is_case_insensitive: false,
        }
    }

    #[test]
    fn globals_changed_names_detects_added_removed_modified() {
        let mut foo = ext_global("Foo");
        foo.returns = vec![AnnotationType::Simple("number".to_string())];
        let bar = ext_global("Bar");
        let old = vec![foo.clone(), bar.clone()];

        // Modify Foo's return type, keep Bar, remove nothing, add Baz.
        let mut foo2 = ext_global("Foo");
        foo2.returns = vec![AnnotationType::Simple("string".to_string())];
        let baz = ext_global("Baz");
        let new = vec![foo2, bar, baz];

        let changed = globals_changed_names(&old, &new);
        assert!(changed.contains("Foo"), "modified global must be reported: {changed:?}");
        assert!(changed.contains("Baz"), "added global must be reported: {changed:?}");
        assert!(!changed.contains("Bar"), "unchanged global must NOT be reported: {changed:?}");
    }

    #[test]
    fn classes_changed_names_detects_field_change() {
        let a_old = ClassDecl {
            fields: vec![("x".to_string(), AnnotationType::Simple("number".to_string()), Visibility::Public)],
            ..empty_class("A")
        };
        let b = empty_class("B");
        let old = vec![a_old, b.clone()];

        let a_new = ClassDecl {
            fields: vec![("x".to_string(), AnnotationType::Simple("string".to_string()), Visibility::Public)],
            ..empty_class("A")
        };
        let new = vec![a_new, b];

        let changed = classes_changed_names(&old, &new);
        assert_eq!(changed.into_iter().collect::<Vec<_>>(), vec!["A".to_string()]);
    }

    #[test]
    fn aliases_changed_names_detects_type_change() {
        let old = vec![
            alias_decl("Id", AnnotationType::Simple("number".to_string())),
            alias_decl("Name", AnnotationType::Simple("string".to_string())),
        ];
        let new = vec![
            alias_decl("Id", AnnotationType::Simple("string".to_string())),
            alias_decl("Name", AnnotationType::Simple("string".to_string())),
        ];
        let changed = aliases_changed_names(&old, &new);
        assert_eq!(changed.into_iter().collect::<Vec<_>>(), vec!["Id".to_string()]);
    }

    #[test]
    fn reverse_dep_closure_walks_transitively() {
        // C has a field typed B; B has a field typed A. Changing A should affect
        // B (direct) and C (transitive through B).
        let class_a = empty_class("A");
        let class_b = ClassDecl {
            fields: vec![("inner".to_string(), AnnotationType::Simple("A".to_string()), Visibility::Public)],
            ..empty_class("B")
        };
        let class_c = ClassDecl {
            fields: vec![("inner".to_string(), AnnotationType::Simple("B".to_string()), Visibility::Public)],
            ..empty_class("C")
        };
        let classes = [class_a, class_b, class_c];
        let rev = crate::annotations::reverse_dependencies(classes.iter(), std::iter::empty(), std::iter::empty());

        // Edges: A -> {B}, B -> {C}.
        assert!(rev.get("A").unwrap().contains("B"));
        assert!(rev.get("B").unwrap().contains("C"));

        let seed: HashSet<String> = ["A".to_string()].into_iter().collect();
        let affected = expand_affected_names(seed, &rev, &crate::annotations::Referrers::default());
        assert!(affected.contains("A"));
        assert!(affected.contains("B"));
        assert!(affected.contains("C"));
        assert_eq!(affected.len(), 3, "closure should be exactly {{A,B,C}}: {affected:?}");
    }

    #[test]
    fn reverse_dep_closure_via_alias() {
        // An alias `Handle` resolves to class `Widget`. Changing `Widget` should
        // mark `Handle` affected.
        let widget = empty_class("Widget");
        let handle = alias_decl("Handle", AnnotationType::Simple("Widget".to_string()));
        let rev = crate::annotations::reverse_dependencies(std::iter::once(&widget), std::iter::once(&handle), std::iter::empty());
        assert!(rev.get("Widget").unwrap().contains("Handle"));

        let seed: HashSet<String> = ["Widget".to_string()].into_iter().collect();
        let affected = expand_affected_names(seed, &rev, &crate::annotations::Referrers::default());
        assert!(affected.contains("Widget"));
        assert!(affected.contains("Handle"));
    }

    #[test]
    fn reverse_dep_closure_via_global_return_type() {
        // A global function `GetWidget` returns `Widget`. Changing `Widget`
        // should mark `GetWidget` affected — so files calling GetWidget (by
        // mentioning that name) are re-analyzed even if they don't textually
        // mention "Widget".
        let widget = empty_class("Widget");
        let mut get_widget = ext_global("GetWidget");
        get_widget.returns = vec![AnnotationType::Simple("Widget".to_string())];
        let rev = crate::annotations::reverse_dependencies(
            std::iter::once(&widget),
            std::iter::empty(),
            std::iter::once(&get_widget),
        );
        assert!(rev.get("Widget").unwrap().contains("GetWidget"));

        let seed: HashSet<String> = ["Widget".to_string()].into_iter().collect();
        let affected = expand_affected_names(seed, &rev, &crate::annotations::Referrers::default());
        assert!(affected.contains("Widget"));
        assert!(affected.contains("GetWidget"));
    }

    /// A change to a workspace declaration reaches the declarations depending on
    /// it through the stubs: a workspace `@class` extending a built-in class
    /// affects the stub classes deriving from it, and workspace globals returning
    /// those.
    #[test]
    fn reverse_dep_closure_through_stub_declarations() {
        let check_button = ClassDecl { parents: vec!["Button".to_string()], ..empty_class("CheckButton") };
        let button = ClassDecl { parents: vec!["Frame".to_string()], ..empty_class("Button") };
        let mut ws = WorkspaceState::for_test(None);
        ws.stub_scan = StubScanIndex::new(&[], &[button, check_button]);
        let mut make = ext_global("MakeCheck");
        make.returns = vec![AnnotationType::Simple("CheckButton".to_string())];
        ws.ws_file_globals.insert(PathBuf::from("/p/a.lua"), vec![make]);
        ws.rebuild_caches();

        let affected = ws.affected_names(["Frame".to_string()].into_iter().collect());
        for name in ["Frame", "Button", "CheckButton", "MakeCheck"] {
            assert!(affected.contains(name), "{name} is affected: {affected:?}");
        }
        assert_eq!(affected.len(), 4, "{affected:?}");
    }

    /// The workspace scans read the stubs through their index as they read the
    /// stubs' declarations: every scan of a workspace against the index of some
    /// files' declarations finds what it finds against those declarations, listed
    /// before the workspace's own (the order the language server once held them
    /// in). The cross-file fixture's library files stand in for the stubs.
    #[test]
    fn stub_scan_index_reads_as_the_stub_declarations() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/crossfile");
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lua"))
            .collect();
        paths.sort();
        let (lib, user): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            name.contains("lib") || name.contains("defs")
        });
        let none = StubScanIndex::default();
        let creates = crate::annotations::CreatesGlobalMap::default();
        let stubs = scan_paths_with_overrides(&lib, &HashSet::default(), None, &none, &creates);
        let own = scan_paths_with_overrides(&user, &HashSet::default(), None, &none, &creates);
        let index = StubScanIndex::new(&stubs.globals, &stubs.classes);
        let split = ScanDecls::new(&index, &own.globals, &own.classes);
        // The stub declarations as the stub blob reads them: the fields the scan only
        // registers typed as it reads them off their values.
        let stub_classes = crate::annotations::type_inferred_class_fields(&stubs.classes);
        let joined = ScanDecls::new(&none, stubs.globals.iter().chain(&own.globals), stub_classes.iter().chain(&own.classes));

        // What the views list, in order.
        let annotated = |d: &ScanDecls| d.annotated().map(|g| format!("{g:?}")).collect::<Vec<_>>();
        assert_eq!(annotated(&split), annotated(&joined));
        let returns = |d: &ScanDecls| d.returns()
            .map(|f| (f.path.into_owned(), f.leaf.to_string(), f.returns.to_vec(), f.built_name))
            .collect::<Vec<_>>();
        assert_eq!(returns(&split), returns(&joined));
        let classes = |d: &ScanDecls| d.classes()
            .map(|c| (c.name.to_string(), c.parents.to_vec(), c.fields.to_vec(), c.constructor_methods.to_vec(), c.ctor_function_entries.clone()))
            .collect::<Vec<_>>();
        assert_eq!(classes(&split), classes(&joined));
        assert_eq!(collect_typed_field_names(split.classes()), collect_typed_field_names(joined.classes()));

        // What the call scans find in each file.
        let (split_defclass, joined_defclass) = (DefclassContext::new(&split), DefclassContext::new(&joined));
        let (split_built, joined_built) = (BuiltNameContext::new(&split), BuiltNameContext::new(&joined));
        let mut found = 0;
        for path in &paths {
            let text = std::fs::read_to_string(path).unwrap();
            let tree = crate::syntax::parser::parse(&text);
            let root = crate::syntax::SyntaxNode::new_root(&tree);
            let defclasses = scan_defclass_calls_with_context(root, &split_defclass, false, None);
            assert_eq!(defclasses, scan_defclass_calls_with_context(root, &joined_defclass, false, None), "{}", path.display());
            let built = scan_built_name_calls_with_context(root, &split_built, false);
            assert_eq!(built, scan_built_name_calls_with_context(root, &joined_built, false), "{}", path.display());
            found += defclasses.len() + built.len();
        }
        assert!(found > 20, "the fixture exercises the call scans: {found} classes found");

        // The reverse-dependency graph: the index's edges joined with the workspace's.
        let joined_rev = crate::annotations::reverse_dependencies(
            stub_classes.iter().chain(&own.classes), std::iter::empty(), stubs.globals.iter().chain(&own.globals),
        );
        let own_rev = crate::annotations::reverse_dependencies(&own.classes, std::iter::empty(), &own.globals);
        for (name, referrers) in &joined_rev {
            let split_referrers: HashSet<&str> = own_rev.get(name).into_iter().flatten().map(String::as_str)
                .chain(index.referrers.of(name))
                .collect();
            assert_eq!(split_referrers, referrers.iter().map(String::as_str).collect::<HashSet<_>>(), "{name}");
        }

        // Type hierarchy reads each stub class's first recorded declaration.
        let sites = index.class_sites();
        for class in &stubs.classes {
            if let (Some(path), Some((start, end))) = (&class.def_path, class.def_range) {
                let first = stubs.classes.iter().find(|c| c.name == class.name && c.def_path.is_some() && c.def_range.is_some()).unwrap();
                if std::ptr::eq(first, class) {
                    assert_eq!(sites.get(class.name.as_str()), Some(&(path.as_path(), start, end)), "{}", class.name);
                }
            }
        }
    }

    #[test]
    fn maybe_rebuild_workspace_returns_incremental_for_class_edit() {
        // Adding a parent to a @class must produce an Incremental scope naming the
        // edited class (mirrors the TimeUtil osdateparam edit that motivated this).
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let file_path = PathBuf::from("/project/test.lua");

        // Seed the file with a class that has no parent.
        let src1 = "---@class TimeParts\n---@field year number\nlocal x = 1\n";
        let tree1 = crate::syntax::parser::parse(src1);
        let root1 = crate::syntax::SyntaxNode::new_root(&tree1);
        let _ = maybe_rebuild_workspace(&uri, root1, &mut ws);
        assert!(ws.ws_file_classes.contains_key(&file_path));

        // Now add a parent class — semantic change limited to TimeParts.
        let src2 = "---@class TimeParts: osdateparam\n---@field year number\nlocal x = 1\n";
        let tree2 = crate::syntax::parser::parse(src2);
        let root2 = crate::syntax::SyntaxNode::new_root(&tree2);
        let scope = maybe_rebuild_workspace(&uri, root2, &mut ws);

        match scope {
            RebuildScope::Incremental(names) => {
                assert!(names.contains("TimeParts"), "changed class must be named: {names:?}");
            }
            RebuildScope::Full => panic!("expected Incremental scope, got Full"),
            RebuildScope::None => panic!("expected Incremental scope, got None"),
        }
    }

    /// Code past the parser's depth limit is a parse error, but no syntax error:
    /// unlike a typo it never goes away by typing on, so it mustn't make each
    /// edit of the file skip the rescans a broken tree skips — the instance
    /// fields its methods write would drop out of the workspace until restart.
    #[test]
    fn too_deep_code_keeps_the_files_instance_fields() {
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let file_path = PathBuf::from("/project/test.lua");
        let class = "---@class Counter\nlocal Counter = {}\nfunction Counter:Reset() self.count = 0 end\n";
        let rebuild = |ws: &mut WorkspaceState, src: &str| {
            let tree = crate::syntax::parser::parse(src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), ws);
            tree.errors.iter().map(|e| e.kind).collect::<Vec<_>>()
        };
        rebuild(&mut ws, class);
        rebuild(&mut ws, class);
        assert!(ws.ws_file_self_fields.contains_key(&file_path), "seeded");

        let terms = crate::syntax::parser::MAX_SYNTAX_DEPTH as usize + 10;
        let deep = format!("{class}local total = {}\n", vec!["1"; terms].join(" + "));
        assert_eq!(rebuild(&mut ws, &deep), [crate::syntax::tree::ParseErrorKind::TooDeep]);
        assert!(ws.ws_file_self_fields.contains_key(&file_path), "an edit of a file holding too-deep code keeps its instance fields");
    }

    /// A file starting to store into a field's table changes what the files reading the
    /// field get, so it must name the field; any other call given a field, which the scan
    /// records alike, must not rebuild anything.
    #[test]
    fn element_store_edits_name_the_field() {
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |body: &str| {
            let src = format!("---@generic T\n---@param list T[]\n---@param value T\n---@stores-into 1\nfunction Push(list, value) end\nfunction Fill(view, value)\n{body}\nend\n");
            let tree = crate::syntax::parser::parse(&src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };
        let names = |scope: RebuildScope| match scope {
            RebuildScope::Incremental(names) => { let mut names: Vec<String> = names.into_iter().collect(); names.sort(); names }
            RebuildScope::Full => panic!("expected Incremental scope, got Full"),
            RebuildScope::None => Vec::new(),
        };
        let _ = rebuild("");
        assert_eq!(names(rebuild("Update(view.label, value)")), Vec::<String>::new());
        assert_eq!(names(rebuild("Refresh(view.title, value)")), Vec::<String>::new());
        assert_eq!(names(rebuild("view.items[2] = value")), ["items"]);
        assert_eq!(names(rebuild("Push(view.rows, value)")), ["items", "rows"]);
        assert_eq!(names(rebuild("")), ["rows"]);
    }

    #[test]
    fn secret_annotation_edits_trigger_rebuild() {
        // A `@secret-*` edit changes other files' analysis (guard narrowing,
        // exemptions, payload hover), so `globals_match`/`events_match` must see it.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: String| {
            let tree = crate::syntax::parser::parse(&src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };

        let guard = |kind: &str| format!(
            "---@secret-guard value {kind}\n---@param value any\n---@return boolean\nfunction IsReadable(value) end\n"
        );
        let _ = rebuild(guard("accessible"));
        match rebuild(guard("is-secret")) {
            RebuildScope::Incremental(names) => assert!(names.contains("IsReadable"), "changed guard must be named: {names:?}"),
            RebuildScope::Full => panic!("expected Incremental scope, got Full"),
            RebuildScope::None => panic!("@secret-guard edit must trigger a rebuild"),
        }

        let clears = |params: &str| format!(
            "---@secret-clears SecretWhenRestricted{params}\n---@param unit string\n---@return boolean\nfunction ShouldBeSecret(unit) end\n"
        );
        let _ = rebuild(clears(""));
        match rebuild(clears(" unit")) {
            RebuildScope::Incremental(names) => assert!(names.contains("ShouldBeSecret"), "changed guard must be named: {names:?}"),
            RebuildScope::Full => panic!("expected Incremental scope, got Full"),
            RebuildScope::None => panic!("@secret-clears edit must trigger a rebuild"),
        }

        // The parameters a clear binds, and a policy's parameter scope, are semantic too.
        let bound = |callee: &str| format!(
            "---@secret-clears SecretWhenRestricted unit{callee}\n---@param unit string\n---@return boolean\nfunction ShouldUnitBeSecret(unit) end\n"
        );
        let _ = rebuild(bound(""));
        match rebuild(bound("=unitToken")) {
            RebuildScope::Incremental(names) => assert!(names.contains("ShouldUnitBeSecret"), "changed binding must be named: {names:?}"),
            RebuildScope::Full => panic!("expected Incremental scope, got Full"),
            RebuildScope::None => panic!("@secret-clears binding edit must trigger a rebuild"),
        }

        let args = |params: &str| format!(
            "---@secret-args untainted{params}\n---@param n number\nfunction TakesNumber(n) end\n"
        );
        let _ = rebuild(args(""));
        match rebuild(args(" n")) {
            RebuildScope::Incremental(names) => assert!(names.contains("TakesNumber"), "changed policy scope must be named: {names:?}"),
            RebuildScope::Full => panic!("expected Incremental scope, got Full"),
            RebuildScope::None => panic!("@secret-args parameter edit must trigger a rebuild"),
        }

        let satisfies = |tag: &str| format!(
            "{tag}---@param a string\n---@param b string\n---@return boolean\nfunction CanCompare(a, b) end\n"
        );
        let _ = rebuild(satisfies(""));
        match rebuild(satisfies("---@secret-satisfies RequiresPair a b\n")) {
            RebuildScope::Incremental(names) => assert!(names.contains("CanCompare"), "changed guard must be named: {names:?}"),
            RebuildScope::Full => panic!("expected Incremental scope, got Full"),
            RebuildScope::None => panic!("@secret-satisfies edit must trigger a rebuild"),
        }

        let event = |when: &str| format!("---@event MyEvent \"SOMETHING_HAPPENED\"\n{when}---@param id number\n");
        let _ = rebuild(event(""));
        assert!(
            matches!(rebuild(event("---@secret-when SecretWhenRestricted\n")), RebuildScope::Full),
            "@secret-when edit on an event must trigger a Full rebuild",
        );

        // Class predicates unwrap field reads in other files.
        let class = |when: &str| format!("---@class GaugeInfo\n{when}---@field current number\n");
        let _ = rebuild(class(""));
        assert!(
            !matches!(rebuild(class("---@secret-when SecretWhenRestricted\n")), RebuildScope::None),
            "@secret-when edit on a class must trigger a rebuild",
        );
    }

    #[test]
    fn declared_ctor_entry_edits_trigger_rebuild() {
        // Declaring a constructor entry's type (`---@field`, or `---@type` on the
        // entry) keeps `fields` identical but stops it being a scan-inferred
        // placeholder, which changes where other files' deep method definitions
        // (`function C.cache.f()`) land.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: &str| {
            let tree = crate::syntax::parser::parse(src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };
        let inferred = "---@class Cache\nCache = {\n    entries = {},\n}\n";
        for declared in [
            "---@class Cache\nCache = {\n    ---@type table\n    entries = {},\n}\n",
            "---@class Cache\n---@field entries table\nCache = {\n    entries = {},\n}\n",
        ] {
            let _ = rebuild(inferred);
            match rebuild(declared) {
                RebuildScope::Incremental(names) => assert!(names.contains("Cache"), "changed class must be named: {names:?}"),
                RebuildScope::Full => panic!("expected Incremental scope, got Full"),
                RebuildScope::None => panic!("declaring a constructor entry's type must trigger a rebuild"),
            }
        }
    }

    #[test]
    fn ctor_instance_field_edits_trigger_rebuild() {
        // A field a constructor sets on its `setmetatable` instance is a field of the
        // instance's class, though the file never writes through `self`.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: &str| {
            let tree = crate::syntax::parser::parse(src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };
        let ctor = |write: &str| format!(
            "---@class Holder\nlocal Holder = {{}}\nHolder.__index = Holder\n\
             function NewHolder()\n    local h = setmetatable({{}}, Holder)\n{write}    return h\nend\n"
        );
        let _ = rebuild(&ctor(""));
        assert!(
            !matches!(rebuild(&ctor("    h.count = 0\n")), RebuildScope::None),
            "a constructor's new instance field must trigger a rebuild",
        );
        assert!(
            matches!(rebuild(&ctor("    h.count = 0\n")), RebuildScope::None),
            "an unchanged constructor must not",
        );
    }

    #[test]
    fn ctor_element_edits_trigger_rebuild() {
        // A global constructor's positional and `[key]` entries decide what other
        // files read through a dynamic index, though the scan keeps only named ones.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: &str| {
            let tree = crate::syntax::parser::parse(src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };
        let _ = rebuild("Factions = { Horde = 0 }\n");
        assert!(
            !matches!(rebuild("Factions = { [0] = \"Horde\", Horde = 0 }\n"), RebuildScope::None),
            "adding a `[key]` entry must trigger a rebuild",
        );
    }

    #[test]
    fn named_call_argument_edits_rebuild_where_bound() {
        // A field's call binds its callee's generics from the arguments the scan
        // names, so renaming one rebuilds; a global's call records none, so the
        // same edit there doesn't.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: &str| {
            let tree = crate::syntax::parser::parse(src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };
        let _ = rebuild("MainFrame = CreateFrame(\"Frame\", nil, UIParent)\n");
        assert!(
            matches!(rebuild("MainFrame = CreateFrame(\"Frame\", nil, Minimap)\n"), RebuildScope::None),
            "a global's call arguments must not trigger a rebuild",
        );
        let _ = rebuild("Panels = {}\nPanels.Formatter = CreateFromMixins(FormatterA)\n");
        assert!(
            !matches!(rebuild("Panels = {}\nPanels.Formatter = CreateFromMixins(FormatterB)\n"), RebuildScope::None),
            "a field's named call argument must trigger a rebuild",
        );
    }

    #[test]
    fn narrowing_annotation_edits_trigger_rebuild() {
        // `@type-narrows` and `@narrows-arg` narrow at call sites in other files.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: String| {
            let tree = crate::syntax::parser::parse(&src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };
        let guard = |tag: &str| format!("{tag}---@param value any\n---@param kind string\n---@return boolean\nfunction IsKind(value, kind) return true end\n");
        let _ = rebuild(guard(""));
        for tag in ["---@type-narrows 1 2\n", "---@type-narrows Widget\n", "---@narrows-arg 1\n"] {
            assert!(!matches!(rebuild(guard(tag)), RebuildScope::None), "adding {tag:?} must trigger a rebuild");
            assert!(!matches!(rebuild(guard("")), RebuildScope::None), "removing {tag:?} must trigger a rebuild");
        }
    }

    #[test]
    fn noreturn_edits_trigger_rebuild() {
        // Whether a call to the function leaves its block is decided in the
        // calling file, so adding or removing `@noreturn` must rebuild.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: String| {
            let tree = crate::syntax::parser::parse(&src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };

        let fail = |tag: &str| format!("{tag}---@param msg string\nfunction Fail(msg) end\n");
        let _ = rebuild(fail(""));
        assert!(
            !matches!(rebuild(fail("---@noreturn\n")), RebuildScope::None),
            "adding @noreturn must trigger a rebuild",
        );
        assert!(
            !matches!(rebuild(fail("")), RebuildScope::None),
            "removing @noreturn must trigger a rebuild",
        );
    }

    #[test]
    fn returns_enum_edits_trigger_rebuild() {
        // A `@returns-enum` call's argument values are the members other files see.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: String| {
            let tree = crate::syntax::parser::parse(&src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };

        let factory = |tag: &str| format!("{tag}---@param ... string\n---@return table\nfunction MakeEnum(...) end\n");
        let _ = rebuild(factory(""));
        assert!(
            !matches!(rebuild(factory("---@returns-enum\n")), RebuildScope::None),
            "@returns-enum edit must trigger a rebuild",
        );

        let field = |args: &str| format!("Enums = {{}}\nEnums.State = MakeEnum({args})\n");
        let _ = rebuild(field("\"A\""));
        assert!(
            !matches!(rebuild(field("\"A\", \"B\"")), RebuildScope::None),
            "adding a member must trigger a rebuild",
        );

        // `@enum` over the call: the members are compared by value, not position.
        let named = |lead: &str, args: &str| format!("{lead}---@enum State\nlocal State = MakeEnum({args})\n");
        let _ = rebuild(named("", "\"A\""));
        assert!(
            !matches!(rebuild(named("", "\"A\", \"B\"")), RebuildScope::None),
            "adding a member to an `@enum` call must trigger a rebuild",
        );
        assert!(
            matches!(rebuild(named("\n", "\"A\", \"B\"")), RebuildScope::None),
            "moving the call without changing its members must not trigger a rebuild",
        );
    }

    #[test]
    fn ctor_method_edits_trigger_rebuild() {
        // A constructor's function entries are methods other files call, so
        // editing one's signature must rebuild.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: String| {
            let tree = crate::syntax::parser::parse(&src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };
        let module = |ret: &str| format!("local _, ns = ...\nns.Mod = {{\n    ---@return {ret}\n    Get = function() end,\n}}\n");
        let _ = rebuild(module("number"));
        assert!(
            !matches!(rebuild(module("string")), RebuildScope::None),
            "a constructor method's signature edit must trigger a rebuild",
        );
    }

    #[test]
    fn table_ctor_entry_edits_trigger_rebuild() {
        // A global table's constructor entries are its fields in other files, so
        // editing one must rebuild; moving the constructor must not.
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/test.lua".parse().unwrap();
        let mut rebuild = |src: &str| {
            let tree = crate::syntax::parser::parse(src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws)
        };

        let _ = rebuild("Settings = { size = 1 }\n");
        match rebuild("Settings = { size = \"large\" }\n") {
            RebuildScope::Incremental(names) => assert!(names.contains("Settings"), "changed table must be named: {names:?}"),
            RebuildScope::Full => panic!("expected Incremental scope, got Full"),
            RebuildScope::None => panic!("a constructor entry edit must trigger a rebuild"),
        }
        assert!(
            !matches!(rebuild("Settings = { size = \"large\", scale = 2 }\n"), RebuildScope::None),
            "an added constructor entry must trigger a rebuild",
        );
        assert!(
            matches!(rebuild("\n\nSettings = {\n    size = \"large\", scale = 2,\n}\n"), RebuildScope::None),
            "moving the constructor must not trigger a rebuild",
        );
    }

    #[test]
    fn maybe_rebuild_workspace_refreshes_callback_registries() {
        // Editing a `GenerateCallbackEvents(...)` event list must refresh the
        // per-file callback-registry map (so completion/validation aren't stale).
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/reg.lua".parse().unwrap();
        let file_path = PathBuf::from("/project/reg.lua");

        let src1 = "---@generates-events 1 Event\nfunction Reg:GenerateCallbackEvents(events) end\nReg:GenerateCallbackEvents({ \"Foo\" })\n";
        let tree1 = crate::syntax::parser::parse(src1);
        let root1 = crate::syntax::SyntaxNode::new_root(&tree1);
        let _ = maybe_rebuild_workspace(&uri, root1, &mut ws);
        let regs = ws.ws_file_callback_registries.get(&file_path).expect("registry recorded on open");
        assert!(regs.iter().any(|r| r.inline_events.iter().any(|e| e == "Foo")), "Foo recorded: {regs:?}");

        // Change the declared event — must re-scan and trigger a Full rebuild.
        let src2 = "---@generates-events 1 Event\nfunction Reg:GenerateCallbackEvents(events) end\nReg:GenerateCallbackEvents({ \"Bar\" })\n";
        let tree2 = crate::syntax::parser::parse(src2);
        let root2 = crate::syntax::SyntaxNode::new_root(&tree2);
        let scope = maybe_rebuild_workspace(&uri, root2, &mut ws);
        assert!(matches!(scope, RebuildScope::Full), "callback-event change must trigger Full rebuild");
        let regs = ws.ws_file_callback_registries.get(&file_path).expect("registry still recorded");
        assert!(regs.iter().any(|r| r.inline_events.iter().any(|e| e == "Bar")), "Bar recorded after edit: {regs:?}");
        assert!(!regs.iter().any(|r| r.inline_events.iter().any(|e| e == "Foo")), "stale Foo cleared: {regs:?}");
    }

    #[test]
    fn rebuild_scope_merge_precedence() {
        // None < Incremental < Full.
        let inc_a = RebuildScope::Incremental(["A".to_string()].into_iter().collect());
        let inc_b = RebuildScope::Incremental(["B".to_string()].into_iter().collect());

        match inc_a.merge(inc_b) {
            RebuildScope::Incremental(names) => {
                assert!(names.contains("A") && names.contains("B"), "union of names: {names:?}");
            }
            _ => panic!("two Incrementals must union"),
        }

        assert!(matches!(RebuildScope::None.merge(RebuildScope::Full), RebuildScope::Full));
        assert!(matches!(RebuildScope::Full.merge(RebuildScope::Incremental(HashSet::default())), RebuildScope::Full));
        let merged = RebuildScope::None.merge(RebuildScope::Incremental(["X".to_string()].into_iter().collect()));
        assert!(matches!(merged, RebuildScope::Incremental(_)));
        assert!(matches!(RebuildScope::None.merge(RebuildScope::None), RebuildScope::None));
    }

    #[test]
    fn file_unaffected_by_textual_filter() {
        let affected: HashSet<String> =
            ["TimeParts".to_string(), "Widget".to_string()].into_iter().collect();
        // No affected name appears → the file's prior diagnostics may be reused.
        assert!(file_unaffected_by("local x = 1\nreturn x", &affected));
        // Mentions an affected class → must be re-analyzed (cannot reuse).
        assert!(!file_unaffected_by("---@type TimeParts\nlocal t", &affected));
        assert!(!file_unaffected_by("Widget:New()", &affected));
        // Empty affected set: nothing can be affected, so reuse is always valid.
        assert!(file_unaffected_by("anything TimeParts", &HashSet::default()));
        // Word-boundary matching: "ID" inside "GUID" is not a match (reduces
        // false positives for short class names).
        let short: HashSet<String> = ["ID".to_string(), "UI".to_string()].into_iter().collect();
        assert!(file_unaffected_by("local GUID = 'abc'", &short), "ID inside GUID: no boundary");
        assert!(file_unaffected_by("local unique_id = 1", &short), "ID preceded by underscore");
        assert!(!file_unaffected_by("local ID = 1", &short), "ID at word boundary: match");
        assert!(!file_unaffected_by("---@type UI\nlocal x", &short), "UI after space: match");
        assert!(file_unaffected_by("local uiScale = 2", &short), "UI followed by letter: no boundary");
        // Non-ASCII names: a failed match steps over its whole first character.
        let cyrillic: HashSet<String> = ["Окно".to_string()].into_iter().collect();
        assert!(!file_unaffected_by("---@class Frame_Окно : Окно\nlocal x", &cyrillic), "second occurrence matches");
        assert!(file_unaffected_by("---@class Frame_Окно\nlocal x", &cyrillic), "only a failed match");
        let wide: HashSet<String> = ["日本".to_string(), "𝔸".to_string()].into_iter().collect();
        assert!(file_unaffected_by("local x_日本, y_𝔸", &wide));
        assert!(!file_unaffected_by("local x_𝔸 = 𝔸", &wide));
    }

    #[test]
    fn rebuild_retains_stale_cache_for_incremental_reuse() {
        // `rebuild()` must bump the generation (invalidating the cache for fresh
        // serving) while RETAINING the prior entries so the next incremental warm
        // can reuse them and `handle_workspace_diagnostic` can serve them during a
        // background warm. Regression guard for the warm-incremental enablement.
        let mut ws = WorkspaceState::for_test(None);
        let gen0 = ws.ws_generation;
        ws.cached_ws_diagnostics =
            Some((gen0, vec![("file:///a.lua".to_string(), Vec::new())]));
        ws.rebuild();
        assert_eq!(ws.ws_generation, gen0 + 1, "rebuild bumps generation");
        let (cached_gen, entries) = ws
            .cached_ws_diagnostics
            .as_ref()
            .expect("cache retained after rebuild");
        assert_eq!(*cached_gen, gen0, "retained entries keep their (now stale) generation");
        assert_eq!(entries.len(), 1, "prior entries retained for incremental reuse");
    }

    #[test]
    fn warm_inputs_clones_prior_without_clearing_cache() {
        let mut ws = WorkspaceState::for_test(None);
        ws.cached_ws_diagnostics =
            Some((ws.ws_generation, vec![("file:///a.lua".to_string(), Vec::new())]));
        // Incremental warm: prior is carried for splice, and the live cache is
        // left in place so pulls during the background warm still serve it.
        let affected: HashSet<String> = ["Foo".to_string()].into_iter().collect();
        let inputs = ws.warm_inputs(Some(affected));
        assert!(inputs.prior.is_some(), "incremental warm carries prior entries");
        assert!(
            ws.cached_ws_diagnostics.is_some(),
            "warm_inputs must NOT clear the cache (served during the warm)"
        );
        // Full warm: no prior baseline (every file is recomputed).
        let inputs_full = ws.warm_inputs(None);
        assert!(inputs_full.prior.is_none());
    }

    /// Remove `dir` on drop so a panic mid-test never leaks the temp workspace.
    /// Used only by the symlink/hardlink dedup tests, which are `unix`/`windows`-gated.
    #[cfg(any(unix, windows))]
    struct TempDirGuard(PathBuf);
    #[cfg(any(unix, windows))]
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A library reachable both as its own folder and via a symlink into an addon's
    /// `Libs/` must be scanned exactly once — not once per alias — and navigation
    /// must land in the real source, not the vendored symlink. Regression for the
    /// duplicate-definition / divergent-cache reports on symlinked vendored libraries.
    #[cfg(unix)]
    #[test]
    fn symlinked_library_scanned_once() {
        use std::os::unix::fs::symlink;

        // Per-process-unique name: concurrent worktree runs share /tmp.
        let root = std::env::temp_dir()
            .join(format!("wowlua_ls_test_symlink_dedup_{}", std::process::id()));
        let _guard = TempDirGuard(root.clone());
        let _ = std::fs::remove_dir_all(&root);

        let lib = root.join("LibFoo");
        let addon_libs = root.join("AddonA").join("Libs");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&addon_libs).unwrap();
        std::fs::write(lib.join("LibFoo.lua"), "---@class FooLib\nFooLib = {}\n").unwrap();
        // AddonA/Libs/LibFoo -> ../../LibFoo (vendoring-by-symlink, as reported).
        symlink(&lib, addon_libs.join("LibFoo")).unwrap();

        let mut configs = crate::config::ProjectConfigs::default();
        let scan = crate::lsp::scan_workspace(std::slice::from_ref(&root), &mut configs);

        let foo: Vec<_> = scan.classes.iter().filter(|c| c.name == "FooLib").collect();
        assert_eq!(
            foo.len(),
            1,
            "symlinked library must register its @class once, not once per alias"
        );
        // The retained copy is the real file, not the symlinked alias.
        let def_path = foo[0].def_path.as_ref().expect("class carries a def_path");
        assert_eq!(
            def_path,
            &lib.join("LibFoo.lua"),
            "navigation should resolve to the real source, not the vendored symlink"
        );
    }

    /// Links back up the tree don't make the scan endless: two in one directory
    /// once doubled the walk at every level, until the path-length limit, so the
    /// server never finished starting. Each directory is walked once by a link,
    /// and one above the scan's root not at all: it would take in the root's
    /// siblings.
    #[cfg(unix)]
    #[test]
    fn links_to_ancestors_end_the_scan() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("wowlua_ls_test_symlink_cycle_{}", std::process::id()));
        let _guard = TempDirGuard(root.clone());
        let _ = std::fs::remove_dir_all(&root);
        let addon = root.join("Addon");
        let lib = root.join("Shared [old]").join("LibFoo");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(addon.join("Addon.lua"), "print(1)\n").unwrap();
        std::fs::write(lib.join("LibFoo.lua"), "print(2)\n").unwrap();
        std::fs::create_dir_all(root.join("Other")).unwrap();
        std::fs::write(root.join("Other").join("Other.lua"), "print(3)\n").unwrap();
        for (link, target) in [
            (addon.join("up"), PathBuf::from("..")),
            (addon.join("up2"), PathBuf::from("..")),
            (addon.join("here"), PathBuf::from(".")),
            (lib.join("top"), root.clone()),
            // Two links to one library outside the root: walked once.
            (addon.join("LibA"), lib.clone()),
            (addon.join("LibB"), lib.clone()),
        ] {
            symlink(target, link).unwrap();
        }

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let scan_root = addon.clone();
        std::thread::spawn(move || {
            let (mut lua, mut xml) = (Vec::new(), Vec::new());
            collect_lua_paths_filtered(&scan_root, &mut lua, &mut xml, &mut crate::config::ProjectConfigs::default());
            let _ = done_tx.send(lua);
        });
        let lua = done_rx.recv_timeout(Duration::from_secs(30)).expect("the scan ends");
        assert_eq!(lua, vec![addon.join("Addon.lua"), addon.join("LibA").join("LibFoo.lua")]);
    }

    /// Hardlinked (rather than symlinked) duplicate library files must also collapse
    /// to a single scan — identity keys on the file's real device+inode (Unix) /
    /// volume-serial+file-index (Windows), which hardlinks share. Runs on both
    /// families (the fix that made this build on stable Windows lives on that path) —
    /// but not others: off unix/windows `file_identity` returns `None` and the two
    /// hardlink paths would key by literal path and register the class twice.
    #[cfg(any(unix, windows))]
    #[test]
    fn hardlinked_library_scanned_once() {
        let root = std::env::temp_dir()
            .join(format!("wowlua_ls_test_hardlink_dedup_{}", std::process::id()));
        let _guard = TempDirGuard(root.clone());
        let _ = std::fs::remove_dir_all(&root);

        let lib = root.join("LibFoo");
        let addon_libs = root.join("AddonB").join("Libs").join("LibFoo");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&addon_libs).unwrap();
        let real = lib.join("LibFoo.lua");
        std::fs::write(&real, "---@class FooLib\nFooLib = {}\n").unwrap();
        // AddonB/Libs/LibFoo/LibFoo.lua is a hardlink to the real file (same inode).
        std::fs::hard_link(&real, addon_libs.join("LibFoo.lua")).unwrap();

        let mut configs = crate::config::ProjectConfigs::default();
        let scan = crate::lsp::scan_workspace(std::slice::from_ref(&root), &mut configs);

        let foo: Vec<_> = scan.classes.iter().filter(|c| c.name == "FooLib").collect();
        assert_eq!(
            foo.len(),
            1,
            "hardlinked library must register its @class once, not once per link"
        );
    }

    fn setup_unused_function_fixture() -> (WarmFiles, Arc<PreResolvedGlobals>, Arc<crate::config::ProjectConfigs>) {
        build_ws_fixture(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/unused-function"))
    }

    /// Scan a fixture directory and build the `(files, pre_globals, configs)`
    /// triple `compute_ws_diagnostics` needs. Shared by the unused-function tests.
    fn build_ws_fixture(scan_dir: PathBuf) -> (WarmFiles, Arc<PreResolvedGlobals>, Arc<crate::config::ProjectConfigs>) {
        let mut configs = crate::config::ProjectConfigs::default();
        configs.try_load(&scan_dir);
        let scan = crate::lsp::scan_workspace(std::slice::from_ref(&scan_dir), &mut configs);
        let (sc, mut sa, sg, ans, se, ws_callable) = (
            scan.classes, scan.aliases, scan.globals,
            scan.addon_ns_class_files, scan.events, scan.callable_classes,
        );
        crate::annotations::register_event_type_aliases(&mut sa, &se);
        let implicit_protected_prefix = configs.implicit_protected_prefix_for(&scan_dir);
        let mut pg = PreResolvedGlobals::build(&sg, &sc, &sa, implicit_protected_prefix, &ans, &ws_callable);
        pg.merge_events(&se);
        let configs = Arc::new(configs);
        let files = WarmFiles {
            paths: collect_lua_paths(&scan_dir, &mut crate::config::ProjectConfigs::default()),
            buffers: HashMap::default(),
            own_functions: crate::diagnostics::unused_function::scanned_function_keys_by_file(&sg),
        };
        (files, Arc::new(pg), configs)
    }

    #[test]
    fn meta_file_functions_excluded_from_crossfile_unused() {
        // A function/method declared in a `---@meta` file is a declaration stub,
        // so "no references in workspace" is expected — it must NOT be reported as
        // unused-function (issue #59). A genuinely-unused function in a NON-meta
        // file in the same workspace must still be flagged, so the exclusion is
        // proven specific to meta files (and the meta assertion is non-vacuous).
        let scan_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/unused-function-meta");
        let (files, pre_globals, configs) = build_ws_fixture(scan_dir.clone());
        let crossfile = full_warm_crossfile(&files, &pre_globals, &configs);

        let meta_uri = abs_path_to_uri(&scan_dir.join("types.lua")).unwrap().to_string();
        let consumer_uri = abs_path_to_uri(&scan_dir.join("consumer.lua")).unwrap().to_string();

        // The @meta file contributes NO cross-file unused-function diagnostics,
        // for either its methods (Pass 2) or its global stub (Pass 1).
        assert!(
            crossfile.get(&meta_uri).is_none_or(|d| d.is_empty()),
            "@meta file must not produce cross-file unused-function diagnostics, got {:?}",
            crossfile.get(&meta_uri),
        );

        // The non-meta consumer's genuinely-unused function IS still flagged —
        // this fails if the fix is reverted only via the meta assertion above, but
        // guarantees the pass ran at all (guards against a vacuous pass).
        assert!(
            crossfile.get(&consumer_uri).is_some_and(|d| !d.is_empty()),
            "non-meta unused function must still be flagged (the cross-file pass must run)",
        );
    }

    /// Run the cross-file check on `ws`'s references and show its results, as
    /// the main loop does once idle, converting them here instead of on a
    /// background thread.
    fn run_crossfile(ws: &mut WorkspaceState) {
        if let Some(changes) = crossfile_changes(ws) {
            let configs = Arc::clone(&ws.configs);
            let conversion = convert_crossfile(changes, &configs);
            install_crossfile_conversion(ws, conversion);
        }
    }

    /// Run a warm of `files` against `ws`'s index — incremental over `affected`
    /// when given — and record the references it collected, as the main loop
    /// does with a warm's result.
    fn warm_references(ws: &mut WorkspaceState, files: &WarmFiles, affected: Option<&HashSet<String>>) {
        let prior = ws.cached_ws_diagnostics.as_ref().map(|(_, entries)| entries.clone());
        let (diagnostics, references) = compute_ws_diagnostics(
            files, &ws.pre_globals, &ws.configs, &[], affected, prior.as_deref(), &|| false,
        );
        ws.cached_ws_diagnostics = Some((ws.ws_generation, diagnostics));
        install_warm_references(ws, references.expect("an uncancelled warm collects references"));
    }

    /// [`warm_references`] over every workspace file.
    fn warm_workspace(ws: &mut WorkspaceState, affected: Option<&HashSet<String>>) {
        let files = ws.warm_files();
        warm_references(ws, &files, affected);
    }

    /// The cross-file diagnostics, by URI, a full warm of `files` shows.
    fn full_warm_crossfile(
        files: &WarmFiles,
        pre_globals: &Arc<PreResolvedGlobals>,
        configs: &Arc<crate::config::ProjectConfigs>,
    ) -> CrossfileDiagnostics {
        let mut ws = WorkspaceState::for_test(None);
        ws.pre_globals = Arc::clone(pre_globals);
        ws.configs = Arc::clone(configs);
        warm_references(&mut ws, files, None);
        run_crossfile(&mut ws);
        ws.cached_crossfile_diagnostics
    }

    /// A namespace method referenced only from its own file (`Locate`) and one
    /// nothing references (`Save`). The cross-file pass matches same-file
    /// references to a method by its definition offset.
    const SAME_FILE_REFS: &str = "\
local _, Addon = ...

function Addon:Save()
    return self:Locate()
end

function Addon:Locate()
    return 1
end
";

    /// [`SAME_FILE_REFS`] with an unsaved line above both methods that rebuilds
    /// the index, moving them one line down.
    fn same_file_refs_edited() -> String {
        SAME_FILE_REFS.replacen("...\n", "...\nAddon.version = 1\n", 1)
    }

    /// A workspace holding [`SAME_FILE_REFS`] on disk with `unused-function` on,
    /// scanned from disk. Returns its directory and the file's path.
    fn same_file_refs_workspace(name: &str) -> (PathBuf, PathBuf, WorkspaceState) {
        let (dir, ws) = unused_function_workspace(name, &[("Store.lua", SAME_FILE_REFS)]);
        let path = dir.join("Store.lua");
        (dir, path, ws)
    }

    /// A temporary workspace of `files` (name, text) with `unused-function` on,
    /// scanned from disk. Returns its directory.
    fn unused_function_workspace(name: &str, files: &[(&str, &str)]) -> (PathBuf, WorkspaceState) {
        let dir = std::env::temp_dir().join(format!("wowlua_ls_test_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wowluarc.json"), r#"{ "diagnostics": { "enable": ["unused-function"] } }"#).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        (dir, ws)
    }

    /// Scan `path` from `text` as the editor's buffer (`didOpen`/`didChange`) or,
    /// with `None`, from disk once closed, rebuilding the index if that changed it.
    fn scan_as(ws: &mut WorkspaceState, path: &Path, text: Option<&str>) -> RebuildScope {
        let saved;
        let text = match text {
            Some(text) => {
                ws.document_overrides.write().unwrap().insert(path.to_path_buf(), text.to_string());
                text
            }
            None => {
                ws.document_overrides.write().unwrap().remove(path);
                saved = std::fs::read_to_string(path).unwrap();
                &saved
            }
        };
        let tree = crate::syntax::parser::parse(text);
        maybe_rebuild_workspace(&abs_path_to_uri(path).unwrap(), crate::syntax::SyntaxNode::new_root(&tree), ws)
    }

    /// The cross-file `unused-function` items a full warm reports in `path`, as
    /// (0-based line, message).
    fn crossfile_unused(ws: &mut WorkspaceState, path: &Path) -> Vec<(u32, String)> {
        warm_workspace(ws, None);
        run_crossfile(ws);
        crossfile_items(&ws.cached_crossfile_diagnostics, path)
    }

    /// `path`'s items in `crossfile`, as (0-based line, message).
    fn crossfile_items(crossfile: &CrossfileDiagnostics, path: &Path) -> Vec<(u32, String)> {
        let uri = abs_path_to_uri(path).unwrap().to_string();
        crossfile.get(&uri).into_iter().flatten()
            .map(|d| (d.range.start.line, d.message.clone()))
            .collect()
    }

    const SAVE_UNUSED: &str = "unused function 'Save' (no references in workspace)";

    /// A full warm read an open file from disk while the index held its unsaved
    /// buffer, so a method's same-file references matched no definition: it was
    /// reported unused under a lens counting them. The warm reads each file as its
    /// latest scan did and names its methods by that scan's offsets — the buffer
    /// moved without a rebuild too, where the item follows them — and reads it
    /// from disk again once it is closed.
    #[test]
    fn crossfile_unused_reads_files_as_last_scanned() {
        let (dir, path, mut ws) = same_file_refs_workspace("crossfile_unused_buffers");
        assert_eq!(crossfile_unused(&mut ws, &path), vec![(2, SAVE_UNUSED.to_string())], "saved");

        let edited = same_file_refs_edited();
        assert!(scan_as(&mut ws, &path, Some(&edited)).is_rebuild());
        assert_eq!(crossfile_unused(&mut ws, &path), vec![(3, SAVE_UNUSED.to_string())], "unsaved edit");

        let moved = format!("-- note\n{edited}");
        assert!(!scan_as(&mut ws, &path, Some(&moved)).is_rebuild());
        assert_eq!(crossfile_unused(&mut ws, &path), vec![(4, SAVE_UNUSED.to_string())], "moved without a rebuild");

        // Closed without saving: the disk text again.
        assert!(scan_as(&mut ws, &path, None).is_rebuild());
        assert_eq!(crossfile_unused(&mut ws, &path), vec![(2, SAVE_UNUSED.to_string())], "closed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// XML handlers and `.toc` headers naming a function are references to it, taken
    /// again from each rescan: removing them makes the function unused.
    #[test]
    fn crossfile_unused_follows_xml_and_toc_callbacks() {
        let xml = |handlers: &str| format!(
            "<Ui><Frame name=\"HandlerFrame\" mixin=\"HandlerMixin\"><Scripts>{handlers}</Scripts></Frame></Ui>"
        );
        let lua = "HandlerMixin = {}\nfunction HandlerMixin:OnDragStart() end\nfunction Handler_OnClick() end\nfunction Handler_OnShow() end\nfunction Handler_Compartment() end\n";
        let (dir, mut ws) = unused_function_workspace("crossfile_unused_xml_toc", &[
            ("Handler.lua", lua),
            ("Handler.xml", &xml("<OnDragStart method=\"OnDragStart\"/><OnClick function=\"Handler_OnClick\"/><OnShow>Handler_OnShow(self)</OnShow>")),
            ("Handler.toc", "## Interface: 110200\n## AddonCompartmentFunc: Handler_Compartment\nHandler.lua\nHandler.xml\n"),
        ]);
        let path = dir.join("Handler.lua");
        assert_eq!(crossfile_unused(&mut ws, &path), vec![]);

        std::fs::write(dir.join("Handler.xml"), xml("")).unwrap();
        std::fs::write(dir.join("Handler.toc"), "## Interface: 110200\nHandler.lua\nHandler.xml\n").unwrap();
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let lines: Vec<u32> = crossfile_unused(&mut ws, &path).into_iter().map(|(line, _)| line).collect();
        assert_eq!(lines, [1, 2, 3, 4]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writing a callback of an object another file hands to its framework: the
    /// warm after the edit doesn't report it unused.
    #[test]
    fn crossfile_unused_callback_added_in_another_file() {
        let lib = "---@class PluginBase\n---@field OnStop? fun(self)\n---@class PluginLib\nPluginLib = {}\n\
            ---@generic T: PluginBase\n---@param object T\n---@return T\nfunction PluginLib:New(object) return object end\n";
        for (name, make, plugin) in [
            ("global", "Plug = {}\nPluginLib:New(Plug)\n", "function Plug.Dead() end\n"),
            ("namespace", "local _, ns = ...\nPluginLib:New(ns)\n", "local _, ns = ...\nfunction ns.Dead() end\n"),
            ("field", "local _, ns = ...\nns.plug = {}\nPluginLib:New(ns.plug)\n", "local _, ns = ...\nfunction ns.plug.Dead() end\n"),
        ] {
            let (dir, mut ws) = unused_function_workspace(
                &format!("crossfile_unused_callback_{name}"),
                &[("Lib.lua", lib), ("Make.lua", make), ("Plugin.lua", plugin), ("Plugin.toc", "## Interface: 110200\nLib.lua\nMake.lua\nPlugin.lua\n")],
            );
            let path = dir.join("Plugin.lua");
            let dead = crossfile_unused(&mut ws, &path);
            assert_eq!(dead.len(), 1, "{name}: {dead:?}");

            let mut documents = HashMap::default();
            // An edit to the addon namespace has a warm re-analyze no closed file.
            if name != "global" {
                edit_document(&mut ws, &mut documents, &dir.join("Make.lua"), make);
            }
            let edited = format!("{plugin}{}", plugin.lines().last().unwrap().replace("Dead", "OnStop"));
            let scope = edit_document(&mut ws, &mut documents, &path, &edited);
            assert!(scope.is_rebuild(), "{name}");
            refresh_open_references(&documents, &mut ws);
            let affected = match &scope {
                RebuildScope::Incremental(names) => Some(ws.affected_names(names.clone())),
                _ => None,
            };
            warm_workspace(&mut ws, affected.as_ref());
            run_crossfile(&mut ws);
            assert_eq!(crossfile_items(&ws.cached_crossfile_diagnostics, &path), dead, "{name}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A full rescan scans the open files it reads from their buffers, so a warm
    /// reads them that way too.
    #[test]
    fn crossfile_unused_after_rescan_reads_open_buffers() {
        let (dir, path, mut ws) = same_file_refs_workspace("crossfile_unused_rescan");
        ws.document_overrides.write().unwrap().insert(path.clone(), same_file_refs_edited());
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        assert_eq!(crossfile_unused(&mut ws, &path), vec![(3, SAVE_UNUSED.to_string())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The scans of a full rescan's second pass (instance fields here) parse an
    /// open file from the editor buffer its first pass read, not from disk.
    #[test]
    fn rescan_second_pass_reads_open_buffers() {
        let dir = std::env::temp_dir().join(format!("wowlua_ls_test_rescan_pass2_buffers_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Widget.lua");
        let saved = "---@class Widget\nWidget = {}\n\nfunction Widget:Init()\nend\n";
        std::fs::write(&path, saved).unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        let unsaved = saved.replace("Init()\n", "Init()\n    self.count = 0\n");
        ws.document_overrides.write().unwrap().insert(path.clone(), unsaved);
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let fields: Vec<&str> = ws.ws_file_self_fields.get(&path).into_iter().flatten()
            .map(|field| field.field_name.as_str())
            .collect();
        assert_eq!(fields, ["count"]);

        // Closed without saving: the disk text again.
        ws.document_overrides.write().unwrap().remove(&path);
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        assert!(!ws.ws_file_self_fields.contains_key(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A method another file calls, and the file calling it.
    const LIB: &str = "\
---@class Lib
Lib = {}

function Lib:Ping()
end
";
    const PING_UNUSED: &str = "unused function 'Lib:Ping' (no references in workspace)";

    /// Open `path` with `text` (or edit it to that) as `didOpen`/`didChange` and
    /// Phase 4 leave it: scanned, rebuilding the index if that changed it, and
    /// analyzed. A rebuild has Phase 4 re-analyze every open document too.
    fn edit_document(ws: &mut WorkspaceState, documents: &mut HashMap<String, Document>, path: &Path, text: &str) -> RebuildScope {
        let scope = scan_as(ws, path, Some(text));
        let rebuilt = scope.is_rebuild();
        let uri = abs_path_to_uri(path).unwrap();
        documents.insert(uri.to_string(), Document {
            text: text.to_string(), pending_text: None, analysis: None, tree: None,
            toc: None, plugin_diags: Vec::new(), dirty: false, ws_generation: ws.ws_generation,
            pending_line_delta: None, pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false,
        });
        for (uri_str, doc) in documents.iter_mut() {
            if rebuilt || doc.analysis.is_none() {
                let uri = lsp_types::Uri::from_str(uri_str).unwrap();
                let (tree, analysis) = analyze_lua(&uri, &doc.text, &ws.pre_globals, &ws.configs);
                doc.tree = Some(tree);
                doc.analysis = Some(analysis);
                doc.ws_generation = ws.ws_generation;
            }
        }
        scope
    }

    /// Close `path` without saving, as `didClose` does: its references are a
    /// warm's to record again, from disk.
    fn close_document(ws: &mut WorkspaceState, documents: &mut HashMap<String, Document>, path: &Path) {
        documents.remove(&abs_path_to_uri(path).unwrap().to_string());
        ws.ws_file_scanned_buffers.remove(path);
        forget_open_references(ws, path);
        scan_as(ws, path, None);
    }

    /// Adding the only call to a method in an open document clears its cross-file
    /// `unused-function` once the document is re-analyzed, and removing it brings
    /// it back: the body edit rebuilds nothing, so no warm runs to notice.
    #[test]
    fn crossfile_unused_follows_open_document_edits() {
        let (dir, mut ws) = unused_function_workspace(
            "crossfile_unused_edits", &[("Lib.lua", LIB), ("User.lua", "local x = 1\nreturn x\n")],
        );
        let (lib, user) = (dir.join("Lib.lua"), dir.join("User.lua"));
        warm_workspace(&mut ws, None);
        run_crossfile(&mut ws);
        assert_eq!(crossfile_items(&ws.cached_crossfile_diagnostics, &lib), vec![(3, PING_UNUSED.to_string())]);

        let mut documents = HashMap::default();
        edit_document(&mut ws, &mut documents, &user, "Lib:Ping()\n");
        refresh_open_references(&documents, &mut ws);
        run_crossfile(&mut ws);
        assert!(!ws.warm_in_flight && ws.cached_crossfile_diagnostics.is_empty(), "called: {:?}", ws.cached_crossfile_diagnostics);

        edit_document(&mut ws, &mut documents, &user, "local x = 1\nreturn x\n");
        refresh_open_references(&documents, &mut ws);
        run_crossfile(&mut ws);
        assert_eq!(crossfile_items(&ws.cached_crossfile_diagnostics, &lib), vec![(3, PING_UNUSED.to_string())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A warm reads each file as it was when the warm started: a document opened
    /// or edited since keeps its own, newer references. Once it is closed without
    /// saving, a warm records its disk text's.
    #[test]
    fn crossfile_warm_keeps_open_documents_references() {
        let (dir, mut ws) = unused_function_workspace(
            "crossfile_unused_warm_open", &[("Lib.lua", LIB), ("User.lua", "local x = 1\nreturn x\n")],
        );
        let (lib, user) = (dir.join("Lib.lua"), dir.join("User.lua"));
        warm_workspace(&mut ws, None);
        let started = ws.warm_files();
        let mut documents = HashMap::default();
        edit_document(&mut ws, &mut documents, &user, "Lib:Ping()\n");
        refresh_open_references(&documents, &mut ws);
        warm_references(&mut ws, &started, None);
        run_crossfile(&mut ws);
        assert!(ws.cached_crossfile_diagnostics.is_empty(), "open: {:?}", ws.cached_crossfile_diagnostics);

        close_document(&mut ws, &mut documents, &user);
        warm_workspace(&mut ws, None);
        run_crossfile(&mut ws);
        assert_eq!(crossfile_items(&ws.cached_crossfile_diagnostics, &lib), vec![(3, PING_UNUSED.to_string())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file closed without saving is read from disk again, even when a rebuild
    /// while it was open (another file's edit) built the index from its buffer:
    /// neither its per-file diagnostics nor its references are the discarded text's.
    #[test]
    fn crossfile_closed_file_is_read_from_disk() {
        let (dir, mut ws) = unused_function_workspace(
            "crossfile_unused_closed_disk", &[("Lib.lua", LIB), ("User.lua", "local x = 1\nreturn x\n")],
        );
        let (lib, user) = (dir.join("Lib.lua"), dir.join("User.lua"));
        warm_workspace(&mut ws, None);
        let mut documents = HashMap::default();
        edit_document(&mut ws, &mut documents, &user, "Lib:Ping()\nNotDefinedAnywhere()\n");
        let pong = LIB.replace("function Lib:Ping()", "function Lib:Pong() end\n\nfunction Lib:Ping()");
        assert!(edit_document(&mut ws, &mut documents, &lib, &pong).is_rebuild());
        refresh_open_references(&documents, &mut ws);

        close_document(&mut ws, &mut documents, &user);
        warm_workspace(&mut ws, None);
        run_crossfile(&mut ws);
        let user_uri = abs_path_to_uri(&user).unwrap().to_string();
        let per_file = ws.cached_ws_diagnostics.as_ref().unwrap().1.iter()
            .find(|(uri, _)| *uri == user_uri)
            .map(|(_, diags)| diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>());
        assert_eq!(per_file, Some(Vec::new()), "User.lua's per-file diagnostics are its disk text's");
        assert_eq!(
            crossfile_items(&ws.cached_crossfile_diagnostics, &lib),
            vec![
                (3, "unused function 'Lib:Pong' (no references in workspace)".to_string()),
                (5, PING_UNUSED.to_string()),
            ],
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A method moved to another file keeps the references recorded before the
    /// move, from files no warm analyzes again: an addon namespace's methods
    /// change only the namespace, which no file's text names, so an incremental
    /// warm re-analyzes none of their callers.
    #[test]
    fn crossfile_references_follow_a_moved_method() {
        let (dir, mut ws) = unused_function_workspace(
            "crossfile_unused_moved", &[
                ("A.lua", "local _, ns = ...\nfunction ns:Foo() return 1 end\n"),
                ("B.lua", "local _, ns = ...\nreturn ns:Foo()\n"),
                ("C.lua", "local _, ns = ...\n"),
            ],
        );
        warm_workspace(&mut ws, None);
        run_crossfile(&mut ws);
        assert!(ws.cached_crossfile_diagnostics.is_empty(), "{:?}", ws.cached_crossfile_diagnostics);

        let mut documents = HashMap::default();
        for (file, text) in [("A.lua", "local _, ns = ...\n"), ("C.lua", "local _, ns = ...\nfunction ns:Foo() return 1 end\n")] {
            let RebuildScope::Incremental(names) = edit_document(&mut ws, &mut documents, &dir.join(file), text) else {
                panic!("moving the method should rebuild incrementally");
            };
            warm_workspace(&mut ws, Some(&names));
            refresh_open_references(&documents, &mut ws);
            run_crossfile(&mut ws);
        }
        assert!(ws.cached_crossfile_diagnostics.is_empty(), "{:?}", ws.cached_crossfile_diagnostics);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An `unused-function` suppressed while its file was open stays suppressed
    /// once the file is saved and closed: its diagnostics are converted again
    /// from the text on disk, not kept from the open buffer's.
    #[test]
    fn crossfile_suppression_survives_closing_the_file() {
        let (dir, mut ws) = unused_function_workspace("crossfile_unused_suppressed", &[("Lib.lua", LIB)]);
        let lib = dir.join("Lib.lua");
        warm_workspace(&mut ws, None);
        run_crossfile(&mut ws);
        assert_eq!(crossfile_items(&ws.cached_crossfile_diagnostics, &lib), vec![(3, PING_UNUSED.to_string())]);

        let mut documents = HashMap::default();
        edit_document(&mut ws, &mut documents, &lib, LIB);
        refresh_open_references(&documents, &mut ws);
        run_crossfile(&mut ws);
        let suppressed = format!("---@diagnostic disable: unused-function\n{LIB}");
        assert!(!edit_document(&mut ws, &mut documents, &lib, &suppressed).is_rebuild());
        refresh_open_references(&documents, &mut ws);
        run_crossfile(&mut ws);
        assert!(ws.cached_crossfile_diagnostics.is_empty(), "open: {:?}", ws.cached_crossfile_diagnostics);

        std::fs::write(&lib, &suppressed).unwrap();
        close_document(&mut ws, &mut documents, &lib);
        run_crossfile(&mut ws);
        assert!(ws.cached_crossfile_diagnostics.is_empty(), "closed: {:?}", ws.cached_crossfile_diagnostics);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A full rescan reads an open file outside the workspace as no workspace
    /// source: it records no scanned buffer, whose references would count.
    #[test]
    fn rescan_records_only_workspace_files_buffers() {
        let (dir, mut ws) = unused_function_workspace("crossfile_unused_rescan_outside", &[("Lib.lua", LIB)]);
        let outside = dir.with_file_name(format!("{}_outside.lua", dir.file_name().unwrap().to_string_lossy()));
        ws.document_overrides.write().unwrap().insert(dir.join("Lib.lua"), LIB.to_string());
        ws.document_overrides.write().unwrap().insert(outside.clone(), "Lib:Ping()\n".to_string());
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        assert!(ws.ws_file_scanned_buffers.contains_key(&dir.join("Lib.lua")));
        assert!(!ws.ws_file_scanned_buffers.contains_key(&outside));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An incremental warm with no prior diagnostics to reuse analyzes every
    /// file, so it completes the record of references as a full one does: the
    /// first warm after startup can be one, when an edit supersedes the initial.
    #[test]
    fn incremental_warm_without_prior_is_full() {
        let (files, pre_globals, configs) = setup_unused_function_fixture();
        let affected: HashSet<String> = ["NS".to_string()].into_iter().collect();
        let (_, references) = compute_ws_diagnostics(
            &files, &pre_globals, &configs, &[], Some(&affected), None, &|| false,
        );
        let references = references.expect("an uncancelled warm collects references");
        assert!(references.full);
        assert_eq!(references.files.len(), files.paths.len());
    }

    /// A rebuild renumbers the index's functions; references recorded before it,
    /// by a warm that doesn't run again, still name the same functions.
    #[test]
    fn crossfile_references_survive_an_index_rebuild() {
        let (dir, mut ws) = unused_function_workspace(
            "crossfile_unused_rebuild", &[("Lib.lua", LIB), ("Caller.lua", "Lib:Ping()\n")],
        );
        let lib = dir.join("Lib.lua");
        let ping_index = |ws: &WorkspaceState| ws.pre_globals.function_names.iter()
            .find(|(_, name)| *name == "Lib:Ping")
            .map(|(&func_idx, _)| func_idx);
        warm_workspace(&mut ws, None);
        run_crossfile(&mut ws);
        assert!(ws.cached_crossfile_diagnostics.is_empty(), "{:?}", ws.cached_crossfile_diagnostics);
        let before = ping_index(&ws);

        // A method added above `Ping` is built before it.
        let mut documents = HashMap::default();
        let edited = LIB.replace("function Lib:Ping()", "function Lib:Pong() end\n\nfunction Lib:Ping()");
        edit_document(&mut ws, &mut documents, &lib, &edited);
        assert_ne!(ping_index(&ws), before, "the rebuild should renumber Lib:Ping");
        refresh_open_references(&documents, &mut ws);
        run_crossfile(&mut ws);
        assert_eq!(
            crossfile_items(&ws.cached_crossfile_diagnostics, &lib),
            vec![(3, "unused function 'Lib:Pong' (no references in workspace)".to_string())],
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A closed file's cross-file diagnostics are served with its per-file ones,
    /// including after an incremental warm replaced the per-file ones (which
    /// used to carry the cross-file ones, and so dropped them).
    #[test]
    fn workspace_diagnostics_include_closed_files_crossfile_items() {
        let (dir, mut ws) = unused_function_workspace(
            "crossfile_unused_workspace_pull", &[("Lib.lua", LIB), ("User.lua", "local x = 1\nreturn x\n")],
        );
        let lib_uri = abs_path_to_uri(&dir.join("Lib.lua")).unwrap();
        let reported = |ws: &mut WorkspaceState| -> Vec<String> {
            let report = handle_workspace_diagnostic(&HashMap::default(), ws, &HashMap::default());
            report.items.into_iter()
                .filter_map(|item| match item {
                    WorkspaceDocumentDiagnosticReport::Full(full) if full.uri == lib_uri => Some(full),
                    _ => None,
                })
                .flat_map(|full| full.full_document_diagnostic_report.items)
                .filter(|d| d.code == Some(NumberOrString::String("unused-function".to_string())))
                .map(|d| d.message)
                .collect()
        };
        warm_workspace(&mut ws, None);
        run_crossfile(&mut ws);
        assert_eq!(reported(&mut ws), vec![PING_UNUSED.to_string()], "full warm");

        let affected: HashSet<String> = ["Ping".to_string()].into_iter().collect();
        warm_workspace(&mut ws, Some(&affected));
        run_crossfile(&mut ws);
        assert_eq!(reported(&mut ws), vec![PING_UNUSED.to_string()], "incremental warm re-analyzing Lib.lua");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression for the multi-file re-entrancy cycle in
    /// `resolve_deferred_class_field_type` (see the guard comment there for the
    /// mechanism): a `@class` assigned across many files, each reading its coarse
    /// fields, formerly hung the deferred harvest on load. Analyzing the trigger file
    /// must finish within the deadline; runs on a worker thread so a regression fails
    /// as a clean timeout, not a hung test binary.
    #[test]
    fn deferred_class_field_harvest_terminates_across_many_files() {
        let scan_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/deferred-field-cycle");
        let mut configs = crate::config::ProjectConfigs::default();
        configs.try_load(&scan_dir);
        let scan = crate::lsp::scan_workspace(std::slice::from_ref(&scan_dir), &mut configs);

        // `build_on_stubs` (not `build`) is what populates `deferred_class_field_paths` —
        // the map that gates the cross-file field harvest at fault here. An empty stub
        // base is fine: the deferred paths come from the workspace classes, not the base.
        let mut aliases = scan.aliases.clone();
        crate::annotations::register_event_type_aliases(&mut aliases, &scan.events);
        let empty = PreResolvedGlobals::empty();
        let mut pg = PreResolvedGlobals::build_on_stubs(
            &empty, &scan.globals, &scan.classes, &aliases, false,
            &scan.addon_ns_class_files, &scan.callable_classes,
        );
        pg.merge_events(&scan.events);
        // The harvest reads project settings off the ext table, so it must be set.
        pg.set_project_configs(Arc::new(configs.clone()));
        let pre_globals = Arc::new(pg);
        let configs = Arc::new(configs);

        // Reading a coarse cross-file field in the trigger file kicks off the harvest of
        // the many-file class — the exact operation that formerly looped.
        let trigger = scan_dir.join("trigger.lua");
        let text = std::fs::read_to_string(&trigger).expect("fixture trigger.lua must exist");
        let uri = crate::lsp::uri::abs_path_to_uri(&trigger).expect("trigger uri");

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let tree = parse_lua(&text);
            let _ = analyze_lua_parsed(&uri, &pre_globals, &configs, &tree);
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(60)).is_ok(),
            "deferred cross-file class-field harvest did not terminate within 60s — the \
             multi-file re-entrancy guard in resolve_deferred_class_field_type regressed",
        );
    }

    /// A dirty document with genuine pending edits must NOT be batched by
    /// `try_batch_analyze` — it has to go through the sequential Phase 4 path, which
    /// invalidates the file's deferred cross-file `@class` field memo and re-marks the
    /// documents that harvested from it. Batching it instead left cross-file field
    /// types (and their diagnostics) stale in referencing files until a close+reopen —
    /// the "analysis doesn't pick up changes" report this guards against. Unmodified
    /// dirty docs (post-rebuild warming) still batch.
    #[test]
    fn batch_analyze_skips_documents_with_pending_edits() {
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));

        // Three trivial dirty docs, seeded into the ws scan maps so `would_rebuild`
        // is false (the only other reason `try_batch_analyze` bails). Trivial content
        // scans to empty globals/classes/aliases regardless of synth/protected config,
        // so the seed matches whatever the batch recomputes.
        let mut documents: HashMap<String, Document> = HashMap::default();
        let uris: Vec<String> = (0..3).map(|i| format!("file:///project/f{i}.lua")).collect();
        for uri_str in &uris {
            let uri: lsp_types::Uri = uri_str.parse().unwrap();
            let path = uri_to_abs_path(&uri).unwrap();
            let src = "local x = 1\n";
            let tree = crate::syntax::parser::parse(src);
            let root = crate::syntax::SyntaxNode::new_root(&tree);
            let (mut globals, _) = crate::annotations::scan_file_globals_with_synth(
                root, Some(&path), crate::annotations::CorrelatedReturns::Skip,
                crate::annotations::ProtectedPrefix::Explicit, &crate::annotations::CreatesGlobalMap::default());
            let scan = crate::annotations::scan_all_annotations(root);
            super::scan::mark_meta_globals(&mut globals, scan.has_meta);
            ws.ws_file_globals.insert(path.clone(), globals);
            ws.ws_file_classes.insert(path.clone(), scan.classes);
            ws.ws_file_aliases.insert(path.clone(), scan.aliases);
            documents.insert(uri_str.clone(), Document {
                text: src.to_string(), pending_text: None, analysis: None, tree: None,
                toc: None, plugin_diags: Vec::new(), dirty: true, ws_generation: 0,
                pending_line_delta: None, pending_edit_map: None, cached_diagnostics: None,
                stub_open_seq: 0,
                failure: None,
                ignored: false,
            });
        }

        // Control: all three unmodified — the batch fast-path applies.
        assert!(
            try_batch_analyze(&uris, &mut documents, &ws),
            "unmodified dirty docs should batch (verifies the ws seed makes would_rebuild=false)",
        );

        // Re-dirty and give ONE doc a pending edit; the batch must now bail so the
        // sequential path (with deferred invalidation) handles the whole set.
        for (i, uri_str) in uris.iter().enumerate() {
            let doc = documents.get_mut(uri_str).unwrap();
            doc.dirty = true;
            if i == 1 {
                doc.pending_text = Some("local x = 2\n".to_string());
            }
        }
        assert!(
            !try_batch_analyze(&uris, &mut documents, &ws),
            "a dirty doc with pending edits must force the sequential path, not batch",
        );
    }

    /// A file edited by the user must be routed to the sequential path even after
    /// Phase 2 (interactive completion/signatureHelp) has consumed its
    /// `pending_text` — the state is `pending_text: None`, `dirty: true`. Without
    /// the `edited_uris` guard the batch fast-path would swallow it, and because
    /// the fast-path's own `would_rebuild` check omits self-fields / defclass
    /// fields / callbacks, a runtime field-add would be analyzed with NO workspace
    /// rebuild and NO deferred-cache invalidation — leaving cross-file consumers
    /// stale until the file is reopened (the reported "add a field, other file
    /// doesn't update until reopen" bug). `maybe_rebuild_workspace` clears the
    /// flag once it reconciles the file.
    #[test]
    fn batch_analyze_skips_edited_docs_with_consumed_pending_text() {
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));

        let mut documents: HashMap<String, Document> = HashMap::default();
        let uris: Vec<String> = (0..3).map(|i| format!("file:///project/f{i}.lua")).collect();
        let mut paths: Vec<PathBuf> = Vec::new();
        for uri_str in &uris {
            let uri: lsp_types::Uri = uri_str.parse().unwrap();
            let path = uri_to_abs_path(&uri).unwrap();
            paths.push(path.clone());
            let src = "local x = 1\n";
            let tree = crate::syntax::parser::parse(src);
            let root = crate::syntax::SyntaxNode::new_root(&tree);
            let (mut globals, _) = crate::annotations::scan_file_globals_with_synth(
                root, Some(&path), crate::annotations::CorrelatedReturns::Skip,
                crate::annotations::ProtectedPrefix::Explicit, &crate::annotations::CreatesGlobalMap::default());
            let scan = crate::annotations::scan_all_annotations(root);
            super::scan::mark_meta_globals(&mut globals, scan.has_meta);
            ws.ws_file_globals.insert(path.clone(), globals);
            ws.ws_file_classes.insert(path.clone(), scan.classes);
            ws.ws_file_aliases.insert(path.clone(), scan.aliases);
            // pending_text: None simulates Phase 2 having already consumed the edit.
            documents.insert(uri_str.clone(), Document {
                text: src.to_string(), pending_text: None, analysis: None, tree: None,
                toc: None, plugin_diags: Vec::new(), dirty: true, ws_generation: 0,
                pending_line_delta: None, pending_edit_map: None, cached_diagnostics: None,
                stub_open_seq: 0,
                failure: None,
                ignored: false,
            });
        }

        // Control: no doc is flagged as edited — the batch fast-path applies.
        assert!(
            try_batch_analyze(&uris, &mut documents, &ws),
            "unflagged dirty docs (post-rebuild re-warm) should batch",
        );

        // Flag ONE doc as edited (as didChange does). Even with pending_text: None,
        // the batch must now bail so the sequential path runs the full rebuild check.
        for uri_str in &uris {
            documents.get_mut(uri_str).unwrap().dirty = true;
        }
        ws.edited_uris.insert(paths[1].clone());
        assert!(
            !try_batch_analyze(&uris, &mut documents, &ws),
            "an edited doc (in edited_uris) must force the sequential path even with pending_text: None",
        );

        // The flag is cleared wherever the sequential path finalizes the doc (the
        // Phase-4 per-doc loop / didOpen) and removed on didClose — NOT only inside
        // maybe_rebuild_workspace (which is skipped for TOC/stub/ignored docs and
        // ones the workspace doesn't read, so clearing there alone would leak the entry). Simulate
        // that reconciliation; the now-unmodified file must batch again — proving the
        // guard is transient, not a permanent poison.
        ws.edited_uris.remove(&paths[1]);
        for uri_str in &uris {
            documents.get_mut(uri_str).unwrap().dirty = true;
        }
        assert!(
            try_batch_analyze(&uris, &mut documents, &ws),
            "after the edited flag is cleared the file is batchable again — no permanent leak",
        );
    }

    /// Regression for the `edited_uris` leak: `didClose` must remove the flag.
    /// Otherwise a file edited then closed lingers in the set forever, and once a
    /// later workspace rebuild re-dirties the open docs, `try_batch_analyze` bails
    /// on every chunk containing it — silently disabling batch-warm parallelism for
    /// the rest of the session. (The other clear sites — the Phase-4 per-doc loop
    /// and didOpen — are exercised by the end-to-end path; this pins the didClose
    /// one, which `maybe_rebuild_workspace` never reaches.)
    #[test]
    fn did_close_removes_edited_flag() {
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let (connection, _client_conn) = Connection::memory();
        let client = ClientSupport::default();
        let bg = BackgroundChannels {
            stub_tx: crossbeam_channel::unbounded().0,
            wake_tx: crossbeam_channel::unbounded().0,
            stub_open_counter: AtomicU64::new(0),
        };
        let mut progress_counter = 0i32;

        let uri: lsp_types::Uri = "file:///project/f.lua".parse().unwrap();
        let path = uri_to_abs_path(&uri).unwrap();
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(uri.to_string(), Document {
            text: "local x = 1\n".to_string(), pending_text: None, analysis: None, tree: None,
            toc: None, plugin_diags: Vec::new(), dirty: false, ws_generation: 0,
            pending_line_delta: None, pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false,
        });
        // Simulate an edit that flagged the file, then the user closing it.
        ws.edited_uris.insert(path.clone());
        assert!(ws.edited_uris.contains(&path));

        let not = lsp_server::Notification::new(
            "textDocument/didClose".to_string(),
            lsp_types::DidCloseTextDocumentParams {
                text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() },
            },
        );
        handle_notification(
            &connection, &mut documents, &mut ws, not, &None, &client, &mut progress_counter, &bg,
        );

        assert!(!documents.contains_key(&uri.to_string()), "didClose must remove the document");
        assert!(
            !ws.edited_uris.contains(&path),
            "didClose must remove the edited flag so it can't permanently poison the batch",
        );
    }

    /// Phase 4 serves the messages that arrive between the files it re-analyzes.
    /// A completion queued behind a `didChange` must be answered from that edit's
    /// text, not from the analysis of the text before it, and a notification
    /// between them (the client cancelling an earlier completion) must not hold
    /// it back until the next file.
    #[test]
    fn completion_drained_behind_an_edit_sees_the_edit() {
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let (server, client) = Connection::memory();
        let client_support = ClientSupport::default();
        let bg = BackgroundChannels {
            stub_tx: crossbeam_channel::unbounded().0,
            wake_tx: crossbeam_channel::unbounded().0,
            stub_open_counter: AtomicU64::new(0),
        };
        let mut progress_counter = 0i32;

        let uri: lsp_types::Uri = "file:///project/f.lua".parse().unwrap();
        let text = "local settings = { alpha = 1 }\n";
        let tree = parse_lua(text);
        let analysis = analyze_lua_parsed(&uri, &ws.pre_globals, &ws.configs, &tree);
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(uri.to_string(), Document {
            text: text.to_string(), pending_text: None, analysis: Some(analysis), tree: Some(tree),
            toc: None, plugin_diags: Vec::new(), dirty: false, ws_generation: ws.ws_generation,
            pending_line_delta: None, pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false,
        });

        client.sender.send(Message::Notification(Notification::new(
            "textDocument/didChange".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri, "version": 2 },
                "contentChanges": [{
                    "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 0 } },
                    "text": "settings.",
                }],
            }),
        ))).unwrap();
        client.sender.send(Message::Notification(Notification::new(
            "$/cancelRequest".to_string(),
            serde_json::json!({ "id": 0 }),
        ))).unwrap();
        client.sender.send(Message::Request(Request::new(
            RequestId::from(1),
            "textDocument/completion".to_string(),
            serde_json::json!({ "textDocument": { "uri": uri }, "position": { "line": 1, "character": 9 } }),
        ))).unwrap();

        let mut last_dirty_at = None;
        let shutdown = drain_pending_requests(
            &server, &mut documents, &mut ws, &client_support, &mut progress_counter, &bg, &mut last_dirty_at,
        );
        assert!(!shutdown);
        assert!(last_dirty_at.is_some(), "the drained edit restarts the debounce");

        let result = client.receiver.try_iter()
            .find_map(|msg| match msg {
                Message::Response(resp) if resp.id == RequestId::from(1) => resp.result,
                _ => None,
            })
            .expect("the completion is answered");
        let items = result.get("items").unwrap_or(&result).as_array().cloned().unwrap_or_default();
        let labels: Vec<&str> = items.iter().filter_map(|item| item.get("label")?.as_str()).collect();
        assert!(labels.contains(&"alpha"), "completion must read the edited text: {labels:?}");
    }

    /// The mechanism the batch-routing guard above depends on: the deferred cross-file
    /// `@class` field memo is retained across re-analyses, so after a contributing file
    /// is edited a re-analysis of a *referencing* file keeps serving the stale field
    /// type until `invalidate_deferred_for_file` drops the entry. Documents why edits
    /// must reach the invalidating (sequential) path.
    #[test]
    fn deferred_class_field_memo_needs_invalidation_after_edit() {
        let scan_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/crossfile");
        let mut configs = crate::config::ProjectConfigs::default();
        configs.try_load(&scan_dir);
        let scan = crate::lsp::scan_workspace(std::slice::from_ref(&scan_dir), &mut configs);
        let mut aliases = scan.aliases.clone();
        crate::annotations::register_event_type_aliases(&mut aliases, &scan.events);
        let empty = PreResolvedGlobals::empty();
        let mut pg = PreResolvedGlobals::build_on_stubs(
            &empty, &scan.globals, &scan.classes, &aliases, false,
            &scan.addon_ns_class_files, &scan.callable_classes,
        );
        pg.merge_events(&scan.events);
        pg.set_project_configs(Arc::new(configs.clone()));
        let pre_globals = Arc::new(pg);
        let configs = Arc::new(configs);

        // Writer assigns `self.fromB = 1 + 2` (harvested to `number`); the edit retypes
        // it to a string via a body expression the coarse scan can't see (no rebuild).
        let b_path = scan_dir.join("partial_class_split_b.lua");
        let b_before = std::fs::read_to_string(&b_path).unwrap();
        let b_after = b_before.replace("self.fromB = 1 + 2", "self.fromB = \"x\" .. \"y\"");
        assert_ne!(b_before, b_after, "fixture must contain the fromB assignment we edit");

        // Reader (a SEPARATE file) reads `s.fromB` via `@type PCS_Split`.
        let user_path = scan_dir.join("partial_class_split_user.lua");
        let user_uri = crate::lsp::uri::abs_path_to_uri(&user_path).unwrap();
        let user_text = std::fs::read_to_string(&user_path).unwrap();

        let cached = |pg: &Arc<PreResolvedGlobals>| {
            pg.deferred_harvests.top_level_class_fields("PCS_Split", |fields| fields.get("fromB").map(|f| f.ty().cloned())).flatten()
        };
        let analyze = |pg: &Arc<PreResolvedGlobals>| {
            let tree = parse_lua(&user_text);
            let _ = analyze_lua_parsed(&user_uri, pg, &configs, &tree);
        };

        pre_globals.document_overrides.write().unwrap().insert(b_path.clone(), b_before.clone());
        pre_globals.document_overrides.write().unwrap().insert(user_path.clone(), user_text.clone());
        analyze(&pre_globals);
        assert!(
            matches!(cached(&pre_globals), Some(Some(ValueType::Number))),
            "initial cross-file harvest of fromB should be `number`",
        );

        // didChange on the writer's buffer, then re-analyze the reader WITHOUT
        // invalidating: the memo is retained, so it is still `number` (stale).
        pre_globals.document_overrides.write().unwrap().insert(b_path.clone(), b_after.clone());
        analyze(&pre_globals);
        assert!(
            matches!(cached(&pre_globals), Some(Some(ValueType::Number))),
            "without invalidation the retained memo stays stale — this is why edits \
             must reach the sequential path that calls invalidate_deferred_for_file",
        );

        // Invalidating the writer's memo (what the sequential Phase 4 path does on its
        // edit) lets the next reader analysis re-harvest the fresh `string` type.
        pre_globals.invalidate_deferred_for_file(&b_path);
        analyze(&pre_globals);
        assert!(
            matches!(cached(&pre_globals), Some(Some(ValueType::String(_)))),
            "after invalidation the re-harvest should observe the edited `string` type",
        );
    }

    /// A namespace list another file builds (`ns.items = {}` filled by inserts) is
    /// harvested from that file and recorded as a dependency of its readers, so a
    /// buffer retyping the inserts reaches them without a workspace rebuild (the
    /// scan sees the same `ns.items = {}`).
    #[test]
    fn namespace_list_harvest_follows_writer_edits() {
        let dir = std::env::temp_dir().join(format!("wowlua_ns_list_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let saved = "local _, ns = ...\nns.items = {}\nns.items[#ns.items + 1] = 1\n";
        let reader_text = "local _, ns = ...\nlocal first = ns.items[1]\n";
        std::fs::write(dir.join("writer.lua"), saved).unwrap();
        std::fs::write(dir.join("reader.lua"), reader_text).unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        let mut documents: HashMap<String, Document> = HashMap::default();
        rescan_workspace_from_disk(&mut documents, &mut ws);
        let writer_uri = abs_path_to_uri(&dir.join("writer.lua")).unwrap();
        let reader_uri = abs_path_to_uri(&dir.join("reader.lua")).unwrap();
        let first = |ws: &WorkspaceState| {
            let tree = parse_lua(reader_text);
            let result = analyze_lua_parsed(&reader_uri, &ws.pre_globals, &ws.configs, &tree);
            let offset = reader_text.find("local first").unwrap() + "local ".len();
            result.hover_at(&tree, offset as u32).map(|h| h.type_str)
        };

        open_text(&mut documents, &mut ws, &reader_uri, reader_text);
        assert_eq!(first(&ws).as_deref(), Some("(local) first: number"));
        documents.get_mut(&reader_uri.to_string()).unwrap().dirty = false;

        open_text(&mut documents, &mut ws, &writer_uri, &saved.replace("= 1", "= \"one\""));
        assert!(documents[&reader_uri.to_string()].dirty, "the open reader is re-analyzed");
        assert_eq!(first(&ws).as_deref(), Some("(local) first: string"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Other files follow edits to a builder chain written in a function: one added or
    /// removed there, and a change to the argument a field's type comes from, which the
    /// workspace scan doesn't see.
    #[test]
    fn built_type_follows_chain_edits() {
        let dir = std::env::temp_dir().join(format!("wowlua_built_type_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lib = "---@class Schema\nSchema = {}\n\n---@param name string\n---@built-name 1\n---@return Schema\nfunction Schema.New(name) return Schema end\n\n\
            ---@class Map<V>\nMap = {}\n\n---@generic V\n---@param name string\n---@param map Map<V>\n---@builds-field 1 V\n---@return self\nfunction Schema:AddMapped(name, map) return self end\n\n\
            ---@return built\nfunction Schema:Commit() return {} end\n\n\
            ---@return Map<number>\nfunction Numbers() return Map end\n\n---@return Map<string>\nfunction Strings() return Map end\n";
        let empty = "local private = {}\nfunction private.Load()\nend\n";
        let built = "local private = {}\nfunction private.Load()\n    private.row = Schema.New(\"EditedRow\"):AddMapped(\"value\", Numbers()):Commit()\nend\n";
        let reader_text = "---@type EditedRow\nlocal row\nlocal value = row.value\n";
        std::fs::write(dir.join("lib.lua"), lib).unwrap();
        std::fs::write(dir.join("defs.lua"), empty).unwrap();
        std::fs::write(dir.join("reader.lua"), reader_text).unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        let mut documents: HashMap<String, Document> = HashMap::default();
        rescan_workspace_from_disk(&mut documents, &mut ws);
        let defs_uri = abs_path_to_uri(&dir.join("defs.lua")).unwrap();
        let reader_uri = abs_path_to_uri(&dir.join("reader.lua")).unwrap();
        let value = |ws: &WorkspaceState| {
            let tree = parse_lua(reader_text);
            let result = analyze_lua_parsed(&reader_uri, &ws.pre_globals, &ws.configs, &tree);
            let offset = reader_text.find("local value").unwrap() + "local ".len();
            result.hover_at(&tree, offset as u32).map(|h| h.type_str)
        };

        open_text(&mut documents, &mut ws, &reader_uri, reader_text);
        assert_eq!(value(&ws).as_deref(), Some("(local) value: ?"));

        open_text(&mut documents, &mut ws, &defs_uri, built);
        assert!(documents[&reader_uri.to_string()].dirty, "the open reader is re-analyzed");
        open_text(&mut documents, &mut ws, &reader_uri, reader_text);
        assert_eq!(value(&ws).as_deref(), Some("(local) value: number"));

        open_text(&mut documents, &mut ws, &defs_uri, &built.replace("Numbers", "Strings"));
        assert!(documents[&reader_uri.to_string()].dirty, "the open reader is re-analyzed");
        assert_eq!(value(&ws).as_deref(), Some("(local) value: string"));

        // A field added through a local the scan doesn't follow, which rebuilds nothing.
        let copied = "function Load()\n    local first = Schema.New(\"EditedRow\")\n    local copy = first\n    copy = copy:AddMapped(\"other\", Numbers())\nend\n";
        open_text(&mut documents, &mut ws, &defs_uri, copied);
        assert_eq!(value(&ws).as_deref(), Some("(local) value: ?"));
        open_text(&mut documents, &mut ws, &reader_uri, reader_text);
        open_text(&mut documents, &mut ws, &defs_uri, &copied.replace("other", "value"));
        assert!(documents[&reader_uri.to_string()].dirty, "the open reader is re-analyzed");
        assert_eq!(value(&ws).as_deref(), Some("(local) value: number"));

        open_text(&mut documents, &mut ws, &defs_uri, empty);
        assert_eq!(value(&ws).as_deref(), Some("(local) value: ?"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Other files must keep seeing an open file's unsaved edits across a workspace
    /// rebuild and a full rescan. The open-document text that cross-file harvests read
    /// instead of disk used to live only on the `PreResolvedGlobals` each rebuild
    /// replaces (so it restarted empty), and a rescan re-read every file from disk, so
    /// both reverted readers to the edited file's saved contents until its next edit.
    #[test]
    fn unsaved_edits_survive_workspace_rebuild_and_rescan() {
        let dir = std::env::temp_dir().join(format!("wowlua_unsaved_rebuild_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (writer, reader) = (dir.join("writer.lua"), dir.join("reader.lua"));
        // `self.label`'s computed value is typed by re-analyzing writer.lua, not by the
        // coarse scan. The unsaved edit retypes it and adds a global (→ rebuild).
        let saved = "---@class Widget\nlocal Widget = {}\n\nfunction Widget:Init()\n    self.label = 1 + 2\nend\n";
        let unsaved = format!("{}WIDGET_COUNT = 0\n", saved.replace("1 + 2", "\"x\" .. \"y\""));
        let reader_text = "---@type Widget\nlocal w\nlocal label = w.label\nlocal count = WIDGET_COUNT\n";
        std::fs::write(&writer, saved).unwrap();
        std::fs::write(&reader, reader_text).unwrap();

        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        let mut documents: HashMap<String, Document> = HashMap::default();
        rescan_workspace_from_disk(&mut documents, &mut ws);

        let (connection, _client_conn) = Connection::memory();
        let bg = BackgroundChannels {
            stub_tx: crossbeam_channel::unbounded().0,
            wake_tx: crossbeam_channel::unbounded().0,
            stub_open_counter: AtomicU64::new(0),
        };
        let writer_uri = abs_path_to_uri(&writer).unwrap();
        let open = lsp_server::Notification::new(
            "textDocument/didOpen".to_string(),
            lsp_types::DidOpenTextDocumentParams {
                text_document: lsp_types::TextDocumentItem {
                    uri: writer_uri.clone(), language_id: "lua".to_string(), version: 1, text: saved.to_string(),
                },
            },
        );
        let change = lsp_server::Notification::new(
            "textDocument/didChange".to_string(),
            lsp_types::DidChangeTextDocumentParams {
                text_document: lsp_types::VersionedTextDocumentIdentifier { uri: writer_uri.clone(), version: 2 },
                content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                    range: None, range_length: None, text: unsaved.clone(),
                }],
            },
        );
        for not in [open, change] {
            handle_notification(&connection, &mut documents, &mut ws, not, &None, &ClientSupport::default(), &mut 0, &bg);
        }
        // Phase 4's reconciliation of the edit: the added global rebuilds the workspace.
        let tree = parse_lua(&unsaved);
        assert!(maybe_rebuild_workspace(&writer_uri, crate::syntax::SyntaxNode::new_root(&tree), &mut ws).is_rebuild());

        let reader_uri = abs_path_to_uri(&reader).unwrap();
        let hover = |ws: &WorkspaceState, name: &str| {
            let tree = parse_lua(reader_text);
            let result = analyze_lua_parsed(&reader_uri, &ws.pre_globals, &ws.configs, &tree);
            let offset = reader_text.find(&format!("local {name}")).unwrap() + "local ".len();
            result.hover_at(&tree, offset as u32).map(|h| h.type_str)
        };
        assert_eq!(hover(&ws, "label").as_deref(), Some("(local) label: string"), "after the rebuild");

        // A config/XML/TOC save rescans the workspace; the open file is scanned from its buffer.
        rescan_workspace_from_disk(&mut documents, &mut ws);
        assert_eq!(hover(&ws, "label").as_deref(), Some("(local) label: string"), "after the rescan");
        assert_eq!(hover(&ws, "count").as_deref(), Some("(local) count: number"), "after the rescan");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Removing a class's doc comment drops it from the class's hover in its own
    /// file, though the edit is display-only and so rebuilds nothing: the
    /// workspace's table still carries the removed doc.
    #[test]
    fn removed_class_doc_leaves_its_own_file_hover() {
        let saved = "---Old doc\n---@class DocGone\nlocal DocGone = {}\n";
        let (dir, writer_uri, _reader, ws, _documents) = widget_workspace("class_doc", saved);
        let class_doc = |text: &str| {
            let tree = parse_lua(text);
            let result = analyze_lua_parsed(&writer_uri, &ws.pre_globals, &ws.configs, &tree);
            let offset = text.find("@class DocGone").unwrap() + "@class ".len();
            result.hover_at(&tree, offset as u32).and_then(|h| h.doc).map(|doc| doc.text)
        };
        assert_eq!(class_doc(saved).as_deref(), Some("Old doc"), "the saved doc shows");
        assert_eq!(class_doc("---@class DocGone\nlocal DocGone = {}\n"), None, "the removed doc is gone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    const WIDGET_SAVED: &str = "---@class Widget\nlocal Widget = {}\n\nfunction Widget:Init()\n    self.label = 1 + 2\nend\n";
    const WIDGET_READER: &str = "---@type Widget\nlocal w\nlocal label = w.label\nlocal count = WIDGET_COUNT\n";

    /// A scanned workspace, nothing open, of `writer.lua` (saved as `saved`) and
    /// `reader.lua`, which reads `Widget.label` (typed by re-analyzing the writer, not
    /// by the coarse scan) and the `WIDGET_COUNT` global. Returns the dir, the writer's
    /// and reader's URIs, the workspace and its documents.
    fn widget_workspace(tag: &str, saved: &str) -> (PathBuf, lsp_types::Uri, lsp_types::Uri, WorkspaceState, HashMap<String, Document>) {
        let dir = std::env::temp_dir().join(format!("wowlua_closed_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("writer.lua"), saved).unwrap();
        std::fs::write(dir.join("reader.lua"), WIDGET_READER).unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        let mut documents = HashMap::default();
        rescan_workspace_from_disk(&mut documents, &mut ws);
        let writer = abs_path_to_uri(&dir.join("writer.lua")).unwrap();
        let reader = abs_path_to_uri(&dir.join("reader.lua")).unwrap();
        (dir, writer, reader, ws, documents)
    }

    /// The type a fresh analysis of the reader (what Phase 4 re-runs) gives `local <name>`.
    fn reader_type(ws: &WorkspaceState, reader_uri: &lsp_types::Uri, name: &str) -> Option<String> {
        let tree = parse_lua(WIDGET_READER);
        let result = analyze_lua_parsed(reader_uri, &ws.pre_globals, &ws.configs, &tree);
        let offset = WIDGET_READER.find(&format!("local {name}")).unwrap() + "local ".len();
        result.hover_at(&tree, offset as u32).map(|h| h.type_str)
    }

    fn open_text(documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState, uri: &lsp_types::Uri, text: &str) {
        notify(documents, ws, "textDocument/didOpen", lsp_types::DidOpenTextDocumentParams {
            text_document: lsp_types::TextDocumentItem {
                uri: uri.clone(), language_id: "lua".to_string(), version: 1, text: text.to_string(),
            },
        });
    }

    fn disk_changed(documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState, uri: &lsp_types::Uri) {
        notify(documents, ws, "workspace/didChangeWatchedFiles", lsp_types::DidChangeWatchedFilesParams {
            changes: vec![lsp_types::FileEvent { uri: uri.clone(), typ: lsp_types::FileChangeType::CHANGED }],
        });
    }

    /// Closing a file without saving discards its edits for other files too. Here the
    /// edits (a new global, a retyped field, a read of an undefined global) had already
    /// been reconciled into the workspace — reopening with the unsaved text leaves the
    /// state Phase 4 leaves — so other files saw them until the close.
    #[test]
    fn closing_without_saving_reverts_other_files_to_the_saved_file() {
        let (dir, writer_uri, reader_uri, mut ws, mut documents) = widget_workspace("discard", WIDGET_SAVED);
        open_text(&mut documents, &mut ws, &reader_uri, WIDGET_READER);
        let unsaved = format!("{}WIDGET_COUNT = 0\nprint(UNSAVED_ONLY)\n", WIDGET_SAVED.replace("1 + 2", "\"x\" .. \"y\""));
        open_text(&mut documents, &mut ws, &writer_uri, &unsaved);
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: string"));
        assert_eq!(reader_type(&ws, &reader_uri, "count").as_deref(), Some("(local) count: number"));
        documents.get_mut(&reader_uri.to_string()).unwrap().dirty = false;
        ws.cached_ws_diagnostics = Some((ws.ws_generation, Vec::new()));

        close_doc(&mut documents, &mut ws, &writer_uri);
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: number"));
        assert_ne!(reader_type(&ws, &reader_uri, "count").as_deref(), Some("(local) count: number"));
        assert!(documents[&reader_uri.to_string()].dirty, "the open reader is re-analyzed");
        let (_, cached) = ws.cached_ws_diagnostics.as_ref().unwrap();
        let (_, writer_diags) = cached.iter().find(|(u, _)| *u == writer_uri.to_string()).unwrap();
        assert!(
            !writer_diags.iter().any(|d| d.message.contains("UNSAVED_ONLY")),
            "the closed file's own diagnostics are the saved file's: {writer_diags:?}",
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Edits closed (discarded) before Phase 4 reconciled them never reached the scan,
    /// but a reader analyzed meanwhile took the field type from the open buffer.
    #[test]
    fn closing_drops_types_other_files_took_from_the_discarded_buffer() {
        let (dir, writer_uri, reader_uri, mut ws, mut documents) = widget_workspace("unreconciled", WIDGET_SAVED);
        open_text(&mut documents, &mut ws, &writer_uri, WIDGET_SAVED);
        notify(&mut documents, &mut ws, "textDocument/didChange", lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier { uri: writer_uri.clone(), version: 2 },
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                range: None, range_length: None, text: WIDGET_SAVED.replace("1 + 2", "\"x\" .. \"y\""),
            }],
        });
        open_text(&mut documents, &mut ws, &reader_uri, WIDGET_READER);
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: string"));
        let generation = ws.ws_generation;

        close_doc(&mut documents, &mut ws, &writer_uri);
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: number"));
        assert!(documents[&reader_uri.to_string()].dirty, "the open reader is re-analyzed");
        assert!(ws.ws_generation > generation, "re-analyses aren't served the old analyses");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Closing a file whose buffer matches the disk (here up to line endings, as
    /// IntelliJ holds a CRLF file) changes nothing for other files, and neither does
    /// the watched-file event of its save arriving after the close.
    #[test]
    fn closing_an_unchanged_file_leaves_other_files_alone() {
        let (dir, writer_uri, reader_uri, mut ws, mut documents) = widget_workspace("unchanged", &WIDGET_SAVED.replace('\n', "\r\n"));
        open_text(&mut documents, &mut ws, &reader_uri, WIDGET_READER);
        open_text(&mut documents, &mut ws, &writer_uri, WIDGET_SAVED);
        documents.get_mut(&reader_uri.to_string()).unwrap().dirty = false;
        let generation = ws.ws_generation;

        close_doc(&mut documents, &mut ws, &writer_uri);
        disk_changed(&mut documents, &mut ws, &writer_uri);
        assert_eq!(ws.ws_generation, generation);
        assert!(!documents[&reader_uri.to_string()].dirty);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// IntelliJ keeps a closed tab's unsaved edits and saves them later: the close
    /// reverts other files to the disk, and the save's watched-file event brings the
    /// edits back. Events for an open file are left to its buffer.
    #[test]
    fn closed_file_changed_on_disk_reaches_other_files() {
        let (dir, writer_uri, reader_uri, mut ws, mut documents) = widget_workspace("watched", WIDGET_SAVED);
        open_text(&mut documents, &mut ws, &reader_uri, WIDGET_READER);
        let unsaved = format!("{}WIDGET_COUNT = 0\n", WIDGET_SAVED.replace("1 + 2", "\"x\" .. \"y\""));
        open_text(&mut documents, &mut ws, &writer_uri, &unsaved);
        disk_changed(&mut documents, &mut ws, &writer_uri);
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: string"), "open buffer wins");

        close_doc(&mut documents, &mut ws, &writer_uri);
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: number"));

        std::fs::write(dir.join("writer.lua"), &unsaved).unwrap();
        documents.get_mut(&reader_uri.to_string()).unwrap().dirty = false;
        disk_changed(&mut documents, &mut ws, &writer_uri);
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: string"));
        assert_eq!(reader_type(&ws, &reader_uri, "count").as_deref(), Some("(local) count: number"));
        assert!(documents[&reader_uri.to_string()].dirty, "the open reader is re-analyzed");

        let generation = ws.ws_generation;
        disk_changed(&mut documents, &mut ws, &writer_uri);
        assert_eq!(ws.ws_generation, generation, "an event without a content change is skipped");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opening a file with a buffer that differs from what other files took it from —
    /// IntelliJ reopens a closed tab's unsaved edits — gives them the buffer's types.
    #[test]
    fn reopening_an_unsaved_buffer_reaches_other_files() {
        let (dir, writer_uri, reader_uri, mut ws, mut documents) = widget_workspace("reopened", WIDGET_SAVED);
        open_text(&mut documents, &mut ws, &reader_uri, WIDGET_READER);
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: number"));

        open_text(&mut documents, &mut ws, &writer_uri, &WIDGET_SAVED.replace("1 + 2", "\"x\" .. \"y\""));
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: string"));
        assert!(documents[&reader_uri.to_string()].dirty, "the open reader is re-analyzed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rebuild outside Phase 4 — here a didOpen and a didClose that change the
    /// workspace's declarations — still has the editor re-request code lenses
    /// ("N implementations" and usages read cross-file state). Drives the real main loop.
    #[test]
    fn rebuild_outside_phase4_refreshes_code_lenses() {
        let (dir, writer_uri, reader_uri, ws, _) = widget_workspace("lens", WIDGET_SAVED);
        let (server, client) = Connection::memory();
        let driver = std::thread::spawn(move || {
            let notify = |method: &str, params: serde_json::Value| {
                client.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
            };
            let open = |uri: &lsp_types::Uri, text: &str| notify("textDocument/didOpen", serde_json::json!({
                "textDocument": { "uri": uri, "languageId": "lua", "version": 1, "text": text },
            }));
            // Whether a code-lens refresh request arrives within `wait`.
            let lens_refresh = |wait: Duration| {
                let deadline = Instant::now() + wait;
                while let Ok(msg) = client.receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    if let Message::Request(r) = msg && r.method == "workspace/codeLens/refresh" {
                        return true;
                    }
                }
                false
            };
            open(&reader_uri, WIDGET_READER);
            let on_unchanged_open = lens_refresh(Duration::from_secs(2));
            open(&writer_uri, &format!("{WIDGET_SAVED}WIDGET_COUNT = 0\n"));
            let on_open = lens_refresh(Duration::from_secs(10));
            notify("textDocument/didClose", serde_json::json!({ "textDocument": { "uri": writer_uri } }));
            let on_close = lens_refresh(Duration::from_secs(10));
            client.sender.send(Message::Request(Request::new(
                RequestId::from(1), "shutdown".to_string(), serde_json::Value::Null,
            ))).unwrap();
            (on_unchanged_open, on_open, on_close)
        });
        let client_support = ClientSupport { code_lens_refresh: true, ..ClientSupport::default() };
        main_loop(server, ws, client_support).unwrap();
        let (on_unchanged_open, on_open, on_close) = driver.join().unwrap();
        assert!(!on_unchanged_open, "opening a file that changes nothing rebuilds nothing");
        assert!(on_open, "a didOpen rebuild refreshes code lenses");
        assert!(on_close, "a didClose rebuild refreshes code lenses");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A full rescan takes every closed file from disk, so the record of an earlier
    /// take must not make a later watched-file event look like no change.
    #[test]
    fn rescan_forgets_closed_file_records() {
        let (dir, writer_uri, reader_uri, mut ws, mut documents) = widget_workspace("rescanned", WIDGET_SAVED);
        open_text(&mut documents, &mut ws, &writer_uri, WIDGET_SAVED);
        close_doc(&mut documents, &mut ws, &writer_uri);
        std::fs::write(dir.join("writer.lua"), format!("{WIDGET_SAVED}WIDGET_COUNT = 0\n")).unwrap();
        rescan_workspace_from_disk(&mut documents, &mut ws);
        assert_eq!(reader_type(&ws, &reader_uri, "count").as_deref(), Some("(local) count: number"));

        std::fs::write(dir.join("writer.lua"), WIDGET_SAVED).unwrap();
        disk_changed(&mut documents, &mut ws, &writer_uri);
        assert_ne!(reader_type(&ws, &reader_uri, "count").as_deref(), Some("(local) count: number"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An edit that re-dirties the files that harvested from it advances the
    /// generation; the warm that the next pull spawns must not cancel itself and
    /// replace every closed file's diagnostics with its empty result. Drives the
    /// real main loop as a pull client.
    #[test]
    fn closed_file_diagnostics_survive_an_edit_read_cross_file() {
        let (dir, writer_uri, reader_uri, mut ws, mut documents) = widget_workspace("warm", WIDGET_SAVED);
        std::fs::write(dir.join("other.lua"), "print(NOT_DEFINED_ANYWHERE)\n").unwrap();
        rescan_workspace_from_disk(&mut documents, &mut ws);
        let other_uri = abs_path_to_uri(&dir.join("other.lua")).unwrap().to_string();
        let (server, client) = Connection::memory();
        let driver = std::thread::spawn(move || {
            let next_id = std::cell::Cell::new(0);
            let request = |method: &str, params: serde_json::Value| {
                next_id.set(next_id.get() + 1);
                let id = RequestId::from(next_id.get());
                client.sender.send(Message::Request(Request::new(id.clone(), method.to_string(), params))).unwrap();
                loop {
                    match client.receiver.recv_timeout(Duration::from_secs(30)).expect("server response") {
                        Message::Response(r) if r.id == id => return r.result.unwrap_or_default(),
                        _ => {}
                    }
                }
            };
            let notify = |method: &str, params: serde_json::Value| {
                client.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
            };
            let open = |uri: &lsp_types::Uri, text: &str| notify("textDocument/didOpen", serde_json::json!({
                "textDocument": { "uri": uri, "languageId": "lua", "version": 1, "text": text },
            }));
            // The closed file's diagnostic count in the workspace report, if listed.
            let other_diags = || request("workspace/diagnostic", serde_json::json!({ "previousResultIds": [] }))["items"]
                .as_array().unwrap()
                .iter()
                .find(|report| report["uri"] == other_uri.as_str())
                .map(|report| report["items"].as_array().unwrap().len());
            let label_type = || request("textDocument/hover", serde_json::json!({
                "textDocument": { "uri": reader_uri }, "position": { "line": 2, "character": 6 },
            }))["contents"]["value"].as_str().unwrap_or_default().to_string();
            let wait_for = |done: &dyn Fn() -> bool| {
                let deadline = Instant::now() + Duration::from_secs(30);
                while !done() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
            };

            wait_for(&|| other_diags().is_some_and(|n| n > 0));
            open(&writer_uri, WIDGET_SAVED);
            open(&reader_uri, WIDGET_READER);
            notify("textDocument/didChange", serde_json::json!({
                "textDocument": { "uri": writer_uri, "version": 2 },
                "contentChanges": [{ "text": WIDGET_SAVED.replace("1 + 2", "\"x\" .. \"y\"") }],
            }));
            wait_for(&|| label_type().contains("string"));
            // Past the warm's settle delay, so a self-cancelled warm would have landed.
            let mut seen = Vec::new();
            let deadline = Instant::now() + Duration::from_millis(2500);
            while Instant::now() < deadline {
                seen.push(other_diags());
                std::thread::sleep(Duration::from_millis(100));
            }
            request("shutdown", serde_json::Value::Null);
            seen
        });
        let client_support = ClientSupport { diagnostic_refresh: true, ..ClientSupport::default() };
        main_loop(server, ws, client_support).unwrap();
        let seen = driver.join().unwrap();
        assert!(seen.iter().all(|n| n.is_some_and(|n| n > 0)), "closed file's diagnostics over time: {seen:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Renaming a closed file reports its old path deleted and the new one created:
    /// its declarations move with it, and leave once it's deleted.
    #[test]
    fn renamed_closed_file_keeps_its_declarations() {
        let saved = format!("{WIDGET_SAVED}WIDGET_COUNT = 0\n");
        let (dir, writer_uri, reader_uri, mut ws, mut documents) = widget_workspace("renamed", &saved);
        let renamed = dir.join("renamed.lua");
        let renamed_uri = abs_path_to_uri(&renamed).unwrap();
        let events = |changes: &[(&lsp_types::Uri, lsp_types::FileChangeType)]| lsp_types::DidChangeWatchedFilesParams {
            changes: changes.iter().map(|(uri, typ)| lsp_types::FileEvent { uri: (*uri).clone(), typ: *typ }).collect(),
        };
        std::fs::rename(dir.join("writer.lua"), &renamed).unwrap();
        notify(&mut documents, &mut ws, "workspace/didChangeWatchedFiles", events(&[
            (&writer_uri, lsp_types::FileChangeType::DELETED),
            (&renamed_uri, lsp_types::FileChangeType::CREATED),
        ]));
        assert_eq!(reader_type(&ws, &reader_uri, "count").as_deref(), Some("(local) count: number"));
        assert_eq!(reader_type(&ws, &reader_uri, "label").as_deref(), Some("(local) label: number"));

        std::fs::remove_file(&renamed).unwrap();
        notify(&mut documents, &mut ws, "workspace/didChangeWatchedFiles", events(&[
            (&renamed_uri, lsp_types::FileChangeType::DELETED),
        ]));
        assert_ne!(reader_type(&ws, &reader_uri, "count").as_deref(), Some("(local) count: number"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An edit reaches other files even when an interactive request re-analyzed the
    /// edited file before Phase 4 did (IntelliJ requests completion while typing),
    /// consuming its pending text: Phase 4 must still drop the types other files took
    /// from the old text. Drives the real main loop.
    #[test]
    fn edit_reaches_other_files_after_completion_consumed_it() {
        let (dir, writer_uri, reader_uri, ws, _) = widget_workspace("completion", WIDGET_SAVED);
        let (server, client) = Connection::memory();
        let driver = std::thread::spawn(move || {
            let next_id = std::cell::Cell::new(0);
            let request = |method: &str, params: serde_json::Value| {
                next_id.set(next_id.get() + 1);
                let id = RequestId::from(next_id.get());
                client.sender.send(Message::Request(Request::new(id.clone(), method.to_string(), params))).unwrap();
                loop {
                    match client.receiver.recv_timeout(Duration::from_secs(30)).expect("server response") {
                        Message::Response(r) if r.id == id => return r.result.unwrap_or_default(),
                        _ => {}
                    }
                }
            };
            let notify = |method: &str, params: serde_json::Value| {
                client.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
            };
            let open = |uri: &lsp_types::Uri, text: &str| notify("textDocument/didOpen", serde_json::json!({
                "textDocument": { "uri": uri, "languageId": "lua", "version": 1, "text": text },
            }));
            open(&writer_uri, WIDGET_SAVED);
            open(&reader_uri, WIDGET_READER);
            let label_type = || request("textDocument/hover", serde_json::json!({
                "textDocument": { "uri": reader_uri }, "position": { "line": 2, "character": 6 },
            }))["contents"]["value"].as_str().unwrap_or_default().to_string();
            let before = label_type();

            notify("textDocument/didChange", serde_json::json!({
                "textDocument": { "uri": writer_uri, "version": 2 },
                "contentChanges": [{ "text": WIDGET_SAVED.replace("1 + 2", "\"x\" .. \"y\"") }],
            }));
            request("textDocument/completion", serde_json::json!({
                "textDocument": { "uri": writer_uri }, "position": { "line": 0, "character": 0 },
            }));
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut after = label_type();
            while !after.contains("string") && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
                after = label_type();
            }
            request("shutdown", serde_json::Value::Null);
            (before, after)
        });
        main_loop(server, ws, ClientSupport::default()).unwrap();
        let (before, after) = driver.join().unwrap();
        assert!(before.contains("label: number"), "{before}");
        assert!(after.contains("label: string"), "{after}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A class and a function with every kind of display text: doc comments,
    /// `@field`, `@param` and `@return` descriptions, a `@return` name, `@see`.
    const LEDGER_SAVED: &str = "\
--- Keeps a running total.
---@class Ledger
---@field total number The running total.
Ledger = {}

--- Adds to the total.
---@param amount number The amount to add.
---@return number total The new total.
---@see Ledger.total
function Ledger.Add(amount)
    return amount
end

--- Counts entries.
---@param n number The entry count.
function Ledger.Count(n)
    return n
end
";
    /// Reads [`LEDGER_SAVED`]'s class and functions; `Ledger.Count`'s return comes
    /// from its body, which another file's analysis harvests.
    const LEDGER_READER: &str = "---@type Ledger\nlocal ledger = Ledger\nlocal sum = ledger.Add(1)\nlocal total = ledger.total\nlocal count = ledger.Count(2)\n";

    /// [`LEDGER_SAVED`] with every piece of its display text edited.
    fn ledger_edited() -> String {
        LEDGER_SAVED
            .replace("--- Keeps a running total.", "--- Keeps a total.")
            .replace("The running total.", "The total so far.")
            .replace("--- Adds to the total.", "--- Adds an amount.")
            .replace("The amount to add.", "How much to add.")
            .replace("number total The new total.", "number sum The total after adding.")
            .replace("--- Counts entries.", "--- Counts the entries.")
            .replace("The entry count.", "How many entries there are, a longer line than before.")
    }

    /// The hover of the reader's first `needle` + `at` bytes in, as its open
    /// document's analysis gives it.
    fn ledger_hover(documents: &HashMap<String, Document>, reader: &lsp_types::Uri, needle: &str, at: usize) -> String {
        let doc = &documents[&reader.to_string()];
        let offset = LEDGER_READER.find(needle).unwrap() + at;
        let hover = doc.analysis.as_ref().unwrap().hover_at(doc.tree.as_ref().unwrap(), offset as u32).unwrap();
        format!("{}\n{}", hover.type_str, hover.doc.unwrap_or_default().text)
    }

    /// A scanned workspace of `ledger.lua` ([`LEDGER_SAVED`]) and `reader.lua`
    /// ([`LEDGER_READER`]), with the reader open.
    fn ledger_workspace(tag: &str) -> (PathBuf, lsp_types::Uri, lsp_types::Uri, WorkspaceState, HashMap<String, Document>) {
        let dir = std::env::temp_dir().join(format!("wowlua_display_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ledger.lua"), LEDGER_SAVED).unwrap();
        std::fs::write(dir.join("reader.lua"), LEDGER_READER).unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        let mut documents = HashMap::default();
        rescan_workspace_from_disk(&mut documents, &mut ws);
        let ledger = abs_path_to_uri(&dir.join("ledger.lua")).unwrap();
        let reader = abs_path_to_uri(&dir.join("reader.lua")).unwrap();
        open_text(&mut documents, &mut ws, &reader, LEDGER_READER);
        (dir, ledger, reader, ws, documents)
    }

    /// Edits to display text alone ask for a display refresh, not a rebuild. A `@param`
    /// description is one; a `@deprecated` message, which other files' diagnostics
    /// show, isn't.
    #[test]
    fn display_text_edits_refresh_without_rebuild() {
        let mut ws = WorkspaceState::for_test(Some(PathBuf::from("/project")));
        let uri: lsp_types::Uri = "file:///project/ledger.lua".parse().unwrap();
        let scan = |src: &str, ws: &mut WorkspaceState| {
            let tree = crate::syntax::parser::parse(src);
            maybe_rebuild_workspace(&uri, crate::syntax::SyntaxNode::new_root(&tree), ws)
        };
        let _ = scan(LEDGER_SAVED, &mut ws);
        for (from, to) in [
            ("--- Keeps a running total.", "--- Keeps a total."),
            ("The running total.", "The total so far."),
            ("--- Adds to the total.", "--- Adds an amount."),
            ("The amount to add.", "How much to add."),
            ("The new total.", "The total after adding."),
            ("number total", "number sum"),
            ("---@see Ledger.total", "---@see Ledger"),
        ] {
            let edited = LEDGER_SAVED.replace(from, to);
            assert_ne!(edited, LEDGER_SAVED, "test setup: {from:?} is in the saved text");
            ws.display_refresh_wanted = false;
            let generation = ws.ws_generation;
            assert!(matches!(scan(&edited, &mut ws), RebuildScope::None), "{from:?} -> {to:?} must not rebuild");
            assert!(ws.display_refresh_wanted, "{from:?} -> {to:?} must refresh other files' display text");
            assert_eq!(ws.ws_generation, generation, "{from:?} -> {to:?} must not bump the generation");
            let _ = scan(LEDGER_SAVED, &mut ws);
        }

        // A change other files type by rebuilds, and the rebuild has the new text.
        ws.display_refresh_wanted = true;
        assert!(scan(&LEDGER_SAVED.replace("amount number", "amount integer"), &mut ws).is_rebuild());
        assert!(!ws.display_refresh_wanted, "a rebuild supersedes the display refresh");

        // Neither for an edit that changes no declaration.
        let _ = scan(LEDGER_SAVED, &mut ws);
        ws.display_refresh_wanted = false;
        assert!(matches!(scan(&format!("{LEDGER_SAVED}\n-- trailing comment\n"), &mut ws), RebuildScope::None));
        assert!(!ws.display_refresh_wanted);

        let event = |doc: &str| format!("--- {doc}\n---@event LedgerEvent \"LEDGER_READY\"\n");
        let _ = scan(&event("Fired when ready."), &mut ws);
        ws.display_refresh_wanted = false;
        assert!(matches!(scan(&event("Fired once loaded."), &mut ws), RebuildScope::None));
        assert!(ws.display_refresh_wanted, "an @event's doc comment must refresh other files' display text");

        let deprecated = |message: &str| format!("---@deprecated {message}\nfunction OldAdd() end\n");
        let _ = scan(&deprecated("Use Ledger.Add."), &mut ws);
        assert!(
            scan(&deprecated("Use Ledger.Add instead."), &mut ws).is_rebuild(),
            "a @deprecated message must rebuild: other files' diagnostics show it",
        );
    }

    /// A display refresh's index replaces the current one under the open documents'
    /// analyses: they show the new text without being redone, the generation stays,
    /// and the deferred harvests carry over.
    #[test]
    fn display_refresh_swaps_index_under_open_documents() {
        let (dir, ledger, reader, mut ws, mut documents) = ledger_workspace("swap");
        assert!(ledger_hover(&documents, &reader, "Add(", 0).contains("Adds to the total."));

        let edited = ledger_edited();
        let tree = parse_lua(&edited);
        assert!(matches!(maybe_rebuild_workspace(&ledger, crate::syntax::SyntaxNode::new_root(&tree), &mut ws), RebuildScope::None));
        assert!(ws.display_refresh_wanted);
        let generation = ws.ws_generation;
        let old = Arc::clone(&ws.pre_globals);

        let (tx, rx) = crossbeam_channel::unbounded();
        spawn_display_refresh(&mut ws, tx, crossbeam_channel::unbounded().0);
        assert!(ws.display_refresh_in_flight && !ws.display_refresh_wanted);
        let result = rx.recv_timeout(Duration::from_secs(60)).expect("display refresh result");
        install_display_refresh(result, &mut documents, &mut ws, &ClientSupport::default());

        assert!(!ws.display_refresh_in_flight);
        assert!(!Arc::ptr_eq(&old, &ws.pre_globals), "the refreshed index is installed");
        assert_eq!(ws.ws_generation, generation, "a display refresh is not a rebuild");
        assert!(Arc::ptr_eq(&old.deferred_harvests, &ws.pre_globals.deferred_harvests), "the harvests carry over");
        let doc = &documents[&reader.to_string()];
        assert!(!doc.dirty, "the reader isn't re-analyzed");
        assert!(Arc::ptr_eq(&doc.analysis.as_ref().unwrap().ir.ext, &ws.pre_globals), "the reader reads the new index");
        assert_eq!(Arc::strong_count(&old), 1, "nothing holds the replaced index");

        let add = ledger_hover(&documents, &reader, "Add(", 0);
        for text in ["Adds an amount.", "How much to add.", "@*return* `sum` — The total after adding."] {
            assert!(add.contains(text), "{text:?} missing from {add}");
        }
        assert!(ledger_hover(&documents, &reader, "ledger.total", "ledger.".len()).contains("The total so far."));
        let class = ledger_hover(&documents, &reader, "ledger =", 0);
        assert!(class.contains("-- The total so far.") && class.contains("Keeps a total."), "{class}");
        // The reader's own copy of `Ledger.Count`, which it took to give the call
        // its harvested return, shows the new text too.
        let count = ledger_hover(&documents, &reader, "Count(", 0);
        assert!(count.contains("Counts the entries.") && count.contains("a longer line than before."), "{count}");
        assert!(ledger_hover(&documents, &reader, "count =", 0).contains("number"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The deferred harvests from a file whose text changed since the index was built
    /// were harvested against the index's stale positions in it: a display refresh,
    /// which brings fresh ones, drops them and redoes the open documents that read
    /// them, under a new generation.
    #[test]
    fn display_refresh_redoes_readers_of_changed_files() {
        let (dir, ledger, reader, mut ws, mut documents) = ledger_workspace("changed");
        let tree = parse_lua(&ledger_edited());
        let _ = maybe_rebuild_workspace(&ledger, crate::syntax::SyntaxNode::new_root(&tree), &mut ws);
        let ledger_path = uri_to_abs_path(&ledger).unwrap();
        assert!(
            documents[&reader.to_string()].analysis.as_ref().unwrap().deferred_dep_files().contains(&ledger_path),
            "test setup: the reader harvests from the ledger",
        );
        ws.changed_since_build.insert(ledger_path.clone());
        let generation = ws.ws_generation;

        let (tx, rx) = crossbeam_channel::unbounded();
        spawn_display_refresh(&mut ws, tx, crossbeam_channel::unbounded().0);
        assert!(ws.changed_since_build.is_empty(), "the refresh takes the changed files");
        let result = rx.recv_timeout(Duration::from_secs(60)).expect("display refresh result");
        install_display_refresh(result, &mut documents, &mut ws, &ClientSupport::default());

        assert!(documents[&reader.to_string()].dirty, "the reader is redone");
        assert!(ws.ws_generation > generation, "under a new generation");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A display refresh gives way: to a rebuild that replaced its index after it
    /// started (which has the new text), and, by rebuilding, to an index that differs
    /// from the current one in more than display text.
    #[test]
    fn display_refresh_yields_to_rebuilds() {
        let (dir, ledger, reader, mut ws, mut documents) = ledger_workspace("yield");
        let tree = parse_lua(&ledger_edited());
        let _ = maybe_rebuild_workspace(&ledger, crate::syntax::SyntaxNode::new_root(&tree), &mut ws);

        let (tx, rx) = crossbeam_channel::unbounded();
        spawn_display_refresh(&mut ws, tx, crossbeam_channel::unbounded().0);
        let result = rx.recv_timeout(Duration::from_secs(60)).expect("display refresh result");
        ws.rebuild();
        let rebuilt = Arc::clone(&ws.pre_globals);
        install_display_refresh(result, &mut documents, &mut ws, &ClientSupport::default());
        assert!(Arc::ptr_eq(&rebuilt, &ws.pre_globals), "a refresh superseded by a rebuild is dropped");
        assert!(!ws.display_refresh_in_flight);

        // An index built with a global the current one lacks.
        let extra = dir.join("extra.lua");
        ws.ws_file_globals.insert(extra.clone(), vec![ExternalGlobal::for_test(
            "LedgerExtra", ExternalGlobalKind::Variable(crate::annotations::FieldValueKind::Boolean),
        )]);
        let bigger = ws.pre_globals_inputs().build();
        ws.ws_file_globals.remove(&extra);
        for doc in documents.values_mut() {
            doc.dirty = false;
        }
        let generation = ws.ws_generation;
        let result = DisplayRefreshResult { base: Arc::downgrade(&ws.pre_globals), pre_globals: Some(bigger), changed_files: HashSet::default(), recorded: HashSet::default() };
        install_display_refresh(result, &mut documents, &mut ws, &ClientSupport::default());
        assert!(ws.ws_generation > generation, "an index of another shape is rebuilt for real");
        assert!(documents[&reader.to_string()].dirty, "and the open documents redone");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Through the main loop: an edit to a file's display text alone reaches the
    /// hovers of another open file.
    #[test]
    fn display_text_edit_reaches_other_files_hover() {
        let (dir, ledger, reader, ws, _) = ledger_workspace("loop");
        let (server, client) = Connection::memory();
        let driver = std::thread::spawn(move || {
            let next_id = std::cell::Cell::new(0);
            let request = |method: &str, params: serde_json::Value| {
                next_id.set(next_id.get() + 1);
                let id = RequestId::from(next_id.get());
                client.sender.send(Message::Request(Request::new(id.clone(), method.to_string(), params))).unwrap();
                loop {
                    match client.receiver.recv_timeout(Duration::from_secs(30)).expect("server response") {
                        Message::Response(r) if r.id == id => return r.result.unwrap_or_default(),
                        _ => {}
                    }
                }
            };
            let notify = |method: &str, params: serde_json::Value| {
                client.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
            };
            let open = |uri: &lsp_types::Uri, text: &str| notify("textDocument/didOpen", serde_json::json!({
                "textDocument": { "uri": uri, "languageId": "lua", "version": 1, "text": text },
            }));
            open(&ledger, LEDGER_SAVED);
            open(&reader, LEDGER_READER);
            let hover = |needle: &str| {
                let offset = LEDGER_READER.find(needle).unwrap();
                let line = LEDGER_READER[..offset].matches('\n').count();
                let character = offset - LEDGER_READER[..offset].rfind('\n').map_or(0, |i| i + 1);
                request("textDocument/hover", serde_json::json!({
                    "textDocument": { "uri": reader }, "position": { "line": line, "character": character },
                }))["contents"]["value"].as_str().unwrap_or_default().to_string()
            };
            let hovers = || [hover("Add("), hover("Count("), hover("count =")];
            let before = hovers();

            // Display text alone, though the edit moves `Ledger.Count`, whose return
            // the reader harvests.
            notify("textDocument/didChange", serde_json::json!({
                "textDocument": { "uri": ledger, "version": 2 },
                "contentChanges": [{ "text": ledger_edited() }],
            }));
            let settled = |[add, count, local]: &[String; 3]| add.contains("Adds an amount.")
                && count.contains("Counts the entries.") && local.contains("number");
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut after = hovers();
            while !settled(&after) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
                after = hovers();
            }
            request("shutdown", serde_json::Value::Null);
            (before, after)
        });
        main_loop(server, ws, ClientSupport::default()).unwrap();
        let ([add_before, count_before, local_before], [add, count, local]) = driver.join().unwrap();
        assert!(add_before.contains("Adds to the total."), "{add_before}");
        assert!(count_before.contains("Counts entries."), "{count_before}");
        assert!(local_before.contains("number"), "{local_before}");
        for text in ["Adds an amount.", "How much to add.", "@*return* `sum` — The total after adding."] {
            assert!(add.contains(text), "{text:?} missing from {add}");
        }
        assert!(count.contains("Counts the entries.") && count.contains("a longer line than before."), "{count}");
        assert!(local.contains("number"), "the harvested return survives the edit: {local}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    const META_SAVED: &str = "---@meta\n\n---@class MetaThing\n---@field a number\n";
    const META_READER: &str = "---@type MetaThing\nlocal t\nlocal b = t.b\n";

    /// Where a `@meta` declaration file sits relative to the workspace an addon
    /// reads it from.
    #[derive(Clone, Copy, Debug)]
    enum MetaPlacement {
        /// At the root of a workspace holding several addon folders.
        RepoRoot,
        /// Inside the addon folder that is the workspace.
        AddonFolder,
        /// A sibling of the addon folder that is the workspace, reached through
        /// `library: ["../Types"]`.
        LibraryOutsideRoot,
        /// A sibling of the addon folder that is the workspace, which the
        /// workspace doesn't read.
        OutsideWorkspace,
        /// At the root of a workspace holding several addon folders, created after
        /// the workspace scan: [`meta_workspace`] leaves writing it to the caller.
        NewInRepoRoot,
    }

    /// A scanned workspace of `meta.lua` (saved as [`META_SAVED`]), declaring
    /// `MetaThing`, and `Addon/reader.lua` (as [`META_READER`]), which reads its `b`
    /// field. Returns the temp dir, the meta file's and reader's URIs, and the
    /// workspace.
    fn meta_workspace(tag: &str, placement: MetaPlacement) -> (PathBuf, lsp_types::Uri, lsp_types::Uri, WorkspaceState) {
        let dir = std::env::temp_dir().join(format!("wowlua_meta_edit_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let addon = dir.join("Addon");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::write(addon.join("reader.lua"), META_READER).unwrap();
        let (root, meta) = match placement {
            MetaPlacement::RepoRoot | MetaPlacement::NewInRepoRoot => (dir.clone(), dir.join("meta.lua")),
            MetaPlacement::AddonFolder => (addon.clone(), addon.join("meta.lua")),
            MetaPlacement::LibraryOutsideRoot => {
                std::fs::write(addon.join(".wowluarc.json"), r#"{ "library": ["../Types"] }"#).unwrap();
                std::fs::create_dir_all(dir.join("Types")).unwrap();
                (addon.clone(), dir.join("Types").join("meta.lua"))
            }
            MetaPlacement::OutsideWorkspace => {
                std::fs::create_dir_all(dir.join("Elsewhere")).unwrap();
                (addon.clone(), dir.join("Elsewhere").join("meta.lua"))
            }
        };
        if !matches!(placement, MetaPlacement::NewInRepoRoot) {
            std::fs::write(&meta, META_SAVED).unwrap();
        }
        let mut ws = WorkspaceState::for_test(Some(root));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let scanned = !matches!(placement, MetaPlacement::OutsideWorkspace | MetaPlacement::NewInRepoRoot);
        assert_eq!(ws.ws_file_globals.contains_key(&meta), scanned, "test setup: whether the scan reads {}", meta.display());
        let meta_uri = abs_path_to_uri(&meta).unwrap();
        let reader_uri = abs_path_to_uri(&addon.join("reader.lua")).unwrap();
        (dir, meta_uri, reader_uri, ws)
    }

    /// [`META_SAVED`] with the `b` field the reader reads.
    fn meta_edited() -> String {
        format!("{META_SAVED}---@field b string\n")
    }

    /// How the editor brings the edited text into the `@meta` file.
    #[derive(Clone, Copy, Debug)]
    enum MetaEdit {
        /// Opens it saved, waits for its analysis, then edits it.
        AfterAnalysis,
        /// Opens it saved and edits it at once, before a background analysis of
        /// it could land.
        AsItOpens,
        /// Opens it saved, edits it, then saves and closes it.
        SaveAndClose,
        /// Opens it with the edit already in its buffer: unsaved (IntelliJ
        /// reopening a closed tab's edits), or saved since the workspace scan.
        OpenEdited,
    }

    /// The hover a [`hover_after_meta_edit`] run waits for.
    struct HoverProbe {
        uri: lsp_types::Uri,
        line: u32,
        character: u32,
        expect: &'static str,
    }

    /// Drives the real main loop: brings `edited` into the `@meta` file at
    /// `meta_uri` as `how` says, opens `reader_uri` (as [`META_READER`]), and returns
    /// the hover `probe` names once it contains the text it expects, or what it is
    /// at a timeout.
    fn hover_after_meta_edit(
        ws: WorkspaceState,
        meta_uri: lsp_types::Uri,
        reader_uri: lsp_types::Uri,
        how: MetaEdit,
        edited: String,
        probe: HoverProbe,
    ) -> String {
        let (server, client) = Connection::memory();
        let driver = std::thread::spawn(move || {
            let next_id = std::cell::Cell::new(0);
            let request = |method: &str, params: serde_json::Value| {
                next_id.set(next_id.get() + 1);
                let id = RequestId::from(next_id.get());
                client.sender.send(Message::Request(Request::new(id.clone(), method.to_string(), params))).unwrap();
                loop {
                    match client.receiver.recv_timeout(Duration::from_secs(30)).expect("server response") {
                        Message::Response(r) if r.id == id => return r.result.unwrap_or_default(),
                        _ => {}
                    }
                }
            };
            let notify = |method: &str, params: serde_json::Value| {
                client.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
            };
            let open = |uri: &lsp_types::Uri, text: &str| notify("textDocument/didOpen", serde_json::json!({
                "textDocument": { "uri": uri, "languageId": "lua", "version": 1, "text": text },
            }));
            let edit = || notify("textDocument/didChange", serde_json::json!({
                "textDocument": { "uri": meta_uri, "version": 2 },
                "contentChanges": [{ "text": edited }],
            }));
            let hover = |uri: &lsp_types::Uri, line: u32, character: u32| request("textDocument/hover", serde_json::json!({
                "textDocument": { "uri": uri }, "position": { "line": line, "character": character },
            }))["contents"]["value"].as_str().unwrap_or_default().to_string();
            let poll = |done: &dyn Fn(&str) -> bool, get: &dyn Fn() -> String| {
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut got = get();
                while !done(&got) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                    got = get();
                }
                got
            };
            match how {
                MetaEdit::AfterAnalysis => {
                    open(&meta_uri, META_SAVED);
                    // `MetaThing` in `---@class MetaThing` hovers once the analysis landed.
                    let landed = poll(&|h| h.contains("MetaThing"), &|| hover(&meta_uri, 2, 12));
                    assert!(landed.contains("MetaThing"), "the @meta file's analysis lands: {landed:?}");
                    edit();
                }
                MetaEdit::AsItOpens => {
                    open(&meta_uri, META_SAVED);
                    edit();
                }
                MetaEdit::SaveAndClose => {
                    open(&meta_uri, META_SAVED);
                    edit();
                    std::fs::write(uri_to_abs_path(&meta_uri).unwrap(), &edited).unwrap();
                    notify("textDocument/didClose", serde_json::json!({ "textDocument": { "uri": meta_uri } }));
                }
                MetaEdit::OpenEdited => open(&meta_uri, &edited),
            }
            open(&reader_uri, META_READER);
            let got = poll(&|h| h.contains(probe.expect), &|| hover(&probe.uri, probe.line, probe.character));
            request("shutdown", serde_json::Value::Null);
            got
        });
        main_loop(server, ws, ClientSupport::default()).unwrap();
        driver.join().unwrap()
    }

    /// [`hover_after_meta_edit`] of [`meta_edited`], returning the reader's hover
    /// over `local b` once it shows `b: string`.
    fn reader_b_after_meta_edit(ws: WorkspaceState, meta_uri: lsp_types::Uri, reader_uri: lsp_types::Uri, how: MetaEdit) -> String {
        let probe = HoverProbe { uri: reader_uri.clone(), line: 2, character: 6, expect: "b: string" };
        hover_after_meta_edit(ws, meta_uri, reader_uri, how, meta_edited(), probe)
    }

    /// Editing a `@meta` declaration file reaches the files that read what it
    /// declares, wherever the file lives: at the root of a multi-addon repo, in the
    /// addon, or in a `library` folder outside the workspace. Phase 4 used to skip
    /// the workspace rebuild for every `@meta` document (a guard meant for the
    /// built-in stubs go-to-definition opens), and the per-file rescan dropped files
    /// outside the workspace roots, so the change waited for a restart.
    #[test]
    fn meta_file_edit_reaches_other_files() {
        for placement in [MetaPlacement::RepoRoot, MetaPlacement::AddonFolder, MetaPlacement::LibraryOutsideRoot] {
            let (dir, meta_uri, reader_uri, ws) = meta_workspace(&format!("{placement:?}"), placement);
            let after = reader_b_after_meta_edit(ws, meta_uri, reader_uri, MetaEdit::AfterAnalysis);
            assert!(after.contains("b: string"), "{placement:?}: {after}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Without the edit, the reader doesn't see `b` — the control for the tests
    /// around it.
    #[test]
    fn meta_file_unedited_declares_no_b() {
        let (dir, _, reader_uri, ws) = meta_workspace("unedited", MetaPlacement::RepoRoot);
        let tree = parse_lua(META_READER);
        let result = analyze_lua_parsed(&reader_uri, &ws.pre_globals, &ws.configs, &tree);
        let offset = META_READER.find("local b").unwrap() + "local ".len();
        let hover = result.hover_at(&tree, offset as u32).map(|h| h.type_str);
        assert!(!hover.as_deref().unwrap_or_default().contains("b: string"), "{hover:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An edit typed the moment a `@meta` file the workspace doesn't read opens,
    /// before its background analysis lands, is kept: didChange used to drop it,
    /// leaving the document's text stale for every later incremental edit.
    #[test]
    fn meta_file_edit_before_analysis_lands_is_kept() {
        let (dir, meta_uri, reader_uri, ws) = meta_workspace("as_it_opens", MetaPlacement::OutsideWorkspace);
        let renamed = META_SAVED.replace("MetaThing", "Renamed");
        let probe = HoverProbe { uri: meta_uri.clone(), line: 2, character: 12, expect: "Renamed" };
        let hover = hover_after_meta_edit(ws, meta_uri, reader_uri, MetaEdit::AsItOpens, renamed, probe);
        assert!(hover.contains("Renamed"), "{hover}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `@meta` edit saved and closed stays in the workspace — the close takes the
    /// file from disk, which holds the edit.
    #[test]
    fn meta_file_edit_survives_save_and_close() {
        for placement in [MetaPlacement::RepoRoot, MetaPlacement::LibraryOutsideRoot] {
            let (dir, meta_uri, reader_uri, ws) = meta_workspace(&format!("closed_{placement:?}"), placement);
            let after = reader_b_after_meta_edit(ws, meta_uri, reader_uri, MetaEdit::SaveAndClose);
            assert!(after.contains("b: string"), "{placement:?}: {after}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A `@meta` file opened with unsaved edits in its buffer reaches other files
    /// with them, as a reopened ordinary file does.
    #[test]
    fn meta_file_reopened_with_unsaved_edits_reaches_other_files() {
        for placement in [MetaPlacement::RepoRoot, MetaPlacement::LibraryOutsideRoot] {
            let (dir, meta_uri, reader_uri, ws) = meta_workspace(&format!("reopened_{placement:?}"), placement);
            let after = reader_b_after_meta_edit(ws, meta_uri, reader_uri, MetaEdit::OpenEdited);
            assert!(after.contains("b: string"), "{placement:?}: {after}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A `@meta` file created since the workspace scan and opened before the
    /// editor reports it on disk reaches other files, though its buffer is what's
    /// saved.
    #[test]
    fn meta_file_created_after_scan_reaches_other_files() {
        let (dir, meta_uri, reader_uri, ws) = meta_workspace("created", MetaPlacement::NewInRepoRoot);
        std::fs::write(uri_to_abs_path(&meta_uri).unwrap(), meta_edited()).unwrap();
        let after = reader_b_after_meta_edit(ws, meta_uri, reader_uri, MetaEdit::OpenEdited);
        assert!(after.contains("b: string"), "{after}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Closing a `@meta` file the workspace reads refreshes its entry in the
    /// workspace diagnostics, as closing any other source does. The warm reads
    /// files from disk, so its entry can predate the save; didClose used to skip
    /// every `@meta` file as if it were a stub, and the Problems panel showed the
    /// old text's diagnostics until the next warm. Drives the real main loop as a
    /// pull client.
    #[test]
    fn meta_file_close_refreshes_its_workspace_diagnostics() {
        const SAVED: &str = "---@meta\n\n---@type OldMissing\nlocal x\n";
        let edited = SAVED.replace("OldMissing", "NewMissing");
        let dir = std::env::temp_dir().join(format!("wowlua_meta_close_diags_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let meta = dir.join("meta.lua");
        std::fs::write(&meta, SAVED).unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let meta_uri = abs_path_to_uri(&meta).unwrap();
        let (server, client) = Connection::memory();
        let driver = std::thread::spawn(move || {
            let next_id = std::cell::Cell::new(0);
            let request = |method: &str, params: serde_json::Value| {
                next_id.set(next_id.get() + 1);
                let id = RequestId::from(next_id.get());
                client.sender.send(Message::Request(Request::new(id.clone(), method.to_string(), params))).unwrap();
                loop {
                    match client.receiver.recv_timeout(Duration::from_secs(30)).expect("server response") {
                        Message::Response(r) if r.id == id => return r.result.unwrap_or_default(),
                        _ => {}
                    }
                }
            };
            let notify = |method: &str, params: serde_json::Value| {
                client.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
            };
            let messages = |items: &serde_json::Value| items.as_array().map(|items| {
                items.iter().map(|d| d["message"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>().join("\n")
            });
            // The closed file's entry in the workspace report, if listed.
            let workspace_entry = || {
                let report = request("workspace/diagnostic", serde_json::json!({ "previousResultIds": [] }));
                report["items"].as_array().unwrap()
                    .iter()
                    .find(|r| r["uri"] == meta_uri.as_str())
                    .and_then(|r| messages(&r["items"]))
                    .unwrap_or_default()
            };
            let document_report = || messages(&request("textDocument/diagnostic", serde_json::json!({
                "textDocument": { "uri": meta_uri },
            }))["items"]).unwrap_or_default();
            let wait_for = |get: &dyn Fn() -> String, expect: &str| {
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut got = get();
                while !got.contains(expect) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                    got = get();
                }
                got
            };

            let warmed = wait_for(&workspace_entry, "OldMissing");
            assert!(warmed.contains("OldMissing"), "the warm reports the saved file: {warmed:?}");
            notify("textDocument/didOpen", serde_json::json!({
                "textDocument": { "uri": meta_uri, "languageId": "lua", "version": 1, "text": SAVED },
            }));
            notify("textDocument/didChange", serde_json::json!({
                "textDocument": { "uri": meta_uri, "version": 2 },
                "contentChanges": [{ "text": edited }],
            }));
            // Phase 4 took the edit, so the close finds nothing to reconcile.
            let analyzed = wait_for(&document_report, "NewMissing");
            assert!(analyzed.contains("NewMissing"), "Phase 4 analyzes the edit: {analyzed:?}");
            std::fs::write(uri_to_abs_path(&meta_uri).unwrap(), &edited).unwrap();
            notify("textDocument/didClose", serde_json::json!({ "textDocument": { "uri": meta_uri } }));
            let closed = wait_for(&workspace_entry, "NewMissing");
            request("shutdown", serde_json::Value::Null);
            closed
        });
        let client_support = ClientSupport { diagnostic_refresh: true, ..ClientSupport::default() };
        main_loop(server, ws, client_support).unwrap();
        let closed = driver.join().unwrap();
        assert!(closed.contains("NewMissing") && !closed.contains("OldMissing"), "the closed file's entry: {closed:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each closed file's report in a `workspace/diagnostic` response, by URI:
    /// its `resultId` and its diagnostics' messages.
    fn reports_by_uri(report: &WorkspaceDiagnosticReport) -> HashMap<String, (String, Vec<String>)> {
        report.items.iter()
            .map(|item| match item {
                WorkspaceDocumentDiagnosticReport::Full(full) => {
                    let report = &full.full_document_diagnostic_report;
                    let messages = report.items.iter().map(|d| d.message.clone()).collect();
                    (full.uri.to_string(), (report.result_id.clone().expect("a resultId"), messages))
                }
                WorkspaceDocumentDiagnosticReport::Unchanged(unchanged) => panic!("unexpected unchanged report for {:?}", unchanged.uri),
            })
            .collect()
    }

    /// A `workspace/diagnostic` report gives each closed file's diagnostics a
    /// `resultId`, and leaves out the files whose diagnostics a client holds
    /// already. A client pulls again a second or two after each answer (LSP4IJ,
    /// VS Code), and was sent every closed file's diagnostics every time, which it
    /// re-applied around the clock: an idle IDE's CPU climbed to 100%.
    #[test]
    fn workspace_report_leaves_out_what_the_client_holds() {
        let dir = std::env::temp_dir().join(format!("wowlua_ws_report_ids_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("a.lua"), dir.join("b.lua"), dir.join("c.lua"));
        std::fs::write(&a, "return UNDEFINED_A\n").unwrap();
        std::fs::write(&b, "return UNDEFINED_B\n").unwrap();
        std::fs::write(&c, "local x = 1\nreturn x\n").unwrap();
        let [a_uri, b_uri, c_uri] = [&a, &b, &c].map(|path| abs_path_to_uri(path).unwrap().to_string());
        let mut ws = build_ws_for_dir(&dir);
        warm_workspace(&mut ws, None);
        let mut documents: HashMap<String, Document> = HashMap::default();
        let ids = |reports: &HashMap<String, (String, Vec<String>)>| -> HashMap<String, String> {
            reports.iter().map(|(uri, (id, _))| (uri.clone(), id.clone())).collect()
        };

        // A client holding nothing is sent every closed file, a clean one too.
        let first = reports_by_uri(&handle_workspace_diagnostic(&documents, &mut ws, &HashMap::default()));
        assert_eq!(first.len(), 3, "{first:?}");
        assert_eq!(first[&a_uri].1, vec!["undefined global 'UNDEFINED_A'".to_string()]);
        assert!(first[&c_uri].1.is_empty());
        let mut held = ids(&first);
        assert_ne!(held[&a_uri], held[&b_uri], "different diagnostics, different ids");
        // Then nothing, while nothing changes, warm after warm.
        assert!(handle_workspace_diagnostic(&documents, &mut ws, &held).items.is_empty());
        warm_workspace(&mut ws, None);
        assert!(handle_workspace_diagnostic(&documents, &mut ws, &held).items.is_empty(), "the same diagnostics, the same ids");
        // A file the client had open is sent once whatever it holds.
        ws.workspace_resend.insert(a_uri.clone());
        let resent = reports_by_uri(&handle_workspace_diagnostic(&documents, &mut ws, &held));
        assert_eq!(resent.keys().collect::<Vec<_>>(), vec![&a_uri]);
        assert_eq!(resent[&a_uri], first[&a_uri]);
        assert!(handle_workspace_diagnostic(&documents, &mut ws, &held).items.is_empty());
        // A client holding some of them is sent the rest.
        let partial: HashMap<String, String> = held.iter().filter(|(uri, _)| **uri != b_uri).map(|(u, i)| (u.clone(), i.clone())).collect();
        let rest = reports_by_uri(&handle_workspace_diagnostic(&documents, &mut ws, &partial));
        assert_eq!(rest.keys().collect::<Vec<_>>(), vec![&b_uri]);
        // And a stale id is replaced.
        let stale: HashMap<String, String> = held.iter().map(|(u, i)| (u.clone(), if *u == c_uri { "stale".to_string() } else { i.clone() })).collect();
        let replaced = reports_by_uri(&handle_workspace_diagnostic(&documents, &mut ws, &stale));
        assert_eq!(replaced.keys().collect::<Vec<_>>(), vec![&c_uri]);
        assert_eq!(replaced[&c_uri].0, held[&c_uri]);

        // A file whose diagnostics change is sent alone, with a new id.
        std::fs::write(&a, "local UNDEFINED_A = 1\nreturn UNDEFINED_A\n").unwrap();
        rescan_workspace_from_disk(&mut documents, &mut ws);
        warm_workspace(&mut ws, None);
        let changed = reports_by_uri(&handle_workspace_diagnostic(&documents, &mut ws, &held));
        assert_eq!(changed.keys().collect::<Vec<_>>(), vec![&a_uri], "{changed:?}");
        assert!(changed[&a_uri].1.is_empty());
        assert_ne!(changed[&a_uri].0, held[&a_uri]);
        held.extend(ids(&changed));
        assert!(handle_workspace_diagnostic(&documents, &mut ws, &held).items.is_empty());

        // An open file is the document pull's, whatever the client holds.
        let (_, doc) = open_doc(&ws, &b);
        documents.insert(b_uri.clone(), doc);
        let without_b: HashMap<String, String> = held.iter().filter(|(uri, _)| **uri != b_uri).map(|(u, i)| (u.clone(), i.clone())).collect();
        assert!(handle_workspace_diagnostic(&documents, &mut ws, &without_b).items.is_empty());
        documents.clear();

        // A file that leaves the workspace is cleared once; a clean one needs no
        // clearing.
        std::fs::remove_file(&b).unwrap();
        std::fs::remove_file(&c).unwrap();
        rescan_workspace_from_disk(&mut documents, &mut ws);
        warm_workspace(&mut ws, None);
        let cleared = reports_by_uri(&handle_workspace_diagnostic(&documents, &mut ws, &held));
        assert_eq!(cleared.keys().collect::<Vec<_>>(), vec![&b_uri], "{cleared:?}");
        assert!(cleared[&b_uri].1.is_empty());
        assert_eq!(cleared[&b_uri].0, held[&c_uri], "an empty report's id");
        held.extend(ids(&cleared));
        assert!(handle_workspace_diagnostic(&documents, &mut ws, &held).items.is_empty());
        // So is one only the client says it holds diagnostics for (it was told by
        // an earlier server), until it holds the empty report.
        let gone_uri = abs_path_to_uri(&dir.join("gone.lua")).unwrap().to_string();
        held.insert(gone_uri.clone(), "from another server".to_string());
        let gone = reports_by_uri(&handle_workspace_diagnostic(&documents, &mut ws, &held));
        assert_eq!(gone.keys().collect::<Vec<_>>(), vec![&gone_uri], "{gone:?}");
        assert!(gone[&gone_uri].1.is_empty());
        held.extend(ids(&gone));
        assert!(handle_workspace_diagnostic(&documents, &mut ws, &held).items.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Before a warm has said which files the workspace has, none that a client
    /// says it holds diagnostics for is cleared: the Problems panel would empty
    /// until the warm lands.
    #[test]
    fn workspace_report_clears_nothing_before_a_warm() {
        let dir = std::env::temp_dir().join(format!("wowlua_ws_report_unwarmed_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.lua"), "return UNDEFINED_A\n").unwrap();
        let a_uri = abs_path_to_uri(&dir.join("a.lua")).unwrap().to_string();
        let mut ws = build_ws_for_dir(&dir);
        let held: HashMap<String, String> = [(a_uri, "from before".to_string())].into_iter().collect();
        assert!(handle_workspace_diagnostic(&HashMap::default(), &mut ws, &held).items.is_empty());
        assert!(ws.pending_lazy_warm, "and a warm is asked for");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real main loop holds a `workspace/diagnostic` pull with nothing new
    /// for its client — an answer would only have the client pull again — and
    /// answers it once a closed file's diagnostics change, with that file alone.
    /// A held pull the client cancels, or replaces, is answered as cancelled.
    #[test]
    fn workspace_pull_is_held_until_a_closed_file_changes() {
        held_workspace_pull_scenario("refresh", true);
    }

    /// As [`workspace_pull_is_held_until_a_closed_file_changes`], for a client
    /// that can't be sent `workspace/diagnostic/refresh`: nothing warms the
    /// workspace for it after a change but its pull, which is held.
    #[test]
    fn held_pull_warms_for_a_client_without_refresh() {
        held_workspace_pull_scenario("no_refresh", false);
    }

    fn held_workspace_pull_scenario(name: &str, diagnostic_refresh: bool) {
        let dir = std::env::temp_dir().join(format!("wowlua_ws_pull_held_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.lua"), dir.join("b.lua"));
        std::fs::write(&a, "return UNDEFINED_A\n").unwrap();
        std::fs::write(&b, "return UNDEFINED_B\n").unwrap();
        let [a_uri, b_uri] = [&a, &b].map(|path| abs_path_to_uri(path).unwrap().to_string());
        let ws = build_ws_for_dir(&dir);
        let (server, client) = Connection::memory();
        let driver = {
            let (a, b, a_uri, b_uri) = (a.clone(), b.clone(), a_uri.clone(), b_uri.clone());
            std::thread::spawn(move || {
                let next_id = std::cell::Cell::new(0);
                let send = |method: &str, params: serde_json::Value| {
                    next_id.set(next_id.get() + 1);
                    let id = RequestId::from(next_id.get());
                    client.sender.send(Message::Request(Request::new(id.clone(), method.to_string(), params))).unwrap();
                    id
                };
                let notify = |method: &str, params: serde_json::Value| {
                    client.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
                };
                // The server's response to `id` within `wait`, if it sends one.
                let response = |id: &RequestId, wait: Duration| -> Option<Response> {
                    let deadline = Instant::now() + wait;
                    loop {
                        let left = deadline.saturating_duration_since(Instant::now());
                        match client.receiver.recv_timeout(left) {
                            Ok(Message::Response(r)) if r.id == *id => return Some(r),
                            Ok(Message::Response(r)) => panic!("an answer to {:?} while waiting for {id:?}: {r:?}", r.id),
                            Ok(_) => {}
                            Err(_) => return None,
                        }
                    }
                };
                let pull = |held: &HashMap<String, String>| {
                    let previous: Vec<_> = held.iter().map(|(uri, id)| serde_json::json!({ "uri": uri, "value": id })).collect();
                    send("workspace/diagnostic", serde_json::json!({ "previousResultIds": previous }))
                };
                let report = |r: Response| -> WorkspaceDiagnosticReport {
                    serde_json::from_value(r.result.unwrap_or_else(|| panic!("a report: {:?}", r.error))).unwrap()
                };
                let cancelled = |r: Option<Response>| r.and_then(|r| r.error).map(|e| e.code) == Some(lsp_server::ErrorCode::RequestCanceled as i32);
                let quiet = Duration::from_millis(500);
                let ids = |reports: &HashMap<String, (String, Vec<String>)>| -> HashMap<String, String> {
                    reports.iter().map(|(uri, (id, _))| (uri.clone(), id.clone())).collect()
                };

                // Held until the startup warm lands, then answered with both files.
                let first = pull(&HashMap::default());
                let first = reports_by_uri(&report(response(&first, Duration::from_secs(30)).expect("the warm's report")));
                assert_eq!(first[&a_uri].1, vec!["undefined global 'UNDEFINED_A'".to_string()]);
                assert_eq!(first[&b_uri].1, vec!["undefined global 'UNDEFINED_B'".to_string()]);
                let mut held = ids(&first);

                // Pulled again holding them, nothing new: held, until cancelled.
                let id = pull(&held);
                assert!(response(&id, quiet).is_none(), "a pull with nothing new is held");
                notify("$/cancelRequest", serde_json::json!({ "id": next_id.get() }));
                assert!(cancelled(response(&id, quiet)), "a cancelled held pull is answered as cancelled");

                // One that replaces it ends it too.
                let replaced = pull(&held);
                let id = pull(&held);
                assert!(cancelled(response(&replaced, quiet)), "a replaced held pull is answered as cancelled");
                assert!(response(&id, quiet).is_none(), "the new one is held");

                // A closed file changing on disk answers it, with that file alone.
                std::fs::write(&b, "local UNDEFINED_B = 1\nreturn UNDEFINED_B\n").unwrap();
                notify("workspace/didChangeWatchedFiles", serde_json::json!({ "changes": [{ "uri": b_uri, "type": 2 }] }));
                let changed = reports_by_uri(&report(response(&id, Duration::from_secs(30)).expect("the changed file's report")));
                assert_eq!(changed.keys().collect::<Vec<_>>(), vec![&b_uri], "{changed:?}");
                assert!(changed[&b_uri].1.is_empty());
                held.extend(ids(&changed));

                // So does a file closing on new diagnostics.
                let id = pull(&held);
                assert!(response(&id, quiet).is_none(), "held again");
                let fixed = "local UNDEFINED_A = 1\nreturn UNDEFINED_A\n";
                std::fs::write(&a, fixed).unwrap();
                notify("textDocument/didOpen", serde_json::json!({
                    "textDocument": { "uri": a_uri, "languageId": "lua", "version": 1, "text": fixed },
                }));
                notify("textDocument/didClose", serde_json::json!({ "textDocument": { "uri": a_uri } }));
                let closed = reports_by_uri(&report(response(&id, Duration::from_secs(30)).expect("the closed file's report")));
                assert_eq!(closed.keys().collect::<Vec<_>>(), vec![&a_uri], "{closed:?}");
                assert!(closed[&a_uri].1.is_empty());
                held.extend(ids(&closed));

                let id = pull(&held);
                assert!(response(&id, quiet).is_none(), "held again");
                let shutdown = send("shutdown", serde_json::Value::Null);
                let _ = response(&shutdown, Duration::from_secs(30));
            })
        };
        let client_support = ClientSupport { diagnostic_refresh, ..ClientSupport::default() };
        main_loop(server, ws, client_support).unwrap();
        driver.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file a client had open gets its workspace report again once closed,
    /// even when the client sends that report's `resultId` back: VS Code records
    /// a workspace report's id without showing it while it still tracks the file
    /// as a document, and drops its last document pull once the tab is gone, so
    /// what it shows can be the buffer's diagnostics of an edit discarded on close.
    #[test]
    fn closed_file_is_reported_again_whatever_the_client_holds() {
        let dir = std::env::temp_dir().join(format!("wowlua_ws_pull_close_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.lua");
        const SAVED: &str = "return UNDEFINED_A\n";
        std::fs::write(&a, SAVED).unwrap();
        std::fs::write(dir.join("b.lua"), "return UNDEFINED_B\n").unwrap();
        let a_uri = abs_path_to_uri(&a).unwrap().to_string();
        let ws = build_ws_for_dir(&dir);
        let (server, client) = Connection::memory();
        let driver = {
            let a_uri = a_uri.clone();
            std::thread::spawn(move || {
                let next_id = std::cell::Cell::new(0);
                let send = |method: &str, params: serde_json::Value| {
                    next_id.set(next_id.get() + 1);
                    let id = RequestId::from(next_id.get());
                    client.sender.send(Message::Request(Request::new(id.clone(), method.to_string(), params))).unwrap();
                    id
                };
                let notify = |method: &str, params: serde_json::Value| {
                    client.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
                };
                let response = |id: &RequestId, wait: Duration| -> Option<Response> {
                    let deadline = Instant::now() + wait;
                    loop {
                        let left = deadline.saturating_duration_since(Instant::now());
                        match client.receiver.recv_timeout(left) {
                            Ok(Message::Response(r)) if r.id == *id => return Some(r),
                            Ok(Message::Response(r)) => panic!("an answer to {:?} while waiting for {id:?}: {r:?}", r.id),
                            Ok(_) => {}
                            Err(_) => return None,
                        }
                    }
                };
                let pull = |held: &HashMap<String, String>| {
                    let previous: Vec<_> = held.iter().map(|(uri, id)| serde_json::json!({ "uri": uri, "value": id })).collect();
                    send("workspace/diagnostic", serde_json::json!({ "previousResultIds": previous }))
                };
                let report = |r: Response| reports_by_uri(&serde_json::from_value(r.result.expect("a report")).unwrap());
                let quiet = Duration::from_millis(500);

                let first = pull(&HashMap::default());
                let first = report(response(&first, Duration::from_secs(30)).expect("the warm's report"));
                let held: HashMap<String, String> = first.iter().map(|(uri, (id, _))| (uri.clone(), id.clone())).collect();
                let id = pull(&held);
                assert!(response(&id, quiet).is_none(), "held");

                // Opened, edited, closed without saving: the closed file's diagnostics
                // are the ones the client holds an id for, yet it's sent again.
                notify("textDocument/didOpen", serde_json::json!({
                    "textDocument": { "uri": a_uri, "languageId": "lua", "version": 1, "text": SAVED },
                }));
                notify("textDocument/didChange", serde_json::json!({
                    "textDocument": { "uri": a_uri, "version": 2 },
                    "contentChanges": [{ "text": "return UNDEFINED_A, UNDEFINED_Z\n" }],
                }));
                let shown = send("textDocument/diagnostic", serde_json::json!({ "textDocument": { "uri": a_uri } }));
                assert!(response(&shown, Duration::from_secs(30)).is_some());
                notify("textDocument/didClose", serde_json::json!({ "textDocument": { "uri": a_uri } }));
                let closed = report(response(&id, Duration::from_secs(30)).expect("the closed file's report"));
                assert_eq!(closed.keys().collect::<Vec<_>>(), vec![&a_uri], "{closed:?}");
                assert_eq!(closed[&a_uri], first[&a_uri], "the saved file's diagnostics, under the id the client holds");

                // VS Code's last document pull after the close: the next workspace
                // answer carries the file again, for a client that showed neither.
                let id = pull(&held);
                assert!(response(&id, quiet).is_none(), "held");
                let last = send("textDocument/diagnostic", serde_json::json!({ "textDocument": { "uri": a_uri } }));
                assert!(response(&last, Duration::from_secs(30)).is_some());
                let again = report(response(&id, Duration::from_secs(30)).expect("the closed file's report, again"));
                assert_eq!(again.keys().collect::<Vec<_>>(), vec![&a_uri], "{again:?}");

                // Once.
                let id = pull(&held);
                assert!(response(&id, quiet).is_none(), "held");
                let shutdown = send("shutdown", serde_json::Value::Null);
                let _ = response(&shutdown, Duration::from_secs(30));
            })
        };
        let client_support = ClientSupport { diagnostic_refresh: true, ..ClientSupport::default() };
        main_loop(server, ws, client_support).unwrap();
        driver.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crossfile_diagnostics_separated_from_per_file() {
        // A warm returns per-file diagnostics only; the cross-file
        // unused-function items, checked from its references, live in the
        // separate CrossfileDiagnostics map. This prevents duplication when
        // file handlers merge them.
        let (files, pre_globals, configs) = setup_unused_function_fixture();
        let (combined, _) = compute_ws_diagnostics(
            &files, &pre_globals, &configs, &[], None, None, &|| false,
        );
        let crossfile = full_warm_crossfile(&files, &pre_globals, &configs);

        // Cross-file map should have entries (unused global functions exist).
        assert!(
            !crossfile.is_empty(),
            "crossfile map should contain unused-function diagnostics"
        );

        // Every item in the crossfile map must have code == "unused-function".
        for (uri, diags) in &crossfile {
            for d in diags {
                let code = d.code.as_ref().expect("diagnostic must have a code");
                match code {
                    lsp_types::NumberOrString::String(s) => {
                        assert_eq!(s, "unused-function", "crossfile item has unexpected code: {s} in {uri}");
                    }
                    _ => panic!("unexpected numeric code in crossfile diagnostic"),
                }
            }
        }

        // No cross-file item is among the warm's per-file diagnostics.
        for (uri, cf_diags) in &crossfile {
            let Some((_, per_file)) = combined.iter().find(|(u, _)| u == uri) else { continue };
            for d in cf_diags {
                assert!(!per_file.contains(d), "per-file diagnostics of {uri} include the cross-file {d:?}");
            }
        }
    }

    #[test]
    fn incremental_warm_records_only_the_files_it_analyzed() {
        // An incremental warm (affected = Some) reuses unaffected files'
        // diagnostics without analyzing them, so it has only the analyzed files'
        // references: recording them must leave every other file's, and the
        // check over all of them unchanged. Wiping the others' would report every
        // function only they reference (the original symptom: the first edit
        // after a full warm cleared every cross-file `unused-function`).
        let (files, pre_globals, configs) = setup_unused_function_fixture();
        let mut ws = WorkspaceState::for_test(None);
        ws.pre_globals = pre_globals;
        ws.configs = configs;
        warm_references(&mut ws, &files, None);
        run_crossfile(&mut ws);
        let full = ws.cached_crossfile_diagnostics.clone();
        assert!(!full.is_empty(), "full warm must lead to cross-file diagnostics");

        // `NS` is in only some of the files, so the others reuse their prior
        // diagnostics, exercising the true incremental path.
        let affected: HashSet<String> = ["NS".to_string()].into_iter().collect();
        let (_, references) = compute_ws_diagnostics(
            &files, &ws.pre_globals, &ws.configs, &[], Some(&affected),
            ws.cached_ws_diagnostics.as_ref().map(|(_, entries)| entries.as_slice()), &|| false,
        );
        let references = references.expect("an uncancelled incremental warm collects references");
        assert!(!references.full, "an incremental warm doesn't cover every file");
        assert!(
            !references.files.is_empty() && references.files.len() < files.paths.len(),
            "the warm should analyze some files and reuse others, got {} of {}", references.files.len(), files.paths.len(),
        );
        install_warm_references(&mut ws, references);
        run_crossfile(&mut ws);
        assert_eq!(ws.cached_crossfile_diagnostics, full);
    }

    #[test]
    fn compute_ws_diagnostics_aborts_when_cancelled() {
        // A warm superseded by a newer rebuild must abort without doing per-file
        // work — this is what keeps rapid edits from stacking up CPU-saturating
        // warms that starve the main loop. With `should_cancel` always true, the
        // Phase 1 fan-out skips every file, so both outputs are empty.
        let (files, pre_globals, configs) = setup_unused_function_fixture();
        assert!(!files.paths.is_empty(), "fixture should have .lua files to skip");

        // Sanity: without cancellation this workspace produces diagnostics.
        let (live, _) = compute_ws_diagnostics(
            &files, &pre_globals, &configs, &[], None, None, &|| false,
        );
        assert!(!live.is_empty(), "uncancelled warm should produce diagnostics");

        // Cancelled: no per-file work, and no references (`None`), so the caller
        // keeps the ones it has.
        let (combined, references) = compute_ws_diagnostics(
            &files, &pre_globals, &configs, &[], None, None, &|| true,
        );
        assert!(combined.is_empty(), "cancelled warm must produce no per-file diagnostics");
        assert!(references.is_none(), "cancelled warm must not vouch for any file's references");
    }

    #[test]
    fn rebuild_advances_live_generation_for_warm_cancellation() {
        // The background warm reads `live_generation` to detect supersession.
        // `rebuild()` must publish the bumped generation there (mirroring
        // `ws_generation`), otherwise an in-flight warm never sees that it has
        // been superseded and runs to completion under CPU contention.
        let mut ws = WorkspaceState::for_test(None);
        let before = ws.live_generation.load(Ordering::Relaxed);
        assert_eq!(before, ws.ws_generation, "live_generation starts mirrored");
        ws.rebuild();
        assert_eq!(
            ws.live_generation.load(Ordering::Relaxed),
            ws.ws_generation,
            "rebuild must publish the new generation to live_generation"
        );
        assert!(
            ws.live_generation.load(Ordering::Relaxed) > before,
            "rebuild must advance the shared live generation"
        );
        // The snapshot a warm captures matches the generation it targets.
        let inputs = ws.warm_inputs(None);
        assert_eq!(inputs.generation, ws.ws_generation);
        assert_eq!(inputs.live_generation.load(Ordering::Relaxed), ws.ws_generation);
    }

    #[test]
    fn meta_file_pull_diagnostics_exclude_crossfile_unused_function() {
        // Cross-file items are exclusively `unused-function` (a runtime/behavior
        // diagnostic). A function declared in a user `@meta` file that isn't
        // referenced elsewhere lands in the cross-file cache keyed to that file —
        // but @meta files surface only annotation type-integrity diagnostics, so
        // the pull path must not append it.
        let mut ws = WorkspaceState::for_test(None);
        let path = std::env::temp_dir().join("wowlua-ls-meta-xf").join("types.lua");
        let uri = abs_path_to_uri(&path).unwrap();
        let uri_str = uri.to_string();
        // Meta file with a dead type (fires undefined-doc-name) and nothing else.
        let text = "---@meta\n---@class Foo\n---@field bad DeadXfType\n";

        let cf_diag = lsp_types::Diagnostic {
            range: Default::default(),
            severity: Some(lsp_types::DiagnosticSeverity::HINT),
            code: Some(lsp_types::NumberOrString::String("unused-function".to_string())),
            source: Some("wowlua_ls".to_string()),
            message: "Function 'Unused' is never used".to_string(),
            ..Default::default()
        };
        ws.cached_crossfile_diagnostics.insert(uri_str.clone(), vec![cf_diag]);

        let mut doc = pending_stub_doc(text, 0);
        let (tree, analysis) = analyze_lua(&uri, text, &ws.pre_globals, &ws.configs);
        assert!(analysis.is_meta(), "test fixture must be a @meta file");
        doc.tree = Some(tree);
        doc.analysis = Some(analysis);
        let mut documents = HashMap::default();
        documents.insert(uri_str.clone(), doc);

        let report = diagnostics_handlers::handle_document_diagnostic(&uri, &mut documents, &ws);
        let items = match report {
            lsp_types::DocumentDiagnosticReportResult::Report(
                lsp_types::DocumentDiagnosticReport::Full(r),
            ) => r.full_document_diagnostic_report.items,
            other => panic!("unexpected report kind: {other:?}"),
        };
        let has = |code: &str| items.iter().any(|d| {
            matches!(&d.code, Some(lsp_types::NumberOrString::String(c)) if c == code)
        });
        assert!(has("undefined-doc-name"), "meta file must still report undefined-doc-name");
        assert!(!has("unused-function"), "meta file must NOT include cross-file unused-function");
    }

    #[test]
    fn append_crossfile_no_duplication_on_repeated_calls() {
        // Simulates the scenario that caused duplication: cross-file diagnostics
        // must not be merged into cached_diagnostics so repeated calls to
        // append_crossfile_diagnostics produce the same result.
        use diagnostics_handlers::append_crossfile_diagnostics;

        let mut ws = WorkspaceState::for_test(None);
        let uri = "file:///test/defs.lua".to_string();
        let cf_diag = lsp_types::Diagnostic {
            range: Default::default(),
            severity: Some(lsp_types::DiagnosticSeverity::HINT),
            code: Some(lsp_types::NumberOrString::String("unused-function".to_string())),
            source: Some("wowlua_ls".to_string()),
            message: "Function 'Unused' is never used".to_string(),
            ..Default::default()
        };
        ws.cached_crossfile_diagnostics.insert(uri.clone(), vec![cf_diag.clone()]);

        // First merge: per-file has 1 item, cross-file appends 1.
        let per_file_diag = lsp_types::Diagnostic {
            range: Default::default(),
            severity: Some(lsp_types::DiagnosticSeverity::WARNING),
            code: Some(lsp_types::NumberOrString::String("unused-local".to_string())),
            source: Some("wowlua_ls".to_string()),
            message: "unused local".to_string(),
            ..Default::default()
        };
        let mut items1 = vec![per_file_diag.clone()];
        append_crossfile_diagnostics(&mut items1, &uri, &ws, None);
        assert_eq!(items1.len(), 2, "first merge: 1 per-file + 1 cross-file");

        // Second merge on a fresh per-file set (simulating a new pull request):
        // should produce the same count, not accumulate.
        let mut items2 = vec![per_file_diag];
        append_crossfile_diagnostics(&mut items2, &uri, &ws, None);
        assert_eq!(items2.len(), 2, "second merge: still 1 + 1, no accumulation");
    }

    #[test]
    fn append_crossfile_filters_by_diagnostic_suppression() {
        // Adding a `---@diagnostic disable: unused-function` directive in an
        // open document must suppress cross-file unused-function items from the
        // workspace warm cache, even though that cache was populated before the
        // directive was added.
        use diagnostics_handlers::append_crossfile_diagnostics;
        use crate::annotations::{DiagnosticSuppression, SuppressionKind};

        let mut ws = WorkspaceState::for_test(None);
        let uri = "file:///test/defs.lua".to_string();
        let cf_diag = lsp_types::Diagnostic {
            range: lsp_types::Range {
                start: lsp_types::Position { line: 5, character: 9 },
                end:   lsp_types::Position { line: 5, character: 20 },
            },
            severity: Some(lsp_types::DiagnosticSeverity::HINT),
            code: Some(lsp_types::NumberOrString::String("unused-function".to_string())),
            source: Some("wowlua_ls".to_string()),
            message: "Function 'Unused' is never used".to_string(),
            tags: Some(vec![lsp_types::DiagnosticTag::UNNECESSARY]),
            ..Default::default()
        };
        ws.cached_crossfile_diagnostics.insert(uri.clone(), vec![cf_diag]);

        // No suppressions → diagnostic passes through.
        let mut items = Vec::new();
        append_crossfile_diagnostics(&mut items, &uri, &ws, None);
        assert_eq!(items.len(), 1, "no suppressions → cached diagnostic appended");

        // Disable-range that covers the diagnostic's line → filtered out.
        let supps = vec![
            DiagnosticSuppression {
                line: 2,
                kind: SuppressionKind::Disable,
                codes: vec!["unused-function".to_string()],
            },
            DiagnosticSuppression {
                line: 8,
                kind: SuppressionKind::Enable,
                codes: vec!["unused-function".to_string()],
            },
        ];
        let mut items = Vec::new();
        append_crossfile_diagnostics(&mut items, &uri, &ws, Some(&supps));
        assert!(items.is_empty(), "disable directive should filter out cross-file diagnostic");

        // Disable below the diagnostic's line → not filtered.
        let supps = vec![
            DiagnosticSuppression {
                line: 8,
                kind: SuppressionKind::Disable,
                codes: vec!["unused-function".to_string()],
            },
        ];
        let mut items = Vec::new();
        append_crossfile_diagnostics(&mut items, &uri, &ws, Some(&supps));
        assert_eq!(items.len(), 1, "disable below diagnostic line should not filter it");

        // Disable a different code → not filtered.
        let supps = vec![
            DiagnosticSuppression {
                line: 2,
                kind: SuppressionKind::Disable,
                codes: vec!["unused-local".to_string()],
            },
        ];
        let mut items = Vec::new();
        append_crossfile_diagnostics(&mut items, &uri, &ws, Some(&supps));
        assert_eq!(items.len(), 1, "disabling a different code should not filter this diagnostic");

        // `disable-line` on the diagnostic's line → filtered out.
        let supps = vec![
            DiagnosticSuppression {
                line: 5,
                kind: SuppressionKind::DisableLine,
                codes: vec!["unused-function".to_string()],
            },
        ];
        let mut items = Vec::new();
        append_crossfile_diagnostics(&mut items, &uri, &ws, Some(&supps));
        assert!(items.is_empty(), "disable-line on diagnostic line should filter it");

        // `disable-line` on an unrelated line → not filtered.
        let supps = vec![
            DiagnosticSuppression {
                line: 4,
                kind: SuppressionKind::DisableLine,
                codes: vec!["unused-function".to_string()],
            },
        ];
        let mut items = Vec::new();
        append_crossfile_diagnostics(&mut items, &uri, &ws, Some(&supps));
        assert_eq!(items.len(), 1, "disable-line on a different line should not filter it");

        // `disable-next-line` immediately above the diagnostic → filtered out.
        let supps = vec![
            DiagnosticSuppression {
                line: 4,
                kind: SuppressionKind::DisableNextLine,
                codes: vec!["unused-function".to_string()],
            },
        ];
        let mut items = Vec::new();
        append_crossfile_diagnostics(&mut items, &uri, &ws, Some(&supps));
        assert!(items.is_empty(), "disable-next-line above diagnostic should filter it");

        // `disable-next-line` two lines above → does not target the diagnostic.
        let supps = vec![
            DiagnosticSuppression {
                line: 3,
                kind: SuppressionKind::DisableNextLine,
                codes: vec!["unused-function".to_string()],
            },
        ];
        let mut items = Vec::new();
        append_crossfile_diagnostics(&mut items, &uri, &ws, Some(&supps));
        assert_eq!(items.len(), 1, "disable-next-line two lines above should not filter it");
    }

    fn collect_lua_paths(dir: &std::path::Path, configs: &mut crate::config::ProjectConfigs) -> Vec<std::path::PathBuf> {
        let mut lua_paths = Vec::new();
        let mut xml_paths = Vec::new();
        collect_lua_paths_filtered(dir, &mut lua_paths, &mut xml_paths, configs);
        lua_paths
    }

    /// Build a `WorkspaceState` (with cross-file `pre_globals` and the per-file
    /// scan maps) over a directory of `.lua` files, for cross-file query tests.
    fn build_ws_for_dir(dir: &std::path::Path) -> WorkspaceState {
        let mut ws = WorkspaceState::for_test(Some(dir.to_path_buf()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        ws
    }

    fn open_doc(ws: &WorkspaceState, path: &std::path::Path) -> (lsp_types::Uri, Document) {
        let uri = abs_path_to_uri(path).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        let tree = parse_lua(&text);
        let analysis = analyze_lua_parsed(&uri, &ws.pre_globals, &ws.configs, &tree);
        let doc = Document {
            text, pending_text: None, analysis: Some(analysis), tree: Some(tree),
            toc: None, plugin_diags: Vec::new(), dirty: false,
            ws_generation: ws.ws_generation, pending_line_delta: None,
            pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false,
        };
        (uri, doc)
    }

    /// Sends one request through `handle_request` and returns its result.
    fn request_result(
        documents: &mut HashMap<String, Document>,
        ws: &mut WorkspaceState,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        let (server, client) = Connection::memory();
        let req = Request::new(RequestId::from(1), method.to_string(), params);
        handle_request(&server, documents, ws, req, &ClientSupport::default());
        match client.receiver.try_recv().expect("a response") {
            Message::Response(r) => r.result.unwrap_or_default(),
            other => panic!("expected a response, got {other:?}"),
        }
    }

    /// A hover's types link to the lines that declare them, in this file or
    /// another, under a `Go to:` line the JetBrains plugin parses back out; and
    /// `wowlua/typeHover` returns a named type's own hover (with its links, not
    /// one to itself) as the plugin shows it when a linked type is clicked.
    #[test]
    fn hover_links_types_to_their_declarations() {
        let tmp = std::env::temp_dir().join(format!("wowlua_hover_links_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        // Parentheses in the path must not end the markdown link.
        let addon = tmp.join("My (Addon)");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::write(tmp.join("defs.lua"), "-- Shared types.\n\n---@class HoverLinkRange\n---@field min number\n").unwrap();
        // A class declared in two files links to the one declaring its members,
        // whichever the scan records last.
        std::fs::write(tmp.join("parts_a.lua"), "---@class HoverLinkParts\n---@field a number\n---@field b number\n").unwrap();
        std::fs::write(tmp.join("parts_b.lua"), "\n---@class HoverLinkParts\n").unwrap();
        std::fs::write(tmp.join("parts_c.lua"), "---@class HoverLinkParts\n").unwrap();
        let user = addon.join("user.lua");
        std::fs::write(&user, "---@class HoverLinkData\n---@field range HoverLinkRange\nlocal data = {}\n---@type HoverLinkParts\nlocal parts = nil\n").unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let (user_uri, user_doc) = open_doc(&ws, &user);
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(user_uri.to_string(), user_doc);
        let user_link = format!("{}#L1", user_uri.as_str().replace('(', "%28").replace(')', "%29"));
        assert!(user_link.contains("My%20%28Addon%29"), "{user_link}");
        let defs_link = format!("{}#L3", abs_path_to_uri(&tmp.join("defs.lua")).unwrap().as_str());

        let hover = request_result(&mut documents, &mut ws, "textDocument/hover", serde_json::json!({
            "textDocument": { "uri": user_uri }, "position": { "line": 2, "character": 6 },
        }));
        let value = hover["contents"]["value"].as_str().unwrap();
        assert!(value.starts_with("```wowlua-hover\n(local) data: HoverLinkData {"), "{value}");
        assert!(
            value.ends_with(&format!("```\n\n---\n\nGo to: [`HoverLinkData`]({user_link}) · [`HoverLinkRange`]({defs_link})")),
            "{value}",
        );

        let hover = request_result(&mut documents, &mut ws, "textDocument/hover", serde_json::json!({
            "textDocument": { "uri": user_uri }, "position": { "line": 4, "character": 6 },
        }));
        let value = hover["contents"]["value"].as_str().unwrap();
        let parts_link = format!("{}#L1", abs_path_to_uri(&tmp.join("parts_a.lua")).unwrap().as_str());
        assert!(value.ends_with(&format!("Go to: [`HoverLinkParts`]({parts_link})")), "{value}");

        let type_hover = request_result(&mut documents, &mut ws, "wowlua/typeHover", serde_json::json!({
            "textDocument": { "uri": user_uri }, "name": "HoverLinkData",
        }));
        let value = type_hover["contents"]["value"].as_str().unwrap();
        assert!(value.starts_with("```wowlua-hover\n(class) HoverLinkData {"), "{value}");
        assert!(value.ends_with(&format!("Go to: [`HoverLinkRange`]({defs_link})")), "{value}");

        // A class with nothing to link has no `Go to:` line.
        let type_hover = request_result(&mut documents, &mut ws, "wowlua/typeHover", serde_json::json!({
            "textDocument": { "uri": user_uri }, "name": "HoverLinkRange",
        }));
        let value = type_hover["contents"]["value"].as_str().unwrap();
        assert!(value.starts_with("```wowlua-hover\n(class) HoverLinkRange {") && !value.contains("Go to:"), "{value}");

        // A name that is no type has no hover.
        let none = request_result(&mut documents, &mut ws, "wowlua/typeHover", serde_json::json!({
            "textDocument": { "uri": user_uri }, "name": "NotAType",
        }));
        assert!(none.is_null(), "{none}");
        // A hover can outlive its file: once closed, an open file reads the type.
        let closed = abs_path_to_uri(&tmp.join("defs.lua")).unwrap();
        let type_hover = request_result(&mut documents, &mut ws, "wowlua/typeHover", serde_json::json!({
            "textDocument": { "uri": closed }, "name": "HoverLinkRange",
        }));
        let value = type_hover["contents"]["value"].as_str().unwrap_or_default();
        assert!(value.starts_with("```wowlua-hover\n(class) HoverLinkRange {"), "{type_hover}");
        // With no file open there is nothing to read it in.
        let none = request_result(&mut HashMap::default(), &mut ws, "wowlua/typeHover", serde_json::json!({
            "textDocument": { "uri": closed }, "name": "HoverLinkRange",
        }));
        assert!(none.is_null(), "{none}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The names in a hover's `@see` lines link to what they refer to, as the file
    /// declaring the hovered function means them: its locals from its own hover
    /// only, never another file's local of the same name.
    #[test]
    fn hover_links_see_names_to_their_definitions() {
        let tmp = std::env::temp_dir().join(format!("wowlua_hover_see_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let defs = tmp.join("defs.lua");
        let user = tmp.join("user.lua");
        std::fs::write(&defs, "\
local _, ns = ...
local function helper() end

---@class SeeLinkCodec
SeeLinkCodec = {}
function SeeLinkCodec:Encode(str) return str end
function ns.Open() end

---Reads a value.
---@see SeeLinkCodec:Encode(str) to write one
---@see SeeLinkCodec
---@see ns.Open
---@see helper
---@see https://example.com/docs
---@see NoSuchName
function SeeLinkRead() helper() end
").unwrap();
        std::fs::write(&user, "local _, ns = ...\nlocal function helper() end\nhelper()\nSeeLinkRead()\n").unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let mut documents: HashMap<String, Document> = HashMap::default();
        let mut hover = |path: &Path, line: u32, character: u32| {
            let (uri, doc) = open_doc(&ws, path);
            documents.insert(uri.to_string(), doc);
            let hover = request_result(&mut documents, &mut ws, "textDocument/hover", serde_json::json!({
                "textDocument": { "uri": uri }, "position": { "line": line, "character": character },
            }));
            hover["contents"]["value"].as_str().unwrap().to_string()
        };
        let defs_uri = abs_path_to_uri(&defs).unwrap();
        let link = |name: &str, line: u32| format!("[`{name}`]({}#L{line})", defs_uri.as_str());
        let doc = |helper: &str| format!(
            "\n---\nReads a value.\n\n@*see* {}(str) to write one\n\n@*see* {}\n\n@*see* {}\n\n@*see* {helper}\n\n@*see* https://example.com/docs\n\n@*see* NoSuchName",
            link("SeeLinkCodec:Encode", 6), link("SeeLinkCodec", 4), link("ns.Open", 7),
        );

        let value = hover(&defs, 15, 12);
        assert!(value.contains(&doc(&link("helper", 2))), "{value}");
        let value = hover(&user, 3, 2);
        assert!(value.contains(&doc("helper")), "{value}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A `{@link Name}` links in every description a hover or signature help shows,
    /// as the file it is written in means the name.
    #[test]
    fn inline_links_link_in_hover_and_signature_help() {
        let tmp = std::env::temp_dir().join(format!("wowlua_inline_link_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let defs = tmp.join("defs.lua");
        let user = tmp.join("user.lua");
        std::fs::write(&defs, "\
local _, ns = ...
local function helper() end
---@enum LinkKind
LinkKind = { One = 1 }
function ns.Open() end

---A {@link LinkKind} box.
---@class LinkBox
---@field kind number One of {@link LinkKind}, set by {@link ns.Open}.
LinkBox = {}

---Fills a {@link LinkBox}, using {@link helper}.
---@param kind number for example {@link LinkKind.One} or {@link NoSuchKind}
---@param ... string {@link ns.Open} names
---@return number # A {@link LinkKind}.
---@deprecated Use {@link ns.Open}.
function LinkFill(kind, ...) helper() return kind end
").unwrap();
        std::fs::write(&user, "\
local _, ns = ...
local function helper() end
helper()
LinkFill(1)
print(LinkBox.kind, LinkBox)

---@class LinkChild : LinkBox
---@field own number like {@link LinkKind}
local child = {}
print(child.kind, child.own)
").unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let mut documents: HashMap<String, Document> = HashMap::default();
        for path in [&defs, &user] {
            let (uri, doc) = open_doc(&ws, path);
            documents.insert(uri.to_string(), doc);
        }
        let mut request = |method: &str, path: &Path, line: u32, character: u32| {
            request_result(&mut documents, &mut ws, method, serde_json::json!({
                "textDocument": { "uri": abs_path_to_uri(path).unwrap() },
                "position": { "line": line, "character": character },
            }))
        };
        let defs_uri = abs_path_to_uri(&defs).unwrap();
        let link = |name: &str, line: u32| format!("[`{name}`]({}#L{line})", defs_uri.as_str());
        let kind = link("LinkKind", 3);
        let open = link("ns.Open", 5);
        let fills = |helper: &str| format!("Fills a {}, using {helper}.", link("LinkBox", 8));
        let field = format!("One of {kind}, set by {open}.");
        let param = format!("for example {} or NoSuchKind", link("LinkKind.One", 4));

        for (path, line, character, expected) in [
            (&user, 3, 2, fills("helper")),
            (&user, 3, 2, format!("**Deprecated.** Use {open}.")),
            (&user, 3, 2, format!("@*param* `kind` — {param}")),
            (&user, 3, 2, format!("@*return* — A {kind}.")),
            (&user, 4, 15, field.clone()),
            (&user, 4, 21, format!("A {kind} box.")),
            (&user, 9, 13, field),
            (&user, 9, 25, format!("like {kind}")),
            (&defs, 16, 11, fills(&link("helper", 2))),
            (&defs, 16, 19, param.clone()),
            (&defs, 16, 26, format!("{open} names")),
        ] {
            let hover = request("textDocument/hover", path, line, character);
            let value = hover["contents"]["value"].as_str().unwrap_or_default();
            assert!(value.contains(&expected), "{expected} in {value}");
        }

        // The names in prose comments, right in the comment.
        for (line, character, signature, target) in [
            (6, 13, "(enum) LinkKind", 2),
            (11, 18, "(class) LinkBox", 7),
            (11, 43, "(local) function helper()", 1),
        ] {
            let hover = request("textDocument/hover", &defs, line, character);
            let value = hover["contents"]["value"].as_str().unwrap_or_default();
            assert!(value.contains(signature), "{signature} in {value}");
            let definition = request("textDocument/definition", &defs, line, character);
            assert_eq!(definition["range"]["start"]["line"], target, "{signature}: {definition}");
        }

        let help = request("textDocument/signatureHelp", &user, 3, 9);
        let signature = &help["signatures"][0];
        assert_eq!(signature["documentation"]["value"], fills("helper"));
        assert_eq!(signature["parameters"][0]["documentation"]["value"], param);
        assert_eq!(signature["parameters"][1]["documentation"]["value"], format!("{open} names"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A field's description means the names in it as the file with its `@field`
    /// does, however the hovered table comes by the field: this file reopening the
    /// class or declaring a child of it copies the field, and an instance reads it
    /// through its metatable.
    #[test]
    fn inline_links_in_a_field_mean_what_its_declaring_file_does() {
        let Ok(stubs) = load_precomputed_stubs() else { return };
        let tmp = std::env::temp_dir().join(format!("wowlua_inline_link_field_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let defs = tmp.join("defs.lua");
        let user = tmp.join("user.lua");
        std::fs::write(&defs, "\
local _, ns = ...
local function helper() end
function ns.Open() end
---@class LinkBase
---@field size number set by {@link helper} in {@link ns.Open}
LinkBase = {}
local object = setmetatable({}, { __index = LinkBase })
print(object.size, helper)
").unwrap();
        std::fs::write(&user, "\
local _, ns = ...
local function helper() end
---@class LinkBase
---@field own number set by {@link helper}
local Base = LinkBase
---@class LinkKid : LinkBase
local kid = {}
local object = setmetatable({}, { __index = Base })
print(Base.size, kid.size, helper)
print(object.size, kid.own, object.own)
").unwrap();
        let mut ws = WorkspaceState::for_test(Some(tmp.clone()));
        ws.stub_pre_globals = Arc::new(stubs.pre_globals);
        ws.stub_scan = stubs.scan_index;
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let mut documents: HashMap<String, Document> = HashMap::default();
        for path in [&defs, &user] {
            let (uri, doc) = open_doc(&ws, path);
            documents.insert(uri.to_string(), doc);
        }
        let link = |name: &str, path: &Path, line: u32| format!("[`{name}`]({}#L{line})", abs_path_to_uri(path).unwrap().as_str());
        let open = link("ns.Open", &defs, 3);
        let size = |helper: &str| format!("set by {helper} in {open}");
        let own = format!("set by {}", link("helper", &user, 2));
        for (path, line, character, expected) in [
            (&defs, 7, 14, size(&link("helper", &defs, 2))),
            (&user, 8, 12, size("helper")),
            (&user, 8, 22, size("helper")),
            (&user, 9, 14, size("helper")),
            (&user, 9, 24, own.clone()),
            (&user, 9, 36, own),
        ] {
            let hover = request_result(&mut documents, &mut ws, "textDocument/hover", serde_json::json!({
                "textDocument": { "uri": abs_path_to_uri(path).unwrap() },
                "position": { "line": line, "character": character },
            }));
            let value = hover["contents"]["value"].as_str().unwrap_or_default();
            assert!(value.contains(&expected), "{}:{line}:{character}: {expected} in {value}", path.display());
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A function's doc names its own parameters before any variable outside it.
    #[test]
    fn inline_links_name_the_functions_parameters() {
        let tmp = std::env::temp_dir().join(format!("wowlua_inline_link_param_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let defs = tmp.join("defs.lua");
        let user = tmp.join("user.lua");
        std::fs::write(&defs, "\
local mode = 1
linkCount = 2
---@param a string used with {@link mode} and {@link linkCount}
---@param mode string
---@param linkCount number
function LinkParams(a, mode, linkCount) end
LinkParams(\"\", \"\", mode)
").unwrap();
        std::fs::write(&user, "LinkParams(\"\", \"\", 1)\n").unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let mut documents: HashMap<String, Document> = HashMap::default();
        for path in [&defs, &user] {
            let (uri, doc) = open_doc(&ws, path);
            documents.insert(uri.to_string(), doc);
        }
        let defs_uri = abs_path_to_uri(&defs).unwrap();
        let link = |name: &str, line: u32| format!("[`{name}`]({}#L{line})", defs_uri.as_str());
        for (path, line, expected) in [
            (&defs, 6, format!("used with {} and {}", link("mode", 6), link("linkCount", 6))),
            // Another file's parameters have no location to link, nor does the
            // global of the same name stand in for one.
            (&user, 0, "used with mode and linkCount".to_string()),
        ] {
            let hover = request_result(&mut documents, &mut ws, "textDocument/hover", serde_json::json!({
                "textDocument": { "uri": abs_path_to_uri(path).unwrap() }, "position": { "line": line, "character": 2 },
            }));
            let value = hover["contents"]["value"].as_str().unwrap_or_default();
            assert!(value.contains(&expected), "{expected} in {value}");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A function's own name isn't what its `@see` means, though the hover reads
    /// the `@see` at its definition: a local wrapping a global links to the global,
    /// as going to the definition from the comment does.
    #[test]
    fn hover_links_a_wrappers_see_to_the_global_it_shadows() {
        let tmp = std::env::temp_dir().join(format!("wowlua_hover_see_own_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("defs.lua"), "function SeeWrapped() end\nfunction SeeAssigned() end\n").unwrap();
        let user = tmp.join("user.lua");
        std::fs::write(&user, "\
---@see SeeWrapped
local function SeeWrapped() end
---@see SeeAssigned
local SeeAssigned = function() end
---@see later
local function early() end
local function later() end
").unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let (uri, doc) = open_doc(&ws, &user);
        let mut documents: HashMap<String, Document> = HashMap::from_iter([(uri.to_string(), doc)]);
        for (line, character, name, file, target) in [
            (1, 16, "SeeWrapped", "defs.lua", 1),
            (3, 7, "SeeAssigned", "defs.lua", 2),
            (5, 16, "later", "user.lua", 7),
        ] {
            let hover = request_result(&mut documents, &mut ws, "textDocument/hover", serde_json::json!({
                "textDocument": { "uri": uri }, "position": { "line": line, "character": character },
            }));
            let value = hover["contents"]["value"].as_str().unwrap();
            let link = format!("@*see* [`{name}`]({}#L{target})", abs_path_to_uri(&tmp.join(file)).unwrap().as_str());
            assert!(value.contains(&link), "{link} in {value}");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `ns` in another file's `@see ns.Member` is that file's addon's namespace, not
    /// the hovering file's, in a workspace of several addons.
    #[test]
    fn hover_links_see_to_the_declaring_addons_namespace() {
        let tmp = std::env::temp_dir().join(format!("wowlua_hover_see_addons_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        for addon in ["AddonA", "AddonB"] {
            let dir = tmp.join(addon);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".wowluarc.json"), "{ \"addonRoot\": true }").unwrap();
        }
        std::fs::write(tmp.join("AddonB/lib.lua"), "\
local _, ns = ...

function ns.Init() end
function ns.OnlyB() end

---@see ns.Init
---@see ns.OnlyB
---@see ns.OnlyA
function SeeLibBOpen() end
").unwrap();
        let main = tmp.join("AddonA/main.lua");
        std::fs::write(&main, "local _, ns = ...\nfunction ns.Init() end\nfunction ns.OnlyA() end\nSeeLibBOpen()\n").unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let (uri, doc) = open_doc(&ws, &main);
        let mut documents: HashMap<String, Document> = HashMap::from_iter([(uri.to_string(), doc)]);
        let hover = request_result(&mut documents, &mut ws, "textDocument/hover", serde_json::json!({
            "textDocument": { "uri": uri }, "position": { "line": 3, "character": 2 },
        }));
        let value = hover["contents"]["value"].as_str().unwrap();
        let lib = abs_path_to_uri(&tmp.join("AddonB/lib.lua")).unwrap();
        let expected = format!(
            "@*see* [`ns.Init`]({0}#L3)\n\n@*see* [`ns.OnlyB`]({0}#L4)\n\n@*see* ns.OnlyA",
            lib.as_str(),
        );
        assert!(value.contains(&expected), "{expected} in {value}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Hovering a `@see` that names another file's field shows the type a read of
    /// it gives, though nothing in this file reads it.
    #[test]
    fn see_hover_types_unread_crossfile_fields() {
        let tmp = std::env::temp_dir().join(format!("wowlua_see_unread_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("defs.lua"), "\
local _, ns = ...
local function make() return \"x\" end
ns.Util = {}
ns.Util.name = make()
SeePlain = { inner = { depth = 1 } }
").unwrap();
        let user = tmp.join("user.lua");
        let text = "local _, ns = ...\n---@see ns.Util.name\n---@see SeePlain.inner.depth\nlocal function f() end\n";
        std::fs::write(&user, text).unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let (uri, doc) = open_doc(&ws, &user);
        let mut documents: HashMap<String, Document> = HashMap::from_iter([(uri.to_string(), doc)]);
        for (line, character, expected) in [(1, 17, "(field) name: string"), (2, 24, "(field) depth: number")] {
            let hover = request_result(&mut documents, &mut ws, "textDocument/hover", serde_json::json!({
                "textDocument": { "uri": uri }, "position": { "line": line, "character": character },
            }));
            let value = hover["contents"]["value"].as_str().unwrap_or_default();
            assert!(value.contains(&format!("\n{expected}\n")), "{expected} in {value}");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn folding_ranges_reflect_pending_edits() {
        // didChange freezes doc.tree/doc.text at the last analysis and parks the
        // live text in pending_text. Folding ranges are spans, so they must be
        // computed against the current text — otherwise the client's fold
        // indicators drift after lines are added/removed.

        // Mirror the post-didChange Document shape: tree built from `text`, the
        // live edit (if any) in `pending_text`.
        fn doc_with(text: &str, pending: Option<&str>) -> Document {
            Document {
                text: text.to_string(),
                pending_text: pending.map(str::to_string),
                analysis: None,
                tree: Some(parse_lua(text)),
                toc: None,
                plugin_diags: Vec::new(),
                dirty: pending.is_some(),
                ws_generation: 0,
                pending_line_delta: None,
                pending_edit_map: None,
                cached_diagnostics: None,
                stub_open_seq: 0,
                failure: None,
                ignored: false,
            }
        }

        // (start_line, end_line) of every region fold, sorted.
        fn regions(doc: &Document) -> Vec<(u32, u32)> {
            let mut v: Vec<(u32, u32)> = folding_ranges_for_doc(doc)
                .unwrap()
                .into_iter()
                .filter(|r| r.kind == Some(lsp_types::FoldingRangeKind::Region))
                .map(|r| (r.start_line, r.end_line))
                .collect();
            v.sort_unstable();
            v
        }

        let base = "function foo()\n  print(\"a\")\nend\n";
        // No pending edits: fold spans the cached tree (header + body + end).
        assert_eq!(regions(&doc_with(base, None)), vec![(0, 2)]);

        // Insert a line inside the body. The fold's END must extend to the new
        // `end` line while its START stays put — the straddling-span case a
        // per-line shift can't express. The stale tree would report (0, 2).
        let inserted = "function foo()\n  print(\"a\")\n  print(\"b\")\nend\n";
        assert_eq!(regions(&doc_with(base, Some(inserted))), vec![(0, 3)]);

        // Remove the only body line: header + end has nothing left to hide, so
        // the fold disappears entirely. The stale tree would still say (0, 2).
        let removed = "function foo()\nend\n";
        assert_eq!(regions(&doc_with(base, Some(removed))), Vec::<(u32, u32)>::new());

        // A non-Lua/unparsed document (no tree) yields no folds.
        let mut toc_doc = doc_with(base, Some(base));
        toc_doc.tree = None;
        assert!(folding_ranges_for_doc(&toc_doc).is_none());
    }

    /// Copy the `tests/unused-function` cross-file fixture (`defs.lua` defines globals
    /// that `user.lua` references) into a unique temp dir, so a test can delete a file
    /// on disk to prove a later query is served from the cache.
    fn xfile_fixture_dir(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let tmp = std::env::temp_dir().join(format!("wowlua_xref_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/unused-function");
        let defs = tmp.join("defs.lua");
        let user = tmp.join("user.lua");
        std::fs::copy(src.join("defs.lua"), &defs).unwrap();
        std::fs::copy(src.join("user.lua"), &user).unwrap();
        (tmp, defs, user)
    }

    // `function UsedGlobal()` (defs.lua line index 3, name at column 9) and
    // `UsedAssignFunc = function()` (line index 19) are both referenced in user.lua.
    const USED_GLOBAL_POS: Position = Position { line: 3, character: 9 };
    const USED_ASSIGN_FUNC_POS: Position = Position { line: 19, character: 0 };

    #[test]
    fn xfile_reference_cache_reuses_results_within_generation() {
        let (tmp, defs, user) = xfile_fixture_dir("cache");
        let ws = build_ws_for_dir(&tmp);
        // Open defs.lua (the definition site); user.lua stays unopened on disk so
        // it flows through the cached disk-scan path.
        let (defs_uri, defs_doc) = open_doc(&ws, &defs);
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(defs_uri.to_string(), defs_doc);
        let user_uri_str = abs_path_to_uri(&user).unwrap().to_string();

        let locs1 = find_references_across_workspace(&defs_uri, USED_GLOBAL_POS, true, false, &documents, &ws)
            .expect("target resolves");
        assert!(
            locs1.iter().any(|l| l.uri.to_string() == user_uri_str),
            "first query must find the cross-file reference in user.lua: {locs1:?}"
        );

        // The unopened file's matches are now cached for this generation.
        {
            let cache = ws.xfile_ref_cache.lock().unwrap();
            assert_eq!(cache.generation, ws.ws_generation);
            assert!(
                cache.entries.values().any(|refs| refs.files.iter().any(|(p, _)| p == &user)),
                "user.lua matches cached"
            );
        }

        // Delete user.lua from disk. A re-read would now fail, so if the second
        // query still finds the reference it can only have come from the cache.
        std::fs::remove_file(&user).unwrap();
        let locs2 = find_references_across_workspace(&defs_uri, USED_GLOBAL_POS, true, false, &documents, &ws)
            .expect("target resolves");
        assert_eq!(
            locs1.len(), locs2.len(),
            "cached query returns identical results despite the file being gone"
        );
        assert!(
            locs2.iter().any(|l| l.uri.to_string() == user_uri_str),
            "cached reference survives the on-disk deletion"
        );

        // Advancing the generation invalidates the cache. With user.lua gone from
        // disk the reference can no longer be recovered.
        let mut ws2 = ws;
        ws2.bump_generation();
        let locs3 = find_references_across_workspace(&defs_uri, USED_GLOBAL_POS, true, false, &documents, &ws2)
            .expect("target resolves");
        assert!(
            !locs3.iter().any(|l| l.uri.to_string() == user_uri_str),
            "stale-generation cache is dropped; deleted file yields no reference"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Resolving one "N usages" lens caches the unopened-file references of every
    /// usages lens in the document, so its siblings never touch the disk.
    #[test]
    fn lens_prefetch_caches_every_usages_lens_of_the_document() {
        let (tmp, defs, user) = xfile_fixture_dir("lens");
        let ws = build_ws_for_dir(&tmp);
        let (defs_uri, defs_doc) = open_doc(&ws, &defs);
        let used_global_offset = crate::lsp::lsp_position_to_offset(
            &defs_doc.text, USED_GLOBAL_POS.line, USED_GLOBAL_POS.character, use_utf8(),
        );
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(defs_uri.to_string(), defs_doc);
        let user_uri_str = abs_path_to_uri(&user).unwrap().to_string();

        prefetch_lens_references(&defs_uri, used_global_offset, &documents, &ws);
        assert!(
            ws.xfile_ref_cache.lock().unwrap().entries.len() > 1,
            "one pass caches the sibling lenses too"
        );

        // A sibling lens resolves from the cache: user.lua is gone from disk.
        std::fs::remove_file(&user).unwrap();
        let locs = find_references_across_workspace(&defs_uri, USED_ASSIGN_FUNC_POS, false, false, &documents, &ws)
            .expect("target resolves");
        assert!(
            locs.iter().any(|l| l.uri.to_string() == user_uri_str),
            "sibling lens served from the prefetched batch: {locs:?}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Send `method` through the real notification handler.
    /// Returns the notifications the server sent back to the (push-only) client.
    fn notify(documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState, method: &str, params: impl serde::Serialize) -> Vec<lsp_server::Notification> {
        let (connection, client_conn) = Connection::memory();
        let bg = BackgroundChannels {
            stub_tx: crossbeam_channel::unbounded().0,
            wake_tx: crossbeam_channel::unbounded().0,
            stub_open_counter: AtomicU64::new(0),
        };
        let not = lsp_server::Notification::new(method.to_string(), params);
        handle_notification(&connection, documents, ws, not, &None, &ClientSupport::default(), &mut 0, &bg);
        client_conn.receiver.try_iter()
            .filter_map(|msg| match msg {
                Message::Notification(not) => Some(not),
                _ => None,
            })
            .collect()
    }

    /// The diagnostics each `textDocument/publishDiagnostics` among `sent` published
    /// for `uri`.
    fn published_diagnostics(sent: &[lsp_server::Notification], uri: &lsp_types::Uri) -> Vec<Vec<lsp_types::Diagnostic>> {
        sent.iter()
            .filter(|not| not.method == "textDocument/publishDiagnostics")
            .filter_map(|not| serde_json::from_value::<lsp_types::PublishDiagnosticsParams>(not.params.clone()).ok())
            .filter(|params| params.uri == *uri)
            .map(|params| params.diagnostics)
            .collect()
    }

    fn close_doc(documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState, uri: &lsp_types::Uri) {
        notify(documents, ws, "textDocument/didClose", lsp_types::DidCloseTextDocumentParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() },
        });
    }

    /// A cache entry computed while a document was open searched that document live,
    /// not its disk copy. Once it closes, the entry must not be served: the closed
    /// file's references would silently drop out.
    #[test]
    fn xfile_reference_cache_drops_entries_when_a_document_closes() {
        let (tmp, defs, user) = xfile_fixture_dir("closed");
        let mut ws = build_ws_for_dir(&tmp);
        let (defs_uri, defs_doc) = open_doc(&ws, &defs);
        let (user_uri, user_doc) = open_doc(&ws, &user);
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(defs_uri.to_string(), defs_doc);
        documents.insert(user_uri.to_string(), user_doc);

        let open_locs = find_references_across_workspace(&defs_uri, USED_GLOBAL_POS, false, false, &documents, &ws)
            .expect("target resolves");
        assert!(open_locs.iter().any(|l| l.uri == user_uri), "open user.lua searched live: {open_locs:?}");

        close_doc(&mut documents, &mut ws, &user_uri);
        let closed_locs = find_references_across_workspace(&defs_uri, USED_GLOBAL_POS, false, false, &documents, &ws)
            .expect("target resolves");
        assert!(
            closed_locs.iter().any(|l| l.uri == user_uri),
            "closed user.lua searched on disk, not dropped by a stale entry: {closed_locs:?}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An unopened file that gains a reference to the target within one generation
    /// (opened, edited, saved, closed — no declaration changes, so no rebuild) must
    /// show up in the next query, not be hidden by the entry computed before it.
    #[test]
    fn xfile_reference_cache_sees_a_reference_added_by_open_edit_save_close() {
        let (tmp, defs, user) = xfile_fixture_dir("edited");
        let mut ws = build_ws_for_dir(&tmp);
        let (defs_uri, defs_doc) = open_doc(&ws, &defs);
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(defs_uri.to_string(), defs_doc);
        // `function UnusedGlobal()`: defs.lua line index 7, name at column 9.
        let unused_global_pos = Position { line: 7, character: 9 };
        let refs_in_user = |documents: &HashMap<String, Document>, ws: &WorkspaceState, user_uri: &lsp_types::Uri| {
            find_references_across_workspace(&defs_uri, unused_global_pos, false, false, documents, ws)
                .expect("target resolves")
                .into_iter()
                .filter(|l| l.uri == *user_uri)
                .count()
        };

        let (user_uri, user_doc) = open_doc(&ws, &user);
        assert_eq!(refs_in_user(&documents, &ws, &user_uri), 0, "user.lua starts without a reference");

        documents.insert(user_uri.to_string(), user_doc);
        let edited = format!("{}\nlocal zz = UnusedGlobal()\n", std::fs::read_to_string(&user).unwrap());
        notify(&mut documents, &mut ws, "textDocument/didChange", lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier { uri: user_uri.clone(), version: 2 },
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent { range: None, range_length: None, text: edited.clone() }],
        });
        std::fs::write(&user, &edited).unwrap();
        notify(&mut documents, &mut ws, "textDocument/didSave", lsp_types::DidSaveTextDocumentParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: user_uri.clone() },
            text: None,
        });
        close_doc(&mut documents, &mut ws, &user_uri);
        let generation = ws.ws_generation;

        assert_eq!(refs_in_user(&documents, &ws, &user_uri), 1, "the saved reference is found on disk");
        assert_eq!(ws.ws_generation, generation, "found without a rebuild");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An on-disk change to a `.lua` file that isn't open, reported as a watched-file
    /// event, invalidates cached results; one to an open document (searched live)
    /// doesn't.
    #[test]
    fn xfile_reference_cache_drops_entries_on_unopened_lua_file_events() {
        let (tmp, defs, user) = xfile_fixture_dir("watched");
        let mut ws = build_ws_for_dir(&tmp);
        let (defs_uri, defs_doc) = open_doc(&ws, &defs);
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(defs_uri.to_string(), defs_doc);
        let change = |uri: lsp_types::Uri| lsp_types::DidChangeWatchedFilesParams {
            changes: vec![lsp_types::FileEvent { uri, typ: lsp_types::FileChangeType::CHANGED }],
        };

        find_references_across_workspace(&defs_uri, USED_GLOBAL_POS, false, false, &documents, &ws)
            .expect("target resolves");
        notify(&mut documents, &mut ws, "workspace/didChangeWatchedFiles", change(defs_uri.clone()));
        assert!(!ws.xfile_ref_cache.lock().unwrap().entries.is_empty(), "an open document's change keeps the cache");

        notify(&mut documents, &mut ws, "workspace/didChangeWatchedFiles", change(abs_path_to_uri(&user).unwrap()));
        assert!(ws.xfile_ref_cache.lock().unwrap().entries.is_empty(), "an unopened file's change clears it");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Config (`.wowluarc.json`), XML frame/template files, and `.toc` files all
    /// feed the directory scan (TOC via SavedVariables → allowed globals), so a
    /// change to any of them must trigger a full workspace rescan. Lua files
    /// refresh through the per-file incremental path and must be excluded.
    #[test]
    fn full_rescan_trigger_matches_config_xml_and_toc() {
        assert!(is_full_rescan_trigger("file:///addon/Frames.xml"));
        assert!(is_full_rescan_trigger("file:///addon/sub/UI.xml"));
        assert!(is_full_rescan_trigger("file:///addon/.wowluarc.json"));
        assert!(is_full_rescan_trigger("file:///addon/Addon.toc"));
        assert!(!is_full_rescan_trigger("file:///addon/Core.lua"));
        assert!(!is_full_rescan_trigger("file:///addon/notes.txt"));
    }

    /// The `**/*.xml` watcher is broad, so the handlers gate on whether the
    /// changed path actually participates in the scan: ignored paths are skipped,
    /// but library paths (whose types feed user code) and normal paths rebuild.
    /// Mirrors the scanner's `!is_ignored || is_library` inclusion rule.
    #[test]
    fn participation_filter_skips_ignored_but_keeps_library_and_normal() {
        let tmp = std::env::temp_dir().join(format!("wowlua_participation_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join(".wowluarc.json"),
            r#"{"ignore": ["vendor/"], "library": ["libs/"]}"#,
        ).unwrap();

        let mut configs = crate::config::ProjectConfigs::default();
        configs.try_load(&tmp);
        let mut ws = WorkspaceState::for_test(Some(tmp.clone()));
        ws.configs = Arc::new(configs);

        let uri_for = |rel: &str| abs_path_to_uri(&tmp.join(rel)).unwrap();

        // Normal frame XML participates.
        assert!(change_participates_in_scan(&uri_for("UI/Frames.xml"), &ws));
        // Library XML participates — its types flow into user code.
        assert!(change_participates_in_scan(&uri_for("libs/Lib.xml"), &ws));
        // XML under an ignored subtree does not participate → no rescan.
        assert!(!change_participates_in_scan(&uri_for("vendor/Junk.xml"), &ws));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Regression: editing an `.xml` file must refresh XML-bound names. XML
    /// frames/templates are discovered only by the directory scan, never by the
    /// per-file Lua incremental path, so previously a renamed/added/removed frame
    /// stayed stale until the editor was reloaded. `rescan_workspace_from_disk`
    /// (the engine driven for config, XML, and TOC changes) must re-read the XML
    /// from disk and rebuild the workspace globals.
    #[test]
    fn xml_edit_refreshes_workspace_globals_on_rescan() {
        let tmp = std::env::temp_dir().join(format!("wowlua_xml_rescan_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let xml = tmp.join("Frames.xml");

        // A non-virtual named frame creates a global of the same name.
        let xml_with = |frame_name: &str| format!(
            "<Ui xmlns=\"http://www.blizzard.com/wow/ui/\">\n    \
             <Frame name=\"{frame_name}\" parent=\"UIParent\"></Frame>\n</Ui>\n"
        );

        std::fs::write(&xml, xml_with("OldFrame")).unwrap();

        let mut ws = WorkspaceState::for_test(Some(tmp.clone()));
        let mut documents: HashMap<String, Document> = HashMap::default();

        rescan_workspace_from_disk(&mut documents, &mut ws);

        let global_names = |ws: &WorkspaceState| -> Vec<String> {
            ws.ws_file_globals.values().flatten().map(|g| g.name.clone()).collect()
        };

        let gen_after_first = ws.ws_generation;
        assert!(gen_after_first > 0, "rescan must bump ws_generation");
        assert!(
            global_names(&ws).iter().any(|n| n == "OldFrame"),
            "initial XML scan must register the frame global: {:?}",
            global_names(&ws),
        );

        // Edit the XML on disk (rename the frame) and rescan, as a save/watch
        // notification would. The new name must appear and the old one vanish.
        std::fs::write(&xml, xml_with("NewFrame")).unwrap();
        rescan_workspace_from_disk(&mut documents, &mut ws);

        assert!(
            ws.ws_generation > gen_after_first,
            "second rescan must bump ws_generation again",
        );
        let names = global_names(&ws);
        assert!(
            names.iter().any(|n| n == "NewFrame"),
            "edited XML must register the renamed global: {names:?}",
        );
        assert!(
            !names.iter().any(|n| n == "OldFrame"),
            "stale XML global must be gone after rescan: {names:?}",
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A `.toc` save rescans once, though editors report it twice (`didSave` and a
    /// watched-file change), and sends a push-only client the open documents'
    /// diagnostics under the new SavedVariables — it used to keep the pre-save
    /// `undefined-global` until the document itself changed.
    #[test]
    fn toc_save_rescans_once_and_pushes_open_document_diagnostics() {
        let tmp = std::env::temp_dir().join(format!("wowlua_toc_save_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let toc = tmp.join("Addon.toc");
        let user = tmp.join("user.lua");
        std::fs::write(&toc, "## Interface: 110002\n").unwrap();
        std::fs::write(&user, "return AddonDB\n").unwrap();

        let mut ws = build_ws_for_dir(&tmp);
        let (user_uri, user_doc) = open_doc(&ws, &user);
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(user_uri.to_string(), user_doc);
        let toc_uri = abs_path_to_uri(&toc).unwrap();
        let watched = lsp_types::DidChangeWatchedFilesParams {
            changes: vec![lsp_types::FileEvent { uri: toc_uri.clone(), typ: lsp_types::FileChangeType::CHANGED }],
        };

        std::fs::write(&toc, "## Interface: 110002\n## SavedVariables: AddonDB\n").unwrap();
        let sent = notify(&mut documents, &mut ws, "textDocument/didSave", lsp_types::DidSaveTextDocumentParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: toc_uri },
            text: None,
        });
        let published = published_diagnostics(&sent, &user_uri);
        assert_eq!(published.len(), 1, "the open document's diagnostics are pushed: {published:?}");
        assert!(published[0].iter().all(|d| !d.message.contains("AddonDB")), "AddonDB is a saved variable now: {published:?}");

        let generation = ws.ws_generation;
        notify(&mut documents, &mut ws, "workspace/didChangeWatchedFiles", watched.clone());
        assert_eq!(ws.ws_generation, generation, "the same save, reported again, doesn't rescan");

        std::fs::write(&toc, "## Interface: 110002\n").unwrap();
        let sent = notify(&mut documents, &mut ws, "workspace/didChangeWatchedFiles", watched);
        assert!(ws.ws_generation > generation, "a change on disk rescans");
        let published = published_diagnostics(&sent, &user_uri);
        assert!(
            published.last().is_some_and(|diags| diags.iter().any(|d| d.message == "undefined global 'AddonDB'")),
            "{published:?}",
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A TOC path completion carries a `textEdit` over the whole typed path (past
    /// the directive brackets), not just the word at the cursor, which a client
    /// would end at the separator and so repeat the directory.
    #[test]
    fn toc_path_completion_edits_the_typed_path() {
        let tmp = std::env::temp_dir().join(format!("wowlua_toc_path_completion_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("Libs")).unwrap();
        std::fs::write(tmp.join("Libs/Util.lua"), "").unwrap();
        let toc = tmp.join("Addon.toc");
        let text = "## Title: Addon\n[AllowLoad Game]Libs/Ut\n";
        std::fs::write(&toc, text).unwrap();

        let mut ws = build_ws_for_dir(&tmp);
        let uri = abs_path_to_uri(&toc).unwrap();
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(uri.to_string(), Document {
            text: text.to_string(), pending_text: None, analysis: None, tree: None,
            toc: Some(crate::toc::parse_toc(text)), plugin_diags: Vec::new(), dirty: false,
            ws_generation: ws.ws_generation, pending_line_delta: None,
            pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false,
        });

        let result = request_result(&mut documents, &mut ws, "textDocument/completion", serde_json::json!({
            "textDocument": { "uri": uri.to_string() },
            "position": { "line": 1, "character": 23 },
        }));
        let items = result["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0]["label"], "Libs/Util.lua");
        assert_eq!(items[0]["textEdit"], serde_json::json!({
            "range": { "start": { "line": 1, "character": 16 }, "end": { "line": 1, "character": 23 } },
            "newText": "Libs/Util.lua",
        }));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A rescan that makes an open document ignored clears what a push-only client
    /// was last sent for it (a pull client re-pulls and gets an empty report).
    #[test]
    fn rescan_clears_push_diagnostics_of_newly_ignored_document() {
        let tmp = std::env::temp_dir().join(format!("wowlua_rescan_ignore_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let config = tmp.join(".wowluarc.json");
        let user = tmp.join("user.lua");
        std::fs::write(&user, "return Undeclared\n").unwrap();

        let mut ws = build_ws_for_dir(&tmp);
        let (user_uri, user_doc) = open_doc(&ws, &user);
        let mut documents: HashMap<String, Document> = HashMap::default();
        documents.insert(user_uri.to_string(), user_doc);

        std::fs::write(&config, r#"{ "ignore": ["user.lua"] }"#).unwrap();
        let sent = notify(&mut documents, &mut ws, "workspace/didChangeWatchedFiles", lsp_types::DidChangeWatchedFilesParams {
            changes: vec![lsp_types::FileEvent { uri: abs_path_to_uri(&config).unwrap(), typ: lsp_types::FileChangeType::CREATED }],
        });
        assert!(documents[&user_uri.to_string()].analysis.is_none(), "user.lua is ignored now");
        assert_eq!(published_diagnostics(&sent, &user_uri), vec![Vec::new()], "its diagnostics are cleared");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An open document an `ignore` edit excludes follows its edits meanwhile, and
    /// an edit un-ignoring it brings back its analysis — of the text the editor
    /// shows — and its diagnostics, without closing and reopening it.
    #[test]
    fn rescan_brings_back_an_un_ignored_document() {
        let tmp = std::env::temp_dir().join(format!("wowlua_rescan_unignore_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let config = tmp.join(".wowluarc.json");
        let user = tmp.join("user.lua");
        std::fs::write(&config, r#"{ "ignore": ["user.lua"] }"#).unwrap();
        std::fs::write(&user, "return Undeclared\n").unwrap();
        let config_changed = |documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState| {
            notify(documents, ws, "workspace/didChangeWatchedFiles", lsp_types::DidChangeWatchedFilesParams {
                changes: vec![lsp_types::FileEvent { uri: abs_path_to_uri(&config).unwrap(), typ: lsp_types::FileChangeType::CHANGED }],
            })
        };

        let mut ws = build_ws_for_dir(&tmp);
        let mut documents: HashMap<String, Document> = HashMap::default();
        let user_uri = abs_path_to_uri(&user).unwrap();
        open_text(&mut documents, &mut ws, &user_uri, "return Undeclared\n");
        assert!(documents[&user_uri.to_string()].ignored);

        let edited = "USER_GLOBAL = 1\nreturn Undeclared, AlsoUndeclared\n";
        notify(&mut documents, &mut ws, "textDocument/didChange", lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier { uri: user_uri.clone(), version: 2 },
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                range: Some(lsp_types::Range::new(lsp_types::Position::new(0, 0), lsp_types::Position::new(0, 0))),
                range_length: None,
                text: "USER_GLOBAL = 1\n".to_string(),
            }],
        });
        notify(&mut documents, &mut ws, "textDocument/didChange", lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier { uri: user_uri.clone(), version: 3 },
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                range: Some(lsp_types::Range::new(lsp_types::Position::new(1, 17), lsp_types::Position::new(1, 17))),
                range_length: None,
                text: ", AlsoUndeclared".to_string(),
            }],
        });
        let doc = &documents[&user_uri.to_string()];
        assert!(doc.ignored && doc.analysis.is_none() && !doc.dirty, "still ignored, not analyzed");
        assert_eq!(doc.text, edited, "the edits applied");

        std::fs::write(&config, "{}").unwrap();
        let sent = config_changed(&mut documents, &mut ws);
        let doc = &documents[&user_uri.to_string()];
        assert!(!doc.ignored && doc.analysis.is_some(), "analyzed again");
        assert_eq!(doc.text, edited, "the text the editor shows");
        let published = published_diagnostics(&sent, &user_uri);
        let messages: Vec<&str> = published.last().unwrap().iter().map(|d| d.message.as_str()).collect();
        assert!(messages.contains(&"undefined global 'AlsoUndeclared'"), "the edited text's diagnostics: {messages:?}");
        assert!(
            ws.ws_file_globals[&user].iter().any(|global| global.name == "USER_GLOBAL"),
            "other files see the buffer, not the file on disk",
        );

        // Ignored again: dropped from the index, its diagnostics cleared.
        std::fs::write(&config, r#"{ "ignore": ["user.lua"] }"#).unwrap();
        let sent = config_changed(&mut documents, &mut ws);
        assert!(documents[&user_uri.to_string()].ignored);
        assert!(!ws.ws_file_globals.contains_key(&user));
        assert_eq!(published_diagnostics(&sent, &user_uri), vec![Vec::new()]);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An ignored document an edit couldn't be applied to stays lost until the
    /// editor opens it again: a rescan that un-ignores it doesn't analyze the text
    /// the server last knew, which isn't what the editor shows.
    #[test]
    fn rescan_leaves_an_ignored_document_that_lost_track_of_its_edits() {
        let tmp = std::env::temp_dir().join(format!("wowlua_rescan_ignored_lost_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let config = tmp.join(".wowluarc.json");
        let user = tmp.join("user.lua");
        std::fs::write(&config, r#"{ "ignore": ["user.lua"] }"#).unwrap();
        std::fs::write(&user, "return 1\n").unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let mut documents: HashMap<String, Document> = HashMap::default();
        let user_uri = abs_path_to_uri(&user).unwrap();
        open_text(&mut documents, &mut ws, &user_uri, "return 1\n");
        notify(&mut documents, &mut ws, "textDocument/didChange", lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier { uri: user_uri.clone(), version: 2 },
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                range: None, range_length: None, text: "--@panic:edit".to_string(),
            }],
        });
        assert_eq!(documents[&user_uri.to_string()].failure, Some(Failure::Edit));

        std::fs::write(&config, "{}").unwrap();
        disk_changed(&mut documents, &mut ws, &abs_path_to_uri(&config).unwrap());
        let doc = &documents[&user_uri.to_string()];
        assert_eq!(doc.failure, Some(Failure::Edit), "still lost");
        assert!(doc.analysis.is_none() && !doc.follows_lua_edits());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A folder the server's own watcher reports gone (`file_watcher.rs`), whose
    /// files it can't name, rescans the workspace when the scan read anything
    /// under it; one it didn't changes nothing.
    #[test]
    fn a_folder_gone_from_disk_rescans_the_workspace() {
        let tmp = std::env::temp_dir().join(format!("wowlua_folder_gone_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("Module")).unwrap();
        std::fs::create_dir_all(tmp.join("notes")).unwrap();
        std::fs::write(tmp.join("Module/module.lua"), "MODULE_GLOBAL = 1\n").unwrap();
        let mut ws = build_ws_for_dir(&tmp);
        let mut documents: HashMap<String, Document> = HashMap::default();
        let gone = |documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState, path: &Path| {
            notify(documents, ws, "workspace/didChangeWatchedFiles", lsp_types::DidChangeWatchedFilesParams {
                changes: vec![lsp_types::FileEvent { uri: abs_path_to_uri(path).unwrap(), typ: lsp_types::FileChangeType::DELETED }],
            });
        };

        std::fs::remove_dir_all(tmp.join("notes")).unwrap();
        let generation = ws.ws_generation;
        gone(&mut documents, &mut ws, &tmp.join("notes"));
        assert_eq!(ws.ws_generation, generation, "nothing under it was scanned");

        std::fs::rename(tmp.join("Module"), tmp.join("Elsewhere")).unwrap();
        gone(&mut documents, &mut ws, &tmp.join("Module"));
        assert!(!ws.ws_file_globals.contains_key(&tmp.join("Module/module.lua")));
        assert!(ws.ws_file_globals.contains_key(&tmp.join("Elsewhere/module.lua")));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A folder added to the open workspace is scanned, so its globals stop being
    /// undefined elsewhere; a folder nested in a scanned one changes nothing; and
    /// removing a folder drops its files, but not those of a folder nested in it
    /// that is a workspace folder too.
    #[test]
    fn workspace_folders_added_later_are_scanned_and_removed_ones_dropped() {
        let tmp = std::env::temp_dir().join(format!("wowlua_ws_folders_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (a, b, inner) = (tmp.join("A"), tmp.join("B"), tmp.join("B/Inner"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(a.join("user.lua"), "return B_GLOBAL, INNER_GLOBAL\n").unwrap();
        std::fs::write(b.join("b.lua"), "B_GLOBAL = 1\n").unwrap();
        std::fs::write(inner.join("inner.lua"), "INNER_GLOBAL = 1\n").unwrap();
        let folder = |path: &Path| lsp_types::WorkspaceFolder { uri: abs_path_to_uri(path).unwrap(), name: String::new() };
        let change = |documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState, added: &[&Path], removed: &[&Path]| {
            notify(documents, ws, "workspace/didChangeWorkspaceFolders", lsp_types::DidChangeWorkspaceFoldersParams {
                event: lsp_types::WorkspaceFoldersChangeEvent {
                    added: added.iter().map(|p| folder(p)).collect(),
                    removed: removed.iter().map(|p| folder(p)).collect(),
                },
            })
        };
        let undefined = |sent: &[lsp_server::Notification], uri: &lsp_types::Uri| -> Vec<String> {
            published_diagnostics(sent, uri).last().unwrap().iter()
                .filter(|d| d.message.starts_with("undefined global"))
                .map(|d| d.message.clone())
                .collect()
        };

        let mut ws = build_ws_for_dir(&a);
        let mut documents: HashMap<String, Document> = HashMap::default();
        let user_uri = abs_path_to_uri(&a.join("user.lua")).unwrap();
        open_text(&mut documents, &mut ws, &user_uri, "return B_GLOBAL, INNER_GLOBAL\n");

        let sent = change(&mut documents, &mut ws, &[&b], &[]);
        assert_eq!(ws.roots, vec![a.clone(), b.clone()]);
        assert!(ws.ws_file_globals.contains_key(&b.join("b.lua")) && ws.ws_file_globals.contains_key(&inner.join("inner.lua")));
        assert!(undefined(&sent, &user_uri).is_empty(), "{:?}", undefined(&sent, &user_uri));

        let generation = ws.ws_generation;
        let sent = change(&mut documents, &mut ws, &[&inner], &[]);
        assert!(sent.is_empty() && ws.ws_generation == generation, "a nested folder is already scanned");
        assert_eq!(ws.roots, vec![a.clone(), b.clone()]);

        // What a pull client was told about B's closed file, cleared once B is gone.
        warm_workspace(&mut ws, None);
        let b_uri = abs_path_to_uri(&b.join("b.lua")).unwrap();
        let reported = |documents: &HashMap<String, Document>, ws: &mut WorkspaceState| -> Vec<(lsp_types::Uri, usize)> {
            let report = handle_workspace_diagnostic(documents, ws, &HashMap::default());
            report.items.into_iter()
                .filter_map(|item| match item {
                    WorkspaceDocumentDiagnosticReport::Full(full) => Some((full.uri, full.full_document_diagnostic_report.items.len())),
                    _ => None,
                })
                .collect()
        };
        assert!(reported(&documents, &mut ws).iter().any(|(uri, _)| *uri == b_uri), "B's file is reported");

        let sent = change(&mut documents, &mut ws, &[], &[&b]);
        assert_eq!(ws.roots, vec![a.clone(), inner.clone()]);
        warm_workspace(&mut ws, None);
        assert!(reported(&documents, &mut ws).contains(&(b_uri.clone(), 0)), "an empty report clears B's file");
        assert!(!reported(&documents, &mut ws).iter().any(|(uri, _)| *uri == b_uri), "once");
        assert!(!ws.ws_file_globals.contains_key(&b.join("b.lua")));
        assert!(ws.ws_file_globals.contains_key(&inner.join("inner.lua")));
        assert_eq!(undefined(&sent, &user_uri), vec!["undefined global 'B_GLOBAL'".to_string()]);

        change(&mut documents, &mut ws, &[], &[&a, &inner]);
        assert!(ws.roots.is_empty() && ws.root.is_none());
        assert!(ws.ws_file_globals.is_empty(), "no folder left to scan");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The stdin pump (`buffered_input_connection`) must keep draining its upstream
    /// receiver even while nothing reads the buffered side — otherwise a producer on
    /// a zero-capacity rendezvous channel (which is what `Connection::stdio()` uses
    /// to hand off each message) blocks after the first send. That backpressure is
    /// what froze IntelliJ during the initial workspace scan when the pump was
    /// installed *after* the scan instead of right after the handshake. This guards
    /// the non-blocking-drain contract the fix relies on.
    #[test]
    fn buffered_input_pump_drains_rendezvous_without_backpressure() {
        use std::time::Duration;

        // bounded(0) mirrors the stdio reader's rendezvous handoff: each send blocks
        // until someone recv()s. The `sender` half is unused by the pump input path.
        let (real_tx, real_rx) = crossbeam_channel::bounded::<Message>(0);
        let (dummy_tx, _dummy_rx) = crossbeam_channel::unbounded::<Message>();
        let buffered = buffered_input_connection(Connection { sender: dummy_tx, receiver: real_rx });

        // Send several messages WITHOUT reading the buffered receiver. If the pump is
        // draining, every send completes promptly; if it stalls, send_timeout reports
        // the regression instead of hanging the test forever.
        for i in 0..5 {
            let msg = Message::Notification(Notification {
                method: "test/ping".to_string(),
                params: serde_json::json!({ "i": i }),
            });
            real_tx
                .send_timeout(msg, Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("pump stopped draining input at message {i}"));
        }
        drop(real_tx);

        // All five must now be buffered and readable in order.
        let mut got = Vec::new();
        while let Ok(Message::Notification(n)) = buffered.receiver.recv_timeout(Duration::from_secs(5)) {
            got.push(n.params["i"].as_i64().unwrap());
        }
        assert_eq!(got, vec![0, 1, 2, 3, 4], "pump must forward every message in order");
    }
}
