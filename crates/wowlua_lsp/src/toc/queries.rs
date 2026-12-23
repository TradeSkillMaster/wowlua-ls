use std::path::{Path, PathBuf};

use super::{TocDocument, TocLine, line_at_offset};
use super::schema::{self, TocValueKind};

/// Result of a hover query on a TOC file.
#[derive(Debug, Clone)]
pub struct TocHover {
    pub type_str: String,
    pub doc: Option<String>,
}

/// A completion item for TOC files.
#[derive(Debug, Clone)]
pub struct TocCompletion {
    pub label: String,
    pub detail: Option<String>,
    pub insert_text: Option<String>,
    /// Byte range the item replaces, when it's wider than the word at the cursor.
    pub replace_range: Option<(u32, u32)>,
}

/// Hover at a byte offset in a TOC file.
pub fn hover_at(doc: &TocDocument, offset: u32) -> Option<TocHover> {
    let line = line_at_offset(doc, offset)?;
    match line {
        TocLine::Header { key, key_range, value, value_range, .. } => {
            if offset >= key_range.0 && offset <= key_range.1 {
                // Cursor on key: show field documentation
                hover_field_key(key)
            } else if offset >= value_range.0 && offset <= value_range.1 {
                // Cursor on value: show value-specific info
                hover_field_value(key, value)
            } else {
                hover_field_key(key)
            }
        }
        TocLine::FilePath { path, directives, .. } => {
            let mut parts = Vec::new();
            for dir in directives {
                if let Some((_, doc)) = schema::FILE_DIRECTIVES.iter().find(|(k, _)| *k == dir.kind) {
                    parts.push(format!("`[{}]`: {}", dir.kind, doc));
                }
            }
            if !path.is_empty() {
                parts.push(format!("File: `{}`", path));
            }
            if parts.is_empty() {
                None
            } else {
                Some(TocHover {
                    type_str: parts.join("\n\n"),
                    doc: None,
                })
            }
        }
        TocLine::Comment { .. } | TocLine::Empty { .. } => None,
    }
}

fn hover_field_key(key: &str) -> Option<TocHover> {
    if let Some(field) = schema::lookup_field(key) {
        let type_str = format!("## {}", field.name);
        Some(TocHover {
            type_str,
            doc: Some(field.doc.to_string()),
        })
    } else if schema::is_custom_field(key) {
        Some(TocHover {
            type_str: format!("## {} (custom field)", key),
            doc: Some("Custom addon-specific metadata field. The `X-` prefix indicates a non-standard extension.".to_string()),
        })
    } else if schema::is_locale_field(key) {
        Some(TocHover {
            type_str: format!("## {} (localized)", key),
            doc: Some("Locale-specific override. Displayed when the client's locale matches the suffix.".to_string()),
        })
    } else if crate::flavor::is_interface_header(key) {
        Some(TocHover {
            type_str: format!("## {} (flavor-specific)", key),
            doc: Some("Interface version(s) for one game flavor, read by addon packagers that build per-flavor TOC files from a single TOC. The game client reads only `## Interface:`.".to_string()),
        })
    } else {
        None
    }
}

fn hover_field_value(key: &str, value: &str) -> Option<TocHover> {
    let value_kind = if crate::flavor::is_interface_header(key) {
        TocValueKind::InterfaceVersion
    } else {
        schema::lookup_field(key)?.value_kind
    };
    match value_kind {
        TocValueKind::InterfaceVersion => {
            // Show expansion names for each version
            let labels: Vec<String> = value
                .split(',')
                .filter_map(|part| {
                    let trimmed = part.trim();
                    let ver: u32 = trimmed.parse().ok()?;
                    if let Some(label) = schema::interface_version_label(ver) {
                        Some(format!("`{}` — {}", trimmed, label))
                    } else {
                        Some(format!("`{}`", trimmed))
                    }
                })
                .collect();
            if labels.is_empty() {
                None
            } else {
                Some(TocHover {
                    type_str: labels.join("  \n"),
                    doc: None,
                })
            }
        }
        TocValueKind::GameTypeList => {
            let descs: Vec<String> = crate::flavor::split_toc_list(value)
                .filter_map(|name| {
                    let (_, desc) = schema::GAME_TYPE_VALUES.iter().find(|(k, _)| *k == name)?;
                    Some(format!("`{}` — {}", name, desc))
                })
                .collect();
            if descs.is_empty() {
                None
            } else {
                Some(TocHover {
                    type_str: descs.join("\n"),
                    doc: None,
                })
            }
        }
        _ => None,
    }
}

/// Completions at a byte offset in a TOC file.
pub fn completions_at(doc: &TocDocument, text: &str, offset: u32, toc_dir: Option<&Path>) -> Vec<TocCompletion> {
    // Determine what line we're on and where in the line
    let line = line_at_offset(doc, offset);

    match line {
        Some(TocLine::Header { key, key_range, value_range, .. }) => {
            if offset <= key_range.1 {
                // Cursor is in the key area — complete field names
                complete_field_names(doc, key)
            } else if offset >= value_range.0 {
                // Cursor is in the value area — complete values
                complete_field_values(key)
            } else {
                Vec::new()
            }
        }
        Some(TocLine::FilePath { directives, path, path_range, .. }) => {
            let Some(dir) = toc_dir else {
                return Vec::new();
            };
            // Complete the path the line parsed, from its start to the cursor; on
            // a line of directives alone, a path starting at the cursor. Never
            // inside a `[...]` bracket or past the path's end.
            let (start, end) = if path.is_empty() { (offset, offset) } else { *path_range };
            let in_bracket = directives.iter().any(|d| d.range.0 < offset && offset < d.range.1);
            if in_bracket || offset < start || offset > end {
                return Vec::new();
            }
            complete_file_paths(text, start, offset, dir, preferred_separator(doc))
        }
        Some(TocLine::Empty { .. }) | None => {
            // On an empty line, offer both header and file completions
            let prefix = line_text_at_offset(text, offset);
            if prefix.starts_with("## ") || prefix.starts_with("##") {
                complete_field_names(doc, "")
            } else if let Some(dir) = toc_dir {
                complete_file_paths(text, offset, offset, dir, preferred_separator(doc))
            } else {
                Vec::new()
            }
        }
        Some(TocLine::Comment { .. }) => Vec::new(),
    }
}

fn complete_field_names(doc: &TocDocument, _prefix: &str) -> Vec<TocCompletion> {
    // Collect already-present headers to avoid suggesting duplicates. A repeat of
    // an appending list header is no duplicate, so those stay on offer.
    let present: crate::collections::HashSet<String> = doc.lines.iter().filter_map(|line| {
        if let TocLine::Header { key, .. } = line
            && !schema::appends_on_repeat(key)
        {
            Some(key.to_ascii_lowercase())
        } else {
            None
        }
    }).collect();

    schema::TOC_FIELD_CATALOG
        .iter()
        .filter(|f| !present.contains(&f.name.to_ascii_lowercase()))
        .map(|f| {
            let detail = if f.required {
                Some("(required)".to_string())
            } else {
                None
            };
            TocCompletion {
                label: f.name.to_string(),
                detail,
                insert_text: Some(format!("{}: ", f.name)),
                replace_range: None,
            }
        })
        .collect()
}

fn complete_field_values(key: &str) -> Vec<TocCompletion> {
    let Some(field) = schema::lookup_field(key) else {
        return Vec::new();
    };
    match field.value_kind {
        TocValueKind::GameTypeList => {
            schema::GAME_TYPE_VALUES.iter().map(|(val, desc)| {
                TocCompletion {
                    label: val.to_string(),
                    detail: Some(desc.to_string()),
                    insert_text: None,
                    replace_range: None,
                }
            }).collect()
        }
        TocValueKind::BooleanLike => {
            if key.eq_ignore_ascii_case("DefaultState") {
                vec![
                    TocCompletion { label: "enabled".to_string(), detail: None, insert_text: None, replace_range: None },
                    TocCompletion { label: "disabled".to_string(), detail: None, insert_text: None, replace_range: None },
                ]
            } else {
                vec![
                    TocCompletion { label: "1".to_string(), detail: Some("Enabled".to_string()), insert_text: None, replace_range: None },
                    TocCompletion { label: "0".to_string(), detail: Some("Disabled".to_string()), insert_text: None, replace_range: None },
                ]
            }
        }
        _ => Vec::new(),
    }
}

/// The separator a completed path gets when the line has none typed yet: the
/// one most of the TOC's file lines use, else `\` (WoW accepts either).
fn preferred_separator(doc: &TocDocument) -> char {
    let (mut forward, mut back) = (0usize, 0usize);
    for line in &doc.lines {
        if let TocLine::FilePath { path, .. } = line {
            forward += usize::from(path.contains('/'));
            back += usize::from(path.contains('\\'));
        }
    }
    if forward > back { '/' } else { '\\' }
}

/// Path completions for the path typed at `path_start..offset`.
fn complete_file_paths(text: &str, path_start: u32, offset: u32, toc_dir: &Path, default_separator: char) -> Vec<TocCompletion> {
    let Some(path_part) = text.get(path_start as usize..offset as usize) else {
        return Vec::new();
    };
    // Each item replaces the whole typed path, not just the word at the cursor
    // (which stops at a separator), so accepting `Libs/Util.lua` after `Libs/`
    // doesn't leave `Libs/Libs/Util.lua`.
    let replace_range = Some((path_start, offset));

    // Keep the directory as typed and continue with the separator typed last.
    // Lookup reads either separator: `\` isn't one on Unix. It stays in the TOC's
    // folder: a leading separator would make the joined path the filesystem root.
    let (dir_part, separator) = match path_part.rfind(['/', '\\']) {
        Some(i) => (&path_part[..=i], char::from(path_part.as_bytes()[i])),
        None => ("", default_separator),
    };
    let search_dir = toc_dir.join(dir_part.replace('\\', "/").trim_start_matches('/'));

    let Ok(entries) = std::fs::read_dir(&search_dir) else {
        return Vec::new();
    };

    let mut completions = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();

        if entry.path().is_dir() {
            completions.push(TocCompletion {
                label: format!("{dir_part}{name}{separator}"),
                detail: Some("Directory".to_string()),
                insert_text: None,
                replace_range,
            });
        } else {
            let ext = entry.path().extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if ext == "lua" || ext == "xml" {
                completions.push(TocCompletion {
                    label: format!("{dir_part}{name}"),
                    detail: Some(format!(".{} file", ext)),
                    insert_text: None,
                    replace_range,
                });
            }
        }
    }

    completions.sort_by(|a, b| a.label.cmp(&b.label));
    completions
}

/// Go-to-definition at a byte offset: returns the resolved file path if on a file reference line.
pub fn definition_at(doc: &TocDocument, offset: u32, toc_dir: &Path) -> Option<PathBuf> {
    let line = line_at_offset(doc, offset)?;
    if let TocLine::FilePath { path, directives, .. } = line {
        if path.is_empty() {
            return None;
        }
        // Skip path-variable directives (can't resolve without runtime context)
        if directives.iter().any(|d| crate::flavor::is_toc_path_variable(&d.kind)) {
            return None;
        }
        let normalized = path.replace('\\', "/");
        crate::config::addon_file_path(toc_dir, &normalized).filter(|resolved| resolved.exists())
    } else {
        None
    }
}

/// Get the text from the start of the line containing `offset` up to `offset`.
fn line_text_at_offset(text: &str, offset: u32) -> &str {
    let offset = offset as usize;
    if offset > text.len() {
        return "";
    }
    let before = &text[..offset];
    let line_start = before.rfind('\n').map(|p| p + 1).unwrap_or(0);
    &text[line_start..offset]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toc::parse_toc;

    #[test]
    fn hover_on_key() {
        let doc = parse_toc("## Interface: 110002\n");
        let hover = hover_at(&doc, 5).unwrap(); // in "Interface"
        assert!(hover.type_str.contains("Interface"));
        assert!(hover.doc.is_some());
    }

    #[test]
    fn hover_on_interface_value() {
        let doc = parse_toc("## Interface: 110100\n");
        let hover = hover_at(&doc, 15).unwrap(); // in "110100"
        assert!(hover.type_str.contains("War Within"));
    }

    #[test]
    fn hover_on_flavor_specific_interface() {
        let doc = parse_toc("## Interface-Classic: 11507\n");
        let hover = hover_at(&doc, 5).unwrap(); // in "Interface-Classic"
        assert!(hover.type_str.contains("Interface-Classic"));
        let hover = hover_at(&doc, 23).unwrap(); // in "11507"
        assert!(hover.type_str.contains("Classic Era"));
    }

    #[test]
    fn hover_on_game_type_value() {
        let doc = parse_toc("## AllowLoadGameType: mainline\n");
        let hover = hover_at(&doc, 25).unwrap(); // in "mainline"
        assert!(hover.type_str.contains("Retail"));
        let doc = parse_toc("## AllowLoadGameType: camelot\n");
        let hover = hover_at(&doc, 25).unwrap(); // in "camelot"
        assert!(hover.type_str.contains("Forever"));
    }

    #[test]
    fn hover_on_custom_field() {
        let doc = parse_toc("## X-Website: https://example.com\n");
        let hover = hover_at(&doc, 5).unwrap();
        assert!(hover.type_str.contains("custom field"));
    }

    #[test]
    fn hover_on_file_path() {
        let doc = parse_toc("## Interface: 110002\nCore/Init.lua\n");
        let hover = hover_at(&doc, 25).unwrap(); // in "Core/Init.lua"
        assert!(hover.type_str.contains("Core/Init.lua"));
    }

    /// A TOC directory holding `Core.lua`, `Libs/Util.lua`, `Libs/notes.txt` and
    /// `Libs/LibThing-1.0/LibThing.lua`, removed on drop. Each test needs its own `tag`:
    /// they run in parallel, and one's fixture would remove another's files.
    struct PathFixture(PathBuf);

    impl PathFixture {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("wowlua_toc_paths_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("Libs/LibThing-1.0")).unwrap();
            for file in ["Core.lua", "Libs/Util.lua", "Libs/notes.txt", "Libs/LibThing-1.0/LibThing.lua"] {
                std::fs::write(root.join(file), "").unwrap();
            }
            PathFixture(root)
        }

        /// The path completions for `text` with the cursor at `|`.
        fn complete(&self, text: &str) -> (String, Vec<TocCompletion>) {
            let offset = text.find('|').unwrap();
            let text = text.replacen('|', "", 1);
            let completions = completions_at(&parse_toc(&text), &text, offset as u32, Some(&self.0));
            (text, completions)
        }

        fn labels(&self, text: &str) -> Vec<String> {
            self.complete(text).1.into_iter().map(|c| c.label).collect()
        }

        /// The text after accepting the item labeled `label` at `|`.
        fn accept(&self, text: &str, label: &str) -> String {
            let (mut text, completions) = self.complete(text);
            let item = completions.iter().find(|c| c.label == label).unwrap_or_else(|| panic!("no {label} in {completions:?}"));
            let (start, end) = item.replace_range.expect("a path item replaces the typed path");
            text.replace_range(start as usize..end as usize, item.insert_text.as_deref().unwrap_or(&item.label));
            text
        }
    }

    impl Drop for PathFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The client reads a file line relative to the TOC's folder, so a path from a
    /// root names nothing, even where such a file exists.
    #[test]
    fn paths_from_a_root_name_no_file() {
        let dir = PathFixture::new("rooted_line");
        let core = dir.0.join("Core.lua");
        for (line, exists) in [("Core.lua".to_string(), true), (core.to_string_lossy().into_owned(), false)] {
            let doc = parse_toc(&line);
            assert_eq!(definition_at(&doc, 1, &dir.0), exists.then(|| core.clone()), "{line}");
            let missing = crate::toc::diagnostics::run_diagnostics(&doc, &dir.0).iter().any(|d| d.code == "toc-nonexistent-file");
            assert_eq!(missing, !exists, "{line}");
        }
    }

    #[test]
    fn path_completions_keep_the_typed_separator() {
        let dir = PathFixture::new("typed");
        assert_eq!(dir.labels("Libs\\|"), ["Libs\\LibThing-1.0\\", "Libs\\Util.lua"]);
        assert_eq!(dir.labels("Libs/|"), ["Libs/LibThing-1.0/", "Libs/Util.lua"]);
        // The directory stays as typed; new segments follow the last separator.
        assert_eq!(dir.labels("Libs\\LibThing-1.0/|"), ["Libs\\LibThing-1.0/LibThing.lua"]);
        assert_eq!(dir.labels("Libs/LibThing-1.0\\|"), ["Libs/LibThing-1.0\\LibThing.lua"]);
    }

    #[test]
    fn root_path_completions_use_the_files_separator() {
        let dir = PathFixture::new("root");
        // Nothing to go by: WoW's own `\`.
        assert_eq!(dir.labels("|"), ["Core.lua", "Libs\\"]);
        assert_eq!(dir.labels("## Title: Addon\n|"), ["Core.lua", "Libs\\"]);
        // The separator most file lines use; a tie keeps `\`.
        assert_eq!(dir.labels("A/One.lua\nB/C/Two.lua\nD\\Three.lua\n|"), ["Core.lua", "Libs/"]);
        assert_eq!(dir.labels("A/One.lua\nD\\Three.lua\n|"), ["Core.lua", "Libs\\"]);
        assert_eq!(dir.labels("|\nA/One.lua\n"), ["Core.lua", "Libs/"]);
    }

    /// Accepting an item replaces the whole typed path. Clients replace only the
    /// word at the cursor otherwise, which stops at a separator, so `Libs/Ut`
    /// became `Libs/Libs/Util.lua`.
    #[test]
    fn accepting_a_path_completion_replaces_the_typed_path() {
        let dir = PathFixture::new("accept");
        assert_eq!(dir.accept("Libs/Ut|", "Libs/Util.lua"), "Libs/Util.lua");
        assert_eq!(dir.accept("Libs\\|", "Libs\\LibThing-1.0\\"), "Libs\\LibThing-1.0\\");
        assert_eq!(dir.accept("Co|", "Core.lua"), "Core.lua");
        assert_eq!(dir.accept("|", "Libs\\"), "Libs\\");
        // Absolute offsets on a later line, with the lines around it untouched.
        assert_eq!(
            dir.accept("## Title: Addon\nLibs/Ut|\nCore.lua\n", "Libs/Util.lua"),
            "## Title: Addon\nLibs/Util.lua\nCore.lua\n",
        );
    }

    /// The path is the one the line parsed: whitespace and `[Directive]` brackets
    /// around it don't reach the lookup, and accepting an item keeps them.
    #[test]
    fn path_completions_complete_the_parsed_path() {
        let dir = PathFixture::new("directives");
        assert_eq!(dir.labels("[AllowLoad Game]Libs/|"), ["Libs/LibThing-1.0/", "Libs/Util.lua"]);
        assert_eq!(
            dir.accept("  [AllowLoad Game] [Family]Libs\\U|", "Libs\\Util.lua"),
            "  [AllowLoad Game] [Family]Libs\\Util.lua",
        );
        assert_eq!(
            dir.accept("Libs/Ut| [AllowLoad Game]", "Libs/Util.lua"),
            "Libs/Util.lua [AllowLoad Game]",
        );
        // A line of directives alone: a path starts at the cursor.
        assert_eq!(dir.labels("[AllowLoad Game]|"), ["Core.lua", "Libs\\"]);
        assert_eq!(dir.accept("[AllowLoad Game] |", "Core.lua"), "[AllowLoad Game] Core.lua");
    }

    /// A cursor inside a bracket, or before or after the path, isn't typing the
    /// path: an item accepted there would land in the directive or the path.
    #[test]
    fn path_completions_need_the_cursor_in_the_path() {
        let dir = PathFixture::new("outside");
        for text in [
            "|[AllowLoad Game]Libs/Util.lua",
            "[AllowLo|ad Game]Libs/",
            "[AllowLoad Game|]",
            "Libs/Util.lua [AllowLoad Game]|",
            "Libs/Util.lua |",
            "Libs\\[Fam|ily]\\",
        ] {
            assert_eq!(dir.labels(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn path_completions_for_a_missing_directory_are_empty() {
        let dir = PathFixture::new("missing");
        assert!(dir.labels("Nowhere/|").is_empty());
    }

    /// A leading separator still lists the TOC's folder, not the filesystem root
    /// that joining a rooted path onto it would give.
    #[test]
    fn path_completions_with_a_leading_separator_stay_in_the_toc_folder() {
        let dir = PathFixture::new("rooted");
        assert_eq!(dir.labels("/|"), ["/Core.lua", "/Libs/"]);
        assert_eq!(dir.labels("\\|"), ["\\Core.lua", "\\Libs\\"]);
        assert_eq!(dir.labels("\\Libs\\|"), ["\\Libs\\LibThing-1.0\\", "\\Libs\\Util.lua"]);
        assert_eq!(dir.labels("//Libs/|"), ["//Libs/LibThing-1.0/", "//Libs/Util.lua"]);
    }

    #[test]
    fn completions_field_names() {
        let doc = parse_toc("## Interface: 110002\n## \n");
        // Offset 24 is after "## " on the second line
        let comps = completions_at(&doc, "## Interface: 110002\n## \n", 24, None);
        // Should not include Interface (already present)
        assert!(!comps.iter().any(|c| c.label == "Interface"));
        // Should include Title
        assert!(comps.iter().any(|c| c.label == "Title"));

        // A list header that a repeat appends to stays on offer.
        let text = "## Interface: 110002\n## SavedVariables: A\n## \n";
        let comps = completions_at(&parse_toc(text), text, 45, None);
        assert!(comps.iter().any(|c| c.label == "SavedVariables"));
    }

    #[test]
    fn completions_game_type_values() {
        let doc = parse_toc("## AllowLoadGameType: \n");
        let comps = completions_at(&doc, "## AllowLoadGameType: \n", 22, None);
        assert!(comps.iter().any(|c| c.label == "mainline"));
        assert!(comps.iter().any(|c| c.label == "cata"));
    }

    #[test]
    fn definition_resolves_existing_file() {
        // Use the toc module's own mod.rs as a "referenced file" for testing
        let toc_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/toc");
        let doc = parse_toc("mod.rs\n");
        let def = definition_at(&doc, 2, &toc_dir);
        assert!(def.is_some());
        assert!(def.unwrap().ends_with("mod.rs"));
    }

    #[test]
    fn definition_returns_none_for_missing() {
        let toc_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/toc");
        let doc = parse_toc("nonexistent_file_xyz.lua\n");
        let def = definition_at(&doc, 5, &toc_dir);
        assert!(def.is_none());
    }
}
