//! Watching the workspace for changes on disk, for a client that can't report
//! them. The server learns of a change to a `.wowluarc.json`, `.toc` or `.xml`
//! file, or a closed `.lua` file, from `workspace/didChangeWatchedFiles`, which
//! it asks the client for (`file_watchers`) only when the client supports
//! registering it — Neovim doesn't on Linux. For such a client the server
//! watches the workspace folders itself, and reports what changed as that
//! notification, which the main loop handles as if it came from the client, so
//! both take the same path. It reaches the main loop on a channel of its own
//! ([`FileWatcher::changes`]), not the client's, which must still close when
//! the client does.

use super::*;

use notify::Watcher as _;

/// How long a burst of changes (one save is several events; a checkout, many
/// files) must go quiet before it is reported, as one notification.
const QUIET: Duration = Duration::from_millis(200);

/// The longest a burst that doesn't go quiet is held before what it changed so
/// far is reported.
const MAX_BATCH: Duration = Duration::from_secs(2);

/// The server's own watch over the workspace folders.
pub(super) struct FileWatcher {
    watcher: notify::RecommendedWatcher,
    /// The folders watched, shared with the thread reporting their changes.
    watched: Arc<std::sync::Mutex<Vec<Root>>>,
    changes: crossbeam_channel::Receiver<Message>,
}

/// A watched folder: the path the client named, and the same folder with
/// symlinks resolved, as the platform may report paths under it (macOS does).
#[derive(Clone, Debug)]
struct Root {
    given: PathBuf,
    canonical: Option<PathBuf>,
}

impl FileWatcher {
    /// Start a watcher, which watches no folder until [`Self::watch`].
    pub(super) fn start() -> Option<FileWatcher> {
        let (events_tx, events_rx) = crossbeam_channel::unbounded();
        let (inbox, changes) = crossbeam_channel::unbounded();
        let watcher = notify::recommended_watcher(move |event| {
            let _ = events_tx.send(event);
        });
        let watcher = match watcher {
            Ok(watcher) => watcher,
            Err(e) => {
                log::warn!("couldn't start watching files: {e}; changes made outside the editor need a server restart");
                return None;
            }
        };
        let watched: Arc<std::sync::Mutex<Vec<Root>>> = Arc::default();
        let roots = Arc::clone(&watched);
        let spawned = std::thread::Builder::new()
            .name("file-watcher".to_string())
            .spawn(move || forward(&events_rx, &inbox, &roots));
        if let Err(e) = spawned {
            log::warn!("couldn't start watching files: {e}");
            return None;
        }
        Some(FileWatcher { watcher, watched, changes })
    }

    /// The changes the watcher sees, each a `workspace/didChangeWatchedFiles`
    /// notification. Disconnected once the watcher is dropped.
    pub(super) fn changes(&self) -> crossbeam_channel::Receiver<Message> {
        self.changes.clone()
    }

    /// Watch `roots` (and everything under them), and stop watching the folders
    /// watched before that aren't among them.
    pub(super) fn watch(&mut self, roots: &[PathBuf]) {
        let mut watched = self.watched.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for gone in watched.iter().filter(|root| !roots.contains(&root.given)) {
            let _ = self.watcher.unwatch(&gone.given);
        }
        watched.retain(|root| roots.contains(&root.given));
        for root in roots {
            if watched.iter().any(|known| known.given == *root) {
                continue;
            }
            match self.watcher.watch(root, notify::RecursiveMode::Recursive) {
                Ok(()) => watched.push(Root { given: root.clone(), canonical: root.canonicalize().ok() }),
                Err(e) => log::warn!(
                    "couldn't watch {} for changes: {e}; changes made outside the editor there need a server restart",
                    root.display(),
                ),
            }
        }
    }
}

/// Report the changes `events` brings to `inbox`, a burst at a time, until the
/// watcher is dropped. Each is a file a client would report ([`is_watched_file`]),
/// or a folder the watcher can't tell the files of: one gone (removed or renamed
/// away), or a watched root after the platform dropped events, which the handler
/// rescans for.
fn forward(
    events: &crossbeam_channel::Receiver<notify::Result<notify::Event>>,
    inbox: &crossbeam_channel::Sender<Message>,
    roots: &std::sync::Mutex<Vec<Root>>,
) {
    while let Ok(first) = events.recv() {
        let mut changed: Vec<(PathBuf, bool)> = Vec::new();
        let roots = || roots.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        collect(first, &mut changed, &roots());
        let deadline = Instant::now() + MAX_BATCH;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(QUIET.min(left)) {
                Ok(event) => collect(event, &mut changed, &roots()),
                Err(_) => break,
            }
        }
        let changes: Vec<lsp_types::FileEvent> = changed.into_iter()
            .filter_map(|(path, created)| {
                let typ = if !path.exists() {
                    lsp_types::FileChangeType::DELETED
                } else if created {
                    lsp_types::FileChangeType::CREATED
                } else {
                    lsp_types::FileChangeType::CHANGED
                };
                Some(lsp_types::FileEvent { uri: abs_path_to_uri(&path)?, typ })
            })
            .collect();
        if changes.is_empty() {
            continue;
        }
        let params = lsp_types::DidChangeWatchedFilesParams { changes };
        let notification = Notification::new("workspace/didChangeWatchedFiles".to_string(), params);
        if inbox.send(Message::Notification(notification)).is_err() {
            return;
        }
    }
}

/// Add what `event` changed to `changed`, each path once, noting whether it was
/// created: the files the client would have been asked to report
/// ([`is_watched_file`]), each such file in a folder created or renamed into
/// place (its own files raise no events, and those written before the folder
/// was watched raise none at all), and a folder gone or the roots of a watch
/// that lost events (see [`forward`]).
fn collect(event: notify::Result<notify::Event>, changed: &mut Vec<(PathBuf, bool)>, roots: &[Root]) {
    use notify::EventKind;
    use notify::event::{AccessKind, AccessMode, ModifyKind, RemoveKind, RenameMode};
    let event = match event {
        Ok(event) => event,
        Err(e) => {
            log::warn!("file watcher: {e}");
            return;
        }
    };
    let mut add = |path: PathBuf, created: bool| match changed.iter_mut().find(|(known, _)| *known == path) {
        Some((_, was_created)) => *was_created |= created,
        None => changed.push((path, created)),
    };
    if event.need_rescan() {
        log::warn!("file watcher: events were lost; rescanning the workspace");
        for root in roots {
            add(root.given.clone(), false);
        }
    }
    let created = matches!(event.kind, EventKind::Create(_));
    let relevant = match event.kind {
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Any | EventKind::Other => true,
        EventKind::Modify(kind) => !matches!(kind, ModifyKind::Metadata(_)),
        EventKind::Access(kind) => kind == AccessKind::Close(AccessMode::Write),
    };
    if !relevant {
        return;
    }
    // Whether a path that isn't a watched file may be a folder that went away: a
    // removal not known to be of a file, or a rename away.
    let may_be_gone_folder = matches!(
        event.kind,
        EventKind::Remove(RemoveKind::Folder | RemoveKind::Any | RemoveKind::Other)
            | EventKind::Modify(ModifyKind::Name(RenameMode::From | RenameMode::Both | RenameMode::Any | RenameMode::Other))
            | EventKind::Any
            | EventKind::Other
    );
    for path in event.paths {
        let path = as_given(path, roots);
        if is_watched_file(&path.to_string_lossy()) {
            add(path, created);
        } else if path.is_dir() {
            if matches!(event.kind, EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))) {
                for file in watched_files_under(&path) {
                    add(file, true);
                }
            }
        } else if may_be_gone_folder && !path.exists() {
            add(path, false);
        }
    }
}

/// `path` under the root it was reported from, written as the client named that
/// root rather than with its symlinks resolved.
fn as_given(path: PathBuf, roots: &[Root]) -> PathBuf {
    for root in roots {
        if let Some(canonical) = &root.canonical
            && !path.starts_with(&root.given)
            && let Ok(rest) = path.strip_prefix(canonical)
        {
            return root.given.join(rest);
        }
    }
    path
}

/// Every file under `dir` a client would report changes to, not following
/// symlinked folders.
fn watched_files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                folders.push(path);
            } else if is_watched_file(&path.to_string_lossy()) {
                files.push(path);
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files each notification the watcher sends within `wait` reports, by
    /// name relative to `dir`, until one reports `until`.
    fn reported_until(inbox: &crossbeam_channel::Receiver<Message>, dir: &Path, until: &str) -> Vec<(String, lsp_types::FileChangeType)> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut reported = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let Ok(Message::Notification(not)) = inbox.recv_timeout(left) else { break };
            assert_eq!(not.method, "workspace/didChangeWatchedFiles");
            let params: lsp_types::DidChangeWatchedFilesParams = serde_json::from_value(not.params).unwrap();
            for change in params.changes {
                let path = uri_to_abs_path(&change.uri).unwrap();
                reported.push((path.strip_prefix(dir).unwrap().display().to_string(), change.typ));
            }
            if reported.iter().any(|(name, _)| name == until) {
                break;
            }
        }
        reported
    }

    #[test]
    fn reports_changes_to_the_files_a_client_would_watch() {
        let dir = std::env::temp_dir().join(format!("wowlua_file_watcher_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Canonical, as the watcher reports paths through any symlink above them.
        let dir = dir.canonicalize().unwrap();
        std::fs::write(dir.join("old.lua"), "return 1\n").unwrap();
        let mut watcher = FileWatcher::start().expect("the watcher starts");
        let inbox = watcher.changes();
        watcher.watch(std::slice::from_ref(&dir));

        std::fs::write(dir.join("notes.txt"), "not watched").unwrap();
        std::fs::write(dir.join(".wowluarc.json"), "{}").unwrap();
        std::fs::write(dir.join("old.lua"), "return 2\n").unwrap();
        let reported = reported_until(&inbox, &dir, "old.lua");
        assert!(reported.contains(&(".wowluarc.json".to_string(), lsp_types::FileChangeType::CREATED)), "{reported:?}");
        assert!(reported.contains(&("old.lua".to_string(), lsp_types::FileChangeType::CHANGED)), "{reported:?}");
        assert!(reported.iter().all(|(name, _)| name != "notes.txt"), "{reported:?}");

        // A folder created since is watched too, its files reported however soon
        // after it they're written, and a deletion is reported as one.
        std::fs::create_dir_all(dir.join("Sub/Deep")).unwrap();
        std::fs::write(dir.join("Sub/Addon.toc"), "## Interface: 110002\n").unwrap();
        std::fs::write(dir.join("Sub/Deep/deep.lua"), "return 4\n").unwrap();
        std::fs::remove_file(dir.join("old.lua")).unwrap();
        let mut reported = Vec::new();
        for name in ["Sub/Addon.toc", "Sub/Deep/deep.lua", "old.lua"] {
            if !reported.iter().any(|(known, _)| known == name) {
                reported.extend(reported_until(&inbox, &dir, name));
            }
        }
        assert!(reported.iter().any(|(name, _)| name == "Sub/Addon.toc"), "{reported:?}");
        assert!(reported.iter().any(|(name, _)| name == "Sub/Deep/deep.lua"), "{reported:?}");
        assert!(reported.contains(&("old.lua".to_string(), lsp_types::FileChangeType::DELETED)), "{reported:?}");

        // A folder renamed: the files under its new name, and the old name as gone,
        // which the handler rescans for.
        std::thread::sleep(MAX_BATCH);
        let _ = inbox.try_iter().count();
        std::fs::rename(dir.join("Sub"), dir.join("Moved")).unwrap();
        let mut reported = reported_until(&inbox, &dir, "Moved/Deep/deep.lua");
        if !reported.iter().any(|(name, _)| name == "Sub") {
            reported.extend(reported_until(&inbox, &dir, "Sub"));
        }
        assert!(reported.contains(&("Moved/Deep/deep.lua".to_string(), lsp_types::FileChangeType::CREATED)), "{reported:?}");
        assert!(reported.contains(&("Moved/Addon.toc".to_string(), lsp_types::FileChangeType::CREATED)), "{reported:?}");
        assert!(reported.contains(&("Sub".to_string(), lsp_types::FileChangeType::DELETED)), "{reported:?}");

        // A folder no longer watched reports nothing.
        watcher.watch(&[]);
        std::thread::sleep(MAX_BATCH);
        let _ = inbox.try_iter().count();
        std::fs::write(dir.join("new.lua"), "return 3\n").unwrap();
        std::thread::sleep(QUIET * 5);
        let late: Vec<Message> = inbox.try_iter().collect();
        assert!(late.is_empty(), "nothing is reported once the folder is unwatched: {late:?}");

        drop(watcher);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A path reported with its root's symlinks resolved is written under the
    /// root as the client named it.
    #[test]
    fn paths_are_reported_under_the_root_as_named() {
        let roots = [Root { given: PathBuf::from("/tmp/addon"), canonical: Some(PathBuf::from("/private/tmp/addon")) }];
        assert_eq!(as_given(PathBuf::from("/private/tmp/addon/Core/a.lua"), &roots), PathBuf::from("/tmp/addon/Core/a.lua"));
        assert_eq!(as_given(PathBuf::from("/tmp/addon/a.lua"), &roots), PathBuf::from("/tmp/addon/a.lua"));
        assert_eq!(as_given(PathBuf::from("/elsewhere/a.lua"), &roots), PathBuf::from("/elsewhere/a.lua"));
    }
}
