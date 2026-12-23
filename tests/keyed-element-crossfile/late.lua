---@diagnostic disable: unused-local
local _, ns = ...

ns.late = {}
---@param name string
function ns.SetLate(name)
    ns.late[name] = 1
end
