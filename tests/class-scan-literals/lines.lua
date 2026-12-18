---@diagnostic disable: unused-local
-- A table whose metatable's `__index` is a function: a run-time key it lacks reads
-- what that function returns, not the table's own entries.
local LINE_METATABLE = {
    __index = function(t, k)
        local v = _G[t.name .. k]
        rawset(t, k, v)
        return v
    end,
}

---@class LitLines
local Lines = {}

---@param name string
function Lines:Init(name)
    self.left = setmetatable({ name = name .. "Left" }, LINE_METATABLE)
end

---@param i number
function Lines:Get(i)
    local left = self.left[i]
    --    ^ hover: (local) left: any
end
