//! Converting byte ranges in source files into LSP locations.

use super::*;
use crate::lsp::{OffsetMap, SafeLinePositions};

/// Converts byte ranges in source files into LSP `Location`s in the text shown for
/// each file: an open document's text as last analyzed — what every response about
/// it is computed from — else the file on disk, else the embedded stub content,
/// materialized so the editor can open it. That defaults to
/// a temp dir; the JetBrains plugin redirects it (via `WOWLUA_LS_STUB_DIR`) to a
/// directory it watches and loads into the VFS so IntelliJ can navigate in.
///
/// A range is computed from one version of its file's text — the one a scan or an
/// analysis read — which an edit since may have changed. The caller names it, and a
/// range from another version than the one shown is carried onto it through the
/// edits between the two ([`OffsetMap`]). A file is loaded, and each pair of its
/// versions diffed, once per resolver: one request can resolve thousands of
/// locations in the same multi-megabyte stub file (the subtypes of `Frame`).
#[derive(Default)]
pub(super) struct LocationResolver<'a> {
    /// Open documents, whose text is shown in place of the file on disk.
    documents: Option<&'a HashMap<String, Document>>,
    files: HashMap<PathBuf, Option<ShownFile<'a>>>,
    carries: HashMap<PathBuf, Carries>,
    /// The version of each file an analysis that found locations in it read, by the
    /// [`crate::types::text_hash`] it recorded.
    analyzed: HashMap<(PathBuf, u64), Version>,
}

/// For one file, how to carry ranges from each version they were computed from onto
/// the text shown: `None` when that is the version shown.
type Carries = Vec<(Version, Option<OffsetMap>)>;

/// A version of a file's text that ranges were computed from.
#[derive(Clone)]
enum Version {
    /// The text shown for it.
    Shown,
    /// Its content on disk.
    Disk,
    /// This text.
    Text(Arc<str>),
}

impl Version {
    fn same(&self, other: &Version) -> bool {
        match (self, other) {
            (Version::Text(a), Version::Text(b)) => Arc::ptr_eq(a, b),
            (Version::Shown, Version::Shown) | (Version::Disk, Version::Disk) => true,
            _ => false,
        }
    }
}

/// The text shown for a file.
struct ShownFile<'a> {
    uri: lsp_types::Uri,
    numbers: SafeLinePositions<'a>,
    /// Whether it's the file's content on disk, or its embedded stub content.
    on_disk: bool,
    /// Its [`crate::types::text_hash`], once needed.
    hash: std::cell::OnceCell<u64>,
}

impl ShownFile<'_> {
    fn hash(&self) -> u64 {
        *self.hash.get_or_init(|| crate::types::text_hash(self.numbers.text()))
    }
}

impl<'a> LocationResolver<'a> {
    pub(super) fn with_documents(documents: &'a HashMap<String, Document>) -> Self {
        Self { documents: Some(documents), ..Self::default() }
    }

    /// A location from the cross-file index `index`: one it recorded, computed from
    /// the text it scanned the file from, or one an analysis of the file found,
    /// computed from the text that analysis read
    /// ([`crate::types::ExternalLocation::analyzed_in`]).
    pub(super) fn resolve(&mut self, loc: &crate::types::ExternalLocation, index: &PreResolvedGlobals) -> Option<Location> {
        let from = match loc.analyzed_in {
            Some(hash) => self.analyzed_version(&loc.path, hash)?,
            None => index.source_texts.get(&loc.path).map_or(Version::Disk, Version::Text),
        };
        self.range_in(&loc.path, loc.start, loc.end, from)
    }

    /// `start..end` in `path`, computed from the text `from`, or, when `None`, from
    /// the file's content on disk.
    pub(super) fn resolve_range(&mut self, path: &Path, start: u32, end: u32, from: Option<Arc<str>>) -> Option<Location> {
        self.range_in(path, start, end, from.map_or(Version::Disk, Version::Text))
    }

    /// The byte offset `offset` in `path`, computed from `from` as for
    /// [`Self::resolve_range`], in the text shown for the file.
    pub(super) fn carry_offset(&mut self, path: &Path, offset: u32, from: Option<Arc<str>>) -> Option<u32> {
        let (shown, carry) = self.file(path, from.map_or(Version::Disk, Version::Text))?;
        let offset = carry.map_or(offset as usize, |map| map.map_start(offset as usize));
        Some(offset.min(shown.numbers.text().len()) as u32)
    }

    fn range_in(&mut self, path: &Path, start: u32, end: u32, from: Version) -> Option<Location> {
        let (shown, carry) = self.file(path, from)?;
        let (start, end) = match carry {
            Some(map) => map.map_range(start as usize, end as usize),
            None => (start as usize, end as usize),
        };
        Some(Location { uri: shown.uri.clone(), range: shown.numbers.lsp_range(start, end, use_utf8()) })
    }

    /// The text shown for `path`.
    fn shown(&mut self, path: &Path) -> Option<&ShownFile<'a>> {
        let documents = self.documents;
        self.files.entry(path.to_path_buf()).or_insert_with(|| load_shown_file(path, documents)).as_ref()
    }

    /// The text shown for `path`, and how to carry ranges computed from `from` onto it.
    fn file(&mut self, path: &Path, from: Version) -> Option<(&ShownFile<'a>, Option<&OffsetMap>)> {
        let documents = self.documents;
        let shown = self.files
            .entry(path.to_path_buf())
            .or_insert_with(|| load_shown_file(path, documents))
            .as_ref()?;
        let carries = self.carries.entry(path.to_path_buf()).or_default();
        let i = match carries.iter().position(|(version, _)| version.same(&from)) {
            Some(i) => i,
            None => {
                let carry = carry_onto(shown, path, &from);
                carries.push((from, carry));
                carries.len() - 1
            }
        };
        Some((shown, carries[i].1.as_ref()))
    }

    /// The version of `path` whose [`crate::types::text_hash`] is `hash`: the text an
    /// analysis read when it found locations in the file. That's the text shown,
    /// unless the analysis read a version since replaced: an open document's buffer
    /// not analyzed yet, or, if the file was closed then, its content on disk — in the
    /// line endings it has there, or in LF ones, which is how IntelliJ held a CRLF
    /// file open then (opening and closing it changes nothing else, so the analysis
    /// isn't redone). A version no longer at hand is taken to be the text shown.
    fn analyzed_version(&mut self, path: &Path, hash: u64) -> Option<Version> {
        let key = (path.to_path_buf(), hash);
        if let Some(version) = self.analyzed.get(&key) {
            return Some(version.clone());
        }
        let documents = self.documents;
        let shown = self.shown(path)?;
        let version = if shown.hash() == hash {
            Version::Shown
        } else {
            let pending = documents
                .filter(|_| !shown.on_disk)
                .and_then(|documents| documents.get(shown.uri.as_str())?.pending_text.as_deref());
            let read;
            let on_disk = if shown.on_disk {
                Some(shown.numbers.text())
            } else {
                read = crate::syntax::read_source_file(path).ok();
                read.as_deref()
            };
            let lf = on_disk.filter(|text| text.contains("\r\n")).map(|text| text.replace("\r\n", "\n"));
            let candidates = [pending, on_disk.filter(|_| !shown.on_disk), lf.as_deref()];
            candidates.into_iter().flatten()
                .find(|text| crate::types::text_hash(text) == hash)
                .map_or(Version::Shown, |text| Version::Text(Arc::from(text)))
        };
        self.analyzed.insert(key, version.clone());
        Some(version)
    }
}

/// How to carry ranges computed from `from` onto `shown`'s text; `None` when no edit
/// separates them, or the content on disk can't be read to tell.
fn carry_onto(shown: &ShownFile, path: &Path, from: &Version) -> Option<OffsetMap> {
    let on_disk;
    let from = match from {
        Version::Shown => return None,
        Version::Text(text) => text,
        Version::Disk if shown.on_disk => return None,
        Version::Disk => {
            on_disk = crate::syntax::read_source_file(path).ok()?;
            on_disk.as_str()
        }
    };
    let text = shown.numbers.text();
    (from != text).then(|| OffsetMap::new(from, text))
}

/// The text shown for `path`: an open document's, else the file on disk (a workspace
/// file, or the stubs checkout in dev mode), else the embedded stub content keyed by
/// `path`, materialized to a deterministic path so the editor can open it.
fn load_shown_file<'a>(path: &Path, documents: Option<&'a HashMap<String, Document>>) -> Option<ShownFile<'a>> {
    if let Some(documents) = documents
        && let Some(uri) = abs_path_to_uri(path)
        && let Some(doc) = documents.get(uri.as_str())
    {
        return Some(ShownFile { uri, numbers: SafeLinePositions::new(&doc.text), on_disk: false, hash: Default::default() });
    }
    if path.exists() {
        let text = crate::syntax::read_source_file(path).ok()?;
        return Some(ShownFile { uri: abs_path_to_uri(path)?, numbers: SafeLinePositions::owned(text), on_disk: true, hash: Default::default() });
    }
    let rel_key = path.to_string_lossy();
    let content: &'static str = stub_file_contents().get(rel_key.as_ref())?;
    let tmp_dir = crate::lsp::stub_materialize_dir();
    // Best-effort: fall back to the computed path even if the write failed, so
    // an editor that already has the file (or a later retry) can still open it.
    let tmp_path = materialize_stub_file(&tmp_dir, &rel_key, content)
        .unwrap_or_else(|_| tmp_dir.join(&*rel_key));
    Some(ShownFile { uri: abs_path_to_uri(&tmp_path)?, numbers: SafeLinePositions::new(content), on_disk: true, hash: Default::default() })
}

/// Record, in the cross-file index, the text its positions in the just-opened
/// `path` index, if the index scanned the file from disk: its content now. A later
/// save changes the disk but not the index, whose positions in the file would
/// otherwise be read against the saved text.
pub(super) fn record_opened_source(ws: &WorkspaceState, path: &Path) {
    // Only workspace files the index reads have a scanned buffer.
    if ws.ws_file_scanned_buffers.contains_key(path) {
        ws.pre_globals.source_texts.record(path, || opened_content(ws, path));
    }
}

/// The content on disk of the open file `path`, sharing its scanned buffer when
/// they're the same.
pub(super) fn opened_content(ws: &WorkspaceState, path: &Path) -> Option<Arc<str>> {
    let on_disk = crate::syntax::read_source_file(path).ok()?;
    Some(match ws.ws_file_scanned_buffers.get(path) {
        Some(buffer) if **buffer == on_disk => Arc::clone(buffer),
        _ => Arc::from(on_disk),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory for a test's files.
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wowlua_locations_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open_doc(text: &str) -> Document {
        Document {
            text: text.to_string(), pending_text: None, analysis: None, tree: None, toc: None,
            plugin_diags: Vec::new(), dirty: false, ws_generation: 0, pending_line_delta: None,
            pending_edit_map: None, cached_diagnostics: None, stub_open_seq: 0, failure: None, ignored: false,
        }
    }

    /// An index whose positions in `path` were scanned from `source`.
    fn index_scanned_from(path: &Path, source: Option<&str>) -> PreResolvedGlobals {
        let mut index = PreResolvedGlobals::empty();
        if let Some(source) = source {
            index.source_texts = crate::pre_globals::SourceTexts::new(HashMap::from_iter([(path.to_path_buf(), Arc::from(source))]));
        }
        index
    }

    /// The location of the first `marker` in `text`, as the index records it.
    fn location_of(path: &Path, text: &str, marker: &str) -> crate::types::ExternalLocation {
        let start = text.find(marker).unwrap() as u32;
        crate::types::ExternalLocation { path: path.to_path_buf(), start, end: start + marker.len() as u32, ..Default::default() }
    }

    /// The range of the first `marker` in `text`, in UTF-16 positions.
    fn range_of(text: &str, marker: &str) -> Range {
        let numbers = SafeLinePositions::new(text);
        let start = text.find(marker).unwrap();
        numbers.lsp_range(start, start + marker.len(), false)
    }

    const SAVED: &str = "---@class Shape\nShape = {}\n\nfunction Shape:Reset()\n    -- Сброс: размеры по умолчанию\n    self.size = 0\nend\n\nfunction Shape:Area()\n    return 0\nend\n";

    /// The reported crash: the index scanned an open file's buffer, in which a method
    /// was deleted; its positions there, read against the saved file, landed inside
    /// the Cyrillic comment of the deleted method.
    #[test]
    fn a_location_in_an_unsaved_buffer_is_read_against_the_buffer() {
        let dir = temp_dir("unsaved_buffer");
        let path = dir.join("Shape.lua");
        std::fs::write(&path, SAVED).unwrap();
        let buffer = SAVED.replace("function Shape:Reset()\n    -- Сброс: размеры по умолчанию\n    self.size = 0\nend\n\n", "");
        let uri = abs_path_to_uri(&path).unwrap();
        let documents = HashMap::from_iter([(uri.to_string(), open_doc(&buffer))]);
        let index = index_scanned_from(&path, Some(&buffer));

        let area = location_of(&path, &buffer, "function Shape:Area()\n    return 0\nend");
        let location = LocationResolver::with_documents(&documents).resolve(&area, &index).unwrap();
        assert_eq!(location.uri, uri);
        assert_eq!(location.range, range_of(&buffer, "function Shape:Area()\n    return 0\nend"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The index scanned the file from disk, and the open buffer moved its code since:
    /// the location is carried through the edit onto the buffer.
    #[test]
    fn a_location_scanned_from_disk_is_carried_onto_the_open_buffer() {
        let dir = temp_dir("disk_to_buffer");
        let path = dir.join("Shape.lua");
        std::fs::write(&path, SAVED).unwrap();
        let buffer = format!("-- Фигура\n{}", SAVED.replace("    self.size = 0\n", "    self.size = 0\n    self.color = nil\n"));
        let documents = HashMap::from_iter([(abs_path_to_uri(&path).unwrap().to_string(), open_doc(&buffer))]);
        let index = index_scanned_from(&path, None);

        let mut locations = LocationResolver::with_documents(&documents);
        for marker in ["---@class Shape", "function Shape:Reset", "function Shape:Area()\n    return 0\nend"] {
            let location = locations.resolve(&location_of(&path, SAVED, marker), &index).unwrap();
            assert_eq!(location.range, range_of(&buffer, marker), "{marker}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The index scanned an earlier buffer of the open file (no rebuild since: the
    /// edits moved code without changing what it declares).
    #[test]
    fn a_location_scanned_from_an_earlier_buffer_is_carried_onto_the_current_one() {
        let dir = temp_dir("buffer_to_buffer");
        let path = dir.join("Shape.lua");
        std::fs::write(&path, "").unwrap();
        let scanned = SAVED.replace("function Shape:Reset", "-- первый\nfunction Shape:Reset");
        let buffer = SAVED.replace("    return 0\n", "    -- площадь\n    return 0\n").replace("\n\nfunction Shape:Area", "\n\n\n\nfunction Shape:Area");
        let documents = HashMap::from_iter([(abs_path_to_uri(&path).unwrap().to_string(), open_doc(&buffer))]);
        let index = index_scanned_from(&path, Some(&scanned));

        let location = LocationResolver::with_documents(&documents)
            .resolve(&location_of(&path, &scanned, "function Shape:Area()"), &index)
            .unwrap();
        assert_eq!(location.range, range_of(&buffer, "function Shape:Area()"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file closed with its edits discarded, which the index scanned while open:
    /// the location is carried from that buffer onto the file on disk.
    #[test]
    fn a_location_in_a_discarded_buffer_is_carried_onto_the_file_on_disk() {
        let dir = temp_dir("buffer_to_disk");
        let path = dir.join("Shape.lua");
        std::fs::write(&path, SAVED).unwrap();
        let discarded = SAVED.replace("Shape = {}\n", "Shape = {}\n-- временно\n-- ещё\n");
        let documents = HashMap::default();
        let index = index_scanned_from(&path, Some(&discarded));

        let location = LocationResolver::with_documents(&documents)
            .resolve(&location_of(&path, &discarded, "function Shape:Area"), &index)
            .unwrap();
        assert_eq!(location.uri, abs_path_to_uri(&path).unwrap());
        assert_eq!(location.range, range_of(SAVED, "function Shape:Area"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Offsets the text shown doesn't fit — past its end, inside a multi-byte
    /// character — resolve without panicking, whatever version they came from.
    #[test]
    fn offsets_that_do_not_fit_the_shown_text_do_not_panic() {
        let dir = temp_dir("unfit");
        let path = dir.join("Shape.lua");
        std::fs::write(&path, SAVED).unwrap();
        let documents = HashMap::from_iter([(abs_path_to_uri(&path).unwrap().to_string(), open_doc(SAVED))]);
        let mut locations = LocationResolver::with_documents(&documents);
        let inside = SAVED.find("Сброс").unwrap() as u32 + 1;
        for from in [None, Some(Arc::from(SAVED)), Some(Arc::from("short"))] {
            for (start, end) in [(inside, inside + 2), (inside, 10_000), (10_000, 20_000)] {
                assert!(locations.resolve_range(&path, start, end, from.clone()).is_some());
                assert!(locations.carry_offset(&path, start, from.clone()).is_some());
            }
        }
        let location = locations.resolve_range(&path, inside, inside + 2, None).unwrap();
        assert_eq!(location.range.start, range_of(SAVED, "Сброс").start);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A location an analysis found is in the version of the file it read, which the
    /// resolver finds by the hash the location records: the text shown, an open
    /// document's buffer not analyzed yet, its content on disk, or — for a CRLF file
    /// IntelliJ held with LF line breaks and has closed since — that content with LF
    /// endings. One whose version is gone is read against the text shown.
    #[test]
    fn an_analyzed_location_is_carried_from_the_version_it_was_found_in() {
        let dir = temp_dir("analyzed_versions");
        let path = dir.join("Shape.lua");
        let lf = SAVED.to_string();
        let crlf = lf.replace('\n', "\r\n");
        std::fs::write(&path, &crlf).unwrap();
        let pending = format!("-- новая строка\n-- ещё одна\n{lf}");
        let uri = abs_path_to_uri(&path).unwrap();
        let mut doc = open_doc(&lf);
        doc.pending_text = Some(pending.clone());
        let open = HashMap::from_iter([(uri.to_string(), doc)]);
        let closed = HashMap::default();
        let index = PreResolvedGlobals::empty();
        let area = |text: &str| {
            let mut loc = location_of(&path, text, "function Shape:Area");
            loc.analyzed_in = Some(crate::types::text_hash(text));
            loc
        };
        let gone = {
            let mut loc = location_of(&path, &lf, "function Shape:Area");
            loc.analyzed_in = Some(crate::types::text_hash("a version no longer at hand"));
            loc
        };
        let want = |text: &str| range_of(text, "function Shape:Area");

        let mut locations = LocationResolver::with_documents(&open);
        for found_in in [&lf, &pending, &crlf] {
            assert_eq!(locations.resolve(&area(found_in), &index).unwrap().range, want(&lf), "open, found in {found_in:?}");
        }
        assert_eq!(locations.resolve(&gone, &index).unwrap().range, want(&lf));

        let mut locations = LocationResolver::with_documents(&closed);
        for found_in in [&lf, &crlf] {
            assert_eq!(locations.resolve(&area(found_in), &index).unwrap().range, want(&crlf), "closed, found in {found_in:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A byte offset is carried like a range's start: onto the same text in the
    /// buffer shown.
    #[test]
    fn offsets_are_carried_onto_the_open_buffer() {
        let dir = temp_dir("offset");
        let path = dir.join("Shape.lua");
        std::fs::write(&path, SAVED).unwrap();
        let buffer = SAVED.replace("function Shape:Reset()\n    -- Сброс: размеры по умолчанию\n    self.size = 0\nend\n\n", "");
        let documents = HashMap::from_iter([(abs_path_to_uri(&path).unwrap().to_string(), open_doc(&buffer))]);
        let offset = LocationResolver::with_documents(&documents)
            .carry_offset(&path, SAVED.find("Area").unwrap() as u32, None)
            .unwrap();
        assert_eq!(offset as usize, buffer.find("Area").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opening a file the index scanned from disk records its content then, so a
    /// later save doesn't change what the index's positions are read against. A
    /// record already there — the buffer the index scanned — is kept.
    #[test]
    fn opening_a_file_records_what_the_index_scanned() {
        let dir = temp_dir("record_open");
        let (shape, other) = (dir.join("Shape.lua"), dir.join("Other.lua"));
        std::fs::write(&shape, SAVED).unwrap();
        std::fs::write(&other, "local x = 1\n").unwrap();
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        let buffer: Arc<str> = Arc::from(SAVED);
        ws.ws_file_scanned_buffers.insert(shape.clone(), Arc::clone(&buffer));
        record_opened_source(&ws, &shape);
        let recorded = ws.pre_globals.source_texts.get(&shape).expect("the opened file's content is recorded");
        assert!(Arc::ptr_eq(&recorded, &buffer), "a buffer equal to the disk is shared, not copied");

        std::fs::write(&shape, "-- saved later\n").unwrap();
        record_opened_source(&ws, &shape);
        assert_eq!(&*ws.pre_globals.source_texts.get(&shape).unwrap(), SAVED, "the first record stays");

        // A file the workspace doesn't read (no scanned buffer) records nothing.
        record_opened_source(&ws, &other);
        assert!(ws.pre_globals.source_texts.get(&other).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A display refresh builds its index on a background thread from a snapshot of
    /// the scans. A file opened meanwhile was scanned for it from disk, as for the
    /// index it replaces, so the content recorded when it was opened carries over.
    /// One closed before the snapshot was rescanned from disk, so the buffer the old
    /// index scanned doesn't — not even when the file is reopened during the build,
    /// which leaves the old index's record of that buffer in place.
    #[test]
    fn a_display_refresh_keeps_what_files_opened_during_it_recorded() {
        const OTHER: &str = "local other = 1\n";
        let (dir, mut ws) = workspace("display_refresh", &[("Parent.lua", PARENT), ("Child.lua", CHILD), ("Other.lua", OTHER)]);
        let (parent, child, other) = (dir.join("Parent.lua"), dir.join("Child.lua"), dir.join("Other.lua"));
        ws.pre_globals.source_texts.record(&child, || Some(Arc::from("-- a buffer closed since")));
        ws.pre_globals.source_texts.record(&other, || Some(Arc::from("-- a buffer closed since, then reopened")));

        let (tx, rx) = crossbeam_channel::unbounded();
        spawn_display_refresh(&mut ws, tx, crossbeam_channel::unbounded().0);
        for (path, text) in [(&parent, PARENT), (&other, OTHER)] {
            ws.ws_file_scanned_buffers.insert(path.clone(), Arc::from(text));
            record_opened_source(&ws, path);
        }
        let old = Arc::clone(&ws.pre_globals);
        let result = rx.recv_timeout(Duration::from_secs(60)).expect("display refresh result");
        install_display_refresh(result, &mut HashMap::default(), &mut ws, &ClientSupport::default());

        assert!(!Arc::ptr_eq(&old, &ws.pre_globals), "the refreshed index is installed");
        assert_eq!(ws.pre_globals.source_texts.get(&parent).as_deref(), Some(PARENT));
        assert!(ws.pre_globals.source_texts.get(&child).is_none());
        assert_eq!(ws.pre_globals.source_texts.get(&other).as_deref(), Some(OTHER));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Through the main loop ────────────────────────────────────────────────

    const PARENT: &str = "---@class Parent\nParent = {}\n\nfunction Parent:Setup()\n    -- Подготовка: состояние по умолчанию\n    self.ready = true\nend\n\nfunction Parent:Describe()\n    return \"parent\"\nend\n";
    const CHILD: &str = "---@class Child : Parent\nChild = {}\n\nfunction Child:Describe()\n    return Parent.Describe(self)\nend\n";

    /// A client of the real main loop over an in-memory connection.
    struct Client {
        connection: Connection,
        next_id: std::cell::Cell<i32>,
    }

    impl Client {
        fn request(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
            self.next_id.set(self.next_id.get() + 1);
            let id = RequestId::from(self.next_id.get());
            self.connection.sender.send(Message::Request(Request::new(id.clone(), method.to_string(), params))).unwrap();
            loop {
                match self.connection.receiver.recv_timeout(Duration::from_secs(30)).expect("server response") {
                    Message::Response(r) if r.id == id => return r.response_result.unwrap_or_default(),
                    _ => {}
                }
            }
        }

        fn notify(&self, method: &str, params: serde_json::Value) {
            self.connection.sender.send(Message::Notification(Notification::new(method.to_string(), params))).unwrap();
        }

        fn open(&self, uri: &lsp_types::Uri, text: &str) {
            self.notify("textDocument/didOpen", serde_json::json!({
                "textDocument": { "uri": uri, "languageId": "lua", "version": 1, "text": text },
            }));
        }

        fn change(&self, uri: &lsp_types::Uri, text: &str) {
            self.notify("textDocument/didChange", serde_json::json!({
                "textDocument": { "uri": uri, "version": 2 },
                "contentChanges": [{ "text": text }],
            }));
        }

        /// Wait for the server to have analyzed `uri`'s text, by the line its
        /// document symbols put `Describe` on.
        fn wait_for_describe_on(&self, uri: &lsp_types::Uri, line: u64) {
            fn describe_line(symbols: &serde_json::Value) -> Option<u64> {
                symbols.as_array()?.iter().find_map(|symbol| {
                    if symbol["name"].as_str().is_some_and(|name| name.ends_with("Describe")) {
                        symbol["range"]["start"]["line"].as_u64()
                    } else {
                        describe_line(&symbol["children"])
                    }
                })
            }
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                let symbols = self.request("textDocument/documentSymbol", serde_json::json!({ "textDocument": { "uri": uri } }));
                if describe_line(&symbols) == Some(line) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("{} was never analyzed with Describe on line {line}", uri.as_str());
        }

        /// Ask `f` until it answers, for up to 30 seconds.
        fn poll<T>(&self, what: &str, mut f: impl FnMut() -> Option<T>) -> T {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                if let Some(answer) = f() {
                    return answer;
                }
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        fn close(&self, uri: &lsp_types::Uri) {
            self.notify("textDocument/didClose", serde_json::json!({ "textDocument": { "uri": uri } }));
        }

        /// The single definition at `line:character` of `uri`.
        fn definition(&self, uri: &lsp_types::Uri, line: u32, character: u32) -> Location {
            let result = self.request("textDocument/definition", serde_json::json!({
                "textDocument": { "uri": uri }, "position": { "line": line, "character": character },
            }));
            let GotoDefinitionResponse::Scalar(location) = serde_json::from_value(result.clone()).unwrap() else {
                panic!("one definition: {result}")
            };
            location
        }

        /// The location the "overrides Parent" lens of `uri` leads to.
        fn overrides_target(&self, uri: &lsp_types::Uri) -> Location {
            let lenses = self.request("textDocument/codeLens", serde_json::json!({ "textDocument": { "uri": uri } }));
            let lens = lenses.as_array().unwrap().iter()
                .find(|lens| lens["command"]["title"] == "overrides Parent")
                .unwrap_or_else(|| panic!("no overrides lens in {lenses}"));
            let targets: Vec<Location> = serde_json::from_value(lens["command"]["arguments"][2].clone()).unwrap();
            assert_eq!(targets.len(), 1, "{targets:?}");
            targets.into_iter().next().unwrap()
        }
    }

    /// `files` (name and text), saved, and a scanned workspace of them. Returns the dir
    /// and the workspace.
    fn workspace(tag: &str, files: &[(&str, &str)]) -> (PathBuf, WorkspaceState) {
        let dir = temp_dir(tag);
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let mut ws = WorkspaceState::for_test(Some(dir.clone()));
        rescan_workspace_from_disk(&mut HashMap::default(), &mut ws);
        (dir, ws)
    }

    /// The parent and child files, saved, and a scanned workspace of them. Returns the
    /// dir, the parent's and child's URIs and the workspace.
    fn parent_child_workspace(tag: &str) -> (PathBuf, lsp_types::Uri, lsp_types::Uri, WorkspaceState) {
        let (dir, ws) = workspace(tag, &[("Parent.lua", PARENT), ("Child.lua", CHILD)]);
        let parent = abs_path_to_uri(&dir.join("Parent.lua")).unwrap();
        let child = abs_path_to_uri(&dir.join("Child.lua")).unwrap();
        (dir, parent, child, ws)
    }

    /// Run the main loop over `ws` while `drive` plays the client, then shut it down.
    fn with_server<T: Send + 'static>(ws: WorkspaceState, drive: impl FnOnce(&Client) -> T + Send + 'static) -> T {
        let (server, connection) = Connection::memory();
        let driver = std::thread::spawn(move || {
            let client = Client { connection, next_id: std::cell::Cell::new(0) };
            let result = drive(&client);
            client.request("shutdown", serde_json::Value::Null);
            result
        });
        main_loop(server, ws, ClientSupport::default()).unwrap();
        driver.join().unwrap()
    }

    /// The release-audit crash: in an unsaved buffer, deleting the parent's first
    /// method (and adding a line above the class) moves everything after it; the
    /// locations other files lead to there were read against the saved file, landing
    /// inside the deleted method's Cyrillic comment, which killed the server. Every
    /// cross-file location into the parent now lands in its buffer.
    #[test]
    fn locations_into_an_unsaved_buffer_land_in_the_buffer() {
        let (dir, parent, child, ws) = parent_child_workspace("unsaved_parent");
        let edited = format!(
            "-- Базовый класс\n{}",
            PARENT.replace("function Parent:Setup()\n    -- Подготовка: состояние по умолчанию\n    self.ready = true\nend\n\n", ""),
        );
        let (parent_for_server, child_for_server, edited_for_server) = (parent.clone(), child.clone(), edited.clone());
        let results = with_server(ws, move |client| {
            let (parent, child) = (&parent_for_server, &child_for_server);
            client.open(parent, PARENT);
            client.open(child, CHILD);
            client.change(parent, &edited_for_server);
            client.wait_for_describe_on(parent, 4);

            let lens_target = client.overrides_target(child);
            let definition = client.request("textDocument/definition", serde_json::json!({
                "textDocument": { "uri": child }, "position": { "line": 4, "character": 19 },
            }));
            let symbols = client.request("workspace/symbol", serde_json::json!({ "query": "Parent:Describe" }));
            let supertypes = {
                let items = client.request("textDocument/prepareTypeHierarchy", serde_json::json!({
                    "textDocument": { "uri": child }, "position": { "line": 0, "character": 11 },
                }));
                client.request("typeHierarchy/supertypes", serde_json::json!({ "item": items[0] }))
            };
            // Outgoing calls of `Child:Describe`: the item for the parent's `Describe`
            // stores an offset the incoming/outgoing requests look it up at, in the
            // parent's buffer.
            let child_item = client.request("textDocument/prepareCallHierarchy", serde_json::json!({
                "textDocument": { "uri": child }, "position": { "line": 3, "character": 16 },
            }));
            let outgoing = client.request("callHierarchy/outgoingCalls", serde_json::json!({ "item": child_item[0] }));
            let parent_item = outgoing.as_array().unwrap().iter()
                .find(|call| call["to"]["uri"] == parent.as_str())
                .unwrap_or_else(|| panic!("Child:Describe calls into Parent.lua: {outgoing}"))["to"].clone();
            (lens_target, definition, symbols, supertypes, parent_item)
        });
        let (lens_target, definition, symbols, supertypes, parent_item) = results;

        let describe = range_of(&edited, "function Parent:Describe()\n    return \"parent\"\nend");
        assert_eq!(lens_target, Location { uri: parent.clone(), range: describe });

        let definition: GotoDefinitionResponse = serde_json::from_value(definition).unwrap();
        let GotoDefinitionResponse::Scalar(definition) = definition else { panic!("one definition: {definition:?}") };
        assert_eq!(definition.uri, parent);
        assert_eq!(definition.range.start.line, describe.start.line, "{definition:?}");

        let symbols: Vec<SymbolInformation> = serde_json::from_value(symbols).unwrap();
        let symbol = symbols.iter().find(|s| s.name == "Parent:Describe").unwrap_or_else(|| panic!("{symbols:?}"));
        assert_eq!(symbol.location.uri, parent);
        assert_eq!(symbol.location.range.start.line, describe.start.line, "{symbol:?}");

        let supertypes: Vec<TypeHierarchyItem> = serde_json::from_value(supertypes).unwrap();
        let [parent_class] = supertypes.as_slice() else { panic!("one supertype: {supertypes:?}") };
        assert_eq!((parent_class.name.as_str(), &parent_class.uri), ("Parent", &parent));
        assert_eq!(parent_class.range.start.line, 1, "the class moved down a line: {parent_class:?}");

        let parent_item: CallHierarchyItem = serde_json::from_value(parent_item).unwrap();
        assert_eq!(parent_item.range.start.line, describe.start.line, "{parent_item:?}");
        let offset = parent_item.data.as_ref().unwrap()["offset"].as_u64().unwrap() as usize;
        assert!(
            edited[offset..].starts_with("function Parent:Describe()") || edited[offset..].starts_with("Describe()"),
            "the stored offset is the definition in the buffer: {offset}",
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An edit that only moves code doesn't rebuild the index, so its positions in the
    /// file stay those of the text it scanned; they're carried onto the buffer. Saving
    /// the edit doesn't change that: the index still holds the old positions.
    #[test]
    fn locations_follow_code_an_edit_moved_without_a_rebuild() {
        let (dir, parent, child, ws) = parent_child_workspace("moved_parent");
        let edited = PARENT.replace("    self.ready = true\n", "    self.ready = true\n    -- ещё одна строка\n\n");
        let parent_path = dir.join("Parent.lua");
        let (parent_for_server, child_for_server, edited_for_server) = (parent.clone(), child.clone(), edited.clone());
        let (before_save, after_save) = with_server(ws, move |client| {
            let (parent, child) = (&parent_for_server, &child_for_server);
            client.open(parent, PARENT);
            client.open(child, CHILD);
            client.change(parent, &edited_for_server);
            client.wait_for_describe_on(parent, 10);
            let before_save = client.overrides_target(child);
            std::fs::write(&parent_path, &edited_for_server).unwrap();
            client.notify("textDocument/didSave", serde_json::json!({ "textDocument": { "uri": parent } }));
            let after_save = client.overrides_target(child);
            (before_save, after_save)
        });
        let describe = Location { uri: parent, range: range_of(&edited, "function Parent:Describe()\n    return \"parent\"\nend") };
        assert_eq!(before_save, describe);
        assert_eq!(after_save, describe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The definition of a field of a table another file's function returns is found
    /// by analyzing that file, in the text it holds for it, not in the text the index
    /// scanned. An edit in the function body changes no declaration, so the index
    /// keeps its old text while the analysis reads the new one: the location must not
    /// be carried through the edit a second time, saved or not.
    #[test]
    fn analyzed_field_definitions_are_read_in_the_text_analyzed() {
        const MAKER: &str = "function MakePoint()\n    return { x = 1, y = 2 }\nend\n";
        const USER: &str = "local p = MakePoint()\nprint(p.x)\n";
        let (dir, ws) = workspace("analyzed_field", &[("Maker.lua", MAKER), ("User.lua", USER)]);
        let (maker, user) = (abs_path_to_uri(&dir.join("Maker.lua")).unwrap(), abs_path_to_uri(&dir.join("User.lua")).unwrap());
        let edited = "function MakePoint()\n    -- первая строка\n    -- вторая строка\n    return { x = 1, y = 2, z = 3 }\nend\n";
        let maker_path = dir.join("Maker.lua");
        let (maker_for_server, user_for_server) = (maker.clone(), user.clone());
        let (before_save, after_save) = with_server(ws, move |client| {
            let (maker, user) = (&maker_for_server, &user_for_server);
            client.open(maker, MAKER);
            client.open(user, USER);
            client.change(maker, edited);
            // Wait for the reader to be analyzed against the edit: `p` has `z`.
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let hover = client.request("textDocument/hover", serde_json::json!({
                    "textDocument": { "uri": user }, "position": { "line": 0, "character": 6 },
                }));
                if hover["contents"]["value"].as_str().is_some_and(|value| value.contains("z:")) {
                    break;
                }
                assert!(Instant::now() < deadline, "the reader never saw the edit: {hover}");
                std::thread::sleep(Duration::from_millis(50));
            }
            let before_save = client.definition(user, 1, 8);
            std::fs::write(&maker_path, edited).unwrap();
            client.notify("textDocument/didSave", serde_json::json!({ "textDocument": { "uri": maker } }));
            (before_save, client.definition(user, 1, 8))
        });
        let x = range_of(edited, "x = 1").start;
        for location in [before_save, after_save] {
            assert_eq!(location.uri, maker);
            assert_eq!(location.range.start, x, "{location:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn crlf(text: &str) -> String {
        text.replace('\n', "\r\n")
    }

    /// IntelliJ holds a file saved with CRLF endings with LF ones, so opening or
    /// closing it unedited changes nothing other files read and redoes none of their
    /// analyses. The field definitions they harvested from it are offsets into the
    /// text the harvest read — the CRLF file while it was closed, the LF buffer while
    /// it was open — which once landed a byte off per line above them in the other.
    #[test]
    fn harvested_definitions_follow_a_crlf_file_opened_and_closed() {
        const MAKER: &str = "function MakePoint()\n    -- one\n    -- two\n    -- three\n    return { x = 1, y = 2 }\nend\n";
        const USER: &str = "local p = MakePoint()\nprint(p.x)\nlocal g = OTHER_GLOBAL\n";
        let files = [("Maker.lua", crlf(MAKER)), ("User.lua", USER.to_string()), ("Other.lua", "local other = 1\n".to_string())];
        let (dir, ws) = workspace("crlf_harvest", &files.each_ref().map(|(name, text)| (*name, text.as_str())));
        let uri = |name: &str| abs_path_to_uri(&dir.join(name)).unwrap();
        let (maker, user, other) = (uri("Maker.lua"), uri("User.lua"), uri("Other.lua"));
        let maker_for_server = maker.clone();
        let found = with_server(ws, move |client| {
            let maker = &maker_for_server;
            let mut found = Vec::new();
            client.open(&user, USER);
            found.push(("closed, harvested from disk", client.definition(&user, 1, 8)));
            client.open(maker, MAKER);
            found.push(("opened, harvested from disk", client.definition(&user, 1, 8)));
            // A new global rebuilds the index, so the reader harvests again, from the
            // buffer, once it's analyzed against the rebuilt index.
            client.open(&other, "OTHER_GLOBAL = 1\n");
            client.poll("the reader's analysis against the rebuilt index", || {
                let hover = client.request("textDocument/hover", serde_json::json!({
                    "textDocument": { "uri": user }, "position": { "line": 2, "character": 6 },
                }));
                hover["contents"]["value"].as_str().is_some_and(|value| value.contains("number")).then_some(())
            });
            found.push(("open, harvested from the buffer", client.definition(&user, 1, 8)));
            client.close(maker);
            found.push(("closed, harvested from the buffer", client.definition(&user, 1, 8)));
            found
        });
        let x = Location { uri: maker, range: range_of(MAKER, "x = 1") };
        for (when, location) in found {
            assert_eq!(location, x, "{when}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A CRLF file closed unedited from IntelliJ's LF buffer: its scan positions were
    /// the buffer's, so a rebuild while it was closed put them in the index as if they
    /// were offsets into the file on disk, landing locations into it a byte early per
    /// line above them — closed, and once reopened.
    #[test]
    fn closing_a_crlf_file_takes_its_positions_from_disk() {
        let child = format!("{CHILD}local g = OTHER_GLOBAL\n");
        let (dir, ws) = workspace("crlf_close", &[("Parent.lua", &crlf(PARENT)), ("Child.lua", &child), ("Other.lua", "local other = 1\n")]);
        let uri = |name: &str| abs_path_to_uri(&dir.join(name)).unwrap();
        let (parent, child_uri, other) = (uri("Parent.lua"), uri("Child.lua"), uri("Other.lua"));
        let (parent_for_server, child_for_server) = (parent.clone(), child_uri.clone());
        let (closed, reopened) = with_server(ws, move |client| {
            let (parent, child_uri) = (&parent_for_server, &child_for_server);
            client.open(parent, PARENT);
            client.open(child_uri, &child);
            client.close(parent);
            // A new global rebuilds the index while the parent is closed; the child is
            // analyzed against it once its `g` reads the global.
            client.open(&other, "OTHER_GLOBAL = 1\n");
            client.poll("the child's analysis against the rebuilt index", || {
                let hover = client.request("textDocument/hover", serde_json::json!({
                    "textDocument": { "uri": child_uri }, "position": { "line": 6, "character": 6 },
                }));
                hover["contents"]["value"].as_str().is_some_and(|value| value.contains("number")).then_some(())
            });
            let closed = client.overrides_target(child_uri);
            client.open(parent, PARENT);
            (closed, client.overrides_target(child_uri))
        });
        let describe = Location { uri: parent, range: range_of(PARENT, "function Parent:Describe()\n    return \"parent\"\nend") };
        assert_eq!(closed, describe);
        assert_eq!(reopened, describe);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
