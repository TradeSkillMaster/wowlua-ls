//! The server over stdio, on workspaces whose paths hold the characters URI
//! handling trips on, opened by clients that spell their URIs differently from
//! the server and from each other.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::str::FromStr;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(60);

struct Server {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
    log: Arc<Mutex<String>>,
    next_id: i64,
}

impl Server {
    fn start() -> Server {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
            .arg("--stdio")
            .env("RUST_LOG", "warn")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the server");
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, messages) = channel();
        std::thread::spawn(move || {
            let mut stdout = stdout;
            while let Some(message) = read_message(&mut stdout) {
                if tx.send(message).is_err() {
                    break;
                }
            }
        });
        let log = Arc::new(Mutex::new(String::new()));
        let mut stderr = child.stderr.take().unwrap();
        let sink = Arc::clone(&log);
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            sink.lock().unwrap().push_str(&text);
        });
        let stdin = child.stdin.take().unwrap();
        Server { child, stdin, messages, log, next_id: 0 }
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// The result of a request, answering the server's own requests meanwhile.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(message) = self.messages.recv_timeout(left) else {
                self.fail(&format!("no response to {method}"));
            };
            if message.get("method").is_some() {
                if let Some(request) = message.get("id") {
                    let request = request.clone();
                    self.send(json!({ "jsonrpc": "2.0", "id": request, "result": null }));
                }
            } else if message["id"] == id {
                if let Some(error) = message.get("error") {
                    self.fail(&format!("{method} failed: {error}"));
                }
                return message["result"].clone();
            }
        }
    }

    /// Repeat a request until `done` picks something from its result.
    fn poll<T>(&mut self, what: &str, method: &str, params: Value, mut done: impl FnMut(&Value) -> Option<T>) -> T {
        let deadline = Instant::now() + WAIT;
        loop {
            let result = self.request(method, params.clone());
            if let Some(found) = done(&result) {
                return found;
            }
            if Instant::now() > deadline {
                self.fail(&format!("{what}; last {method}: {result:#}"));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn fail(&mut self, what: &str) -> ! {
        let _ = self.child.kill();
        let _ = self.child.wait();
        std::thread::sleep(Duration::from_millis(100));
        panic!("{what}\nserver log:\n{}", self.log.lock().unwrap());
    }

    fn initialize(&mut self, params: Value) -> Value {
        let result = self.request("initialize", params);
        self.notify("initialized", json!({}));
        result
    }

    fn shut_down(mut self) {
        self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "the server exits cleanly: {status}");
                return;
            }
            if Instant::now() > deadline {
                self.fail("the server didn't exit");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.parse().ok();
        }
    }
    let mut body = vec![0; length?];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// A fresh directory for one test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("wowlua_ls_paths_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A URI spelled as a client that leaves `[`, `]`, `(`, `)`, `^` and `|` raw does.
fn raw_uri(path: &Path) -> String {
    format!("file://{}", path.to_str().unwrap().replace(' ', "%20"))
}

/// A URI spelled as VS Code does: every byte but unreserved ones and `/` encoded.
fn vscode_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.to_str().unwrap().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// The path a URI the server sent names, checking it's one lsp-types reads.
fn path_of(uri: &Value) -> PathBuf {
    let text = uri.as_str().unwrap_or_else(|| panic!("a URI: {uri}"));
    let uri = lsp_types::Uri::from_str(text).unwrap_or_else(|e| panic!("{text} isn't a URI: {e:?}"));
    wowlua_ls::lsp::uri::uri_to_abs_path(&uri).unwrap_or_else(|| panic!("{text} names no path"))
}

/// Each file `workspace/diagnostic` reports, with its diagnostics' codes.
fn workspace_report(result: &Value) -> Vec<(PathBuf, Vec<String>)> {
    result["items"].as_array().unwrap().iter()
        .map(|item| {
            let codes = item["items"].as_array().unwrap().iter()
                .map(|d| d["code"].as_str().unwrap_or_default().to_string())
                .collect();
            (path_of(&item["uri"]), codes)
        })
        .collect()
}

fn codes_of<'a>(report: &'a [(PathBuf, Vec<String>)], path: &Path) -> Vec<&'a Vec<String>> {
    report.iter().filter(|(p, _)| p == path).map(|(_, codes)| codes).collect()
}

fn position(uri: &str, line: u32, character: u32) -> Value {
    json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } })
}

const MAIN: &str = "function MainRun()\n    print(LibGreet(\"you\"))\nend\n";
const LIB: &str = "function LibGreet(name)\n    return \"hi \" .. name\nend\n\nfunction LibUnused()\nend\n";

/// A workspace under `ws [wip] (x86)`, with a `Libs [old]` folder and a file
/// named with `^` and `|`, opened by clients that each spell its URIs their own
/// way: every file is reported, navigated into and edited, and an open file is
/// the same file as the server's own URI for it.
#[cfg(unix)]
#[test]
fn workspace_paths_any_client_spells() {
    let tmp = TempDir::new("spellings");
    let root = tmp.0.join("ws [wip] (x86)");
    let (main, lib, hat) = (root.join("Main.lua"), root.join("Libs [old]/Lib.lua"), root.join("Libs [old]/Hat^Pipe|.lua"));
    write(&root.join(".wowluarc.json"), r#"{ "diagnostics": { "enable": ["unused-function"] } }"#);
    write(&main, MAIN);
    write(&lib, LIB);
    write(&hat, "print(UNDEFINED_HAT_GLOBAL)\n");

    let mut server = Server::start();
    // The root URI with raw brackets once ended the server here.
    let init = server.initialize(json!({
        "processId": null,
        "rootUri": raw_uri(&root),
        "workspaceFolders": [{ "uri": vscode_uri(&root), "name": "ws" }],
        "capabilities": { "workspace": { "diagnostics": { "refreshSupport": true } } },
    }));
    assert!(init["capabilities"].is_object(), "{init}");
    let workspace_diagnostic = json!({ "previousResultIds": [] });

    // Every closed file is reported, once.
    let report = server.poll("all three files' diagnostics", "workspace/diagnostic", workspace_diagnostic.clone(), |result| {
        let report = workspace_report(result);
        let has = |path: &Path, code: &str| codes_of(&report, path).iter().any(|codes| codes.iter().any(|c| c == code));
        (has(&hat, "undefined-global") && has(&lib, "unused-function") && has(&main, "unused-function")).then_some(report)
    });
    for path in [&main, &lib, &hat] {
        assert_eq!(codes_of(&report, path).len(), 1, "{} is reported once: {report:?}", path.display());
    }

    // VS Code's spelling of an open file is the server's file: the cross-file
    // `unused-function` reaches it, and the workspace report leaves it out.
    let main_uri = vscode_uri(&main);
    server.notify("textDocument/didOpen", json!({
        "textDocument": { "uri": main_uri, "languageId": "lua", "version": 1, "text": MAIN },
    }));
    server.poll("the open file's cross-file diagnostic", "textDocument/diagnostic", json!({ "textDocument": { "uri": main_uri } }), |result| {
        result["items"].as_array()?.iter().any(|d| d["code"] == "unused-function").then_some(())
    });
    let report = workspace_report(&server.request("workspace/diagnostic", workspace_diagnostic.clone()));
    assert!(codes_of(&report, &main).is_empty(), "an open file isn't in the workspace report: {report:?}");
    assert_eq!(codes_of(&report, &lib).len(), 1, "{report:?}");

    // Navigation into `Libs [old]`, and the references a rename edits.
    let definition = server.request("textDocument/definition", position(&main_uri, 1, 12));
    let target = definition.as_array().and_then(|targets| targets.first()).unwrap_or(&definition);
    assert_eq!(path_of(&target["uri"]), lib, "{definition}");
    let references = server.request("textDocument/references", json!({
        "textDocument": { "uri": main_uri }, "position": { "line": 1, "character": 12 }, "context": { "includeDeclaration": true },
    }));
    let mut referenced: Vec<PathBuf> = references.as_array().unwrap().iter().map(|r| path_of(&r["uri"])).collect();
    referenced.sort();
    referenced.dedup();
    assert_eq!(referenced, vec![lib.clone(), main.clone()], "{references}");

    // Renamed where it's declared, in a file open in another spelling, the rename
    // edits both files.
    let lib_uri = raw_uri(&lib);
    server.notify("textDocument/didOpen", json!({
        "textDocument": { "uri": lib_uri, "languageId": "lua", "version": 1, "text": LIB },
    }));
    let rename = server.request("textDocument/rename", json!({
        "textDocument": { "uri": lib_uri }, "position": { "line": 0, "character": 10 }, "newName": "LibHello",
    }));
    let mut edited: Vec<PathBuf> = match rename.get("changes") {
        Some(changes) => changes.as_object().unwrap().keys().map(|uri| path_of(&json!(uri))).collect(),
        None => rename["documentChanges"].as_array().unwrap_or_else(|| panic!("a rename: {rename}")).iter().map(|c| path_of(&c["textDocument"]["uri"])).collect(),
    };
    edited.sort();
    assert_eq!(edited, vec![lib.clone(), main.clone()], "{rename}");

    // Call hierarchy from one open file into the other.
    let items = server.request("textDocument/prepareCallHierarchy", position(&main_uri, 0, 10));
    let outgoing = server.request("callHierarchy/outgoingCalls", json!({ "item": items[0] }));
    let callee = outgoing.as_array().unwrap().iter()
        .find(|call| call["to"]["name"].as_str().is_some_and(|name| name.contains("LibGreet")))
        .unwrap_or_else(|| panic!("MainRun calls LibGreet: {outgoing}"))["to"].clone();
    assert_eq!(path_of(&callee["uri"]), lib);
    let incoming = server.request("callHierarchy/incomingCalls", json!({ "item": callee }));
    let Some(incoming) = incoming.as_array() else {
        server.fail(&format!("incoming calls of {callee}: {incoming}"));
    };
    let callers: Vec<PathBuf> = incoming.iter().map(|call| path_of(&call["from"]["uri"])).collect();
    assert_eq!(callers, vec![main.clone()], "{incoming:?}");

    // Closed again, it's reported once.
    server.notify("textDocument/didClose", json!({ "textDocument": { "uri": main_uri } }));
    server.poll("the closed file reported", "workspace/diagnostic", workspace_diagnostic, |result| {
        let report = workspace_report(result);
        (!codes_of(&report, &main).is_empty()).then_some(report)
    });
    let report = workspace_report(&server.request("workspace/diagnostic", json!({ "previousResultIds": [] })));
    assert_eq!(codes_of(&report, &main).len(), 1, "a closed file is reported once: {report:?}");

    server.shut_down();
}

/// A root the client names with something lsp-types can't read as a URI is
/// ignored, not the end of the server.
#[cfg(unix)]
#[test]
fn unreadable_roots_are_ignored() {
    let tmp = TempDir::new("unreadable");
    let file = tmp.0.join("Addon").join("Addon.lua");
    write(&file, "print(UNDEFINED_ADDON_GLOBAL)\n");
    let mut server = Server::start();
    let init = server.initialize(json!({
        "processId": null,
        "rootUri": r"C:\Games\My Addon",
        "workspaceFolders": [{ "uri": "not a uri", "name": "x" }, { "uri": vscode_uri(&tmp.0), "name": "ws" }],
        "capabilities": { "workspace": { "diagnostics": { "refreshSupport": true } } },
    }));
    assert!(init["capabilities"].is_object(), "{init}");
    server.poll("the readable folder's diagnostics", "workspace/diagnostic", json!({ "previousResultIds": [] }), |result| {
        let report = workspace_report(result);
        codes_of(&report, &file).iter().any(|codes| codes.iter().any(|c| c == "undefined-global")).then_some(())
    });
    server.shut_down();
}

/// Two links back up the tree in one directory once doubled the walk at every
/// level until the path-length limit: the server never finished starting, nor
/// `check` running. A link to a folder above the workspace isn't followed, nor
/// is the second of two links to one library, which both walks enter in the
/// same order: `check` reports the file the server's index has.
#[cfg(unix)]
#[test]
fn links_to_ancestors_end_the_walk() {
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new("links");
    let addon = tmp.0.join("Addon");
    let file = addon.join("Addon.lua");
    write(&file, "print(UNDEFINED_LINKED_GLOBAL)\n");
    write(&tmp.0.join("Other").join("Other.lua"), "print(UNDEFINED_SIBLING_GLOBAL)\n");
    write(&tmp.0.join("Shared").join("Lib.lua"), "print(UNDEFINED_LIB_GLOBAL)\n");
    symlink("..", addon.join("up")).unwrap();
    symlink("..", addon.join("up2")).unwrap();
    symlink(&tmp.0, addon.join("top")).unwrap();
    symlink("../Shared", addon.join("Zeta")).unwrap();
    symlink("../Shared", addon.join("Alpha")).unwrap();
    let lib = addon.join("Alpha").join("Lib.lua");

    let mut check = Command::new(env!("CARGO_BIN_EXE_wowlua_ls"))
        .arg("check")
        .arg(&addon)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut out = check.stdout.take().unwrap();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = out.read_to_string(&mut text);
        let _ = tx.send(text);
    });
    let Ok(text) = rx.recv_timeout(WAIT) else {
        let _ = check.kill();
        panic!("check never finished");
    };
    let _ = check.wait();
    assert_eq!(text.matches("UNDEFINED_LINKED_GLOBAL").count(), 1, "{text}");
    assert!(!text.contains("UNDEFINED_SIBLING_GLOBAL"), "{text}");
    assert_eq!(text.matches("UNDEFINED_LIB_GLOBAL").count(), 1, "{text}");
    assert!(text.contains("Alpha/Lib.lua"), "{text}");

    let mut server = Server::start();
    server.initialize(json!({
        "processId": null,
        "rootUri": vscode_uri(&addon),
        "capabilities": { "workspace": { "diagnostics": { "refreshSupport": true } } },
    }));
    let report = server.poll("the files' diagnostics", "workspace/diagnostic", json!({ "previousResultIds": [] }), |result| {
        let report = workspace_report(result);
        (!codes_of(&report, &file).is_empty() && !codes_of(&report, &lib).is_empty()).then_some(report)
    });
    assert_eq!(report.len(), 2, "{report:?}");
    server.shut_down();
}
