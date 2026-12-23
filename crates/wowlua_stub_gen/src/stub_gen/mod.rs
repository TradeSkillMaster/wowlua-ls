//! Stub generation and precomputation for WoW API stubs.
//!
//! Replaces the Python scripts `generate_global_stubs.py` and `generate_classic_stubs.py`
//! and adds serialization of the precomputed `PreResolvedGlobals` blob.

// These re-exports are scoped to `crate::stub_gen` (the module and its
// descendants) rather than `pub(crate)`, so the stub-generation helpers and the
// shared imports below stay internal to this module tree and don't leak into the
// wider crate namespace. `pub(super)` would be equivalent to `pub(crate)` here
// (stub_gen is a top-level module), so the explicit `in` path is what narrows it.
pub(in crate::stub_gen) use crate::collections::{HashMap, HashSet};
pub(in crate::stub_gen) use std::path::{Path, PathBuf};

pub(in crate::stub_gen) use crate::flavor::{FLAVOR_CLASSIC, FLAVOR_CLASSIC_ERA, FLAVOR_FOREVER};

mod sources;
mod blizzard;
mod wiki;
mod globals_csv;
mod framexml;
mod xml_frames;
mod classic;
mod util;
mod data_params;
mod secret_stubs;
mod tooltip_accessors;
mod case_insensitive;
mod client_signatures;
mod orchestrate;
#[cfg(test)]
mod tests;

pub(in crate::stub_gen) use sources::*;
pub(in crate::stub_gen) use blizzard::*;
pub(in crate::stub_gen) use wiki::*;
pub(in crate::stub_gen) use globals_csv::*;
pub(in crate::stub_gen) use framexml::*;
pub(in crate::stub_gen) use xml_frames::*;
pub(in crate::stub_gen) use classic::*;
pub(in crate::stub_gen) use util::*;
pub(in crate::stub_gen) use data_params::*;
pub(in crate::stub_gen) use secret_stubs::*;
pub(in crate::stub_gen) use tooltip_accessors::*;
pub(in crate::stub_gen) use case_insensitive::*;
pub(in crate::stub_gen) use client_signatures::*;
pub use orchestrate::regenerate_stubs;

/// Files we generate from wago.tools DB2 data — excluded from dedup scans so that
/// vendor copies of these files don't suppress our generated annotations.
const WAGO_GENERATED_FILES: &[&str] = &["GlobalStrings.lua", "GlobalVariables.lua", "GlobalColors.lua"];

/// All generated filenames (wago + wiki/enum/cvar) excluded from dedup scans.
const ALL_GENERATED_FILES: &[&str] = &[
    "GlobalStrings.lua", "GlobalVariables.lua", "GlobalColors.lua",
    "Enum.lua", "CVar.lua", "Wiki.lua",
];

#[derive(Debug)]
pub(in crate::stub_gen) struct ApiDocData {
    constants: HashMap<String, (String, String)>,
    enums: HashMap<String, Vec<(String, i64)>>,
}

#[derive(Debug)]
pub(in crate::stub_gen) struct ClassicOnlyItems {
    constants: Vec<(String, String, String)>,
    /// Classic-only enums: enums absent from retail entirely.
    enums: Vec<(String, Vec<(String, i64)>)>,
    /// Full union of all classic enum data (both classic-only and shared-with-retail),
    /// returned so callers can merge classic-exclusive field names into retail enums
    /// without re-parsing the classic API doc directories.
    all_enums: HashMap<String, Vec<(String, i64)>>,
}

// ── Blizzard APIDocumentationGenerated full parser ───────────────────────────

#[derive(Debug)]
pub(in crate::stub_gen) struct BlizzardParam {
    name: String,
    type_name: String,
    nilable: bool,
    inner_type: Option<String>,
    /// `Mixin = "FooMixin"` — the Lua mixin class name, used instead of `type_name`
    /// when present. Blizzard's `Type` is a C++ type while `Mixin` is the actual
    /// Lua class (e.g. `Type = "ItemLocation", Mixin = "ItemLocationMixin"`).
    mixin: Option<String>,
    /// Inline secret-value markers (`NeverSecret = true`, ...).
    secrecy: ParamSecrecy,
}

/// Inline secret-value markers on a return / struct field / event payload entry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::stub_gen) struct ParamSecrecy {
    /// `NeverSecret = true`
    never: bool,
    /// `ConditionalSecret = true`: this entry may be secret regardless of the
    /// owning function's own keys.
    conditional: bool,
    /// `SecretValue = true`: this entry is secret regardless of context.
    value: bool,
    /// `NeverSecretContents = true` on a table entry.
    never_contents: bool,
    /// `ConditionalSecretContents = true` on a table entry.
    secret_contents: bool,
}

/// Accessor for one of [`ParamSecrecy`]'s flags.
type SecrecyFlag = fn(&mut ParamSecrecy) -> &mut bool;

impl ParamSecrecy {
    /// Blizzard's per-entry secrecy keys (the wiki uses the same names as
    /// `secret=` values), each with the flag it sets.
    const KEYS: [(&'static str, SecrecyFlag); 5] = [
        ("NeverSecret", |s| &mut s.never),
        ("ConditionalSecret", |s| &mut s.conditional),
        ("SecretValue", |s| &mut s.value),
        ("NeverSecretContents", |s| &mut s.never_contents),
        ("ConditionalSecretContents", |s| &mut s.secret_contents),
    ];

    /// Set the flag `key` names; any other key is ignored.
    fn set(&mut self, key: &str) {
        if let Some((_, flag)) = Self::KEYS.iter().find(|(name, _)| *name == key) {
            *flag(self) = true;
        }
    }
}

/// Function- or event-level secret-value keys (3-tab keys of the entry block).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::stub_gen) struct EntrySecrecy {
    /// Every `Key = true` flag, in source order. Secret predicates, `SecretReturns`,
    /// `SecretPayloads` and `ReturnsNeverSecret` are picked out of this later,
    /// against the parsed `Predicates` tables.
    flags: Vec<String>,
    /// `SecretArguments = "..."`
    arguments: Option<String>,
    /// `SecretArgumentsAddAspect` / `SecretReturnsForAspect` aspect names.
    aspects: Vec<String>,
    /// Whether `SecretArgumentsAddAspect` named any of them. That key describes
    /// what happens *when a secret argument is passed*, so the entry accepts one
    /// whatever its `SecretArguments` value says.
    args_add_aspect: bool,
}

/// An entry of a documentation file's `Predicates` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::stub_gen) struct BlizzardPredicate {
    name: String,
    /// `Type = "Secret" | "Precondition"`
    kind: String,
    /// `FailureMode = "ReturnNothing" | "ReturnWithError" | "Error"` (preconditions).
    failure_mode: Option<String>,
    documentation: Option<String>,
    /// Defined in `SecretPredicatesDocumentation.lua`, the secret-value predicate
    /// table (other files define unrelated preconditions such as
    /// `RequiresClubsInitialized`).
    secret_table: bool,
}

#[derive(Debug)]
pub(in crate::stub_gen) struct BlizzardFunction {
    name: String,
    namespace: Option<String>,
    arguments: Vec<BlizzardParam>,
    returns: Vec<BlizzardParam>,
    may_return_nothing: bool,
    secrecy: EntrySecrecy,
}

#[derive(Debug)]
pub(in crate::stub_gen) struct BlizzardEvent {
    literal_name: String,
    payload: Vec<BlizzardParam>,
    secrecy: EntrySecrecy,
}

#[derive(Debug)]
pub(in crate::stub_gen) struct BlizzardStructure {
    name: String,
    fields: Vec<BlizzardParam>,
}

#[derive(Debug, Default)]
pub(in crate::stub_gen) struct BlizzardApiDocs {
    functions: Vec<BlizzardFunction>,
    events: Vec<BlizzardEvent>,
    structures: Vec<BlizzardStructure>,
    /// Widget/frame method APIs from `Type = "ScriptObject"` documentation files.
    /// These are methods on specific frame types, not top-level globals.
    script_objects: Vec<BlizzardScriptObjectApi>,
    /// Every file's `Predicates` entries (secret predicates and preconditions).
    predicates: Vec<BlizzardPredicate>,
}

/// A ScriptObject API definition from Blizzard_APIDocumentationGenerated.
/// ScriptObject files define methods for specific widget/frame types (e.g. FontString,
/// NamePlate) rather than top-level globals. Their functions are emitted as class
/// method stubs on the mapped Lua class.
#[derive(Debug)]
pub(in crate::stub_gen) struct BlizzardScriptObjectApi {
    /// The ScriptObject name from the `Name = "..."` field (e.g. "SimpleFontStringAPI").
    name: String,
    functions: Vec<BlizzardFunction>,
}

/// Compiled regexes for parsing Blizzard APIDocumentation files.
/// Built once per `parse_blizzard_api_docs` invocation, shared across all files.
pub(in crate::stub_gen) struct BlizzardDocRegexes {
    script_object: regex_lite::Regex,
    ns: regex_lite::Regex,
    name: regex_lite::Regex,
    type_field: regex_lite::Regex,
    param: regex_lite::Regex,
    inner_type: regex_lite::Regex,
    mixin: regex_lite::Regex,
    may_return_nothing: regex_lite::Regex,
    literal_name: regex_lite::Regex,
    section: regex_lite::Regex,
    entry_key: regex_lite::Regex,
    documentation: regex_lite::Regex,
    failure_mode: regex_lite::Regex,
}

impl BlizzardDocRegexes {
    fn new() -> Self {
        Self {
            script_object: regex_lite::Regex::new(r#"Type\s*=\s*"ScriptObject""#).unwrap(),
            ns: regex_lite::Regex::new(r#"Namespace\s*=\s*"(\w+)""#).unwrap(),
            name: regex_lite::Regex::new(r#"Name\s*=\s*"(\w+)""#).unwrap(),
            type_field: regex_lite::Regex::new(r#"Type\s*=\s*"(\w+)""#).unwrap(),
            // Match `, Type = "..."` (preceded by comma) to avoid capturing `InnerType` instead.
            // Without the comma anchor, `[^}]*Type` greedily skips past `Type = "table", Inner`
            // and matches the `Type` inside `InnerType`.
            param: regex_lite::Regex::new(
                r#"Name\s*=\s*"(\w+)"[^}]*,\s*Type\s*=\s*"(\w+)"[^}]*Nilable\s*=\s*(true|false)"#,
            ).unwrap(),
            inner_type: regex_lite::Regex::new(r#"InnerType\s*=\s*"(\w+)""#).unwrap(),
            mixin: regex_lite::Regex::new(r#"Mixin\s*=\s*"(\w+)""#).unwrap(),
            may_return_nothing: regex_lite::Regex::new(r"MayReturnNothing\s*=\s*true").unwrap(),
            literal_name: regex_lite::Regex::new(r#"LiteralName\s*=\s*"([A-Z_][A-Z0-9_]*)""#).unwrap(),
            section: regex_lite::Regex::new(r"(?m)^\t(Functions|Events|Tables|Predicates)\s*=\s*$").unwrap(),
            // An entry-level key: exactly three tabs of indentation (nested
            // Arguments/Returns entries sit deeper).
            entry_key: regex_lite::Regex::new(r"(?m)^\t\t\t(\w+)[ \t]*=[ \t]*(.*?),?[ \t]*$").unwrap(),
            documentation: regex_lite::Regex::new(r#"Documentation\s*=\s*\{\s*((?:"(?:[^"\\]|\\.)*"\s*,?\s*)*)\}"#).unwrap(),
            failure_mode: regex_lite::Regex::new(r#"FailureMode\s*=\s*"(\w+)""#).unwrap(),
        }
    }
}

const VSCODE_WOW_API_REPO: &str = "https://github.com/Ketho/vscode-wow-api.git";
const VSCODE_WOW_API_BRANCH: &str = "master";

const BLIZZARD_RESOURCES_REPO: &str = "https://github.com/Ketho/BlizzardInterfaceResources.git";
/// The BlizzardInterfaceResources branches the pipeline reads.
const RESOURCE_BRANCHES: &[&str] = &["live", "classic_era", "classic", "forever"];
const RESOURCE_URL_TEMPLATE: &str =
    "https://raw.githubusercontent.com/Ketho/BlizzardInterfaceResources/{commit}/Resources/{file}";
const WIKI_EXPORT_URL: &str = "https://warcraft.wiki.gg/wiki/Special:Export";
const USER_AGENT: &str = "wowlua-ls-stub-generator/1.0";

/// Longest an HTTP request waits for the server to start responding, and longest a git
/// transfer may go without progress. Exceeds Cloudflare's 100 s origin timeout, so a slow
/// wiki answer still arrives.
const HTTP_STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// Longest an HTTP response body may take to arrive in full (ureq bounds the whole body,
/// not each read). The largest, a wiki export chunk, takes about 20 s.
const HTTP_BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);
/// Waits before each retry of a request that failed transiently (a timeout, a dropped
/// connection, HTTP 408/429/5xx such as Cloudflare's 522, or a body cut short).
const HTTP_RETRY_DELAYS: [std::time::Duration; 3] = [
    std::time::Duration::from_secs(5),
    std::time::Duration::from_secs(15),
    std::time::Duration::from_secs(45),
];

/// Page titles per `Special:Export` request. The wiki cuts an export off when it runs past
/// the server's time limit, which one request for the whole ~18k-title set often did; a
/// request this size takes about 20 s.
const WIKI_EXPORT_CHUNK_TITLES: usize = 4000;
/// Max age of the cached raw wiki export dump before a fresh fetch is required (24h).
const WIKI_CACHE_TTL_SECS: u64 = 24 * 60 * 60;
/// Bump to invalidate all existing wiki-export caches when the request shape changes.
/// v2: request both legacy "API Name" and new "API:Name" (ns 3000) titles after the
/// warcraft.wiki.gg namespace migration.
const WIKI_CACHE_VERSION: u32 = 2;

/// Gethe/wow-ui-source repo for APIDocumentation and FrameXML constant extraction.
const WOW_UI_SOURCE_REPO: &str = "https://github.com/Gethe/wow-ui-source.git";
/// Non-retail branches to union when diffing against retail: the Classic flavors
/// and Forever.
const NON_RETAIL_UI_BRANCHES: &[&str] = &["classic_era", "classic", "forever"];

// ── Validation thresholds ─────────────────────────────────────────────────────
// Minimum expected counts — set well below actual values to catch major data loss
// (e.g. network failures, missing files) without false-positiving on minor
// upstream changes. Actual values as of 2026-05: symbols ~132k, functions ~45k,
// tables ~29k, files ~2800, globals ~103k, classes ~21k.

const MIN_SYMBOLS: usize = 50_000;
const MIN_FUNCTIONS: usize = 20_000;
const MIN_TABLES: usize = 10_000;
const MIN_FILES: usize = 1_000;
const MIN_GLOBALS: usize = 50_000;
const MIN_CLASSES: usize = 10_000;
/// Distinct virtual templates across the wow-ui-source branches (~3600 as of 2026-10).
const MIN_FRAMEXML_TEMPLATES: usize = 2_000;
/// Vendored FrameXML classes whose own mixins `apply_template_mixin_order_to_dir`
/// moves ahead of their other parents (~2500 as of 2026-12).
const MIN_TEMPLATE_MIXIN_REORDERS: usize = 1_000;

/// Maps Blizzard ScriptObject API names to their Lua class names in Ketho's stubs.
///
/// ScriptObject files in `Blizzard_APIDocumentationGenerated` define method APIs for
/// specific frame types. Their `Name` field identifies the API object (e.g.
/// "SimpleFontStringAPI"), but the Lua class used in addon code is different (e.g.
/// "FontString"). This table provides the mapping so that new ScriptObject methods
/// (e.g. added in recent patches) get emitted as class method stubs.
///
/// Only ScriptObject APIs that have a known mapping AND whose methods are missing
/// from Ketho's vendor stubs will produce generated output.
const SCRIPTOBJECT_CLASS_MAP: &[(&str, &str)] = &[
    // Base widget types
    ("SimpleObjectAPI", "Object"),
    ("SimpleFrameScriptObjectAPI", "FrameScriptObject"),
    ("SimpleRegionAPI", "Region"),
    ("SimpleScriptRegionAPI", "ScriptRegion"),
    ("SimpleScriptRegionResizingAPI", "ScriptRegionResizing"),
    ("SimpleAnimatableObjectAPI", "AnimatableObject"),
    ("SimpleTextureBaseAPI", "TextureBase"),
    ("FrameAPIBlob", "Blob"),
    ("FrameAPICharacterModelBase", "CharacterModelBase"),
    ("FrameAPIModelSceneFrameActorBase", "ModelSceneActorBase"),
    ("FrameAPITabardModelBase", "TabardModelBase"),
    // Font widgets
    ("SimpleFontAPI", "Font"),
    ("SimpleFontStringAPI", "FontString"),
    // Texture widgets
    ("SimpleTextureAPI", "Texture"),
    ("SimpleMaskTextureAPI", "MaskTexture"),
    ("SimpleLineAPI", "Line"),
    // Animation widgets
    ("SimpleAnimAPI", "Animation"),
    ("SimpleAnimGroupAPI", "AnimationGroup"),
    ("SimpleAnimAlphaAPI", "Alpha"),
    ("SimpleAnimFlipBookAPI", "FlipBook"),
    ("SimpleAnimPathAPI", "Path"),
    ("SimpleAnimRotationAPI", "Rotation"),
    ("SimpleAnimScaleAPI", "Scale"),
    ("SimpleAnimScaleLineAPI", "LineScale"),
    ("SimpleAnimTextureCoordTranslationAPI", "TextureCoordTranslation"),
    ("SimpleAnimTranslationAPI", "Translation"),
    ("SimpleAnimTranslationLineAPI", "LineTranslation"),
    ("SimpleAnimVertexColorAPI", "VertexColor"),
    ("SimpleControlPointAPI", "ControlPoint"),
    // Frame widgets
    ("SimpleFrameAPI", "Frame"),
    ("SimpleButtonAPI", "Button"),
    ("SimpleCheckboxAPI", "CheckButton"),
    ("SimpleEditBoxAPI", "EditBox"),
    ("SimpleHTMLAPI", "SimpleHTML"),
    ("SimpleMessageFrameAPI", "MessageFrame"),
    ("SimpleModelAPI", "Model"),
    ("SimpleMovieAPI", "MovieFrame"),
    ("SimpleScrollFrameAPI", "ScrollFrame"),
    ("SimpleSliderAPI", "Slider"),
    ("SimpleStatusBarAPI", "StatusBar"),
    ("SimpleColorSelectAPI", "ColorSelect"),
    ("FrameAPICooldown", "Cooldown"),
    ("FrameAPITooltip", "GameTooltip"),
    ("FrameAPINamePlate", "NamePlateFrame"),
    ("FrameAPIModelSceneFrame", "ModelScene"),
    ("FrameAPIModelSceneFrameActor", "ModelSceneActor"),
    ("FrameAPICinematicModel", "CinematicModel"),
    ("FrameAPIDressUpModel", "DressUpModel"),
    ("FrameAPITabardModel", "TabardModel"),
    ("FrameAPIFogOfWarFrame", "FogOfWarFrame"),
    ("FrameAPIUnitPositionFrame", "UnitPositionFrame"),
    ("FrameAPIArchaeologyDigSiteFrame", "ArchaeologyDigSiteFrame"),
    ("FrameAPIQuestPOI", "QuestPOIFrame"),
    ("FrameAPIScenarioPOI", "ScenarioPOIFrame"),
    ("MinimapFrameAPI", "Minimap"),
    // ScriptObject (non-widget) types
    ("LuaCurveObjectBaseAPI", "CurveObjectBase"),
    ("LuaCurveObjectAPI", "CurveObject"),
    ("LuaColorCurveObjectAPI", "ColorCurveObject"),
    ("LuaDurationObjectAPI", "DurationObject"),
    ("HousingCatalogSearcherAPI", "HousingCatalogSearcher"),
    ("HousingFixturePointFrameAPI", "HousingFixturePointFrame"),
    ("HousingLayoutPinFrameAPI", "HousingLayoutPinFrame"),
    ("UnitHealPredictionCalculatorAPI", "UnitHealPredictionCalculator"),
    ("AbbreviateConfigAPI", "AbbreviateConfig"),
    // Formatter types (no Ketho class yet — stubs create implicit methods)
    ("AbbreviatedNumberFormatterAPI", "AbbreviatedNumberFormatter"),
    ("NumericFormatterAPI", "NumericFormatter"),
    ("NumericRuleFormatterAPI", "NumericRuleFormatter"),
    ("SecondsFormatterAPI", "SecondsFormatter"),
    // Frame types without Ketho class stubs yet
    ("SimpleBrowserAPI", "Browser"),
    ("SimpleMapSceneAPI", "MapScene"),
    ("SimpleModelFFXAPI", "ModelFFX"),
    ("SimpleOffScreenFrameAPI", "OffScreenFrame"),
    ("FrameAPISimpleCheckout", "Checkout"),
    ("PingPinFrameAPI", "PingPinFrame"),
];

/// Base type of the `SCRIPTOBJECT_CLASS_MAP` objects no vendor stub declares: the
/// `UI.xsd` base widget for frame types, `NumericFormatter` for the concrete formatters.
/// Blizzard's ScriptObject docs don't state inheritance, so without this the generated
/// class is parentless and loses every inherited method (`Browser:SetPoint`) and
/// assignability to its base (a `NumericRuleFormatter` passed as `NumericFormatter`).
const SCRIPTOBJECT_CLASS_PARENTS: &[(&str, &str)] = &[
    ("Browser", "Frame"),
    ("Checkout", "Frame"),
    ("OffScreenFrame", "Frame"),
    ("MapScene", "Model"),
    ("ModelFFX", "Model"),
    ("AbbreviatedNumberFormatter", "NumericFormatter"),
    ("NumericRuleFormatter", "NumericFormatter"),
    ("SecondsFormatter", "NumericFormatter"),
];

/// Raw CSV payloads fetched from wago.tools, plus the resolved retail build string.
/// Fetched up front (concurrently with git clones) and passed into `generate_global_stubs`.
pub(in crate::stub_gen) struct GlobalCsvData {
    retail_build: String,
    globalstrings_csv: String,
    globalcolor_csv: String,
}

/// Inferred return type information for a global function.
pub(in crate::stub_gen) struct InferredReturn {
    /// Parameter names from the function signature.
    params: Vec<String>,
    /// Formatted return type strings (one per return position).
    returns: Vec<String>,
    /// The synthesized generics the returns name (`T1`, …), each with the
    /// parameter holding it (`("T1", "mixin")`): emitted as `@generic T1` +
    /// `@param mixin T1`, so calls bind it by their argument.
    generics: Vec<(String, String)>,
    /// The `@secret-unless` exemption the secret returns keep from the calls
    /// they come from (`returned_secret_exemption`).
    secret_unless: Option<crate::secrets::SecretExemption>,
    /// A value it returns comes from a call to a stub function declaring no
    /// return, which a later round may type (`returns_untyped_call`).
    provisional: bool,
}

/// A discovered method/function on a FrameXML utility table or mixin.
#[derive(Debug, Clone)]
pub(in crate::stub_gen) struct UtilMethod {
    /// Method name (e.g. "CreateAnchor", "Init", "Get").
    name: String,
    /// Parameter names from the function signature (excluding `self` for colon methods).
    params: Vec<String>,
    /// Whether this is a colon method (true) or dot function (false).
    is_method: bool,
}

/// A factory closure assignment discovered in FrameXML source.
/// e.g. `AnchorUtil.CreateAnchor = GenerateClosure(CreateAndInitFromMixin, AnchorMixin)`
#[derive(Debug, Clone)]
pub(in crate::stub_gen) struct FactoryClosure {
    /// The field being assigned (e.g. "CreateAnchor").
    field_name: String,
    /// The mixin class name (e.g. "AnchorMixin").
    mixin_name: String,
}

/// A discovered FrameXML utility table or mixin.
#[derive(Debug, Default)]
pub(in crate::stub_gen) struct UtilTableInfo {
    /// Colon methods and dot functions defined on this table.
    methods: Vec<UtilMethod>,
    /// Factory closure assignments (GenerateClosure patterns).
    factory_closures: Vec<FactoryClosure>,
    /// Whether this table has at least one colon method (=> should be emitted as @class).
    is_mixin: bool,
    /// The mixins the first branch builds this table from, when a later branch's
    /// method was left out because they provide it: the generated class declares
    /// them, so the method stays reachable even where no other stub declares them.
    parents: Vec<String>,
}

pub(in crate::stub_gen) struct WidgetMethodInfo {
    file_path: PathBuf,
    line_idx: usize, // line index of the doc link
    api_name: String, // e.g. "GameTooltip_GetItem"
    param_names: Vec<String>,
    /// `(line index, name)` of each vendor `---@param` marked required; empty for an
    /// unannotated method, which gets the wiki's annotations injected instead.
    required_params: Vec<(usize, String)>,
    /// Line index of the `function` line the doc link documents.
    func_idx: usize,
    /// The vendor block's `---@param`s as `(name, type, optional)`, in order.
    params: Vec<(String, String, bool)>,
    /// The vendor block's `---@return` types, in order.
    return_types: Vec<String>,
    /// Whether the vendor block already declares `---@overload`s (hand-written ones,
    /// like `ScriptRegionResizing:SetPoint`'s, which the wiki's forms then don't add to).
    has_overloads: bool,
}

const WIKI_API_URL: &str = "https://warcraft.wiki.gg/api.php";

/// Extract named frame globals from XML files in a wow-ui-source clone.
/// Returns a map of frame_name → frame_type (e.g. "CraftCreateButton" → "Button").
/// Walk every XML file under `ui_source_dir/Interface/AddOns` and pull out
/// `(frame_name, frame_type)` pairs along with `(frame_name, [mixin_names…])`
/// for any frame-like element with `name="..."` set.
///
/// `mixin="..."` and `inherits="..."` may each list multiple entries separated
/// by whitespace or commas (Blizzard typically uses commas for inherits and
/// spaces for mixins, e.g. `inherits="A, B"`, `mixin="FrameMixin EditBoxMixin"`).
///
/// Mixins are resolved transitively through `inherits="..."` chains: a concrete
/// frame inheriting a virtual template picks up the template's mixins. Cycle
/// detection uses a per-resolution visited set. Inheritance is resolved
/// per-directory, so a template defined in branch A won't propagate to a
/// concrete frame in branch B (in practice Blizzard mirrors templates across
/// branches, so this isn't observed).
/// Per-file partial produced by the parallel XML scan: `(frames, direct_mixins,
/// inherits_map)` for one file, merged sequentially in path order afterwards.
pub(in crate::stub_gen) type XmlFramePartial = (
    HashMap<String, String>,
    HashMap<String, Vec<String>>,
    HashMap<String, Vec<String>>,
);

/// Pre-built regexes for the XML scan. Compiled once per directory pass so the
/// per-file loop doesn't pay regex compilation cost.
pub(in crate::stub_gen) struct MixinScanRegexes {
    /// Strips `<!-- ... -->` (multiline) before regex matching so commented-out
    /// frame definitions don't leak into the output.
    comment: regex_lite::Regex,
    /// Matches the opening tag of any element; `accumulate_xml_frames_and_mixins` keeps
    /// the frame-like ones. `[^>]*` happily spans newlines because `.` semantics don't
    /// apply to character classes.
    opener: regex_lite::Regex,
    name: regex_lite::Regex,
    mixin: regex_lite::Regex,
    inherits: regex_lite::Regex,
    virtual_attr: regex_lite::Regex,
}

impl MixinScanRegexes {
    fn new() -> Self {
        Self {
            comment: regex_lite::Regex::new(r"(?s)<!--.*?-->").unwrap(),
            opener: regex_lite::Regex::new(r#"<\s*([A-Za-z][A-Za-z0-9]*)\b([^>]*)>"#).unwrap(),
            name: regex_lite::Regex::new(r#"\bname\s*=\s*"([^"]+)""#).unwrap(),
            mixin: regex_lite::Regex::new(r#"\bmixin\s*=\s*"([^"]+)""#).unwrap(),
            inherits: regex_lite::Regex::new(r#"\binherits\s*=\s*"([^"]+)""#).unwrap(),
            virtual_attr: regex_lite::Regex::new(r#"\bvirtual\s*=\s*"(?i:true)""#).unwrap(),
        }
    }
}

/// Generate ClassicGlobals.lua content in memory.
/// `classic_ui_dirs` is an optional list of wow-ui-source classic clones for constant/enum extraction.
/// `retail_api_doc` / `retail_fxml_consts` are pre-scanned retail data for diffing classic-only items.
/// `all_ui_dirs` includes all branches (classic + retail) for XML frame extraction.
/// Pre-computed classic API diff: which APIs are classic-only and not already covered.
/// "Classic-only" throughout this pipeline means absent from retail, so it covers
/// Forever's additions too.
pub(in crate::stub_gen) struct ClassicApiDiff {
    /// Classic-only API names needing wiki stubs.
    missing: Vec<String>,
    /// Classic-only FrameXML function names (bare stubs, no wiki needed).
    missing_fxml: Vec<String>,
    /// Classic-only widget methods not present in vendor stubs: (widget_type, method_name).
    /// These need new stub entries added to the generated ClassicGlobals file.
    missing_widget_methods: Vec<(String, String)>,
    /// All existing global names in current stubs (for namespace/constant/frame filtering).
    existing_globals: HashSet<String>,
    /// Class names declared in override files — parent-class corrections skip these
    /// since the override intentionally sets the parent.
    override_classes: HashSet<String>,
}

/// Per-branch API name sets from BlizzardInterfaceResources, plus derived data.
pub(in crate::stub_gen) struct BranchResourceData {
    /// Classic-only API diff for wiki stub generation.
    classic_diff: ClassicApiDiff,
    /// All retail global API + FrameXML names (for GlobalVariables.lua universe).
    retail_all_names: HashSet<String>,
    /// Retail GlobalAPI.lua names only (no FrameXML).
    retail_api_names: HashSet<String>,
    /// Flavor map derived from branch presence diffs.
    flavor_map: HashMap<String, u8>,
    /// `branch/file` of each resource list that came back empty (a failed fetch): a
    /// missing list silently rewrites every flavor mask or drops the classic-only widget
    /// methods, so the regen aborts.
    empty_resources: Vec<String>,
}

/// The commit each of `RESOURCE_BRANCHES` pointed to when the run started, as
/// `(branch, commit)`. Every resource file is fetched at its branch's commit, so the
/// files a run reads agree with each other and with the commits provenance records.
pub(in crate::stub_gen) struct ResourceCommits(Vec<(String, String)>);

/// Parse all *Documentation.lua files in Blizzard_APIDocumentationGenerated.
/// Returns (constants: name → (type, value), enums: enum_name → [(field_name, value)]).
/// Per-file partial produced by the parallel API-doc scan: `(constants, enums)`
/// for one file, folded into the shared maps in path order afterwards.
pub(in crate::stub_gen) type ApiDocPartial = (
    HashMap<String, (String, String)>,
    HashMap<String, Vec<(String, i64)>>,
);

/// Per-file partial produced by the parallel Interface/ Lua scan:
/// `(constants, global_funcs)` for one file, folded in path order afterwards.
pub(in crate::stub_gen) type InterfaceLuaPartial = (HashMap<String, (String, String)>, HashSet<String>);

