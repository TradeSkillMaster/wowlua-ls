-- What `defs.lua` puts into its tables, read from another file.
---@diagnostic disable: unused-local
local _, ns = ...

local counts = ns.counts
--    ^ hover: (local) counts: table<string, number>
local count = ns.counts["a"] or 0
--    ^ hover: (local) count: number
for name, each in pairs(ns.counts) do
    local nameRef, eachRef = name, each
    --    ^ hover: (local) nameRef: string
    --             ^ hover: (local) eachRef: number
end
local viaGetter = ns.GetCount("a") or 0
--    ^ hover: (local) viaGetter: number

local byName = ns.state.byName
--    ^ hover: (local) byName: table<string, KeyedEntry>
local size = ns.state.byName["a"].size
--                                ^ hover: (field) size: number  comp: name, size
local typo = ns.state.byName["a"].sise
--                                ^ diag: undefined-field
local ready = ns.state.ready
--    ^ hover: (local) ready: boolean

local groups = ns.groups
--    ^ hover: (local) groups: table<string, boolean>[]

-- The list half and the lookup half of one table.
local first = ns.names[1]
--    ^ hover: (local) first: string
local has = ns.names["a"]
--    ^ hover: (local) has: boolean
for _, name in ipairs(ns.names) do
    local nameRef = name
    --    ^ hover: (local) nameRef: string
end

local unknown = ns.unknown
--    ^ hover: (local) unknown: table<string, any>
local declared = ns.declared
--    ^ hover: (local) declared: table<string, KeyedEntry>
local cached = ns.cache[1]
--    ^ hover: (local) cached: string
local handler = KeyedRegistry.handlers["EVENT"]
--    ^ hover: (local) handler: fun(event: string)

---@param store KeyedStore
local function readStore(store)
    local data = store._data
    --    ^ hover: (local) data: table<string, number>
    local byEntry = store._byEntry
    --    ^ hover: (local) byEntry: table<KeyedEntry, string>
    local plain = store._plain
    --    ^ hover: (local) plain: table
    local stored = store:Get("a")
    --    ^ hover: (local) stored: number
end

-- What this file puts into another's table isn't counted, nor checked, as for lists.
ns.counts[strlower("OTHER")] = "text"
local countsAfter = ns.counts
--    ^ hover: (local) countsAfter: table<string, number>

-- A function of another file filling the table it is given.
local result = {}
--    ^ hover: (local) result: table<string, boolean>
ns.Fill(result)
