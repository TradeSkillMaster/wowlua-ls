---@diagnostic disable: create-global
local _, ns = ...

-- A local copy of a local mixin, with methods of its own, exported through the
-- namespace and as a global: other files read its own methods and the mixin's.
local LayoutBase = {}
function LayoutBase:Init(kind) self.kind = kind end
function LayoutBase:GetKind() return "base" end

local ListLayout = CreateFromMixins(LayoutBase)
function ListLayout:Init() self.items = {} end
function ListLayout:GetItems() return self.items end

ns.ListLayout = ListLayout
CrossListLayoutMixin = ListLayout

-- A function defining a member on the frame it creates and returning it, kept in
-- a file-level local: other files read the frame with that member.
local sidebar
local function BuildSidebar(parent)
    local panel = CreateFrame("Frame", nil, parent)
    function panel.Collapse() end
    return panel
end
function ns.Sidebar(parent)
    sidebar = sidebar or BuildSidebar(parent)
    return sidebar
end

-- A function defined through a nested table of a copy is that shared table's: the
-- copy itself still crosses with the members it reads from the table it copies.
local HandlerBase = { Handlers = {} }
function HandlerBase:Kind() return "k" end
local HandlerCopy = CreateFromMixins(HandlerBase)
function HandlerCopy.Handlers.OnClick() return 1 end
ns.HandlerCopy = HandlerCopy

-- A factory's own file shows what it defines on the frame it returns, as other
-- files read it.
function ns.MakeSlider(parent)
--          ^ hover: (field) function MakeSlider(parent)\n-> Frame & { GetValue: fun(self: Frame): number }
    local holder = CreateFrame("Frame", nil, parent)
    function holder:GetValue() return 1 end
    return holder
end
