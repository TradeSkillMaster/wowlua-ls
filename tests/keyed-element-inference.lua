---@diagnostic disable: unused-local, unused-function, create-global
-- A table created as `{}` and filled with `t[key] = value` is a `table<K, V>` of the
-- keys and values written into it.

---@class KeyedItem
---@field name string
---@field count number

---@return KeyedItem?
local function findItem() end

---@return string
local function getName() return "a" end

-- A local.
local counts = {}
--    ^ hover: (local) counts: table<string, number>
---@param name string
local function addCount(name)
    counts[name] = (counts[name] or 0) + 1
    local count = counts[name]
    --    ^ hover: (local) count: number
end
for name, count in pairs(counts) do
    local nameRef, countRef = name, count
    --    ^ hover: (local) nameRef: string
    --             ^ hover: (local) countRef: number
end

-- A field of a file-local table, and one of a table nested in it.
local private = {
    info = {},
    cache = { byName = {} },
    lazy = nil,
}
---@param index number
---@param item KeyedItem
local function store(index, item)
    private.info[index] = index * 2
    private.cache.byName[item.name] = item
    private.lazy = private.lazy or {}
    private.lazy[item] = true
    private.lazy[item] = nil
end
---@param item KeyedItem
local function read(item)
    local info = private.info
    --    ^ hover: (local) info: number[]
    local stored = private.cache.byName[item.name].count
    --                                             ^ hover: (field) count: number  comp: count, name
    local typo = private.cache.byName[item.name].cuont
    --                                           ^ diag: undefined-field
    local known = private.lazy and private.lazy[item]
    --                                     ^ hover: (field) lazy: table<KeyedItem, boolean>
end

-- A field of a class, created in one method and filled in another.
---@class KeyedHolder
local Holder = {}
Holder.shared = {}
function Holder:Init()
    self._data = {}
    self._flags = {}
end
---@param key string
---@param n number
function Holder:Set(key, n)
    self._data[key] = n
    self._flags[key] = n > 0
    Holder.shared[n] = key
end
---@param key string
function Holder:Get(key)
    local data = self._data
    --    ^ hover: (local) data: table<string, number>
    local n = self._data[key]
    --    ^ hover: (local) n: number
    local shared = self.shared[1]
    --    ^ hover: (local) shared: string
    return self._flags[key]
    --          ^ hover: (field) _flags: table<string, boolean>
end

-- Several value types are a union, as are several key types.
local mixed = {}
--    ^ hover: (local) mixed: table<string, number | string>
mixed[getName()] = 1
mixed[getName()] = "one"
local byEither = {}
--    ^ hover: (local) byEither: table<string | KeyedItem, boolean>
---@param item KeyedItem
local function markEither(item)
    byEither[getName()] = true
    byEither[item] = false
end

-- One write of an unknown value leaves the values as `any`, one under an unknown key the
-- keys.
local function storeUnknown(key, value)
    local values = {}
    values[getName()] = 1
    values[getName()] = value
    local valuesRef = values
    --    ^ hover: (local) valuesRef: table<string, any>
    local keys = {}
    keys[getName()] = 1
    keys[key] = 2
    local keysRef = keys
    --    ^ hover: (local) keysRef: table<any, number>
    -- Only under the kind of key it is written with, of a list and lookup.
    local both = {}
    tinsert(both, getName())
    both[getName()] = value
    for _, each in ipairs(both) do
        local eachRef = each
        --    ^ hover: (local) eachRef: string
    end
    local looked = both[getName()]
    --    ^ hover: (local) looked: any
end

-- Removing an element says nothing about the others, and neither does storing the nil a
-- value may be.
local removed = {}
--    ^ hover: (local) removed: table<string, number>
removed[getName()] = 5
removed[getName()] = nil
local onlyRemoved = {}
--    ^ hover: (local) onlyRemoved: table
onlyRemoved[getName()] = nil
local found = {}
--    ^ hover: (local) found: table<string, KeyedItem>
found[getName()] = findItem()

-- An explicit type wins, and what's written is checked against it.
---@type table<string, number>
local declared = {}
--    ^ hover: (local) declared: table<string, number>
declared[getName()] = 1
local declaredFields = {
    ---@type table<string, boolean>
    seen = {},
}
---@param name string
local function markSeen(name)
    declaredFields.seen[name] = true
    local seen = declaredFields.seen
    --    ^ hover: (local) seen: table<string, boolean>
end

-- A table whose elements are tables: one record per key, filled where it is stored or
-- through a local.
local nested = {}
--    ^ hover: (local) nested: table<string, table<string, number>>
---@param outer string
---@param inner string
local function addNested(outer, inner)
    nested[outer] = nested[outer] or {}
    nested[outer][inner] = 1
    local row = nested[outer]
    row[inner] = (row[inner] or 0) + 1
    for name, value in pairs(nested[outer]) do
        local valueRef = value
        --    ^ hover: (local) valueRef: number
    end
end
local lists = {}
--    ^ hover: (local) lists: table<string, KeyedItem[]>
---@param item KeyedItem
local function addToList(item)
    if not lists[item.name] then
        lists[item.name] = {}
    end
    tinsert(lists[item.name], item)
    local first = lists[item.name][1].count
    --                                ^ hover: (field) count: number
end
local records = {}
---@param name string
local function addRecord(name)
    records[name] = { total = 0, label = name }
    records[name].total = records[name].total + 1
    local label = records[name].label
    --    ^ hover: (local) label: string
end

-- A table that is a list and a lookup of its elements holds different types under its
-- numbers and its strings.
local names = {}
---@param name string
local function addName(name)
    if names[name] then return end
    tinsert(names, name)
    names[name] = true
    local at = names[1]
    --    ^ hover: (local) at: string
    local has = names[name]
    --    ^ hover: (local) has: boolean
    for _, each in ipairs(names) do
        local eachRef = each
        --    ^ hover: (local) eachRef: string
    end
    for _, any in pairs(names) do
        local anyRef = any
        --    ^ hover: (local) anyRef: string | boolean
    end
    local joined = table.concat(names, ", ")
end

-- Named fields beside the elements: each reads its own type, and `pairs` meets both.
local state = { size = 0 }
---@param name string
local function addState(name)
    state[name] = "value"
    state.size = state.size + 1
    local stateRef = state
    --    ^ hover: (local) stateRef: {\nsize: number,\n[string]: string\n}
    local size = state.size
    --    ^ hover: (local) size: number
    local value = state[name]
    --    ^ hover: (local) value: string
    for key, each in pairs(state) do
        local eachRef = each
        --    ^ hover: (local) eachRef: string | number
    end
end

-- A value written back from the table itself adds nothing.
local queue = {}
--    ^ hover: (local) queue: string[]
---@param name string
local function push(name)
    queue[#queue + 1] = name
end
local function shift()
    for i = 1, #queue do
        queue[i] = queue[i + 1]
    end
    queue[1], queue[2] = queue[2], queue[1]
end

-- A key a call gives.
local called = {}
--    ^ hover: (local) called: table<string, number>
called[getName()] = 1
local calledFields = { map = {} }
calledFields.map[strlower(getName())] = getName()
local calledRef = calledFields.map
--    ^ hover: (local) calledRef: table<string, string>

-- Elements that are tables filled differently are both among its types.
local rows = {}
rows[1] = {}
rows[2] = {}
local rowKey, rowName = #getName(), getName()
rows[1][rowKey] = 1
rows[2][rowKey] = "one"
local firstRow, secondRow = rows[1][rowKey], rows[2][rowKey]
--    ^ hover: (local) firstRow: number | string
--              ^ hover: (local) secondRow: number | string

-- A name written out through an element is a record's field, not one of its elements.
local positions = {}
---@param id string
---@param point string
local function savePosition(id, point)
    positions[id] = positions[id] or {}
    positions[id].point = point
    positions[id]["settings"] = { scale = 1 }
end
for _, position in pairs(positions) do
    local point = position["point"]
    --    ^ hover: (local) point: ?
end

-- A record's field built `nil` is set through the table.
local classData = {}
classData[getName()] = { label = nil, total = 0 }
---@param class string
local function nameClass(class)
    classData[class].label = class
    local label = classData[class].label
    --    ^ hover: (local) label: any
    GameTooltip:SetText(label)
end

-- Every missing element a condition reads gives the fallback.
---@param a string
---@param b string
local function pick(a, b)
    local both = counts[a] and counts[b] and 1 or "none"
    --    ^ hover: (local) both: number | string
    local either = (counts[a] or counts[b]) and 1 or "none"
    --    ^ hover: (local) either: number | string
    local known = (counts[a] or 0) and 1 or "none"
    --    ^ hover: (local) known: number
end

-- A generic call waits for the writes into its argument.
---@generic K, V
---@param t table<K, V>
---@return K[]
---@return V[]
local function split(t) return {}, {} end
local settings = { size = 0 }
local function addSetting(key, value) settings[key] = value end
local settingKeys, settingValues = split(settings)
--    ^ hover: (local) settingKeys: any[]
--                 ^ hover: (local) settingValues: any[]

-- So does a read under a key whose type comes later, of a list and lookup.
local chain = {}
function chain.first() return chain.second() end
function chain.second() return chain.third() end
function chain.third() return chain.fourth() end
function chain.fourth() return "x" .. 1 end
local seenNames = {}
---@param name string
local function see(name)
    tinsert(seenNames, name)
    seenNames[name] = true
    local seen = seenNames[chain.first()]
    --    ^ hover: (local) seen: boolean
end

-- A function filling a table it is given fills its caller's, as its parameter says.
---@param result table<string, number>
---@param name string
local function fill(result, name)
    result[name] = 1
end
local filled = {}
--    ^ hover: (local) filled: table<string, number>
fill(filled, "a")

-- A deep copy holds itself: its elements stay `any`.
local function deepCopy(source)
    local copy = {}
    for key, value in pairs(source) do
        copy[key] = type(value) == "table" and deepCopy(value) or value
    end
    return copy
end
local copied = deepCopy({ a = 1 })
local self1 = {}
self1[getName()] = self1
