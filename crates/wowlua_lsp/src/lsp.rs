mod main_loop;
mod folding_range;
mod on_type;
mod selection_range;
mod offset_map;
pub mod diagnostics;
pub mod uri;
pub mod dir_walk;

pub use offset_map::OffsetMap;
pub use main_loop::start_ls;
pub use main_loop::{set_allocator_hooks, AllocatorHooks};
pub use main_loop::scan_workspace;
pub use main_loop::scan_workspace_with_stubs;
pub use main_loop::scan_paths_with_overrides;
pub use main_loop::WorkspaceScanResult;
pub use main_loop::{load_precomputed_stubs, load_precomputed_stubs_or_exit, StubLoadError};
pub use main_loop::stub_materialize_dir;
pub use main_loop::search_workspace_symbols;
pub use main_loop::compute_quick_fixes;
pub use main_loop::compute_code_actions;
pub use main_loop::make_generate_annotation_stubs_source_action;
pub use main_loop::ConfigEditContext;

/// The version reported by `--version`, the startup log, and `serverInfo`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Wraps `LinePositions` to fit offsets to the text instead of panicking. An offset
/// computed from another version of the text — a stale analysis, or a location in a
/// file edited since — can fall past its end or inside a multi-byte character; it
/// converts as the nearest character start at or before it, within the text.
pub struct SafeLinePositions<'a> {
    inner: line_numbers::LinePositions,
    len: usize,
    text: std::borrow::Cow<'a, str>,
}

impl<'a> SafeLinePositions<'a> {
    pub fn new(text: &'a str) -> Self {
        Self::from_cow(std::borrow::Cow::Borrowed(text))
    }

    /// Index text the positions take ownership of, for callers that keep the
    /// index around after the text's owner is gone.
    pub fn owned(text: String) -> SafeLinePositions<'static> {
        SafeLinePositions::from_cow(std::borrow::Cow::Owned(text))
    }

    fn from_cow(text: std::borrow::Cow<'a, str>) -> Self {
        Self {
            inner: line_numbers::LinePositions::from(text.as_ref()),
            len: text.len(),
            text,
        }
    }

    /// The text these positions index.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// `offset` fitted to the text: clamped to its end, then moved back to the start
    /// of the character it falls inside.
    fn fit(&self, offset: usize) -> usize {
        if offset > self.len {
            log::debug!("clamping stale offset {} to text len {}", offset, self.len);
        }
        self.text.floor_char_boundary(offset)
    }

    pub fn line_col(&self, offset: usize) -> (line_numbers::LineNumber, usize) {
        self.inner.from_offset(self.fit(offset))
    }

    /// Convert a byte offset to an LSP `Position` using the negotiated encoding.
    pub fn lsp_position(&self, offset: usize, utf8: bool) -> lsp_types::Position {
        let offset = self.fit(offset);
        let (line, byte_col) = self.inner.from_offset(offset);
        let character = if utf8 {
            byte_col as u32
        } else {
            // The column counts bytes from the line start, so the line's text
            // before the position ends at the offset. Slicing it directly keeps
            // this O(column) rather than rescanning every earlier line.
            self.text[offset - byte_col..offset].encode_utf16().count() as u32
        };
        lsp_types::Position { line: line.0, character }
    }

    /// Convert two byte offsets to an LSP `Range` using the negotiated encoding.
    pub fn lsp_range(&self, start: usize, end: usize, utf8: bool) -> lsp_types::Range {
        lsp_types::Range {
            start: self.lsp_position(start, utf8),
            end: self.lsp_position(end, utf8),
        }
    }

    /// Convert a byte length to a length in the negotiated encoding.
    /// The byte span `start..start+byte_len` must lie within a single line.
    pub fn lsp_length(&self, start: usize, byte_len: u32, utf8: bool) -> u32 {
        if utf8 {
            byte_len
        } else {
            let end = self.fit(start.saturating_add(byte_len as usize));
            let start = self.fit(start).min(end);
            self.text[start..end].encode_utf16().count() as u32
        }
    }
}

/// Convert a UTF-16 code unit offset to a byte offset within a line.
pub fn utf16_col_to_byte_col(line_text: &str, utf16_col: u32) -> u32 {
    let mut utf16_count = 0u32;
    for (byte_idx, ch) in line_text.char_indices() {
        if utf16_count >= utf16_col {
            return byte_idx as u32;
        }
        utf16_count += ch.len_utf16() as u32;
    }
    line_text.len() as u32
}

/// Convert an LSP position (line + character in negotiated encoding) to a byte
/// offset within `text`. When `utf8` is false, the character offset is treated
/// as UTF-16 code units and converted to bytes.
pub fn lsp_position_to_offset(text: &str, line: u32, character: u32, utf8: bool) -> u32 {
    let mut offset = 0u32;
    for (i, line_text) in text.split('\n').enumerate() {
        if i == line as usize {
            let byte_col = if utf8 {
                character
            } else {
                utf16_col_to_byte_col(line_text, character)
            };
            return offset + byte_col.min(line_text.len() as u32);
        }
        offset += line_text.len() as u32 + 1;
    }
    text.len() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTF-16 columns are sliced straight from the offset instead of rescanning
    /// the text line by line; they must match that line-by-line computation at
    /// every offset, including multibyte characters, CRLF, and clamped offsets.
    #[test]
    fn utf16_positions_match_line_scan() {
        let text = "local a = 1\r\n\n-- é 日本 😀 x\nfoo(\"ü\")\n\nlast 😀";
        let numbers = SafeLinePositions::new(text);
        for offset in (0..=text.len() + 3).filter(|&o| o > text.len() || text.is_char_boundary(o)) {
            let clamped = offset.min(text.len());
            let line = text[..clamped].matches('\n').count();
            let line_start = text[..clamped].rfind('\n').map_or(0, |i| i + 1);
            let expected = lsp_types::Position {
                line: line as u32,
                character: text[line_start..clamped].encode_utf16().count() as u32,
            };
            assert_eq!(numbers.lsp_position(offset, false), expected, "offset {offset}");
        }
    }

    /// An offset computed from another version of the text can land inside a
    /// multi-byte character or past the end. Every conversion takes it as the start
    /// of that character, or the end, instead of panicking.
    #[test]
    fn offsets_that_do_not_fit_the_text_convert_without_panicking() {
        let text = "-- Описание é\nlocal 日本 = \"😀\"\n";
        let numbers = SafeLinePositions::new(text);
        let char_start = |offset: usize| (0..=offset).rev().find(|&o| text.is_char_boundary(o)).unwrap();
        for offset in 0..=text.len() + 4 {
            let fitted = char_start(offset.min(text.len()));
            for utf8 in [false, true] {
                assert_eq!(numbers.lsp_position(offset, utf8), numbers.lsp_position(fitted, utf8), "offset {offset}");
                let range = numbers.lsp_range(offset, offset + 3, utf8);
                assert!(range.start <= range.end, "offset {offset}");
            }
            // A length counts from the fitted start to the fitted end.
            let end = char_start((offset + 3).min(text.len()));
            let want = text[fitted.min(end)..end].encode_utf16().count() as u32;
            assert_eq!(numbers.lsp_length(offset, 3, false), want, "offset {offset}");
            assert_eq!(numbers.line_col(offset), numbers.line_col(fitted), "offset {offset}");
        }
        // Inside `О` (2 bytes), `日` (3) and `😀` (4, two UTF-16 units).
        let inside = |c: &str, k: usize| text.find(c).unwrap() + k;
        assert_eq!(numbers.lsp_position(inside("О", 1), false), lsp_types::Position { line: 0, character: 3 });
        assert_eq!(numbers.lsp_position(inside("本", 2), false), lsp_types::Position { line: 1, character: 7 });
        assert_eq!(numbers.lsp_position(inside("😀", 3), false), lsp_types::Position { line: 1, character: 12 });
        // From inside `😀` through the closing quote: `😀"`.
        assert_eq!(numbers.lsp_length(inside("😀", 1), 4, false), 3);
    }
}
