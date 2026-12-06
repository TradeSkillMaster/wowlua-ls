local _, ns = ...

local kind = ns.ListLayout:GetKind()
--    ^ hover: (local) kind: string
local items = ns.ListLayout:GetItems()
--    ^ hover: (local) items: table

local layout = CreateAndInitFromMixin(CrossListLayoutMixin)
local kind2 = layout:GetKind()
--    ^ hover: (local) kind2: string
local items2 = layout:GetItems()
--    ^ hover: (local) items2: table
print(kind, items, kind2, items2)

local sidebar = ns.Sidebar(UIParent)
sidebar.Collapse()
--      ^ hover: (field) Collapse: fun()

local handlerKind = ns.HandlerCopy:Kind()
--    ^ hover: (local) handlerKind: string
local sliderValue = ns.MakeSlider(UIParent):GetValue()
--    ^ hover: (local) sliderValue: number
print(handlerKind, sliderValue)

-- Methods defined on the result of another file's factory stay on that result.
local module = ns.NewModule("A")
function module:OnEvent(event)
--              ^ hover: (method) function CrossModule:OnEvent(event)\n-> number  def: local 27:10
    return 1
end
local handled = module:OnEvent("E")
--                     ^ hover: (method) function CrossModule:OnEvent(event)\n-> number  def: local 27:10
--    ^ hover: (local) handled: number

local widget = ns.NewWidget("W")
function widget:OnClick() return "c" end
local clicked = widget:OnClick()
--    ^ hover: (local) clicked: string
--                     ^ def: local 36:10

local record = ns.NewRecord("R")
function record:Describe() return self.name end
local described = record:Describe()
--    ^ hover: (local) described: any
--                       ^ def: local 42:10
print(handled, clicked, described)

-- Passing the module where its class is expected writes nothing into the class,
-- and neither do fields written through it: they are the module's own.
---@param self CrossModule
local function Announce(self) return self.name end
function module:OnStart() Announce(self); self.started = true end
Announce(module)
module.OnStop = module.OnStart

-- The fields another file's factory writes on the frame it returns cross with it.
local button = ns.NewLabelButton(UIParent)
function button:OnLabelClick() return self.label end
local label = button.label
--    ^ hover: (local) label: string
local clickedLabel = button:OnLabelClick()
--    ^ hover: (local) clickedLabel: string
print(label, clickedLabel)
