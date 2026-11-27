//! Reading a file's bytes as the text the analysis, and the editor, work on.
//!
//! The game loads a file whatever its bytes: a `.lua` or `.toc` saved in a legacy
//! code page (a `©` in a comment, an accented author name) loads like any other, so
//! what it defines is real. Its bytes that aren't UTF-8 are read leniently, each
//! maximal invalid sequence as one U+FFFD — what VS Code (the WHATWG decoder) and
//! IntelliJ (Java's) show for a file they open as UTF-8 — so positions computed
//! from the text are those of the text the editor holds.
//!
//! A byte order mark is never content. Editors drop it before sending a file's
//! text, so it is dropped here too: kept, it would push every offset on the first
//! line one character right of where the editor has it, and hide whatever the
//! first line starts with (a `.toc`'s `## Interface:`).

use std::io;
use std::path::{Path, PathBuf};

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// Read a file the game loads (`.lua`, `.toc`, `.xml`) as text: see the module
/// docs. Fails, besides on an I/O error, on UTF-16 text ([`Utf16Text`]), which
/// reads as garbage as UTF-8.
pub fn read_source_file(path: &Path) -> io::Result<String> {
    decode_source(read_file(path)?)
}

/// `path`'s bytes, if it is a regular file. A workspace can name anything with a
/// source file's name: a FIFO would block the read forever, and a link to
/// `/dev/zero` never ends.
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "it is not a regular file"));
    }
    std::fs::read(path)
}

/// [`read_source_file`] on bytes already read.
pub fn decode_source(bytes: Vec<u8>) -> io::Result<String> {
    if utf16_order(&bytes).is_some() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, Utf16Text));
    }
    Ok(decode_utf8_leniently(without_utf8_bom(bytes)))
}

/// Read a file only wowlua-ls reads (`.wowluarc.json`) as text: as
/// [`read_source_file`], except that UTF-16 text (told by its byte order mark) is
/// decoded, which is what Windows PowerShell writes by default.
pub fn read_text_file(path: &Path) -> io::Result<String> {
    Ok(decode_text(read_file(path)?))
}

/// [`read_text_file`] on bytes already read.
pub fn decode_text(bytes: Vec<u8>) -> String {
    match utf16_order(&bytes) {
        Some(order) => decode_utf16(&bytes[2..], order),
        None => decode_utf8_leniently(without_utf8_bom(bytes)),
    }
}

/// Why a file the game loads can't be read as text: it is UTF-16, which neither
/// reads as UTF-8 nor is what the game reads addon files as.
#[derive(Debug)]
pub struct Utf16Text;

impl std::fmt::Display for Utf16Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("it is saved as UTF-16; save it as UTF-8")
    }
}

impl std::error::Error for Utf16Text {}

/// A file a scan found but couldn't read, and why. What it declares is missing
/// from every other file, so the user is told rather than left to infer it from
/// the diagnostics that leaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableFile {
    pub path: PathBuf,
    pub reason: String,
}

impl UnreadableFile {
    /// `path`, whose read failed with `error`, if it is there: a file deleted since
    /// its directory was listed isn't one that couldn't be read, nor is a config
    /// looked for in a directory the user can't enter (which fails as denied, not
    /// missing, though nothing may be there).
    pub fn from_error(path: &Path, error: &io::Error) -> Option<Self> {
        (error.kind() != io::ErrorKind::NotFound && path.symlink_metadata().is_ok())
            .then(|| UnreadableFile { path: path.to_path_buf(), reason: error.to_string() })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ByteOrder {
    Little,
    Big,
}

/// The byte order of UTF-16 text, by its byte order mark. Neither `FF FE` nor
/// `FE FF` can start UTF-8.
fn utf16_order(bytes: &[u8]) -> Option<ByteOrder> {
    match bytes {
        [0xFF, 0xFE, ..] => Some(ByteOrder::Little),
        [0xFE, 0xFF, ..] => Some(ByteOrder::Big),
        _ => None,
    }
}

fn without_utf8_bom(mut bytes: Vec<u8>) -> Vec<u8> {
    if bytes.starts_with(UTF8_BOM) {
        bytes.drain(..UTF8_BOM.len());
    }
    bytes
}

/// `bytes` as UTF-8, each maximal sequence that isn't replaced by one U+FFFD.
fn decode_utf8_leniently(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// UTF-16 code units in `order` (past the byte order mark) as text, an unpaired
/// surrogate or a trailing odd byte read as U+FFFD.
fn decode_utf16(bytes: &[u8], order: ByteOrder) -> String {
    let units = bytes.chunks_exact(2).map(|pair| match order {
        ByteOrder::Little => u16::from_le_bytes([pair[0], pair[1]]),
        ByteOrder::Big => u16::from_be_bytes([pair[0], pair[1]]),
    });
    let mut text: String = char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if bytes.len() % 2 == 1 {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(bytes: &[u8]) -> String {
        decode_source(bytes.to_vec()).expect("readable")
    }

    #[test]
    fn utf8_is_read_unchanged() {
        assert_eq!(source(b"local L = 5"), "local L = 5");
        assert_eq!(source("-- \u{a9} Jos\u{e9}\nX = 1".as_bytes()), "-- \u{a9} Jos\u{e9}\nX = 1");
        assert_eq!(source(b""), "");
    }

    #[test]
    fn strips_only_a_leading_utf8_bom() {
        assert_eq!(source(b"\xEF\xBB\xBFlocal L = 5"), "local L = 5");
        assert_eq!(source(b"\xEF\xBB\xBF"), "");
        // A U+FEFF past the start is content (a zero-width no-break space).
        assert_eq!(source("a\u{FEFF}b".as_bytes()), "a\u{FEFF}b");
        // Only the first is the mark.
        assert_eq!(source(b"\xEF\xBB\xBF\xEF\xBB\xBFx"), "\u{FEFF}x");
    }

    /// Each maximal sequence that isn't UTF-8 becomes one U+FFFD, as the editors
    /// decode it, and everything around it is kept: a Latin-1 `©` or `é` is a
    /// single byte that can't start (or, `é` followed by ASCII, complete) a UTF-8
    /// sequence.
    #[test]
    fn bytes_that_are_not_utf8_read_as_replacement_characters() {
        assert_eq!(source(b"-- \xA9 2010 Jos\xE9\nX = 1"), "-- \u{FFFD} 2010 Jos\u{FFFD}\nX = 1");
        // A lead byte and the continuation byte it may take, then ASCII: one
        // maximal invalid sequence, one character (`é»` in Latin-1).
        assert_eq!(source(b"a\xE9\xBBb"), "a\u{FFFD}b");
        // Bytes no UTF-8 sequence contains are each their own.
        assert_eq!(source(b"\xFC\xF6"), "\u{FFFD}\u{FFFD}");
        // Valid UTF-8 beside them is read as UTF-8.
        assert_eq!(source("\u{e9}\u{FFFD}".as_bytes()), "\u{e9}\u{FFFD}");
        assert_eq!(source(b"\xC3\xA9\xE9"), "\u{e9}\u{FFFD}");
        // With a byte order mark too.
        assert_eq!(source(b"\xEF\xBB\xBF\xA9X"), "\u{FFFD}X");
    }

    #[test]
    fn utf16_source_is_refused_with_why() {
        for bytes in [&b"\xFF\xFEX\x00"[..], b"\xFE\xFF\x00X"] {
            let error = decode_source(bytes.to_vec()).expect_err("UTF-16 isn't read as UTF-8");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), "it is saved as UTF-16; save it as UTF-8");
        }
    }

    #[test]
    fn text_files_may_be_utf16() {
        assert_eq!(decode_text(b"\xFF\xFE{\x00}\x00".to_vec()), "{}");
        assert_eq!(decode_text(b"\xFE\xFF\x00{\x00}".to_vec()), "{}");
        // Beyond the BMP: a surrogate pair.
        assert_eq!(decode_text(b"\xFF\xFE\x3D\xD8\x00\xDE".to_vec()), "\u{1F600}");
        // An unpaired surrogate, a trailing odd byte.
        assert_eq!(decode_text(b"\xFF\xFE\x3D\xD8a\x00".to_vec()), "\u{FFFD}a");
        assert_eq!(decode_text(b"\xFF\xFEa\x00b".to_vec()), "a\u{FFFD}");
        // Otherwise as source.
        assert_eq!(decode_text(b"\xEF\xBB\xBF{\"a\": \"\xE9\"}".to_vec()), "{\"a\": \"\u{FFFD}\"}");
    }

    #[test]
    fn a_missing_file_is_not_unreadable() {
        let dir = std::env::temp_dir().join(format!("wowlua_source_text_missing_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let there = dir.join("There.lua");
        std::fs::write(&there, "").unwrap();
        let gone = io::Error::from(io::ErrorKind::NotFound);
        assert_eq!(UnreadableFile::from_error(&there, &gone), None);
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(UnreadableFile::from_error(&dir.join("Missing.lua"), &denied), None);
        let unreadable = UnreadableFile::from_error(&there, &denied).expect("reported");
        assert_eq!(unreadable.path, there);
        assert_eq!(unreadable.reason, denied.to_string());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A source file that isn't a regular file is refused at once, not read: a link
    /// to `/dev/zero` never ends, and a FIFO blocks until something writes to it.
    #[cfg(unix)]
    #[test]
    fn only_regular_files_are_read() {
        let dir = std::env::temp_dir().join(format!("wowlua_source_text_special_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zero = dir.join("Zero.lua");
        std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
        let fifo = dir.join("Fifo.lua");
        let made_fifo = std::process::Command::new("mkfifo").arg(&fifo).status().is_ok_and(|s| s.success());
        let config = dir.join(".wowluarc.json");
        std::os::unix::fs::symlink("/dev/zero", &config).unwrap();
        for path in [Some(&zero), made_fifo.then_some(&fifo)].into_iter().flatten() {
            let error = read_source_file(path).unwrap_err();
            assert_eq!(error.to_string(), "it is not a regular file");
            assert!(UnreadableFile::from_error(path, &error).is_some(), "reported");
        }
        assert_eq!(read_text_file(&config).unwrap_err().to_string(), "it is not a regular file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A directory the user can't enter makes every path in it fail as denied,
    /// though nothing may be there: a config looked for in it isn't reported.
    #[cfg(unix)]
    #[test]
    fn a_file_in_a_directory_that_cannot_be_entered_is_not_reported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wowlua_source_text_locked_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let locked = dir.join("Locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let config = locked.join(".wowluarc.json");
        // Root enters it anyway: nothing to tell then.
        if std::fs::read_dir(&locked).is_err() {
            let error = read_text_file(&config).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(UnreadableFile::from_error(&config, &error), None);
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_files() {
        let dir = std::env::temp_dir().join(format!("wowlua_source_text_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let latin1 = dir.join("Latin1.lua");
        std::fs::write(&latin1, b"\xEF\xBB\xBF-- \xA9\nX = 1").unwrap();
        assert_eq!(read_source_file(&latin1).unwrap(), "-- \u{FFFD}\nX = 1");
        let utf16 = dir.join(".wowluarc.json");
        std::fs::write(&utf16, b"\xFF\xFE{\x00}\x00").unwrap();
        assert_eq!(read_text_file(&utf16).unwrap(), "{}");
        assert!(read_source_file(&utf16).is_err());
        let missing = dir.join("Missing.lua");
        assert_eq!(read_source_file(&missing).unwrap_err().kind(), io::ErrorKind::NotFound);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
