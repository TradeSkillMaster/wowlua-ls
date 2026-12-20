---@diagnostic disable: unused-local
-- Tests for XML frame/template scanning

-- Virtual template creates a class with the right parents and fields
---@type MyBaseTemplate
local base
--    ^ hover: (local) base: MyBaseTemplate {

-- parentKey children become typed fields
local bg = base.Background
--    ^ hover: (local) bg: Texture
local title = base.Title
--    ^ hover: (local) title: FontString
local content = base.ContentFrame
--    ^ hover: (local) content: Frame

-- KeyValue fields resolve to correct types
local lbl = base.label
--    ^ hover: (local) lbl: string
local cnt = base.count
--    ^ hover: (local) cnt: number
local en = base.enabled
--    ^ hover: (local) en: boolean
-- A template's `type="global"` KeyValue takes the type of the global it names
local confirm = base.confirmText
--    ^ hover: (local) confirm: string

-- Template inheriting another template gets inherited fields + own fields
---@type MyButtonTemplate
local btn
-- A special texture child without parentKey sets no key at runtime
local nt = btn.NormalTexture
--             ^ diag: undefined-field
local glow = btn.Glow
--    ^ hover: (local) glow: Texture
local fade = btn.FadeAnim
--    ^ hover: (local) fade: AnimationGroup

-- Non-virtual frame creates a global (no undefined-global)
local _pf = PlayerInfoFrame
--     ^ hover: (local) _pf: PlayerInfoFrame {

-- $parent-resolved globals exist
local _pic = PlayerInfoFrameContainer
--     ^ hover: (local) _pic: PlayerInfoFrameContainer {
local _pii = PlayerInfoFrameIcon
--     ^ hover: (local) _pii: PlayerInfoFrameIcon {

-- Intrinsic element creates proper class
---@type CustomButton
local cb
--    ^ hover: (local) cb: CustomButton

-- Intrinsic usage creates proper global
local _sb = SpecialButton
--     ^ hover: (local) _sb: SpecialButton {

-- Top-level texture template creates a class
---@type WoodTileTemplate
local wt
--    ^ hover: (local) wt: WoodTileTemplate

-- Top-level animation group template creates a class with fields
---@type FadeInTemplate
local fi
local aa = fi.AlphaAnim
--    ^ hover: (local) aa: Alpha

-- Child inheriting a template: field type uses template (not base element type),
-- since the template already inherits from the base element type.
---@type HostFrame
local host
local panel = host.Panel
--    ^ hover: (local) panel: MyBaseTemplate {
-- Template fields accessible through inherited parentKey field
local panelBg = host.Panel.Background
--    ^ hover: (local) panelBg: Texture
local panelTitle = host.Panel.Title
--    ^ hover: (local) panelTitle: FontString
-- Child with both inherits and mixin: intersection of template + mixin
local abtn = host.ActionBtn
--    ^ hover: (local) abtn: MyButtonTemplate {
-- Mixin-only child: intersection of base element type + mixin
local extra = host.Extra
--    ^ hover: (local) extra: MyBaseMixin {

-- parentArray with inherits: array element type uses template
---@type ListFrame
local lf
local items = lf.Items
--    ^ hover: (local) items: (Frame & MyBaseTemplate)[]

-- parentKey fields are visible on mixin classes: SearchMixin methods can
-- access self.InputBox / self.SearchButton without undefined-field.
---@class SearchMixin
local SearchMixin = {}

function SearchMixin:OnLoad()
    self.InputBox:SetText("")
    --   ^ hover: (field) InputBox: EditBox
    self.SearchButton:Enable()
    --   ^ hover: (field) SearchButton: Button
end

-- Nested parentKey propagation: unnamed child frames with parentKey should
-- propagate their nested fields into the parent's field type without needing
-- user @class annotations. DialogFrame.Sidebar is typed as
-- MyBaseTemplate & {ActionBtn: Button} from XML alone.
---@class DialogFrameMixin
local DialogFrameMixin = {}

function DialogFrameMixin:Init()
    -- Sidebar comes from XML parentKey, ActionBtn is a nested parentKey inside it
    self.Sidebar.ActionBtn:Enable()
    --           ^ hover: (field) ActionBtn: Button
    -- Template fields are still accessible through the base type
    self.Sidebar.Title:SetText("test")
    --           ^ hover: (field) Title: FontString
end

-- User @class overrides XML-generated field types: the XML scanner infers
-- MyPanel.Header as MyBaseTemplate, but the user's @class MyPanel defines
-- @field Header as MyPanelHeader (with additional fields like CloseBtn).
---@class MyPanelHeader : Frame
---@field CloseBtn Button

---@class MyPanel : Frame
---@field Header MyPanelHeader
MyPanelMixin = {}

function MyPanelMixin:DoSomething()
    -- self.Header should resolve to MyPanelHeader (user annotation), not
    -- MyBaseTemplate (XML-inferred type)
    local hdr = self.Header
    --    ^ hover: (local) hdr: MyPanelHeader
    self.Header.CloseBtn:Enable()
    --          ^ hover: (field) CloseBtn: Button
end

-- Leaf region elements with inherits: base region type is preserved.
-- FontString inherits a Font object, not a FontString template, so the
-- field should still be typed as FontString (not the Font object).
---@type StyledFrame
local styled
local slbl = styled.Label
--    ^ hover: (local) slbl: FontString
local sico = styled.Icon
--    ^ hover: (local) sico: Texture

-- Widget child regions and subtype elements with an explicit parentKey become
-- fields typed with the element's own class, so subtype methods resolve.
---@class WidgetChildMixin
WidgetChildMixin = {}

function WidgetChildMixin:OnLoad()
    self.Label:SetText("x")
    --   ^ hover: (field) Label: FontString
    self.Disabled:SetAlpha(0.5)
    --   ^ hover: (field) Disabled: Texture
    self.Bar.Fill:SetAlpha(1)
    --       ^ hover: (field) Fill: Texture
    self.Toggle.Check:SetAlpha(1)
    --          ^ hover: (field) Check: Texture
    self.Portrait:SetUnit("player")
    --   ^ hover: (field) Portrait: PlayerModel
    local n = self.Scene:GetNumActors()
    --             ^ hover: (field) Scene: ModelScene
    self.Pulse.Fade:SetFromAlpha(0)
    --         ^ hover: (field) Fade: Alpha
    -- Frame types only Blizzard's ScriptObject docs declare: their own methods plus
    -- the ones inherited from their UI.xsd base (Frame / Model).
    self.Web:SetPoint("CENTER")
    --   ^ hover: (field) Web: Browser
    self.Shop:OpenCheckout(1)
    --   ^ hover: (field) Shop: Checkout
    self.Offscreen:Flush()
    --   ^ hover: (field) Offscreen: OffScreenFrame
    self.Effect:ClearModel()
    --   ^ hover: (field) Effect: ModelFFX
end

-- Mixin self typed as Frame: when a mixin is referenced by mixin= on a <Frame>
-- element, the mixin inherits from Frame, so Frame methods are accessible on
-- self without false undefined-field or type-mismatch diagnostics.
---@class FrameMix
FrameMix = {}

---@param f Frame
local function takeFrame(f) end

function FrameMix:Setup()
    -- Frame method accessible on self (proves Frame parent is inherited)
    self:SetSize(100, 50)
    --   ^ hover: (method) function FrameMix:SetSize(x: uiUnit, y: uiUnit)
    -- self is assignable to Frame (no type-mismatch)
    takeFrame(self)
end

-- Mixin self typed as Button: verifies the element's specific base type
-- (Button, not just Frame) is used as the mixin's parent.
---@class BtnMix
BtnMix = {}

function BtnMix:Init()
    -- Button-specific method accessible (proves Button parent, not just Frame)
    self:Enable()
    -- Frame methods also accessible since Button inherits Frame
    self:SetSize(10, 10)
    -- self is assignable to Frame (Button extends Frame)
    takeFrame(self)
end

-- Built-in intrinsic element mixins: <ItemButton>/<EventFrame> are Blizzard
-- intrinsics not declared in this addon's XML. They must still be recognized as
-- frame elements so their mixin= names are auto-allowed (no create-global below)
-- and self inherits the element's own widget type (ItemButton / EventFrame).
---@class ItemBtnMix
ItemBtnMix = {}

function ItemBtnMix:Setup()
    -- ItemButton-specific method resolves: proves self is typed as the element's
    -- own <ItemButton> class, not a collapsed Button base — under Button this
    -- would be a false undefined-field.
    local id = self:GetItemID()
    -- inherited Button/Frame methods are accessible too
    self:Enable()
    self:SetSize(37, 37)
    takeFrame(self)
end

---@class EventFrameMix
EventFrameMix = {}

function EventFrameMix:OnLoad()
    -- Frame method accessible (EventFrame inherits Frame)
    self:SetSize(100, 100)
    takeFrame(self)
end

-- Hyphenated names should not create globals (invalid Lua identifier)
local x = InvalidFrame
--        ^ diag: undefined-global

-- XML-bound globals: mixin names referenced by mixin= in XML should not
-- trigger create-global when declared in Lua
UnreferencedMixin = {}
-- ^ diag: create-global

-- XML-bound globals: handler function names referenced by <On* function="...">
-- in XML should not trigger create-global when declared in Lua
function HandlerFrame_OnClick(self) end
function HandlerFrame_OnLoad(self) end

-- Handler functions NOT referenced in XML should still trigger create-global
function UnreferencedHandler_OnClick(self) end
-- ^ diag: create-global

-- An inline OnLoad script's members exist on the frame; a typo doesn't.
---@type ScriptedLoadTemplate
local scripted = CreateFrame("Button", nil, UIParent, "ScriptedLoadTemplate")
local scriptedLabel, scriptedToggle = scripted.label, scripted.toggle
local scriptedTypo = scripted.labl
--                            ^ diag: undefined-field

-- A handler the build can't follow (`function=`, or a function the script runs
-- on the frame) may add any member.
---@type HandlerTestFrame
local handled = CreateFrame("Frame", nil, UIParent, "HandlerTestFrame")
local fromHandler = handled.anything
---@type CalledLoadTemplate
local called = CreateFrame("Frame", nil, UIParent, "CalledLoadTemplate")
local fromCall = called.anything

-- The elements of a parentArray carry every element's KeyValues, a global one
-- as `any`.
---@type ArrayKeyValuesTemplate
local holder = CreateFrame("Frame", nil, UIParent, "ArrayKeyValuesTemplate")
for _, entry in ipairs(holder.Entries) do
    local entryID = entry.entryID
    --    ^ hover: (local) entryID: number
    local entryCaption = entry.caption
    --    ^ hover: (local) entryCaption: string
end
local firstClassID = holder.First.classID
--    ^ hover: (local) firstClassID: any

-- A frame's own mixins win a method its intrinsic's mixin or an inherited
-- template's also defines, and of its own, the last one applied wins:
-- `secureMixin` after `mixin`, a list's later entries after its earlier ones.
---@class OrderSlotMixin
OrderSlotMixin = {}
---@return boolean
function OrderSlotMixin:GetSlotState() return false end

---@class OrderBaseMixin
OrderBaseMixin = {}
---@return boolean
function OrderBaseMixin:GetState() return false end
---@return number
function OrderBaseMixin:GetCount() return 0 end

---@class OrderFirstMixin
OrderFirstMixin = {}
---@return string
function OrderFirstMixin:GetState() return "" end
---@return string
function OrderFirstMixin:GetLabel() return "" end

---@class OrderLastMixin
OrderLastMixin = {}
---@return number
function OrderLastMixin:GetLabel() return 1 end
---@return string
function OrderLastMixin:GetSlotState() return "" end

---@type OrderTemplate
local ordered = CreateFrame("Button", nil, UIParent, "OrderTemplate")
local orderState = ordered:GetState()
--    ^ hover: (local) orderState: string
local orderSlotState = ordered:GetSlotState()
--    ^ hover: (local) orderSlotState: string
local orderLabel = ordered:GetLabel()
--    ^ hover: (local) orderLabel: number
local orderCount = ordered:GetCount()
--    ^ hover: (local) orderCount: number
-- The button's own widget type still types its script handlers.
ordered:SetScript("OnClick", function(_, mouseButton, down) print(mouseButton, down) end)
--                                       ^ hover: (param) mouseButton: string
