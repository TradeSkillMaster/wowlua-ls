local _, ns = ...

---@class SharedStore
---@field map table<string, number>
---@field list string[]
SharedStore = {}

---@type table<string, number>
ns.byName = {}
ns.seen = {}
ns.seen.a = 1

---@type table<string, number>
SharedByName = {}

---@return table<string, number>
function SharedMakeMap() return {} end

---@class SharedOptions : table
---@field width number

---@param options SharedOptions
function SharedConfigure(options) end
