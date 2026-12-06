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
