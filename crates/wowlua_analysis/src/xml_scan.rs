use crate::collections::{HashMap, HashSet};
use std::path::Path;

use crate::annotations::{
    AnnotationType, ClassDecl, ExternalGlobal, ExternalGlobalKind, FieldValueKind, OnLoadScripts, Visibility,
};
use crate::ast::{AstNode, Identifier};
use crate::syntax::syntax_kind::SyntaxKind;

/// Result of scanning a single XML file.
pub struct XmlScanResult {
    pub classes: Vec<ClassDecl>,
    pub globals: Vec<ExternalGlobal>,
    /// Slim ClassDecl entries that augment existing mixin classes with parentKey
    /// fields declared on frames that use those mixins. These should be merged
    /// via the defclass overlay mechanism so they add to (not replace) the
    /// mixin's own Lua-declared fields.
    pub mixin_augments: Vec<ClassDecl>,
    /// Global names that XML binds: mixin table names from `mixin=`/`secureMixin=`
    /// attributes and handler function names from `<On* function="...">` attributes.
    /// These should be auto-allowed so their Lua-side declarations don't trip
    /// `create-global` and reads don't trip `undefined-global`.
    pub xml_bound_names: HashSet<String>,
    /// What the file's script handlers and key bindings call.
    pub calls: XmlCalls,
    /// Names of the `classes` declared `virtual="true"` (templates, not globals).
    pub templates: HashSet<String>,
}

/// The functions XML calls, which no Lua file may mention: named by a script
/// handler's `function=`/`method=` or a `type="global"` KeyValue, or used in the
/// script written inside a handler or a `<Binding>`. `unused-function` counts them
/// as references.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XmlCalls {
    /// Global functions.
    globals: HashSet<String>,
    /// Functions reached through a table (`method="OnLoad"`, `Addon.Toggle()`,
    /// `self:GetParent():Toggle()`), by their own name: which table a frame, a
    /// script's local or another name for an addon's namespace is isn't known.
    members: HashSet<String>,
}

impl XmlCalls {
    pub fn extend(&mut self, other: XmlCalls) {
        self.globals.extend(other.globals);
        self.members.extend(other.members);
    }

    /// Whether XML uses the global function `name`.
    pub fn calls_global(&self, name: &str) -> bool {
        self.globals.contains(name)
    }

    /// Whether XML uses a table's function `name`.
    pub fn calls_member(&self, name: &str) -> bool {
        self.members.contains(name)
    }

    /// Record a use of the function at `path`.
    fn record_path(&mut self, mut path: Vec<String>) {
        let Some(name) = path.pop() else { return };
        if path.is_empty() || path == ["_G"] {
            self.globals.insert(name);
        } else {
            self.members.insert(name);
        }
    }

    /// Record what the script `text` of a handler or binding uses.
    fn record_script(&mut self, text: &str) {
        let tree = crate::syntax::parser::parse(text);
        for node in crate::syntax::SyntaxNode::new_root(&tree).descendants() {
            match node.kind() {
                SyntaxKind::MethodCall => {
                    self.members.extend(node.children_with_tokens().filter_map(|c| match c {
                        crate::syntax::NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => Some(t.text().to_string()),
                        _ => None,
                    }).last());
                }
                SyntaxKind::NameRef | SyntaxKind::DotAccess | SyntaxKind::BracketAccess => {
                    let mut names = Identifier::cast(node).map(|i| i.names()).unwrap_or_default();
                    // The member of a call's result, whose own names aren't listed.
                    if names.len() == 1 && node.kind() != SyntaxKind::NameRef {
                        self.members.extend(names.pop());
                    } else {
                        self.record_path(names);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Whether an element holds a script: a frame's `<On*>`, `<PreClick>` or
/// `<PostClick>` handler, or a key binding.
fn is_script_element(tag_name: &str) -> bool {
    tag_name.starts_with("On") || matches!(tag_name, "PreClick" | "PostClick" | "Binding")
}

/// Mutable scanning context threaded through parsing helpers.
struct ScanContext {
    stack: Vec<StackEntry>,
    classes: Vec<ClassDecl>,
    globals: Vec<ExternalGlobal>,
    mixin_augments: Vec<ClassDecl>,
    intrinsics: HashMap<String, String>,
    xml_bound_names: HashSet<String>,
    calls: XmlCalls,
    templates: HashSet<String>,
}

/// Map an XML element name to the corresponding WoW Lua frame type.
/// Returns `None` for elements that are not frame-like (containers, etc.).
///
/// Covers every frame, region, and animation element in Blizzard's `UI.xsd`. An
/// element with a stub class of its own maps to that class; collapsing it to a base
/// type would lose its methods (`PlayerModel:SetUnit`, `Alpha:SetFromAlpha`) and
/// cause false `undefined-field`. The rest map to their schema base type.
pub fn xml_element_to_frame_type(element: &str) -> Option<&'static str> {
    match element {
        "Frame" | "POIFrame" | "AuraContainer" | "TaxiRouteFrame" | "TestFrame" => Some("Frame"),
        "WorldFrame" => Some("WorldFrame"),
        "Checkout" => Some("Checkout"),
        "OffScreenFrame" => Some("OffScreenFrame"),
        "FogOfWarFrame" => Some("FogOfWarFrame"),
        "ArchaeologyDigSiteFrame" => Some("ArchaeologyDigSiteFrame"),
        "QuestPOIFrame" => Some("QuestPOIFrame"),
        "ScenarioPOIFrame" => Some("ScenarioPOIFrame"),
        "UnitPositionFrame" => Some("UnitPositionFrame"),
        "Button" | "AuraButton" => Some("Button"),
        "CheckButton" => Some("CheckButton"),
        "EditBox" => Some("EditBox"),
        "ScrollFrame" => Some("ScrollFrame"),
        "StatusBar" => Some("StatusBar"),
        "Slider" => Some("Slider"),
        "Cooldown" => Some("Cooldown"),
        "GameTooltip" => Some("GameTooltip"),
        "MessageFrame" => Some("MessageFrame"),
        "ScrollingMessageFrame" => Some("ScrollingMessageFrame"),
        "Minimap" => Some("Minimap"),
        "ColorSelect" => Some("ColorSelect"),
        "SimpleHTML" => Some("SimpleHTML"),
        "Browser" => Some("Browser"),
        "MovieFrame" => Some("MovieFrame"),
        "Model" | "UiCamera" => Some("Model"),
        "ModelFFX" => Some("ModelFFX"),
        "MapScene" => Some("MapScene"),
        "PlayerModel" => Some("PlayerModel"),
        "DressUpModel" => Some("DressUpModel"),
        "CinematicModel" => Some("CinematicModel"),
        "TabardModel" => Some("TabardModel"),
        "ModelScene" => Some("ModelScene"),
        "Texture" | "NormalTexture" | "PushedTexture" | "DisabledTexture" | "HighlightTexture"
        | "CheckedTexture" | "DisabledCheckedTexture" | "BarTexture" | "ThumbTexture"
        | "SwipeTexture" | "EdgeTexture" | "BlingTexture" | "ColorWheelTexture"
        | "ColorWheelThumbTexture" | "ColorValueTexture" | "ColorValueThumbTexture"
        | "ColorAlphaTexture" | "ColorAlphaThumbTexture" => Some("Texture"),
        "MaskTexture" => Some("MaskTexture"),
        "Line" => Some("Line"),
        "FontString" | "ButtonText" | "FontStringHeader1" | "FontStringHeader2"
        | "FontStringHeader3" => Some("FontString"),
        "AnimationGroup" => Some("AnimationGroup"),
        "Animation" => Some("Animation"),
        "Alpha" => Some("Alpha"),
        "Scale" => Some("Scale"),
        "LineScale" => Some("LineScale"),
        "Translation" => Some("Translation"),
        "LineTranslation" => Some("LineTranslation"),
        "Rotation" => Some("Rotation"),
        "Path" => Some("Path"),
        "TextureCoordTranslation" => Some("TextureCoordTranslation"),
        "FlipBook" => Some("FlipBook"),
        "VertexColor" => Some("VertexColor"),
        "DropdownButton" => Some("DropdownButton"),
        // Modern Blizzard intrinsic widget element types (defined `intrinsic="true"`
        // in SharedXML and friends). Addons use these as element tags even though the
        // intrinsic isn't declared in the addon's own XML, so they must be recognized
        // as frame elements — otherwise their `mixin=` names leak `create-global` and
        // no template `@class` is generated. Each has its own stub class carrying the
        // intrinsic-specific methods (e.g. ItemButton:GetItemID).
        "ItemButton" => Some("ItemButton"),
        "EventFrame" => Some("EventFrame"),
        "EventButton" => Some("EventButton"),
        "EventEditBox" => Some("EventEditBox"),
        "EventScrollFrame" => Some("EventScrollFrame"),
        "UIThemeContainerFrame" => Some("UIThemeContainerFrame"),
        "ContainedAlertFrame" => Some("ContainedAlertFrame"),
        "DropDownToggleButton" => Some("DropDownToggleButton"),
        "FontFamily" => Some("Font"),
        _ => None,
    }
}

/// Validate a frame name as a valid Lua global identifier.
pub fn is_valid_global_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let first = name.chars().next().unwrap();
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Resolve `$parent` / `$Parent` in a name attribute by replacing it with
/// the nearest named ancestor's resolved name.
fn resolve_parent_name(raw_name: &str, stack: &[StackEntry]) -> Option<String> {
    // Case-insensitive check for $parent
    let lower = raw_name.to_ascii_lowercase();
    if !lower.contains("$parent") {
        return Some(raw_name.to_string());
    }

    // Walk stack from top to find nearest non-virtual frame ancestor with a name
    for entry in stack.iter().rev() {
        if entry.is_frame {
            // Virtual templates don't provide concrete names for $parent
            if entry.is_virtual {
                return None;
            }
            if let Some(ref parent_name) = entry.resolved_name {
                // Replace all case-insensitive occurrences of $parent
                let mut result = String::with_capacity(raw_name.len());
                let mut remaining = raw_name;
                while let Some(pos) = remaining
                    .as_bytes()
                    .iter()
                    .position(|&b| b == b'$')
                {
                    result.push_str(&remaining[..pos]);
                    let after_dollar = &remaining[pos + 1..];
                    if after_dollar.len() >= 6
                        && after_dollar[..6].eq_ignore_ascii_case("parent")
                    {
                        result.push_str(parent_name);
                        remaining = &after_dollar[6..];
                    } else {
                        result.push('$');
                        remaining = after_dollar;
                    }
                }
                result.push_str(remaining);
                return Some(result);
            }
        }
    }

    // No named parent found (e.g. inside virtual template) — cannot resolve
    None
}

/// Context for a frame-like element being parsed.
struct FrameContext {
    /// Resolved name (after `$parent` substitution), if any.
    name: Option<String>,
    /// The WoW Lua type for this element (e.g. "Frame", "Button", "Texture").
    frame_type: String,
    /// Whether this is a virtual template.
    is_virtual: bool,
    /// Parent classes from `inherits` attribute (comma/space-separated).
    inherits: Vec<String>,
    /// Mixin classes from `mixin` and `secureMixin` attributes.
    mixins: Vec<String>,
    /// Fields discovered from child elements with `parentKey` and `KeyValue`.
    fields: Vec<(String, AnnotationType, Visibility)>,
    /// Field source locations (field_name → byte range in XML).
    field_ranges: HashMap<String, (u32, u32)>,
    /// Byte offset of the opening tag in the XML file.
    def_start: u32,
    /// Byte offset of the end of the element.
    def_end: u32,
    /// KeyValue fields with `type="global"` that need FieldRef resolution.
    global_key_values: Vec<(String, Vec<String>, u32)>,
    /// The `parentKey` attribute value, if this frame was registered as a field
    /// on its parent. Used to enrich the parent's field type with nested fields
    /// when the frame is finalized without a name.
    parent_key: Option<String>,
    /// The `parentArray` attribute value: likewise, for the array's elements.
    parent_array: Option<String>,
    /// What the frame's `<OnLoad>` handler adds to it.
    onload: OnLoadScripts,
}

/// Stack entry for tracking nesting during XML parsing.
struct StackEntry {
    /// Whether this is a frame-like element (vs. transparent container).
    is_frame: bool,
    /// Whether this frame is a virtual template (affects `$parent` resolution).
    is_virtual: bool,
    /// Resolved name of this element (for `$parent` resolution in children).
    resolved_name: Option<String>,
    /// Frame context (only present for frame-like elements).
    frame: Option<FrameContext>,
    /// An `<OnLoad>` handler element, whose text is the handler's script.
    onload: bool,
    /// An element whose text is a script ([`is_script_element`]).
    script: bool,
}

/// A reader over an XML file's text. A bare `&` is text: reading it as an error
/// would end the scan of the file there.
fn xml_reader(text: &str) -> quick_xml::Reader<&[u8]> {
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().allow_dangling_amp = true;
    reader
}

/// Extract an attribute value from a quick-xml `BytesStart` event.
fn get_attr(e: &quick_xml::events::BytesStart<'_>, name: &[u8]) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        if a.key.as_ref() == name {
            String::from_utf8(a.value.to_vec()).ok()
        } else {
            None
        }
    })
}

/// Parse a comma/space-separated attribute list into individual items.
fn parse_attr_list(value: &str) -> Vec<String> {
    value
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// The files an XML file makes the client load: the `file` of each
/// `<Script file="…"/>` and `<Include file="…"/>`, in document order and as
/// written (relative to the XML file's directory, possibly with `\`
/// separators). Commented-out elements don't count, as in the client.
pub fn xml_loaded_files(text: &str) -> Vec<String> {
    use quick_xml::events::Event;
    let mut reader = xml_reader(text);
    let mut files = Vec::new();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e) | Event::Empty(ref e))
                if matches!(e.local_name().as_ref(), b"Script" | b"Include") =>
            {
                if let Some(file) = get_attr(e, b"file").filter(|f| !f.trim().is_empty()) {
                    files.push(file.trim().to_string());
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    files
}

/// Scan an XML file for frame/template declarations. `None` when it can't be read
/// (see [`crate::syntax::read_source_file`]).
pub fn scan_xml_file(path: &Path) -> Option<XmlScanResult> {
    let text = crate::syntax::read_source_file(path).ok()?;
    Some(scan_xml_content(&text, path))
}

/// Scan XML content for frame/template declarations.
pub fn scan_xml_content(text: &str, path: &Path) -> XmlScanResult {
    use quick_xml::events::Event;

    let mut reader = xml_reader(text);
    let mut ctx = ScanContext {
        stack: Vec::new(),
        classes: Vec::new(),
        globals: Vec::new(),
        mixin_augments: Vec::new(),
        intrinsics: HashMap::default(),
        xml_bound_names: HashSet::default(),
        calls: XmlCalls::default(),
        templates: HashSet::default(),
    };
    let mut script_depth: usize = 0;
    // The text since the last markup. The reader splits it at each entity
    // (`a &lt; b`), and a handler script has to be read whole.
    let mut script_text = String::new();

    let mut buf = Vec::new();
    loop {
        buf.clear();
        let event = reader.read_event_into(&mut buf);
        // A `<Script>` body is an opaque embedded Lua chunk, not frame
        // structure: there `self` is a method receiver, not the frame, so a
        // `Mixin(self, X)` inside one must not be attributed to the enclosing
        // frame. Skip it exactly like the Start/Empty/End arms do. Inline
        // `<OnLoad>…</OnLoad>` handler bodies are *not* `<Script>` elements
        // (script_depth stays 0), so they are still scanned.
        match event {
            Ok(Event::Text(ref e)) => {
                if script_depth == 0 {
                    script_text.push_str(&String::from_utf8_lossy(e));
                }
                continue;
            }
            Ok(Event::GeneralRef(ref e)) => {
                if script_depth == 0 {
                    push_entity(&mut script_text, e);
                }
                continue;
            }
            _ => {}
        }
        if !script_text.is_empty() {
            scan_handler_text(&script_text, &mut ctx);
            script_text.clear();
        }
        match event {
            Ok(Event::Start(ref e)) => {
                let tag_name =
                    String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if script_depth > 0 {
                    if tag_name == "Script" {
                        script_depth += 1;
                    }
                    continue;
                }
                if tag_name == "Script" {
                    script_depth = 1;
                    continue;
                }
                let tag_start = reader.buffer_position() as u32;
                process_open_tag(e, &tag_name, tag_start, false, path, &mut ctx);
            }
            Ok(Event::Empty(ref e)) => {
                let tag_name =
                    String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if script_depth > 0 {
                    continue;
                }
                if tag_name == "Script" {
                    // Self-closing <Script /> — no content to skip
                    continue;
                }
                let tag_start = reader.buffer_position() as u32;
                process_open_tag(e, &tag_name, tag_start, true, path, &mut ctx);
            }
            Ok(Event::End(ref e)) => {
                let tag_name =
                    String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if script_depth > 0 {
                    if tag_name == "Script" {
                        script_depth -= 1;
                    }
                    continue;
                }
                let end_pos = reader.buffer_position() as u32;
                if let Some(entry) = ctx.stack.pop()
                    && entry.is_frame
                    && let Some(mut frame_ctx) = entry.frame
                {
                    frame_ctx.def_end = end_pos;
                    // For unnamed frames with nested parentKey fields: enrich the
                    // parent's field type so nested fields are accessible through
                    // the parent's field (e.g. self.Header.CloseBtn).
                    //
                    // Named frames don't need this: they create their own ClassDecl
                    // via finalize_frame, and the nested fields are registered as
                    // fields on that class. The parent's field type already points
                    // to the named class, so field lookup finds them naturally.
                    if frame_ctx.name.is_none() {
                        enrich_parent_field_with_nested(
                            &mut ctx.stack,
                            &frame_ctx,
                        );
                    }
                    finalize_frame(frame_ctx, path, &mut ctx);
                }
            }
            Ok(Event::CData(ref e)) => {
                if script_depth > 0 {
                    continue;
                }
                scan_handler_text(&String::from_utf8_lossy(e), &mut ctx);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                log::warn!("XML parse error in {}: {}", path.display(), e);
                break;
            }
            _ => {}
        }
    }

    XmlScanResult {
        classes: ctx.classes,
        globals: ctx.globals,
        mixin_augments: ctx.mixin_augments,
        xml_bound_names: ctx.xml_bound_names,
        calls: ctx.calls,
        templates: ctx.templates,
    }
}

/// Append the text an entity (`&lt;`, `&#10;`) stands for, or the entity as
/// written when XML doesn't define it.
fn push_entity(out: &mut String, entity: &quick_xml::events::BytesRef<'_>) {
    if let Ok(Some(ch)) = entity.resolve_char_ref() {
        out.push(ch);
        return;
    }
    let name = String::from_utf8_lossy(entity);
    match quick_xml::escape::resolve_xml_entity(&name) {
        Some(text) => out.push_str(text),
        None => {
            out.push('&');
            out.push_str(&name);
            out.push(';');
        }
    }
}

/// Record what a run of text says about the frame it is in, as the body of one
/// of its inline handlers.
fn scan_handler_text(text: &str, ctx: &mut ScanContext) {
    if text.contains("Mixin") {
        record_inline_mixins(&mut ctx.stack, &mut ctx.xml_bound_names, text);
    }
    if ctx.stack.last().is_some_and(|entry| entry.onload) && text.contains("self") {
        record_onload_script(&mut ctx.stack, text);
    }
    if ctx.stack.last().is_some_and(|entry| entry.script) && !text.trim().is_empty() {
        ctx.calls.record_script(text);
    }
}

/// Process an opening or self-closing XML tag.
fn process_open_tag(
    e: &quick_xml::events::BytesStart<'_>,
    tag_name: &str,
    tag_start: u32,
    is_empty: bool,
    path: &Path,
    ctx: &mut ScanContext,
) {
    // Handle KeyValue elements (always self-closing in practice, but handle both)
    if tag_name == "KeyValue" {
        if get_attr(e, b"type").as_deref() == Some("global")
            && let Some(value) = get_attr(e, b"value")
        {
            ctx.calls.record_path(value.split('.').map(String::from).collect());
        }
        handle_key_value(e, &mut ctx.stack, tag_start);
        return;
    }

    if is_script_element(tag_name) {
        ctx.calls.globals.extend(get_attr(e, b"function"));
        ctx.calls.members.extend(get_attr(e, b"method"));
    }

    if tag_name == "OnLoad"
        && let Some(method) = get_attr(e, b"method")
        && is_valid_global_name(&method)
        && let Some(frame) = nearest_frame(&mut ctx.stack, 0)
        && !frame.onload.methods.contains(&method)
    {
        frame.onload.methods.push(method);
    }

    // Extract handler function names from <On* function="..."> script handler elements
    if tag_name.starts_with("On")
        && let Some(handler) = get_attr(e, b"function")
        && is_valid_global_name(&handler)
    {
        if tag_name == "OnLoad"
            && let Some(frame) = nearest_frame(&mut ctx.stack, 0)
            && !frame.onload.functions.contains(&handler)
        {
            frame.onload.functions.push(handler.clone());
        }
        ctx.xml_bound_names.insert(handler);
    }

    // Determine if this is a frame-like element
    let is_intrinsic_usage = ctx.intrinsics.contains_key(tag_name);
    let frame_type = xml_element_to_frame_type(tag_name)
        .map(String::from)
        .or_else(|| ctx.intrinsics.get(tag_name).cloned());

    if let Some(frame_type) = frame_type {
        // For intrinsic usages, the parent class is the intrinsic name itself
        // (e.g. <ItemButton name="Foo"> → parents: ["ItemButton"], not ["Button"])
        let effective_type = if is_intrinsic_usage { tag_name } else { &frame_type };
        handle_frame_element(e, effective_type, tag_start, &mut ctx.stack, &mut ctx.intrinsics, &mut ctx.xml_bound_names);
        if is_empty {
            // Self-closing: immediately finalize
            if let Some(entry) = ctx.stack.pop()
                && let Some(mut frame_ctx) = entry.frame
            {
                frame_ctx.def_end = tag_start;
                finalize_frame(frame_ctx, path, ctx);
            }
        }
    } else {
        // Transparent container or unknown element
        if !is_empty {
            ctx.stack.push(StackEntry {
                is_frame: false,
                is_virtual: false,
                resolved_name: None,
                frame: None,
                onload: tag_name == "OnLoad",
                script: is_script_element(tag_name),
            });
        }
    }
}

/// Handle a frame-like XML element (Start or Empty event).
fn handle_frame_element(
    e: &quick_xml::events::BytesStart<'_>,
    frame_type: &str,
    tag_start: u32,
    stack: &mut Vec<StackEntry>,
    intrinsics: &mut HashMap<String, String>,
    xml_bound_names: &mut HashSet<String>,
) {
    let raw_name = get_attr(e, b"name");
    let is_virtual = get_attr(e, b"virtual")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let is_intrinsic = get_attr(e, b"intrinsic")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let parent_key_attr = get_attr(e, b"parentKey");
    let parent_array_attr = get_attr(e, b"parentArray");

    // Collect inherits
    let inherits = get_attr(e, b"inherits")
        .map(|v| parse_attr_list(&v))
        .unwrap_or_default();

    // Collect mixins from both mixin and secureMixin
    let mut mixins = get_attr(e, b"mixin")
        .map(|v| parse_attr_list(&v))
        .unwrap_or_default();
    if let Some(sm) = get_attr(e, b"secureMixin") {
        for m in parse_attr_list(&sm) {
            if !mixins.contains(&m) {
                mixins.push(m);
            }
        }
    }

    // Register mixin names as XML-bound globals (filter through the same
    // identifier validation as handler names so malformed/glob-bearing
    // attribute values can't leak into the allowed-globals set).
    for m in &mixins {
        if is_valid_global_name(m) {
            xml_bound_names.insert(m.clone());
        }
    }

    // Resolve $parent in name
    let resolved_name = raw_name.as_ref().and_then(|n| resolve_parent_name(n, stack));

    // Register as a field on the nearest frame ancestor. Only an explicit
    // `parentKey` sets a key: the game gives special children such as
    // `<NormalTexture>` no implicit one (they're reached via `GetNormalTexture()`).
    if let Some(ref pk) = parent_key_attr {
        register_parent_key_field(stack, pk, frame_type, &inherits, &mixins, tag_start);
    }
    if let Some(ref pa) = parent_array_attr {
        register_parent_array_field(stack, pa, frame_type, &inherits, &mixins, tag_start);
    }

    // If this has parentArray from an inherited template, check inherits
    // (parentArray on the element itself is handled above; inherited parentArray
    // would come from the template's class definition, resolved during prescan)

    // Register intrinsic
    if is_intrinsic
        && let Some(ref name) = resolved_name
    {
        intrinsics.insert(name.clone(), frame_type.to_string());
    }

    let frame_ctx = FrameContext {
        name: resolved_name.clone(),
        frame_type: frame_type.to_string(),
        is_virtual,
        inherits,
        mixins,
        fields: Vec::new(),
        field_ranges: HashMap::default(),
        def_start: tag_start,
        def_end: tag_start,
        global_key_values: Vec::new(),
        parent_key: parent_key_attr,
        parent_array: parent_array_attr,
        onload: OnLoadScripts::default(),
    };

    stack.push(StackEntry {
        is_frame: true,
        is_virtual,
        resolved_name: resolved_name.clone(),
        frame: Some(frame_ctx),
        onload: false,
        script: false,
    });
}

/// Handle a `<KeyValue>` element.
fn handle_key_value(
    e: &quick_xml::events::BytesStart<'_>,
    stack: &mut [StackEntry],
    tag_start: u32,
) {
    let Some(key) = get_attr(e, b"key") else {
        return;
    };
    let value = get_attr(e, b"value").unwrap_or_default();
    // UI.xsd defaults `type` to "string".
    let kv_type = get_attr(e, b"type").unwrap_or_else(|| "string".to_string());

    // Find nearest frame ancestor
    let Some(frame_ctx) = stack
        .iter_mut()
        .rev()
        .find_map(|entry| entry.frame.as_mut())
    else {
        return;
    };

    match kv_type.as_str() {
        "string" => {
            frame_ctx.fields.push((
                key.clone(),
                AnnotationType::Simple("string".to_string()),
                Visibility::Public,
            ));
            frame_ctx.field_ranges.insert(key, (tag_start, tag_start));
        }
        "number" | "int" => {
            frame_ctx.fields.push((
                key.clone(),
                AnnotationType::Simple("number".to_string()),
                Visibility::Public,
            ));
            frame_ctx.field_ranges.insert(key, (tag_start, tag_start));
        }
        "boolean" => {
            frame_ctx.fields.push((
                key.clone(),
                AnnotationType::Simple("boolean".to_string()),
                Visibility::Public,
            ));
            frame_ctx.field_ranges.insert(key, (tag_start, tag_start));
        }
        "global" => {
            if !value.is_empty() {
                let parts: Vec<String> =
                    value.split('.').map(String::from).collect();
                frame_ctx
                    .global_key_values
                    .push((key, parts, tag_start));
            }
        }
        "nil" => {
            // Skip — nil fields are not useful for type inference
        }
        _ => {
            // Unknown type — skip
        }
    }
}

/// Leaf region element types where `inherits` names a styling object (Font, Texture) rather than
/// a sub-template. The base region type must be kept even when `inherits` is present.
fn is_leaf_region_type(frame_type: &str) -> bool {
    matches!(frame_type, "FontString" | "Texture" | "MaskTexture" | "Line")
}

/// Build the annotation type for a child element, incorporating inherits/mixins.
///
/// The base element type (e.g. `Button`) is always kept as an intersection
/// member, ahead of the inherited templates and behind the child's own mixins,
/// which lead as a class's parents do ([`rank_own_mixins_first`]). When an
/// `inherits` template resolves it already lists the base as a parent, so the
/// member is redundant and intersection simplification drops it (e.g. `Button &
/// Tpl` displays as `Tpl`); when the template is unavailable (a retail-only
/// template referenced by a Classic frame in the generated stubs, or a missing
/// template dependency in a user workspace) the field still resolves to the base
/// widget instead of an unresolved type.  For leaf region elements (FontString,
/// Texture, etc.) `inherits` names a styling object, not a sub-template, so the
/// base is likewise kept.
///
/// Examples:
/// - `<Frame parentKey="P" />` → `Frame`
/// - `<Button parentKey="P" inherits="Tpl" />` → `Button & Tpl`
/// - `<Button parentKey="P" inherits="TplA, TplB" mixin="MixA, MixB" />` → `MixB & MixA & Button & TplA & TplB`
/// - `<Button parentKey="P" mixin="Mix" />` → `Mix & Button`
/// - `<FontString parentKey="P" inherits="GameFont" />` → `FontString & GameFont`
fn child_element_type(
    frame_type: &str,
    inherits: &[String],
    mixins: &[String],
) -> AnnotationType {
    if inherits.is_empty() && mixins.is_empty() {
        return AnnotationType::Simple(frame_type.to_string());
    }
    // For leaf region elements (FontString, Texture, etc.), `inherits` names a
    // styling object (e.g. a Font), not a sub-template — always keep the base
    // region type and add inherits as extra intersection members.  For container
    // frames, templates already inherit from the base element type, so we omit
    // frame_type.
    let is_leaf = is_leaf_region_type(frame_type);
    let mut members: Vec<AnnotationType> = if inherits.is_empty() || is_leaf {
        let mut v = vec![AnnotationType::Simple(frame_type.to_string())];
        if is_leaf {
            for name in inherits {
                v.push(AnnotationType::Simple(name.clone()));
            }
        }
        v
    } else {
        // Keep the base element type as the first member so the field still
        // resolves to a widget when a template is unavailable (e.g. a retail-only
        // template referenced by a Classic frame in the generated stubs, or a
        // missing template dependency in a user workspace). When the template
        // does resolve it already inherits the base, so the extra member is
        // redundant, never contradictory.
        let mut v = vec![AnnotationType::Simple(frame_type.to_string())];
        v.extend(inherits.iter().map(|n| AnnotationType::Simple(n.clone())));
        v
    };
    for name in mixins {
        let t = AnnotationType::Simple(name.clone());
        if !members.contains(&t) {
            members.push(t);
        }
    }
    if members.len() == 1 {
        members.into_iter().next().unwrap()
    } else {
        AnnotationType::Intersection(rank_own_mixins_first(
            members,
            |member| matches!(member, AnnotationType::Simple(name) if mixins.contains(name)),
        ))
    }
}

/// An XML element's class parents, `[element type, inherited templates…, own
/// mixins…]`, ranked for the engine, which takes a member from the first parent
/// that has it: the element's own mixins (`is_own_mixin`) first, the last one
/// applied first, then the rest as listed. The game applies an element's
/// intrinsic and the templates it inherits before its own mixins, and
/// `mixin="Base, Derived"` copies `Derived` over `Base` (`secureMixin` after
/// `mixin`, a `Mixin(self, …)` in its `<OnLoad>` after both), so a template's
/// mixin overrides a method its intrinsic's mixin or an inherited template's also
/// defines (`ContainerFrameItemButtonMixin:IsExtended` over `ItemButtonMixin`'s).
///
/// The element type stays ahead of the inherited templates. The engine walks each
/// parent's ancestors depth first, so a `<Frame>` template ranked ahead of a
/// `<Button>`'s own type would give the button `Frame`'s `SetScript`, which the
/// stubs declare per widget type with that type's handlers. For the same reason a
/// workspace mixin, which takes the element type of each frame applying it as a
/// parent (`build_mixin_augment`), leads the engine to that element before the
/// frame's next own mixin: of several, only the last applied wins a method the
/// intrinsic's mixin or the widget also defines.
pub fn rank_own_mixins_first<T>(parents: Vec<T>, is_own_mixin: impl Fn(&T) -> bool) -> Vec<T> {
    let (mut ranked, rest): (Vec<T>, Vec<T>) = parents.into_iter().partition(|p| is_own_mixin(p));
    ranked.reverse();
    ranked.extend(rest);
    ranked
}

/// Register a `parentKey` field on the nearest frame ancestor in the stack.
fn register_parent_key_field(
    stack: &mut [StackEntry],
    parent_key: &str,
    child_type: &str,
    inherits: &[String],
    mixins: &[String],
    tag_start: u32,
) {
    // Handle dotted parentKey paths (e.g. "IconHitBox.IconBorder")
    if parent_key.contains('.') {
        // For dotted paths, we'd need to resolve the intermediate field's type.
        // Since we don't have full type resolution during scanning, we skip
        // dotted parentKey paths — the intermediate field may come from an
        // inherited template that's resolved later.
        // TODO: resolve dotted parentKey paths when intermediate type is known
        return;
    }

    let Some(frame_ctx) = stack
        .iter_mut()
        .rev()
        .find_map(|entry| entry.frame.as_mut())
    else {
        return;
    };

    // Don't duplicate fields
    if frame_ctx.fields.iter().any(|(n, _, _)| n == parent_key) {
        return;
    }

    frame_ctx.fields.push((
        parent_key.to_string(),
        child_element_type(child_type, inherits, mixins),
        Visibility::Public,
    ));
    frame_ctx
        .field_ranges
        .insert(parent_key.to_string(), (tag_start, tag_start));
}

/// Register a `parentArray` field on the nearest frame ancestor in the stack.
fn register_parent_array_field(
    stack: &mut [StackEntry],
    parent_array: &str,
    child_type: &str,
    inherits: &[String],
    mixins: &[String],
    tag_start: u32,
) {
    let Some(frame_ctx) = stack
        .iter_mut()
        .rev()
        .find_map(|entry| entry.frame.as_mut())
    else {
        return;
    };

    // Don't duplicate array fields
    if frame_ctx.fields.iter().any(|(n, _, _)| n == parent_array) {
        return;
    }

    frame_ctx.fields.push((
        parent_array.to_string(),
        AnnotationType::Array(Box::new(child_element_type(
            child_type, inherits, mixins,
        ))),
        Visibility::Public,
    ));
    frame_ctx
        .field_ranges
        .insert(parent_array.to_string(), (tag_start, tag_start));
}

/// When an unnamed `parentKey` frame is finalized and has nested `parentKey`
/// fields from its children, enrich the corresponding field on the parent frame
/// so those nested fields are accessible via chained field access.
///
/// For example, given:
/// ```xml
/// <Frame name="MyPanel" mixin="MyPanelMixin">
///   <Frame parentKey="Header" inherits="BackdropTemplate">
///     <Button parentKey="CloseBtn" />
///   </Frame>
/// </Frame>
/// ```
/// The `Header` field on `MyPanel` starts as `BackdropTemplate`. After this
/// function, it becomes `BackdropTemplate & {CloseBtn: Button}`, making
/// `self.Header.CloseBtn` accessible without manual `@class` annotations.
fn enrich_parent_field_with_nested(
    stack: &mut [StackEntry],
    child_ctx: &FrameContext,
) {
    // The child's own members: its parentKey children and KeyValues — a
    // `type="global"` one as `any`, since a global's type isn't known here.
    let mut table_fields: Vec<(String, AnnotationType)> = child_ctx.fields.iter()
        .map(|(name, ty, _)| (name.clone(), ty.clone()))
        .collect();
    for (key, _, _) in &child_ctx.global_key_values {
        if !table_fields.iter().any(|(n, _)| n == key) {
            table_fields.push((key.clone(), AnnotationType::Simple("any".to_string())));
        }
    }
    if table_fields.is_empty() {
        return;
    }

    // Find the nearest frame ancestor (the parent).
    let Some(parent_frame) = stack.iter_mut().rev()
        .find_map(|entry| entry.frame.as_mut())
    else {
        return;
    };

    if let Some(parent_key) = &child_ctx.parent_key
        && let Some(field) = parent_frame.fields.iter_mut().find(|(name, _, _)| name == parent_key)
    {
        // Enrich: original_type & {nested fields...}
        field.1 = intersect_with(&field.1, AnnotationType::TableLiteral(table_fields.clone()));
    }
    // Each element of a `parentArray` has its own KeyValues; the elements' type
    // carries every element's.
    if let Some(parent_array) = &child_ctx.parent_array
        && let Some(field) = parent_frame.fields.iter_mut().find(|(name, _, _)| name == parent_array)
        && let AnnotationType::Array(element) = &mut field.1
    {
        **element = with_shape_fields(element, table_fields);
    }
}

/// `base` with `fields` added to its trailing table literal member, or appended
/// as one; a field it already has keeps its type.
fn with_shape_fields(base: &AnnotationType, fields: Vec<(String, AnnotationType)>) -> AnnotationType {
    if let AnnotationType::Intersection(members) = base
        && let Some(AnnotationType::TableLiteral(existing)) = members.last()
    {
        let mut merged = existing.clone();
        for (name, ty) in fields {
            if !merged.iter().any(|(n, _)| *n == name) {
                merged.push((name, ty));
            }
        }
        let mut members = members.clone();
        *members.last_mut().unwrap() = AnnotationType::TableLiteral(merged);
        return AnnotationType::Intersection(members);
    }
    intersect_with(base, AnnotationType::TableLiteral(fields))
}

/// Append `extra` to an annotation type as an intersection member.
/// If `base` is already an intersection, `extra` is appended; otherwise a new
/// two-element intersection is created.
fn intersect_with(base: &AnnotationType, extra: AnnotationType) -> AnnotationType {
    match base {
        AnnotationType::Intersection(members) => {
            let mut new_members = members.clone();
            new_members.push(extra);
            AnnotationType::Intersection(new_members)
        }
        other => AnnotationType::Intersection(vec![other.clone(), extra]),
    }
}

#[inline]
fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Scan inline XML script text (e.g. a frame's `<OnLoad>` body) for
/// `Mixin(self, Foo, Bar)` calls and return the mixin names applied to `self`.
/// This is the imperative equivalent of a `mixin="Foo"` attribute: the mixin's
/// methods run with `self` bound to the frame, so the mixin should inherit the
/// frame's type. Only bare global identifier arguments are returned — a dotted or
/// call-expression argument can't reliably name a workspace mixin class, so the
/// arg list is abandoned at the first non-identifier (a missed mixin, never a
/// wrong one). The leading `Mixin` token is matched on a word boundary so
/// `CreateFromMixins(...)` is not picked up.
fn extract_mixin_self_targets(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(rel) = text[i..].find("Mixin") {
        let m = i + rel;
        i = m + 5;
        if m > 0 && is_ident_byte(bytes[m - 1]) {
            continue; // part of a longer identifier, e.g. CreateFromMixins
        }
        let mut j = skip_ws(bytes, m + 5);
        if bytes.get(j) != Some(&b'(') {
            continue;
        }
        j = skip_ws(bytes, j + 1);
        if !text[j..].starts_with("self") {
            continue;
        }
        j += 4;
        if bytes.get(j).is_some_and(|&b| is_ident_byte(b)) {
            continue; // `selfFoo`, not `self`
        }
        j = skip_ws(bytes, j);
        if bytes.get(j) != Some(&b',') {
            continue;
        }
        j += 1;
        // Comma-separated simple identifiers up to the closing paren.
        loop {
            j = skip_ws(bytes, j);
            let start = j;
            while j < bytes.len() && is_ident_byte(bytes[j]) {
                j += 1;
            }
            if j == start {
                break; // complex/empty argument — stop scanning this call
            }
            let name = &text[start..j];
            j = skip_ws(bytes, j);
            let sep = bytes.get(j).copied();
            if (sep == Some(b',') || sep == Some(b')'))
                && is_valid_global_name(name)
                && !out.iter().any(|n| n == name)
            {
                out.push(name.to_string());
            }
            if sep == Some(b',') {
                j += 1;
                continue;
            }
            break; // ')' or a non-identifier follows — done with this call
        }
    }
    out
}

/// Attach any `Mixin(self, …)` targets found in inline script text to the nearest
/// enclosing frame on the stack, so they are augmented with the frame's type just
/// like a `mixin=` attribute. `<Scripts>`/`<OnLoad>` elements are not frames and
/// are never pushed, so the top frame entry is the one whose handler this is. The
/// targets are also recorded as XML-bound names so their Lua global declarations
/// (`FooMixin = {}`) don't trip `create-global`, mirroring `mixin=` attributes.
fn record_inline_mixins(stack: &mut [StackEntry], bound: &mut HashSet<String>, text: &str) {
    let targets = extract_mixin_self_targets(text);
    if targets.is_empty() {
        return;
    }
    for name in &targets {
        bound.insert(name.clone());
    }
    if let Some(frame) = stack
        .iter_mut()
        .rev()
        .find(|e| e.is_frame && e.frame.is_some())
        .and_then(|e| e.frame.as_mut())
    {
        for name in targets {
            if !frame.mixins.contains(&name) {
                frame.mixins.push(name);
            }
        }
    }
}

/// The frame context `skip` frames up the stack from its top: 0 for the
/// innermost frame, 1 for the frame enclosing it.
fn nearest_frame(stack: &mut [StackEntry], skip: usize) -> Option<&mut FrameContext> {
    stack.iter_mut().rev().filter_map(|e| e.frame.as_mut()).nth(skip)
}

/// Record what an inline `<OnLoad>` script does to its frame (see
/// [`OnLoadScripts`]): `self.x = ...` adds member `x` to the frame and
/// `self:GetParent().x = ...` to the frame enclosing it, both typed `any`, and
/// `F(self, ...)` runs global function `F` on it (`Mixin`, whose mixins the frame
/// takes as parents, aside).
fn record_onload_script(stack: &mut [StackEntry], text: &str) {
    let tree = crate::syntax::parser::parse(text);
    let root = crate::syntax::SyntaxNode::new_root(&tree);
    let is_self = |n: &crate::syntax::SyntaxNode<'_>| n.kind() == SyntaxKind::NameRef && n.first_token().is_some_and(|t| t.text() == "self");
    let last_name = |n: &crate::syntax::SyntaxNode<'_>| n.children_with_tokens().filter_map(|c| match c {
        crate::syntax::NodeOrToken::Token(t) if t.kind() == SyntaxKind::Name => Some(t.text().to_string()),
        _ => None,
    }).last();
    let (mut own, mut parent, mut functions) = (Vec::new(), Vec::new(), Vec::new());
    for node in root.descendants() {
        match node.kind() {
            SyntaxKind::VariableList => {
                for target in node.children().filter(|n| n.kind() == SyntaxKind::DotAccess) {
                    let (Some(base), Some(field)) = (target.children().next(), last_name(&target)) else { continue };
                    if is_self(&base) {
                        own.push(field);
                    } else if base.kind() == SyntaxKind::MethodCall
                        && base.children().next().is_some_and(|r| is_self(&r))
                        && last_name(&base).as_deref() == Some("GetParent")
                        && base.children().find(|c| c.kind() == SyntaxKind::ArgumentList)
                            .is_some_and(|args| args.children().next().is_none())
                    {
                        parent.push(field);
                    }
                }
            }
            SyntaxKind::FunctionCall => {
                let mut children = node.children();
                if let (Some(callee), Some(args)) = (children.next(), children.next())
                    && callee.kind() == SyntaxKind::NameRef
                    && args.kind() == SyntaxKind::ArgumentList
                    && args.children().next().is_some_and(|a| is_self(&a))
                    && let Some(name) = last_name(&callee)
                    && name != "Mixin"
                {
                    functions.push(name);
                }
            }
            _ => {}
        }
    }
    for (skip, fields) in [(0, own), (1, parent)] {
        let Some(frame) = nearest_frame(stack, skip) else { continue };
        for field in fields {
            if !frame.fields.iter().any(|(n, _, _)| *n == field) {
                frame.fields.push((field.clone(), AnnotationType::Simple("any".to_string()), Visibility::Public));
            }
            if !frame.onload.fields.contains(&field) {
                frame.onload.fields.push(field);
            }
        }
    }
    if let Some(frame) = nearest_frame(stack, 0) {
        for function in functions {
            if !frame.onload.functions.contains(&function) {
                frame.onload.functions.push(function);
            }
        }
    }
}

/// Build a slim `ClassDecl` that augments a `mixin=` table with the frame's base
/// element type as a parent (so `self:SetSize()` etc. resolve) plus any parentKey
/// fields. The frame's *name* is irrelevant — the augment is keyed by the mixin
/// name — so this is emitted for unnamed (parentKey-only) frames too.
fn build_mixin_augment(mixin_name: &str, ctx: &FrameContext, path: &Path) -> ClassDecl {
    ClassDecl {
        name: mixin_name.to_string(),
        type_params: Vec::new(),
        type_param_constraints: Vec::new(),
        parents: vec![ctx.frame_type.clone()],
        fields: ctx.fields.clone(),
        accessors: Vec::new(),
        overloads: Vec::new(),
        generics: Vec::new(),
        constructor_methods: Vec::new(),
        constraint_type_arg_subs: Vec::new(),
        built: false,
        field_built_names: HashMap::default(),
        is_enum: false,
        is_key_enum: false,
        correlated_groups: Vec::new(),
        def_range: None,
        def_path: None,
        field_ranges: ctx.field_ranges.clone(),
        field_paths: ctx
            .field_ranges
            .keys()
            .map(|k| (k.clone(), path.to_path_buf()))
            .collect(),
        see: Vec::new(),
        declared_field_names: HashSet::default(),
        field_literals: HashMap::default(),
        field_descriptions: HashMap::default(),
        doc: None,
        bare_inferred_field_names: HashSet::default(),
        typed_ctor_entries: HashSet::default(),
        ctor_function_entries: HashSet::default(),
        untyped_ctor_entries: HashSet::default(), inferred_ctor_entries: HashSet::default(), inferred_field_types: Default::default(),
        deferred_field_call_ranges: HashMap::default(),
        enum_call: None,
        secret_when: Vec::new(),
        onload: Default::default(),
    }
}

/// Finalize a frame context into ClassDecl and/or ExternalGlobal entries.
fn finalize_frame(mut ctx: FrameContext, path: &Path, scan: &mut ScanContext) {
    // Emit mixin augments first, before the name gate below. A mixin augment
    // depends only on the frame's base element type and parentKey fields, not on
    // the frame's name, so an *unnamed* `<Frame mixin="FooMixin" parentKey="…">`
    // (a nested container) still wires its mixin's `self` to the frame type. The
    // augment is skipped only when the mixin name equals the frame's own name.
    for mixin_name in &ctx.mixins {
        if ctx.name.as_deref() == Some(mixin_name.as_str()) {
            continue;
        }
        scan.mixin_augments.push(build_mixin_augment(mixin_name, &ctx, path));
    }

    let Some(ref name) = ctx.name else {
        return;
    };

    // Validate name for global/class creation
    if !is_valid_global_name(name) {
        return;
    }

    // A `type="global"` KeyValue is a field reference on the frame's name (the
    // `TableField` globals below), which a workspace build resolves on a template's
    // class as well. The template's class also declares the field as `any` for the
    // template stubs, whose `@field`s can't name a global's type.
    if ctx.is_virtual {
        for (key, _, tag_start) in &ctx.global_key_values {
            if !ctx.fields.iter().any(|(n, _, _)| n == key) {
                ctx.fields.push((key.clone(), AnnotationType::Simple("any".to_string()), Visibility::Public));
                ctx.field_ranges.insert(key.clone(), (*tag_start, *tag_start));
            }
        }
    }

    // Build parent list: [frame_type, ...inherits, ...mixins], its own mixins
    // ranked first, as the game applies them.
    let mut parents = vec![ctx.frame_type.clone()];
    for p in &ctx.inherits {
        if !parents.contains(p) {
            parents.push(p.clone());
        }
    }
    for m in &ctx.mixins {
        if !parents.contains(m) {
            parents.push(m.clone());
        }
    }
    let parents = rank_own_mixins_first(parents, |parent| ctx.mixins.contains(parent));

    // Create ClassDecl
    let class_decl = ClassDecl {
        name: name.clone(),
        type_params: Vec::new(),
        type_param_constraints: Vec::new(),
        parents,
        fields: ctx.fields,
        accessors: Vec::new(),
        overloads: Vec::new(),
        generics: Vec::new(),
        constructor_methods: Vec::new(),
        constraint_type_arg_subs: Vec::new(),
        built: false,
        field_built_names: HashMap::default(),
        is_enum: false,
        is_key_enum: false,
        correlated_groups: Vec::new(),
        def_range: Some((ctx.def_start, ctx.def_end)),
        def_path: Some(path.to_path_buf()),
        field_ranges: ctx.field_ranges.clone(),
        field_paths: ctx
            .field_ranges
            .keys()
            .map(|k| (k.clone(), path.to_path_buf()))
            .collect(),
        see: Vec::new(),
        declared_field_names: HashSet::default(),
        field_literals: HashMap::default(),
        field_descriptions: HashMap::default(),
        doc: None,
        bare_inferred_field_names: HashSet::default(),
        typed_ctor_entries: HashSet::default(),
        ctor_function_entries: HashSet::default(),
        untyped_ctor_entries: HashSet::default(), inferred_ctor_entries: HashSet::default(), inferred_field_types: Default::default(),
        deferred_field_call_ranges: HashMap::default(),
        enum_call: None,
        secret_when: Vec::new(),
        onload: ctx.onload,
    };
    scan.classes.push(class_decl);

    // For non-virtual frames, also create an ExternalGlobal
    if ctx.is_virtual {
        scan.templates.insert(name.clone());
    } else {
        scan.globals.push(ExternalGlobal {
            name: name.clone(),
            kind: ExternalGlobalKind::Table,
            params: Vec::new(),
            returns: Vec::new(),
            return_names: Vec::new(),
            return_descriptions: Vec::new(),
            overloads: Vec::new(),
            doc: None,
            deprecated: false,
            deprecated_message: None,
            nodiscard: false,
            noreturn: false,
            constructor: false,
            visibility: Visibility::Public,
            generics: Vec::new(),
            defclass: None,
            defclass_parent: None,
            source_path: Some(path.to_path_buf()),
            def_start: ctx.def_start,
            def_end: ctx.def_end,
            builds_field: None,
            built_name: None,
            built_extends: false,
            type_narrows: None,
            type_narrows_class: None,
            string_value: None,
            number_value: None,
            is_override: false,
            is_meta: false,
            see: Vec::new(),
            flavors: 0,
            flavor_guard: 0,
            implicit_nil_return: false,
            narrows_arg: None,
            stores_into: None,
            creates_global: None,
            generates_events: None,
            callback_event_arg: None,
            requires: Vec::new(),
            body_derived_returns: false,
            self_param: None,
            deferred_call_type: false,
            assigned_call_offset: None,
            extra_call_offsets: Vec::new(),
            assigned_call_local: None,
            through_local: None,
            through_callee: None,
            through_alias: false,
            moved_from_local: false,
            enum_members: false,
            inferred_type: None,
            in_function: false,
            ctor_fields: Vec::new(),
            declares_class: false,
            declared_type: false,
            annotated: false,
            ctor_method: false,
            export_method: false,
            name_start: ctx.def_start,
            name_end: ctx.def_end,
            mixin_parents: Vec::new(),
            returns_class_name: false,
            returns_enum: false,
            secret: None,
            inferred_guard: None,
            filled_params: Vec::new(),
        });
    }

    // Emit ExternalGlobal entries for KeyValue type="global" fields
    for (key, ref_parts, _tag_start) in ctx.global_key_values {
        scan.globals.push(ExternalGlobal {
            name: name.clone(),
            kind: ExternalGlobalKind::TableField(Vec::new(), key, FieldValueKind::FieldRef(ref_parts)),
            params: Vec::new(),
            returns: Vec::new(),
            return_names: Vec::new(),
            return_descriptions: Vec::new(),
            overloads: Vec::new(),
            doc: None,
            deprecated: false,
            deprecated_message: None,
            nodiscard: false,
            noreturn: false,
            constructor: false,
            visibility: Visibility::Public,
            generics: Vec::new(),
            defclass: None,
            defclass_parent: None,
            source_path: Some(path.to_path_buf()),
            def_start: ctx.def_start,
            def_end: ctx.def_end,
            builds_field: None,
            built_name: None,
            built_extends: false,
            type_narrows: None,
            type_narrows_class: None,
            string_value: None,
            number_value: None,
            is_override: false,
            is_meta: false,
            see: Vec::new(),
            flavors: 0,
            flavor_guard: 0,
            implicit_nil_return: false,
            narrows_arg: None,
            stores_into: None,
            creates_global: None,
            generates_events: None,
            callback_event_arg: None,
            requires: Vec::new(),
            body_derived_returns: false,
            self_param: None,
            deferred_call_type: false,
            assigned_call_offset: None,
            extra_call_offsets: Vec::new(),
            assigned_call_local: None,
            through_local: None,
            through_callee: None,
            through_alias: false,
            moved_from_local: false,
            enum_members: false,
            inferred_type: None,
            in_function: false,
            ctor_fields: Vec::new(),
            declares_class: false,
            declared_type: false,
            annotated: false,
            ctor_method: false,
            export_method: false,
            name_start: ctx.def_start,
            name_end: ctx.def_end,
            mixin_parents: Vec::new(),
            returns_class_name: false,
            returns_enum: false,
            secret: None,
            inferred_guard: None,
            filled_params: Vec::new(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scan(xml: &str) -> XmlScanResult {
        scan_xml_content(xml, &PathBuf::from("test.xml"))
    }

    #[test]
    fn virtual_template_creates_class_only() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyTemplate" virtual="true">
                    <Layers><Layer>
                        <Texture parentKey="Background" />
                    </Layer></Layers>
                </Frame>
            </Ui>
        "#);
        assert_eq!(r.classes.len(), 1);
        assert_eq!(r.globals.len(), 0);
        assert_eq!(r.classes[0].name, "MyTemplate");
        assert!(r.classes[0].parents.contains(&"Frame".to_string()));
        assert!(r.classes[0].fields.iter().any(|(n, t, _)| n == "Background"
            && matches!(t, AnnotationType::Simple(s) if s == "Texture")));
    }

    #[test]
    fn non_virtual_frame_creates_class_and_global() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" parent="UIParent">
                    <Layers><Layer>
                        <FontString parentKey="Title" />
                    </Layer></Layers>
                </Frame>
            </Ui>
        "#);
        assert_eq!(r.classes.len(), 1);
        assert_eq!(r.globals.len(), 1);
        assert_eq!(r.classes[0].name, "MyFrame");
        assert_eq!(r.globals[0].name, "MyFrame");
        assert!(matches!(r.globals[0].kind, ExternalGlobalKind::Table));
        assert!(r.classes[0].fields.iter().any(|(n, _, _)| n == "Title"));
    }

    #[test]
    fn inherits_and_mixin_populate_parents() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" virtual="true" inherits="BaseTemplate,OtherTemplate"
                       mixin="MyMixin" secureMixin="SecureMixin">
                </Frame>
            </Ui>
        "#);
        let c = &r.classes[0];
        assert!(c.parents.contains(&"Frame".to_string()));
        assert!(c.parents.contains(&"BaseTemplate".to_string()));
        assert!(c.parents.contains(&"OtherTemplate".to_string()));
        assert!(c.parents.contains(&"MyMixin".to_string()));
        assert!(c.parents.contains(&"SecureMixin".to_string()));
    }

    #[test]
    fn own_mixins_lead_parents_last_applied_first() {
        let r = scan(r#"
            <Ui>
                <Button name="SlotButton" intrinsic="true" mixin="SlotButtonMixin"/>
                <SlotButton name="BagSlotTemplate" virtual="true" inherits="GlowTemplate, BorderTemplate"
                            mixin="BagSlotBaseMixin, BagSlotMixin" secureMixin="BagSlotSecureMixin">
                    <Frames>
                        <Frame parentKey="Badge" inherits="BadgeTemplate" mixin="BadgeBaseMixin, BadgeMixin"/>
                        <Button parentArray="Pips" mixin="PipMixin"/>
                        <Button parentKey="Plain" inherits="BadgeTemplate"/>
                    </Frames>
                    <Scripts><OnLoad>Mixin(self, BagSlotScriptMixin)</OnLoad></Scripts>
                </SlotButton>
                <Frame name="SharedTemplate" virtual="true"/>
                <Frame name="InheritingTemplate" inherits="SharedTemplate" mixin="InheritingMixin" virtual="true"/>
                <Frame name="PlainTemplate" inherits="SharedTemplate" virtual="true"/>
                <Frame name="NamedFrame" parent="UIParent" inherits="SharedTemplate" mixin="NamedMixin"/>
            </Ui>
        "#);
        let parents = |name: &str| r.classes.iter().find(|c| c.name == name).unwrap().parents.clone();
        // The intrinsic's own mixin leads its element type.
        assert_eq!(parents("SlotButton"), ["SlotButtonMixin", "Button"]);
        // The last mixin applied leads: the `<OnLoad>` script's after `secureMixin`,
        // `secureMixin` after `mixin`, each list's later entries after its earlier
        // ones. The intrinsic stays ahead of the inherited templates.
        assert_eq!(parents("BagSlotTemplate"), [
            "BagSlotScriptMixin", "BagSlotSecureMixin", "BagSlotMixin", "BagSlotBaseMixin",
            "SlotButton", "GlowTemplate", "BorderTemplate",
        ]);
        assert_eq!(parents("InheritingTemplate"), ["InheritingMixin", "Frame", "SharedTemplate"]);
        assert_eq!(parents("PlainTemplate"), ["Frame", "SharedTemplate"]);
        assert_eq!(parents("NamedFrame"), ["NamedMixin", "Frame", "SharedTemplate"]);

        // A child's type ranks its own mixins the same way.
        let field = |name: &str| r.classes.iter().find(|c| c.name == "BagSlotTemplate").unwrap()
            .fields.iter().find(|(n, _, _)| n == name).unwrap().1.clone();
        let simple = |names: &[&str]| AnnotationType::Intersection(
            names.iter().map(|n| AnnotationType::Simple(n.to_string())).collect(),
        );
        assert_eq!(field("Badge"), simple(&["BadgeMixin", "BadgeBaseMixin", "Frame", "BadgeTemplate"]));
        assert_eq!(field("Pips"), AnnotationType::Array(Box::new(simple(&["PipMixin", "Button"]))));
        assert_eq!(field("Plain"), simple(&["Button", "BadgeTemplate"]));
    }

    #[test]
    fn key_value_types() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" virtual="true">
                    <KeyValues>
                        <KeyValue key="label" value="hello" type="string" />
                        <KeyValue key="count" value="42" type="number" />
                        <KeyValue key="enabled" value="true" type="boolean" />
                        <KeyValue key="nothing" value="x" type="nil" />
                    </KeyValues>
                </Frame>
            </Ui>
        "#);
        let c = &r.classes[0];
        assert!(c.fields.iter().any(|(n, t, _)| n == "label"
            && matches!(t, AnnotationType::Simple(s) if s == "string")));
        assert!(c.fields.iter().any(|(n, t, _)| n == "count"
            && matches!(t, AnnotationType::Simple(s) if s == "number")));
        assert!(c.fields.iter().any(|(n, t, _)| n == "enabled"
            && matches!(t, AnnotationType::Simple(s) if s == "boolean")));
        // nil should be skipped
        assert!(!c.fields.iter().any(|(n, _, _)| n == "nothing"));
    }

    #[test]
    fn key_value_global_ref() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" parent="UIParent">
                    <KeyValues>
                        <KeyValue key="getType" value="Utils.GetType" type="global" />
                        <KeyValue key="empty" value="" type="global" />
                    </KeyValues>
                </Frame>
            </Ui>
        "#);
        // global refs emit ExternalGlobal TableField entries
        let field_refs: Vec<_> = r.globals.iter()
            .filter(|g| matches!(&g.kind, ExternalGlobalKind::TableField(..)))
            .collect();
        assert_eq!(field_refs.len(), 1); // empty value skipped
        assert_eq!(field_refs[0].name, "MyFrame");
        if let ExternalGlobalKind::TableField(_, key, FieldValueKind::FieldRef(parts)) = &field_refs[0].kind {
            assert_eq!(key, "getType");
            assert_eq!(parts, &["Utils", "GetType"]);
        } else {
            panic!("expected TableField with FieldRef");
        }
    }

    #[test]
    fn key_value_without_type_is_string() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" virtual="true">
                    <KeyValues>
                        <KeyValue key="label" value="hello" />
                    </KeyValues>
                </Frame>
            </Ui>
        "#);
        assert_eq!(field_type(&r.classes[0], "label").as_deref(), Some("string"));
    }

    #[test]
    fn template_global_key_value_keeps_field_ref() {
        // The field reference types the field in a workspace; the `any` field is
        // what the template stubs declare.
        let r = scan(r#"
            <Ui>
                <Frame name="MyTemplate" virtual="true">
                    <KeyValues>
                        <KeyValue key="getType" value="Utils.GetType" type="global" />
                    </KeyValues>
                </Frame>
            </Ui>
        "#);
        let field_refs: Vec<_> = r.globals.iter().filter_map(|g| match &g.kind {
            ExternalGlobalKind::TableField(_, key, FieldValueKind::FieldRef(parts)) => {
                Some((g.name.as_str(), key.as_str(), parts.join(".")))
            }
            _ => None,
        }).collect();
        assert_eq!(field_refs, [("MyTemplate", "getType", "Utils.GetType".to_string())]);
        assert_eq!(field_type(&r.classes[0], "getType").as_deref(), Some("any"));
    }

    #[test]
    fn templates_lists_virtual_classes_only() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyTemplate" virtual="true" />
                <Frame name="MyFrame" inherits="MyTemplate" />
            </Ui>
        "#);
        assert_eq!(r.classes.len(), 2);
        assert!(r.templates.contains("MyTemplate"));
        assert!(!r.templates.contains("MyFrame"));
    }

    #[test]
    fn parent_name_resolution() {
        let r = scan(r#"
            <Ui>
                <Button name="PlayerFrame" parent="UIParent">
                    <Layers><Layer>
                        <FontString name="$parentText" parentKey="text" />
                        <Texture name="$parentIcon" parentKey="icon" />
                    </Layer></Layers>
                </Button>
            </Ui>
        "#);
        // PlayerFrame global + PlayerFrameText + PlayerFrameIcon
        let names: Vec<&str> = r.globals.iter().map(|g| g.name.as_str()).collect();
        assert!(names.contains(&"PlayerFrame"));
        assert!(names.contains(&"PlayerFrameText"));
        assert!(names.contains(&"PlayerFrameIcon"));
    }

    #[test]
    fn parent_resolution_in_virtual_skipped() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyTemplate" virtual="true">
                    <Frames>
                        <Frame name="$parentChild" parentKey="Child" />
                    </Frames>
                </Frame>
            </Ui>
        "#);
        // $parent on virtual template can't resolve — child shouldn't create
        // a class/global with unresolved name, but still contributes parentKey
        assert_eq!(r.classes.len(), 1); // only MyTemplate
        assert!(r.classes[0].fields.iter().any(|(n, _, _)| n == "Child"));
    }

    #[test]
    fn invalid_names_filtered() {
        let r = scan(r#"
            <Ui>
                <Frame name="!Invalid" parent="UIParent" />
                <Texture name="_WoodFrame-Tile" virtual="true" />
                <Frame name="$TankWtf" parent="UIParent" />
            </Ui>
        "#);
        // !Invalid → invalid start char, _WoodFrame-Tile → contains hyphen,
        // $TankWtf → $ start and unresolvable $parent
        assert!(r.classes.is_empty());
        assert!(r.globals.is_empty());
    }

    #[test]
    fn lowercase_names_accepted() {
        let r = scan(r#"
            <Ui>
                <Frame name="realmName" parent="UIParent" />
                <Frame name="_private" parent="UIParent" />
            </Ui>
        "#);
        assert_eq!(r.classes.len(), 2);
        assert_eq!(r.globals.len(), 2);
    }

    #[test]
    fn intrinsic_element() {
        let r = scan(r#"
            <Ui>
                <Button name="ItemButton" intrinsic="true" mixin="ItemButtonMixin" />
                <ItemButton name="FooButton" />
            </Ui>
        "#);
        assert_eq!(r.classes.len(), 2);
        assert_eq!(r.classes[0].name, "ItemButton");
        assert!(r.classes[0].parents.contains(&"Button".to_string()));
        assert!(r.classes[0].parents.contains(&"ItemButtonMixin".to_string()));
        // FooButton should inherit from the intrinsic class, not the raw frame type
        assert_eq!(r.classes[1].name, "FooButton");
        assert!(r.classes[1].parents.contains(&"ItemButton".to_string()));
        assert!(!r.classes[1].parents.contains(&"Button".to_string()));
    }

    #[test]
    fn builtin_intrinsic_item_button_recognized_as_frame() {
        // Regression: <ItemButton> is a built-in Blizzard intrinsic (defined
        // `intrinsic="true"` in SharedXML, not in the addon's own XML). Before the
        // fix it wasn't recognized as a frame element, so its `mixin=` name leaked
        // `create-global` and no template class was generated. It must now behave
        // exactly like the <Button>/<Frame> elements next to it.
        let r = scan(r#"
            <Ui>
                <ItemButton name="MyBagSlotButtonTemplate" virtual="true"
                            mixin="MyBagSlotButtonMixin">
                    <Frames>
                        <Button parentKey="ExtraButton" />
                    </Frames>
                </ItemButton>
            </Ui>
        "#);
        // The mixin name is auto-allowed (no create-global / undefined-global).
        assert!(r.xml_bound_names.contains("MyBagSlotButtonMixin"));
        // A navigable template class is generated, parented on the element's own
        // widget type so ItemButton-specific methods (GetItemID, etc.) resolve.
        assert_eq!(r.classes.len(), 1);
        assert_eq!(r.classes[0].name, "MyBagSlotButtonTemplate");
        assert!(r.classes[0].parents.contains(&"ItemButton".to_string()));
        assert!(r.classes[0].parents.contains(&"MyBagSlotButtonMixin".to_string()));
        // parentKey fields are collected on the template like any other frame.
        assert!(r.classes[0].fields.iter().any(|(n, _, _)| n == "ExtraButton"));
        // virtual → class only, no global.
        assert!(r.globals.is_empty());
        // The mixin gets a slim augment parented on the element's widget type so its
        // methods can call ItemButton methods (and inherited Button/Frame ones) on self.
        assert_eq!(r.mixin_augments.len(), 1);
        assert_eq!(r.mixin_augments[0].name, "MyBagSlotButtonMixin");
        assert_eq!(r.mixin_augments[0].parents, vec!["ItemButton"]);
    }

    #[test]
    fn builtin_intrinsic_non_virtual_event_frame_creates_global() {
        // A non-virtual <EventFrame> with a name creates both a class and a global,
        // mirroring a non-virtual <Frame>.
        let r = scan(r#"
            <Ui>
                <EventFrame name="MyEventFrame" parent="UIParent" mixin="MyEventMixin" />
            </Ui>
        "#);
        assert!(r.xml_bound_names.contains("MyEventMixin"));
        assert_eq!(r.classes.len(), 1);
        assert_eq!(r.classes[0].name, "MyEventFrame");
        assert!(r.classes[0].parents.contains(&"EventFrame".to_string()));
        assert_eq!(r.globals.len(), 1);
        assert_eq!(r.globals[0].name, "MyEventFrame");
    }

    #[test]
    fn builtin_intrinsic_element_self_types() {
        // Each modern Blizzard intrinsic / native widget element type maps to its
        // own same-named stub class (which carries the type-specific methods), not a
        // collapsed base type. A `<X name="T" virtual="true">` template must produce
        // a class parented on `X` itself.
        let elements = [
            "ItemButton",
            "EventButton",
            "ContainedAlertFrame",
            "DropDownToggleButton",
            "EventFrame",
            "ScrollingMessageFrame",
            "UIThemeContainerFrame",
            "EventEditBox",
            "EventScrollFrame",
        ];
        for element in elements {
            let xml = format!(
                r#"<Ui><{element} name="Tpl_{element}" virtual="true" /></Ui>"#
            );
            let r = scan(&xml);
            assert_eq!(
                r.classes.len(),
                1,
                "<{element}> should be recognized as a frame element"
            );
            assert_eq!(r.classes[0].name, format!("Tpl_{element}"));
            assert!(
                r.classes[0].parents.contains(&element.to_string()),
                "<{element}> template should inherit its own widget type {element}, got {:?}",
                r.classes[0].parents
            );
        }
    }

    #[test]
    fn multiple_frames_and_keyvalues_sections() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" virtual="true">
                    <KeyValues>
                        <KeyValue key="a" value="1" type="number" />
                    </KeyValues>
                    <Frames>
                        <Frame parentKey="Child1" />
                    </Frames>
                    <KeyValues>
                        <KeyValue key="b" value="2" type="number" />
                    </KeyValues>
                    <Frames>
                        <Frame parentKey="Child2" />
                    </Frames>
                </Frame>
            </Ui>
        "#);
        let c = &r.classes[0];
        assert!(c.fields.iter().any(|(n, _, _)| n == "a"));
        assert!(c.fields.iter().any(|(n, _, _)| n == "b"));
        assert!(c.fields.iter().any(|(n, _, _)| n == "Child1"));
        assert!(c.fields.iter().any(|(n, _, _)| n == "Child2"));
    }

    #[test]
    fn special_textures_have_no_implicit_parent_key() {
        let r = scan(r#"
            <Ui>
                <Button name="MyButton" virtual="true">
                    <NormalTexture file="Interface\Buttons\White8x8" />
                    <PushedTexture parentKey="PushedTexture" />
                    <HighlightTexture parentKey="HighlightOverlay" />
                </Button>
            </Ui>
        "#);
        let c = &r.classes[0];
        // The game sets no key for a special texture without `parentKey`
        assert!(!c.fields.iter().any(|(n, _, _)| n == "NormalTexture"));
        assert!(!c.fields.iter().any(|(n, _, _)| n == "HighlightTexture"));
        // An explicit parentKey still registers a Texture field
        assert!(c.fields.iter().any(|(n, t, _)| n == "PushedTexture"
            && matches!(t, AnnotationType::Simple(s) if s == "Texture")));
        assert!(c.fields.iter().any(|(n, _, _)| n == "HighlightOverlay"));
    }

    /// Formatted type of field `name` on `class`, if present.
    fn field_type(class: &ClassDecl, name: &str) -> Option<String> {
        class.fields.iter().find(|(n, _, _)| n == name)
            .map(|(_, t, _)| crate::annotations::annotation_types::format_annotation_type(t))
    }

    #[test]
    fn widget_child_regions_honor_explicit_parent_key() {
        let r = scan(r#"
            <Ui>
                <Button name="MyButton" virtual="true">
                    <ButtonText parentKey="Label" />
                    <DisabledTexture parentKey="Disabled" />
                    <Frames>
                        <StatusBar parentKey="Bar">
                            <BarTexture parentKey="Fill" />
                        </StatusBar>
                        <CheckButton parentKey="Toggle">
                            <CheckedTexture parentKey="Check" />
                            <DisabledCheckedTexture parentKey="DisabledCheck" />
                        </CheckButton>
                    </Frames>
                </Button>
            </Ui>
        "#);
        let c = &r.classes[0];
        assert_eq!(field_type(c, "Label").as_deref(), Some("FontString"));
        assert_eq!(field_type(c, "Disabled").as_deref(), Some("Texture"));
        assert_eq!(field_type(c, "Bar").as_deref(), Some("StatusBar & {Fill: Texture}"));
        assert_eq!(
            field_type(c, "Toggle").as_deref(),
            Some("CheckButton & {Check: Texture, DisabledCheck: Texture}")
        );
    }

    #[test]
    fn subtype_elements_keep_their_own_class() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" virtual="true">
                    <Frames>
                        <PlayerModel parentKey="Portrait" />
                        <DressUpModel parentKey="Preview" />
                        <ModelScene parentKey="Scene" />
                        <MapScene parentKey="Map" />
                        <Checkout parentKey="Shop" />
                        <UiCamera parentKey="Camera" />
                    </Frames>
                    <Animations>
                        <AnimationGroup parentKey="Pulse">
                            <Alpha parentKey="Fade" />
                            <FlipBook parentKey="Flip" />
                            <VertexColor parentKey="Tint" />
                            <Animation parentKey="Wait" />
                        </AnimationGroup>
                    </Animations>
                </Frame>
            </Ui>
        "#);
        let c = &r.classes[0];
        assert_eq!(field_type(c, "Portrait").as_deref(), Some("PlayerModel"));
        assert_eq!(field_type(c, "Preview").as_deref(), Some("DressUpModel"));
        assert_eq!(field_type(c, "Scene").as_deref(), Some("ModelScene"));
        assert_eq!(field_type(c, "Map").as_deref(), Some("MapScene"));
        assert_eq!(field_type(c, "Shop").as_deref(), Some("Checkout"));
        // No stub class of its own: the schema base type
        assert_eq!(field_type(c, "Camera").as_deref(), Some("Model"));
        assert_eq!(
            field_type(c, "Pulse").as_deref(),
            Some("AnimationGroup & {Fade: Alpha, Flip: FlipBook, Tint: VertexColor, Wait: Animation}")
        );
    }

    #[test]
    fn parent_array_field() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" virtual="true">
                    <Frames>
                        <Frame parentArray="Items" />
                        <Frame parentArray="Items" />
                    </Frames>
                </Frame>
            </Ui>
        "#);
        let c = &r.classes[0];
        // Should have one array field, not duplicated
        let items: Vec<_> = c.fields.iter().filter(|(n, _, _)| n == "Items").collect();
        assert_eq!(items.len(), 1);
        assert!(matches!(&items[0].1, AnnotationType::Array(inner)
            if matches!(inner.as_ref(), AnnotationType::Simple(s) if s == "Frame")));
    }

    #[test]
    fn parent_array_elements_carry_their_key_values() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" virtual="true">
                    <Frames>
                        <Frame parentArray="Items" parentKey="First">
                            <KeyValues>
                                <KeyValue key="itemID" value="5" type="number"/>
                                <KeyValue key="classID" value="Enum.ItemClass.Weapon" type="global"/>
                            </KeyValues>
                        </Frame>
                        <Frame parentArray="Items">
                            <KeyValues><KeyValue key="label" value="b"/></KeyValues>
                        </Frame>
                    </Frames>
                </Frame>
            </Ui>
        "#);
        let c = &r.classes[0];
        let field = |name: &str| &c.fields.iter().find(|(n, _, _)| n == name).unwrap().1;
        let shape = |t: &AnnotationType| match t {
            AnnotationType::Intersection(members) => match members.last() {
                Some(AnnotationType::TableLiteral(fields)) => fields.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        // Every element's KeyValues, a `type="global"` one included.
        let AnnotationType::Array(element) = field("Items") else { panic!("Items: {:?}", field("Items")) };
        assert_eq!(shape(element), ["itemID", "classID", "label"]);
        assert_eq!(shape(field("First")), ["itemID", "classID"]);
    }

    #[test]
    fn entities_dont_split_an_onload_script() {
        let onload = |script: &str| {
            let xml = format!(r#"<Ui>
                <Frame name="EntityTemplate" virtual="true"><Scripts><OnLoad>{script}</OnLoad></Scripts></Frame>
                <Frame name="After" virtual="true"/>
            </Ui>"#);
            let r = scan(&xml);
            assert!(r.classes.iter().any(|c| c.name == "After"), "the scan reads past {script}");
            r.classes.into_iter().find(|c| c.name == "EntityTemplate").unwrap()
        };
        // Each statement is read with what the entity it holds stands for.
        let c = onload("self.a = 1 &lt; 2; self.b = &quot;x&quot;; self.c = 3");
        assert_eq!(c.onload.fields, ["a", "b", "c"]);
        // An entity inside a name, a call or a mixin list: only the whole text reads right.
        assert_eq!(onload("self.la&#98;el = 1").onload.fields, ["label"]);
        assert!(onload("Mixin(self,&#32;EntityMixin)").parents.contains(&"EntityMixin".to_string()));
        // One XML doesn't define, and a bare `&`, are text as written.
        assert_eq!(onload("self.a = 1 --&nbsp;\nself.b = 2").onload.fields, ["a", "b"]);
        assert_eq!(onload("self.a = 'x & y'; self.b = 2").onload.fields, ["a", "b"]);
        // Text on both sides of a comment, and a CDATA section, are read too.
        assert_eq!(onload("self.a = 1 <!-- &lt; --> self.b = 2 <![CDATA[self.c = 1 < 2]]>").onload.fields, ["a", "b", "c"]);
    }

    #[test]
    fn a_bare_ampersand_doesnt_end_the_file_list() {
        let files = xml_loaded_files(r#"<Ui>A & B<Script file="One.lua"/> &lt; &nope; <Include file="Two.xml"/></Ui>"#);
        assert_eq!(files, ["One.lua", "Two.xml"]);
    }

    #[test]
    fn onload_scripts_add_members_and_record_functions() {
        let r = scan(r#"
            <Ui>
                <Button name="ScriptedTemplate" virtual="true">
                    <Frames>
                        <Button parentKey="Toggle">
                            <Scripts><OnLoad>self:GetParent().toggle = self;</OnLoad></Scripts>
                        </Button>
                    </Frames>
                    <Scripts>
                        <OnLoad>
                            Scripted_OnLoad(self, 1);
                            Mixin(self, ScriptedMixin);
                            self.label = "x"
                            local other = {}; other.notSelf = 1
                        </OnLoad>
                        <OnShow>self.shown = true</OnShow>
                    </Scripts>
                </Button>
                <Frame name="HandlerTemplate" virtual="true">
                    <Scripts><OnLoad function="Handler_OnLoad"/></Scripts>
                </Frame>
            </Ui>
        "#);
        let class = |name: &str| r.classes.iter().find(|c| c.name == name).unwrap();
        let scripted = class("ScriptedTemplate");
        // A child's `self:GetParent()` member and the script's own; another handler's aren't.
        assert_eq!(scripted.onload.fields, ["toggle", "label"]);
        assert!(scripted.fields.iter().any(|(n, t, _)| n == "toggle" && matches!(t, AnnotationType::Simple(s) if s == "any")));
        assert!(!scripted.fields.iter().any(|(n, _, _)| n == "shown" || n == "notSelf"));
        // `Mixin` gives the frame its mixins instead.
        assert_eq!(scripted.onload.functions, ["Scripted_OnLoad"]);
        assert!(scripted.parents.contains(&"ScriptedMixin".to_string()));
        assert_eq!(class("HandlerTemplate").onload.functions, ["Handler_OnLoad"]);
        assert!(class("HandlerTemplate").onload.methods.is_empty());
        let methods = scan(r#"
            <Ui>
                <Frame name="MethodTemplate" mixin="MethodMixin" virtual="true">
                    <Scripts><OnLoad method="OnLoad"/></Scripts>
                </Frame>
            </Ui>
        "#);
        assert_eq!(methods.classes[0].onload.methods, ["OnLoad"]);
        assert!(methods.classes[0].onload.functions.is_empty());
    }

    #[test]
    fn top_level_texture_template() {
        let r = scan(r#"
            <Ui>
                <Texture name="WoodTile" virtual="true" />
            </Ui>
        "#);
        assert_eq!(r.classes.len(), 1);
        assert_eq!(r.classes[0].name, "WoodTile");
        assert!(r.classes[0].parents.contains(&"Texture".to_string()));
        assert!(r.globals.is_empty()); // virtual → no global
    }

    #[test]
    fn animation_group_parent_key() {
        let r = scan(r#"
            <Ui>
                <Frame name="MyFrame" virtual="true">
                    <Animations>
                        <AnimationGroup parentKey="FadeAnim" />
                    </Animations>
                </Frame>
            </Ui>
        "#);
        let c = &r.classes[0];
        assert!(c.fields.iter().any(|(n, t, _)| n == "FadeAnim"
            && matches!(t, AnnotationType::Simple(s) if s == "AnimationGroup")));
    }

    #[test]
    fn script_blocks_skipped() {
        let r = scan(r#"
            <Ui>
                <Script>
                    SOME_GLOBAL = 42
                </Script>
                <Frame name="MyFrame" parent="UIParent" />
            </Ui>
        "#);
        assert_eq!(r.classes.len(), 1);
        assert_eq!(r.classes[0].name, "MyFrame");
    }

    #[test]
    fn def_path_and_range_set() {
        let r = scan(r#"<Ui><Frame name="MyFrame" virtual="true" /></Ui>"#);
        assert_eq!(r.classes[0].def_path, Some(PathBuf::from("test.xml")));
        assert!(r.classes[0].def_range.is_some());
    }

    #[test]
    fn scroll_child_parent_key_lands_on_scroll_frame() {
        let r = scan(r#"
            <Ui>
                <ScrollFrame name="MyScroll" virtual="true">
                    <ScrollChild>
                        <Frame parentKey="Content" />
                    </ScrollChild>
                </ScrollFrame>
            </Ui>
        "#);
        let c = &r.classes[0];
        assert!(c.fields.iter().any(|(n, _, _)| n == "Content"));
        assert!(!c.fields.iter().any(|(n, _, _)| n == "ScrollChild"));
    }

    #[test]
    fn mixin_gets_parent_key_augment() {
        let r = scan(r#"
            <Ui>
                <Frame name="SearchFrame" virtual="true" mixin="SearchMixin">
                    <Frames>
                        <EditBox parentKey="InputBox" />
                        <Button parentKey="SearchButton" />
                    </Frames>
                </Frame>
            </Ui>
        "#);
        // Frame class is created normally
        assert_eq!(r.classes.len(), 1);
        assert_eq!(r.classes[0].name, "SearchFrame");
        assert!(r.classes[0].fields.iter().any(|(n, _, _)| n == "InputBox"));
        assert!(r.classes[0].fields.iter().any(|(n, _, _)| n == "SearchButton"));
        // Mixin augment is emitted separately for overlay merging
        assert_eq!(r.mixin_augments.len(), 1);
        let aug = &r.mixin_augments[0];
        assert_eq!(aug.name, "SearchMixin");
        assert!(aug.fields.iter().any(|(n, t, _)| n == "InputBox"
            && matches!(t, AnnotationType::Simple(s) if s == "EditBox")));
        assert!(aug.fields.iter().any(|(n, t, _)| n == "SearchButton"
            && matches!(t, AnnotationType::Simple(s) if s == "Button")));
        // Augment inherits the frame's base element type so mixin methods
        // can access Frame methods on self
        assert_eq!(aug.parents, vec!["Frame"]);
    }

    #[test]
    fn no_mixin_no_augments() {
        let r = scan(r#"
            <Ui>
                <Frame name="PlainFrame" virtual="true">
                    <Frames>
                        <Frame parentKey="Child" />
                    </Frames>
                </Frame>
            </Ui>
        "#);
        assert_eq!(r.classes.len(), 1);
        assert!(r.mixin_augments.is_empty());
    }

    #[test]
    fn multiple_mixins_each_get_augment() {
        let r = scan(r#"
            <Ui>
                <Frame name="ComboFrame" virtual="true" mixin="MixinA" secureMixin="MixinB">
                    <Frames>
                        <Frame parentKey="Panel" />
                    </Frames>
                </Frame>
            </Ui>
        "#);
        assert_eq!(r.mixin_augments.len(), 2);
        let names: Vec<&str> = r.mixin_augments.iter().map(|a| a.name.as_str()).collect();
        assert!(names.contains(&"MixinA"));
        assert!(names.contains(&"MixinB"));
        for aug in &r.mixin_augments {
            assert!(aug.fields.iter().any(|(n, _, _)| n == "Panel"));
            assert_eq!(aug.parents, vec!["Frame"]);
        }
    }

    #[test]
    fn mixin_augment_uses_element_base_type() {
        let r = scan(r#"
            <Ui>
                <Button name="BtnFrame" virtual="true" mixin="BtnMixin" />
            </Ui>
        "#);
        assert_eq!(r.mixin_augments.len(), 1);
        let aug = &r.mixin_augments[0];
        assert_eq!(aug.name, "BtnMixin");
        // The augment's parent should be Button (the element's base type), not Frame
        assert_eq!(aug.parents, vec!["Button"]);
    }

    #[test]
    fn unnamed_frame_emits_mixin_augment() {
        // An unnamed (parentKey-only) `<Frame mixin="...">` child must still emit
        // a mixin augment — the augment is keyed by the mixin name, not the
        // frame's name, so it cannot be lost to the `name`-required early return.
        let r = scan(r#"
            <Ui>
                <Frame name="Container" virtual="true">
                    <Frames>
                        <Frame parentKey="Inner" mixin="InnerMixin" />
                    </Frames>
                </Frame>
            </Ui>
        "#);
        let aug = r.mixin_augments.iter().find(|a| a.name == "InnerMixin")
            .expect("unnamed-frame mixin should still get an augment");
        assert_eq!(aug.parents, vec!["Frame"]);
    }

    #[test]
    fn inline_mixin_self_emits_augment() {
        // `Mixin(self, FooMixin)` inside an inline <OnLoad> script wires FooMixin
        // to the enclosing frame, exactly like a `mixin=` attribute.
        let r = scan(r#"
            <Ui>
                <Button name="InlineTemplate" virtual="true">
                    <Scripts>
                        <OnLoad>
                            Mixin(self, InlineMixin)
                            self:OnLoad()
                        </OnLoad>
                    </Scripts>
                </Button>
            </Ui>
        "#);
        let aug = r.mixin_augments.iter().find(|a| a.name == "InlineMixin")
            .expect("inline Mixin(self, X) should emit an augment");
        // Parent is the enclosing frame's base element type.
        assert_eq!(aug.parents, vec!["Button"]);
    }

    #[test]
    fn mixin_in_script_block_not_attributed_to_frame() {
        // A `<Script>` body is opaque Lua where `self` is a method receiver, not
        // the frame, so `Mixin(self, X)` inside one must NOT be attributed to the
        // enclosing frame (unlike an inline `<OnLoad>` handler body).
        let r = scan(r#"
            <Ui>
                <Frame name="Outer" virtual="true">
                    <Script>
                        function C:M() Mixin(self, ScriptMixin) end
                    </Script>
                </Frame>
            </Ui>
        "#);
        assert!(r.mixin_augments.iter().all(|a| a.name != "ScriptMixin"));
        assert!(!r.xml_bound_names.contains("ScriptMixin"));
        let outer = r.classes.iter().find(|c| c.name == "Outer").unwrap();
        assert!(!outer.parents.contains(&"ScriptMixin".to_string()));
    }

    #[test]
    fn extract_mixin_self_targets_forms() {
        // Simple single + multiple, with assorted whitespace.
        assert_eq!(extract_mixin_self_targets("Mixin(self, FooMixin)"), vec!["FooMixin"]);
        assert_eq!(
            extract_mixin_self_targets("Mixin( self , A , B )"),
            vec!["A".to_string(), "B".to_string()]
        );
        // Not a `self` target → ignored.
        assert!(extract_mixin_self_targets("Mixin(other, FooMixin)").is_empty());
        assert!(extract_mixin_self_targets("Mixin(selfish, FooMixin)").is_empty());
        // `CreateFromMixins` must not be matched as `Mixin`.
        assert!(extract_mixin_self_targets("CreateFromMixins(self, FooMixin)").is_empty());
        // A complex (dotted/call) argument ends the arg list without a false name.
        assert!(extract_mixin_self_targets("Mixin(self, ns.FooMixin)").is_empty());
        // Realistic multi-line script body.
        assert_eq!(
            extract_mixin_self_targets("\n  Mixin(self, FooMixin)\n  self:OnLoad()\n"),
            vec!["FooMixin"]
        );
    }

    #[test]
    fn mixin_augment_emitted_without_parent_key_fields() {
        // A mixin on a frame with no parentKey fields should still get an augment
        // (for the frame type parent) so mixin methods can call Frame methods
        let r = scan(r#"
            <Ui>
                <Frame name="EmptyFrame" virtual="true" mixin="EmptyMixin" />
            </Ui>
        "#);
        assert_eq!(r.mixin_augments.len(), 1);
        let aug = &r.mixin_augments[0];
        assert_eq!(aug.name, "EmptyMixin");
        assert!(aug.fields.is_empty());
        assert_eq!(aug.parents, vec!["Frame"]);
    }

    #[test]
    fn xml_bound_names_collects_mixins() {
        let r = scan(r#"
            <Ui>
                <Frame name="F1" virtual="true" mixin="MixA" secureMixin="SecMix" />
                <Button name="F2" virtual="true" mixin="MixB" />
            </Ui>
        "#);
        assert!(r.xml_bound_names.contains("MixA"));
        assert!(r.xml_bound_names.contains("SecMix"));
        assert!(r.xml_bound_names.contains("MixB"));
    }

    #[test]
    fn xml_bound_names_skips_invalid_mixin_names() {
        // Malformed or glob-bearing mixin attribute values must not leak into
        // the allowed-globals set — a value like "*" would otherwise become a
        // pattern matching every global and suppress all diagnostics.
        let r = scan(r#"
            <Ui>
                <Frame name="F1" virtual="true" mixin="ValidMixin" />
                <Frame name="F2" virtual="true" mixin="*" />
                <Frame name="F3" virtual="true" mixin="Bad-Name" />
                <Frame name="F4" virtual="true" secureMixin="Has?Glob" />
            </Ui>
        "#);
        assert!(r.xml_bound_names.contains("ValidMixin"));
        assert!(!r.xml_bound_names.contains("*"));
        assert!(!r.xml_bound_names.contains("Bad-Name"));
        assert!(!r.xml_bound_names.contains("Has?Glob"));
    }

    #[test]
    fn xml_bound_names_collects_handler_functions() {
        let r = scan(r#"
            <Ui>
                <Frame name="TestFrame" virtual="true">
                    <Scripts>
                        <OnClick function="TestFrame_OnClick"/>
                        <OnLoad function="TestFrame_OnLoad"/>
                    </Scripts>
                </Frame>
            </Ui>
        "#);
        assert!(r.xml_bound_names.contains("TestFrame_OnClick"));
        assert!(r.xml_bound_names.contains("TestFrame_OnLoad"));
    }

    #[test]
    fn xml_bound_names_skips_invalid_handler_names() {
        let r = scan(r#"
            <Ui>
                <Frame name="F" virtual="true">
                    <Scripts>
                        <OnClick function="Valid_Handler"/>
                        <OnLoad function="!invalid"/>
                    </Scripts>
                </Frame>
            </Ui>
        "#);
        assert!(r.xml_bound_names.contains("Valid_Handler"));
        assert!(!r.xml_bound_names.contains("!invalid"));
    }
}
