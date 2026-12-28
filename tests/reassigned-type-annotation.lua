---@diagnostic disable: unused-local, unused-function, create-global
-- A `---@type` on an assignment to a variable types the value written, as on a
-- declaration.

---@class ReassignedIcon : Frame
---@field label string

---@param icon ReassignedIcon
local function take(icon) end

---@param cached ReassignedIcon?
local function getIcon(cached)
    ---@type ReassignedIcon
    local icon = cached
    if not icon then
        ---@type ReassignedIcon
        icon = CreateFrame("Frame")
        local label = icon.label
        --    ^ hover: (local) label: string
        take(icon)
    end
    take(icon)
    icon = CreateFrame("Frame")
    --     ^ diag: assign-type-mismatch
end

local plain
---@type ReassignedIcon
plain = CreateFrame("Frame")
take(plain)
plain = CreateFrame("Frame") ---@type ReassignedIcon
take(plain)
plain = CreateFrame("Frame")
take(plain)
--   ^ diag: type-mismatch

-- The type written still has to fit the variable's.
---@type string
local name = "x"
---@type number
name = tonumber("5")
--     ^ diag: assign-type-mismatch

-- A list of types goes by position.
local first, second
first, second = CreateFrame("Frame"), nil ---@type ReassignedIcon, string
take(first)
local secondCopy = second
--    ^ hover: (local) secondCopy: string

-- A table literal still has to hold what its type declares.
---@class ReassignedRecord
---@field count number
---@type ReassignedRecord
local record = { count = 1 }
---@type ReassignedRecord
record = { count = "1" }
--       ^ diag: assign-type-mismatch

-- A global, read in its own file.
---@type table<string, number>
ReassignedMap = {}
ReassignedMap.x = 1
ReassignedMap.x = "s"
--                ^ diag: field-type-mismatch
ReassignedMap[1] = 1
--            ^ diag: field-type-mismatch
local mapValue = ReassignedMap[tostring(1)]
--    ^ hover: (local) mapValue: number
-- A bare `table` says less than the literal.
---@type table
ReassignedTable = { version = 1 }
local version = ReassignedTable.version
--    ^ hover: (local) version: number

-- `Mixin` on an element leaves the list, or the field holding it, as it was.
---@class ReassignedMixin
local ReassignedMixin = {}
function ReassignedMixin:Setup() end
---@type Frame[]
local frames = {}
Mixin(frames[1], ReassignedMixin)
local framesCopy = frames
--    ^ hover: (local) framesCopy: Frame[]
---@class ReassignedHolder
---@field frames Frame[]
local Holder = {}
function Holder:Fill()
    Mixin(self.frames[1], ReassignedMixin)
    local held = self.frames
    --    ^ hover: (local) held: Frame[]
end

-- `table` as a class's parent is the type, not the `table` library.
---@class ReassignedOptions : table
---@field width number
---@class ReassignedOuter : table
---@field options ReassignedOptions
---@type ReassignedOptions
local options = { width = 1 }
---@type ReassignedOuter
local outer = { options = { width = 1 } }
---@param o ReassignedOptions
local function configure(o) end
configure({ width = 1 })
configure({})
--        ^ diag: type-mismatch
print(options.concat)
--            ^ diag: undefined-field
for key in pairs(options) do print(key) end

-- A variable no declaration types holds the literals written under a `---@type` to it.
local undeclared
---@type ReassignedRecord
undeclared = { count = "1" }
--           ^ diag: assign-type-mismatch
---@type ReassignedRecord
undeclared = { count = 1 }
---@type ReassignedRecord
undeclared = {}
---@type ReassignedRecord[]
undeclared = { { count = "1" } }
--           ^ diag: assign-type-mismatch
---@type ReassignedRecord
ReassignedGlobalRecord = { count = "1" }
--                       ^ diag: assign-type-mismatch

-- A bare `table` over a saved variable's default, or nilable.
---@type table
ReassignedSaved = ReassignedSaved or { version = 1 }
local savedVersion = ReassignedSaved.version
--    ^ hover: (local) savedVersion: number
---@type table?
ReassignedNilable = { version = 1 }
local nilableVersion = ReassignedNilable.version
--    ^ hover: (local) nilableVersion: number
---@type table
ReassignedFrame = CreateFrame("Frame")
local frameName = ReassignedFrame:GetName()
--    ^ hover: (local) frameName: string

-- A `---@type` below a `---@class` naming the class, its parent or `table` is the
-- class's own definition.
---@class ReassignedSelfTyped
---@type ReassignedSelfTyped
ReassignedSelfTypedMixin = { x = 1 }
function ReassignedSelfTypedMixin:Run() return self.x end
---@class ReassignedPlain
---@type table
ReassignedPlainMixin = {}
function ReassignedPlainMixin:OnLoad() end
---@class ReassignedPanel : Frame
---@type Frame
local Panel = CreateFrame("Frame")
function Panel:Open() end
---@enum ReassignedMode
---@type table<string, string>
local ReassignedMode = { On = "on" }
---@param mode ReassignedMode
local function setMode(mode) end
setMode(ReassignedMode.On)
---@param typed ReassignedSelfTyped
---@param plainMixin ReassignedPlain
---@param panel ReassignedPanel
local function definitions(typed, plainMixin, panel)
    local x = typed.x
    --    ^ hover: (local) x: number
    plainMixin:OnLoad()
    panel:Open()
end

-- The elements a mixin was applied to have its members, however they're read.
for i = 1, 3 do
    frames[i] = CreateFrame("Frame")
    Mixin(frames[i], ReassignedMixin)
    frames[i]:Setup()
    frames[i]:Missing()
    --        ^ diag: undefined-field
end
for _, frame in ipairs(frames) do
    frame:Setup()
end
function Holder:Use()
    local frame = self.frames[2]
    frame:Setup()
end
---@type Frame[]
local unmixed = {}
unmixed[1]:Setup()
--         ^ diag: undefined-field

-- Every target of a call is a write of its field.
---@return number
---@return number
local function two() return 1, 2 end
---@class ReassignedPair
local Pair = {}
function Pair:Fill()
    self.a, self.b = two()
    self.a, self.b = two()
    --   ^ diag: duplicate-set-field
    --           ^ diag: duplicate-set-field
end
---@param frame Frame
local function onStubClass(frame)
    frame.reassignedFirst, frame.reassignedSecond = two()
    local secondValue = frame.reassignedSecond
    --    ^ hover: (local) secondValue: number
end

-- Which of `pcall`'s returns a further value is, only the value beside it tells.
---@class ReassignedResult
---@field ok boolean
---@field data table
---@field count number
local Result = {}
---@return table
local function decode() return {} end
function Result:Load()
    self.ok, self.data = pcall(decode)
end
function Result:Count()
    self.ok, self.count = pcall(decode)
    --       ^ diag: field-type-mismatch
end
---@type table<string, table>
local cache = {}
local ok
ok, cache.a = pcall(decode)
