---@diagnostic disable: unused-local

-- What is defined through a local holding a call's result belongs to the object
-- the call returns, as through a field holding one (`R.f = Call()`): a derived
-- mixin (`local ListLayout = CreateFromMixins(LayoutBase)`) holds its own
-- methods and fields, and reads the rest from the mixin it copies.

local LayoutBase = {}
function LayoutBase:Init(kind) self.kind = kind end
function LayoutBase:GetKind() return "base" end

local ListLayout = CreateFromMixins(LayoutBase)
function ListLayout:Init() self.items = {} end
function ListLayout:GetItems() return self.items end

-- The base keeps its own members only.
LayoutBase:Init("list")
--         ^ hover: (method) function Init(kind)  comp: GetKind, Init
local baseKind = LayoutBase.kind
--                          ^ comp: GetKind, Init, kind

-- The derived table has its own methods and fields, and the base's through it.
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

-- A class mixin: the copy is a value of the class, with what is defined through
-- it, and the class keeps its own members.
---@class PanelBase
local PanelBase = {}
function PanelBase:Show() end

local DetailPanel = CreateFromMixins(PanelBase)
function DetailPanel:Refresh() self.rows = {} end
-- `self` in its methods is the copy too, with the methods defined on it.
function DetailPanel:Reload()
    self:Show()
    self:Refresh()
    --   ^ comp: Refresh, Reload, Show
    return self.rows
end

DetailPanel:Show()
DetailPanel:Refresh()
local rows = DetailPanel:Reload()
--    ^ hover: (local) rows: table
PanelBase:Refresh()
--        ^ diag: undefined-field
local baseRows = PanelBase.rows
--                         ^ diag: undefined-field

-- Copies of a built-in mixin, at file level and in a function: what is defined
-- on them doesn't join the mixin.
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

-- A constructor writing its instance's fields, defining nothing through it:
-- the fields are the class's, where its methods read them through `self`.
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

-- A field only the copy writes is the copy's, as with `---@class ListPanel :
-- ContentPanel`: the base's method reading it doesn't see it.
---@class ContentPanel
local ContentPanel = {}
function ContentPanel:Refresh()
    self.content:Show()
    --   ^ diag: undefined-field
end
local ListPanel = CreateFromMixins(ContentPanel)
function ListPanel:Init(parent)
    self.content = CreateFrame("Frame", nil, parent)
end
function ListPanel:Reveal()
    self.content:Show()
    --   ^ hover: (field) content: Frame {
end

-- So does a constructor defining a method on the instance: what it writes
-- through the instance is the instance's.
---@class Timer
local Timer = {}
function Timer:Remaining() return self.duration end
--                                     ^ diag: undefined-field
function Timer.New(duration)
    local timer = CreateFromMixins(Timer)
    timer.duration = duration or 0
    function timer:OnExpire() return self.duration end
    return timer
end
local expiry = Timer.New(5):OnExpire()
--    ^ hover: (local) expiry: number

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

-- Any function copying a table works the same, without annotations.
local Lib = {}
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
local area = Square:Area()
--    ^ hover: (local) area: number

-- A local initialized by another holding the call reaches the same object.
local SquareAlias = Square
function SquareAlias:Diagonal() return 1.5 end
local diagonal = Square:Diagonal()
--    ^ hover: (local) diagonal: number

-- A frame: a method defined on one isn't every frame's.
local frame = CreateFrame("Frame")
function frame:OnFrameEvent() end
frame:OnFrameEvent()
local otherFrame = CreateFrame("Frame")
otherFrame:OnFrameEvent()
--         ^ diag: undefined-field

-- A copy of a table whose type is unknown here (a parameter): what is defined
-- through it is still its own.
local function MakeCopy(base)
    local copy = CreateFromMixins(base)
    function copy:Extra() return 1 end
    local extra = copy:Extra()
    --    ^ hover: (local) extra: number
    return copy
end

-- Hover on a copy lists what it holds and what it reads from the table it copies.
local function GetConfig() return { width = 1, title = "t" } end
local config = GetConfig()
function config:Validate() return self.width > 0 end
local shownConfig = config
--    ^ hover: (local) shownConfig: {\n  Validate: fun(self: table): boolean,\n  title: string,\n  width: number\n}

-- A write through a frame a function defines methods on, mixes a class into and
-- returns lands on that frame, not on every value of the mixed-in class.
local function BuildSearchBox(parent)
    local box = CreateFrame("Frame", nil, parent)
    Mixin(box, CallbackRegistryMixin)
    function box:GetQuery() return "" end
    return box
end
local searchBox = BuildSearchBox(UIParent)
searchBox.scrollable = true
local scrollable = searchBox.scrollable
--    ^ hover: (local) scrollable: true

-- A function returning a placeholder table or a frame with a mixin: a method
-- defined on its result stays on it, beside what the frame and mixin hold.
local HighlightMixin = {}
function HighlightMixin:Highlight() return "h" end
local function BuildRow(parent)
    if not parent then return {} end
    return Mixin(CreateFrame("Frame", nil, parent), HighlightMixin)
end
local row = BuildRow(UIParent)
function row:Select() return 2 end
local selected = row:Select()
--    ^ hover: (local) selected: number
local highlighted = row:Highlight()
--    ^ hover: (local) highlighted: string
row:SetAlpha(0.5)
-- A member none of the tables it reads from has is still a typo.
row:SetAlphaa(0.5)
--  ^ diag: undefined-field
local missing = row.missing
--                  ^ diag: undefined-field

-- A function returning a placeholder table or an instance of a class: a method
-- defined on the result is its own, so passing it where the class is expected
-- writes nothing into the class.
---@class Encounter
---@field id number
local EncounterPrototype = {}
function EncounterPrototype:IsActive() return true end
local function NewEncounter(id)
    if id == 0 then return {} end
    ---@class Encounter
    local encounter = setmetatable({ id = id }, { __index = EncounterPrototype })
    return encounter
end
---@param self Encounter
local function ResetEncounter(self) return self:IsActive() end
local encounter = NewEncounter(1)
function encounter:OnPull() return ResetEncounter(self) end
ResetEncounter(encounter)
local pulled = encounter:OnPull()
--    ^ hover: (local) pulled: true
