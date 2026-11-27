//! `file:` URIs and the paths they name.
//!
//! One file has many URI spellings. Clients differ in what they percent-encode
//! (VS Code writes `(` as `%28` and a drive's `:` as `%3A`), in a drive letter's
//! case and in hex digits' case, and some leave characters raw that RFC 3986
//! doesn't allow in a path (`[`, `]`, `^`, `|`), which lsp-types' parser rejects.
//! The server keys open documents, cached diagnostics and the rest by URI string,
//! so it reads every URI a client sends in one canonical spelling
//! ([`canonicalize_message_uris`], applied to each message as it arrives) and
//! writes that spelling for every path it reports ([`abs_path_to_uri`]): two
//! spellings of a file are then one string, and every string parses.
//!
//! The canonical spelling is `file://`, the host (a Windows UNC server, lowercased
//! as URL parsing does), then each path segment decoded and re-encoded so only RFC
//! 3986 `pchar`s other than `%` stay raw, in uppercase hex; `.`, `..` and empty
//! segments resolved, and a Windows drive letter uppercase.
//!
//! The conversions are written against a [`PathStyle`] rather than the platform's
//! `Path`, so tests on any platform cover Windows' path forms.

use percent_encoding::{percent_decode_str, percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// The bytes a path segment keeps raw: RFC 3986 `pchar` (unreserved, sub-delims,
/// `:` and `@`) — what URL serializers leave raw, except `[`, `]`, `^` and `|`,
/// which they leave raw and RFC 3986 doesn't allow.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-').remove(b'.').remove(b'_').remove(b'~')
    .remove(b'!').remove(b'$').remove(b'&').remove(b'\'').remove(b'(').remove(b')')
    .remove(b'*').remove(b'+').remove(b',').remove(b';').remove(b'=')
    .remove(b':').remove(b'@');

/// The bytes a host name keeps raw: RFC 3986 `reg-name` (unreserved, sub-delims).
const HOST: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-').remove(b'.').remove(b'_').remove(b'~')
    .remove(b'!').remove(b'$').remove(b'&').remove(b'\'').remove(b'(').remove(b')')
    .remove(b'*').remove(b'+').remove(b',').remove(b';').remove(b'=');

/// Which operating system's path syntax a `file:` URI is read in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    /// Bytes, `/`-separated from the root.
    Unix,
    /// A drive (`C:\`) or a UNC share (`\\server\share\`). `/` and `\` both
    /// separate, and a drive letter names the same drive in either case.
    Windows,
}

impl PathStyle {
    /// The running platform's.
    pub const NATIVE: PathStyle = if cfg!(windows) { PathStyle::Windows } else { PathStyle::Unix };

    fn is_separator(self, byte: u8) -> bool {
        byte == b'/' || (self == PathStyle::Windows && byte == b'\\')
    }
}

/// What a `file:` URI names: a host (a Windows UNC server) and the path's
/// segments, decoded, with `.`, `..` and empty segments resolved. In Windows
/// paths the first segment is the drive (`C:`, letter uppercase) or, after a
/// host, the share. Every spelling of a file reads as the same `FileUri`.
#[derive(Debug, PartialEq, Eq)]
struct FileUri {
    host: Option<String>,
    segments: Vec<Vec<u8>>,
}

impl FileUri {
    /// Read a `file:` URI however it is spelled: URL parsing takes characters RFC
    /// 3986 doesn't allow, lowercases the host and resolves dot segments, and the
    /// segments are then decoded. `None` for another scheme, or no URL.
    fn parse(uri: &str, style: PathStyle) -> Option<FileUri> {
        let url = url::Url::parse(uri).ok()?;
        if url.scheme() != "file" {
            return None;
        }
        let host = url.host_str().filter(|host| !host.is_empty()).map(str::to_owned);
        let mut file = FileUri { host, segments: Vec::new() };
        for segment in url.path_segments()? {
            let decoded: Vec<u8> = percent_decode_str(segment).collect();
            file.push_path(&decoded, style);
        }
        Some(file)
    }

    /// The URI of an absolute Unix path; `None` for a relative one.
    fn from_unix_path(path: &[u8]) -> Option<FileUri> {
        if path.first() != Some(&b'/') {
            return None;
        }
        let mut file = FileUri { host: None, segments: Vec::new() };
        file.push_path(path, PathStyle::Unix);
        Some(file)
    }

    /// The URI of an absolute Windows path: a drive's (`C:\x`, `\\?\C:\x`) or a
    /// UNC share's (`\\server\share\x`, `\\?\UNC\server\share\x`). `None` for any
    /// other path, which no `file:` URI names: a relative one, one rooted on the
    /// current drive (`\x`), one relative to a drive's current directory (`C:x`),
    /// a device or volume path (`\\.\COM1`, `\\?\Volume{…}\x`).
    fn from_windows_path(path: &str) -> Option<FileUri> {
        let is_separator = |c: char| c == '\\' || c == '/';
        let (server, rest) = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            let (server, rest) = rest.split_once('\\')?;
            (Some(server), rest)
        } else if let Some(rest) = path.strip_prefix(r"\\?\") {
            (None, rest)
        } else if path.starts_with(r"\\.\") || path.starts_with("//./") {
            return None;
        } else if let Some(rest) = path.strip_prefix(r"\\").or_else(|| path.strip_prefix("//")) {
            let (server, rest) = rest.split_once(is_separator)?;
            (Some(server), rest)
        } else {
            (None, path)
        };
        let host = match server {
            // URL parsing reads a host the same way (lowercased, IDNA).
            Some(server) => Some(url::Host::parse(server).ok()?.to_string()),
            None => {
                let mut chars = rest.chars();
                let rooted_drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                    && chars.next() == Some(':')
                    && chars.next().is_some_and(is_separator);
                if !rooted_drive {
                    return None;
                }
                None
            }
        };
        let mut file = FileUri { host, segments: Vec::new() };
        file.push_path(rest.as_bytes(), PathStyle::Windows);
        // A UNC path names at least a share.
        (!file.segments.is_empty()).then_some(file)
    }

    /// Append `bytes`, which can hold several segments: a decoded `%2F` separates
    /// like `/` (as it does once the URI is a path), and so does `\` in Windows
    /// paths.
    fn push_path(&mut self, bytes: &[u8], style: PathStyle) {
        for segment in bytes.split(|&byte| style.is_separator(byte)) {
            match segment {
                b"" | b"." => {}
                b".." => {
                    if self.segments.len() > self.fixed_segments(style) {
                        self.segments.pop();
                    }
                }
                _ => {
                    let mut segment = segment.to_vec();
                    if style == PathStyle::Windows && self.host.is_none() && self.segments.is_empty() && is_drive(&segment) {
                        segment[0].make_ascii_uppercase();
                        segment[1] = b':';
                    }
                    self.segments.push(segment);
                }
            }
        }
    }

    /// How many leading segments `..` can't remove: a Windows path's drive or share.
    fn fixed_segments(&self, style: PathStyle) -> usize {
        usize::from(style == PathStyle::Windows && (self.host.is_some() || self.segments.first().is_some_and(|s| is_drive(s))))
    }

    /// The canonical spelling (see the module docs).
    fn to_uri_string(&self) -> String {
        let mut uri = String::from("file://");
        match &self.host {
            Some(host) if host.starts_with('[') => uri.push_str(host),
            Some(host) => uri.extend(percent_encode(host.as_bytes(), HOST)),
            None => {}
        }
        for segment in &self.segments {
            uri.push('/');
            uri.extend(percent_encode(segment, SEGMENT));
        }
        // The root: `file:///`, and a drive's `file:///C:/` (`C:` alone is the
        // drive's current directory to Windows).
        let drive_root = self.host.is_none() && matches!(&self.segments[..], [drive] if is_drive(drive));
        if self.segments.is_empty() || drive_root {
            uri.push('/');
        }
        uri
    }

    /// The path in `style`'s syntax, as bytes: a Unix path's own, a Windows path's
    /// UTF-8. `None` where the URI names no absolute path in that syntax: a Unix
    /// path on another host, a Windows path with neither drive nor share, or with
    /// a segment that isn't Unicode.
    fn path_bytes(&self, style: PathStyle) -> Option<Vec<u8>> {
        match style {
            PathStyle::Unix => {
                if self.host.is_some() {
                    return None;
                }
                let mut path = Vec::new();
                for segment in &self.segments {
                    path.push(b'/');
                    path.extend_from_slice(segment);
                }
                if path.is_empty() {
                    path.push(b'/');
                }
                Some(path)
            }
            PathStyle::Windows => {
                let mut segments = self.segments.iter();
                let first = std::str::from_utf8(segments.next()?).ok()?;
                let mut path = match &self.host {
                    Some(host) => format!(r"\\{host}\{first}"),
                    None if is_drive(first.as_bytes()) => first.to_string(),
                    None => return None,
                };
                for segment in segments {
                    path.push('\\');
                    path.push_str(std::str::from_utf8(segment).ok()?);
                }
                // `C:` alone is the drive's current directory, not its root.
                if path.len() == 2 {
                    path.push('\\');
                }
                Some(path.into_bytes())
            }
        }
    }
}

/// A drive segment: a letter and `:` (or `|`, which old URLs wrote for it).
fn is_drive(segment: &[u8]) -> bool {
    matches!(segment, [letter, b':' | b'|'] if letter.is_ascii_alphabetic())
}

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// The path a `file:` URI names, however it is spelled. `None` for another
/// scheme, or a URI naming no path on this platform.
pub fn uri_to_abs_path(uri: &lsp_types::Uri) -> Option<PathBuf> {
    let file = FileUri::parse(uri.as_str(), PathStyle::NATIVE)?;
    path_from_bytes(file.path_bytes(PathStyle::NATIVE)?)
}

/// The canonical URI of an absolute path. Every absolute path the platform has
/// one for has one: on Unix any bytes, on Windows any Unicode path on a drive or
/// a UNC share. `None` for a relative path.
pub fn abs_path_to_uri(path: &Path) -> Option<lsp_types::Uri> {
    let file = match PathStyle::NATIVE {
        PathStyle::Unix => FileUri::from_unix_path(path.as_os_str().as_encoded_bytes()),
        PathStyle::Windows => FileUri::from_windows_path(path.to_str()?),
    }?;
    lsp_types::Uri::from_str(&file.to_uri_string()).ok()
}

/// The canonical spelling of a `file:` URI (see the module docs); `None` for a
/// URI of another scheme, or text that isn't a URL, which are left as they are.
pub fn canonical_file_uri(uri: &str) -> Option<String> {
    canonical_file_uri_as(uri, PathStyle::NATIVE)
}

fn canonical_file_uri_as(uri: &str, style: PathStyle) -> Option<String> {
    FileUri::parse(uri, style).map(|file| file.to_uri_string())
}

/// The keys under which a message from the client carries a URI: a document's,
/// a workspace folder's (`uri`, or `rootUri` at `initialize`), a relative
/// pattern's base, a configuration scope, a renamed file's.
const URI_KEYS: [&str; 6] = ["uri", "rootUri", "baseUri", "scopeUri", "oldUri", "newUri"];

/// Respell every `file:` URI in a message from the client canonically, so the
/// server never sees two spellings of one file, or one lsp-types can't parse.
/// The values of other keys are left alone, however URI-like: a document's text
/// can start `file://`.
pub fn canonicalize_message_uris(message: &mut serde_json::Value) {
    use serde_json::Value;
    // A loop, not recursion: the message's nesting is the client's to choose.
    let mut pending = vec![message];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(map) => {
                for (key, value) in map.iter_mut() {
                    match value {
                        Value::String(uri) if URI_KEYS.contains(&key.as_str()) => {
                            if let Some(canonical) = canonical_file_uri(uri) {
                                *uri = canonical;
                            }
                        }
                        other => pending.push(other),
                    }
                }
            }
            Value::Array(items) => pending.extend(items.iter_mut()),
            _ => {}
        }
    }
}

/// Final path segment (file name) of a `file:` URI string, for display in
/// progress messages. `None` when the URI names no file.
pub fn uri_file_name(uri: &str) -> Option<String> {
    let file = FileUri::parse(uri, PathStyle::NATIVE)?;
    file.segments.last().map(|name| String::from_utf8_lossy(name).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(text: &str) -> lsp_types::Uri {
        lsp_types::Uri::from_str(text).unwrap_or_else(|e| panic!("{text} isn't a URI lsp-types reads: {e:?}"))
    }

    /// The canonical URI of a path in `style`'s syntax, checked to be one
    /// lsp-types parses and to name that path again.
    fn path_uri(path: &str, style: PathStyle) -> String {
        let file = match style {
            PathStyle::Unix => FileUri::from_unix_path(path.as_bytes()),
            PathStyle::Windows => FileUri::from_windows_path(path),
        }
        .unwrap_or_else(|| panic!("{path} has no URI"));
        let text = file.to_uri_string();
        uri(&text);
        assert_eq!(canonical_file_uri_as(&text, style).as_deref(), Some(text.as_str()), "{text} is canonical");
        text
    }

    /// The path `uri` names in `style`'s syntax.
    fn uri_path(uri: &str, style: PathStyle) -> Option<String> {
        let bytes = FileUri::parse(uri, style)?.path_bytes(style)?;
        Some(String::from_utf8(bytes).expect("a UTF-8 path"))
    }

    /// Each spelling reads as `canonical`, which names `path`, whose URI it is.
    fn assert_spellings(style: PathStyle, spellings: &[&str], canonical: &str, path: &str) {
        for spelling in spellings {
            assert_eq!(canonical_file_uri_as(spelling, style).as_deref(), Some(canonical), "{spelling}");
        }
        assert_eq!(uri_path(canonical, style).as_deref(), Some(path), "{canonical}");
        assert_eq!(path_uri(path, style), canonical, "{path}");
    }

    #[cfg(unix)]
    #[test]
    fn characters_rfc_3986_rejects_are_encoded() {
        let path = PathBuf::from("/home/u/ws [wip]/Libs [old]/a^b|c.lua");
        let encoded = abs_path_to_uri(&path).expect("a URI");
        assert_eq!(encoded.as_str(), "file:///home/u/ws%20%5Bwip%5D/Libs%20%5Bold%5D/a%5Eb%7Cc.lua");
        assert_eq!(uri_to_abs_path(&encoded), Some(path));
    }

    #[cfg(unix)]
    #[test]
    fn reserved_and_escape_characters_round_trip() {
        for name in ["100%.lua", "%41.lua", "a#b.lua", "a?b.lua", "a{b}`c\".lua", "a<b>.lua", r"a\b.lua", "café ☃.lua", "x;y=z&w+v,u$t!s'r*q@p:o~n.lua"] {
            let path = Path::new("/addons").join(name);
            let encoded = abs_path_to_uri(&path).unwrap_or_else(|| panic!("{name} has a URI"));
            assert_eq!(uri_to_abs_path(&encoded), Some(path), "{}", encoded.as_str());
        }
    }

    /// Every byte a Unix file name can hold, Unicode or not, has a URI naming it.
    #[cfg(unix)]
    #[test]
    fn every_unix_file_name_byte_round_trips() {
        use std::os::unix::ffi::OsStrExt;
        for byte in (1..=255u8).filter(|&byte| byte != b'/') {
            let name = [b'x', byte, b'y'];
            let path = Path::new("/addons").join(std::ffi::OsStr::from_bytes(&name));
            let encoded = abs_path_to_uri(&path).unwrap_or_else(|| panic!("byte {byte:#04x} has a URI"));
            assert_eq!(uri_to_abs_path(&encoded), Some(path), "byte {byte:#04x}: {}", encoded.as_str());
            assert_eq!(canonical_file_uri(encoded.as_str()).as_deref(), Some(encoded.as_str()));
        }
    }

    /// The same, through Windows' own `Path`.
    #[cfg(windows)]
    #[test]
    fn native_windows_paths_round_trip() {
        for path in [
            r"C:\Program Files (x86)\World of Warcraft\_retail_\Interface\AddOns\Foo [old]\Foo.lua",
            r"\\wsl.localhost\Ubuntu\home\u\a^b.lua",
        ] {
            let path = PathBuf::from(path);
            let encoded = abs_path_to_uri(&path).expect("a URI");
            assert_eq!(uri_to_abs_path(&encoded), Some(path), "{}", encoded.as_str());
        }
        assert_eq!(abs_path_to_uri(Path::new(r"c:\a.lua")).unwrap().as_str(), "file:///C:/a.lua");
        assert_eq!(abs_path_to_uri(Path::new(r"\\?\c:\a.lua")).unwrap().as_str(), "file:///C:/a.lua");
    }

    #[test]
    fn relative_paths_have_no_uri() {
        assert_eq!(FileUri::from_unix_path(b"addons/a.lua"), None);
        assert_eq!(abs_path_to_uri(Path::new("addons/a.lua")), None);
    }

    #[test]
    fn spellings_of_a_unix_file() {
        assert_spellings(
            PathStyle::Unix,
            &[
                // URL serializers, and clients that send what they get.
                "file:///home/u/ws%20[wip]/My%20(Addon)/a:b/x.lua",
                "file:///home/u/ws [wip]/My (Addon)/a:b/x.lua",
                // VS Code's: everything but unreserved characters encoded.
                "file:///home/u/ws%20%5Bwip%5D/My%20%28Addon%29/a%3Ab/x.lua",
                "file:///home/u/ws%20%5bwip%5d/My%20%28Addon%29/a%3ab/x.lua",
                "FILE:///home/u/ws%20[wip]/My%20(Addon)/a:b/x.lua",
                "file://localhost/home/u/ws%20[wip]/My%20(Addon)/a:b/x.lua",
                "file:/home/u/ws%20[wip]/My%20(Addon)/a:b/x.lua",
                "file:///home/u/ws%20[wip]/./Other/../My%20(Addon)//a:b/x.lua",
                "file:///home/u/ws%20[wip]/My%20(Addon)/a:b%2Fx.lua",
                "file:///home/u/ws%20[wip]/My%20(Addon)/a:b/x.lua#L3",
            ],
            "file:///home/u/ws%20%5Bwip%5D/My%20(Addon)/a:b/x.lua",
            "/home/u/ws [wip]/My (Addon)/a:b/x.lua",
        );
        // `\` is a file name's in Unix paths (raw, URL parsing reads it as `/`).
        assert_spellings(PathStyle::Unix, &["file:///a%5Cb.lua", "file:///a%5cb.lua"], "file:///a%5Cb.lua", r"/a\b.lua");
        assert_spellings(PathStyle::Unix, &["file:///", "file://", "file:///.."], "file:///", "/");
    }

    #[test]
    fn spellings_of_a_windows_drive_file() {
        let path = r"C:\Program Files (x86)\World of Warcraft\_retail_\Interface\AddOns\Foo [old]\Foo.lua";
        assert_spellings(
            PathStyle::Windows,
            &[
                // VS Code's.
                "file:///c%3A/Program%20Files%20%28x86%29/World%20of%20Warcraft/_retail_/Interface/AddOns/Foo%20%5Bold%5D/Foo.lua",
                // LSP4IJ's and URL serializers'.
                "file:///C:/Program%20Files%20(x86)/World%20of%20Warcraft/_retail_/Interface/AddOns/Foo%20[old]/Foo.lua",
                "file:///c:/Program Files (x86)/World of Warcraft/_retail_/Interface/AddOns/Foo [old]/Foo.lua",
                "file:///C%3a/Program%20Files%20(x86)/World%20of%20Warcraft/_retail_/Interface/AddOns/Foo%20[old]/Foo.lua",
                "file:///C|/Program%20Files%20(x86)/World%20of%20Warcraft/_retail_/Interface/AddOns/Foo%20[old]/Foo.lua",
                "file://localhost/C:/Program%20Files%20(x86)/World%20of%20Warcraft/_retail_/Interface/AddOns/Foo%20[old]/Foo.lua",
                r"file:///C:\Program Files (x86)\World of Warcraft\_retail_\Interface\AddOns\Foo [old]\Foo.lua",
                "file:///C:/Program%20Files%20(x86)/World%20of%20Warcraft/_retail_/Interface/AddOns%5CFoo%20[old]%5CFoo.lua",
            ],
            "file:///C:/Program%20Files%20(x86)/World%20of%20Warcraft/_retail_/Interface/AddOns/Foo%20%5Bold%5D/Foo.lua",
            path,
        );
        // Each of Windows' spellings of the path is the same URI.
        let canonical = path_uri(path, PathStyle::Windows);
        for spelling in [
            r"c:\Program Files (x86)\World of Warcraft\_retail_\Interface\AddOns\Foo [old]\Foo.lua",
            r"\\?\C:\Program Files (x86)\World of Warcraft\_retail_\Interface\AddOns\Foo [old]\Foo.lua",
            "C:/Program Files (x86)/World of Warcraft/_retail_/Interface/AddOns/Foo [old]/Foo.lua",
            r"C:\Program Files (x86)\World of Warcraft\_retail_\Interface\.\Other\..\AddOns\\Foo [old]\Foo.lua",
        ] {
            assert_eq!(path_uri(spelling, PathStyle::Windows), canonical, "{spelling}");
        }
    }

    #[test]
    fn windows_drive_roots_and_dot_segments() {
        assert_spellings(PathStyle::Windows, &["file:///c%3A", "file:///C:", "file:///c:/.."], "file:///C:/", r"C:\");
        assert_spellings(PathStyle::Windows, &["file:///C:/a/../../x.lua"], "file:///C:/x.lua", r"C:\x.lua");
        assert_eq!(path_uri(r"C:\a\..\..\x.lua", PathStyle::Windows), "file:///C:/x.lua");
        // A URI's `C:` is the drive only as a Windows path's first segment.
        assert_spellings(PathStyle::Windows, &["file:///C:/a/c:/x.lua"], "file:///C:/a/c:/x.lua", r"C:\a\c:\x.lua");
    }

    #[test]
    fn spellings_of_a_unc_file() {
        assert_spellings(
            PathStyle::Windows,
            &[
                "file://wsl.localhost/Ubuntu/home/u/My%20Addon%20%5B1%5D/a.lua",
                "file://WSL.LocalHost/Ubuntu/home/u/My Addon [1]/a.lua",
            ],
            "file://wsl.localhost/Ubuntu/home/u/My%20Addon%20%5B1%5D/a.lua",
            r"\\wsl.localhost\Ubuntu\home\u\My Addon [1]\a.lua",
        );
        // VS Code encodes the `$` of the older WSL share's host.
        assert_spellings(
            PathStyle::Windows,
            &["file://wsl%24/Ubuntu/home/u/a.lua", "file://wsl$/Ubuntu/home/u/a.lua"],
            "file://wsl$/Ubuntu/home/u/a.lua",
            r"\\wsl$\Ubuntu\home\u\a.lua",
        );
        assert_spellings(PathStyle::Windows, &["file://server/Share/"], "file://server/Share", r"\\server\Share");
        for spelling in [r"\\?\UNC\Server\Share\x.lua", r"\\SERVER\Share\x.lua", "//server/Share/x.lua"] {
            assert_eq!(path_uri(spelling, PathStyle::Windows), "file://server/Share/x.lua", "{spelling}");
        }
        // `..` stays on the share.
        assert_eq!(path_uri(r"\\server\Share\..\x.lua", PathStyle::Windows), "file://server/Share/x.lua");
    }

    #[test]
    fn windows_paths_no_uri_names() {
        for path in [r"Addons\a.lua", r"\Addons\a.lua", r"C:Addons\a.lua", "C:", r"\\.\COM1", r"\\.\C:\a.lua", r"\\?\Volume{0b1f}\a.lua", r"\\server", r"\\server\", r"\\?\UNC\server"] {
            assert_eq!(FileUri::from_windows_path(path), None, "{path}");
        }
        // Nor a URI without a drive or share, or a non-Unicode one.
        for uri in ["file:///Addons/a.lua", "file:///", "file://server/", "file:///C:/%FF.lua"] {
            assert_eq!(uri_path(uri, PathStyle::Windows), None, "{uri}");
        }
        // A Unix path is on no host.
        assert_eq!(uri_path("file://server/Share/x.lua", PathStyle::Unix), None);
    }

    #[test]
    fn other_schemes_are_left_alone() {
        for text in ["untitled:Untitled-1", "vscode-notebook-cell:/a.ipynb#W0", "https://example.com/a [b]", "not a uri", ""] {
            assert_eq!(canonical_file_uri(text), None, "{text}");
        }
        assert_eq!(uri_file_name("untitled:Untitled-1"), None);
    }

    #[test]
    fn file_name_is_decoded() {
        assert_eq!(uri_file_name("file:///home/u/my%20proj/My%20File.lua").as_deref(), Some("My File.lua"));
        assert_eq!(uri_file_name("file:///home/u/ws [wip]/a.lua").as_deref(), Some("a.lua"));
        assert_eq!(uri_file_name("file:///"), None);
    }

    #[test]
    fn messages_carry_canonical_uris() {
        let mut message = serde_json::json!({
            "rootUri": "file:///home/u/ws [wip]",
            "workspaceFolders": [{ "uri": "file:///home/u/ws%20%5bwip%5d", "name": "ws [wip]" }],
            "textDocument": { "uri": "file:///home/u/ws [wip]/a.lua", "text": "-- file:///home/u/ws [wip]/a.lua" },
            "changes": [{ "uri": "file://localhost/home/u/ws%20[wip]/b.lua", "type": 2 }],
            "contentChanges": [{ "text": "file:///x [y]" }],
            "item": { "uri": "untitled:Untitled [1]" },
            "count": 3,
        });
        canonicalize_message_uris(&mut message);
        assert_eq!(message, serde_json::json!({
            "rootUri": "file:///home/u/ws%20%5Bwip%5D",
            "workspaceFolders": [{ "uri": "file:///home/u/ws%20%5Bwip%5D", "name": "ws [wip]" }],
            "textDocument": { "uri": "file:///home/u/ws%20%5Bwip%5D/a.lua", "text": "-- file:///home/u/ws [wip]/a.lua" },
            "changes": [{ "uri": "file:///home/u/ws%20%5Bwip%5D/b.lua", "type": 2 }],
            "contentChanges": [{ "text": "file:///x [y]" }],
            "item": { "uri": "untitled:Untitled [1]" },
            "count": 3,
        }));
    }
}
