//! What is wrong with a `.wowluarc.json`, located in its text: why it failed to
//! load, and the settings in it that do nothing (unknown keys, diagnostic codes,
//! severities and flavors). The language server shows these as diagnostics on the
//! file, and `check` prints them, since a mistake there otherwise changes nothing
//! a user can see.

use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// The name of a project config file.
pub const CONFIG_FILE_NAME: &str = ".wowluarc.json";

/// Deepest JSON nesting [`Spans::of`] walks, which serde_json's own recursion
/// limit (128) keeps any config that parses within.
const MAX_JSON_DEPTH: usize = 128;

/// A problem in a `.wowluarc.json`, at a byte range of its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigProblem {
    pub start: usize,
    pub end: usize,
    pub message: String,
}

/// What the server runs with for a folder whose `.wowluarc.json` failed to load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InEffect {
    /// The settings it last loaded from the file (a reload that failed).
    Previous,
    /// The folder has no settings of its own: its files use the nearest config
    /// above it, in this directory.
    Parent(PathBuf),
    /// No config applies: its files use the default settings.
    Defaults,
}

/// Why a `.wowluarc.json` failed to load, and what is used instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadFailure {
    pub problem: ConfigProblem,
    pub in_effect: InEffect,
}

/// Everything wrong with one `.wowluarc.json`.
#[derive(Clone, Debug)]
pub struct ConfigReport {
    pub path: PathBuf,
    /// The text read, which the problems' offsets index.
    pub text: String,
    /// Set when the file failed to load: none of its settings apply.
    pub failure: Option<LoadFailure>,
    /// Settings that do nothing. Diagnostic codes aren't among them: which codes
    /// exist depends on the plugins loaded, so [`Self::warnings`] checks them.
    warnings: Vec<ConfigProblem>,
    /// Every diagnostic code the file names: `diagnostics.disable` and `.enable`
    /// entries and `diagnostics.severity` keys.
    codes: Vec<(String, Range<usize>)>,
}

impl ConfigReport {
    pub(super) fn new(path: PathBuf, text: String) -> Self {
        ConfigReport { path, text, failure: None, warnings: Vec::new(), codes: Vec::new() }
    }

    /// Record that the file failed to load. What is used instead is settled by
    /// whoever loads it (`ProjectConfigs::try_load`), which knows the other configs.
    pub(super) fn fail(&mut self, problem: ConfigProblem) {
        self.failure = Some(LoadFailure { problem, in_effect: InEffect::Defaults });
    }

    pub(super) fn warn(&mut self, range: Range<usize>, message: String) {
        self.warnings.push(ConfigProblem { start: range.start, end: range.end, message });
    }

    pub(super) fn name_code(&mut self, code: String, range: Range<usize>) {
        self.codes.push((code, range));
    }

    /// The settings in the file that do nothing, in file order: those found when
    /// it loaded, and each diagnostic code that is neither a built-in diagnostic's
    /// nor one of `plugin_codes`.
    pub fn warnings(&self, plugin_codes: &[String]) -> Vec<ConfigProblem> {
        let mut warnings = self.warnings.clone();
        for (code, range) in &self.codes {
            let known = crate::diagnostics::is_catalog_code(code)
                || plugin_codes.iter().any(|plugin_code| plugin_code == code);
            if !known {
                warnings.push(ConfigProblem {
                    start: range.start,
                    end: range.end,
                    message: format!("unknown diagnostic code '{code}'"),
                });
            }
        }
        warnings.sort_by_key(|problem| (problem.start, problem.end));
        warnings
    }

    /// The 1-based line of byte `offset` in the file.
    pub fn line_of(&self, offset: usize) -> usize {
        self.text.as_bytes()[..offset.min(self.text.len())].iter().filter(|&&b| b == b'\n').count() + 1
    }

    /// What the server uses for the folder while the file fails to load, as a
    /// sentence; `display` shows a path to the user. None when it loaded.
    pub fn in_effect_note(&self, display: impl Fn(&Path) -> String) -> Option<String> {
        let failure = self.failure.as_ref()?;
        let folder = match display(self.path.parent().unwrap_or(&self.path)) {
            shown if shown.is_empty() => "the workspace".to_string(),
            shown => shown,
        };
        Some(match &failure.in_effect {
            InEffect::Previous => "Until it's fixed, the settings last loaded from it stay in effect.".to_string(),
            InEffect::Parent(dir) => format!(
                "Until it's fixed, files in {folder} use {} instead.",
                display(&dir.join(CONFIG_FILE_NAME)),
            ),
            InEffect::Defaults => format!("Until it's fixed, files in {folder} use the default settings."),
        })
    }
}

/// Parse `report.text` as `T`, recording why it can't be, and every key `T`
/// doesn't have, as a warning. Returns the value and where each value in the
/// text is.
pub(super) fn parse_config<T: DeserializeOwned>(report: &mut ConfigReport) -> (Option<T>, Spans) {
    let spans = Spans::of(&report.text);
    let mut unknown: Vec<Vec<Step>> = Vec::new();
    let mut de = serde_json::Deserializer::from_str(&report.text);
    let parsed = serde_ignored::deserialize(&mut de, |path| {
        let mut steps = Vec::new();
        path_steps(&path, &mut steps);
        unknown.push(steps);
    })
    .and_then(|value| de.end().map(|()| value));
    match parsed {
        Ok(value) => {
            for path in unknown {
                let range = spans.key(&path).unwrap_or(0..0);
                report.warn(range, format!("unknown setting '{}'", display_path(&path)));
            }
            (Some(value), spans)
        }
        Err(error) => {
            report.fail(error_problem(&report.text, &spans, &error));
            (None, spans)
        }
    }
}

/// `path`'s steps, outermost first.
fn path_steps(path: &serde_ignored::Path, out: &mut Vec<Step>) {
    match path {
        serde_ignored::Path::Root => {}
        serde_ignored::Path::Seq { parent, index } => {
            path_steps(parent, out);
            out.push(Step::Index(*index));
        }
        serde_ignored::Path::Map { parent, key } => {
            path_steps(parent, out);
            out.push(Step::Key(key.clone()));
        }
        serde_ignored::Path::Some { parent }
        | serde_ignored::Path::NewtypeStruct { parent }
        | serde_ignored::Path::NewtypeVariant { parent } => path_steps(parent, out),
    }
}

/// A path as the user writes it: `hint.enable`, `diagnostics.disable[2]`.
fn display_path(path: &[Step]) -> String {
    let mut out = String::new();
    for step in path {
        match step {
            Step::Key(key) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(key);
            }
            Step::Index(index) => out.push_str(&format!("[{index}]")),
        }
    }
    out
}

/// The problem `error` reports, located at what it's about: the value of the
/// wrong type, the comment, the trailing comma.
fn error_problem(text: &str, spans: &Spans, error: &serde_json::Error) -> ConfigProblem {
    // serde_json appends the position, which the range carries instead.
    let full = error.to_string();
    let mut message = match full.rfind(" at line ") {
        Some(at) => full[..at].to_string(),
        None => full,
    };
    let offset = error_offset(text, error.line(), error.column());
    if error.classify() == serde_json::error::Category::Data
        && let Some((range, path, is_key)) = spans.innermost_at(value_offset(text, offset))
    {
        if !is_key && !path.is_empty() {
            message = format!("{}: {message}", display_path(path));
        }
        return ConfigProblem { start: range.start, end: range.end, message };
    }
    let rest = &text[offset..];
    if rest.starts_with("//") || rest.starts_with("/*") {
        let end = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else {
            rest[2..].find("*/").map_or(rest.len(), |close| close + 4)
        };
        return ConfigProblem {
            start: offset,
            end: offset + end,
            message: format!("comments aren't allowed: {CONFIG_FILE_NAME} is plain JSON"),
        };
    }
    if message.starts_with("trailing comma") {
        let before = text[..offset].trim_end();
        if before.ends_with(',') {
            return ConfigProblem { start: before.len() - 1, end: before.len(), message };
        }
    }
    // The character the parser stopped at, if it isn't the end of a line.
    let end = match rest.chars().next() {
        Some(c) if c != '\n' && c != '\r' => offset + c.len_utf8(),
        _ => offset,
    };
    ConfigProblem { start: offset, end, message }
}

/// The byte offset of serde_json's 1-based `line` and `column` (a byte count,
/// pointing at the byte the parser stopped at; 0 when it stopped at the line
/// break before the line), clamped into `text` and onto a character boundary.
fn error_offset(text: &str, line: usize, column: usize) -> usize {
    let line_start: usize = text.split_inclusive('\n').take(line.saturating_sub(1)).map(str::len).sum();
    let mut offset = if column == 0 { line_start.saturating_sub(1) } else { line_start + column - 1 };
    offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Where the value a type error at `offset` is about starts. serde_json reports
/// the last byte it consumed: inside a scalar it read, but before an object or
/// array it only peeked at, which then starts at the next non-blank byte.
fn value_offset(text: &str, offset: usize) -> usize {
    let bytes = text.as_bytes();
    if !matches!(bytes.get(offset), Some(b' ' | b'\t' | b'\n' | b'\r' | b':' | b',' | b'[')) {
        return offset;
    }
    let mut next = offset + 1;
    while matches!(bytes.get(next), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        next += 1;
    }
    next
}

/// A step of the path to a value in a JSON document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Key(String),
    Index(usize),
}

impl Step {
    pub(super) fn key(key: &str) -> Step {
        Step::Key(key.to_string())
    }
}

/// A value in a JSON document: its path, where it is, and where its key is when
/// it's an object member.
#[derive(Debug)]
struct Located {
    path: Vec<Step>,
    key: Option<Range<usize>>,
    value: Range<usize>,
}

/// Where each value of a JSON document is, which serde_json doesn't keep.
#[derive(Debug, Default)]
pub(super) struct Spans {
    values: Vec<Located>,
}

impl Spans {
    /// The spans of `text`, as far as it is JSON: a value the text breaks off
    /// inside isn't recorded, nor anything after it.
    pub(super) fn of(text: &str) -> Spans {
        let mut scanner = Scanner { text, pos: 0, out: Vec::new() };
        let _ = scanner.value(&mut Vec::new(), None, 0);
        Spans { values: scanner.out }
    }

    fn find(&self, path: &[Step]) -> Option<&Located> {
        self.values.iter().find(|located| located.path == path)
    }

    /// Where the value at `path` is.
    pub(super) fn value(&self, path: &[Step]) -> Option<Range<usize>> {
        self.find(path).map(|located| located.value.clone())
    }

    /// Where the key of the object member at `path` is.
    pub(super) fn key(&self, path: &[Step]) -> Option<Range<usize>> {
        self.find(path).and_then(|located| located.key.clone())
    }

    /// The smallest key or value `offset` is in, with the path of its value and
    /// whether it's the key.
    fn innermost_at(&self, offset: usize) -> Option<(Range<usize>, &[Step], bool)> {
        let mut best: Option<(Range<usize>, &[Step], bool)> = None;
        for located in &self.values {
            let candidates = located.key.iter().map(|key| (key, true)).chain([(&located.value, false)]);
            for (range, is_key) in candidates {
                if range.contains(&offset) && best.as_ref().is_none_or(|(b, _, _)| range.len() < b.len()) {
                    best = Some((range.clone(), &located.path, is_key));
                }
            }
        }
        best
    }
}

struct Scanner<'a> {
    text: &'a str,
    pos: usize,
    out: Vec<Located>,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.skip_whitespace();
        let ate = self.peek() == Some(byte);
        if ate {
            self.pos += 1;
        }
        ate
    }

    /// Scan the value at the cursor, recording it and everything in it under
    /// `path`. None when the text isn't JSON there.
    fn value(&mut self, path: &mut Vec<Step>, key: Option<Range<usize>>, depth: usize) -> Option<()> {
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        self.skip_whitespace();
        let start = self.pos;
        match self.peek()? {
            b'{' => {
                self.pos += 1;
                if !self.eat(b'}') {
                    loop {
                        self.skip_whitespace();
                        let key_range = self.string()?;
                        let name: String = serde_json::from_str(&self.text[key_range.clone()]).ok()?;
                        if !self.eat(b':') {
                            return None;
                        }
                        path.push(Step::Key(name));
                        let scanned = self.value(path, Some(key_range), depth + 1);
                        path.pop();
                        scanned?;
                        if self.eat(b',') {
                            continue;
                        }
                        if self.eat(b'}') {
                            break;
                        }
                        return None;
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                if !self.eat(b']') {
                    let mut index = 0;
                    loop {
                        path.push(Step::Index(index));
                        let scanned = self.value(path, None, depth + 1);
                        path.pop();
                        scanned?;
                        index += 1;
                        if self.eat(b',') {
                            continue;
                        }
                        if self.eat(b']') {
                            break;
                        }
                        return None;
                    }
                }
            }
            b'"' => {
                self.string()?;
            }
            _ => {
                let len = self.text.as_bytes()[self.pos..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
                    .count();
                if len == 0 {
                    return None;
                }
                self.pos += len;
            }
        }
        self.out.push(Located { path: path.clone(), key, value: start..self.pos });
        Some(())
    }

    /// Scan the string at the cursor, quotes included.
    fn string(&mut self) -> Option<Range<usize>> {
        if self.peek() != Some(b'"') {
            return None;
        }
        let start = self.pos;
        self.pos += 1;
        loop {
            match self.peek()? {
                b'"' => {
                    self.pos += 1;
                    return Some(start..self.pos);
                }
                b'\\' => self.pos += 2,
                _ => self.pos += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize, Debug)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code)]
    struct Shape {
        ignore: Option<Vec<String>>,
        hint: Option<HintShape>,
    }

    #[derive(serde::Deserialize, Debug)]
    #[allow(dead_code)]
    struct HintShape {
        enable: Option<bool>,
    }

    fn parse(text: &str) -> ConfigReport {
        let mut report = ConfigReport::new(PathBuf::from("/addon/.wowluarc.json"), text.to_string());
        let _ = parse_config::<Shape>(&mut report);
        report
    }

    /// The text a problem's range covers, and its message.
    fn located(report: &ConfigReport, problem: &ConfigProblem) -> (String, String) {
        (report.text[problem.start..problem.end].to_string(), problem.message.clone())
    }

    fn failure(text: &str) -> (String, String) {
        let report = parse(text);
        let failure = report.failure.as_ref().expect("the config fails to load");
        located(&report, &failure.problem)
    }

    #[test]
    fn spans_locate_keys_and_values_by_path() {
        let text = "{\n  \"a\": [1, {\"b\\\"c\": true}],\n  \"é\": \"x\"\n}";
        let spans = Spans::of(text);
        let at = |range: Option<Range<usize>>| range.map(|r| &text[r]);
        assert_eq!(at(spans.value(&[Step::key("a"), Step::Index(0)])), Some("1"));
        assert_eq!(at(spans.key(&[Step::key("a"), Step::Index(1), Step::key("b\"c")])), Some("\"b\\\"c\""));
        assert_eq!(at(spans.value(&[Step::key("a"), Step::Index(1), Step::key("b\"c")])), Some("true"));
        assert_eq!(at(spans.value(&[Step::key("é")])), Some("\"x\""));
        assert_eq!(at(spans.value(&[])), Some(text));
    }

    #[test]
    fn spans_of_broken_json_keep_what_came_before() {
        let text = "{ \"a\": 1, \"b\": [2, }";
        let spans = Spans::of(text);
        assert_eq!(spans.value(&[Step::key("a")]).map(|r| &text[r]), Some("1"));
        assert_eq!(spans.value(&[Step::key("b"), Step::Index(0)]).map(|r| &text[r]), Some("2"));
        assert!(spans.value(&[]).is_none());
        // Nesting past serde_json's own limit is cut off, not followed.
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        assert!(Spans::of(&deep).value(&[]).is_none());
    }

    #[test]
    fn trailing_commas_are_located_at_the_comma() {
        assert_eq!(failure("{\n  \"ignore\": [\"a\",],\n}"), (",".to_string(), "trailing comma".to_string()));
        assert_eq!(failure("{\n  \"ignore\": [\"a\"],\n}"), (",".to_string(), "trailing comma".to_string()));
    }

    #[test]
    fn comments_are_located_and_named() {
        let message = "comments aren't allowed: .wowluarc.json is plain JSON".to_string();
        assert_eq!(failure("{\n  // no libs\n  \"ignore\": []\n}"), ("// no libs".to_string(), message.clone()));
        assert_eq!(failure("{\n  \"ignore\": [] /* libs */\n}"), ("/* libs */".to_string(), message.clone()));
        assert_eq!(failure("{ \"ignore\": [] /* unclosed"), ("/* unclosed".to_string(), message));
    }

    #[test]
    fn a_value_of_the_wrong_type_is_located_at_the_value() {
        assert_eq!(
            failure("{\n  \"ignore\": \"Libs/\"\n}"),
            ("\"Libs/\"".to_string(), "ignore: invalid type: string \"Libs/\", expected a sequence".to_string()),
        );
        assert_eq!(
            failure("{ \"hint\": { \"enable\": {\"on\": 1} } }"),
            ("{\"on\": 1}".to_string(), "hint.enable: invalid type: map, expected a boolean".to_string()),
        );
        assert_eq!(
            failure("{ \"ignore\": [\"a\", 2] }"),
            ("2".to_string(), "ignore[1]: invalid type: integer `2`, expected a string".to_string()),
        );
        assert_eq!(
            failure("{ \"ignore\": [{\"a\": 1}] }"),
            ("{\"a\": 1}".to_string(), "ignore[0]: invalid type: map, expected a string".to_string()),
        );
        assert_eq!(
            failure("{ \"hint\": {\"enable\":[]} }"),
            ("[]".to_string(), "hint.enable: invalid type: sequence, expected a boolean".to_string()),
        );
        assert_eq!(
            failure("{ \"ignore\": [], \"ignore\": [] }"),
            ("\"ignore\"".to_string(), "duplicate field `ignore`".to_string()),
        );
    }

    #[test]
    fn syntax_errors_point_where_parsing_stopped() {
        assert_eq!(failure("{ \"ignore\": [] }\nx"), ("x".to_string(), "trailing characters".to_string()));
        // Stopped at a line break: an empty range at the end of the line.
        let report = parse("{\n  \"hint\": tru\n}");
        let problem = &report.failure.as_ref().unwrap().problem;
        assert_eq!((problem.start, problem.end), (15, 15), "just after `tru`");
        assert_eq!(problem.message, "expected ident");
        let report = parse("{\n  \"ignore\": []\n");
        let problem = &report.failure.as_ref().unwrap().problem;
        assert_eq!((problem.start, problem.end, problem.message.as_str()), (16, 16, "EOF while parsing an object"));
        assert_eq!(report.line_of(problem.start), 2);
        let report = parse("");
        assert_eq!(report.failure.unwrap().problem, ConfigProblem { start: 0, end: 0, message: "EOF while parsing a value".to_string() });
    }

    #[test]
    fn unknown_keys_are_warnings_at_the_key() {
        let report = parse("{\n  \"ignor\": [\"Libs/\"],\n  \"hint\": { \"enabel\": true, \"enable\": true },\n  \"extra\": { \"a\": 1 }\n}");
        assert!(report.failure.is_none());
        let warnings: Vec<_> = report.warnings(&[]).iter().map(|w| located(&report, w)).collect();
        assert_eq!(warnings, vec![
            ("\"ignor\"".to_string(), "unknown setting 'ignor'".to_string()),
            ("\"enabel\"".to_string(), "unknown setting 'hint.enabel'".to_string()),
            ("\"extra\"".to_string(), "unknown setting 'extra'".to_string()),
        ]);
    }

    #[test]
    fn diagnostic_codes_are_checked_against_the_catalog_and_plugins() {
        let mut report = ConfigReport::new(PathBuf::from("/a/.wowluarc.json"), "\"undefined-global\" \"undefined-globl\" \"my-plugin-code\"".to_string());
        report.name_code("undefined-global".to_string(), 0..18);
        report.name_code("undefined-globl".to_string(), 19..36);
        report.name_code("my-plugin-code".to_string(), 37..53);
        let messages = |plugins: &[String]| report.warnings(plugins).into_iter().map(|w| w.message).collect::<Vec<_>>();
        assert_eq!(messages(&[]), vec!["unknown diagnostic code 'undefined-globl'", "unknown diagnostic code 'my-plugin-code'"]);
        assert_eq!(messages(&["my-plugin-code".to_string()]), vec!["unknown diagnostic code 'undefined-globl'"]);
    }

    #[test]
    fn the_note_says_what_is_in_effect() {
        let display = |path: &Path| path.strip_prefix("/ws").unwrap_or(path).display().to_string();
        let mut report = parse("{,}");
        let note = |report: &ConfigReport| report.in_effect_note(display);
        report.path = PathBuf::from("/ws/Addon/.wowluarc.json");
        assert_eq!(note(&report).unwrap(), "Until it's fixed, files in Addon use the default settings.");
        report.failure.as_mut().unwrap().in_effect = InEffect::Parent(PathBuf::from("/ws"));
        assert_eq!(note(&report).unwrap(), "Until it's fixed, files in Addon use .wowluarc.json instead.");
        report.failure.as_mut().unwrap().in_effect = InEffect::Previous;
        assert_eq!(note(&report).unwrap(), "Until it's fixed, the settings last loaded from it stay in effect.");
        report.path = PathBuf::from("/ws/.wowluarc.json");
        report.failure.as_mut().unwrap().in_effect = InEffect::Defaults;
        assert_eq!(note(&report).unwrap(), "Until it's fixed, files in the workspace use the default settings.");
        assert!(note(&parse("{}")).is_none());
    }
}
