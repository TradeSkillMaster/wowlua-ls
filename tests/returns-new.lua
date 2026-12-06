---@diagnostic disable: unused-local

-- `CreateFromMixins` and `CreateAndInitFromMixin` return a new table holding
-- their mixins' fields (`@returns-new`): a method defined through a local
-- holding one is that table's, not the mixin's it copies.

local LayoutBase = {}
function LayoutBase:Init(kind) self.kind = kind end
function LayoutBase:GetKind() return "base" end

local ListLayout = CreateFromMixins(LayoutBase)
function ListLayout:Init() self.items = {} end
function ListLayout:GetItems() return self.items end

-- The base keeps its own members only.
LayoutBase:Init("list")
--         ^ hover: (method) function Init(kind)  comp: GetKind, Init

-- The derived table has its own methods, and the base's through it.
ListLayout:Init()
--         ^ hover: (method) function Init()  comp: Count, GetItems, GetKind, Init
local kind = ListLayout:GetKind()
--    ^ hover: (local) kind: string
local items = ListLayout:GetItems()
--    ^ hover: (local) items: table

-- `self` in its methods is the derived table.
function ListLayout:Count()
    return #self.items + #self:GetKind()
    --             ^ hover: (field) items: table
end

-- An instance made from it has both.
local function CreateListLayout()
    return CreateAndInitFromMixin(ListLayout)
end
local layout = CreateListLayout()
local count = layout:Count()
--    ^ hover: (local) count: number
local kind2 = layout:GetKind()
--    ^ hover: (local) kind2: string

-- A class mixin: the copy is a value of the class, with the methods defined
-- through it, and the class keeps its own.
---@class PanelBase
local PanelBase = {}
function PanelBase:Show() end

local DetailPanel = CreateFromMixins(PanelBase)
function DetailPanel:Refresh() end
-- `self` in its methods is the copy too, with the methods defined on it.
function DetailPanel:Reload()
    self:Show()
    self:Refresh()
    --   ^ comp: Refresh, Reload, Show
end

DetailPanel:Show()
DetailPanel:Refresh()
PanelBase:Refresh()
--        ^ diag: undefined-field

-- Copies of a built-in mixin, at file level and in a function: the methods
-- defined on them don't join the mixin.
local formatter = CreateFromMixins(SecondsFormatterMixin)
function formatter:FormatShort(seconds) return self:Format(seconds) end

local function CreateFormatter()
    local inner = CreateFromMixins(SecondsFormatterMixin)
    function inner:FormatLong(seconds) return self:Format(seconds) end
    return inner
end

SecondsFormatterMixin:FormatShort(1)
--                    ^ diag: undefined-field
SecondsFormatterMixin:FormatLong(1)
--                    ^ diag: undefined-field
formatter:FormatShort(1)
CreateFormatter():FormatLong(1)

-- Several mixins: a method defined through the copy joins it, beside the rest.
local SortMixin = {}
function SortMixin:Sort() return true end

local SortedList = CreateFromMixins(LayoutBase, SortMixin)
function SortedList:Top() return 1 end
local sorted = SortedList:Sort()
--    ^ hover: (local) sorted: true
local top = SortedList:Top()
--    ^ hover: (local) top: number
SortMixin:Sort()
--        ^ comp: Sort

-- A constructor writing its instance's fields keeps them on the class's view,
-- where its methods read them through `self`, and returns the class.
---@class Counter
local Counter = {}
function Counter.Create(start)
    local obj = CreateFromMixins(Counter)
    obj.value = start or 0
    return obj
end
function Counter:Get() return self.value end
--                                  ^ hover: (field) value: number
local counter = Counter.Create(1)
--    ^ hover: (local) counter: Counter

-- The constructor also defining a method on the instance: the fields it writes
-- still land on the class's view, so the class's methods read them.
---@class Timer
local Timer = {}
function Timer:Remaining() return self.duration end
--                                     ^ hover: (field) duration: number
function Timer.New(duration)
    local timer = CreateFromMixins(Timer)
    timer.duration = duration or 0
    function timer:OnExpire() end
    return timer
end
local remaining = Timer.New(5):Remaining()
--    ^ hover: (local) remaining: number

-- A mixin chosen at run time: the copy reads either's methods, and holds its own.
---@class RetailLayout
local RetailLayout = {}
function RetailLayout:Spacing() return 2 end
---@class ClassicLayout
local ClassicLayout = {}
function ClassicLayout:Spacing() return 4 end
local ChosenLayout = CreateFromMixins(math.random() > 0.5 and RetailLayout or ClassicLayout)
function ChosenLayout:Padding() return "p" end
local padding = ChosenLayout:Padding()
--    ^ hover: (local) padding: string
local spacing = ChosenLayout:Spacing()
--    ^ hover: (local) spacing: number

-- Data a copy's method writes through `self` is read by the methods it copies.
---@class ContentPanel
local ContentPanel = {}
function ContentPanel:Refresh()
    self.content:Show()
    --   ^ hover: (field) content: Frame {
end
local ListPanel = CreateFromMixins(ContentPanel)
function ListPanel:Init(parent)
    self.content = CreateFrame("Frame", nil, parent)
end

-- A copy function reached through a table field.
local Lib = {}
---@generic T
---@param base T
---@return T
---@returns-new
function Lib.Copy(base) return CreateFromMixins(base) end
---@class Shape
local Shape = {}
function Shape:Area() return 0 end
local Square = Lib.Copy(Shape)
function Square:Side() return 1 end
Shape:Side()
--    ^ diag: undefined-field
local side = Square:Side()
--    ^ hover: (local) side: number
