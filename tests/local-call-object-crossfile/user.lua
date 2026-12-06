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
