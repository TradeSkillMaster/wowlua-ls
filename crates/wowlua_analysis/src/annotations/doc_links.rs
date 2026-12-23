//! `{@link Name}` in doc text: finding the links, and the text without them for
//! the places that can't show one.

use std::borrow::Cow;
use std::ops::Range;

/// A `{@link Target}` in doc text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineLink {
    /// The byte range of the whole tag, braces included.
    pub range: Range<usize>,
    /// The byte range of the target, which has no whitespace: a name, or a URL.
    pub target: Range<usize>,
}

/// The `{@link Target}`s in `text`, in order. Markdown code (`` `{@link Name}` ``)
/// shows the tag as written, so it holds none.
pub fn inline_links(text: &str) -> Vec<InlineLink> {
    let mut links = Vec::new();
    if !text.contains("{@link") {
        return links;
    }
    let mut at = 0;
    while let Some(found) = text[at..].find(['`', '{']) {
        let start = at + found;
        at = if text[start..].starts_with('`') {
            code_span_end(text, start)
        } else if let Some(link) = link_at(text, start) {
            let end = link.range.end;
            links.push(link);
            end
        } else {
            start + 1
        };
    }
    links
}

/// Where the code span the backticks at `start` open ends: after the next run of
/// as many. Backticks no such run follows are plain text.
fn code_span_end(text: &str, start: usize) -> usize {
    let run_end = |start: usize| start + text[start..].bytes().take_while(|&b| b == b'`').count();
    let opened = run_end(start);
    let mut at = opened;
    while let Some(found) = text[at..].find('`') {
        let end = run_end(at + found);
        if end - (at + found) == opened - start {
            return end;
        }
        at = end;
    }
    opened
}

/// The link whose `{` is at `start`.
fn link_at(text: &str, start: usize) -> Option<InlineLink> {
    let is_space = |c: char| c == ' ' || c == '\t';
    let after_tag = text[start..].strip_prefix("{@link")?;
    let rest = after_tag.trim_start_matches(is_space);
    if rest.len() == after_tag.len() {
        return None;
    }
    let len = rest.find(|c: char| c.is_whitespace() || matches!(c, '{' | '}')).filter(|&len| len > 0)?;
    let after = rest[len..].trim_start_matches(is_space).strip_prefix('}')?;
    let target = text.len() - rest.len();
    Some(InlineLink { range: start..text.len() - after.len(), target: target..target + len })
}

/// `text` with each `{@link Target}` replaced by what `render` makes of its target.
pub fn replace_inline_links(text: &str, mut render: impl FnMut(&str) -> String) -> Cow<'_, str> {
    let links = inline_links(text);
    if links.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for link in links {
        out.push_str(&text[copied..link.range.start]);
        out.push_str(&render(&text[link.target]));
        copied = link.range.end;
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// `text` with each `{@link Target}` reduced to its target, for where doc text
/// shows as plain text.
pub fn plain_doc_text(text: &str) -> Cow<'_, str> {
    replace_inline_links(text, str::to_string)
}

#[cfg(test)]
mod tests {
    use super::{inline_links, plain_doc_text};

    #[test]
    fn links_are_found_with_their_targets() {
        for (text, targets) in [
            ("one of {@link Mode} or {@link Codec:Encode}.", &["Mode", "Codec:Encode"][..]),
            ("{@link Mode}{@link Kind}", &["Mode", "Kind"]),
            ("{@link   Mode\t}", &["Mode"]),
            ("{@link https://example.com/a?b=c}", &["https://example.com/a?b=c"]),
            ("{{@link Mode}}", &["Mode"]),
            ("{@link {@link Mode}", &["Mode"]),
            ("режим {@link Окно}", &["Окно"]),
            // An unpaired backtick opens no code.
            ("a ` then {@link Mode}", &["Mode"]),
            ("`code` {@link Mode} `code`", &["Mode"]),
            ("``a ` b`` {@link Mode}", &["Mode"]),
        ] {
            let found: Vec<&str> = inline_links(text).into_iter().map(|link| &text[link.target]).collect();
            assert_eq!(found, targets, "{text}");
        }
    }

    #[test]
    fn other_braces_and_code_are_text() {
        for text in [
            "", "{@link}", "{@link }", "{@linkMode}", "{@link Mode", "{@link Mode the mode}", "{@see Mode}",
            "{ @link Mode }", "@link Mode", "{@link\nMode}", "{@link Mode\n}",
            "`{@link Mode}`", "``{@link Mode} ` ``", "```\n{@link Mode}\n```",
        ] {
            assert_eq!(inline_links(text), [], "{text}");
            assert_eq!(plain_doc_text(text), text);
        }
    }

    #[test]
    fn plain_text_keeps_the_targets() {
        assert_eq!(plain_doc_text("Use {@link Codec:Encode}(str), see `{@link}`."), "Use Codec:Encode(str), see `{@link}`.");
    }
}
