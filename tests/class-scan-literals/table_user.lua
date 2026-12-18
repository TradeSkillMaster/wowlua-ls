---@diagnostic disable: unused-local
---@param t LitTable
local function readTable(t)
    local rows = t._rows
    --    ^ hover: (local) rows: number
    local title = t._title
    --    ^ hover: (local) title: string
    local max = t.MAX_ROWS
    --    ^ hover: (local) max: number
    local custom = t._customCol
    --    ^ hover: (local) custom: boolean
end
