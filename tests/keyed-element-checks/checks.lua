-- How what's read from a table typed by the elements written into it is checked: a key
-- may be missing, and a table filled with several types holds any one of them at a time.
---@diagnostic disable: unused-local, unused-function

---@return string
local function getName() return "a" end
---@return string?
local function findName() end

---@param value string
local function takeString(value) end
---@param value number
local function takeNumber(value) end
---@param value string[]
local function takeStrings(value) end
---@param value table<string, boolean>
local function takeSet(value) end

local counts = {}
counts[getName()] = 1

-- A missing key reads nil, so neither guard is redundant.
local count = counts[getName()] or 0
--    ^ hover: (local) count: number
local isCounted = counts[getName()] and true or false
--    ^ hover: (local) isCounted: boolean
if counts[getName()] then takeNumber(1) end
if not counts[getName()] then counts[getName()] = 0 end

-- Nor is one on what a function gives from it.
local function getCount(name)
    return counts[name]
end
local viaGetter = getCount("a") or 0
--    ^ hover: (local) viaGetter: number
local function getCountTwice(name)
    local value = getCount(name)
    return value
end
if getCountTwice("a") then takeNumber(1) end
local kept = getCountTwice("a")
if kept then takeNumber(kept) end

-- Nor on a local holding what `and`/`or` give of one.
---@class CheckedRecord
---@field name string
local CheckedRecord = {}
---@return string|number
function CheckedRecord:Either() return 1 end
local records = {}
---@param record CheckedRecord
local function keepRecord(record) records[getName()] = record end
local recordName = records[getName()] and records[getName()].name
if recordName then takeString(recordName) end
local orNil = records[getName()] or nil
if orNil then takeString(orNil.name) end
local record = records[getName()]
local hasRecord = record and true
if hasRecord then takeNumber(1) end
local orDefault = counts[getName()] or 0
if orDefault then takeNumber(1) end
-- ^ diag: redundant-condition

-- The key `next` gives from a table filled under unknown keys is `any`, `nil` or not.
local function drain(key, value)
    local pending = {}
    pending[key] = value
    local first = pending[next(pending)]
    local firstKey = next(pending)
    pending[firstKey] = nil
end

-- What it holds is checked where it is passed.
takeString(counts[getName()])
--                ^ diag: type-mismatch
takeStrings(counts)
--          ^ diag: type-mismatch
takeSet(counts)
--      ^ diag: type-mismatch

-- An element of a table holding several types passes for any of them, not for another.
local mixed = {}
mixed[getName()] = "one"
mixed[getName()] = 1
takeString(mixed[getName()])
takeNumber(mixed[getName()])
for _, value in pairs(mixed) do
    takeString(value)
    local copy = value
    takeNumber(copy)
end
takeStrings(mixed[getName()])
--                ^ diag: type-mismatch

-- Also one of the values `and`/`or` give, but not what's beside it.
---@param name string
---@param other string|number
---@param key string?
---@return string?
local function pickMixed(name, other, key)
    takeString(#name > 1 and mixed[name] or "none")
    takeString(other or mixed[name])
    --               ^ diag: type-mismatch
    takeString(mixed[name] or other)
    --                        ^ diag: type-mismatch
    return key and mixed[key] or nil
end

-- Nor what an element's method is declared to return.
takeString(records[getName()]:Either())
--                            ^ diag: type-mismatch

-- A set of strings passes for a set, not for a list.
local seen = {}
seen[getName()] = true
takeSet(seen)
takeStrings(seen)
--          ^ diag: type-mismatch

-- `x or false` keeps `false` as an element.
local states = {}
--    ^ hover: (local) states: table<string, string | false>
---@param state string?
local function setState(state)
    states[getName()] = state or false
end

-- An object kept in a table is typed by what was stored there: a frame commonly has
-- members this file doesn't show, and a class one of its subclasses'.
local bars = {}
bars[getName()] = CreateFrame("StatusBar")
local bar = bars[getName()]
--    ^ hover: (local) bar: StatusBar {
bar.customText = "a"
bars[getName()].customSpark:Show()
local castbars = {}
---@param castbar SmallCastingBarFrameTemplate
local function keepCastbar(castbar) castbars[getName()] = castbar end
local function failCastbar()
    local castbar = castbars[getName()]
    if not castbar then return end
    castbar.isFailed = true
end

-- So does any object with methods.
local rects = {}
---@param rect RectangleMixin
local function keepRect(rect) rects[getName()] = rect end
local function markRect()
    local rect = rects[getName()]
    rect.isMarked = true
    takeString(rects[getName()].label)
end

-- What isn't such an object is checked as anywhere: a record an API returns, what an
-- element's method returns, and a frame of a plain list.
local infos = {}
---@param info SpellInfo
local function keepInfo(info) infos[getName()] = info end
local infoName = infos[getName()].nmae
--                                ^ diag: undefined-field
bars[getName()]:CreateTexture():SetTxture("a")
--                              ^ diag: undefined-field
local frameA, frameB = CreateFrame("Frame"), CreateFrame("Frame")
local frames = { frameA, frameB }
for _, frame in ipairs(frames) do
    frame:SetPiont("CENTER")
    --    ^ diag: undefined-field
end

-- A missing method called for a key fails, wherever the element is read.
---@param of CheckedRecord
local function lookUp(of)
    if counts[of:Nmae()] then takeNumber(1) end
    --           ^ diag: undefined-field
    if not counts[of:Nmae()] then return end
    --               ^ diag: undefined-field
end

---@class CheckedBase
local CheckedBase = {}
---@class CheckedChild : CheckedBase
local CheckedChild = {}
function CheckedChild:OnlyChild() end
local objects = {}
---@param object CheckedBase
local function register(object)
    objects[getName()] = object
end
objects[getName()]:OnlyChild()
objects[getName()]:Missing()
--                 ^ diag: undefined-field

-- One constructed through the table it is kept in may be constructed its subclass's way.
---@class CheckedMaker
---@overload fun(name: string): CheckedMaker
local CheckedMaker = {}
---@constructor
---@param name string
function CheckedMaker:Init(name) end
---@class CheckedChildMaker : CheckedMaker
local CheckedChildMaker = {}
---@constructor
---@param name string
---@param size number
function CheckedChildMaker:Init(name, size) end
local makers = {}
---@param maker CheckedMaker
local function registerMaker(maker)
    makers[getName()] = maker
end
local made = makers[getName()]("a", 1)
---@param maker CheckedMaker
local function makeOne(maker)
    return maker("a", 1)
    --                ^ diag: redundant-parameter
end

-- An object whose method is replaced before it is kept isn't its class any more.
local function acquireSized(self, size) return size end
local pools = {}
--    ^ hover: (local) pools: table<string, any>
local function addPool()
    local pool = CreateFramePool("Frame")
    pool.Acquire = acquireSized
    pools[getName()] = pool
end

-- Values a loop over a filled table finds together are nil together.
local owners = {}
---@param owner string
local function setOwner(owner) owners[owner] = #owner end
---@return (string name, number size) | (nil, nil)
local function findOwner()
    local name, size = nil, nil
    for owner, length in pairs(owners) do
        if length > 3 then
            name = owner
            size = length
        end
    end
    return name, size
end
---@return (string name, number size) | (nil, nil)
local function findOwnerApart()
    local name, size = nil, nil
    for owner, length in pairs(owners) do
        name = owner
        if length > 3 then
            size = length
        end
    end
    return name, size
    --     ^ diag: grouped-return-mismatch
end
---@return (string name, number size) | (nil, nil)
local function findMaybeOwner()
    local name, size = nil, nil
    if #owners > 1 then
        name = findName()
        size = 1
    end
    return name, size
    --     ^ diag: grouped-return-mismatch
end
---@return (string name, number size) | (nil, nil)
local function findOwnerAgain()
    local name, size = nil, nil
    for owner, length in pairs(owners) do
        name = owner
        size = length
        if length > 9 then
            name = nil
            size = nil
        end
    end
    return name, size
end

-- Nor is one on a value of a typed `...`, which the caller may leave out.
---@param ... CheckedRecord
local function checkVarargs(...)
    local first, second = ...
    --           ^ hover: (local) second: CheckedRecord
    if not second then return end
    local third = select(3, ...)
    if third then takeString(third.name) end
    local fourth = select(4, ...) or first
    if (...) then takeString(fourth.name) end
    local hasThird = third and true or false
    --    ^ hover: (local) hasThird: boolean
    if hasThird then takeNumber(1) end
    while first do first = nil end
end
