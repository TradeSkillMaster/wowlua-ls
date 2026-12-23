-- Tables filled with `t[key] = value` where they are held: on the addon namespace, a
-- global table and in a class's fields. `reader.lua` reads the same types.
---@diagnostic disable: unused-local, create-global
local _, ns = ...

---@class KeyedEntry
---@field name string
---@field size number

ns.counts = {}
ns.state = { byName = {}, ready = false }
ns.groups = {}
ns.names = {}
ns.unknown = {}
---@type table<string, KeyedEntry>
ns.declared = {}

---@param entry KeyedEntry
function ns.Add(entry)
    ns.counts[entry.name] = (ns.counts[entry.name] or 0) + 1
    ns.state.byName[entry.name] = entry
    ns.groups[entry.size] = ns.groups[entry.size] or {}
    ns.groups[entry.size][entry.name] = true
    if not ns.names[entry.name] then
        ns.names[entry.name] = true
        tinsert(ns.names, entry.name)
    end
    ns.declared[entry.name] = entry
end

function ns.Forget(name, value)
    ns.counts[name] = nil
    ns.unknown[strlower(name)] = value
end

---@param entry KeyedEntry
function ns.Describe(entry)
    local counts = ns.counts
    --    ^ hover: (local) counts: table<string, number>
    local byName = ns.state.byName
    --    ^ hover: (local) byName: table<string, KeyedEntry>
    local ready = ns.state.ready
    --    ^ hover: (local) ready: boolean
    local groups = ns.groups
    --    ^ hover: (local) groups: table<string, boolean>[]
    local first = ns.names[1]
    --    ^ hover: (local) first: string
    local has = ns.names[entry.name]
    --    ^ hover: (local) has: boolean
    local unknown = ns.unknown
    --    ^ hover: (local) unknown: table<string, any>
    local declared = ns.declared
    --    ^ hover: (local) declared: table<string, KeyedEntry>
    local count = ns.GetCount(entry.name) or 0
    --    ^ hover: (local) count: number
end

-- What a function of the namespace gives from one.
---@param name string
function ns.GetCount(name)
    return ns.counts[name]
end

-- A local table the file exports.
local cache = {}
ns.cache = cache
---@param id number
---@param name string
function ns.Remember(id, name)
    cache[id] = name
end

-- A global table's.
KeyedRegistry = {}
KeyedRegistry.handlers = {}
---@param event string
---@param handler fun(event: string)
function KeyedRegistry.Register(event, handler)
    KeyedRegistry.handlers[event] = handler
    local registered = KeyedRegistry.handlers[event]
    --    ^ hover: (local) function registered(event: string)
end

-- A class's, created in one method and filled in others.
---@class KeyedStore
KeyedStore = {}
function KeyedStore:Init()
    self._data = {}
    self._byEntry = {}
    self._plain = {}
end
---@param key string
---@param size number
function KeyedStore:Set(key, size)
    self._data[key] = size
end
---@param entry KeyedEntry
function KeyedStore:Mark(entry)
    self._byEntry[entry] = entry.name
    self._byEntry[entry] = nil
    local byEntry = self._byEntry
    --    ^ hover: (local) byEntry: table<KeyedEntry, string>
    local plain = self._plain
    --    ^ hover: (local) plain: table
end
function KeyedStore:Get(key)
    local data = self._data
    --    ^ hover: (local) data: table<string, number>
    return data[key]
end

-- A table given to a function that fills it.
---@param result table<string, boolean>
function ns.Fill(result)
    result.a = true
    result["b" .. strlower("C")] = true
end
