---@diagnostic disable: unused-local, unused-function
-- The widget types AceGUI itself registers.

local AceGUI = LibStub("AceGUI-3.0")

-- A widget's sub-frames are how an addon customizes it: AceGUI has no accessors
-- for them.
local edit = AceGUI:Create("EditBox")
edit.editbox:SetMaxLetters(10)
edit.label:SetText("Name")
local check = AceGUI:Create("CheckBox")
check.text:SetTextColor(1, 0.82, 0)
local multi = AceGUI:Create("MultiLineEditBox")
multi.editBox:SetText("")
--    ^ hover: (field) editBox: EditBox
local tree = AceGUI:Create("TreeGroup")
tree:RefreshTree(true)
local frame = AceGUI:Create("Frame")
frame.frame:SetFrameStrata("DIALOG")
frame.titletext:SetText("Title")
local scroll = AceGUI:Create("ScrollFrame")
scroll.scrollframe:SetPoint("TOPLEFT")
scroll:FixScroll()
local dropdown = AceGUI:Create("Dropdown")
dropdown.pullout:Close()
-- An InteractiveLabel is a Label with a highlight added.
local interactive = AceGUI:Create("InteractiveLabel")
interactive.label:SetTextColor(1, 1, 1)
interactive.image:SetTexCoord(0, 1, 0, 1)

-- Mistakes on them are still mistakes.
local label = AceGUI:Create("Label")
label:SetTitle("x")
--    ^ diag: undefined-field
label:SetText(label)
--            ^ diag: type-mismatch
edit.editbox:Bogus()
--           ^ diag: undefined-field
local typo = AceGUI:Create("Lable")
--                         ^ diag: type-mismatch

-- AceGUI upper-cases a layout name before looking it up.
local group = AceGUI:Create("SimpleGroup")
group:SetLayout("flow")
group:SetLayout("Fill")
group:SetLayout("Flwo")
--              ^ diag: type-mismatch

-- Every widget has the `OnAcquire` AceGUI calls when it hands one out.
local onAcquire = label.OnAcquire

-- The dropdown's own pullout and item widgets.
local pullout = AceGUI:Create("Dropdown-Pullout")
--    ^ hover: (local) pullout: AceGUIDropdownPullout {
local toggle = AceGUI:Create("Dropdown-Item-Toggle")
toggle:SetText("Option")
toggle:SetValue(true)
pullout:AddItem(toggle)
local close = AceGUI:Create("Dropdown-Item-Execute")
close:SetText(CLOSE)
close:SetValue(true)
--    ^ diag: undefined-field
pullout:AddItem(close)
local menu = AceGUI:Create("Dropdown-Item-Menu")
menu:SetMenu(pullout)
pullout:Open("TOPLEFT", dropdown.frame, "BOTTOMLEFT", 0, 0)
for _, item in pullout:IterateItems() do
    item:SetDisabled(false)
end
pullout:Close()
pullout:Clear()

-- A layout sizes a child by these, which the code adding it sets.
scroll.width = "fill"
scroll.height = "fill"
group.width = nil
print(scroll.width)
--           ^ hover: (field) width: string | number | false | nil
