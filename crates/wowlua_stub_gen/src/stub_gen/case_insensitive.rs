//! String enums the game compares without regard to case.
//!
//! The client converts these string arguments to its own enums ignoring case:
//! `frame:SetPoint("topleft")` anchors like `"TOPLEFT"`. Ketho's stubs spell each
//! enum as a literal union of the canonical (upper-case) names, which LuaLS can
//! only match exactly, so this marks those aliases `@alias (case-insensitive)`
//! and the type system accepts any casing of a member.
//!
//! An alias is listed only on evidence that the client takes another casing:
//! shipped code that passes one and works. The aliases with no such evidence
//! (`BlendMode`, `TooltipAnchor`, `WrapMode`, …) stay exact, and so do those
//! FrameXML Lua compares itself: `mouseButton` is also the button name the menu
//! code compares to `"LeftButton"`, and `GetClassColor` indexes
//! `RAID_CLASS_COLORS` with its `ClassFile`.

use super::*;

/// Ketho's aliases the client resolves without regard to case, each with the
/// shipped code that passes it another casing: Blizzard's own UI, or addon UI
/// code in wide use whose calls run on every load.
pub(in crate::stub_gen) const CASE_INSENSITIVE_ALIASES: &[&str] = &[
    // Blizzard: `SetPoint("Left", …)` (Blizzard_GlueXML CharacterServices.lua),
    // `SetPoint(…, "BOTTOMLeft", …)` (Blizzard_WorldMap, classic).
    "FramePoint",
    // Blizzard: `GetInventorySlotInfo("MainHandSlot")` (SecureTemplates.lua).
    "InventorySlotName",
    // Blizzard: `CreateFrame("BUTTON")`, `CreateFrame("frame")`, `"Editbox"`.
    "FrameType",
    // Addons: `CreateTexture(nil, "overlay")`, `CreateFontString(nil, "artwork")`.
    "DrawLayer",
    // Addons: `SetFrameStrata("tooltip")`.
    "FrameStrata",
    // Addons: `SetJustifyH("left")`, `SetJustifyV("middle")`.
    "JustifyHorizontal",
    "JustifyVertical",
    // Addons: `SetOrientation("horizontal")`.
    "Orientation",
    // Addons: `SetLooping("repeat")`.
    "LoopType",
    // Addons: a minimap-button library's `RegisterForClicks("anyUp")`.
    "ClickButton",
    // Addons: `CreateAnimation("scale")`, `CreateAnimation("rotation")`.
    "AnimationType",
];

/// `text` with the declaration of each alias in [`CASE_INSENSITIVE_ALIASES`]
/// marked `(case-insensitive)`, recording the names marked in `marked`. `None`
/// when the text declares none of them.
pub(in crate::stub_gen) fn mark_case_insensitive_aliases(text: &str, marked: &mut HashSet<&'static str>) -> Option<String> {
    let mut changed = false;
    let lines: Vec<String> = text.lines().map(|line| {
        let Some(rest) = line.strip_prefix("---@alias ") else { return line.to_string() };
        // A clone given to the generator as is may already carry the marks.
        let (rest, already) = match rest.strip_prefix("(case-insensitive) ") {
            Some(after) => (after, true),
            None => (rest, false),
        };
        let name_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        match CASE_INSENSITIVE_ALIASES.iter().find(|&&alias| alias == &rest[..name_end]) {
            Some(&alias) => {
                marked.insert(alias);
                changed |= !already;
                format!("---@alias (case-insensitive) {rest}")
            }
            None => line.to_string(),
        }
    }).collect();
    if !changed {
        return None;
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

/// Mark the case-insensitive aliases in every `.lua` stub under `dir` (Ketho's
/// `Annotations/Core`). An error names any listed alias no file declares, which
/// an upstream rename would otherwise leave exact without a word.
pub(in crate::stub_gen) fn apply_case_insensitive_aliases_to_dir(dir: &Path) -> Result<(), String> {
    let mut paths = Vec::new();
    collect_lua_paths(dir, &mut paths);
    let mut marked = HashSet::default();
    for path in &paths {
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        if let Some(new_text) = mark_case_insensitive_aliases(&text, &mut marked) {
            std::fs::write(path, new_text).map_err(|e| format!("Case-insensitive aliases: writing {}: {e}", path.display()))?;
        }
    }
    let missing: Vec<&str> = CASE_INSENSITIVE_ALIASES.iter().copied().filter(|a| !marked.contains(a)).collect();
    if !missing.is_empty() {
        return Err(format!("Case-insensitive aliases: no declaration found for {}", missing.join(", ")));
    }
    log::info!("  Case-insensitive aliases: marked {}", marked.len());
    Ok(())
}
