---@diagnostic disable: undefined-global
local _, ns = ...

---@class SingleDB
---@field enabled boolean

function ns:Init()
    --- @type SingleDB
    self.db = SingleSavedDB
end
