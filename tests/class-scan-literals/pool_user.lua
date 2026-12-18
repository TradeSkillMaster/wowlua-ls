---@diagnostic disable: unused-local
---@param owner LitPoolOwner
local function usePool(owner)
    local frame = owner.pool:Acquire()
    --    ^ hover: (local) frame: Frame?
end
