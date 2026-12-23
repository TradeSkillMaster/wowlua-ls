use super::*;

pub(in crate::stub_gen) fn normalize_wiki_type(t: &str) -> String {
    let t = t.trim();
    if t.is_empty() {
        return "any".to_string();
    }
    if t.starts_with("Enum.") {
        return t.to_string();
    }
    let (base, is_array) = if let Some(stripped) = t.strip_suffix("[]") {
        (stripped, true)
    } else {
        (t, false)
    };
    let parts: Vec<&str> = base.split('|').collect();
    let mapped: Vec<String> = parts
        .iter()
        .map(|p| {
            let p = p.trim();
            match p {
                "bool" | "Boolean" => "boolean",
                "String" => "string",
                "Number" | "Integer" | "integer" | "float" => "number",
                "Table" | "Object" => "table",
                "Function" => "function",
                "unknown" | "unk" => "any",
                "UnitId" => "UnitToken",
                "fileID" | "BigUInteger" => "number",
                "ClassFile" | "WOWGUID" => "string",
                other => other,
            }
            .to_string()
        })
        .collect();
    let result = mapped.join("|");
    if is_array {
        format!("{result}[]")
    } else {
        result
    }
}


/// Infer a type from a WoW API return/param name using common naming conventions.
/// Returns `None` if no confident inference can be made.
pub(in crate::stub_gen) fn infer_type_from_name(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();

    // Boolean patterns: is*, has*, can*, should*, was*, needs*, allows*
    if lower.starts_with("is") || lower.starts_with("has") || lower.starts_with("can")
        || lower.starts_with("should") || lower.starts_with("was")
        || lower.starts_with("needs") || lower.starts_with("allows")
        || lower.starts_with("enabled") || lower.starts_with("success")
    {
        return Some("boolean");
    }

    // String patterns: *Name, *Link, *Text, *String, *GUID, *File, *Icon, *Texture
    if lower.ends_with("name") || lower.ends_with("link") || lower.ends_with("text")
        || lower.ends_with("string") || lower.ends_with("guid")
        || lower.ends_with("icon") || lower.ends_with("texture")
        || lower.ends_with("file") || lower.ends_with("description")
    {
        return Some("string");
    }

    // Number patterns: *ID, *Id, *Index, *Count, *Slot, *Level, *Num, *Amount
    if lower.ends_with("id") || lower.ends_with("index") || lower.ends_with("count")
        || lower.ends_with("slot") || lower.ends_with("level") || lower.ends_with("num")
        || lower.ends_with("amount") || lower.ends_with("rank") || lower.ends_with("offset")
        || lower.ends_with("size") || lower.ends_with("duration") || lower.ends_with("percent")
    {
        return Some("number");
    }

    None
}

// ── Manual overrides ──────────────────────────────────────────────────────────

pub(in crate::stub_gen) fn manual_overrides() -> HashMap<&'static str, &'static str> {
    let mut m = HashMap::default();
    m.insert(
        "GetSpellBookItemName",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetSpellBookItemName)\n\
         ---@param index number|string\n\
         ---@param bookType? string\n\
         ---@return string spellName\n\
         ---@return string spellSubName\n\
         ---@return number spellID\n\
         function GetSpellBookItemName(index, bookType) end",
    );
    // Classic auction house API — wiki pages lack {{apitype}} annotations on returns
    m.insert(
        "GetAuctionItemSubClasses",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetAuctionItemSubClasses)\n\
         ---@param classID number\n\
         ---@return ...number\n\
         function GetAuctionItemSubClasses(classID) end",
    );
    m.insert(
        "GetAuctionItemTimeLeft",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetAuctionItemTimeLeft)\n\
         ---@param type string\n\
         ---@param index number\n\
         ---@return number timeleft\n\
         function GetAuctionItemTimeLeft(type, index) end",
    );
    m.insert(
        "GetAuctionSellItemInfo",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetAuctionSellItemInfo)\n\
         ---@return string name\n\
         ---@return string texture\n\
         ---@return number count\n\
         ---@return number quality\n\
         ---@return boolean canUse\n\
         ---@return number price\n\
         ---@return number pricePerUnit\n\
         ---@return number stackCount\n\
         ---@return number totalCount\n\
         ---@return number itemID\n\
         function GetAuctionSellItemInfo() end",
    );
    m.insert(
        "GetNumAuctionItems",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetNumAuctionItems)\n\
         ---@param type string\n\
         ---@return number batch\n\
         ---@return number count\n\
         function GetNumAuctionItems(type) end",
    );
    m.insert(
        "PlaceAuctionBid",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_PlaceAuctionBid)\n\
         ---@param type string\n\
         ---@param index number\n\
         ---@param bid number\n\
         function PlaceAuctionBid(type, index, bid) end",
    );
    // `reverse` is optional — the wiki signature `(type, column, reverse)` omits
    // the optional bracket, so the auto-parse marks it required and addons that
    // call `SortAuctionSetSort("list", "unitprice")` get a false missing-parameter.
    m.insert(
        "SortAuctionSetSort",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_SortAuctionSetSort)\n\
         ---@param type string\n\
         ---@param column string\n\
         ---@param reverse? boolean\n\
         function SortAuctionSetSort(type, column, reverse) end",
    );
    // Takes an optional page index (Blizzard's own FrameXML calls it both as
    // `GetOwnerAuctionItems(page)` and `GetOwnerAuctionItems()`); the wiki
    // apisig shows no parameters, producing a false redundant-parameter.
    m.insert(
        "GetOwnerAuctionItems",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetOwnerAuctionItems)\n\
         ---@param page? number\n\
         function GetOwnerAuctionItems(page) end",
    );
    // Classic craft API — wiki pages lack {{apitype}} annotations on returns
    m.insert(
        "GetCraftInfo",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetCraftInfo)\n\
         ---@param index number\n\
         ---@return string craftName\n\
         ---@return string craftSubSpellName\n\
         ---@return string craftType\n\
         ---@return number numAvailable\n\
         ---@return boolean? isExpanded\n\
         ---@return number? trainingPointCost\n\
         ---@return number? requiredLevel\n\
         function GetCraftInfo(index) end",
    );
    m.insert(
        "GetCraftNumReagents",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetCraftNumReagents)\n\
         ---@param index number\n\
         ---@return number numRequiredReagents\n\
         function GetCraftNumReagents(index) end",
    );
    m.insert(
        "GetCraftReagentInfo",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetCraftReagentInfo)\n\
         ---@param index number\n\
         ---@param n number\n\
         ---@return string name\n\
         ---@return string texturePath\n\
         ---@return number numRequired\n\
         ---@return number numHave\n\
         function GetCraftReagentInfo(index, n) end",
    );
    // Classic trade skill API — wiki pages lack {{apitype}} annotations on returns
    m.insert(
        "GetTradeSkillNumReagents",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetTradeSkillNumReagents)\n\
         ---@param tradeSkillRecipeId number\n\
         ---@return number numReagents\n\
         function GetTradeSkillNumReagents(tradeSkillRecipeId) end",
    );
    m.insert(
        "GetTradeSkillReagentInfo",
        "---[Documentation](https://warcraft.wiki.gg/wiki/API_GetTradeSkillReagentInfo)\n\
         ---@param tradeSkillRecipeId number\n\
         ---@param reagentId number\n\
         ---@return string reagentName\n\
         ---@return string reagentTexture\n\
         ---@return number reagentCount\n\
         ---@return number playerReagentCount\n\
         function GetTradeSkillReagentInfo(tradeSkillRecipeId, reagentId) end",
    );
    m
}

// ── Flavor bitmask data (from Ketho's flavor.ts) ──────────────────────────────


/// Extract text content from an XML tag (simple, non-recursive).
pub(in crate::stub_gen) fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start_idx = xml.find(&open)?;
    let after_open = &xml[start_idx + open.len()..];
    // Skip past attributes and closing >
    let content_start = after_open.find('>')? + 1;
    let content = &after_open[content_start..];
    let end_idx = content.find(&close)?;
    let text = &content[..end_idx];
    // Unescape basic XML entities
    Some(
        text.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
            .replace("&quot;", "\""),
    )
}


/// Extract an attribute value from a self-closing or open XML tag.
pub(in crate::stub_gen) fn extract_xml_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = xml.find(&open)?;
    let rest = &xml[start..];
    let end = rest.find('>')? + 1;
    let tag_text = &rest[..end];
    let attr_prefix = format!("{attr}=\"");
    let attr_start = tag_text.find(&attr_prefix)? + attr_prefix.len();
    let attr_end = tag_text[attr_start..].find('"')? + attr_start;
    let raw = &tag_text[attr_start..attr_end];
    Some(
        raw.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
            .replace("&quot;", "\""),
    )
}


/// Strip MediaWiki `<nowiki>` / `</nowiki>` / `<nowiki/>` tags, keeping the enclosed literal
/// text. Wiki editors use them to render literal wiki syntax (e.g. `<nowiki>[[</nowiki>` to
/// show a literal `[[`); without stripping, the tags leak into parsed param/return names —
/// e.g. `math.random(<nowiki>[[</nowiki>low,] high])` produced
/// `function Math.random(<nowiki></nowiki>low, high)`.
fn strip_nowiki_tags(s: &str) -> String {
    regex_lite::Regex::new(r"(?i)</?nowiki\s*/?>")
        .unwrap()
        .replace_all(s, "")
        .into_owned()
}

/// MediaWiki auto-capitalizes the first letter of every page title (`$wgCapitalLinks`), so a
/// page-title-derived name miscases lowercase-first Lua functions — `API:Newproxy` documents
/// `newproxy`, `API:Math.random` documents `math.random`. Returns true when `title` is exactly
/// `real` with its first ASCII letter uppercased (and `real` genuinely starts lowercase), i.e.
/// the difference is only that MediaWiki artifact. Deliberately strict — a name differing by
/// more than the first letter is treated as a real difference, not a miscapitalization, so a
/// hand-authored apisig that lowercases a genuinely PascalCase global isn't trusted over it.
pub(in crate::stub_gen) fn is_first_letter_capitalization(real: &str, title: &str) -> bool {
    let mut chars = real.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            first.to_ascii_uppercase().to_string() + chars.as_str() == title
        }
        _ => false,
    }
}

/// Parse wiki markup for a single API into an annotated Lua stub.
/// `doc_name` is the canonical wiki page name (differs from `api_name` for redirects).
/// `doc_url_path` is the real fetched page URL path (the part after `/wiki/`), which carries
/// the correct `API:`/`API_` namespace after the migration; when `None`, the doc link falls
/// back to the legacy `API_<doc_name>` form.
pub(in crate::stub_gen) fn parse_wikitext(
    api_name: &str,
    wikitext: &str,
    doc_name: &str,
    doc_url_path: Option<&str>,
) -> Option<String> {
    let wikitext_clean = strip_nowiki_tags(wikitext);
    let wikitext = wikitext_clean.as_str();
    // Prefer the real fetched page URL path (which carries the correct namespace after the
    // API: migration); fall back to the legacy `API_<name>` form when we have no page title.
    let doc_link = match doc_url_path {
        Some(path) => format!("---[Documentation](https://warcraft.wiki.gg/wiki/{path})"),
        None => format!("---[Documentation](https://warcraft.wiki.gg/wiki/API_{doc_name})"),
    };

    // Check for embedded LuaLS annotations
    let luals_re = regex_lite::Regex::new(r"(?s)<!-- luals\n(.*?)\n-->").unwrap();
    if let Some(c) = luals_re.captures(wikitext) {
        let body = c.get(1)?.as_str();
        return Some(format!("{doc_link}\n{body}"));
    }

    // Parse {{apisig|...}}
    let clean = wikitext.replace("{{=}}", "=");
    let sig_re = regex_lite::Regex::new(r"(?s)\{\{apisig\|(.+?)\}\}").unwrap();
    let sig_text = sig_re.captures(&clean)?.get(1)?.as_str().replace('\n', " ");

    // Split into returns and function call
    let (ret_names, has_vararg_return, call_part) = if sig_text.contains('=') {
        let mut parts = sig_text.splitn(2, '=');
        let ret_part = parts.next().unwrap_or("");
        let call = parts.next().unwrap_or("");
        let has_vararg = ret_part.contains("...");
        let names: Vec<String> = ret_part
            .split(',')
            .map(|r| {
                let s = r.trim().trim_end_matches(',');
                // Strip Lua `local` keyword that sometimes appears in wiki signatures
                // e.g. "local tradeSkillIndex = GetTradeSkillSelectionIndex()"
                // Use "local " (with space) to avoid truncating names like "localIndex".
                let s = s.strip_prefix("local ").map(|t| t.trim()).unwrap_or(s);
                s.to_string()
            })
            .filter(|r| !r.is_empty() && r != "...")
            .collect();
        (names, has_vararg, call.to_string())
    } else {
        (Vec::new(), false, sig_text)
    };

    // Extract function name and args
    let mut call_forms = apisig_call_forms(&call_part).into_iter();
    let (func_name, orig_args) = call_forms.next()?;

    // Parse the primary call form's argument list (optional-bracket aware).
    let args = parse_apisig_call_args(orig_args);

    // Parse parameter/return types from wikitext sections
    // Compile regexes once for the whole function, not per line
    let section_re = regex_lite::Regex::new(r"(?i)==+\s*(.+?)\s*==+").unwrap();
    let apitype_re = regex_lite::Regex::new(r":;(\w+)\s*[:,]\s*\{\{apitype\|([^}]+)\}\}").unwrap();
    let bare_type_re = regex_lite::Regex::new(r":;(\w+)\s*[:,]\s*(\w[\w|.]*)").unwrap();
    let numbering_re = regex_lite::Regex::new(r"^:;\d+\.\s*").unwrap();
    let link_re = regex_lite::Regex::new(r"\[\[(?:[^|\]]*\|)?([^\]]*)\]\]").unwrap();
    let known_types: HashSet<&str> = [
        "boolean", "number", "string", "table", "function", "nil", "any", "frame", "integer", "float",
    ].into_iter().collect();

    let mut section: Option<&str> = None;
    let mut param_types: HashMap<String, (String, bool)> = HashMap::default();
    let mut return_types: HashMap<String, (String, bool)> = HashMap::default();

    for line in wikitext.lines() {
        let line_stripped = line.trim();
        if let Some(c) = section_re.captures(line_stripped) {
            let sec = c.get(1).unwrap().as_str().to_lowercase();
            if ["arg", "param", "input"].iter().any(|k| sec.contains(k)) {
                section = Some("args");
            } else if ["ret", "val", "output", "result"].iter().any(|k| sec.contains(k)) {
                section = Some("returns");
            } else {
                section = None;
            }
            continue;
        }

        // Also detect old-format section headers like ;''Returns'' or ;''Arguments''
        // (legacy wiki pages use definition-list terms instead of ==Section== headings)
        if line_stripped.starts_with(';') {
            let sec = line_stripped.strip_prefix(';').unwrap_or("").trim().trim_matches('\'').trim().to_lowercase();
            if !sec.is_empty() {
                if ["arg", "param", "input"].iter().any(|k| sec.contains(k)) {
                    section = Some("args");
                } else if sec.contains("ret") || sec.contains("output") || sec.contains("result") {
                    // Avoid "val" substring match (hits "interval", "retrieval", etc.)
                    section = Some("returns");
                } else {
                    section = None;
                }
                continue;
            }
        }

        if line_stripped.starts_with(":;") {
            // Strip numbering
            let clean = numbering_re.replace(line_stripped, ":;").to_string();
            let clean = link_re.replace_all(&clean, "$1").to_string();

            let (name, typ, optional) = if let Some(c) = apitype_re.captures(&clean) {
                let t = c.get(2).unwrap().as_str().trim();
                let opt = t.contains('?');
                let t = t.replace('?', "");
                // Strip leaked wiki template parameters (e.g. {{apitype|number|nilable}} → "number")
                let t = if t.contains('|') { t.split('|').next().unwrap_or(&t).to_string() } else { t };
                // Wiki uses commas for union types (e.g. "number,string" → "number|string")
                let t = t.replace(',', "|");
                (c.get(1).unwrap().as_str().to_string(), normalize_wiki_type(&t), opt)
            } else if let Some(c) = bare_type_re.captures(&clean) {
                let candidate = c.get(2).unwrap().as_str();
                if known_types.contains(candidate.to_lowercase().as_str()) {
                    (c.get(1).unwrap().as_str().to_string(), normalize_wiki_type(candidate), false)
                } else {
                    continue;
                }
            } else {
                continue;
            };

            match section {
                Some("args") => { param_types.insert(name, (typ, optional)); }
                Some("returns") => { return_types.insert(name, (typ, optional)); }
                _ => {}
            }
        }
    }

    // Build annotation. `resolve_param_type` / `resolve_return_type` are the single
    // source of truth for per-name type resolution, shared by the primary signature
    // below and the `@overload` forms (which must mirror it) so the two can't drift.
    let resolve_param_type = |name: &str, args: &ApisigArgs| -> (String, bool) {
        let (mut typ, mut optional) = param_types
            .get(name)
            .cloned()
            .unwrap_or_else(|| ("any".to_string(), false));
        if args.alternatives.contains(name) {
            typ = "any".to_string();
        }
        if args.optional.contains(name) {
            optional = true;
        }
        (typ, optional)
    };
    let resolve_return_type = |name: &str| -> (String, bool) {
        return_types.get(name).cloned().unwrap_or_else(|| {
            // Fall back to name-based inference when the wiki lacks a type annotation.
            infer_type_from_name(name)
                .map(|t| (t.to_string(), false))
                .unwrap_or_else(|| ("any".to_string(), false))
        })
    };

    let mut lines = vec![doc_link];

    for arg in &args.names {
        let (typ, optional) = resolve_param_type(arg, &args);
        let opt = if optional { "?" } else { "" };
        lines.push(format!("---@param {arg}{opt} {typ}"));
    }
    if args.has_vararg {
        lines.push("---@param ... any".to_string());
    }
    for ret in &ret_names {
        let (typ, optional) = resolve_return_type(ret);
        let opt = if optional { "?" } else { "" };
        lines.push(format!("---@return {typ}{opt} {ret}"));
    }
    if has_vararg_return && ret_names.is_empty() {
        lines.push("---@return ...any".to_string());
    }

    // Emit secondary call forms as `@overload`. Many wiki pages list multiple
    // signatures inside one `{{apisig}}` (separated by `{{=}}` or whitespace).
    // Only forms whose function name matches the primary are real overloads of
    // *this* function — e.g. the legacy spell-book family documents both
    // `GetSpellInfo(spell)` and `GetSpellInfo(index, bookType)`, and
    // `IsSpellInRange(spellName, unit)` / `IsSpellInRange(index, bookType, unit)`.
    // Forms with a *different* name (e.g. `C_Item.GetItemQuality` /
    // `C_Item.GetItemQualityByID` sharing a page) are separate functions, get
    // their own stubs, and must be skipped here.
    {
        // Pre-format the shared return-type list once (overloads return the same
        // values as the primary form).
        let ret_type_list: Vec<String> = ret_names.iter().map(|ret| {
            let (typ, optional) = resolve_return_type(ret);
            format!("{typ}{}", if optional { "?" } else { "" })
        }).collect();

        // Dedup by argument-name list so identical repeated forms (e.g.
        // `GetBuildInfo()` documented once per flavor) don't emit a redundant
        // overload. The primary form seeds the set.
        let mut seen_arg_lists: HashSet<Vec<String>> = HashSet::default();
        seen_arg_lists.insert(args.names.clone());

        for (oname, oargs_raw) in call_forms {
            if oname != func_name {
                continue;
            }
            let oargs = parse_apisig_call_args(oargs_raw);
            if !seen_arg_lists.insert(oargs.names.clone()) {
                continue;
            }
            let mut params: Vec<String> = oargs.names.iter().map(|a| {
                let (typ, optional) = resolve_param_type(a, &oargs);
                format!("{a}{}: {typ}", if optional { "?" } else { "" })
            }).collect();
            if oargs.has_vararg {
                params.push("...: any".to_string());
            }
            if ret_type_list.is_empty() {
                lines.push(format!("---@overload fun({})", params.join(", ")));
            } else {
                lines.push(format!("---@overload fun({}): {}", params.join(", "), ret_type_list.join(", ")));
            }
        }
    }

    let mut all_args: Vec<String> = args.names;
    if args.has_vararg {
        all_args.push("...".to_string());
    }
    // Prefer the apisig call name's casing over the page-title name when they differ only by
    // MediaWiki's first-letter capitalization, so lowercase-first Lua functions emit correctly
    // (`function math.random(...)`, `function newproxy(...)`) instead of a bogus capitalized
    // global (`Math.random`, `Newproxy`). The doc link keeps the real (capitalized) page URL.
    let emit_name = if is_first_letter_capitalization(func_name, api_name) {
        func_name
    } else {
        api_name
    };
    lines.push(format!("function {emit_name}({}) end", all_args.join(", ")));

    Some(lines.join("\n"))
}

/// The call forms in the call part of a wiki `{{apisig}}`, as `(function, arguments)`.
/// An argument list ends at its `)`, or at a `]` that closes nothing, which some pages
/// have in its place.
fn apisig_call_forms(call_part: &str) -> Vec<(&str, &str)> {
    let name_re = regex_lite::Regex::new(r"(\w[\w.]*)\s*\(").unwrap();
    let mut forms = Vec::new();
    let mut from = 0;
    while let Some(cap) = name_re.captures(&call_part[from..]) {
        let args = &call_part[from + cap.get(0).unwrap().end()..];
        let mut brackets = 0usize;
        let end = args.find(|c| match c {
            '[' => { brackets += 1; false }
            ']' if brackets > 0 => { brackets -= 1; false }
            _ => matches!(c, ')' | ']'),
        });
        let Some(end) = end else { break };
        forms.push((cap.get(1).unwrap().as_str(), args[..end].trim()));
        from = call_part.len() - args.len() + end;
    }
    forms
}

/// The argument list of one wiki `{{apisig}}` call form.
#[derive(Default)]
struct ApisigArgs {
    names: Vec<String>,
    has_vararg: bool,
    optional: HashSet<String>,
    /// The arguments given as alternatives (`spellID or name`), by the first one's name.
    alternatives: HashSet<String>,
}

/// Parse one wiki `{{apisig}}` call form's raw argument string.
///
/// Handles the wiki's optional-marker conventions: `[, optional]` brackets and
/// `{optional}` braces mark every word inside as optional (a bracket group can
/// list several trailing optionals at once, e.g.
/// `JoinChannelByName(channelName [, password, frameID, hasVoice])`), and so does a
/// name's own `name?`. The delimiters are then stripped so the remaining
/// comma-separated names are the parameter list. An argument can also be alternatives,
/// some in quotes: `IsPassiveSpell(spellId or index, bookType)` takes `(spellId)` or
/// `(index, bookType)`, so what follows them is optional, and the type the page gives the
/// first isn't the others'. Shared by the primary form and every `@overload` form.
fn parse_apisig_call_args(orig_args: &str) -> ApisigArgs {
    let orig_args = orig_args.trim();
    let opt_re = regex_lite::Regex::new(r"\[\s*,?\s*(\w+)").unwrap();
    let bracket_group_re = regex_lite::Regex::new(r"\[([^\]]+)\]").unwrap();
    let brace_re = regex_lite::Regex::new(r"\{([^}]+)\}").unwrap();
    let word_re = regex_lite::Regex::new(r"(\w+)").unwrap();

    let mut args = ApisigArgs::default();
    for c in opt_re.captures_iter(orig_args) {
        args.optional.insert(c.get(1).unwrap().as_str().to_string());
    }
    for c in bracket_group_re.captures_iter(orig_args) {
        for wc in word_re.captures_iter(c.get(1).unwrap().as_str()) {
            args.optional.insert(wc.get(1).unwrap().as_str().to_string());
        }
    }
    for c in brace_re.captures_iter(orig_args) {
        for wc in word_re.captures_iter(c.get(1).unwrap().as_str()) {
            args.optional.insert(wc.get(1).unwrap().as_str().to_string());
        }
    }

    let bracket_re = regex_lite::Regex::new(r"\[\s*,\s*").unwrap();
    let bracket2_re = regex_lite::Regex::new(r"\[\s*").unwrap();
    let mut args_text = bracket_re.replace_all(orig_args, ", ").to_string();
    args_text = bracket2_re.replace_all(&args_text, "").to_string();
    args_text = args_text.replace([']', '{', '}', '"'], "").trim().to_string();

    args.has_vararg = args_text.contains("...");
    let mut after_alternatives = false;
    for arg in args_text.split(',') {
        let mut names = arg.split(" or ").map(str::trim).filter(|a| !a.is_empty() && *a != "...");
        let Some(first) = names.next() else { continue };
        let name = first.trim_end_matches('?').to_string();
        if after_alternatives || name != first {
            args.optional.insert(name.clone());
        }
        if names.next().is_some() {
            after_alternatives = true;
            args.alternatives.insert(name.clone());
        }
        args.names.push(name);
    }
    args
}

// ── Structure pages ───────────────────────────────────────────────────────────

/// Structure names that API pages transclude: `{{:Structure AuraData|nocaption=1}}`,
/// or the `{{:Struct AuraData}}` redirect form.
pub(in crate::stub_gen) fn transcluded_structure_names(wiki_pages: &HashMap<String, String>) -> HashSet<String> {
    let transclusion_re = regex_lite::Regex::new(r"\{\{:Struct(?:ure)? (\w+)").unwrap();
    wiki_pages.values()
        .flat_map(|text| transclusion_re.captures_iter(text).map(|c| c.get(1).unwrap().as_str().to_string()))
        .collect()
}

/// Parse a wiki `Structure <name>` page into the structure's fields. The page's own
/// table is the one captioned with its name (`{{#if:{{{nocaption|}}}||Name}}`); later
/// tables document nested structures. Rows read `| {{apiname|field}} || {{apitype|T}} || …`,
/// where `T` may end in `[]` (array) and `?` (nilable), and a `secret=` parameter carries
/// Blizzard's per-entry secrecy key.
pub(in crate::stub_gen) fn parse_wiki_structure(name: &str, wikitext: &str) -> Option<BlizzardStructure> {
    let apiname_re = regex_lite::Regex::new(r"\{\{apiname\|(\w+)").unwrap();
    let apitype_re = regex_lite::Regex::new(r"\{\{apitype\|([^}]*)\}\}").unwrap();
    let mut in_table = false;
    let mut fields = Vec::new();
    for line in wikitext.lines().map(str::trim) {
        if let Some(caption) = line.strip_prefix("|+") {
            in_table = caption.rsplit('|').next().is_some_and(|c| c.trim().trim_end_matches('}') == name);
            continue;
        }
        if !in_table {
            continue;
        }
        if line.starts_with("|}") {
            break;
        }
        let (Some(field), Some(apitype)) = (apiname_re.captures(line), apitype_re.captures(line)) else { continue };
        let mut params = apitype.get(1).unwrap().as_str().split('|');
        let declared = params.next().unwrap_or("").trim();
        let ty = declared.trim_end_matches('?');
        let (type_name, inner_type) = match ty.strip_suffix("[]") {
            Some(inner) => ("table".to_string(), Some(inner.to_string())),
            None => (ty.to_string(), None),
        };
        let mut secrecy = ParamSecrecy::default();
        for key in params.filter_map(|p| p.trim().strip_prefix("secret=")) {
            secrecy.set(key.trim());
        }
        fields.push(BlizzardParam {
            name: field.get(1).unwrap().as_str().to_string(),
            type_name,
            nilable: declared.len() != ty.len(),
            inner_type,
            mixin: None,
            secrecy,
        });
    }
    (!fields.is_empty()).then(|| BlizzardStructure { name: name.to_string(), fields })
}

// ── Widget stub wiki enrichment ───────────────────────────────────────────────


/// Extract only `@param` and `@return` annotation lines from widget method wiki markup.
/// Unlike `parse_wikitext()` which rebuilds the entire function stub, this only extracts
/// type annotations to inject into existing Ketho stubs that already have correct signatures.
///
/// Returns `None` if no useful annotations could be parsed from the wiki page.
pub(in crate::stub_gen) fn parse_widget_wiki_annotations(wikitext: &str, param_names: &[&str]) -> Option<Vec<String>> {
    let wikitext_clean = strip_nowiki_tags(wikitext);
    let wikitext = wikitext_clean.as_str();
    // Check for embedded LuaLS annotations — extract @param/@return lines from them
    let luals_re = regex_lite::Regex::new(r"(?s)<!-- luals\n(.*?)\n-->").unwrap();
    if let Some(c) = luals_re.captures(wikitext) {
        let body = c.get(1)?.as_str();
        let annotation_lines: Vec<String> = body.lines()
            .filter(|l| l.starts_with("---@param") || l.starts_with("---@return"))
            .map(|l| l.to_string())
            .collect();
        if !annotation_lines.is_empty() {
            return Some(annotation_lines);
        }
    }

    let link_re = regex_lite::Regex::new(r"\[\[(?:[^|\]]*\|)?([^\]]*)\]\]").unwrap();

    // Also try to parse return names from {{apisig|...}} or inline signature
    let sig_re = regex_lite::Regex::new(r"(?s)\{\{apisig\|(.+?)\}\}").unwrap();
    let clean = wikitext.replace("{{=}}", "=");
    let mut ret_names: Vec<String> = Vec::new();

    if let Some(sig_cap) = sig_re.captures(&clean) {
        let sig_text = sig_cap.get(1).unwrap().as_str().replace('\n', " ");
        // Take the first line of the sig (multi-method pages like IsShown/IsVisible)
        let first_sig = sig_text.split('\n').next().unwrap_or(&sig_text);
        if first_sig.contains('=') {
            let ret_part = first_sig.split('=').next().unwrap_or("");
            ret_names = ret_part
                .split(',')
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty() && r != "...")
                .collect();
        }
    } else {
        // Try inline signature format: "retA, retB = Class:Method(...)"
        // Pre-strip wiki formatting: [[links]], ''italics''
        let clean_wiki = link_re.replace_all(wikitext, "$1").to_string();
        let clean_wiki = clean_wiki.replace("''", "");
        let inline_sig_re = regex_lite::Regex::new(r"(?m)^\s*([\w, ]+?)\s*=\s*\w+:\w+\(").unwrap();
        if let Some(c) = inline_sig_re.captures(&clean_wiki) {
            let ret_part = c.get(1).unwrap().as_str();
            ret_names = ret_part
                .split(',')
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty() && r != "...")
                .collect();
        }
    }

    let (param_types, return_types) = parse_wiki_param_return_types(wikitext);

    // Build annotation lines
    let mut annotations = Vec::new();

    for arg in param_names {
        if let Some((typ, optional)) = param_types.get(*arg) {
            let opt = if *optional { "?" } else { "" };
            annotations.push(format!("---@param {arg}{opt} {typ}"));
        }
    }

    if !ret_names.is_empty() {
        for ret in &ret_names {
            if let Some((typ, optional)) = return_types.get(ret.as_str()) {
                let opt = if *optional { "?" } else { "" };
                annotations.push(format!("---@return {typ}{opt} {ret}"));
            } else if let Some(inferred) = infer_type_from_name(ret) {
                // Fallback: infer type from WoW API naming conventions
                annotations.push(format!("---@return {inferred} {ret}"));
            }
        }
    } else if !return_types.is_empty() {
        // No explicit ret_names from sig — emit returns in insertion order isn't possible
        // with HashMap, so sort by name for determinism
        let mut rets: Vec<_> = return_types.iter().collect();
        rets.sort_by_key(|(name, _)| (*name).clone());
        for (name, (typ, optional)) in rets {
            let opt = if *optional { "?" } else { "" };
            annotations.push(format!("---@return {typ}{opt} {name}"));
        }
    }

    if annotations.is_empty() {
        None
    } else {
        Some(annotations)
    }
}


/// Name → `(type, optional)` for one section of a widget page.
type WikiSectionTypes = HashMap<String, (String, bool)>;

/// Types from a widget page's Arguments and Returns sections
/// (`{{apitype|T}}`, `<span class="apitype">`, and bare-type entries).
fn parse_wiki_param_return_types(wikitext: &str) -> (WikiSectionTypes, WikiSectionTypes) {
    let section_re = regex_lite::Regex::new(r"(?i)==+\s*(.+?)\s*==+").unwrap();
    let apitype_re = regex_lite::Regex::new(r":;(\w+)\s*[:,]\s*\{\{apitype\|([^}]+)\}\}").unwrap();
    // Also handle <span class="apitype">TYPE</span> format (older wiki pages)
    let span_apitype_re = regex_lite::Regex::new(r#":;(\w+)\s*[:,]\s*<span class="apitype">([^<]+)</span>"#).unwrap();
    let bare_type_re = regex_lite::Regex::new(r":;(\w+)\s*[:,]\s*(\w[\w|.]*)").unwrap();
    let numbering_re = regex_lite::Regex::new(r"^:;\d+\.\s*").unwrap();
    let link_re = regex_lite::Regex::new(r"\[\[(?:[^|\]]*\|)?([^\]]*)\]\]").unwrap();
    let known_types: HashSet<&str> = [
        "boolean", "number", "string", "table", "function", "nil", "any", "frame", "integer", "float",
    ].into_iter().collect();

    let mut section: Option<&str> = None;
    let mut param_types: HashMap<String, (String, bool)> = HashMap::default();
    let mut return_types: HashMap<String, (String, bool)> = HashMap::default();

    for line in wikitext.lines() {
        let line_stripped = line.trim();
        if let Some(c) = section_re.captures(line_stripped) {
            let sec = c.get(1).unwrap().as_str().to_lowercase();
            if ["arg", "param", "input"].iter().any(|k| sec.contains(k)) {
                section = Some("args");
            } else if ["ret", "val", "output", "result"].iter().any(|k| sec.contains(k)) {
                section = Some("returns");
            } else {
                section = None;
            }
            continue;
        }

        // Also detect old-style section headers: ;''Returns'' or ;''Arguments''
        if line_stripped.starts_with(";''") && line_stripped.ends_with("''") {
            let sec = line_stripped.trim_start_matches(";''").trim_end_matches("''").to_lowercase();
            if ["arg", "param", "input"].iter().any(|k| sec.contains(k)) {
                section = Some("args");
            } else if ["ret", "val", "output", "result"].iter().any(|k| sec.contains(k)) {
                section = Some("returns");
            } else {
                section = None;
            }
            continue;
        }

        // Handle both ":;name" and ";name" formats (normalize to ":;")
        let normalized = if line_stripped.starts_with(":;") {
            Some(line_stripped.to_string())
        } else if line_stripped.starts_with(';') && !line_stripped.starts_with(";''") {
            Some(format!(":{}", line_stripped))
        } else {
            None
        };

        if let Some(raw_line) = normalized {
            let clean_line = numbering_re.replace(&raw_line, ":;").to_string();
            let clean_line = link_re.replace_all(&clean_line, "$1").to_string();

            let parsed = if let Some(c) = apitype_re.captures(&clean_line) {
                let t = c.get(2).unwrap().as_str().trim();
                let opt = t.contains('?');
                let t = t.replace('?', "");
                let t = if t.contains('|') { t.split('|').next().unwrap_or(&t).to_string() } else { t };
                let t = t.replace(',', "|");
                Some((c.get(1).unwrap().as_str().to_string(), normalize_wiki_type(&t), opt))
            } else if let Some(c) = span_apitype_re.captures(&clean_line) {
                let t = c.get(2).unwrap().as_str().trim();
                let opt = t.contains('?');
                let t = t.replace('?', "");
                let t = if t.contains('|') { t.split('|').next().unwrap_or(&t).to_string() } else { t };
                Some((c.get(1).unwrap().as_str().to_string(), normalize_wiki_type(&t), opt))
            } else if let Some(c) = bare_type_re.captures(&clean_line) {
                let candidate = c.get(2).unwrap().as_str();
                if known_types.contains(candidate.to_lowercase().as_str()) {
                    Some((c.get(1).unwrap().as_str().to_string(), normalize_wiki_type(candidate), false))
                } else {
                    None
                }
            } else {
                None
            };

            if let Some((name, typ, optional)) = parsed {
                match section {
                    Some("args") => { param_types.insert(name, (typ, optional)); }
                    Some("returns") => { return_types.insert(name, (typ, optional)); }
                    _ => {}
                }
            }
        }
    }

    (param_types, return_types)
}

/// Names in `param_names` (a widget method's signature) that the wiki page marks optional
/// (`{{apitype|T?}}`). Blizzard's API documentation, which the vendor widget annotations come
/// from, declares some omittable arguments `Nilable = false` (`Cooldown:SetBlingTexture`'s
/// colors). Empty unless the page documents exactly these parameters, so a page shared with a
/// different method (a redirect to another widget's same-named method) can't loosen the stub.
pub(in crate::stub_gen) fn wiki_optional_params(wikitext: &str, param_names: &[&str]) -> Vec<String> {
    let (param_types, _) = parse_wiki_param_return_types(&strip_nowiki_tags(wikitext));
    if param_types.len() != param_names.len() || !param_names.iter().all(|n| param_types.contains_key(*n)) {
        return Vec::new();
    }
    param_names.iter().filter(|n| param_types[**n].1).map(|n| n.to_string()).collect()
}

/// One element of an `{{apisig}}` call form's argument list: a name outside any optional
/// marker, or a top-level optional group (`[, a, b]`, `{a}`) with every name inside it,
/// nested groups included.
#[derive(Debug, PartialEq)]
enum ApisigArg {
    Name(String),
    Group(Vec<String>),
}

/// The top-level elements of an `{{apisig}}` call form's raw argument string
/// (`relativePoint [, relativeTo] [, offsetX, offsetY]`).
fn apisig_top_level_args(args: &str) -> Vec<ApisigArg> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut word = String::new();
    let mut group: Vec<String> = Vec::new();
    let flush = |word: &mut String, depth: usize, group: &mut Vec<String>, out: &mut Vec<ApisigArg>| {
        if word.is_empty() { return; }
        let w = std::mem::take(word);
        if depth == 0 { out.push(ApisigArg::Name(w)) } else { group.push(w) }
    };
    for c in args.chars() {
        match c {
            '[' | '{' => {
                flush(&mut word, depth, &mut group, &mut out);
                depth += 1;
            }
            ']' | '}' => {
                flush(&mut word, depth, &mut group, &mut out);
                depth = depth.saturating_sub(1);
                if depth == 0 && !group.is_empty() {
                    out.push(ApisigArg::Group(std::mem::take(&mut group)));
                }
            }
            c if c.is_alphanumeric() || c == '_' || c == '.' => word.push(c),
            _ => flush(&mut word, depth, &mut group, &mut out),
        }
    }
    flush(&mut word, depth, &mut group, &mut out);
    out
}

/// `@overload`s for an annotated widget method whose wiki signature lets an optional
/// argument group be left out while a later argument is passed:
/// `Line:SetStartPoint(relativePoint [, relativeTo] [, offsetX, offsetY])` takes
/// `(point, x, y)` as `Region:SetPoint` does, which the vendor's one signature, with
/// `relativeTo` second, rejects. One overload per such group, without it, typed from the
/// vendor's own `@param`s and `@return`s. Empty unless the page's signature names exactly
/// the stub's parameters, and when the vendor block declares overloads of its own (the
/// hand-written ones `ScriptRegionResizing:SetPoint` has for these forms).
pub(in crate::stub_gen) fn wiki_skippable_group_overloads(wikitext: &str, method: &WidgetMethodInfo) -> Vec<String> {
    if method.has_overloads || method.params.len() != method.param_names.len() {
        return Vec::new();
    }
    let clean = strip_nowiki_tags(wikitext).replace("{{=}}", "=");
    let sig_re = regex_lite::Regex::new(r"(?s)\{\{apisig\|(.+?)\}\}").unwrap();
    let call_re = regex_lite::Regex::new(r"[\w.:]+\s*\(([^)]*)\)").unwrap();
    let Some(sig) = sig_re.captures(&clean).and_then(|c| c.get(1)) else { return Vec::new() };
    let sig = sig.as_str().replace('\n', " ");
    let call_part = sig.split_once('=').map_or(sig.as_str(), |(_, call)| call);
    let Some(args) = call_re.captures(call_part).and_then(|c| c.get(1)) else { return Vec::new() };
    let elements = apisig_top_level_args(args.as_str());
    let names: Vec<&str> = elements.iter().flat_map(|e| match e {
        ApisigArg::Name(n) => vec![n.as_str()],
        ApisigArg::Group(g) => g.iter().map(String::as_str).collect(),
    }).collect();
    if names.len() != method.params.len() || names.iter().zip(&method.params).any(|(n, (p, _, _))| n != p) {
        return Vec::new();
    }
    let returns = if method.return_types.is_empty() {
        String::new()
    } else {
        format!(": {}", method.return_types.join(", "))
    };
    let param_type = |name: &str| method.params.iter().find(|(p, _, _)| p == name).map(|(_, ty, opt)| (ty.as_str(), *opt));
    let mut overloads = Vec::new();
    for (skipped, element) in elements.iter().enumerate() {
        if !matches!(element, ApisigArg::Group(_)) || skipped + 1 == elements.len() {
            continue;
        }
        let mut params = vec!["self".to_string()];
        for (i, e) in elements.iter().enumerate() {
            if i == skipped { continue; }
            let (group, names): (bool, Vec<&str>) = match e {
                ApisigArg::Name(n) => (false, vec![n.as_str()]),
                ApisigArg::Group(g) => (true, g.iter().map(String::as_str).collect()),
            };
            for name in names {
                let Some((ty, optional)) = param_type(name) else { return Vec::new() };
                params.push(format!("{name}{}: {ty}", if optional || group { "?" } else { "" }));
            }
        }
        overloads.push(format!("---@overload fun({}){returns}", params.join(", ")));
    }
    overloads
}

/// Scan vendor widget stubs for methods that have a `---[Documentation]` link and either
/// no `@param`/`@return` annotations (enriched with the wiki's types) or a `@param` marked
/// required (checked against the wiki's optional markers). Returns the list of methods
/// whose wiki pages should be fetched.
pub(in crate::stub_gen) fn collect_widget_enrichment_methods(vendor_dirs: &[PathBuf]) -> Vec<WidgetMethodInfo> {
    let doc_link_re = regex_lite::Regex::new(
        r"---\[Documentation\]\(https://warcraft\.wiki\.gg/wiki/API_([^)]+)\)"
    ).unwrap();
    let func_re = regex_lite::Regex::new(r"^function \w+:(\w+)\(([^)]*)\)\s*end").unwrap();

    let mut methods = Vec::new();
    let mut all_files: Vec<PathBuf> = Vec::new();

    for dir in vendor_dirs {
        if dir.is_dir() {
            collect_lua_paths(dir, &mut all_files);
        }
    }

    // Only look at Widget subdirectory files
    let widget_files: Vec<&PathBuf> = all_files.iter()
        .filter(|p| p.to_str().is_some_and(|s| s.contains("Widget")))
        .collect();

    for path in &widget_files {
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let lines: Vec<&str> = content.lines().collect();

        for (i, line) in lines.iter().enumerate() {
            // Look for doc link followed by function def with no annotations between
            if let Some(cap) = doc_link_re.captures(line) {
                let api_name = cap.get(1).unwrap().as_str().to_string();

                // Find the function line (right after the doc link's `---` block)
                let func_line_idx = (i + 1..lines.len())
                    .find(|&j| !lines[j].starts_with("---"))
                    .filter(|&j| lines[j].starts_with("function "));
                let Some(func_idx) = func_line_idx else { continue };

                // Check if there are already annotations in the same comment block
                // (annotations can appear above OR below the doc link)
                let block: Vec<usize> = (0..i).rev()
                    .take_while(|&j| lines[j].starts_with("---"))
                    .chain(i + 1..func_idx)
                    .collect();
                let has_annotations = block.iter()
                    .any(|&j| lines[j].starts_with("---@param") || lines[j].starts_with("---@return") || lines[j].starts_with("---@overload"));
                // `---@param name type` with neither `name?` nor `type?`
                let required_params: Vec<(usize, String)> = block.iter().filter_map(|&j| {
                    let mut parts = lines[j].strip_prefix("---@param ")?.split_whitespace();
                    let (name, ty) = (parts.next()?, parts.next()?);
                    (!name.ends_with('?') && !ty.ends_with('?') && name != "...").then(|| (j, name.to_string()))
                }).collect();
                if has_annotations && required_params.is_empty() {
                    continue;
                }

                // Extract param names from the function signature
                let param_names = if let Some(fc) = func_re.captures(lines[func_idx]) {
                    let args = fc.get(2).unwrap().as_str();
                    args.split(',')
                        .map(|a| a.trim().to_string())
                        .filter(|a| !a.is_empty() && a != "...")
                        .collect()
                } else {
                    Vec::new()
                };

                // `---@param name[?] type[?] ...` → (name, type, optional), `---@return type name`
                let params: Vec<(String, String, bool)> = block.iter().filter_map(|&j| {
                    let mut parts = lines[j].strip_prefix("---@param ")?.split_whitespace();
                    let (name, ty) = (parts.next()?, parts.next()?);
                    let optional = name.ends_with('?') || ty.ends_with('?');
                    Some((name.trim_end_matches('?').to_string(), ty.trim_end_matches('?').to_string(), optional))
                }).collect();
                let return_types: Vec<String> = block.iter()
                    .filter_map(|&j| lines[j].strip_prefix("---@return ")?.split_whitespace().next().map(str::to_string))
                    .collect();
                let has_overloads = block.iter().any(|&j| lines[j].starts_with("---@overload"));

                methods.push(WidgetMethodInfo {
                    file_path: (*path).clone(),
                    line_idx: i,
                    api_name,
                    param_names,
                    required_params,
                    func_idx,
                    params,
                    return_types,
                    has_overloads,
                });
            }
        }
    }

    methods
}


/// Enrich vendor widget stub files using pre-fetched wiki pages.
/// Rewrites files in-place: injects annotation lines into unannotated methods, and marks
/// annotated methods' required params optional where the wiki does ([`wiki_optional_params`]).
pub(in crate::stub_gen) fn enrich_widget_stubs(
    methods: &[WidgetMethodInfo],
    wiki_pages: &HashMap<String, String>,
    wiki_redirects: &HashMap<String, String>,
) {
    if methods.is_empty() {
        log::info!("  No widget methods need wiki enrichment");
        return;
    }

    let (unannotated, annotated): (Vec<&WidgetMethodInfo>, Vec<&WidgetMethodInfo>) =
        methods.iter().partition(|m| m.required_params.is_empty());
    log::info!("  Found {} widget methods needing wiki enrichment", unannotated.len());

    #[derive(Default)]
    struct FilePatches {
        /// `(line index to insert at, lines)`.
        insertions: Vec<(usize, Vec<String>)>,
        optional_params: Vec<(usize, String)>,
    }
    let mut file_patches: HashMap<PathBuf, FilePatches> = HashMap::default();
    let wiki_page = |method: &WidgetMethodInfo| {
        let doc_name = wiki_redirects.get(&method.api_name).unwrap_or(&method.api_name);
        wiki_pages.get(&method.api_name).or_else(|| wiki_pages.get(doc_name))
    };

    let mut enriched = 0;
    let mut no_page = 0;
    let mut no_parse = 0;
    for method in unannotated {
        let Some(wikitext) = wiki_page(method) else {
            no_page += 1;
            continue;
        };

        let param_refs: Vec<&str> = method.param_names.iter().map(|s| s.as_str()).collect();
        if let Some(annotations) = parse_widget_wiki_annotations(wikitext, &param_refs) {
            // After the doc link line, before the function line.
            file_patches
                .entry(method.file_path.clone())
                .or_default()
                .insertions
                .push((method.line_idx + 1, annotations));
            enriched += 1;
        } else {
            no_parse += 1;
        }
    }
    log::info!("  Skipped: {no_page} no wiki page, {no_parse} page but no parseable types");

    log::info!("  Enriched {enriched} widget methods with wiki annotations");

    let mut relaxed = 0;
    let mut overloaded = 0;
    let mut no_page = 0;
    for method in &annotated {
        let Some(wikitext) = wiki_page(method) else {
            no_page += 1;
            continue;
        };

        let param_refs: Vec<&str> = method.param_names.iter().map(|s| s.as_str()).collect();
        let optional = wiki_optional_params(wikitext, &param_refs);
        let to_mark: Vec<(usize, String)> = method.required_params.iter()
            .filter(|(_, name)| optional.contains(name))
            .cloned()
            .collect();
        if !to_mark.is_empty() {
            file_patches.entry(method.file_path.clone()).or_default().optional_params.extend(to_mark);
            relaxed += 1;
        }
        let overloads = wiki_skippable_group_overloads(wikitext, method);
        if !overloads.is_empty() {
            // Last in the block, right before the function line.
            file_patches.entry(method.file_path.clone()).or_default().insertions.push((method.func_idx, overloads));
            overloaded += 1;
        }
    }
    log::info!(
        "  Marked params optional per wiki on {relaxed} of {} annotated widget methods with required params ({no_page} without a wiki page)",
        annotated.len()
    );
    log::info!("  Added the wiki's skippable-argument overloads to {overloaded} annotated widget methods");

    for (path, FilePatches { mut insertions, optional_params }) in file_patches {
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let mut lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();

        // Rewrite params before the insertions below shift the line indices recorded for them
        for (idx, name) in optional_params {
            lines[idx] = lines[idx].replacen(&format!("---@param {name} "), &format!("---@param {name}? "), 1);
        }

        // Sort insertions by line index descending so they don't shift later indices
        insertions.sort_by(|a, b| b.0.cmp(&a.0));

        for (insert_at, annotations) in insertions {
            for (i, ann) in annotations.into_iter().enumerate() {
                lines.insert(insert_at + i, ann);
            }
        }

        let new_content = lines.join("\n") + "\n";
        if let Err(e) = std::fs::write(&path, &new_content) {
            log::warn!("Failed to write enriched widget stubs to {}: {e}", path.display());
        }
    }
}

// ── Wiki-documented global stubs (replaces Ketho's Wiki.lua) ──────────────────


/// Extract the emitted global function name from a generated stub block (its trailing
/// `function NAME(...) end` line). Used to dedup stubs that resolve to the same function — e.g.
/// the wiki's MediaWiki-capitalized `Geterrorhandler` and BlizzardInterfaceResources'
/// `geterrorhandler` both fetch the same page and emit `function geterrorhandler()`.
pub(in crate::stub_gen) fn stub_function_name(stub: &str) -> Option<String> {
    stub.lines().find_map(|l| {
        l.strip_prefix("function ")
            .and_then(|rest| rest.split('(').next())
            .map(|s| s.trim().to_string())
    })
}

/// Generate stubs for non-Blizzard-documented global functions using pre-fetched wiki data.
/// Functions with a wiki page are parsed for parameter/return annotations.
/// Functions without a wiki page or whose markup can't be parsed get a bare
/// `function name(...) end` stub with just a doc link. Stubs are deduplicated by emitted
/// function name (first occurrence wins).
pub(in crate::stub_gen) fn generate_wiki_stubs(
    names: &[String],
    wiki_pages: &HashMap<String, String>,
    wiki_redirects: &HashMap<String, String>,
    wiki_doc_paths: &HashMap<String, String>,
) -> String {
    let mut out = vec![
        "---@meta _".to_string(),
        "-- Wiki-documented WoW API stubs (auto-generated from warcraft.wiki.gg)".to_string(),
        String::new(),
    ];
    // Parse every documented stub once up front and record which emitted function names are
    // backed by a real wiki page. This makes a documented stub always win over a bare fallback
    // for the same name — independent of iteration order — without a second parse pass, while
    // the emission loop below preserves the original ordering.
    let mut doc_stubs: HashMap<&str, String> = HashMap::default();
    let mut documented_fn_names: HashSet<String> = HashSet::default();
    for name in names {
        let doc_name = wiki_redirects.get(name).unwrap_or(name);
        let doc_path = wiki_doc_paths.get(name).map(String::as_str);
        if let Some(wikitext) = wiki_pages.get(name)
            && let Some(stub) = parse_wikitext(name, wikitext, doc_name, doc_path) {
                if let Some(f) = stub_function_name(&stub) {
                    documented_fn_names.insert(f);
                }
                doc_stubs.insert(name.as_str(), stub);
            }
    }

    let mut documented = 0;
    let mut undocumented = 0;
    let mut emitted: HashSet<String> = HashSet::default();
    for name in names {
        if let Some(stub) = doc_stubs.get(name.as_str()) {
            // Documented — dedup by emitted function name (differently-cased names, e.g. the
            // wiki's `Geterrorhandler` and BlizzardInterfaceResources' `geterrorhandler`, can
            // resolve to the same page and emit the same function after casing correction).
            if stub_function_name(stub).map(|f| emitted.insert(f)).unwrap_or(true) {
                out.push(stub.clone());
                out.push(String::new());
                documented += 1;
            }
        } else if !documented_fn_names.contains(name.as_str()) && emitted.insert(name.clone()) {
            // Bare fallback — only when no documented stub produces this function name, so a
            // documented stub is never shadowed by the bare form.
            let doc_name = wiki_redirects.get(name).unwrap_or(name);
            let doc_path = wiki_doc_paths.get(name).cloned().unwrap_or_else(|| format!("API_{doc_name}"));
            out.push(format!("---[Documentation](https://warcraft.wiki.gg/wiki/{doc_path})"));
            out.push("---@return ...any".to_string());
            out.push(format!("function {name}(...) end"));
            out.push(String::new());
            undocumented += 1;
        }
    }
    log::info!("  Wiki stubs: {documented} documented, {undocumented} undocumented");

    out.join("\n")
}

// ── Alternate-version pages (`API:GetTalentInfo/Classic`) ─────────────────────

/// Takes the wiki's alternate-version pages out of `names` (the API categories' members),
/// as `(function, page)` pairs: `GetTalentInfo/Classic` and `GetTalentInfo/Wrath` document
/// other clients' signatures of `GetTalentInfo`, and their `{{apisig}}` names the function
/// itself. Emitted as functions of their own they were invalid Lua
/// (`function GetTalentInfo/Classic(...)`) and the signatures were lost; they're
/// [`variant_page_overloads`] of the function instead.
pub(in crate::stub_gen) fn take_variant_pages(names: &mut Vec<String>) -> Vec<(String, String)> {
    let mut variants = Vec::new();
    names.retain(|name| match name.split_once('/') {
        Some((base, variant)) if !base.is_empty() && !variant.is_empty() => {
            variants.push((base.to_string(), name.clone()));
            false
        }
        _ => true,
    });
    variants
}

/// The `---@overload` lines each function's alternate-version pages ([`take_variant_pages`])
/// give it: every signature a page documents, typed from that page.
pub(in crate::stub_gen) fn variant_page_overloads(
    variants: &[(String, String)],
    wiki_pages: &HashMap<String, String>,
    wiki_redirects: &HashMap<String, String>,
    wiki_doc_paths: &HashMap<String, String>,
) -> HashMap<String, Vec<String>> {
    let mut overloads: HashMap<String, Vec<String>> = HashMap::default();
    for (base, page) in variants {
        let Some(wikitext) = wiki_pages.get(page) else { continue };
        let doc_name = wiki_redirects.get(page).unwrap_or(page);
        // A page documenting another function (a redirect, a renamed form) isn't one of its forms.
        if apisig_function_name(wikitext).is_none_or(|f| !f.eq_ignore_ascii_case(base)) {
            continue;
        }
        let Some(stub) = parse_wikitext(base, wikitext, doc_name, wiki_doc_paths.get(page).map(String::as_str)) else { continue };
        let lines = overloads.entry(base.clone()).or_default();
        for line in stub_as_overloads(&stub) {
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    overloads
}

/// The function the first call form of a page's `{{apisig}}` names (`GetTalentInfo` in
/// `name, rank = GetTalentInfo(tabIndex, talentIndex)`).
pub(in crate::stub_gen) fn apisig_function_name(wikitext: &str) -> Option<String> {
    let clean = strip_nowiki_tags(wikitext).replace("{{=}}", "=");
    let sig_re = regex_lite::Regex::new(r"(?s)\{\{apisig\|(.+?)\}\}").unwrap();
    let call_re = regex_lite::Regex::new(r"(\w[\w.:]*)\s*\(").unwrap();
    let sig = sig_re.captures(&clean)?.get(1)?.as_str().replace('\n', " ");
    let call_part = sig.split_once('=').map_or(sig.as_str(), |(_, call)| call);
    Some(call_re.captures(call_part)?.get(1)?.as_str().to_string())
}

/// A generated stub's signatures as `---@overload` lines: the one its `---@param`s and
/// `---@return`s declare, then the overloads it declares.
fn stub_as_overloads(stub: &str) -> Vec<String> {
    let mut params = Vec::new();
    let mut returns = Vec::new();
    let mut overloads = Vec::new();
    for line in stub.lines() {
        if let Some(rest) = line.strip_prefix("---@param ") {
            let mut parts = rest.split_whitespace();
            let (Some(name), Some(ty)) = (parts.next(), parts.next()) else { continue };
            params.push(if name == "..." { format!("...: {ty}") } else { format!("{name}: {ty}") });
        } else if let Some(rest) = line.strip_prefix("---@return ") {
            if let Some(ty) = rest.split_whitespace().next() {
                returns.push(ty.to_string());
            }
        } else if line.starts_with("---@overload ") {
            overloads.push(line.to_string());
        }
    }
    let primary = if returns.is_empty() {
        format!("---@overload fun({})", params.join(", "))
    } else {
        format!("---@overload fun({}): {}", params.join(", "), returns.join(", "))
    };
    std::iter::once(primary).chain(overloads).collect()
}

/// The parameter names of a `---@overload fun(a: T, b?: U): R` line, `self` excluded.
fn overload_param_names(line: &str) -> Vec<String> {
    let Some(inner) = line.strip_prefix("---@overload fun(") else { return Vec::new() };
    let mut depth = 0usize;
    let mut end = inner.len();
    for (i, c) in inner.char_indices() {
        match c {
            '(' | '<' | '{' | '[' => depth += 1,
            ')' if depth == 0 => { end = i; break; }
            ')' | '>' | '}' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in inner[..end].chars().chain(std::iter::once(',')) {
        match c {
            '(' | '<' | '{' | '[' => { depth += 1; current.push(c); }
            ')' | '>' | '}' | ']' => { depth = depth.saturating_sub(1); current.push(c); }
            ',' if depth == 0 => {
                let param = std::mem::take(&mut current);
                let name = param.split(':').next().unwrap_or("").trim().trim_end_matches('?');
                if !name.is_empty() && name != "self" {
                    names.push(name.to_string());
                }
            }
            _ => current.push(c),
        }
    }
    names
}

/// `text` (a stub file) with `overloads` added to the annotations of its `function name(...)`,
/// before the function line. An overload taking the function's own parameters is left out
/// (the arguments can't select it, so an alternate return list there only competes with the
/// function's), as is one the block already has. `None` when `text` doesn't define `name`.
pub(in crate::stub_gen) fn insert_function_overloads(text: &str, name: &str, overloads: &[String]) -> Option<String> {
    let prefix = format!("function {name}(");
    let mut lines: Vec<&str> = text.lines().collect();
    let func_idx = lines.iter().position(|l| l.starts_with(&prefix))?;
    let own_params: Vec<String> = lines[func_idx][prefix.len()..]
        .split(')')
        .next()
        .unwrap_or("")
        .split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty() && p != "...")
        .collect();
    let block_start = (0..func_idx).rev().take_while(|&j| lines[j].starts_with("---")).last().unwrap_or(func_idx);
    let new: Vec<&str> = overloads.iter()
        .map(String::as_str)
        .filter(|o| overload_param_names(o) != own_params && !lines[block_start..func_idx].contains(o))
        .collect();
    for (i, line) in new.into_iter().enumerate() {
        lines.insert(func_idx + i, line);
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

// ── CVar alias generation (replaces Ketho's CVar.lua) ─────────────────────────


