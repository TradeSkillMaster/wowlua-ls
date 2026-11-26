---@meta _
-- `AceGUI:RegisterLayout` and `AceGUI:GetLayout` upper-case the layout name.
---@alias (case-insensitive) AceGUILayoutType
---|"Flow"
---|"List"
---|"Fill"
---|"Table"

---@alias AceGUIWidgetType
---|"BlizOptionsGroup"
---|"Button"
---|"CheckBox"
---|"ColorPicker"
---|"Dropdown"
---|"EditBox"
---|"Heading"
---|"Icon"
---|"InteractiveLabel"
---|"Keybinding"
---|"Label"
---|"MultiLineEditBox"
---|"Slider"
---|"Dropdown-Pullout"
---|"Dropdown-Item-Toggle"
---|"Dropdown-Item-Header"
---|"Dropdown-Item-Execute"
---|"Dropdown-Item-Menu"
---|"Dropdown-Item-Separator"

---@alias AceGUIContainerType
---|"DropdownGroup"
---|"Frame"
---|"InlineGroup"
---|"ScrollFrame"
---|"SimpleGroup"
---|"TabGroup"
---|"TreeGroup"
---|"Window"

---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0)
---@class AceGUI-3.0
---@field tooltip GameTooltip
local AceGUI = {}

---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-2)
function AceGUI:ClearFocus() end

---@overload fun(self, type: "BlizOptionsGroup"): AceGUIBlizOptionsGroup
---@overload fun(self, type: "Button"): AceGUIButton
---@overload fun(self, type: "CheckBox"): AceGUICheckBox
---@overload fun(self, type: "ColorPicker"): AceGUIColorPicker
---@overload fun(self, type: "Dropdown"): AceGUIDropdown
---@overload fun(self, type: "EditBox"): AceGUIEditBox
---@overload fun(self, type: "Heading"): AceGUIHeading
---@overload fun(self, type: "Icon"): AceGUIIcon
---@overload fun(self, type: "InteractiveLabel"): AceGUIInteractiveLabel
---@overload fun(self, type: "Keybinding"): AceGUIKeybinding
---@overload fun(self, type: "Label"): AceGUILabel
---@overload fun(self, type: "MultiLineEditBox"): AceGUIMultiLineEditBox
---@overload fun(self, type: "Slider"): AceGUISlider
---@overload fun(self, type: "Dropdown-Pullout"): AceGUIDropdownPullout
---@overload fun(self, type: "Dropdown-Item-Toggle"): AceGUIDropdownItemToggle
---@overload fun(self, type: "Dropdown-Item-Header"): AceGUIDropdownItemHeader
---@overload fun(self, type: "Dropdown-Item-Execute"): AceGUIDropdownItemExecute
---@overload fun(self, type: "Dropdown-Item-Menu"): AceGUIDropdownItemMenu
---@overload fun(self, type: "Dropdown-Item-Separator"): AceGUIDropdownItemSeparator
---@overload fun(self, type: "DropdownGroup"): AceGUIDropdownGroup
---@overload fun(self, type: "Frame"): AceGUIFrame
---@overload fun(self, type: "InlineGroup"): AceGUIInlineGroup
---@overload fun(self, type: "ScrollFrame"): AceGUIScrollFrame
---@overload fun(self, type: "SimpleGroup"): AceGUISimpleGroup
---@overload fun(self, type: "TabGroup"): AceGUITabGroup
---@overload fun(self, type: "TreeGroup"): AceGUITreeGroup
---@overload fun(self, type: "Window"): AceGUIWindow
---@param type AceGUIWidgetType|AceGUIContainerType
---@return AceGUIWidget
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-3)
function AceGUI:Create(type) end

---@param Name AceGUILayoutType
---@return function
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-4)
function AceGUI:GetLayout(Name) end

---@param type string
---@return number
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-5)
function AceGUI:GetNextWidgetNum(type) end

---@param type string
---@return number
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-6)
function AceGUI:GetWidgetCount(type) end

---@param type string
---@return number
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-7)
function AceGUI:GetWidgetVersion(type) end

--- Turns the table a widget constructor builds into a container: gives it the
--- widget and container base methods (`AddChild`, `SetLayout`, …) and returns it.
---@generic T: table
---@param widget T
---@return T & AceGUIContainer
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-8)
function AceGUI:RegisterAsContainer(widget) end

--- Turns the table a widget constructor builds into a widget: gives it the widget
--- base methods (`SetWidth`, `SetCallback`, …) and returns it.
---@generic T: table
---@param widget T
---@return T & AceGUIWidget
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-9)
function AceGUI:RegisterAsWidget(widget) end

---@param Name string
---@param LayoutFunc fun(content: Frame, children: AceGUIWidget[])
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-10)
function AceGUI:RegisterLayout(Name, LayoutFunc) end

---@param Name string
---@param Constructor function
---@param Version number
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-11)
function AceGUI:RegisterWidgetType(Name, Constructor, Version) end

---@param widget AceGUIWidget
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-12)
function AceGUI:Release(widget) end

---@param widget AceGUIWidget
---[Documentation](https://www.wowace.com/projects/ace3/pages/api/ace-gui-3-0#title-13)
function AceGUI:SetFocus(widget) end

---@meta _
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets)
---@class AceGUIWidget
---@field public type string
---@field public frame Frame&{obj: self}
---@field public userdata table
---@field public OnRelease? fun(self: self)
---@field public OnWidthSet? fun(self: self, width: number)
---@field public OnHeightSet? fun(self: self, height: number)
---@field public LayoutFinished? fun(self: self, width: number, height: number)
---@field protected events table<string,function>
---@field protected width? string|number
---@field protected height? string|number
local AceGUIWidget = {}

---@param name string
---@param func function
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-1)
function AceGUIWidget:SetCallback(name, func) end

---@param width number
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-2)
function AceGUIWidget:SetWidth(width) end

---@param width number
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-3)
function AceGUIWidget:SetRelativeWidth(width) end

---@param height number
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-4)
function AceGUIWidget:SetHeight(height) end

---@return boolean
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-5)
function AceGUIWidget:IsVisible() end

---@return boolean
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-6)
function AceGUIWidget:IsShown() end

---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-7)
function AceGUIWidget:Release() end

---@param point FramePoint
---@param relativeTo Region|string
---@param relativePoint string
---@param ofsx? number
---@param ofsy? number
---@overload fun(self, point: FramePoint, relativeTo: Region|string, ofsx?: number, ofsy?: number)
---@overload fun(self, point: FramePoint, ofsx?: number, ofsy?: number)
---[Documentation](https://warcraft.wiki.gg/wiki/API_Region_SetPoint)
function AceGUIWidget:SetPoint(point, relativeTo, relativePoint, ofsx, ofsy) end

---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-9)
function AceGUIWidget:ClearAllPoints() end

---@return number
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-10)
function AceGUIWidget:GetNumPoints() end

---@param index number
---@return string point
---@return Region relativeTo
---@return string relativePoint
---@return number xOfs
---@return number yOfs
---[Documentation](https://warcraft.wiki.gg/wiki/API_Region_GetPoint)
function AceGUIWidget:GetPoint(index) end

---@return table
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-12)
function AceGUIWidget:GetUserDataTable() end

---@param key any
---@param value any
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-13)
function AceGUIWidget:SetUserData(key, value) end

---@param key any
---@return any
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-14)
function AceGUIWidget:GetUserData(key) end

---@param isFull boolean
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-15)
function AceGUIWidget:SetFullHeight(isFull) end

---@return boolean
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-16)
function AceGUIWidget:IsFullHeight() end

---@param isFull boolean
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-17)
function AceGUIWidget:SetFullWidth(isFull) end

---@return boolean
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-1-18)
function AceGUIWidget:IsFullWidth() end

---@param parent Region|string|nil
function AceGUIWidget:SetParent(parent) end

---@param name string
function AceGUIWidget:Fire(name, ...) end

---@return boolean
function AceGUIWidget:IsReleasing() end

--- Resets the widget when `AceGUI:Create` hands it out. Every widget type
--- defines it: `Create` raises an error for one that doesn't.
function AceGUIWidget:OnAcquire() end

---@meta _
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets)
---@class AceGUIContainer : AceGUIWidget
---@field public children AceGUIWidget[]
---@field public content Frame&{obj: self}
local AceGUIContainer = {}

---@param widget AceGUIWidget
---@param beforeWidget? AceGUIWidget
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-3-1)
function AceGUIContainer:AddChild(widget, beforeWidget) end

---@param layout AceGUILayoutType
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-3-2)
function AceGUIContainer:SetLayout(layout) end

---@param flag boolean
---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-3-3)
function AceGUIContainer:SetAutoAdjustHeight(flag) end

---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-3-4)
function AceGUIContainer:ReleaseChildren() end

---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-3-5)
function AceGUIContainer:DoLayout() end

---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-3-6)
function AceGUIContainer:PauseLayout() end

---[Documentation](https://www.wowace.com/projects/ace3/pages/ace-gui-3-0-widgets#title-3-7)
function AceGUIContainer:ResumeLayout() end

function AceGUIContainer:PerformLayout() end

-- Widget types (method definitions come from vendor/Annotations/Core/Libraries/Ace3/)
--
-- The vendor widget files declare each widget's sub-frames and state `protected`.
-- AceGUI has no accessors for them, so addons customize a widget by reaching into
-- them (`editbox.editbox:SetMaxLetters(…)`, `checkbox.text:SetTextColor(…)`):
-- they're redeclared public here.

---@class AceGUIButton : AceGUIWidget
---@field public text FontString
local AceGUIButton = {}
---@class AceGUICheckBox : AceGUIWidget
---@field public checkbg Texture
---@field public check Texture
---@field public text FontString
---@field public highlight Texture
---@field public image Texture
local AceGUICheckBox = {}
---@class AceGUIColorPicker : AceGUIWidget
---@field public colorSwatch Texture
---@field public text FontString
local AceGUIColorPicker = {}
---@class AceGUIDropdown : AceGUIWidget
---@field public dropdown Frame
---@field public count number
---@field public button Button
---@field public button_cover Button
---@field public text FontString
---@field public label FontString
---@field public pullout AceGUIDropdownPullout
local AceGUIDropdown = {}
---@class AceGUIEditBox : AceGUIWidget
---@field public alignoffset number
---@field public editbox EditBox
---@field public label FontString
---@field public button Button
local AceGUIEditBox = {}
---@class AceGUIHeading : AceGUIWidget
---@field public label FontString
---@field public left Texture
---@field public right Texture
local AceGUIHeading = {}
---@class AceGUIIcon : AceGUIWidget
---@field public label FontString
---@field public image Texture
local AceGUIIcon = {}
-- AceGUI builds it from a `Label`, so it has that widget's sub-frames too.
---@class AceGUIInteractiveLabel : AceGUIWidget
---@field public label FontString
---@field public image Texture
---@field public highlight Texture
local AceGUIInteractiveLabel = {}
---@class AceGUIKeybinding : AceGUIWidget
---@field public button Button
---@field public label FontString
---@field public msgframe Frame|BackdropTemplate
---@field public alignoffset number
local AceGUIKeybinding = {}
---@class AceGUILabel : AceGUIWidget
---@field public label FontString
---@field public image Texture
local AceGUILabel = {}
---@class AceGUIMultiLineEditBox : AceGUIWidget
---@field public button Button
---@field public editBox EditBox
---@field public label FontString
---@field public labelHeight number
---@field public numlines number
---@field public scrollBar Frame
---@field public scrollBG Frame|BackdropTemplate
---@field public scrollFrame ScrollFrame
local AceGUIMultiLineEditBox = {}
---@class AceGUISlider : AceGUIWidget
---@field public label FontString
---@field public slider Slider|BackdropTemplate
---@field public lowtext FontString
---@field public hightext FontString
---@field public editbox EditBox|BackdropTemplate
---@field public alignoffset number
local AceGUISlider = {}

-- Container types

---@class AceGUIBlizOptionsGroup : AceGUIContainer
---@field public label FontString
local AceGUIBlizOptionsGroup = {}
---@class AceGUIDropdownGroup : AceGUIContainer
---@field public localstatus table
---@field public status? table
---@field public titletext FontString
---@field public dropdown AceGUIDropdown
---@field public border Frame|BackdropTemplate
local AceGUIDropdownGroup = {}
---@class AceGUIFrame : AceGUIContainer
---@field public localstatus AceGUIFrameStatus
---@field public status? AceGUIFrameStatus
---@field public titletext FontString
---@field public statustext FontString
---@field public titlebg Texture
---@field public sizer_se Frame
---@field public sizer_s Frame
---@field public sizer_e Frame
---@field public frame Frame|BackdropTemplate
local AceGUIFrame = {}
---@class AceGUIInlineGroup : AceGUIContainer
---@field public titletext FontString
local AceGUIInlineGroup = {}
---@class AceGUIScrollFrame : AceGUIContainer
---@field public localstatus AceGUIScrollFrameStatus
---@field public status? AceGUIScrollFrameStatus
---@field public scrollframe ScrollFrame
---@field public scrollbar Slider
local AceGUIScrollFrame = {}
---@class AceGUISimpleGroup : AceGUIContainer
local AceGUISimpleGroup = {}
---@class AceGUITabGroup : AceGUIContainer
---@field public num integer
---@field public localstatus AceGUITabGroupStatus
---@field public status? AceGUITabGroupStatus
---@field public alignoffset number
---@field public titletext FontString
---@field public border Frame|BackdropTemplate
---@field public borderoffset number
---@field public tabs Button[]
---@field public tablist AceGUITabGroupTab[]
local AceGUITabGroup = {}
---@class AceGUITreeGroup : AceGUIContainer
---@field public lines AceGUITreeGroupLine[]
---@field public buttons Button[]
---@field public localstatus AceGUITreeGroupStatus
---@field public status? AceGUITreeGroupStatus
---@field public filter boolean
---@field public treeframe Frame|BackdropTemplate
---@field public dragger Frame|BackdropTemplate
---@field public scrollbar Slider
---@field public border Frame|BackdropTemplate
---@field public enabletooltips boolean
local AceGUITreeGroup = {}
---@class AceGUIWindow : AceGUIContainer
---@field public status? table
---@field public localstatus table
---@field public closebutton Button
---@field public titletext FontString
---@field public title Button
---@field public sizer_se Frame
---@field public line1 Texture
---@field public line2 Texture
---@field public sizer_s Frame
---@field public sizer_e Frame
local AceGUIWindow = {}

-- The vendor files mark these `protected`, but code outside the widget calls them:
-- a scroll frame's content changes elsewhere, and a tree's owner refreshes it.

function AceGUIScrollFrame:FixScroll() end

---@param scrollToSelection? boolean
---@param fromOnUpdate? boolean
function AceGUITreeGroup:RefreshTree(scrollToSelection, fromOnUpdate) end

-- The dropdown's pullout and item widgets, which AceGUI's own
-- `AceGUIWidget-DropDown.lua` and `AceGUIWidget-DropDown-Items.lua` register.

---@alias AceGUIDropdownPulloutItem
---|AceGUIDropdownItemToggle
---|AceGUIDropdownItemHeader
---|AceGUIDropdownItemExecute
---|AceGUIDropdownItemMenu
---|AceGUIDropdownItemSeparator

--- The list a `Dropdown` opens (`Dropdown-Pullout`).
---@class AceGUIDropdownPullout : AceGUIWidget
---@field public frame Frame|BackdropTemplate
---@field public count number
---@field public items AceGUIDropdownPulloutItem[]
---@field public scrollFrame ScrollFrame
---@field public itemFrame Frame
---@field public slider Slider|BackdropTemplate
---@field public scrollStatus {scrollvalue: number, offset?: number}
---@field public maxHeight number
---@field public hideOnLeave? boolean
local AceGUIDropdownPullout = {}

--- Appends an item widget (a `Dropdown-Item-*`) to the list.
---@param item AceGUIWidget
function AceGUIDropdownPullout:AddItem(item) end

---@param point FramePoint
---@param relFrame Region|string
---@param relPoint FramePoint
---@param x number
---@param y number
function AceGUIDropdownPullout:Open(point, relFrame, relPoint, x, y) end

function AceGUIDropdownPullout:Close() end

--- Releases every item in the list.
function AceGUIDropdownPullout:Clear() end

---@return fun(table: AceGUIDropdownPulloutItem[], i?: integer): integer, AceGUIDropdownPulloutItem
---@return AceGUIDropdownPulloutItem[]
---@return integer
function AceGUIDropdownPullout:IterateItems() end

---@param val? boolean
function AceGUIDropdownPullout:SetHideOnLeave(val) end

---@param height? number
function AceGUIDropdownPullout:SetMaxHeight(height) end

---@return number
function AceGUIDropdownPullout:GetRightBorderWidth() end

---@return number
function AceGUIDropdownPullout:GetLeftBorderWidth() end

---@param value number
function AceGUIDropdownPullout:SetScroll(value) end

---@param value number
function AceGUIDropdownPullout:MoveScroll(value) end

function AceGUIDropdownPullout:FixScroll() end

--- What every `Dropdown-Item-*` widget has: AceGUI's `ItemBase`, which
--- `LibStub("AceGUI-3.0-DropDown-ItemBase").GetItemBase()` returns.
---@class AceGUIDropdownItem : AceGUIWidget
---@field public frame Button
---@field public text FontString
---@field public highlight Texture
---@field public check Texture
---@field public sub Texture
---@field public useHighlight boolean
---@field public disabled? boolean
---@field public pullout? AceGUIDropdownPullout
local AceGUIDropdownItem = {}

--- Called by the pullout the item is added to.
---@param pullout AceGUIDropdownPullout
function AceGUIDropdownItem:SetPullout(pullout) end

---@param text? string
function AceGUIDropdownItem:SetText(text) end

---@return string
function AceGUIDropdownItem:GetText() end

function AceGUIDropdownItem:Show() end

function AceGUIDropdownItem:Hide() end

---@param disabled? boolean
function AceGUIDropdownItem:SetDisabled(disabled) end

--- Called by the pullout the item is added to.
---@param func? fun(item: AceGUIDropdownItem)
function AceGUIDropdownItem:SetOnLeave(func) end

--- Called by the pullout the item is added to.
---@param func? fun(item: AceGUIDropdownItem)
function AceGUIDropdownItem:SetOnEnter(func) end

--- An item with a check mark (`Dropdown-Item-Toggle`).
---@class AceGUIDropdownItemToggle : AceGUIDropdownItem
---@field public value? boolean
local AceGUIDropdownItemToggle = {}

---@param value? boolean
function AceGUIDropdownItemToggle:SetValue(value) end

---@return boolean?
function AceGUIDropdownItemToggle:GetValue() end

--- A label that can't be selected (`Dropdown-Item-Header`).
---@class AceGUIDropdownItemHeader : AceGUIDropdownItem
local AceGUIDropdownItemHeader = {}

--- An item that fires `OnClick` (`Dropdown-Item-Execute`).
---@class AceGUIDropdownItemExecute : AceGUIDropdownItem
local AceGUIDropdownItemExecute = {}

--- An item that opens another pullout (`Dropdown-Item-Menu`).
---@class AceGUIDropdownItemMenu : AceGUIDropdownItem
---@field public submenu? AceGUIDropdownPullout
local AceGUIDropdownItemMenu = {}

---@param menu AceGUIDropdownPullout
function AceGUIDropdownItemMenu:SetMenu(menu) end

function AceGUIDropdownItemMenu:CloseMenu() end

--- A divider line (`Dropdown-Item-Separator`).
---@class AceGUIDropdownItemSeparator : AceGUIDropdownItem
local AceGUIDropdownItemSeparator = {}
