use super::*;

/// Build LSP diagnostics for a single file given its analysis results.
/// Returns an empty vec for `@meta` files (declaration-only stubs).
pub(super) fn build_file_diagnostics(
    uri: &lsp_types::Uri,
    tree: &SyntaxTree,
    analysis: &AnalysisResult,
    text: &str,
    plugin_diags: &[diagnostics::PluginDiag],
    ws: &WorkspaceState,
) -> Vec<lsp_types::Diagnostic> {
    // Defense-in-depth: callers should already filter stub files, but guard
    // here too so any future call site inherits the suppression.
    if is_stub_path(uri) {
        return Vec::new();
    }
    let root = crate::syntax::SyntaxNode::new_root(tree);
    let suppressions = scan_diagnostic_directives(root);
    build_file_diagnostics_with(uri, tree, analysis, text, plugin_diags, &ws.configs, &suppressions)
}

/// Like `build_file_diagnostics` but accepts pre-computed suppressions.
/// Used when the suppression source differs from the analysis tree (e.g.
/// pending text contains a newly-added `@diagnostic` directive).
pub(super) fn build_file_diagnostics_with(
    uri: &lsp_types::Uri,
    tree: &SyntaxTree,
    analysis: &AnalysisResult,
    text: &str,
    plugin_diags: &[diagnostics::PluginDiag],
    configs: &crate::config::ProjectConfigs,
    suppressions: &[DiagnosticSuppression],
) -> Vec<lsp_types::Diagnostic> {
    // `@meta` files are NOT short-circuited here: `run_diagnostics` (via
    // `run_all`) already restricts them to annotation type-integrity checks
    // (undefined type/class references), which are meaningful even in a
    // declaration-only stub. Library files stay fully suppressed — that code
    // is external and not the user's to fix.
    let file_path = uri_to_abs_path(uri).unwrap_or_default();
    if configs.is_library(&file_path) {
        return Vec::new();
    }
    // A diagnostic pass that panics costs the file its diagnostics, which callers
    // cache like any others, so it isn't retried until the file is analyzed again.
    let path = (!file_path.as_os_str().is_empty()).then_some(file_path.as_path());
    contain(path, Task::Diagnostics, || {
        let diags = analysis.run_diagnostics(tree);
        let disabled = configs.disabled_diagnostics_for(&file_path);
        let severity = configs.severity_overrides_for(&file_path);
        diagnostics::build_lsp_diagnostics(uri, text, &tree.errors, &diags, plugin_diags, suppressions, &disabled, &severity)
    }).unwrap_or_default()
}

/// Adjust cached diagnostic positions for a pending edit that hasn't been
/// re-analyzed yet. Drops diagnostics inside the edit zone (where positions
/// are unreliable) and shifts diagnostics below the zone by the net line delta.
///
/// Note: when multiple incremental edits are batched in a single `didChange`,
/// later edits' line coordinates are in the post-edit space of earlier edits,
/// not the original analysis coordinates. The edit zone (min_l..=max_l) is
/// therefore an approximation — it may be slightly too narrow or too wide
/// for multi-edit batches. Phase 4 re-publishes correct diagnostics, so this
/// only affects the brief interim display.
///
/// Parse errors (code: None) are dropped first — they can appear on lines far
/// from the actual mistake and can't be reliably line-shifted.
pub(super) fn shift_diagnostics_for_pending_edit(
    items: &mut Vec<lsp_types::Diagnostic>,
    min_l: u32,
    max_l: u32,
    delta: i32,
) {
    items.retain(|d| d.code.is_some());
    items.retain_mut(|d| {
        let sl = d.range.start.line;
        let el = d.range.end.line;
        // Drop diagnostics inside the edit zone — the single-delta model
        // can't determine their correct position when edits span multiple
        // lines. Phase 4 will re-publish correct ones.
        if sl >= min_l && sl <= max_l {
            return false;
        }
        if el >= min_l && el <= max_l {
            return false;
        }
        if delta != 0 {
            if sl > max_l {
                let new_start = sl as i64 + delta as i64;
                let new_end = el as i64 + delta as i64;
                if new_start < 0 || new_end < 0 {
                    return false;
                }
                d.range.start.line = new_start as u32;
                d.range.end.line = new_end as u32;
            }
            // Multi-line diagnostic spanning the edit zone: starts before
            // it, ends after it.
            if sl < min_l && el > max_l {
                let new_end = el as i64 + delta as i64;
                if new_end < 0 { return false; }
                d.range.end.line = new_end as u32;
            }
        }
        true
    });
}

/// Append cross-file diagnostics from `cached_crossfile_diagnostics` into a
/// per-file diagnostic list. This cache stores ONLY diagnostics from the
/// cross-file unused-function check (`crossfile.rs`), separate from the
/// per-file `unused-function` items emitted by `UnusedLocal::run`.
///
/// When `suppressions` is provided, each cached diagnostic is filtered against
/// the current document's `---@diagnostic disable/enable` directives. This is
/// required for open documents because the cache is converted against the text
/// the document's latest scan read; suppressions typed since would otherwise be
/// ignored until the next scan.
pub(super) fn append_crossfile_diagnostics(
    items: &mut Vec<lsp_types::Diagnostic>,
    uri_str: &str,
    ws: &WorkspaceState,
    suppressions: Option<&[DiagnosticSuppression]>,
) {
    let Some(ws_diags) = ws.cached_crossfile_diagnostics.get(uri_str) else { return };
    let Some(supps) = suppressions else {
        items.extend_from_slice(ws_diags);
        return;
    };
    for d in ws_diags {
        // The cache only emits String-coded items today (`unused-function`),
        // but pass through anything else unsuppressed so an unexpected shape
        // surfaces in the editor rather than getting silently dropped.
        let Some(lsp_types::NumberOrString::String(code_str)) = &d.code else {
            items.push(d.clone());
            continue;
        };
        if crate::lsp::diagnostics::is_suppressed(code_str, d.range.start.line, supps) {
            continue;
        }
        items.push(d.clone());
    }
}

/// Send `items` as `uri`'s diagnostics (`textDocument/publishDiagnostics`).
pub(super) fn publish_diagnostics(connection: &Connection, uri: &lsp_types::Uri, items: Vec<lsp_types::Diagnostic>) {
    let params = lsp_types::PublishDiagnosticsParams { uri: uri.clone(), diagnostics: items, version: None };
    let _ = connection.sender.send(Message::Notification(Notification::new(
        "textDocument/publishDiagnostics".to_string(),
        params,
    )));
}

/// Build diagnostics, cache them on the document, and send a
/// `textDocument/publishDiagnostics` notification. Called after Phase 4
/// for all clients (push-only and pull-model) to ensure in-buffer
/// diagnostics update promptly.
pub(super) fn push_fresh_diagnostics(
    connection: &Connection,
    uri: &lsp_types::Uri,
    doc: &mut Document,
    ws: &WorkspaceState,
) {
    let (Some(tree), Some(analysis)) = (&doc.tree, &doc.analysis) else {
        // A panic cost the document its analysis: clear what was shown from before.
        if doc.failure.is_some() {
            doc.cached_diagnostics = Some(Vec::new());
            publish_diagnostics(connection, uri, Vec::new());
        }
        return;
    };
    // Files under `stubs/` never produce diagnostics. Clear cached diagnostics
    // and publish an empty list so push-only clients don't retain stale
    // diagnostics from a previous analysis. `@meta` files are NOT short-circuited
    // here — they still surface annotation type-integrity diagnostics via the
    // normal `build_file_diagnostics_with` path below (which restricts them to
    // that subset). The `is_stub_path` check mirrors the defense-in-depth guard
    // that `build_file_diagnostics` applies — we bypass that wrapper below to
    // share a single suppression scan with `append_crossfile_diagnostics`.
    if is_stub_path(uri) {
        doc.cached_diagnostics = Some(Vec::new());
        let params = lsp_types::PublishDiagnosticsParams {
            uri: uri.clone(),
            diagnostics: Vec::new(),
            version: None,
        };
        let _ = connection.sender.send(Message::Notification(Notification::new(
            "textDocument/publishDiagnostics".to_string(),
            params,
        )));
        return;
    }
    // Scan suppressions once and reuse for both per-file and cross-file
    // filtering — `build_file_diagnostics` would otherwise scan the same tree
    // a second time internally. We also pass these to `append_crossfile_diagnostics`
    // so the workspace warm's cached cross-file items honor `@diagnostic`
    // directives the user added since the warm last ran.
    let root = crate::syntax::SyntaxNode::new_root(tree);
    let suppressions = scan_diagnostic_directives(root);
    // Cache per-file diagnostics only (without cross-file items). Cross-file
    // diagnostics are appended on read from `cached_crossfile_diagnostics` to
    // avoid duplication when `handle_document_diagnostic` later reads the cache.
    let per_file = build_file_diagnostics_with(
        uri, tree, analysis, &doc.text, &doc.plugin_diags, &ws.configs, &suppressions,
    );
    doc.cached_diagnostics = Some(per_file.clone());
    let mut items = per_file;
    let uri_str = uri.to_string();
    // Cross-file items are exclusively `unused-function` (a runtime/behavior
    // diagnostic), so they stay suppressed in `@meta` files — which surface only
    // annotation type-integrity diagnostics. The per-file build above already
    // restricts meta files to that subset; this keeps the cross-file append
    // consistent with that contract.
    if !analysis.is_meta() {
        append_crossfile_diagnostics(&mut items, &uri_str, ws, Some(&suppressions));
    }
    let params = lsp_types::PublishDiagnosticsParams {
        uri: uri.clone(),
        diagnostics: items,
        version: None,
    };
    let _ = connection.sender.send(Message::Notification(Notification::new(
        "textDocument/publishDiagnostics".to_string(),
        params,
    )));
}

pub(super) fn handle_document_diagnostic(
    uri: &lsp_types::Uri,
    documents: &mut HashMap<String, Document>,
    ws: &WorkspaceState,
) -> DocumentDiagnosticReportResult {
    // Stub files should never produce diagnostics in the Problems panel.
    // `@meta` files are not excluded here — they still report annotation
    // type-integrity diagnostics through the normal path below (restricted to
    // that subset by `run_all`).
    let uri_str = uri.to_string();
    if is_stub_path(uri) {
        return DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(
            RelatedFullDocumentDiagnosticReport {
                related_documents: None,
                full_document_diagnostic_report: FullDocumentDiagnosticReport {
                    result_id: None,
                    items: Vec::new(),
                },
            },
        ));
    }
    // Consume pending_text for TOC documents before running diagnostics,
    // so positions match the editor's current text.
    if let Some(doc) = documents.get_mut(&uri_str)
        && doc.toc.is_some()
        && let Some(new_text) = doc.pending_text.take()
    {
        let toc = crate::toc::parse_toc(&new_text);
        doc.text = new_text;
        doc.toc = Some(toc);
        doc.dirty = false;
    }
    // Suppressions from the open document's current text, used below to filter
    // cross-file diagnostics against any `@diagnostic disable/enable` directives
    // the user may have added since the workspace warm last ran.
    let mut open_suppressions: Option<Vec<DiagnosticSuppression>> = None;
    // Cross-file items (unused-function) stay suppressed in `@meta` files; track
    // whether the diagnostics we're building came from a meta source so the
    // append below can honor that.
    let mut source_is_meta = false;
    let mut failed = false;
    let mut items = if let Some(doc) = documents.get_mut(&uri_str) {
        // TOC document: run TOC-specific diagnostics.
        if let Some(toc) = &doc.toc {
            let toc_dir = uri_to_abs_path(uri)
                .and_then(|p| p.parent().map(|pp| pp.to_path_buf()))
                .unwrap_or_default();
            let toc_diags = crate::toc::diagnostics::run_diagnostics(toc, &toc_dir);
            convert_toc_diagnostics(toc_diags, &doc.text)
        }
        // Open document: use cached per-file diagnostics when available to
        // avoid rerunning all ~40 diagnostic passes on every pull request.
        // The cache stores per-file items only (no cross-file); cross-file
        // items are appended below after line-shifting.
        // A panic cost the document its analysis, and with it its diagnostics,
        // cross-file ones included.
        else if doc.failure.is_some() {
            failed = true;
            Vec::new()
        }
        else if let (Some(tree), Some(analysis)) = (&doc.tree, &doc.analysis) {
            source_is_meta = analysis.is_meta();
            // Scan suppressions once and reuse for both the (uncached) per-file
            // build and the cross-file append below — without this, an uncached
            // request would walk the tree twice.
            let root = crate::syntax::SyntaxNode::new_root(tree);
            let suppressions = scan_diagnostic_directives(root);
            let mut items = if let Some(ref cached) = doc.cached_diagnostics {
                cached.clone()
            } else {
                let fresh = build_file_diagnostics_with(
                    uri, tree, analysis, &doc.text, &doc.plugin_diags, &ws.configs, &suppressions,
                );
                doc.cached_diagnostics = Some(fresh.clone());
                fresh
            };
            if let Some((min_l, max_l, delta)) = doc.pending_line_delta {
                // Text has changed but analysis hasn't run yet (Phase 4
                // debounce pending).  Shift diagnostic positions by the net
                // line delta so they stay roughly aligned with the new text.
                shift_diagnostics_for_pending_edit(&mut items, min_l, max_l, delta);
            }
            open_suppressions = Some(suppressions);
            items
        } else {
            // Document opened but analysis hasn't landed yet (e.g. first parse
            // pending). Parse `doc.text` on the fly so a freshly-typed
            // `@diagnostic disable` directive still filters cross-file items
            // during the brief interim before analysis catches up.
            let tree = parse_lua(&doc.text);
            let root = crate::syntax::SyntaxNode::new_root(&tree);
            open_suppressions = Some(scan_diagnostic_directives(root));
            Vec::new()
        }
    } else if let Some(path) = uri_to_abs_path(uri) {
        // Not open: read from disk, parse, and analyze on demand.
        if is_toc_extension(&path) {
            // TOC file not currently open — parse as TOC and run TOC diagnostics.
            match crate::syntax::read_source_file(&path) {
                Ok(text) => {
                    let toc = crate::toc::parse_toc(&text);
                    let toc_dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    let toc_diags = crate::toc::diagnostics::run_diagnostics(&toc, &toc_dir);
                    convert_toc_diagnostics(toc_diags, &text)
                }
                Err(_) => Vec::new(),
            }
        } else {
            match crate::syntax::read_source_file(&path) {
                Ok(text) => {
                    if crate::has_shebang(&text) {
                        Vec::new()
                    } else {
                        let tree = parse_lua(&text);
                        let mut analysis = analyze_lua_parsed(uri, &ws.pre_globals, &ws.configs, &tree);
                        analysis.plugin_diag_codes = ws.plugin_codes();
                        source_is_meta = analysis.is_meta();
                        build_file_diagnostics(uri, &tree, &analysis, &text, &[], ws)
                    }
                }
                Err(_) => Vec::new(),
            }
        }
    } else {
        Vec::new()
    };

    // Append cross-file diagnostics (e.g. unused-function from the workspace
    // warm). These come from a separate cache that contains ONLY cross-file
    // items, so no duplication with per-file unused-function diagnostics.
    // Appended after line-shifting so both per-file and cross-file items
    // have consistent positions during pending edits. `@meta` files surface
    // only annotation type-integrity diagnostics, so the runtime cross-file
    // items (unused-function) stay suppressed there.
    if !source_is_meta && !failed {
        append_crossfile_diagnostics(&mut items, &uri_str, ws, open_suppressions.as_deref());
    }

    DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(
        RelatedFullDocumentDiagnosticReport {
            related_documents: None,
            full_document_diagnostic_report: FullDocumentDiagnosticReport {
                result_id: None,
                items,
            },
        },
    ))
}

/// A `workspace/diagnostic` request the server holds open until it has
/// something new to report (LSP 3.17's long poll). A client pulls again soon
/// after each answer — LSP4IJ a second later, VS Code two — so answering every
/// pull at once had the editor re-apply every closed file's diagnostics around
/// the clock while nothing changed, the IDE's CPU climbing with the workspace.
pub(super) struct HeldPull {
    id: RequestId,
    /// The `resultId` of each closed file's report the client holds.
    previous: HashMap<String, String>,
}

/// Answer a `workspace/diagnostic` request with the closed files whose
/// diagnostics differ from the ones the client holds, or hold it until some do
/// ([`answer_held_pull`]).
pub(super) fn pull_workspace_diagnostics(
    connection: &Connection,
    documents: &HashMap<String, Document>,
    ws: &mut WorkspaceState,
    id: RequestId,
    params: lsp_types::WorkspaceDiagnosticParams,
) {
    // A client has one pull in flight: a new one replaces any it gave up on.
    if let Some(held) = ws.held_workspace_pull.take() {
        reply_cancelled(connection, held.id);
    }
    let previous = params.previous_result_ids.into_iter()
        .map(|previous| (previous.uri.to_string(), previous.value))
        .collect();
    ws.held_workspace_pull = Some(HeldPull { id, previous });
    answer_held_pull(connection, documents, ws);
}

/// Answer the held `workspace/diagnostic` request if a closed file's
/// diagnostics now differ from the ones its client holds. Called wherever they
/// can change: a warm landing, a cross-file conversion, a file closing.
pub(super) fn answer_held_pull(connection: &Connection, documents: &HashMap<String, Document>, ws: &mut WorkspaceState) {
    let Some(held) = ws.held_workspace_pull.take() else { return };
    let task = Task::Other("answering a workspace diagnostic pull".to_string());
    match contain(None, task, || handle_workspace_diagnostic(documents, ws, &held.previous)) {
        Some(report) if report.items.is_empty() => ws.held_workspace_pull = Some(held),
        Some(report) => send_response(connection, held.id, &WorkspaceDiagnosticReportResult::Report(report)),
        None => {
            let code = lsp_server::ErrorCode::RequestFailed as i32;
            let message = "wowlua_ls hit an internal error answering workspace/diagnostic; see the language server's log";
            let _ = connection.sender.send(Message::Response(Response::new_err(held.id, code, message.to_string())));
        }
    }
}

/// The client cancelled request `id` (`$/cancelRequest`): if it is the held
/// pull, answer it as cancelled. Every other request was answered already.
pub(super) fn cancel_held_pull(connection: &Connection, ws: &mut WorkspaceState, id: &RequestId) {
    if ws.held_workspace_pull.as_ref().is_some_and(|held| held.id == *id)
        && let Some(held) = ws.held_workspace_pull.take()
    {
        reply_cancelled(connection, held.id);
    }
}

fn reply_cancelled(connection: &Connection, id: RequestId) {
    let code = lsp_server::ErrorCode::RequestCanceled as i32;
    let _ = connection.sender.send(Message::Response(Response::new_err(id, code, "cancelled".to_string())));
}

/// A closed file's report's `resultId`: a hash of the diagnostics it carries,
/// so the client is sent them again only once they differ from the ones it holds.
fn report_result_id(items: &[lsp_types::Diagnostic]) -> String {
    use std::hash::{Hash, Hasher};
    // Fixed keys: the same diagnostics hash the same in every process.
    let mut hasher = std::hash::DefaultHasher::new();
    serde_json::to_vec(items).unwrap_or_default().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The `workspace/diagnostic` report for a client holding `previous` (each
/// closed file's `resultId`, by URI): the closed files whose diagnostics differ
/// from those, and an empty report for each file it may hold diagnostics for
/// that has left the workspace.
/// Open documents are served exclusively by `handle_document_diagnostic`
/// (via `textDocument/diagnostic`) to avoid duplicate diagnostics — editors
/// display workspace and document diagnostic results as separate entries.
///
/// Unopened files use a cache keyed by `ws_generation` to avoid re-analyzing
/// hundreds of files on every request (which blocks the server and causes
/// "Loading..." delays on hover).
///
pub(super) fn handle_workspace_diagnostic(
    documents: &HashMap<String, Document>,
    ws: &mut WorkspaceState,
    previous: &HashMap<String, String>,
) -> WorkspaceDiagnosticReport {
    let mut items: Vec<WorkspaceDocumentDiagnosticReport> = Vec::new();

    // Skip open documents — they are served by textDocument/diagnostic.
    // Including them here would cause duplicate diagnostics because editors
    // pull from both workspace/diagnostic and textDocument/diagnostic and
    // display both sets independently.
    let open_uri_strs: HashSet<&str> = documents.keys().map(|s| s.as_str()).collect();
    // Never recompute synchronously — a full workspace re-analysis blocks
    // the main loop for 10+ seconds on large projects. Instead, serve the
    // stale (or empty) cache and set `pending_lazy_warm` so the main loop
    // spawns a background warm. When the warm finishes, a diagnostic refresh
    // notifies the editor to re-pull.
    if !ws.warm_in_flight {
        let cache_stale = match ws.cached_ws_diagnostics {
            Some((cached_gen, _)) => cached_gen != ws.ws_generation,
            None => true,
        };
        if cache_stale {
            log::debug!("Deferring workspace diagnostic warm to background (cache stale)");
            ws.pending_lazy_warm = true;
        }
    }

    // Each closed file's per-file diagnostics, then its cross-file ones, which
    // are kept apart (and can exist for a file with no per-file entry).
    let per_file = ws.cached_ws_diagnostics.as_ref().map_or(&[][..], |(_, cached)| cached.as_slice());
    let per_file_uris: HashSet<&str> = per_file.iter().map(|(uri_str, _)| uri_str.as_str()).collect();
    let crossfile_only = ws.cached_crossfile_diagnostics.iter()
        .filter(|(uri_str, _)| !per_file_uris.contains(uri_str.as_str()))
        .map(|(uri_str, _)| (uri_str, &[][..]));
    let files = per_file.iter().map(|(uri_str, diags)| (uri_str, diags.as_slice())).chain(crossfile_only);
    // A file's report, unless the client holds the same diagnostics already
    // and shows them.
    let resend = &ws.workspace_resend;
    let mut report = |uri_str: &str, diagnostics: Vec<lsp_types::Diagnostic>| {
        let result_id = report_result_id(&diagnostics);
        if previous.get(uri_str) == Some(&result_id) && !resend.contains(uri_str) {
            return;
        }
        let Ok(uri) = lsp_types::Uri::from_str(uri_str) else { return };
        items.push(WorkspaceDocumentDiagnosticReport::Full(WorkspaceFullDocumentDiagnosticReport {
            uri,
            version: None,
            full_document_diagnostic_report: FullDocumentDiagnosticReport { result_id: Some(result_id), items: diagnostics },
        }));
    };
    let mut reported: HashSet<String> = HashSet::default();
    for (uri_str, diag_items) in files {
        // Skip files that are currently open — they are served by
        // textDocument/diagnostic instead.
        if open_uri_strs.contains(uri_str.as_str()) || lsp_types::Uri::from_str(uri_str).is_err() {
            continue;
        }
        let mut diag_items = diag_items.to_vec();
        append_crossfile_diagnostics(&mut diag_items, uri_str, ws, None);
        report(uri_str, diag_items);
        reported.insert(uri_str.clone());
    }
    // Clear what the client may hold for closed files no longer in the
    // workspace: those it was told about, and those it says it holds — once a
    // warm has said which files the workspace has.
    let claimed = previous.keys().filter(|_| ws.cached_ws_diagnostics.is_some());
    let left: HashSet<&String> = ws.workspace_reported.iter().chain(claimed)
        .filter(|uri_str| !reported.contains(*uri_str) && !open_uri_strs.contains(uri_str.as_str()))
        .collect();
    for uri_str in left {
        report(uri_str, Vec::new());
    }
    ws.workspace_reported = reported;
    // Each was reported, or isn't a closed file of the workspace.
    ws.workspace_resend.clear();

    WorkspaceDiagnosticReport { items }
}
