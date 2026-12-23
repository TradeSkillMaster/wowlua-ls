//! Carrying byte offsets from one version of a text onto another.

use std::ops::Range;
use std::time::{Duration, Instant};

/// How long diffing two versions may take before the rest of what differs is
/// treated as one replacement.
const DIFF_DEADLINE: Duration = Duration::from_millis(100);

/// The longest replaced run of lines (in bytes, on either side) diffed again by
/// characters, for the text its lines still share: one line edited in two places,
/// say. Longer runs map as one replacement.
const CHAR_DIFF_MAX: usize = 4096;

/// The fewest characters a character diff must find shared between two edits to
/// keep them apart. Fewer are letters a rewrite happens to keep (`local` and
/// `return` share `e`, `r`, `n`), not text it kept in place.
const MIN_SHARED_CHARS: usize = 4;

/// Carries byte offsets in one version of a text onto another through the edits
/// between them: an offset in text both versions share lands on that text in the
/// other; one inside text an edit replaced lands where the replacement starts.
#[derive(Debug)]
pub struct OffsetMap {
    /// The replaced regions, in order, as `(range in the old text, range in the new
    /// text)`. The text between them is shared.
    hunks: Vec<(Range<usize>, Range<usize>)>,
    old_len: usize,
}

impl OffsetMap {
    /// Diff `old` against `new` by lines, then narrow each replaced run of lines to
    /// the characters that actually differ. Lines are compared without their line
    /// endings, so a version with CRLF endings and one with LF — a file on disk and
    /// the buffer IntelliJ holds for it — share every line they both have.
    pub fn new(old: &str, new: &str) -> Self {
        let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
        let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
        let old_contents: Vec<&str> = old_lines.iter().map(|line| content(line)).collect();
        let new_contents: Vec<&str> = new_lines.iter().map(|line| content(line)).collect();
        let deadline = Instant::now() + DIFF_DEADLINE;
        let ops = similar::capture_diff_slices_deadline(similar::Algorithm::RawMyers, &old_contents, &new_contents, Some(deadline));
        let old_starts = line_starts(&old_lines);
        let new_starts = line_starts(&new_lines);
        let mut hunks = Vec::new();
        // The run of changed lines being collected, as line ranges.
        let mut run: Option<(Range<usize>, Range<usize>)> = None;
        let flush = |run: &mut Option<(Range<usize>, Range<usize>)>, hunks: &mut Vec<_>| {
            if let Some((o, n)) = run.take() {
                let o = old_starts[o.start]..old_starts[o.end];
                let n = new_starts[n.start]..new_starts[n.end];
                refine(old, new, narrow(old, new, o, n), deadline, hunks);
            }
        };
        for (equal, o, n) in spans(&ops) {
            if equal {
                flush(&mut run, &mut hunks);
                // Shared lines whose endings differ: the ending is replaced.
                for (i, j) in o.zip(n) {
                    if old_lines[i].len() != new_lines[j].len() {
                        let len = old_contents[i].len();
                        hunks.push((old_starts[i] + len..old_starts[i + 1], new_starts[j] + len..new_starts[j + 1]));
                    }
                }
            } else {
                run = Some(match run {
                    Some((ro, rn)) => (ro.start..o.end, rn.start..n.end),
                    None => (o, n),
                });
            }
        }
        flush(&mut run, &mut hunks);
        Self { hunks, old_len: old.len() }
    }

    /// Where the start of a range at `offset` in the old text is in the new one. At
    /// a point where text was inserted, the range starts after the insertion.
    pub fn map_start(&self, offset: usize) -> usize {
        self.map(offset, false)
    }

    /// Where the end of a range at `offset` in the old text is in the new one. At a
    /// point where text was inserted, the range ends before the insertion.
    pub fn map_end(&self, offset: usize) -> usize {
        self.map(offset, true)
    }

    /// The old range `start..end` in the new text.
    pub fn map_range(&self, start: usize, end: usize) -> (usize, usize) {
        let start = self.map_start(start);
        (start, self.map_end(end).max(start))
    }

    fn map(&self, offset: usize, before_insertion: bool) -> usize {
        let offset = offset.min(self.old_len);
        // The last hunk starting at or before the offset.
        let i = self.hunks.partition_point(|(old, _)| old.start <= offset);
        let Some((old, new)) = i.checked_sub(1).map(|i| &self.hunks[i]) else {
            return offset;
        };
        if old.is_empty() && offset == old.start && before_insertion {
            new.start
        } else if offset >= old.end {
            offset - old.end + new.end
        } else {
            new.start
        }
    }
}

/// The ranges of the old and new sequences each of `ops` covers, in order, and
/// whether they're equal: taken from the ops' lengths alone. The compaction `similar`
/// runs on a diff moves an insertion or deletion past the equal items beside it
/// without updating the index on its empty side.
fn spans(ops: &[similar::DiffOp]) -> impl Iterator<Item = (bool, Range<usize>, Range<usize>)> + '_ {
    let (mut old_at, mut new_at) = (0, 0);
    ops.iter().map(move |op| {
        let (tag, old, new) = op.as_tag_tuple();
        let span = (tag == similar::DiffTag::Equal, old_at..old_at + old.len(), new_at..new_at + new.len());
        (old_at, new_at) = (span.1.end, span.2.end);
        span
    })
}

/// A line without its line ending.
fn content(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// The byte offset each line starts at, and the text's length after the last.
fn line_starts(lines: &[&str]) -> Vec<usize> {
    let mut starts = Vec::with_capacity(lines.len() + 1);
    let mut at = 0;
    starts.push(at);
    for line in lines {
        at += line.len();
        starts.push(at);
    }
    starts
}

/// Push the replaced ranges `old_range` / `new_range` onto `hunks`, split where a
/// diff by characters finds text both still share, when they're short enough.
fn refine(
    old: &str,
    new: &str,
    (old_range, new_range): (Range<usize>, Range<usize>),
    deadline: Instant,
    hunks: &mut Vec<(Range<usize>, Range<usize>)>,
) {
    if old_range.is_empty() || new_range.is_empty() || old_range.len().max(new_range.len()) > CHAR_DIFF_MAX {
        hunks.push((old_range, new_range));
        return;
    }
    // Byte offsets of each character, and of the end.
    let offsets = |text: &str, range: &Range<usize>| -> (Vec<char>, Vec<usize>) {
        let slice = &text[range.clone()];
        let chars = slice.chars().collect();
        let starts = slice.char_indices().map(|(i, _)| range.start + i).chain(std::iter::once(range.end)).collect();
        (chars, starts)
    };
    let (old_chars, old_at) = offsets(old, &old_range);
    let (new_chars, new_at) = offsets(new, &new_range);
    let ops = similar::capture_diff_slices_deadline(similar::Algorithm::RawMyers, &old_chars, &new_chars, Some(deadline));
    let mut run: Option<(Range<usize>, Range<usize>)> = None;
    for (equal, o, n) in spans(&ops) {
        if equal && o.len() >= MIN_SHARED_CHARS {
            hunks.extend(run.take());
        } else {
            let (o, n) = (old_at[o.start]..old_at[o.end], new_at[n.start]..new_at[n.end]);
            run = Some(match run {
                Some((ro, rn)) => (ro.start..o.end, rn.start..n.end),
                None => (o, n),
            });
        }
    }
    hunks.extend(run);
}

/// The replaced byte ranges `old_range` / `new_range` without the bytes they share
/// at either end, cut at character boundaries.
fn narrow(old: &str, new: &str, old_range: Range<usize>, new_range: Range<usize>) -> (Range<usize>, Range<usize>) {
    let (a, b) = (&old[old_range.clone()], &new[new_range.clone()]);
    // A prefix equal in both ends at a character boundary in one iff in the other,
    // and likewise a suffix, so checking `a` suffices.
    let mut prefix = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    while !a.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let mut suffix = a.bytes().rev().zip(b.bytes().rev())
        .take(a.len().min(b.len()) - prefix)
        .take_while(|(x, y)| x == y)
        .count();
    while !a.is_char_boundary(a.len() - suffix) {
        suffix -= 1;
    }
    (
        old_range.start + prefix..old_range.end - suffix,
        new_range.start + prefix..new_range.end - suffix,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where each occurrence of `marker` in `old` lands in `new`.
    fn mapped(old: &str, new: &str, marker: &str) -> Vec<usize> {
        let map = OffsetMap::new(old, new);
        old.match_indices(marker).map(|(at, _)| map.map_start(at)).collect()
    }

    fn at(text: &str, marker: &str) -> usize {
        text.find(marker).unwrap()
    }

    #[test]
    fn identical_texts_map_every_offset_to_itself() {
        let text = "local a = 1\n-- é 日本 😀\nlocal b = 2\n";
        let map = OffsetMap::new(text, text);
        for offset in 0..=text.len() {
            assert_eq!(map.map_start(offset), offset);
            assert_eq!(map.map_end(offset), offset);
        }
    }

    #[test]
    fn text_after_a_deletion_moves_up() {
        let old = "local a\nfunction First()\nend\nfunction Second()\nend\n";
        let new = "local a\nfunction Second()\nend\n";
        assert_eq!(mapped(old, new, "function Second"), vec![at(new, "function Second")]);
        assert_eq!(mapped(old, new, "local a"), vec![0]);
    }

    #[test]
    fn text_after_an_insertion_moves_down() {
        let old = "function A()\nend\nfunction B()\nend\n";
        let new = "function A()\n  print(\"x\")\nend\nfunction B()\nend\n";
        assert_eq!(mapped(old, new, "function B"), vec![at(new, "function B")]);
        assert_eq!(mapped(old, new, "function A"), vec![0]);
    }

    /// Edits in several places: text between them keeps its place in each.
    #[test]
    fn text_between_separate_edits_maps_exactly() {
        let old = "-- head\nfunction A()\nend\n-- middle\nfunction B()\nend\n-- tail\nfunction C()\nend\n";
        let new = "-- new head\n-- more\nfunction A()\nend\nfunction B()\n  return 1\nend\n-- tail\n\nfunction C()\nend\n";
        for name in ["function A", "function B", "function C", "-- tail"] {
            assert_eq!(mapped(old, new, name), vec![at(new, name)], "{name}");
        }
    }

    /// Within an edited line, the bytes before and after the edit keep their place;
    /// those it replaced land where the replacement starts.
    #[test]
    fn an_edit_inside_a_line_maps_around_it() {
        let old = "local function compute(a, b) return a end\n";
        let new = "local function compute(alpha, b) return alpha end\n";
        let map = OffsetMap::new(old, new);
        assert_eq!(map.map_start(at(old, "compute")), at(new, "compute"));
        assert_eq!(map.map_start(at(old, ", b)")), at(new, ", b)"));
        assert_eq!(map.map_start(at(old, "end")), at(new, "end"));
        // `a` became `alpha`: `lpha` was inserted after it, which a range starting
        // there starts after and one ending there ends before.
        let after_a = at(old, "a, b") + 1;
        assert_eq!(map.map_start(after_a), at(new, "alpha, b") + "alpha".len());
        assert_eq!(map.map_end(after_a), at(new, "alpha") + 1);
    }

    /// A range ending where text was inserted doesn't grow to cover it; one starting
    /// there starts after it.
    #[test]
    fn ranges_at_an_insertion_point_exclude_it() {
        let old = "function A() end\nfunction B() end\n";
        let new = "function A() end\nlocal inserted = 1\nfunction B() end\n";
        let map = OffsetMap::new(old, new);
        let a_end = at(old, "\nfunction B") + 1;
        assert_eq!(map.map_end(a_end), at(new, "local inserted"));
        assert_eq!(map.map_start(a_end), at(new, "function B"));
        assert_eq!(map.map_range(0, a_end), (0, at(new, "local inserted")));
    }

    /// A range lying entirely inside replaced text collapses to where the
    /// replacement starts, never ending before it starts.
    #[test]
    fn a_range_inside_replaced_text_collapses() {
        let old = "local x = 1\nlocal old_name = 2\nlocal y = 3\n";
        let new = "local x = 1\nreturn\nlocal y = 3\n";
        let map = OffsetMap::new(old, new);
        let (start, end) = map.map_range(at(old, "old_name"), at(old, "old_name") + 8);
        assert_eq!((start, end), (at(new, "return"), at(new, "return")));
    }

    /// Multi-byte characters: shared text around an edit that replaces one character
    /// with another sharing its leading byte is cut at character boundaries.
    #[test]
    fn multibyte_edits_cut_at_character_boundaries() {
        let old = "-- é\nlocal Описание = 1\nlocal z = 2\n";
        let new = "-- è\nlocal Описание = 1\nlocal z = 2\n";
        let map = OffsetMap::new(old, new);
        assert_eq!(map.map_start(at(old, "local z")), at(new, "local z"));
        let accent = at(old, "é");
        assert_eq!(map.map_start(accent), at(new, "è"));
        assert!(new.is_char_boundary(map.map_start(accent + 1)));
        // Every character start maps to a character start of the new text.
        let old = "-- 日本語 abc\nlocal a = 1\n";
        let new = "-- 日本 abc def\nlocal a = 1\n";
        let map = OffsetMap::new(old, new);
        for offset in (0..=old.len()).filter(|&o| old.is_char_boundary(o)) {
            assert!(new.is_char_boundary(map.map_start(offset)), "offset {offset}");
            assert!(new.is_char_boundary(map.map_end(offset)), "offset {offset}");
        }
    }

    /// A file on disk with CRLF endings and the buffer IntelliJ holds for it, with LF
    /// endings: every line is shared, however long the file, so every offset lands
    /// on its line and column in the other.
    #[test]
    fn crlf_and_lf_versions_share_every_line() {
        let lf: String = (0..400).map(|i| format!("function Widget:Method{i}() return \"Описание {i}\" end\n")).collect();
        let crlf = lf.replace('\n', "\r\n");
        assert!(crlf.len() > CHAR_DIFF_MAX);
        let line_col = |text: &str, offset: usize| {
            let before = &text[..offset];
            (before.matches('\n').count(), before.rsplit('\n').next().unwrap().len())
        };
        for (old, new) in [(&crlf, &lf), (&lf, &crlf)] {
            let map = OffsetMap::new(old, new);
            for (at, _) in old.match_indices("Method").chain(old.match_indices("end")) {
                assert_eq!(line_col(new, map.map_start(at)), line_col(old, at), "offset {at}");
            }
            // The end of a line maps to the end of that line.
            let eol = old.find('\n').unwrap() - usize::from(old.contains('\r'));
            assert_eq!(map.map_start(eol), new.find('\n').unwrap() - usize::from(new.contains('\r')));
        }
        // And with an edit besides: a line deleted from the CRLF version.
        let edited = lf.replace("function Widget:Method7() return \"Описание 7\" end\n", "");
        let map = OffsetMap::new(&crlf, &edited);
        let at = crlf.find("Method300").unwrap();
        assert_eq!(map.map_start(at), edited.find("Method300").unwrap());
    }

    /// Deleting a line and duplicating the one after it: the diff library slides the
    /// deletion past the equal line, leaving a stale index on its empty side, which
    /// once made the hunks overlap and carried every later offset too far.
    #[test]
    fn an_edit_next_to_identical_lines_maps_what_follows_exactly() {
        let old = "function Widget:Reset(value)\n    return value\n    print(value)\nend\n\nfunction Widget:Tail()\n    return 1\nend\n";
        for new in [
            old.replace("    return value\n", "    print(value)\n"),
            old.replace("    return value\n    print(value)\n", "    print(value)\n    print(value)\n    print(value)\n"),
        ] {
            let map = OffsetMap::new(old, &new);
            assert_eq!(map.map_start(at(old, "function Widget:Tail()")), at(&new, "function Widget:Tail()"), "{new:?}");
            assert_shared_text_is_equal(old, &new, &map);
        }
    }

    /// The text between and around the hunks is the same in both versions, the hunks
    /// are in order without overlapping, and the mapping never runs backwards or past
    /// the new text's end.
    fn assert_shared_text_is_equal(old: &str, new: &str, map: &OffsetMap) {
        let (mut old_at, mut new_at) = (0, 0);
        for (o, n) in &map.hunks {
            assert!(o.start >= old_at && n.start >= new_at && o.start <= o.end && n.start <= n.end, "{:?}", map.hunks);
            assert_eq!(old[old_at..o.start], new[new_at..n.start], "{:?}", map.hunks);
            (old_at, new_at) = (o.end, n.end);
        }
        assert_eq!(old[old_at..], new[new_at..], "{:?}", map.hunks);
        let mut last = 0;
        for offset in (0..=old.len()).filter(|&o| old.is_char_boundary(o)) {
            let mapped = map.map_start(offset);
            assert!(mapped >= last && mapped <= new.len(), "offset {offset}");
            last = mapped;
        }
    }

    /// Random line edits — deleting, inserting, duplicating and rewriting lines — of
    /// text made of few distinct lines, so identical lines sit next to the edits.
    #[test]
    fn random_line_edits_keep_shared_text_in_place() {
        const LINES: [&str; 6] = ["end", "    print(value)", "    return value", "", "-- é 日本", "function Widget:Run()"];
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        for _ in 0..2000 {
            let old: Vec<&str> = (0..2 + next(12)).map(|_| LINES[next(LINES.len())]).collect();
            let mut new = old.clone();
            for _ in 0..1 + next(3) {
                let i = next(new.len() + 1);
                match next(4) {
                    0 if i < new.len() => { new.remove(i); }
                    1 if i < new.len() => { let line = new[i]; new.insert(i, line); }
                    2 if i < new.len() => new[i] = LINES[next(LINES.len())],
                    _ => new.insert(i, LINES[next(LINES.len())]),
                }
            }
            let (old, new) = (old.join("\n"), new.join("\n"));
            assert_shared_text_is_equal(&old, &new, &OffsetMap::new(&old, &new));
        }
    }

    /// Offsets past the old text's end are clamped rather than carried past the new
    /// text's end.
    #[test]
    fn offsets_past_the_end_are_clamped() {
        let old = "local a = 1\n";
        let new = "local a = 1\nlocal b = 2\n";
        let map = OffsetMap::new(old, new);
        assert_eq!(map.map_start(old.len() + 50), new.len());
        let map = OffsetMap::new(new, old);
        assert_eq!(map.map_start(new.len() + 50), old.len());
    }

    /// Text that ends without a newline, and edits to its last line.
    #[test]
    fn edits_to_an_unterminated_last_line() {
        let old = "local a = 1\nlocal b = 2";
        let new = "local a = 1\nlocal bb = 2";
        let map = OffsetMap::new(old, new);
        assert_eq!(map.map_start(at(old, "= 2")), at(new, "= 2"));
        assert_eq!(map.map_start(old.len()), new.len());
    }
}
