//! Widens the stubs of documented functions to every client's signature. Ketho's stubs
//! follow one revision of retail's documentation, but one stub serves all clients, and a
//! call passing an argument or reading a return only another client has is correct there.

use super::*;

/// A parameter or return.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::stub_gen) struct SignatureEntry {
    pub(in crate::stub_gen) name: String,
    pub(in crate::stub_gen) ty: String,
    pub(in crate::stub_gen) optional: bool,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub(in crate::stub_gen) struct ClientSignature {
    pub(in crate::stub_gen) params: Vec<SignatureEntry>,
    pub(in crate::stub_gen) returns: Vec<SignatureEntry>,
}

impl ClientSignature {
    fn documented(func: &BlizzardFunction, known_enums: &HashSet<String>) -> Self {
        let entries = |params: &[BlizzardParam]| {
            params.iter()
                .map(|p| SignatureEntry { name: p.name.clone(), ty: resolve_blizzard_param_type(p, known_enums), optional: p.nilable })
                .collect()
        };
        Self { params: entries(&func.arguments), returns: entries(&func.returns) }
    }

    /// The signature a one-function stub's `---@param`s and `---@return`s declare.
    fn of_stub(stub: &str) -> Self {
        let mut signature = Self::default();
        for line in stub.lines() {
            if let Some((name, ty)) = line.strip_prefix("---@param ").and_then(|rest| rest.split_once(' ')) {
                signature.params.push(SignatureEntry {
                    name: name.trim_end_matches('?').to_string(),
                    ty: ty.to_string(),
                    optional: name.ends_with('?'),
                });
            } else if let Some((ty, name)) = line.strip_prefix("---@return ").and_then(|rest| rest.rsplit_once(' ')) {
                signature.returns.push(SignatureEntry {
                    name: name.to_string(),
                    ty: ty.trim_end_matches('?').to_string(),
                    optional: ty.ends_with('?'),
                });
            }
        }
        signature
    }

    /// Takes the other's parameters when it has more of them, and likewise its returns.
    fn extend_to(&mut self, other: Self) {
        if other.params.len() > self.params.len() {
            self.params = other.params;
        }
        if other.returns.len() > self.returns.len() {
            self.returns = other.returns;
        }
    }

    /// `---@overload fun(a: T, b?: U): R, S?`
    fn overload_line(&self) -> String {
        let mark = |entry: &SignatureEntry| if entry.optional { "?" } else { "" };
        let params: Vec<String> = self.params.iter().map(|p| format!("{}{}: {}", p.name, mark(p), p.ty)).collect();
        let returns: Vec<String> = self.returns.iter().map(|r| format!("{}{}", r.ty, mark(r))).collect();
        let arrow = if returns.is_empty() { "" } else { ": " };
        format!("---@overload fun({}){arrow}{}", params.join(", "), returns.join(", "))
    }
}

/// The longest signature of each function `clients`' documentation covers, given as
/// `(flavor, docs)`. A client that has a function its own documentation leaves out
/// (`UnitArmor` on the Classic ones) is served by the function's wiki page instead.
pub(in crate::stub_gen) fn client_signatures(
    clients: &[(u8, &BlizzardApiDocs)],
    flavor_map: &HashMap<String, u8>,
    wiki_pages: &HashMap<String, String>,
    known_enums: &HashSet<String>,
) -> HashMap<String, ClientSignature> {
    let mut signatures: HashMap<String, ClientSignature> = HashMap::default();
    let mut documented_in: HashMap<String, u8> = HashMap::default();
    for (flavor, docs) in clients {
        for func in &docs.functions {
            let name = func.qualified_name();
            *documented_in.entry(name.clone()).or_default() |= flavor;
            signatures.entry(name).or_default().extend_to(ClientSignature::documented(func, known_enums));
        }
    }
    for (name, signature) in &mut signatures {
        let present_in = flavor_map.get(name).copied().unwrap_or(crate::flavor::FLAVOR_ALL);
        if present_in & !documented_in[name] != 0
            && let Some(wikitext) = wiki_pages.get(name)
        {
            for documented in wiki_signatures(name, wikitext) {
                signature.extend_to(documented);
            }
        }
    }
    signatures
}

/// The signature each `{{apisig}}` of a wiki page gives for `name`: a page documenting
/// clients that differ has one per client.
fn wiki_signatures(name: &str, wikitext: &str) -> Vec<ClientSignature> {
    let starts: Vec<usize> = wikitext.match_indices("{{apisig|").map(|(i, _)| i).collect();
    starts.iter()
        .filter_map(|&start| {
            let from_here = &wikitext[start..];
            (apisig_function_name(from_here)? == name).then_some(())?;
            Some(ClientSignature::of_stub(&parse_wikitext(name, from_here, name, None)?))
        })
        .collect()
}

/// `text` (a stub file) with every function that has a longer signature in `signatures`
/// given the further parameters and returns, optional since not every client has them.
/// Where the longer parameter list isn't the stub's own with more at the end, it is added
/// as an `@overload`. `None` when nothing changed.
pub(in crate::stub_gen) fn widen_to_client_signatures(text: &str, signatures: &HashMap<String, ClientSignature>) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut changed = false;
    // Start of the current `---` annotation block within `out`.
    let mut block_start = 0;
    for line in text.lines() {
        if line.starts_with("---") {
            out.push(line.to_string());
            continue;
        }
        let widened = function_line_signature(line)
            .and_then(|(name, params)| widen_stub(&out[block_start..], line, &params, signatures.get(name)?));
        if let Some(stub) = widened {
            out.truncate(block_start);
            out.extend(stub);
            changed = true;
        } else {
            out.push(line.to_string());
        }
        block_start = out.len();
    }
    if !changed {
        return None;
    }
    let mut result = out.join("\n");
    if text.ends_with('\n') {
        result.push('\n');
    }
    Some(result)
}

/// The lines of one stub, `block` (its annotations) and `func_line`, widened to
/// `signature`; `None` when the stub already covers it. A stub with varargs or overloads
/// of its own says more than the lengths compared here, so it stays as it is.
fn widen_stub(block: &[String], func_line: &str, own_params: &[String], signature: &ClientSignature) -> Option<Vec<String>> {
    let count = |tag: &str| block.iter().filter(|l| l.starts_with(tag)).count();
    let open_ended = func_line.contains("...") || block.iter().any(|l| l.starts_with("---@return ") && l.contains("..."));
    if open_ended || count("---@overload ") > 0 {
        return None;
    }
    let new_params = signature.params.get(own_params.len()..).unwrap_or_default();
    let new_returns = signature.returns.get(count("---@return ")..).unwrap_or_default();
    if new_params.is_empty() && new_returns.is_empty() {
        return None;
    }
    let (mut lines, mut func_line) = (block.to_vec(), func_line.to_string());
    let mut insert_after_last = |tags: &[&str], new: Vec<String>| {
        let at = lines.iter().rposition(|l| tags.iter().any(|tag| l.starts_with(tag))).map_or_else(
            || lines.iter().position(|l| l.starts_with("---@return ")).unwrap_or(lines.len()),
            |last| last + 1,
        );
        lines.splice(at..at, new);
    };
    let extends_own = signature.params.iter().zip(own_params).all(|(entry, own)| entry.name == *own);
    if !new_params.is_empty() && extends_own {
        insert_after_last(&["---@param "], new_params.iter().map(|p| format!("---@param {}? {}", p.name, p.ty)).collect());
        let all: Vec<&str> = signature.params.iter().map(|p| p.name.as_str()).collect();
        let (open, close) = (func_line.find('(')? + 1, func_line.find(')')?);
        func_line.replace_range(open..close, &all.join(", "));
    }
    insert_after_last(&["---@param ", "---@return "], new_returns.iter()
        .map(|r| format!("---@return {}{} {}", r.ty, if r.ty == "any" { "" } else { "?" }, r.name))
        .collect());
    if !new_params.is_empty() && !extends_own {
        lines.push(signature.overload_line());
    }
    lines.push(func_line);
    Some(lines)
}

/// [`widen_to_client_signatures`] every `.lua` stub file under `dir`, in place.
pub(in crate::stub_gen) fn widen_dir_to_client_signatures(dir: &Path, signatures: &HashMap<String, ClientSignature>) -> Result<(), String> {
    let mut paths = Vec::new();
    collect_lua_paths(dir, &mut paths);
    let mut widened = 0usize;
    for path in &paths {
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        if let Some(new_text) = widen_to_client_signatures(&text, signatures) {
            std::fs::write(path, new_text).map_err(|e| format!("Client signatures: writing {}: {e}", path.display()))?;
            widened += 1;
        }
    }
    log::info!("  Client signatures: widened functions in {widened} stub file(s) under {}", dir.display());
    Ok(())
}
