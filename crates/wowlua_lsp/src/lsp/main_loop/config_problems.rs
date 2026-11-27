//! Telling the user what's wrong with the workspace's `.wowluarc.json` files
//! (`config::ConfigReport`): diagnostics on each file, pushed to every client
//! (no client pulls diagnostics for a JSON file from us), and a message when one
//! fails to load, saying what is used instead. Run after every config load: at
//! startup and after each rescan.

use super::*;
use crate::config::ConfigReport;

/// What the client was last told about the config files.
#[derive(Default)]
pub(super) struct ConfigNotices {
    /// The config files last sent diagnostics, which must be cleared once they
    /// have none (fixed, deleted, or out of the workspace).
    published: HashSet<PathBuf>,
    /// The load failure each config file was last reported for, so a rescan
    /// that finds the same one doesn't show it again.
    shown: HashMap<PathBuf, String>,
}

/// Publish each config file's diagnostics, clear those of files that have none
/// now, and show a message for each config that newly fails to load.
pub(super) fn report_config_problems(connection: &Connection, ws: &mut WorkspaceState) {
    let plugin_codes = ws.plugin_codes();
    let mut published: HashSet<PathBuf> = HashSet::default();
    let mut shown: HashMap<PathBuf, String> = HashMap::default();
    for report in ws.configs.reports() {
        let Some(uri) = abs_path_to_uri(&report.path) else { continue };
        let diagnostics = config_diagnostics(report, &plugin_codes, &ws.roots);
        if !diagnostics.is_empty() {
            published.insert(report.path.clone());
            publish_diagnostics(connection, &uri, diagnostics);
        } else if ws.config_notices.published.contains(&report.path) {
            publish_diagnostics(connection, &uri, Vec::new());
        }
        if let Some(message) = failure_message(report, &ws.roots) {
            if ws.config_notices.shown.get(&report.path) != Some(&message) {
                let params = lsp_types::ShowMessageParams { typ: lsp_types::MessageType::ERROR, message: message.clone() };
                let _ = connection.sender.send(Message::Notification(Notification::new(
                    "window/showMessage".to_string(),
                    params,
                )));
            }
            shown.insert(report.path.clone(), message);
        }
    }
    // Config files no longer loaded: deleted, or in a folder that left the workspace.
    for path in &ws.config_notices.published {
        if !ws.configs.reports().iter().any(|report| report.path == *path)
            && let Some(uri) = abs_path_to_uri(path)
        {
            publish_diagnostics(connection, &uri, Vec::new());
        }
    }
    ws.config_notices = ConfigNotices { published, shown };
}

/// `report` as diagnostics on its file: why it failed to load, and the
/// settings in it that do nothing.
fn config_diagnostics(report: &ConfigReport, plugin_codes: &[String], roots: &[PathBuf]) -> Vec<lsp_types::Diagnostic> {
    let numbers = crate::lsp::SafeLinePositions::new(&report.text);
    let diagnostic = |start: usize, end: usize, severity, message: String| lsp_types::Diagnostic {
        range: numbers.lsp_range(start, end, use_utf8()),
        severity: Some(severity),
        source: Some(String::from("wowlua_ls")),
        message,
        ..lsp_types::Diagnostic::default()
    };
    let mut diagnostics = Vec::new();
    if let Some(failure) = &report.failure {
        let note = report.in_effect_note(|path| display_path(path, roots)).unwrap_or_default();
        let message = format!("This config couldn't be loaded: {}. {note}", failure.problem.message);
        diagnostics.push(diagnostic(failure.problem.start, failure.problem.end, lsp_types::DiagnosticSeverity::ERROR, message));
    } else {
        for warning in report.warnings(plugin_codes) {
            diagnostics.push(diagnostic(warning.start, warning.end, lsp_types::DiagnosticSeverity::WARNING, warning.message));
        }
    }
    diagnostics
}

/// The message telling the user `report`'s config failed to load, if it did.
fn failure_message(report: &ConfigReport, roots: &[PathBuf]) -> Option<String> {
    let failure = report.failure.as_ref()?;
    let note = report.in_effect_note(|path| display_path(path, roots))?;
    let at = match report.line_of(failure.problem.start) {
        _ if report.text.is_empty() => String::new(),
        line => format!(" (line {line})"),
    };
    Some(format!(
        "wowlua_ls couldn't load {}: {}{at}. {note}",
        display_path(&report.path, roots), failure.problem.message,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh workspace directory holding `files`, scanned.
    fn workspace(tag: &str, files: &[(&str, &str)]) -> (PathBuf, WorkspaceState) {
        let dir = std::env::temp_dir().join(format!("wowlua_config_problems_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        (dir, ws)
    }

    /// What reporting sends: each config file's published diagnostics (as
    /// `(text covered, severity, message)`) and the messages shown.
    #[allow(clippy::type_complexity)]
    fn report(ws: &mut WorkspaceState) -> (BTreeMap<String, Vec<(String, lsp_types::DiagnosticSeverity, String)>>, Vec<String>) {
        let (server, client) = Connection::memory();
        report_config_problems(&server, ws);
        let mut published = BTreeMap::new();
        let mut shown = Vec::new();
        for msg in client.receiver.try_iter() {
            let Message::Notification(not) = msg else { continue };
            match not.method.as_str() {
                "textDocument/publishDiagnostics" => {
                    let params: lsp_types::PublishDiagnosticsParams = serde_json::from_value(not.params).unwrap();
                    let path = uri_to_abs_path(&params.uri).unwrap();
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    let diagnostics = params.diagnostics.into_iter().map(|d| {
                        let start = crate::lsp::lsp_position_to_offset(&text, d.range.start.line, d.range.start.character, use_utf8()) as usize;
                        let end = crate::lsp::lsp_position_to_offset(&text, d.range.end.line, d.range.end.character, use_utf8()) as usize;
                        (text[start..end].to_string(), d.severity.unwrap(), d.message)
                    }).collect();
                    published.insert(path.strip_prefix(&ws.roots[0]).unwrap().display().to_string(), diagnostics);
                }
                "window/showMessage" => {
                    let params: lsp_types::ShowMessageParams = serde_json::from_value(not.params).unwrap();
                    assert_eq!(params.typ, lsp_types::MessageType::ERROR);
                    shown.push(params.message);
                }
                _ => {}
            }
        }
        (published, shown)
    }

    #[test]
    fn a_config_that_fails_to_load_is_reported_once_and_cleared_when_fixed() {
        let (dir, mut ws) = workspace("fails", &[
            (".wowluarc.json", "{ \"ignore\": [\"Sub/Libs/\"] }"),
            ("Sub/.wowluarc.json", "{\n  \"ignore\": [\"Old/\"]\n}"),
            ("Sub/main.lua", "return 1\n"),
        ]);
        let (published, shown) = report(&mut ws);
        assert!(published.is_empty() && shown.is_empty(), "nothing wrong yet: {published:?} {shown:?}");

        // A trailing comma: the reload keeps the folder's previous settings.
        std::fs::write(dir.join("Sub/.wowluarc.json"), "{\n  \"ignore\": [\"Libs/\",]\n}").unwrap();
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        assert!(ws.configs.is_ignored(&dir.join("Sub/Old/x.lua")), "the previous settings stay");
        let (published, shown) = report(&mut ws);
        let note = "Until it's fixed, the settings last loaded from it stay in effect.";
        assert_eq!(published["Sub/.wowluarc.json"], vec![(
            ",".to_string(),
            lsp_types::DiagnosticSeverity::ERROR,
            format!("This config couldn't be loaded: trailing comma. {note}"),
        )]);
        assert_eq!(shown, vec![format!("wowlua_ls couldn't load Sub/.wowluarc.json: trailing comma (line 2). {note}")]);

        // The same failure found again isn't shown again; its diagnostics are re-sent.
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let (published, shown) = report(&mut ws);
        assert_eq!(published.len(), 1);
        assert!(shown.is_empty(), "{shown:?}");

        // Fixed: the diagnostics are cleared, and the new settings apply.
        std::fs::write(dir.join("Sub/.wowluarc.json"), "{ \"ignore\": [\"New/\"] }").unwrap();
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        assert!(!ws.configs.is_ignored(&dir.join("Sub/Old/x.lua")));
        assert!(ws.configs.is_ignored(&dir.join("Sub/New/x.lua")));
        let (published, shown) = report(&mut ws);
        assert_eq!(published["Sub/.wowluarc.json"], Vec::new());
        assert!(shown.is_empty());
        let (published, _) = report(&mut ws);
        assert!(published.is_empty(), "cleared once: {published:?}");

        // Broken again: shown again.
        std::fs::write(dir.join("Sub/.wowluarc.json"), "{ \"ignore\": \"New/\" }").unwrap();
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let (published, shown) = report(&mut ws);
        assert_eq!(published["Sub/.wowluarc.json"][0].0, "\"New/\"");
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(ws.configs.is_ignored(&dir.join("Sub/New/x.lua")), "the last loaded settings stay");

        // Deleted: cleared, and the folder follows the config above it.
        std::fs::remove_file(dir.join("Sub/.wowluarc.json")).unwrap();
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        let (published, shown) = report(&mut ws);
        assert_eq!(published["Sub/.wowluarc.json"], Vec::new());
        assert!(shown.is_empty());
        assert!(ws.configs.is_ignored(&dir.join("Sub/Libs/x.lua")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// At startup a config that fails to load has no settings to keep: its folder
    /// follows the config above it, or the defaults, and the message says which.
    #[test]
    fn the_message_says_what_a_failed_config_is_replaced_with() {
        let (dir, mut ws) = workspace("startup", &[
            (".wowluarc.json", "// settings\n{}"),
            ("Sub/.wowluarc.json", "{ \"framexml\": \"no\" }"),
        ]);
        let (published, shown) = report(&mut ws);
        assert_eq!(published[".wowluarc.json"][0].0, "// settings");
        assert_eq!(published["Sub/.wowluarc.json"][0].0, "\"no\"");
        assert_eq!(shown, vec![
            "wowlua_ls couldn't load .wowluarc.json: comments aren't allowed: .wowluarc.json is plain JSON (line 1). \
             Until it's fixed, files in the workspace use the default settings.".to_string(),
            "wowlua_ls couldn't load Sub/.wowluarc.json: framexml: invalid type: string \"no\", expected a boolean (line 1). \
             Until it's fixed, files in Sub use the default settings.".to_string(),
        ]);

        std::fs::write(dir.join(".wowluarc.json"), "{}").unwrap();
        let mut fresh = WorkspaceState::for_test(Some(dir.clone()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut fresh);
        let (_, shown) = report(&mut fresh);
        assert_eq!(shown, vec![
            "wowlua_ls couldn't load Sub/.wowluarc.json: framexml: invalid type: string \"no\", expected a boolean (line 1). \
             Until it's fixed, files in Sub use .wowluarc.json instead.".to_string(),
        ]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_that_do_nothing_are_warnings_on_the_file() {
        let config = r#"{
  "ignor": ["Libs/"],
  "diagnostics": {
    "disable": ["undefined-global", "undefined-globl"],
    "enable": ["need-check-nill"],
    "severity": { "unused-locl": "warning", "unused-local": "fatal" }
  },
  "flavors": ["retail", "wotlk"],
  "hint": { "enable": true, "paramNames": false }
}"#;
        let (dir, mut ws) = workspace("warnings", &[(".wowluarc.json", config)]);
        let (published, shown) = report(&mut ws);
        assert!(shown.is_empty(), "the config loads: {shown:?}");
        let warning = |text: &str, message: &str| (text.to_string(), lsp_types::DiagnosticSeverity::WARNING, message.to_string());
        assert_eq!(published[".wowluarc.json"], vec![
            warning("\"ignor\"", "unknown setting 'ignor'"),
            warning("\"undefined-globl\"", "unknown diagnostic code 'undefined-globl'"),
            warning("\"need-check-nill\"", "unknown diagnostic code 'need-check-nill'"),
            warning("\"unused-locl\"", "unknown diagnostic code 'unused-locl'"),
            warning("\"fatal\"", "unknown severity 'fatal' (the severities are error, warning, info and hint)"),
            warning("\"wotlk\"", "unknown flavor 'wotlk' (the flavors are retail, classic, classic_era and forever)"),
            warning("\"paramNames\"", "unknown setting 'hint.paramNames'"),
        ]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
