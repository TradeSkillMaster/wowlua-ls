---@diagnostic disable: unused-local
-- A `---@class` table constructor a method writes to a field: the writing file
-- reads its own constructor, other files the class it declares.
---@class LitPoolOwner
local Owner = {}

function Owner:Init()
    ---@class LitPool
    self.pool = {
        ---@type Frame[]
        inactive = {},
        ---@param pool LitPool
        ---@return Frame?
        Acquire = function(pool)
            return table.remove(pool.inactive)
        end,
    }
    for i = 1, 3 do
        self.pool.inactive[i] = CreateFrame("Button")
        --        ^ hover: (field) inactive: Frame[]
    end
end

function Owner:Use()
    local frame = self.pool:Acquire()
    --    ^ hover: (local) frame: Frame?
end
