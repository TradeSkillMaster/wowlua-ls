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

-- A factory returning a placeholder table or an instance of a class: other files
-- define methods on the module they get, which stay on it.
local modulePrototype = {}
function modulePrototype:Enable() return true end
function ns.NewModule(name)
    if name == "placeholder" then return {} end
    ---@class CrossModule
    ---@field name string
    local module = setmetatable({ name = name }, { __index = modulePrototype })
    return module
end

-- So does one returning a record or such an instance, or one of two records.
function ns.NewWidget(name)
    if name == "placeholder" then return { placeholder = true } end
    ---@class CrossWidget
    local widget = setmetatable({ name = name }, { __index = modulePrototype })
    return widget
end
function ns.NewRecord(name)
    if name == "placeholder" then return {} end
    return { name = name }
end

-- A factory returning a placeholder table or a frame it writes a field on: the
-- field crosses with the frame.
function ns.NewLabelButton(parent)
--          ^ hover: (field) function NewLabelButton(parent)\n-> table | Button & { label: string }
    if not parent then return {} end
    local button = CreateFrame("Button", nil, parent)
    button.label = "x"
    return button
end
