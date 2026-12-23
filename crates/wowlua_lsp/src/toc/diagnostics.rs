use crate::collections::HashSet;
use std::path::Path;

use super::{TocDocument, TocLine};
use super::schema;

/// Severity levels for TOC diagnostics (mirrors LSP DiagnosticSeverity).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TocSeverity {
    Error,
    Warning,
    Hint,
}

/// A diagnostic emitted from TOC file analysis.
#[derive(Debug, Clone)]
pub struct TocDiagnostic {
    pub code: &'static str,
    pub message: String,
    pub severity: TocSeverity,
    pub start: u32,
    pub end: u32,
}

/// Run all diagnostic checks on a parsed TOC file.
pub fn run_diagnostics(doc: &TocDocument, toc_dir: &Path) -> Vec<TocDiagnostic> {
    let mut diags = Vec::new();
    check_missing_interface(doc, &mut diags);
    check_duplicate_headers(doc, &mut diags);
    check_unknown_headers(doc, &mut diags);
    check_invalid_interface(doc, &mut diags);
    check_nonexistent_files(doc, toc_dir, &mut diags);
    check_invalid_game_types(doc, &mut diags);
    check_missing_colon(doc, &mut diags);
    diags
}

fn check_missing_interface(doc: &TocDocument, diags: &mut Vec<TocDiagnostic>) {
    let has_interface = doc.lines.iter().any(|line| {
        matches!(line, TocLine::Header { key, .. } if key.eq_ignore_ascii_case("Interface"))
    });
    if !has_interface {
        // Emit at the start of the file
        diags.push(TocDiagnostic {
            code: "toc-missing-interface",
            message: "Missing required `## Interface:` field.".to_string(),
            severity: TocSeverity::Warning,
            start: 0,
            end: 0,
        });
    }
}

fn check_duplicate_headers(doc: &TocDocument, diags: &mut Vec<TocDiagnostic>) {
    let mut seen: HashSet<String> = HashSet::default();
    for line in &doc.lines {
        if let TocLine::Header { key, key_range, .. } = line {
            // A repeat of these adds to the list instead of replacing it.
            if schema::appends_on_repeat(key) {
                continue;
            }
            let lower = key.to_ascii_lowercase();
            if !seen.insert(lower) {
                diags.push(TocDiagnostic {
                    code: "toc-duplicate-header",
                    message: format!("Duplicate header `## {}`.", key),
                    severity: TocSeverity::Warning,
                    start: key_range.0,
                    end: key_range.1,
                });
            }
        }
    }
}

fn check_unknown_headers(doc: &TocDocument, diags: &mut Vec<TocDiagnostic>) {
    for line in &doc.lines {
        if let TocLine::Header { key, key_range, .. } = line {
            if schema::is_custom_field(key) || schema::is_locale_field(key) {
                continue;
            }
            if !schema::is_known_header(key) {
                diags.push(TocDiagnostic {
                    code: "toc-unknown-header",
                    message: format!("Unknown TOC field `{}`. Use `X-{}` prefix for custom fields.", key, key),
                    severity: TocSeverity::Hint,
                    start: key_range.0,
                    end: key_range.1,
                });
            }
        }
    }
}

fn check_invalid_interface(doc: &TocDocument, diags: &mut Vec<TocDiagnostic>) {
    for line in &doc.lines {
        if let TocLine::Header { key, value, value_range, .. } = line {
            if !crate::flavor::is_interface_header(key) || value.is_empty() {
                continue;
            }
            // Interface can be comma-separated for multi-flavor TOCs
            for part in value.split(',') {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    continue;
                }
                // Skip packager replacement tokens like @toc-version-midnight@
                if trimmed.starts_with('@') && trimmed.ends_with('@') && trimmed.len() > 2 {
                    continue;
                }
                if trimmed.parse::<u32>().is_err() {
                    diags.push(TocDiagnostic {
                        code: "toc-invalid-interface",
                        message: format!("Invalid interface version `{}`. Expected a numeric value (e.g. `110002`).", trimmed),
                        severity: TocSeverity::Error,
                        start: value_range.0,
                        end: value_range.1,
                    });
                    break;
                }
            }
        }
    }
}

fn check_nonexistent_files(doc: &TocDocument, toc_dir: &Path, diags: &mut Vec<TocDiagnostic>) {
    for line in &doc.lines {
        if let TocLine::FilePath { path, path_range, directives, .. } = line {
            if path.is_empty() {
                continue;
            }
            // Skip paths with variables like [Family]/[Game]/[TextLocale] — can't
            // resolve without runtime context.
            if directives.iter().any(|d| crate::flavor::is_toc_path_variable(&d.kind)) {
                continue;
            }
            // Normalize backslashes to forward slashes for path resolution
            let normalized = path.replace('\\', "/");
            let resolved = crate::config::addon_file_path(toc_dir, &normalized);
            if !resolved.is_some_and(|path| path.exists()) {
                diags.push(TocDiagnostic {
                    code: "toc-nonexistent-file",
                    message: format!("File `{}` does not exist.", path),
                    severity: TocSeverity::Warning,
                    start: path_range.0,
                    end: path_range.1,
                });
            }
        }
    }
}

/// The two game-type load conditions. Header keys are matched case-insensitively
/// like every other header; directive keywords are matched exactly, the way
/// `config.rs::parse_file_line_directives` and the `FILE_DIRECTIVES` hover lookup
/// match them — so a miscased directive stays uniformly unrecognized.
const GAME_TYPE_CONDITIONS: [&str; 2] = ["AllowLoadGameType", "ExcludeLoadGameType"];

fn check_invalid_game_types(doc: &TocDocument, diags: &mut Vec<TocDiagnostic>) {
    let known_names: Vec<&str> = schema::GAME_TYPE_VALUES.iter().map(|(k, _)| *k).collect();
    // Report only the first unknown name per condition — one squiggle per bracket.
    let emit = |value: &str, range: (u32, u32), diags: &mut Vec<TocDiagnostic>| {
        if let Some(unknown) = crate::flavor::split_toc_list(value).find(|n| !known_names.contains(n)) {
            diags.push(TocDiagnostic {
                code: "toc-invalid-value",
                message: format!("Unknown game type `{}`. Known values: {}.", unknown, known_names.join(", ")),
                severity: TocSeverity::Warning,
                start: range.0,
                end: range.1,
            });
        }
    };

    for line in &doc.lines {
        match line {
            // `## AllowLoadGameType:` / `## ExcludeLoadGameType:` header values
            TocLine::Header { key, value, value_range, .. }
                if GAME_TYPE_CONDITIONS.iter().any(|c| key.eq_ignore_ascii_case(c)) =>
            {
                emit(value, *value_range, diags);
            }
            // Per-file `[AllowLoadGameType ...]` / `[ExcludeLoadGameType ...]` args
            TocLine::FilePath { directives, .. } => {
                for dir in directives.iter().filter(|d| GAME_TYPE_CONDITIONS.contains(&d.kind.as_str())) {
                    emit(&dir.args, dir.range, diags);
                }
            }
            _ => {}
        }
    }
}

fn check_missing_colon(doc: &TocDocument, diags: &mut Vec<TocDiagnostic>) {
    for line in &doc.lines {
        if let TocLine::Header { key, value, value_range, line_range, .. } = line {
            // A header with no colon was parsed: key is the whole line after `## `, value_range is (end, end)
            if value.is_empty() && value_range.0 == value_range.1 {
                // Check if it looks like a malformed header (key contains spaces suggesting missing colon)
                if key.contains(' ') || schema::is_known_header(key) {
                    diags.push(TocDiagnostic {
                        code: "toc-invalid-value",
                        message: format!("Header `## {}` is missing a colon separator.", key),
                        severity: TocSeverity::Warning,
                        start: line_range.0,
                        end: line_range.1,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toc::parse_toc;
    use std::path::PathBuf;

    fn run(text: &str) -> Vec<TocDiagnostic> {
        let doc = parse_toc(text);
        let tmp = PathBuf::from("/nonexistent-toc-test-dir");
        run_diagnostics(&doc, &tmp)
    }

    #[test]
    fn missing_interface() {
        let diags = run("## Title: Foo\n");
        assert!(diags.iter().any(|d| d.code == "toc-missing-interface"));
    }

    #[test]
    fn no_missing_interface_when_present() {
        let diags = run("## Interface: 110002\n## Title: Foo\n");
        assert!(!diags.iter().any(|d| d.code == "toc-missing-interface"));
    }

    #[test]
    fn duplicate_header() {
        let diags = run("## Interface: 110002\n## Title: A\n## Title: B\n");
        assert!(diags.iter().any(|d| d.code == "toc-duplicate-header"));
    }

    #[test]
    fn repeated_appending_header_not_duplicate() {
        // The client appends a repeat of these to the list rather than replacing it.
        let diags = run("## Interface: 110002\n## SavedVariables: A\n## SavedVariables: B\n## dependencies: C\n## Dependencies: D\n");
        assert!(!diags.iter().any(|d| d.code == "toc-duplicate-header"));
        // Other list headers keep only the last line.
        let diags = run("## Interface: 110002\n## OptionalDeps: A\n## OptionalDeps: B\n");
        assert!(diags.iter().any(|d| d.code == "toc-duplicate-header"));
    }

    #[test]
    fn unknown_header() {
        let diags = run("## Interface: 110002\n## Bogus: value\n");
        assert!(diags.iter().any(|d| d.code == "toc-unknown-header" && d.message.contains("Bogus")));
    }

    #[test]
    fn custom_field_not_flagged() {
        let diags = run("## Interface: 110002\n## X-Website: https://example.com\n");
        assert!(!diags.iter().any(|d| d.code == "toc-unknown-header"));
    }

    #[test]
    fn locale_field_not_flagged() {
        let diags = run("## Interface: 110002\n## Title-deDE: Mein Addon\n");
        assert!(!diags.iter().any(|d| d.code == "toc-unknown-header"));
    }

    #[test]
    fn flavor_specific_interface_not_flagged() {
        // Packager `## Interface-<Type>:` lines are interface headers, with their
        // values validated like `## Interface:`.
        let diags = run("## Interface: 110002\n## Interface-Classic: 11507\n## Interface-Cata: 40402\n");
        assert!(!diags.iter().any(|d| d.code == "toc-unknown-header"));
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-interface"));

        let diags = run("## Interface: 110002\n## Interface-Classic: abc\n");
        assert!(diags.iter().any(|d| d.code == "toc-invalid-interface"));
    }

    #[test]
    fn flavor_specific_interface_missing_colon() {
        let diags = run("## Interface: 110002\n## Interface-Classic\n");
        assert!(diags.iter().any(|d| d.code == "toc-invalid-value" && d.message.contains("missing a colon")));
    }

    #[test]
    fn invalid_interface_version() {
        let diags = run("## Interface: abc\n");
        assert!(diags.iter().any(|d| d.code == "toc-invalid-interface"));
    }

    #[test]
    fn valid_multi_interface() {
        let diags = run("## Interface: 110002, 11503\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-interface"));
    }

    #[test]
    fn packager_replacement_tokens_in_interface() {
        let diags = run("## Interface: @toc-version-midnight@, @toc-version-retail@\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-interface"));
    }

    #[test]
    fn invalid_game_type_header() {
        let diags = run("## Interface: 110002\n## AllowLoadGameType: bogustype\n");
        assert!(diags.iter().any(|d| d.code == "toc-invalid-value" && d.message.contains("bogustype")));
    }

    #[test]
    fn valid_game_type() {
        let diags = run("## Interface: 110002\n## AllowLoadGameType: mainline, cata\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));
    }

    #[test]
    fn valid_game_type_vanilla_tbc() {
        let diags = run("## Interface: 110002\n## AllowLoadGameType: vanilla, tbc\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));
    }

    #[test]
    fn valid_game_type_camelot() {
        // Forever's game type, in Blizzard's own header and per-line forms, and
        // its `forever` alias.
        let diags = run("## Interface: 16001\n## AllowLoadGameType: standard, camelot\nCore.lua [ExcludeLoadGameType camelot]\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));
        let diags = run("## Interface: 16001\n## AllowLoadGameType: forever\nCore.lua [ExcludeLoadGameType standard, forever]\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));
    }

    #[test]
    fn nonexistent_file() {
        let diags = run("## Interface: 110002\nSomeFile.lua\n");
        assert!(diags.iter().any(|d| d.code == "toc-nonexistent-file"));
    }

    #[test]
    fn suffix_directive_reports_clean_path() {
        // The trailing `[AllowLoadGameType ...]` must not leak into the path used
        // for the existence check (previously the whole line became the "path").
        let diags = run("## Interface: 110002\nDisplay/AuraIconRetail.lua [AllowLoadGameType mainline]\n");
        let file_diag = diags.iter().find(|d| d.code == "toc-nonexistent-file").unwrap();
        assert!(file_diag.message.contains("Display/AuraIconRetail.lua"));
        assert!(!file_diag.message.contains("AllowLoadGameType"));
    }

    #[test]
    fn valid_suffix_game_type() {
        let diags = run("## Interface: 110002\nRetail.lua [AllowLoadGameType mainline]\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));
    }

    #[test]
    fn invalid_suffix_game_type() {
        let diags = run("## Interface: 110002\nRetail.lua [AllowLoadGameType bogustype]\n");
        assert!(diags.iter().any(|d| d.code == "toc-invalid-value" && d.message.contains("bogustype")));
    }

    #[test]
    fn suffix_locale_condition_reports_clean_path() {
        // A non-flavor condition must also be stripped from the resolved path.
        let diags = run("## Interface: 110002\nStrings.lua [AllowLoadTextLocale enUS, frFR]\n");
        let file_diag = diags.iter().find(|d| d.code == "toc-nonexistent-file").unwrap();
        assert!(file_diag.message.contains("Strings.lua"));
        assert!(!file_diag.message.contains("AllowLoadTextLocale"));
    }

    #[test]
    fn path_variable_skips_existence_check() {
        // `[Family]` marks an unresolvable path — no nonexistent-file warning, even
        // with a trailing game-type condition on the same line.
        let diags = run("## Interface: 110002\n[Family]Shared/Core.lua [AllowLoadGameType classic]\n");
        assert!(!diags.iter().any(|d| d.code == "toc-nonexistent-file"));
        // ...but an invalid game type in that condition is still reported.
        let diags = run("## Interface: 110002\n[Family]Shared/Core.lua [AllowLoadGameType bogus]\n");
        assert!(diags.iter().any(|d| d.code == "toc-invalid-value" && d.message.contains("bogus")));
    }

    #[test]
    fn exclude_load_game_type_header_known() {
        // `ExcludeLoadGameType` is a real header: no unknown-field hint, and its
        // values are validated like AllowLoadGameType.
        let diags = run("## Interface: 110002\n## ExcludeLoadGameType: vanilla\n");
        assert!(!diags.iter().any(|d| d.code == "toc-unknown-header"));
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));

        let diags = run("## Interface: 110002\n## ExcludeLoadGameType: bogustype\n");
        assert!(diags.iter().any(|d| d.code == "toc-invalid-value" && d.message.contains("bogustype")));
    }

    #[test]
    fn exclude_load_game_type_directive() {
        let diags = run("## Interface: 110002\nTableBuilder.lua [ExcludeLoadGameType vanilla tbc wrath]\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));
        let file_diag = diags.iter().find(|d| d.code == "toc-nonexistent-file").unwrap();
        assert!(!file_diag.message.contains("ExcludeLoadGameType"));

        let diags = run("## Interface: 110002\nData.lua [ExcludeLoadGameType bogustype]\n");
        assert!(diags.iter().any(|d| d.code == "toc-invalid-value" && d.message.contains("bogustype")));
    }

    #[test]
    fn space_separated_game_types_not_flagged() {
        // Blizzard's TOCs write these without commas — each name must be validated
        // separately rather than as one run-together value.
        let diags = run("## Interface: 110002\nCore.lua [AllowLoadGameType tbc wrath cata mists]\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));
    }

    #[test]
    fn standard_game_type_not_flagged() {
        let diags = run("## Interface: 110002\nData.lua [AllowLoadGameType standard, plunderstorm]\n");
        assert!(!diags.iter().any(|d| d.code == "toc-invalid-value"));
    }
}
