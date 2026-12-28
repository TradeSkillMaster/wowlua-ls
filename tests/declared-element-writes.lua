---@diagnostic disable: unused-local, unused-function, create-global
-- Keys and values written into tables declared `table<K, V>` or `V[]`.

---@type table<string, string>
local byName = {}
---@type table<number, string>
local byNumber = {}
---@type string[]
local list = {}

-- ── Lists and number keys ───────────────────────────────────────────────────

byNumber[#byNumber + 1] = "foo"
byNumber[#byNumber + 1] = 123
--                        ^ diag: field-type-mismatch
byNumber["a"] = "foo"
--       ^ diag: field-type-mismatch
byNumber.a = "foo"
-- ^ diag: field-type-mismatch
list[#list + 1] = "foo"
list[#list + 1] = 123
--                ^ diag: field-type-mismatch
list[1], list[2] = "foo", 5
--                        ^ diag: field-type-mismatch
-- A list may have named fields.
list.n = 2
list["n"] = 2

-- ── String keys ─────────────────────────────────────────────────────────────

byName.foo = "bar"
byName["foo"] = "bar"
byName.foo = 5
--           ^ diag: field-type-mismatch
byName["foo"] = 5
--              ^ diag: field-type-mismatch
byName[1] = "bar"
--     ^ diag: field-type-mismatch
-- Clearing an element is fine, and so is writing a value that may be nil.
byName.foo = nil
byName[tostring(1)] = nil
byName[1] = nil
byName[tostring(1)] = strmatch("a", "b")

-- ── Calls taking a list ─────────────────────────────────────────────────────

table.insert(byNumber, "foo")
table.insert(byNumber, 123)
--                     ^ diag: type-mismatch
table.insert(byName, "foo")
--           ^ diag: type-mismatch
table.insert(byName, 123)
--           ^ diag: type-mismatch
--                   ^ diag: type-mismatch
tinsert(byName, 1, "foo")
--      ^ diag: type-mismatch
table.sort(byName)
--         ^ diag: type-mismatch
for _, name in ipairs(byName) do print(name) end
--                    ^ diag: type-mismatch
for _, name in pairs(byName) do print(name) end
-- Any kind of key a number may be.
---@type table<any, string>
local byAny = {}
table.insert(byAny, "foo")
---@type table<string|number, string>
local byEither = {}
table.insert(byEither, "foo")
---@enum ElementSlot
local ElementSlot = { Head = 1, Neck = 2 }
---@type table<ElementSlot, string>
local bySlot = {}
table.insert(bySlot, "foo")
bySlot[ElementSlot.Head] = "foo"
bySlot["Head"] = "foo"
--     ^ diag: field-type-mismatch
-- A map typed by what's written into it is no declaration.
local seen = {}
seen.a = "foo"
seen[tostring(1)] = "bar"
table.insert(seen, "foo")

-- ── Literal keys and values ─────────────────────────────────────────────────

---@type table<"a"|"b", 1|2>
local literal = {}
literal.a = 1
literal["b"] = 2
literal["c"] = 1
--      ^ diag: field-type-mismatch
literal.a = 3
--          ^ diag: field-type-mismatch

-- ── Through fields, parameters and elements ─────────────────────────────────

---@class ElementStore
---@field map table<string, number>?
---@field list string[]
local Store = {}

---@param key string
---@param unknown any
function Store:Write(key, unknown)
    self.map[key] = 1
    self.map[unknown] = unknown
    self.map[1] = 1
    --       ^ diag: field-type-mismatch
    self.map.x = "s"
    --           ^ diag: field-type-mismatch
    self.map["x"] = "s"
    --              ^ diag: field-type-mismatch
    self.list[#self.list + 1] = 5
    --                          ^ diag: field-type-mismatch
    self.list.n = 5
end

---@param map table<string, number>
---@param value string|number
local function fill(map, value)
    map.x = "s"
    --      ^ diag: field-type-mismatch
    map["x"] = value
    --         ^ diag: field-type-mismatch
    if type(value) == "number" then
        map["x"] = value
    end
end

---@type table<string, string[]>
local lists = {}
lists.b = lists.b or {}
lists.b[1] = "foo"
byName.b = {}
--         ^ diag: field-type-mismatch
lists.a[1] = 5
--           ^ diag: field-type-mismatch
lists["a"][1] = 5
--              ^ diag: field-type-mismatch
lists.c = { 5 }
--        ^ diag: field-type-mismatch

---@generic K, V
---@param t table<K, V>
---@param k K
---@param v V
local function set(t, k, v)
    t[k] = v
end
set(byNumber, 1, "foo")
set(byName, 1, "foo")
--          ^ diag: type-mismatch

-- ── Records ─────────────────────────────────────────────────────────────────

---@class ElementRecord
---@field count number
---@field label string

---@type table<string, ElementRecord>
local records = {}
records.a = { count = 1, label = "x" }
-- One filled in after it's stored.
records.a = {}
records[tostring(1)] = {}
local record = {}
records.a = record
record.count = 1
records[tostring(1)] = { count = 1 }
--                     ^ diag: missing-fields
records[tostring(1)] = { count = "1", label = "x" }
--                     ^ diag: field-type-mismatch
-- Nor is a list or map of such records a mismatch.
---@type table<string, ElementRecord[]>
local recordLists = {}
recordLists.a = { {} }
recordLists.b = { { count = 1 } }
recordLists.c = { { count = "1" } }
--              ^ diag: field-type-mismatch
recordLists.d = { 5 }
--              ^ diag: field-type-mismatch
---@type table<string, table<string, ElementRecord>>
local recordMaps = {}
recordMaps.a = { x = {} }
recordMaps.b = { [tostring(1)] = {} }
recordMaps.c = { [tostring(1)] = 5 }
--             ^ diag: field-type-mismatch

-- ── Writes the author typed ─────────────────────────────────────────────────

---@class ElementButton : Button
---@field id number

---@class ElementHolder
---@field map table<string, ElementButton>
---@field list ElementButton[]
local Holder = {}

---@param key string
function Holder:Fill(key)
    self.map[key] = CreateFrame("Button") ---@type ElementButton
    self.map.x = CreateFrame("Button") ---@type ElementButton
    self.map["x"] = CreateFrame("Button") ---@type ElementButton
    ---@type ElementButton
    self.list[1] = CreateFrame("Button")
    self.map[1] = CreateFrame("Button") ---@type ElementButton
    --       ^ diag: field-type-mismatch
    self.map[key] = CreateFrame("Button")
    --              ^ diag: field-type-mismatch
end

-- A frame may get its mixin after it's stored.
---@class ElementMixin
local ElementMixin = {}
function ElementMixin:Setup() end
---@type (Frame & ElementMixin)[]
local mixed = {}
mixed[1] = CreateFrame("Frame")
Mixin(mixed[1], ElementMixin)
mixed[2] = "x"
--         ^ diag: field-type-mismatch

-- ── Values whose type isn't known ───────────────────────────────────────────

local function keep(value)
    byName[1] = value
    --     ^ diag: field-type-mismatch
    byName.x = value
    byNumber.x = value
    --       ^ diag: field-type-mismatch
end

---@generic T
---@param value T
local function keepAny(value)
    byName[1] = value
    --     ^ diag: field-type-mismatch
    byName.x = value
end

-- ── Maps reached through an element, or a call ──────────────────────────────

---@type table<string, table<string, number>>
local nested = {}

---@return table<string, number>
local function makeMap() return {} end

---@param key string
local function writeNested(key)
    nested[key].foo = "x"
    --                ^ diag: field-type-mismatch
    nested[key].foo = 1
    nested[key]["foo"] = "x"
    --                   ^ diag: field-type-mismatch
    local inner = nested[key]
    inner.foo = "x"
    --          ^ diag: field-type-mismatch
    inner["foo"] = "x"
    --             ^ diag: field-type-mismatch
    inner.foo = 1
end

local made = makeMap()
made.foo = "x"
--         ^ diag: field-type-mismatch
made["foo"] = "x"
--            ^ diag: field-type-mismatch
made.foo = 1
made[1] = 1
--   ^ diag: field-type-mismatch

-- ── Further values of a call ────────────────────────────────────────────────

---@return number, string
local function two() return 1, "x" end

---@class ElementPair
---@field first number
---@field second number
---@field map table<string, number>
local Pair = {}
byNumber[1], byNumber[2] = strsplit(",", "a,b")
made["a"], made["b"] = two()
--         ^ diag: field-type-mismatch
made.a, made.b = two()
--      ^ diag: field-type-mismatch
made[tostring(1)], made[2] = two()
--                 ^ diag: field-type-mismatch
--                      ^ diag: field-type-mismatch
Pair.first, Pair.second = two()
--          ^ diag: field-type-mismatch
Pair.map.a, Pair.map.b = two()
--          ^ diag: field-type-mismatch
-- What such a write stores types a table no annotation does.
local filled = {}
filled[tostring(1)], filled[tostring(2)] = two()
local filledValue = filled[tostring(3)]
--    ^ hover: (local) filledValue: number | string

-- ── Elements of a table filled with different things ────────────────────────

---@param text string
local function parse(text)
    local parts = {}
    for i = 1, 3 do
        local part
        if i == 1 then
            part = 1
        elseif i == 2 then
            part = true
        else
            part = undefinedParts[i]
            --     ^ diag: undefined-global
        end
        parts[i] = part
    end
    local first = unpack(parts)
    byName[first] = "x"
end
