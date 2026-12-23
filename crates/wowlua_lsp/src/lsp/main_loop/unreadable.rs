//! Telling the user about the workspace files that couldn't be read.
//!
//! A file the scan finds but can't read — one it isn't allowed to open, or a game
//! file saved as UTF-16 — is left out of the workspace, so what it declares is
//! missing from every other file. Rather than leave the user to infer that from
//! the `undefined-global`s it leaves behind, the main loop names the file and says
//! why (`window/showMessage`), once for as long as it stays unreadable.

use super::*;
use isolation::display_path;

/// The most files one message names; the log has them all.
const MAX_NAMED: usize = 3;

/// Tell the user about the files in `ws.unreadable` not told about yet. `reported`
/// holds those told about, for as long as they stay unreadable for the same reason:
/// a file read again, and later not, is told about again.
pub(super) fn report_unreadable(connection: &Connection, ws: &WorkspaceState, reported: &mut HashSet<(PathBuf, String)>) {
    reported.retain(|(path, reason)| ws.unreadable.get(path) == Some(reason));
    let mut new: Vec<(PathBuf, String)> = ws.unreadable.iter()
        .map(|(path, reason)| (path.clone(), reason.clone()))
        .filter(|file| !reported.contains(file))
        .collect();
    if new.is_empty() {
        return;
    }
    new.sort();
    for (path, reason) in &new {
        log::warn!("Couldn't read {}, so the workspace is analyzed without it: {reason}", path.display());
    }
    let params = lsp_types::ShowMessageParams { typ: lsp_types::MessageType::WARNING, message: user_message(&new, &ws.roots) };
    let _ = connection.sender.send(Message::Notification(Notification::new(
        "window/showMessage".to_string(),
        params,
    )));
    reported.extend(new);
}

/// What the user is told about `files`, which couldn't be read.
fn user_message(files: &[(PathBuf, String)], roots: &[PathBuf]) -> String {
    if let [(path, reason)] = files {
        return format!("wowlua_ls couldn't read {}, so the workspace is analyzed without it: {reason}.", display_path(path, roots));
    }
    let mut message = format!("wowlua_ls couldn't read {} files, so the workspace is analyzed without them.", files.len());
    for (path, reason) in files.iter().take(MAX_NAMED) {
        message.push_str(&format!(" {}: {reason}.", display_path(path, roots)));
    }
    if files.len() > MAX_NAMED {
        message.push_str(&format!(" And {} more: see the log.", files.len() - MAX_NAMED));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wowlua_unreadable_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `text` as UTF-16LE with its byte order mark, as Windows Notepad's "Unicode".
    fn utf16le(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        bytes
    }

    /// What the main loop shows the user about unreadable files now.
    fn shown(ws: &WorkspaceState, reported: &mut HashSet<(PathBuf, String)>) -> Vec<String> {
        let (server, client) = Connection::memory();
        report_unreadable(&server, ws, reported);
        client.receiver.try_iter()
            .filter_map(|msg| match msg {
                Message::Notification(not) if not.method == "window/showMessage" => {
                    let params: lsp_types::ShowMessageParams = serde_json::from_value(not.params).unwrap();
                    assert_eq!(params.typ, lsp_types::MessageType::WARNING);
                    Some(params.message)
                }
                _ => None,
            })
            .collect()
    }

    /// The diagnostics of the closed file `path`, as `code: message`.
    fn diagnostics_of(ws: &WorkspaceState, path: &Path) -> Vec<String> {
        let uri = abs_path_to_uri(path).unwrap();
        let text = crate::syntax::read_source_file(path).unwrap();
        let tree = parse_lua(&text);
        let analysis = analyze_lua_parsed(&uri, &ws.pre_globals, &ws.configs, &tree);
        build_file_diagnostics(&uri, &tree, &analysis, &text, &[], ws).into_iter()
            .map(|d| format!("{}: {}", d.code.map(|c| match c { lsp_types::NumberOrString::String(s) => s, lsp_types::NumberOrString::Number(n) => n.to_string() }).unwrap_or_default(), d.message))
            .collect()
    }

    /// Send a notification as the main loop does.
    fn notify(documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState, method: &str, params: impl serde::Serialize) {
        let (server, _client) = Connection::memory();
        let background = BackgroundChannels {
            stub_tx: crossbeam_channel::unbounded().0,
            wake_tx: crossbeam_channel::unbounded().0,
            stub_open_counter: AtomicU64::new(0),
        };
        serve_notification(&server, documents, ws, Notification::new(method.to_string(), params), &ClientSupport::default(), &mut 0, &background);
    }

    /// The closed files `paths` changed on disk, as the editor's file watcher reports.
    fn changed_on_disk(documents: &mut HashMap<String, Document>, ws: &mut WorkspaceState, paths: &[&Path]) {
        notify(documents, ws, "workspace/didChangeWatchedFiles", lsp_types::DidChangeWatchedFilesParams {
            changes: paths.iter().map(|path| lsp_types::FileEvent { uri: abs_path_to_uri(path).unwrap(), typ: lsp_types::FileChangeType::CHANGED }).collect(),
        });
    }

    /// The reported bug: a file with a byte that isn't UTF-8 was dropped by the scan
    /// without a word, as was a TOC whose header a byte order mark hid. Now the one
    /// is analyzed — its definitions found where the editor shows them — and the
    /// other read past its mark, while a file that really can't be read is named to
    /// the user, once, with why.
    #[test]
    fn files_not_in_utf8_are_analyzed_and_unreadable_ones_named() {
        let dir = temp_dir("workspace");
        let latin1 = dir.join("Latin1.lua");
        std::fs::write(&latin1, b"-- \xA9 2010 Jos\xE9\nLatin1Note = \"\xE9\"; Latin1Global = {}\n").unwrap();
        std::fs::write(dir.join("Addon.toc"), b"\xEF\xBB\xBF## SavedVariables: AddonDB\n## Author: Jos\xE9\nLatin1.lua\nWide.lua\nUser.lua\n").unwrap();
        let wide = dir.join("Wide.lua");
        std::fs::write(&wide, utf16le("WideGlobal = {}\n")).unwrap();
        let user = dir.join("User.lua");
        std::fs::write(&user, "local a = Latin1Global\nAddonDB = AddonDB or {}\nlocal w = WideGlobal\nreturn a, w\n").unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);

        let diagnostics = diagnostics_of(&ws, &user);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(diagnostics[0].starts_with("undefined-global: ") && diagnostics[0].contains("WideGlobal"), "{diagnostics:?}");

        // Where the editor holds the definition: past one character (U+FFFD), not
        // the three bytes it is in UTF-8.
        let mut documents = HashMap::default();
        let user_uri = abs_path_to_uri(&user).unwrap();
        notify(&mut documents, &mut ws, "textDocument/didOpen", lsp_types::DidOpenTextDocumentParams {
            text_document: lsp_types::TextDocumentItem {
                uri: user_uri.clone(), language_id: "lua".to_string(), version: 1, text: std::fs::read_to_string(&user).unwrap(),
            },
        });
        let (server, client) = Connection::memory();
        let params = serde_json::json!({ "textDocument": { "uri": user_uri }, "position": { "line": 0, "character": 12 } });
        serve_request(&server, &mut documents, &mut ws, Request::new(RequestId::from(1), "textDocument/definition".to_string(), params), &ClientSupport::default());
        let Some(Message::Response(response)) = client.receiver.try_iter().next() else { panic!("a response") };
        let locations: Vec<Location> = match response.response_result.unwrap() {
            serde_json::Value::Array(locations) => locations.into_iter().map(|l| serde_json::from_value(l).unwrap()).collect(),
            location => vec![serde_json::from_value(location).unwrap()],
        };
        assert_eq!(locations.len(), 1, "{locations:?}");
        assert_eq!(locations[0].uri, abs_path_to_uri(&latin1).unwrap());
        assert_eq!(locations[0].range.start, lsp_types::Position { line: 1, character: 18 });

        let mut reported = HashSet::default();
        let reason = "it is saved as UTF-16; save it as UTF-8";
        assert_eq!(shown(&ws, &mut reported), [format!("wowlua_ls couldn't read Wide.lua, so the workspace is analyzed without it: {reason}.")]);
        assert!(shown(&ws, &mut reported).is_empty(), "told once");

        // Fixed while closed: read, and nothing left to tell.
        std::fs::write(&wide, "WideGlobal = {}\n").unwrap();
        changed_on_disk(&mut documents, &mut ws, &[&wide]);
        assert!(ws.unreadable.is_empty());
        assert!(diagnostics_of(&ws, &user).is_empty());
        assert!(shown(&ws, &mut reported).is_empty());

        // Broken while closed: told about again.
        std::fs::write(&latin1, utf16le("Latin1Global = {}\n")).unwrap();
        std::fs::write(&wide, utf16le("WideGlobal = {}\n")).unwrap();
        changed_on_disk(&mut documents, &mut ws, &[&latin1, &wide]);
        assert_eq!(shown(&ws, &mut reported), [format!(
            "wowlua_ls couldn't read 2 files, so the workspace is analyzed without them. Latin1.lua: {reason}. Wide.lua: {reason}."
        )]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Unreadable configs, TOCs and XML files are named too, and a long list is cut
    /// short.
    #[test]
    fn every_kind_of_scanned_file_is_named() {
        let dir = temp_dir("kinds");
        // A directory where a config is looked for can't be read as one.
        std::fs::create_dir_all(dir.join(".wowluarc.json")).unwrap();
        std::fs::write(dir.join("Addon.toc"), utf16le("## SavedVariables: AddonDB\n")).unwrap();
        std::fs::write(dir.join("Frames.xml"), utf16le("<Ui><Frame name=\"WideFrame\"/></Ui>\n")).unwrap();
        std::fs::write(dir.join("Wide.lua"), utf16le("WideGlobal = {}\n")).unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);

        let mut unreadable: Vec<&Path> = ws.unreadable.keys().map(PathBuf::as_path).collect();
        unreadable.sort();
        assert_eq!(unreadable, [dir.join(".wowluarc.json"), dir.join("Addon.toc"), dir.join("Frames.xml"), dir.join("Wide.lua")]);
        let messages = shown(&ws, &mut HashSet::default());
        let [message] = messages.as_slice() else { panic!("{messages:?}") };
        assert!(message.starts_with("wowlua_ls couldn't read 4 files, so the workspace is analyzed without them. .wowluarc.json: "), "{message}");
        assert!(message.ends_with(" Addon.toc: it is saved as UTF-16; save it as UTF-8. Frames.xml: it is saved as UTF-16; save it as UTF-8. And 1 more: see the log."), "{message}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
